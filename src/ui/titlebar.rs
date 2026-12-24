//! Tabby-style frameless titlebar with integrated multi-tab bar, shell picker dropdown,
//! and Windows caption buttons.

use std::collections::BTreeMap;

use cpui::{Color, IconName, Rect, Scrollbar, Shortcut, Sizing, Ui};

use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::tabs::TabId;
use crate::ui::ChromeColors;

pub const TITLEBAR_HEIGHT: f32 = 38.0;

const BRAND_WIDTH: f32 = 36.0;
const LAUNCHER_WIDTH: f32 = 88.0;
const MIN_DRAG_SPACE_WIDTH: f32 = 64.0;
const CAPTION_BUTTON_WIDTH: f32 = 44.0;
const CAPTION_GROUP_WIDTH: f32 = CAPTION_BUTTON_WIDTH * 3.0;
const TAB_GAP: f32 = 4.0;
const MIN_TAB_WIDTH: f32 = 72.0;
const MAX_TAB_WIDTH: f32 = 190.0;
const MAX_INLINE_SSH_PROFILES: usize = 5;
const MAX_MENU_PROFILES_PER_LIST: usize = 12;
const MAX_MENU_LABEL_CHARS: usize = 42;

/// View model for a single tab rendered in the titlebar.
pub struct TabItemView {
    pub id: TabId,
    pub title: String,
    pub detail: String,
    pub active: bool,
    pub alive: bool,
    pub connecting: bool,
}

/// User actions emitted by the titlebar in a frame.
#[derive(Debug, Clone)]
pub enum TitlebarAction {
    SelectTab(TabId),
    CloseTab(TabId),
    NewDefaultTab,
    NewShellTab(ShellProfile),
    ConnectSshProfile(SshProfile),
    OpenProfilesManager,
    Minimize,
    ToggleMaximize,
    RequestClose,
    /// Pointer press landed on a non-popup region of the titlebar; preserve terminal focus.
    KeepTerminalFocus,
}

/// Compute `(tab_width, tab_strip_width)` so tabs shrink gracefully as more are
/// opened and cap at `max_strip_w`, guaranteeing that the `+ ▾` launcher,
/// draggable grab zone, and window caption buttons can never be pushed off-screen.
fn compute_tab_layout(window_width: f32, tab_count: usize) -> (f32, f32) {
    if tab_count == 0 {
        return (MAX_TAB_WIDTH, 0.0);
    }
    let reserved = BRAND_WIDTH + LAUNCHER_WIDTH + MIN_DRAG_SPACE_WIDTH + CAPTION_GROUP_WIDTH;
    let max_strip_w = (window_width - reserved).max(MIN_TAB_WIDTH);
    let gaps = tab_count.saturating_sub(1) as f32 * TAB_GAP;
    let tab_w = ((max_strip_w - gaps) / tab_count as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH);
    let content_w = tab_count as f32 * tab_w + gaps;
    let strip_w = content_w.min(max_strip_w);
    (tab_w, strip_w)
}

