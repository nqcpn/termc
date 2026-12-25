//! Edge-style left Vertical Tabs Rail with expanded (~220px) and collapsed (~48px)
//! modes, collapsible tab groups with signature vertical group-colored left guide bars,
//! "+ New Tab" + SSH launcher dropdown, vertical drag reordering, and cross-window drop highlight.

use cpui::{Align, Color, Font, IconName, Rect, Scrollbar, Sizing, Ui};

use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::tabs::{TabGroupId, TabId};
use crate::ui::titlebar::drag::{
    InsertEdge, TabDragPayload, TabStripOrientation, compute_vertical_insert_slot,
    hit_test_group_header, incoming_row_insert_edge, row_insert_edge, should_detach_tab_for_mode,
};
use crate::ui::titlebar::group_pill::{
    group_pill_text_color, group_surface_tint, render_group_context_menu,
};
use crate::ui::titlebar::tab_pill::render_tab_context_menu;
use crate::ui::titlebar::{
    DragFeedbackMode, TabGroupView, TabItemView, TitlebarAction, TitlebarDragContext,
    WindowTargetView, launcher_menu,
};
use crate::ui::{ChromeColors, truncate_for_width};

/// Expanded Edge-style vertical tab rail width in logical pixels.
pub const VERTICAL_RAIL_EXPANDED_WIDTH: f32 = 220.0;

/// Collapsed compact icon rail width in logical pixels.
pub const VERTICAL_RAIL_COLLAPSED_WIDTH: f32 = 48.0;

const RAIL_HEADER_HEIGHT: f32 = 36.0;
/// Session icon geometry inside every vertical tab row (identical in expanded 220px and
/// collapsed 48px modes so the tab icon never jumps when toggling the rail).
const TAB_ICON_X: f32 = 7.0;
const TAB_ICON_SIZE: f32 = 13.0;
/// Left padding of the rail header row. Kept identical in expanded (220px) and collapsed
/// (48px) modes so the collapse/expand toggle button and its icon stay at the exact same
/// (x, y) position when toggling.
const RAIL_HEADER_PADDING_X: f32 = 8.0;
const VERTICAL_TAB_ROW_HEIGHT: f32 = 32.0;
const VERTICAL_GROUP_HEADER_HEIGHT: f32 = 28.0;

/// Padding between the rail edge and the launcher rows / tab list contents.
const RAIL_LIST_PADDING_X: f32 = 6.0;
/// Compact icon-button width shared by the stacked "+ New Tab" row and the launcher
/// dropdown row in collapsed 48px mode (x = 6..42 inside the rail, matching tab tiles).
const RAIL_LAUNCHER_ICON_W: f32 = 36.0;
/// Height of each stacked launcher row (same as a vertical tab row).
const RAIL_LAUNCHER_ROW_H: f32 = 28.0;
/// Vertical gap between the "+ New Tab" row and the launcher dropdown row.
const RAIL_LAUNCHER_ROW_GAP: f32 = 3.0;
/// Vertical gap between rows in the vertical tab list. Even so row Y positions land on whole
/// pixels in both 220px and 48px rails (no 1px drift from subpixel snapping).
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
    /// True while any tab/group right-click context menu in the rail is open.
    pub context_menu_open: bool,
    /// Screen-space rect of the rail header collapse/expand toggle button (identical in
    /// expanded 220px and collapsed 48px modes).
    pub toggle_button_rect: Rect,
    /// Screen-space rect of the group header canvases (expanded header / compact badge).
    pub group_header_canvas_rects: Vec<(TabGroupId, Rect)>,
    /// Screen-space icon rects drawn inside each vertical tab row, keyed by tab id.
    pub tab_icon_rects: Vec<(TabId, Rect)>,
}

