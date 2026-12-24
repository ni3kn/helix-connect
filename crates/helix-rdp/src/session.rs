//! One task per session: it owns the stream, `ActiveStage`, the framebuffer, the input
//! state, display control and the clipboard. The handle talks to it over two channels.

use std::io;
use std::time::Duration;

use ironrdp_cliprdr::CliprdrClient;
use ironrdp_cliprdr::pdu::{ClipboardFormat, ClipboardFormatId, OwnedFormatDataResponse};
use ironrdp_connector::connection_activation::{
    ConnectionActivationFactory, ConnectionActivationState,
};
use ironrdp_core::WriteBuf;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::Database;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::{Action, PduResult};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_svc::SvcProcessorMessages;
use ironrdp_tokio::bytes::BytesMut;
use ironrdp_tokio::{FramedWrite, single_sequence_step_read};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::clipboard::{ClipEvent, ClipEvents, ClipState, LocalClipboard};
use crate::connect::{Connected, RdpFramed, send};
use crate::error::{RdpError, connection_lost, ended_reason, from_connector};
use crate::frame::{
    Credit, Damage, MSG_CLIPBOARD_UNAVAILABLE, MSG_CURSOR_DEFAULT, MSG_CURSOR_HIDDEN, Rect,
    encode_cursor, encode_desktop_size, encode_frame,
};
use crate::input::{InputEvent, LockKeys, coalesce};
use crate::size::{DesktopSize, clamp_scale, clamp_size};

/// A frame goes out at most this often, except right after an ack (see `Control::Ack`).
pub const TICK: Duration = Duration::from_millis(16);
/// How long a graceful shutdown may take before the stream is dropped anyway.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(1);
/// How long the Deactivation-Reactivation Sequence may take; a server that stalls in
/// it ends the session instead of blocking `close()`.
const REACTIVATE_WAIT: Duration = Duration::from_secs(10);

/// Where the session's messages go (a Tauri channel in Helix).
pub trait RdpSink: Send + 'static {
    /// One binary message (see `frame`).
    fn send(&self, msg: Vec<u8>);
    /// Called once at the end; `None`: closed by us (`RdpHandle::close` or every handle
    /// dropped).
    fn closed(&self, why: Option<RdpError>);
}

#[derive(Debug)]
pub(crate) enum Control {
    Ack,
    Close,
    Resize(DesktopSize, u32),
    Focus(LockKeys),
    Blur,
}

/// Talks to a running session. Every method only queues; none blocks.
#[derive(Debug, Clone)]
pub struct RdpHandle {
    control: UnboundedSender<Control>,
    input: UnboundedSender<Vec<InputEvent>>,
    /// Cancelled when the session task is completely done (see `closed`).
    done: CancellationToken,
}

impl RdpHandle {
    pub fn input(&self, events: Vec<InputEvent>) {
        let _ = self.input.send(events);
    }

    /// The webview drew the last frame.
    pub fn ack(&self) {
        let _ = self.control.send(Control::Ack);
    }

    /// Asks the server for a new desktop size (only for a resizable session).
    pub fn resize(&self, size: DesktopSize, scale: u32) {
        let _ = self.control.send(Control::Resize(size, scale));
    }

    /// The canvas got the focus: set the lock keys, announce local text.
    pub fn focus(&self, locks: LockKeys) {
        let _ = self.control.send(Control::Focus(locks));
    }

    /// The canvas lost the focus: release every key and button.
    pub fn blur(&self) {
        let _ = self.control.send(Control::Blur);
    }

    pub fn close(&self) {
        let _ = self.control.send(Control::Close);
    }

    /// Resolves when the session task has ended: the goodbye is sent (or gave up after
    /// `SHUTDOWN_WAIT`), the stream is dropped and the sink heard `closed`. Meant for the
    /// exit of the app, which must not leave before the server was told.
    pub async fn closed(&self) {
        self.done.cancelled().await;
    }
}

pub(crate) enum Event {
    Control(Control),
    /// Every handle is gone.
    HandleGone,
    Server(io::Result<(Action, BytesMut)>),
    Input(Vec<InputEvent>),
    Tick,
}

