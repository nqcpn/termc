//! Tabby-style two-column Settings view covering the workspace area between
//! the titlebar and statusbar, with integrated SSH Profiles management.

mod about;
mod appearance;
mod hotkeys;
mod profiles;
mod sftp;
mod terminal;

use std::borrow::Cow;
use std::fmt::Display;
use std::path::Path;

use cpui::{Color, Font, IconName, Rect, Scrollbar, Sizing, Ui};

use crate::i18n::{LanguagePreference, t};
use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::settings::AppSettings;
use crate::ui::profiles::{ProfilePanelAction, ProfilePanelState};
use crate::ui::{ChromeColors, truncate_for_width};

/// Width of the left category navigation sidebar in logical pixels.
pub const SETTINGS_SIDEBAR_WIDTH: f32 = 236.0;

/// Preset scrollback history capacities exposed in Terminal settings.
pub const SCROLLBACK_PRESETS: &[usize] = &[2_000, 5_000, 10_000, 50_000];

const CARD_BG: Color = Color::hex(0x161b26);

/// Categories shown in the Tabby-style Settings sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    Appearance,
    Terminal,
    Profiles,
    Sftp,
    Hotkeys,
    About,
}

impl SettingsCategory {
    pub const ALL: &'static [SettingsCategory] = &[
        Self::Appearance,
        Self::Terminal,
        Self::Profiles,
        Self::Sftp,
        Self::Hotkeys,
        Self::About,
    ];

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Appearance => t!("settings.categories.appearance"),
            Self::Terminal => t!("settings.categories.terminal"),
            Self::Profiles => t!("settings.categories.profiles"),
            Self::Sftp => t!("settings.categories.sftp"),
            Self::Hotkeys => t!("settings.categories.hotkeys"),
            Self::About => t!("settings.categories.about"),
        }
    }

    pub fn subtitle(self) -> Cow<'static, str> {
        match self {
            Self::Appearance => t!("settings.categories.appearance_subtitle"),
            Self::Terminal => t!("settings.categories.terminal_subtitle"),
            Self::Profiles => t!("settings.categories.profiles_subtitle"),
            Self::Sftp => t!("settings.categories.sftp_subtitle"),
            Self::Hotkeys => t!("settings.categories.hotkeys_subtitle"),
            Self::About => t!("settings.categories.about_subtitle"),
        }
    }

    pub const fn icon(self) -> IconName {
        match self {
            Self::Appearance => IconName::Palette,
            Self::Terminal => IconName::Terminal,
            Self::Profiles => IconName::Server,
            Self::Sftp => IconName::FolderOpen,
            Self::Hotkeys => IconName::Keyboard,
            Self::About => IconName::Info,
        }
    }
}

/// Control rectangles captured during rendering for deterministic offscreen tests.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct SettingsTestRects {
    pub language_auto_btn: Option<Rect>,
    pub language_en_btn: Option<Rect>,
    pub language_zh_cn_btn: Option<Rect>,
    pub horizontal_tabs_btn: Option<Rect>,
    pub vertical_tabs_btn: Option<Rect>,
    pub collapse_rail_switch: Option<Rect>,
    pub restore_session_switch: Option<Rect>,
    pub default_shell_select: Option<Rect>,
    pub font_minus_btn: Option<Rect>,
    pub font_plus_btn: Option<Rect>,
    pub font_reset_btn: Option<Rect>,
    pub cursor_blink_switch: Option<Rect>,
    pub scrollback_presets: Vec<(usize, Rect)>,
    pub sftp_show_hidden_switch: Option<Rect>,
    pub new_profile_btn: Option<Rect>,
    pub import_ssh_btn: Option<Rect>,
    pub profile_connect_btns: Vec<(String, Rect)>,
}

/// Per-window UI state for the Settings view.
#[derive(Debug, Default)]
pub struct SettingsViewState {
    pub open: bool,
    pub active_category: SettingsCategory,
    pub last_non_profiles_category: SettingsCategory,
    #[cfg(test)]
    pub category_rects: Vec<(SettingsCategory, Rect)>,
    #[cfg(test)]
    pub close_button_rect: Option<Rect>,
    #[cfg(test)]
    pub content_rects: SettingsTestRects,
}

