//! Edge-style horizontal TabGroup pill and shared group right-click context menu.

use cpui::{Color, Font, IconName, Rect, Ui};

use crate::i18n::t;
use crate::tabs::TabColor;
use crate::ui::titlebar::tab_pill::tab_color_swatch;
use crate::ui::titlebar::{TabGroupView, TitlebarAction, tab_color_label};
use crate::ui::{ChromeColors, truncate_for_width};

/// High-contrast foreground color for text/badges painted on a solid group-colored pill.
pub(crate) fn group_pill_text_color(color: TabColor) -> Color {
    match color {
        TabColor::Yellow | TabColor::Cyan | TabColor::Green => ChromeColors::DARK_CONTRAST_TEXT,
        TabColor::Blue | TabColor::Orange | TabColor::Red | TabColor::Purple | TabColor::Pink => {
            ChromeColors::WHITE
        }
    }
}

/// Human-readable label for a group inside submenus ("Add Tab to Group >" / "Move to Group >").
pub(crate) fn group_menu_label(group: &TabGroupView) -> String {
    if group.name.trim().is_empty() {
        t!(
            "titlebar.group.color_group_count",
            color = tab_color_label(group.color),
            count = group.tab_count
        )
        .into_owned()
    } else {
        t!(
            "titlebar.group.named_count",
            name = group.name.trim(),
            count = group.tab_count
        )
        .into_owned()
    }
}

/// Tooltip for a group pill/header: `"<display> (<N> tab(s)) · Click to expand|collapse"`.
pub(crate) fn group_tooltip(group: &TabGroupView) -> String {
    let trimmed = group.name.trim();
    let display: std::borrow::Cow<'_, str> = if trimmed.is_empty() {
        t!(
            "titlebar.group.color_group",
            color = tab_color_label(group.color)
        )
    } else {
        trimmed.into()
    };
    let state_hint = if group.collapsed {
        t!("titlebar.group.click_to_expand")
    } else {
        t!("titlebar.group.click_to_collapse")
    };
    let summary = if group.tab_count == 1 {
        t!(
            "titlebar.group.tooltip_one",
            display = display.as_ref(),
            hint = state_hint.as_ref()
        )
    } else {
        t!(
            "titlebar.group.tooltip_many",
            display = display.as_ref(),
            count = group.tab_count,
            hint = state_hint.as_ref()
        )
    };
    summary.into_owned()
}

const GROUP_PILL_HEIGHT: f32 = 24.0;
const GROUP_PILL_PAD_X: f32 = 8.0;
const GROUP_PILL_MIN_WIDTH: f32 = 24.0;
const GROUP_PILL_MAX_WIDTH: f32 = 164.0;
const GROUP_EMPTY_DOT_SIZE: f32 = 8.0;
const GROUP_COLLAPSED_FONT_SIZES: [f32; 3] = [11.0, 9.5, 8.5];

#[inline]
fn label_font() -> Font {
    Font::ui(11.5)
}