/// The next thing to do. Biased: control before the server, the server before input,
/// so an ack or a close never waits behind a burst of mouse moves.
pub(crate) async fn next_event(
    control: &mut UnboundedReceiver<Control>,
    input: &mut UnboundedReceiver<Vec<InputEvent>>,
    framed: &mut RdpFramed,
    tick: &mut Interval,
) -> Event {
    tokio::select! {
        biased;
        c = control.recv() => c.map_or(Event::HandleGone, Event::Control),
        r = send(framed.read_pdu()) => Event::Server(r),
        Some(i) = input.recv() => Event::Input(i),
        _ = tick.tick() => Event::Tick,
    }
}

/// The resize still to send after the tab asked for `size`: none when the server was
/// already asked for that size (a waiting resize to another size is dropped too).
fn next_wanted(
    requested: DesktopSize,
    size: DesktopSize,
    scale: u32,
) -> Option<(DesktopSize, u32)> {
    (size != requested).then_some((size, scale))
}

enum Flow {
    Continue,
    Stop(Option<RdpError>),
}

struct Session<K: RdpSink> {
    framed: RdpFramed,
    stage: ActiveStage,
    image: DecodedImage,
    size: DesktopSize,
    input: Database,
    activation: ConnectionActivationFactory,
    io_channel_id: u16,
    user_channel_id: u16,
    damage: Damage,
    credit: Credit,
    next_flush: Instant,
    sink: GuardedSink<K>,
    resizable: bool,
    /// A resize that waits for the display control channel.
    wanted: Option<(DesktopSize, u32)>,
    /// The size last asked of the server (at first the size it chose).
    requested: DesktopSize,
    clipboard: Box<dyn LocalClipboard>,
    clip_events: ClipEvents,
    clip: ClipState,
    /// The canvas has the focus: local text may be announced.
    focused: bool,
    /// Local text read at the last focus.
    local_text: Option<String>,
    /// We asked the server to shut down: its Terminate is no error.
    closing: bool,
    /// Fires when the task ends, also on a panic; keep it the last field.
    #[allow(dead_code)] // held for its Drop
    done: DropGuard,
}

impl Connected {
    /// Starts the session task; returns its handle. Fixed size (`resizable = false`):
    /// resizes are ignored, the webview only scales.
    pub fn run(
        self,
        sink: impl RdpSink,
        clipboard: Box<dyn LocalClipboard>,
        resizable: bool,
    ) -> RdpHandle {
        let size = self.size();
        let r = self.result;
        let stage = ActiveStageBuilder {
            static_channels: r.static_channels,
            user_channel_id: r.user_channel_id,
            io_channel_id: r.io_channel_id,
            message_channel_id: r.message_channel_id,
            share_id: r.share_id,
            compression_type: r.compression_type,
            enable_server_pointer: r.enable_server_pointer,
            pointer_software_rendering: r.pointer_software_rendering,
        }
        .build();
        let mut damage = Damage::default();
        damage.full(size);
        let done = CancellationToken::new();
        let session = Session {
            framed: self.framed,
            stage,
            image: DecodedImage::new(PixelFormat::RgbA32, size.width, size.height),
            size,
            input: Database::new(),
            activation: r.activation_factory,
            io_channel_id: r.io_channel_id,
            user_channel_id: r.user_channel_id,
            damage,
            credit: Credit::default(),
            next_flush: Instant::now(),
            sink: GuardedSink::new(sink),
            resizable,
            wanted: None,
            requested: size,
            clipboard,
            clip_events: self.clip,
            clip: ClipState::default(),
            focused: false,
            local_text: None,
            closing: false,
            done: done.clone().drop_guard(),
        };
        let (control_tx, control_rx) = unbounded_channel();
        let (input_tx, input_rx) = unbounded_channel();
        tokio::spawn(session.run(control_rx, input_rx));
        RdpHandle {
            control: control_tx,
            input: input_tx,
            done,
        }
    }
}

/// Makes sure `closed` is called once: when the session task unwinds from a panic, the
/// drop reports an internal error, so the tab does not stay "connected".
struct GuardedSink<K: RdpSink> {
    sink: K,
    closed: std::cell::Cell<bool>,
}

impl<K: RdpSink> GuardedSink<K> {
    fn new(sink: K) -> Self {
        Self {
            sink,
            closed: std::cell::Cell::new(false),
        }
    }

