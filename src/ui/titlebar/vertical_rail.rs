//! Edge-style left Vertical Tabs Rail with expanded (~200px) and collapsed (~40px)
//! modes, collapsible tab groups with signature vertical group-colored left guide bars,
//! "+ New Tab" + SSH launcher dropdown, vertical drag reordering, and cross-window drop highlight.

use cpui::{Align, Color, Font, IconName, Rect, Scrollbar, Sizing, Ui};

use crate::i18n::t;
use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::tabs::{TabGroupId, TabId};
use crate::ui::titlebar::drag::{
    InsertEdge, InsertionBarAnchor, TabDragPayload, TabStripOrientation,
    compute_live_drag_feedback, resolve_in_strip_drag_target, should_detach_tab_for_mode,
};
use crate::ui::titlebar::group_pill::{
    group_pill_text_color, group_surface_tint, group_tooltip, render_group_context_menu,
};
use crate::ui::titlebar::tab_pill::{
    TabStatusBadge, micro_badge_geometry, paint_micro_status_badge, render_tab_context_menu,
};
use crate::ui::titlebar::{
    DragFeedbackMode, TabGroupView, TabItemView, TitlebarAction, TitlebarDragContext,
    WindowTargetView, launcher_menu, tab_color_label,
};
use crate::ui::{ChromeColors, truncate_for_width};

/// Expanded Edge-style vertical tab rail width in logical pixels.
pub const VERTICAL_RAIL_EXPANDED_WIDTH: f32 = 200.0;

/// Collapsed compact icon rail width in logical pixels (39px inner + 1px right border).
pub const VERTICAL_RAIL_COLLAPSED_WIDTH: f32 = 40.0;

const RAIL_HEADER_HEIGHT: f32 = 36.0;
/// Horizontal center of the 32px collapsed row card (x = 4..36) inside the rail. Every
/// icon (tab, group, launcher +, launcher chevron, and the collapse/expand toggle) is
/// centered on this single vertical spine in BOTH collapsed (40px) and expanded (200px)
/// modes so toggling the rail produces zero horizontal/vertical icon jump.
pub(crate) const RAIL_ICON_SPINE_X: f32 = 20.0;
/// Collapsed row box width (x = 4..36 inside the 40px rail).
pub(crate) const RAIL_ROW_BOX_W: f32 = 32.0;
/// Session icon geometry inside every vertical tab row: `13px` icon centered on the
/// modal x=20 spine inside the 32px row box, i.e. inset `(32 - 13) / 2 = 9.5px`.
const TAB_ICON_SIZE: f32 = 13.0;
const TAB_ICON_X: f32 = (RAIL_ROW_BOX_W - TAB_ICON_SIZE) * 0.5;
/// Collapse/expand toggle button width (matches the 32px row card at x = 4..36).
pub(crate) const RAIL_TOGGLE_BTN_W: f32 = RAIL_ROW_BOX_W;
/// Left padding of the rail header row (same in expanded and collapsed modes). The 32px
/// collapse/expand toggle button spans x = 4..36, centered on the x=20 icon spine.
pub(crate) const RAIL_HEADER_PADDING_X: f32 = RAIL_ICON_SPINE_X - RAIL_TOGGLE_BTN_W * 0.5;
const RAIL_TOGGLE_ICON_SIZE: f32 = 14.0;
const VERTICAL_TAB_ROW_HEIGHT: f32 = 32.0;
const VERTICAL_GROUP_HEADER_HEIGHT: f32 = 28.0;
/// Collapse chevron geometry in the expanded group header: 11px glyph centered on the
/// shared x=20 icon spine inside the 32px row box (`(32 - 11) / 2 = 10.5px`).
const GROUP_CHEVRON_SIZE: f32 = 11.0;
const GROUP_CHEVRON_X: f32 = (RAIL_ROW_BOX_W - GROUP_CHEVRON_SIZE) * 0.5;
/// Colored group indicator dot geometry in the expanded group header: placed cleanly to
/// the right of the collapse chevron (`10.5 + 11.0 + 4.5 = 26.0px`) so they never overlap.
const GROUP_DOT_SIZE: f32 = 8.0;
const GROUP_EXPANDED_DOT_X: f32 = GROUP_CHEVRON_X + GROUP_CHEVRON_SIZE + 4.5;
const GROUP_EXPANDED_LABEL_X: f32 = GROUP_EXPANDED_DOT_X + GROUP_DOT_SIZE + 6.0;
/// Compact 40px group badge dot and spacing before its tab count.
const GROUP_COMPACT_DOT_SIZE: f32 = 7.0;
const GROUP_COMPACT_DOT_GAP: f32 = 3.0;

/// Padding between the rail edge and the launcher rows / tab list contents (x = 4).
const RAIL_LIST_PADDING_X: f32 = 4.0;
/// Fluent/Edge-style active tab indicator bar (identical in collapsed and expanded modes):
/// 3px wide x 16px tall, vertically centered in the row, inset 1.5px from the row's left
/// edge (row-local x = 1.5..4.5) so it never clips the rounded card border and leaves
/// 5px clear breathing room before the centered x=20 icon spine (`TAB_ICON_X = 9.5`).
const ACTIVE_BAR_W: f32 = 3.0;
const ACTIVE_BAR_H: f32 = 16.0;
const ACTIVE_BAR_INSET_X: f32 = 1.5;
const ACTIVE_BAR_RADIUS: f32 = 1.5;
/// Compact icon-button width shared by the stacked "+ New Tab" row and the launcher
/// dropdown row in collapsed 40px mode (x = 4..36 inside the rail, matching tab tiles).
const RAIL_LAUNCHER_ICON_W: f32 = RAIL_ROW_BOX_W;
/// Height of each stacked launcher row (same as a vertical tab row).
const RAIL_LAUNCHER_ROW_H: f32 = 28.0;
/// Vertical gap between the "+ New Tab" row and the launcher dropdown row.
const RAIL_LAUNCHER_ROW_GAP: f32 = 3.0;
/// Vertical gap between rows in the vertical tab list. Even so row Y positions land on whole
/// pixels in both 200px and 40px rails (no 1px drift from subpixel snapping).
const RAIL_LIST_ROW_GAP: f32 = 4.0;

