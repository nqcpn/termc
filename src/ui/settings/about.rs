//! About settings category: version, stack info, and config file paths.

use cpui::{Color, IconName, Ui};

use crate::ui::ChromeColors;
use crate::ui::settings::{SettingsAction, SettingsViewContext};

pub(super) fn render_about_category(
    ui: &mut Ui<'_>,
    ctx: &SettingsViewContext<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    // Identity card.
    ui.row()
        .w_fill()
        .p(18)
        .gap(14)
        .rounded(8)
        .bg(Color::hex(0x161b26))
        .border(1, ChromeColors::BORDER)
        .items_center()
        .children(|ui| {
            ui.row()
                .size(44, 44)
                .rounded(10)
                .bg(ChromeColors::TAB_ACCENT.alpha(0.16))
                .border(1, ChromeColors::TAB_ACCENT.alpha(0.4))
                .items_center()
                .justify_center()
                .children(|ui| {
                    ui.icon(IconName::Terminal)
                        .size(22)
                        .text_color(ChromeColors::TAB_ACCENT);
                });

            ui.column().w_fill().gap(4).children(|ui| {
                ui.row().gap(8).items_center().children(|ui| {
                    ui.text("Termc")
                        .text_size(16)
                        .font_semibold()
                        .text_color(ChromeColors::TEXT_PRIMARY);
                    ui.badge(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .primary();
                });
                ui.text(env!("CARGO_PKG_DESCRIPTION"))
                    .text_size(12)
                    .text_color(ChromeColors::TEXT_MUTED);
            });
        });

    // Stack info card.
    ui.column()
        .w_fill()
        .rounded(8)
        .bg(Color::hex(0x161b26))
        .border(1, ChromeColors::BORDER)
        .overflow_hidden()
        .children(|ui| {
            section_header(ui, "Runtime & UI Stack");
            info_kv_row(ui, "Language", "Rust (Edition 2024)");
            info_kv_row(ui, "UI Framework", "CPUI 0.4.3");
            info_kv_row(ui, "Terminal Engine", "alacritty_terminal 0.26.0");
            info_kv_row(ui, "SSH & SFTP", "russh 0.67.1 · russh-sftp 4.0.0");
        });

    // Config paths card.
    let config_dir_display = ctx
        .settings_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".to_string());
    let settings_path_display = ctx.settings_path.display().to_string();
    let profiles_path_display = ctx.profiles_path.display().to_string();

    ui.column()
        .w_fill()
        .rounded(8)
        .bg(Color::hex(0x161b26))
        .border(1, ChromeColors::BORDER)
        .overflow_hidden()
        .children(|ui| {
            section_header(ui, "Configuration Files");
            path_row(ui, "Config Directory", &config_dir_display, actions);
            path_row(ui, "Settings File", &settings_path_display, actions);
            path_row(ui, "SSH Profiles File", &profiles_path_display, actions);
        });
}

fn section_header(ui: &mut Ui<'_>, title: &str) {
    ui.row()
        .w_fill()
        .px(16)
        .py(10)
        .bg(ChromeColors::TAB_INACTIVE_BG)
        .items_center()
        .children(|ui| {
            ui.text(title)
                .text_size(12)
                .font_semibold()
                .text_color(ChromeColors::TEXT_PRIMARY);
        });
}

fn info_kv_row(ui: &mut Ui<'_>, label: &str, value: &str) {
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER.alpha(0.7))
        .children(|_| {});
    ui.row()
        .w_fill()
        .px(16)
        .py(10)
        .gap(16)
        .items_center()
        .children(|ui| {
            ui.text(label)
                .text_size(12)
                .text_color(ChromeColors::TEXT_MUTED)
                .w(150);
            ui.text(value)
                .mono()
                .text_size(12)
                .text_color(ChromeColors::TEXT_PRIMARY);
        });
}

fn path_row(ui: &mut Ui<'_>, label: &str, path: &str, actions: &mut Vec<SettingsAction>) {
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER.alpha(0.7))
        .children(|_| {});
    ui.row()
        .w_fill()
        .px(16)
        .py(10)
        .gap(12)
        .items_center()
        .children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(label)
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_MUTED);
                ui.text(path)
                    .mono()
                    .text_size(11.5)
                    .text_color(ChromeColors::TEXT_PRIMARY)
                    .truncate();
            });
            if ui
                .button("Copy")
                .icon(IconName::Copy)
                .small()
                .outline()
                .clicked()
            {
                actions.push(SettingsAction::CopyText(path.to_string()));
            }
        });
}
