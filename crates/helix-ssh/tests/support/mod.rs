//! In-process SSH server for integration tests: no Docker or system sshd needed. Besides
//! shells, exec and subsystems it does `direct-tcpip`, and remote forwards
//! (`tcpip-forward`, `cancel-tcpip-forward`, `forwarded-tcpip`): it listens on a free port
//! of its own for each requested port (see `Observed::listeners`).

#![allow(dead_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Response, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::{TcpListener, TcpStream};

pub const USER: &str = "alice";
pub const PASSWORD: &str = "hunter22";

#[derive(Clone, Default)]
pub struct ServerOptions {
    /// Reject the `password` method so clients must use keyboard-interactive.
    pub keyboard_interactive_only: bool,
    /// After the right password, send one more round without prompts (PAM does this).
    pub keyboard_interactive_extra_round: bool,
    /// Ask for a "Verification code" instead of a password.
    pub keyboard_interactive_otp: bool,
    /// Public key accepted for `USER`.
    pub authorized_key: Option<PublicKey>,
    /// The `connected_address` of `forwarded-tcpip` channels; `None`: the requested
    /// address (as OpenSSH 9.7 does). E.g. `127.0.0.1` for a forward on `localhost`.
    pub forward_reply_address: Option<String>,
    /// Right after accepting a `tcpip-forward`, open one `forwarded-tcpip` channel, send
    /// `early` and record the answer in `Observed::early_reply`.
    pub forward_open_early: bool,
    /// Never answer a `direct-tcpip` channel open (the reply handle is kept, so the
    /// channel stays pending).
    pub direct_tcpip_hang: bool,
}

/// What the server observed, for assertions.
#[derive(Default)]
pub struct Observed {
    pub window_changes: Vec<(u32, u32)>,
    /// Every keyboard-interactive answer the client sent.
    pub keyboard_interactive_answers: Vec<String>,
    pub connections: usize,
    /// Every command string received in an exec request.
    pub execs: Vec<String>,
    /// Number of channels the client closed.
    pub closed_channels: usize,
    /// CLOSE messages received per channel (a channel must see at most one).
    pub close_counts: std::collections::HashMap<ChannelId, usize>,
    /// Every `tcpip-forward` request (address, port), granted or not.
    pub forwards: Vec<(String, u32)>,
    /// Every `cancel-tcpip-forward` request (address, port).
    pub cancels: Vec<(String, u32)>,
    /// Where the server really listens for a granted forward, by requested port.
    pub listeners: HashMap<u32, SocketAddr>,
    /// What came back on the early channel (`forward_open_early`).
    pub early_reply: Option<Vec<u8>>,
    /// `forwarded-tcpip` channels the client refused.
    pub forwards_refused: usize,
    /// Signal requests and channel closes, in order: `"signal TERM"`, `"close"`.
    pub channel_requests: Vec<String>,
}

pub struct TestServer {
    pub port: u16,
    pub host_key: PublicKey,
    pub observed: Arc<Mutex<Observed>>,
    /// While set, `tcpip-forward` requests are refused.
    pub refuse_forwards: Arc<AtomicBool>,
    sessions: Arc<Mutex<Vec<server::Handle>>>,
}

impl TestServer {
    /// Disconnects every open connection, as a server restart would; new ones are
    /// accepted.
    pub async fn kick(&self) {
        let sessions: Vec<_> = self.sessions.lock().unwrap().drain(..).collect();
        for session in sessions {
            let _ = session
                .disconnect(
                    russh::Disconnect::ByApplication,
                    "restarting".into(),
                    String::new(),
                )
                .await;
        }
    }

    /// Where the server listens for the forward requested on `port`, once granted.
    pub async fn listener(&self, port: u32) -> SocketAddr {
        let observed = self.observed.clone();
        wait_for(move || observed.lock().unwrap().listeners.get(&port).copied()).await
    }
}

/// Polls `f` until it returns `Some` (at most 10 s): for effects that happen on the
/// server's side without a signal to await.
pub async fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not met within 10 s"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A TCP echo server on 127.0.0.1; returns its port.
pub async fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    port
}

/// A port on 127.0.0.1 where nothing listens.
pub async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

