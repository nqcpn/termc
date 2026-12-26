//! Hotkeys settings category: categorized keyboard and mouse shortcut reference.

use std::borrow::Cow;

use cpui::{Color, Ui};

use crate::i18n::t;
use crate::ui::ChromeColors;

struct HotkeyEntry {
    keys: Cow<'static, str>,
    description: Cow<'static, str>,
}

struct HotkeySection {
    title: Cow<'static, str>,
    entries: Vec<HotkeyEntry>,
}

fn hotkey_sections() -> Vec<HotkeySection> {
    vec![
        HotkeySection {
            title: t!("settings_pages.hotkeys.sections.settings_nav"),
            entries: vec![
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+,"),
                    description: t!("settings_pages.hotkeys.open_close_settings"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+P"),
                    description: t!("settings_pages.hotkeys.open_profiles"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Esc"),
                    description: t!("settings_pages.hotkeys.close_overlay"),
                },
            ],
        },
        HotkeySection {
            title: t!("settings_pages.hotkeys.sections.tabs_layout"),
            entries: vec![
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+T"),
                    description: t!("settings_pages.hotkeys.new_tab"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+W"),
                    description: t!("settings_pages.hotkeys.close_tab"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Tab"),
                    description: t!("settings_pages.hotkeys.next_tab"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+Tab"),
                    description: t!("settings_pages.hotkeys.prev_tab"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+1..9"),
                    description: t!("settings_pages.hotkeys.jump_tab"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+,"),
                    description: t!("settings_pages.hotkeys.toggle_tab_layout"),
                },
            ],
        },
        HotkeySection {
            title: t!("settings_pages.hotkeys.sections.terminal_zoom"),
            entries: vec![
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl++ / Ctrl+="),
                    description: t!("settings_pages.hotkeys.zoom_in"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+-"),
                    description: t!("settings_pages.hotkeys.zoom_out"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+0"),
                    description: t!("settings_pages.hotkeys.zoom_reset"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+C / Ctrl+Shift+C"),
                    description: t!("settings_pages.hotkeys.copy"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Ctrl+Shift+V / Shift+Insert"),
                    description: t!("settings_pages.hotkeys.paste"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Enter"),
                    description: t!("settings_pages.hotkeys.reconnect"),
                },
            ],
        },
        HotkeySection {
            title: t!("settings_pages.hotkeys.sections.mouse_scrollback"),
            entries: vec![
                HotkeyEntry {
                    keys: t!("settings_pages.hotkeys.keys.local_select"),
                    description: t!("settings_pages.hotkeys.local_select"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Shift+PageUp / PageDown"),
                    description: t!("settings_pages.hotkeys.scroll_page"),
                },
                HotkeyEntry {
                    keys: Cow::Borrowed("Shift+Home / End"),
                    description: t!("settings_pages.hotkeys.scroll_extremes"),
                },
            ],
        },
        HotkeySection {
            title: t!("settings_pages.hotkeys.sections.sftp"),
            entries: vec![HotkeyEntry {
                keys: Cow::Borrowed("Ctrl+Shift+E"),
                description: t!("settings_pages.hotkeys.toggle_sftp"),
            }],
        },
    ]
}

pub(super) fn render_hotkeys_category(ui: &mut Ui<'_>) {
    for section in hotkey_sections() {
        ui.column()
            .w_fill()
            .rounded(8)
            .bg(Color::hex(0x161b26))
            .border(1, ChromeColors::BORDER)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(10)
                    .rounded_t(7)
                    .bg(ChromeColors::TAB_INACTIVE_BG)
                    .items_center()
                    .children(|ui| {
                        ui.text(section.title)
                            .text_size(12)
                            .font_semibold()
                            .text_color(ChromeColors::TEXT_PRIMARY);
                    });

                for entry in section.entries {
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
                            ui.text(entry.description)
                                .text_size(12)
                                .text_color(ChromeColors::TEXT_MUTED)
                                .w_fill();
                            ui.kbd(&entry.keys);
                        });
                }
            });
    }
}
