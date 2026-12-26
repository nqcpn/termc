//! Async SSH session backend built on `russh` 0.67.
//!
//! [`SshSession`] implements [`SessionBackend`]. [`SshSession::connect`]
//! returns immediately (it never blocks the UI): a task spawned on the
//! supplied Tokio runtime handle performs the TCP connect, host-key
//! verification, authentication, PTY/shell setup and then runs the channel
//! I/O loop, reporting progress and output through [`SessionEvent`].
//!
//! Host-key trust is delegated to a [`HostKeyStore`] so this module stays
//! decoupled from any particular `known_hosts` persistence layer.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use parking_lot::Mutex as ParkMutex;
use russh::client::{self, AuthResult, Handle};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKeyBase64};
use russh::{ChannelMsg, Disconnect, Pty};
use tokio::sync::mpsc as tokio_mpsc;

use super::{HostKeyPrompt, PtySize, SessionBackend, SessionEvent};

/// Terminal type requested for the remote PTY.
const TERM: &str = "xterm-256color";
/// How long a `close()` initiated by the user waits for the graceful channel
/// shutdown (EOF + disconnect) before giving up on it.
const CLOSE_GRACE: Duration = Duration::from_millis(500);

/// Credentials used to authenticate an [`SshSession`].
#[derive(Debug, Clone)]
pub enum SshAuth {
    /// Password authentication, with keyboard-interactive fallback.
    Password(String),
    /// Public-key authentication from a private key file on disk.
    PrivateKey {
        key_path: PathBuf,
        passphrase: Option<String>,
    },
}

/// Connection parameters for [`SshSession::connect`].
#[derive(Debug, Clone)]
pub struct SshConnectParams {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: SshAuth,
    /// Interval between keepalive probes, in seconds. `0` disables keepalives.
    pub keepalive_secs: u64,
}

/// Result of checking a server host key against the known-hosts store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyDecision {
    /// The presented key matches a stored key for this host/port.
    Trusted,
    /// No key is stored for this host/port yet.
    Unknown,
    /// A key is stored but it differs from the presented key.
    Mismatch { expected_fingerprint: String },
}

/// Storage and trust policy for SSH server host keys.
///
/// Implementations should be cheap and non-blocking: `check` runs on the
/// connection's async task while the initial key exchange is in progress.
pub trait HostKeyStore: Send + Sync {
    /// Classify a presented host key.
    ///
    /// `key_base64` is the OpenSSH base64 key blob (no algorithm prefix) and
    /// `fingerprint` is its SHA-256 fingerprint formatted as `SHA256:...`.
    fn check(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_base64: &str,
        fingerprint: &str,
    ) -> HostKeyDecision;

    /// Persist a newly trusted host key.
    fn trust(&self, host: &str, port: u16, algorithm: &str, key_base64: &str)
    -> Result<(), String>;
}

/// Extracted wire representation of a server host key (or certificate).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostKeyInfo {
    /// SSH public key algorithm name, e.g. `ssh-ed25519`.
    algorithm: String,
    /// Base64-encoded OpenSSH public key blob (the part that follows the
    /// algorithm name in an `authorized_keys`/`known_hosts` line).
    key_base64: String,
    /// SHA-256 fingerprint formatted as `SHA256:<base64>`.
    fingerprint: String,
}

impl HostKeyInfo {
    /// Extract the algorithm, key blob and fingerprint from a server key.
    ///
    /// For certificates the fingerprint and blob are those of the
    /// certificate's embedded public key; the wire algorithm still reflects
    /// the certificate algorithm so a certificate is not mistaken for the
    /// bare key.
    fn from_server_key(key: &keys::PublicKeyOrCertificate) -> Self {
        let public_key = key.public_key();
        Self {
            algorithm: public_key.algorithm().as_str().to_owned(),
            key_base64: public_key.public_key_base64(),
            fingerprint: public_key.fingerprint(HashAlg::Sha256).to_string(),
        }
    }
}

/// `russh::client::Handler` that verifies the server host key through a
/// [`HostKeyStore`], prompting the UI when the key is unknown or has changed.
pub struct SshClientHandler {
    host: String,
    port: u16,
    host_keys: Arc<dyn HostKeyStore>,
    event_tx: Sender<SessionEvent>,
    on_event: Arc<dyn Fn() + Send + Sync>,
}