/// Render the Tabby-style integrated titlebar and return any triggered actions.
pub fn render_titlebar(
    ui: &mut Ui<'_>,
    tabs: &[TabItemView],
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
) -> Vec<TitlebarAction> {
    let mut actions = Vec::new();
    let mut popup_trigger_hovered = false;
    let is_maximized = ui.window_maximized();
    let window_w = ui.window_size().0;
    let (tab_w, strip_w) = compute_tab_layout(window_w, tabs.len());

    ui.row()
        .w_fill()
        .h(TITLEBAR_HEIGHT)
        .bg(ChromeColors::TITLEBAR_BG)
        .items_center()
        .drag_window()
        .children(|ui| {
            // Left: App brand icon.
            ui.row()
                .w(BRAND_WIDTH)
                .h_fill()
                .justify_center()
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Terminal)
                        .size(15)
                        .text_color(ChromeColors::TAB_ACCENT);
                });

            // Bounded, horizontally scrollable tab strip (scrolls by wheel when > max_strip_w).
            if strip_w > 0.0 {
                ui.scroll()
                    .flex_row()
                    .w(strip_w)
                    .h_fill()
                    .gap(TAB_GAP)
                    .items_center()
                    .scrollbar(Scrollbar::Never)
                    .children(|ui| {
                        for tab in tabs {
                            ui.key(tab.id, |ui| {
                                render_tab_pill(ui, tab, tab_w, &mut actions);
                            });
                        }
                    });
            }

            // New default tab (+) and Shell picker dropdown (▾), always kept visible.
            ui.row()
                .w(LAUNCHER_WIDTH)
                .h(30)
                .pl(6)
                .gap(2)
                .items_center()
                .children(|ui| {
                    let plus_resp = titlebar_icon_button(ui, IconName::Plus, 26, 26, "New Tab");
                    ui.tooltip(
                        &plus_resp,
                        format_args!("New {} (Ctrl+Shift+T)", default_shell.name),
                    );
                    if plus_resp.clicked() {
                        actions.push(TitlebarAction::NewDefaultTab);
                    }

                    let picker_resp =
                        titlebar_icon_button(ui, IconName::ChevronDown, 22, 26, "Select Shell");
                    ui.tooltip(&picker_resp, "New Tab with Shell…");
                    ui.dropdown_menu(&picker_resp).children(|ui| {
                        render_launcher_dropdown(
                            ui,
                            available_shells,
                            default_shell,
                            ssh_profiles,
                            &mut actions,
                        );
                    });

                    let ssh_btn = titlebar_icon_button(ui, IconName::Lock, 26, 26, "SSH Profiles");
                    ui.tooltip(&ssh_btn, "SSH Profiles (Ctrl+Shift+P)");
                    if ssh_btn.clicked() {
                        actions.push(TitlebarAction::OpenProfilesManager);
                    }
                    popup_trigger_hovered = picker_resp.hovered() || ssh_btn.hovered();
                });

            // Center: Flexible draggable empty space (guaranteed >= MIN_DRAG_SPACE_WIDTH).
            ui.spacer();

            // Right: Windows-style caption buttons (Minimize / Maximize / Close), never pushed off.
            ui.row()
                .w(CAPTION_GROUP_WIDTH)
                .h_fill()
                .items_center()
                .children(|ui| {
                    if caption_button(ui, IconName::Minus, false, "Minimize") {
                        actions.push(TitlebarAction::Minimize);
                    }
                    let (max_icon, max_label) = if is_maximized {
                        (IconName::WindowRestore, "Restore")
                    } else {
                        (IconName::WindowMaximize, "Maximize")
                    };
                    // Stack an identical flat caption button with a zero-overhead passive overlay
                    // marked `.maximize_button()` so styling matches Minimize/Close while keeping
                    // Windows 11 native Snap Layouts on hover.
                    ui.stack()
                        .w(CAPTION_BUTTON_WIDTH)
                        .h(TITLEBAR_HEIGHT)
                        .children(|ui| {
                            if caption_button(ui, max_icon, false, max_label) {
                                actions.push(TitlebarAction::ToggleMaximize);
                            }
                            ui.custom_area(0, Sizing::FILL, Sizing::FILL)
                                .revision(0)
                                .pointer_events_none()
                                .maximize_button();
                        });
                    if caption_button(ui, IconName::Close, true, "Close") {
                        actions.push(TitlebarAction::RequestClose);
                    }
                });
        });

    // 1px bottom border separating the titlebar from the terminal area.
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});

    if ui.input().pressed
        && !popup_trigger_hovered
        && let Some((_, py)) = ui.pointer()
        && py < TITLEBAR_HEIGHT
    {
        actions.push(TitlebarAction::KeepTerminalFocus);
    }

    actions
}

