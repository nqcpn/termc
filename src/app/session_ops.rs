//! Session and tab lifecycle operations: local/SSH spawning, credential lookup,
//! reconnection, tab close & associated SFTP teardown, session polling, and
//! known-hosts persistence.

use std::path::PathBuf;
use std::sync::Arc;

use cpui::{Rect, Ui, Waker, Window};

use crate::profile::{HostKeyCheck, SshAuthMethod, SshProfile, check_known_host, trust_known_host};
use crate::session::ssh::{HostKeyDecision, HostKeyStore, SshAuth, SshConnectParams, SshSession};
use crate::session::{LocalPtySession, ShellProfile};
use crate::sftp::TransferDirection;
use crate::tabs::{PaneId, SessionTarget, TabGroupId, TabId};
use crate::terminal::state::{TerminalNotice, TerminalState};
use crate::ui::notifications::classify_session_error;
use crate::ui::sftp::SftpNotice;
use crate::ui::titlebar::compute_detached_window_position;

use super::{TermcApp, WindowState};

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

impl WindowState {
    pub(super) fn close_all_sessions(&mut self) {
        for (_, mut sftp) in self.sftp_states.drain() {
            sftp.close();
        }
        self.tabs.close_all();
    }

    pub(super) fn poll_sessions_and_sync_blink(&mut self) {
        let active_rev_before = self.tabs.active_pane().map(|p| p.terminal.revision());
        self.tabs.poll_all_sessions();
        let active_rev_after = self.tabs.active_pane().map(|p| p.terminal.revision());
        if active_rev_after != active_rev_before {
            self.viewport.reset_cursor_blink();
        }
        for pn in self.tabs.drain_pane_notices() {
            match pn.notice {
                TerminalNotice::Error(err) => {
                    let title = classify_session_error(pn.is_ssh, &err);
                    self.notifications.error(title, err, Some(pn.source));
                }
                TerminalNotice::Exited {
                    exit_code,
                    was_connected,
                    had_error,
                } if !had_error => {
                    if pn.is_ssh && was_connected && exit_code.is_none() {
                        self.notifications.warning(
                            "SSH Disconnected",
                            "Remote SSH session closed unexpectedly. Press Enter or click Reconnect to retry.",
                            Some(pn.source),
                        );
                    } else if let Some(code) = exit_code
                        && code != 0
                    {
                        let title = if pn.is_ssh {
                            "SSH Session Exited"
                        } else {
                            "Session Exited"
                        };
                        self.notifications.warning(
                            title,
                            format!("Session exited with status code {code}."),
                            Some(pn.source),
                        );
                    }
                }
                TerminalNotice::Exited { .. } => {}
            }
        }
        let sftp_pane_ids: Vec<PaneId> = self.sftp_states.keys().copied().collect();
        for pane_id in sftp_pane_ids {
            let source = self.tabs.pane(pane_id).map(|p| p.target.display_name());
            if let Some(sftp) = self.sftp_states.get_mut(&pane_id) {
                sftp.poll_events();
                for notice in sftp.drain_notices() {
                    match notice {
                        SftpNotice::Error(err) => {
                            self.notifications.error("SFTP Error", err, source.clone());
                        }
                        SftpNotice::TransferFailed {
                            direction,
                            file_name,
                            reason,
                        } => {
                            let verb = match direction {
                                TransferDirection::Upload => "Upload",
                                TransferDirection::Download => "Download",
                            };
                            self.notifications.error(
                                format!("SFTP {verb} Failed"),
                                format!("{file_name}: {reason}"),
                                source.clone(),
                            );
                        }
                        SftpNotice::TransferCompleted {
                            direction,
                            file_name,
                        } => {
                            let verb = match direction {
                                TransferDirection::Upload => "Uploaded",
                                TransferDirection::Download => "Downloaded",
                            };
                            self.notifications.info(
                                format!("SFTP {verb}"),
                                file_name,
                                source.clone(),
                            );
                        }
                    }
                }
            }
        }
    }
}

