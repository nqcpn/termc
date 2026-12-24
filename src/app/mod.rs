//! Top-level CPUI application: Tabby-style frameless multi-tab titlebar,
//! local ConPTY + async SSH sessions, SSH Profile manager, and terminal viewport.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use cpui::{
    App, AppControl, CursorIcon, Font, Frame, Key, KeyCode, Rect, Shortcut, Sizing, Ui, Waker,
    Window,
};

use crate::profile::{
    CredentialStore, HostKeyCheck, KeyringCredentialStore, ProfileStore, SshAuthMethod,
    SshImportReport, SshProfile, check_known_host, default_known_hosts_path,
    load_default_ssh_config, trust_known_host,
};
use crate::session::ssh::{HostKeyDecision, HostKeyStore, SshAuth, SshConnectParams, SshSession};
use crate::session::{LocalPtySession, ShellProfile, default_local_shell, detect_local_shells};
use crate::sftp::{SftpClient, shell_quote_single};
use crate::tabs::{PaneId, SessionTarget, TabId, TabManager};
use crate::terminal::input::{encode_paste, encode_shortcut};
use crate::terminal::palette::TerminalPalette;
use crate::terminal::renderer::{CellMetrics, render_terminal};
use crate::terminal::state::{GridSize, TerminalState, cursor_viewport_point};
use crate::ui::profiles::{
    HOST_KEY_DIALOG_KEY, HostKeyModalDecision, PROFILES_SHEET_KEY, ProfileNotice,
    ProfilePanelAction, ProfilePanelState, SECRET_PROMPT_DIALOG_KEY, SecretPromptDecision,
    SecretPromptState, render_host_key_dialog, render_profiles_sheet, render_secret_prompt_dialog,
};
use crate::ui::sftp::{PaneSftpState, SftpSidebarAction, render_sftp_sidebar};
use crate::ui::statusbar::{StatusbarAction, StatusbarView, render_statusbar};
use crate::ui::titlebar::{
    RENAME_TAB_DIALOG_KEY, RenameTabDecision, RenameTabState, TabItemView, TitlebarAction,
    render_rename_tab_dialog, render_titlebar,
};

