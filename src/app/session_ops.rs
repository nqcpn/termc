//! Session and tab lifecycle operations: local/SSH spawning, credential lookup,
//! reconnection, tab close & associated SFTP teardown, session polling, and
//! known-hosts persistence.

use std::path::PathBuf;
use std::sync::Arc;

use cpui::{Ui, Waker};

use crate::profile::{HostKeyCheck, SshAuthMethod, SshProfile, check_known_host, trust_known_host};
use crate::session::ssh::{HostKeyDecision, HostKeyStore, SshAuth, SshConnectParams, SshSession};
use crate::session::{LocalPtySession, ShellProfile};
use crate::tabs::{PaneId, SessionTarget, TabId};
use crate::terminal::state::TerminalState;

use super::TermcApp;

/// Adapter bridging `profile::known_hosts` to `session::ssh::HostKeyStore`.
pub(super) struct FileHostKeyStore {
    path: PathBuf,
}

impl FileHostKeyStore {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl HostKeyStore for FileHostKeyStore {
    fn check(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_base64: &str,
        fingerprint: &str,
    ) -> HostKeyDecision {
        match check_known_host(&self.path, host, port, algorithm, key_base64, fingerprint) {
            HostKeyCheck::Trusted => HostKeyDecision::Trusted,
            HostKeyCheck::Unknown { .. } => HostKeyDecision::Unknown,
            HostKeyCheck::Mismatch {
                expected_key_base64,
                ..
            } => HostKeyDecision::Mismatch {
                expected_fingerprint: expected_key_base64,
            },
        }
    }

    fn trust(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_base64: &str,
    ) -> Result<(), String> {
        trust_known_host(&self.path, host, port, algorithm, key_base64)
    }
}

fn build_ssh_connect_params(profile: &SshProfile, secret: Option<String>) -> SshConnectParams {
    let auth = match &profile.auth {
        SshAuthMethod::Password => SshAuth::Password(secret.unwrap_or_default()),
        SshAuthMethod::PrivateKey { key_path } => SshAuth::PrivateKey {
            key_path: key_path.clone(),
            passphrase: secret.filter(|s| !s.is_empty()),
        },
    };
    SshConnectParams {
        host: profile.host.clone(),
        port: profile.port,
        username: profile.username.clone(),
        auth,
        keepalive_secs: profile.keepalive_secs,
    }
}

impl TermcApp {
    fn load_stored_secret(&self, profile_id: &str) -> Option<String> {
        match self.services.credentials.get_secret(profile_id) {
            Ok(secret) => secret,
            Err(err) => {
                log::warn!("Credential lookup failed for '{profile_id}': {err}");
                None
            }
        }
    }

    fn close_pane_sftp(&mut self, pane_id: PaneId) {
        if let Some(mut sftp) = self.window.sftp_states.remove(&pane_id) {
            sftp.close();
        }
    }

