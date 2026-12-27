//! Top-level CPUI application: Tabby-style frameless multi-tab titlebar,
//! local ConPTY + async SSH sessions, SSH Profile manager, and terminal viewport.
//!
//! State is explicitly separated into [`AppServices`] (process-wide runtime,
//! detected shells, profile/credential/known-hosts stores) and [`WindowState`]
//! (per-window tabs, SFTP sidebars, viewport interaction, and modal overlays)
//! so tabs can be detached and merged across windows cleanly.

mod chrome;
mod overlays;
mod session_ops;
mod shortcuts;
mod tab_drag;
#[cfg(test)]
mod tests;
mod viewport;

use std::collections::HashMap;
#[cfg(not(test))]
use std::path::PathBuf;
use std::sync::Arc;

use cpui::{App, AppControl, Bitmap, Frame, Rect, Ui, Window};

use crate::profile::{
    CredentialStore, KeyringCredentialStore, ProfileStore, default_known_hosts_path,
};
use crate::session::ssh::HostKeyStore;
use crate::session::{ShellProfile, default_local_shell, detect_local_shells};
use crate::settings::{AppSettings, SessionStore, SettingsStore};
use crate::tabs::{PaneId, TabGroupId, TabId, TabManager};
use crate::terminal::palette::TerminalPalette;
use crate::ui::notifications::NotificationCenter;
use crate::ui::sftp::PaneSftpState;
use crate::ui::titlebar::{
    CrossWindowDropTarget, TITLEBAR_HEIGHT, TabStripDropZone, VERTICAL_RAIL_COLLAPSED_WIDTH,
    VERTICAL_RAIL_EXPANDED_WIDTH,
};

use self::overlays::OverlayState;
use self::session_ops::FileHostKeyStore;
use self::tab_drag::DragHoverRaiseState;
use self::viewport::{TERMINAL_AREA_TAG, ViewportState};

