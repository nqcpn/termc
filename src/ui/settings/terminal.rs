//! Terminal settings category: default shell, font size, cursor blink, and scrollback.

use cpui::{Color, IconName, Ui};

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
        .map(|s| s.name.as_str())
        .unwrap_or(ctx.default_shell.name.as_str());
    let mut options: Vec<(Option<String>, String)> =
        Vec::with_capacity(1 + ctx.available_shells.len());
    options.push((None, format!("Auto ({auto_name})")));
    for shell in ctx.available_shells {
        options.push((Some(shell.id.clone()), shell.name.clone()));
    }
    let mut selected_shell: Option<String> = settings
        .default_shell_id
        .as_deref()
        .filter(|id| ctx.available_shells.iter().any(|s| s.id == *id))
        .map(str::to_owned);

    setting_row(
        ui,
        "Default local shell",
        "Shell launched when opening a new window or clicking New Tab (+).",
        |ui| {
            let resp = ui.select(&mut selected_shell, &options).w(230).response();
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
        "Font size",
        "Terminal monospace size in logical points (10–28 px). Also adjustable with Ctrl++ / Ctrl+- / Ctrl+0.",
        |ui| {
            let minus_resp = ui
                .button("-")
                .small()
                .outline()
                .disabled(at_min)
                .aria_label("Decrease font size")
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
                .w(58)
                .h(26)
                .rounded(5)
                .bg(Color::hex(0x10141c))
                .border(1, ChromeColors::TAB_BORDER)
                .items_center()
                .justify_center()
                .children(|ui| {
                    ui.text(format_args!("{:.0} px", settings.font_size))
                        .mono()
                        .text_size(12)
                        .text_color(ChromeColors::TEXT_PRIMARY);
                });

            let plus_resp = ui
                .button("+")
                .small()
                .outline()
                .disabled(at_max)
                .aria_label("Increase font size")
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
                .button("Reset")
                .icon(IconName::RotateCcw)
                .small()
                .ghost()
                .disabled(at_default)
                .tooltip("Reset to 14px")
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
    setting_row(
        ui,
        "Cursor blink",
        "Blink the terminal cursor while the window and terminal viewport are focused.",
        |ui| {
            let resp = ui
                .switch(&mut blink, "")
                .aria_label("Cursor blink")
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
        "Scrollback history",
        "Maximum lines retained per newly created terminal session.",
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
                ui.badge(format!(
                    "Custom: {}",
                    format_lines(settings.scrollback_lines)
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