/// Output produced by [`render_vertical_rail`] for a single frame.
#[allow(dead_code)] // launcher rects are currently only consumed by layout tests
pub struct VerticalRailOutput {
    pub actions: Vec<TitlebarAction>,
    pub tab_rects: Vec<(TabId, Rect)>,
    pub group_rects: Vec<(TabGroupId, Rect)>,
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    pub rail_rect: Rect,
    /// Screen-space rect of the "+ New Tab" button in the rail launcher row.
    pub new_tab_button_rect: Option<Rect>,
    /// Screen-space rect of the launcher dropdown (chevron) button in the rail launcher row.
    pub launcher_button_rect: Option<Rect>,
    /// Screen-space rect of the rail launcher row (the row directly below the bottom-most tab).
    pub launcher_row_rect: Option<Rect>,
    /// Screen-space rect of the rail's scrollable tab list viewport.
    pub tab_list_rect: Option<Rect>,
    /// True while any menu hosted by the rail (launcher dropdown, tab/group right-click
    /// context menus, or any nested submenu) is open.
    pub context_menu_open: bool,
    /// Screen-space rect of the rail header collapse/expand toggle button (identical in
    /// expanded 200px and collapsed 40px modes).
    pub toggle_button_rect: Rect,
    /// Screen-space rect of the group header canvases (expanded header / compact badge).
    pub group_header_canvas_rects: Vec<(TabGroupId, Rect)>,
    /// Screen-space rect of the expanded-mode left group guide bar beside each group's members.
    pub group_guide_bar_rects: Vec<(TabGroupId, Rect)>,
    /// Screen-space icon rects drawn inside each vertical tab row, keyed by tab id.
    pub tab_icon_rects: Vec<(TabId, Rect)>,
    /// Screen-space Design A1 micro status badge rects anchored to each tab icon's
    /// bottom-right corner, keyed by tab id. Only present for abnormal / transitional
    /// states (connecting = amber, disconnected = red); missing for a normally connected
    /// tab, which is silent (no dot drawn). Same (x, y) in collapsed and expanded modes.
    pub tab_badge_rects: Vec<(TabId, Rect)>,
    /// Screen-space active indicator bar rect (3x16, vertically centered, row-local
    /// x = 1.5..4.5) for the active tab, identical in collapsed and expanded modes.
    pub active_bar_rect: Option<Rect>,
}

