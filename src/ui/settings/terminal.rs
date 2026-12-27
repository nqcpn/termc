//! Terminal settings category: default shell, font size, cursor blink, and scrollback.

use cpui::{Font, IconName, Ui};

use crate::i18n::t;
use crate::settings::{DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE};
use crate::ui::ChromeColors;
use crate::ui::settings::{
    SCROLLBACK_PRESETS, SettingsAction, SettingsViewContext, SettingsViewState, setting_row,
};

pub(super) fn render_terminal_category(
    ui: &mut Ui<'_>,
    state: &mut SettingsViewState,
    ctx: &SettingsViewContext<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    let settings = ctx.settings;

    // 1. Default local shell picker.
    let auto_name = ctx
        .available_shells
        .first()
        .map(|s| s.display_name())
        .unwrap_or_else(|| ctx.default_shell.display_name());
    let mut options: Vec<(Option<String>, String)> =
        Vec::with_capacity(1 + ctx.available_shells.len());
    options.push((
        None,
        t!(
            "settings_pages.terminal.auto_shell",
            name = auto_name.as_ref()
        )
        .into_owned(),
    ));
    for shell in ctx.available_shells {
        options.push((Some(shell.id.clone()), shell.display_name().into_owned()));
    }
    let mut selected_shell: Option<String> = settings
        .default_shell_id
        .as_deref()
        .filter(|id| ctx.available_shells.iter().any(|s| s.id == *id))
        .map(str::to_owned);

    let select_w = {
        let fs = ui.font_system();
        let font = Font::ui(14.0);
        let widest = options
            .iter()
            .map(|(_, label)| fs.measure(font, label))
            .fold(0.0_f32, f32::max);
        (widest + 58.0).ceil().clamp(260.0, 420.0)
    };

    setting_row(
        ui,
        t!("settings_pages.terminal.default_shell"),
        t!("settings_pages.terminal.default_shell_desc"),
        |ui| {
            let resp = ui
                .select(&mut selected_shell, &options)
                .w(select_w)
                .response();
            #[cfg(test)]
            {
                state.content_rects.default_shell_select = Some(resp.rect());
            }
            if resp.changed() {
                actions.push(SettingsAction::SetDefaultShellId(selected_shell));
            }
        },
    );

    // 2. Font size stepper & reset to 14px.
    let at_min = settings.font_size <= MIN_FONT_SIZE + f32::EPSILON;
    let at_max = settings.font_size >= MAX_FONT_SIZE - f32::EPSILON;
    let at_default = (settings.font_size - DEFAULT_FONT_SIZE).abs() <= f32::EPSILON;
    setting_row(
        ui,
        t!("settings_pages.terminal.font_size"),
        t!("settings_pages.terminal.font_size_desc"),
        |ui| {
            let minus_label = t!("settings_pages.terminal.decrease_font_size");
            let minus_resp = ui
                .button("-")
                .small()
                .outline()
                .disabled(at_min)
                .aria_label(&minus_label)
                .response();
            #[cfg(test)]
            {
                state.content_rects.font_minus_btn = Some(minus_resp.rect());
            }
            if minus_resp.clicked() && !at_min {
                let next = (settings.font_size - 1.0).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                actions.push(SettingsAction::SetFontSize(next));
            }

            ui.row()
                .w(64)
                .h(26)
                .rounded(5)
                .bg(ChromeColors::TAB_INACTIVE_BG)
                .border(1, ChromeColors::TAB_BORDER)
                .items_center()
                .justify_center()
                .children(|ui| {
                    ui.text(format_args!("{:.0} px", settings.font_size))
                        .mono()
                        .text_size(12)
                        .text_color(ChromeColors::TEXT_PRIMARY);
                });

            let plus_label = t!("settings_pages.terminal.increase_font_size");
            let plus_resp = ui
                .button("+")
                .small()
                .outline()
                .disabled(at_max)
                .aria_label(&plus_label)
                .response();
            #[cfg(test)]
            {
                state.content_rects.font_plus_btn = Some(plus_resp.rect());
            }
            if plus_resp.clicked() && !at_max {
                let next = (settings.font_size + 1.0).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                actions.push(SettingsAction::SetFontSize(next));
            }

            let reset_resp = ui
                .button(t!("common.reset"))
                .icon(IconName::RotateCcw)
                .small()
                .ghost()
                .disabled(at_default)
                .tooltip(t!("settings_pages.terminal.reset_font_tooltip"))
                .response();
            #[cfg(test)]
            {
                state.content_rects.font_reset_btn = Some(reset_resp.rect());
            }
            if reset_resp.clicked() && !at_default {
                actions.push(SettingsAction::ResetFontSize);
            }
        },
    );

    // 3. Cursor blink toggle.
    let mut blink = settings.cursor_blink;
    let cursor_blink_title = t!("settings_pages.terminal.cursor_blink");
    setting_row(
        ui,
        &cursor_blink_title,
        t!("settings_pages.terminal.cursor_blink_desc"),
        |ui| {
            let resp = ui
                .switch(&mut blink, "")
                .aria_label(&cursor_blink_title)
                .response();
            #[cfg(test)]
            {
                state.content_rects.cursor_blink_switch = Some(resp.rect());
            }
            if resp.changed() {
                actions.push(SettingsAction::SetCursorBlink(blink));
            }
        },
    );

    // 4. Scrollback history selector.
    let is_custom = !SCROLLBACK_PRESETS.contains(&settings.scrollback_lines);
    setting_row(
        ui,
        t!("settings_pages.terminal.scrollback_history"),
        t!("settings_pages.terminal.scrollback_history_desc"),
        |ui| {
            for &preset in SCROLLBACK_PRESETS {
                let active = settings.scrollback_lines == preset;
                let label = format_lines(preset);
                let resp = if active {
                    ui.button(&label).small().primary().response()
                } else {
                    ui.button(&label).small().outline().response()
                };
                #[cfg(test)]
                state
                    .content_rects
                    .scrollback_presets
                    .push((preset, resp.rect()));
                if resp.clicked() && !active {
                    actions.push(SettingsAction::SetScrollbackLines(preset));
                }
            }
            if is_custom {
                ui.badge(t!(
                    "settings_pages.terminal.scrollback_custom",
                    lines = format_lines(settings.scrollback_lines)
                ))
                .primary();
            }
        },
    );

    #[cfg(not(test))]
    let _ = state;
}