/// Render the Edge-style Vertical Tabs Rail (expanded 220px or compact 48px icon rail).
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
    let mut tab_icon_rects = Vec::with_capacity(tabs.len());
    let rail_width = if expanded_display {
        VERTICAL_RAIL_EXPANDED_WIDTH
    } else {
        VERTICAL_RAIL_COLLAPSED_WIDTH
    };

    let visible_tabs: Vec<&TabItemView> = tabs.iter().filter(|t| !t.hidden).collect();
    let visible_count = visible_tabs.len();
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

    let drag_hovered_group = if drag_mode == Some(DragFeedbackMode::Reorder)
        && let Some(pt) = ui.pointer()
    {
        hit_test_group_header(pt, drag_ctx.prev_group_rects)
    } else {
        None
    };

    let reorder_preview = if drag_mode == Some(DragFeedbackMode::Reorder)
        && drag_hovered_group.is_none()
        && let Some(ref payload) = active_drag
        && let Some((_, py)) = ui.pointer()
        && let Some(from) = visible_tabs.iter().position(|t| t.id == payload.tab_id)
    {
        let slot = compute_vertical_insert_slot(py, drag_ctx.prev_tab_rects);
        Some((from, slot))
    } else {
        None
    };

    let receiving_drop = drag_ctx.incoming_drop_slot.is_some();
    let rail_bg = if receiving_drop {
        ChromeColors::TITLEBAR_BG.mix(ChromeColors::TAB_ACCENT, 0.12)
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
                                let is_drop_hovered = drag_hovered_group == Some(gid);
                                ui.key(("vgroup", gid), |ui| {
                                    let (grect, gcanvas) = render_vertical_group_header(
                                        ui,
                                        group,
                                        expanded_display,
                                        is_drop_hovered,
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
                                    // (same column, gap 2, no extra gutter). In the expanded
                                    // 220px rail the signature Edge group guide bar is drawn
                                    // afterwards as a passive overlay at the rail's left edge,
                                    // so grouped rows keep the exact same (x, y) as collapsed
                                    // and as ungrouped rows.
                                    let (_, members_resp) =
                                        ui.column().w_fill().gap(2).children_with_response(|ui| {
                                            for (vi, tab) in &visible_members {
                                                let is_dragged = active_drag
                                                    .as_ref()
                                                    .is_some_and(|d| d.tab_id == tab.id);
                                                let insert_edge = compute_vertical_insert_edge(
                                                    *vi,
                                                    visible_count,
                                                    drag_ctx.incoming_drop_slot,
                                                    reorder_preview,
                                                );
                                                ui.key(("vtab", tab.id), |ui| {
                                                    let (rect, icon) = render_vertical_tab_row(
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
                                                        &mut actions,
                                                        &mut context_menu_open,
                                                    );
                                                    tab_rects.push((tab.id, rect));
                                                    tab_icon_rects.push((tab.id, icon));
                                                });
                                            }
                                        });
                                    if expanded_display {
                                        let mrect = members_resp.rect();
                                        let guide_y = mrect.y + 2.0;
                                        let guide_h = (mrect.h - 4.0).max(1.0);
                                        ui.stack().absolute().left(1.0).top(guide_y).children(
                                            |ui| {
                                                ui.row()
                                                    .w(3)
                                                    .h(guide_h)
                                                    .rounded(2)
                                                    .bg(group_color)
                                                    .children(|_| {});
                                            },
                                        );
                                    }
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
                                let insert_edge = compute_vertical_insert_edge(
                                    vi,
                                    visible_count,
                                    drag_ctx.incoming_drop_slot,
                                    reorder_preview,
                                );
                                ui.key(("vtab", tab.id), |ui| {
                                    let (rect, icon) = render_vertical_tab_row(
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
                                        &mut actions,
                                        &mut context_menu_open,
                                    );
                                    tab_rects.push((tab.id, rect));
                                    tab_icon_rects.push((tab.id, icon));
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
                    );
                    launcher_row_rect = Some(launcher.row_rect);
                    new_tab_button_rect = Some(launcher.new_tab_rect);
                    launcher_button_rect = Some(launcher.picker_rect);
                });
                tab_list_rect = Some(scroll_resp.rect());
            });

            // Right rail border (highlighted in accent color when receiving a cross-window drop).
            let border_color = if receiving_drop {
                ChromeColors::TAB_ACCENT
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
        tab_icon_rects,
    }
}

