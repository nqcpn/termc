//! Session and tab lifecycle operations: local/SSH spawning, credential lookup,
//! reconnection, tab close & associated SFTP teardown, session polling, and
//! known-hosts persistence.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use cpui::{Rect, Ui, Waker, Window};
use parking_lot::Mutex;

use crate::i18n::t;
use crate::profile::{HostKeyCheck, SshAuthMethod, SshProfile, check_known_host, trust_known_host};
use crate::session::ssh::{HostKeyDecision, HostKeyStore, SshAuth, SshConnectParams, SshSession};
use crate::session::{LocalPtySession, PtySize, SessionBackend, SessionEvent, ShellProfile};
use crate::settings::{SavedTab, SavedTabGroup, SavedTabTarget, SavedWindow, SessionSnapshot};
use crate::sftp::TransferDirection;
use crate::tabs::{PaneId, SessionTarget, TabGroupId, TabId};
use crate::terminal::state::{TerminalNotice, TerminalState};
use crate::ui::notifications::{NotificationCenter, classify_session_error};
use crate::ui::sftp::SftpNotice;
use crate::ui::titlebar::compute_detached_window_position;

use super::{AppServices, TermcApp, WindowState};

/// Outcome of merging a tab into another window.
pub(super) struct MergeTabOutcome {
    pub(super) source_empty: bool,
}

/// Placeholder session backend used when restoring a password-auth SSH profile
/// that has no stored password in the OS credential store. Keeps the tab open
/// without prompting modally during startup so pressing Enter or clicking
/// Reconnect opens the password dialog on demand.
struct PendingPasswordSshBackend {
    events: Mutex<VecDeque<SessionEvent>>,
}

impl PendingPasswordSshBackend {
    fn new() -> Self {
        let mut events = VecDeque::new();
        let msg = format!(
            "\r\n[{}]\r\n",
            t!("app.terminal.session_restored_password_required")
        );
        events.push_back(SessionEvent::Output(msg.into_bytes()));
        events.push_back(SessionEvent::Exited(None));
        Self {
            events: Mutex::new(events),
        }
    }
}

impl SessionBackend for PendingPasswordSshBackend {
    fn write(&self, _data: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn resize(&self, _size: PtySize) -> std::io::Result<()> {
        Ok(())
    }

    fn try_recv(&self) -> Option<SessionEvent> {
        self.events.lock().pop_front()
    }

    fn is_alive(&self) -> bool {
        !self.events.lock().is_empty()
    }

    fn close(&self) {
        self.events.lock().clear();
    }
}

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
                            t!("app.notifications.ssh_disconnected"),
                            t!("app.notifications.ssh_disconnected_body"),
                            Some(pn.source),
                        );
                    } else if let Some(code) = exit_code
                        && code != 0
                    {
                        let title = if pn.is_ssh {
                            t!("app.notifications.ssh_session_exited")
                        } else {
                            t!("app.notifications.session_exited")
                        };
                        self.notifications.warning(
                            title,
                            t!("app.notifications.session_exited_code", code = code),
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
                            self.notifications.error(
                                t!("app.notifications.sftp_error"),
                                err,
                                source.clone(),
                            );
                        }
                        SftpNotice::TransferFailed {
                            direction,
                            file_name,
                            reason,
                        } => {
                            let title = match direction {
                                TransferDirection::Upload => {
                                    t!("app.notifications.sftp_upload_failed")
                                }
                                TransferDirection::Download => {
                                    t!("app.notifications.sftp_download_failed")
                                }
                            };
                            self.notifications.error(
                                title,
                                format!("{file_name}: {reason}"),
                                source.clone(),
                            );
                        }
                        SftpNotice::TransferCompleted {
                            direction,
                            file_name,
                        } => {
                            let title = match direction {
                                TransferDirection::Upload => t!("app.notifications.sftp_uploaded"),
                                TransferDirection::Download => {
                                    t!("app.notifications.sftp_downloaded")
                                }
                            };
                            self.notifications.info(title, file_name, source.clone());
                        }
                    }
                }
            }
        }
    }
}

