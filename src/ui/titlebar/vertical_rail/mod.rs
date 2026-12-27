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
pub struct VerticalRailOutput {
    pub actions: Vec<TitlebarAction>,
    pub tab_rects: Vec<(TabId, Rect)>,
    pub group_rects: Vec<(TabGroupId, Rect)>,
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    pub rail_rect: Rect,
    /// Screen-space rect of the "+ New Tab" button in the rail launcher row.
    #[cfg(test)]
    pub new_tab_button_rect: Option<Rect>,
    /// Screen-space rect of the launcher dropdown (chevron) button in the rail launcher row.
    #[cfg(test)]
    pub launcher_button_rect: Option<Rect>,
    /// Screen-space rect of the rail launcher row (the row directly below the bottom-most tab).
    #[cfg(test)]
    pub launcher_row_rect: Option<Rect>,
    /// Screen-space rect of the rail's scrollable tab list viewport.
    #[cfg(test)]
    pub tab_list_rect: Option<Rect>,
    /// True while any menu hosted by the rail (launcher dropdown, tab/group right-click
    /// context menus, or any nested submenu) is open.
    pub context_menu_open: bool,
    /// Screen-space rect of the rail header collapse/expand toggle button (identical in
    /// expanded 200px and collapsed 40px modes).
    #[cfg(test)]
    pub toggle_button_rect: Rect,
    /// Screen-space rect of the group header canvases (expanded header / compact badge).
    #[cfg(test)]
    pub group_header_canvas_rects: Vec<(TabGroupId, Rect)>,
    /// Screen-space rect of the expanded-mode left group guide bar beside each group's members.
    #[cfg(test)]
    pub group_guide_bar_rects: Vec<(TabGroupId, Rect)>,
    /// Screen-space icon rects drawn inside each vertical tab row, keyed by tab id.
    #[cfg(test)]
    pub tab_icon_rects: Vec<(TabId, Rect)>,
    /// Screen-space Design A1 micro status badge rects anchored to each tab icon's
    /// bottom-right corner, keyed by tab id. Only present for abnormal / transitional
    /// states (connecting = amber, disconnected = red); missing for a normally connected
    /// tab, which is silent (no dot drawn). Same (x, y) in collapsed and expanded modes.
    #[cfg(test)]
    pub tab_badge_rects: Vec<(TabId, Rect)>,
    /// Screen-space active indicator bar rect (3x16, vertically centered, row-local
    /// x = 1.5..4.5) for the active tab, identical in collapsed and expanded modes.
    #[cfg(test)]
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
    #[cfg(test)]
    let mut launcher_row_rect = None;
    let mut new_tab_button_rect = None;
    let mut launcher_button_rect = None;
    #[cfg(test)]
    let mut tab_list_rect = None;
    let mut context_menu_open = false;
    let mut toggle_button_rect = Rect::default();
    #[cfg(test)]
    let mut group_header_canvas_rects = Vec::with_capacity(groups.len());
    #[cfg(test)]
    let mut group_guide_bar_rects = Vec::with_capacity(groups.len());
    #[cfg(test)]
    let mut tab_icon_rects = Vec::with_capacity(tabs.len());
    #[cfg(test)]
    let mut tab_badge_rects = Vec::with_capacity(tabs.len());
    #[cfg(test)]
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
                                    #[cfg(test)]
                                    group_header_canvas_rects.push((gid, gcanvas));
                                    #[cfg(not(test))]
                                    let _ = gcanvas;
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
                                                    #[cfg(test)]
                                                    {
                                                        tab_icon_rects.push((tab.id, icon));
                                                        if let Some(b) = badge {
                                                            tab_badge_rects.push((tab.id, b));
                                                        }
                                                        active_bar_rect = active_bar_rect.or(bar);
                                                    }
                                                    #[cfg(not(test))]
                                                    let _ = (icon, badge, bar);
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
                                            #[cfg(test)]
                                            group_guide_bar_rects.push((gid, guide_resp.rect()));
                                            #[cfg(not(test))]
                                            let _ = guide_resp;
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
                                    #[cfg(test)]
                                    {
                                        tab_icon_rects.push((tab.id, icon));
                                        if let Some(b) = badge {
                                            tab_badge_rects.push((tab.id, b));
                                        }
                                        active_bar_rect = active_bar_rect.or(bar);
                                    }
                                    #[cfg(not(test))]
                                    let _ = (icon, badge, bar);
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
                    #[cfg(test)]
                    {
                        launcher_row_rect = Some(launcher.row_rect);
                    }
                    new_tab_button_rect = Some(launcher.new_tab_rect);
                    launcher_button_rect = Some(launcher.picker_rect);
                });
                #[cfg(test)]
                {
                    tab_list_rect = Some(scroll_resp.rect());
                }
                #[cfg(not(test))]
                let _ = scroll_resp;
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

    #[cfg(not(test))]
    let _ = (
        new_tab_button_rect,
        launcher_button_rect,
        toggle_button_rect,
    );

    VerticalRailOutput {
        actions,
        tab_rects,
        group_rects,
        pending_tab_grab,
        rail_rect: rail_resp.rect(),
        #[cfg(test)]
        new_tab_button_rect,
        #[cfg(test)]
        launcher_button_rect,
        #[cfg(test)]
        launcher_row_rect,
        #[cfg(test)]
        tab_list_rect,
        context_menu_open,
        #[cfg(test)]
        toggle_button_rect,
        #[cfg(test)]
        group_header_canvas_rects,
        #[cfg(test)]
        group_guide_bar_rects,
        #[cfg(test)]
        tab_icon_rects,
        #[cfg(test)]
        tab_badge_rects,
        #[cfg(test)]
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
                                group_color.mix(ChromeColors::WHITE, 0.25),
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
                                group_color.mix(ChromeColors::WHITE, 0.25),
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
        (false, _) => ChromeColors::TRANSPARENT,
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
struct RailLauncherRects {
    #[cfg(test)]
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

    #[cfg(not(test))]
    let _ = column_resp;

    RailLauncherRects {
        #[cfg(test)]
        row_rect: column_resp.rect(),
        new_tab_rect,
        picker_rect,
    }
}

#[cfg(test)]
mod tests;