/// User actions emitted by [`render_settings_view`].
#[derive(Debug, Clone)]
pub enum SettingsAction {
    Close,
    SelectCategory(SettingsCategory),
    SetLanguage(LanguagePreference),
    SetDefaultVerticalTabs(bool),
    SetDefaultVerticalRailCollapsed(bool),
    SetRestorePreviousSession(bool),
    SetDefaultShellId(Option<String>),
    SetFontSize(f32),
    ResetFontSize,
    SetCursorBlink(bool),
    SetScrollbackLines(usize),
    SetSftpShowHidden(bool),
    Profile(ProfilePanelAction),
    CopyText(String),
}

/// Read-only data passed to [`render_settings_view`] for a single frame.
pub struct SettingsViewContext<'a> {
    pub settings: &'a AppSettings,
    pub available_shells: &'a [ShellProfile],
    pub default_shell: &'a ShellProfile,
    pub ssh_profiles: &'a [SshProfile],
    pub ssh_groups: &'a [String],
    pub settings_path: &'a Path,
    pub profiles_path: &'a Path,
}

/// Render the full-workspace Tabby-style two-column Settings view.
pub fn render_settings_view(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    profile_panel: &mut ProfilePanelState,
    ctx: &SettingsViewContext<'_>,
) -> Vec<SettingsAction> {
    let mut actions = Vec::new();
    #[cfg(test)]
    {
        state.category_rects.clear();
        state.close_button_rect = None;
        state.content_rects = SettingsTestRects::default();
    }

    // Clear stale profile search focus tracking when navigating away from Profiles
    // or while inside the inline create/edit form.
    if state.active_category != SettingsCategory::Profiles || profile_panel.form.is_some() {
        profile_panel.search_was_focused = false;
        profile_panel.search_select_all_pending = false;
    }

    ui.row()
        .fill()
        .bg(ChromeColors::TAB_ACTIVE_BG)
        .children(|ui| {
            render_sidebar(ui, state, ctx.ssh_profiles.len(), &mut actions);

            // Crisp 1px vertical separator between sidebar and content pane.
            ui.row()
                .w(1)
                .h_fill()
                .bg(ChromeColors::BORDER)
                .children(|_| {});

            // Right content pane: fixed header + category content body.
            ui.column()
                .fill()
                .bg(ChromeColors::TAB_ACTIVE_BG)
                .children(|ui| {
                    render_header(ui, state, &mut actions);

                    ui.row()
                        .w_fill()
                        .h(1)
                        .bg(ChromeColors::BORDER)
                        .children(|_| {});

                    match state.active_category {
                        SettingsCategory::Profiles => {
                            profiles::render_profiles_category(
                                ui,
                                state,
                                profile_panel,
                                ctx,
                                &mut actions,
                            );
                        }
                        category => {
                            ui.scroll()
                                .flex_col()
                                .fill()
                                .px(24)
                                .py(20)
                                .gap(14)
                                .scrollbar(Scrollbar::Auto)
                                .children(|ui| {
                                    ui.column().w_fill().max_w(760).gap(12).children(|ui| {
                                        match category {
                                            SettingsCategory::Appearance => {
                                                appearance::render_appearance_category(
                                                    ui,
                                                    state,
                                                    ctx.settings,
                                                    &mut actions,
                                                );
                                            }
                                            SettingsCategory::Terminal => {
                                                terminal::render_terminal_category(
                                                    ui,
                                                    state,
                                                    ctx,
                                                    &mut actions,
                                                );
                                            }
                                            SettingsCategory::Sftp => {
                                                sftp::render_sftp_category(
                                                    ui,
                                                    state,
                                                    ctx.settings,
                                                    &mut actions,
                                                );
                                            }
                                            SettingsCategory::Hotkeys => {
                                                hotkeys::render_hotkeys_category(ui);
                                            }
                                            SettingsCategory::About => {
                                                about::render_about_category(ui, ctx, &mut actions);
                                            }
                                            SettingsCategory::Profiles => unreachable!(),
                                        }
                                    });
                                });
                        }
                    }
                });
        });

    actions
}

