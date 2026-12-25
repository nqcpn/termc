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

const GROUP_PILL_HEIGHT: f32 = 24.0;
const GROUP_PILL_PAD_X: f32 = 8.0;
const GROUP_PILL_MIN_WIDTH: f32 = 24.0;
const GROUP_PILL_MAX_WIDTH: f32 = 132.0;
const GROUP_BADGE_GAP: f32 = 5.0;
const GROUP_BADGE_MIN_WIDTH: f32 = 16.0;
const GROUP_BADGE_HEIGHT: f32 = 16.0;
const GROUP_BADGE_PAD_X: f32 = 8.0;
const GROUP_BADGE_RIGHT_PAD: f32 = 4.0;
const GROUP_EMPTY_DOT_SIZE: f32 = 8.0;
const GROUP_EMPTY_COLLAPSED_DOT_SIZE: f32 = 7.0;
const GROUP_EMPTY_COLLAPSED_PAD_X: f32 = 7.0;
const GROUP_EMPTY_COLLAPSED_GAP: f32 = 4.0;

#[inline]
fn label_font() -> Font {
    Font::ui(11.5)
}

#[inline]
fn badge_font() -> Font {
    Font::ui(10.5)
}

/// Exact width for a horizontal Edge-style group pill measured against the active font,
/// keeping horizontal tab-strip budgeting tight and symmetric.
pub(crate) fn measure_group_pill_width(
    group: &TabGroupView,
    mut measure: impl FnMut(Font, &str) -> f32,
) -> f32 {
    let trimmed = group.name.trim();
    if trimmed.is_empty() {
        if group.collapsed {
            let count_str = group.tab_count.to_string();
            let cw = measure(label_font(), &count_str);
            (GROUP_EMPTY_COLLAPSED_PAD_X * 2.0
                + GROUP_EMPTY_COLLAPSED_DOT_SIZE
                + GROUP_EMPTY_COLLAPSED_GAP
                + cw)
                .ceil()
                .clamp(34.0, GROUP_PILL_MAX_WIDTH)
        } else {
            GROUP_PILL_MIN_WIDTH
        }
    } else {
        let text_w = measure(label_font(), trimmed);
        if group.collapsed {
            let count_str = group.tab_count.to_string();
            let cw = measure(badge_font(), &count_str);
            let badge_w = (cw + GROUP_BADGE_PAD_X).max(GROUP_BADGE_MIN_WIDTH);
            (GROUP_PILL_PAD_X + text_w + GROUP_BADGE_GAP + badge_w + GROUP_BADGE_RIGHT_PAD)
                .ceil()
                .clamp(GROUP_PILL_MIN_WIDTH, GROUP_PILL_MAX_WIDTH)
        } else {
            (text_w + GROUP_PILL_PAD_X * 2.0)
                .ceil()
                .clamp(GROUP_PILL_MIN_WIDTH, GROUP_PILL_MAX_WIDTH)
        }
    }
}