    pub(super) fn spawn_tab(&mut self, shell: &ShellProfile, waker: Waker) -> Option<TabId> {
        let size = self.window.viewport.last_grid_size;
        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            waker.wake();
        });
        match LocalPtySession::spawn(shell, size.to_pty_size(), on_event) {
            Ok(session) => {
                self.window.spawn_error = None;
                let term = TerminalState::new(shell.name.clone(), size, Box::new(session));
                let id = self.window.tabs.add_tab(shell.clone(), term);
                self.window.viewport.on_session_started();
                Some(id)
            }
            Err(err) => {
                log::error!("Failed to spawn local shell {}: {err}", shell.name);
                self.window.spawn_error = Some(err);
                None
            }
        }
    }

    /// Initiate an SSH connection for `profile`, prompting for a password first
    /// if Password auth has no secret stored in Windows Credential Manager.
    pub(super) fn begin_ssh_connect(
        &mut self,
        profile: SshProfile,
        reconnect_active_tab: bool,
        ui: &mut Ui<'_>,
    ) {
        let stored_secret = self.load_stored_secret(&profile.id);

        match &profile.auth {
            SshAuthMethod::Password => {
                if let Some(password) = stored_secret {
                    let waker = ui.waker();
                    self.launch_ssh_session(profile, Some(password), reconnect_active_tab, waker);
                } else {
                    self.window.overlays.open_secret_prompt(
                        profile,
                        false,
                        reconnect_active_tab,
                        ui,
                    );
                }
            }
            SshAuthMethod::PrivateKey { .. } => {
                let waker = ui.waker();
                self.launch_ssh_session(profile, stored_secret, reconnect_active_tab, waker);
            }
        }
    }

    pub(super) fn launch_ssh_session(
        &mut self,
        profile: SshProfile,
        secret: Option<String>,
        reconnect_active_tab: bool,
        waker: Waker,
    ) {
        let params = build_ssh_connect_params(&profile, secret);
        let size = self.window.viewport.last_grid_size;
        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            waker.wake();
        });

        let session = SshSession::connect(
            params,
            size.to_pty_size(),
            Arc::clone(&self.services.host_keys),
            self.services.runtime.handle(),
            on_event,
        );

        let mut term = TerminalState::new(profile.name.clone(), size, Box::new(session));
        term.set_connecting(format!("Connecting to {}:{}…", profile.host, profile.port));

        if reconnect_active_tab && let Some(pane) = self.window.tabs.active_pane() {
            let pane_id = pane.id;
            self.close_pane_sftp(pane_id);
            self.window
                .tabs
                .replace_active_pane_target(SessionTarget::Ssh(profile), term);
        } else {
            self.window.tabs.add_ssh_tab(profile, term);
        }

        self.window.spawn_error = None;
        self.window.viewport.on_session_started();
    }

    pub(super) fn ensure_initial_tab(&mut self, waker: Waker) {
        if self.window.initialized {
            return;
        }
        self.window.initialized = true;
        let shell = self.services.default_shell.clone();
        self.spawn_tab(&shell, waker);
    }

    pub(super) fn reconnect_active_tab(&mut self, ui: &mut Ui<'_>) {
        let target = self
            .window
            .tabs
            .active_pane()
            .map(|p| p.target.clone())
            .unwrap_or_else(|| SessionTarget::Local(self.services.default_shell.clone()));

        match target {
            SessionTarget::Local(shell) => {
                let size = self.window.viewport.last_grid_size;
                let waker = ui.waker();
                let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    waker.wake();
                });
                match LocalPtySession::spawn(&shell, size.to_pty_size(), on_event) {
                    Ok(session) => {
                        self.window.spawn_error = None;
                        let term = TerminalState::new(shell.name.clone(), size, Box::new(session));
                        if self.window.tabs.active_pane().is_some() {
                            self.window.tabs.replace_active_pane_terminal(shell, term);
                        } else {
                            self.window.tabs.add_tab(shell, term);
                        }
                        self.window.viewport.request_focus();
                        self.reset_cursor_blink();
                    }
                    Err(err) => {
                        log::error!("Failed to reconnect local shell {}: {err}", shell.name);
                        self.window.spawn_error = Some(err);
                    }
                }
            }
            SessionTarget::Ssh(profile) => {
                // If an encrypted private key failed due to missing/wrong passphrase, prompt now.
                let needs_passphrase_prompt =
                    matches!(profile.auth, SshAuthMethod::PrivateKey { .. })
                        && self
                            .window
                            .tabs
                            .active_pane()
                            .and_then(|p| p.terminal.last_error())
                            .is_some_and(|e| {
                                let lower = e.to_ascii_lowercase();
                                lower.contains("passphrase") || lower.contains("encrypted")
                            });
                if needs_passphrase_prompt {
                    self.window
                        .overlays
                        .open_secret_prompt(profile, true, true, ui);
                } else {
                    self.begin_ssh_connect(profile, true, ui);
                }
            }
        }
    }

    pub(super) fn handle_tab_close(&mut self, id: TabId, ui: &mut Ui<'_>) {
        let pane_ids: Vec<PaneId> = self
            .window
            .tabs
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.root.pane_ids())
            .unwrap_or_default();
        if self.window.tabs.close_tab(id) {
            for pid in pane_ids {
                self.close_pane_sftp(pid);
            }
            self.window.viewport.clear_selection_drag();
            if self.window.tabs.is_empty() {
                ui.request_close();
            } else {
                self.window.viewport.request_focus();
            }
        }
    }

    pub(super) fn handle_close_other_tabs(&mut self, keep_id: TabId) {
        let closed_panes = self.window.tabs.close_other_tabs(keep_id);
        if closed_panes.is_empty() {
            return;
        }
        for pid in closed_panes {
            self.close_pane_sftp(pid);
        }
        self.window.viewport.on_tab_switched();
    }

    pub(super) fn handle_close_all_tabs(&mut self, ui: &mut Ui<'_>) {
        self.close_all_sessions();
        self.window.viewport.clear_selection_drag();
        ui.request_close();
    }

    pub(super) fn close_all_sessions(&mut self) {
        for (_, mut sftp) in self.window.sftp_states.drain() {
            sftp.close();
        }
        self.window.tabs.close_all();
    }

    pub(super) fn poll_sessions_and_sync_blink(&mut self) {
        let active_rev_before = self
            .window
            .tabs
            .active_pane()
            .map(|p| p.terminal.revision());
        self.window.tabs.poll_all_sessions();
        let active_rev_after = self
            .window
            .tabs
            .active_pane()
            .map(|p| p.terminal.revision());
        if active_rev_after != active_rev_before {
            self.reset_cursor_blink();
        }
        for sftp in self.window.sftp_states.values_mut() {
            sftp.poll_events();
        }
    }
}