#[cfg(test)]
fn next_test_temp_seq() -> u64 {
    static NEXT_TEST_TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT_TEST_TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn resolve_default_shell(
    available_shells: &[ShellProfile],
    preferred_id: Option<&str>,
) -> ShellProfile {
    if let Some(id) = preferred_id
        && let Some(found) = available_shells.iter().find(|s| s.id == id)
    {
        return found.clone();
    }
    available_shells
        .first()
        .cloned()
        .unwrap_or_else(default_local_shell)
}

/// Process-wide services shared across windows.
struct AppServices {
    runtime: Arc<tokio::runtime::Runtime>,
    available_shells: Vec<ShellProfile>,
    default_shell: ShellProfile,
    settings_store: SettingsStore,
    session_store: SessionStore,
    profile_store: ProfileStore,
    credentials: Arc<dyn CredentialStore>,
    host_keys: Arc<dyn HostKeyStore>,
    app_icon: Option<Bitmap>,
    #[cfg(test)]
    use_mock_local_pty: bool,
}

impl AppServices {
    fn new() -> Self {
        #[cfg(not(test))]
        {
            Self::from_settings_store(SettingsStore::load_default())
        }
        #[cfg(test)]
        {
            Self::from_settings_store(SettingsStore::in_memory())
        }
    }

    fn from_settings_store(settings_store: SettingsStore) -> Self {
        #[cfg(not(test))]
        let session_store = SessionStore::default_store();
        #[cfg(test)]
        let session_store = if settings_store.is_persistent() {
            SessionStore::at_path(settings_store.path().with_file_name("session.toml"))
        } else {
            SessionStore::disabled()
        };

        #[cfg(not(test))]
        let (profile_store, credentials, known_hosts_path) = {
            let profile_store = ProfileStore::load(ProfileStore::default_config_path());
            let credentials: Arc<dyn CredentialStore> = Arc::new(KeyringCredentialStore::default());
            let known_hosts_path =
                default_known_hosts_path().unwrap_or_else(|| PathBuf::from("known_hosts"));
            (profile_store, credentials, known_hosts_path)
        };
        #[cfg(test)]
        let (profile_store, credentials, known_hosts_path) = {
            let _ = (KeyringCredentialStore::default, default_known_hosts_path);
            let pid = std::process::id();
            let seq = next_test_temp_seq();
            let profile_store = ProfileStore::load(
                std::env::temp_dir().join(format!("termc-test-profiles-{pid}-{seq}.toml")),
            );
            let credentials: Arc<dyn CredentialStore> =
                Arc::new(crate::profile::MemoryCredentialStore::default());
            let known_hosts_path =
                std::env::temp_dir().join(format!("termc-test-known-hosts-{pid}-{seq}"));
            (profile_store, credentials, known_hosts_path)
        };

        Self::build(
            settings_store,
            session_store,
            profile_store,
            credentials,
            known_hosts_path,
            #[cfg(test)]
            false,
        )
    }

    #[cfg(test)]
    fn from_test_stores(
        settings_store: SettingsStore,
        session_store: SessionStore,
        profile_store: ProfileStore,
    ) -> Self {
        let credentials: Arc<dyn CredentialStore> =
            Arc::new(crate::profile::MemoryCredentialStore::default());
        let known_hosts_path = session_store.path().parent().map_or_else(
            || {
                std::env::temp_dir().join(format!(
                    "termc-test-known-hosts-{}-{}",
                    std::process::id(),
                    next_test_temp_seq()
                ))
            },
            |dir| {
                if dir.as_os_str().is_empty() {
                    std::env::temp_dir().join(format!(
                        "termc-test-known-hosts-{}-{}",
                        std::process::id(),
                        next_test_temp_seq()
                    ))
                } else {
                    dir.join("known_hosts")
                }
            },
        );
        Self::build(
            settings_store,
            session_store,
            profile_store,
            credentials,
            known_hosts_path,
            true,
        )
    }

    fn build(
        settings_store: SettingsStore,
        session_store: SessionStore,
        profile_store: ProfileStore,
        credentials: Arc<dyn CredentialStore>,
        known_hosts_path: std::path::PathBuf,
        #[cfg(test)] use_mock_local_pty: bool,
    ) -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("termc-async")
                .build()
                .expect("failed to start Tokio runtime"),
        );

        crate::i18n::apply_locale(settings_store.settings().language);

        let available_shells = detect_local_shells();
        let default_shell = resolve_default_shell(
            &available_shells,
            settings_store.settings().default_shell_id.as_deref(),
        );

        let host_keys: Arc<dyn HostKeyStore> = Arc::new(FileHostKeyStore::new(known_hosts_path));
        let app_icon = crate::load_app_icon();

        Self {
            runtime,
            available_shells,
            default_shell,
            settings_store,
            session_store,
            profile_store,
            credentials,
            host_keys,
            app_icon,
            #[cfg(test)]
            use_mock_local_pty,
        }
    }

    fn default_shell(&self) -> ShellProfile {
        resolve_default_shell(
            &self.available_shells,
            self.settings_store.settings().default_shell_id.as_deref(),
        )
    }

    fn sync_default_shell(&mut self) {
        self.default_shell = self.default_shell();
    }
}

/// Tracked screen-space geometry and native identity for one Termc window,
/// used for Chrome-like cross-window drag-to-merge hit-testing.
#[derive(Debug, Clone, Copy)]
pub(super) struct WindowGeometry {
    pub(super) bounds: Rect,
    pub(super) scale: f32,
    pub(super) native_hwnd: usize,
    pub(super) z_order: u64,
    pub(super) was_focused: bool,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        Self {
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            scale: 1.0,
            native_hwnd: 0,
            z_order: 0,
            was_focused: false,
        }
    }
}

/// Active cross-window tab hover state tracked across windows so the hovered
/// target window renders a live drop-target highlight and insertion bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CrossWindowHover {
    pub(super) source_window: Window,
    pub(super) target: CrossWindowDropTarget,
}