impl SshClientHandler {
    async fn verify_server_key(&mut self, presented: &keys::PublicKeyOrCertificate) -> bool {
        let info = HostKeyInfo::from_server_key(presented);
        let decision = self.host_keys.check(
            &self.host,
            self.port,
            &info.algorithm,
            &info.key_base64,
            &info.fingerprint,
        );

        match decision {
            HostKeyDecision::Trusted => {
                log::debug!(
                    "trusted host key {}:{} {} {}",
                    self.host,
                    self.port,
                    info.algorithm,
                    info.fingerprint
                );
                true
            }
            HostKeyDecision::Unknown => {
                let (is_mismatch, expected) = (false, None);
                self.prompt_and_wait(&info, is_mismatch, expected).await
            }
            HostKeyDecision::Mismatch {
                expected_fingerprint,
            } => {
                let (is_mismatch, expected) = (true, Some(expected_fingerprint));
                self.prompt_and_wait(&info, is_mismatch, expected).await
            }
        }
    }

    async fn prompt_and_wait(
        &mut self,
        info: &HostKeyInfo,
        is_mismatch: bool,
        expected_fingerprint: Option<String>,
    ) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let prompt = HostKeyPrompt::new(
            self.host.clone(),
            self.port,
            info.algorithm.clone(),
            info.fingerprint.clone(),
            is_mismatch,
            expected_fingerprint,
            move |trust| {
                // `send` fails only if the connect task was cancelled, in
                // which case nobody is waiting for the answer.
                let _ = tx.send(trust);
            },
        );
        let _ = self.event_tx.send(SessionEvent::HostKeyPrompt(prompt));
        (self.on_event)();

        // Dropped-unanswered prompts call the responder with `false` in their
        // `Drop`, so a dropped tab/UI resolves here as a rejection too.
        let accepted = rx.await.unwrap_or(false);
        if accepted
            && let Err(err) =
                self.host_keys
                    .trust(&self.host, self.port, &info.algorithm, &info.key_base64)
        {
            log::warn!(
                "failed to persist trusted host key for {}:{}: {err}",
                self.host,
                self.port
            );
        }
        accepted
    }
}

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(self.verify_server_key(server_public_key).await)
    }
}

/// Commands sent from the synchronous `SessionBackend` API to the async task.
#[derive(Debug)]
enum SshCommand {
    Write(Vec<u8>),
    Resize(PtySize),
    Close,
}

/// What the I/O loop should do after handling a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandOutcome {
    Continue,
    Break,
}

/// Async `russh`-backed SSH terminal session.
///
/// The `SessionBackend` methods are synchronous and non-blocking: input,
/// resize and close requests are forwarded over a Tokio unbounded channel to
/// the task that owns the russh channel, while status/output/exit events
/// flow back through a `std::sync::mpsc` queue drained by
/// [`SessionBackend::try_recv`].
pub struct SshSession {
    rx: ParkMutex<Receiver<SessionEvent>>,
    cmd_tx: tokio_mpsc::UnboundedSender<SshCommand>,
    alive: Arc<AtomicBool>,
    /// Shared handle to the authenticated russh client, exposed via
    /// [`SshSession::client_handle`] so other features (e.g. SFTP) can reuse
    /// the exact same SSH connection.
    client_handle: Arc<ParkMutex<Option<Arc<Handle<SshClientHandler>>>>>,
}

