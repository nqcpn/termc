use super::*;
use std::cell::RefCell;
use std::rc::Rc;

use cpui::{App, Context, Offscreen, Theme};

use crate::tabs::TabColor;
use crate::ui::titlebar::tab_pill::{MICRO_BADGE_DIAMETER, MICRO_BADGE_RING, TabPillDragVisual};

fn make_tab(id: u64, title: &str, active: bool) -> TabItemView {
    TabItemView {
        id: TabId(id),
        title: title.to_string(),
        detail: title.to_string(),
        color: None,
        group_id: None,
        is_ssh: false,
        active,
        alive: true,
        connecting: false,
        hidden: false,
    }
}

fn shell() -> ShellProfile {
    ShellProfile {
        id: "pwsh".to_string(),
        name: "PowerShell".to_string(),
        program: "pwsh".to_string(),
        args: Vec::new(),
        cwd: None,
    }
}

#[derive(Default)]
struct Captured {
    rail_rect: Rect,
    tab_rects: Vec<(TabId, Rect)>,
    new_tab_rect: Option<Rect>,
    launcher_rect: Option<Rect>,
    launcher_row_rect: Option<Rect>,
    tab_list_rect: Option<Rect>,
    toggle_button_rect: Rect,
    group_header_canvas_rects: Vec<(TabGroupId, Rect)>,
    group_guide_bar_rects: Vec<(TabGroupId, Rect)>,
    tab_icon_rects: Vec<(TabId, Rect)>,
    tab_badge_rects: Vec<(TabId, Rect)>,
    active_bar_rect: Option<Rect>,
    actions: Vec<TitlebarAction>,
}

struct RailHarness {
    tabs: Vec<TabItemView>,
    groups: Vec<TabGroupView>,
    expanded: bool,
    collapsed_pinned: bool,
    shell: ShellProfile,
    captured: Rc<RefCell<Captured>>,
}

impl App for RailHarness {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().children(|ui| {
            let drag_ctx = TitlebarDragContext::default();
            let out = render_vertical_rail(
                ui,
                &self.tabs,
                &self.groups,
                self.collapsed_pinned,
                self.expanded,
                false,
                &drag_ctx,
                std::slice::from_ref(&self.shell),
                &self.shell,
                &[],
            );
            let mut cap = self.captured.borrow_mut();
            cap.rail_rect = out.rail_rect;
            cap.tab_rects = out.tab_rects;
            cap.new_tab_rect = out.new_tab_button_rect;
            cap.launcher_rect = out.launcher_button_rect;
            cap.launcher_row_rect = out.launcher_row_rect;
            cap.tab_list_rect = out.tab_list_rect;
            cap.toggle_button_rect = out.toggle_button_rect;
            cap.group_header_canvas_rects = out.group_header_canvas_rects;
            cap.group_guide_bar_rects = out.group_guide_bar_rects;
            cap.tab_icon_rects = out.tab_icon_rects;
            cap.tab_badge_rects = out.tab_badge_rects;
            cap.active_bar_rect = out.active_bar_rect;
            cap.actions.extend(out.actions);
        });
    }
}

fn sample_tabs() -> Vec<TabItemView> {
    vec![
        make_tab(1, "PowerShell", true),
        make_tab(2, "Bash", false),
        make_tab(3, "Logs", false),
    ]
}

fn render(
    captured: Rc<RefCell<Captured>>,
    tabs: Vec<TabItemView>,
    expanded: bool,
) -> (Offscreen, Context) {
    let mut app = RailHarness {
        tabs,
        groups: Vec::new(),
        expanded,
        collapsed_pinned: !expanded,
        shell: shell(),
        captured,
    };
    let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    (target, ctx)
}

#[test]
fn vertical_rail_launcher_rows_stack_below_bottom_tab_in_both_modes() {
    for expanded in [true, false] {
        let cap = Rc::new(RefCell::new(Captured::default()));
        let (_target, _ctx) = render(cap.clone(), sample_tabs(), expanded);
        let cap = cap.borrow();

        assert_eq!(cap.tab_rects.len(), 3, "expanded={expanded}");
        let bottom_tab = cap
            .tab_rects
            .iter()
            .map(|(_, r)| r.y + r.h)
            .fold(f32::MIN, f32::max);
        let rows = cap.launcher_row_rect.expect("launcher rows rect");
        let list = cap.tab_list_rect.expect("tab list rect");
        let plus = cap.new_tab_rect.expect("new tab button rect");
        let picker = cap.launcher_rect.expect("launcher button rect");

        // Row 1 ("+ New Tab") sits on the next line right below the bottom-most tab.
        assert!(
            plus.y >= bottom_tab - 0.5,
            "expanded={expanded}: plus row y {} must be at/below bottom tab {}",
            plus.y,
            bottom_tab
        );
        assert!(
            plus.y - bottom_tab <= 12.0,
            "expanded={expanded}: plus row y {} should sit on the next line after bottom tab {}",
            plus.y,
            bottom_tab
        );
        // Row 2 (launcher dropdown) sits directly below row 1, stacked vertically.
        assert!(
            picker.y >= plus.y + plus.h - 0.5,
            "expanded={expanded}: picker row y {} must be below plus row bottom {}",
            picker.y,
            plus.y + plus.h
        );
        assert!(
            picker.y - (plus.y + plus.h) <= 12.0,
            "expanded={expanded}: picker row should sit directly below the plus row"
        );
        // Both rows are horizontally aligned (same left X and width).
        assert!((plus.x - picker.x).abs() < 0.5, "expanded={expanded}");
        assert!((plus.w - picker.w).abs() < 0.5, "expanded={expanded}");
        assert!((plus.h - RAIL_LAUNCHER_ROW_H).abs() < 0.5);
        assert!((picker.h - RAIL_LAUNCHER_ROW_H).abs() < 0.5);
        // Both rows are inside the scrollable tab list viewport.
        assert!(plus.y >= rows.y - 0.5);
        assert!(picker.y + picker.h <= rows.y + rows.h + 0.5);
        assert!(rows.y + rows.h <= list.y + list.h + 0.5);
        // Neither row overflows the rail horizontally (right border sits at w - 1).
        assert!(
            plus.x + plus.w <= cap.rail_rect.x + cap.rail_rect.w - 1.0,
            "expanded={expanded}: plus {:?} must fit inside rail {:?}",
            plus,
            cap.rail_rect
        );
        assert!(
            picker.x + picker.w <= cap.rail_rect.x + cap.rail_rect.w - 1.0,
            "expanded={expanded}: picker {:?} must fit inside rail {:?}",
            picker,
            cap.rail_rect
        );
    }
}