/// Per-window workspace, chrome, viewport, and overlay state.
struct WindowState {
    window_number: u64,
    tabs: TabManager,
    sftp_states: HashMap<PaneId, PaneSftpState>,
    spawn_error: Option<String>,
    palette: TerminalPalette,
    font_size: f32,
    cursor_blink: bool,
    initialized: bool,
    /// True once this window donated its final tab to another window and is
    /// waiting for CPUI to finish closing it.
    closing_after_transfer: bool,
    /// True while the user has explicitly closed every remaining tab of this
    /// window (tab X, middle-click, Ctrl+Shift+W, Close Group, Close All) and
    /// the window is waiting for CPUI to finish closing it. Explicit last-tab
    /// close clears the saved session snapshot instead of preserving closed
    /// tabs. Cleared whenever a tab is spawned, reconnected, or merged into
    /// this window so a stale flag never survives and later wipes a snapshot.
    explicitly_closed_last_tab: bool,
    /// True only when this window was the final live window at the moment its
    /// last tab(s) were explicitly closed. Only such a window may clear
    /// `session.toml` in `close_window_state`; a non-final emptied window must
    /// never wipe a snapshot saved by another window that closes later.
    explicitly_closed_final_window: bool,
    /// Edge-style Vertical Tabs layout preference (false = Horizontal, true = Vertical).
    vertical_tabs: bool,
    /// When `vertical_tabs` is true, whether the left rail is collapsed to compact icon mode.
    vertical_rail_collapsed: bool,
    /// Transient hover-peek expansion while `vertical_rail_collapsed` is true.
    vertical_rail_hover_peek: bool,
    /// True while any menu hosted by the EXPANDED (hover-peek overlay) rail — tab/group
    /// right-click context menus, the launcher dropdown, or any nested submenu — is open;
    /// keeps hover-peek expanded so the menu host stays mounted while the pointer is on
    /// menu/submenu items outside the 200px rail band.
    vertical_rail_expanded_menu_open: bool,
    /// Suppresses immediate hover-peek right after clicking Collapse until the pointer leaves
    /// the collapsed 40px rail (kept so the collapse click does not instantly re-expand peek).
    vertical_rail_peek_suppressed: bool,
    viewport: ViewportState,
    overlays: OverlayState,
    /// Last laid-out visible tab pill/row rectangles in window logical coordinates
    /// for drag reordering and cross-window merge hit-testing.
    tab_strip_rects: Vec<(TabId, Rect)>,
    /// Last laid-out tab group pill/header rectangles in window logical coordinates.
    group_header_rects: Vec<(TabGroupId, Rect)>,
    /// Last laid-out vertical rail bounding rect when in vertical tabs mode.
    vertical_rail_rect: Option<Rect>,
    #[cfg(test)]
    vertical_rail_launcher_button_rect: Option<Rect>,
    #[cfg(test)]
    sftp_button_rect: Rect,
    #[cfg(test)]
    profiles_button_rect: Rect,
    #[cfg(test)]
    settings_button_rect: Rect,
    #[cfg(test)]
    titlebar_new_tab_button_rect: Option<Rect>,
    #[cfg(test)]
    titlebar_close_button_rect: Rect,
    #[cfg(test)]
    vertical_rail_new_tab_button_rect: Option<Rect>,
    #[cfg(test)]
    vertical_rail_toggle_button_rect: Option<Rect>,
    #[cfg(test)]
    titlebar_toggle_slot_rect: Option<Rect>,
    #[cfg(test)]
    titlebar_toggle_button_rect: Option<Rect>,
    /// Exact pointer coordinates captured on mouse-down over a tab so
    /// single-tab window drags preserve the grab offset cleanly.
    pending_tab_grab: Option<(TabId, (f32, f32))>,
    geometry: WindowGeometry,
    notifications: NotificationCenter,
    notification_bell_rect: Rect,
    notification_error_status_rect: Option<Rect>,
    notification_panel_rect: Option<Rect>,
}

