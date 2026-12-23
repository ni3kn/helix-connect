//! Text on the clipboard, both ways. IronRDP's cliprdr calls the backend inside
//! `ActiveStage::process`; the backend only queues what happened, and the session task
//! acts on it (it owns the channel and the local clipboard).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};

/// Text from the server larger than this (bytes of UTF-16) is ignored.
pub const MAX_TEXT_BYTES: usize = 1 << 20;

/// The local clipboard (arboard in Helix, a fake in tests).
pub trait LocalClipboard: Send + 'static {
    fn get_text(&mut self) -> Result<Option<String>, ClipboardError>;
    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ClipboardError(pub String);

/// What the server's clipboard channel asked for or told, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipEvent {
    /// The server's Monitor Ready: the mandatory first format list goes out (the
    /// channel is still initializing).
    RequestFormatList,
    /// The server accepted that list: the channel is ready, local text may be announced.
    Ready,
    /// The server copied text.
    RemoteText,
    /// The server pastes: it wants our text.
    DataRequest(ClipboardFormatId),
    /// The text the server copied (`None`: it failed or was too large).
    DataResponse(Option<String>),
}

pub(crate) type ClipEvents = Arc<Mutex<VecDeque<ClipEvent>>>;

#[derive(Debug)]
pub(crate) struct ClipBackend {
    events: ClipEvents,
}

impl ClipBackend {
    pub(crate) fn new(events: ClipEvents) -> Self {
        Self { events }
    }

    fn push(&self, event: ClipEvent) {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(event);
    }
}

ironrdp_core::impl_as_any!(ClipBackend);

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {
        self.push(ClipEvent::Ready);
    }

    fn on_request_format_list(&mut self) {
        self.push(ClipEvent::RequestFormatList);
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        if formats
            .iter()
            .any(|f| f.id() == ClipboardFormatId::CF_UNICODETEXT)
        {
            self.push(ClipEvent::RemoteText);
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.push(ClipEvent::DataRequest(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let text = (!response.is_error() && response.data().len() <= MAX_TEXT_BYTES)
            .then(|| response.to_unicode_string().ok())
            .flatten();
        self.push(ClipEvent::DataResponse(text));
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

/// The echo guard: what went where last.
#[derive(Debug, Default)]
pub(crate) struct ClipState {
    /// The channel is ready for a format list.
    pub ready: bool,
    /// The text the server copied last (and Helix put on the local clipboard).
    pub last_from_server: Option<String>,
    /// The local text Helix announced last; what a server paste gets.
    pub last_announced: Option<String>,
    /// A clipboard error was reported (message type 6) already.
    pub reported: bool,
}

impl ClipState {
    /// Whether local `text` is new to the server: not what it copied itself, and not
    /// what was announced already.
    pub fn should_announce(&self, text: &str) -> bool {
        self.last_from_server.as_deref() != Some(text)
            && self.last_announced.as_deref() != Some(text)
    }

    /// The server copied: it owns the clipboard now, so local text announced before
    /// is new to it again.
    pub fn remote_copied(&mut self) {
        self.last_announced = None;
    }
}

/// arboard, started on first use (it can fail on a headless Linux, and then only the
/// clipboard is unavailable). It stays alive with the session: on X11 the text Helix
/// set is only there while its owner lives.
#[derive(Default)]
pub struct ArboardClipboard {
    inner: Option<arboard::Clipboard>,
}

impl ArboardClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        if self.inner.is_none() {
            let clipboard = arboard::Clipboard::new().map_err(|e| ClipboardError(e.to_string()))?;
            self.inner = Some(clipboard);
        }
        Ok(self.inner.as_mut().expect("set above"))
    }
}

impl LocalClipboard for ArboardClipboard {
    fn get_text(&mut self) -> Result<Option<String>, ClipboardError> {
        match self.clipboard()?.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(ClipboardError(e.to_string())),
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.clipboard()?
            .set_text(text)
            .map_err(|e| ClipboardError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_skips_echoes_and_repeats() {
        let mut state = ClipState::default();
        assert!(state.should_announce("hello"));
        state.last_announced = Some("hello".into());
        assert!(!state.should_announce("hello"), "announced already");
        state.last_from_server = Some("from server".into());
        assert!(!state.should_announce("from server"), "an echo");
        assert!(state.should_announce("new"));
    }

    #[test]
    fn local_text_is_announced_again_after_a_remote_copy() {
        let mut state = ClipState::default();
        // Local copy A, focus: announced.
        assert!(state.should_announce("A"));
        state.last_announced = Some("A".into());
        // The server copies B; Helix puts B on the local clipboard.
        state.remote_copied();
        state.last_from_server = Some("B".into());
        // Local copy A again, focus: the server must hear about A again.
        assert!(state.should_announce("A"));
        assert!(!state.should_announce("B"), "still an echo");
    }

    #[test]
    fn monitor_ready_asks_for_the_first_list_and_is_not_ready_yet() {
        let events = ClipEvents::default();
        let mut backend = ClipBackend::new(events.clone());
        backend.on_request_format_list();
        backend.on_ready();
        let queued: Vec<ClipEvent> = events.lock().unwrap().drain(..).collect();
        assert_eq!(queued, vec![ClipEvent::RequestFormatList, ClipEvent::Ready]);
    }

    #[test]
    fn the_backend_queues_in_order() {
        let events = ClipEvents::default();
        let mut backend = ClipBackend::new(events.clone());
        backend.on_ready();
        backend.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::new(1))]);
        backend.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        backend.on_format_data_request(FormatDataRequest {
            format: ClipboardFormatId::CF_UNICODETEXT,
        });
        backend.on_format_data_response(FormatDataResponse::new_unicode_string("hé"));
        backend.on_format_data_response(FormatDataResponse::new_error());
        let queued: Vec<ClipEvent> = events.lock().unwrap().drain(..).collect();
        assert_eq!(
            queued,
            vec![
                ClipEvent::Ready,
                ClipEvent::RemoteText,
                ClipEvent::DataRequest(ClipboardFormatId::CF_UNICODETEXT),
                ClipEvent::DataResponse(Some("hé".into())),
                ClipEvent::DataResponse(None),
            ]
        );
    }

    #[test]
    fn too_much_text_is_ignored() {
        let events = ClipEvents::default();
        let mut backend = ClipBackend::new(events.clone());
        let big = "x".repeat(MAX_TEXT_BYTES);
        backend.on_format_data_response(FormatDataResponse::new_unicode_string(&big));
        assert_eq!(
            events.lock().unwrap().pop_front(),
            Some(ClipEvent::DataResponse(None))
        );
    }
}
