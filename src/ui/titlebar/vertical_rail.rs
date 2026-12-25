//! Edge-style left Vertical Tabs Rail with expanded (~220px) and collapsed (~48px)
//! modes, collapsible tab groups with signature vertical group-colored left guide bars,
//! "+ New Tab" + SSH launcher dropdown, vertical drag reordering, and cross-window drop highlight.

use cpui::{Color, Font, IconName, Rect, Scrollbar, Sizing, Ui};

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
const VERTICAL_TAB_ROW_HEIGHT: f32 = 32.0;
const VERTICAL_GROUP_HEADER_HEIGHT: f32 = 28.0;

/// Output produced by [`render_vertical_rail`] for a single frame.
pub struct VerticalRailOutput {
    pub actions: Vec<TitlebarAction>,
    pub tab_rects: Vec<(TabId, Rect)>,
    pub group_rects: Vec<(TabGroupId, Rect)>,
    pub pending_tab_grab: Option<(TabId, (f32, f32))>,
    pub rail_rect: Rect,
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
                render_rail_header(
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

                // Scrollable vertical list of tab groups & tabs.
                ui.scroll()
                    .flex_col()
                    .w_fill()
                    .h_fill()
                    .px(6)
                    .py(6)
                    .gap(3)
                    .scrollbar(Scrollbar::Auto)
                    .children(|ui| {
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
                                        let grect = render_vertical_group_header(
                                            ui,
                                            group,
                                            expanded_display,
                                            is_drop_hovered,
                                            &mut actions,
                                        );
                                        group_rects.push((gid, grect));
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
                                        if expanded_display {
                                            // Signature Edge indented member container with crisp
                                            // continuous vertical group-colored left guide bar.
                                            ui.row().w_fill().pl(8).gap(6).children(|ui| {
                                                ui.column().w(3).h_fill().py(2).children(|ui| {
                                                    ui.row()
                                                        .fill()
                                                        .rounded(2)
                                                        .bg(group_color)
                                                        .children(|_| {});
                                                });
                                                ui.column().w_fill().gap(2).children(|ui| {
                                                    for (vi, tab) in &visible_members {
                                                        let is_dragged = active_drag
                                                            .as_ref()
                                                            .is_some_and(|d| d.tab_id == tab.id);
                                                        let insert_edge =
                                                            compute_vertical_insert_edge(
                                                                *vi,
                                                                visible_count,
                                                                drag_ctx.incoming_drop_slot,
                                                                reorder_preview,
                                                            );
                                                        ui.key(("vtab", tab.id), |ui| {
                                                            let rect = render_vertical_tab_row(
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
                                                            );
                                                            tab_rects.push((tab.id, rect));
                                                        });
                                                    }
                                                });
                                            });
                                        } else {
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
                                                    let rect = render_vertical_tab_row(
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
                                                    );
                                                    tab_rects.push((tab.id, rect));
                                                });
                                            }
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
                                        let rect = render_vertical_tab_row(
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
                                        );
                                        tab_rects.push((tab.id, rect));
                                    });
                                }
                            }
                        }
                    });

                // Bottom divider + "+ New Tab" & SSH launcher dropdown footer.
                ui.row()
                    .w_fill()
                    .h(1)
                    .bg(ChromeColors::BORDER.alpha(0.8))
                    .children(|_| {});

                render_rail_launcher_footer(
                    ui,
                    expanded_display,
                    available_shells,
                    default_shell,
                    ssh_profiles,
                    &mut actions,
                );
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

fn render_rail_header(
    ui: &mut Ui<'_>,
    tab_count: usize,
    collapsed_pinned: bool,
    expanded_display: bool,
    receiving_drop: bool,
    actions: &mut Vec<TitlebarAction>,
) {
    ui.row()
        .w_fill()
        .h(RAIL_HEADER_HEIGHT)
        .px(if expanded_display { 8 } else { 10 })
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
}