impl WindowState {
    fn new(window_number: u64, settings: &AppSettings) -> Self {
        Self {
            window_number,
            tabs: TabManager::new(),
            sftp_states: HashMap::new(),
            spawn_error: None,
            palette: TerminalPalette::default(),
            font_size: settings.font_size,
            cursor_blink: settings.cursor_blink,
            initialized: false,
            closing_after_transfer: false,
            explicitly_closed_last_tab: false,
            explicitly_closed_final_window: false,
            vertical_tabs: settings.default_vertical_tabs,
            vertical_rail_collapsed: settings.default_vertical_rail_collapsed,
            vertical_rail_hover_peek: false,
            vertical_rail_expanded_menu_open: false,
            vertical_rail_peek_suppressed: false,
            viewport: ViewportState::new(),
            overlays: OverlayState::default(),
            tab_strip_rects: Vec::new(),
            group_header_rects: Vec::new(),
            vertical_rail_rect: None,
            #[cfg(test)]
            vertical_rail_launcher_button_rect: None,
            #[cfg(test)]
            sftp_button_rect: Rect::default(),
            #[cfg(test)]
            profiles_button_rect: Rect::default(),
            #[cfg(test)]
            settings_button_rect: Rect::default(),
            #[cfg(test)]
            titlebar_new_tab_button_rect: None,
            #[cfg(test)]
            titlebar_close_button_rect: Rect::default(),
            #[cfg(test)]
            vertical_rail_new_tab_button_rect: None,
            #[cfg(test)]
            vertical_rail_toggle_button_rect: None,
            #[cfg(test)]
            titlebar_toggle_slot_rect: None,
            #[cfg(test)]
            titlebar_toggle_button_rect: None,
            pending_tab_grab: None,
            geometry: WindowGeometry::default(),
            notifications: NotificationCenter::new(),
            notification_bell_rect: Rect::default(),
            notification_error_status_rect: None,
            notification_panel_rect: None,
        }
    }

    /// True when this window has been emptied by an explicit last-tab close
    /// and is waiting for CPUI to finish closing it. Treated like
    /// `closing_after_transfer` so a closing window never accepts drops.
    pub(super) fn is_closing(&self) -> bool {
        self.closing_after_transfer || self.explicitly_closed_last_tab
    }

    /// Record that a tab is now present in this window. Any pending explicit
    /// last-tab close state is stale and must not exclude this window from
    /// snapshots or clear `session.toml` when it later closes.
    pub(super) fn note_tab_added(&mut self) {
        self.explicitly_closed_last_tab = false;
        self.explicitly_closed_final_window = false;
    }

    pub(super) fn reset_vertical_rail_peek(&mut self) {
        self.vertical_rail_hover_peek = false;
        self.vertical_rail_expanded_menu_open = false;
        self.vertical_rail_peek_suppressed = false;
    }

    pub(super) fn window_title(&self) -> String {
        match self.tabs.active_tab().map(|t| self.tabs.tab_title(t)) {
            Some(title) if !title.is_empty() => format!("{title} — Termc"),
            _ => "Termc".to_string(),
        }
    }

    pub(super) fn apply_font_size(&mut self, font_size: f32) {
        self.font_size = font_size;
        self.tabs.bump_all_revisions();
    }

    pub(super) fn apply_cursor_blink(&mut self, blink: bool) {
        self.cursor_blink = blink;
        self.viewport.reset_cursor_blink();
        self.tabs.bump_all_revisions();
    }

    pub(super) fn apply_scrollback_lines(&mut self, scrollback_lines: usize) {
        self.tabs.set_scrollback_lines(scrollback_lines);
    }