const TERMINAL_AREA_TAG: u32 = 1;
const DEFAULT_FONT_SIZE: f32 = 14.0;
const MIN_FONT_SIZE: f32 = 10.0;
const MAX_FONT_SIZE: f32 = 28.0;
const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(450);
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Keys claimed by the terminal custom area while focused.
const TERMINAL_CLAIMED_KEYS: &[Key] = &[
    Key::Enter,
    Key::Tab,
    Key::Backspace,
    Key::Delete,
    Key::Insert,
    Key::Escape,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// Adapter bridging `profile::known_hosts` to `session::ssh::HostKeyStore`.
struct FileHostKeyStore {
    path: PathBuf,
}

impl FileHostKeyStore {
    fn new(path: PathBuf) -> Self {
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

/// Tracks rapid repeated mouse presses on the same terminal cell so double-click
/// word selection and triple-click line selection fire immediately on press.
#[derive(Debug, Default)]
struct ClickTracker {
    last_press: Option<(Instant, usize, usize)>,
    count: u8,
}

impl ClickTracker {
    fn record_press(&mut self, now: Instant, col: usize, row: usize) -> SelectionType {
        let is_repeat = self
            .last_press
            .is_some_and(|(prev_at, prev_col, prev_row)| {
                prev_col == col
                    && prev_row == row
                    && now.saturating_duration_since(prev_at) <= MULTI_CLICK_INTERVAL
            });

        self.count = if is_repeat {
            match self.count {
                1 => 2,
                2 => 3,
                _ => 1,
            }
        } else {
            1
        };
        self.last_press = Some((now, col, row));

        match self.count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        }
    }

    fn reset(&mut self) {
        self.last_press = None;
        self.count = 0;
    }
}

pub struct TermcApp {
    runtime: Arc<tokio::runtime::Runtime>,
    available_shells: Vec<ShellProfile>,
    default_shell: ShellProfile,
    profile_store: ProfileStore,
    credentials: Arc<dyn CredentialStore>,
    host_keys: Arc<dyn HostKeyStore>,
    profile_panel: ProfilePanelState,
    profiles_sheet_was_open: bool,
    secret_prompt: Option<SecretPromptState>,
    rename_tab: Option<RenameTabState>,
    active_host_key_pane: Option<PaneId>,
    sftp_open: bool,
    sftp_states: HashMap<PaneId, PaneSftpState>,
    tabs: TabManager,
    spawn_error: Option<String>,
    palette: TerminalPalette,
    font_size: f32,
    selecting: bool,
    click_tracker: ClickTracker,
    scroll_accum: f32,
    last_grid_size: GridSize,
    pending_focus_terminal: bool,
    initialized: bool,
    terminal_focused: bool,
    cursor_blink_epoch: Instant,
    cursor_blink_visible: bool,
}

impl TermcApp {
    pub fn new() -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("termc-async")
                .build()
                .expect("failed to start Tokio runtime"),
        );

        let available_shells = detect_local_shells();
        let default_shell = available_shells
            .first()
            .cloned()
            .unwrap_or_else(default_local_shell);

        let profile_store = ProfileStore::load(ProfileStore::default_config_path());
        let credentials: Arc<dyn CredentialStore> = Arc::new(KeyringCredentialStore::default());
        let known_hosts_path =
            default_known_hosts_path().unwrap_or_else(|| PathBuf::from("known_hosts"));
        let host_keys: Arc<dyn HostKeyStore> = Arc::new(FileHostKeyStore::new(known_hosts_path));

        Self {
            runtime,
            available_shells,
            default_shell,
            profile_store,
            credentials,
            host_keys,
            profile_panel: ProfilePanelState::default(),
            profiles_sheet_was_open: false,
            secret_prompt: None,
            rename_tab: None,
            active_host_key_pane: None,
            sftp_open: false,
            sftp_states: HashMap::new(),
            tabs: TabManager::new(),
            spawn_error: None,
            palette: TerminalPalette::default(),
            font_size: DEFAULT_FONT_SIZE,
            selecting: false,
            click_tracker: ClickTracker::default(),
            scroll_accum: 0.0,
            last_grid_size: GridSize::new(100, 30),
            pending_focus_terminal: true,
            initialized: false,
            terminal_focused: true,
            cursor_blink_epoch: Instant::now(),
            cursor_blink_visible: true,
        }
    }

    fn reset_cursor_blink(&mut self) {
        self.cursor_blink_epoch = Instant::now();
        self.cursor_blink_visible = true;
    }

    fn spawn_tab(&mut self, shell: &ShellProfile, waker: Waker) -> Option<TabId> {
        let size = self.last_grid_size;
        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            waker.wake();
        });
        match LocalPtySession::spawn(shell, size.to_pty_size(), on_event) {
            Ok(session) => {
                self.spawn_error = None;
                let term = TerminalState::new(shell.name.clone(), size, Box::new(session));
                let id = self.tabs.add_tab(shell.clone(), term);
                self.pending_focus_terminal = true;
                self.selecting = false;
                self.click_tracker.reset();
                self.reset_cursor_blink();
                Some(id)
            }
            Err(err) => {
                log::error!("Failed to spawn local shell {}: {err}", shell.name);
                self.spawn_error = Some(err);
                None
            }
        }
    }

    /// Initiate an SSH connection for `profile`, prompting for a password first
    /// if Password auth has no secret stored in Windows Credential Manager.
    fn begin_ssh_connect(
        &mut self,
        profile: SshProfile,
        reconnect_active_tab: bool,
        ui: &mut Ui<'_>,
    ) {
        let stored_secret = match self.credentials.get_secret(&profile.id) {
            Ok(s) => s,
            Err(err) => {
                log::warn!("Credential lookup failed for '{}': {err}", profile.id);
                None
            }
        };

        match &profile.auth {
            SshAuthMethod::Password => {
                if let Some(password) = stored_secret {
                    let waker = ui.waker();
                    self.launch_ssh_session(profile, Some(password), reconnect_active_tab, waker);
                } else {
                    self.secret_prompt = Some(SecretPromptState {
                        profile,
                        is_passphrase: false,
                        reconnect_active_tab,
                        secret: String::new(),
                        save_to_keyring: true,
                    });
                    ui.open_dialog(SECRET_PROMPT_DIALOG_KEY);
                }
            }
            SshAuthMethod::PrivateKey { .. } => {
                let waker = ui.waker();
                self.launch_ssh_session(profile, stored_secret, reconnect_active_tab, waker);
            }
        }
    }

    fn launch_ssh_session(
        &mut self,
        profile: SshProfile,
        secret: Option<String>,
        reconnect_active_tab: bool,
        waker: Waker,
    ) {
        let auth = match &profile.auth {
            SshAuthMethod::Password => SshAuth::Password(secret.unwrap_or_default()),
            SshAuthMethod::PrivateKey { key_path } => SshAuth::PrivateKey {
                key_path: key_path.clone(),
                passphrase: secret.filter(|s| !s.is_empty()),
            },
        };
        let params = SshConnectParams {
            host: profile.host.clone(),
            port: profile.port,
            username: profile.username.clone(),
            auth,
            keepalive_secs: profile.keepalive_secs,
        };
        let size = self.last_grid_size;
        let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            waker.wake();
        });

        let session = SshSession::connect(
            params,
            size.to_pty_size(),
            Arc::clone(&self.host_keys),
            self.runtime.handle(),
            on_event,
        );

        let mut term = TerminalState::new(profile.name.clone(), size, Box::new(session));
        term.set_connecting(format!("Connecting to {}:{}…", profile.host, profile.port));

        if reconnect_active_tab && let Some(pane) = self.tabs.active_pane() {
            let pane_id = pane.id;
            if let Some(mut old_sftp) = self.sftp_states.remove(&pane_id) {
                old_sftp.close();
            }
            self.tabs
                .replace_active_pane_target(SessionTarget::Ssh(profile), term);
        } else {
            self.tabs.add_ssh_tab(profile, term);
        }

        self.spawn_error = None;
        self.pending_focus_terminal = true;
        self.selecting = false;
        self.click_tracker.reset();
        self.reset_cursor_blink();
    }

    fn ensure_initial_tab(&mut self, waker: Waker) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        let shell = self.default_shell.clone();
        self.spawn_tab(&shell, waker);
    }

    fn reconnect_active_tab(&mut self, ui: &mut Ui<'_>) {
        let target = self
            .tabs
            .active_pane()
            .map(|p| p.target.clone())
            .unwrap_or_else(|| SessionTarget::Local(self.default_shell.clone()));

        match target {
            SessionTarget::Local(shell) => {
                let size = self.last_grid_size;
                let waker = ui.waker();
                let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    waker.wake();
                });
                match LocalPtySession::spawn(&shell, size.to_pty_size(), on_event) {
                    Ok(session) => {
                        self.spawn_error = None;
                        let term = TerminalState::new(shell.name.clone(), size, Box::new(session));
                        if self.tabs.active_pane().is_some() {
                            self.tabs.replace_active_pane_terminal(shell, term);
                        } else {
                            self.tabs.add_tab(shell, term);
                        }
                        self.pending_focus_terminal = true;
                        self.reset_cursor_blink();
                    }
                    Err(err) => {
                        log::error!("Failed to reconnect local shell {}: {err}", shell.name);
                        self.spawn_error = Some(err);
                    }
                }
            }
            SessionTarget::Ssh(profile) => {
                // If an encrypted private key failed due to missing/wrong passphrase, prompt now.
                let needs_passphrase_prompt =
                    matches!(profile.auth, SshAuthMethod::PrivateKey { .. })
                        && self
                            .tabs
                            .active_pane()
                            .and_then(|p| p.terminal.last_error())
                            .is_some_and(|e| {
                                let lower = e.to_ascii_lowercase();
                                lower.contains("passphrase") || lower.contains("encrypted")
                            });
                if needs_passphrase_prompt {
                    self.secret_prompt = Some(SecretPromptState {
                        profile,
                        is_passphrase: true,
                        reconnect_active_tab: true,
                        secret: String::new(),
                        save_to_keyring: true,
                    });
                    ui.open_dialog(SECRET_PROMPT_DIALOG_KEY);
                } else {
                    self.begin_ssh_connect(profile, true, ui);
                }
            }
        }
    }

    fn open_profiles_sheet(&mut self, ui: &mut Ui<'_>) {
        self.profile_panel.form = None;
        self.profile_panel.notice = None;
        let groups = self.profile_store.groups();
        self.profile_panel
            .clear_stale_filters(self.profile_store.profiles(), &groups);
        ui.open_dialog(PROFILES_SHEET_KEY);
    }

    fn apply_ssh_import_result(&mut self, result: Result<Vec<SshProfile>, String>) {
        match result {
            Ok(imported) => {
                let report = self.profile_store.import_ssh_config_report(imported);
                let save_err = if report.imported > 0 {
                    self.profile_store.save().err()
                } else {
                    None
                };
                if report.parsed > 0 {
                    self.profile_panel.clear_filters();
                }
                self.profile_panel.notice =
                    Some(format_ssh_import_notice(report, save_err.as_deref()));
            }
            Err(err) => {
                self.profile_panel.notice = Some(ProfileNotice::error(format!(
                    "Failed to import ~/.ssh/config: {err}"
                )));
            }
        }
    }

    fn handle_tab_close(&mut self, id: TabId, ui: &mut Ui<'_>) {
        let pane_ids: Vec<PaneId> = self
            .tabs
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.root.pane_ids())
            .unwrap_or_default();
        if self.tabs.close_tab(id) {
            for pid in pane_ids {
                if let Some(mut sftp) = self.sftp_states.remove(&pid) {
                    sftp.close();
                }
            }
            self.selecting = false;
            if self.tabs.is_empty() {
                ui.request_close();
            } else {
                self.pending_focus_terminal = true;
            }
        }
    }

    fn handle_close_other_tabs(&mut self, keep_id: TabId) {
        let closed_panes = self.tabs.close_other_tabs(keep_id);
        if closed_panes.is_empty() {
            return;
        }
        for pid in closed_panes {
            if let Some(mut sftp) = self.sftp_states.remove(&pid) {
                sftp.close();
            }
        }
        self.selecting = false;
        self.pending_focus_terminal = true;
        self.reset_cursor_blink();
    }

    fn handle_close_all_tabs(&mut self, ui: &mut Ui<'_>) {
        for (_, mut sftp) in self.sftp_states.drain() {
            sftp.close();
        }
        self.tabs.close_all();
        self.selecting = false;
        ui.request_close();
    }

    fn has_blocking_modal(&self, ui: &Ui<'_>) -> bool {
        let sftp_modal_open = self
            .tabs
            .active_pane()
            .and_then(|p| self.sftp_states.get(&p.id))
            .is_some_and(PaneSftpState::has_open_modal);
        self.secret_prompt.is_some()
            || self.rename_tab.is_some()
            || self.active_host_key_pane.is_some()
            || sftp_modal_open
            || ui.is_dialog_open(PROFILES_SHEET_KEY)
            || ui.is_dialog_open(RENAME_TAB_DIALOG_KEY)
    }

    /// Process global multi-tab & SSH manager keyboard shortcuts before forwarding keys to the PTY.
    fn handle_global_shortcuts(&mut self, ui: &mut Ui<'_>) -> Option<Shortcut> {
        // Don't hijack typing when a modal dialog or SFTP modal is active.
        let sftp_modal_open = self
            .tabs
            .active_pane()
            .and_then(|p| self.sftp_states.get(&p.id))
            .is_some_and(PaneSftpState::has_open_modal);
        if self.secret_prompt.is_some()
            || self.rename_tab.is_some()
            || self.active_host_key_pane.is_some()
            || sftp_modal_open
        {
            return None;
        }

        let shortcuts: Vec<Shortcut> = ui.input().shortcuts.clone();
        let mut consumed = None;

        for shortcut in shortcuts {
            // Ctrl+Shift+E -> Toggle SFTP sidebar (when active pane is SSH)
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('e')
            {
                if self.tabs.active_pane().is_some_and(|p| p.target.is_ssh()) {
                    self.sftp_open = !self.sftp_open;
                    if !self.sftp_open {
                        self.pending_focus_terminal = true;
                    }
                }
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+P -> Open SSH Profiles manager
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('p')
            {
                self.open_profiles_sheet(ui);
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+T -> New default tab
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('t')
            {
                let shell = self.default_shell.clone();
                let waker = ui.waker();
                self.spawn_tab(&shell, waker);
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+W -> Close active tab
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('w')
            {
                if let Some(id) = self.tabs.active_tab().map(|t| t.id) {
                    self.handle_tab_close(id, ui);
                }
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Tab / Ctrl+Shift+Tab -> Next / Previous tab
            if shortcut.mods.ctrl && !shortcut.mods.alt && shortcut.key == KeyCode::Named(Key::Tab)
            {
                if shortcut.mods.shift {
                    self.tabs.select_prev();
                } else {
                    self.tabs.select_next();
                }
                self.pending_focus_terminal = true;
                self.selecting = false;
                self.reset_cursor_blink();
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+1..=9 -> Direct tab jump (Ctrl+9 jumps to last tab)
            if shortcut.mods.ctrl
                && !shortcut.mods.alt
                && !shortcut.mods.shift
                && let KeyCode::Char(d @ '1'..='9') = shortcut.key
            {
                let num = (d as u8 - b'1') as usize;
                let target = if d == '9' {
                    self.tabs.len().saturating_sub(1)
                } else {
                    num
                };
                if self.tabs.select_index(target) {
                    self.pending_focus_terminal = true;
                    self.selecting = false;
                    self.reset_cursor_blink();
                }
                consumed = Some(shortcut);
                break;
            }
        }

        consumed
    }

    fn render_top_titlebar(&mut self, ui: &mut Ui<'_>) {
        let active_idx = self.tabs.active_index();
        let tab_views: Vec<TabItemView> = self
            .tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let detail = self
                    .tabs
                    .pane(tab.active_pane)
                    .map(|p| p.target.detail_label())
                    .unwrap_or_else(|| self.default_shell.name.clone());
                TabItemView {
                    id: tab.id,
                    title: self.tabs.tab_title(tab),
                    detail,
                    color: tab.color,
                    active: idx == active_idx,
                    alive: self.tabs.tab_is_alive(tab),
                    connecting: self.tabs.tab_is_connecting(tab),
                }
            })
            .collect();

        let actions = render_titlebar(
            ui,
            &tab_views,
            &self.available_shells,
            &self.default_shell,
            self.profile_store.profiles(),
        );

        for action in actions {
            match action {
                TitlebarAction::SelectTab(id) => {
                    if self.tabs.select_tab(id) {
                        self.selecting = false;
                        self.reset_cursor_blink();
                    }
                    self.pending_focus_terminal = true;
                }
                TitlebarAction::KeepTerminalFocus => {
                    if self.terminal_focused && !self.has_blocking_modal(ui) {
                        self.pending_focus_terminal = true;
                        ui.waker().wake();
                    }
                }
                TitlebarAction::CloseTab(id) => {
                    self.handle_tab_close(id, ui);
                }
                TitlebarAction::CloseOtherTabs(id) => {
                    self.handle_close_other_tabs(id);
                }
                TitlebarAction::CloseAllTabs => {
                    self.handle_close_all_tabs(ui);
                }
                TitlebarAction::RequestRenameTab(id) => {
                    if let Some(tab) = self.tabs.tabs().iter().find(|t| t.id == id) {
                        let current_title = self.tabs.tab_title(tab);
                        let has_custom_title = tab.custom_title.is_some();
                        self.rename_tab = Some(RenameTabState {
                            tab_id: id,
                            title: current_title,
                            has_custom_title,
                            select_all_pending: true,
                        });
                        ui.open_dialog(RENAME_TAB_DIALOG_KEY);
                    }
                }
                TitlebarAction::SetTabColor(id, color) => {
                    self.tabs.set_tab_color(id, color);
                }
                TitlebarAction::NewDefaultTab => {
                    let shell = self.default_shell.clone();
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::NewShellTab(shell) => {
                    let waker = ui.waker();
                    self.spawn_tab(&shell, waker);
                }
                TitlebarAction::ConnectSshProfile(profile) => {
                    self.begin_ssh_connect(profile, false, ui);
                }
                TitlebarAction::OpenProfilesManager => {
                    self.open_profiles_sheet(ui);
                }
                TitlebarAction::Minimize => ui.minimize_window(),
                TitlebarAction::ToggleMaximize => {
                    let max = ui.window_maximized();
                    ui.set_window_maximized(!max);
                }
                TitlebarAction::RequestClose => ui.request_close(),
            }
        }
    }

    fn render_overlays(&mut self, ui: &mut Ui<'_>) {
        // 1. SSH Profiles Manager sheet.
        let profiles_snapshot: Vec<SshProfile> = self.profile_store.profiles().to_vec();
        let groups = self.profile_store.groups();
        let actions =
            render_profiles_sheet(ui, &mut self.profile_panel, &profiles_snapshot, &groups);
        let profiles_open = ui.is_dialog_open(PROFILES_SHEET_KEY);
        if self.profiles_sheet_was_open && !profiles_open && !self.has_blocking_modal(ui) {
            self.pending_focus_terminal = true;
        }
        self.profiles_sheet_was_open = profiles_open;
        for action in actions {
            match action {
                ProfilePanelAction::Connect(profile) => {
                    self.begin_ssh_connect(profile, false, ui);
                }
                ProfilePanelAction::Save { profile, secret } => {
                    let id = self.profile_store.upsert(profile);
                    let mut notices = Vec::new();
                    if let Err(err) = self.profile_store.save() {
                        notices.push(format!("Save failed: {err}"));
                    }
                    if let Some(secret_val) = secret
                        && let Err(err) = self.credentials.set_secret(&id, &secret_val)
                    {
                        notices.push(format!("Credential Manager error: {err}"));
                    }
                    self.profile_panel.notice = if notices.is_empty() {
                        Some(ProfileNotice::success("Profile saved."))
                    } else {
                        Some(ProfileNotice::warning(notices.join(" · ")))
                    };
                }
                ProfilePanelAction::Delete(id) => {
                    self.profile_store.remove(&id);
                    let _ = self.credentials.delete_secret(&id);
                    if let Err(err) = self.profile_store.save() {
                        self.profile_panel.notice =
                            Some(ProfileNotice::error(format!("Failed to save: {err}")));
                    } else {
                        self.profile_panel.notice = Some(ProfileNotice::info("Profile deleted."));
                    }
                }
                ProfilePanelAction::ImportSshConfig => {
                    self.apply_ssh_import_result(load_default_ssh_config());
                }
            }
        }

        // 2. Host Key verification modal (auto-opens when any SSH pane requests confirmation).
        if self.active_host_key_pane.is_none()
            && let Some(pane_id) = self.tabs.find_pending_host_key_pane()
        {
            self.active_host_key_pane = Some(pane_id);
            ui.open_dialog(HOST_KEY_DIALOG_KEY);
        }
        if let Some(pane_id) = self.active_host_key_pane {
            let decision = self
                .tabs
                .pane(pane_id)
                .and_then(|p| p.terminal.pending_host_key())
                .and_then(|prompt| render_host_key_dialog(ui, prompt));

            if let Some(decision) = decision {
                if let Some(pane) = self.tabs.pane_mut(pane_id)
                    && let Some(prompt) = pane.terminal.take_pending_host_key()
                {
                    prompt.respond(decision == HostKeyModalDecision::Trust);
                }
                self.active_host_key_pane = None;
                self.pending_focus_terminal = true;
            } else if self
                .tabs
                .pane(pane_id)
                .and_then(|p| p.terminal.pending_host_key())
                .is_none()
            {
                // Tab was closed or session exited while prompt was open.
                ui.close_dialog(HOST_KEY_DIALOG_KEY);
                self.active_host_key_pane = None;
            }
        }

        // 3. Runtime password / passphrase prompt modal.
        if let Some(mut state) = self.secret_prompt.take() {
            match render_secret_prompt_dialog(ui, &mut state) {
                Some(SecretPromptDecision::Connect) => {
                    if state.save_to_keyring
                        && !state.secret.is_empty()
                        && let Err(err) = self
                            .credentials
                            .set_secret(&state.profile.id, &state.secret)
                    {
                        log::warn!("Failed to save secret to Credential Manager: {err}");
                    }
                    let waker = ui.waker();
                    self.launch_ssh_session(
                        state.profile,
                        Some(state.secret),
                        state.reconnect_active_tab,
                        waker,
                    );
                }
                Some(SecretPromptDecision::Cancel) => {
                    self.pending_focus_terminal = true;
                }
                None => {
                    self.secret_prompt = Some(state);
                }
            }
        }
        // 4. Rename Tab modal dialog.
        if let Some(mut state) = self.rename_tab.take() {
            if !self.tabs.tabs().iter().any(|t| t.id == state.tab_id) {
                ui.close_dialog(RENAME_TAB_DIALOG_KEY);
                self.pending_focus_terminal = true;
            } else {
                match render_rename_tab_dialog(ui, &mut state) {
                    Some(RenameTabDecision::Save(title)) => {
                        self.tabs.set_tab_title(state.tab_id, title);
                        self.pending_focus_terminal = true;
                    }
                    Some(RenameTabDecision::Cancel) => {
                        self.pending_focus_terminal = true;
                    }
                    None => {
                        self.rename_tab = Some(state);
                    }
                }
            }
        }
    }

    fn render_terminal_viewport(&mut self, ui: &mut Ui<'_>, consumed_shortcut: Option<Shortcut>) {
        if self.tabs.is_empty() {
            let err_msg = self
                .spawn_error
                .clone()
                .unwrap_or_else(|| "No active terminal session.".to_string());
            let mut retry = false;
            ui.column()
                .fill()
                .bg(self.palette.background)
                .p(24)
                .gap(12)
                .children(|ui| {
                    ui.heading("Failed to start local shell");
                    ui.text(&err_msg).muted();
                    if ui.button("Launch Default Shell").primary().clicked() {
                        retry = true;
                    }
                });
            if retry {
                let shell = self.default_shell.clone();
                let waker = ui.waker();
                self.spawn_tab(&shell, waker);
            }
            return;
        }

        // Compute cursor blink state BEFORE declaring `custom_area` so blink toggles
        // enter `combined_revision` on the exact frame they flip (zero 1-frame lag).
        let window_focused = ui.window_focused();
        let (pane_id_bits, term_rev, should_blink) = match self.tabs.active_pane() {
            Some(pane) => {
                let cursor_shape = pane.terminal.term.renderable_content().cursor.shape;
                let blink = self.terminal_focused
                    && window_focused
                    && pane.terminal.is_alive()
                    && pane.terminal.preedit().is_empty()
                    && cursor_shape != CursorShape::Hidden;
                (pane.id.0, pane.terminal.revision(), blink)
            }
            None => return,
        };

        if should_blink {
            let (visible, next_delay) = cursor_blink_state(Instant::now(), self.cursor_blink_epoch);
            self.cursor_blink_visible = visible;
            ui.request_repaint_after(next_delay);
        } else {
            self.cursor_blink_visible = true;
        }

        // Compute mixed revision combining active pane identity, blink phase, and terminal revision.
        let blink_bit = u64::from(self.cursor_blink_visible) << 47;
        let combined_revision =
            ((pane_id_bits & 0xffff) << 48) | blink_bit | (term_rev & 0x0000_7fff_ffff_ffff);

        let area = ui
            .custom_area(TERMINAL_AREA_TAG, Sizing::FILL, Sizing::FILL)
            .opaque()
            .ime()
            .keys(TERMINAL_CLAIMED_KEYS)
            .revision(combined_revision)
            .response();

        ui.focus_on_open(&area);
        if !ui.input().pressed
            && !self.has_blocking_modal(ui)
            && std::mem::take(&mut self.pending_focus_terminal)
        {
            ui.focus(&area);
        }

        if area.hovered() {
            ui.set_cursor(CursorIcon::Text);
        }

        let scale = ui.scale_factor();
        let base_font = Font::mono(self.font_size);
        let cm = CellMetrics::from_metrics(ui.font_system().metrics(base_font), scale);

        let rect = area.rect();
        if rect.w > 1.0 && rect.h > 1.0 {
            let (cols, rows) = cm.grid_dimensions(rect.w, rect.h);
            self.last_grid_size = GridSize::new(cols, rows);
            if let Some(pane) = self.tabs.active_pane_mut() {
                pane.terminal.resize(cols, rows);
            }
        }

        let focused = area.focused();
        let effective_focus = focused && window_focused;
        if effective_focus != self.terminal_focused {
            self.terminal_focused = effective_focus;
            if effective_focus {
                self.reset_cursor_blink();
            }
        }
        let mut reconnect_requested = false;
        let mut font_delta: f32 = 0.0;
        let mut font_reset = false;
        let mut copy_text_out: Option<String> = None;
        let mut wrote_user_input = false;

        if let Some(pane) = self.tabs.active_pane_mut() {
            let term = &mut pane.terminal;
            term.set_focused(effective_focus);

            // --- Mouse wheel scrollback ---
            if area.hovered() {
                let scroll_px = ui.input().scroll;
                if scroll_px != 0.0 {
                    self.scroll_accum += scroll_px;
                    let lines = (self.scroll_accum / cm.cell_h).trunc() as i32;
                    if lines != 0 {
                        self.scroll_accum -= lines as f32 * cm.cell_h;
                        term.scroll_lines(-lines);
                    }
                }
            }

            // --- Mouse selection ---
            let grid_size = term.size();
            if area.pressed() && ui.input().pressed {
                ui.focus(&area);
                if let Some((px, py)) = ui.pointer() {
                    let (col, row, right_half) =
                        cm.hit_test(px - rect.x, py - rect.y, grid_size.cols, grid_size.rows);
                    let side = if right_half { Side::Right } else { Side::Left };
                    let kind = self.click_tracker.record_press(Instant::now(), col, row);
                    term.start_selection(col, row, side, kind);
                    self.selecting = true;
                }
            } else if self.selecting && ui.input().down {
                if let Some((px, py)) = ui.pointer() {
                    let (col, row, right_half) =
                        cm.hit_test(px - rect.x, py - rect.y, grid_size.cols, grid_size.rows);
                    let side = if right_half { Side::Right } else { Side::Left };
                    term.update_selection(col, row, side);
                }
            } else if self.selecting && !ui.input().down {
                self.selecting = false;
            }

            // --- Right-click smart copy/paste ---
            if area.secondary_clicked() {
                ui.focus(&area);
                if let Some(selected) = term.selected_text() {
                    copy_text_out = Some(selected);
                    term.clear_selection();
                } else if let Some(clip) = ui.clipboard_text() {
                    let bytes = encode_paste(&clip, term.mode());
                    term.write_input(&bytes);
                }
            }

            // --- Keyboard & IME input (only when terminal has focus) ---
            if focused {
                let ctrl_tab_consumed =
                    consumed_shortcut.is_some_and(|s| s.key == KeyCode::Named(Key::Tab));
                let took_tab = if ctrl_tab_consumed {
                    let _ = ui.take_key(Key::Tab);
                    false
                } else {
                    ui.take_key(Key::Tab)
                };
                let tab_shift = ui.input().shift;

                let mut pasted_via_ime = false;
                let mut pending_writes: Vec<Vec<u8>> = Vec::new();
                let mut preedit_snapshot = String::new();
                let mode = term.mode();

                let has_alt_shortcut =
                    has_encoded_alt_shortcut(&ui.input().shortcuts, consumed_shortcut, mode);

                if let Some(ime) = ui.ime_on(&area) {
                    preedit_snapshot.push_str(ime.preedit());
                    if ime.pasted() {
                        pasted_via_ime = true;
                        let pasted_str = if !ime.text().is_empty() {
                            Some(ime.text().to_owned())
                        } else {
                            ui.clipboard_text()
                        };
                        if let Some(text) = pasted_str {
                            pending_writes.push(encode_paste(&text, mode));
                        }
                    } else if !has_alt_shortcut && !ime.text().is_empty() {
                        pending_writes.push(ime.text().as_bytes().to_vec());
                    }
                }

                if took_tab && term.is_alive() {
                    let seq: &[u8] = if tab_shift { b"\x1b[Z" } else { b"\t" };
                    pending_writes.push(seq.to_vec());
                }

                for &shortcut in &ui.input().shortcuts {
                    if consumed_shortcut == Some(shortcut) {
                        continue;
                    }
                    if pasted_via_ime && is_paste_shortcut(shortcut) {
                        continue;
                    }

                    // Press Enter in an exited tab to reconnect immediately.
                    if !term.is_alive()
                        && !shortcut.mods.ctrl
                        && !shortcut.mods.alt
                        && shortcut.key == KeyCode::Named(Key::Enter)
                    {
                        reconnect_requested = true;
                        continue;
                    }

                    // Scrollback navigation shortcuts (Shift+PageUp/PageDown/Home/End) when not in alt-screen.
                    if shortcut.mods.shift
                        && !shortcut.mods.ctrl
                        && !shortcut.mods.alt
                        && !mode.contains(TermMode::ALT_SCREEN)
                    {
                        match shortcut.key {
                            KeyCode::Named(Key::PageUp) => {
                                term.scroll_page(1);
                                continue;
                            }
                            KeyCode::Named(Key::PageDown) => {
                                term.scroll_page(-1);
                                continue;
                            }
                            KeyCode::Named(Key::Home) => {
                                term.scroll_to_top();
                                continue;
                            }
                            KeyCode::Named(Key::End) => {
                                term.scroll_to_bottom();
                                continue;
                            }
                            _ => {}
                        }
                    }

                    // Font zoom shortcuts: Ctrl+= / Ctrl++ (zoom in), Ctrl+- (zoom out), Ctrl+0 (reset).
                    // Leave Ctrl+Shift+- (Ctrl+_) untouched so it reaches the PTY as 0x1f.
                    if let Some(zoom) = font_zoom_action(shortcut) {
                        match zoom {
                            FontZoomAction::In => font_delta += 1.0,
                            FontZoomAction::Out => font_delta -= 1.0,
                            FontZoomAction::Reset => font_reset = true,
                        }
                        continue;
                    }

                    // Copy: Ctrl+Shift+C always copies; Ctrl+C copies when text is selected,
                    // otherwise sends 0x03 (SIGINT).
                    if shortcut.mods.ctrl
                        && !shortcut.mods.alt
                        && shortcut.key == KeyCode::Char('c')
                    {
                        if shortcut.mods.shift {
                            if let Some(selected) = term.selected_text() {
                                copy_text_out = Some(selected);
                                term.clear_selection();
                            }
                            continue;
                        } else if let Some(selected) = term.selected_text() {
                            copy_text_out = Some(selected);
                            term.clear_selection();
                            continue;
                        }
                    }

                    // Paste fallback if Ctrl+Shift+V didn't trigger `ime.pasted()`.
                    if shortcut.mods.ctrl
                        && shortcut.mods.shift
                        && !shortcut.mods.alt
                        && shortcut.key == KeyCode::Char('v')
                    {
                        if let Some(clip) = ui.clipboard_text() {
                            pending_writes.push(encode_paste(&clip, mode));
                        }
                        continue;
                    }

                    if let Some(bytes) = encode_shortcut(shortcut, mode) {
                        pending_writes.push(bytes);
                    }
                }

                term.set_preedit(&preedit_snapshot);

                if !pending_writes.is_empty() || !preedit_snapshot.is_empty() {
                    wrote_user_input = true;
                }
                for bytes in pending_writes {
                    term.write_input(&bytes);
                }

                if let Some((cx, cy)) = cursor_viewport_point(&term.term) {
                    let caret = cm.cell_rect_local(cx, cy);
                    ui.set_ime_caret(&area, caret);
                }

                if font_reset {
                    self.font_size = DEFAULT_FONT_SIZE;
                    term.bump_revision();
                } else if font_delta != 0.0 {
                    let next = (self.font_size + font_delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    if (next - self.font_size).abs() > f32::EPSILON {
                        self.font_size = next;
                        term.bump_revision();
                    }
                }
            } else {
                term.set_preedit("");
            }
        }

        if wrote_user_input {
            self.reset_cursor_blink();
        }

        if let Some(copied) = copy_text_out {
            ui.copy_text(copied);
        }

        if reconnect_requested {
            self.reconnect_active_tab(ui);
        }
    }

    fn render_active_sftp_sidebar(&mut self, ui: &mut Ui<'_>) {
        if !self.sftp_open {
            return;
        }
        let Some((pane_id, is_ssh, ssh_connected, ssh_handle)) = self.tabs.active_pane().map(|p| {
            (
                p.id,
                p.target.is_ssh(),
                p.terminal.is_alive() && p.terminal.is_connected(),
                p.terminal.ssh_client_handle(),
            )
        }) else {
            return;
        };
        if !is_ssh {
            return;
        }

        let sftp_state = self.sftp_states.entry(pane_id).or_default();

        // Lazily attach an SFTP subsystem channel once the SSH handle is ready.
        if ssh_connected
            && sftp_state.client.is_none()
            && let Some(handle) = ssh_handle.clone()
        {
            let waker = ui.waker();
            let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                waker.wake();
            });
            sftp_state.loading = true;
            sftp_state.error = None;
            sftp_state.client = Some(SftpClient::connect(handle, self.runtime.handle(), on_event));
        }

        let action = render_sftp_sidebar(ui, sftp_state, ssh_connected);

        if let Some(act) = action {
            match act {
                SftpSidebarAction::Close => {
                    self.sftp_open = false;
                    self.pending_focus_terminal = true;
                }
                SftpSidebarAction::TerminalCd(dir) => {
                    let cmd = format!("cd {}\r", shell_quote_single(&dir));
                    if let Some(pane) = self.tabs.active_pane_mut() {
                        pane.terminal.write_input(cmd.as_bytes());
                    }
                    self.pending_focus_terminal = true;
                    self.reset_cursor_blink();
                }
                SftpSidebarAction::ReconnectSftp => {
                    if let Some(sftp_state) = self.sftp_states.get_mut(&pane_id) {
                        sftp_state.close();
                        sftp_state.error = None;
                        if ssh_connected && let Some(handle) = ssh_handle {
                            let waker = ui.waker();
                            let on_event: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                                waker.wake();
                            });
                            sftp_state.loading = true;
                            sftp_state.client =
                                Some(SftpClient::connect(handle, self.runtime.handle(), on_event));
                        }
                    }
                }
            }
        }
    }

    fn render_bottom_statusbar(&mut self, ui: &mut Ui<'_>) {
        let action = if let Some(pane) = self.tabs.active_pane() {
            let sz = pane.terminal.size();
            let target_label = pane.target.detail_label();
            let view = StatusbarView {
                target_label: &target_label,
                is_ssh: pane.target.is_ssh(),
                sftp_open: self.sftp_open && pane.target.is_ssh(),
                tab_index: self.tabs.active_index(),
                tab_count: self.tabs.len(),
                cols: sz.cols,
                rows: sz.rows,
                font_size: self.font_size,
                alive: pane.terminal.is_alive(),
                connected: pane.terminal.is_connected(),
                status_message: pane.terminal.status_message(),
                exit_code: pane.terminal.exit_code(),
                scroll_offset: pane.terminal.display_offset(),
                last_error: pane.terminal.last_error(),
            };
            render_statusbar(ui, &view)
        } else {
            let view = StatusbarView {
                target_label: &self.default_shell.name,
                is_ssh: false,
                sftp_open: false,
                tab_index: 0,
                tab_count: 0,
                cols: 0,
                rows: 0,
                font_size: self.font_size,
                alive: false,
                connected: false,
                status_message: None,
                exit_code: None,
                scroll_offset: 0,
                last_error: self.spawn_error.as_deref(),
            };
            render_statusbar(ui, &view)
        };

        if let Some(act) = action {
            match act {
                StatusbarAction::Reconnect => {
                    self.reconnect_active_tab(ui);
                }
                StatusbarAction::ScrollToBottom => {
                    if let Some(pane) = self.tabs.active_pane_mut() {
                        pane.terminal.scroll_to_bottom();
                    }
                    self.pending_focus_terminal = true;
                }
                StatusbarAction::ToggleSftp => {
                    self.sftp_open = !self.sftp_open;
                    if !self.sftp_open {
                        self.pending_focus_terminal = true;
                    }
                }
            }
        }
    }

    fn poll_sessions_and_sync_blink(&mut self) {
        let active_rev_before = self.tabs.active_pane().map(|p| p.terminal.revision());
        self.tabs.poll_all_sessions();
        let active_rev_after = self.tabs.active_pane().map(|p| p.terminal.revision());
        if active_rev_after != active_rev_before {
            self.reset_cursor_blink();
        }
        for sftp in self.sftp_states.values_mut() {
            sftp.poll_events();
        }
    }
}

