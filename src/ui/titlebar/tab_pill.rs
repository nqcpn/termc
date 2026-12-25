//! Reusable tab pill widget, right-click context menu (including Edge-style
//! tab group actions), and tab color swatch cache.

use std::sync::OnceLock;

use cpui::{Bitmap, Color, IconName, Rect, Shortcut, Sizing, Ui};

use crate::tabs::TabColor;
use crate::ui::titlebar::drag::{InsertEdge, TabDragPayload};
use crate::ui::titlebar::group_pill::group_menu_label;
use crate::ui::titlebar::{
    TITLEBAR_HEIGHT, TabGroupView, TabItemView, TitlebarAction, WindowTargetView,
};
use crate::ui::{ChromeColors, truncate_for_width};

/// Visual drag state applied to an individual tab pill during an active drag.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TabPillDragVisual {
    pub is_dragged: bool,
    pub insert_edge: Option<InsertEdge>,
}

/// Render a single horizontal tab pill with status dot, truncated title, close
/// button, drag source (when `can_drag`), insertion indicator, and context menu.
///
/// Returns the pill's outer bounding [`Rect`] in window logical coordinates.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tab_pill(
    ui: &mut Ui<'_>,
    tab: &TabItemView,
    width: impl Into<Sizing>,
    tab_count: usize,
    can_drag: bool,
    groups: &[TabGroupView],
    group_accent: Option<Color>,
    other_windows: &[WindowTargetView],
    pending_tab_grab: &mut Option<(crate::tabs::TabId, (f32, f32))>,
    drag_visual: TabPillDragVisual,
    actions: &mut Vec<TitlebarAction>,
) -> Rect {
    let tag_color = tab.color.map(|c| Color::hex(c.hex()));
    let tint = tag_color.or(group_accent);
    let bg = match (tab.active, tint) {
        (true, Some(tag)) => ChromeColors::TAB_ACTIVE_BG.mix(tag, 0.16),
        (true, None) => ChromeColors::TAB_ACTIVE_BG,
        (false, Some(tag)) => ChromeColors::TAB_INACTIVE_BG.mix(tag, 0.08),
        (false, None) => ChromeColors::TAB_INACTIVE_BG,
    };
    let inactive_hover_bg = match tint {
        Some(tag) => ChromeColors::TAB_INACTIVE_HOVER.mix(tag, 0.14),
        None => ChromeColors::TAB_INACTIVE_HOVER,
    };
    let border_color = match (tab.active, tint) {
        (true, Some(tag)) => ChromeColors::TAB_BORDER.mix(tag, 0.45),
        (true, None) => ChromeColors::TAB_BORDER,
        (false, Some(tag)) => ChromeColors::TITLEBAR_BG.mix(tag, 0.24),
        (false, None) => ChromeColors::TITLEBAR_BG,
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

    let mut close_clicked = false;
    let mut tab_clicked = false;
    let mut middle_clicked = false;
    let mut body_resp_out = None;

    let (_, pill_resp) = ui.stack().w(width).h(28).children_with_response(|ui| {
        let pill = ui
            .column()
            .fill()
            .bg(bg)
            .border(1, border_color)
            .rounded(6)
            .overflow_hidden()
            .hover(|s| {
                if tab.active {
                    s
                } else {
                    s.bg(inactive_hover_bg)
                }
            });
        let pill = if drag_visual.is_dragged {
            pill.opacity(0.42).border_dashed()
        } else {
            pill
        };
        pill.children(|ui| {
            // Crisp full-width 2px top accent bar (shows assigned TabColor, group accent, or active accent).
            let accent_bg = match (tab.active, tag_color, group_accent) {
                (true, Some(tag), _) => tag,
                (false, Some(tag), _) => tag.alpha(0.75),
                (true, None, Some(grp)) => grp,
                (false, None, Some(_)) => Color::hex(0x000000).alpha(0.0),
                (true, None, None) => ChromeColors::TAB_ACCENT,
                (false, None, None) => Color::hex(0x000000).alpha(0.0),
            };
            ui.row().w_fill().h(2).bg(accent_bg).children(|_| {});

            ui.row()
                .w_fill()
                .h(24)
                .items_center()
                .pr(6)
                .gap(4)
                .children(|ui| {
                    // Status dot + clickable/draggable/right-clickable title region.
                    let body_resp = ui
                        .canvas(Sizing::FILL, 24)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            let dot_x = 10.0;
                            let dot_y = (h - 7.0) * 0.5;
                            p.rounded(Rect::new(dot_x, dot_y, 7.0, 7.0), 3.5, dot_color);

                            let font = cpui::Font::ui(12.0);
                            let text_x = dot_x + 14.0;
                            let avail = (w - text_x).max(12.0);
                            let label =
                                truncate_for_width(&tab.title, avail, |s| p.measure(font, s));
                            let text_y = (h - 15.0) * 0.5;
                            p.text(font, (text_x, text_y), &label, text_color);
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
                        let drag_id = tab.id;
                        let drag_title = tab.title.clone();
                        let drag_color = tab.color;
                        let body_rect = body_resp.rect();
                        let fallback_grab =
                            (body_rect.x + body_rect.w * 0.5, TITLEBAR_HEIGHT * 0.5);
                        let grab_offset = pending_tab_grab
                            .filter(|(id, _)| *id == tab.id)
                            .map_or(fallback_grab, |(_, pt)| pt);
                        ui.drag_source(&body_resp, move || TabDragPayload {
                            tab_id: drag_id,
                            title: drag_title,
                            color: drag_color,
                            grab_offset,
                        });
                    }
                    if body_resp.clicked() {
                        tab_clicked = true;
                    }
                    if body_resp.middle_clicked() {
                        middle_clicked = true;
                    }
                    body_resp_out = Some(body_resp);

                    // Tab close button (`×`).
                    let close_resp = ui.canvas(18, 18).aria_label("Close Tab").paint(|p| {
                        let hovered = p.response().hovered();
                        if hovered {
                            p.rounded(
                                Rect::new(0.0, 0.0, 18.0, 18.0),
                                4.0,
                                ChromeColors::WINDOW_BTN_HOVER,
                            );
                        }
                        let color = if hovered {
                            ChromeColors::TEXT_PRIMARY
                        } else if tab.active {
                            ChromeColors::TEXT_MUTED
                        } else {
                            ChromeColors::TEXT_MUTED.alpha(0.65)
                        };
                        p.icon(IconName::Close, Rect::new(3.0, 3.0, 12.0, 12.0), color);
                    });
                    if close_resp.clicked() {
                        close_clicked = true;
                    }
                });
        });

        // Non-interactive 2px reorder insertion bar overlay (never shifts tab widths).
        match drag_visual.insert_edge {
            Some(InsertEdge::Left) => {
                ui.row()
                    .absolute()
                    .inset_y(2)
                    .left(0)
                    .w(2)
                    .bg(ChromeColors::TAB_ACCENT)
                    .rounded(1)
                    .children(|_| {});
            }
            Some(InsertEdge::Right) => {
                ui.row()
                    .absolute()
                    .inset_y(2)
                    .right(0)
                    .w(2)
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

    pill_resp.rect()
}

/// Attach the right-click context menu (Rename, Color swatches, Edge-style Tab
/// Group actions, window actions, Close) to `anchor`.
///
/// Returns `true` while the menu is open for this frame.
pub(crate) fn render_tab_context_menu(
    ui: &mut Ui<'_>,
    anchor: &cpui::Response,
    tab: &TabItemView,
    tab_count: usize,
    groups: &[TabGroupView],
    other_windows: &[WindowTargetView],
    actions: &mut Vec<TitlebarAction>,
) -> bool {
    let menu_open = ui.context_menu(anchor).children(|ui| {
        if ui.menu_item("Rename…").icon(IconName::Edit).clicked() {
            actions.push(TitlebarAction::RequestRenameTab(tab.id));
        }
        ui.submenu("Color").icon(IconName::Palette).children(|ui| {
            if ui
                .menu_item("Default")
                .icon(IconName::Ban)
                .checked(tab.color.is_none())
                .clicked()
            {
                actions.push(TitlebarAction::SetTabColor(tab.id, None));
            }
            ui.menu_separator();
            for &color in TabColor::ALL {
                if ui
                    .menu_item(color.label())
                    .icon(tab_color_swatch(color))
                    .checked(tab.color == Some(color))
                    .clicked()
                {
                    actions.push(TitlebarAction::SetTabColor(tab.id, Some(color)));
                }
            }
        });
        ui.menu_separator();
        match tab.group_id {
            None => {
                if ui
                    .menu_item("Add Tab to New Group")
                    .icon(IconName::FolderPlus)
                    .clicked()
                {
                    actions.push(TitlebarAction::CreateGroupWithTab(tab.id));
                }
                if !groups.is_empty() {
                    ui.submenu("Add Tab to Group")
                        .icon(IconName::Layers)
                        .children(|ui| {
                            for group in groups {
                                let label = group_menu_label(group);
                                if ui
                                    .menu_item(&label)
                                    .icon(tab_color_swatch(group.color))
                                    .clicked()
                                {
                                    actions.push(TitlebarAction::AddTabToGroup(tab.id, group.id));
                                }
                            }
                        });
                }
            }
            Some(current_gid) => {
                if ui
                    .menu_item("Remove from Group")
                    .icon(IconName::Layers)
                    .clicked()
                {
                    actions.push(TitlebarAction::RemoveTabFromGroup(tab.id));
                }
                if ui
                    .menu_item("Add Tab to New Group")
                    .icon(IconName::FolderPlus)
                    .clicked()
                {
                    actions.push(TitlebarAction::CreateGroupWithTab(tab.id));
                }
                let other_groups: Vec<&TabGroupView> =
                    groups.iter().filter(|g| g.id != current_gid).collect();
                if !other_groups.is_empty() {
                    ui.submenu("Move to Group")
                        .icon(IconName::Folder)
                        .children(|ui| {
                            for group in other_groups {
                                let label = group_menu_label(group);
                                if ui
                                    .menu_item(&label)
                                    .icon(tab_color_swatch(group.color))
                                    .clicked()
                                {
                                    actions.push(TitlebarAction::AddTabToGroup(tab.id, group.id));
                                }
                            }
                        });
                }
            }
        }
        ui.menu_separator();
        if ui
            .menu_item("Move to New Window")
            .icon(IconName::ExternalLink)
            .disabled(tab_count <= 1)
            .clicked()
        {
            actions.push(TitlebarAction::DetachTab(tab.id));
        }
        if !other_windows.is_empty() {
            ui.submenu("Merge into Window")
                .icon(IconName::WindowRestore)
                .children(|ui| {
                    for target in other_windows {
                        if ui.menu_item(&target.label).clicked() {
                            actions.push(TitlebarAction::MergeTabIntoWindow(tab.id, target.window));
                        }
                    }
                });
        }
        ui.menu_separator();
        if ui
            .menu_item("Close")
            .icon(IconName::Close)
            .shortcut(Shortcut::new('w').ctrl().shift())
            .clicked()
        {
            actions.push(TitlebarAction::CloseTab(tab.id));
        }
        if ui
            .menu_item("Close Others")
            .disabled(tab_count <= 1)
            .clicked()
        {
            actions.push(TitlebarAction::CloseOtherTabs(tab.id));
        }
        if ui.menu_item("Close All").danger().clicked() {
            actions.push(TitlebarAction::CloseAllTabs);
        }
    });
    menu_open.is_some()
}

/// Return a cached 16×16 anti-aliased circular swatch [`Bitmap`] for `color`.
pub(crate) fn tab_color_swatch(color: TabColor) -> &'static Bitmap {
    static SWATCHES: OnceLock<[Bitmap; 8]> = OnceLock::new();
    let swatches = SWATCHES.get_or_init(|| {
        [
            build_swatch_bitmap(TabColor::Blue.hex()),
            build_swatch_bitmap(TabColor::Cyan.hex()),
            build_swatch_bitmap(TabColor::Green.hex()),
            build_swatch_bitmap(TabColor::Yellow.hex()),
            build_swatch_bitmap(TabColor::Orange.hex()),
            build_swatch_bitmap(TabColor::Red.hex()),
            build_swatch_bitmap(TabColor::Purple.hex()),
            build_swatch_bitmap(TabColor::Pink.hex()),
        ]
    });
    let idx = match color {
        TabColor::Blue => 0,
        TabColor::Cyan => 1,
        TabColor::Green => 2,
        TabColor::Yellow => 3,
        TabColor::Orange => 4,
        TabColor::Red => 5,
        TabColor::Purple => 6,
        TabColor::Pink => 7,
    };
    &swatches[idx]
}

fn build_swatch_bitmap(hex: u32) -> Bitmap {
    const SIZE: u32 = 16;
    let r = ((hex >> 16) & 0xff) as u8;
    let g = ((hex >> 8) & 0xff) as u8;
    let b = (hex & 0xff) as u8;
    let center = (SIZE as f32 - 1.0) * 0.5;
    let radius = 5.2_f32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let alpha = (radius + 0.5 - dist).clamp(0.0, 1.0);
            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }

    Bitmap::from_rgba(SIZE, SIZE, rgba).expect("swatch RGBA buffer size matches 16x16")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_color_swatches_are_valid_16x16_circles() {
        for &color in TabColor::ALL {
            let bmp = tab_color_swatch(color);
            assert_eq!(bmp.size(), (16, 16));
            let rgba = bmp.rgba();
            let center = (8 * 16 + 8) * 4;
            let hex = color.hex();
            assert_eq!(rgba[center], ((hex >> 16) & 0xff) as u8);
            assert_eq!(rgba[center + 1], ((hex >> 8) & 0xff) as u8);
            assert_eq!(rgba[center + 2], (hex & 0xff) as u8);
            assert_eq!(rgba[center + 3], 255);
            assert_eq!(rgba[3], 0);
        }
    }
}