/// Convenience wrapper measuring a horizontal group pill using `ui.font_system()`.
pub(crate) fn group_pill_width(ui: &Ui<'_>, group: &TabGroupView) -> f32 {
    let fs = ui.font_system();
    measure_group_pill_width(group, |font, text| fs.measure(font, text))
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
    let pill_w = group_pill_width(ui, group);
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
        .canvas(pill_w.round() as u32, GROUP_PILL_HEIGHT as u32)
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

            let font = label_font();
            if trimmed_name.is_empty() {
                if collapsed {
                    // Compact centered dot + count inside the colored pill.
                    let count_str = tab_count.to_string();
                    let cw = p.measure(font, &count_str);
                    let content_w = GROUP_EMPTY_COLLAPSED_DOT_SIZE + GROUP_EMPTY_COLLAPSED_GAP + cw;
                    let start_x = ((w - content_w) * 0.5).max(GROUP_EMPTY_COLLAPSED_PAD_X);
                    p.rounded(
                        Rect::new(
                            start_x,
                            (h - GROUP_EMPTY_COLLAPSED_DOT_SIZE) * 0.5,
                            GROUP_EMPTY_COLLAPSED_DOT_SIZE,
                            GROUP_EMPTY_COLLAPSED_DOT_SIZE,
                        ),
                        GROUP_EMPTY_COLLAPSED_DOT_SIZE * 0.5,
                        fg_color.alpha(0.9),
                    );
                    p.text(
                        font,
                        (
                            start_x + GROUP_EMPTY_COLLAPSED_DOT_SIZE + GROUP_EMPTY_COLLAPSED_GAP,
                            (h - 14.0) * 0.5,
                        ),
                        &count_str,
                        fg_color,
                    );
                } else {
                    // Clean minimalist Edge colored dot pill.
                    p.rounded(
                        Rect::new(
                            (w - GROUP_EMPTY_DOT_SIZE) * 0.5,
                            (h - GROUP_EMPTY_DOT_SIZE) * 0.5,
                            GROUP_EMPTY_DOT_SIZE,
                            GROUP_EMPTY_DOT_SIZE,
                        ),
                        GROUP_EMPTY_DOT_SIZE * 0.5,
                        fg_color.alpha(0.9),
                    );
                }
            } else if collapsed {
                let count_str = tab_count.to_string();
                let b_font = badge_font();
                let cw = p.measure(b_font, &count_str);
                let bw = (cw + GROUP_BADGE_PAD_X).max(GROUP_BADGE_MIN_WIDTH);
                let bx = w - bw - GROUP_BADGE_RIGHT_PAD;
                let by = (h - GROUP_BADGE_HEIGHT) * 0.5;
                let avail = (bx - GROUP_BADGE_GAP - GROUP_PILL_PAD_X).max(8.0);
                let label = truncate_for_width(&trimmed_name, avail, |s| p.measure(font, s));
                let label_w = p.measure(font, &label);
                let text_x = GROUP_PILL_PAD_X + ((avail - label_w) * 0.5).max(0.0);
                p.text(font, (text_x, (h - 14.0) * 0.5), &label, fg_color);

                p.rounded(
                    Rect::new(bx, by, bw, GROUP_BADGE_HEIGHT),
                    4.0,
                    fg_color.alpha(0.18),
                );
                p.text(
                    b_font,
                    (bx + (bw - cw) * 0.5, by + (GROUP_BADGE_HEIGHT - 12.5) * 0.5),
                    &count_str,
                    fg_color,
                );
            } else {
                let avail = (w - GROUP_PILL_PAD_X * 2.0).max(8.0);
                let label = truncate_for_width(&trimmed_name, avail, |s| p.measure(font, s));
                let label_w = p.measure(font, &label);
                let text_x = ((w - label_w) * 0.5).max(GROUP_PILL_PAD_X);
                p.text(font, (text_x, (h - 14.0) * 0.5), &label, fg_color);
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
    ui.context_menu(anchor)
        .children(|ui| {
            if ui.menu_item("Rename Group…").icon(IconName::Edit).clicked() {
                actions.push(TitlebarAction::RequestEditGroup(group_id));
            }
            ui.submenu("Color").icon(IconName::Palette).children(|ui| {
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
            });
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
        })
        .is_some()
}

/// Subtle accent color derived from a group's palette color for container borders/tints.
pub(crate) fn group_surface_tint(color: TabColor, alpha: f32) -> Color {
    ChromeColors::TITLEBAR_BG.mix(Color::hex(color.hex()), alpha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabGroupId;

    fn make_group(name: &str, collapsed: bool, tab_count: usize) -> TabGroupView {
        TabGroupView {
            id: TabGroupId(1),
            name: name.to_string(),
            color: TabColor::Blue,
            collapsed,
            tab_count,
            contains_active: false,
        }
    }

    #[test]
    fn pill_width_tracks_measured_text_and_collapse_state() {
        let measure = |font: Font, text: &str| -> f32 {
            let scale = if (font.size - 10.5).abs() < 0.1 {
                5.5
            } else {
                1.0
            };
            if (font.size - 11.5).abs() < 0.1 {
                text.chars()
                    .map(|c| if c.is_ascii() { 5.5 } else { 11.5 })
                    .sum()
            } else {
                text.chars().count() as f32 * scale
            }
        };

        let ssh_expanded = measure_group_pill_width(&make_group("ssh", false, 2), measure);
        // 3 * 5.5 = 16.5 text + 16.0 padding = 32.5 -> 33.0 (much tighter than old 44.0).
        assert_eq!(ssh_expanded, 33.0);

        let ssh_collapsed = measure_group_pill_width(&make_group("ssh", true, 2), measure);
        assert!(ssh_collapsed > ssh_expanded);

        let empty_expanded = measure_group_pill_width(&make_group("", false, 2), measure);
        assert_eq!(empty_expanded, 24.0);

        let empty_collapsed = measure_group_pill_width(&make_group("   ", true, 2), measure);
        assert!(empty_collapsed > empty_expanded);

        let cjk_expanded = measure_group_pill_width(&make_group("生产", false, 2), measure);
        // 2 * 11.5 = 23.0 + 16.0 = 39.0.
        assert_eq!(cjk_expanded, 39.0);

        let long_expanded = measure_group_pill_width(
            &make_group("VeryLongProductionClusterGroup", false, 2),
            measure,
        );
        assert_eq!(long_expanded, GROUP_PILL_MAX_WIDTH);
    }

    #[test]
    fn offscreen_short_group_pill_has_tight_symmetric_horizontal_padding() {
        use cpui::{App, Context, Offscreen, Theme};

        struct PillHarness {
            group: TabGroupView,
            pill_rect: Rect,
            measured_text_w: f32,
        }

        impl App for PillHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let mut actions = Vec::new();
                self.measured_text_w = ui
                    .font_system()
                    .measure(label_font(), self.group.name.trim());
                ui.row().p(8).children(|ui| {
                    self.pill_rect =
                        render_horizontal_group_pill(ui, &self.group, false, &mut actions);
                });
            }
        }

        let mut target = Offscreen::new(320.0, 80.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // 1. Short ASCII expanded pill ("ssh"): verify tight width and symmetric left/right padding.
        let mut app = PillHarness {
            group: make_group("ssh", false, 2),
            pill_rect: Rect::default(),
            measured_text_w: 0.0,
        };
        ctx.frame(&mut target, &mut app);

        let rect = app.pill_rect;
        let expected_w = (app.measured_text_w + GROUP_PILL_PAD_X * 2.0)
            .ceil()
            .clamp(GROUP_PILL_MIN_WIDTH, GROUP_PILL_MAX_WIDTH);
        assert!(
            (rect.w - expected_w).abs() < 0.01,
            "expanded 'ssh' pill width {} should match tight measured width {} (text_w={})",
            rect.w,
            expected_w,
            app.measured_text_w
        );
        assert!(
            rect.w < 42.0,
            "expanded 'ssh' pill should be tightly fitted (< 42px), got {}",
            rect.w
        );

        let snap = target.snapshot();
        let pill_bg = TabColor::Blue.hex();
        let x0 = rect.x.round() as usize;
        let x1 = rect.right().round() as usize;
        let y0 = rect.y.round() as usize + 6;
        let y1 = rect.bottom().round() as usize - 6;

        // `TabColor::Blue` uses white foreground text; checking strictly brighter
        // RGB channels ignores dark outer anti-aliased pill corners.
        let is_foreground_glyph_pixel = |px: u32| -> bool {
            let r = ((px >> 16) & 0xff) as i32;
            let g = ((px >> 8) & 0xff) as i32;
            let b = (px & 0xff) as i32;
            let br = ((pill_bg >> 16) & 0xff) as i32;
            let bg = ((pill_bg >> 8) & 0xff) as i32;
            let bb = (pill_bg & 0xff) as i32;
            r > br + 25 || g > bg + 25 || b > bb + 25
        };

        let mut min_fg_x = usize::MAX;
        let mut max_fg_x = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                if is_foreground_glyph_pixel(snap.pixels[y * snap.width as usize + x]) {
                    min_fg_x = min_fg_x.min(x);
                    max_fg_x = max_fg_x.max(x);
                }
            }
        }
        assert!(
            min_fg_x < max_fg_x && min_fg_x >= x0 && max_fg_x < x1,
            "expected 'ssh' glyph pixels inside pill [{x0}..{x1}), got min={min_fg_x} max={max_fg_x}"
        );
        let left_margin = min_fg_x - x0;
        let right_margin = (x1 - 1) - max_fg_x;
        assert!(
            left_margin >= 6 && right_margin >= 6 && left_margin.abs_diff(right_margin) <= 2,
            "'ssh' pill horizontal margins must be symmetric: left={left_margin}px, right={right_margin}px (rect={rect:?}, text_w={})",
            app.measured_text_w
        );

        // 2. Verify single-char, CJK, empty, collapsed, and long truncated variants render cleanly.
        for (name, collapsed, count) in [
            ("a", false, 1),
            ("ssh", true, 3),
            ("生产", false, 2),
            ("生产", true, 12),
            ("", false, 2),
            ("", true, 4),
            ("VeryLongProductionClusterGroup", false, 5),
            ("VeryLongProductionClusterGroup", true, 5),
        ] {
            app.group = make_group(name, collapsed, count);
            ctx.frame(&mut target, &mut app);
            assert!(
                app.pill_rect.w >= GROUP_PILL_MIN_WIDTH && app.pill_rect.w <= GROUP_PILL_MAX_WIDTH,
                "variant ({name:?}, collapsed={collapsed}) rect {:?} out of bounds",
                app.pill_rect
            );
        }
    }
}
