//! Reusable tab pill widget, right-click context menu (including Edge-style
//! tab group actions), and tab color swatch cache.

use std::sync::OnceLock;

use cpui::{Bitmap, Color, IconName, Rect, Shortcut, Sizing, Ui};

use crate::i18n::t;
use crate::tabs::TabColor;
use crate::ui::titlebar::drag::{InsertEdge, TabDragPayload};
use crate::ui::titlebar::group_pill::group_menu_label;
use crate::ui::titlebar::{
    TITLEBAR_HEIGHT, TabGroupView, TabItemView, TitlebarAction, WindowTargetView, tab_color_label,
};
use crate::ui::{ChromeColors, truncate_for_width};

/// Session icon geometry inside every horizontal tab pill (mirrors the vertical rail's
/// `TAB_ICON_X` / `TAB_ICON_SIZE` so both layouts render the icon at the same size and the
/// micro badge sits on the same icon edge).
pub(crate) const TAB_ICON_X: f32 = 7.0;
pub(crate) const TAB_ICON_SIZE: f32 = 13.0;

/// Visual drag state applied to an individual tab pill during an active drag.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TabPillDragVisual {
    pub is_dragged: bool,
    pub insert_edge: Option<InsertEdge>,
    pub insert_color: Option<Color>,
}

/// Design A1 micro status badge (Discord / VS Code style, silent when online): only
/// abnormal / transitional states get a 5px-diameter dot anchored to the bottom-right
/// corner of the tab's terminal/SSH icon, with a ~1.5px cutout ring painted in the tab
/// surface color underneath the dot. A normally connected / alive tab draws NOTHING (the
/// icon stays completely clean). Shared by horizontal tab pills and vertical rail tab rows
/// so both layouts render one cohesive badge anchored directly to the icon rect.
pub(crate) const MICRO_BADGE_DIAMETER: f32 = 5.0;
pub(crate) const MICRO_BADGE_RADIUS: f32 = MICRO_BADGE_DIAMETER * 0.5;
/// Cutout ring width painted in the tab surface color around the status dot.
pub(crate) const MICRO_BADGE_RING: f32 = 1.5;

/// Which visual status the Design A1 micro badge represents. `Connected` is silent (no
/// badge drawn at all); only `Connecting` and `Disconnected` render a dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabStatusBadge {
    /// Session is alive and connected: silent, no badge is drawn and the icon/text is clean.
    Connected,
    /// Session is connecting / reconnecting (amber/yellow dot).
    Connecting,
    /// Session is disconnected / exited / errored (red dot, slightly dimmed icon + text).
    Disconnected,
}

impl TabStatusBadge {
    /// Resolve the badge state from the tab view flags: connecting -> amber, alive ->
    /// silent (no badge), anything else (exited / disconnected / error) -> red.
    pub(crate) fn from_tab(tab: &TabItemView) -> Self {
        if tab.connecting {
            TabStatusBadge::Connecting
        } else if tab.alive {
            TabStatusBadge::Connected
        } else {
            TabStatusBadge::Disconnected
        }
    }

    /// Status dot color for the states that actually render a badge: connecting =
    /// amber/yellow, disconnected = red. `Connected` is silent and returns `None`.
    pub(crate) fn dot_color(self) -> Option<Color> {
        match self {
            TabStatusBadge::Connected => None,
            TabStatusBadge::Connecting => Some(ChromeColors::STATUS_CONNECTING),
            TabStatusBadge::Disconnected => Some(ChromeColors::STATUS_EXITED),
        }
    }

    /// Whether a badge dot is drawn for this state (Design A1: silent when online).
    pub(crate) fn shows_badge(self) -> bool {
        self.dot_color().is_some()
    }

    /// Whether the tab icon / title should be slightly dimmed (disconnected / exited).
    pub(crate) fn is_dimmed(self) -> bool {
        matches!(self, TabStatusBadge::Disconnected)
    }