/// Starts a server with a host key derived from `seed` (same seed = same key).
pub async fn start(seed: u8, options: ServerOptions) -> TestServer {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]));
    let host_key = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::from_millis(1)),
        methods: MethodSet::from(
            &[
                MethodKind::Password,
                MethodKind::PublicKey,
                MethodKind::KeyboardInteractive,
            ][..],
        ),
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let observed = Arc::new(Mutex::new(Observed::default()));
    let shared = observed.clone();
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let refuse_forwards = Arc::new(AtomicBool::new(false));
    let (open_sessions, refuse) = (sessions.clone(), refuse_forwards.clone());
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            shared.lock().unwrap().connections += 1;
            let handler = Handler {
                options: options.clone(),
                observed: shared.clone(),
                shell: None,
                echo: Vec::new(),
                cat: std::collections::HashSet::new(),
                password_ok: false,
                refuse_forwards: refuse.clone(),
                forwards: HashMap::new(),
                held: Vec::new(),
            };
            if let Ok(session) = server::run_stream(config.clone(), socket, handler).await {
                open_sessions.lock().unwrap().push(session.handle());
                tokio::spawn(async move {
                    let _ = session.await;
                });
            }
        }
    });
    TestServer {
        port,
        host_key,
        observed,
        refuse_forwards,
        sessions,
    }
}

/// Aborts the task when dropped: a forward's listener ends with its session.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Opens a `forwarded-tcpip` channel for a connection to a forward and pipes the two.
async fn forward_connection(
    handle: server::Handle,
    observed: Arc<Mutex<Observed>>,
    reply_address: String,
    port: u32,
    mut tcp: TcpStream,
    peer: SocketAddr,
) {
    match handle
        .channel_open_forwarded_tcpip(
            reply_address,
            port,
            peer.ip().to_string(),
            peer.port().into(),
        )
        .await
    {
        Ok(channel) => {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
        }
        Err(_) => observed.lock().unwrap().forwards_refused += 1,
    }
}

/// Sends `early` on a fresh `forwarded-tcpip` channel and records what comes back.
async fn early_channel(
    handle: server::Handle,
    observed: Arc<Mutex<Observed>>,
    reply_address: String,
    port: u32,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Ok(channel) = handle
        .channel_open_forwarded_tcpip(reply_address, port, "127.0.0.1", 40000)
        .await
    else {
        observed.lock().unwrap().forwards_refused += 1;
        return;
    };
    let mut stream = channel.into_stream();
    let mut answer = [0u8; 5];
    if stream.write_all(b"early").await.is_ok() && stream.read_exact(&mut answer).await.is_ok() {
        observed.lock().unwrap().early_reply = Some(answer.to_vec());
    }
}