fn render_sidebar(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    profile_count: usize,
    actions: &mut Vec<SettingsAction>,
) {
    ui.column()
        .w(SETTINGS_SIDEBAR_WIDTH)
        .h_fill()
        .bg(ChromeColors::TITLEBAR_BG)
        .children(|ui| {
            // Sidebar header: Gear icon + "Settings".
            ui.row()
                .w_fill()
                .h(56)
                .px(16)
                .gap(8)
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Gear)
                        .size(16)
                        .text_color(ChromeColors::TAB_ACCENT);
                    ui.text(t!("settings.title"))
                        .text_size(14.5)
                        .font_semibold()
                        .text_color(ChromeColors::TEXT_PRIMARY);
                });

            ui.row()
                .w_fill()
                .h(1)
                .bg(ChromeColors::BORDER.alpha(0.7))
                .children(|_| {});

            // Vertical category navigation list.
            ui.column().w_fill().p(10).gap(4).children(|ui| {
                for &category in SettingsCategory::ALL {
                    let active = state.active_category == category;
                    let count_badge = (category == SettingsCategory::Profiles && profile_count > 0)
                        .then_some(profile_count);
                    let label = category.label();
                    let icon = category.icon();

                    let resp = ui.canvas(Sizing::FILL, 34).aria_label(&label).paint(|p| {
                        let (w, h) = p.size();
                        let hovered = p.response().hovered();
                        if active {
                            p.rounded(
                                Rect::new(0.0, 0.0, w, h),
                                6.0,
                                ChromeColors::TAB_ACCENT.alpha(0.16),
                            );
                            p.rounded(
                                Rect::new(1.5, (h - 16.0) * 0.5, 3.0, 16.0),
                                1.5,
                                ChromeColors::TAB_ACCENT,
                            );
                        } else if hovered {
                            p.rounded(
                                Rect::new(0.0, 0.0, w, h),
                                6.0,
                                ChromeColors::TAB_INACTIVE_HOVER,
                            );
                        }

                        let icon_color = if active {
                            ChromeColors::TAB_ACCENT
                        } else if hovered {
                            ChromeColors::TEXT_PRIMARY
                        } else {
                            ChromeColors::TEXT_MUTED
                        };
                        let text_color = if active || hovered {
                            ChromeColors::TEXT_PRIMARY
                        } else {
                            ChromeColors::TEXT_MUTED
                        };

                        p.icon(
                            icon,
                            Rect::new(11.0, (h - 14.0) * 0.5, 14.0, 14.0),
                            icon_color,
                        );
                        let font = Font::ui(12.0);
                        let badge_layout = count_badge.map(|count| {
                            let count_str = count.to_string();
                            let badge_font = Font::ui(10.5);
                            let cw = p.measure(badge_font, &count_str);
                            let bw = (cw + 8.0).max(18.0);
                            let bx = w - bw - 8.0;
                            (count_str, badge_font, cw, bw, bx)
                        });
                        let label_right = badge_layout
                            .as_ref()
                            .map_or(w - 10.0, |(_, _, _, _, bx)| bx - 6.0);
                        let avail = (label_right - 32.0).max(24.0);
                        let display_label =
                            truncate_for_width(&label, avail, |s| p.measure(font, s));
                        p.text(font, (32.0, (h - 15.0) * 0.5), &display_label, text_color);

                        if let Some((count_str, badge_font, cw, bw, bx)) = badge_layout {
                            let bh = 16.0;
                            let by = (h - bh) * 0.5;
                            p.rounded(
                                Rect::new(bx, by, bw, bh),
                                4.0,
                                if active {
                                    ChromeColors::TAB_ACCENT.alpha(0.26)
                                } else {
                                    ChromeColors::TAB_INACTIVE_HOVER
                                },
                            );
                            p.text(
                                badge_font,
                                (bx + (bw - cw) * 0.5, by + (bh - 12.5) * 0.5),
                                &count_str,
                                if active {
                                    ChromeColors::TAB_ACCENT
                                } else {
                                    ChromeColors::TEXT_MUTED
                                },
                            );
                        }
                    });
                    #[cfg(test)]
                    state.category_rects.push((category, resp.rect()));
                    if resp.clicked() {
                        actions.push(SettingsAction::SelectCategory(category));
                    }
                }
            });

            ui.spacer();

            ui.row()
                .w_fill()
                .h(1)
                .bg(ChromeColors::BORDER.alpha(0.7))
                .children(|_| {});

            ui.column().w_fill().px(14).py(10).gap(2).children(|ui| {
                ui.text(format_args!("Termc v{}", env!("CARGO_PKG_VERSION")))
                    .text_size(11)
                    .text_color(ChromeColors::TEXT_MUTED);
                ui.text(t!("settings.esc_to_close"))
                    .text_size(10.5)
                    .text_color(ChromeColors::TEXT_MUTED.alpha(0.75));
            });
        });
}