    pub(super) fn effective_vertical_rail_width(&self) -> f32 {
        if !self.vertical_rail_collapsed || self.vertical_rail_hover_peek {
            VERTICAL_RAIL_EXPANDED_WIDTH
        } else {
            VERTICAL_RAIL_COLLAPSED_WIDTH
        }
    }

    pub(super) fn tab_group_memberships(&self) -> Vec<(TabId, TabGroupId)> {
        self.tabs
            .tabs()
            .iter()
            .filter_map(|t| t.group_id.map(|gid| (t.id, gid)))
            .collect()
    }

    pub(super) fn active_drop_zone(&self) -> TabStripDropZone {
        if self.vertical_tabs {
            let rail_width = self
                .vertical_rail_rect
                .map_or_else(|| self.effective_vertical_rail_width(), |r| r.w);
            let bottom = self.geometry.bounds.h.max(TITLEBAR_HEIGHT);
            TabStripDropZone::VerticalRail {
                rail_width,
                top: 0.0,
                bottom,
            }
        } else {
            TabStripDropZone::HorizontalTitlebar
        }
    }
}

pub struct TermcApp {
    services: AppServices,
    /// Window whose [`WindowState`] is currently loaded into `self.window`.
    active_window: Window,
    /// Active window's state (kept as a direct field so `viewport.rs` and
    /// per-window UI helpers operate transparently on the window being built).
    window: WindowState,
    /// All other open windows' states.
    inactive_windows: HashMap<Window, WindowState>,
    /// Monotonic counter for generating unique [`Window::named`] identifiers
    /// and user-facing window numbers (`1` is reserved for `Window::MAIN`).
    next_window_id: u64,
    /// Monotonic focus sequence number for deterministic Z-order hit-testing.
    z_order_seq: u64,
    /// Live cross-window drag hover state shared across windows.
    cross_window_hover: Option<CrossWindowHover>,
    /// Deduplication & boundary-hysteresis state for raising whichever Termc window
    /// is hovered during an active tab drag without stealing focus/capture.
    drag_hover_raise: DragHoverRaiseState,
    /// Window to bring to foreground in the next [`App::update`] tick (e.g.
    /// after merging a tab into an existing window).
    pending_focus_window: Option<Window>,
    /// Deferred outbound Windows OLE drag-and-drop request initiated from an
    /// SFTP sidebar row and executed in [`App::update`] outside `App::ui`.
    #[cfg(windows)]
    pending_sftp_drag: Option<crate::windows_sftp_drag::OutboundSftpDrag>,
    /// Ensures startup session restoration runs at most once per process.
    startup_session_restored: bool,
}

impl TermcApp {
    pub fn new() -> Self {
        Self::from_services(AppServices::new())
    }

    #[cfg(test)]
    fn new_with_settings_store(settings_store: SettingsStore) -> Self {
        Self::from_services(AppServices::from_settings_store(settings_store))
    }

    #[cfg(test)]
    fn new_with_test_stores(
        settings_store: SettingsStore,
        session_store: SessionStore,
        profile_store: ProfileStore,
    ) -> Self {
        Self::from_services(AppServices::from_test_stores(
            settings_store,
            session_store,
            profile_store,
        ))
    }

    fn from_services(services: AppServices) -> Self {
        let initial_window = WindowState::new(1, services.settings_store.settings());
        Self {
            services,
            active_window: Window::MAIN,
            window: initial_window,
            inactive_windows: HashMap::new(),
            next_window_id: 2,
            z_order_seq: 0,
            cross_window_hover: None,
            drag_hover_raise: DragHoverRaiseState::default(),
            pending_focus_window: None,
            #[cfg(windows)]
            pending_sftp_drag: None,
            startup_session_restored: false,
        }
    }

