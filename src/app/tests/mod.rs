mod notifications_sftp;
mod settings_session;
mod tab_drag;
mod vertical_rail;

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
fn single_esc_closes_notification_center_above_settings_and_second_esc_closes_settings() {
    let mut app = TermcApp::new();
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    // 1. Open Settings via Ctrl+, then open Notification Center on top via the Bell button.
    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);

    let bell = app.window.notification_bell_rect;
    assert!(bell.w > 0.0 && bell.h > 0.0);
    click_rect(&mut ctx, &mut target, &mut app, bell);
    assert!(app.window.overlays.settings.open);
    assert!(app.window.notifications.is_panel_open());

    // 2. First Esc (via Shortcut::new(Key::Escape) in shortcuts): closes ONLY Notification Center.
    ctx.input.shortcuts.push(Shortcut::new(Key::Escape));
    ctx.frame(&mut target, &mut app);
    assert!(
        !app.window.notifications.is_panel_open(),
        "first Esc must close Notification Center"
    );
    assert!(
        app.window.overlays.settings.open,
        "first Esc closing Notification Center must keep Settings open"
    );

    // Re-open Notification Center and verify standard push_shortcut(Shortcut::new(Key::Escape)) too.
    click_rect(&mut ctx, &mut target, &mut app, bell);
    assert!(app.window.notifications.is_panel_open());
    ctx.input.push_shortcut(Shortcut::new(Key::Escape));
    ctx.frame(&mut target, &mut app);
    assert!(!app.window.notifications.is_panel_open());
    assert!(app.window.overlays.settings.open);

    // 3. Second Esc: now closes Settings and restores terminal focus.
    ctx.input.push_shortcut(Shortcut::new(Key::Escape));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(
        !app.window.overlays.settings.open,
        "second Esc must close Settings"
    );
    assert!(app.window.viewport.terminal_focused);

    app.window.tabs.close_all();
}

#[test]
fn test_app_constructors_and_local_reconnect_use_mock_local_pty() {
    let fake_shell = ShellProfile {
        id: "nonexistent-test-shell".to_string(),
        name: "Mock Shell".to_string(),
        program: "definitely-nonexistent-shell-binary-for-test".to_string(),
        args: Vec::new(),
        cwd: None,
    };

    for mut app in [
        TermcApp::new(),
        TermcApp::new_with_settings_store(SettingsStore::in_memory()),
    ] {
        assert!(app.services.use_mock_local_pty);
        app.services.available_shells = vec![fake_shell.clone()];
        app.services.sync_default_shell();

        let mut target = Offscreen::new(800.0, 500.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // Frame 1 spawns the initial local tab with the mock backend (never ConPTY).
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.len(), 1);
        assert!(app.window.spawn_error.is_none());
        assert!(app.window.tabs.active_pane().unwrap().terminal.is_alive());
        assert!(app.window.viewport.terminal_focused);

        // Simulate session exit and press Enter to trigger reconnect_active_tab via mock backend.
        app.window.tabs.active_pane_mut().unwrap().terminal.close();
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.tabs.active_pane().unwrap().terminal.is_alive());

        ctx.input.push_shortcut(Shortcut::new(Key::Enter));
        ctx.frame(&mut target, &mut app);
        assert!(app.window.spawn_error.is_none());
        assert!(app.window.tabs.active_pane().unwrap().terminal.is_alive());

        app.window.tabs.close_all();
    }
}