#[test]
fn vertical_rail_launcher_rows_share_x_and_expand_without_icon_jump() {
    let expanded_cap = Rc::new(RefCell::new(Captured::default()));
    let (_t1, _c1) = render(expanded_cap.clone(), sample_tabs(), true);
    let collapsed_cap = Rc::new(RefCell::new(Captured::default()));
    let (_t2, _c2) = render(collapsed_cap.clone(), sample_tabs(), false);

    let e = expanded_cap.borrow();
    let c = collapsed_cap.borrow();

    let e_rail = e.rail_rect;
    let c_rail = c.rail_rect;
    assert!((e_rail.w - VERTICAL_RAIL_EXPANDED_WIDTH).abs() < 1.5);
    assert!((c_rail.w - VERTICAL_RAIL_COLLAPSED_WIDTH).abs() < 1.5);

    let e_plus = e.new_tab_rect.unwrap();
    let e_picker = e.launcher_rect.unwrap();
    let c_plus = c.new_tab_rect.unwrap();
    let c_picker = c.launcher_rect.unwrap();

    // Row 1 and Row 2 keep identical left X and width within each mode, so the icon
    // (drawn at a fixed 9px inset) never jumps horizontally.
    for (name, plus, picker) in [
        ("expanded", e_plus, e_picker),
        ("collapsed", c_plus, c_picker),
    ] {
        assert!(
            (plus.x - picker.x).abs() < 0.5,
            "{name}: plus/picker x mismatch"
        );
        assert!(
            (plus.w - picker.w).abs() < 0.5,
            "{name}: plus/picker width mismatch"
        );
    }
    // Left X is the same in expanded and collapsed modes (the 6px list padding).
    assert!((e_plus.x - c_plus.x).abs() < 0.5);
    assert!((e_picker.x - c_picker.x).abs() < 0.5);
    assert!((e_plus.x - RAIL_LIST_PADDING_X).abs() < 0.5);
    assert!((c_plus.x - RAIL_LIST_PADDING_X).abs() < 0.5);

    // Collapsed: compact 32px icon buttons matching the compact tab tile width,
    // fitting exactly inside the 40px rail (4..36) with zero overflow.
    assert_eq!(c_rail.w, VERTICAL_RAIL_COLLAPSED_WIDTH);
    assert_eq!(c_plus.w, RAIL_LAUNCHER_ICON_W);
    assert_eq!(c_picker.w, RAIL_LAUNCHER_ICON_W);
    assert_eq!(c_plus.x + c_plus.w, 36.0);
    assert!(c_plus.x + c_plus.w <= c_rail.x + c_rail.w - 1.0);
    assert!(c_picker.x + c_picker.w <= c_rail.x + c_rail.w - 1.0);

    // Expanded: both rows grow into full-width bars spanning the list content width
    // (rail width - 1px border - 2 * 6px list padding).
    let expected_expanded_w = VERTICAL_RAIL_EXPANDED_WIDTH - 1.0 - 2.0 * RAIL_LIST_PADDING_X;
    assert!(
        (e_plus.w - expected_expanded_w).abs() < 1.0,
        "plus w = {}",
        e_plus.w
    );
    assert!(
        (e_picker.w - expected_expanded_w).abs() < 1.0,
        "picker w = {}",
        e_picker.w
    );
    assert!(e_picker.w > c_picker.w);

    // Stacking order: "+ New Tab" always above the launcher dropdown, in both modes.
    assert!(e_picker.y > e_plus.y + e_plus.h - 0.5);
    assert!(c_picker.y > c_plus.y + c_plus.h - 0.5);
}

#[test]
fn vertical_rail_launcher_buttons_emit_actions_when_clicked() {
    for expanded in [true, false] {
        let cap = Rc::new(RefCell::new(Captured::default()));
        let mut app = RailHarness {
            tabs: sample_tabs(),
            groups: Vec::new(),
            expanded,
            collapsed_pinned: !expanded,
            shell: shell(),
            captured: cap.clone(),
        };
        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        let plus = cap.borrow().new_tab_rect.expect("plus rect");
        let picker = cap.borrow().launcher_rect.expect("picker rect");

        let click =
            |ctx: &mut Context, target: &mut Offscreen, app: &mut RailHarness, x: f32, y: f32| {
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

        // Click "+" -> NewDefaultTab.
        click(
            &mut ctx,
            &mut target,
            &mut app,
            plus.x + plus.w * 0.5,
            plus.y + plus.h * 0.5,
        );
        assert!(
            cap.borrow()
                .actions
                .iter()
                .any(|a| matches!(a, TitlebarAction::NewDefaultTab)),
            "expanded={expanded}: clicking + should emit NewDefaultTab"
        );

        // Click the launcher row -> opens the dropdown menu below the trigger; clicking
        // an item emits OpenProfilesManager.
        let chevron = (picker.x + picker.w * 0.5, picker.y + picker.h * 0.5);
        let mut opened = false;
        'outer: for step in 0..30 {
            let dy = picker.y + picker.h + 8.0 + step as f32 * 6.0;
            for dx in [10.0f32, 30.0, 60.0, 120.0, 200.0] {
                click(&mut ctx, &mut target, &mut app, chevron.0, chevron.1);
                let before = cap.borrow().actions.len();
                click(&mut ctx, &mut target, &mut app, picker.x + dx, dy);
                let hit = cap.borrow().actions[before..]
                    .iter()
                    .any(|a| matches!(a, TitlebarAction::OpenProfilesManager));
                if hit {
                    opened = true;
                    break 'outer;
                }
            }
        }
        assert!(
            opened,
            "expanded={expanded}: launcher dropdown should open from the launcher row and be clickable"
        );
    }
}