struct Handler {
    options: ServerOptions,
    observed: Arc<Mutex<Observed>>,
    shell: Option<ChannelId>,
    /// Channels running the `echo` subsystem: data is sent straight back.
    echo: Vec<ChannelId>,
    /// Channels running the `cat` exec: stdin is echoed to stdout, exit 0 at EOF.
    cat: std::collections::HashSet<ChannelId>,
    /// Keyboard-interactive: the password round has been passed.
    password_ok: bool,
    refuse_forwards: Arc<AtomicBool>,
    /// Granted remote forwards by (address, port): their listener tasks.
    forwards: HashMap<(String, u32), AbortOnDrop>,
    /// Reply handles of channel opens that are left unanswered on purpose.
    held: Vec<server::ChannelOpenHandle>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.options.keyboard_interactive_only {
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: false,
            });
        }
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let prompt = if self.options.keyboard_interactive_otp {
            "Verification code: "
        } else {
            "Password: "
        };
        let Some(answers) = response else {
            return Ok(Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed(prompt), false)]),
            });
        };
        let answers: Vec<String> = answers
            .map(|a| String::from_utf8_lossy(&a).into_owned())
            .collect();
        self.observed
            .lock()
            .unwrap()
            .keyboard_interactive_answers
            .extend(answers.iter().cloned());
        if self.password_ok {
            // The extra round: no prompts, empty answer list expected.
            return Ok(if answers.is_empty() {
                Auth::Accept
            } else {
                Auth::reject()
            });
        }
        if user != USER || answers.first().map(String::as_str) != Some(PASSWORD) {
            return Ok(Auth::reject());
        }
        if self.options.keyboard_interactive_extra_round {
            self.password_ok = true;
            return Ok(Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![]),
            });
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let allowed = self
            .options
            .authorized_key
            .as_ref()
            .is_some_and(|k| k.key_data() == key.public_key.key_data());
        Ok(if user == USER && allowed {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.shell = Some(channel);
        session.channel_success(channel)?;
        session.data(channel, b"welcome\r\n".to_vec())?;
        Ok(())
    }

    /// Records that the client closed a channel.
    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut o = self.observed.lock().unwrap();
        o.closed_channels += 1;
        *o.close_counts.entry(channel).or_default() += 1;
        o.channel_requests.push("close".into());
        Ok(())
    }

    /// Records a `signal` request (no process to signal here).
    async fn signal(
        &mut self,
        _channel: ChannelId,
        signal: russh::Sig,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let name = format!("{signal:?}");
        self.observed
            .lock()
            .unwrap()
            .channel_requests
            .push(format!("signal {name}"));
        Ok(())
    }

    /// `refuse*` is refused; `fail*` writes to stderr and exits 127; `hang*` does nothing; `interactive*`
    /// behaves like the shell; `cat*` echoes stdin to stdout and exits 0 at EOF; anything else
    /// echoes the command and exits 0.
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).into_owned();
        self.observed.lock().unwrap().execs.push(cmd.clone());
        if cmd.starts_with("refuse") {
            session.channel_failure(channel)?;
            return Ok(());
        }
        if cmd.starts_with("cat") {
            session.channel_success(channel)?;
            self.cat.insert(channel);
            return Ok(());
        }
        session.channel_success(channel)?;
        if cmd.starts_with("hang") {
            return Ok(());
        }
        if cmd.starts_with("interactive") {
            self.shell = Some(channel);
            return Ok(());
        }
        if cmd.starts_with("fail") {
            session.extended_data(channel, 1, b"nope\n".to_vec())?;
            session.exit_status_request(channel, 127)?;
        } else {
            session.data(channel, format!("{cmd}\n").into_bytes())?;
            session.exit_status_request(channel, 0)?;
        }
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    /// Offers one subsystem, `echo`; any other name is refused.
    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "echo" {
            self.echo.push(channel);
            session.channel_success(channel)?;
        } else {
            session.channel_failure(channel)?;
        }
        Ok(())
    }

    /// Echoes shell input; `exit` ends the shell with status 3.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.echo.contains(&channel) || self.cat.contains(&channel) {
            session.data(channel, data.to_vec())?;
            return Ok(());
        }
        // Only the shell channel: tunnel channels carry their own data (see direct-tcpip).
        if self.shell != Some(channel) {
            return Ok(());
        }
        if data == b"exit\r" {
            session.exit_status_request(channel, 3)?;
            session.eof(channel)?;
            session.close(channel)?;
        } else {
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }

    /// A `cat` channel ends at EOF of its stdin: exit 0, EOF and CLOSE.
    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.cat.remove(&channel) {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.observed
            .lock()
            .unwrap()
            .window_changes
            .push((cols, rows));
        Ok(())
    }

    /// Grants a remote forward unless `refuse_forwards` is set or it exists already. The
    /// server listens on a free port of its own (`Observed::listeners`).
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let requested = *port;
        self.observed
            .lock()
            .unwrap()
            .forwards
            .push((address.to_string(), requested));
        let key = (address.to_string(), requested);
        if self.refuse_forwards.load(Ordering::SeqCst) || self.forwards.contains_key(&key) {
            return Ok(false);
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = listener.local_addr().unwrap();
        let reply_address = self
            .options
            .forward_reply_address
            .clone()
            .unwrap_or_else(|| address.to_string());
        let handle = session.handle();
        if self.options.forward_open_early {
            // Opened at once: it may reach the client before the reply to the request.
            tokio::spawn(early_channel(
                handle.clone(),
                self.observed.clone(),
                reply_address.clone(),
                requested,
            ));
        }
        let observed = self.observed.clone();
        let task = tokio::spawn(async move {
            while let Ok((tcp, peer)) = listener.accept().await {
                tokio::spawn(forward_connection(
                    handle.clone(),
                    observed.clone(),
                    reply_address.clone(),
                    requested,
                    tcp,
                    peer,
                ));
            }
        });
        self.forwards.insert(key, AbortOnDrop(task));
        self.observed
            .lock()
            .unwrap()
            .listeners
            .insert(requested, local);
        Ok(true)
    }

    /// Stops a granted forward; the address must be spelled as it was requested.
    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let mut observed = self.observed.lock().unwrap();
        observed.cancels.push((address.to_string(), port));
        let removed = self.forwards.remove(&(address.to_string(), port)).is_some();
        if removed {
            observed.listeners.remove(&port);
        }
        Ok(removed)
    }

    /// Jump-host support: pipes the channel to `host:port`.
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.options.direct_tcpip_hang {
            self.held.push(reply);
            return Ok(());
        }
        match TcpStream::connect((host.to_string(), port as u16)).await {
            Ok(mut tcp) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }
}
