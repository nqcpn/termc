use super::super::*;
use super::TrackingBackend;
use crate::terminal::state::{GridSize, TerminalState};
use cpui::{Context, Key, Offscreen, Shortcut, Theme};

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
    assert!((app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5);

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
    assert!((app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5);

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
    assert!((app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5);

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
    assert!((app.window.vertical_rail_rect.unwrap().w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5);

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
    let mut ctx = Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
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
    let mut ctx = Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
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
    let mut ctx = Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));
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