impl App for TermcApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        self.poll_sessions_and_sync_blink();
        if self.tabs.has_pending_output() {
            app.waker().wake();
        }
        if app.windows().is_empty() {
            app.quit();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        #[cfg(windows)]
        crate::windows_dpi_guard::ensure_installed();

        let waker = ui.waker();
        self.ensure_initial_tab(waker);

        self.poll_sessions_and_sync_blink();
        if self.tabs.has_pending_output() {
            ui.waker().wake();
        }

        let consumed_shortcut = self.handle_global_shortcuts(ui);

        ui.column()
            .fill()
            .bg(self.palette.background)
            .children(|ui| {
                self.render_top_titlebar(ui);
                ui.row().fill().children(|ui| {
                    self.render_terminal_viewport(ui, consumed_shortcut);
                    self.render_active_sftp_sidebar(ui);
                });
                self.render_bottom_statusbar(ui);
            });

        self.render_overlays(ui);
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag == TERMINAL_AREA_TAG
            && let Some(pane) = self.tabs.active_pane()
        {
            render_terminal(
                frame,
                rect,
                &pane.terminal,
                &self.palette,
                self.font_size,
                self.cursor_blink_visible,
            );
        }
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        for (_, mut sftp) in self.sftp_states.drain() {
            sftp.close();
        }
        self.tabs.close_all();
        true
    }
}