#[test]
fn vertical_rail_toggle_button_and_tab_icons_align_pixel_for_pixel_between_modes() {
    // Expanded (200px) vs collapsed (40px) rail must place the collapse/expand toggle
    // button, every tab row, every tab icon, and the group header/badge canvas at the
    // exact same (x, y) coordinates, so toggling the rail never shifts them.
    let gid = TabGroupId(7);
    let make_tabs = || {
        let mut tabs = sample_tabs();
        tabs[1].group_id = Some(gid);
        tabs[2].group_id = Some(gid);
        tabs
    };
    let make_groups = || {
        vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 2,
            contains_active_tab: true,
        }]
    };

    let expanded_cap = Rc::new(RefCell::new(Captured::default()));
    let mut app_e = RailHarness {
        tabs: make_tabs(),
        groups: make_groups(),
        expanded: true,
        collapsed_pinned: false,
        shell: shell(),
        captured: expanded_cap.clone(),
    };
    let mut target_e = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
    let mut ctx_e = Context::new(Theme::dark());
    ctx_e.frame(&mut target_e, &mut app_e);
    ctx_e.frame(&mut target_e, &mut app_e);

    let collapsed_cap = Rc::new(RefCell::new(Captured::default()));
    let mut app_c = RailHarness {
        tabs: make_tabs(),
        groups: make_groups(),
        expanded: false,
        collapsed_pinned: true,
        shell: shell(),
        captured: collapsed_cap.clone(),
    };
    let mut target_c = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
    let mut ctx_c = Context::new(Theme::dark());
    ctx_c.frame(&mut target_c, &mut app_c);
    ctx_c.frame(&mut target_c, &mut app_c);

    let e = expanded_cap.borrow();
    let c = collapsed_cap.borrow();

    // (1) Collapse/expand toggle button: exact same (x, y, w, h) in both modes.
    let e_toggle = e.toggle_button_rect;
    let c_toggle = c.toggle_button_rect;
    assert!(
        (e_toggle.x - c_toggle.x).abs() < 0.01,
        "toggle x mismatch: {} vs {}",
        e_toggle.x,
        c_toggle.x
    );
    assert!(
        (e_toggle.y - c_toggle.y).abs() < 0.01,
        "toggle y mismatch: {} vs {}",
        e_toggle.y,
        c_toggle.y
    );
    assert!((e_toggle.w - c_toggle.w).abs() < 0.01, "toggle w mismatch");
    assert!((e_toggle.h - c_toggle.h).abs() < 0.01, "toggle h mismatch");
    // The toggle icon is centered inside the button in both modes -> same icon position.
    let e_toggle_icon = (
        e_toggle.x + (e_toggle.w - 14.0) * 0.5,
        e_toggle.y + (e_toggle.h - 14.0) * 0.5,
    );
    let c_toggle_icon = (
        c_toggle.x + (c_toggle.w - 14.0) * 0.5,
        c_toggle.y + (c_toggle.h - 14.0) * 0.5,
    );
    assert!((e_toggle_icon.0 - c_toggle_icon.0).abs() < 0.01);
    assert!((e_toggle_icon.1 - c_toggle_icon.1).abs() < 0.01);
    // The toggle icon is centered on the shared x = 20 icon spine in BOTH modes.
    assert!(
        (e_toggle.x + e_toggle.w * 0.5 - RAIL_ICON_SPINE_X).abs() < 0.01,
        "expanded toggle center x {} != spine {}",
        e_toggle.x + e_toggle.w * 0.5,
        RAIL_ICON_SPINE_X
    );
    assert!(
        (c_toggle.x + c_toggle.w * 0.5 - RAIL_ICON_SPINE_X).abs() < 0.01,
        "collapsed toggle center x {} != spine {}",
        c_toggle.x + c_toggle.w * 0.5,
        RAIL_ICON_SPINE_X
    );
    // Collapsed toggle fits inside the 40px rail and matches the 32px row column (x=4..36).
    assert!(c_toggle.x >= c.rail_rect.x);
    assert!(c_toggle.x + c_toggle.w <= c.rail_rect.x + c.rail_rect.w - 1.0);
    assert!((c_toggle.x - 4.0).abs() < 0.01);
    assert!((c_toggle.w - 32.0).abs() < 0.01);
    assert!((c_toggle.right() - 36.0).abs() < 0.01);
    assert!((e_toggle.x - 4.0).abs() < 0.01);
    assert!((e_toggle.w - 32.0).abs() < 0.01);

    // (2) Tab rows: same Y and H, same X, and the collapsed row never overflows the rail.
    assert_eq!(e.tab_rects.len(), c.tab_rects.len());
    for ((e_id, e_rect), (c_id, c_rect)) in e.tab_rects.iter().zip(c.tab_rects.iter()) {
        assert_eq!(e_id, c_id);
        assert!(
            (e_rect.y - c_rect.y).abs() < 0.01,
            "tab {e_id:?} y mismatch: {} vs {}",
            e_rect.y,
            c_rect.y
        );
        assert!((e_rect.h - c_rect.h).abs() < 0.01);
        assert!(
            (e_rect.x - c_rect.x).abs() < 0.01,
            "tab {e_id:?} x mismatch: {} vs {}",
            e_rect.x,
            c_rect.x
        );
        assert!(c_rect.x + c_rect.w <= c.rail_rect.x + c.rail_rect.w - 1.0 + 0.01);
    }

    // (3) Tab icons: exact same (x, y, w, h) per tab.
    assert_eq!(e.tab_icon_rects.len(), c.tab_icon_rects.len());
    for ((e_id, e_icon), (c_id, c_icon)) in e.tab_icon_rects.iter().zip(c.tab_icon_rects.iter()) {
        assert_eq!(e_id, c_id);
        assert!(
            (e_icon.x - c_icon.x).abs() < 0.01,
            "tab icon {e_id:?} x mismatch: {} vs {}",
            e_icon.x,
            c_icon.x
        );
        assert!(
            (e_icon.y - c_icon.y).abs() < 0.01,
            "tab icon {e_id:?} y mismatch: {} vs {}",
            e_icon.y,
            c_icon.y
        );
        assert!((e_icon.w - c_icon.w).abs() < 0.01);
        assert!((e_icon.h - c_icon.h).abs() < 0.01);
        // Icon fits inside the 40px collapsed rail.
        assert!(c_icon.x >= c.rail_rect.x);
        assert!(c_icon.x + c_icon.w <= c.rail_rect.x + c.rail_rect.w - 1.0);
        // Icon is horizontally centered on the shared x = 20 icon spine in BOTH modes
        // (equal horizontal margins inside the 32px row box x = 4..36).
        for (mode, icon) in [("expanded", e_icon), ("collapsed", c_icon)] {
            assert!(
                (icon.x + icon.w * 0.5 - RAIL_ICON_SPINE_X).abs() < 0.01,
                "{mode} tab icon {e_id:?} center x {} != spine {}",
                icon.x + icon.w * 0.5,
                RAIL_ICON_SPINE_X
            );
        }
    }

    // (3b) Design A1 micro status badges: normally connected sample tabs are silent
    // (no dot), and the active blue indicator bar is 3x16, vertically centered,
    // row-local x = 1.5..4.5, identical in both modes.
    assert!(
        e.tab_badge_rects.is_empty() && c.tab_badge_rects.is_empty(),
        "connected tabs must be silent (no badge): expanded={:?} collapsed={:?}",
        e.tab_badge_rects,
        c.tab_badge_rects
    );
    let e_bar = e.active_bar_rect.expect("expanded active bar");
    let c_bar = c.active_bar_rect.expect("collapsed active bar");
    assert!((e_bar.x - c_bar.x).abs() < 0.01 && (e_bar.y - c_bar.y).abs() < 0.01);
    assert!((e_bar.w - ACTIVE_BAR_W).abs() < 0.01 && (e_bar.h - ACTIVE_BAR_H).abs() < 0.01);
    let active_row = e
        .tab_rects
        .iter()
        .find(|(id, _)| *id == TabId(1))
        .map(|(_, r)| *r)
        .expect("active row");
    assert!((e_bar.x - (active_row.x + ACTIVE_BAR_INSET_X)).abs() < 0.01);
    assert!((e_bar.y - (active_row.y + (active_row.h - ACTIVE_BAR_H) * 0.5)).abs() < 0.01);
    // Vertical centering: equal 8px above and below inside the 32px row.
    assert!((e_bar.y - active_row.y - 8.0).abs() < 0.01);
    // The bar stays clear of the centered icon spine.
    let active_icon = e
        .tab_icon_rects
        .iter()
        .find(|(id, _)| *id == TabId(1))
        .map(|(_, r)| *r)
        .expect("active icon");
    assert!(
        e_bar.x + e_bar.w <= active_icon.x,
        "active bar must not overlap icon: bar right {} icon left {}",
        e_bar.x + e_bar.w,
        active_icon.x
    );

    // (4) Group header canvas: same (x, y) in both modes, fits in the 40px rail.
    assert_eq!(
        e.group_header_canvas_rects.len(),
        c.group_header_canvas_rects.len()
    );
    for ((e_id, e_rect), (c_id, c_rect)) in e
        .group_header_canvas_rects
        .iter()
        .zip(c.group_header_canvas_rects.iter())
    {
        assert_eq!(e_id, c_id);
        assert!(
            (e_rect.x - c_rect.x).abs() < 0.01,
            "group header x mismatch: {} vs {}",
            e_rect.x,
            c_rect.x
        );
        assert!(
            (e_rect.y - c_rect.y).abs() < 0.01,
            "group header y mismatch: {} vs {}",
            e_rect.y,
            c_rect.y
        );
        assert!((e_rect.h - c_rect.h).abs() < 0.01);
        assert!(c_rect.x + c_rect.w <= c.rail_rect.x + c.rail_rect.w - 1.0 + 0.01);
    }

    // (5) "+" and "▾" launcher rows: same (x, y) too (no jump on toggle).
    let e_plus = e.new_tab_rect.unwrap();
    let c_plus = c.new_tab_rect.unwrap();
    let e_picker = e.launcher_rect.unwrap();
    let c_picker = c.launcher_rect.unwrap();
    assert!((e_plus.x - c_plus.x).abs() < 0.01 && (e_plus.y - c_plus.y).abs() < 0.01);
    assert!((e_picker.x - c_picker.x).abs() < 0.01 && (e_picker.y - c_picker.y).abs() < 0.01);
    // The 13px "+" and "▾" launcher icons are centered on the shared x = 20 icon
    // spine inside their rows in BOTH modes (inset (32 - 13) / 2 = 9.5px).
    for (mode, row) in [
        ("expanded plus", e_plus),
        ("collapsed plus", c_plus),
        ("expanded picker", e_picker),
        ("collapsed picker", c_picker),
    ] {
        let inset = (RAIL_ROW_BOX_W - 13.0) * 0.5;
        let center_x = row.x + inset + 13.0 * 0.5;
        assert!(
            (center_x - RAIL_ICON_SPINE_X).abs() < 0.01,
            "{mode} icon center x {center_x} != spine {RAIL_ICON_SPINE_X}"
        );
    }

    // (6) In collapsed 40px mode, toggle button, group badge, tab tiles, +, and chevron
    // all share exact x=4..36, width=32px, and icon center x=20px.
    let mut aligned_rects = vec![c_toggle, c_plus, c_picker];
    aligned_rects.extend(c.tab_rects.iter().map(|(_, r)| *r));
    aligned_rects.extend(c.group_header_canvas_rects.iter().map(|(_, r)| *r));
    for r in aligned_rects {
        assert!((r.x - 4.0).abs() < 0.01, "collapsed rect x {} != 4.0", r.x);
        assert!(
            (r.w - 32.0).abs() < 0.01,
            "collapsed rect w {} != 32.0",
            r.w
        );
        assert!(
            (r.right() - 36.0).abs() < 0.01,
            "collapsed rect right {} != 36.0",
            r.right()
        );
        assert!(
            (r.x + r.w * 0.5 - RAIL_ICON_SPINE_X).abs() < 0.01,
            "collapsed rect center {} != {}",
            r.x + r.w * 0.5,
            RAIL_ICON_SPINE_X
        );
    }
}

