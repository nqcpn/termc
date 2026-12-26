//! Top-level CPUI application: Tabby-style frameless multi-tab titlebar,
//! local ConPTY + async SSH sessions, SSH Profile manager, and terminal viewport.
//!
//! State is explicitly separated into [`AppServices`] (process-wide runtime,
//! detected shells, profile/credential/known-hosts stores) and [`WindowState`]
//! (per-window tabs, SFTP sidebars, viewport interaction, and modal overlays)
//! so tabs can later be detached into additional windows cleanly.

mod chrome;
mod overlays;
mod session_ops;
mod shortcuts;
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

use self::chrome::DragHoverRaiseState;
use self::overlays::OverlayState;
use self::session_ops::FileHostKeyStore;
use self::viewport::{TERMINAL_AREA_TAG, ViewportState};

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
            let profile_store = ProfileStore::load(
                std::env::temp_dir()
                    .join(format!("termc-test-profiles-{}.toml", std::process::id())),
            );
            let credentials: Arc<dyn CredentialStore> =
                Arc::new(crate::profile::MemoryCredentialStore::default());
            let known_hosts_path =
                std::env::temp_dir().join(format!("termc-test-known-hosts-{}", std::process::id()));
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
            || std::env::temp_dir().join(format!("termc-test-known-hosts-{}", std::process::id())),
            |dir| {
                if dir.as_os_str().is_empty() {
                    std::env::temp_dir()
                        .join(format!("termc-test-known-hosts-{}", std::process::id()))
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

        if let Some(tab) = self.window.tabs.active_tab() {
            let tab_title = self.window.tabs.tab_title(tab);
            ui.set_title(format_args!("{tab_title} — Termc"));
        } else {
            ui.set_title("Termc");
        }

        let consumed_shortcut = self.handle_global_shortcuts(ui);

        let (_, root_resp) = ui
            .column()
            .fill()
            .bg(self.window.palette.background)
            .children_with_response(|ui| {
                self.render_top_titlebar(ui);
                if self.window.overlays.settings.open {
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_expanded_menu_open = false;
                    self.window.vertical_rail_peek_suppressed = false;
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
                    self.window.vertical_rail_hover_peek = false;
                    self.window.vertical_rail_expanded_menu_open = false;
                    self.window.vertical_rail_peek_suppressed = false;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{SshAuthMethod, SshProfile};
    use crate::terminal::state::{GridSize, TerminalState};
    use cpui::{Context, Key, Offscreen, Shortcut, Theme};

    #[test]
    fn offscreen_multi_tab_and_profiles_sheet_render() {
        let mut app = TermcApp::new();
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::dark());

        // Frame 1 initializes the default local shell tab.
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 1);

        // Open a second tab via Ctrl+Shift+T shortcut.
        ctx.input.push_shortcut(Shortcut::command('t').shift());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 2);
        assert_eq!(app.window.tabs.active_index(), 1);

        // Open Settings directly to SSH Profiles via Ctrl+Shift+P and render cleanly.
        ctx.input.push_shortcut(Shortcut::command('p').shift());
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            crate::ui::settings::SettingsCategory::Profiles
        );

        // Close Settings via Ctrl+, before testing tab switching shortcuts.
        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);

        // Switch back to Tab 1 via Ctrl+1.
        ctx.input.push_shortcut(Shortcut::new('1').ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_index(), 0);

        // Switch next via Ctrl+Tab.
        ctx.input.push_shortcut(Shortcut::new(Key::Tab).ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_index(), 1);

        // Close active tab via Ctrl+Shift+W.
        ctx.input.push_shortcut(Shortcut::command('w').shift());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(app.window.tabs.active_index(), 0);

        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (1100, 700));
        assert!(!snap.pixels.is_empty());

        app.window.tabs.close_all();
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
        assert!(
            app.window.viewport.terminal_focused,
            "terminal should start focused"
        );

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
            app.window.viewport.terminal_focused,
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
            app.window.viewport.terminal_focused,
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
        let ssh_tab = app.window.tabs.add_ssh_tab(profile, term);
        assert!(app.window.tabs.set_tab_sftp_open(ssh_tab, true));
        app.window.viewport.pending_focus_terminal = true;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.window.viewport.terminal_focused,
            "SSH terminal should be focused"
        );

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
            !app.window.viewport.terminal_focused,
            "clicking SFTP sidebar should blur terminal"
        );

        // Close SFTP sidebar via Ctrl+Shift+E: focus must return to terminal.
        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert!(!app.window.tabs.tab_sftp_open(ssh_tab));
        assert!(
            app.window.viewport.terminal_focused,
            "closing SFTP sidebar should restore terminal focus"
        );

        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_mouse_reporting_shift_bypass_and_alt_scroll() {
        use crate::session::{PtySize, SessionBackend, SessionEvent};
        use parking_lot::Mutex;

        struct RecordingBackend {
            written: Arc<Mutex<Vec<Vec<u8>>>>,
        }

        impl SessionBackend for RecordingBackend {
            fn write(&self, data: &[u8]) -> std::io::Result<()> {
                self.written.lock().push(data.to_vec());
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

        let written = Arc::new(Mutex::new(Vec::new()));
        let mut app = TermcApp::new();
        app.window.initialized = true;
        let term = TerminalState::new(
            "mouse-test",
            GridSize::new(80, 24),
            Box::new(RecordingBackend {
                written: Arc::clone(&written),
            }),
        );
        app.window
            .tabs
            .add_tab(app.services.default_shell.clone(), term);

        let mut target = Offscreen::new(1000.0, 600.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Populate a line of text and enable SGR + drag reporting (1002 + 1006).
        app.window
            .tabs
            .active_pane_mut()
            .unwrap()
            .terminal
            .feed_bytes(b"hello world from termc\r\n\x1b[?1002h\x1b[?1006h");
        ctx.frame(&mut target, &mut app);
        written.lock().clear();

        // 1. Left press -> drag across cells -> release forwards SGR events and suppresses local selection.
        ctx.input.pointer = Some((60.0, 100.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);

        ctx.input.pressed = false;
        ctx.input.pointer = Some((140.0, 100.0));
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);

        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);

        let sent: Vec<String> = written
            .lock()
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert_eq!(sent.len(), 3, "expected Press, Drag, Release; got {sent:?}");
        assert!(sent[0].starts_with("\x1b[<0;") && sent[0].ends_with('M'));
        assert!(sent[1].starts_with("\x1b[<32;") && sent[1].ends_with('M'));
        assert!(sent[2].starts_with("\x1b[<0;") && sent[2].ends_with('m'));
        assert!(
            app.window
                .tabs
                .active_pane()
                .unwrap()
                .terminal
                .selected_text()
                .is_none(),
            "mouse reporting must suppress local text selection"
        );

        // 2. Right click forwards Right Press + Release instead of local paste/copy.
        written.lock().clear();
        ctx.input.pointer = Some((100.0, 100.0));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        let right_sent: Vec<String> = written
            .lock()
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert_eq!(right_sent.len(), 2, "got {right_sent:?}");
        assert!(right_sent[0].starts_with("\x1b[<2;") && right_sent[0].ends_with('M'));
        assert!(right_sent[1].starts_with("\x1b[<2;") && right_sent[1].ends_with('m'));

        // 3. Wheel up forwards SGR wheel 64.
        written.lock().clear();
        ctx.input.pointer = Some((100.0, 100.0));
        ctx.input.scroll = -30.0;
        ctx.frame(&mut target, &mut app);
        let wheel_sent: Vec<String> = written
            .lock()
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert!(!wheel_sent.is_empty());
        assert!(wheel_sent[0].starts_with("\x1b[<64;") && wheel_sent[0].ends_with('M'));

        // 4. Holding Shift bypasses mouse reporting so local drag selection works.
        written.lock().clear();
        ctx.input.shift = true;
        ctx.input.pointer = Some((15.0, 56.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);

        ctx.input.pressed = false;
        ctx.input.pointer = Some((120.0, 56.0));
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);

        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.shift = false;

        assert!(
            written.lock().is_empty(),
            "Shift+drag must bypass mouse reporting"
        );
        assert!(
            app.window
                .tabs
                .active_pane()
                .unwrap()
                .terminal
                .selected_text()
                .is_some(),
            "Shift+drag should produce a local text selection"
        );

        // 5. Turning off mouse reporting and entering alt-screen + app-cursor enables arrow wheel fallback.
        app.window
            .tabs
            .active_pane_mut()
            .unwrap()
            .terminal
            .feed_bytes(b"\x1b[?1002l\x1b[?1006l\x1b[?1049h\x1b[?1h");
        ctx.frame(&mut target, &mut app);
        written.lock().clear();

        ctx.input.pointer = Some((100.0, 100.0));
        ctx.input.scroll = -30.0;
        ctx.frame(&mut target, &mut app);
        let alt_up = written.lock().clone();
        assert!(!alt_up.is_empty());
        assert!(alt_up.iter().all(|b| b == b"\x1bOA"));

        app.window.tabs.close_all();
    }

    struct TrackingBackend {
        alive: Arc<std::sync::atomic::AtomicBool>,
        close_calls: Arc<std::sync::atomic::AtomicUsize>,
        incoming: Arc<std::sync::Mutex<std::collections::VecDeque<crate::session::SessionEvent>>>,
    }

    impl TrackingBackend {
        fn new() -> (
            Box<Self>,
            Arc<std::sync::atomic::AtomicUsize>,
            Arc<std::sync::Mutex<std::collections::VecDeque<crate::session::SessionEvent>>>,
        ) {
            let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let close_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let incoming = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
            let backend = Box::new(Self {
                alive,
                close_calls: Arc::clone(&close_calls),
                incoming: Arc::clone(&incoming),
            });
            (backend, close_calls, incoming)
        }
    }

    impl crate::session::SessionBackend for TrackingBackend {
        fn write(&self, _data: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn resize(&self, _size: crate::session::PtySize) -> std::io::Result<()> {
            Ok(())
        }
        fn try_recv(&self) -> Option<crate::session::SessionEvent> {
            self.incoming.lock().unwrap().pop_front()
        }
        fn is_alive(&self) -> bool {
            self.alive.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn close(&self) {
            self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
            self.close_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn drag_tab_reorders_within_titlebar_and_detaches_live_session_into_new_window() {
        use crate::session::SessionEvent;
        use crate::tabs::TabColor;
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.font_size = 16.0;

        // Tab A: local shell with custom title & color.
        let (backend_a, closes_a, _in_a) = TrackingBackend::new();
        let shell_a = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let term_a = TerminalState::new("PowerShell".to_string(), GridSize::new(80, 24), backend_a);
        let tab_a = app.window.tabs.add_tab(shell_a, term_a);
        app.window
            .tabs
            .set_tab_title(tab_a, Some("Build Watch".to_string()));
        app.window.tabs.set_tab_color(tab_a, Some(TabColor::Cyan));

        // Tab B: SSH tab with custom title, color, and live SFTP sidebar state.
        let (backend_b, closes_b, in_b) = TrackingBackend::new();
        let profile_b = SshProfile {
            id: "prod-db".to_string(),
            name: "prod-db".to_string(),
            group: None,
            host: "10.0.0.42".to_string(),
            port: 22,
            username: "deploy".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let term_b = TerminalState::new("prod-db".to_string(), GridSize::new(80, 24), backend_b);
        let tab_b = app.window.tabs.add_ssh_tab(profile_b, term_b);
        app.window
            .tabs
            .set_tab_title(tab_b, Some("Prod DB".to_string()));
        app.window.tabs.set_tab_color(tab_b, Some(TabColor::Red));
        let pane_b = app.window.tabs.active_pane().unwrap().id;
        let sftp_b = PaneSftpState {
            current_dir: "/var/log/app".to_string(),
            ..Default::default()
        };
        app.window.sftp_states.insert(pane_b, sftp_b);
        assert!(app.window.tabs.set_tab_sftp_open(tab_b, true));

        let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("main target");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_window_position(Some((100.0, 80.0)));

        // Frame 1: lay out tabs [tab_a, tab_b].
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.window.tabs.len(), 2);
        assert_eq!(app.window.tabs.tabs()[0].id, tab_a);
        assert_eq!(app.window.tabs.tabs()[1].id, tab_b);

        // 1. Horizontal drag of tab_a past tab_b's midpoint inside the titlebar -> reorder only.
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((390.0, 22.0));
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let reorder_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert!(
            reorder_out.open_windows.is_empty(),
            "horizontal drag inside titlebar must reorder without detaching"
        );
        assert_eq!(app.window.tabs.tabs()[0].id, tab_b);
        assert_eq!(app.window.tabs.tabs()[1].id, tab_a);
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);
        assert_eq!(closes_b.load(Ordering::SeqCst), 0);

        // Settle layout so tab_strip_rects reflect [tab_b, tab_a].
        ctx_main.frame(&mut target_main, &mut app);

        // 2. Vertical drag of tab_b (now at index 0) past detach threshold -> opens new window!
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((260.0, 150.0));
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let detach_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert_eq!(
            detach_out.open_windows.len(),
            1,
            "dragging beyond vertical threshold should open a new window"
        );
        let (detached_win, detached_opts) = detach_out.open_windows[0].clone();
        assert!(!detached_opts.decorations);
        assert_eq!(detached_opts.title, "Prod DB — Termc");
        assert!(detached_opts.position.is_some());
        assert_eq!(app.window_count(), 2);

        // Main window retains only tab_a; neither session was closed.
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(app.window.tabs.tabs()[0].id, tab_a);
        assert!(app.window.sftp_states.is_empty());
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);
        assert_eq!(closes_b.load(Ordering::SeqCst), 0);

        // 3. Render the newly detached window in its own CPUI Context & Offscreen target.
        let mut target_detached = Offscreen::new(1100.0, 700.0, 1.0).expect("detached target");
        let mut ctx_detached = Context::new(Theme::dark());
        ctx_detached.set_windows(detached_win, &[Window::MAIN, detached_win]);

        // Push live backend output to tab_b to prove the session stayed live across detach.
        in_b.lock()
            .unwrap()
            .push_back(SessionEvent::Output(b"detached-live-output\r\n".to_vec()));
        ctx_detached.frame(&mut target_detached, &mut app);

        assert_eq!(app.active_window, detached_win);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(
            app.window
                .tabs
                .tab_title(app.window.tabs.active_tab().unwrap()),
            "Prod DB"
        );
        assert_eq!(
            app.window.tabs.active_tab().unwrap().color,
            Some(TabColor::Red)
        );
        assert_eq!(app.window.font_size, 16.0);
        assert!(app.window.tabs.active_tab_sftp_open());
        let new_pane_b = app.window.tabs.active_pane().unwrap().id;
        assert_eq!(
            app.window
                .sftp_states
                .get(&new_pane_b)
                .map(|s| s.current_dir.as_str()),
            Some("/var/log/app")
        );
        assert!(app.window.tabs.active_pane().unwrap().terminal.is_alive());

        // 4. Single-tab window cannot detach its only tab via drag.
        ctx_detached.input.pointer = Some((100.0, 18.0));
        ctx_detached.input.pressed = true;
        ctx_detached.input.down = true;
        ctx_detached.frame(&mut target_detached, &mut app);
        ctx_detached.input.pressed = false;
        ctx_detached.input.pointer = Some((100.0, 200.0));
        ctx_detached.frame(&mut target_detached, &mut app);
        ctx_detached.input.down = false;
        ctx_detached.input.released = true;
        let single_out = ctx_detached.frame(&mut target_detached, &mut app);
        ctx_detached.input.released = false;
        assert!(single_out.open_windows.is_empty());
        assert_eq!(app.window_count(), 2);

        // 5. Closing the detached window closes ONLY tab_b, leaving Window::MAIN intact.
        assert!(app.close_requested(detached_win));
        assert_eq!(closes_b.load(Ordering::SeqCst), 1);
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);
        assert_eq!(app.window_count(), 1);
        assert_eq!(app.active_window, Window::MAIN);
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN]);
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(app.window.tabs.tabs()[0].id, tab_a);

        // 6. Closing the last window closes tab_a cleanly.
        assert!(app.close_requested(Window::MAIN));
        assert_eq!(closes_a.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn closing_main_window_keeps_detached_window_alive_with_shared_services() {
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;

        let (backend_a, closes_a, _in_a) = TrackingBackend::new();
        let (backend_b, closes_b, _in_b) = TrackingBackend::new();
        let shell = ShellProfile {
            id: "bash".to_string(),
            name: "Bash".to_string(),
            program: "bash".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let _tab_a = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Tab A".to_string(), GridSize::new(80, 24), backend_a),
        );
        let tab_b = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Tab B".to_string(), GridSize::new(80, 24), backend_b),
        );

        let mut target_main = Offscreen::new(1000.0, 640.0, 1.0).expect("main target");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.frame(&mut target_main, &mut app);

        // Detach tab_b via vertical drag.
        ctx_main.input.pointer = Some((280.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((280.0, 160.0));
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        let (detached_win, _) = out.open_windows[0].clone();
        assert_eq!(app.window_count(), 2);

        // Close Window::MAIN first: only tab_a closes, detached window survives!
        assert!(app.close_requested(Window::MAIN));
        assert_eq!(closes_a.load(Ordering::SeqCst), 1);
        assert_eq!(closes_b.load(Ordering::SeqCst), 0);
        assert_eq!(app.window_count(), 1);
        assert_eq!(app.active_window, detached_win);

        // Detached window renders cleanly and still shares AppServices.
        let mut target_detached = Offscreen::new(1000.0, 640.0, 1.0).expect("detached target");
        let mut ctx_detached = Context::new(Theme::dark());
        ctx_detached.set_windows(detached_win, &[detached_win]);
        ctx_detached.frame(&mut target_detached, &mut app);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(
            app.window
                .tabs
                .tab_title(app.window.tabs.active_tab().unwrap()),
            "Tab B"
        );
        let _ = tab_b;

        assert!(app.close_requested(detached_win));
        assert_eq!(closes_b.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cross_window_drag_merge_multi_tab_and_single_tab_closes_empty_source_and_moves_single_tab() {
        use crate::session::SessionEvent;
        use crate::tabs::TabColor;
        use crate::ui::titlebar::CrossWindowDropTarget;
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        // Window 1 (MAIN) at (0, 0) size (800, 600): Tab A (local) + Tab B (SSH with SFTP).
        let (backend_a, closes_a, in_a) = TrackingBackend::new();
        let tab_a = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Local A".to_string(), GridSize::new(80, 24), backend_a),
        );
        app.window
            .tabs
            .set_tab_title(tab_a, Some("Local A".to_string()));
        app.window.tabs.set_tab_color(tab_a, Some(TabColor::Blue));

        let (backend_b, closes_b, in_b) = TrackingBackend::new();
        let profile_b = SshProfile {
            id: "prod-ssh".to_string(),
            name: "prod-ssh".to_string(),
            group: None,
            host: "10.0.1.5".to_string(),
            port: 22,
            username: "ops".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let tab_b = app.window.tabs.add_ssh_tab(
            profile_b,
            TerminalState::new("prod-ssh".to_string(), GridSize::new(80, 24), backend_b),
        );
        app.window
            .tabs
            .set_tab_title(tab_b, Some("Prod SSH".to_string()));
        app.window.tabs.set_tab_color(tab_b, Some(TabColor::Green));
        let pane_b = app.window.tabs.active_pane().unwrap().id;
        app.window.sftp_states.insert(
            pane_b,
            PaneSftpState {
                current_dir: "/srv/data".to_string(),
                ..Default::default()
            },
        );
        assert!(app.window.tabs.set_tab_sftp_open(tab_b, true));

        // Window 2 at (900, 0) size (800, 600): Tab C + Tab D.
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, &AppSettings::default());
        state2.initialized = true;
        let (backend_c, closes_c, _in_c) = TrackingBackend::new();
        let (backend_d, closes_d, _in_d) = TrackingBackend::new();
        state2.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Win2 C".to_string(), GridSize::new(80, 24), backend_c),
        );
        state2.tabs.add_tab(
            shell,
            TerminalState::new("Win2 D".to_string(), GridSize::new(80, 24), backend_d),
        );
        app.inactive_windows.insert(win2, state2);
        app.next_window_id = 3;

        let mut target_main = Offscreen::new(800.0, 600.0, 1.0).expect("main target");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2]);
        ctx_main.set_window_position(Some((0.0, 0.0)));

        let mut target_win2 = Offscreen::new(800.0, 600.0, 1.0).expect("win2 target");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &[Window::MAIN, win2]);
        ctx_win2.set_window_position(Some((900.0, 0.0)));

        // Lay out both windows so bounds and tab_strip_rects are populated.
        ctx_main.frame(&mut target_main, &mut app);
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.window_count(), 2);

        // 1. Drag Tab B (index 1 in MAIN, x~230..420) across onto Win2's titlebar
        //    between Win2 C (mid ~131) and Win2 D (mid ~325) -> screen (1100, 18) -> slot 1.
        ctx_main.input.pointer = Some((280.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((1100.0, 18.0));
        ctx_main.frame(&mut target_main, &mut app);

        // Live cross-window hover targets Win2 at exact insertion slot 1.
        assert_eq!(
            app.cross_window_hover,
            Some(CrossWindowHover {
                source_window: Window::MAIN,
                target: CrossWindowDropTarget {
                    target_window: win2,
                    insert_slot: 1,
                    target_group: None,
                },
            })
        );
        // Win2 renders cleanly with the live drop-target highlight & insertion indicator.
        ctx_win2.frame(&mut target_win2, &mut app);

        // Release over Win2's titlebar -> merges live Tab B into Win2 at index 1.
        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let merge_multi_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert!(!merge_multi_out.request_close);
        assert!(merge_multi_out.open_windows.is_empty());
        assert_eq!(app.cross_window_hover, None);
        assert_eq!(app.pending_focus_window, Some(win2));
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);
        assert_eq!(closes_b.load(Ordering::SeqCst), 0);

        // MAIN keeps only Tab A; SFTP state was moved out.
        assert_eq!(app.active_window, Window::MAIN);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(app.window.tabs.tabs()[0].id, tab_a);
        assert!(app.window.sftp_states.is_empty());

        // Render Win2: verify Tab B landed at index 1 with live session, title, color & SFTP.
        in_b.lock()
            .unwrap()
            .push_back(SessionEvent::Output(b"merged-ssh-output\r\n".to_vec()));
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.active_window, win2);
        assert_eq!(app.window.tabs.len(), 3);
        let win2_titles: Vec<String> = app
            .window
            .tabs
            .tabs()
            .iter()
            .map(|t| app.window.tabs.tab_title(t))
            .collect();
        assert_eq!(win2_titles, vec!["Win2 C", "Prod SSH", "Win2 D"]);
        assert_eq!(app.window.tabs.active_index(), 1);
        assert_eq!(
            app.window.tabs.active_tab().unwrap().color,
            Some(TabColor::Green)
        );
        assert!(app.window.tabs.active_tab_sftp_open());
        let merged_pane_b = app.window.tabs.active_pane().unwrap().id;
        assert_eq!(
            app.window
                .sftp_states
                .get(&merged_pane_b)
                .map(|s| s.current_dir.as_str()),
            Some("/srv/data")
        );
        assert!(app.window.tabs.active_pane().unwrap().terminal.is_alive());

        // 2. Single-tab window (MAIN) dragged outside any other Termc window moves
        //    smoothly without creating a duplicate window or losing Tab A.
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((250.0, 220.0));
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let move_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert!(move_out.open_windows.is_empty());
        assert!(!move_out.request_close);
        assert_eq!(
            move_out.window_position,
            Some((150.0, 202.0)),
            "single-tab drag outside other windows should move window preserving grab offset"
        );
        assert_eq!(app.window_count(), 2);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);

        // Apply the moved window position to ctx_main and settle layout.
        ctx_main.set_window_position(Some((150.0, 202.0)));
        ctx_main.frame(&mut target_main, &mut app);

        // 3. Single-tab window (MAIN at (150, 202)) dragged onto Win2's titlebar at
        //    screen (960, 18) -> local in MAIN (810, -184) -> local in Win2 (60, 18) -> slot 0.
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((810.0, -184.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(
            app.cross_window_hover,
            Some(CrossWindowHover {
                source_window: Window::MAIN,
                target: CrossWindowDropTarget {
                    target_window: win2,
                    insert_slot: 0,
                    target_group: None,
                },
            })
        );

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let merge_single_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert!(
            merge_single_out.request_close,
            "emptied single-tab source window must request close after merge"
        );
        assert!(app.window.closing_after_transfer);
        assert_eq!(app.pending_focus_window, Some(win2));
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);

        // Simulate CPUI closing the emptied source window: transferred Tab A stays live!
        assert!(app.close_requested(Window::MAIN));
        assert_eq!(closes_a.load(Ordering::SeqCst), 0);
        assert_eq!(app.window_count(), 1);
        assert_eq!(app.active_window, win2);

        // Render Win2: Tab A is now active at index 0 and receives live backend events.
        ctx_win2.set_windows(win2, &[win2]);
        in_a.lock().unwrap().push_back(SessionEvent::Output(
            b"sole-tab-survived-merge\r\n".to_vec(),
        ));
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.window.tabs.len(), 4);
        assert_eq!(app.window.tabs.active_index(), 0);
        let final_titles: Vec<String> = app
            .window
            .tabs
            .tabs()
            .iter()
            .map(|t| app.window.tabs.tab_title(t))
            .collect();
        assert_eq!(
            final_titles,
            vec!["Local A", "Win2 C", "Prod SSH", "Win2 D"]
        );
        assert_eq!(
            app.window.tabs.active_tab().unwrap().color,
            Some(TabColor::Blue)
        );
        assert!(app.window.tabs.active_pane().unwrap().terminal.is_alive());

        // Closing the final window closes all 4 live sessions cleanly.
        assert!(app.close_requested(win2));
        assert_eq!(closes_a.load(Ordering::SeqCst), 1);
        assert_eq!(closes_b.load(Ordering::SeqCst), 1);
        assert_eq!(closes_c.load(Ordering::SeqCst), 1);
        assert_eq!(closes_d.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_vertical_tabs_toggle_collapsed_rail_and_hover_peek() {
        let mut app = TermcApp::new();
        app.window.initialized = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, c1, _) = TrackingBackend::new();
        let (b2, c2, _) = TrackingBackend::new();
        let _t1 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Local 1".to_string(), GridSize::new(80, 24), b1),
        );
        let _t2 = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Local 2".to_string(), GridSize::new(80, 24), b2),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // Starts in horizontal mode.
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_tabs);
        assert!(app.window.vertical_rail_rect.is_none());
        let horiz_tb_slot = app
            .window
            .titlebar_toggle_slot_rect
            .expect("horizontal titlebar toggle slot");
        let horiz_tb_btn = app
            .window
            .titlebar_toggle_button_rect
            .expect("horizontal titlebar toggle btn");
        assert!((horiz_tb_slot.w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 0.01);
        assert!((horiz_tb_btn.x - 4.0).abs() < 0.01 && (horiz_tb_btn.w - 32.0).abs() < 0.01);

        // Toggle to vertical tabs via Ctrl+Shift+, shortcut.
        ctx.input.push_shortcut(Shortcut::command(',').shift());
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_tabs);
        assert!(!app.window.vertical_rail_collapsed);
        let expanded_rect = app.window.vertical_rail_rect.expect("vertical rail rect");
        assert!(
            (expanded_rect.w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5,
            "expanded rail should be ~200px, got {}",
            expanded_rect.w
        );
        assert_eq!(app.window.tab_strip_rects.len(), 2);
        let tb_slot = app
            .window
            .titlebar_toggle_slot_rect
            .expect("titlebar toggle slot");
        let tb_btn = app
            .window
            .titlebar_toggle_button_rect
            .expect("titlebar toggle btn");
        let rail_btn = app
            .window
            .vertical_rail_toggle_button_rect
            .expect("rail toggle btn");
        assert_eq!(tb_slot, horiz_tb_slot);
        assert_eq!(tb_btn, horiz_tb_btn);
        assert!((tb_slot.w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 0.01);
        assert!((tb_btn.x - 4.0).abs() < 0.01 && (tb_btn.w - 32.0).abs() < 0.01);
        assert!((tb_btn.x - rail_btn.x).abs() < 0.01 && (tb_btn.w - rail_btn.w).abs() < 0.01);

        // Click the Collapse Rail button at the top-left of the vertical rail (x=20, y=TITLEBAR_HEIGHT+18).
        ctx.input.pointer = Some((20.0, TITLEBAR_HEIGHT + 18.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);

        assert!(app.window.vertical_rail_collapsed);
        assert!(!app.window.vertical_rail_hover_peek);
        let collapsed_rect = app.window.vertical_rail_rect.expect("collapsed rail rect");
        assert!(
            (collapsed_rect.w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5,
            "collapsed rail should be ~40px, got {}",
            collapsed_rect.w
        );
        // Verify top-left titlebar toggle slot & button align identically with collapsed rail
        // column (40px slot; 32px button/cards at x=4..36, center x=20px).
        let tb_slot = app.window.titlebar_toggle_slot_rect.unwrap();
        let tb_btn = app.window.titlebar_toggle_button_rect.unwrap();
        let rail_btn = app.window.vertical_rail_toggle_button_rect.unwrap();
        let plus_btn = app.window.vertical_rail_new_tab_button_rect.unwrap();
        let picker_btn = app.window.vertical_rail_launcher_button_rect.unwrap();
        assert!((tb_slot.w - collapsed_rect.w).abs() < 0.01);
        for r in [
            tb_btn,
            rail_btn,
            app.window.tab_strip_rects[0].1,
            plus_btn,
            picker_btn,
        ] {
            assert!((r.x - 4.0).abs() < 0.01, "rect {r:?} x != 4.0");
            assert!((r.w - 32.0).abs() < 0.01, "rect {r:?} w != 32.0");
            assert!((r.right() - 36.0).abs() < 0.01, "rect {r:?} right != 36.0");
            assert!(
                (r.x + r.w * 0.5 - 20.0).abs() < 0.01,
                "rect {r:?} center != 20.0"
            );
        }

        // Move pointer into terminal area to clear hover-peek suppression, then hover collapsed rail -> peeks to 200px.
        ctx.input.pointer = Some((500.0, 200.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_hover_peek);

        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_collapsed);
        assert!(app.window.vertical_rail_hover_peek);
        let peek_rect = app.window.vertical_rail_rect.expect("peek rail rect");
        assert!(
            (peek_rect.w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5,
            "hover-peek overlay should expand to ~200px, got {}",
            peek_rect.w
        );

        // Move pointer back out -> returns immediately to 40px compact icon rail.
        ctx.input.pointer = Some((400.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_hover_peek);
        assert!(
            (app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5
        );

        // Click top-left toggle button in titlebar -> switches back to horizontal mode.
        ctx.input.pointer = Some((18.0, 19.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_tabs);
        assert!(app.window.vertical_rail_rect.is_none());

        app.window.tabs.close_all();
        assert_eq!(c1.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(c2.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_collapse_then_immediate_hover_on_collapsed_rail_peeks_without_delay() {
        // Regression: after clicking Collapse, moving the pointer anywhere inside the old
        // 200px band (e.g. x~190) must count as leaving the 40px collapsed rail so that
        // immediately hovering the 40px rail again re-expands hover-peek on the very next
        // frame, with no multi-second (or any) delay.
        let mut app = TermcApp::new();
        app.window.initialized = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, c1, _) = TrackingBackend::new();
        let (b2, c2, _) = TrackingBackend::new();
        let _t1 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Local 1".to_string(), GridSize::new(80, 24), b1),
        );
        let _t2 = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Local 2".to_string(), GridSize::new(80, 24), b2),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // Switch to vertical tabs and settle the expanded rail.
        ctx.input.push_shortcut(Shortcut::command(',').shift());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_tabs);
        assert!(!app.window.vertical_rail_collapsed);
        assert!(
            (app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5
        );

        // Click the Collapse button at the top-left of the rail (x=22, y=TITLEBAR_HEIGHT+18):
        // the rail must collapse to 40px and must not flicker back open on the same/next frame
        // while the pointer is still over the collapse button.
        ctx.input.pointer = Some((22.0, TITLEBAR_HEIGHT + 18.0));
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_collapsed);
        assert!(!app.window.vertical_rail_hover_peek);
        assert!(app.window.vertical_rail_peek_suppressed);
        let collapsed_w = app.window.vertical_rail_rect.unwrap().w;
        assert!(
            (collapsed_w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5,
            "collapsed rail should be ~40px, got {collapsed_w}"
        );

        // Stay over the collapsed rail without leaving it -> still no peek (no flicker).
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_hover_peek);
        assert!(app.window.vertical_rail_peek_suppressed);

        // Move right of the 40px rail but inside the old 200px expanded band (e.g. x~190):
        // this must lift the post-collapse suppression.
        ctx.input.pointer = Some((190.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_hover_peek);
        assert!(
            !app.window.vertical_rail_peek_suppressed,
            "moving out of the 40px collapsed rail must re-arm hover-peek"
        );
        assert!(
            (app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5
        );

        // Move left onto the 40px collapsed rail -> hover-peek expands on that very frame.
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(
            app.window.vertical_rail_hover_peek,
            "hovering the 40px collapsed rail after collapse must expand hover-peek immediately"
        );
        assert!(
            (app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5,
            "hover-peek overlay should be ~200px"
        );

        // Moving back out onto the terminal collapses peek again immediately.
        ctx.input.pointer = Some((190.0, 150.0));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);
        ctx.input.pointer = Some((500.0, 200.0));
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_hover_peek);
        assert!(
            (app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5
        );

        app.window.tabs.close_all();
        assert_eq!(c1.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(c2.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_context_menu_stays_open_when_pointer_leaves_tab_area() {
        // Covers horizontal titlebar, expanded vertical rail, and collapsed vertical rail
        // hover-peek: moving the pointer off the tab (e.g. onto menu items or the terminal
        // area) must never auto-close the tab/group right-click context menu.
        for mode in 0..4 {
            let mut app = TermcApp::new();
            app.window.initialized = true;
            app.window.vertical_tabs = mode != 0;
            app.window.vertical_rail_collapsed = mode >= 2;
            let shell = ShellProfile {
                id: "pwsh".to_string(),
                name: "PowerShell".to_string(),
                program: "pwsh".to_string(),
                args: Vec::new(),
                cwd: None,
            };
            let (b1, _, _) = TrackingBackend::new();
            let (b2, _, _) = TrackingBackend::new();
            let t1 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
            );
            let _t2 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("Tab 2".to_string(), GridSize::new(80, 24), b2),
            );
            let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
            let mut ctx =
                Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
            ctx.frame(&mut target, &mut app);
            if app.window.vertical_rail_collapsed {
                // Hover into the collapsed rail to trigger peek expansion.
                ctx.input.pointer = Some((20.0, 150.0));
                ctx.frame(&mut target, &mut app);
                ctx.frame(&mut target, &mut app);
                assert!(
                    app.window.vertical_rail_hover_peek,
                    "mode {mode}: hovering collapsed rail should peek"
                );
            }
            let tab_rect = app
                .window
                .tab_strip_rects
                .iter()
                .find(|(id, _)| *id == t1)
                .map(|(_, r)| *r)
                .expect("tab 1 rect");
            let click_pt = (tab_rect.x + 40.0, tab_rect.y + tab_rect.h * 0.5);

            // Right-click the tab -> context menu opens.
            ctx.input.pointer = Some(click_pt);
            ctx.input.secondary = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.secondary = false;
            ctx.frame(&mut target, &mut app);
            let snap_open = target.snapshot().pixels.clone();

            // Move the pointer outside the tab/rail area into the terminal viewport.
            ctx.input.pointer = Some((800.0, 500.0));
            ctx.frame(&mut target, &mut app);
            let snap_after = target.snapshot().pixels.clone();
            let changed = snap_open
                .iter()
                .zip(snap_after.iter())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                changed, 0,
                "mode {mode}: context menu must stay rendered when pointer leaves the tab area"
            );
            if app.window.vertical_rail_collapsed {
                assert!(
                    app.window.vertical_rail_hover_peek,
                    "mode {mode}: hover-peek must stay expanded while a rail context menu is open"
                );
            }

            // Clicking the first menu item ("Rename…") below the right-click point opens the
            // rename dialog, proving the menu is still live and interactive.
            ctx.input.pointer = Some((click_pt.0 + 30.0, click_pt.1 + 14.0));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.released = true;
            ctx.input.down = false;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            assert!(
                app.window.overlays.rename_tab.is_some(),
                "mode {mode}: clicking Rename… in the still-open menu should open the rename dialog"
            );
            app.window.overlays.rename_tab = None;
            ctx.frame(&mut target, &mut app);

            // Once the menu is closed, moving out of the collapsed rail collapses peek again.
            ctx.input.pointer = Some((800.0, 500.0));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            if app.window.vertical_rail_collapsed {
                assert!(
                    !app.window.vertical_rail_hover_peek,
                    "mode {mode}: peek should collapse again after the menu closes"
                );
            }
            app.window.tabs.close_all();
        }
    }

    #[test]
    fn offscreen_group_context_menu_stays_open_in_collapsed_peek_rail() {
        use crate::tabs::TabColor;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        app.window.vertical_rail_collapsed = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, _, _) = TrackingBackend::new();
        let (b2, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
        );
        let _t2 = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Tab 2".to_string(), GridSize::new(80, 24), b2),
        );
        let gid = app
            .window
            .tabs
            .create_group_with_tab(t1, "Backend", Some(TabColor::Purple))
            .unwrap();
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
        ctx.frame(&mut target, &mut app);

        // Peek the collapsed rail, then right-click the group badge/header.
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);
        let header_rect = app
            .window
            .group_header_rects
            .iter()
            .find(|(id, _)| *id == gid)
            .map(|(_, r)| *r)
            .expect("group header rect");
        ctx.input.pointer = Some((header_rect.x + 20.0, header_rect.y + header_rect.h * 0.5));
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);
        // Moving out of the rail onto the terminal must keep the group menu and peek open.
        // (Pixels can differ because hover highlight fades, so verify via peek state and by
        // activating a menu item below.)
        ctx.input.pointer = Some((800.0, 500.0));
        ctx.frame(&mut target, &mut app);
        assert!(
            app.window.vertical_rail_hover_peek,
            "hover-peek must stay expanded while the rail group context menu is open"
        );

        // Click the first item ("Rename Group…") -> edit group dialog opens.
        let item_pt = (
            header_rect.x + 20.0 + 30.0,
            header_rect.y + header_rect.h * 0.5 + 14.0,
        );
        ctx.input.pointer = Some(item_pt);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        assert!(
            app.window
                .overlays
                .edit_group
                .as_ref()
                .is_some_and(|s| s.group_id == gid),
            "clicking Rename Group… should open the edit group dialog"
        );
        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_collapsed_peek_launcher_ssh_group_submenu_stays_open_outside_rail() {
        use crate::profile::{ProfileStore, SshAuthMethod, SshProfile};

        let temp_path = std::env::temp_dir().join(format!(
            "termc-peek-launcher-submenu-{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        app.window.vertical_rail_collapsed = true;
        app.services.profile_store = ProfileStore::load(temp_path.clone());
        for (i, group) in ["Prod", "Prod", "Prod", "Staging", "Staging", "Staging"]
            .iter()
            .enumerate()
        {
            app.services.profile_store.upsert(SshProfile {
                id: format!("ssh-{i}"),
                name: format!("node-{i}"),
                group: Some((*group).to_string()),
                host: format!("10.0.0.{}", i + 1),
                port: 22,
                username: "deploy".to_string(),
                auth: SshAuthMethod::Password,
                keepalive_secs: 30,
            });
        }

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            shell,
            TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
        ctx.frame(&mut target, &mut app);

        // 1. Hover into the collapsed 40px rail -> hover-peek expands to 200px.
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);
        let launcher_rect = app
            .window
            .vertical_rail_launcher_button_rect
            .expect("launcher button rect");

        // 2. Click the launcher dropdown button -> level-1 dropdown opens.
        let picker_center = (
            launcher_rect.x + launcher_rect.w * 0.5,
            launcher_rect.y + launcher_rect.h * 0.5,
        );
        ctx.input.pointer = Some(picker_center);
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
            app.window.vertical_rail_expanded_menu_open,
            "launcher dropdown open must set vertical_rail_expanded_menu_open"
        );
        assert!(app.window.vertical_rail_hover_peek);
        let snap_level1 = target.snapshot().pixels.clone();

        // Helper: find pixel center of the level-2 submenu opened strictly to the right of the
        // level-1 dropdown (which extends up to ~280px because of "Manage SSH Profiles…").
        let find_submenu_pixel_outside_rail =
            |before: &[u32], after: &[u32], width: u32, height: u32| -> Option<(f32, f32)> {
                let mut sum_x = 0.0f64;
                let mut sum_y = 0.0f64;
                let mut count = 0usize;
                for y in (launcher_rect.bottom().round() as u32)..height.saturating_sub(20) {
                    for x in 320..(width.min(600)) {
                        let idx = (y * width + x) as usize;
                        if before[idx] != after[idx] {
                            sum_x += x as f64;
                            sum_y += y as f64;
                            count += 1;
                        }
                    }
                }
                if count >= 100 {
                    Some(((sum_x / count as f64) as f32, (sum_y / count as f64) as f32))
                } else {
                    None
                }
            };

        // 3. Hover down the level-1 dropdown until an SSH group level-2 submenu opens outside x=220.
        let mut submenu_pt = None;
        let mut y = launcher_rect.bottom() + 24.0;
        while y < 500.0 {
            ctx.input.pointer = Some((launcher_rect.x + 60.0, y));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            let snap_now = target.snapshot();
            if let Some(pt) = find_submenu_pixel_outside_rail(
                &snap_level1,
                &snap_now.pixels,
                snap_now.width,
                snap_now.height,
            ) {
                submenu_pt = Some(pt);
                break;
            }
            y += 14.0;
        }
        let submenu_pt = submenu_pt.expect("expected SSH group level-2 submenu to open past x=220");
        assert!(
            submenu_pt.0 > crate::ui::titlebar::VERTICAL_RAIL_EXPANDED_WIDTH,
            "submenu point {submenu_pt:?} must lie outside the 200px rail"
        );
        let snap_with_submenu = target.snapshot().pixels.clone();

        // 4. Move the pointer onto the level-2 SSH group submenu outside x=220.
        ctx.input.pointer = Some(submenu_pt);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        assert!(
            app.window.vertical_rail_hover_peek,
            "hover-peek rail must stay expanded when pointer moves onto SSH group submenu at {submenu_pt:?}"
        );
        assert!(
            app.window.vertical_rail_expanded_menu_open,
            "menu open flag must remain true while pointer is on SSH group submenu"
        );
        assert!(
            (app.window.vertical_rail_rect.unwrap().w
                - crate::ui::titlebar::VERTICAL_RAIL_EXPANDED_WIDTH)
                .abs()
                < 1.0,
            "rail width must remain expanded (200px)"
        );
        // Verify pixels inside the level-2 submenu at x > 220 are still rendered (not collapsed).
        let snap_hover_submenu = target.snapshot();
        let still_differs_from_level1 = find_submenu_pixel_outside_rail(
            &snap_level1,
            &snap_hover_submenu.pixels,
            snap_hover_submenu.width,
            snap_hover_submenu.height,
        )
        .is_some();
        assert!(
            still_differs_from_level1,
            "level-2 SSH group submenu must remain rendered outside x=220"
        );
        let _ = snap_with_submenu;

        // 5. Press Escape once: closes only the level-2 submenu; level-1 & peek stay open.
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_expanded_menu_open);
        assert!(app.window.vertical_rail_hover_peek);

        // Press Escape a second time: closes level-1 dropdown and collapses peek back to 40px.
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_expanded_menu_open);
        assert!(
            !app.window.vertical_rail_hover_peek,
            "hover-peek must collapse once all menus close and pointer is outside x=220"
        );
        assert!(
            (app.window.vertical_rail_rect.unwrap().w
                - crate::ui::titlebar::VERTICAL_RAIL_COLLAPSED_WIDTH)
                .abs()
                < 1.0
        );

        // 6. Re-open peek + launcher dropdown + submenu, then click outside -> closes & collapses.
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);

        ctx.input.pointer = Some(picker_center);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_expanded_menu_open);

        ctx.input.pointer = Some((800.0, 500.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_expanded_menu_open);
        assert!(!app.window.vertical_rail_hover_peek);

        let _ = std::fs::remove_file(&temp_path);
        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_collapsed_peek_tab_context_submenu_stays_open_outside_rail() {
        use crate::tabs::TabColor;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        app.window.vertical_rail_collapsed = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, _, _) = TrackingBackend::new();
        let (b2, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
        );
        let t2 = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Tab 2".to_string(), GridSize::new(80, 24), b2),
        );
        let _gid = app
            .window
            .tabs
            .create_group_with_tab(t2, "Group", Some(TabColor::Blue))
            .unwrap();

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
        ctx.frame(&mut target, &mut app);

        // Hover into collapsed rail -> peek expands, then right-click Tab 1.
        ctx.input.pointer = Some((20.0, 150.0));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);

        let tab_rect = app
            .window
            .tab_strip_rects
            .iter()
            .find(|(id, _)| *id == t1)
            .map(|(_, r)| *r)
            .expect("tab 1 rect");
        let right_click_pt = (tab_rect.x + 40.0, tab_rect.y + tab_rect.h * 0.5);
        ctx.input.pointer = Some(right_click_pt);
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_expanded_menu_open);
        let snap_level1 = target.snapshot().pixels.clone();

        // Hover "Color" submenu item (second item in tab context menu) to open level-2 submenu
        // to the right of x=220, then move pointer onto the submenu outside x=220.
        let mut submenu_pt = None;
        for &dy in &[36.0, 44.0, 52.0] {
            ctx.input.pointer = Some((right_click_pt.0 + 40.0, right_click_pt.1 + dy));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            let snap_now = target.snapshot();
            let mut sum_x = 0.0f64;
            let mut sum_y = 0.0f64;
            let mut count = 0usize;
            for y in 0..snap_now.height {
                for x in 285..snap_now.width.min(550) {
                    let idx = (y * snap_now.width + x) as usize;
                    if snap_level1[idx] != snap_now.pixels[idx] {
                        sum_x += x as f64;
                        sum_y += y as f64;
                        count += 1;
                    }
                }
            }
            if count >= 100 {
                submenu_pt = Some(((sum_x / count as f64) as f32, (sum_y / count as f64) as f32));
                break;
            }
        }
        let submenu_pt = submenu_pt.expect("expected tab context submenu to open past x=220");
        assert!(submenu_pt.0 > crate::ui::titlebar::VERTICAL_RAIL_EXPANDED_WIDTH);

        ctx.input.pointer = Some(submenu_pt);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.vertical_rail_hover_peek);
        assert!(app.window.vertical_rail_expanded_menu_open);

        // Clicking an item inside the level-2 submenu (or clicking outside) closes and collapses.
        ctx.input.pointer = Some((800.0, 500.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.vertical_rail_expanded_menu_open);
        assert!(!app.window.vertical_rail_hover_peek);

        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_tab_groups_crud_collapse_dialog_and_vertical_drag_into_group() {
        use crate::tabs::TabColor;
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b1, c1, _) = TrackingBackend::new();
        let (b2, c2, _) = TrackingBackend::new();
        let (b3, c3, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
        );
        let t2 = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Tab 2".to_string(), GridSize::new(80, 24), b2),
        );
        let t3 = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Tab 3".to_string(), GridSize::new(80, 24), b3),
        );

        let g1 = app
            .window
            .tabs
            .create_group_with_tab(t1, "Backend", Some(TabColor::Purple))
            .unwrap();
        assert!(app.window.tabs.add_tab_to_group(t2, g1));
        assert!(app.window.tabs.select_tab(t3));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        // Frame 1: expanded group shows header + all 3 tabs.
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.group_header_rects.len(), 1);
        assert_eq!(app.window.tab_strip_rects.len(), 3);
        let header_rect = app.window.group_header_rects[0].1;

        // Click vertical group header -> collapses group, hiding t1 and t2 (t3 stays visible).
        ctx.input.pointer = Some((
            header_rect.x + header_rect.w * 0.5,
            header_rect.y + header_rect.h * 0.5,
        ));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);

        assert!(app.window.tabs.group(g1).unwrap().collapsed);
        assert_eq!(
            app.window.tab_strip_rects.len(),
            1,
            "collapsed group members should be hidden when active tab is outside group"
        );

        // Drag ungrouped t3 onto the collapsed group header -> joins group and auto-expands!
        let t3_rect = app.window.tab_strip_rects[0].1;
        let header_rect = app.window.group_header_rects[0].1;
        ctx.input.pointer = Some((t3_rect.x + 60.0, t3_rect.y + t3_rect.h * 0.5));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);

        ctx.input.pressed = false;
        ctx.input.pointer = Some((
            header_rect.x + header_rect.w * 0.5,
            header_rect.y + header_rect.h * 0.5,
        ));
        ctx.frame(&mut target, &mut app);

        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);

        assert_eq!(app.window.tabs.tab_group_id(t3), Some(g1));
        assert_eq!(app.window.tabs.group_tab_count(g1), 3);
        assert!(!app.window.tabs.group(g1).unwrap().collapsed);

        // Open Edit Group dialog, update name & color via dialog state + Enter submit.
        app.window.overlays.edit_group = Some(crate::ui::titlebar::EditGroupState {
            group_id: g1,
            name: "Core Infra".to_string(),
            color: TabColor::Cyan,
            select_all_pending: false,
        });
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.edit_group.is_some());

        // Rename & recolor directly via TabManager and verify horizontal group rendering too.
        app.window.overlays.edit_group = None;
        assert!(app.window.tabs.rename_group(g1, "Core Infra"));
        assert!(app.window.tabs.set_group_color(g1, TabColor::Cyan));
        app.window.vertical_tabs = false;
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.group_header_rects.len(), 1);
        assert_eq!(app.window.tab_strip_rects.len(), 3);

        // Ungroup leaves all 3 sessions open; close_group closes members cleanly.
        assert!(app.window.tabs.ungroup(g1));
        assert!(app.window.tabs.groups().is_empty());
        assert_eq!(c1.load(Ordering::SeqCst), 0);
        assert_eq!(c2.load(Ordering::SeqCst), 0);
        assert_eq!(c3.load(Ordering::SeqCst), 0);

        let g2 = app
            .window
            .tabs
            .create_group_with_tab(t1, "Temp", Some(TabColor::Red))
            .unwrap();
        assert!(app.window.tabs.add_tab_to_group(t2, g2));
        let closed = app.window.tabs.close_group(g2);
        assert_eq!(closed.len(), 2);
        assert_eq!(c1.load(Ordering::SeqCst), 1);
        assert_eq!(c2.load(Ordering::SeqCst), 1);
        assert_eq!(c3.load(Ordering::SeqCst), 0);

        app.window.tabs.close_all();
        assert_eq!(c3.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_vertical_rail_tear_off_inherits_layout_and_cross_window_merges_into_vertical_rail()
    {
        use crate::session::SessionEvent;
        use crate::tabs::TabColor;
        use crate::ui::titlebar::CrossWindowDropTarget;
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        app.window.vertical_rail_collapsed = false;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        let (ba, ca, _ina) = TrackingBackend::new();
        let (bb, cb, inb) = TrackingBackend::new();
        let tab_a = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Vert A".to_string(), GridSize::new(80, 24), ba),
        );
        let tab_b = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Vert B".to_string(), GridSize::new(80, 24), bb),
        );
        app.window.tabs.set_tab_color(tab_b, Some(TabColor::Orange));

        let mut target_main = Offscreen::new(900.0, 640.0, 1.0).expect("main target");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_window_position(Some((0.0, 0.0)));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.window.tab_strip_rects.len(), 2);

        // 1. Vertical reorder in rail: drag Vert A below Vert B.
        let rect_a = app.window.tab_strip_rects[0].1;
        let rect_b = app.window.tab_strip_rects[1].1;
        ctx_main.input.pointer = Some((rect_a.x + 60.0, rect_a.y + rect_a.h * 0.5));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((rect_b.x + 60.0, rect_b.y + rect_b.h + 12.0));
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let reorder_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(reorder_out.open_windows.is_empty());
        assert_eq!(app.window.tabs.tabs()[0].id, tab_b);
        assert_eq!(app.window.tabs.tabs()[1].id, tab_a);

        // Settle layout after vertical reorder.
        ctx_main.frame(&mut target_main, &mut app);

        // 2. Tear Vert B out of the vertical rail by dragging rightward past rail + threshold!
        let rect_b_now = app.window.tab_strip_rects[0].1;
        ctx_main.input.pointer = Some((rect_b_now.x + 60.0, rect_b_now.y + rect_b_now.h * 0.5));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((460.0, rect_b_now.y + rect_b_now.h * 0.5));
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let detach_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert_eq!(detach_out.open_windows.len(), 1);
        let (win2, _) = detach_out.open_windows[0].clone();
        assert_eq!(app.window_count(), 2);
        assert_eq!(cb.load(Ordering::SeqCst), 0);

        // Render win2 at (950, 0) and confirm it inherited vertical_tabs == true!
        let mut target_win2 = Offscreen::new(900.0, 640.0, 1.0).expect("win2 target");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &[Window::MAIN, win2]);
        ctx_win2.set_window_position(Some((950.0, 0.0)));
        ctx_win2.frame(&mut target_win2, &mut app);
        assert!(
            app.window.vertical_tabs,
            "torn-off window must inherit vertical_tabs preference"
        );
        assert_eq!(app.window.tabs.len(), 1);
        let win2_tab_rect = app.window.tab_strip_rects[0].1;

        // 3. Switch MAIN to Horizontal mode and drag MAIN's sole tab (Vert A) onto
        //    win2's LEFT VERTICAL RAIL -> cross-window hover & live merge!
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2]);
        ctx_main.frame(&mut target_main, &mut app);
        app.window.vertical_tabs = false;
        ctx_main.frame(&mut target_main, &mut app);
        assert!(!app.window.vertical_tabs);

        let main_tab_rect = app.window.tab_strip_rects[0].1;
        ctx_main.input.pointer = Some((main_tab_rect.x + 50.0, main_tab_rect.y + 14.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        // Move cursor over win2's left vertical rail below win2's first tab (screen x=1030 -> local_x=80 in win2).
        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((950.0 + 80.0, win2_tab_rect.y + win2_tab_rect.h + 15.0));
        ctx_main.frame(&mut target_main, &mut app);

        assert_eq!(
            app.cross_window_hover,
            Some(CrossWindowHover {
                source_window: Window::MAIN,
                target: CrossWindowDropTarget {
                    target_window: win2,
                    insert_slot: 1,
                    target_group: None,
                },
            })
        );

        // Render win2 with incoming vertical drop highlight.
        ctx_win2.frame(&mut target_win2, &mut app);

        // Release in MAIN -> merges live Vert A into win2's vertical rail at slot 1 & closes MAIN.
        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let merge_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(merge_out.request_close);
        assert_eq!(ca.load(Ordering::SeqCst), 0);
        assert_eq!(cb.load(Ordering::SeqCst), 0);

        assert!(app.close_requested(Window::MAIN));
        assert_eq!(ca.load(Ordering::SeqCst), 0);

        inb.lock()
            .unwrap()
            .push_back(SessionEvent::Output(b"alive-in-vertical-rail\r\n".to_vec()));
        ctx_win2.set_windows(win2, &[win2]);
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.window.tabs.len(), 2);
        let titles: Vec<String> = app
            .window
            .tabs
            .tabs()
            .iter()
            .map(|t| app.window.tabs.tab_title(t))
            .collect();
        assert_eq!(titles, vec!["Vert B", "Vert A"]);
        assert_eq!(app.window.tabs.active_index(), 1);

        assert!(app.close_requested(win2));
        assert_eq!(ca.load(Ordering::SeqCst), 1);
        assert_eq!(cb.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ssh_error_routes_to_notification_center_bell_esc_and_click_outside() {
        use crate::profile::{SshAuthMethod, SshProfile};
        use crate::session::{PtySize, SessionBackend, SessionEvent};
        use crate::terminal::state::{GridSize, TerminalState};
        use crate::ui::notifications::NotificationLevel;
        use parking_lot::Mutex;
        use std::collections::VecDeque;

        struct RecordingEventBackend {
            events: Arc<Mutex<VecDeque<SessionEvent>>>,
            written: Arc<Mutex<Vec<Vec<u8>>>>,
        }

        impl SessionBackend for RecordingEventBackend {
            fn write(&self, data: &[u8]) -> std::io::Result<()> {
                self.written.lock().push(data.to_vec());
                Ok(())
            }
            fn resize(&self, _size: PtySize) -> std::io::Result<()> {
                Ok(())
            }
            fn try_recv(&self) -> Option<SessionEvent> {
                self.events.lock().pop_front()
            }
            fn is_alive(&self) -> bool {
                true
            }
            fn close(&self) {}
        }

        let ssh_events = Arc::new(Mutex::new(VecDeque::new()));
        let ssh_written = Arc::new(Mutex::new(Vec::new()));
        let mut app = TermcApp::new();
        app.window.initialized = true;

        let profile = SshProfile {
            id: "prod-db".to_string(),
            name: "prod-db".to_string(),
            group: None,
            host: "10.0.0.5".to_string(),
            port: 22,
            username: "root".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let ssh_term = TerminalState::new(
            "prod-db".to_string(),
            GridSize::new(80, 24),
            Box::new(RecordingEventBackend {
                events: Arc::clone(&ssh_events),
                written: Arc::clone(&ssh_written),
            }),
        );
        app.window.tabs.add_ssh_tab(profile, ssh_term);

        let verbose_err = "SSH connect to 10.0.0.5:22 failed: Connection refused (os error 10061)";
        ssh_events
            .lock()
            .push_back(SessionEvent::Error(verbose_err.to_string()));
        ssh_events.lock().push_back(SessionEvent::Exited(None));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        // Exactly one Error notification; no duplicate "SSH Disconnected" warning.
        assert_eq!(app.window.notifications.len(), 1);
        let item = &app.window.notifications.items()[0];
        assert_eq!(item.level, NotificationLevel::Error);
        assert_eq!(item.title, "SSH Connection Failed");
        assert_eq!(item.message, verbose_err);
        assert_eq!(item.source.as_deref(), Some("prod-db"));
        assert_eq!(app.window.notifications.unread_count(), 1);
        assert_eq!(app.window.notifications.visible_toasts().len(), 1);

        let bell = app.window.notification_bell_rect;
        assert!(bell.right() >= 1080.0, "bell must be far right: {bell:?}");
        let err_rect = app
            .window
            .notification_error_status_rect
            .expect("bottom-left Error badge rect");
        assert!(
            err_rect.x < 100.0,
            "Error badge must be far left: {err_rect:?}"
        );

        // Add a live local tab so Esc leakage into the PTY is actively checked.
        let local_events = Arc::new(Mutex::new(VecDeque::new()));
        let local_written = Arc::new(Mutex::new(Vec::new()));
        let local_term = TerminalState::new(
            "local".to_string(),
            GridSize::new(80, 24),
            Box::new(RecordingEventBackend {
                events: Arc::clone(&local_events),
                written: Arc::clone(&local_written),
            }),
        );
        app.window
            .tabs
            .add_tab(app.services.default_shell.clone(), local_term);
        ctx.frame(&mut target, &mut app);
        local_written.lock().clear();

        // Click the Bell button to open the Notification Center panel.
        let bell_center = (bell.x + bell.w * 0.5, bell.y + bell.h * 0.5);
        ctx.input.pointer = Some(bell_center);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);

        assert!(app.window.notifications.is_panel_open());
        assert_eq!(app.window.notifications.unread_count(), 0);
        assert!(app.window.notifications.visible_toasts().is_empty());
        assert!(app.window.notification_panel_rect.is_some());

        // Press Escape while panel is open: closes panel without leaking `\x1b` to the PTY.
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.notifications.is_panel_open());
        assert!(
            local_written.lock().is_empty(),
            "Escape closing notifications must not leak bytes to PTY, got {:?}",
            local_written.lock()
        );

        // Re-open via Bell button, then click outside on terminal viewport to close.
        ctx.input.pointer = Some(bell_center);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(app.window.notifications.is_panel_open());

        ctx.input.pointer = Some((300.0, 200.0));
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
            !app.window.notifications.is_panel_open(),
            "panel stayed open; panel_rect={:?} bell_rect={:?} err_rect={:?}",
            app.window.notification_panel_rect,
            app.window.notification_bell_rect,
            app.window.notification_error_status_rect
        );

        app.window.tabs.close_all();
    }

    #[test]
    fn sftp_notices_route_into_notification_center() {
        use crate::profile::{SshAuthMethod, SshProfile};
        use crate::session::{PtySize, SessionBackend, SessionEvent};
        use crate::sftp::TransferDirection;
        use crate::terminal::state::{GridSize, TerminalState};
        use crate::ui::notifications::NotificationLevel;
        use crate::ui::sftp::SftpNotice;

        struct NoopBackend;
        impl SessionBackend for NoopBackend {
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
        app.window.initialized = true;
        let profile = SshProfile {
            id: "files-srv".to_string(),
            name: "files-srv".to_string(),
            group: None,
            host: "10.0.0.9".to_string(),
            port: 22,
            username: "deploy".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        };
        let term = TerminalState::new(
            "files-srv".to_string(),
            GridSize::new(80, 24),
            Box::new(NoopBackend),
        );
        app.window.tabs.add_ssh_tab(profile, term);
        let pane_id = app.window.tabs.active_pane().unwrap().id;
        let sftp_state = app.window.sftp_states.entry(pane_id).or_default();
        sftp_state.pending_notices.push(SftpNotice::Error(
            "Permission denied listing /root".to_string(),
        ));
        sftp_state.pending_notices.push(SftpNotice::TransferFailed {
            direction: TransferDirection::Upload,
            file_name: "app.bin".to_string(),
            reason: "Disk quota exceeded".to_string(),
        });

        app.poll_sessions_and_sync_blink();

        assert_eq!(app.window.notifications.len(), 2);
        let items = app.window.notifications.items();
        assert_eq!(items[0].level, NotificationLevel::Error);
        assert_eq!(items[0].title, "SFTP Upload Failed");
        assert_eq!(items[0].message, "app.bin: Disk quota exceeded");
        assert_eq!(items[0].source.as_deref(), Some("files-srv"));

        assert_eq!(items[1].level, NotificationLevel::Error);
        assert_eq!(items[1].title, "SFTP Error");
        assert_eq!(items[1].message, "Permission denied listing /root");
        assert_eq!(items[1].source.as_deref(), Some("files-srv"));

        app.window.tabs.close_all();
    }

    #[test]
    fn cross_window_tab_drag_raises_hovered_full_window_and_supports_overlap_merge_and_return_to_source()
     {
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        // Window 1 (MAIN) at (0, 0) size (800, 600): Tab A + Tab B.
        let (ba, ca, _) = TrackingBackend::new();
        let (bb, cb, _) = TrackingBackend::new();
        let _tab_a = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Main A".to_string(), GridSize::new(80, 24), ba),
        );
        let _tab_b = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Main B".to_string(), GridSize::new(80, 24), bb),
        );

        // Window 2 at (500, 0) size (800, 600) — overlaps MAIN across x in [500, 800)!
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, &AppSettings::default());
        state2.initialized = true;
        let (bc, cc, _) = TrackingBackend::new();
        state2.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Win2 C".to_string(), GridSize::new(80, 24), bc),
        );
        app.inactive_windows.insert(win2, state2);

        // Window 3 at (1000, 0) size (800, 600) — overlaps win2 across x in [1000, 1300)!
        let win3 = Window::named(("termc-window", 3u64));
        let mut state3 = WindowState::new(3, &AppSettings::default());
        state3.initialized = true;
        let (bd, cd, _) = TrackingBackend::new();
        state3.tabs.add_tab(
            shell,
            TerminalState::new("Win3 D".to_string(), GridSize::new(80, 24), bd),
        );
        app.inactive_windows.insert(win3, state3);
        app.next_window_id = 4;

        let all_wins = [Window::MAIN, win2, win3];
        let mut target_main = Offscreen::new(800.0, 600.0, 1.0).expect("main");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &all_wins);
        ctx_main.set_window_position(Some((0.0, 0.0)));

        let mut target_win2 = Offscreen::new(800.0, 600.0, 1.0).expect("win2");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &all_wins);
        ctx_win2.set_window_position(Some((500.0, 0.0)));

        let mut target_win3 = Offscreen::new(800.0, 600.0, 1.0).expect("win3");
        let mut ctx_win3 = Context::new(Theme::dark());
        ctx_win3.set_windows(win3, &all_wins);
        ctx_win3.set_window_position(Some((1000.0, 0.0)));

        // Lay out win3 -> win2 -> MAIN so initial Z-order is MAIN > win2 > win3.
        ctx_win3.frame(&mut target_win3, &mut app);
        ctx_win2.frame(&mut target_win2, &mut app);
        ctx_main.frame(&mut target_main, &mut app);
        let z_main_init = app.window.geometry.z_order;
        let z_win2_init = app.inactive_windows[&win2].geometry.z_order;
        let z_win3_init = app.inactive_windows[&win3].geometry.z_order;
        assert!(z_main_init > z_win2_init && z_win2_init > z_win3_init);

        // Start dragging Tab B inside MAIN (x~280, y=18 -> drag 20px inside MAIN).
        ctx_main.input.pointer = Some((280.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((300.0, 18.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert!(app.drag_hover_raise.is_active_for(Window::MAIN));
        assert_eq!(
            app.drag_hover_raise.last_raised_window(),
            Some(Window::MAIN)
        );
        assert_eq!(
            app.window.geometry.z_order, z_main_init,
            "dragging inside source window must not redundantly bump Z-order"
        );

        // 1. Hover win2's exposed TERMINAL BODY (screen (900, 420), far below titlebar!):
        //    win2 must rise above MAIN even though cursor is not in win2's titlebar yet!
        ctx_main.input.pointer = Some((900.0, 420.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win2));
        assert_eq!(app.cross_window_hover, None);
        let z_win2_raised = app.inactive_windows[&win2].geometry.z_order;
        assert!(
            z_win2_raised > app.window.geometry.z_order,
            "hovering win2's full body must raise win2 above source window MAIN"
        );

        // Rendering a frame on win2 while MAIN is mid-drag must NOT reset MAIN's drag state.
        ctx_win2.frame(&mut target_win2, &mut app);
        assert!(app.drag_hover_raise.is_active_for(Window::MAIN));
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win2));

        // 2. Move into the overlap region over win2's titlebar (screen (600, 18), previously
        //    occluded by MAIN!). Because win2 was raised, win2 is now topmost and accepts drop!
        ctx_main.input.pointer = Some((600.0, 18.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(
            app.cross_window_hover.map(|h| h.target.target_window),
            Some(win2)
        );
        assert_eq!(
            app.inactive_windows[&win2].geometry.z_order, z_win2_raised,
            "staying over win2 must be deduplicated with zero extra raises"
        );

        // 3. Switch hover onto win3's body (screen (1450, 350)) -> win3 rises above win2!
        ctx_main.input.pointer = Some((1450.0, 350.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win3));
        let z_win3_raised = app.inactive_windows[&win3].geometry.z_order;
        assert!(z_win3_raised > z_win2_raised);

        // 4. Move back onto MAIN's exposed body (screen (200, 350)) -> MAIN rises back on top!
        ctx_main.input.pointer = Some((200.0, 350.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(
            app.drag_hover_raise.last_raised_window(),
            Some(Window::MAIN)
        );
        assert!(app.window.geometry.z_order > z_win3_raised);

        // 5. Hover win2's exposed titlebar (screen (900, 18)) and release -> merges Tab B into win2!
        ctx_main.input.pointer = Some((900.0, 18.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win2));
        assert_eq!(
            app.cross_window_hover.map(|h| h.target.target_window),
            Some(win2)
        );

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        assert!(!app.drag_hover_raise.is_active_for(Window::MAIN));
        assert_eq!(app.drag_hover_raise.last_raised_window(), None);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(app.inactive_windows[&win2].tabs.len(), 2);
        assert_eq!(cb.load(Ordering::SeqCst), 0);

        assert!(app.close_requested(Window::MAIN));
        assert!(app.close_requested(win2));
        assert!(app.close_requested(win3));
        assert_eq!(ca.load(Ordering::SeqCst), 1);
        assert_eq!(cb.load(Ordering::SeqCst), 1);
        assert_eq!(cc.load(Ordering::SeqCst), 1);
        assert_eq!(cd.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn single_tab_drag_raises_hovered_window_preserves_drop_and_restores_source_on_move() {
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        // Single-tab MAIN at (0, 0) size (800, 600).
        let (ba, ca, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Sole A".to_string(), GridSize::new(80, 24), ba),
        );

        // Overlapping win2 at (500, 0) size (800, 600).
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, &AppSettings::default());
        state2.initialized = true;
        let (bb, cb, _) = TrackingBackend::new();
        state2.tabs.add_tab(
            shell,
            TerminalState::new("Win2 B".to_string(), GridSize::new(80, 24), bb),
        );
        app.inactive_windows.insert(win2, state2);
        app.next_window_id = 3;

        let all_wins = [Window::MAIN, win2];
        let mut target_main = Offscreen::new(800.0, 600.0, 1.0).expect("main");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &all_wins);
        ctx_main.set_window_position(Some((0.0, 0.0)));

        let mut target_win2 = Offscreen::new(800.0, 600.0, 1.0).expect("win2");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &all_wins);
        ctx_win2.set_window_position(Some((500.0, 0.0)));

        // Lay out win2 then MAIN so MAIN starts on top.
        ctx_win2.frame(&mut target_win2, &mut app);
        ctx_main.frame(&mut target_main, &mut app);
        assert!(app.window.geometry.z_order > app.inactive_windows[&win2].geometry.z_order);

        // 1. Start dragging MAIN's sole tab onto win2's body (screen (900, 350)):
        //    win2 rises above MAIN without aborting the drag.
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((900.0, 350.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win2));
        assert!(app.inactive_windows[&win2].geometry.z_order > app.window.geometry.z_order);

        // 2. Drag back onto MAIN's exposed area (screen (200, 350)) -> MAIN rises back on top!
        ctx_main.input.pointer = Some((200.0, 350.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(
            app.drag_hover_raise.last_raised_window(),
            Some(Window::MAIN)
        );
        assert!(app.window.geometry.z_order > app.inactive_windows[&win2].geometry.z_order);

        // 3. Hover win2's body again (win2 rises) and release on win2's body (not titlebar):
        //    MoveWindow moves MAIN AND restores MAIN back on top of win2!
        ctx_main.input.pointer = Some((900.0, 350.0));
        ctx_main.frame(&mut target_main, &mut app);
        assert!(app.inactive_windows[&win2].geometry.z_order > app.window.geometry.z_order);

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let move_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(move_out.window_position.is_some());
        assert!(!move_out.request_close);
        assert_eq!(app.drag_hover_raise.last_raised_window(), None);
        assert!(
            app.window.geometry.z_order > app.inactive_windows[&win2].geometry.z_order,
            "moving a single-tab window must restore it on top instead of leaving it behind win2"
        );
        let moved_pos = move_out.window_position.unwrap();
        ctx_main.set_window_position(Some(moved_pos));
        ctx_main.frame(&mut target_main, &mut app);

        // 4. Drag MAIN's sole tab onto win2's titlebar (screen (620, 18) -> local in MAIN
        //    (620 - moved_pos.0, 18 - moved_pos.1)) and release -> raises win2 and merges cleanly!
        ctx_main.input.pointer = Some((100.0, 18.0));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);

        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((620.0 - moved_pos.0, 18.0 - moved_pos.1));
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.drag_hover_raise.last_raised_window(), Some(win2));
        assert_eq!(
            app.cross_window_hover.map(|h| h.target.target_window),
            Some(win2)
        );

        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let merge_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(merge_out.request_close);
        assert_eq!(app.drag_hover_raise.last_raised_window(), None);
        assert_eq!(app.inactive_windows[&win2].tabs.len(), 2);
        assert_eq!(ca.load(Ordering::SeqCst), 0);

        assert!(app.close_requested(Window::MAIN));
        assert!(app.close_requested(win2));
        assert_eq!(ca.load(Ordering::SeqCst), 1);
        assert_eq!(cb.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_drag_ungrouped_tab_into_group_middle_joins_and_boundary_stays_ungrouped() {
        use crate::tabs::TabColor;
        use std::sync::atomic::Ordering;

        for vertical in [false, true] {
            let mut app = TermcApp::new();
            app.window.initialized = true;
            app.window.vertical_tabs = vertical;
            let shell = ShellProfile {
                id: "pwsh".to_string(),
                name: "PowerShell".to_string(),
                program: "pwsh".to_string(),
                args: Vec::new(),
                cwd: None,
            };

            let (bu0, cu0, _) = TrackingBackend::new();
            let (bg0, cg0, _) = TrackingBackend::new();
            let (bg1, cg1, _) = TrackingBackend::new();
            let (bu1, cu1, _) = TrackingBackend::new();
            let u0 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("U0".to_string(), GridSize::new(80, 24), bu0),
            );
            let g0 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("G0".to_string(), GridSize::new(80, 24), bg0),
            );
            let g1 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("G1".to_string(), GridSize::new(80, 24), bg1),
            );
            let u1 = app.window.tabs.add_tab(
                shell,
                TerminalState::new("U1".to_string(), GridSize::new(80, 24), bu1),
            );
            let gid = app
                .window
                .tabs
                .create_group_with_tab(g0, "Prod", Some(TabColor::Green))
                .unwrap();
            assert!(app.window.tabs.add_tab_to_group(g1, gid));
            // Order: [u0, g0(G), g1(G), u1]

            let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);

            let rect_of = |app: &TermcApp, id: TabId| -> Rect {
                app.window
                    .tab_strip_rects
                    .iter()
                    .find(|(tid, _)| *tid == id)
                    .map(|(_, r)| *r)
                    .expect("tab rect")
            };

            // 1. Drag u0 strictly between g0 and g1 (midpoint between g0 center and g1 center) -> joins G!
            let ru0 = rect_of(&app, u0);
            let rg0 = rect_of(&app, g0);
            let rg1 = rect_of(&app, g1);
            let start_u0 = (ru0.x + ru0.w * 0.5, ru0.y + ru0.h * 0.5);
            let mid_group = if vertical {
                (
                    rg0.x + rg0.w * 0.5,
                    (rg0.y + rg0.h * 0.5 + rg1.y + rg1.h * 0.5) * 0.5,
                )
            } else {
                (
                    (rg0.x + rg0.w * 0.5 + rg1.x + rg1.w * 0.5) * 0.5,
                    rg0.y + rg0.h * 0.5,
                )
            };
            ctx.input.pointer = Some(start_u0);
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.pointer = Some(mid_group);
            ctx.frame(&mut target, &mut app);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            ctx.frame(&mut target, &mut app);

            let ids: Vec<TabId> = app.window.tabs.tabs().iter().map(|t| t.id).collect();
            assert_eq!(
                ids,
                vec![g0, u0, g1, u1],
                "vertical={vertical}: u0 must join G strictly between g0 and g1"
            );
            assert_eq!(app.window.tabs.tab_group_id(u0), Some(gid));

            // 2. Drag u0 out past u1 (to the end) -> leaves G cleanly!
            let ru0_now = rect_of(&app, u0);
            let ru1_now = rect_of(&app, u1);
            let end_pt = if vertical {
                (ru1_now.x + ru1_now.w * 0.5, ru1_now.y + ru1_now.h * 0.85)
            } else {
                (ru1_now.x + ru1_now.w * 0.85, ru1_now.y + ru1_now.h * 0.5)
            };
            ctx.input.pointer = Some((ru0_now.x + ru0_now.w * 0.5, ru0_now.y + ru0_now.h * 0.5));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.pointer = Some(end_pt);
            ctx.frame(&mut target, &mut app);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            ctx.frame(&mut target, &mut app);

            let ids: Vec<TabId> = app.window.tabs.tabs().iter().map(|t| t.id).collect();
            assert_eq!(
                ids,
                vec![g0, g1, u1, u0],
                "vertical={vertical}: dragging u0 out past u1 must leave G"
            );
            assert_eq!(app.window.tabs.tab_group_id(u0), None);

            // 3. Drag u0 BEFORE the group header -> stays ungrouped before G!
            let ru0_end = rect_of(&app, u0);
            let gh_now = app
                .window
                .group_header_rects
                .iter()
                .find(|(id, _)| *id == gid)
                .map(|(_, r)| *r)
                .expect("group header rect");
            let before_header = if vertical {
                (gh_now.x + gh_now.w * 0.5, gh_now.y - 4.0)
            } else {
                (gh_now.x - 4.0, gh_now.y + gh_now.h * 0.5)
            };
            ctx.input.pointer = Some((ru0_end.x + ru0_end.w * 0.5, ru0_end.y + ru0_end.h * 0.5));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.pointer = Some(before_header);
            ctx.frame(&mut target, &mut app);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            ctx.frame(&mut target, &mut app);

            let ids: Vec<TabId> = app.window.tabs.tabs().iter().map(|t| t.id).collect();
            assert_eq!(
                ids,
                vec![u0, g0, g1, u1],
                "vertical={vertical}: dropping u0 before group header must stay ungrouped"
            );
            assert_eq!(app.window.tabs.tab_group_id(u0), None);

            // 4. Drag u0 AFTER the group header (leading edge of g0) -> joins G as first member!
            let ru0_before = rect_of(&app, u0);
            let rg0_now = rect_of(&app, g0);
            let inside_group_start = if vertical {
                (rg0_now.x + rg0_now.w * 0.5, rg0_now.y + 4.0)
            } else {
                (rg0_now.x + 4.0, rg0_now.y + rg0_now.h * 0.5)
            };
            ctx.input.pointer = Some((
                ru0_before.x + ru0_before.w * 0.5,
                ru0_before.y + ru0_before.h * 0.5,
            ));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.pointer = Some(inside_group_start);
            ctx.frame(&mut target, &mut app);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            ctx.frame(&mut target, &mut app);

            let ids: Vec<TabId> = app.window.tabs.tabs().iter().map(|t| t.id).collect();
            assert_eq!(
                ids,
                vec![u0, g0, g1, u1],
                "vertical={vertical}: dropping u0 after group header must join G at first slot"
            );
            assert_eq!(app.window.tabs.tab_group_id(u0), Some(gid));

            // 5. Drag u0 out past G's leading edge (before group header) -> leaves G cleanly!
            let ru0_first = rect_of(&app, u0);
            let gh_after = app
                .window
                .group_header_rects
                .iter()
                .find(|(id, _)| *id == gid)
                .map(|(_, r)| *r)
                .expect("group header rect");
            let out_leading = if vertical {
                (gh_after.x + gh_after.w * 0.5, gh_after.y - 4.0)
            } else {
                (gh_after.x - 4.0, gh_after.y + gh_after.h * 0.5)
            };
            ctx.input.pointer = Some((
                ru0_first.x + ru0_first.w * 0.5,
                ru0_first.y + ru0_first.h * 0.5,
            ));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.pressed = false;
            ctx.input.pointer = Some(out_leading);
            ctx.frame(&mut target, &mut app);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut app);
            ctx.input.released = false;
            ctx.frame(&mut target, &mut app);

            assert_eq!(
                app.window.tabs.tab_group_id(u0),
                None,
                "vertical={vertical}: dragging first member past group header must ungroup it"
            );
            assert_eq!(
                app.window
                    .tabs
                    .tabs()
                    .iter()
                    .map(|t| t.id)
                    .collect::<Vec<_>>(),
                vec![u0, g0, g1, u1]
            );

            assert!(app.close_requested(Window::MAIN));
            assert_eq!(cu0.load(Ordering::SeqCst), 1);
            assert_eq!(cg0.load(Ordering::SeqCst), 1);
            assert_eq!(cg1.load(Ordering::SeqCst), 1);
            assert_eq!(cu1.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn offscreen_edge_collapsed_active_group_and_single_tab_group_drag_in_both_modes() {
        use crate::tabs::TabColor;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        for vertical in [false, true] {
            let mut app = TermcApp::new();
            app.window.initialized = true;
            app.window.vertical_tabs = vertical;
            app.window.vertical_rail_collapsed = false;

            let (b0, _, _) = TrackingBackend::new();
            let (b1, _, _) = TrackingBackend::new();
            let (b2, _, _) = TrackingBackend::new();
            let (b3, _, _) = TrackingBackend::new();
            let u0 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("U0".to_string(), GridSize::new(80, 24), b0),
            );
            let a0 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("A0".to_string(), GridSize::new(80, 24), b1),
            );
            let b_tab = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("B0".to_string(), GridSize::new(80, 24), b2),
            );
            let u1 = app.window.tabs.add_tab(
                shell.clone(),
                TerminalState::new("U1".to_string(), GridSize::new(80, 24), b3),
            );
            let ga = app
                .window
                .tabs
                .create_group_with_tab(a0, "Alpha", Some(TabColor::Green))
                .unwrap();
            let gb = app
                .window
                .tabs
                .create_group_with_tab(b_tab, "Beta", Some(TabColor::Purple))
                .unwrap();
            // Select a0 (inside GA) and collapse GA: active tab MUST stay a0, and a0 MUST be hidden!
            assert!(app.window.tabs.select_tab(a0));
            assert!(app.window.tabs.set_group_collapsed(ga, true));

            let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
            let mut ctx =
                Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);

            assert_eq!(app.window.tabs.active_tab().unwrap().id, a0);
            assert!(
                !app.window.tab_strip_rects.iter().any(|(id, _)| *id == a0),
                "vertical={vertical}: collapsed group must hide its active member tab"
            );
            assert_eq!(app.window.tab_strip_rects.len(), 3);

            // Expand GA back so we can drag u0 into 1-tab group GA via a0's trailing half!
            assert!(app.window.tabs.set_group_collapsed(ga, false));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            assert_eq!(app.window.tab_strip_rects.len(), 4);

            let rect_of = |app: &TermcApp, id: TabId| -> Rect {
                app.window
                    .tab_strip_rects
                    .iter()
                    .find(|(tid, _)| *tid == id)
                    .map(|(_, r)| *r)
                    .expect("tab rect")
            };
            let drag = |ctx: &mut Context,
                        target: &mut Offscreen,
                        app: &mut TermcApp,
                        from_pt: (f32, f32),
                        to_pt: (f32, f32)| {
                ctx.input.pointer = Some(from_pt);
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(target, app);
                ctx.input.pressed = false;
                ctx.input.pointer = Some(to_pt);
                ctx.frame(target, app);
                ctx.input.down = false;
                ctx.input.released = true;
                ctx.frame(target, app);
                ctx.input.released = false;
                ctx.frame(target, app);
            };

            // 1. Drag u0 onto trailing half of 1-tab group GA's member a0 -> joins GA after a0!
            let ru0 = rect_of(&app, u0);
            let ra0 = rect_of(&app, a0);
            let a0_trailing = if vertical {
                (ra0.x + ra0.w * 0.5, ra0.y + ra0.h * 0.75)
            } else {
                (ra0.x + ra0.w * 0.75, ra0.y + ra0.h * 0.5)
            };
            drag(
                &mut ctx,
                &mut target,
                &mut app,
                (ru0.x + ru0.w * 0.5, ru0.y + ru0.h * 0.5),
                a0_trailing,
            );
            assert_eq!(
                app.window.tabs.tab_group_id(u0),
                Some(ga),
                "vertical={vertical}: dropping u0 on trailing half of 1-tab group must join GA"
            );
            assert_eq!(
                app.window
                    .tabs
                    .tabs()
                    .iter()
                    .map(|t| t.id)
                    .collect::<Vec<_>>(),
                vec![a0, u0, b_tab, u1]
            );

            // 2. Drag u0 directly from GA onto 1-tab group GB's trailing half -> moves from GA into GB!
            let ru0 = rect_of(&app, u0);
            let rb0 = rect_of(&app, b_tab);
            let b0_trailing = if vertical {
                (rb0.x + rb0.w * 0.5, rb0.y + rb0.h * 0.75)
            } else {
                (rb0.x + rb0.w * 0.75, rb0.y + rb0.h * 0.5)
            };
            drag(
                &mut ctx,
                &mut target,
                &mut app,
                (ru0.x + ru0.w * 0.5, ru0.y + ru0.h * 0.5),
                b0_trailing,
            );
            assert_eq!(
                app.window.tabs.tab_group_id(u0),
                Some(gb),
                "vertical={vertical}: dragging u0 from GA onto GB must move it directly into GB"
            );
            assert_eq!(app.window.tabs.group_tab_count(ga), 1);
            assert_eq!(app.window.tabs.group_tab_count(gb), 2);

            // 3. Drag u0 out past GB's trailing edge (onto u1's leading edge) -> leaves GB!
            let ru0 = rect_of(&app, u0);
            let ru1 = rect_of(&app, u1);
            let past_gb_trailing = if vertical {
                (ru1.x + ru1.w * 0.5, ru1.y + 4.0)
            } else {
                (ru1.x + 4.0, ru1.y + ru1.h * 0.5)
            };
            drag(
                &mut ctx,
                &mut target,
                &mut app,
                (ru0.x + ru0.w * 0.5, ru0.y + ru0.h * 0.5),
                past_gb_trailing,
            );
            assert_eq!(
                app.window.tabs.tab_group_id(u0),
                None,
                "vertical={vertical}: dragging u0 past GB trailing edge must ungroup it"
            );
            assert_eq!(
                app.window
                    .tabs
                    .tabs()
                    .iter()
                    .map(|t| t.id)
                    .collect::<Vec<_>>(),
                vec![a0, b_tab, u0, u1]
            );

            app.window.tabs.close_all();
        }
    }

    fn make_test_ssh_profile(id: &str, host: &str) -> SshProfile {
        SshProfile {
            id: id.to_string(),
            name: id.to_string(),
            group: None,
            host: host.to_string(),
            port: 22,
            username: "deploy".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn offscreen_per_tab_sftp_toggle_is_independent_and_preserves_across_local_tab_switch() {
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.window.vertical_tabs = true;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let (b_local, c_local, _) = TrackingBackend::new();
        let (b_ssh_a, c_ssh_a, _) = TrackingBackend::new();
        let (b_ssh_b, c_ssh_b, _) = TrackingBackend::new();

        let tab_local = app.window.tabs.add_tab(
            shell,
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b_local),
        );
        let tab_ssh_a = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-a", "10.0.0.1"),
            TerminalState::new("SSH A".to_string(), GridSize::new(80, 24), b_ssh_a),
        );
        let tab_ssh_b = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-b", "10.0.0.2"),
            TerminalState::new("SSH B".to_string(), GridSize::new(80, 24), b_ssh_b),
        );

        // Every new tab defaults to sftp_open == false.
        assert!(!app.window.tabs.tab_sftp_open(tab_local));
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(!app.window.tabs.active_tab_sftp_open());

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        let full_cols = app.window.tabs.active_pane().unwrap().terminal.size().cols;

        let click_at =
            |ctx: &mut Context, target: &mut Offscreen, app: &mut TermcApp, x: f32, y: f32| {
                ctx.input.pointer = Some((x, y));
                ctx.input.pressed = true;
                ctx.input.down = true;
                ctx.frame(target, app);
                ctx.input.pressed = false;
                ctx.input.released = true;
                ctx.input.down = false;
                ctx.frame(target, app);
                ctx.input.released = false;
                ctx.frame(target, app);
            };

        let titlebar_sftp_has_accent = |snap: &cpui::Snapshot| -> bool {
            // In 1100px vertical-tabs mode, compact [SFTP] button sits at x=904..962, y=6..32.
            for y in 6..32usize {
                for x in 904..962usize {
                    let px = snap.pixels[y * snap.width as usize + x];
                    let r = ((px >> 16) & 0xff) as i32;
                    let g = ((px >> 8) & 0xff) as i32;
                    let b = (px & 0xff) as i32;
                    if (r - 0x61).abs() <= 20 && (g - 0xaf).abs() <= 20 && (b - 0xef).abs() <= 20 {
                        return true;
                    }
                }
            }
            false
        };

        // Select SSH Tab A and toggle SFTP open via titlebar [SFTP] button (center ~(933, 19)).
        assert!(app.window.tabs.select_tab(tab_ssh_a));
        app.window.viewport.on_tab_switched();
        ctx.frame(&mut target, &mut app);
        assert!(!titlebar_sftp_has_accent(target.snapshot()));

        click_at(&mut ctx, &mut target, &mut app, 933.0, 19.0);
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(app.window.tabs.active_tab_sftp_open());
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(!app.window.tabs.tab_sftp_open(tab_local));
        assert!(titlebar_sftp_has_accent(target.snapshot()));
        let sftp_open_cols = app.window.tabs.active_pane().unwrap().terminal.size().cols;
        assert!(
            sftp_open_cols < full_cols,
            "rendering SFTP sidebar must narrow terminal viewport ({sftp_open_cols} < {full_cols})"
        );

        // Clicking inside Tab A's SFTP sidebar blurs terminal.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(
            !app.window.viewport.terminal_focused,
            "clicking Tab A's open SFTP sidebar must blur terminal"
        );

        // Switch to SSH Tab B via Ctrl+Tab: Tab B's SFTP must stay closed, sidebar hides,
        // titlebar highlight clears, and Tab B's terminal gets focus.
        ctx.input.push_shortcut(Shortcut::new(Key::Tab).ctrl());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_tab().unwrap().id, tab_ssh_b);
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(!titlebar_sftp_has_accent(target.snapshot()));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            full_cols
        );
        assert!(
            app.window.viewport.terminal_focused,
            "switching to Tab B (SFTP closed) must focus Tab B's terminal"
        );

        // Clicking at (950, 200) on Tab B hits the terminal (not a sidebar), keeping focus.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(app.window.viewport.terminal_focused);

        // Toggle Tab B's SFTP open via Ctrl+Shift+E, then close it again: Tab A stays open.
        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(titlebar_sftp_has_accent(target.snapshot()));

        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));

        // Switch from SSH Tab A (SFTP open) -> Local tab: hides SFTP cleanly without clearing Tab A.
        assert!(app.window.tabs.select_tab(tab_ssh_a));
        app.window.viewport.on_tab_switched();
        ctx.frame(&mut target, &mut app);
        assert!(app.window.tabs.active_tab_sftp_open());
        assert!(titlebar_sftp_has_accent(target.snapshot()));

        ctx.input.push_shortcut(Shortcut::new('1').ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_tab().unwrap().id, tab_local);
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(!titlebar_sftp_has_accent(target.snapshot()));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            full_cols
        );

        // Both titlebar [SFTP] click and Ctrl+Shift+E on a Local tab are no-ops.
        click_at(&mut ctx, &mut target, &mut app, 933.0, 19.0);
        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.tabs.tab_sftp_open(tab_local));
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));

        // Switching back to SSH Tab A (Ctrl+2) restores its SFTP sidebar immediately.
        ctx.input.push_shortcut(Shortcut::new('2').ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_tab().unwrap().id, tab_ssh_a);
        assert!(app.window.tabs.active_tab_sftp_open());
        assert!(titlebar_sftp_has_accent(target.snapshot()));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            sftp_open_cols
        );

        // Blur inside Tab A's SFTP sidebar, then close via titlebar [SFTP] button -> focus returns.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(!app.window.viewport.terminal_focused);
        click_at(&mut ctx, &mut target, &mut app, 933.0, 19.0);
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(
            app.window.viewport.terminal_focused,
            "closing SFTP via titlebar button should restore terminal focus"
        );

        assert!(app.close_requested(Window::MAIN));
        assert_eq!(c_local.load(Ordering::SeqCst), 1);
        assert_eq!(c_ssh_a.load(Ordering::SeqCst), 1);
        assert_eq!(c_ssh_b.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn offscreen_sftp_per_tab_state_preserved_across_detach_merge_and_cleaned_on_close() {
        use std::sync::atomic::Ordering;

        let mut app = TermcApp::new();
        app.window.initialized = true;

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        // Window 1 (MAIN): Local L, SSH A (SFTP open, /opt/a), SSH B (SFTP closed, /opt/b), SSH C (SFTP open, /opt/c).
        let (bl, cl, _) = TrackingBackend::new();
        let (ba, ca, _) = TrackingBackend::new();
        let (bb, cb, _) = TrackingBackend::new();
        let (bc, cc, _) = TrackingBackend::new();

        let _tab_l = app.window.tabs.add_tab(
            shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), bl),
        );
        let tab_a = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-a", "10.0.1.1"),
            TerminalState::new("SSH A".to_string(), GridSize::new(80, 24), ba),
        );
        let pane_a = app.window.tabs.active_pane().unwrap().id;
        app.window.sftp_states.insert(
            pane_a,
            PaneSftpState {
                current_dir: "/opt/a".to_string(),
                ..Default::default()
            },
        );
        assert!(app.window.tabs.set_tab_sftp_open(tab_a, true));

        let tab_b = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-b", "10.0.1.2"),
            TerminalState::new("SSH B".to_string(), GridSize::new(80, 24), bb),
        );
        let pane_b = app.window.tabs.active_pane().unwrap().id;
        app.window.sftp_states.insert(
            pane_b,
            PaneSftpState {
                current_dir: "/opt/b".to_string(),
                ..Default::default()
            },
        );
        // tab_b stays sftp_open == false.

        let tab_c = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-c", "10.0.1.3"),
            TerminalState::new("SSH C".to_string(), GridSize::new(80, 24), bc),
        );
        let pane_c = app.window.tabs.active_pane().unwrap().id;
        app.window.sftp_states.insert(
            pane_c,
            PaneSftpState {
                current_dir: "/opt/c".to_string(),
                ..Default::default()
            },
        );
        assert!(app.window.tabs.set_tab_sftp_open(tab_c, true));

        // Window 2: SSH D (SFTP closed, /opt/d).
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, &AppSettings::default());
        state2.initialized = true;
        let (bd, cd, _) = TrackingBackend::new();
        let tab_d = state2.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-d", "10.0.1.4"),
            TerminalState::new("SSH D".to_string(), GridSize::new(80, 24), bd),
        );
        let pane_d = state2.tabs.active_pane().unwrap().id;
        state2.sftp_states.insert(
            pane_d,
            PaneSftpState {
                current_dir: "/opt/d".to_string(),
                ..Default::default()
            },
        );
        app.inactive_windows.insert(win2, state2);
        app.next_window_id = 3;

        let all_wins = [Window::MAIN, win2];
        let mut target_main = Offscreen::new(900.0, 600.0, 1.0).expect("main");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &all_wins);

        let mut target_win2 = Offscreen::new(900.0, 600.0, 1.0).expect("win2");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &all_wins);

        // Select tab_b (SFTP closed) in MAIN, then drag tab_c (index 3, right-most pill in MAIN,
        // sftp_open=true) past vertical detach threshold -> opens win3 without affecting tab_b!
        assert!(app.window.tabs.select_tab(tab_b));
        ctx_win2.frame(&mut target_win2, &mut app);
        ctx_main.frame(&mut target_main, &mut app);

        let rect_c = app
            .window
            .tab_strip_rects
            .iter()
            .find(|(id, _)| *id == tab_c)
            .map(|(_, r)| *r)
            .expect("tab_c rect");
        ctx_main.input.pointer = Some((rect_c.x + rect_c.w * 0.5, rect_c.y + rect_c.h * 0.5));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((rect_c.x + rect_c.w * 0.5, 160.0));
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.down = false;
        ctx_main.input.released = true;
        let detach_out = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert_eq!(detach_out.open_windows.len(), 1);
        let (win3, _) = detach_out.open_windows[0].clone();

        // MAIN retains tab_b (still SFTP closed), and pane_c's sftp_state moved out.
        assert!(!app.window.tabs.tab_sftp_open(tab_b));
        assert!(!app.window.sftp_states.contains_key(&pane_c));
        assert!(app.window.sftp_states.contains_key(&pane_a));
        assert!(app.window.sftp_states.contains_key(&pane_b));

        // Render win3: tab_c arrived with sftp_open == true and /opt/c intact!
        let mut target_win3 = Offscreen::new(900.0, 600.0, 1.0).expect("win3");
        let mut ctx_win3 = Context::new(Theme::dark());
        ctx_win3.set_windows(win3, &[Window::MAIN, win2, win3]);
        ctx_win3.frame(&mut target_win3, &mut app);
        assert_eq!(app.active_window, win3);
        assert!(app.window.tabs.active_tab_sftp_open());
        let win3_pane_c = app.window.tabs.active_pane().unwrap().id;
        assert_eq!(
            app.window
                .sftp_states
                .get(&win3_pane_c)
                .map(|s| s.current_dir.as_str()),
            Some("/opt/c")
        );

        // Switch back to MAIN, drag tab_a (sftp_open == true) onto win2's titlebar -> merges into win2!
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2, win3]);
        ctx_main.set_window_position(Some((0.0, 0.0)));
        ctx_win2.set_windows(win2, &[Window::MAIN, win2, win3]);
        ctx_win2.set_window_position(Some((950.0, 0.0)));
        ctx_win2.frame(&mut target_win2, &mut app);
        ctx_main.frame(&mut target_main, &mut app);

        let rect_a = app
            .window
            .tab_strip_rects
            .iter()
            .find(|(id, _)| *id == tab_a)
            .map(|(_, r)| *r)
            .expect("tab_a rect");
        ctx_main.input.pointer = Some((rect_a.x + rect_a.w * 0.5, rect_a.y + rect_a.h * 0.5));
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pressed = false;
        ctx_main.input.pointer = Some((1050.0, 18.0));
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.down = false;
        ctx_main.input.released = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;

        // Render win2: merged tab_a is active with sftp_open == true and /opt/a,
        // while existing tab_d in win2 STILL has sftp_open == false and /opt/d!
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.active_window, win2);
        assert_eq!(app.window.tabs.len(), 2);
        assert!(app.window.tabs.active_tab_sftp_open());
        let win2_merged_a_id = app.window.tabs.active_tab().unwrap().id;
        let win2_pane_a = app.window.tabs.active_pane().unwrap().id;
        assert_eq!(
            app.window
                .sftp_states
                .get(&win2_pane_a)
                .map(|s| s.current_dir.as_str()),
            Some("/opt/a")
        );
        assert!(!app.window.tabs.tab_sftp_open(tab_d));
        assert!(app.window.tabs.select_tab(tab_d));
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert_eq!(
            app.window
                .sftp_states
                .get(&pane_d)
                .map(|s| s.current_dir.as_str()),
            Some("/opt/d")
        );

        // Close win2's merged tab_a via Ctrl+Shift+W -> cleans up pane_a's sftp_state!
        assert!(app.window.tabs.select_tab(win2_merged_a_id));
        ctx_win2.input.push_shortcut(Shortcut::command('w').shift());
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(ca.load(Ordering::SeqCst), 1);
        assert!(!app.window.sftp_states.contains_key(&win2_pane_a));
        assert!(app.window.sftp_states.contains_key(&pane_d));

        // Add another SSH tab into a group in MAIN, open its SFTP, then close the group -> cleans up!
        ctx_main.frame(&mut target_main, &mut app);
        let (be, ce, _) = TrackingBackend::new();
        let tab_e = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-e", "10.0.1.5"),
            TerminalState::new("SSH E".to_string(), GridSize::new(80, 24), be),
        );
        let pane_e = app.window.tabs.active_pane().unwrap().id;
        app.window.sftp_states.insert(
            pane_e,
            PaneSftpState {
                current_dir: "/opt/e".to_string(),
                ..Default::default()
            },
        );
        assert!(app.window.tabs.set_tab_sftp_open(tab_e, true));
        let gid = app
            .window
            .tabs
            .create_group_with_tab(tab_e, "SftpGrp", None)
            .unwrap();
        let closed_group = app.window.tabs.close_group(gid);
        assert_eq!(closed_group.len(), 1);
        for tab in closed_group {
            for pid in tab.root.pane_ids() {
                app.close_pane_sftp(pid);
            }
        }
        assert_eq!(ce.load(Ordering::SeqCst), 1);
        assert!(!app.window.sftp_states.contains_key(&pane_e));
        assert!(app.window.sftp_states.contains_key(&pane_b));

        // Closing remaining windows cleans up all remaining SFTP states and sessions.
        assert!(app.close_requested(Window::MAIN));
        assert!(app.close_requested(win2));
        assert!(app.close_requested(win3));
        assert_eq!(cl.load(Ordering::SeqCst), 1);
        assert_eq!(cb.load(Ordering::SeqCst), 1);
        assert_eq!(cc.load(Ordering::SeqCst), 1);
        assert_eq!(cd.load(Ordering::SeqCst), 1);
    }

    fn click_point(ctx: &mut Context, target: &mut Offscreen, app: &mut TermcApp, x: f32, y: f32) {
        ctx.input.pointer = Some((x, y));
        ctx.frame(target, app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(target, app);
        ctx.input.released = false;
        ctx.frame(target, app);
    }

    fn click_rect(ctx: &mut Context, target: &mut Offscreen, app: &mut TermcApp, rect: Rect) {
        click_point(
            ctx,
            target,
            app,
            rect.x + rect.w * 0.5,
            rect.y + rect.h * 0.5,
        );
    }

    #[test]
    fn offscreen_settings_open_close_gear_button_ctrl_comma_esc_and_focus_isolation() {
        use crate::session::{PtySize, SessionBackend, SessionEvent};
        use crate::ui::settings::SettingsCategory;
        use parking_lot::Mutex;

        struct RecordingBackend {
            written: Arc<Mutex<Vec<Vec<u8>>>>,
        }
        impl SessionBackend for RecordingBackend {
            fn write(&self, data: &[u8]) -> std::io::Result<()> {
                self.written.lock().push(data.to_vec());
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

        let written = Arc::new(Mutex::new(Vec::new()));
        let mut app = TermcApp::new();
        app.window.initialized = true;
        let term = TerminalState::new(
            "focus-test",
            GridSize::new(80, 24),
            Box::new(RecordingBackend {
                written: Arc::clone(&written),
            }),
        );
        app.window
            .tabs
            .add_tab(app.services.default_shell.clone(), term);

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.viewport.terminal_focused);
        assert!(!app.window.overlays.settings.open);

        // 1. Open Settings via Horizontal titlebar gear button.
        let gear = app.window.settings_button_rect;
        assert!(gear.w > 0.0 && gear.h > 0.0);
        click_rect(&mut ctx, &mut target, &mut app, gear);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Appearance
        );
        assert!(!app.window.viewport.terminal_focused);

        // Typing text and pressing keys while Settings is open must NOT leak to the PTY.
        written.lock().clear();
        ctx.input.text = "echo leaked".to_string();
        ctx.input.push_shortcut(Shortcut::new(Key::Enter));
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert!(
            written.lock().is_empty(),
            "terminal must receive zero keystrokes while Settings is open, got {:?}",
            *written.lock()
        );

        // Switch to SFTP category, close via Esc, verify focus returns to terminal.
        let sftp_cat = app
            .window
            .overlays
            .settings
            .category_rects
            .iter()
            .find(|(c, _)| *c == SettingsCategory::Sftp)
            .map(|(_, r)| *r)
            .expect("SFTP category rect");
        click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Sftp
        );

        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);
        assert!(
            app.window.viewport.terminal_focused,
            "closing Settings must restore terminal focus"
        );

        // 2. Re-open with Ctrl+, -> remembers last active category (SFTP), then close with Ctrl+,.
        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Sftp
        );

        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);
        assert!(app.window.viewport.terminal_focused);

        // 3. Switch to Vertical Tabs and toggle Settings via Vertical compact titlebar gear button.
        app.window.vertical_tabs = true;
        ctx.frame(&mut target, &mut app);
        let vgear = app.window.settings_button_rect;
        assert!(vgear.w > 0.0 && vgear.h > 0.0);
        click_rect(&mut ctx, &mut target, &mut app, vgear);
        assert!(app.window.overlays.settings.open);
        click_rect(&mut ctx, &mut target, &mut app, vgear);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);
        assert!(app.window.viewport.terminal_focused);

        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_titlebar_profiles_and_settings_buttons_toggle_and_switch_in_both_modes() {
        use crate::ui::settings::SettingsCategory;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.services
            .profile_store
            .upsert(make_test_ssh_profile("prod-1", "10.0.0.1"));
        app.window.overlays.profile_panel.search_query = "stale-filter".to_string();
        app.window.overlays.profile_panel.selected_group = Some("Missing".to_string());

        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        for vertical in [false, true] {
            app.window.vertical_tabs = vertical;
            ctx.frame(&mut target, &mut app);

            let profiles_btn = app.window.profiles_button_rect;
            let settings_btn = app.window.settings_button_rect;
            assert!(profiles_btn.w > 0.0 && settings_btn.w > 0.0);
            assert!(profiles_btn.right() < settings_btn.x);

            // Click Profiles button -> opens directly to Profiles, clears filters, focuses search.
            app.window.overlays.profile_panel.search_query = "stale".to_string();
            app.window.overlays.profile_panel.selected_group = Some("Old".to_string());
            click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
            assert!(app.window.overlays.settings.open);
            assert_eq!(
                app.window.overlays.settings.active_category,
                SettingsCategory::Profiles
            );
            assert!(app.window.overlays.profile_panel.search_query.is_empty());
            assert_eq!(app.window.overlays.profile_panel.selected_group, None);
            assert!(app.window.overlays.profile_panel.search_was_focused);

            // Click Profiles button again -> closes Settings cleanly and restores terminal focus.
            click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
            ctx.frame(&mut target, &mut app);
            assert!(!app.window.overlays.settings.open);
            assert!(app.window.viewport.terminal_focused);

            // Open Settings via gear -> opens to last non-Profiles category.
            let expected_settings_cat = if vertical {
                SettingsCategory::Sftp
            } else {
                SettingsCategory::Appearance
            };
            click_rect(&mut ctx, &mut target, &mut app, settings_btn);
            assert!(app.window.overlays.settings.open);
            assert_eq!(
                app.window.overlays.settings.active_category,
                expected_settings_cat
            );

            // Switch to SFTP category, then click Profiles -> switches straight to Profiles.
            let sftp_cat = app
                .window
                .overlays
                .settings
                .category_rects
                .iter()
                .find(|(c, _)| *c == SettingsCategory::Sftp)
                .map(|(_, r)| *r)
                .expect("SFTP category rect");
            click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
            assert_eq!(
                app.window.overlays.settings.active_category,
                SettingsCategory::Sftp
            );

            click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
            assert!(app.window.overlays.settings.open);
            assert_eq!(
                app.window.overlays.settings.active_category,
                SettingsCategory::Profiles
            );

            // Click Settings gear while viewing Profiles -> switches back to Sftp (last non-Profiles).
            click_rect(&mut ctx, &mut target, &mut app, settings_btn);
            assert!(app.window.overlays.settings.open);
            assert_eq!(
                app.window.overlays.settings.active_category,
                SettingsCategory::Sftp
            );

            // Click Settings gear again -> closes Settings cleanly.
            click_rect(&mut ctx, &mut target, &mut app, settings_btn);
            ctx.frame(&mut target, &mut app);
            assert!(!app.window.overlays.settings.open);
            assert!(app.window.viewport.terminal_focused);
        }

        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_settings_ctrl_shift_p_profiles_search_inline_form_esc_guard() {
        use crate::ui::settings::SettingsCategory;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.services
            .profile_store
            .upsert(make_test_ssh_profile("prod-1", "10.0.0.1"));
        app.window.overlays.profile_panel.search_query = "stale-filter".to_string();
        app.window.overlays.profile_panel.selected_group = Some("Missing".to_string());

        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Ctrl+Shift+P opens Settings directly to Profiles, clears stale filters, focuses search.
        ctx.input.push_shortcut(Shortcut::command('p').shift());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Profiles
        );
        assert!(app.window.overlays.profile_panel.search_query.is_empty());
        assert_eq!(app.window.overlays.profile_panel.selected_group, None);
        assert!(app.window.overlays.profile_panel.search_was_focused);
        assert!(!app.window.viewport.terminal_focused);

        // Open inline New Profile form: pressing Esc must NOT close Settings while inside the form.
        let new_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .new_profile_btn
            .expect("new profile btn");
        click_rect(&mut ctx, &mut target, &mut app, new_btn);
        assert!(app.window.overlays.profile_panel.form.is_some());

        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(
            app.window.overlays.settings.open,
            "Esc must not close Settings while inside the inline profile form"
        );
        assert!(app.window.overlays.profile_panel.form.is_some());

        // Dismiss form, then Esc closes Settings cleanly.
        app.window.overlays.profile_panel.form = None;
        ctx.frame(&mut target, &mut app);
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);

        app.window.tabs.close_all();
    }

    #[test]
    fn offscreen_settings_edit_live_apply_persistence_reload_and_save_error_notification() {
        use crate::ui::settings::SettingsCategory;

        let dir =
            std::env::temp_dir().join(format!("termc_settings_app_persist_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let settings_path = dir.join("settings.toml");

        let mut app =
            TermcApp::new_with_settings_store(SettingsStore::load_from(settings_path.clone()));
        app.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Open Settings (Appearance).
        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);

        // 1. Appearance: toggle Vertical Tabs and Collapse Vertical Rail.
        let vert_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .vertical_tabs_btn
            .expect("vertical btn");
        click_rect(&mut ctx, &mut target, &mut app, vert_btn);
        assert!(app.window.vertical_tabs);
        assert!(app.services.settings_store.settings().default_vertical_tabs);

        let collapse_sw = app
            .window
            .overlays
            .settings
            .content_rects
            .collapse_rail_switch
            .expect("collapse switch");
        click_rect(&mut ctx, &mut target, &mut app, collapse_sw);
        assert!(app.window.vertical_rail_collapsed);
        assert!(
            app.services
                .settings_store
                .settings()
                .default_vertical_rail_collapsed
        );

        // 2. Terminal: font +1, cursor blink off, scrollback 50000, default shell update.
        let term_cat = app
            .window
            .overlays
            .settings
            .category_rects
            .iter()
            .find(|(c, _)| *c == SettingsCategory::Terminal)
            .map(|(_, r)| *r)
            .expect("Terminal category");
        click_rect(&mut ctx, &mut target, &mut app, term_cat);

        let plus_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .font_plus_btn
            .expect("font plus");
        click_rect(&mut ctx, &mut target, &mut app, plus_btn);
        assert_eq!(app.window.font_size, 15.0);
        assert_eq!(app.services.settings_store.settings().font_size, 15.0);

        let blink_sw = app
            .window
            .overlays
            .settings
            .content_rects
            .cursor_blink_switch
            .expect("cursor blink switch");
        click_rect(&mut ctx, &mut target, &mut app, blink_sw);
        assert!(!app.window.cursor_blink);
        assert!(!app.services.settings_store.settings().cursor_blink);

        let scroll_50k = app
            .window
            .overlays
            .settings
            .content_rects
            .scrollback_presets
            .iter()
            .find(|(n, _)| *n == 50_000)
            .map(|(_, r)| *r)
            .expect("50000 preset");
        click_rect(&mut ctx, &mut target, &mut app, scroll_50k);
        assert_eq!(
            app.services.settings_store.settings().scrollback_lines,
            50_000
        );

        let reset_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .font_reset_btn
            .expect("font reset");
        click_rect(&mut ctx, &mut target, &mut app, reset_btn);
        assert_eq!(app.window.font_size, 14.0);
        assert_eq!(app.services.settings_store.settings().font_size, 14.0);
        // Set font to 16.0 so reload check verifies non-default font_size too.
        click_rect(&mut ctx, &mut target, &mut app, plus_btn);
        click_rect(&mut ctx, &mut target, &mut app, plus_btn);
        assert_eq!(app.window.font_size, 16.0);

        // Select second shell if available via Settings update path.
        if let Some(alt_shell) = app.services.available_shells.get(1).cloned() {
            app.update_settings(|s| s.default_shell_id = Some(alt_shell.id.clone()));
            app.services.sync_default_shell();
            assert_eq!(app.services.default_shell.id, alt_shell.id);
        }

        // 3. SFTP: toggle default show hidden files on.
        let sftp_cat = app
            .window
            .overlays
            .settings
            .category_rects
            .iter()
            .find(|(c, _)| *c == SettingsCategory::Sftp)
            .map(|(_, r)| *r)
            .expect("SFTP category");
        click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
        let hidden_sw = app
            .window
            .overlays
            .settings
            .content_rects
            .sftp_show_hidden_switch
            .expect("sftp hidden switch");
        click_rect(&mut ctx, &mut target, &mut app, hidden_sw);
        assert!(app.services.settings_store.settings().sftp_show_hidden);

        // 4. Reload a fresh TermcApp from settings.toml and verify initialization!
        assert!(settings_path.exists());
        let reloaded =
            TermcApp::new_with_settings_store(SettingsStore::load_from(settings_path.clone()));
        assert!(reloaded.window.vertical_tabs);
        assert!(reloaded.window.vertical_rail_collapsed);
        assert_eq!(reloaded.window.font_size, 16.0);
        assert!(!reloaded.window.cursor_blink);
        assert_eq!(
            reloaded.services.settings_store.settings().scrollback_lines,
            50_000
        );
        assert!(reloaded.services.settings_store.settings().sftp_show_hidden);
        if let Some(alt_shell) = app.services.available_shells.get(1) {
            assert_eq!(reloaded.services.default_shell.id, alt_shell.id);
        }

        // Verify newly initialized SFTP sidebar inherits sftp_show_hidden == true.
        let mut reloaded = reloaded;
        reloaded.window.initialized = true;
        let (b_ssh, _, _) = TrackingBackend::new();
        let ssh_tab = reloaded.window.tabs.add_ssh_tab(
            make_test_ssh_profile("ssh-hidden", "10.0.0.9"),
            TerminalState::new("SSH".to_string(), GridSize::new(80, 24), b_ssh),
        );
        assert!(reloaded.window.tabs.set_tab_sftp_open(ssh_tab, true));
        let ssh_pane = reloaded.window.tabs.active_pane().unwrap().id;
        ctx.frame(&mut target, &mut reloaded);
        assert!(
            reloaded.window.sftp_states[&ssh_pane].show_hidden,
            "newly opened SFTP sidebar must inherit sftp_show_hidden from settings"
        );
        reloaded.window.tabs.close_all();

        // 5. Save failure routes an error notification into NotificationCenter.
        let blocker_file = dir.join("not_a_dir");
        std::fs::write(&blocker_file, b"x").expect("write blocker file");
        app.services.settings_store = SettingsStore::load_from(blocker_file.join("settings.toml"));
        app.window.notifications.clear();
        app.update_settings(|s| s.sftp_show_hidden = false);
        assert_eq!(app.window.notifications.len(), 1);
        assert_eq!(
            app.window.notifications.items()[0].title,
            "Settings Save Failed"
        );

        app.window.tabs.close_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offscreen_settings_profiles_create_search_connect_and_block_sftp_drops() {
        use crate::profile::{MemoryCredentialStore, ProfileStore};
        use crate::ui::settings::SettingsCategory;

        let dir = std::env::temp_dir().join(format!(
            "termc_settings_profiles_e2e_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let profiles_path = dir.join("profiles.toml");
        let drop_file = dir.join("upload.txt");
        std::fs::write(&drop_file, b"hello").expect("write drop file");

        let mut app = TermcApp::new();
        app.window.initialized = true;
        app.services.profile_store = ProfileStore::load(profiles_path.clone());
        app.services.credentials = Arc::new(MemoryCredentialStore::default());

        // Start on an SSH tab with SFTP open so we can verify inbound drops are blocked
        // while Settings covers the workspace.
        let (b_ssh, _, _) = TrackingBackend::new();
        let ssh_tab = app.window.tabs.add_ssh_tab(
            make_test_ssh_profile("existing-ssh", "10.0.0.5"),
            TerminalState::new("SSH".to_string(), GridSize::new(80, 24), b_ssh),
        );
        assert!(app.window.tabs.set_tab_sftp_open(ssh_tab, true));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        // Open Settings directly to Profiles via Ctrl+Shift+P.
        ctx.input.push_shortcut(Shortcut::command('p').shift());
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Profiles
        );

        // Drop a file over the old SFTP sidebar region while Settings is open -> must NOT trigger SFTP notice/error.
        ctx.input.pointer = Some((950.0, 300.0));
        ctx.input.dropped = vec![drop_file.clone()];
        ctx.frame(&mut target, &mut app);
        ctx.input.dropped.clear();
        let pane_id = app.window.tabs.active_pane().unwrap().id;
        assert!(
            app.window.sftp_states[&pane_id].notice.is_none()
                && app.window.sftp_states[&pane_id].error.is_none(),
            "inbound SFTP file drops must be blocked while Settings is open"
        );

        // Click "+ New Profile", fill out form, click "Save Profile".
        let new_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .new_profile_btn
            .expect("new profile btn");
        click_rect(&mut ctx, &mut target, &mut app, new_btn);
        let form = app
            .window
            .overlays
            .profile_panel
            .form
            .as_mut()
            .expect("inline profile form");
        form.name = "Staging Box".to_string();
        form.group = "Staging".to_string();
        form.host = "staging.internal".to_string();
        form.port = "2222".to_string();
        form.username = "deploy".to_string();
        ctx.frame(&mut target, &mut app);

        let save_rect = app
            .window
            .overlays
            .profile_panel
            .form
            .as_ref()
            .and_then(|f| f.save_btn_rect)
            .expect("save btn rect");
        click_rect(&mut ctx, &mut target, &mut app, save_rect);
        assert!(app.window.overlays.profile_panel.form.is_none());
        assert_eq!(app.services.profile_store.profiles().len(), 1);
        assert!(profiles_path.exists());
        let saved_id = app.services.profile_store.profiles()[0].id.clone();

        // Filter search for "staging", verify Connect button is present, and click Connect.
        app.window.overlays.profile_panel.search_query = "staging".to_string();
        ctx.frame(&mut target, &mut app);
        let connect_rect = app
            .window
            .overlays
            .settings
            .content_rects
            .profile_connect_btns
            .iter()
            .find(|(id, _)| id == &saved_id)
            .map(|(_, r)| *r)
            .expect("connect btn rect for Staging Box");
        click_rect(&mut ctx, &mut target, &mut app, connect_rect);

        // Connecting closes Settings and opens the secret prompt dialog (no password stored yet).
        assert!(!app.window.overlays.settings.open);
        assert!(
            app.window.overlays.secret_prompt.is_some(),
            "Connect on password profile without stored secret should open secret prompt"
        );
        assert_eq!(
            app.window
                .overlays
                .secret_prompt
                .as_ref()
                .unwrap()
                .profile
                .host,
            "staging.internal"
        );

        app.window.tabs.close_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ScopedTempDir {
        path: std::path::PathBuf,
    }

    impl ScopedTempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "termc_session_app_test_{label}_{}_{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn seed_stale_session_snapshot(session_path: &std::path::Path, shell_id: &str, title: &str) {
        use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};
        SessionStore::at_path(session_path.to_path_buf())
            .save(&SessionSnapshot::new(vec![SavedWindow {
                vertical_tabs: true,
                vertical_rail_collapsed: true,
                active_tab_index: 0,
                groups: Vec::new(),
                tabs: vec![SavedTab {
                    target: SavedTabTarget::LocalShell {
                        shell_id: shell_id.to_string(),
                        cwd: None,
                    },
                    custom_title: Some(title.to_string()),
                    color: None,
                    group_index: None,
                    sftp_open: false,
                }],
            }]))
            .expect("seed stale session snapshot");
    }

    #[test]
    fn offscreen_settings_restore_session_toggle_persists_and_clears_saved_session() {
        use crate::profile::ProfileStore;
        use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};

        let dir = ScopedTempDir::new("toggle_clear");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut app = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path.clone()),
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path),
        );
        app.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Open Settings -> Appearance.
        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert!(
            !app.services
                .settings_store
                .settings()
                .restore_previous_session
        );

        // Toggle Restore previous session ON.
        let switch_rect = app
            .window
            .overlays
            .settings
            .content_rects
            .restore_session_switch
            .expect("restore session switch rect");
        click_rect(&mut ctx, &mut target, &mut app, switch_rect);
        assert!(
            app.services
                .settings_store
                .settings()
                .restore_previous_session
        );
        let reloaded_on = SettingsStore::load_from(settings_path.clone());
        assert!(reloaded_on.settings().restore_previous_session);

        // Seed a saved session file on disk.
        let seeded = SessionSnapshot::new(vec![SavedWindow {
            vertical_tabs: true,
            vertical_rail_collapsed: false,
            active_tab_index: 0,
            groups: Vec::new(),
            tabs: vec![SavedTab {
                target: SavedTabTarget::LocalShell {
                    shell_id: app.services.default_shell.id.clone(),
                    cwd: None,
                },
                custom_title: Some("Seeded".to_string()),
                color: None,
                group_index: None,
                sftp_open: false,
            }],
        }]);
        app.services
            .session_store
            .save(&seeded)
            .expect("seed session.toml");
        assert!(session_path.exists());

        // Toggle Restore previous session OFF -> saves settings.toml AND removes session.toml.
        let switch_rect = app
            .window
            .overlays
            .settings
            .content_rects
            .restore_session_switch
            .expect("restore session switch rect");
        click_rect(&mut ctx, &mut target, &mut app, switch_rect);
        assert!(
            !app.services
                .settings_store
                .settings()
                .restore_previous_session
        );
        assert!(
            !session_path.exists(),
            "toggling restore OFF must remove saved session.toml"
        );
        let reloaded_off = SettingsStore::load_from(settings_path);
        assert!(!reloaded_off.settings().restore_previous_session);

        // Closing the window while OFF must not recreate session.toml.
        assert!(app.close_requested(Window::MAIN));
        drop(app);
        assert!(!session_path.exists());
    }

    #[test]
    fn offscreen_session_save_before_close_and_restore_preserves_tabs_groups_and_layout() {
        use crate::profile::ProfileStore;
        use crate::tabs::{SessionTarget, TabColor};

        let dir = ScopedTempDir::new("save_restore");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path.clone());
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable session restore");

        let mut profile_store = ProfileStore::load(profiles_path.clone());
        let ssh_profile = make_test_ssh_profile("prod-ssh", "10.20.30.40");
        profile_store.upsert(ssh_profile.clone());
        profile_store.save().expect("save profiles");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            profile_store,
        );
        app.window.initialized = true;

        let default_shell = app.services.default_shell.clone();
        let alt_shell = app
            .services
            .available_shells
            .get(1)
            .cloned()
            .unwrap_or_else(|| default_shell.clone());

        let mut default_shell_with_cwd = default_shell.clone();
        default_shell_with_cwd.cwd = Some(dir.path.clone());
        let (b0, _, _) = TrackingBackend::new();
        let t0 = app.window.tabs.add_tab(
            default_shell_with_cwd,
            TerminalState::new("Local 0".to_string(), GridSize::new(80, 24), b0),
        );
        app.window
            .tabs
            .set_tab_title(t0, Some("Shell Alpha".to_string()));
        app.window.tabs.set_tab_color(t0, Some(TabColor::Cyan));

        let (b1, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            alt_shell.clone(),
            TerminalState::new("Local 1".to_string(), GridSize::new(80, 24), b1),
        );
        app.window
            .tabs
            .set_tab_title(t1, Some("Shell Beta".to_string()));
        app.window.tabs.set_tab_color(t1, Some(TabColor::Green));

        let (b2, _, _) = TrackingBackend::new();
        let t2 = app.window.tabs.add_ssh_tab(
            ssh_profile.clone(),
            TerminalState::new("Prod SSH".to_string(), GridSize::new(80, 24), b2),
        );
        app.window
            .tabs
            .set_tab_title(t2, Some("Prod Box".to_string()));
        app.window.tabs.set_tab_color(t2, Some(TabColor::Red));
        assert!(app.window.tabs.set_tab_sftp_open(t2, true));

        let (b3, _, _) = TrackingBackend::new();
        let t3 = app.window.tabs.add_tab(
            default_shell.clone(),
            TerminalState::new("Local 3".to_string(), GridSize::new(80, 24), b3),
        );
        app.window.tabs.set_tab_title(t3, Some("Logs".to_string()));
        app.window.tabs.set_tab_color(t3, Some(TabColor::Purple));

        let g_ops = app
            .window
            .tabs
            .create_group_with_tab(t0, "Ops", Some(TabColor::Blue))
            .expect("create Ops group");
        assert!(app.window.tabs.add_tab_to_group(t2, g_ops));
        assert!(app.window.tabs.set_group_collapsed(g_ops, true));

        let g_dev = app
            .window
            .tabs
            .create_group_with_tab(t1, "Dev", Some(TabColor::Orange))
            .expect("create Dev group");
        assert!(app.window.tabs.add_tab_to_group(t3, g_dev));
        assert!(app.window.tabs.set_group_collapsed(g_dev, false));

        // Capture expected tab order & active index (select t2, which is inside collapsed Ops).
        assert!(app.window.tabs.select_tab(t2));
        let expected_active_idx = app.window.tabs.active_index();
        app.window.vertical_tabs = true;
        app.window.vertical_rail_collapsed = true;

        // Close via window X path, then drop TermcApp (must not overwrite with empty).
        assert!(app.close_requested(Window::MAIN));
        drop(app);
        assert!(session_path.exists());

        // Restore into a brand-new TermcApp from disk.
        let mut restored = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path),
            SessionStore::at_path(session_path),
            ProfileStore::load(profiles_path),
        );
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut restored);

        assert!(restored.window.vertical_tabs);
        assert!(restored.window.vertical_rail_collapsed);
        assert_eq!(restored.window.tabs.len(), 4);
        assert_eq!(restored.window.tabs.active_index(), expected_active_idx);

        let tabs = restored.window.tabs.tabs();
        assert_eq!(tabs[0].custom_title.as_deref(), Some("Shell Alpha"));
        assert_eq!(tabs[0].color, Some(TabColor::Cyan));
        assert!(!tabs[0].sftp_open);
        assert!(matches!(
            &restored.window.tabs.pane(tabs[0].active_pane).unwrap().target,
            SessionTarget::Local(s) if s.id == default_shell.id && s.cwd.as_deref() == Some(dir.path.as_path())
        ));

        assert_eq!(tabs[1].custom_title.as_deref(), Some("Prod Box"));
        assert_eq!(tabs[1].color, Some(TabColor::Red));
        assert!(restored.window.tabs.tab_sftp_open(tabs[1].id));
        assert!(matches!(
            &restored.window.tabs.pane(tabs[1].active_pane).unwrap().target,
            SessionTarget::Ssh(p) if p.id == ssh_profile.id
        ));

        assert_eq!(tabs[2].custom_title.as_deref(), Some("Shell Beta"));
        assert_eq!(tabs[2].color, Some(TabColor::Green));
        assert!(matches!(
            &restored.window.tabs.pane(tabs[2].active_pane).unwrap().target,
            SessionTarget::Local(s) if s.id == alt_shell.id
        ));

        assert_eq!(tabs[3].custom_title.as_deref(), Some("Logs"));
        assert_eq!(tabs[3].color, Some(TabColor::Purple));
        assert!(matches!(
            &restored.window.tabs.pane(tabs[3].active_pane).unwrap().target,
            SessionTarget::Local(s) if s.id == default_shell.id
        ));

        let groups = restored.window.tabs.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Ops");
        assert_eq!(groups[0].color, TabColor::Blue);
        assert!(groups[0].collapsed);
        assert_eq!(groups[1].name, "Dev");
        assert_eq!(groups[1].color, TabColor::Orange);
        assert!(!groups[1].collapsed);

        assert_eq!(tabs[0].group_id, Some(groups[0].id));
        assert_eq!(tabs[1].group_id, Some(groups[0].id));
        assert_eq!(tabs[2].group_id, Some(groups[1].id));
        assert_eq!(tabs[3].group_id, Some(groups[1].id));

        restored.window.tabs.close_all();
    }

    #[test]
    fn offscreen_session_last_tab_ctrl_shift_w_clears_and_drop_saves_open_tabs() {
        use crate::profile::ProfileStore;
        use crate::tabs::{SessionTarget, TabColor};

        // Part A: Ctrl+Shift+W on the final tab must NOT preserve the closed tab.
        // It clears any existing session.toml so the next launch opens a clean shell.
        let dir_a = ScopedTempDir::new("ctrl_shift_w");
        let settings_path_a = dir_a.path.join("settings.toml");
        let session_path_a = dir_a.path.join("session.toml");
        let profiles_path_a = dir_a.path.join("profiles.toml");

        let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
        settings_a
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_a = TermcApp::new_with_test_stores(
            settings_a,
            SessionStore::at_path(session_path_a.clone()),
            ProfileStore::load(profiles_path_a.clone()),
        );
        app_a.window.initialized = true;
        app_a.window.vertical_tabs = true;
        seed_stale_session_snapshot(
            &session_path_a,
            &app_a.services.default_shell.id,
            "Stale Before Close",
        );
        assert!(session_path_a.exists());
        let (b1, _, _) = TrackingBackend::new();
        let tab_id = app_a.window.tabs.add_tab(
            app_a.services.default_shell.clone(),
            TerminalState::new("Last".to_string(), GridSize::new(80, 24), b1),
        );
        app_a
            .window
            .tabs
            .set_tab_title(tab_id, Some("Final Tab".to_string()));
        app_a
            .window
            .tabs
            .set_tab_color(tab_id, Some(TabColor::Yellow));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.input.push_shortcut(Shortcut::command('w').shift());
        let out_a = ctx.frame(&mut target, &mut app_a);
        assert!(out_a.request_close);
        assert!(app_a.window.tabs.is_empty());
        assert!(app_a.window.explicitly_closed_last_tab);
        assert!(
            !session_path_a.exists(),
            "Ctrl+Shift+W on the final tab must clear session.toml"
        );

        assert!(app_a.close_requested(Window::MAIN));
        assert!(
            !session_path_a.exists(),
            "close_requested must not recreate a snapshot for an explicit last-tab close"
        );
        drop(app_a);
        assert!(
            !session_path_a.exists(),
            "Drop must not recreate a snapshot for an explicit last-tab close"
        );

        let mut restored_a = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path_a),
            SessionStore::at_path(session_path_a),
            ProfileStore::load(profiles_path_a),
        );
        ctx.frame(&mut target, &mut restored_a);
        assert!(!restored_a.window.vertical_tabs);
        assert_eq!(restored_a.window.tabs.len(), 1);
        assert_eq!(restored_a.window.tabs.tabs()[0].custom_title, None);
        assert!(restored_a.window.tabs.groups().is_empty());
        assert!(matches!(
            &restored_a.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(shell) if shell.id == restored_a.services.default_shell.id
        ));
        restored_a.window.tabs.close_all();

        // Part B: Direct Drop while tabs are still open persists session.toml.
        let dir_b = ScopedTempDir::new("drop_save");
        let settings_path_b = dir_b.path.join("settings.toml");
        let session_path_b = dir_b.path.join("session.toml");
        let profiles_path_b = dir_b.path.join("profiles.toml");

        let mut settings_b = SettingsStore::load_from(settings_path_b);
        settings_b
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        {
            let mut app_b = TermcApp::new_with_test_stores(
                settings_b,
                SessionStore::at_path(session_path_b.clone()),
                ProfileStore::load(profiles_path_b),
            );
            app_b.window.initialized = true;
            let (b2, _, _) = TrackingBackend::new();
            let t = app_b.window.tabs.add_tab(
                app_b.services.default_shell.clone(),
                TerminalState::new("Drop".to_string(), GridSize::new(80, 24), b2),
            );
            app_b
                .window
                .tabs
                .set_tab_title(t, Some("Saved On Drop".to_string()));
            app_b.window.vertical_rail_collapsed = true;
        }

        let loaded_b = SessionStore::at_path(session_path_b)
            .load()
            .expect("session saved in Drop");
        assert_eq!(loaded_b.windows.len(), 1);
        assert!(loaded_b.windows[0].vertical_rail_collapsed);
        assert_eq!(
            loaded_b.windows[0].tabs[0].custom_title.as_deref(),
            Some("Saved On Drop")
        );
    }

    #[test]
    fn offscreen_session_multi_window_save_restore_and_non_final_close_preserves_remaining() {
        use crate::profile::ProfileStore;
        use crate::tabs::TabColor;

        let dir = ScopedTempDir::new("multi_window");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path.clone());
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path.clone()),
        );
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
        );
        app.window
            .tabs
            .set_tab_title(t1, Some("Win1 Primary".to_string()));
        app.window
            .tabs
            .create_group_with_tab(t1, "W1Grp", Some(TabColor::Green));

        let win2_key = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, app.services.settings_store.settings());
        state2.initialized = true;
        state2.vertical_tabs = false;
        let (b2, _, _) = TrackingBackend::new();
        let t2 = state2.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
        );
        state2
            .tabs
            .set_tab_title(t2, Some("Win2 Secondary".to_string()));
        state2
            .tabs
            .create_group_with_tab(t2, "W2Grp", Some(TabColor::Pink));
        app.inactive_windows.insert(win2_key, state2);
        app.next_window_id = 3;

        // Drop saves both windows in window_number order.
        drop(app);
        let saved = SessionStore::at_path(session_path.clone())
            .load()
            .expect("saved multi-window snapshot");
        assert_eq!(saved.windows.len(), 2);
        assert_eq!(
            saved.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Primary")
        );
        assert_eq!(
            saved.windows[1].tabs[0].custom_title.as_deref(),
            Some("Win2 Secondary")
        );

        // Restore into a fresh TermcApp: MAIN restores window 1 and opens window 2.
        let mut restored = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path),
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path),
        );
        let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen main");
        let mut ctx_main = Context::new(Theme::dark());
        let out = ctx_main.frame(&mut target_main, &mut restored);
        assert_eq!(out.open_windows.len(), 1);
        let (opened_win2, _) = out.open_windows[0].clone();

        assert!(restored.window.vertical_tabs);
        assert_eq!(restored.window.tabs.len(), 1);
        assert_eq!(
            restored.window.tabs.tabs()[0].custom_title.as_deref(),
            Some("Win1 Primary")
        );
        assert_eq!(restored.window.tabs.groups()[0].name, "W1Grp");

        // Render the opened secondary window to verify its restored tabs & group.
        let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen win2");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(opened_win2, &[Window::MAIN, opened_win2]);
        ctx_win2.frame(&mut target_win2, &mut restored);
        assert_eq!(restored.active_window, opened_win2);
        assert!(!restored.window.vertical_tabs);
        assert_eq!(restored.window.tabs.len(), 1);
        assert_eq!(
            restored.window.tabs.tabs()[0].custom_title.as_deref(),
            Some("Win2 Secondary")
        );
        assert_eq!(restored.window.tabs.groups()[0].name, "W2Grp");
        assert_eq!(restored.window.tabs.groups()[0].color, TabColor::Pink);

        // Close win2 while MAIN remains open -> snapshot must NOT be empty; must retain MAIN.
        assert!(restored.close_requested(opened_win2));
        let after_non_final = SessionStore::at_path(session_path)
            .load()
            .expect("session snapshot must stay non-empty after non-final close");
        assert_eq!(after_non_final.windows.len(), 1);
        assert_eq!(
            after_non_final.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Primary")
        );

        restored.close_all_windows();
    }

    #[test]
    fn offscreen_session_restore_skips_deleted_ssh_profiles_and_falls_back_to_default_shell() {
        use crate::profile::ProfileStore;
        use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};
        use crate::tabs::SessionTarget;

        // Case A: deleted SSH profile skipped, unknown shell_id falls back to default_shell.
        let dir_a = ScopedTempDir::new("deleted_plus_unknown");
        let settings_path_a = dir_a.path.join("settings.toml");
        let session_path_a = dir_a.path.join("session.toml");
        let profiles_path_a = dir_a.path.join("profiles.toml");

        let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
        settings_a
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");
        let session_a = SessionStore::at_path(session_path_a.clone());
        session_a
            .save(&SessionSnapshot::new(vec![SavedWindow {
                vertical_tabs: true,
                vertical_rail_collapsed: false,
                active_tab_index: 1,
                groups: Vec::new(),
                tabs: vec![
                    SavedTab {
                        target: SavedTabTarget::SshProfile {
                            profile_id: "deleted-profile".to_string(),
                        },
                        custom_title: Some("Gone".to_string()),
                        color: None,
                        group_index: None,
                        sftp_open: true,
                    },
                    SavedTab {
                        target: SavedTabTarget::LocalShell {
                            shell_id: "nonexistent-shell".to_string(),
                            cwd: None,
                        },
                        custom_title: Some("Fallback Local".to_string()),
                        color: None,
                        group_index: None,
                        sftp_open: false,
                    },
                ],
            }]))
            .expect("save snapshot");

        let mut app_a = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path_a),
            SessionStore::at_path(session_path_a),
            ProfileStore::load(profiles_path_a),
        );
        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app_a);

        assert!(app_a.window.vertical_tabs);
        assert_eq!(app_a.window.tabs.len(), 1);
        assert_eq!(
            app_a.window.tabs.tabs()[0].custom_title.as_deref(),
            Some("Fallback Local")
        );
        assert!(matches!(
            &app_a.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == app_a.services.default_shell.id
        ));
        app_a.window.tabs.close_all();

        // Case B: ONLY deleted SSH profiles -> falls back to 1 default local shell tab with default layout.
        let dir_b = ScopedTempDir::new("all_deleted");
        let settings_path_b = dir_b.path.join("settings.toml");
        let session_path_b = dir_b.path.join("session.toml");
        let profiles_path_b = dir_b.path.join("profiles.toml");

        let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
        settings_b
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");
        let session_b = SessionStore::at_path(session_path_b.clone());
        session_b
            .save(&SessionSnapshot::new(vec![SavedWindow {
                vertical_tabs: true,
                vertical_rail_collapsed: true,
                active_tab_index: 0,
                groups: Vec::new(),
                tabs: vec![SavedTab {
                    target: SavedTabTarget::SshProfile {
                        profile_id: "also-deleted".to_string(),
                    },
                    custom_title: Some("Gone".to_string()),
                    color: None,
                    group_index: None,
                    sftp_open: false,
                }],
            }]))
            .expect("save snapshot");

        let mut app_b = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path_b),
            SessionStore::at_path(session_path_b),
            ProfileStore::load(profiles_path_b),
        );
        ctx.frame(&mut target, &mut app_b);

        assert!(!app_b.window.vertical_tabs);
        assert!(!app_b.window.vertical_rail_collapsed);
        assert_eq!(app_b.window.tabs.len(), 1);
        assert_eq!(app_b.window.tabs.tabs()[0].custom_title, None);
        assert!(matches!(
            &app_b.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == app_b.services.default_shell.id
        ));
        app_b.window.tabs.close_all();
    }

    #[test]
    fn offscreen_session_titlebar_close_saves_and_last_tab_in_group_clears() {
        use crate::profile::ProfileStore;
        use crate::tabs::{SessionTarget, TabColor};

        // Part A: Clicking the titlebar Close (X) button on the final window saves
        // session.toml BEFORE tabs are cleared, and close_requested + Drop preserve it.
        let dir_a = ScopedTempDir::new("titlebar_close_btn");
        let settings_path_a = dir_a.path.join("settings.toml");
        let session_path_a = dir_a.path.join("session.toml");
        let profiles_path_a = dir_a.path.join("profiles.toml");

        let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
        settings_a
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_a = TermcApp::new_with_test_stores(
            settings_a,
            SessionStore::at_path(session_path_a.clone()),
            ProfileStore::load(profiles_path_a.clone()),
        );
        app_a.window.initialized = true;
        let (b0, _, _) = TrackingBackend::new();
        let t0 = app_a.window.tabs.add_tab(
            app_a.services.default_shell(),
            TerminalState::new("Tab 0".to_string(), GridSize::new(80, 24), b0),
        );
        app_a
            .window
            .tabs
            .set_tab_title(t0, Some("API Server".to_string()));
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app_a.window.tabs.add_tab(
            app_a.services.default_shell(),
            TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
        );
        app_a
            .window
            .tabs
            .set_tab_title(t1, Some("Worker".to_string()));
        let g = app_a
            .window
            .tabs
            .create_group_with_tab(t0, "Backend", Some(TabColor::Cyan))
            .expect("create group");
        assert!(app_a.window.tabs.add_tab_to_group(t1, g));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app_a);

        let close_btn = app_a.window.titlebar_close_button_rect;
        assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
        let center = (
            close_btn.x + close_btn.w * 0.5,
            close_btn.y + close_btn.h * 0.5,
        );
        ctx.input.pointer = Some(center);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app_a);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        let out = ctx.frame(&mut target, &mut app_a);
        ctx.input.released = false;
        assert!(out.request_close, "clicking titlebar X must request close");
        assert!(
            session_path_a.exists(),
            "titlebar X click on final window must persist session.toml immediately"
        );

        // Simulate cpui close_requested + Drop: must NOT overwrite session.toml with empty.
        assert!(app_a.close_requested(Window::MAIN));
        drop(app_a);

        let loaded_a = SessionStore::at_path(session_path_a.clone())
            .load()
            .expect("session.toml preserved after titlebar X + close_requested + Drop");
        assert_eq!(loaded_a.windows.len(), 1);
        assert_eq!(loaded_a.windows[0].tabs.len(), 2);
        assert_eq!(loaded_a.windows[0].groups.len(), 1);
        assert_eq!(loaded_a.windows[0].groups[0].name, "Backend");
        assert_eq!(loaded_a.windows[0].groups[0].color, TabColor::Cyan);
        assert_eq!(
            loaded_a.windows[0].tabs[0].custom_title.as_deref(),
            Some("API Server")
        );
        assert_eq!(
            loaded_a.windows[0].tabs[1].custom_title.as_deref(),
            Some("Worker")
        );

        // Part B: Explicitly closing the final tab (inside a group) via Ctrl+Shift+W
        // clears session.toml instead of resurrecting the closed grouped tab.
        let dir_b = ScopedTempDir::new("ctrl_shift_w_group");
        let settings_path_b = dir_b.path.join("settings.toml");
        let session_path_b = dir_b.path.join("session.toml");
        let profiles_path_b = dir_b.path.join("profiles.toml");

        let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
        settings_b
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_b = TermcApp::new_with_test_stores(
            settings_b,
            SessionStore::at_path(session_path_b.clone()),
            ProfileStore::load(profiles_path_b.clone()),
        );
        app_b.window.initialized = true;
        seed_stale_session_snapshot(
            &session_path_b,
            &app_b.services.default_shell.id,
            "Stale Group Snapshot",
        );
        assert!(session_path_b.exists());
        let (b2, _, _) = TrackingBackend::new();
        let last_tab = app_b.window.tabs.add_tab(
            app_b.services.default_shell(),
            TerminalState::new("Solo".to_string(), GridSize::new(80, 24), b2),
        );
        app_b
            .window
            .tabs
            .set_tab_title(last_tab, Some("Grouped Last".to_string()));
        app_b
            .window
            .tabs
            .create_group_with_tab(last_tab, "SoloOps", Some(TabColor::Purple));

        ctx.input.pointer = None;
        ctx.input.push_shortcut(Shortcut::command('w').shift());
        let out_b = ctx.frame(&mut target, &mut app_b);
        assert!(app_b.window.tabs.is_empty());
        assert!(out_b.request_close);
        assert!(
            !session_path_b.exists(),
            "Ctrl+Shift+W on the last grouped tab must clear session.toml"
        );
        assert!(app_b.close_requested(Window::MAIN));
        assert!(!session_path_b.exists());
        drop(app_b);
        assert!(!session_path_b.exists());

        // Next launch opens one fresh default local shell with default layout.
        let mut restored_b = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path_b),
            SessionStore::at_path(session_path_b),
            ProfileStore::load(profiles_path_b),
        );
        ctx.frame(&mut target, &mut restored_b);
        assert!(!restored_b.window.vertical_tabs);
        assert_eq!(restored_b.window.tabs.len(), 1);
        assert_eq!(restored_b.window.tabs.tabs()[0].custom_title, None);
        assert!(restored_b.window.tabs.groups().is_empty());
        assert!(matches!(
            &restored_b.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(shell) if shell.id == restored_b.services.default_shell.id
        ));
        restored_b.window.tabs.close_all();
    }

    #[test]
    fn offscreen_session_explicit_window_close_paths_save_open_tabs() {
        use crate::profile::ProfileStore;
        use crate::tabs::TabColor;

        // Part A: OS close_requested on the final window while tabs remain open
        // saves the full session snapshot (tabs, groups, layout).
        let dir_a = ScopedTempDir::new("os_close_requested_save");
        let settings_path_a = dir_a.path.join("settings.toml");
        let session_path_a = dir_a.path.join("session.toml");
        let profiles_path_a = dir_a.path.join("profiles.toml");

        let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
        settings_a
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_a = TermcApp::new_with_test_stores(
            settings_a,
            SessionStore::at_path(session_path_a.clone()),
            ProfileStore::load(profiles_path_a.clone()),
        );
        app_a.window.initialized = true;
        app_a.window.vertical_tabs = true;
        let (b0, _, _) = TrackingBackend::new();
        let t0 = app_a.window.tabs.add_tab(
            app_a.services.default_shell(),
            TerminalState::new("OS 0".to_string(), GridSize::new(80, 24), b0),
        );
        app_a
            .window
            .tabs
            .set_tab_title(t0, Some("OS Tab 0".to_string()));
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app_a.window.tabs.add_tab(
            app_a.services.default_shell(),
            TerminalState::new("OS 1".to_string(), GridSize::new(80, 24), b1),
        );
        app_a
            .window
            .tabs
            .set_tab_title(t1, Some("OS Tab 1".to_string()));
        let g = app_a
            .window
            .tabs
            .create_group_with_tab(t0, "KeepGroup", Some(TabColor::Cyan))
            .expect("create group");
        assert!(app_a.window.tabs.add_tab_to_group(t1, g));

        assert!(app_a.close_requested(Window::MAIN));
        let saved_a = SessionStore::at_path(session_path_a.clone())
            .load()
            .expect("OS close_requested while tabs remain open must save session.toml");
        assert_eq!(saved_a.windows.len(), 1);
        assert!(saved_a.windows[0].vertical_tabs);
        assert_eq!(saved_a.windows[0].tabs.len(), 2);
        assert_eq!(saved_a.windows[0].groups.len(), 1);
        assert_eq!(saved_a.windows[0].groups[0].name, "KeepGroup");
        assert_eq!(saved_a.windows[0].groups[0].color, TabColor::Cyan);
        assert_eq!(
            saved_a.windows[0].tabs[0].custom_title.as_deref(),
            Some("OS Tab 0")
        );
        assert_eq!(
            saved_a.windows[0].tabs[1].custom_title.as_deref(),
            Some("OS Tab 1")
        );
        drop(app_a);
        let persisted_a = SessionStore::at_path(session_path_a)
            .load()
            .expect("snapshot preserved after OS close_requested + Drop");
        assert_eq!(persisted_a.windows[0].tabs.len(), 2);

        // Part B: RequestClose (titlebar X) on the final window while tabs remain
        // open saves the snapshot before closing and close_requested/Drop keep it.
        let dir_b = ScopedTempDir::new("request_close_save");
        let settings_path_b = dir_b.path.join("settings.toml");
        let session_path_b = dir_b.path.join("session.toml");
        let profiles_path_b = dir_b.path.join("profiles.toml");

        let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
        settings_b
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_b = TermcApp::new_with_test_stores(
            settings_b,
            SessionStore::at_path(session_path_b.clone()),
            ProfileStore::load(profiles_path_b),
        );
        app_b.window.initialized = true;
        let (b2, _, _) = TrackingBackend::new();
        let tab = app_b.window.tabs.add_tab(
            app_b.services.default_shell(),
            TerminalState::new("RC".to_string(), GridSize::new(80, 24), b2),
        );
        app_b
            .window
            .tabs
            .set_tab_title(tab, Some("RequestClose Tab".to_string()));

        let mut target_b = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx_b = Context::new(Theme::dark());
        ctx_b.frame(&mut target_b, &mut app_b);
        let close_btn = app_b.window.titlebar_close_button_rect;
        assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
        let center = (
            close_btn.x + close_btn.w * 0.5,
            close_btn.y + close_btn.h * 0.5,
        );
        ctx_b.input.pointer = Some(center);
        ctx_b.input.pressed = true;
        ctx_b.input.down = true;
        ctx_b.frame(&mut target_b, &mut app_b);
        ctx_b.input.pressed = false;
        ctx_b.input.released = true;
        ctx_b.input.down = false;
        let out_b = ctx_b.frame(&mut target_b, &mut app_b);
        ctx_b.input.released = false;
        assert!(
            out_b.request_close,
            "clicking titlebar X on the final window must request close"
        );
        assert_eq!(app_b.window.tabs.len(), 1);
        assert!(
            session_path_b.exists(),
            "RequestClose with open tabs must persist session.toml immediately"
        );
        let saved_b = SessionStore::at_path(session_path_b.clone())
            .load()
            .expect("snapshot saved by RequestClose");
        assert_eq!(saved_b.windows.len(), 1);
        assert_eq!(
            saved_b.windows[0].tabs[0].custom_title.as_deref(),
            Some("RequestClose Tab")
        );

        assert!(app_b.close_requested(Window::MAIN));
        drop(app_b);
        let persisted_b = SessionStore::at_path(session_path_b)
            .load()
            .expect("snapshot preserved after RequestClose + close_requested + Drop");
        assert_eq!(
            persisted_b.windows[0].tabs[0].custom_title.as_deref(),
            Some("RequestClose Tab")
        );
    }

    #[test]
    fn offscreen_session_last_tab_close_button_click_clears_and_next_launch_is_clean() {
        use crate::profile::ProfileStore;
        use crate::tabs::{SessionTarget, TabColor};

        let dir = ScopedTempDir::new("tab_x_close_clear");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path.clone());
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path.clone()),
        );
        app.window.initialized = true;
        seed_stale_session_snapshot(
            &session_path,
            &app.services.default_shell.id,
            "Stale Before CloseTab",
        );
        assert!(session_path.exists());

        let (b, _, _) = TrackingBackend::new();
        let tab_id = app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Closable".to_string(), GridSize::new(80, 24), b),
        );
        app.window
            .tabs
            .set_tab_title(tab_id, Some("Close Me".to_string()));
        app.window.tabs.set_tab_color(tab_id, Some(TabColor::Red));

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        let pill_rect = app
            .window
            .tab_strip_rects
            .iter()
            .find(|(id, _)| *id == tab_id)
            .map(|(_, r)| *r)
            .expect("tab pill rect");
        // Close canvas is the rightmost 18px child with 6px right padding.
        let close_pt = (
            pill_rect.x + pill_rect.w - 6.0 - 9.0,
            pill_rect.y + pill_rect.h * 0.5,
        );
        ctx.input.pointer = Some(close_pt);
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        let out = ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        assert!(
            out.request_close,
            "clicking the tab X on the final tab must request closing the emptied window"
        );
        assert!(
            app.window.tabs.is_empty(),
            "tab X click (CloseTab) must close the final tab"
        );
        assert!(
            !session_path.exists(),
            "explicit CloseTab on the final window must clear existing session.toml"
        );
        assert!(app.close_requested(Window::MAIN));
        assert!(!session_path.exists());
        drop(app);
        assert!(!session_path.exists());

        // Next launch cleanly opens one fresh default local shell, not the stale snapshot.
        let mut restored = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path),
            SessionStore::at_path(session_path),
            ProfileStore::load(profiles_path),
        );
        let mut restored_target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut restored_ctx = Context::new(Theme::dark());
        restored_ctx.frame(&mut restored_target, &mut restored);
        assert!(!restored.window.vertical_tabs);
        assert_eq!(restored.window.tabs.len(), 1);
        assert_eq!(restored.window.tabs.tabs()[0].custom_title, None);
        assert!(restored.window.tabs.groups().is_empty());
        assert!(matches!(
            &restored.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(shell) if shell.id == restored.services.default_shell.id
        ));
        restored.window.tabs.close_all();
    }

    #[test]
    fn offscreen_session_close_group_on_final_tabs_clears_and_next_launch_is_clean() {
        use crate::profile::ProfileStore;
        use crate::tabs::{SessionTarget, TabColor};

        let dir = ScopedTempDir::new("close_group_clear");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path.clone());
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path.clone()),
        );
        app.window.initialized = true;
        seed_stale_session_snapshot(
            &session_path,
            &app.services.default_shell.id,
            "Stale Before Close Group",
        );
        assert!(session_path.exists());

        let (b, _, _) = TrackingBackend::new();
        let last_tab = app.window.tabs.add_tab(
            app.services.default_shell(),
            TerminalState::new("Grouped Solo".to_string(), GridSize::new(80, 24), b),
        );
        app.window
            .tabs
            .set_tab_title(last_tab, Some("Grouped Last".to_string()));
        let group_id = app
            .window
            .tabs
            .create_group_with_tab(last_tab, "SoloOps", Some(TabColor::Purple))
            .expect("create group");

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        let header_rect = app
            .window
            .group_header_rects
            .iter()
            .find(|(id, _)| *id == group_id)
            .map(|(_, r)| *r)
            .expect("horizontal group header rect");
        let menu_anchor = (
            header_rect.x + header_rect.w * 0.5,
            header_rect.y + header_rect.h * 0.5,
        );

        // Right-click the group pill to open its context menu.
        ctx.input.pointer = Some(menu_anchor);
        ctx.input.secondary = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.secondary = false;
        ctx.frame(&mut target, &mut app);

        // "Close Group" is the last item in the group menu:
        // top padding 4 + 5 rows (28px each, including the Color submenu row,
        // Ungroup, and Close Group) + 2 separators (9px each) => center ~148px.
        let close_group_pt = (menu_anchor.0 + 30.0, menu_anchor.1 + 148.0);
        ctx.input.pointer = Some(close_group_pt);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        let out = ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        assert!(
            app.window.tabs.is_empty(),
            "Close Group on the final group must close the final tab(s); remaining tabs: {}",
            app.window.tabs.len()
        );
        assert!(out.request_close);
        assert!(
            !session_path.exists(),
            "Close Group closing the final window's last tab(s) must clear session.toml"
        );
        assert!(app.window.explicitly_closed_last_tab);
        assert!(app.close_requested(Window::MAIN));
        assert!(!session_path.exists());
        drop(app);
        assert!(!session_path.exists());

        let mut restored = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path),
            SessionStore::at_path(session_path),
            ProfileStore::load(profiles_path),
        );
        let mut restored_target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut restored_ctx = Context::new(Theme::dark());
        restored_ctx.frame(&mut restored_target, &mut restored);
        assert!(!restored.window.vertical_tabs);
        assert_eq!(restored.window.tabs.len(), 1);
        assert_eq!(restored.window.tabs.tabs()[0].custom_title, None);
        assert!(restored.window.tabs.groups().is_empty());
        assert!(matches!(
            &restored.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(shell) if shell.id == restored.services.default_shell.id
        ));
        restored.window.tabs.close_all();
    }

    #[test]
    fn offscreen_session_non_final_window_last_tab_close_keeps_other_window_tabs() {
        use crate::profile::ProfileStore;
        use crate::tabs::TabColor;

        let dir = ScopedTempDir::new("non_final_tab_close");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path.clone());
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path),
        );
        app.window.initialized = true;
        app.window.vertical_tabs = true;
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
        );
        app.window
            .tabs
            .set_tab_title(t1, Some("Win1 Tab".to_string()));
        app.window
            .tabs
            .create_group_with_tab(t1, "Win1 Group", Some(TabColor::Green));

        let win2_key = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, app.services.settings_store.settings());
        state2.initialized = true;
        let (b2, _, _) = TrackingBackend::new();
        let t2 = state2.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
        );
        state2.tabs.set_tab_title(t2, Some("Win2 Tab".to_string()));
        app.inactive_windows.insert(win2_key, state2);
        app.next_window_id = 3;

        // Seed a previously saved snapshot spanning both windows so we can tell
        // whether closing Window 2's last tab wrongly deletes/clears it.
        let seeded = app
            .capture_session_snapshot()
            .expect("two-window snapshot before close");
        app.services
            .session_store
            .save(&seeded)
            .expect("seed two-window session.toml");
        assert!(session_path.exists());

        // Frame Window 2 so it becomes active, then close its only tab via Ctrl+Shift+W.
        let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("win2 offscreen");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2_key, &[Window::MAIN, win2_key]);
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.active_window, win2_key);
        assert_eq!(app.window.tabs.len(), 1);
        ctx_win2.input.push_shortcut(Shortcut::command('w').shift());
        let out_win2 = ctx_win2.frame(&mut target_win2, &mut app);
        assert!(
            out_win2.request_close,
            "closing Window 2's last tab must request closing the emptied window"
        );
        assert!(app.window.tabs.is_empty());
        assert!(app.window.explicitly_closed_last_tab);
        assert!(
            session_path.exists(),
            "closing a non-final window's last tab must not clear the snapshot for remaining windows"
        );
        assert!(
            !app.inactive_windows[&Window::MAIN].explicitly_closed_last_tab,
            "Window 1 must remain a normal window whose tabs are preserved"
        );

        // CPUI close path for Window 2: closes the emptied window, promotes Window 1,
        // and saves a snapshot containing only Window 1 (with its group/layout).
        assert!(app.close_requested(win2_key));
        assert_eq!(app.active_window, Window::MAIN);
        assert_eq!(app.window.tabs.len(), 1);
        assert_eq!(
            app.window.tabs.tabs()[0].custom_title.as_deref(),
            Some("Win1 Tab")
        );
        let after_win2 = SessionStore::at_path(session_path.clone())
            .load()
            .expect("remaining Window 1 snapshot saved after Window 2 closes");
        assert_eq!(after_win2.windows.len(), 1);
        assert_eq!(after_win2.windows[0].tabs.len(), 1);
        assert_eq!(
            after_win2.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Tab")
        );
        assert_eq!(after_win2.windows[0].groups.len(), 1);
        assert_eq!(after_win2.windows[0].groups[0].name, "Win1 Group");

        // Window 1 later closes via titlebar X (RequestClose): its tabs must still be saved.
        let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("main offscreen");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN]);
        ctx_main.frame(&mut target_main, &mut app);
        let close_btn = app.window.titlebar_close_button_rect;
        assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
        let center = (
            close_btn.x + close_btn.w * 0.5,
            close_btn.y + close_btn.h * 0.5,
        );
        ctx_main.input.pointer = Some(center);
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pressed = false;
        ctx_main.input.released = true;
        ctx_main.input.down = false;
        let out_main = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(
            out_main.request_close,
            "clicking titlebar X on Window 1 must request close"
        );
        assert!(
            session_path.exists(),
            "RequestClose on Window 1 must keep its saved snapshot"
        );
        let after_request_close = SessionStore::at_path(session_path.clone())
            .load()
            .expect("snapshot after Window 1 RequestClose");
        assert_eq!(after_request_close.windows.len(), 1);
        assert_eq!(
            after_request_close.windows[0].tabs[0]
                .custom_title
                .as_deref(),
            Some("Win1 Tab")
        );
        assert!(app.close_requested(Window::MAIN));
        drop(app);

        let final_saved = SessionStore::at_path(session_path.clone())
            .load()
            .expect("Window 1 snapshot preserved after close_requested + Drop");
        assert_eq!(final_saved.windows.len(), 1);
        assert_eq!(final_saved.windows[0].tabs.len(), 1);
        assert_eq!(
            final_saved.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Tab")
        );
        assert_eq!(final_saved.windows[0].groups.len(), 1);
        assert_eq!(final_saved.windows[0].groups[0].name, "Win1 Group");
    }

    #[test]
    fn offscreen_session_window2_teardown_after_window1_request_close_preserves_snapshot() {
        use crate::profile::ProfileStore;

        let dir = ScopedTempDir::new("win2_teardown_order");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut settings_store = SettingsStore::load_from(settings_path);
        settings_store
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app = TermcApp::new_with_test_stores(
            settings_store,
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path),
        );
        app.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
        );
        app.window
            .tabs
            .set_tab_title(t1, Some("Win1 Saved Tab".to_string()));

        let win2_key = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, app.services.settings_store.settings());
        state2.initialized = true;
        let (b2, _, _) = TrackingBackend::new();
        let t2 = state2.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
        );
        state2
            .tabs
            .set_tab_title(t2, Some("Win2 Emptying".to_string()));
        app.inactive_windows.insert(win2_key, state2);
        app.next_window_id = 3;

        // Frame Window 2 to activate it, then explicitly close its only tab.
        let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("win2 offscreen");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2_key, &[Window::MAIN, win2_key]);
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.active_window, win2_key);

        ctx_win2.input.push_shortcut(Shortcut::command('w').shift());
        let out_win2 = ctx_win2.frame(&mut target_win2, &mut app);
        assert!(out_win2.request_close);
        assert!(app.window.tabs.is_empty());
        assert!(app.window.explicitly_closed_last_tab);
        assert!(
            !app.window.explicitly_closed_final_window,
            "Window 2 was not the final live window when it emptied"
        );

        // Before Window 2's teardown runs, Window 1 closes via RequestClose (frame
        // on MAIN then click titlebar X), saving Window 1's snapshot.
        let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("main offscreen");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2_key]);
        ctx_main.frame(&mut target_main, &mut app);
        assert_eq!(app.active_window, Window::MAIN);
        let close_btn = app.window.titlebar_close_button_rect;
        assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
        let center = (
            close_btn.x + close_btn.w * 0.5,
            close_btn.y + close_btn.h * 0.5,
        );
        ctx_main.input.pointer = Some(center);
        ctx_main.input.pressed = true;
        ctx_main.input.down = true;
        ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.pressed = false;
        ctx_main.input.released = true;
        ctx_main.input.down = false;
        let out_main = ctx_main.frame(&mut target_main, &mut app);
        ctx_main.input.released = false;
        assert!(
            out_main.request_close,
            "RequestClose on Window 1 must request close"
        );
        assert!(
            session_path.exists(),
            "RequestClose on Window 1 must save its snapshot"
        );
        let after_main_close = SessionStore::at_path(session_path.clone())
            .load()
            .expect("Window 1 snapshot exists after RequestClose");
        assert_eq!(
            after_main_close.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Saved Tab")
        );

        // Now Window 2's close_window_state runs (CPUI close_requested for the
        // previously emptied non-active window). It must NOT wipe Window 1's snapshot.
        assert!(app.close_requested(win2_key));
        let after_win2_teardown = SessionStore::at_path(session_path.clone())
            .load()
            .expect("Window 1 snapshot must survive Window 2 teardown");
        assert_eq!(after_win2_teardown.windows.len(), 1);
        assert_eq!(
            after_win2_teardown.windows[0].tabs[0]
                .custom_title
                .as_deref(),
            Some("Win1 Saved Tab")
        );
        drop(app);
        assert!(
            session_path.exists(),
            "session.toml must remain after Window 2 teardown + Drop"
        );
        let final_saved = SessionStore::at_path(session_path)
            .load()
            .expect("session.toml remains readable");
        assert_eq!(
            final_saved.windows[0].tabs[0].custom_title.as_deref(),
            Some("Win1 Saved Tab")
        );
    }

    #[test]
    fn offscreen_session_explicit_flag_cleared_when_tab_spawned_or_merged_before_close() {
        use crate::profile::ProfileStore;

        // Part A: spawning a new tab (Ctrl+Shift+T) after an explicit-empty
        // state clears the flag so the window is saved instead of cleared.
        let dir_a = ScopedTempDir::new("flag_clear_spawn");
        let settings_path_a = dir_a.path.join("settings.toml");
        let session_path_a = dir_a.path.join("session.toml");
        let profiles_path_a = dir_a.path.join("profiles.toml");

        let mut settings_a = SettingsStore::load_from(settings_path_a);
        settings_a
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_a = TermcApp::new_with_test_stores(
            settings_a,
            SessionStore::at_path(session_path_a.clone()),
            ProfileStore::load(profiles_path_a),
        );
        app_a.window.initialized = true;
        app_a.window.explicitly_closed_last_tab = true;
        app_a.window.explicitly_closed_final_window = true;
        // A flagged empty window requests close on every frame and does not
        // accept UI interaction; the flag is cleared by spawning a tab.
        let mut target_a = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx_a = Context::new(Theme::dark());
        let frame_out = ctx_a.frame(&mut target_a, &mut app_a);
        assert!(frame_out.request_close);
        let shell_a = app_a.services.default_shell();
        assert!(app_a.spawn_tab(&shell_a, cpui::Waker::new(|| {})).is_some());
        assert_eq!(app_a.window.tabs.len(), 1);
        assert!(
            !app_a.window.explicitly_closed_last_tab,
            "spawning a tab must clear explicitly_closed_last_tab"
        );
        assert!(!app_a.window.explicitly_closed_final_window);
        ctx_a.frame(&mut target_a, &mut app_a);
        ctx_a.input.push_shortcut(Shortcut::command('t').shift());
        ctx_a.frame(&mut target_a, &mut app_a);
        assert_eq!(app_a.window.tabs.len(), 2);
        // The re-spawned window now closes as a normal window and saves its tabs.

        assert!(app_a.close_requested(Window::MAIN));
        let saved_a = SessionStore::at_path(session_path_a)
            .load()
            .expect("window with spawned tab must be saved, not cleared");
        assert_eq!(saved_a.windows.len(), 1);
        assert_eq!(saved_a.windows[0].tabs.len(), 2);
        drop(app_a);

        // Spawning via spawn_tab directly into a flagged window clears the flag
        // even without going through the UI path.
        let mut app_c = TermcApp::new_with_test_stores(
            SettingsStore::load_from(dir_a.path.join("settings_c.toml")),
            SessionStore::at_path(dir_a.path.join("session_c.toml")),
            ProfileStore::load(dir_a.path.join("profiles_c.toml")),
        );
        app_c.window.initialized = true;
        app_c.window.explicitly_closed_last_tab = true;
        app_c.window.explicitly_closed_final_window = true;
        let shell = app_c.services.default_shell();
        let waker = cpui::Waker::new(|| {});
        assert!(app_c.spawn_tab(&shell, waker).is_some());
        assert!(
            !app_c.window.explicitly_closed_last_tab,
            "spawn_tab must clear explicitly_closed_last_tab"
        );
        assert!(!app_c.window.explicitly_closed_final_window);
        drop(app_c);

        // Part B: merging a tab into a target window clears that window's stale
        // explicit-close flag; when it later closes, its snapshot is saved.
        // Cross-window merge shares `merge_tab_into_window_core` with the drag
        // handler, so drive the core directly (no Ui needed).
        let dir_b = ScopedTempDir::new("flag_clear_merge");
        let settings_path_b = dir_b.path.join("settings.toml");
        let session_path_b = dir_b.path.join("session.toml");
        let profiles_path_b = dir_b.path.join("profiles.toml");

        let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
        settings_b
            .update(|s| s.restore_previous_session = true)
            .expect("enable restore");

        let mut app_b = TermcApp::new_with_test_stores(
            settings_b,
            SessionStore::at_path(session_path_b.clone()),
            ProfileStore::load(profiles_path_b),
        );
        app_b.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        let t1 = app_b.window.tabs.add_tab(
            app_b.services.default_shell.clone(),
            TerminalState::new("Source".to_string(), GridSize::new(80, 24), b1),
        );
        app_b
            .window
            .tabs
            .set_tab_title(t1, Some("Merged Tab".to_string()));

        let win2_key = Window::named(("termc-window", 2u64));
        let (b2c, _, _) = TrackingBackend::new();
        let mut state2 = WindowState::new(2, app_b.services.settings_store.settings());
        state2.initialized = true;
        let host_tab = state2.tabs.add_tab(
            app_b.services.default_shell.clone(),
            TerminalState::new("Win2 Host".to_string(), GridSize::new(80, 24), b2c),
        );
        state2
            .tabs
            .set_tab_title(host_tab, Some("Win2 Host".to_string()));
        // Stale explicit-close flag on the target window before the merge.
        state2.explicitly_closed_last_tab = true;
        state2.explicitly_closed_final_window = true;
        app_b.inactive_windows.insert(win2_key, state2);
        app_b.next_window_id = 3;

        let outcome = app_b
            .merge_tab_into_window_core(t1, win2_key, 1, None)
            .expect("merge into Window 2");
        assert!(outcome.source_empty, "MAIN had only the merged tab");

        let merged_win2 = app_b
            .inactive_windows
            .get(&win2_key)
            .expect("win2 still tracked after merge");
        assert_eq!(merged_win2.tabs.len(), 2);
        assert!(
            !merged_win2.explicitly_closed_last_tab,
            "merging into a window must clear explicitly_closed_last_tab"
        );
        assert!(
            !merged_win2.explicitly_closed_final_window,
            "merging into a window must clear explicitly_closed_final_window"
        );

        // Close MAIN (empty after the transfer) and then Win2: the non-flagged
        // Win2 close must save the merged tabs rather than clear the snapshot.
        assert!(app_b.close_requested(Window::MAIN));
        assert!(app_b.close_requested(win2_key));
        let saved_b = SessionStore::at_path(session_path_b)
            .load()
            .expect("window with merged tab must be saved, not cleared");
        assert_eq!(saved_b.windows.len(), 1);
        assert_eq!(saved_b.windows[0].tabs.len(), 2);
        drop(app_b);
    }

    #[test]
    fn offscreen_settings_default_shell_id_drives_startup_ctrl_shift_t_and_plus_button() {
        use crate::profile::ProfileStore;
        use crate::tabs::SessionTarget;

        let make_shell = |id: &str, name: &str| ShellProfile {
            id: id.to_string(),
            name: name.to_string(),
            program: id.to_string(),
            args: Vec::new(),
            cwd: None,
        };
        let shell_alpha = make_shell("shell-alpha", "Alpha Shell");
        let shell_beta = make_shell("shell-beta", "Beta Shell");
        let synthetic_shells = vec![shell_alpha.clone(), shell_beta.clone()];

        // Unit checks on resolve_default_shell: None / found / missing fallback.
        assert_eq!(
            resolve_default_shell(&synthetic_shells, None).id,
            "shell-alpha"
        );
        assert_eq!(
            resolve_default_shell(&synthetic_shells, Some("shell-beta")).id,
            "shell-beta"
        );
        assert_eq!(
            resolve_default_shell(&synthetic_shells, Some("nonexistent")).id,
            "shell-alpha"
        );

        let dir = ScopedTempDir::new("default_shell");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut app = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path.clone()),
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path.clone()),
        );
        app.services.available_shells = synthetic_shells.clone();
        app.services.sync_default_shell();

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // Frame 1 (default_shell_id == None): startup tab launches available_shells[0] ("shell-alpha").
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 1);
        assert!(matches!(
            &app.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == "shell-alpha"
        ));

        // Update default_shell_id in Settings -> persists settings.toml & updates AppServices::default_shell().
        app.update_settings(|s| s.default_shell_id = Some("shell-beta".to_string()));
        assert_eq!(app.services.default_shell().id, "shell-beta");
        assert_eq!(app.services.default_shell.id, "shell-beta");
        let persisted = SettingsStore::load_from(settings_path.clone());
        assert_eq!(
            persisted.settings().default_shell_id.as_deref(),
            Some("shell-beta")
        );

        // Ctrl+Shift+T must spawn "shell-beta".
        ctx.input.push_shortcut(Shortcut::command('t').shift());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 2);
        assert!(matches!(
            &app.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == "shell-beta"
        ));

        // Clicking titlebar "+" New Tab button must also spawn "shell-beta".
        let plus_rect = app
            .window
            .titlebar_new_tab_button_rect
            .expect("titlebar + button rect");
        click_rect(&mut ctx, &mut target, &mut app, plus_rect);
        assert_eq!(app.window.tabs.len(), 3);
        assert!(matches!(
            &app.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == "shell-beta"
        ));

        // Unknown default_shell_id falls back to available_shells[0] ("shell-alpha").
        app.update_settings(|s| s.default_shell_id = Some("removed-shell".to_string()));
        assert_eq!(app.services.default_shell().id, "shell-alpha");
        ctx.input.push_shortcut(Shortcut::command('t').shift());
        ctx.frame(&mut target, &mut app);
        assert!(matches!(
            &app.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == "shell-alpha"
        ));

        // Restore "shell-beta" in settings.toml and verify a brand-new TermcApp's initial startup tab picks it.
        app.update_settings(|s| s.default_shell_id = Some("shell-beta".to_string()));
        app.window.tabs.close_all();

        let mut fresh = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path),
            SessionStore::at_path(session_path),
            ProfileStore::load(profiles_path),
        );
        fresh.services.available_shells = synthetic_shells;
        fresh.services.sync_default_shell();
        ctx.frame(&mut target, &mut fresh);
        assert_eq!(fresh.window.tabs.len(), 1);
        assert!(matches!(
            &fresh.window.tabs.active_pane().unwrap().target,
            SessionTarget::Local(s) if s.id == "shell-beta"
        ));
        fresh.window.tabs.close_all();
    }

    #[test]
    fn offscreen_settings_syncs_font_size_cursor_blink_and_scrollback_across_all_open_windows() {
        use crate::ui::settings::SettingsCategory;

        let mut app = TermcApp::new();
        app.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell(),
            TerminalState::new("Win1".to_string(), GridSize::new(80, 24), b1),
        );

        // Create a second open window in inactive_windows with its own live terminal pane.
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2, app.services.settings_store.settings());
        state2.initialized = true;
        let (b2, _, _) = TrackingBackend::new();
        state2.tabs.add_tab(
            app.services.default_shell(),
            TerminalState::new("Win2".to_string(), GridSize::new(80, 24), b2),
        );
        app.inactive_windows.insert(win2, state2);
        app.next_window_id = 3;

        let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen main");
        let mut ctx_main = Context::new(Theme::dark());
        ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2]);
        ctx_main.frame(&mut target_main, &mut app);

        // Open Settings -> Terminal in Window::MAIN.
        ctx_main.input.push_shortcut(Shortcut::command(','));
        ctx_main.frame(&mut target_main, &mut app);
        let term_cat = app
            .window
            .overlays
            .settings
            .category_rects
            .iter()
            .find(|(c, _)| *c == SettingsCategory::Terminal)
            .map(|(_, r)| *r)
            .expect("Terminal category rect");
        click_rect(&mut ctx_main, &mut target_main, &mut app, term_cat);

        // 1. Increase font size in Settings -> updates BOTH active window AND inactive win2 immediately.
        let rev_before_font = app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .revision();
        let plus_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .font_plus_btn
            .expect("font plus btn");
        click_rect(&mut ctx_main, &mut target_main, &mut app, plus_btn);
        assert_eq!(app.window.font_size, 15.0);
        assert_eq!(app.inactive_windows[&win2].font_size, 15.0);
        let rev_after_font = app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .revision();
        assert!(
            rev_after_font > rev_before_font,
            "inactive window terminal revision must bump on font_size change"
        );

        // 2. Reset font size -> resets BOTH active window AND inactive win2 immediately.
        let reset_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .font_reset_btn
            .expect("font reset btn");
        click_rect(&mut ctx_main, &mut target_main, &mut app, reset_btn);
        assert_eq!(app.window.font_size, 14.0);
        assert_eq!(app.inactive_windows[&win2].font_size, 14.0);
        let rev_after_reset = app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .revision();
        assert!(rev_after_reset > rev_after_font);

        // 3. Toggle cursor_blink OFF -> updates BOTH active window AND inactive win2 immediately.
        let blink_sw = app
            .window
            .overlays
            .settings
            .content_rects
            .cursor_blink_switch
            .expect("cursor blink switch");
        click_rect(&mut ctx_main, &mut target_main, &mut app, blink_sw);
        assert!(!app.window.cursor_blink);
        assert!(!app.inactive_windows[&win2].cursor_blink);
        let rev_after_blink = app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .revision();
        assert!(
            rev_after_blink > rev_after_reset,
            "inactive window terminal revision must bump on cursor_blink change"
        );

        // 4. Update scrollback lines to 50,000 -> updates live panes in BOTH active AND inactive windows.
        let scroll_50k = app
            .window
            .overlays
            .settings
            .content_rects
            .scrollback_presets
            .iter()
            .find(|(n, _)| *n == 50_000)
            .map(|(_, r)| *r)
            .expect("50,000 scrollback preset");
        click_rect(&mut ctx_main, &mut target_main, &mut app, scroll_50k);
        assert_eq!(
            app.window
                .tabs
                .active_pane()
                .unwrap()
                .terminal
                .scrollback_lines(),
            50_000
        );
        assert_eq!(
            app.inactive_windows[&win2]
                .tabs
                .active_pane()
                .unwrap()
                .terminal
                .scrollback_lines(),
            50_000
        );
        let rev_after_scrollback = app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .revision();
        assert!(rev_after_scrollback > rev_after_blink);

        // Render a frame on win2 to verify it renders cleanly with synced settings.
        let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen win2");
        let mut ctx_win2 = Context::new(Theme::dark());
        ctx_win2.set_windows(win2, &[Window::MAIN, win2]);
        ctx_win2.frame(&mut target_win2, &mut app);
        assert_eq!(app.active_window, win2);
        assert_eq!(app.window.font_size, 14.0);
        assert!(!app.window.cursor_blink);

        app.close_all_windows();
    }

    #[test]
    fn offscreen_cross_window_drag_into_single_tab_group_horizontal_and_vertical_expanded_collapsed_and_before()
     {
        use crate::session::SessionEvent;
        use crate::tabs::TabColor;
        use crate::ui::ChromeColors;
        use crate::ui::titlebar::CrossWindowDropTarget;
        use std::sync::atomic::Ordering;

        let count_near =
            |snap: &cpui::Snapshot, rect: Rect, color: cpui::Color, tol: i32| -> usize {
                let tr = (color.r * 255.0).round() as i32;
                let tg = (color.g * 255.0).round() as i32;
                let tb = (color.b * 255.0).round() as i32;
                let x0 = rect.x.floor().max(0.0) as u32;
                let y0 = rect.y.floor().max(0.0) as u32;
                let x1 = (rect.x + rect.w).ceil().min(snap.width as f32) as u32;
                let y1 = (rect.y + rect.h).ceil().min(snap.height as f32) as u32;
                let mut count = 0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let px = snap.pixels[(y * snap.width + x) as usize];
                        let r = ((px >> 16) & 0xff) as i32;
                        let g = ((px >> 8) & 0xff) as i32;
                        let b = (px & 0xff) as i32;
                        if (r - tr).abs() <= tol && (g - tg).abs() <= tol && (b - tb).abs() <= tol {
                            count += 1;
                        }
                    }
                }
                count
            };

        let shell = ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        };

        // Helper to build a fresh 2-window app:
        // Window A (MAIN at (0,0), 800x600) has 2 tabs (`Src0`, `Src1` with SSH+SFTP).
        // Window B (win2 at (900,0), 800x600) has 1-tab group `Solo` (Green) optionally collapsed,
        // plus an optional leading ungrouped tab `Lead` so "before group pill" has clear room.
        let make_two_windows =
            |win2_vertical: bool, win2_collapsed: bool, with_leading_tab: bool| {
                let mut app = TermcApp::new();
                app.window.initialized = true;

                let (b0, c0, _) = TrackingBackend::new();
                let t0 = app.window.tabs.add_tab(
                    shell.clone(),
                    TerminalState::new("Src0".to_string(), GridSize::new(80, 24), b0),
                );
                app.window.tabs.set_tab_title(t0, Some("Src0".to_string()));

                let (b1, c1, in1) = TrackingBackend::new();
                let ssh_prof = SshProfile {
                    id: "drag-ssh".to_string(),
                    name: "drag-ssh".to_string(),
                    group: None,
                    host: "10.0.2.9".to_string(),
                    port: 22,
                    username: "ops".to_string(),
                    auth: SshAuthMethod::Password,
                    keepalive_secs: 30,
                };
                let t1 = app.window.tabs.add_ssh_tab(
                    ssh_prof,
                    TerminalState::new("SrcSSH".to_string(), GridSize::new(80, 24), b1),
                );
                app.window
                    .tabs
                    .set_tab_title(t1, Some("SrcSSH".to_string()));
                let p1 = app.window.tabs.active_pane().unwrap().id;
                app.window.sftp_states.insert(
                    p1,
                    PaneSftpState {
                        current_dir: "/var/log".to_string(),
                        ..Default::default()
                    },
                );
                assert!(app.window.tabs.set_tab_sftp_open(t1, true));

                let win2 = Window::named(("termc-window", 2u64));
                let mut state2 = WindowState::new(2, &AppSettings::default());
                state2.initialized = true;
                state2.vertical_tabs = win2_vertical;
                state2.vertical_rail_collapsed = false;
                if with_leading_tab {
                    let (bl, _, _) = TrackingBackend::new();
                    let tl = state2.tabs.add_tab(
                        shell.clone(),
                        TerminalState::new("Lead".to_string(), GridSize::new(80, 24), bl),
                    );
                    state2.tabs.set_tab_title(tl, Some("Lead".to_string()));
                }
                let (bs, _, _) = TrackingBackend::new();
                let ts = state2.tabs.add_tab(
                    shell.clone(),
                    TerminalState::new("SoloTab".to_string(), GridSize::new(80, 24), bs),
                );
                state2.tabs.set_tab_title(ts, Some("SoloTab".to_string()));
                let gid = state2
                    .tabs
                    .create_group_with_tab(ts, "Solo", Some(TabColor::Green))
                    .expect("1-tab group");
                if win2_collapsed {
                    assert!(state2.tabs.set_group_collapsed(gid, true));
                }
                // Also add a trailing ungrouped tab when collapsed so win2 has a visible tab too.
                if win2_collapsed {
                    let (bu, _, _) = TrackingBackend::new();
                    let tu = state2.tabs.add_tab(
                        shell.clone(),
                        TerminalState::new("Trail".to_string(), GridSize::new(80, 24), bu),
                    );
                    state2.tabs.set_tab_title(tu, Some("Trail".to_string()));
                }
                app.inactive_windows.insert(win2, state2);
                app.next_window_id = 3;

                let mut target_a = Offscreen::new(800.0, 600.0, 1.0).expect("target A");
                let mut ctx_a = Context::new(Theme::dark());
                ctx_a.set_windows(Window::MAIN, &[Window::MAIN, win2]);
                ctx_a.set_window_position(Some((0.0, 0.0)));

                let mut target_b = Offscreen::new(800.0, 600.0, 1.0).expect("target B");
                let mut ctx_b = Context::new(Theme::dark());
                ctx_b.set_windows(win2, &[Window::MAIN, win2]);
                ctx_b.set_window_position(Some((900.0, 0.0)));

                // Layout both windows so bounds, tab_strip_rects, and group_header_rects are ready.
                ctx_a.frame(&mut target_a, &mut app);
                ctx_b.frame(&mut target_b, &mut app);

                (
                    app, win2, gid, c0, c1, in1, ctx_a, target_a, ctx_b, target_b,
                )
            };

        let green = cpui::Color::hex(TabColor::Green.hex());
        let pill_highlight_ring = green.mix(ChromeColors::TEXT_PRIMARY, 0.55);
        let vertical_highlight_ring = green.mix(ChromeColors::TEXT_PRIMARY, 0.45);

        // =====================================================================
        // Case 1: Horizontal Window B — drag onto 1-tab EXPANDED group pill -> joins group!
        // =====================================================================
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                c1,
                in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(false, false, false);
            let pill_rect = app.window.group_header_rects[0].1;
            let solo_rect = app.window.tab_strip_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1; // SrcSSH
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            // Hover directly over Window B's horizontal 1-tab group pill.
            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((
                900.0 + pill_rect.x + pill_rect.w * 0.5,
                pill_rect.y + pill_rect.h * 0.5,
            ));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 0,
                        target_group: Some(gid),
                    },
                })
            );

            // Render Window B and verify live group pill highlight + green insertion bar on SoloTab's left edge.
            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            assert!(
                count_near(snap_b, pill_rect, pill_highlight_ring, 26) >= 16,
                "horizontal 1-tab group pill must paint highlight ring on cross-window hover"
            );
            let left_bar = Rect::new(solo_rect.x, solo_rect.y + 2.0, 3.0, solo_rect.h - 4.0);
            assert!(
                count_near(snap_b, left_bar, green, 26) >= 16,
                "horizontal cross-window insertion bar must paint in target group's green color"
            );

            // Release in Window A -> joins Solo group right before SoloTab, preserving live SSH + SFTP.
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;
            assert_eq!(c1.load(Ordering::SeqCst), 0);

            in1.lock()
                .unwrap()
                .push_back(SessionEvent::Output(b"joined-1tab-group\r\n".to_vec()));
            ctx_b.frame(&mut target_b, &mut app);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["SrcSSH", "SoloTab"]);
            assert_eq!(app.window.tabs.active_index(), 0);
            assert_eq!(app.window.tabs.tabs()[0].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[1].group_id, Some(gid));
            assert_eq!(app.window.tabs.group_tab_count(gid), 2);
            assert!(app.window.tabs.active_tab_sftp_open());
            let pid = app.window.tabs.active_pane().unwrap().id;
            assert_eq!(
                app.window
                    .sftp_states
                    .get(&pid)
                    .map(|s| s.current_dir.as_str()),
                Some("/var/log")
            );
            app.close_all_windows();
        }

        // =====================================================================
        // Case 2: Horizontal Window B — drag onto 1-tab group's SOLE MEMBER tab trailing half -> joins group!
        // =====================================================================
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(false, false, false);
            let pill_rect = app.window.group_header_rects[0].1;
            let solo_rect = app.window.tab_strip_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            // Hover trailing half of SoloTab (within the 1-tab group's span).
            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((
                900.0 + solo_rect.x + solo_rect.w * 0.78,
                solo_rect.y + solo_rect.h * 0.5,
            ));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 1,
                        target_group: Some(gid),
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            assert!(
                count_near(snap_b, pill_rect, pill_highlight_ring, 26) >= 16,
                "hovering sole member tab must highlight 1-tab group pill"
            );
            let right_bar = Rect::new(
                solo_rect.right() - 3.0,
                solo_rect.y + 2.0,
                3.0,
                solo_rect.h - 4.0,
            );
            assert!(
                count_near(snap_b, right_bar, green, 26) >= 16,
                "hovering trailing half of sole member tab must paint green insertion bar on right edge"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;
            assert_eq!(c1.load(Ordering::SeqCst), 0);

            ctx_b.frame(&mut target_b, &mut app);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["SoloTab", "SrcSSH"]);
            assert_eq!(app.window.tabs.active_index(), 1);
            assert_eq!(app.window.tabs.tabs()[0].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[1].group_id, Some(gid));
            app.close_all_windows();
        }

        // =====================================================================
        // Case 3: Horizontal Window B — drag onto COLLAPSED 1-tab group pill -> joins & expands!
        // =====================================================================
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                _c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(false, true, false);
            let pill_rect = app.window.group_header_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((
                900.0 + pill_rect.x + pill_rect.w * 0.5,
                pill_rect.y + pill_rect.h * 0.5,
            ));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 0,
                        target_group: Some(gid),
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            assert!(
                count_near(snap_b, pill_rect, pill_highlight_ring, 26) >= 16,
                "collapsed horizontal 1-tab group pill must highlight on cross-window hover"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;

            ctx_b.frame(&mut target_b, &mut app);
            assert!(!app.window.tabs.group(gid).unwrap().collapsed);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["SrcSSH", "SoloTab", "Trail"]);
            assert_eq!(app.window.tabs.tabs()[0].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[1].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[2].group_id, None);
            app.close_all_windows();
        }

        // =====================================================================
        // Case 4: Horizontal Window B — drag clearly BEFORE 1-tab group pill -> stays ungrouped!
        // =====================================================================
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                _c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(false, false, true);
            let lead_rect = app.window.tab_strip_rects[0].1;
            let pill_rect = app.window.group_header_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            // Hover trailing half of Lead (strictly left of pill_rect.x) -> slot 1, ungrouped!
            let before_pill_x = (lead_rect.x + lead_rect.w * 0.8).min(pill_rect.x - 4.0);
            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((900.0 + before_pill_x, pill_rect.y + pill_rect.h * 0.5));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 1,
                        target_group: None,
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            let before_bar = Rect::new(pill_rect.x, pill_rect.y + 2.0, 3.0, pill_rect.h - 4.0);
            assert!(
                count_near(snap_b, before_bar, ChromeColors::TAB_ACCENT, 26) >= 12,
                "hovering clearly before group pill must paint neutral TAB_ACCENT bar before pill"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;

            ctx_b.frame(&mut target_b, &mut app);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["Lead", "SrcSSH", "SoloTab"]);
            assert_eq!(app.window.tabs.tabs()[1].group_id, None);
            assert_eq!(app.window.tabs.tabs()[2].group_id, Some(gid));
            assert_eq!(app.window.tabs.group_tab_count(gid), 1);
            app.close_all_windows();
        }

        // =====================================================================
        // Case 5: Vertical Window B — drag onto 1-tab group header, sole member bottom half,
        //         collapsed group header, and above group header!
        // =====================================================================
        // 5a: Vertical expanded group header + sole member trailing half.
        for on_header in [true, false] {
            let (
                mut app,
                win2,
                gid,
                _c0,
                _c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(true, false, false);
            let header_rect = app.window.group_header_rects[0].1;
            let solo_rect = app.window.tab_strip_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            let (hover_y, expected_slot) = if on_header {
                (header_rect.y + header_rect.h * 0.5, 0usize)
            } else {
                (solo_rect.y + solo_rect.h * 0.8, 1usize)
            };
            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((900.0 + 80.0, hover_y));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: expected_slot,
                        target_group: Some(gid),
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            assert!(
                count_near(snap_b, header_rect, vertical_highlight_ring, 26) >= 24,
                "vertical 1-tab group header must paint highlight ring on cross-window hover"
            );
            let bar_rect = if on_header {
                Rect::new(solo_rect.x + 4.0, solo_rect.y, solo_rect.w - 8.0, 3.0)
            } else {
                Rect::new(
                    solo_rect.x + 4.0,
                    solo_rect.bottom() - 3.0,
                    solo_rect.w - 8.0,
                    3.0,
                )
            };
            assert!(
                count_near(snap_b, bar_rect, green, 26) >= 40,
                "vertical cross-window insertion bar must paint in target group's green color"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;

            ctx_b.frame(&mut target_b, &mut app);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            if on_header {
                assert_eq!(titles, vec!["SrcSSH", "SoloTab"]);
            } else {
                assert_eq!(titles, vec!["SoloTab", "SrcSSH"]);
            }
            assert_eq!(app.window.tabs.tabs()[0].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[1].group_id, Some(gid));
            app.close_all_windows();
        }

        // 5b: Vertical collapsed 1-tab group header -> joins & expands!
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                _c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(true, true, false);
            let header_rect = app.window.group_header_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((900.0 + 80.0, header_rect.y + header_rect.h * 0.5));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 0,
                        target_group: Some(gid),
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            assert!(
                count_near(snap_b, header_rect, vertical_highlight_ring, 26) >= 24,
                "collapsed vertical 1-tab group header must highlight on cross-window hover"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;

            ctx_b.frame(&mut target_b, &mut app);
            assert!(!app.window.tabs.group(gid).unwrap().collapsed);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["SrcSSH", "SoloTab", "Trail"]);
            assert_eq!(app.window.tabs.tabs()[0].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[1].group_id, Some(gid));
            assert_eq!(app.window.tabs.tabs()[2].group_id, None);
            app.close_all_windows();
        }

        // 5c: Vertical Window B — drag clearly ABOVE 1-tab group header -> stays ungrouped!
        {
            let (
                mut app,
                win2,
                gid,
                _c0,
                _c1,
                _in1,
                mut ctx_a,
                mut target_a,
                mut ctx_b,
                mut target_b,
            ) = make_two_windows(true, false, true);
            let lead_rect = app.window.tab_strip_rects[0].1;
            let header_rect = app.window.group_header_rects[0].1;

            ctx_a.frame(&mut target_a, &mut app);
            let drag_tab_rect = app.window.tab_strip_rects[1].1;
            ctx_a.input.pointer = Some((drag_tab_rect.x + 40.0, drag_tab_rect.y + 14.0));
            ctx_a.input.pressed = true;
            ctx_a.input.down = true;
            ctx_a.frame(&mut target_a, &mut app);

            let above_header_y = (lead_rect.y + lead_rect.h * 0.8).min(header_rect.y - 4.0);
            ctx_a.input.pressed = false;
            ctx_a.input.pointer = Some((900.0 + 80.0, above_header_y));
            ctx_a.frame(&mut target_a, &mut app);
            assert_eq!(
                app.cross_window_hover,
                Some(CrossWindowHover {
                    source_window: Window::MAIN,
                    target: CrossWindowDropTarget {
                        target_window: win2,
                        insert_slot: 1,
                        target_group: None,
                    },
                })
            );

            ctx_b.frame(&mut target_b, &mut app);
            let snap_b = target_b.snapshot();
            let before_bar =
                Rect::new(header_rect.x + 4.0, header_rect.y, header_rect.w - 8.0, 3.0);
            assert!(
                count_near(snap_b, before_bar, ChromeColors::TAB_ACCENT, 26) >= 40,
                "hovering above vertical group header must paint neutral TAB_ACCENT bar before header"
            );

            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.down = false;
            ctx_a.input.released = true;
            ctx_a.frame(&mut target_a, &mut app);
            ctx_a.input.released = false;

            ctx_b.frame(&mut target_b, &mut app);
            let titles: Vec<String> = app
                .window
                .tabs
                .tabs()
                .iter()
                .map(|t| app.window.tabs.tab_title(t))
                .collect();
            assert_eq!(titles, vec!["Lead", "SrcSSH", "SoloTab"]);
            assert_eq!(app.window.tabs.tabs()[1].group_id, None);
            assert_eq!(app.window.tabs.tabs()[2].group_id, Some(gid));
            assert_eq!(app.window.tabs.group_tab_count(gid), 1);
            app.close_all_windows();
        }
    }

    #[test]
    fn offscreen_settings_language_toggle_switches_locale_live_persists_and_reloads() {
        use crate::i18n::{LanguagePreference, ResolvedLocale, apply_locale, current_locale, t};
        use crate::profile::ProfileStore;
        use crate::ui::settings::SettingsCategory;

        struct LocaleGuard;
        impl Drop for LocaleGuard {
            fn drop(&mut self) {
                let _ = apply_locale(LanguagePreference::Auto);
            }
        }
        let _reset = LocaleGuard;

        let dir = ScopedTempDir::new("language_toggle");
        let settings_path = dir.path.join("settings.toml");
        let session_path = dir.path.join("session.toml");
        let profiles_path = dir.path.join("profiles.toml");

        let mut app = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path.clone()),
            SessionStore::at_path(session_path.clone()),
            ProfileStore::load(profiles_path.clone()),
        );
        app.window.initialized = true;
        let (b1, _, _) = TrackingBackend::new();
        app.window.tabs.add_tab(
            app.services.default_shell.clone(),
            TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
        );

        let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Open Settings -> Appearance via Ctrl+,.
        ctx.input.push_shortcut(Shortcut::command(','));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Appearance
        );

        // Initial state: Auto -> English.
        assert_eq!(
            app.services.settings_store.settings().language,
            LanguagePreference::Auto
        );
        assert_eq!(current_locale(), ResolvedLocale::En);
        assert_eq!(SettingsCategory::Appearance.label(), "Appearance");
        assert_eq!(ctx.locale(), cpui::Locale::en());
        let en_pixels = target.snapshot().pixels.clone();

        let auto_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .language_auto_btn
            .expect("Auto language button rect");
        let en_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .language_en_btn
            .expect("English language button rect");
        let zh_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .language_zh_cn_btn
            .expect("Simplified Chinese language button rect");
        assert!(auto_btn.right() <= en_btn.x + 1.0);
        assert!(en_btn.right() <= zh_btn.x + 1.0);

        // Click 简体中文 -> switches locale live, updates CPUI locale, redraws, and persists.
        click_rect(&mut ctx, &mut target, &mut app, zh_btn);
        assert_eq!(
            app.services.settings_store.settings().language,
            LanguagePreference::ZhCn
        );
        assert_eq!(current_locale(), ResolvedLocale::ZhCn);
        assert_eq!(SettingsCategory::Appearance.label(), "外观");
        assert_eq!(t!("settings.appearance.tab_bar_mode"), "标签栏模式");
        assert_eq!(ctx.locale(), cpui::Locale::zh_cn());
        let zh_pixels = target.snapshot().pixels.clone();
        assert_ne!(
            en_pixels, zh_pixels,
            "switching English -> 简体中文 must visibly change rendered Settings pixels"
        );
        let saved_zh = std::fs::read_to_string(&settings_path).expect("read settings.toml");
        assert!(
            saved_zh.contains(r#"language = "zh-CN""#),
            "expected language = \"zh-CN\" in settings.toml:\n{saved_zh}"
        );

        // Fresh TermcApp loaded from settings.toml applies ZhCn on startup.
        let mut reloaded = TermcApp::new_with_test_stores(
            SettingsStore::load_from(settings_path.clone()),
            SessionStore::at_path(session_path),
            ProfileStore::load(profiles_path),
        );
        assert_eq!(
            reloaded.services.settings_store.settings().language,
            LanguagePreference::ZhCn
        );
        assert_eq!(current_locale(), ResolvedLocale::ZhCn);
        reloaded.window.tabs.close_all();

        // Click English -> switches back to English live and persists.
        let en_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .language_en_btn
            .expect("English language button rect");
        click_rect(&mut ctx, &mut target, &mut app, en_btn);
        assert_eq!(
            app.services.settings_store.settings().language,
            LanguagePreference::En
        );
        assert_eq!(current_locale(), ResolvedLocale::En);
        assert_eq!(SettingsCategory::Appearance.label(), "Appearance");
        assert_eq!(ctx.locale(), cpui::Locale::en());
        let saved_en = std::fs::read_to_string(&settings_path).expect("read settings.toml");
        assert!(
            saved_en.contains(r#"language = "en""#),
            "expected language = \"en\" in settings.toml:\n{saved_en}"
        );

        // Click Auto -> persists "auto" and resolves to English in tests.
        let auto_btn = app
            .window
            .overlays
            .settings
            .content_rects
            .language_auto_btn
            .expect("Auto language button rect");
        click_rect(&mut ctx, &mut target, &mut app, auto_btn);
        assert_eq!(
            app.services.settings_store.settings().language,
            LanguagePreference::Auto
        );
        assert_eq!(current_locale(), ResolvedLocale::En);
        let saved_auto = std::fs::read_to_string(&settings_path).expect("read settings.toml");
        assert!(
            saved_auto.contains(r#"language = "auto""#),
            "expected language = \"auto\" in settings.toml:\n{saved_auto}"
        );

        app.window.tabs.close_all();
    }
}
