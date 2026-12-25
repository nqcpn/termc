//! Edge-style horizontal TabGroup pill and shared group right-click context menu.

use cpui::{Color, Font, IconName, Rect, Ui};

use crate::tabs::TabColor;
use crate::ui::titlebar::tab_pill::tab_color_swatch;
use crate::ui::titlebar::{TabGroupView, TitlebarAction};
use crate::ui::{ChromeColors, truncate_for_width};

/// High-contrast foreground color for text/badges painted on a solid group-colored pill.
pub(crate) fn group_pill_text_color(color: TabColor) -> Color {
    match color {
        TabColor::Yellow | TabColor::Cyan | TabColor::Green => Color::hex(0x0b0f17),
        TabColor::Blue | TabColor::Orange | TabColor::Red | TabColor::Purple | TabColor::Pink => {
            Color::hex(0xffffff)
        }
    }
}

/// Human-readable label for a group inside submenus ("Add Tab to Group >" / "Move to Group >").
pub(crate) fn group_menu_label(group: &TabGroupView) -> String {
    if group.name.trim().is_empty() {
        format!("{} Group ({})", group.color.label(), group.tab_count)
    } else {
        format!("{} ({})", group.name, group.tab_count)
    }
}

/// Deterministic width for a horizontal Edge-style group pill so horizontal
/// tab-strip budgeting keeps controls and caption buttons visible.
pub(crate) fn estimate_group_pill_width(group: &TabGroupView) -> f32 {
    let trimmed = group.name.trim();
    if trimmed.is_empty() {
        if group.collapsed { 44.0 } else { 24.0 }
    } else {
        let chars = trimmed.chars().count().min(14) as f32;
        let badge = if group.collapsed { 22.0 } else { 0.0 };
        (chars * 7.2 + 20.0 + badge).clamp(44.0, 132.0)
    }
}