fn load_stored_secret_for(
    services: &AppServices,
    notifications: &mut NotificationCenter,
    profile_id: &str,
    profile_name: &str,
) -> Option<String> {
    match services.credentials.get_secret(profile_id) {
        Ok(secret) => secret,
        Err(err) => {
            log::warn!("Credential lookup failed for '{profile_id}': {err}");
            notifications.warning(
                t!("app.notifications.credential_lookup_failed"),
                err,
                Some(profile_name.to_string()),
            );
            None
        }
    }
}

#[cfg(test)]
struct MockLocalSessionBackend {
    alive: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl MockLocalSessionBackend {
    fn new() -> Self {
        Self {
            alive: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

#[cfg(test)]
impl SessionBackend for MockLocalSessionBackend {
    fn write(&self, _data: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn resize(&self, _size: PtySize) -> std::io::Result<()> {
        Ok(())
    }

    fn try_recv(&self) -> Option<SessionEvent> {
        None
    }

    fn is_alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn close(&self) {
        self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn spawn_local_tab_into(
    services: &AppServices,
    window: &mut WindowState,
    shell: &ShellProfile,
    waker: Waker,
) -> Option<TabId> {
    let size = window.viewport.last_grid_size;
    #[cfg(test)]
    if services.use_mock_local_pty {
        window.spawn_error = None;
        let scrollback = services.settings_store.settings().scrollback_lines;
        let term = TerminalState::with_scrollback(
            shell.display_name().into_owned(),
            size,
            Box::new(MockLocalSessionBackend::new()),
            scrollback,
        );
        let id = window.tabs.add_tab(shell.clone(), term);
        window.note_tab_added();
        window.viewport.on_session_started();
        return Some(id);
    }
    let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        waker.wake();
    });
    match LocalPtySession::spawn(shell, size.to_pty_size(), on_event) {
        Ok(session) => {
            window.spawn_error = None;
            let scrollback = services.settings_store.settings().scrollback_lines;
            let term = TerminalState::with_scrollback(
                shell.display_name().into_owned(),
                size,
                Box::new(session),
                scrollback,
            );
            let id = window.tabs.add_tab(shell.clone(), term);
            window.note_tab_added();
            window.viewport.on_session_started();
            Some(id)
        }
        Err(err) => {
            log::error!("Failed to spawn local shell {}: {err}", shell.name);
            window.notifications.error(
                t!("app.notifications.shell_launch_failed"),
                err.clone(),
                Some(shell.display_name().into_owned()),
            );
            window.spawn_error = Some(err);
            None
        }
    }
}

fn spawn_restored_ssh_tab_into(
    services: &AppServices,
    window: &mut WindowState,
    profile: SshProfile,
    waker: Waker,
) -> TabId {
    let stored_secret = load_stored_secret_for(
        services,
        &mut window.notifications,
        &profile.id,
        &profile.name,
    );
    let size = window.viewport.last_grid_size;
    let scrollback = services.settings_store.settings().scrollback_lines;

    if matches!(profile.auth, SshAuthMethod::Password) && stored_secret.is_none() {
        let mut term = TerminalState::with_scrollback(
            profile.name.clone(),
            size,
            Box::new(PendingPasswordSshBackend::new()),
            scrollback,
        );
        term.set_connecting(t!("app.terminal.password_required"));
        term.poll_session();
        let _ = term.drain_notices();
        let id = window.tabs.add_ssh_tab(profile, term);
        window.note_tab_added();
        window.spawn_error = None;
        window.viewport.on_session_started();
        return id;
    }

    let params = build_ssh_connect_params(&profile, stored_secret);
    let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        waker.wake();
    });
    let session = SshSession::connect(
        params,
        size.to_pty_size(),
        Arc::clone(&services.host_keys),
        services.runtime.handle(),
        on_event,
    );
    let mut term =
        TerminalState::with_scrollback(profile.name.clone(), size, Box::new(session), scrollback);
    term.set_connecting(t!(
        "app.terminal.connecting_to",
        host = profile.host,
        port = profile.port
    ));
    let id = window.tabs.add_ssh_tab(profile, term);
    window.note_tab_added();
    window.spawn_error = None;
    window.viewport.on_session_started();
    id
}

fn restore_saved_window_into(
    services: &AppServices,
    window: &mut WindowState,
    saved: &SavedWindow,
    waker: Waker,
) -> usize {
    let mut restored: Vec<(usize, TabId, &SavedTab)> = Vec::new();
    for (orig_idx, saved_tab) in saved.tabs.iter().enumerate() {
        let tab_id = match &saved_tab.target {
            SavedTabTarget::LocalShell { shell_id, cwd } => {
                let mut shell = services
                    .available_shells
                    .iter()
                    .find(|s| s.id == *shell_id)
                    .cloned()
                    .unwrap_or_else(|| services.default_shell());
                shell.cwd = cwd.as_ref().filter(|p| p.is_dir()).cloned();
                spawn_local_tab_into(services, window, &shell, waker.clone())
            }
            SavedTabTarget::SshProfile { profile_id } => {
                if let Some(profile) = services.profile_store.get(profile_id).cloned() {
                    Some(spawn_restored_ssh_tab_into(
                        services,
                        window,
                        profile,
                        waker.clone(),
                    ))
                } else {
                    log::info!("Skipping restored SSH tab for deleted profile id '{profile_id}'");
                    None
                }
            }
        };
        if let Some(id) = tab_id {
            restored.push((orig_idx, id, saved_tab));
        }
    }

    if restored.is_empty() {
        return 0;
    }

    for &(_, tab_id, saved_tab) in &restored {
        window
            .tabs
            .set_tab_title(tab_id, saved_tab.custom_title.clone());
        window.tabs.set_tab_color(tab_id, saved_tab.color);
        if saved_tab.sftp_open {
            window.tabs.set_tab_sftp_open(tab_id, true);
        }
    }

    let mut group_map: HashMap<usize, TabGroupId> = HashMap::new();
    for &(_, tab_id, saved_tab) in &restored {
        let Some(group_idx) = saved_tab.group_index else {
            continue;
        };
        let Some(saved_group) = saved.groups.get(group_idx) else {
            continue;
        };
        if let Some(&gid) = group_map.get(&group_idx) {
            window.tabs.add_tab_to_group(tab_id, gid);
        } else if let Some(gid) = window.tabs.create_group_with_tab(
            tab_id,
            saved_group.name.clone(),
            Some(saved_group.color),
        ) {
            group_map.insert(group_idx, gid);
        }
    }

    // Reapply collapsed state after all members are added because add_tab_to_group expands groups.
    for (&group_idx, &gid) in &group_map {
        window
            .tabs
            .set_group_collapsed(gid, saved.groups[group_idx].collapsed);
    }

    if let Some(&(_, active_id, _)) = restored
        .iter()
        .find(|&&(orig_idx, _, _)| orig_idx == saved.active_tab_index)
    {
        window.tabs.select_tab(active_id);
    } else {
        window
            .tabs
            .select_index(saved.active_tab_index.min(window.tabs.len() - 1));
    }

    window.vertical_tabs = saved.vertical_tabs;
    window.vertical_rail_collapsed = saved.vertical_rail_collapsed;
    window.vertical_rail_hover_peek = false;
    window.vertical_rail_expanded_menu_open = false;
    window.vertical_rail_peek_suppressed = false;
    window.viewport.on_session_started();
    restored.len()
}

fn capture_window_snapshot(state: &WindowState) -> Option<SavedWindow> {
    if state.closing_after_transfer || state.explicitly_closed_last_tab || state.tabs.is_empty() {
        return None;
    }

    let mut groups: Vec<SavedTabGroup> = Vec::new();
    let mut group_id_to_idx: HashMap<TabGroupId, usize> = HashMap::new();
    let mut tabs: Vec<SavedTab> = Vec::new();
    let active_tab_id = state.tabs.active_tab().map(|t| t.id);
    let mut active_tab_index = 0usize;

    for tab in state.tabs.tabs() {
        let Some(pane) = state.tabs.pane(tab.active_pane) else {
            continue;
        };
        let target = match &pane.target {
            SessionTarget::Local(shell) => SavedTabTarget::LocalShell {
                shell_id: shell.id.clone(),
                cwd: shell.cwd.clone(),
            },
            SessionTarget::Ssh(profile) => SavedTabTarget::SshProfile {
                profile_id: profile.id.clone(),
            },
        };

        let group_index = tab.group_id.and_then(|gid| {
            if let Some(&idx) = group_id_to_idx.get(&gid) {
                return Some(idx);
            }
            let group = state.tabs.group(gid)?;
            let idx = groups.len();
            groups.push(SavedTabGroup {
                name: group.name.clone(),
                color: group.color,
                collapsed: group.collapsed,
            });
            group_id_to_idx.insert(gid, idx);
            Some(idx)
        });

        if active_tab_id == Some(tab.id) {
            active_tab_index = tabs.len();
        }

        tabs.push(SavedTab {
            target,
            custom_title: tab.custom_title.clone(),
            color: tab.color,
            group_index,
            sftp_open: state.tabs.tab_sftp_open(tab.id),
        });
    }

    if tabs.is_empty() {
        return None;
    }

    Some(SavedWindow {
        vertical_tabs: state.vertical_tabs,
        vertical_rail_collapsed: state.vertical_rail_collapsed,
        active_tab_index,
        groups,
        tabs,
    })
}

impl TermcApp {
    fn load_stored_secret(&mut self, profile_id: &str, profile_name: &str) -> Option<String> {
        load_stored_secret_for(
            &self.services,
            &mut self.window.notifications,
            profile_id,
            profile_name,
        )
    }

    pub(super) fn capture_session_snapshot(&self) -> Option<SessionSnapshot> {
        let mut windows_with_order: Vec<(u64, &WindowState)> =
            Vec::with_capacity(1 + self.inactive_windows.len());
        windows_with_order.push((self.window.window_number, &self.window));
        for state in self.inactive_windows.values() {
            windows_with_order.push((state.window_number, state));
        }
        windows_with_order.sort_by_key(|(num, _)| *num);

        let saved_windows: Vec<SavedWindow> = windows_with_order
            .into_iter()
            .filter_map(|(_, state)| capture_window_snapshot(state))
            .collect();
        if saved_windows.is_empty() {
            return None;
        }
        Some(SessionSnapshot::new(saved_windows))
    }

    pub(super) fn save_session_snapshot_if_enabled(&self) {
        if !self
            .services
            .settings_store
            .settings()
            .restore_previous_session
        {
            return;
        }
        let Some(snapshot) = self.capture_session_snapshot() else {
            return;
        };
        if let Err(err) = self.services.session_store.save(&snapshot) {
            log::warn!("Failed to save session snapshot: {err}");
        }
    }

    pub(super) fn clear_saved_session(&mut self) {
        if let Err(err) = self.services.session_store.clear() {
            log::warn!("Failed to clear saved session snapshot: {err}");
            self.window.notifications.error(
                t!("app.notifications.session_clear_failed"),
                err,
                Some(t!("settings.title").into_owned()),
            );
        }
    }

    /// True when some other (non-active) window is open with tabs and is not
    /// already closing (neither transferred away nor explicitly emptied).
    pub(super) fn has_other_live_windows(&self) -> bool {
        self.inactive_windows
            .values()
            .any(|state| !state.is_closing() && !state.tabs.is_empty())
    }

    /// True when any window other than `excluded` is open with tabs and is not
    /// already closing.
    fn has_live_window_other_than(&self, excluded: Window) -> bool {
        if self.active_window != excluded
            && !self.window.is_closing()
            && !self.window.tabs.is_empty()
        {
            return true;
        }
        self.inactive_windows
            .iter()
            .any(|(&win, state)| win != excluded && !state.is_closing() && !state.tabs.is_empty())
    }

    pub(super) fn close_pane_sftp(&mut self, pane_id: PaneId) {
        if let Some(mut sftp) = self.window.sftp_states.remove(&pane_id) {
            sftp.close();
        }
    }

    pub(super) fn spawn_tab(&mut self, shell: &ShellProfile, waker: Waker) -> Option<TabId> {
        spawn_local_tab_into(&self.services, &mut self.window, shell, waker)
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
        term.set_connecting(t!(
            "app.terminal.connecting_to",
            host = profile.host,
            port = profile.port
        ));

        if reconnect_active_tab && let Some(pane) = self.window.tabs.active_pane() {
            let pane_id = pane.id;
            self.close_pane_sftp(pane_id);
            self.window
                .tabs
                .replace_active_pane_target(SessionTarget::Ssh(profile), term);
        } else {
            self.window.tabs.add_ssh_tab(profile, term);
        }
        self.window.note_tab_added();

        self.window.spawn_error = None;
        self.window.viewport.on_session_started();
    }

    pub(super) fn ensure_initial_session(&mut self, ui: &mut Ui<'_>) {
        if self.window.initialized {
            return;
        }
        self.window.initialized = true;

        if !self.startup_session_restored && self.active_window == Window::MAIN {
            self.startup_session_restored = true;
            if self
                .services
                .settings_store
                .settings()
                .restore_previous_session
                && let Some(snapshot) = self.services.session_store.load()
            {
                let waker = ui.waker();
                let mut primary_restored = false;
                let mut extra_window_count = 0usize;
                let (cur_w, cur_h) = ui.window_size();
                let win_size = (
                    if cur_w > 0.0 {
                        cur_w.max(crate::MIN_WINDOW_WIDTH)
                    } else {
                        crate::DEFAULT_WINDOW_WIDTH
                    },
                    if cur_h > 0.0 {
                        cur_h.max(crate::MIN_WINDOW_HEIGHT)
                    } else {
                        crate::DEFAULT_WINDOW_HEIGHT
                    },
                );
                let base_pos = ui.window_position();

                for saved_win in &snapshot.windows {
                    if !primary_restored {
                        if restore_saved_window_into(
                            &self.services,
                            &mut self.window,
                            saved_win,
                            waker.clone(),
                        ) > 0
                        {
                            primary_restored = true;
                        }
                    } else {
                        let id = self.next_window_id;
                        let mut new_state =
                            WindowState::new(id, self.services.settings_store.settings());
                        new_state.initialized = true;
                        if restore_saved_window_into(
                            &self.services,
                            &mut new_state,
                            saved_win,
                            waker.clone(),
                        ) > 0
                        {
                            self.next_window_id += 1;
                            extra_window_count += 1;
                            let win_title = match new_state
                                .tabs
                                .active_tab()
                                .map(|t| new_state.tabs.tab_title(t))
                            {
                                Some(title) if !title.is_empty() => format!("{title} — Termc"),
                                _ => "Termc".to_string(),
                            };
                            let offset = 32.0 * extra_window_count as f32;
                            let position = base_pos.map(|(x, y)| (x + offset, y + offset));
                            let options = crate::build_window_options(
                                win_title,
                                win_size,
                                position,
                                self.services.app_icon.clone(),
                            );
                            let new_window = Window::named(("termc-window", id));
                            if let Some((px, py)) = position {
                                new_state.geometry.bounds =
                                    Rect::new(px, py, win_size.0, win_size.1);
                            }
                            self.inactive_windows.insert(new_window, new_state);
                            ui.open_window(new_window, options);
                        }
                    }
                }

                if primary_restored {
                    return;
                }
            }
        }

        let shell = self.services.default_shell();
        self.spawn_tab(&shell, ui.waker());
    }

    pub(super) fn reconnect_active_tab(&mut self, ui: &mut Ui<'_>) {
        let target = self
            .window
            .tabs
            .active_pane()
            .map(|p| p.target.clone())
            .unwrap_or_else(|| SessionTarget::Local(self.services.default_shell()));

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
                            shell.display_name().into_owned(),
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
                            t!("app.notifications.shell_launch_failed"),
                            err.clone(),
                            Some(shell.display_name().into_owned()),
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

    /// Finalize an explicit tab-close action (tab X, middle-click, Ctrl+Shift+W,
    /// Close Group, Close All) that emptied the active window.
    ///
    /// Explicitly closing the last remaining tab(s) of the final live window
    /// must not snapshot those just-closed tabs as zombies. Delete any existing
    /// `session.toml` (including a stale earlier snapshot) so the next launch
    /// opens one fresh default local shell. When another non-closing window
    /// still has tabs at this moment, only mark this window as closing: it must
    /// never clear `session.toml` later (another window such as a surviving
    /// Window 1 may save its snapshot before this window's teardown runs).
    fn finish_explicit_tab_close(&mut self, ui: &mut Ui<'_>) {
        let final_window = !self.has_other_live_windows();
        self.window.explicitly_closed_last_tab = true;
        self.window.explicitly_closed_final_window = final_window;
        if final_window {
            self.clear_saved_session();
        }
        ui.request_close();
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
                self.finish_explicit_tab_close(ui);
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
            self.finish_explicit_tab_close(ui);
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
        let had_tabs = !self.window.tabs.is_empty();
        self.close_all_sessions();
        self.window.viewport.clear_selection_drag();
        if had_tabs {
            self.finish_explicit_tab_close(ui);
        } else {
            ui.request_close();
        }
    }

    pub(super) fn close_all_sessions(&mut self) {
        self.window.close_all_sessions();
    }

    pub(super) fn close_all_windows(&mut self) {
        self.save_session_snapshot_if_enabled();
        self.window.close_all_sessions();
        for (_, mut state) in self.inactive_windows.drain() {
            state.close_all_sessions();
        }
    }

    /// Close only `window`'s tabs/sessions without affecting other open windows.
    pub(super) fn close_window_state(&mut self, window: Window) {
        let closing_last_live_window = !self.has_live_window_other_than(window);
        let explicitly_closed_final_window = if window == self.active_window {
            self.window.explicitly_closed_final_window
        } else {
            self.inactive_windows
                .get(&window)
                .is_some_and(|state| state.explicitly_closed_final_window)
        };
        if closing_last_live_window {
            if explicitly_closed_final_window {
                // Window was the final live window when its last tab(s) were
                // explicitly closed: never persist the closed tabs; ensure any
                // stale snapshot is gone. A non-final emptied window never
                // clears here, so it cannot wipe a snapshot saved by another
                // window during teardown.
                self.clear_saved_session();
            } else {
                self.save_session_snapshot_if_enabled();
            }
        }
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
        if !closing_last_live_window {
            self.save_session_snapshot_if_enabled();
        }
    }

    /// Move a live tab (preserving PTY/SSH session, terminal buffer, SFTP state,
    /// custom title, and color tag) from the active window into `target_window`
    /// at `insert_index` (optionally joining `target_group`), activating it and
    /// bringing `target_window` to front.
    ///
    /// If the active source window now has zero tabs, requests closing it cleanly
    /// without terminating the transferred session.
    pub(super) fn merge_tab_into_window(
        &mut self,
        tab_id: TabId,
        target_window: Window,
        insert_index: usize,
        target_group: Option<TabGroupId>,
        ui: &mut Ui<'_>,
    ) -> bool {
        let Some(outcome) =
            self.merge_tab_into_window_core(tab_id, target_window, insert_index, target_group)
        else {
            return false;
        };
        ui.waker().wake();
        if outcome.source_empty {
            ui.request_close();
        }
        true
    }

    /// Core of [`Self::merge_tab_into_window`] without UI side effects.
    /// Returns `None` if the merge is invalid, otherwise whether the source
    /// window became empty (so the caller should request its close).
    pub(super) fn merge_tab_into_window_core(
        &mut self,
        tab_id: TabId,
        target_window: Window,
        insert_index: usize,
        target_group: Option<TabGroupId>,
    ) -> Option<MergeTabOutcome> {
        if target_window == self.active_window
            || !self.inactive_windows.contains_key(&target_window)
        {
            return None;
        }
        let detached = self.window.tabs.detach_tab_allow_empty(tab_id)?;

        let target_state = self.inactive_windows.get_mut(&target_window)?;
        let (_new_tab_id, pane_remap) =
            target_state
                .tabs
                .attach_tab_at_group(detached, insert_index, target_group);
        target_state.note_tab_added();
        for (old_pid, new_pid) in pane_remap {
            if let Some(mut sftp) = self.window.sftp_states.remove(&old_pid) {
                sftp.clear_cached_hit_rects();
                target_state.sftp_states.insert(new_pid, sftp);
            }
        }
        target_state.viewport.on_tab_switched();

        self.pending_focus_window = Some(target_window);

        let source_empty = self.window.tabs.is_empty();
        if source_empty {
            self.window.closing_after_transfer = true;
            self.window.viewport.clear_selection_drag();
        } else {
            self.window.viewport.on_tab_switched();
        }
        Some(MergeTabOutcome { source_empty })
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
        new_state.note_tab_added();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::AppSettings;
    use crate::terminal::state::GridSize;
    use crate::ui::notifications::NotificationLevel;

    #[test]
    fn session_and_sftp_notifications_translate_in_english_and_chinese() {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        let mut win = WindowState::new(1, &AppSettings::default());
        let profile = SshProfile {
            id: "srv".to_string(),
            name: "srv".to_string(),
            group: None,
            host: "10.0.0.1".to_string(),
            port: 22,
            username: "root".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let term = TerminalState::new(
            "srv".to_string(),
            GridSize::new(80, 24),
            Box::new(MockLocalSessionBackend::new()),
        );
        win.tabs.add_ssh_tab(profile, term);
        let pane_id = win.tabs.active_pane().unwrap().id;

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::En);
        let sftp_en = win.sftp_states.entry(pane_id).or_default();
        sftp_en.pending_notices.push(SftpNotice::TransferCompleted {
            direction: TransferDirection::Download,
            file_name: "report.csv".to_string(),
        });
        win.poll_sessions_and_sync_blink();
        assert_eq!(win.notifications.items()[0].level, NotificationLevel::Info);
        assert_eq!(win.notifications.items()[0].title, "SFTP Downloaded");
        assert_eq!(win.notifications.items()[0].message, "report.csv");

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        let sftp_zh = win.sftp_states.entry(pane_id).or_default();
        sftp_zh.pending_notices.push(SftpNotice::TransferFailed {
            direction: TransferDirection::Upload,
            file_name: "app.bin".to_string(),
            reason: "Permission denied".to_string(),
        });
        win.poll_sessions_and_sync_blink();
        assert_eq!(win.notifications.items()[0].level, NotificationLevel::Error);
        assert_eq!(win.notifications.items()[0].title, "SFTP 上传失败");
        assert_eq!(
            win.notifications.items()[0].message,
            "app.bin: Permission denied"
        );
        assert_eq!(t!("app.notifications.ssh_disconnected"), "SSH 已断开");
        assert_eq!(
            t!("app.notifications.session_exited_code", code = 130),
            "会话已退出，状态码 130。"
        );

        win.close_all_sessions();
    }
}