/// Render the Edge-style Vertical Tabs Rail (expanded 200px or compact 40px icon rail).
#[allow(clippy::too_many_arguments)]
pub fn render_vertical_rail(
    ui: &mut Ui<'_>,
    tabs: &[TabItemView],
    groups: &[TabGroupView],
    collapsed_pinned: bool,
    expanded_display: bool,
    is_overlay: bool,
    drag_ctx: &TitlebarDragContext<'_>,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
) -> VerticalRailOutput {
    let mut actions = Vec::new();
    let mut tab_rects = Vec::with_capacity(tabs.len());
    let mut group_rects = Vec::with_capacity(groups.len());
    let mut pending_tab_grab = drag_ctx.pending_tab_grab;
    let mut launcher_row_rect = None;
    let mut new_tab_button_rect = None;
    let mut launcher_button_rect = None;
    let mut tab_list_rect = None;
    let mut context_menu_open = false;
    let mut toggle_button_rect = Rect::default();
    let mut group_header_canvas_rects = Vec::with_capacity(groups.len());
    let mut group_guide_bar_rects = Vec::with_capacity(groups.len());
    let mut tab_icon_rects = Vec::with_capacity(tabs.len());
    let mut tab_badge_rects = Vec::with_capacity(tabs.len());
    let mut active_bar_rect: Option<Rect> = None;
    let rail_width = if expanded_display {
        VERTICAL_RAIL_EXPANDED_WIDTH
    } else {
        VERTICAL_RAIL_COLLAPSED_WIDTH
    };

    let visible_tabs: Vec<&TabItemView> = tabs.iter().filter(|t| !t.hidden).collect();
    let total_tab_count = tabs.len();
    let can_drag_tabs = total_tab_count > 1 || !drag_ctx.other_windows.is_empty();
    let window_size = ui.window_size();

    let active_drag = ui.drag_payload::<TabDragPayload>().cloned();
    let drag_mode = active_drag.as_ref().map(|_| {
        if drag_ctx.outgoing_merge_target {
            DragFeedbackMode::MergeIntoWindow
        } else if total_tab_count <= 1 {
            DragFeedbackMode::MoveWindow
        } else if should_detach_tab_for_mode(
            ui.pointer(),
            window_size,
            ui.drag_outside_window(),
            total_tab_count,
            TabStripOrientation::Vertical,
            rail_width,
        ) {
            DragFeedbackMode::DetachNewWindow
        } else {
            DragFeedbackMode::Reorder
        }
    });

    let in_strip_target = if drag_mode == Some(DragFeedbackMode::Reorder)
        && let Some(ref payload) = active_drag
        && let Some(pt) = ui.pointer()
    {
        resolve_in_strip_drag_target(
            payload.tab_id,
            pt,
            drag_ctx.prev_tab_rects,
            drag_ctx.prev_group_rects,
            |id| {
                visible_tabs
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.group_id)
            },
            TabStripOrientation::Vertical,
        )
    } else {
        None
    };

    let incoming_drop = drag_ctx
        .incoming_drop_slot
        .map(|slot| (slot, drag_ctx.incoming_drop_group));
    let (highlighted_group, insert_anchor, insert_color) = compute_live_drag_feedback(
        &visible_tabs,
        groups,
        incoming_drop,
        in_strip_target,
        TabStripOrientation::Vertical,
    );

    let receiving_drop = drag_ctx.incoming_drop_slot.is_some();
    let drop_accent = insert_color.unwrap_or(ChromeColors::TAB_ACCENT);
    let rail_bg = if receiving_drop {
        ChromeColors::TITLEBAR_BG.mix(drop_accent, 0.12)
    } else if is_overlay {
        ChromeColors::TITLEBAR_BG.mix(ChromeColors::TAB_ACTIVE_BG, 0.35)
    } else {
        ChromeColors::TITLEBAR_BG
    };

    let (_, rail_resp) = ui
        .row()
        .w(rail_width)
        .h_fill()
        .bg(rail_bg)
        .children_with_response(|ui| {
            ui.column().w_fill().h_fill().children(|ui| {
                // Top rail header with Collapse/Expand toggle button.
                toggle_button_rect = render_rail_header(
                    ui,
                    total_tab_count,
                    collapsed_pinned,
                    expanded_display,
                    receiving_drop,
                    &mut actions,
                );

                // Subtle 1px divider under header.
                ui.row()
                    .w_fill()
                    .h(1)
                    .bg(ChromeColors::BORDER.alpha(0.7))
                    .children(|_| {});

                // Scrollable vertical list of tab groups & tabs, followed directly on the next
                // line by the "+ New Tab" / launcher row so it always sits immediately below
                // the bottom-most tab and scrolls with the list.
                let scroll_area = ui
                    .scroll()
                    .flex_col()
                    .w_fill()
                    .h_fill()
                    .px(RAIL_LIST_PADDING_X)
                    .py(6)
                    .gap(RAIL_LIST_ROW_GAP)
                    .scrollbar(Scrollbar::Auto);
                let (_, scroll_resp) = scroll_area.children_with_response(|ui| {
                    let mut idx = 0usize;
                    let mut vis_idx = 0usize;
                    while idx < tabs.len() {
                        if let Some(gid) = tabs[idx].group_id {
                            let start = idx;
                            while idx < tabs.len() && tabs[idx].group_id == Some(gid) {
                                idx += 1;
                            }
                            let group_slice = &tabs[start..idx];
                            if let Some(group) = groups.iter().find(|g| g.id == gid) {
                                let is_drop_hovered = highlighted_group == Some(gid);
                                let insert_before_color = matches!(
                                    insert_anchor,
                                    Some(InsertionBarAnchor::BeforeGroupHeader { group_id })
                                        if group_id == gid
                                )
                                .then(|| insert_color.unwrap_or(ChromeColors::TAB_ACCENT));
                                ui.key(("vgroup", gid), |ui| {
                                    let (grect, gcanvas) = render_vertical_group_header(
                                        ui,
                                        group,
                                        expanded_display,
                                        is_drop_hovered,
                                        insert_before_color,
                                        &mut actions,
                                        &mut context_menu_open,
                                    );
                                    group_rects.push((gid, grect));
                                    group_header_canvas_rects.push((gid, gcanvas));
                                });

                                let visible_members: Vec<(usize, &TabItemView)> = group_slice
                                    .iter()
                                    .filter(|t| !t.hidden)
                                    .map(|t| {
                                        let vi = vis_idx;
                                        vis_idx += 1;
                                        (vi, t)
                                    })
                                    .collect();

                                if !visible_members.is_empty() {
                                    let group_color = Color::hex(group.color.hex());
                                    // Both modes lay the grouped member rows out identically
                                    // (same column, gap 2, no extra gutter). Wrapping the
                                    // members column in a stack lets the expanded-mode left
                                    // guide bar position itself relative to the members stack
                                    // (at rail-local x=1..4 = stack-local x=-3..0), so it
                                    // tracks member Y exactly on frame 1 and across scrolling.
                                    ui.stack().w_fill().children(|ui| {
                                        ui.column().w_fill().gap(2).children(|ui| {
                                            for (vi, tab) in &visible_members {
                                                let is_dragged = active_drag
                                                    .as_ref()
                                                    .is_some_and(|d| d.tab_id == tab.id);
                                                let insert_edge = match insert_anchor {
                                                    Some(InsertionBarAnchor::Tab {
                                                        vis_idx,
                                                        edge,
                                                    }) if vis_idx == *vi => Some(edge),
                                                    _ => None,
                                                };
                                                ui.key(("vtab", tab.id), |ui| {
                                                    let (rect, icon, badge, bar) =
                                                        render_vertical_tab_row(
                                                            ui,
                                                            tab,
                                                            total_tab_count,
                                                            can_drag_tabs,
                                                            expanded_display,
                                                            groups,
                                                            Some(group_color),
                                                            drag_ctx.other_windows,
                                                            &mut pending_tab_grab,
                                                            is_dragged,
                                                            insert_edge,
                                                            insert_color,
                                                            &mut actions,
                                                            &mut context_menu_open,
                                                        );
                                                    tab_rects.push((tab.id, rect));
                                                    tab_icon_rects.push((tab.id, icon));
                                                    if let Some(b) = badge {
                                                        tab_badge_rects.push((tab.id, b));
                                                    }
                                                    active_bar_rect = active_bar_rect.or(bar);
                                                });
                                            }
                                        });
                                        if expanded_display {
                                            let (_, guide_resp) = ui
                                                .row()
                                                .absolute()
                                                .left(-3.0)
                                                .inset_y(2)
                                                .w(3)
                                                .rounded(2)
                                                .bg(group_color)
                                                .children_with_response(|_| {});
                                            group_guide_bar_rects.push((gid, guide_resp.rect()));
                                        }
                                    });
                                }
                            }
                        } else {
                            let tab = &tabs[idx];
                            idx += 1;
                            if !tab.hidden {
                                let vi = vis_idx;
                                vis_idx += 1;
                                let is_dragged =
                                    active_drag.as_ref().is_some_and(|d| d.tab_id == tab.id);
                                let insert_edge = match insert_anchor {
                                    Some(InsertionBarAnchor::Tab { vis_idx, edge })
                                        if vis_idx == vi =>
                                    {
                                        Some(edge)
                                    }
                                    _ => None,
                                };
                                ui.key(("vtab", tab.id), |ui| {
                                    let (rect, icon, badge, bar) = render_vertical_tab_row(
                                        ui,
                                        tab,
                                        total_tab_count,
                                        can_drag_tabs,
                                        expanded_display,
                                        groups,
                                        None,
                                        drag_ctx.other_windows,
                                        &mut pending_tab_grab,
                                        is_dragged,
                                        insert_edge,
                                        insert_color,
                                        &mut actions,
                                        &mut context_menu_open,
                                    );
                                    tab_rects.push((tab.id, rect));
                                    tab_icon_rects.push((tab.id, icon));
                                    if let Some(b) = badge {
                                        tab_badge_rects.push((tab.id, b));
                                    }
                                    active_bar_rect = active_bar_rect.or(bar);
                                });
                            }
                        }
                    }

                    // Edge-style stacked launcher rows on the lines directly below the
                    // bottom-most tab item: "+ New Tab" first, then the launcher dropdown.
                    let launcher = render_rail_launcher_rows(
                        ui,
                        expanded_display,
                        available_shells,
                        default_shell,
                        ssh_profiles,
                        &mut actions,
                        &mut context_menu_open,
                    );
                    launcher_row_rect = Some(launcher.row_rect);
                    new_tab_button_rect = Some(launcher.new_tab_rect);
                    launcher_button_rect = Some(launcher.picker_rect);
                });
                tab_list_rect = Some(scroll_resp.rect());
            });

            // Right rail border (highlighted in target group/accent color when receiving a cross-window drop).
            let border_color = if receiving_drop {
                drop_accent
            } else if is_overlay {
                ChromeColors::TAB_BORDER
            } else {
                ChromeColors::BORDER
            };
            ui.row()
                .w(if receiving_drop { 2 } else { 1 })
                .h_fill()
                .bg(border_color)
                .children(|_| {});
        });

    VerticalRailOutput {
        actions,
        tab_rects,
        group_rects,
        pending_tab_grab,
        rail_rect: rail_resp.rect(),
        new_tab_button_rect,
        launcher_button_rect,
        launcher_row_rect,
        tab_list_rect,
        context_menu_open,
        toggle_button_rect,
        group_header_canvas_rects,
        group_guide_bar_rects,
        tab_icon_rects,
        tab_badge_rects,
        active_bar_rect,
    }
}