/// Count pixels within `rect` (logical coordinates, 1x scale) whose RGB is close to `target`.
fn count_near(snapshot: &cpui::Snapshot, rect: Rect, target: Color, tol: i32) -> usize {
    let tr = (target.r * 255.0).round() as i32;
    let tg = (target.g * 255.0).round() as i32;
    let tb = (target.b * 255.0).round() as i32;
    let x0 = rect.x.floor().max(0.0) as u32;
    let y0 = rect.y.floor().max(0.0) as u32;
    let x1 = (rect.x + rect.w).ceil() as u32;
    let y1 = (rect.y + rect.h).ceil() as u32;
    let mut count = 0;
    for y in y0..y1.min(snapshot.height) {
        for x in x0..x1.min(snapshot.width) {
            let px = snapshot.pixels[(y * snapshot.width + x) as usize];
            let r = ((px >> 16) & 0xff) as i32;
            let g = ((px >> 8) & 0xff) as i32;
            let b = (px & 0xff) as i32;
            if (r - tr).abs() <= tol && (g - tg).abs() <= tol && (b - tb).abs() <= tol {
                count += 1;
            }
        }
    }
    count
}

fn render_with_pointer(
    captured: Rc<RefCell<Captured>>,
    tabs: Vec<TabItemView>,
    groups: Vec<TabGroupView>,
    expanded: bool,
    pointer: Option<(f32, f32)>,
) -> (Offscreen, Context) {
    let mut app = RailHarness {
        tabs,
        groups,
        expanded,
        collapsed_pinned: !expanded,
        shell: shell(),
        captured,
    };
    let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
    let mut ctx =
        Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Feedback, false));
    ctx.input.pointer = pointer;
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    (target, ctx)
}

#[test]
fn vertical_rail_offscreen_pixels_show_a1_badges_and_centered_active_bar() {
    // Offscreen pixel assertions in BOTH collapsed (40px) and expanded (200px) modes:
    // - the active tab's Fluent blue bar is painted inside the rounded card (3px wide,
    //   vertically centered, never clipped at the top-left corner);
    // - a normally connected/alive tab renders a completely clean icon (no green dot);
    // - only connecting (amber) and disconnected (red) tabs show the bottom-right badge,
    //   at the exact same screen position in both modes (zero jump on expand/collapse).
    let make_tabs = || {
        vec![
            make_tab(1, "Active", true),
            TabItemView {
                connecting: true,
                ..make_tab(2, "Connecting", false)
            },
            TabItemView {
                alive: false,
                ..make_tab(3, "Exited", false)
            },
        ]
    };
    let mut bars = Vec::new();
    for expanded in [true, false] {
        let cap = Rc::new(RefCell::new(Captured::default()));
        let (target, _ctx) = render_with_pointer(cap.clone(), make_tabs(), vec![], expanded, None);
        let cap = cap.borrow();
        let snap = target.snapshot();

        // Active bar: 3x16 at row-local x=1.5..4.5, vertically centered in the 32px row.
        let bar = cap.active_bar_rect.expect("active bar rect");
        let row = cap
            .tab_rects
            .iter()
            .find(|(id, _)| *id == TabId(1))
            .map(|(_, r)| *r)
            .expect("active row");
        let blue_in_bar = count_near(snap, bar, ChromeColors::TAB_ACCENT, 24);
        assert!(
            blue_in_bar >= 24,
            "expanded={expanded}: active blue bar must be painted ({blue_in_bar} blue px in {bar:?})"
        );
        // Nothing blue at the top-left corner above the bar (old bug: bar started at y=0
        // and was clipped by the rounded card corner).
        let above = Rect::new(row.x, row.y, 6.0, (bar.y - row.y).max(0.0));
        assert_eq!(
            count_near(snap, above, ChromeColors::TAB_ACCENT, 24),
            0,
            "expanded={expanded}: active bar must not start at the row top (y=0)"
        );
        // Equal vertical margins above/below the bar inside the row.
        let top_gap = bar.y - row.y;
        let bottom_gap = (row.y + row.h) - (bar.y + bar.h);
        assert!(
            (top_gap - bottom_gap).abs() < 0.51,
            "expanded={expanded}: bar not vertically centered ({top_gap} vs {bottom_gap})"
        );
        bars.push(bar);

        // Design A1: online tab -> no green dot, and active tab icon is NOT dimmed.
        let online_icon = cap.tab_icon_rects[0].1;
        let (_online_dot, online_ring) = micro_badge_geometry(online_icon);
        assert_eq!(
            count_near(snap, online_ring, ChromeColors::STATUS_ONLINE, 40),
            0,
            "expanded={expanded}: online tab must not draw a green badge dot"
        );
        // Inactive connected tabs (none here) would also be clean; the connecting tab's
        // amber badge and the exited tab's red badge ARE painted at the icon corner.
        let connecting_icon = cap.tab_icon_rects[1].1;
        let (amber_dot, _) = micro_badge_geometry(connecting_icon);
        let amber_px = count_near(snap, amber_dot, ChromeColors::STATUS_CONNECTING, 40);
        assert!(
            amber_px >= 8,
            "expanded={expanded}: connecting tab must show amber badge ({amber_px} px)"
        );
        let exited_icon = cap.tab_icon_rects[2].1;
        let (red_dot, _) = micro_badge_geometry(exited_icon);
        let red_px = count_near(snap, red_dot, ChromeColors::STATUS_EXITED, 40);
        assert!(
            red_px >= 8,
            "expanded={expanded}: exited tab must show red badge ({red_px} px)"
        );
        // The exited (disconnected) tab is dimmed: its icon pixels carry noticeably
        // less luminance than the full-contrast connecting tab's icon.
        let ink = |rect: Rect| -> f32 {
            let x0 = rect.x.floor() as u32;
            let y0 = rect.y.floor() as u32;
            let x1 = (rect.x + rect.w).ceil() as u32;
            let y1 = (rect.y + rect.h).ceil() as u32;
            let mut sum = 0.0;
            for y in y0..y1.min(snap.height) {
                for x in x0..x1.min(snap.width) {
                    let px = snap.pixels[(y * snap.width + x) as usize];
                    let r = ((px >> 16) & 0xff) as f32;
                    let g = ((px >> 8) & 0xff) as f32;
                    let b = (px & 0xff) as f32;
                    sum += r + g + b;
                }
            }
            sum
        };
        let connecting_ink = ink(connecting_icon);
        let exited_ink = ink(exited_icon);
        assert!(
            exited_ink < connecting_ink * 0.92,
            "expanded={expanded}: disconnected tab icon/text must be dimmed ({exited_ink} vs {connecting_ink})"
        );
    }
    assert!((bars[0].x - bars[1].x).abs() < 0.01 && (bars[0].y - bars[1].y).abs() < 0.01);

    // Horizontal tab pills share the same Design A1 badge: connected pill is clean,
    // connecting pill shows amber, exited pill shows red at the icon's bottom-right.
    let make_pills = || {
        [
            make_tab(1, "Online", false),
            TabItemView {
                connecting: true,
                ..make_tab(2, "Connecting", false)
            },
            TabItemView {
                alive: false,
                ..make_tab(3, "Exited", false)
            },
        ]
    };
    let pill_cap = Rc::new(RefCell::new(Vec::<Rect>::new()));
    struct PillHarness {
        tabs: Vec<TabItemView>,
        cap: Rc<RefCell<Vec<Rect>>>,
    }
    impl App for PillHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.row().gap(4).p(4).children(|ui| {
                let mut rects = Vec::new();
                for tab in &self.tabs {
                    let mut actions = Vec::new();
                    let mut pending = None;
                    let r = crate::ui::titlebar::tab_pill::render_tab_pill(
                        ui,
                        tab,
                        110,
                        1,
                        false,
                        &[],
                        None,
                        &[],
                        &mut pending,
                        TabPillDragVisual::default(),
                        &mut actions,
                    );
                    rects.push(r);
                }
                *self.cap.borrow_mut() = rects;
            });
        }
    }
    let mut pill_app = PillHarness {
        tabs: make_pills().into_iter().collect(),
        cap: pill_cap.clone(),
    };
    let mut ptarget = Offscreen::new(500.0, 60.0, 1.0).expect("offscreen");
    let mut pctx = Context::new(Theme::dark());
    pctx.frame(&mut ptarget, &mut pill_app);
    pctx.frame(&mut ptarget, &mut pill_app);
    let psnap = ptarget.snapshot();
    let prects = pill_cap.borrow().clone();
    assert_eq!(prects.len(), 3);
    for (i, prect) in prects.iter().enumerate() {
        // Icon sits at the pill's left inset; compute the icon rect the same way the
        // renderer does (body canvas starts after the 2px accent bar, at the pill x).
        let icon = Rect::new(
            prect.x + crate::ui::titlebar::tab_pill::TAB_ICON_X + 1.0,
            prect.y + 2.0 + (24.0 - crate::ui::titlebar::tab_pill::TAB_ICON_SIZE) * 0.5,
            crate::ui::titlebar::tab_pill::TAB_ICON_SIZE,
            crate::ui::titlebar::tab_pill::TAB_ICON_SIZE,
        );
        let (dot, ring) = micro_badge_geometry(icon);
        match i {
            0 => assert_eq!(
                count_near(psnap, ring, ChromeColors::STATUS_ONLINE, 40),
                0,
                "horizontal online pill must not draw a green badge"
            ),
            1 => assert!(
                count_near(psnap, dot, ChromeColors::STATUS_CONNECTING, 40) >= 8,
                "horizontal connecting pill must show amber badge"
            ),
            _ => assert!(
                count_near(psnap, dot, ChromeColors::STATUS_EXITED, 40) >= 8,
                "horizontal exited pill must show red badge"
            ),
        }
    }
}