impl SshSession {
    /// Start connecting and return a session handle immediately.
    ///
    /// The TCP connect, key exchange, host-key check, authentication and
    /// shell-channel setup run on a task spawned onto `runtime`. A
    /// `SessionEvent::Status` is pushed (and `on_event` invoked) before this
    /// function returns, so the UI can render progress without waiting.
    pub fn connect(
        params: SshConnectParams,
        size: PtySize,
        host_keys: Arc<dyn HostKeyStore>,
        runtime: &tokio::runtime::Handle,
        on_event: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (event_tx, event_rx) = mpsc::channel::<SessionEvent>();
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel::<SshCommand>();
        let alive = Arc::new(AtomicBool::new(true));
        let client_handle: Arc<ParkMutex<Option<Arc<Handle<SshClientHandler>>>>> =
            Arc::new(ParkMutex::new(None));

        let _ = event_tx.send(SessionEvent::Status(
            crate::i18n::t!(
                "app.terminal.connecting_to",
                host = params.host,
                port = params.port
            )
            .into_owned(),
        ));
        on_event();

        let task = SshSessionTask {
            params,
            size,
            host_keys,
            event_tx,
            on_event,
            cmd_rx: Some(cmd_rx),
            alive: Arc::clone(&alive),
            client_handle: Arc::clone(&client_handle),
            exit_code: None,
        };
        runtime.spawn(task.run());

        Self {
            rx: ParkMutex::new(event_rx),
            cmd_tx,
            alive,
            client_handle,
        }
    }

    /// The authenticated russh client handle once the connection and shell
    /// channel are up; `None` while connecting, after exiting, or on error.
    ///
    /// Used to reuse the authenticated connection (e.g. for SFTP channels).
    pub fn client_handle(&self) -> Option<Arc<Handle<SshClientHandler>>> {
        self.client_handle.lock().clone()
    }
}

impl std::fmt::Debug for SshSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshSession")
            .field("alive", &self.is_alive())
            .field("connected", &self.client_handle.lock().is_some())
            .finish()
    }
}