impl TermcApp {
    fn load_stored_secret(&mut self, profile_id: &str, profile_name: &str) -> Option<String> {
        match self.services.credentials.get_secret(profile_id) {
            Ok(secret) => secret,
            Err(err) => {
                log::warn!("Credential lookup failed for '{profile_id}': {err}");
                self.window.notifications.warning(
                    "Credential Lookup Failed",
                    err,
                    Some(profile_name.to_string()),
                );
                None
            }
        }
    }

    pub(super) fn close_pane_sftp(&mut self, pane_id: PaneId) {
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
                let scrollback = self.services.settings_store.settings().scrollback_lines;
                let term = TerminalState::with_scrollback(
                    shell.name.clone(),
                    size,
                    Box::new(session),
                    scrollback,
                );
                let id = self.window.tabs.add_tab(shell.clone(), term);
                self.window.viewport.on_session_started();
                Some(id)
            }
            Err(err) => {
                log::error!("Failed to spawn local shell {}: {err}", shell.name);
                self.window.notifications.error(
                    "Shell Launch Failed",
                    err.clone(),
                    Some(shell.name.clone()),
                );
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
        let stored_secret = self.load_stored_secret(&profile.id, &profile.name);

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

        let scrollback = self.services.settings_store.settings().scrollback_lines;
        let mut term = TerminalState::with_scrollback(
            profile.name.clone(),
            size,
            Box::new(session),
            scrollback,
        );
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
                        let scrollback = self.services.settings_store.settings().scrollback_lines;
                        let term = TerminalState::with_scrollback(
                            shell.name.clone(),
                            size,
                            Box::new(session),
                            scrollback,
                        );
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
                        self.window.notifications.error(
                            "Shell Launch Failed",
                            err.clone(),
                            Some(shell.name.clone()),
                        );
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
            .tab(id)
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

    pub(super) fn handle_close_group(&mut self, group_id: TabGroupId, ui: &mut Ui<'_>) {
        let closed_tabs = self.window.tabs.close_group(group_id);
        if closed_tabs.is_empty() {
            return;
        }
        for tab in closed_tabs {
            for pid in tab.root.pane_ids() {
                self.close_pane_sftp(pid);
            }
        }
        self.window.viewport.clear_selection_drag();
        if self.window.tabs.is_empty() {
            ui.request_close();
        } else {
            self.window.viewport.on_tab_switched();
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
        self.window.close_all_sessions();
    }

    pub(super) fn close_all_windows(&mut self) {
        self.window.close_all_sessions();
        for (_, mut state) in self.inactive_windows.drain() {
            state.close_all_sessions();
        }
    }

    /// Close only `window`'s tabs/sessions without affecting other open windows.
    pub(super) fn close_window_state(&mut self, window: Window) {
        if self
            .cross_window_hover
            .is_some_and(|h| h.source_window == window || h.target.target_window == window)
        {
            self.cross_window_hover = None;
        }
        if self.pending_focus_window == Some(window) {
            self.pending_focus_window = None;
        }
        if window == self.active_window {
            self.window.close_all_sessions();
            if let Some(&next_win) = self.inactive_windows.keys().next()
                && let Some(next_state) = self.inactive_windows.remove(&next_win)
            {
                self.active_window = next_win;
                self.window = next_state;
            }
        } else if let Some(mut state) = self.inactive_windows.remove(&window) {
            state.close_all_sessions();
        }
    }

    /// Move a live tab (preserving PTY/SSH session, terminal buffer, SFTP state,
    /// custom title, and color tag) from the active window into `target_window`
    /// at `insert_index`, activating it and bringing `target_window` to front.
    ///
    /// If the active source window now has zero tabs, requests closing it cleanly
    /// without terminating the transferred session.
    pub(super) fn merge_tab_into_window(
        &mut self,
        tab_id: TabId,
        target_window: Window,
        insert_index: usize,
        ui: &mut Ui<'_>,
    ) -> bool {
        if target_window == self.active_window
            || !self.inactive_windows.contains_key(&target_window)
        {
            return false;
        }
        let Some(detached) = self.window.tabs.detach_tab_allow_empty(tab_id) else {
            return false;
        };

        let Some(target_state) = self.inactive_windows.get_mut(&target_window) else {
            return false;
        };
        let (_new_tab_id, pane_remap) = target_state.tabs.attach_tab_at(detached, insert_index);
        for (old_pid, new_pid) in pane_remap {
            if let Some(mut sftp) = self.window.sftp_states.remove(&old_pid) {
                sftp.clear_cached_hit_rects();
                target_state.sftp_states.insert(new_pid, sftp);
            }
        }
        target_state.viewport.on_tab_switched();

        self.pending_focus_window = Some(target_window);
        ui.waker().wake();

        if self.window.tabs.is_empty() {
            self.window.closing_after_transfer = true;
            self.window.viewport.clear_selection_drag();
            ui.request_close();
        } else {
            self.window.viewport.on_tab_switched();
        }
        true
    }

    /// Detach `tab_id` from the currently active window into a brand-new
    /// independent OS window, preserving live terminal/PTY/SSH sessions, SFTP
    /// state, custom title, color tag, palette, and font size.
    ///
    /// Returns `None` if `tab_id` does not exist or is the window's only tab.
    pub(super) fn detach_tab_to_new_window(
        &mut self,
        tab_id: TabId,
        drop_pointer: Option<(f32, f32)>,
        ui: &mut Ui<'_>,
    ) -> Option<Window> {
        if self.window.tabs.len() <= 1 {
            return None;
        }
        let detached = self.window.tabs.detach_tab(tab_id)?;

        let id = self.next_window_id;
        self.next_window_id += 1;

        let mut new_state = WindowState::new(id, self.services.settings_store.settings());
        new_state.initialized = true;
        new_state.palette = self.window.palette.clone();
        new_state.font_size = self.window.font_size;
        new_state.cursor_blink = self.window.cursor_blink;
        new_state.vertical_tabs = self.window.vertical_tabs;
        new_state.vertical_rail_collapsed = self.window.vertical_rail_collapsed;

        let (_new_tab_id, pane_remap) = new_state.tabs.attach_tab(detached);
        for (old_pid, new_pid) in pane_remap {
            if let Some(mut sftp) = self.window.sftp_states.remove(&old_pid) {
                sftp.clear_cached_hit_rects();
                new_state.sftp_states.insert(new_pid, sftp);
            }
        }

        if let Some(pane) = new_state.tabs.active_pane() {
            new_state.viewport.last_grid_size = pane.terminal.size();
        } else {
            new_state.viewport.last_grid_size = self.window.viewport.last_grid_size;
        }
        new_state.viewport.on_session_started();

        self.window.viewport.on_tab_switched();

        let win_title = match new_state
            .tabs
            .active_tab()
            .map(|t| new_state.tabs.tab_title(t))
        {
            Some(title) if !title.is_empty() => format!("{title} — Termc"),
            _ => "Termc".to_string(),
        };
        let (cur_w, cur_h) = ui.window_size();
        let win_size = (
            cur_w.max(crate::MIN_WINDOW_WIDTH),
            cur_h.max(crate::MIN_WINDOW_HEIGHT),
        );
        let monitor_areas: Vec<Rect> = ui.monitors().iter().map(|m| m.work_area).collect();
        let position = compute_detached_window_position(
            ui.window_position(),
            win_size,
            drop_pointer,
            &monitor_areas,
        );
        let options = crate::build_window_options(
            win_title,
            win_size,
            position,
            self.services.app_icon.clone(),
        );

        let new_window = Window::named(("termc-window", id));
        if let Some((px, py)) = position {
            new_state.geometry.bounds = Rect::new(px, py, win_size.0, win_size.1);
        }
        self.inactive_windows.insert(new_window, new_state);
        ui.open_window(new_window, options);
        Some(new_window)
    }

    pub(super) fn poll_sessions_and_sync_blink(&mut self) {
        self.window.poll_sessions_and_sync_blink();
    }
}