#[test]
fn vertical_rail_badge_cutout_ring_follows_row_hover_bg() {
    // On hover, the inactive row paints `hover_bg`, so the Design A1 cutout ring around
    // the amber badge must match that hover bg (not the base bg), otherwise a faint
    // base-color sliver appears around the badge.
    let tabs = || {
        vec![
            make_tab(1, "Active", true),
            TabItemView {
                connecting: true,
                ..make_tab(2, "Connecting", false)
            },
        ]
    };
    let cap = Rc::new(RefCell::new(Captured::default()));
    let (target, _ctx) = render_with_pointer(cap.clone(), tabs(), vec![], true, None);
    let cap = cap.borrow();
    let row_rect = cap.tab_rects[1].1;
    let badge = cap
        .tab_badge_rects
        .iter()
        .find(|(id, _)| *id == TabId(2))
        .map(|(_, r)| *r)
        .expect("badge");
    let hover_bg = ChromeColors::TAB_INACTIVE_HOVER;

    // Not hovered: the row around the badge is the plain titlebar bg, ring is base bg.
    let snap = target.snapshot();
    let sample = Rect::new(
        row_rect.x + 2.0,
        row_rect.y + row_rect.h * 0.5 - 1.0,
        1.0,
        2.0,
    );
    assert_eq!(
        count_near(snap, sample, hover_bg, 6),
        0,
        "unhovered row must not show hover bg"
    );
    drop(cap);
    drop(target);

    // Hovered: the row bg is hover_bg; ring pixels just outside the amber dot are hover_bg.
    let cap2 = Rc::new(RefCell::new(Captured::default()));
    let (target2, ctx2) = render_with_pointer(
        cap2.clone(),
        tabs(),
        vec![],
        true,
        Some((row_rect.x + 120.0, row_rect.y + row_rect.h * 0.5)),
    );
    let snap2 = target2.snapshot();
    let _ = ctx2;
    let hover_row = cap2.borrow().tab_rects[1].1;
    let hovered_patch = Rect::new(
        hover_row.x + 2.0,
        hover_row.y + hover_row.h * 0.5 - 1.0,
        1.0,
        2.0,
    );
    assert!(
        count_near(snap2, hovered_patch, hover_bg, 6) >= 1,
        "hovered inactive row must paint hover bg (patch {:?}, row {:?})",
        hovered_patch,
        hover_row
    );
    // The 1.5px ring shows hover_bg right next to the dot (ring outer band, not the dot).
    let ring_band = Rect::new(badge.x - 1.0, badge.y + badge.h * 0.5 - 1.0, 1.0, 1.0);
    assert!(
        count_near(snap2, ring_band, hover_bg, 8) >= 1,
        "badge cutout ring must be painted in the hover bg while hovered (band {:?})",
        ring_band
    );
    // Still amber in the dot center.
    assert!(
        count_near(snap2, badge, ChromeColors::STATUS_CONNECTING, 40) >= 8,
        "amber dot must remain on top of the hover-bg ring"
    );
}

#[test]
fn vertical_rail_active_bar_and_badge_geometry_identical_across_modes() {
    // A connecting tab, a disconnected tab, and a connected active tab: the amber/red
    // A1 micro badges live on the icon's bottom-right corner with the exact same
    // (x, y) in expanded and collapsed modes, and the active bar is a crisp 3x16
    // vertically centered bar at row-local x = 1.5..4.5 in both modes.
    let make_tabs = || {
        vec![
            make_tab(1, "Active", true),
            TabItemView {
                connecting: true,
                ..make_tab(2, "Connecting", false)
            },
            TabItemView {
                alive: false,
                ..make_tab(3, "Exited", false)
            },
        ]
    };
    let expanded_cap = Rc::new(RefCell::new(Captured::default()));
    let (_te, _ce) = render(expanded_cap.clone(), make_tabs(), true);
    let collapsed_cap = Rc::new(RefCell::new(Captured::default()));
    let (_tc, _cc) = render(collapsed_cap.clone(), make_tabs(), false);
    let e = expanded_cap.borrow();
    let c = collapsed_cap.borrow();

    for (name, cap) in [("expanded", &*e), ("collapsed", &*c)] {
        // Connected/alive active tab is silent: no badge.
        assert!(
            !cap.tab_badge_rects.iter().any(|(id, _)| *id == TabId(1)),
            "{name}: online tab must not draw a badge"
        );
        // Connecting and disconnected tabs each draw a 5px badge.
        assert_eq!(cap.tab_badge_rects.len(), 2, "{name}: badge count");
        for id in [TabId(2), TabId(3)] {
            let icon = cap
                .tab_icon_rects
                .iter()
                .find(|(tid, _)| *tid == id)
                .map(|(_, r)| *r)
                .expect("icon rect");
            let badge = cap
                .tab_badge_rects
                .iter()
                .find(|(tid, _)| *tid == id)
                .map(|(_, r)| *r)
                .expect("badge rect");
            let (expected_dot, expected_ring) = micro_badge_geometry(icon);
            assert!((badge.x - expected_dot.x).abs() < 0.01);
            assert!((badge.y - expected_dot.y).abs() < 0.01);
            assert!((badge.w - MICRO_BADGE_DIAMETER).abs() < 0.01);
            assert!((badge.h - MICRO_BADGE_DIAMETER).abs() < 0.01);
            // Badge is centered on the icon's bottom-right corner.
            assert!((badge.x + badge.w * 0.5 - (icon.x + icon.w)).abs() < 0.01);
            assert!((badge.y + badge.h * 0.5 - (icon.y + icon.h)).abs() < 0.01);
            assert!(
                (expected_ring.w - (MICRO_BADGE_DIAMETER + 2.0 * MICRO_BADGE_RING)).abs() < 0.01
            );
        }
    }
    // Badge coordinates are identical across collapsed and expanded modes.
    assert_eq!(e.tab_badge_rects.len(), c.tab_badge_rects.len());
    for ((e_id, e_b), (c_id, c_b)) in e.tab_badge_rects.iter().zip(c.tab_badge_rects.iter()) {
        assert_eq!(e_id, c_id);
        assert!((e_b.x - c_b.x).abs() < 0.01, "badge x drift for {e_id:?}");
        assert!((e_b.y - c_b.y).abs() < 0.01, "badge y drift for {e_id:?}");
    }
    // Active bar identical across modes and matching the documented 3x16 geometry.
    let e_bar = e.active_bar_rect.expect("expanded bar");
    let c_bar = c.active_bar_rect.expect("collapsed bar");
    assert!((e_bar.x - c_bar.x).abs() < 0.01 && (e_bar.y - c_bar.y).abs() < 0.01);
    for (name, cap, bar) in [("expanded", &*e, e_bar), ("collapsed", &*c, c_bar)] {
        let row = cap
            .tab_rects
            .iter()
            .find(|(id, _)| *id == TabId(1))
            .map(|(_, r)| *r)
            .expect("active row");
        assert!(
            (bar.x - (row.x + ACTIVE_BAR_INSET_X)).abs() < 0.01,
            "{name}"
        );
        assert!(
            (bar.y - (row.y + (row.h - ACTIVE_BAR_H) * 0.5)).abs() < 0.01,
            "{name}"
        );
        assert!(
            (bar.w - 3.0).abs() < 0.01 && (bar.h - 16.0).abs() < 0.01,
            "{name}"
        );
        // Row-local inset 1.5..4.5: clear of the rounded card edge and the x=20 icon.
        assert!(bar.x - row.x >= 1.0, "{name}");
        assert_eq!(ACTIVE_BAR_RADIUS, 1.5);
    }
}