impl SessionBackend for SshSession {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "SSH session is closed",
            ));
        }
        self.cmd_tx
            .send(SshCommand::Write(data.to_vec()))
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "SSH session task has exited",
                )
            })
    }

    fn resize(&self, size: PtySize) -> std::io::Result<()> {
        if self.alive.load(Ordering::Acquire) {
            // Best-effort: a session that is shutting down simply ignores it.
            let _ = self.cmd_tx.send(SshCommand::Resize(size));
        }
        Ok(())
    }

    fn try_recv(&self) -> Option<SessionEvent> {
        self.rx.lock().try_recv().ok()
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn close(&self) {
        self.alive.store(false, Ordering::Release);
        self.client_handle.lock().take();
        let _ = self.cmd_tx.send(SshCommand::Close);
    }

    fn ssh_client_handle(&self) -> Option<Arc<Handle<SshClientHandler>>> {
        self.client_handle()
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Spawned task that owns the connection, the channel and the command queue.
struct SshSessionTask {
    params: SshConnectParams,
    size: PtySize,
    host_keys: Arc<dyn HostKeyStore>,
    event_tx: Sender<SessionEvent>,
    on_event: Arc<dyn Fn() + Send + Sync>,
    /// Taken once the connection is running so the I/O loop can use it.
    cmd_rx: Option<tokio_mpsc::UnboundedReceiver<SshCommand>>,
    alive: Arc<AtomicBool>,
    client_handle: Arc<ParkMutex<Option<Arc<Handle<SshClientHandler>>>>>,
    /// Exit status reported by the remote process, if the channel loop saw one.
    exit_code: Option<u32>,
}

impl SshSessionTask {
    fn emit(&self, event: SessionEvent) {
        let _ = self.event_tx.send(event);
        (self.on_event)();
    }

    /// Full connection lifecycle. Never panics; every failure is reported as
    /// `SessionEvent::Error` followed by `SessionEvent::Exited(None)`.
    async fn run(mut self) {
        let outcome = self.connect_and_run().await;
        if let Err(err) = outcome
            && self.is_still_alive()
        {
            self.emit(SessionEvent::Error(err));
        }
        self.client_handle.lock().take();
        self.alive.store(false, Ordering::Release);
        let exit_code = self.exit_code.take();
        self.emit(SessionEvent::Exited(exit_code));
    }

    fn is_still_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    async fn connect_and_run(&mut self) -> Result<(), String> {
        if !self.is_still_alive() {
            return Ok(());
        }

        // `client::Config` is `#[non_exhaustive]`, so start from `Default` and
        // override fields rather than using a struct literal.
        let mut config = client::Config::default();
        config.keepalive_interval = (self.params.keepalive_secs > 0)
            .then(|| Duration::from_secs(self.params.keepalive_secs));
        config.keepalive_max = 3;
        // Keep the connection alive across long idle periods; russh's default
        // `inactivity_timeout` is `None`, so nothing times out on its own.
        config.inactivity_timeout = None;

        let handler = SshClientHandler {
            host: self.params.host.clone(),
            port: self.params.port,
            host_keys: Arc::clone(&self.host_keys),
            event_tx: self.event_tx.clone(),
            on_event: Arc::clone(&self.on_event),
        };

        let mut session = client::connect(
            Arc::new(config),
            (self.params.host.as_str(), self.params.port),
            handler,
        )
        .await
        .map_err(|err| {
            format!(
                "SSH connect to {}:{} failed: {err}",
                self.params.host, self.params.port
            )
        })?;

        if !self.is_still_alive() {
            // Closed while connecting: hang up politely and stop.
            let _ = session
                .disconnect(Disconnect::ByApplication, "", "en")
                .await;
            return Ok(());
        }

        self.emit(SessionEvent::Status(
            crate::i18n::t!(
                "app.terminal.authenticating_as",
                user = self.params.username
            )
            .into_owned(),
        ));
        self.authenticate(&mut session).await?;

        if !self.is_still_alive() {
            let _ = session
                .disconnect(Disconnect::ByApplication, "", "en")
                .await;
            return Ok(());
        }

        let channel = self.open_shell_channel(&session).await?;

        // Publish the authenticated client for reuse (e.g. SFTP) and mark the
        // session connected.
        let session = Arc::new(session);
        self.client_handle.lock().replace(Arc::clone(&session));
        self.emit(SessionEvent::Connected);

        self.run_channel_loop(session, channel).await;
        Ok(())
    }

    async fn authenticate(&self, session: &mut Handle<SshClientHandler>) -> Result<(), String> {
        let username = self.params.username.clone();
        match &self.params.auth {
            SshAuth::Password(password) => {
                match session
                    .authenticate_password(username.clone(), password.clone())
                    .await
                {
                    Ok(AuthResult::Success) => return Ok(()),
                    Ok(AuthResult::Failure { .. }) => {
                        log::debug!(
                            "password authentication rejected for {username}; trying keyboard-interactive"
                        );
                    }
                    Err(err) => return Err(format!("password authentication failed: {err}")),
                }
                self.authenticate_keyboard_interactive(session, password)
                    .await
            }
            SshAuth::PrivateKey {
                key_path,
                passphrase,
            } => {
                let key =
                    keys::load_secret_key(key_path, passphrase.as_deref()).map_err(|err| {
                        format!("failed to load private key {}: {err}", key_path.display())
                    })?;
                let hash_alg = if key.algorithm().is_rsa() {
                    // `best_supported_rsa_hash` returns `Ok(Some(None))` when
                    // the server supports rsa-sha2-* but with no preference
                    // beyond legacy ssh-rsa (SHA-1); `None` when the extension
                    // isn't supported at all. In both cases `None` lets russh
                    // pick its default; we only adopt an explicit choice.
                    session
                        .best_supported_rsa_hash()
                        .await
                        .map_err(|err| format!("failed to negotiate RSA hash: {err}"))?
                        .flatten()
                } else {
                    None
                };
                let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
                match session.authenticate_publickey(username, key).await {
                    Ok(AuthResult::Success) => Ok(()),
                    Ok(AuthResult::Failure { .. }) => {
                        Err("public key authentication rejected by server".to_owned())
                    }
                    Err(err) => Err(format!("public key authentication failed: {err}")),
                }
            }
        }
    }

    /// Keyboard-interactive fallback for password auth: answer every prompt
    /// with the password, one round at a time.
    async fn authenticate_keyboard_interactive(
        &self,
        session: &mut Handle<SshClientHandler>,
        password: &str,
    ) -> Result<(), String> {
        let mut response = session
            .authenticate_keyboard_interactive_start(self.params.username.clone(), None::<String>)
            .await
            .map_err(|err| format!("keyboard-interactive authentication failed: {err}"))?;
        loop {
            match response {
                client::KeyboardInteractiveAuthResponse::Success => return Ok(()),
                client::KeyboardInteractiveAuthResponse::Failure { .. } => {
                    return Err(format!(
                        "SSH authentication failed for username {}",
                        self.params.username
                    ));
                }
                client::KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    if prompts.is_empty() {
                        // Some servers send a bare info request to probe
                        // support; answer with an empty response once.
                        response = session
                            .authenticate_keyboard_interactive_respond(Vec::new())
                            .await
                            .map_err(|err| {
                                format!("keyboard-interactive response failed: {err}")
                            })?;
                        continue;
                    }
                    let answers = prompts
                        .iter()
                        .map(|_| password.to_owned())
                        .collect::<Vec<_>>();
                    response = session
                        .authenticate_keyboard_interactive_respond(answers)
                        .await
                        .map_err(|err| format!("keyboard-interactive response failed: {err}"))?;
                }
            }
        }
    }

    /// Open a session channel, request an `xterm-256color` PTY and start the
    /// user's login shell.
    async fn open_shell_channel(
        &self,
        session: &Handle<SshClientHandler>,
    ) -> Result<russh::Channel<client::Msg>, String> {
        let channel = session
            .channel_open_session()
            .await
            .map_err(|err| format!("failed to open SSH session channel: {err}"))?;
        channel
            .request_pty(
                false,
                TERM,
                self.size.cols as u32,
                self.size.rows as u32,
                0,
                0,
                &[] as &[(Pty, u32)],
            )
            .await
            .map_err(|err| format!("failed to request PTY: {err}"))?;
        channel
            .request_shell(false)
            .await
            .map_err(|err| format!("failed to start remote shell: {err}"))?;
        Ok(channel)
    }

    /// Pump channel output into `SessionEvent::Output` and forward
    /// write/resize/close commands into the russh channel.
    ///
    /// The channel is split into a read half (`wait` needs `&mut`) and a
    /// write half (methods take `&self`), so the `select!` can await both
    /// output and pending input without a lock held across the wait.
    async fn run_channel_loop(
        &mut self,
        session: Arc<Handle<SshClientHandler>>,
        channel: russh::Channel<client::Msg>,
    ) {
        let (mut read_half, write_half) = channel.split();
        let Some(mut cmd_rx) = self.cmd_rx.take() else {
            return;
        };

        loop {
            tokio::select! {
                msg = read_half.wait() => {
                    match msg {
                        Some(ChannelMsg::Data { data })
                        | Some(ChannelMsg::ExtendedData { data, .. }) => {
                            self.emit(SessionEvent::Output(data.to_vec()));
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            self.exit_code = Some(exit_status);
                        }
                        Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => break,
                        Some(_) => {
                            // WindowAdjusted, OpenFailure, etc.: not surfaced.
                        }
                    }
                }
                cmd = cmd_rx.recv() => {
                    if self
                        .handle_command(cmd, &write_half, &session)
                        .await
                        == CommandOutcome::Break
                    {
                        break;
                    }
                }
            }
        }
    }

    /// Apply one command from the synchronous API to the channel's write half.
    async fn handle_command(
        &mut self,
        cmd: Option<SshCommand>,
        write_half: &russh::ChannelWriteHalf<client::Msg>,
        session: &Handle<SshClientHandler>,
    ) -> CommandOutcome {
        match cmd {
            Some(SshCommand::Write(bytes)) => {
                if let Err(err) = write_half.data(&bytes[..]).await {
                    let msg = format!("failed to send input to SSH channel: {err}");
                    self.emit(SessionEvent::Error(msg));
                    return CommandOutcome::Break;
                }
                CommandOutcome::Continue
            }
            Some(SshCommand::Resize(size)) => {
                let _ = write_half
                    .window_change(size.cols as u32, size.rows as u32, 0, 0)
                    .await;
                CommandOutcome::Continue
            }
            Some(SshCommand::Close) | None => {
                let _ = write_half.eof().await;
                let _ = write_half.close().await;
                // Best-effort graceful disconnect; bounded so a dead peer
                // cannot stall the task's exit.
                let _ = tokio::time::timeout(
                    CLOSE_GRACE,
                    session.disconnect(Disconnect::ByApplication, "", "en"),
                )
                .await;
                CommandOutcome::Break
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Fixed `HostKeyStore` used to verify host-key plumbing.
    struct StubStore {
        decision: HostKeyDecision,
        trusted: ParkMutex<Vec<(String, u16, String, String)>>,
    }

    impl HostKeyStore for StubStore {
        fn check(
            &self,
            _host: &str,
            _port: u16,
            _algorithm: &str,
            _key_base64: &str,
            _fingerprint: &str,
        ) -> HostKeyDecision {
            self.decision.clone()
        }

        fn trust(
            &self,
            host: &str,
            port: u16,
            algorithm: &str,
            key_base64: &str,
        ) -> Result<(), String> {
            self.trusted.lock().push((
                host.to_owned(),
                port,
                algorithm.to_owned(),
                key_base64.to_owned(),
            ));
            Ok(())
        }
    }

    impl StubStore {
        fn new(decision: HostKeyDecision) -> Arc<Self> {
            Arc::new(Self {
                decision,
                trusted: ParkMutex::new(Vec::new()),
            })
        }
    }

    /// A TCP port on localhost with nothing listening: bind an ephemeral port
    /// and drop the listener so connect gets an immediate refusal.
    fn closed_localhost_port() -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        port
    }

    fn test_params(port: u16) -> SshConnectParams {
        SshConnectParams {
            host: "127.0.0.1".to_owned(),
            port,
            username: "tester".to_owned(),
            auth: SshAuth::Password("secret".to_owned()),
            keepalive_secs: 0,
        }
    }

    /// Drain events until the queue stays empty for a short settle window or
    /// `Exited` is seen.
    fn collect_until_exit<S: SessionBackend>(session: &S, deadline: Duration) -> Vec<SessionEvent> {
        let start = Instant::now();
        let mut events = Vec::new();
        let mut saw_exit = false;
        while start.elapsed() < deadline && !saw_exit {
            while let Some(ev) = session.try_recv() {
                if matches!(ev, SessionEvent::Exited(_)) {
                    saw_exit = true;
                }
                events.push(ev);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        events
    }

    #[test]
    fn connecting_to_closed_port_emits_status_error_exited() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let port = closed_localhost_port();
        let store = StubStore::new(HostKeyDecision::Unknown);
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let wake_tx = std::sync::Mutex::new(wake_tx);
        let on_event = Arc::new(move || {
            let _ = wake_tx.lock().map(|tx| tx.send(()));
        });

        // `connect` returns immediately and has already queued a Status event.
        let session = SshSession::connect(
            test_params(port),
            PtySize::default(),
            store,
            runtime.handle(),
            on_event,
        );
        assert!(
            wake_rx.try_recv().is_ok(),
            "connect must invoke on_event synchronously for the initial Status"
        );
        let first = session.try_recv().expect("initial status event");
        match first {
            SessionEvent::Status(msg) => {
                assert!(msg.contains("Connecting"), "unexpected status: {msg}");
                assert!(msg.contains(&port.to_string()), "status lacks port: {msg}");
            }
            other => panic!("expected Status first, got {other:?}"),
        }

        let events = collect_until_exit(&session, Duration::from_secs(5));
        assert!(
            events.iter().any(|e| matches!(e, SessionEvent::Error(_))),
            "expected an Error event for a refused connection, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, SessionEvent::Exited(_))),
            "expected an Exited event after the error, got {events:?}"
        );
        // The connection task must have flipped `alive` off by the time it
        // announced `Exited`.
        assert!(!session.is_alive(), "session must be not-alive after exit");
        assert!(session.client_handle().is_none(), "no handle after failure");
        // `on_event` was invoked again by the task for its events.
        assert!(
            wake_rx.try_iter().count() > 0,
            "on_event must be invoked for task-emitted events"
        );
        // Writing to a dead session is a broken pipe, not a panic.
        assert!(session.write(b"x").is_err());
        assert!(session.resize(PtySize::default()).is_ok());
    }

    #[test]
    fn close_while_connecting_is_clean() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        // A non-routable TEST-NET address so the TCP connect stalls instead of
        // being refused, keeping the task busy in "connecting" state.
        let params = SshConnectParams {
            host: "192.0.2.1".to_owned(),
            port: 22,
            username: "tester".to_owned(),
            auth: SshAuth::Password("pw".to_owned()),
            keepalive_secs: 0,
        };
        let store = StubStore::new(HostKeyDecision::Trusted);
        let session = SshSession::connect(
            params,
            PtySize::default(),
            store,
            runtime.handle(),
            Arc::new(|| {}),
        );
        assert!(session.is_alive());
        session.close();
        assert!(!session.is_alive(), "close() must mark the session dead");
        // Closing twice and dropping must not panic.
        session.close();
        drop(session);
    }

    #[test]
    fn close_is_idempotent_and_blocks_writes() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let port = closed_localhost_port();
        let store = StubStore::new(HostKeyDecision::Unknown);
        let session = SshSession::connect(
            test_params(port),
            PtySize::default(),
            store,
            runtime.handle(),
            Arc::new(|| {}),
        );
        session.close();
        assert!(!session.is_alive());
        assert_eq!(
            session.write(b"hello").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        assert!(
            session
                .resize(PtySize {
                    cols: 100,
                    rows: 40
                })
                .is_ok()
        );
        session.close();
    }

    #[test]
    fn extract_host_key_from_generated_public_key() {
        // Deterministic Ed25519 public key (no RNG needed): the example key
        // from ssh-key's own fingerprint test.
        let key = keys::parse_public_key_base64(
            "AAAAC3NzaC1lZDI1NTE5AAAAILagOJFgwaMNhBWQINinKOXmqS4Gh5NgxgriXwdOoINJ",
        )
        .expect("parse ed25519 public key");
        let presented: keys::PublicKeyOrCertificate = key.into();
        let info = HostKeyInfo::from_server_key(&presented);

        assert_eq!(info.algorithm, "ssh-ed25519");
        assert!(!info.key_base64.is_empty());
        // The blob is valid base64 and round-trips back to the same key.
        let reparsed = keys::parse_public_key_base64(&info.key_base64)
            .expect("extracted key_base64 must be valid OpenSSH base64");
        assert_eq!(reparsed.key_data(), presented.public_key().key_data());
        assert!(
            info.fingerprint.starts_with("SHA256:"),
            "fingerprint must be SHA256-prefixed, got {}",
            info.fingerprint
        );
        assert!(
            info.fingerprint.len() > "SHA256:".len(),
            "fingerprint must be non-empty"
        );
        assert_eq!(
            info.fingerprint, "SHA256:ldyiXa1JQakitNU5tErauu8DvWQ1dZ7aXu+rm7KQuog",
            "SHA-256 fingerprint must match ssh-key's own computation"
        );
    }

    #[test]
    fn handler_auto_accepts_trusted_host_key() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let key = keys::parse_public_key_base64(
            "AAAAC3NzaC1lZDI1NTE5AAAAILagOJFgwaMNhBWQINinKOXmqS4Gh5NgxgriXwdOoINJ",
        )
        .expect("parse key");
        let presented: keys::PublicKeyOrCertificate = key.into();
        let store = StubStore::new(HostKeyDecision::Trusted);
        let store_for_handler: Arc<dyn HostKeyStore> = store.clone();
        let (tx, rx) = mpsc::channel::<SessionEvent>();
        let mut handler = SshClientHandler {
            host: "example.test".to_owned(),
            port: 2222,
            host_keys: store_for_handler,
            event_tx: tx,
            on_event: Arc::new(|| {}),
        };
        let accepted = runtime
            .block_on(client::Handler::check_server_key(&mut handler, &presented))
            .expect("check_server_key");
        assert!(accepted, "trusted key must be accepted");
        assert!(
            store.trusted.lock().is_empty(),
            "trusted key must not be re-recorded"
        );
        assert!(
            rx.try_recv().is_err(),
            "trusted key must not emit a prompt or other event"
        );
    }

    #[test]
    fn handler_prompts_for_unknown_key_and_records_trust() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let key = keys::parse_public_key_base64(
            "AAAAC3NzaC1lZDI1NTE5AAAAILagOJFgwaMNhBWQINinKOXmqS4Gh5NgxgriXwdOoINJ",
        )
        .expect("parse key");
        let presented: keys::PublicKeyOrCertificate = key.into();
        let store = StubStore::new(HostKeyDecision::Unknown);
        let store_for_handler: Arc<dyn HostKeyStore> = store.clone();
        let (tx, rx) = mpsc::channel::<SessionEvent>();
        let mut handler = SshClientHandler {
            host: "example.test".to_owned(),
            port: 2222,
            host_keys: store_for_handler,
            event_tx: tx,
            on_event: Arc::new(|| {}),
        };

        let accept = runtime.block_on(async {
            let check = async move {
                client::Handler::check_server_key(&mut handler, &presented)
                    .await
                    .expect("check_server_key")
            };
            let (accept_tx, accept_rx) = tokio::sync::oneshot::channel::<bool>();
            tokio::spawn(async move {
                let _ = accept_tx.send(check.await);
            });
            // The task runs on the runtime; poll for the prompt it pushes.
            let prompt = loop {
                match rx.try_recv() {
                    Ok(SessionEvent::HostKeyPrompt(p)) => break p,
                    Ok(other) => panic!("unexpected event {other:?}"),
                    Err(_) => tokio::task::yield_now().await,
                }
            };
            assert!(!prompt.is_mismatch);
            assert_eq!(prompt.algorithm, "ssh-ed25519");
            assert_eq!(
                prompt.fingerprint,
                "SHA256:ldyiXa1JQakitNU5tErauu8DvWQ1dZ7aXu+rm7KQuog"
            );
            assert_eq!(prompt.host, "example.test");
            assert_eq!(prompt.port, 2222);
            prompt.respond(true);
            accept_rx.await.expect("check task completed")
        });
        assert!(accept, "user trusted the unknown key");
        let trusted = store.trusted.lock().clone();
        assert_eq!(trusted.len(), 1);
        assert_eq!(trusted[0].0, "example.test");
        assert_eq!(trusted[0].1, 2222);
        assert_eq!(trusted[0].2, "ssh-ed25519");
        assert!(!trusted[0].3.is_empty());
    }

    #[test]
    fn handler_rejects_mismatched_key_when_user_declines() {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let key = keys::parse_public_key_base64(
            "AAAAC3NzaC1lZDI1NTE5AAAAILagOJFgwaMNhBWQINinKOXmqS4Gh5NgxgriXwdOoINJ",
        )
        .expect("parse key");
        let presented: keys::PublicKeyOrCertificate = key.into();
        let store = StubStore::new(HostKeyDecision::Mismatch {
            expected_fingerprint: "SHA256:expected".to_owned(),
        });
        let store_for_handler: Arc<dyn HostKeyStore> = store.clone();
        let (tx, rx) = mpsc::channel::<SessionEvent>();
        let mut handler = SshClientHandler {
            host: "example.test".to_owned(),
            port: 22,
            host_keys: store_for_handler,
            event_tx: tx,
            on_event: Arc::new(|| {}),
        };

        let rejected = runtime.block_on(async {
            let check = async move {
                client::Handler::check_server_key(&mut handler, &presented)
                    .await
                    .expect("check_server_key")
            };
            let (accept_tx, accept_rx) = tokio::sync::oneshot::channel::<bool>();
            tokio::spawn(async move {
                let _ = accept_tx.send(check.await);
            });
            // Drop the prompt unanswered: HostKeyPrompt's Drop responds false.
            let prompt = loop {
                match rx.try_recv() {
                    Ok(SessionEvent::HostKeyPrompt(p)) => break p,
                    Ok(other) => panic!("unexpected event {other:?}"),
                    Err(_) => tokio::task::yield_now().await,
                }
            };
            assert!(prompt.is_mismatch);
            assert_eq!(
                prompt.expected_fingerprint.as_deref(),
                Some("SHA256:expected")
            );
            drop(prompt);
            accept_rx.await.expect("check task completed")
        });
        assert!(!rejected, "declined/dropped prompt must reject the key");
        assert!(
            store.trusted.lock().is_empty(),
            "rejected key must not be recorded as trusted"
        );
    }
}