/// Renders the rail header and returns the collapse/expand toggle button's rect.
fn render_rail_header(
    ui: &mut Ui<'_>,
    tab_count: usize,
    collapsed_pinned: bool,
    expanded_display: bool,
    receiving_drop: bool,
    actions: &mut Vec<TitlebarAction>,
) -> Rect {
    let mut toggle_rect = Rect::default();
    ui.row()
        .w_fill()
        .h(RAIL_HEADER_HEIGHT)
        .px(RAIL_HEADER_PADDING_X)
        .gap(6)
        .items_center()
        .children(|ui| {
            let (icon, tip, aria) = if collapsed_pinned {
                let label = t!("titlebar.rail.expand_tab_rail");
                (IconName::CollapseRight, label.clone(), label)
            } else {
                let label = t!("titlebar.rail.collapse_tab_rail");
                (IconName::CollapseLeft, label.clone(), label)
            };
            let btn = ui
                .canvas(RAIL_TOGGLE_BTN_W as u32, 26)
                .aria_label(&aria)
                .paint(|p| {
                    let (_w, h) = p.size();
                    let hovered = p.response().hovered();
                    if hovered {
                        p.rounded(
                            Rect::new(0.0, 0.0, RAIL_TOGGLE_BTN_W, h),
                            5.0,
                            ChromeColors::WINDOW_BTN_HOVER,
                        );
                    }
                    let color = if hovered {
                        ChromeColors::TEXT_PRIMARY
                    } else if collapsed_pinned {
                        ChromeColors::TAB_ACCENT
                    } else {
                        ChromeColors::TEXT_MUTED
                    };
                    // Centered on the shared x=20 icon spine in both expanded and collapsed
                    // modes (button spans x=4..36, so the 14px icon sits at local x=9..23,
                    // screen x = 13..27, center x = 20.0).
                    p.icon(
                        icon,
                        Rect::new(
                            (RAIL_TOGGLE_BTN_W - RAIL_TOGGLE_ICON_SIZE) * 0.5,
                            (h - RAIL_TOGGLE_ICON_SIZE) * 0.5,
                            RAIL_TOGGLE_ICON_SIZE,
                            RAIL_TOGGLE_ICON_SIZE,
                        ),
                        color,
                    );
                });
            toggle_rect = btn.rect();
            ui.tooltip(&btn, &tip);
            if btn.clicked() {
                actions.push(TitlebarAction::ToggleVerticalRailCollapsed);
            }

            if expanded_display {
                ui.text(t!("titlebar.rail.tabs"))
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_MUTED);
                ui.row()
                    .px(5)
                    .py(1)
                    .rounded(4)
                    .bg(ChromeColors::TAB_INACTIVE_HOVER)
                    .children(|ui| {
                        ui.text(format_args!("{tab_count}"))
                            .text_size(10.5)
                            .text_color(ChromeColors::TEXT_MUTED);
                    });
                ui.spacer();
                if receiving_drop {
                    ui.row()
                        .px(6)
                        .py(2)
                        .rounded(4)
                        .bg(ChromeColors::TAB_ACCENT.alpha(0.2))
                        .children(|ui| {
                            ui.text(t!("titlebar.rail.drop"))
                                .text_size(10.5)
                                .text_color(ChromeColors::TAB_ACCENT);
                        });
                }
            }
        });
    toggle_rect
}