    /// Swap `self.window` so it holds the [`WindowState`] for `target`.
    fn activate_window(&mut self, target: Window) {
        if self.active_window == target {
            return;
        }
        let next_state = self.inactive_windows.remove(&target).unwrap_or_else(|| {
            let num = self.next_window_id;
            self.next_window_id += 1;
            WindowState::new(num, self.services.settings_store.settings())
        });
        let prev_state = std::mem::replace(&mut self.window, next_state);
        let prev_window = std::mem::replace(&mut self.active_window, target);
        self.inactive_windows.insert(prev_window, prev_state);
    }

    fn sync_window_geometry(&mut self, ui: &Ui<'_>) {
        let (w, h) = ui.window_size();
        let (x, y) = ui
            .window_position()
            .unwrap_or((self.window.geometry.bounds.x, self.window.geometry.bounds.y));
        self.window.geometry.bounds = Rect::new(x, y, w, h);
        self.window.geometry.scale = ui.scale_factor();

        #[cfg(windows)]
        {
            use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = ui.window_handle()
                && let RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                self.window.geometry.native_hwnd = win32.hwnd.get() as usize;
            }
        }

        let focused = ui.window_focused();
        if focused && (!self.window.geometry.was_focused || self.window.geometry.z_order == 0) {
            self.z_order_seq += 1;
            self.window.geometry.z_order = self.z_order_seq;
        }
        self.window.geometry.was_focused = focused;
    }

    /// Total number of tracked windows (active + inactive).
    #[cfg(test)]
    fn window_count(&self) -> usize {
        1 + self.inactive_windows.len()
    }

    fn reset_cursor_blink(&mut self) {
        self.window.viewport.reset_cursor_blink();
    }

    fn active_sftp_modal_open(&self) -> bool {
        self.window.tabs.active_tab_sftp_open()
            && self
                .window
                .tabs
                .active_pane()
                .and_then(|p| self.window.sftp_states.get(&p.id))
                .is_some_and(PaneSftpState::has_open_modal)
    }

    pub(super) fn toggle_active_tab_sftp(&mut self) {
        if let Some(is_open) = self.window.tabs.toggle_active_tab_sftp()
            && !is_open
        {
            self.window.viewport.request_focus();
        }
    }

    fn has_modal_input_capture(&self) -> bool {
        self.window.overlays.has_modal_input_capture() || self.active_sftp_modal_open()
    }

    fn has_blocking_modal(&self, ui: &Ui<'_>) -> bool {
        self.window.overlays.has_blocking_dialog(ui) || self.active_sftp_modal_open()
    }
}

