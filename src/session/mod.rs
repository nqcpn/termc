//! Session abstraction for Termc.
//!
//! A session is a PTY- or SSH-backed shell process. Backends implement
//! [`SessionBackend`] and push output/status/exit events that the UI drains via
//! [`SessionBackend::try_recv`].

// Public building blocks consumed across the app layer.
#![allow(dead_code)]

pub mod local_pty;
pub mod shell;
pub mod ssh;

#[allow(unused_imports)]
pub use local_pty::LocalPtySession;
#[allow(unused_imports)]
pub use shell::{ShellProfile, default_local_shell, detect_local_shells};

use std::sync::Arc;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for PtySize {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Interactive host-key verification request emitted by an SSH session when the
/// remote server key is unknown or changed relative to `known_hosts`.
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    pub is_mismatch: bool,
    pub expected_fingerprint: Option<String>,
    responder: Option<Box<dyn FnOnce(bool) + Send>>,
}

impl HostKeyPrompt {
    pub fn new(
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        is_mismatch: bool,
        expected_fingerprint: Option<String>,
        respond: impl FnOnce(bool) + Send + 'static,
    ) -> Self {
        Self {
            host,
            port,
            algorithm,
            fingerprint,
            is_mismatch,
            expected_fingerprint,
            responder: Some(Box::new(respond)),
        }
    }

    /// Answer the host-key prompt (`true` = trust & continue, `false` = reject & abort).
    pub fn respond(mut self, trust: bool) {
        if let Some(cb) = self.responder.take() {
            cb(trust);
        }
    }
}

impl Drop for HostKeyPrompt {
    fn drop(&mut self) {
        // Default to rejecting if the prompt is dropped unanswered (e.g. tab closed).
        if let Some(cb) = self.responder.take() {
            cb(false);
        }
    }
}

impl std::fmt::Debug for HostKeyPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKeyPrompt")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("algorithm", &self.algorithm)
            .field("fingerprint", &self.fingerprint)
            .field("is_mismatch", &self.is_mismatch)
            .finish()
    }
}

/// Events emitted by a session backend.
#[derive(Debug)]
pub enum SessionEvent {
    /// Raw bytes read from the PTY or SSH channel output stream.
    Output(Vec<u8>),
    /// Connection progress / status message (e.g. "Connecting...", "Authenticating...").
    Status(String),
    /// Remote session handshake & shell channel are ready.
    Connected,
    /// Remote SSH server host key requires interactive user confirmation.
    HostKeyPrompt(HostKeyPrompt),
    /// The session or child process exited (with its exit code, when known).
    Exited(Option<u32>),
    /// A non-fatal or terminal backend error.
    Error(String),
}

/// A live terminal session backend.
pub trait SessionBackend: Send {
    /// Send user input bytes to the PTY / remote shell.
    fn write(&self, data: &[u8]) -> std::io::Result<()>;
    /// Resize the PTY / remote window to the given dimensions.
    fn resize(&self, size: PtySize) -> std::io::Result<()>;
    /// Non-blocking poll for the next session event.
    fn try_recv(&self) -> Option<SessionEvent>;
    /// Whether the session is still alive (connecting or connected).
    fn is_alive(&self) -> bool;
    /// Close the session and terminate the child process or remote connection.
    fn close(&self);
    /// Access the underlying authenticated `russh` client handle when this
    /// backend is an SSH session, allowing SFTP channels to reuse the connection.
    fn ssh_client_handle(&self) -> Option<Arc<russh::client::Handle<ssh::SshClientHandler>>> {
        None
    }
}