fn render_vertical_group_header(
    ui: &mut Ui<'_>,
    group: &TabGroupView,
    expanded_display: bool,
    is_drop_hovered: bool,
    insert_before_color: Option<Color>,
    actions: &mut Vec<TitlebarAction>,
    context_menu_open: &mut bool,
) -> (Rect, Rect) {
    let group_color = Color::hex(group.color.hex());
    let trimmed = group.name.trim().to_string();
    let collapsed = group.collapsed;
    let tab_count = group.tab_count;
    let contains_active_tab = group.contains_active_tab;
    let collapsed_active = collapsed && contains_active_tab;
    let aria = if trimmed.is_empty() {
        t!(
            "titlebar.group.aria_color",
            color = tab_color_label(group.color),
            count = tab_count
        )
        .into_owned()
    } else {
        t!(
            "titlebar.group.aria_named",
            name = trimmed,
            count = tab_count
        )
        .into_owned()
    };

    let row_w: Sizing = if expanded_display {
        Sizing::FILL
    } else {
        Sizing::Fixed(RAIL_ROW_BOX_W)
    };

    let mut header_resp_out = None;
    ui.stack()
        .w(row_w)
        .h(VERTICAL_GROUP_HEADER_HEIGHT)
        .children(|ui| {
            let resp = if expanded_display {
                ui.canvas(Sizing::FILL, VERTICAL_GROUP_HEADER_HEIGHT as u32)
                    .aria_label(&aria)
                    .paint(|p| {
                        let (w, h) = p.size();
                        let hovered = p.response().hovered();
                        let bg = if is_drop_hovered {
                            group_surface_tint(group.color, 0.36)
                        } else if collapsed_active {
                            if hovered {
                                group_surface_tint(group.color, 0.30)
                            } else {
                                group_surface_tint(group.color, 0.24)
                            }
                        } else if hovered {
                            group_surface_tint(group.color, 0.26)
                        } else {
                            group_surface_tint(group.color, 0.16)
                        };

                        if is_drop_hovered {
                            p.rounded(
                                Rect::new(0.0, 0.0, w, h),
                                6.0,
                                group_color.mix(ChromeColors::TEXT_PRIMARY, 0.45),
                            );
                            p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 4.5, bg);
                            p.rounded(
                                Rect::new(1.5, 3.0, 3.0, h - 6.0),
                                1.5,
                                group_color.mix(Color::hex(0xffffff), 0.25),
                            );
                        } else if collapsed_active {
                            // Crisp Edge-style active highlight border/ring + left active accent cue.
                            p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, ChromeColors::TEXT_PRIMARY);
                            p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 4.5, bg);
                            p.rounded(
                                Rect::new(2.0, (h - 14.0) * 0.5, 3.0, 14.0),
                                1.5,
                                ChromeColors::TAB_ACCENT,
                            );
                        } else {
                            p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);
                            p.rounded(Rect::new(0.0, 4.0, 3.0, h - 8.0), 1.5, group_color);
                        }

                        // Chevron (right when collapsed, down when expanded): centered on the
                        // shared x=20 icon spine inside the 32px collapsed row box (local x =
                        // 10.5..21.5, center 16.0 -> screen x = 20.0).
                        let chev = if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        };
                        p.icon(
                            chev,
                            Rect::new(
                                GROUP_CHEVRON_X,
                                (h - GROUP_CHEVRON_SIZE) * 0.5,
                                GROUP_CHEVRON_SIZE,
                                GROUP_CHEVRON_SIZE,
                            ),
                            ChromeColors::TEXT_MUTED,
                        );

                        // Crisp colored dot placed cleanly to the right of the collapse chevron
                        // (`local x = 28.0..36.0`) so chevron and dot never overlap.
                        p.rounded(
                            Rect::new(
                                GROUP_EXPANDED_DOT_X,
                                (h - GROUP_DOT_SIZE) * 0.5,
                                GROUP_DOT_SIZE,
                                GROUP_DOT_SIZE,
                            ),
                            GROUP_DOT_SIZE * 0.5,
                            group_color,
                        );

                        // Count badge on the right.
                        let count_str = tab_count.to_string();
                        let badge_font = Font::ui(10.5);
                        let cw = p.measure(badge_font, &count_str);
                        let bw = (cw + 8.0).max(18.0);
                        let bh = 16.0;
                        let bx = (w - bw - 6.0).max(GROUP_EXPANDED_LABEL_X + 12.0);
                        let by = (h - bh) * 0.5;
                        p.rounded(Rect::new(bx, by, bw, bh), 4.0, group_color.alpha(0.85));
                        p.text(
                            badge_font,
                            (bx + (bw - cw) * 0.5, by + (bh - 12.5) * 0.5),
                            &count_str,
                            group_pill_text_color(group.color),
                        );

                        // Truncated group name starting cleanly after the colored dot.
                        let label_font = Font::ui(11.5);
                        let label_x = GROUP_EXPANDED_LABEL_X;
                        let avail = (bx - label_x - 6.0).max(12.0);
                        let unnamed = t!("titlebar.group.unnamed");
                        let (display_text, label_color) = if trimmed.is_empty() {
                            (unnamed.as_ref(), ChromeColors::TEXT_MUTED)
                        } else {
                            (trimmed.as_str(), ChromeColors::TEXT_PRIMARY)
                        };
                        let label =
                            truncate_for_width(display_text, avail, |s| p.measure(label_font, s));
                        p.text(label_font, (label_x, (h - 14.0) * 0.5), &label, label_color);
                    })
            } else {
                // Compact 40px rail group badge: same 28px height as the expanded group header so
                // the group row never changes height/position when toggling the rail. Uses a
                // contrasting surface tint + left accent stripe + visible colored dot and tab count.
                ui.canvas(RAIL_ROW_BOX_W as u32, VERTICAL_GROUP_HEADER_HEIGHT as u32)
                    .aria_label(&aria)
                    .paint(|p| {
                        let (w, h) = p.size();
                        let hovered = p.response().hovered();
                        let bg = if is_drop_hovered {
                            group_surface_tint(group.color, 0.36)
                        } else if collapsed_active {
                            if hovered {
                                group_surface_tint(group.color, 0.30)
                            } else {
                                group_surface_tint(group.color, 0.24)
                            }
                        } else if hovered {
                            group_surface_tint(group.color, 0.26)
                        } else {
                            group_surface_tint(group.color, 0.18)
                        };

                        if is_drop_hovered {
                            p.rounded(
                                Rect::new(0.0, 0.0, w, h),
                                6.0,
                                group_color.mix(ChromeColors::TEXT_PRIMARY, 0.45),
                            );
                            p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 4.5, bg);
                            p.rounded(
                                Rect::new(1.5, 3.0, 3.0, h - 6.0),
                                1.5,
                                group_color.mix(Color::hex(0xffffff), 0.25),
                            );
                        } else if collapsed_active {
                            // Crisp Edge-style active highlight border/ring + left active accent cue.
                            p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, ChromeColors::TEXT_PRIMARY);
                            p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 4.5, bg);
                            p.rounded(
                                Rect::new(2.0, (h - 14.0) * 0.5, 3.0, 14.0),
                                1.5,
                                ChromeColors::TAB_ACCENT,
                            );
                        } else {
                            p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);
                            p.rounded(Rect::new(0.0, 4.0, 3.0, h - 8.0), 1.5, group_color);
                        }

                        let count_str = tab_count.to_string();
                        let count_font = Font::ui(10.5);
                        let cw = p.measure(count_font, &count_str);
                        let content_w = GROUP_COMPACT_DOT_SIZE + GROUP_COMPACT_DOT_GAP + cw;
                        let inner_left = if collapsed_active { 5.5 } else { 4.0 };
                        let inner_w = (w - inner_left - 2.0).max(0.0);
                        let start_x = inner_left + ((inner_w - content_w) * 0.5).max(0.0);
                        p.rounded(
                            Rect::new(
                                start_x,
                                (h - GROUP_COMPACT_DOT_SIZE) * 0.5,
                                GROUP_COMPACT_DOT_SIZE,
                                GROUP_COMPACT_DOT_SIZE,
                            ),
                            GROUP_COMPACT_DOT_SIZE * 0.5,
                            group_color,
                        );
                        p.text(
                            count_font,
                            (
                                start_x + GROUP_COMPACT_DOT_SIZE + GROUP_COMPACT_DOT_GAP,
                                (h - 12.5) * 0.5,
                            ),
                            &count_str,
                            ChromeColors::TEXT_PRIMARY,
                        );
                    })
            };
            header_resp_out = Some(resp);

            if let Some(bar_color) = insert_before_color {
                ui.row()
                    .absolute()
                    .inset_x(4)
                    .top(0)
                    .h(2)
                    .bg(bar_color)
                    .rounded(1)
                    .children(|_| {});
            }
        });

    let resp = header_resp_out.expect("vertical group header canvas rendered");

    if !ui.is_dragging() {
        ui.tooltip(&resp, group_tooltip(group));
    }

    if resp.clicked() {
        actions.push(TitlebarAction::ToggleGroupCollapsed(group.id));
    }

    *context_menu_open |= render_group_context_menu(ui, &resp, group, actions);

    (resp.rect(), resp.rect())
}

