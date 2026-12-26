use super::super::*;
use super::TrackingBackend;
use crate::profile::{SshAuthMethod, SshProfile};
use crate::terminal::state::{GridSize, TerminalState};
use cpui::{Context, Offscreen, Theme};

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
    let mut ctx = Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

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
fn offscreen_vertical_rail_tear_off_inherits_layout_and_cross_window_merges_into_vertical_rail() {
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

#[test]
fn offscreen_cross_window_drag_into_single_tab_group_horizontal_and_vertical_expanded_collapsed_and_before()
 {
    use crate::session::SessionEvent;
    use crate::tabs::TabColor;
    use crate::ui::ChromeColors;
    use crate::ui::titlebar::CrossWindowDropTarget;
    use std::sync::atomic::Ordering;

    let count_near = |snap: &cpui::Snapshot, rect: Rect, color: cpui::Color, tol: i32| -> usize {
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
    let make_two_windows = |win2_vertical: bool, win2_collapsed: bool, with_leading_tab: bool| {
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
        let (mut app, win2, gid, _c0, c1, in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(false, false, false);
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
        let (mut app, win2, gid, _c0, c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(false, false, false);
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
        let (mut app, win2, gid, _c0, _c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(false, true, false);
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
        let (mut app, win2, gid, _c0, _c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(false, false, true);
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
        let (mut app, win2, gid, _c0, _c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(true, false, false);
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
        let (mut app, win2, gid, _c0, _c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(true, true, false);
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
        let (mut app, win2, gid, _c0, _c1, _in1, mut ctx_a, mut target_a, mut ctx_b, mut target_b) =
            make_two_windows(true, false, true);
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
        let before_bar = Rect::new(header_rect.x + 4.0, header_rect.y, header_rect.w - 8.0, 3.0);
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