fn compute_vertical_insert_edge(
    vis_idx: usize,
    visible_count: usize,
    incoming_drop_slot: Option<usize>,
    reorder_preview: Option<(usize, usize)>,
) -> Option<InsertEdge> {
    incoming_drop_slot
        .and_then(|slot| incoming_row_insert_edge(vis_idx, slot, visible_count))
        .or_else(|| {
            reorder_preview
                .and_then(|(from, slot)| row_insert_edge(vis_idx, from, slot, visible_count))
        })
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
                (
                    IconName::CollapseRight,
                    "Expand Tab Rail",
                    "Expand Tab Rail",
                )
            } else {
                (
                    IconName::CollapseLeft,
                    "Collapse Tab Rail",
                    "Collapse Tab Rail",
                )
            };
            let btn = ui.canvas(28, 26).aria_label(aria).paint(|p| {
                let (w, h) = p.size();
                let hovered = p.response().hovered();
                if hovered {
                    p.rounded(
                        Rect::new(0.0, 0.0, w, h),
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
                p.icon(
                    icon,
                    Rect::new((w - 14.0) * 0.5, (h - 14.0) * 0.5, 14.0, 14.0),
                    color,
                );
            });
            toggle_rect = btn.rect();
            ui.tooltip(&btn, tip);
            if btn.clicked() {
                actions.push(TitlebarAction::ToggleVerticalRailCollapsed);
            }

            if expanded_display {
                ui.text("Tabs")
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
                            ui.text("Drop")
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
    actions: &mut Vec<TitlebarAction>,
    context_menu_open: &mut bool,
) -> (Rect, Rect) {
    let group_color = Color::hex(group.color.hex());
    let trimmed = group.name.trim().to_string();
    let collapsed = group.collapsed;
    let tab_count = group.tab_count;
    let contains_active = group.contains_active;
    let aria = if trimmed.is_empty() {
        format!("{} Group ({} tabs)", group.color.label(), tab_count)
    } else {
        format!("{} Group ({} tabs)", trimmed, tab_count)
    };

    let resp = if expanded_display {
        ui.canvas(Sizing::FILL, VERTICAL_GROUP_HEADER_HEIGHT as u32)
            .aria_label(&aria)
            .paint(|p| {
                let (w, h) = p.size();
                let hovered = p.response().hovered();
                let bg = if is_drop_hovered {
                    group_surface_tint(group.color, 0.36)
                } else if hovered {
                    group_surface_tint(group.color, 0.26)
                } else {
                    group_surface_tint(group.color, 0.16)
                };
                p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg);

                if is_drop_hovered || (collapsed && contains_active) {
                    p.rounded(
                        Rect::new(0.0, 0.0, 3.5, h),
                        2.0,
                        group_color.mix(Color::hex(0xffffff), 0.25),
                    );
                } else {
                    p.rounded(Rect::new(0.0, 4.0, 3.0, h - 8.0), 1.5, group_color);
                }

                // Chevron (right when collapsed, down when expanded).
                let chev = if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                };
                p.icon(
                    chev,
                    Rect::new(7.0, (h - 11.0) * 0.5, 11.0, 11.0),
                    ChromeColors::TEXT_MUTED,
                );

                // Crisp colored dot.
                p.rounded(Rect::new(21.0, (h - 8.0) * 0.5, 8.0, 8.0), 4.0, group_color);

                // Count badge on the right.
                let count_str = tab_count.to_string();
                let badge_font = Font::ui(10.5);
                let cw = p.measure(badge_font, &count_str);
                let bw = (cw + 8.0).max(18.0);
                let bh = 16.0;
                let bx = (w - bw - 6.0).max(36.0);
                let by = (h - bh) * 0.5;
                p.rounded(Rect::new(bx, by, bw, bh), 4.0, group_color.alpha(0.85));
                p.text(
                    badge_font,
                    (bx + (bw - cw) * 0.5, by + (bh - 12.5) * 0.5),
                    &count_str,
                    group_pill_text_color(group.color),
                );

                // Truncated group name.
                let label_font = Font::ui(11.5);
                let label_x = 34.0;
                let avail = (bx - label_x - 6.0).max(12.0);
                let (display_text, label_color) = if trimmed.is_empty() {
                    ("Unnamed Group", ChromeColors::TEXT_MUTED)
                } else {
                    (trimmed.as_str(), ChromeColors::TEXT_PRIMARY)
                };
                let label = truncate_for_width(display_text, avail, |s| p.measure(label_font, s));
                p.text(label_font, (label_x, (h - 14.0) * 0.5), &label, label_color);
            })
    } else {
        // Compact 48px rail group badge: same 28px height as the expanded group header so the
        // group row never changes height/position when toggling the rail. Width stays inside
        // the 48px rail (36px icon column, same as compact tab rows).
        ui.canvas(36, VERTICAL_GROUP_HEADER_HEIGHT as u32)
            .aria_label(&aria)
            .paint(|p| {
                let (w, h) = p.size();
                let hovered = p.response().hovered();
                let fill = if is_drop_hovered {
                    group_color.mix(Color::hex(0xffffff), 0.22)
                } else if hovered {
                    group_color.mix(Color::hex(0xffffff), 0.1)
                } else {
                    group_color.alpha(0.9)
                };
                p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, fill);
                let font = Font::ui(10.5);
                // Colored dot at the exact same screen (x, y) as the expanded group header's dot:
                // expanded header canvas starts at the same x and draws the dot at local x=21,
                // y=(h-8)/2; the compact badge canvas starts at the same x, so use the same local
                // coordinates here.
                p.rounded(Rect::new(21.0, (h - 8.0) * 0.5, 8.0, 8.0), 4.0, group_color);
                let _ = font;
            })
    };

    if !ui.is_dragging() {
        let display = if trimmed.is_empty() {
            format!("{} Group", group.color.label())
        } else {
            trimmed
        };
        let hint = if collapsed {
            "Click to expand"
        } else {
            "Click to collapse"
        };
        ui.tooltip(
            &resp,
            format_args!(
                "{display} ({tab_count} {}) · {hint}",
                if tab_count == 1 { "tab" } else { "tabs" }
            ),
        );
    }

    if resp.clicked() {
        actions.push(TitlebarAction::ToggleGroupCollapsed(group.id));
    }

    *context_menu_open |= render_group_context_menu(ui, &resp, group, actions);

    (resp.rect(), resp.rect())
}

