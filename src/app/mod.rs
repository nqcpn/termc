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

use cpui::{App, AppControl, Frame, Rect, Ui, Window};

use crate::profile::{
    CredentialStore, KeyringCredentialStore, ProfileStore, default_known_hosts_path,
};
use crate::session::ssh::HostKeyStore;
use crate::session::{ShellProfile, default_local_shell, detect_local_shells};
use crate::tabs::{PaneId, TabManager};
use crate::terminal::palette::TerminalPalette;
use crate::ui::sftp::PaneSftpState;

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

        Self {
            runtime,
            available_shells,
            default_shell,
            profile_store,
            credentials,
            host_keys,
        }
    }
}

/// Per-window workspace, chrome, viewport, and overlay state.
struct WindowState {
    tabs: TabManager,
    sftp_open: bool,
    sftp_states: HashMap<PaneId, PaneSftpState>,
    spawn_error: Option<String>,
    palette: TerminalPalette,
    font_size: f32,
    initialized: bool,
    viewport: ViewportState,
    overlays: OverlayState,
}

impl WindowState {
    fn new() -> Self {
        Self {
            tabs: TabManager::new(),
            sftp_open: false,
            sftp_states: HashMap::new(),
            spawn_error: None,
            palette: TerminalPalette::default(),
            font_size: DEFAULT_FONT_SIZE,
            initialized: false,
            viewport: ViewportState::new(),
            overlays: OverlayState::default(),
        }
    }
}

pub struct TermcApp {
    services: AppServices,
    window: WindowState,
}

impl TermcApp {
    pub fn new() -> Self {
        Self {
            services: AppServices::new(),
            window: WindowState::new(),
        }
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
        self.poll_sessions_and_sync_blink();
        if self.window.tabs.has_pending_output() {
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
        if self.window.tabs.has_pending_output() {
            ui.waker().wake();
        }

        let consumed_shortcut = self.handle_global_shortcuts(ui);

        ui.column()
            .fill()
            .bg(self.window.palette.background)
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
        if tag == TERMINAL_AREA_TAG {
            self.paint_terminal_viewport(frame, rect);
        }
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        self.close_all_sessions();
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
}
