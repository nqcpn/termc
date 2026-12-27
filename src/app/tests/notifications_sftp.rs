use super::super::*;
use super::{TrackingBackend, make_test_ssh_profile};
use crate::terminal::state::{GridSize, TerminalState};
use cpui::{Context, Key, Offscreen, Shortcut, Theme};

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
fn offscreen_per_tab_sftp_toggle_is_independent_and_preserves_across_local_tab_switch() {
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

        let sftp_rect = app.window.sftp_button_rect;
        let profiles_rect = app.window.profiles_button_rect;
        let settings_rect = app.window.settings_button_rect;
        assert!(
            sftp_rect.right() < profiles_rect.x && profiles_rect.right() < settings_rect.x,
            "vertical={vertical}: expected [SFTP] {sftp_rect:?} < [Profiles] {profiles_rect:?} < [Settings] {settings_rect:?}"
        );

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

        let click_sftp_btn = |ctx: &mut Context, target: &mut Offscreen, app: &mut TermcApp| {
            let r = app.window.sftp_button_rect;
            click_at(ctx, target, app, r.x + r.w * 0.5, r.y + r.h * 0.5);
        };

        let titlebar_sftp_has_accent = |snap: &cpui::Snapshot, r: Rect| -> bool {
            let x0 = r.x.max(0.0) as usize;
            let x1 = r.right().min(snap.width as f32) as usize;
            let y0 = r.y.max(0.0) as usize;
            let y1 = r.bottom().min(snap.height as f32) as usize;
            for y in y0..y1 {
                for x in x0..x1 {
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

        // Select SSH Tab A and toggle SFTP open via titlebar [SFTP] button.
        assert!(app.window.tabs.select_tab(tab_ssh_a));
        app.window.viewport.on_tab_switched();
        ctx.frame(&mut target, &mut app);
        assert!(!titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));

        click_sftp_btn(&mut ctx, &mut target, &mut app);
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(app.window.tabs.active_tab_sftp_open());
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(!app.window.tabs.tab_sftp_open(tab_local));
        assert!(titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));
        let sftp_open_cols = app.window.tabs.active_pane().unwrap().terminal.size().cols;
        assert!(
            sftp_open_cols < full_cols,
            "vertical={vertical}: rendering SFTP sidebar must narrow terminal viewport ({sftp_open_cols} < {full_cols})"
        );

        // Clicking inside Tab A's SFTP sidebar blurs terminal.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(
            !app.window.viewport.terminal_focused,
            "vertical={vertical}: clicking Tab A's open SFTP sidebar must blur terminal"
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
        assert!(!titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            full_cols
        );
        assert!(
            app.window.viewport.terminal_focused,
            "vertical={vertical}: switching to Tab B (SFTP closed) must focus Tab B's terminal"
        );

        // Clicking at (950, 200) on Tab B hits the terminal (not a sidebar), keeping focus.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(app.window.viewport.terminal_focused);

        // Toggle Tab B's SFTP open via Ctrl+Shift+E, then close it again: Tab A stays open.
        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));

        ctx.input.push_shortcut(Shortcut::command('e').shift());
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_b));
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));

        // Switch from SSH Tab A (SFTP open) -> Local tab: hides SFTP cleanly without clearing Tab A.
        assert!(app.window.tabs.select_tab(tab_ssh_a));
        app.window.viewport.on_tab_switched();
        ctx.frame(&mut target, &mut app);
        assert!(app.window.tabs.active_tab_sftp_open());
        assert!(titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));

        ctx.input.push_shortcut(Shortcut::new('1').ctrl());
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.window.tabs.active_tab().unwrap().id, tab_local);
        assert!(!app.window.tabs.active_tab_sftp_open());
        assert!(app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(!titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            full_cols
        );

        // Both titlebar [SFTP] click and Ctrl+Shift+E on a Local tab are no-ops.
        click_sftp_btn(&mut ctx, &mut target, &mut app);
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
        assert!(titlebar_sftp_has_accent(
            target.snapshot(),
            app.window.sftp_button_rect
        ));
        assert_eq!(
            app.window.tabs.active_pane().unwrap().terminal.size().cols,
            sftp_open_cols
        );

        // Blur inside Tab A's SFTP sidebar, then close via titlebar [SFTP] button -> focus returns.
        click_at(&mut ctx, &mut target, &mut app, 950.0, 200.0);
        assert!(!app.window.viewport.terminal_focused);
        click_sftp_btn(&mut ctx, &mut target, &mut app);
        assert!(!app.window.tabs.tab_sftp_open(tab_ssh_a));
        assert!(
            app.window.viewport.terminal_focused,
            "vertical={vertical}: closing SFTP via titlebar button should restore terminal focus"
        );

        assert!(app.close_requested(Window::MAIN));
        assert_eq!(c_local.load(Ordering::SeqCst), 1);
        assert_eq!(c_ssh_a.load(Ordering::SeqCst), 1);
        assert_eq!(c_ssh_b.load(Ordering::SeqCst), 1);
    }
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