fn render_header(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    actions: &mut Vec<SettingsAction>,
) {
    let category = state.active_category;
    ui.row()
        .w_fill()
        .h(56)
        .px(24)
        .gap(12)
        .items_center()
        .children(|ui| {
            ui.icon(category.icon())
                .size(18)
                .text_color(ChromeColors::TAB_ACCENT);
            ui.column().gap(2).w_fill().children(|ui| {
                ui.text(category.label())
                    .text_size(15)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_PRIMARY);
                ui.text(category.subtitle())
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_MUTED)
                    .truncate();
            });

            let done_btn = ui.button(t!("common.done")).small().outline().response();
            if done_btn.clicked() {
                actions.push(SettingsAction::Close);
            }

            let close_label = t!("settings.close");
            let close_resp = ui.canvas(28, 28).aria_label(&close_label).paint(|p| {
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
                } else {
                    ChromeColors::TEXT_MUTED
                };
                p.icon(IconName::Close, Rect::new(7.0, 7.0, 14.0, 14.0), color);
            });
            ui.tooltip(&close_resp, t!("settings.close_tooltip"));
            #[cfg(test)]
            {
                state.close_button_rect = Some(close_resp.rect());
            }
            if close_resp.clicked() {
                actions.push(SettingsAction::Close);
            }
        });
}