#[test]
fn vertical_rail_compact_and_expanded_y_coordinates_match_for_grouped_and_ungrouped() {
    // Print/verify exact coordinates purely for documentation: collapsed must equal expanded
    // for toggle button, tab rows/icons, group headers, and + / chevron rows.
    let gid = TabGroupId(7);
    let make_tabs = || {
        let mut tabs = sample_tabs();
        tabs[1].group_id = Some(gid);
        tabs[2].group_id = Some(gid);
        tabs
    };
    let make_groups = || {
        vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 2,
            contains_active_tab: true,
        }]
    };
    let mut coords = Vec::new();
    for expanded in [true, false] {
        let cap = Rc::new(RefCell::new(Captured::default()));
        let mut app = RailHarness {
            tabs: make_tabs(),
            groups: make_groups(),
            expanded,
            collapsed_pinned: !expanded,
            shell: shell(),
            captured: cap.clone(),
        };
        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let c = cap.borrow();
        coords.push((
            c.toggle_button_rect,
            c.tab_rects.first().map(|(_, r)| *r).unwrap(),
            c.tab_icon_rects.first().map(|(_, r)| *r).unwrap(),
            c.group_header_canvas_rects
                .first()
                .map(|(_, r)| *r)
                .unwrap(),
            c.new_tab_rect.unwrap(),
            c.launcher_rect.unwrap(),
        ));
    }
    let e = coords[0];
    let c = coords[1];
    assert!((e.0.x - c.0.x).abs() < 0.01 && (e.0.y - c.0.y).abs() < 0.01);
    assert!((e.1.x - c.1.x).abs() < 0.01 && (e.1.y - c.1.y).abs() < 0.01);
    assert!((e.2.x - c.2.x).abs() < 0.01 && (e.2.y - c.2.y).abs() < 0.01);
    assert!((e.3.x - c.3.x).abs() < 0.01 && (e.3.y - c.3.y).abs() < 0.01);
    assert!((e.4.x - c.4.x).abs() < 0.01 && (e.4.y - c.4.y).abs() < 0.01);
    assert!((e.5.x - c.5.x).abs() < 0.01 && (e.5.y - c.5.y).abs() < 0.01);
}

#[test]
fn vertical_rail_launcher_follows_grouped_bottom_tab() {
    let gid = TabGroupId(7);
    for expanded in [true, false] {
        let cap = Rc::new(RefCell::new(Captured::default()));
        let mut g1 = make_tab(1, "API", true);
        g1.group_id = Some(gid);
        let mut g2 = make_tab(2, "DB", false);
        g2.group_id = Some(gid);
        let mut app = RailHarness {
            tabs: vec![g1, g2],
            groups: vec![TabGroupView {
                id: gid,
                name: "Prod".to_string(),
                color: TabColor::Green,
                collapsed: false,
                tab_count: 2,
                contains_active_tab: true,
            }],
            expanded,
            collapsed_pinned: !expanded,
            shell: shell(),
            captured: cap.clone(),
        };
        let mut target = Offscreen::new(900.0, 500.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let cap = cap.borrow();
        assert_eq!(cap.tab_rects.len(), 2);
        let bottom_tab = cap
            .tab_rects
            .iter()
            .map(|(_, r)| r.y + r.h)
            .fold(f32::MIN, f32::max);
        let row = cap.launcher_row_rect.expect("launcher row");
        assert!(row.y >= bottom_tab - 0.5);
        assert!(row.y - bottom_tab <= 12.0);
    }
}

#[test]
fn expanded_vertical_group_guide_bar_aligns_with_members_under_titlebar_and_scroll() {
    // Place a 38px top titlebar above the vertical rail (mirroring real Termc layout)
    // so window-global Y differs from scroll-area local Y by ~75px. The guide bar
    // must align with the group's members on frame 1, paint colored pixels right next
    // to them, and track member rows with zero double-drift when scrolled.
    let gid = TabGroupId(42);
    let mut tabs = Vec::new();
    for i in 1..=6u64 {
        tabs.push(make_tab(i, &format!("Top {i}"), i == 1));
    }
    for i in 7..=9u64 {
        let mut t = make_tab(i, &format!("Grouped {i}"), false);
        t.group_id = Some(gid);
        tabs.push(t);
    }
    for i in 10..=14u64 {
        tabs.push(make_tab(i, &format!("Bottom {i}"), false));
    }
    let groups = vec![TabGroupView {
        id: gid,
        name: "Prod".to_string(),
        color: TabColor::Green,
        collapsed: false,
        tab_count: 3,
        contains_active_tab: false,
    }];

    struct TitlebarRailHarness {
        tabs: Vec<TabItemView>,
        groups: Vec<TabGroupView>,
        shell: ShellProfile,
        captured: Rc<RefCell<Captured>>,
    }

    impl App for TitlebarRailHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().fill().children(|ui| {
                // Simulated 38px titlebar above the vertical rail.
                ui.row()
                    .w_fill()
                    .h(38)
                    .bg(ChromeColors::TITLEBAR_BG)
                    .children(|_| {});
                ui.row().w_fill().h_fill().children(|ui| {
                    let drag_ctx = TitlebarDragContext::default();
                    let out = render_vertical_rail(
                        ui,
                        &self.tabs,
                        &self.groups,
                        false,
                        true,
                        false,
                        &drag_ctx,
                        std::slice::from_ref(&self.shell),
                        &self.shell,
                        &[],
                    );
                    let mut cap = self.captured.borrow_mut();
                    cap.rail_rect = out.rail_rect;
                    cap.tab_rects = out.tab_rects;
                    cap.tab_list_rect = out.tab_list_rect;
                    cap.group_guide_bar_rects = out.group_guide_bar_rects;
                });
            });
        }
    }

    let cap = Rc::new(RefCell::new(Captured::default()));
    let mut app = TitlebarRailHarness {
        tabs,
        groups,
        shell: shell(),
        captured: cap.clone(),
    };
    let mut target = Offscreen::new(900.0, 420.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    let check_alignment = |cap: &Captured, snap: &cpui::Snapshot, label: &str| {
        let guide = cap
            .group_guide_bar_rects
            .iter()
            .find(|(id, _)| *id == gid)
            .map(|(_, r)| *r)
            .expect("guide bar rect");
        let first = cap
            .tab_rects
            .iter()
            .find(|(id, _)| *id == TabId(7))
            .map(|(_, r)| *r)
            .expect("first grouped tab");
        let last = cap
            .tab_rects
            .iter()
            .find(|(id, _)| *id == TabId(9))
            .map(|(_, r)| *r)
            .expect("last grouped tab");

        assert!(
            (guide.x - (cap.rail_rect.x + 1.0)).abs() < 0.5,
            "{label}: guide x {} expected {}",
            guide.x,
            cap.rail_rect.x + 1.0
        );
        assert!(
            (guide.y - (first.y + 2.0)).abs() < 0.5,
            "{label}: guide y {} expected {} (first member y={})",
            guide.y,
            first.y + 2.0,
            first.y
        );
        let expected_bottom = last.y + last.h - 2.0;
        assert!(
            ((guide.y + guide.h) - expected_bottom).abs() < 0.5,
            "{label}: guide bottom {} expected {}",
            guide.y + guide.h,
            expected_bottom
        );

        // Pixel check inside the visible scroll viewport: green guide pixels appear at
        // the guide bar rect right beside the grouped members.
        let list = cap.tab_list_rect.expect("tab list rect");
        let vis_top = guide.y.max(list.y);
        let vis_bottom = (guide.y + guide.h).min(list.y + list.h);
        assert!(vis_bottom > vis_top + 10.0, "{label}: guide bar visible");
        let visible_guide = Rect::new(guide.x, vis_top, guide.w, vis_bottom - vis_top);
        let green_px = count_near(snap, visible_guide, Color::hex(TabColor::Green.hex()), 25);
        assert!(
            green_px >= 20,
            "{label}: expected green guide bar pixels in {visible_guide:?}, got {green_px}"
        );
        (first.y, guide.y)
    };

    let (before_member_y, before_guide_y) =
        check_alignment(&cap.borrow(), target.snapshot(), "unscrolled");

    // Scroll the vertical tab list downward and verify the guide bar moves by the
    // exact same delta as the member tabs (zero double-drift).
    let list = cap.borrow().tab_list_rect.expect("tab list rect");
    ctx.input.pointer = Some((list.x + 80.0, list.y + 80.0));
    ctx.input.scroll = 90.0;
    ctx.frame(&mut target, &mut app);
    ctx.input.scroll = 0.0;
    ctx.frame(&mut target, &mut app);

    let (after_member_y, after_guide_y) =
        check_alignment(&cap.borrow(), target.snapshot(), "scrolled");
    let member_delta = before_member_y - after_member_y;
    let guide_delta = before_guide_y - after_guide_y;
    assert!(
        member_delta > 10.0,
        "list should have scrolled (member_delta={member_delta})"
    );
    assert!(
        (member_delta - guide_delta).abs() < 0.5,
        "guide bar scrolled by {guide_delta} vs member delta {member_delta}"
    );
}