/// Up to 2 uppercased Unicode characters used inside a collapsed horizontal group badge.
pub(crate) fn collapsed_group_initials(name: &str) -> String {
    name.trim()
        .chars()
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

/// Exact width for a horizontal Edge-style group pill measured against the active font,
/// keeping horizontal tab-strip budgeting tight and symmetric.
///
/// Collapsed groups collapse to a 1:1 square (`GROUP_PILL_HEIGHT` x `GROUP_PILL_HEIGHT`);
/// expanded groups size tightly to their full measured label.
pub(crate) fn measure_group_pill_width(
    group: &TabGroupView,
    mut measure: impl FnMut(Font, &str) -> f32,
) -> f32 {
    if group.collapsed {
        return GROUP_PILL_HEIGHT;
    }
    let trimmed = group.name.trim();
    if trimmed.is_empty() {
        GROUP_PILL_MIN_WIDTH
    } else {
        let text_w = measure(label_font(), trimmed);
        (text_w + GROUP_PILL_PAD_X * 2.0)
            .ceil()
            .clamp(GROUP_PILL_MIN_WIDTH, GROUP_PILL_MAX_WIDTH)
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
    insert_before_color: Option<Color>,
    actions: &mut Vec<TitlebarAction>,
) -> Rect {
    let pill_w = group_pill_width(ui, group);
    let group_color = Color::hex(group.color.hex());
    let fg_color = group_pill_text_color(group.color);
    let trimmed_name = group.name.trim().to_string();
    let initials = collapsed_group_initials(&trimmed_name);
    let collapsed = group.collapsed;
    let tab_count = group.tab_count;
    let contains_active_tab = group.contains_active_tab;
    let collapsed_active = collapsed && contains_active_tab;
    let aria = if trimmed_name.is_empty() {
        t!(
            "titlebar.group.aria_color",
            color = tab_color_label(group.color),
            count = tab_count
        )
        .into_owned()
    } else {
        t!(
            "titlebar.group.aria_named",
            name = trimmed_name,
            count = tab_count
        )
        .into_owned()
    };

    let mut pill_resp_out = None;
    ui.stack()
        .w(pill_w.round() as u32)
        .h(GROUP_PILL_HEIGHT as u32)
        .children(|ui| {
            let resp = ui
                .canvas(pill_w.round() as u32, GROUP_PILL_HEIGHT as u32)
                .aria_label(&aria)
                .paint(|p| {
                    let (w, h) = p.size();
                    let hovered = p.response().hovered();
                    let fill = if is_drop_hovered {
                        group_color.mix(ChromeColors::WHITE, 0.22)
                    } else if hovered {
                        group_color.mix(ChromeColors::WHITE, 0.12)
                    } else {
                        group_color
                    };

                    if is_drop_hovered {
                        // Crisp drop-target highlight ring around the group pill.
                        p.rounded(
                            Rect::new(0.0, 0.0, w, h),
                            7.0,
                            group_color.mix(ChromeColors::TEXT_PRIMARY, 0.55),
                        );
                        p.rounded(Rect::new(1.5, 1.5, w - 3.0, h - 3.0), 5.5, fill);
                    } else if collapsed_active {
                        // Edge-style crisp active highlight ring around the collapsed 24x24
                        // square badge: bright light outer border + 1px dark contrast gap +
                        // group-colored inner square so it pops cleanly on all 8 colors.
                        p.rounded(Rect::new(0.0, 0.0, w, h), 6.5, ChromeColors::TEXT_PRIMARY);
                        p.rounded(
                            Rect::new(1.5, 1.5, w - 3.0, h - 3.0),
                            5.0,
                            ChromeColors::TITLEBAR_BG,
                        );
                        p.rounded(Rect::new(2.5, 2.5, w - 5.0, h - 5.0), 4.0, fill);
                    } else {
                        p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, fill);
                    }

                    if collapsed {
                        let badge_text = if !initials.is_empty() {
                            initials.clone()
                        } else if tab_count > 0 {
                            tab_count.to_string()
                        } else {
                            String::new()
                        };

                        if badge_text.is_empty() {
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
                        } else {
                            let max_text_w = if collapsed_active {
                                (w - 7.0).max(8.0)
                            } else {
                                (w - 4.0).max(8.0)
                            };
                            let mut chosen_font = Font::ui(GROUP_COLLAPSED_FONT_SIZES[0]).bold();
                            let mut chosen_w = p.measure(chosen_font, &badge_text);
                            for &size in &GROUP_COLLAPSED_FONT_SIZES[1..] {
                                if chosen_w <= max_text_w {
                                    break;
                                }
                                chosen_font = Font::ui(size).bold();
                                chosen_w = p.measure(chosen_font, &badge_text);
                            }
                            let text_x = (w - chosen_w) * 0.5;
                            let text_y = (h - chosen_font.size * 1.2) * 0.5;
                            p.text(chosen_font, (text_x, text_y), &badge_text, fg_color);
                        }
                    } else if trimmed_name.is_empty() {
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
                    } else {
                        let font = label_font();
                        let avail = (w - GROUP_PILL_PAD_X * 2.0).max(8.0);
                        let label =
                            truncate_for_width(&trimmed_name, avail, |s| p.measure(font, s));
                        let label_w = p.measure(font, &label);
                        let text_x = ((w - label_w) * 0.5).max(GROUP_PILL_PAD_X);
                        p.text(font, (text_x, (h - 14.0) * 0.5), &label, fg_color);
                    }
                });
            pill_resp_out = Some(resp);

            if let Some(bar_color) = insert_before_color {
                ui.row()
                    .absolute()
                    .inset_y(2)
                    .left(0)
                    .w(2)
                    .bg(bar_color)
                    .rounded(1)
                    .children(|_| {});
            }
        });

    let resp = pill_resp_out.expect("group pill canvas rendered");

    if !ui.is_dragging() {
        ui.tooltip(&resp, group_tooltip(group));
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
            if ui
                .menu_item(t!("titlebar.menu.rename_group"))
                .icon(IconName::Edit)
                .clicked()
            {
                actions.push(TitlebarAction::RequestEditGroup(group_id));
            }
            ui.submenu(t!("titlebar.menu.color"))
                .icon(IconName::Palette)
                .children(|ui| {
                    for &color in TabColor::ALL {
                        if ui
                            .menu_item(tab_color_label(color))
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
                .menu_item(t!("titlebar.menu.new_tab_in_group"))
                .icon(IconName::Plus)
                .clicked()
            {
                actions.push(TitlebarAction::NewTabInGroup(group_id));
            }
            ui.menu_separator();
            if ui
                .menu_item(t!("titlebar.menu.ungroup"))
                .icon(IconName::Layers)
                .clicked()
            {
                actions.push(TitlebarAction::Ungroup(group_id));
            }
            if ui
                .menu_item(t!("titlebar.menu.close_group"))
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
            contains_active_tab: false,
        }
    }

    #[test]
    fn collapsed_group_initials_extracts_up_to_two_uppercased_chars() {
        assert_eq!(collapsed_group_initials("ssh"), "SS");
        assert_eq!(collapsed_group_initials("  prod-db  "), "PR");
        assert_eq!(collapsed_group_initials("a"), "A");
        assert_eq!(collapsed_group_initials("工作"), "工作");
        assert_eq!(collapsed_group_initials("工作组"), "工作");
        assert_eq!(collapsed_group_initials(""), "");
        assert_eq!(collapsed_group_initials("   \t  "), "");
    }

    #[test]
    fn pill_width_tracks_measured_text_and_collapse_state() {
        let measure = |font: Font, text: &str| -> f32 {
            if (font.size - 11.5).abs() < 0.1 {
                text.chars()
                    .map(|c| if c.is_ascii() { 5.5 } else { 11.5 })
                    .sum()
            } else {
                text.chars().count() as f32 * 5.5
            }
        };

        let ssh_expanded = measure_group_pill_width(&make_group("ssh", false, 2), measure);
        // 3 * 5.5 = 16.5 text + 16.0 padding = 32.5 -> 33.0 (much tighter than old 44.0).
        assert_eq!(ssh_expanded, 33.0);

        // Collapsed groups always shrink to a 1:1 square (24x24) regardless of name or count.
        assert_eq!(
            measure_group_pill_width(&make_group("ssh", true, 2), measure),
            GROUP_PILL_HEIGHT
        );
        assert_eq!(
            measure_group_pill_width(
                &make_group("VeryLongProductionClusterGroup", true, 18),
                measure
            ),
            GROUP_PILL_HEIGHT
        );
        assert_eq!(
            measure_group_pill_width(&make_group("   ", true, 3), measure),
            GROUP_PILL_HEIGHT
        );

        let empty_expanded = measure_group_pill_width(&make_group("", false, 2), measure);
        assert_eq!(empty_expanded, 24.0);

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
                        render_horizontal_group_pill(ui, &self.group, false, None, &mut actions);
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

        // 2. Collapsed "ssh" renders as a 1:1 square (24x24) with centered "SS" initials.
        app.group = make_group("ssh", true, 3);
        ctx.frame(&mut target, &mut app);
        let sq = app.pill_rect;
        assert_eq!(sq.w, GROUP_PILL_HEIGHT);
        assert_eq!(sq.h, GROUP_PILL_HEIGHT);
        assert_eq!(sq.w, sq.h);

        let snap_sq = target.snapshot();
        let sx0 = sq.x.round() as usize;
        let sx1 = sq.right().round() as usize;
        let sy0 = sq.y.round() as usize + 5;
        let sy1 = sq.bottom().round() as usize - 5;
        let mut sq_min_x = usize::MAX;
        let mut sq_max_x = 0usize;
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                if is_foreground_glyph_pixel(snap_sq.pixels[y * snap_sq.width as usize + x]) {
                    sq_min_x = sq_min_x.min(x);
                    sq_max_x = sq_max_x.max(x);
                }
            }
        }
        assert!(
            sq_min_x < sq_max_x && sq_min_x > sx0 && sq_max_x < sx1 - 1,
            "collapsed 'SS' square should render centered glyph pixels inside [{sx0}..{sx1}), got {sq_min_x}..{sq_max_x}"
        );
        let sq_left = sq_min_x - sx0;
        let sq_right = (sx1 - 1) - sq_max_x;
        assert!(
            sq_left.abs_diff(sq_right) <= 2,
            "collapsed 'SS' initials should be horizontally centered: left={sq_left}px right={sq_right}px"
        );

        // Verify collapsed "ssh" matches collapsed "SS" pixel-for-pixel (proving "SS" is painted).
        let ssh_sq_pixels: Vec<u32> = ((sq.y.round() as usize)..(sq.bottom().round() as usize))
            .flat_map(|y| {
                let row = y * snap_sq.width as usize;
                snap_sq.pixels[row + sx0..row + sx1].iter().copied()
            })
            .collect();
        app.group = make_group("SS", true, 3);
        ctx.frame(&mut target, &mut app);
        let snap_explicit = target.snapshot();
        let explicit_sq_pixels: Vec<u32> = ((sq.y.round() as usize)
            ..(sq.bottom().round() as usize))
            .flat_map(|y| {
                let row = y * snap_explicit.width as usize;
                snap_explicit.pixels[row + sx0..row + sx1].iter().copied()
            })
            .collect();
        assert_eq!(
            ssh_sq_pixels, explicit_sq_pixels,
            "collapsed 'ssh' square must render identically to 'SS'"
        );

        // 3. Verify 1-char, CJK, empty (with count and 0 count), and long variants.
        for (name, collapsed, count) in [
            ("a", false, 1),
            ("a", true, 1),
            ("生产", false, 2),
            ("生产", true, 12),
            ("", false, 2),
            ("", true, 3),
            ("", true, 0),
            ("VeryLongProductionClusterGroup", false, 5),
            ("VeryLongProductionClusterGroup", true, 5),
        ] {
            app.group = make_group(name, collapsed, count);
            ctx.frame(&mut target, &mut app);
            if collapsed {
                assert_eq!(
                    (app.pill_rect.w, app.pill_rect.h),
                    (GROUP_PILL_HEIGHT, GROUP_PILL_HEIGHT),
                    "collapsed variant ({name:?}, count={count}) must be 1:1 square"
                );
            } else {
                assert!(
                    app.pill_rect.w >= GROUP_PILL_MIN_WIDTH
                        && app.pill_rect.w <= GROUP_PILL_MAX_WIDTH,
                    "expanded variant ({name:?}) rect {:?} out of bounds",
                    app.pill_rect
                );
            }
        }
    }

    #[test]
    fn offscreen_collapsed_horizontal_square_renders_active_ring_only_when_collapsed_and_active() {
        use cpui::{App, Context, Offscreen, Theme};

        struct ActiveRingHarness {
            group: TabGroupView,
            pill_rect: Rect,
        }

        impl App for ActiveRingHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let mut actions = Vec::new();
                ui.row().p(8).bg(ChromeColors::TITLEBAR_BG).children(|ui| {
                    self.pill_rect =
                        render_horizontal_group_pill(ui, &self.group, false, None, &mut actions);
                });
            }
        }

        let count_near = |snap: &cpui::Snapshot, rect: Rect, color: Color, tol: i32| -> usize {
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

        let mut target = Offscreen::new(240.0, 80.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // 1. Collapsed + contains_active_tab=true: outer top/bottom edge paints bright TEXT_PRIMARY ring.
        let mut group = make_group("Prod", true, 2);
        group.contains_active_tab = true;
        let mut app = ActiveRingHarness {
            group,
            pill_rect: Rect::default(),
        };
        ctx.frame(&mut target, &mut app);
        let r = app.pill_rect;
        assert_eq!((r.w, r.h), (GROUP_PILL_HEIGHT, GROUP_PILL_HEIGHT));
        let top_edge = Rect::new(r.x + 5.0, r.y, r.w - 10.0, 2.0);
        let bottom_edge = Rect::new(r.x + 5.0, r.bottom() - 2.0, r.w - 10.0, 2.0);
        let snap_active = target.snapshot();
        assert!(
            count_near(snap_active, top_edge, ChromeColors::TEXT_PRIMARY, 28) >= 12,
            "collapsed active horizontal badge must paint crisp top highlight border"
        );
        assert!(
            count_near(snap_active, bottom_edge, ChromeColors::TEXT_PRIMARY, 28) >= 12,
            "collapsed active horizontal badge must paint crisp bottom highlight border"
        );

        // 2. Collapsed + contains_active_tab=false: no bright ring on top/bottom edges.
        app.group.contains_active_tab = false;
        ctx.frame(&mut target, &mut app);
        let snap_inactive = target.snapshot();
        assert_eq!(
            count_near(snap_inactive, top_edge, ChromeColors::TEXT_PRIMARY, 28),
            0,
            "collapsed inactive badge must not paint active ring"
        );
        assert!(
            count_near(
                snap_inactive,
                top_edge,
                Color::hex(TabColor::Blue.hex()),
                28
            ) >= 12,
            "collapsed inactive badge edge should show solid group color"
        );

        // 3. Expanded + contains_active_tab=true: no collapsed-active ring on expanded pill.
        app.group.collapsed = false;
        app.group.contains_active_tab = true;
        ctx.frame(&mut target, &mut app);
        let r_exp = app.pill_rect;
        let exp_top = Rect::new(r_exp.x + 5.0, r_exp.y, r_exp.w - 10.0, 2.0);
        let snap_exp = target.snapshot();
        assert_eq!(
            count_near(snap_exp, exp_top, ChromeColors::TEXT_PRIMARY, 28),
            0,
            "expanded group pill must not paint collapsed-active ring"
        );
    }
}