    fn closed(&self, why: Option<RdpError>) {
        self.closed.set(true);
        self.sink.closed(why);
    }
}

impl<K: RdpSink> std::ops::Deref for GuardedSink<K> {
    type Target = K;

    fn deref(&self) -> &K {
        &self.sink
    }
}

impl<K: RdpSink> Drop for GuardedSink<K> {
    fn drop(&mut self) {
        if !self.closed.get() {
            self.sink
                .closed(Some(RdpError::Protocol("internal error".into())));
        }
    }
}

impl<K: RdpSink> Session<K> {
    async fn run(
        mut self,
        mut control: UnboundedReceiver<Control>,
        mut input: UnboundedReceiver<Vec<InputEvent>>,
    ) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let why = loop {
            let event = next_event(&mut control, &mut input, &mut self.framed, &mut tick).await;
            let step = match event {
                Event::Control(Control::Close) | Event::HandleGone => {
                    self.shutdown().await;
                    Ok(Flow::Stop(None))
                }
                Event::Control(c) => self.on_control(c).await,
                Event::Server(Ok((action, frame))) => self.on_server(action, &frame).await,
                Event::Server(Err(_)) => Err(connection_lost()),
                Event::Input(batch) => self.on_input(batch, &mut input).await,
                Event::Tick => self.on_tick().await,
            };
            // Input that queued meanwhile, so a busy server never starves it.
            let step = match step {
                Ok(Flow::Continue) => self.on_input(Vec::new(), &mut input).await,
                other => other,
            };
            match step {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop(why)) => break why,
                Err(e) => break Some(e),
            }
            if Instant::now() >= self.next_flush {
                self.flush();
            }
        };
        // Drops the stream (and the SSH tunnel) before the webview hears about it.
        drop(self.framed);
        self.sink.closed(why);
    }

    async fn write(&mut self, bytes: Vec<u8>) -> Result<(), RdpError> {
        if bytes.is_empty() {
            return Ok(());
        }
        send(self.framed.write_all(&bytes))
            .await
            .map_err(|_| connection_lost())
    }

    async fn on_control(&mut self, control: Control) -> Result<Flow, RdpError> {
        match control {
            Control::Ack => {
                self.credit.ack();
                self.flush();
            }
            Control::Resize(size, scale) => {
                let clamped = clamp_size(u32::from(size.width), u32::from(size.height));
                if let (true, Some(size)) = (self.resizable, clamped) {
                    self.wanted = next_wanted(self.requested, size, clamp_scale(scale));
                    self.try_resize().await?;
                }
            }
            Control::Focus(locks) => {
                let sync =
                    ironrdp_input::synchronize_event(locks.scroll, locks.num, locks.caps, false);
                self.send_input(vec![sync]).await?;
                self.focused = true;
                self.local_text = match self.clipboard.get_text() {
                    Ok(text) => text,
                    Err(_) => {
                        self.clipboard_failed();
                        None
                    }
                };
                self.announce().await?;
            }
            Control::Blur => {
                self.focused = false;
                self.local_text = None;
                self.clip.last_announced = None;
                let events = self.input.release_all();
                self.send_input(events.to_vec()).await?;
            }
            Control::Close => {}
        }
        Ok(Flow::Continue)
    }

    /// Sends the wanted size once display control is ready.
    async fn try_resize(&mut self) -> Result<(), RdpError> {
        let Some((size, scale)) = self.wanted else {
            return Ok(());
        };
        let Some(encoded) = self.stage.encode_resize(
            u32::from(size.width),
            u32::from(size.height),
            Some(scale),
            None,
        ) else {
            return Ok(());
        };
        self.wanted = None;
        // Display control refused the size: drop the request, keep the session.
        let Ok(bytes) = encoded else {
            return Ok(());
        };
        self.requested = size;
        self.write(bytes).await
    }

    async fn on_tick(&mut self) -> Result<Flow, RdpError> {
        if self.wanted.is_some() {
            self.try_resize().await?;
        }
        Ok(Flow::Continue)
    }

    /// Sends a waiting desktop size, then a frame when the credit allows.
    fn flush(&mut self) {
        self.next_flush = Instant::now() + TICK;
        if let Some(size) = self.credit.take_size() {
            self.sink.send(encode_desktop_size(size));
            self.damage.full(size);
        }
        if self.credit.may_send_frame() && !self.damage.is_empty() {
            let rects = self.damage.take();
            self.sink
                .send(encode_frame(&rects, self.image.data(), self.image.stride()));
            self.credit.frame_sent();
        }
    }

    async fn on_input(
        &mut self,
        mut batch: Vec<InputEvent>,
        queue: &mut UnboundedReceiver<Vec<InputEvent>>,
    ) -> Result<Flow, RdpError> {
        while let Ok(more) = queue.try_recv() {
            batch.extend(more);
        }
        if batch.is_empty() {
            return Ok(Flow::Continue);
        }
        let operations: Vec<_> = coalesce(batch)
            .into_iter()
            .filter_map(InputEvent::operation)
            .collect();
        let events = self.input.apply(operations);
        self.send_input(events.to_vec()).await?;
        Ok(Flow::Continue)
    }

    async fn send_input(&mut self, events: Vec<FastPathInputEvent>) -> Result<(), RdpError> {
        if events.is_empty() {
            return Ok(());
        }
        let outputs = self
            .stage
            .process_fastpath_input(&mut self.image, &events)
            .map_err(RdpError::protocol)?;
        match self.outputs(outputs).await? {
            Flow::Continue => Ok(()),
            Flow::Stop(_) => Ok(()),
        }
    }

    async fn on_server(&mut self, action: Action, frame: &[u8]) -> Result<Flow, RdpError> {
        let received_at = self.framed.last_read_at();
        let outputs = self
            .stage
            .process(&mut self.image, action, frame, received_at)
            .map_err(RdpError::protocol)?;
        let flow = self.outputs(outputs).await?;
        if let Flow::Stop(_) = flow {
            return Ok(flow);
        }
        self.pump_clipboard().await?;
        // A busy server starves the tick (`next_event` is biased): retry here too.
        if self.wanted.is_some() {
            self.try_resize().await?;
        }
        Ok(flow)
    }

    async fn outputs(&mut self, outputs: Vec<ActiveStageOutput>) -> Result<Flow, RdpError> {
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(bytes) => self.write(bytes).await?,
                ActiveStageOutput::GraphicsUpdate(r) => {
                    if let Some(rect) =
                        Rect::from_inclusive(r.left, r.top, r.right, r.bottom, self.size)
                    {
                        self.damage.add(rect);
                    }
                }
                ActiveStageOutput::PointerDefault => self.sink.send(vec![MSG_CURSOR_DEFAULT]),
                ActiveStageOutput::PointerHidden => self.sink.send(vec![MSG_CURSOR_HIDDEN]),
                ActiveStageOutput::PointerBitmap(p) => self.sink.send(encode_cursor(
                    p.width,
                    p.height,
                    p.hotspot_x,
                    p.hotspot_y,
                    &p.bitmap_data,
                )),
                ActiveStageOutput::DeactivateAll => self.reactivate().await?,
                ActiveStageOutput::Terminate(reason) => {
                    let why = (!self.closing).then(|| RdpError::Ended(ended_reason(&reason)));
                    return Ok(Flow::Stop(why));
                }
                ActiveStageOutput::ServerRedirection(_) => {
                    return Err(RdpError::Protocol(
                        "the server redirects to another server, which Helix doesn't support"
                            .into(),
                    ));
                }
                _ => {}
            }
        }
        Ok(Flow::Continue)
    }

    /// The Deactivation-Reactivation Sequence (after a resize, or a server-side change):
    /// a new framebuffer, then type 2 and a full frame once the last frame is acked.
    async fn reactivate(&mut self) -> Result<(), RdpError> {
        tokio::time::timeout(REACTIVATE_WAIT, self.reactivation_sequence())
            .await
            .unwrap_or_else(|_| {
                Err(RdpError::Protocol(
                    "the server stopped answering while it changed the desktop".into(),
                ))
            })
    }

    async fn reactivation_sequence(&mut self) -> Result<(), RdpError> {
        let mut sequence = self.activation.create();
        let mut buf = WriteBuf::new();
        loop {
            let written = send(single_sequence_step_read(
                &mut self.framed,
                &mut sequence,
                &mut buf,
            ))
            .await
            .map_err(|e| from_connector(&e))?;
            if written.size().is_some() {
                let bytes = buf.filled().to_vec();
                self.write(bytes).await?;
            }
            match sequence.connection_activation_state() {
                ConnectionActivationState::Finalized {
                    desktop_size,
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                    ..
                } => {
                    if !self.stage.reactivate(
                        self.io_channel_id,
                        self.user_channel_id,
                        share_id,
                        enable_server_pointer,
                        pointer_software_rendering,
                        static_channel_chunk_size,
                    ) {
                        return Err(RdpError::Protocol(
                            "the server sent an invalid channel chunk size".into(),
                        ));
                    }
                    self.size = DesktopSize {
                        width: desktop_size.width,
                        height: desktop_size.height,
                    };
                    self.image = DecodedImage::new(
                        PixelFormat::RgbA32,
                        desktop_size.width,
                        desktop_size.height,
                    );
                    self.damage.clear();
                    self.credit.resized(self.size);
                    return Ok(());
                }
                ConnectionActivationState::Redirected { .. } => {
                    return Err(RdpError::Protocol(
                        "the server redirects to another server, which Helix doesn't support"
                            .into(),
                    ));
                }
                _ => {}
            }
        }
    }

    /// Reports the first clipboard failure once (type 6); the session goes on.
    fn clipboard_failed(&mut self) {
        if !self.clip.reported {
            self.clip.reported = true;
            self.sink.send(vec![MSG_CLIPBOARD_UNAVAILABLE]);
        }
    }

    /// Acts on what the clipboard channel queued. A clipboard failure skips only that
    /// action; only a lost connection ends the session.
    async fn pump_clipboard(&mut self) -> Result<(), RdpError> {
        let events: Vec<ClipEvent> = self
            .clip_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for event in events {
            match event {
                ClipEvent::RequestFormatList => {
                    // The format list is mandatory after Monitor Ready, even an empty one;
                    // before the channel is ready it carries the capabilities too.
                    self.clip.last_announced = None;
                    if !self.announce().await? {
                        self.clip_send(|c| c.initiate_copy(&[])).await?;
                    }
                }
                ClipEvent::Ready => {
                    self.clip.ready = true;
                    self.announce().await?;
                }
                ClipEvent::RemoteText => {
                    self.clip.remote_copied();
                    self.clip_send(|c| c.initiate_paste(ClipboardFormatId::CF_UNICODETEXT))
                        .await?;
                }
                ClipEvent::DataRequest(format) => {
                    let response = if self.focused {
                        match (&self.clip.last_announced, format) {
                            (Some(text), f) if f == ClipboardFormatId::CF_UNICODETEXT => {
                                OwnedFormatDataResponse::new_unicode_string(text)
                            }
                            _ => OwnedFormatDataResponse::new_error(),
                        }
                    } else {
                        OwnedFormatDataResponse::new_error()
                    };
                    self.clip_send(|c| c.submit_format_data(response)).await?;
                }
                ClipEvent::DataResponse(Some(text)) => {
                    if self.clipboard.set_text(&text).is_err() {
                        self.clipboard_failed();
                    }
                    self.clip.last_from_server = Some(text);
                }
                ClipEvent::DataResponse(None) => {}
            }
        }
        Ok(())
    }

    /// Runs one cliprdr action and sends what it made. A cliprdr error skips the action
    /// (reported once, type 6); only a failed write ends the session. Returns whether
    /// the messages went out.
    async fn clip_send(
        &mut self,
        action: impl FnOnce(&mut CliprdrClient) -> PduResult<SvcProcessorMessages<CliprdrClient>>,
    ) -> Result<bool, RdpError> {
        let messages = match self.stage.get_svc_processor_mut::<CliprdrClient>() {
            Some(cliprdr) => action(cliprdr).ok(),
            None => None,
        };
        let bytes = messages.and_then(|m| self.stage.process_svc_processor_messages(m).ok());
        let Some(bytes) = bytes else {
            self.clipboard_failed();
            return Ok(false);
        };
        self.write(bytes).await?;
        Ok(true)
    }

    /// Announces the local text when the canvas has the focus, the channel is ready and
    /// the echo guard lets it through. Returns whether a format list went out.
    async fn announce(&mut self) -> Result<bool, RdpError> {
        if !self.focused || !self.clip.ready {
            return Ok(false);
        }
        let Some(text) = self.local_text.clone() else {
            return Ok(false);
        };
        if !self.clip.should_announce(&text) {
            return Ok(false);
        }
        let formats = [ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)];
        let sent = self.clip_send(|c| c.initiate_copy(&formats)).await?;
        if sent {
            self.clip.last_announced = Some(text);
        }
        Ok(sent)
    }

    /// Asks the server to end the session, waits a moment, and gives up.
    async fn shutdown(&mut self) {
        self.closing = true;
        let Ok(outputs) = self.stage.graceful_shutdown() else {
            return;
        };
        for output in outputs {
            if let ActiveStageOutput::ResponseFrame(bytes) = output {
                let _ =
                    tokio::time::timeout(SHUTDOWN_WAIT, send(self.framed.write_all(&bytes))).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;
    use std::sync::{Arc, Mutex};

    use ironrdp_svc::StaticChannelSet;
    use tokio::io::AsyncReadExt as _;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::clipboard::ClipBackend;
    use crate::connect::{BoxStream, RdpParams, config};

    #[tokio::test]
    async fn control_goes_before_queued_input() {
        let (control_tx, mut control) = unbounded_channel();
        let (input_tx, mut input) = unbounded_channel();
        // Nothing arrives from the "server".
        let (client, _server) = tokio::io::duplex(64);
        let mut framed = RdpFramed::new(Box::new(client) as BoxStream);
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        tick.tick().await;
        input_tx
            .send(vec![InputEvent::Move { x: 1, y: 1 }])
            .unwrap();
        control_tx.send(Control::Ack).unwrap();
        let first = next_event(&mut control, &mut input, &mut framed, &mut tick).await;
        assert!(matches!(first, Event::Control(Control::Ack)));
        let second = next_event(&mut control, &mut input, &mut framed, &mut tick).await;
        assert!(matches!(second, Event::Input(_)));
        drop(control_tx);
        let third = next_event(&mut control, &mut input, &mut framed, &mut tick).await;
        assert!(matches!(third, Event::HandleGone));
    }

    fn size(width: u16, height: u16) -> DesktopSize {
        DesktopSize { width, height }
    }

    #[test]
    fn a_resize_back_to_the_asked_size_cancels_the_waiting_one() {
        let (a, b) = (size(1024, 768), size(1280, 800));
        // The server runs at A; the tab grows to B.
        assert_eq!(next_wanted(a, b, 100), Some((b, 100)));
        // B still waits for display control, and the tab returns to A: nothing to send.
        assert_eq!(next_wanted(a, a, 100), None);
        // B went out (not yet active), and the tab returns to A: ask for A again.
        assert_eq!(next_wanted(b, a, 125), Some((a, 125)));
    }

    type Sent = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Recorder(Sent);

    impl RdpSink for Recorder {
        fn send(&self, msg: Vec<u8>) {
            self.0.lock().unwrap().push(msg);
        }

        fn closed(&self, _: Option<RdpError>) {}
    }

    struct CloseRecorder(Arc<Mutex<Vec<Option<String>>>>);

    impl RdpSink for CloseRecorder {
        fn send(&self, _: Vec<u8>) {}

        fn closed(&self, why: Option<RdpError>) {
            self.0.lock().unwrap().push(why.map(|e| e.to_string()));
        }
    }

    #[test]
    fn a_panic_still_reports_the_session_as_closed() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let guarded = GuardedSink::new(CloseRecorder(calls.clone()));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guarded = guarded;
            panic!("boom");
        }));
        assert!(result.is_err());
        assert_eq!(
            *calls.lock().unwrap(),
            vec![Some("RDP error: internal error".to_string())]
        );
    }

    #[test]
    fn a_normal_close_is_reported_once() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let guarded = GuardedSink::new(CloseRecorder(calls.clone()));
        guarded.closed(None);
        drop(guarded);
        assert_eq!(*calls.lock().unwrap(), vec![None]);
    }

    struct NoClipboard;

    impl LocalClipboard for NoClipboard {
        fn get_text(&mut self) -> Result<Option<String>, crate::ClipboardError> {
            Ok(None)
        }

        fn set_text(&mut self, _: &str) -> Result<(), crate::ClipboardError> {
            Ok(())
        }
    }

    /// A session with only the clipboard channel (id 1004, not yet initialized).
    fn clipboard_session(stream: BoxStream) -> (Session<Recorder>, ClipEvents, Sent) {
        let events = ClipEvents::default();
        let mut channels = StaticChannelSet::new();
        channels.insert(CliprdrClient::new(Box::new(ClipBackend::new(
            events.clone(),
        ))));
        channels.attach_channel_id(TypeId::of::<CliprdrClient>(), 1004);
        let stage = ActiveStageBuilder {
            static_channels: channels,
            user_channel_id: 1002,
            io_channel_id: 1003,
            message_channel_id: None,
            share_id: 0,
            compression_type: None,
            enable_server_pointer: true,
            pointer_software_rendering: false,
        }
        .build();
        let p = RdpParams {
            server_name: "win11".to_string(),
            user: "jan".to_string(),
            domain: None,
            password: None,
            size: size(1024, 768),
            scale: 100,
            keyboard_layout: 0x0409,
        };
        let config = config(&p, "jan".to_string(), None, String::new());
        let sent = Sent::default();
        let session = Session {
            framed: RdpFramed::new(stream),
            stage,
            image: DecodedImage::new(PixelFormat::RgbA32, 1024, 768),
            size: size(1024, 768),
            input: Database::new(),
            activation: ConnectionActivationFactory::new(config, 1003, 1002),
            io_channel_id: 1003,
            user_channel_id: 1002,
            damage: Damage::default(),
            credit: Credit::default(),
            next_flush: Instant::now(),
            sink: GuardedSink::new(Recorder(sent.clone())),
            resizable: true,
            wanted: None,
            requested: size(1024, 768),
            clipboard: Box::new(NoClipboard),
            clip_events: events.clone(),
            clip: ClipState::default(),
            focused: true,
            local_text: Some("local".to_string()),
            closing: false,
            done: CancellationToken::new().drop_guard(),
        };
        (session, events, sent)
    }

    #[tokio::test]
    async fn a_cliprdr_error_skips_the_action_and_the_session_goes_on() {
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        let (mut session, events, sent) = clipboard_session(Box::new(client));

        // Before Monitor Ready cliprdr refuses to paste or to answer a paste.
        events.lock().unwrap().extend([
            ClipEvent::RemoteText,
            ClipEvent::DataRequest(ClipboardFormatId::CF_UNICODETEXT),
        ]);
        session.pump_clipboard().await.expect("the session goes on");
        assert_eq!(*sent.lock().unwrap(), vec![vec![MSG_CLIPBOARD_UNAVAILABLE]]);
        // A focus in that window announces nothing (the channel is not ready).
        assert!(!session.announce().await.expect("the session goes on"));

        // The channel still works: Monitor Ready gets the first format list.
        events
            .lock()
            .unwrap()
            .push_back(ClipEvent::RequestFormatList);
        session.pump_clipboard().await.expect("the session goes on");
        let mut buf = [0u8; 64];
        let n = tokio::time::timeout(Duration::from_secs(1), server.read(&mut buf))
            .await
            .expect("the format list")
            .unwrap();
        assert!(n > 0);
        assert_eq!(sent.lock().unwrap().len(), 1, "reported once");
    }

    #[tokio::test]
    async fn done_fires_after_the_goodbye_went_out() {
        let (client, mut server) = tokio::io::duplex(64 * 1024);
        let (mut session, _events, _sent) = clipboard_session(Box::new(client));
        let done = CancellationToken::new();
        session.done = done.clone().drop_guard();
        let (control_tx, control_rx) = unbounded_channel();
        let (_input_tx, input_rx) = unbounded_channel();
        tokio::spawn(session.run(control_rx, input_rx));

        control_tx.send(Control::Close).unwrap();
        tokio::time::timeout(Duration::from_secs(5), done.cancelled())
            .await
            .expect("the session signals that it is done");
        // The shutdown request reached the server before the signal.
        let mut buf = [0u8; 256];
        let n = tokio::time::timeout(Duration::from_secs(1), server.read(&mut buf))
            .await
            .expect("the shutdown request")
            .unwrap();
        assert!(n > 0);
    }
}