#[test]
fn vertical_group_header_separates_chevron_and_dot_and_collapsed_badge_contrasts() {
    let gid = TabGroupId(9);
    let group_color = Color::hex(TabColor::Green.hex());
    let make_tabs = || {
        let mut t1 = make_tab(1, "API", true);
        t1.group_id = Some(gid);
        let mut t2 = make_tab(2, "DB", false);
        t2.group_id = Some(gid);
        vec![t1, t2]
    };
    let make_groups = || {
        vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 2,
            contains_active_tab: true,
        }]
    };

    // 1. Expanded group header: chevron centered on x=20 spine, dot cleanly to its right
    //    with zero overlap.
    const {
        assert!(GROUP_CHEVRON_X + GROUP_CHEVRON_SIZE + 2.0 <= GROUP_EXPANDED_DOT_X);
    }

    let e_cap = Rc::new(RefCell::new(Captured::default()));
    let (e_target, _e_ctx) =
        render_with_pointer(e_cap.clone(), make_tabs(), make_groups(), true, None);
    let e_snap = e_target.snapshot();
    let e_header = e_cap.borrow().group_header_canvas_rects[0].1;

    let chevron_rect = Rect::new(
        e_header.x + GROUP_CHEVRON_X,
        e_header.y + (e_header.h - GROUP_CHEVRON_SIZE) * 0.5,
        GROUP_CHEVRON_SIZE,
        GROUP_CHEVRON_SIZE,
    );
    assert!(
        (chevron_rect.x + chevron_rect.w * 0.5 - RAIL_ICON_SPINE_X).abs() < 0.01,
        "expanded group chevron must stay centered on x=20 spine"
    );
    let dot_rect = Rect::new(
        e_header.x + GROUP_EXPANDED_DOT_X,
        e_header.y + (e_header.h - GROUP_DOT_SIZE) * 0.5,
        GROUP_DOT_SIZE,
        GROUP_DOT_SIZE,
    );
    assert_eq!(
        count_near(e_snap, chevron_rect, group_color, 35),
        0,
        "colored dot must not overlap/cover the collapse chevron"
    );
    // The thin anti-aliased chevron glyph paints lighter neutral pixels over the dark
    // surface tint background (verify clear luminance lift above the header tint).
    let header_bg = group_surface_tint(TabColor::Green, 0.16);
    let bg_luma = (header_bg.r + header_bg.g + header_bg.b) * 255.0;
    let mut chevron_stroke_px = 0usize;
    for y in (chevron_rect.y.floor() as u32)..(chevron_rect.y + chevron_rect.h).ceil() as u32 {
        for x in (chevron_rect.x.floor() as u32)..(chevron_rect.x + chevron_rect.w).ceil() as u32 {
            let px = e_snap.pixels[(y * e_snap.width + x) as usize];
            let r = ((px >> 16) & 0xff) as f32;
            let g = ((px >> 8) & 0xff) as f32;
            let b = (px & 0xff) as f32;
            if r + g + b > bg_luma + 45.0 {
                chevron_stroke_px += 1;
            }
        }
    }
    assert!(
        chevron_stroke_px >= 6,
        "collapse chevron must be visibly painted (got {chevron_stroke_px} stroke px)"
    );
    assert!(
        count_near(e_snap, dot_rect, group_color, 35) >= 24,
        "group colored dot must be visibly painted beside the chevron"
    );

    // 2. Collapsed 40px group badge: dark surface tint background (NOT solid group_color),
    //    with a clearly contrasting saturated group_color dot and bright count text.
    let c_cap = Rc::new(RefCell::new(Captured::default()));
    let (c_target, _c_ctx) =
        render_with_pointer(c_cap.clone(), make_tabs(), make_groups(), false, None);
    let c_snap = c_target.snapshot();
    let c_badge = c_cap.borrow().group_header_canvas_rects[0].1;
    let expected_tint = group_surface_tint(TabColor::Green, 0.18);

    // Top interior strip of the badge should show the contrasting dark tint, not solid green.
    let top_strip = Rect::new(c_badge.x + 6.0, c_badge.y + 2.0, c_badge.w - 10.0, 4.0);
    assert!(
        count_near(c_snap, top_strip, expected_tint, 18) >= 40,
        "collapsed group badge background must use contrasting surface tint"
    );
    assert_eq!(
        count_near(c_snap, top_strip, group_color, 35),
        0,
        "collapsed group badge must not flood background with solid group_color"
    );
    // Center band of the badge (excluding the 3px left bar) must contain BOTH saturated
    // group_color dot pixels AND bright primary-text count pixels.
    let inner_band = Rect::new(
        c_badge.x + 5.0,
        c_badge.y + 6.0,
        c_badge.w - 7.0,
        c_badge.h - 12.0,
    );
    assert!(
        count_near(c_snap, inner_band, group_color, 35) >= 16,
        "collapsed group badge must display a visible colored dot"
    );
    assert!(
        count_near(c_snap, inner_band, ChromeColors::TEXT_PRIMARY, 65) >= 6,
        "collapsed group badge must display a visible count label"
    );
}