#[allow(clippy::too_many_arguments)]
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
    actions: &mut Vec<TitlebarAction>,
    context_menu_open: &mut bool,
) -> (Rect, Rect) {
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
    let border_color = match (tab.active, tint) {
        (true, Some(tag)) => ChromeColors::TAB_BORDER.mix(tag, 0.45),
        (true, None) => ChromeColors::TAB_BORDER,
        (false, _) => Color::hex(0x000000).alpha(0.0),
    };
    let text_color = if tab.active {
        ChromeColors::TEXT_PRIMARY
    } else {
        ChromeColors::TEXT_MUTED
    };
    let dot_color = if tab.connecting {
        ChromeColors::STATUS_CONNECTING
    } else if tab.alive {
        ChromeColors::STATUS_ONLINE
    } else {
        ChromeColors::STATUS_EXITED
    };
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

    let row_w: Sizing = if expanded_display {
        Sizing::FILL
    } else {
        Sizing::Fixed(36.0)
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
                            let icon_x = TAB_ICON_X;
                            let icon_size = TAB_ICON_SIZE;
                            let icon_color = if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            };
                            p.icon(
                                session_icon,
                                Rect::new(icon_x, (h - icon_size) * 0.5, icon_size, icon_size),
                                icon_color,
                            );

                            // Tiny live/exited status dot.
                            let status_x = icon_x + icon_size + 5.0;
                            p.rounded(
                                Rect::new(status_x, (h - 6.0) * 0.5, 6.0, 6.0),
                                3.0,
                                dot_color,
                            );

                            let mut text_x = status_x + 11.0;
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
                        let close_resp = ui.canvas(20, 20).aria_label("Close Tab").paint(|p| {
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
                    // Compact 48px icon tile.
                    let body_resp = ui
                        .canvas(Sizing::FILL, VERTICAL_TAB_ROW_HEIGHT as u32)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            let icon_color = if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            };
                            // Same icon geometry as the expanded 220px row: the icon stays at the
                            // exact same (x, y) when the rail is expanded or collapsed.
                            p.icon(
                                session_icon,
                                Rect::new(
                                    TAB_ICON_X,
                                    (h - TAB_ICON_SIZE) * 0.5,
                                    TAB_ICON_SIZE,
                                    TAB_ICON_SIZE,
                                ),
                                icon_color,
                            );
                            // Status dot directly right of the icon (expanded row's dot x + 2).
                            let dot_x = TAB_ICON_X + TAB_ICON_SIZE + 7.0;
                            p.rounded(Rect::new(dot_x, (h - 6.0) * 0.5, 6.0, 6.0), 3.0, dot_color);
                            let _ = w;
                        });

                    let body_rect = body_resp.rect();
                    icon_rect_out = Rect::new(
                        body_rect.x + TAB_ICON_X,
                        body_rect.y + (body_rect.h - TAB_ICON_SIZE) * 0.5,
                        TAB_ICON_SIZE,
                        TAB_ICON_SIZE,
                    );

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
                    ui.stack().absolute().left(1.0).children(|ui| {
                        ui.row()
                            .w(3)
                            .h(18)
                            .rounded(2)
                            .bg(bar_color)
                            .children(|_| {});
                    });
                }
            });
            let _ = box_resp;

            // Horizontal 2px reorder / cross-window drop insertion bar overlay.
            match insert_edge {
                Some(InsertEdge::Top) => {
                    ui.row()
                        .absolute()
                        .inset_x(4)
                        .top(0)
                        .h(2)
                        .bg(ChromeColors::TAB_ACCENT)
                        .rounded(1)
                        .children(|_| {});
                }
                Some(InsertEdge::Bottom) => {
                    ui.row()
                        .absolute()
                        .inset_x(4)
                        .bottom(0)
                        .h(2)
                        .bg(ChromeColors::TAB_ACCENT)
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

    if close_clicked || middle_clicked {
        actions.push(TitlebarAction::CloseTab(tab.id));
    } else if tab_clicked {
        actions.push(TitlebarAction::SelectTab(tab.id));
    }

    (row_resp.rect(), icon_rect_out)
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
/// - Row 1: "+ New Tab" — compact 36px icon button in collapsed 48px mode (x = 6..42,
///   matching the compact tab tiles); full-width bar in expanded 220px mode showing the
///   `+` icon at the same left X plus a "New Tab" label.
/// - Row 2: launcher dropdown (chevron) — compact 36px icon button at the exact same
///   horizontal alignment in collapsed mode; full-width bar directly beneath row 1 in
///   expanded mode showing the chevron at the same left X plus a concise label.
///
/// Both rows keep the icon at the same left X in both modes, so expanding/collapsing
/// widens the bars without any horizontal icon jump or overflow past the 48px rail.
fn render_rail_launcher_rows(
    ui: &mut Ui<'_>,
    expanded_display: bool,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
    actions: &mut Vec<TitlebarAction>,
) -> RailLauncherRects {
    let mut new_tab_rect = Rect::default();
    let mut picker_rect = Rect::default();
    let button_w = if expanded_display {
        Sizing::FILL
    } else {
        Sizing::Fixed(RAIL_LAUNCHER_ICON_W)
    };
    // Left inset of the icon inside each row: 9px from the row's left edge in BOTH modes,
    // which keeps the icon at the same rail X (6 + 9 = 15) as the bar widens.
    const ICON_INSET_X: f32 = 9.0;

    let (_, column_resp) = ui
        .column()
        .w_fill()
        .gap(RAIL_LAUNCHER_ROW_GAP)
        .children_with_response(|ui| {
            // Row 1: "+ New Tab".
            let new_tab = ui
                .canvas(button_w, RAIL_LAUNCHER_ROW_H as u32)
                .aria_label("New Tab")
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
                        p.text(font, (ICON_INSET_X + 20.0, (h - 15.0) * 0.5), "New Tab", fg);
                    }
                });
            new_tab_rect = new_tab.rect();
            ui.tooltip(
                &new_tab,
                format_args!("New {} (Ctrl+Shift+T)", default_shell.name),
            );
            if new_tab.clicked() {
                actions.push(TitlebarAction::NewDefaultTab);
            }

            // Row 2: launcher dropdown (shell / SSH profiles).
            let picker = ui
                .canvas(button_w, RAIL_LAUNCHER_ROW_H as u32)
                .aria_label("Select Shell or SSH Profile")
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
                        p.text(
                            font,
                            (ICON_INSET_X + 20.0, (h - 15.0) * 0.5),
                            "New Session",
                            fg,
                        );
                    }
                });
            picker_rect = picker.rect();
            ui.tooltip(&picker, "New Tab with Shell or SSH…");
            // Always open downward from the trigger's start so the menu never covers the
            // chevron row itself in either rail mode.
            ui.dropdown_menu(&picker)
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
                });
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
        tab_icon_rects: Vec<(TabId, Rect)>,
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
                cap.tab_icon_rects = out.tab_icon_rects;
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

        // Collapsed: compact 36px icon buttons matching the compact tab tile width,
        // fitting exactly inside the 48px rail (6..42) with zero overflow.
        assert_eq!(c_rail.w, VERTICAL_RAIL_COLLAPSED_WIDTH);
        assert_eq!(c_plus.w, RAIL_LAUNCHER_ICON_W);
        assert_eq!(c_picker.w, RAIL_LAUNCHER_ICON_W);
        assert_eq!(c_plus.x + c_plus.w, 42.0);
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
        // Expanded (220px) vs collapsed (48px) rail must place the collapse/expand toggle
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
                contains_active: true,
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
        // Collapsed toggle fits inside the 48px rail.
        assert!(c_toggle.x >= c.rail_rect.x);
        assert!(c_toggle.x + c_toggle.w <= c.rail_rect.x + c.rail_rect.w - 1.0);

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
            // Icon fits inside the 48px collapsed rail.
            assert!(c_icon.x >= c.rail_rect.x);
            assert!(c_icon.x + c_icon.w <= c.rail_rect.x + c.rail_rect.w - 1.0);
        }

        // (4) Group header canvas: same (x, y) in both modes, fits in the 48px rail.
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
                contains_active: true,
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
                    contains_active: true,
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
}