    /// Apply the disconnected dim to an icon/text color; connected/connecting keep full
    /// contrast.
    pub(crate) fn style_icon_color(self, color: Color) -> Color {
        if self.is_dimmed() {
            color.alpha(color.a * 0.6)
        } else {
            color
        }
    }
}

/// Screen-space geometry of the Design A1 micro status badge anchored to `icon_rect`:
/// returns `(dot_rect, ring_rect)`. The 5px dot is centered on the icon's bottom-right
/// corner, and the 8px ring rect (`5 + 2 * 1.5`) is centered on the same point. Pure
/// geometry helper shared by the renderer and the alignment tests.
pub(crate) fn micro_badge_geometry(icon_rect: Rect) -> (Rect, Rect) {
    let center = (icon_rect.x + icon_rect.w, icon_rect.y + icon_rect.h);
    let dot = Rect::new(
        center.0 - MICRO_BADGE_RADIUS,
        center.1 - MICRO_BADGE_RADIUS,
        MICRO_BADGE_DIAMETER,
        MICRO_BADGE_DIAMETER,
    );
    let ring_r = MICRO_BADGE_RADIUS + MICRO_BADGE_RING;
    let ring = Rect::new(
        center.0 - ring_r,
        center.1 - ring_r,
        ring_r * 2.0,
        ring_r * 2.0,
    );
    (dot, ring)
}

/// Paint the Design A1 micro status badge at `icon_rect`'s bottom-right corner: first the
/// cutout ring in the tab surface color (`surface_bg`), then the status dot on top. A
/// normally connected (`Connected`) tab draws nothing at all — the icon stays clean.
pub(crate) fn paint_micro_status_badge(
    painter: &mut cpui::Painter<'_>,
    icon_rect: Rect,
    surface_bg: Color,
    status: TabStatusBadge,
) {
    let Some(dot_color) = status.dot_color() else {
        return;
    };
    let (dot, ring) = micro_badge_geometry(icon_rect);
    let ring_r = ring.w * 0.5;
    painter.rounded(ring, ring_r, surface_bg);
    painter.rounded(dot, MICRO_BADGE_RADIUS, dot_color);
}