impl App for TermcApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        let open_windows = app.windows();
        if open_windows.is_empty() {
            self.close_all_windows();
            app.quit();
            return;
        }

        // Clean up any tracked window state that is no longer open in CPUI.
        let stale: Vec<Window> = self
            .inactive_windows
            .keys()
            .copied()
            .filter(|w| !open_windows.contains(w))
            .collect();
        let active_is_stale = !open_windows.contains(&self.active_window);
        let any_tracked_remains = (!active_is_stale)
            || self
                .inactive_windows
                .keys()
                .any(|w| open_windows.contains(w));
        if (!stale.is_empty() || active_is_stale) && !any_tracked_remains {
            self.save_session_snapshot_if_enabled();
        }
        let mut removed_any = false;
        for win in stale {
            self.drag_hover_raise.on_window_closed(win);
            if self
                .cross_window_hover
                .is_some_and(|h| h.source_window == win || h.target.target_window == win)
            {
                self.cross_window_hover = None;
            }
            if let Some(mut state) = self.inactive_windows.remove(&win) {
                state.close_all_sessions();
                removed_any = true;
            }
        }
        if active_is_stale && let Some(&next_win) = self.inactive_windows.keys().next() {
            let closed_active = self.active_window;
            self.drag_hover_raise.on_window_closed(closed_active);
            if self.cross_window_hover.is_some_and(|h| {
                h.source_window == closed_active || h.target.target_window == closed_active
            }) {
                self.cross_window_hover = None;
            }
            self.window.close_all_sessions();
            if let Some(next_state) = self.inactive_windows.remove(&next_win) {
                self.active_window = next_win;
                self.window = next_state;
                removed_any = true;
            }
        }
        if removed_any && any_tracked_remains {
            self.save_session_snapshot_if_enabled();
        }

        if let Some(win) = self.pending_focus_window.take()
            && open_windows.contains(&win)
        {
            app.focus_window(win);
        }

        #[cfg(windows)]
        if let Some(drag) = self.pending_sftp_drag.take() {
            crate::windows_sftp_drag::start_outbound_drag(drag);
        }

        self.window.poll_sessions_and_sync_blink();
        let mut has_pending = self.window.tabs.has_pending_output();
        for state in self.inactive_windows.values_mut() {
            state.poll_sessions_and_sync_blink();
            has_pending |= state.tabs.has_pending_output();
        }
        if has_pending {
            app.waker().wake();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.activate_window(ui.window());
        ui.set_locale(crate::i18n::current_locale().to_cpui_locale());

        #[cfg(windows)]
        crate::windows_dpi_guard::ensure_installed_for_ui(ui);

        self.sync_window_geometry(ui);

        if self.window.is_closing() {
            ui.column()
                .fill()
                .bg(self.window.palette.background)
                .children(|_| {});
            ui.request_close();
            return;
        }

        self.ensure_initial_session(ui);

        self.poll_sessions_and_sync_blink();
        if self.window.tabs.has_pending_output() {
            ui.waker().wake();
        }

        ui.set_title(self.window.window_title());

        let consumed_shortcut = self.handle_global_shortcuts(ui);

        let (_, root_resp) = ui
            .column()
            .fill()
            .bg(self.window.palette.background)
            .children_with_response(|ui| {
                self.render_top_titlebar(ui);
                if self.window.overlays.settings.open {
                    self.window.reset_vertical_rail_peek();
                    self.sync_terminal_blur_for_settings();
                    self.render_settings_workspace(ui);
                } else if self.window.vertical_tabs {
                    self.sync_vertical_rail_hover_peek(ui);
                    let is_peek_overlay =
                        self.window.vertical_rail_collapsed && self.window.vertical_rail_hover_peek;
                    ui.stack().fill().children(|ui| {
                        ui.row().fill().children(|ui| {
                            if is_peek_overlay {
                                ui.column()
                                    .w(VERTICAL_RAIL_COLLAPSED_WIDTH)
                                    .h_fill()
                                    .children(|_| {});
                            } else {
                                self.render_left_vertical_rail(ui, false);
                            }
                            self.render_terminal_viewport(ui, consumed_shortcut);
                            self.render_active_sftp_sidebar(ui);
                        });
                        if is_peek_overlay {
                            ui.row().absolute().left(0).top(0).bottom(0).children(|ui| {
                                self.render_left_vertical_rail(ui, true);
                            });
                        }
                    });
                } else {
                    self.window.vertical_rail_rect = None;
                    self.window.reset_vertical_rail_peek();
                    ui.row().fill().children(|ui| {
                        self.render_terminal_viewport(ui, consumed_shortcut);
                        self.render_active_sftp_sidebar(ui);
                    });
                }
                self.render_bottom_statusbar(ui);
            });

        self.finish_tab_drag(ui, &root_resp);
        self.render_overlays(ui);
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag == TERMINAL_AREA_TAG {
            self.paint_terminal_viewport(frame, rect);
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        // OS window close / Alt+F4 / titlebar RequestClose: preserve open tabs
        // unless this window was explicitly emptied by closing its last tab(s).
        self.drag_hover_raise.on_window_closed(window);
        self.close_window_state(window);
        true
    }
}

impl Drop for TermcApp {
    fn drop(&mut self) {
        // Closing the window or exiting while tabs remain open persists the
        // session snapshot. Windows emptied by an explicit last-tab close are
        // excluded (and already cleared) by `capture_window_snapshot`.
        self.save_session_snapshot_if_enabled();
    }
}
