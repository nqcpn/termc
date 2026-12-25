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
use std::path::PathBuf;
use std::sync::Arc;

use cpui::{App, AppControl, Bitmap, Frame, Rect, Ui, Window};

use crate::profile::{
    CredentialStore, KeyringCredentialStore, ProfileStore, default_known_hosts_path,
};
use crate::session::ssh::HostKeyStore;
use crate::session::{ShellProfile, default_local_shell, detect_local_shells};
use crate::tabs::{PaneId, TabId, TabManager};
use crate::terminal::palette::TerminalPalette;
use crate::ui::sftp::PaneSftpState;
use crate::ui::titlebar::CrossWindowDropTarget;

use self::overlays::OverlayState;
use self::session_ops::FileHostKeyStore;
use self::viewport::{DEFAULT_FONT_SIZE, TERMINAL_AREA_TAG, ViewportState};

/// Process-wide services shared across windows.
struct AppServices {
    runtime: Arc<tokio::runtime::Runtime>,
    available_shells: Vec<ShellProfile>,
    default_shell: ShellProfile,
    profile_store: ProfileStore,
    credentials: Arc<dyn CredentialStore>,
    host_keys: Arc<dyn HostKeyStore>,
    app_icon: Option<Bitmap>,
}

impl AppServices {
    fn new() -> Self {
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
        let app_icon = crate::load_app_icon();

        Self {
            runtime,
            available_shells,
            default_shell,
            profile_store,
            credentials,
            host_keys,
            app_icon,
        }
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
    sftp_open: bool,
    sftp_states: HashMap<PaneId, PaneSftpState>,
    spawn_error: Option<String>,
    palette: TerminalPalette,
    font_size: f32,
    initialized: bool,
    /// True once this window donated its final tab to another window and is
    /// waiting for CPUI to finish closing it.
    closing_after_transfer: bool,
    viewport: ViewportState,
    overlays: OverlayState,
    /// Last laid-out tab pill rectangles in window logical coordinates for
    /// drag reordering and cross-window merge hit-testing.
    tab_strip_rects: Vec<(TabId, Rect)>,
    /// Exact pointer coordinates captured on mouse-down over a tab pill so
    /// single-tab window drags preserve the grab offset cleanly.
    pending_tab_grab: Option<(TabId, (f32, f32))>,
    geometry: WindowGeometry,
}

impl WindowState {
    fn new(window_number: u64) -> Self {
        Self {
            window_number,
            tabs: TabManager::new(),
            sftp_open: false,
            sftp_states: HashMap::new(),
            spawn_error: None,
            palette: TerminalPalette::default(),
            font_size: DEFAULT_FONT_SIZE,
            initialized: false,
            closing_after_transfer: false,
            viewport: ViewportState::new(),
            overlays: OverlayState::default(),
            tab_strip_rects: Vec::new(),
            pending_tab_grab: None,
            geometry: WindowGeometry::default(),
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
    /// Window to bring to foreground in the next [`App::update`] tick (e.g.
    /// after merging a tab into an existing window).
    pending_focus_window: Option<Window>,
}

impl TermcApp {
    pub fn new() -> Self {
        Self {
            services: AppServices::new(),
            active_window: Window::MAIN,
            window: WindowState::new(1),
            inactive_windows: HashMap::new(),
            next_window_id: 2,
            z_order_seq: 0,
            cross_window_hover: None,
            pending_focus_window: None,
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
            WindowState::new(num)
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
        self.window
            .tabs
            .active_pane()
            .and_then(|p| self.window.sftp_states.get(&p.id))
            .is_some_and(PaneSftpState::has_open_modal)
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
        for win in stale {
            if let Some(mut state) = self.inactive_windows.remove(&win) {
                state.close_all_sessions();
            }
        }
        if !open_windows.contains(&self.active_window)
            && let Some(&next_win) = self.inactive_windows.keys().next()
        {
            self.window.close_all_sessions();
            if let Some(next_state) = self.inactive_windows.remove(&next_win) {
                self.active_window = next_win;
                self.window = next_state;
            }
        }

        if let Some(win) = self.pending_focus_window.take()
            && open_windows.contains(&win)
        {
            app.focus_window(win);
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

        #[cfg(windows)]
        crate::windows_dpi_guard::ensure_installed_for_ui(ui);

        self.sync_window_geometry(ui);

        if self.window.closing_after_transfer {
            ui.column()
                .fill()
                .bg(self.window.palette.background)
                .children(|_| {});
            ui.request_close();
            return;
        }

        let waker = ui.waker();
        self.ensure_initial_tab(waker);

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
                ui.row().fill().children(|ui| {
                    self.render_terminal_viewport(ui, consumed_shortcut);
                    self.render_active_sftp_sidebar(ui);
                });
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
        self.close_window_state(window);
        true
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

        // Open SSH Profiles sheet via Ctrl+Shift+P and render a frame cleanly.
        ctx.input.push_shortcut(Shortcut::command('p').shift());
        ctx.frame(&mut target, &mut app);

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
        app.window.tabs.add_ssh_tab(profile, term);
        app.window.sftp_open = true;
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
        assert!(!app.window.sftp_open);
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
        app.window.sftp_open = true;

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
        assert!(app.window.sftp_open);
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
        app.window.sftp_open = true;

        // Window 2 at (900, 0) size (800, 600): Tab C + Tab D.
        let win2 = Window::named(("termc-window", 2u64));
        let mut state2 = WindowState::new(2);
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
        assert!(app.window.sftp_open);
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
}