#[allow(clippy::too_many_arguments)]
/// Render one vertical rail tab row. Returns `(row_rect, icon_rect, badge_rect, active_bar_rect)`.
fn render_vertical_tab_row(
    ui: &mut Ui<'_>,
    tab: &TabItemView,
    tab_count: usize,
    can_drag: bool,
    expanded_display: bool,
    groups: &[TabGroupView],
    group_accent: Option<Color>,
    other_windows: &[WindowTargetView],
    pending_tab_grab: &mut Option<(TabId, (f32, f32))>,
    is_dragged: bool,
    insert_edge: Option<InsertEdge>,
    insert_color: Option<Color>,
    actions: &mut Vec<TitlebarAction>,
    context_menu_open: &mut bool,
) -> (Rect, Rect, Option<Rect>, Option<Rect>) {
    let tag_color = tab.color.map(|c| Color::hex(c.hex()));
    let tint = tag_color.or(group_accent);
    let bg = match (tab.active, tint) {
        (true, Some(tag)) => ChromeColors::TAB_ACTIVE_BG.mix(tag, 0.16),
        (true, None) => ChromeColors::TAB_ACTIVE_BG,
        (false, Some(tag)) => ChromeColors::TAB_INACTIVE_BG.mix(tag, 0.06),
        (false, None) => ChromeColors::TITLEBAR_BG,
    };
    let hover_bg = match tint {
        Some(tag) => ChromeColors::TAB_INACTIVE_HOVER.mix(tag, 0.14),
        None => ChromeColors::TAB_INACTIVE_HOVER,
    };
    // Cutout ring color under the Design A1 status dot: the row's exact surface color,
    // which becomes `hover_bg` while an inactive row is hovered (active rows never change bg).
    let badge_surface_bg = |hovered: bool| {
        if !tab.active && hovered { hover_bg } else { bg }
    };
    let border_color = match (tab.active, tint) {
        (true, Some(tag)) => ChromeColors::TAB_BORDER.mix(tag, 0.45),
        (true, None) => ChromeColors::TAB_BORDER,
        (false, _) => Color::hex(0x000000).alpha(0.0),
    };
    let status = TabStatusBadge::from_tab(tab);
    // Disconnected / exited tabs dim their icon and title text slightly.
    let text_color = status.style_icon_color(if tab.active {
        ChromeColors::TEXT_PRIMARY
    } else {
        ChromeColors::TEXT_MUTED
    });
    let session_icon = if tab.is_ssh {
        IconName::Lock
    } else {
        IconName::Terminal
    };

    let mut tab_clicked = false;
    let mut middle_clicked = false;
    let mut close_clicked = false;
    let mut body_resp_out = None;
    // Screen-space rect of the session icon inside the row body (identical in expanded and
    // collapsed modes so the icon never jumps when toggling the rail).
    let mut icon_rect_out = Rect::default();
    // Screen-space rect of the Design A1 micro status badge anchored to the icon's
    // bottom-right corner (same coordinates in both modes). `None` for a normally
    // connected/alive tab, which is silent (no dot drawn at all).
    let mut badge_rect_out: Option<Rect> = None;
    // Screen-space rect of the Fluent-style active blue indicator bar (3x16, vertically
    // centered, row-local x=1.5..4.5) — identical in both modes.
    let mut active_bar_rect_out: Option<Rect> = None;

    let row_w: Sizing = if expanded_display {
        Sizing::FILL
    } else {
        Sizing::Fixed(RAIL_ROW_BOX_W)
    };

    let (_, row_resp) = ui
        .stack()
        .w(row_w)
        .h(VERTICAL_TAB_ROW_HEIGHT)
        .children_with_response(|ui| {
            let row_box = ui
                .row()
                .fill()
                .bg(bg)
                .border(1, border_color)
                .rounded(6)
                .overflow_hidden()
                .items_center()
                .hover(|s| if tab.active { s } else { s.bg(hover_bg) });
            let row_box = if is_dragged {
                row_box.opacity(0.42).border_dashed()
            } else {
                row_box
            };

            let (_, box_resp) = row_box.children_with_response(|ui| {
                // Left accent stripe (active tab highlight, or group/color marker in compact rail).
                let left_bar = if tab.active {
                    Some(
                        tag_color
                            .or(group_accent)
                            .unwrap_or(ChromeColors::TAB_ACCENT),
                    )
                } else if !expanded_display {
                    group_accent.or(tag_color)
                } else {
                    None
                };
                // The accent stripe is drawn as a passive overlay so it never shifts the tab
                // body/icon (keeps the exact same icon x in both expanded and collapsed modes).
                let bar_overlay = left_bar.map(|bar_color| (bar_color, tab.id));

                if expanded_display {
                    let body_resp = ui
                        .canvas(Sizing::FILL, VERTICAL_TAB_ROW_HEIGHT as u32)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            let icon_rect = Rect::new(
                                TAB_ICON_X,
                                (h - TAB_ICON_SIZE) * 0.5,
                                TAB_ICON_SIZE,
                                TAB_ICON_SIZE,
                            );
                            let icon_color = status.style_icon_color(if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            });
                            p.icon(session_icon, icon_rect, icon_color);
                            // Design A1 micro status badge anchored to the icon's bottom-right
                            // corner (silent when online; amber for connecting, red for
                            // disconnected with dimmed icon/text). Replaces the old standalone
                            // status dot column.
                            paint_micro_status_badge(
                                p,
                                icon_rect,
                                badge_surface_bg(p.response().hovered()),
                                status,
                            );

                            let mut text_x = TAB_ICON_X + TAB_ICON_SIZE + 8.0;
                            if let Some(c) = tag_color {
                                p.rounded(Rect::new(text_x, (h - 7.0) * 0.5, 7.0, 7.0), 3.5, c);
                                text_x += 11.0;
                            }

                            let font = Font::ui(12.0);
                            let avail = (w - text_x - 2.0).max(12.0);
                            let label =
                                truncate_for_width(&tab.title, avail, |s| p.measure(font, s));
                            p.text(font, (text_x, (h - 15.0) * 0.5), &label, text_color);
                        });

                    let body_rect = body_resp.rect();
                    icon_rect_out = Rect::new(
                        body_rect.x + TAB_ICON_X,
                        body_rect.y + (body_rect.h - TAB_ICON_SIZE) * 0.5,
                        TAB_ICON_SIZE,
                        TAB_ICON_SIZE,
                    );
                    badge_rect_out = status
                        .shows_badge()
                        .then(|| micro_badge_geometry(icon_rect_out).0);

                    if !ui.is_dragging() {
                        ui.tooltip(&body_resp, format_args!("{} — {}", tab.title, tab.detail));
                    }
                    if body_resp.pressed()
                        && ui.input().pressed
                        && let Some(pt) = ui.pointer()
                    {
                        *pending_tab_grab = Some((tab.id, pt));
                    }
                    if can_drag {
                        attach_vertical_drag_source(ui, &body_resp, tab, *pending_tab_grab);
                    }
                    if body_resp.clicked() {
                        tab_clicked = true;
                    }
                    if body_resp.middle_clicked() {
                        middle_clicked = true;
                    }
                    let row_hovered = body_resp.hovered();
                    body_resp_out = Some(body_resp);

                    // Hover / active close button (`×`).
                    ui.row().pr(4).items_center().children(|ui| {
                        let close_label = t!("titlebar.close_tab");
                        let close_resp = ui.canvas(20, 20).aria_label(&close_label).paint(|p| {
                            let hovered = p.response().hovered();
                            let visible = tab.active || row_hovered || hovered;
                            if !visible {
                                return;
                            }
                            if hovered {
                                p.rounded(
                                    Rect::new(0.0, 0.0, 20.0, 20.0),
                                    4.0,
                                    ChromeColors::WINDOW_BTN_HOVER,
                                );
                            }
                            let color = if hovered {
                                ChromeColors::TEXT_PRIMARY
                            } else if tab.active {
                                ChromeColors::TEXT_MUTED
                            } else {
                                ChromeColors::TEXT_MUTED.alpha(0.75)
                            };
                            p.icon(IconName::Close, Rect::new(4.0, 4.0, 12.0, 12.0), color);
                        });
                        if close_resp.clicked() {
                            close_clicked = true;
                        }
                    });
                } else {
                    // Compact 40px icon tile.
                    let body_resp = ui
                        .canvas(Sizing::FILL, VERTICAL_TAB_ROW_HEIGHT as u32)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (_w, h) = p.size();
                            let icon_rect = Rect::new(
                                TAB_ICON_X,
                                (h - TAB_ICON_SIZE) * 0.5,
                                TAB_ICON_SIZE,
                                TAB_ICON_SIZE,
                            );
                            let icon_color = status.style_icon_color(if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            });
                            // Same icon geometry as the expanded 200px row: the icon stays at the
                            // exact same (x, y) when the rail is expanded or collapsed.
                            p.icon(session_icon, icon_rect, icon_color);
                            // Same Design A1 micro status badge anchored to the icon's
                            // bottom-right corner at the exact same (x, y) as expanded mode
                            // (silent when online).
                            paint_micro_status_badge(
                                p,
                                icon_rect,
                                badge_surface_bg(p.response().hovered()),
                                status,
                            );
                        });

                    let body_rect = body_resp.rect();
                    icon_rect_out = Rect::new(
                        body_rect.x + TAB_ICON_X,
                        body_rect.y + (body_rect.h - TAB_ICON_SIZE) * 0.5,
                        TAB_ICON_SIZE,
                        TAB_ICON_SIZE,
                    );
                    badge_rect_out = status
                        .shows_badge()
                        .then(|| micro_badge_geometry(icon_rect_out).0);

                    if !ui.is_dragging() {
                        ui.tooltip(&body_resp, format_args!("{} — {}", tab.title, tab.detail));
                    }
                    if body_resp.pressed()
                        && ui.input().pressed
                        && let Some(pt) = ui.pointer()
                    {
                        *pending_tab_grab = Some((tab.id, pt));
                    }
                    if can_drag {
                        attach_vertical_drag_source(ui, &body_resp, tab, *pending_tab_grab);
                    }
                    if body_resp.clicked() {
                        tab_clicked = true;
                    }
                    if body_resp.middle_clicked() {
                        middle_clicked = true;
                    }
                    body_resp_out = Some(body_resp);
                }

                if let Some((bar_color, _)) = bar_overlay {
                    // Fluent/Edge-style active indicator bar: 3px wide x 16px tall, vertically
                    // centered, row-local x = 1.5..4.5 (never clips the card radius and stays
                    // 5px clear of the centered x=20 icon spine). Identical in both modes.
                    ui.stack()
                        .absolute()
                        .left(ACTIVE_BAR_INSET_X)
                        .top((VERTICAL_TAB_ROW_HEIGHT - ACTIVE_BAR_H) * 0.5)
                        .children(|ui| {
                            ui.row()
                                .w(ACTIVE_BAR_W.round() as u32)
                                .h(ACTIVE_BAR_H.round() as u32)
                                .rounded(ACTIVE_BAR_RADIUS)
                                .bg(bar_color)
                                .children(|_| {});
                        });
                }
            });
            let _ = box_resp;

            // Horizontal 2px reorder / cross-window drop insertion bar overlay.
            let bar_color = insert_color.unwrap_or(ChromeColors::TAB_ACCENT);
            match insert_edge {
                Some(InsertEdge::Top) => {
                    ui.row()
                        .absolute()
                        .inset_x(4)
                        .top(0)
                        .h(2)
                        .bg(bar_color)
                        .rounded(1)
                        .children(|_| {});
                }
                Some(InsertEdge::Bottom) => {
                    ui.row()
                        .absolute()
                        .inset_x(4)
                        .bottom(0)
                        .h(2)
                        .bg(bar_color)
                        .rounded(1)
                        .children(|_| {});
                }
                _ => {}
            }
        });

    if let Some(body_resp) = body_resp_out {
        *context_menu_open |= render_tab_context_menu(
            ui,
            &body_resp,
            tab,
            tab_count,
            groups,
            other_windows,
            actions,
        );
    }

    let row_rect_final = row_resp.rect();
    if active_bar_rect_out.is_none() && tab.active {
        active_bar_rect_out = Some(Rect::new(
            row_rect_final.x + ACTIVE_BAR_INSET_X,
            row_rect_final.y + (row_rect_final.h - ACTIVE_BAR_H) * 0.5,
            ACTIVE_BAR_W,
            ACTIVE_BAR_H,
        ));
    }

    if close_clicked || middle_clicked {
        actions.push(TitlebarAction::CloseTab(tab.id));
    } else if tab_clicked {
        actions.push(TitlebarAction::SelectTab(tab.id));
    }

    (
        row_rect_final,
        icon_rect_out,
        badge_rect_out,
        active_bar_rect_out,
    )
}