fn render_vertical_group_header(
    ui: &mut Ui<'_>,
    group: &TabGroupView,
    expanded_display: bool,
    is_drop_hovered: bool,
    actions: &mut Vec<TitlebarAction>,
) -> Rect {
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
        // Compact 48px rail group badge.
        ui.canvas(36, 24).aria_label(&aria).paint(|p| {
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
            let fg = group_pill_text_color(group.color);
            let font = Font::ui(10.5);
            let count_str = tab_count.to_string();
            let cw = p.measure(font, &count_str);
            p.rounded(
                Rect::new(6.0, (h - 6.0) * 0.5, 6.0, 6.0),
                3.0,
                fg.alpha(0.9),
            );
            p.text(
                font,
                ((w - cw - 6.0).max(15.0), (h - 12.5) * 0.5),
                &count_str,
                fg,
            );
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

    render_group_context_menu(ui, &resp, group, actions);

    resp.rect()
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
) -> Rect {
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
                if let Some(bar_color) = left_bar {
                    ui.row()
                        .w(3)
                        .h(18)
                        .ml(1)
                        .rounded(2)
                        .bg(bar_color)
                        .children(|_| {});
                }

                if expanded_display {
                    let body_resp = ui
                        .canvas(Sizing::FILL, VERTICAL_TAB_ROW_HEIGHT as u32)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            let icon_x = 7.0;
                            let icon_size = 13.0;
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
                            let icon_size = 14.0;
                            let icon_color = if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            };
                            p.icon(
                                session_icon,
                                Rect::new(
                                    (w - icon_size) * 0.5,
                                    (h - icon_size) * 0.5,
                                    icon_size,
                                    icon_size,
                                ),
                                icon_color,
                            );
                            // Bottom-right status dot.
                            p.rounded(Rect::new(w - 8.5, h - 8.5, 5.5, 5.5), 2.75, dot_color);
                        });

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
        render_tab_context_menu(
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

    row_resp.rect()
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

fn render_rail_launcher_footer(
    ui: &mut Ui<'_>,
    expanded_display: bool,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
    actions: &mut Vec<TitlebarAction>,
) {
    if expanded_display {
        ui.row()
            .w_fill()
            .h(38)
            .px(6)
            .gap(4)
            .items_center()
            .children(|ui| {
                let new_tab = ui
                    .canvas(Sizing::FILL, 28)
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
                        p.icon(
                            IconName::Plus,
                            Rect::new(9.0, (h - 13.0) * 0.5, 13.0, 13.0),
                            fg,
                        );
                        let font = Font::ui(12.0);
                        p.text(font, (28.0, (h - 15.0) * 0.5), "New Tab", fg);
                    });
                ui.tooltip(
                    &new_tab,
                    format_args!("New {} (Ctrl+Shift+T)", default_shell.name),
                );
                if new_tab.clicked() {
                    actions.push(TitlebarAction::NewDefaultTab);
                }

                let picker = ui
                    .canvas(28, 28)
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
                        p.icon(
                            IconName::ChevronDown,
                            Rect::new((w - 13.0) * 0.5, (h - 13.0) * 0.5, 13.0, 13.0),
                            fg,
                        );
                    });
                ui.tooltip(&picker, "New Tab with Shell or SSH…");
                ui.dropdown_menu(&picker).children(|ui| {
                    launcher_menu::render_launcher_dropdown(
                        ui,
                        available_shells,
                        default_shell,
                        ssh_profiles,
                        actions,
                    );
                });
            });
    } else {
        ui.column()
            .w_fill()
            .px(6)
            .py(6)
            .gap(4)
            .items_center()
            .children(|ui| {
                let plus = ui.canvas(36, 26).aria_label("New Tab").paint(|p| {
                    let (w, h) = p.size();
                    let hovered = p.response().hovered();
                    if hovered {
                        p.rounded(
                            Rect::new(0.0, 0.0, w, h),
                            6.0,
                            ChromeColors::TAB_INACTIVE_HOVER,
                        );
                    }
                    let fg = if hovered {
                        ChromeColors::TEXT_PRIMARY
                    } else {
                        ChromeColors::TEXT_MUTED
                    };
                    p.icon(
                        IconName::Plus,
                        Rect::new((w - 13.0) * 0.5, (h - 13.0) * 0.5, 13.0, 13.0),
                        fg,
                    );
                });
                ui.tooltip(
                    &plus,
                    format_args!("New {} (Ctrl+Shift+T)", default_shell.name),
                );
                if plus.clicked() {
                    actions.push(TitlebarAction::NewDefaultTab);
                }

                let picker = ui
                    .canvas(36, 22)
                    .aria_label("Select Shell or SSH Profile")
                    .paint(|p| {
                        let (w, h) = p.size();
                        let hovered = p.response().hovered();
                        if hovered {
                            p.rounded(
                                Rect::new(0.0, 0.0, w, h),
                                6.0,
                                ChromeColors::TAB_INACTIVE_HOVER,
                            );
                        }
                        let fg = if hovered {
                            ChromeColors::TEXT_PRIMARY
                        } else {
                            ChromeColors::TEXT_MUTED
                        };
                        p.icon(
                            IconName::ChevronDown,
                            Rect::new((w - 12.0) * 0.5, (h - 12.0) * 0.5, 12.0, 12.0),
                            fg,
                        );
                    });
                ui.tooltip(&picker, "New Tab with Shell or SSH…");
                ui.dropdown_menu(&picker).children(|ui| {
                    launcher_menu::render_launcher_dropdown(
                        ui,
                        available_shells,
                        default_shell,
                        ssh_profiles,
                        actions,
                    );
                });
            });
    }
}