/// Shared Tabby-style setting card row: title + muted description on left,
/// control slot on right.
pub(super) fn setting_row(
    ui: &mut Ui<'_>,
    title: impl Display,
    description: impl Display,
    control: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .px(16)
        .py(14)
        .gap(16)
        .rounded(8)
        .bg(CARD_BG)
        .border(1, ChromeColors::BORDER)
        .items_center()
        .children(|ui| {
            ui.column().w_fill().gap(3).children(|ui| {
                ui.text(title)
                    .text_size(13)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_PRIMARY);
                ui.text(description)
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_MUTED);
            });
            ui.row().gap(8).items_center().children(control);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::SshAuthMethod;
    use crate::ui::profiles::{ProfileNotice, ProfileNoticeTone};
    use cpui::{App, Context, Offscreen, Theme};
    use std::path::PathBuf;

    fn sample_shell() -> ShellProfile {
        ShellProfile {
            id: "pwsh".to_string(),
            name: "PowerShell 7".to_string(),
            program: "pwsh".to_string(),
            args: Vec::new(),
            cwd: None,
        }
    }

    fn test_profile(id: &str, name: &str, group: Option<&str>, host: &str) -> SshProfile {
        SshProfile {
            id: id.to_string(),
            name: name.to_string(),
            group: group.map(str::to_owned),
            host: host.to_string(),
            port: 22,
            username: "alice".to_string(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    struct SettingsHarness {
        state: SettingsViewState,
        profile_panel: ProfilePanelState,
        settings: AppSettings,
        shells: Vec<ShellProfile>,
        profiles: Vec<SshProfile>,
        groups: Vec<String>,
        settings_path: PathBuf,
        profiles_path: PathBuf,
        actions: Vec<SettingsAction>,
        blur_once: bool,
    }

    impl SettingsHarness {
        fn new(category: SettingsCategory) -> Self {
            Self {
                state: SettingsViewState {
                    open: true,
                    active_category: category,
                    ..Default::default()
                },
                profile_panel: ProfilePanelState::default(),
                settings: AppSettings::default(),
                shells: vec![
                    sample_shell(),
                    ShellProfile {
                        id: "cmd".to_string(),
                        name: "Command Prompt".to_string(),
                        program: "cmd.exe".to_string(),
                        args: Vec::new(),
                        cwd: None,
                    },
                ],
                profiles: vec![test_profile(
                    "p1",
                    "Prod API",
                    Some("SSH Config"),
                    "prod.example.com",
                )],
                groups: vec!["SSH Config".to_string()],
                settings_path: PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\settings.toml"),
                profiles_path: PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\profiles.toml"),
                actions: Vec::new(),
                blur_once: false,
            }
        }
    }

    impl App for SettingsHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            if std::mem::take(&mut self.blur_once) {
                ui.clear_focus();
            }
            let ctx = SettingsViewContext {
                settings: &self.settings,
                available_shells: &self.shells,
                default_shell: &self.shells[0],
                ssh_profiles: &self.profiles,
                ssh_groups: &self.groups,
                settings_path: &self.settings_path,
                profiles_path: &self.profiles_path,
            };
            let emitted = render_settings_view(ui, &mut self.state, &mut self.profile_panel, &ctx);
            for act in &emitted {
                if let SettingsAction::SelectCategory(cat) = act {
                    self.state.active_category = *cat;
                }
            }
            self.actions.extend(emitted);
        }
    }

    fn click_rect(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut SettingsHarness,
        rect: Rect,
    ) {
        ctx.input.pointer = Some((rect.x + rect.w * 0.5, rect.y + rect.h * 0.5));
        ctx.frame(target, app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(target, app);
        ctx.input.released = false;
        ctx.frame(target, app);
    }

    #[test]
    fn all_six_categories_render_switch_and_close_cleanly() {
        for &(w, h) in &[(1100.0, 700.0), (640.0, 420.0)] {
            let mut app = SettingsHarness::new(SettingsCategory::Appearance);
            let mut target = Offscreen::new(w, h, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut app);
            assert_eq!(app.state.category_rects.len(), SettingsCategory::ALL.len());

            for &category in SettingsCategory::ALL {
                let rect = app
                    .state
                    .category_rects
                    .iter()
                    .find(|(c, _)| *c == category)
                    .map(|(_, r)| *r)
                    .expect("category rect");
                click_rect(&mut ctx, &mut target, &mut app, rect);
                assert_eq!(app.state.active_category, category);
            }

            let close_rect = app.state.close_button_rect.expect("close button rect");
            app.actions.clear();
            click_rect(&mut ctx, &mut target, &mut app, close_rect);
            assert!(
                app.actions
                    .iter()
                    .any(|a| matches!(a, SettingsAction::Close)),
                "clicking X button must emit SettingsAction::Close"
            );

            let snap = target.snapshot();
            assert_eq!((snap.width, snap.height), (w as u32, h as u32));
        }
    }

    #[test]
    fn terminal_font_stepper_clamps_bounds_and_resets() {
        let mut app = SettingsHarness::new(SettingsCategory::Terminal);
        app.settings.font_size = crate::settings::MIN_FONT_SIZE;
        let mut target = Offscreen::new(1000.0, 640.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut app);

        // Minus button disabled at MIN_FONT_SIZE emits nothing.
        let minus = app.state.content_rects.font_minus_btn.expect("minus");
        app.actions.clear();
        click_rect(&mut ctx, &mut target, &mut app, minus);
        assert!(
            !app.actions
                .iter()
                .any(|a| matches!(a, SettingsAction::SetFontSize(_)))
        );

        // Plus button increments font size by 1.
        let plus = app.state.content_rects.font_plus_btn.expect("plus");
        app.actions.clear();
        click_rect(&mut ctx, &mut target, &mut app, plus);
        assert!(app.actions.iter().any(|a| matches!(
            a,
            SettingsAction::SetFontSize(sz) if (*sz - (crate::settings::MIN_FONT_SIZE + 1.0)).abs() < f32::EPSILON
        )));

        // Reset button emits ResetFontSize when not at default.
        let reset = app.state.content_rects.font_reset_btn.expect("reset");
        app.actions.clear();
        click_rect(&mut ctx, &mut target, &mut app, reset);
        assert!(
            app.actions
                .iter()
                .any(|a| matches!(a, SettingsAction::ResetFontSize))
        );

        // At MAX_FONT_SIZE, plus button emits nothing.
        app.settings.font_size = crate::settings::MAX_FONT_SIZE;
        ctx.frame(&mut target, &mut app);
        let plus = app.state.content_rects.font_plus_btn.expect("plus");
        app.actions.clear();
        click_rect(&mut ctx, &mut target, &mut app, plus);
        assert!(
            !app.actions
                .iter()
                .any(|a| matches!(a, SettingsAction::SetFontSize(_)))
        );
    }

    #[test]
    fn embedded_profiles_search_auto_selects_on_focus_reactivation_and_clears() {
        let mut app = SettingsHarness::new(SettingsCategory::Profiles);
        app.profile_panel.search_query = "prod-api".to_string();
        app.profile_panel.focus_search_pending = true;
        let mut target = Offscreen::new(1000.0, 640.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        // Frame 1 & 2: search box focuses and selects all "prod-api".
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.profile_panel.search_was_focused);
        assert!(!app.profile_panel.search_select_all_pending);

        // Typing a character replaces selected "prod-api" with "x".
        ctx.input.text = "x".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(app.profile_panel.search_query, "x");

        // Append more text, then blur search box.
        ctx.input.text = "yz".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(app.profile_panel.search_query, "xyz");

        app.blur_once = true;
        ctx.frame(&mut target, &mut app);
        assert!(!app.profile_panel.search_was_focused);

        // Re-activate by clicking into the search box at its actual layout rect.
        let rect = app.profile_panel.search_rect.expect("search box rect");
        let click_rect_inner = Rect::new(rect.x + rect.w * 0.25, rect.y, 10.0, rect.h);
        click_rect(&mut ctx, &mut target, &mut app, click_rect_inner);
        assert!(app.profile_panel.search_was_focused);

        ctx.input.text = "q".to_string();
        ctx.frame(&mut target, &mut app);
        ctx.input.text.clear();
        assert_eq!(app.profile_panel.search_query, "q");

        // Click the trailing clearable button just to the right of the inner text rect.
        let rect = app.profile_panel.search_rect.expect("updated search rect");
        let clear_rect = Rect::new(rect.x + rect.w + 8.0, rect.y, 8.0, rect.h);
        click_rect(&mut ctx, &mut target, &mut app, clear_rect);
        assert!(
            app.profile_panel.search_query.is_empty(),
            "clicking clear button should clear search query (rect={rect:?}, query={:?})",
            app.profile_panel.search_query
        );
    }

    #[test]
    fn embedded_profiles_shows_notice_and_clears_stale_selected_group() {
        let mut app = SettingsHarness::new(SettingsCategory::Profiles);
        app.profile_panel.selected_group = Some("RemovedGroup".to_string());
        app.profile_panel.notice = Some(ProfileNotice::success(
            "~/.ssh/config: parsed 3, imported 2 new, skipped 1.",
        ));
        let mut target = Offscreen::new(1000.0, 640.0, 1.0).expect("offscreen");
        let mut ctx =
            Context::new(Theme::dark().with_motion_effect(cpui::MotionEffect::Popup, false));

        ctx.frame(&mut target, &mut app);
        assert_eq!(app.profile_panel.selected_group, None);
        assert_eq!(
            app.profile_panel.notice.as_ref().map(|n| n.tone),
            Some(ProfileNoticeTone::Success)
        );
    }
}