fn render_tab_pill(
    ui: &mut Ui<'_>,
    tab: &TabItemView,
    tab_w: f32,
    actions: &mut Vec<TitlebarAction>,
) {
    let bg = if tab.active {
        ChromeColors::TAB_ACTIVE_BG
    } else {
        ChromeColors::TAB_INACTIVE_BG
    };
    let border_color = if tab.active {
        ChromeColors::TAB_BORDER
    } else {
        ChromeColors::TITLEBAR_BG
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

    ui.column()
        .w(tab_w)
        .h(30)
        .bg(bg)
        .border(1, border_color)
        .rounded(6)
        .overflow_hidden()
        .hover(|s| {
            if tab.active {
                s
            } else {
                s.bg(ChromeColors::TAB_INACTIVE_HOVER)
            }
        })
        .children(|ui| {
            // Crisp full-width 2px top accent bar for the active tab (no canvas clipping).
            let accent_bg = if tab.active {
                ChromeColors::TAB_ACCENT
            } else {
                Color::hex(0x000000).alpha(0.0)
            };
            ui.row().w_fill().h(2).bg(accent_bg).children(|_| {});

            ui.row()
                .w_fill()
                .h(26)
                .items_center()
                .pl(10)
                .pr(6)
                .gap(6)
                .children(|ui| {
                    // Status dot + clickable title region.
                    let body_resp = ui
                        .canvas(cpui::Sizing::FILL, 26)
                        .aria_label(&tab.title)
                        .paint(|p| {
                            let (w, h) = p.size();
                            // Live / exited status indicator dot.
                            let dot_y = (h - 7.0) * 0.5;
                            p.rounded(Rect::new(0.0, dot_y, 7.0, 7.0), 3.5, dot_color);

                            // Truncate title cleanly inside available width.
                            let font = cpui::Font::ui(12.0);
                            let text_x = 14.0;
                            let avail = (w - text_x).max(12.0);
                            let label =
                                truncate_for_width(&tab.title, avail, |s| p.measure(font, s));
                            let text_y = (h - 15.0) * 0.5;
                            p.text(font, (text_x, text_y), &label, text_color);
                        });

                    ui.tooltip(&body_resp, format_args!("{} — {}", tab.title, tab.detail));
                    if body_resp.clicked() {
                        tab_clicked = true;
                    }
                    if body_resp.middle_clicked() {
                        middle_clicked = true;
                    }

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

    if close_clicked || middle_clicked {
        actions.push(TitlebarAction::CloseTab(tab.id));
    } else if tab_clicked {
        actions.push(TitlebarAction::SelectTab(tab.id));
    }
}

fn titlebar_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    width: u32,
    height: u32,
    label: &str,
) -> cpui::Response {
    ui.canvas(width, height).aria_label(label).paint(|p| {
        let (w, h) = p.size();
        let hovered = p.response().hovered();
        if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, w, h),
                5.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let icon_color = if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        let icon_size = 13.0;
        p.icon(
            icon,
            Rect::new(
                (w - icon_size) * 0.5,
                (h - icon_size) * 0.5,
                icon_size,
                icon_size,
            ),
            icon_color,
        );
    })
}

fn caption_button(ui: &mut Ui<'_>, icon: IconName, is_close: bool, label: &str) -> bool {
    let hover_bg = if is_close {
        ChromeColors::CLOSE_BTN_HOVER
    } else {
        ChromeColors::WINDOW_BTN_HOVER
    };
    let resp = ui
        .canvas(44, TITLEBAR_HEIGHT as u32)
        .aria_label(label)
        .paint(|p| {
            let (w, h) = p.size();
            let hovered = p.response().hovered();
            if hovered {
                p.rect(Rect::new(0.0, 0.0, w, h), hover_bg);
            }
            let icon_color = if hovered && is_close {
                Color::hex(0xffffff)
            } else {
                ChromeColors::TEXT_PRIMARY
            };
            let icon_size = 14.0;
            p.icon(
                icon,
                Rect::new(
                    (w - icon_size) * 0.5,
                    (h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon_color,
            );
        });
    resp.clicked()
}

#[derive(Debug, PartialEq, Eq)]
enum SshMenuLayout<'a> {
    Empty,
    Inline(Vec<&'a SshProfile>),
    /// Single top-level `SSH Profiles (N) ▸` submenu (when `> 5` profiles and none have a group).
    SingleSubmenu(Vec<&'a SshProfile>),
    /// Top-level per-group submenus (`<Group> (N) ▸`, plus optional `No Group (N) ▸`), max 2 levels.
    GroupedSubmenus(Vec<(String, Vec<&'a SshProfile>)>),
}

/// Organize SSH profiles for the New Tab dropdown (always at most 2 levels):
/// - `<= MAX_INLINE_SSH_PROFILES` (5): inline all profiles at level 1 regardless of group.
/// - `> MAX_INLINE_SSH_PROFILES` without groups: single `SSH Profiles (N) ▸` submenu.
/// - `> MAX_INLINE_SSH_PROFILES` with groups: lift each group directly to level 1 as a submenu,
///   putting any ungrouped entries under `No Group (N) ▸`.
fn organize_ssh_menu_groups(profiles: &[SshProfile]) -> SshMenuLayout<'_> {
    if profiles.is_empty() {
        return SshMenuLayout::Empty;
    }

    if profiles.len() <= MAX_INLINE_SSH_PROFILES {
        return SshMenuLayout::Inline(profiles.iter().collect());
    }

    let mut grouped: BTreeMap<String, (String, Vec<&SshProfile>)> = BTreeMap::new();
    let mut ungrouped = Vec::new();
    for profile in profiles {
        if let Some(group) = profile
            .group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            let key = group.to_ascii_lowercase();
            grouped
                .entry(key)
                .or_insert_with(|| (group.to_string(), Vec::new()))
                .1
                .push(profile);
        } else {
            ungrouped.push(profile);
        }
    }

    if grouped.is_empty() {
        return SshMenuLayout::SingleSubmenu(ungrouped);
    }

    let mut buckets: Vec<(String, Vec<&SshProfile>)> = grouped.into_values().collect();
    if !ungrouped.is_empty() {
        buckets.push(("No Group".to_string(), ungrouped));
    }
    SshMenuLayout::GroupedSubmenus(buckets)
}

fn format_ssh_menu_label(profile: &SshProfile) -> String {
    let full = format!("{} ({}@{})", profile.name, profile.username, profile.host);
    if full.chars().count() <= MAX_MENU_LABEL_CHARS {
        return full;
    }
    let truncated: String = full
        .chars()
        .take(MAX_MENU_LABEL_CHARS.saturating_sub(1))
        .collect();
    format!("{truncated}…")
}

fn render_ssh_profile_menu_items(
    ui: &mut Ui<'_>,
    profiles: &[&SshProfile],
    actions: &mut Vec<TitlebarAction>,
) {
    for profile in profiles.iter().take(MAX_MENU_PROFILES_PER_LIST) {
        let label = format_ssh_menu_label(profile);
        if ui.menu_item(&label).icon(IconName::Lock).clicked() {
            actions.push(TitlebarAction::ConnectSshProfile((*profile).clone()));
        }
    }
    let overflow = profiles.len().saturating_sub(MAX_MENU_PROFILES_PER_LIST);
    if overflow > 0 {
        ui.menu_separator();
        if ui
            .menu_item(format!("More… (+{overflow} in SSH Profiles)"))
            .icon(IconName::Settings)
            .clicked()
        {
            actions.push(TitlebarAction::OpenProfilesManager);
        }
    }
}

fn render_launcher_dropdown(
    ui: &mut Ui<'_>,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
    actions: &mut Vec<TitlebarAction>,
) {
    ui.menu_label("Local Shells");
    for shell in available_shells {
        let is_default = shell.id == default_shell.id;
        let label = if is_default {
            format!("{} (Default)", shell.name)
        } else {
            shell.name.clone()
        };
        if ui.menu_item(&label).icon(IconName::Terminal).clicked() {
            actions.push(TitlebarAction::NewShellTab(shell.clone()));
        }
    }

    match organize_ssh_menu_groups(ssh_profiles) {
        SshMenuLayout::Empty => {}
        SshMenuLayout::Inline(items) => {
            ui.menu_separator();
            ui.menu_label("SSH Profiles");
            render_ssh_profile_menu_items(ui, &items, actions);
        }
        SshMenuLayout::SingleSubmenu(items) => {
            ui.menu_separator();
            ui.submenu(format!("SSH Profiles ({})", items.len()))
                .icon(IconName::Lock)
                .children(|ui| {
                    render_ssh_profile_menu_items(ui, &items, actions);
                });
        }
        SshMenuLayout::GroupedSubmenus(buckets) => {
            ui.menu_separator();
            ui.menu_label("SSH Profiles");
            for (group_name, members) in &buckets {
                ui.submenu(format!("{group_name} ({})", members.len()))
                    .icon(IconName::Folder)
                    .children(|ui| {
                        render_ssh_profile_menu_items(ui, members, actions);
                    });
            }
        }
    }

    ui.menu_separator();
    if ui
        .menu_item("Manage SSH Profiles…")
        .icon(IconName::Settings)
        .shortcut(Shortcut::new('p').ctrl().shift())
        .clicked()
    {
        actions.push(TitlebarAction::OpenProfilesManager);
    }
}

fn truncate_for_width(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "…";
    let ellipsis_w = measure(ellipsis);
    if ellipsis_w >= max_width {
        return ellipsis.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next_end = idx + ch.len_utf8();
        if measure(&text[..next_end]) + ellipsis_w > max_width {
            break;
        }
        end = next_end;
    }
    let mut out = String::with_capacity(end + ellipsis.len());
    out.push_str(&text[..end]);
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_layout_shrinks_and_caps_so_controls_stay_visible() {
        let reserved = BRAND_WIDTH + LAUNCHER_WIDTH + MIN_DRAG_SPACE_WIDTH + CAPTION_GROUP_WIDTH;

        // With 2 tabs on an 1100px window, each tab gets MAX_TAB_WIDTH.
        let (tab_w, strip_w) = compute_tab_layout(1100.0, 2);
        assert_eq!(tab_w, MAX_TAB_WIDTH);
        assert_eq!(strip_w, MAX_TAB_WIDTH * 2.0 + TAB_GAP);

        // With 20 tabs on an 1100px window, tabs clamp at MIN_TAB_WIDTH and
        // strip_w stays within window_width - reserved so caption buttons never overflow.
        let (tab_w, strip_w) = compute_tab_layout(1100.0, 20);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 1100.0 + f32::EPSILON);

        // Even at minimum window width (520px) with 12 tabs, controls remain in bounds.
        let (tab_w, strip_w) = compute_tab_layout(520.0, 12);
        assert_eq!(tab_w, MIN_TAB_WIDTH);
        assert!(strip_w + reserved <= 520.0 + f32::EPSILON);
    }

    fn make_profile(name: &str, group: Option<&str>, host: &str) -> SshProfile {
        SshProfile {
            id: format!("id-{name}"),
            name: name.to_string(),
            group: group.map(ToString::to_string),
            host: host.to_string(),
            port: 22,
            username: "root".to_string(),
            auth: crate::profile::SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn ssh_menu_layout_inlines_up_to_five_and_keeps_max_two_levels() {
        assert_eq!(organize_ssh_menu_groups(&[]), SshMenuLayout::Empty);

        // <= 5 profiles stay inline even when they have groups (e.g. imported "SSH Config").
        let small_grouped = vec![
            make_profile("web-1", Some("SSH Config"), "10.0.1.1"),
            make_profile("db-1", Some("Prod"), "10.0.2.1"),
            make_profile("bastion", None, "10.0.0.1"),
        ];
        assert!(matches!(
            organize_ssh_menu_groups(&small_grouped),
            SshMenuLayout::Inline(items) if items.len() == 3
        ));

        // > 5 ungrouped profiles fold into a single top-level submenu.
        let large_ungrouped: Vec<SshProfile> = (1..=6)
            .map(|i| make_profile(&format!("srv-{i}"), None, "10.0.0.1"))
            .collect();
        assert!(matches!(
            organize_ssh_menu_groups(&large_ungrouped),
            SshMenuLayout::SingleSubmenu(items) if items.len() == 6
        ));

        // > 5 grouped profiles lift each group directly to level 1, with ungrouped under "No Group".
        let large_grouped = vec![
            make_profile("web-1", Some("Prod"), "10.0.1.1"),
            make_profile("web-2", Some("Prod"), "10.0.1.2"),
            make_profile("db-1", Some("dev"), "10.0.2.1"),
            make_profile("cache-1", Some("dev"), "10.0.2.2"),
            make_profile("bastion", None, "10.0.0.1"),
            make_profile("jump", None, "10.0.0.2"),
        ];
        match organize_ssh_menu_groups(&large_grouped) {
            SshMenuLayout::GroupedSubmenus(buckets) => {
                assert_eq!(buckets.len(), 3);
                assert_eq!(buckets[0].0, "dev");
                assert_eq!(buckets[0].1.len(), 2);
                assert_eq!(buckets[1].0, "Prod");
                assert_eq!(buckets[1].1.len(), 2);
                assert_eq!(buckets[2].0, "No Group");
                assert_eq!(buckets[2].1.len(), 2);
            }
            other => panic!("expected GroupedSubmenus, got {other:?}"),
        }
    }

    #[test]
    fn ssh_menu_label_truncates_overly_long_hostnames() {
        let short = make_profile("prod", None, "10.0.0.1");
        assert_eq!(format_ssh_menu_label(&short), "prod (root@10.0.0.1)");

        let long = make_profile(
            "production-kubernetes-cluster",
            None,
            "k8s-apiserver-internal.us-west-2.example.com",
        );
        let label = format_ssh_menu_label(&long);
        assert_eq!(label.chars().count(), MAX_MENU_LABEL_CHARS);
        assert!(label.ends_with('…'));
    }
}