fn format_ssh_import_notice(report: SshImportReport, save_err: Option<&str>) -> ProfileNotice {
    if report.parsed == 0 {
        ProfileNotice::info(
            "No concrete host entries found in ~/.ssh/config (parsed 0, imported 0, skipped 0).",
        )
    } else if report.imported > 0 {
        if let Some(err) = save_err {
            ProfileNotice::warning(format!(
                "~/.ssh/config: parsed {}, imported {} new, skipped {}, but save failed: {err}",
                report.parsed, report.imported, report.skipped
            ))
        } else {
            ProfileNotice::success(format!(
                "~/.ssh/config: parsed {}, imported {} new, skipped {}.",
                report.parsed, report.imported, report.skipped
            ))
        }
    } else {
        ProfileNotice::info(format!(
            "~/.ssh/config up to date: parsed {}, imported 0 new, skipped {}.",
            report.parsed, report.skipped
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontZoomAction {
    In,
    Out,
    Reset,
}

fn font_zoom_action(shortcut: Shortcut) -> Option<FontZoomAction> {
    if !shortcut.mods.ctrl || shortcut.mods.alt || shortcut.mods.cmd {
        return None;
    }
    match shortcut.key {
        KeyCode::Char('=') | KeyCode::Char('+') => Some(FontZoomAction::In),
        KeyCode::Char('-') if !shortcut.mods.shift => Some(FontZoomAction::Out),
        KeyCode::Char('0') if !shortcut.mods.shift => Some(FontZoomAction::Reset),
        _ => None,
    }
}

/// Compute `(cursor_visible, delay_until_next_toggle)` from `epoch` using
/// `CURSOR_BLINK_INTERVAL`.
fn cursor_blink_state(now: Instant, epoch: Instant) -> (bool, Duration) {
    let interval_ms = CURSOR_BLINK_INTERVAL.as_millis() as u64;
    let elapsed_ms = now.saturating_duration_since(epoch).as_millis() as u64;
    let visible = (elapsed_ms / interval_ms).is_multiple_of(2);
    let remaining_ms = (interval_ms - (elapsed_ms % interval_ms)).max(1);
    (visible, Duration::from_millis(remaining_ms))
}

fn is_paste_shortcut(shortcut: Shortcut) -> bool {
    (shortcut.mods.ctrl && shortcut.key == KeyCode::Char('v'))
        || (shortcut.mods.shift
            && !shortcut.mods.ctrl
            && shortcut.key == KeyCode::Named(Key::Insert))
}

fn has_encoded_alt_shortcut(
    shortcuts: &[Shortcut],
    consumed_shortcut: Option<Shortcut>,
    mode: TermMode,
) -> bool {
    shortcuts.iter().any(|&shortcut| {
        consumed_shortcut != Some(shortcut)
            && shortcut.mods.alt
            && !shortcut.mods.ctrl
            && !shortcut.mods.cmd
            && encode_shortcut(shortcut, mode).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen, Theme};

    #[test]
    fn click_tracker_cycles_single_double_triple_and_resets() {
        let mut tracker = ClickTracker::default();
        let t0 = Instant::now();

        assert_eq!(tracker.record_press(t0, 5, 2), SelectionType::Simple);
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(120), 5, 2),
            SelectionType::Semantic
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(240), 5, 2),
            SelectionType::Lines
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(320), 5, 2),
            SelectionType::Simple
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(360), 6, 2),
            SelectionType::Simple
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(900), 6, 2),
            SelectionType::Simple
        );
    }

    #[test]
    fn alt_shortcut_detection_prevents_double_text_send() {
        let alt_b = Shortcut::new('b').alt();
        assert!(has_encoded_alt_shortcut(&[alt_b], None, TermMode::empty()));

        let plain_a = Shortcut::new('a');
        let enter = Shortcut::new(Key::Enter);
        assert!(!has_encoded_alt_shortcut(
            &[plain_a, enter],
            None,
            TermMode::empty()
        ));
    }

    #[test]
    fn font_zoom_shortcuts_match_and_leave_ctrl_underscore_for_pty() {
        assert_eq!(
            font_zoom_action(Shortcut::new('=').ctrl()),
            Some(FontZoomAction::In)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('+').ctrl()),
            Some(FontZoomAction::In)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('-').ctrl()),
            Some(FontZoomAction::Out)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('0').ctrl()),
            Some(FontZoomAction::Reset)
        );
        assert_eq!(font_zoom_action(Shortcut::new('-').ctrl().shift()), None);
    }

    #[test]
    fn cursor_blink_toggles_every_interval_and_reports_remaining_delay() {
        let epoch = Instant::now();
        let (vis0, rem0) = cursor_blink_state(epoch, epoch);
        assert!(vis0);
        assert_eq!(rem0, CURSOR_BLINK_INTERVAL);

        let (vis1, rem1) = cursor_blink_state(epoch + Duration::from_millis(200), epoch);
        assert!(vis1);
        assert_eq!(rem1, Duration::from_millis(330));

        let (vis2, rem2) = cursor_blink_state(epoch + CURSOR_BLINK_INTERVAL, epoch);
        assert!(!vis2);
        assert_eq!(rem2, CURSOR_BLINK_INTERVAL);

        let (vis3, _) = cursor_blink_state(epoch + CURSOR_BLINK_INTERVAL * 2, epoch);
        assert!(vis3);
    }

    #[test]
    fn offscreen_multi_tab_and_profiles_sheet_render() {
        let mut app = TermcApp::new();
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::dark());

        // Frame 1 initializes the default local shell tab.
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.tabs.len(), 1);

        // Open a second tab via Ctrl+Shift+T shortcut.
        ctx.input.push_shortcut(Shortcut::command('t').shift());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs.active_index(), 1);

        // Open SSH Profiles sheet via Ctrl+Shift+P and render a frame cleanly.
        ctx.input.push_shortcut(Shortcut::command('p').shift());
        ctx.frame(&mut target, &mut app);

        // Switch back to Tab 1 via Ctrl+1.
        ctx.input.push_shortcut(Shortcut::new('1').ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.tabs.active_index(), 0);

        // Switch next via Ctrl+Tab.
        ctx.input.push_shortcut(Shortcut::new(Key::Tab).ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.tabs.active_index(), 1);

        // Close active tab via Ctrl+Shift+W.
        ctx.input.push_shortcut(Shortcut::command('w').shift());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs.active_index(), 0);

        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (1100, 700));
        assert!(!snap.pixels.is_empty());

        app.tabs.close_all();
    }

    #[test]
    fn focus_policy_titlebar_keeps_focus_and_sftp_blurs_until_closed() {
        use crate::session::{PtySize, SessionBackend, SessionEvent};

        struct DummyBackend;
        impl SessionBackend for DummyBackend {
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
                true
            }
            fn close(&self) {}
        }

        let mut app = TermcApp::new();
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::dark());

        // Frame 1: initialize and focus terminal.
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.terminal_focused, "terminal should start focused");

        // Click titlebar empty drag space (x=600, y=18): terminal must keep focus.
        ctx.input.pointer = Some((600.0, 18.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.terminal_focused,
            "clicking titlebar drag area should preserve terminal focus"
        );

        // Click already-active tab pill (x=100, y=18): terminal must keep focus.
        ctx.input.pointer = Some((100.0, 18.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.terminal_focused,
            "clicking already-active tab should preserve terminal focus"
        );

        // Add an SSH tab and open its SFTP sidebar.
        let profile = SshProfile {
            id: "test-prod".to_string(),
            name: "prod".to_string(),
            group: None,
            host: "10.0.0.1".to_string(),
            port: 22,
            username: "root".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let term = TerminalState::new(
            "prod".to_string(),
            GridSize::new(80, 24),
            Box::new(DummyBackend),
        );
        app.tabs.add_ssh_tab(profile, term);
        app.sftp_open = true;
        app.pending_focus_terminal = true;
        ctx.frame(&mut target, &mut app);
        assert!(app.terminal_focused, "SSH terminal should be focused");

        // Click inside the right-docked SFTP sidebar (x=950, y=200): terminal must lose focus.
        ctx.input.pointer = Some((950.0, 200.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            !app.terminal_focused,
            "clicking SFTP sidebar should blur terminal"
        );

        // Close SFTP sidebar via Ctrl+Shift+E: focus must return to terminal.
        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(!app.sftp_open);
        assert!(
            app.terminal_focused,
            "closing SFTP sidebar should restore terminal focus"
        );

        app.tabs.close_all();
    }

    #[test]
    fn format_ssh_import_notice_covers_all_report_variants() {
        let empty = format_ssh_import_notice(
            SshImportReport {
                parsed: 0,
                imported: 0,
                skipped: 0,
            },
            None,
        );
        assert_eq!(empty.tone, crate::ui::profiles::ProfileNoticeTone::Info);
        assert!(empty.message.contains("parsed 0"));
        assert!(empty.message.contains("imported 0"));
        assert!(empty.message.contains("skipped 0"));

        let added = format_ssh_import_notice(
            SshImportReport {
                parsed: 4,
                imported: 3,
                skipped: 1,
            },
            None,
        );
        assert_eq!(added.tone, crate::ui::profiles::ProfileNoticeTone::Success);
        assert!(added.message.contains("parsed 4"));
        assert!(added.message.contains("imported 3 new"));
        assert!(added.message.contains("skipped 1"));

        let save_failed = format_ssh_import_notice(
            SshImportReport {
                parsed: 2,
                imported: 2,
                skipped: 0,
            },
            Some("disk full"),
        );
        assert_eq!(
            save_failed.tone,
            crate::ui::profiles::ProfileNoticeTone::Warning
        );
        assert!(save_failed.message.contains("parsed 2"));
        assert!(save_failed.message.contains("imported 2 new"));
        assert!(save_failed.message.contains("skipped 0"));
        assert!(save_failed.message.contains("disk full"));

        let up_to_date = format_ssh_import_notice(
            SshImportReport {
                parsed: 3,
                imported: 0,
                skipped: 3,
            },
            None,
        );
        assert_eq!(
            up_to_date.tone,
            crate::ui::profiles::ProfileNoticeTone::Info
        );
        assert!(up_to_date.message.contains("parsed 3"));
        assert!(up_to_date.message.contains("imported 0 new"));
        assert!(up_to_date.message.contains("skipped 3"));
    }

    #[test]
    fn apply_ssh_import_result_updates_notice_clears_filters_and_handles_reimport_and_error() {
        let temp_dir =
            std::env::temp_dir().join(format!("termc_app_import_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let temp_path = temp_dir.join("profiles.toml");

        let mut app = TermcApp::new();
        app.profile_store = ProfileStore::load(temp_path.clone());
        app.profile_panel.search_query = "stale-filter".to_string();
        app.profile_panel.selected_group = Some("Old Group".to_string());

        let batch = vec![
            SshProfile {
                id: "ip-git".to_string(),
                name: "192.168.31.254".to_string(),
                group: Some("SSH Config".to_string()),
                host: "192.168.31.254".to_string(),
                port: 2222,
                username: "git".to_string(),
                auth: SshAuthMethod::Password,
                keepalive_secs: 30,
            },
            SshProfile {
                id: "ip-nqcpn".to_string(),
                name: "192.168.31.254".to_string(),
                group: Some("SSH Config".to_string()),
                host: "192.168.31.254".to_string(),
                port: 49999,
                username: "nqcpn".to_string(),
                auth: SshAuthMethod::Password,
                keepalive_secs: 30,
            },
        ];

        // First import adds both, saves to temp_path, and clears stale filters.
        app.apply_ssh_import_result(Ok(batch.clone()));
        assert_eq!(app.profile_store.profiles().len(), 2);
        assert!(app.profile_panel.search_query.is_empty());
        assert_eq!(app.profile_panel.selected_group, None);
        let notice = app.profile_panel.notice.as_ref().expect("import notice");
        assert_eq!(notice.tone, crate::ui::profiles::ProfileNoticeTone::Success);
        assert!(notice.message.contains("parsed 2"));
        assert!(notice.message.contains("imported 2 new"));
        assert!(notice.message.contains("skipped 0"));
        assert!(temp_path.exists());

        // Re-import with stale filters set skips both and clears filters so entries remain visible.
        app.profile_panel.search_query = "missing".to_string();
        app.profile_panel.selected_group = Some("Other".to_string());
        app.apply_ssh_import_result(Ok(batch));
        assert_eq!(app.profile_store.profiles().len(), 2);
        assert!(app.profile_panel.search_query.is_empty());
        assert_eq!(app.profile_panel.selected_group, None);
        let reimport_notice = app.profile_panel.notice.as_ref().expect("reimport notice");
        assert_eq!(
            reimport_notice.tone,
            crate::ui::profiles::ProfileNoticeTone::Info
        );
        assert!(reimport_notice.message.contains("parsed 2"));
        assert!(reimport_notice.message.contains("imported 0 new"));
        assert!(reimport_notice.message.contains("skipped 2"));

        // Error case sets an error notice without touching existing profiles.
        app.apply_ssh_import_result(Err("permission denied".to_string()));
        let err_notice = app.profile_panel.notice.as_ref().expect("error notice");
        assert_eq!(
            err_notice.tone,
            crate::ui::profiles::ProfileNoticeTone::Error
        );
        assert!(err_notice.message.contains("permission denied"));
        assert_eq!(app.profile_store.profiles().len(), 2);

        app.tabs.close_all();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