fn attach_vertical_drag_source(
    ui: &mut Ui<'_>,
    body_resp: &cpui::Response,
    tab: &TabItemView,
    pending_tab_grab: Option<(TabId, (f32, f32))>,
) {
    let drag_id = tab.id;
    let drag_title = tab.title.clone();
    let drag_color = tab.color;
    let body_rect = body_resp.rect();
    let fallback_grab = (
        body_rect.x + body_rect.w * 0.5,
        body_rect.y + body_rect.h * 0.5,
    );
    let grab_offset = pending_tab_grab
        .filter(|(id, _)| *id == tab.id)
        .map_or(fallback_grab, |(_, pt)| pt);
    ui.drag_source(body_resp, move || TabDragPayload {
        tab_id: drag_id,
        title: drag_title,
        color: drag_color,
        grab_offset,
    });
}

/// Screen-space rects captured from [`render_rail_launcher_rows`].
#[allow(dead_code)] // currently only consumed by layout tests
struct RailLauncherRects {
    row_rect: Rect,
    new_tab_rect: Rect,
    picker_rect: Rect,
}

/// Render the Edge-style stacked launcher rows directly below the bottom-most vertical tab:
///
/// - Row 1: "+ New Tab" — compact 32px icon button in collapsed 40px mode (x = 4..36,
///   matching the compact tab tiles); full-width bar in expanded 200px mode showing the
///   `+` icon at the same left X plus a "New Tab" label.
/// - Row 2: launcher dropdown (chevron) — compact 32px icon button at the exact same
///   horizontal alignment in collapsed mode; full-width bar directly beneath row 1 in
///   expanded mode showing the chevron at the same left X plus a concise label.
///
/// Both rows keep the icon at the same left X in both modes, so expanding/collapsing
/// widens the bars without any horizontal icon jump or overflow past the 40px rail.
fn render_rail_launcher_rows(
    ui: &mut Ui<'_>,
    expanded_display: bool,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
    actions: &mut Vec<TitlebarAction>,
    context_menu_open: &mut bool,
) -> RailLauncherRects {
    let mut new_tab_rect = Rect::default();
    let mut picker_rect = Rect::default();
    let button_w = if expanded_display {
        Sizing::FILL
    } else {
        Sizing::Fixed(RAIL_LAUNCHER_ICON_W)
    };
    // Left inset of the 13px launcher icon inside each row: centered inside the 32px row box
    // ((32 - 13) / 2 = 9.5px) in BOTH modes, which puts the icon center on the shared
    // x = 20.0 icon spine (4 + 9.5 + 6.5 = 20.0) exactly like the tab rows.
    const ICON_INSET_X: f32 = (RAIL_ROW_BOX_W - 13.0) * 0.5;
    // Expanded-mode label starts 8px after the icon's right edge (9.5 + 13 + 8 = 30.5).
    const LABEL_X: f32 = ICON_INSET_X + 13.0 + 8.0;

    let (_, column_resp) = ui
        .column()
        .w_fill()
        .gap(RAIL_LAUNCHER_ROW_GAP)
        .children_with_response(|ui| {
            // Row 1: "+ New Tab".
            let new_tab_label = t!("titlebar.new_tab");
            let new_tab = ui
                .canvas(button_w, RAIL_LAUNCHER_ROW_H as u32)
                .aria_label(&new_tab_label)
                .paint(|p| {
                    let (w, h) = p.size();
                    let hovered = p.response().hovered();
                    let bg = if hovered {
                        ChromeColors::TAB_INACTIVE_HOVER
                    } else {
                        ChromeColors::TAB_INACTIVE_BG
                    };
                    p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);
                    let fg = if hovered {
                        ChromeColors::TEXT_PRIMARY
                    } else {
                        ChromeColors::TEXT_MUTED
                    };
                    let icon_size = 13.0;
                    p.icon(
                        IconName::Plus,
                        Rect::new(ICON_INSET_X, (h - icon_size) * 0.5, icon_size, icon_size),
                        fg,
                    );
                    if expanded_display {
                        let font = Font::ui(12.0);
                        let avail = (w - LABEL_X - 8.0).max(12.0);
                        let label =
                            truncate_for_width(&new_tab_label, avail, |s| p.measure(font, s));
                        p.text(font, (LABEL_X, (h - 15.0) * 0.5), &label, fg);
                    }
                });
            new_tab_rect = new_tab.rect();
            ui.tooltip(
                &new_tab,
                t!(
                    "titlebar.new_shell_tooltip",
                    shell = default_shell.display_name().as_ref()
                ),
            );
            if new_tab.clicked() {
                actions.push(TitlebarAction::NewDefaultTab);
            }

            // Row 2: launcher dropdown (shell / SSH profiles).
            let picker_label = t!("titlebar.rail.select_shell_or_ssh_profile");
            let session_label = t!("titlebar.rail.new_session");
            let picker = ui
                .canvas(button_w, RAIL_LAUNCHER_ROW_H as u32)
                .aria_label(&picker_label)
                .paint(|p| {
                    let (w, h) = p.size();
                    let hovered = p.response().hovered();
                    let bg = if hovered {
                        ChromeColors::TAB_INACTIVE_HOVER
                    } else {
                        ChromeColors::TAB_INACTIVE_BG
                    };
                    p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);
                    let fg = if hovered {
                        ChromeColors::TEXT_PRIMARY
                    } else {
                        ChromeColors::TEXT_MUTED
                    };
                    let icon_size = 13.0;
                    p.icon(
                        IconName::ChevronDown,
                        Rect::new(ICON_INSET_X, (h - icon_size) * 0.5, icon_size, icon_size),
                        fg,
                    );
                    if expanded_display {
                        let font = Font::ui(12.0);
                        let avail = (w - LABEL_X - 8.0).max(12.0);
                        let label =
                            truncate_for_width(&session_label, avail, |s| p.measure(font, s));
                        p.text(font, (LABEL_X, (h - 15.0) * 0.5), &label, fg);
                    }
                });
            picker_rect = picker.rect();
            ui.tooltip(
                &picker,
                t!("titlebar.rail.new_tab_with_shell_or_ssh_tooltip"),
            );
            // Always open downward from the trigger's start so the menu never covers the
            // chevron row itself in either rail mode.
            let dropdown_open = ui
                .dropdown_menu(&picker)
                .side(cpui::Side::Bottom)
                .align(Align::Start)
                .children(|ui| {
                    launcher_menu::render_launcher_dropdown(
                        ui,
                        available_shells,
                        default_shell,
                        ssh_profiles,
                        actions,
                    );
                })
                .is_some();
            *context_menu_open |= dropdown_open;
        });

    RailLauncherRects {
        row_rect: column_resp.rect(),
        new_tab_rect,
        picker_rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use cpui::{App, Context, Offscreen, Theme};

    use crate::tabs::TabColor;
    use crate::ui::titlebar::tab_pill::{
        MICRO_BADGE_DIAMETER, MICRO_BADGE_RING, TabPillDragVisual,
    };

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

            let click = |ctx: &mut Context,
                         target: &mut Offscreen,
                         app: &mut RailHarness,
                         x: f32,
                         y: f32| {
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
        for ((e_id, e_icon), (c_id, c_icon)) in e.tab_icon_rects.iter().zip(c.tab_icon_rects.iter())
        {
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
            let (target, _ctx) =
                render_with_pointer(cap.clone(), make_tabs(), vec![], expanded, None);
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
                    (expected_ring.w - (MICRO_BADGE_DIAMETER + 2.0 * MICRO_BADGE_RING)).abs()
                        < 0.01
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
            for x in
                (chevron_rect.x.floor() as u32)..(chevron_rect.x + chevron_rect.w).ceil() as u32
            {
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
}