/// Render a single horizontal tab pill with Design A1 icon micro badge, truncated title,
/// close button, drag source (when `can_drag`), insertion indicator, and context menu.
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
    let status = TabStatusBadge::from_tab(tab);
    let text_color = status.style_icon_color(if tab.active {
        ChromeColors::TEXT_PRIMARY
    } else {
        ChromeColors::TEXT_MUTED
    });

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
                    // Icon + Design A1 micro status badge (silent when online) + clickable/draggable/right-clickable
                    // title region. The standalone status dot column is gone: the badge is
                    // anchored to the icon's bottom-right corner instead.
                    let body_resp = ui
                        .canvas(Sizing::FILL, 24)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            const ICON_X: f32 = TAB_ICON_X;
                            const ICON_SIZE: f32 = TAB_ICON_SIZE;
                            let icon_rect =
                                Rect::new(ICON_X, (h - ICON_SIZE) * 0.5, ICON_SIZE, ICON_SIZE);
                            let icon_color = status.style_icon_color(if tab.active {
                                ChromeColors::TEXT_PRIMARY
                            } else {
                                ChromeColors::TEXT_MUTED
                            });
                            let icon_name = if tab.is_ssh {
                                IconName::Lock
                            } else {
                                IconName::Terminal
                            };
                            p.icon(icon_name, icon_rect, icon_color);
                            let surface_bg = if !tab.active && p.response().hovered() {
                                inactive_hover_bg
                            } else {
                                bg
                            };
                            paint_micro_status_badge(p, icon_rect, surface_bg, status);

                            let font = cpui::Font::ui(12.0);
                            let text_x = ICON_X + ICON_SIZE + 6.0;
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
                    let close_label = t!("titlebar.close_tab");
                    let close_resp = ui.canvas(18, 18).aria_label(&close_label).paint(|p| {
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
        let bar_color = drag_visual.insert_color.unwrap_or(ChromeColors::TAB_ACCENT);
        match drag_visual.insert_edge {
            Some(InsertEdge::Left) => {
                ui.row()
                    .absolute()
                    .inset_y(2)
                    .left(0)
                    .w(2)
                    .bg(bar_color)
                    .rounded(1)
                    .children(|_| {});
            }
            Some(InsertEdge::Right) => {
                ui.row()
                    .absolute()
                    .inset_y(2)
                    .right(0)
                    .w(2)
                    .bg(bar_color)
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
/// Returns `true` while the menu or any nested submenu is open for this frame.
pub(crate) fn render_tab_context_menu(
    ui: &mut Ui<'_>,
    anchor: &cpui::Response,
    tab: &TabItemView,
    tab_count: usize,
    groups: &[TabGroupView],
    other_windows: &[WindowTargetView],
    actions: &mut Vec<TitlebarAction>,
) -> bool {
    ui.context_menu(anchor)
        .children(|ui| {
            if ui
                .menu_item(t!("titlebar.menu.rename"))
                .icon(IconName::Edit)
                .clicked()
            {
                actions.push(TitlebarAction::RequestRenameTab(tab.id));
            }
            ui.submenu(t!("titlebar.menu.color"))
                .icon(IconName::Palette)
                .children(|ui| {
                    if ui
                        .menu_item(t!("titlebar.menu.color_default"))
                        .icon(IconName::Ban)
                        .checked(tab.color.is_none())
                        .clicked()
                    {
                        actions.push(TitlebarAction::SetTabColor(tab.id, None));
                    }
                    ui.menu_separator();
                    for &color in TabColor::ALL {
                        if ui
                            .menu_item(tab_color_label(color))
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
                        .menu_item(t!("titlebar.menu.add_tab_to_new_group"))
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        actions.push(TitlebarAction::CreateGroupWithTab(tab.id));
                    }
                    if !groups.is_empty() {
                        ui.submenu(t!("titlebar.menu.add_tab_to_group"))
                            .icon(IconName::Layers)
                            .children(|ui| {
                                for group in groups {
                                    let label = group_menu_label(group);
                                    if ui
                                        .menu_item(&label)
                                        .icon(tab_color_swatch(group.color))
                                        .clicked()
                                    {
                                        actions
                                            .push(TitlebarAction::AddTabToGroup(tab.id, group.id));
                                    }
                                }
                            });
                    }
                }
                Some(current_gid) => {
                    if ui
                        .menu_item(t!("titlebar.menu.remove_from_group"))
                        .icon(IconName::Layers)
                        .clicked()
                    {
                        actions.push(TitlebarAction::RemoveTabFromGroup(tab.id));
                    }
                    if ui
                        .menu_item(t!("titlebar.menu.add_tab_to_new_group"))
                        .icon(IconName::FolderPlus)
                        .clicked()
                    {
                        actions.push(TitlebarAction::CreateGroupWithTab(tab.id));
                    }
                    let other_groups: Vec<&TabGroupView> =
                        groups.iter().filter(|g| g.id != current_gid).collect();
                    if !other_groups.is_empty() {
                        ui.submenu(t!("titlebar.menu.move_to_group"))
                            .icon(IconName::Folder)
                            .children(|ui| {
                                for group in other_groups {
                                    let label = group_menu_label(group);
                                    if ui
                                        .menu_item(&label)
                                        .icon(tab_color_swatch(group.color))
                                        .clicked()
                                    {
                                        actions
                                            .push(TitlebarAction::AddTabToGroup(tab.id, group.id));
                                    }
                                }
                            });
                    }
                }
            }
            ui.menu_separator();
            if ui
                .menu_item(t!("titlebar.menu.move_to_new_window"))
                .icon(IconName::ExternalLink)
                .disabled(tab_count <= 1)
                .clicked()
            {
                actions.push(TitlebarAction::DetachTab(tab.id));
            }
            if !other_windows.is_empty() {
                ui.submenu(t!("titlebar.menu.merge_into_window"))
                    .icon(IconName::WindowRestore)
                    .children(|ui| {
                        for target in other_windows {
                            if ui.menu_item(&target.label).clicked() {
                                actions.push(TitlebarAction::MergeTabIntoWindow(
                                    tab.id,
                                    target.window,
                                ));
                            }
                        }
                    });
            }
            ui.menu_separator();
            if ui
                .menu_item(t!("titlebar.menu.close"))
                .icon(IconName::Close)
                .shortcut(Shortcut::new('w').ctrl().shift())
                .clicked()
            {
                actions.push(TitlebarAction::CloseTab(tab.id));
            }
            if ui
                .menu_item(t!("titlebar.menu.close_others"))
                .disabled(tab_count <= 1)
                .clicked()
            {
                actions.push(TitlebarAction::CloseOtherTabs(tab.id));
            }
            if ui
                .menu_item(t!("titlebar.menu.close_all"))
                .danger()
                .clicked()
            {
                actions.push(TitlebarAction::CloseAllTabs);
            }
        })
        .is_some()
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
    fn micro_status_badge_is_silent_when_online_and_anchored_to_icon_corner() {
        use crate::tabs::TabId;

        let tab = |alive: bool, connecting: bool| TabItemView {
            id: TabId(1),
            title: "t".to_string(),
            detail: "d".to_string(),
            color: None,
            group_id: None,
            is_ssh: false,
            active: false,
            alive,
            connecting,
            hidden: false,
        };
        // Design A1: a normally connected/alive tab draws NO badge at all.
        let connected = TabStatusBadge::from_tab(&tab(true, false));
        assert_eq!(connected, TabStatusBadge::Connected);
        assert!(!connected.shows_badge());
        assert_eq!(connected.dot_color(), None);
        assert!(!connected.is_dimmed());
        let base = Color::hex(0x808080);
        assert_eq!(connected.style_icon_color(base).a, base.a);

        // Connecting / reconnecting -> amber badge, full-contrast icon.
        let connecting = TabStatusBadge::from_tab(&tab(true, true));
        assert_eq!(connecting, TabStatusBadge::Connecting);
        assert!(connecting.shows_badge());
        assert_eq!(
            connecting.dot_color(),
            Some(ChromeColors::STATUS_CONNECTING)
        );
        assert!(!connecting.is_dimmed());

        // Disconnected / exited / error -> red badge, dimmed icon/text.
        let exited = TabStatusBadge::from_tab(&tab(false, false));
        assert_eq!(exited, TabStatusBadge::Disconnected);
        assert!(exited.shows_badge());
        assert_eq!(exited.dot_color(), Some(ChromeColors::STATUS_EXITED));
        assert!(exited.is_dimmed());
        assert!(exited.style_icon_color(base).a < base.a);

        // Badge geometry: 5px dot centered on the icon's bottom-right corner with an 8px
        // cutout ring (5 + 2 * 1.5) on the same center.
        let icon = Rect::new(11.5, 9.5, 13.0, 13.0);
        let (dot, ring) = micro_badge_geometry(icon);
        assert_eq!(dot.w, 5.0);
        assert_eq!(dot.h, 5.0);
        assert_eq!(MICRO_BADGE_RADIUS, 2.5);
        assert!((dot.x + 2.5 - (icon.x + icon.w)).abs() < 1e-4);
        assert!((dot.y + 2.5 - (icon.y + icon.h)).abs() < 1e-4);
        assert!((ring.w - 8.0).abs() < 1e-4);
        assert!((ring.h - 8.0).abs() < 1e-4);
        assert!((ring.x + ring.w * 0.5 - (dot.x + dot.w * 0.5)).abs() < 1e-4);
        assert!((ring.y + ring.h * 0.5 - (dot.y + dot.h * 0.5)).abs() < 1e-4);
    }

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