#[test]
fn offscreen_collapsed_vertical_group_hides_active_tab_and_renders_active_ring_in_both_rail_modes()
{
    let gid = TabGroupId(33);
    let make_tabs = |collapsed: bool| {
        let mut g1 = make_tab(1, "API", true);
        g1.group_id = Some(gid);
        g1.hidden = collapsed;
        let mut g2 = make_tab(2, "DB", false);
        g2.group_id = Some(gid);
        g2.hidden = collapsed;
        vec![g1, g2, make_tab(3, "Logs", false)]
    };

    for expanded_rail in [true, false] {
        // 1. Collapsed + contains_active_tab=true: hides ALL group members (including active)
        //    and paints crisp TEXT_PRIMARY outer ring + TAB_ACCENT left cue.
        let cap_active = Rc::new(RefCell::new(Captured::default()));
        let groups_active = vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: true,
            tab_count: 2,
            contains_active_tab: true,
        }];
        let (target_active, _ctx) = render_with_pointer(
            cap_active.clone(),
            make_tabs(true),
            groups_active,
            expanded_rail,
            None,
        );
        let ca = cap_active.borrow();
        assert_eq!(
            ca.tab_rects.len(),
            1,
            "expanded_rail={expanded_rail}: collapsed group must hide active member tab too"
        );
        assert_eq!(ca.tab_rects[0].0, TabId(3));
        let hdr = ca.group_header_canvas_rects[0].1;
        let snap_a = target_active.snapshot();
        let top_border = Rect::new(hdr.x + 6.0, hdr.y, hdr.w - 12.0, 2.0);
        let bottom_border = Rect::new(hdr.x + 6.0, hdr.bottom() - 2.0, hdr.w - 12.0, 2.0);
        let left_cue = Rect::new(hdr.x + 1.5, hdr.y + 6.0, 4.0, hdr.h - 12.0);
        assert!(
            count_near(snap_a, top_border, ChromeColors::TEXT_PRIMARY, 28) >= 12,
            "expanded_rail={expanded_rail}: collapsed active group header must paint crisp top border"
        );
        assert!(
            count_near(snap_a, bottom_border, ChromeColors::TEXT_PRIMARY, 28) >= 12,
            "expanded_rail={expanded_rail}: collapsed active group header must paint crisp bottom border"
        );
        assert!(
            count_near(snap_a, left_cue, ChromeColors::TAB_ACCENT, 28) >= 12,
            "expanded_rail={expanded_rail}: collapsed active group header must paint left active accent cue"
        );

        // 2. Collapsed + contains_active_tab=false: no bright active border or accent cue.
        let cap_inactive = Rc::new(RefCell::new(Captured::default()));
        let groups_inactive = vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: true,
            tab_count: 2,
            contains_active_tab: false,
        }];
        let (target_inactive, _ctx2) = render_with_pointer(
            cap_inactive.clone(),
            make_tabs(true),
            groups_inactive,
            expanded_rail,
            None,
        );
        let snap_i = target_inactive.snapshot();
        assert_eq!(
            count_near(snap_i, top_border, ChromeColors::TEXT_PRIMARY, 28),
            0,
            "expanded_rail={expanded_rail}: collapsed inactive group header must not paint active ring"
        );
        assert_eq!(
            count_near(snap_i, left_cue, ChromeColors::TAB_ACCENT, 28),
            0,
            "expanded_rail={expanded_rail}: collapsed inactive group header must not paint active accent cue"
        );

        // 3. Expanded + contains_active_tab=true: active tab is visible, so group header has no active ring.
        let cap_exp = Rc::new(RefCell::new(Captured::default()));
        let groups_exp = vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 2,
            contains_active_tab: true,
        }];
        let (target_exp, _ctx3) = render_with_pointer(
            cap_exp.clone(),
            make_tabs(false),
            groups_exp,
            expanded_rail,
            None,
        );
        assert_eq!(cap_exp.borrow().tab_rects.len(), 3);
        assert_eq!(
            count_near(
                target_exp.snapshot(),
                top_border,
                ChromeColors::TEXT_PRIMARY,
                28
            ),
            0,
            "expanded_rail={expanded_rail}: expanded group header must not paint collapsed-active ring"
        );
    }
}

#[test]
fn offscreen_vertical_rail_live_drag_insertion_bar_switches_between_group_color_and_neutral() {
    struct DragRailHarness {
        tabs: Vec<TabItemView>,
        groups: Vec<TabGroupView>,
        tab_rects: Vec<(TabId, Rect)>,
        group_rects: Vec<(TabGroupId, Rect)>,
        shell: ShellProfile,
    }

    impl App for DragRailHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().fill().children(|ui| {
                let drag_ctx = TitlebarDragContext {
                    prev_tab_rects: &self.tab_rects,
                    prev_group_rects: &self.group_rects,
                    ..Default::default()
                };
                let out = render_vertical_rail(
                    ui,
                    &self.tabs,
                    &self.groups,
                    false,
                    true,
                    false,
                    &drag_ctx,
                    std::slice::from_ref(&self.shell),
                    &self.shell,
                    &[],
                );
                self.tab_rects = out.tab_rects;
                self.group_rects = out.group_rects;
            });
        }
    }

    let gid = TabGroupId(5);
    let group_color = Color::hex(TabColor::Green.hex());
    let u0 = make_tab(1, "Shell", true);
    let mut g0 = make_tab(2, "API", false);
    g0.group_id = Some(gid);
    let u1 = make_tab(3, "Logs", false);

    let mut app = DragRailHarness {
        tabs: vec![u0, g0, u1],
        groups: vec![TabGroupView {
            id: gid,
            name: "Prod".to_string(),
            color: TabColor::Green,
            collapsed: false,
            tab_count: 1,
            contains_active_tab: false,
        }],
        tab_rects: Vec::new(),
        group_rects: Vec::new(),
        shell: shell(),
    };
    let mut target = Offscreen::new(400.0, 420.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    let ru0 = app.tab_rects[0].1;
    let rg0 = app.tab_rects[1].1;
    let ru1 = app.tab_rects[2].1;

    // Grab u0 and drag into bottom half of 1-tab group member g0 -> green bottom bar on g0!
    ctx.input.pointer = Some((ru0.x + 60.0, ru0.y + ru0.h * 0.5));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.pressed = false;

    ctx.input.pointer = Some((rg0.x + 60.0, rg0.y + rg0.h * 0.75));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let g0_bottom_bar = Rect::new(rg0.x + 4.0, rg0.bottom() - 3.0, rg0.w - 8.0, 4.0);
    assert!(
        count_near(target.snapshot(), g0_bottom_bar, group_color, 28) >= 40,
        "dragging into 1-tab vertical group bottom half must paint bar in group color"
    );

    // Move past g0 onto u1's top half -> immediately switches to neutral TAB_ACCENT on u1's top edge!
    ctx.input.pointer = Some((ru1.x + 60.0, ru1.y + 6.0));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let u1_top_bar = Rect::new(ru1.x + 4.0, ru1.y, ru1.w - 8.0, 4.0);
    assert!(
        count_near(target.snapshot(), u1_top_bar, ChromeColors::TAB_ACCENT, 28) >= 40,
        "moving outside vertical group into ungrouped space must switch bar to neutral TAB_ACCENT"
    );
    assert_eq!(
        count_near(target.snapshot(), u1_top_bar, group_color, 28),
        0,
        "neutral ungrouped vertical bar must not keep group color"
    );

    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut app);
}