/// Render an Edge-style colored rounded pill before a group's member tabs in
/// horizontal mode. Clicking toggles collapse/expand; right-clicking opens the
/// Edge-style group context menu.
pub(crate) fn render_horizontal_group_pill(
    ui: &mut Ui<'_>,
    group: &TabGroupView,
    is_drop_hovered: bool,
    actions: &mut Vec<TitlebarAction>,
) -> Rect {
    let pill_w = estimate_group_pill_width(group);
    let group_color = Color::hex(group.color.hex());
    let fg_color = group_pill_text_color(group.color);
    let trimmed_name = group.name.trim().to_string();
    let collapsed = group.collapsed;
    let tab_count = group.tab_count;
    let contains_active = group.contains_active;
    let aria = if trimmed_name.is_empty() {
        format!("{} Tab Group ({} tabs)", group.color.label(), tab_count)
    } else {
        format!("{} Tab Group ({} tabs)", trimmed_name, tab_count)
    };

    let resp = ui
        .canvas(pill_w.round() as u32, 24)
        .aria_label(&aria)
        .paint(|p| {
            let (w, h) = p.size();
            let hovered = p.response().hovered();
            let fill = if is_drop_hovered {
                group_color.mix(Color::hex(0xffffff), 0.22)
            } else if hovered {
                group_color.mix(Color::hex(0xffffff), 0.12)
            } else {
                group_color
            };

            // Outer focus/active highlight ring when drop-hovered or collapsed with active tab.
            if is_drop_hovered || (collapsed && contains_active) {
                p.rounded(
                    Rect::new(0.0, 0.0, w, h),
                    7.0,
                    Color::hex(0xffffff).alpha(0.55),
                );
                p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 5.5, fill);
            } else {
                p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, fill);
            }

            let font = Font::ui(11.5);
            if trimmed_name.is_empty() {
                if collapsed {
                    // Compact dot + count badge inside the colored pill.
                    p.rounded(
                        Rect::new(7.0, (h - 7.0) * 0.5, 7.0, 7.0),
                        3.5,
                        fg_color.alpha(0.9),
                    );
                    let count_str = tab_count.to_string();
                    let cw = p.measure(font, &count_str);
                    let badge_x = (w - cw - 8.0).max(17.0);
                    p.text(font, (badge_x, (h - 14.0) * 0.5), &count_str, fg_color);
                } else {
                    // Clean minimalist Edge colored dot pill.
                    p.rounded(
                        Rect::new((w - 8.0) * 0.5, (h - 8.0) * 0.5, 8.0, 8.0),
                        4.0,
                        fg_color.alpha(0.9),
                    );
                }
            } else {
                let badge_reserve = if collapsed { 22.0 } else { 0.0 };
                let avail = (w - 14.0 - badge_reserve).max(14.0);
                let label = truncate_for_width(&trimmed_name, avail, |s| p.measure(font, s));
                p.text(font, (8.0, (h - 14.0) * 0.5), &label, fg_color);

                if collapsed {
                    let count_str = tab_count.to_string();
                    let badge_font = Font::ui(10.5);
                    let cw = p.measure(badge_font, &count_str);
                    let bw = (cw + 8.0).max(16.0);
                    let bh = 16.0;
                    let bx = w - bw - 4.0;
                    let by = (h - bh) * 0.5;
                    p.rounded(Rect::new(bx, by, bw, bh), 4.0, fg_color.alpha(0.18));
                    p.text(
                        badge_font,
                        (bx + (bw - cw) * 0.5, by + (bh - 12.5) * 0.5),
                        &count_str,
                        fg_color,
                    );
                }
            }
        });

    if !ui.is_dragging() {
        let state_hint = if collapsed {
            "Click to expand"
        } else {
            "Click to collapse"
        };
        let display = if trimmed_name.is_empty() {
            format!("{} Group", group.color.label())
        } else {
            trimmed_name
        };
        ui.tooltip(
            &resp,
            format_args!(
                "{display} ({tab_count} {}) · {state_hint}",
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

/// Attach the Edge-style right-click context menu for a tab group (Rename,
/// 8-color swatch picker, New Tab in Group, Ungroup, Close Group) to `anchor`.
///
/// Returns `true` while the menu or any nested submenu is open for this frame.
pub(crate) fn render_group_context_menu(
    ui: &mut Ui<'_>,
    anchor: &cpui::Response,
    group: &TabGroupView,
    actions: &mut Vec<TitlebarAction>,
) -> bool {
    let group_id = group.id;
    let current_color = group.color;
    let menu_open = ui.context_menu(anchor).children(|ui| {
        let mut submenu_open = false;
        if ui.menu_item("Rename Group…").icon(IconName::Edit).clicked() {
            actions.push(TitlebarAction::RequestEditGroup(group_id));
        }
        submenu_open |= ui
            .submenu("Color")
            .icon(IconName::Palette)
            .children(|ui| {
                for &color in TabColor::ALL {
                    if ui
                        .menu_item(color.label())
                        .icon(tab_color_swatch(color))
                        .checked(current_color == color)
                        .clicked()
                    {
                        actions.push(TitlebarAction::SetGroupColor(group_id, color));
                    }
                }
            })
            .is_some();
        ui.menu_separator();
        if ui
            .menu_item("New Tab in Group")
            .icon(IconName::Plus)
            .clicked()
        {
            actions.push(TitlebarAction::NewTabInGroup(group_id));
        }
        ui.menu_separator();
        if ui.menu_item("Ungroup").icon(IconName::Layers).clicked() {
            actions.push(TitlebarAction::Ungroup(group_id));
        }
        if ui
            .menu_item("Close Group")
            .icon(IconName::Trash)
            .danger()
            .clicked()
        {
            actions.push(TitlebarAction::CloseGroup(group_id));
        }
        submenu_open
    });
    menu_open.is_some() || menu_open.unwrap_or(false)
}

/// Subtle accent color derived from a group's palette color for container borders/tints.
pub(crate) fn group_surface_tint(color: TabColor, alpha: f32) -> Color {
    ChromeColors::TITLEBAR_BG.mix(Color::hex(color.hex()), alpha)
}