fn format_lines(lines: usize) -> String {
    let digits = lines.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cpui::{App, Context, Offscreen, Theme, Ui};

    use crate::i18n::{LanguagePreference, ResolvedLocale, apply_locale, t};
    use crate::profile::{SshAuthMethod, SshProfile};
    use crate::session::ShellProfile;
    use crate::settings::AppSettings;
    use crate::ui::profiles::{ProfileNotice, ProfilePanelState};
    use crate::ui::settings::{SettingsViewContext, SettingsViewState};

    struct LocaleGuard;

    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            let _ = apply_locale(LanguagePreference::Auto);
        }
    }

    #[test]
    fn settings_pages_render_and_translate_in_en_and_zh_cn() {
        let _guard = LocaleGuard;

        struct PagesHarness {
            state: SettingsViewState,
            profile_panel: ProfilePanelState,
            settings: AppSettings,
            shells: Vec<ShellProfile>,
            profiles: Vec<SshProfile>,
            groups: Vec<String>,
            settings_path: PathBuf,
            profiles_path: PathBuf,
        }

        impl App for PagesHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let ctx = SettingsViewContext {
                    settings: &self.settings,
                    available_shells: &self.shells,
                    default_shell: &self.shells[0],
                    ssh_profiles: &self.profiles,
                    ssh_groups: &self.groups,
                    settings_path: &self.settings_path,
                    profiles_path: &self.profiles_path,
                };
                let mut actions = Vec::new();
                super::render_terminal_category(ui, &mut self.state, &ctx, &mut actions);
                super::super::profiles::render_profiles_category(
                    ui,
                    &mut self.state,
                    &mut self.profile_panel,
                    &ctx,
                    &mut actions,
                );
                super::super::sftp::render_sftp_category(
                    ui,
                    &mut self.state,
                    &self.settings,
                    &mut actions,
                );
                super::super::hotkeys::render_hotkeys_category(ui);
                super::super::about::render_about_category(ui, &ctx, &mut actions);
            }
        }

        for (pref, expected_locale) in [
            (LanguagePreference::En, ResolvedLocale::En),
            (LanguagePreference::ZhCn, ResolvedLocale::ZhCn),
        ] {
            assert_eq!(apply_locale(pref), expected_locale);

            if expected_locale == ResolvedLocale::En {
                assert_eq!(
                    t!("settings_pages.terminal.default_shell"),
                    "Default local shell"
                );
                assert_eq!(
                    t!(
                        "settings_pages.terminal.scrollback_custom",
                        lines = "12,345"
                    ),
                    "Custom: 12,345"
                );
                assert_eq!(
                    t!("settings_pages.sftp.show_hidden"),
                    "Show hidden files by default"
                );
                assert_eq!(
                    t!("settings_pages.hotkeys.sections.tabs_layout"),
                    "Tabs & Layout"
                );
                assert_eq!(t!("settings_pages.about.stack_title"), "Runtime & UI Stack");
                assert_eq!(t!("profiles.list.count_many", count = 2), "2 profiles");
            } else {
                assert_eq!(
                    t!("settings_pages.terminal.default_shell"),
                    "默认本地 Shell"
                );
                assert_eq!(
                    t!(
                        "settings_pages.terminal.scrollback_custom",
                        lines = "12,345"
                    ),
                    "自定义: 12,345"
                );
                assert_eq!(t!("settings_pages.sftp.show_hidden"), "默认显示隐藏文件");
                assert_eq!(
                    t!("settings_pages.hotkeys.sections.tabs_layout"),
                    "标签页与布局"
                );
                assert_eq!(
                    t!("settings_pages.about.stack_title"),
                    "运行环境与 UI 技术栈"
                );
                assert_eq!(t!("profiles.list.count_many", count = 2), "2 个配置");
            }

            let mut app = PagesHarness {
                state: SettingsViewState::default(),
                profile_panel: ProfilePanelState {
                    notice: Some(ProfileNotice::info("notice")),
                    ..Default::default()
                },
                settings: AppSettings {
                    scrollback_lines: 12_345,
                    ..Default::default()
                },
                shells: vec![ShellProfile {
                    id: "pwsh".to_string(),
                    name: "PowerShell 7".to_string(),
                    program: "pwsh".to_string(),
                    args: Vec::new(),
                    cwd: None,
                }],
                profiles: vec![
                    SshProfile {
                        id: "p1".to_string(),
                        name: "Prod API".to_string(),
                        group: Some("Prod".to_string()),
                        host: "prod.example.com".to_string(),
                        port: 22,
                        username: "alice".to_string(),
                        auth: SshAuthMethod::Password,
                        keepalive_secs: 30,
                    },
                    SshProfile {
                        id: "p2".to_string(),
                        name: "Bastion".to_string(),
                        group: None,
                        host: "bastion.example.com".to_string(),
                        port: 2222,
                        username: "ops".to_string(),
                        auth: SshAuthMethod::PrivateKey {
                            key_path: PathBuf::from(r"C:\Users\ops\.ssh\id_ed25519"),
                        },
                        keepalive_secs: 0,
                    },
                ],
                groups: vec!["Prod".to_string()],
                settings_path: PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\settings.toml"),
                profiles_path: PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\profiles.toml"),
            };

            let mut target = Offscreen::new(1100.0, 900.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::dark());
            ctx.frame(&mut target, &mut app);
        }
    }
}
