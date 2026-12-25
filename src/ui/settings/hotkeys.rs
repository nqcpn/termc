//! Hotkeys settings category: categorized keyboard and mouse shortcut reference.

use cpui::{Color, Ui};

use crate::ui::ChromeColors;

struct HotkeyEntry {
    keys: &'static str,
    description: &'static str,
}

struct HotkeySection {
    title: &'static str,
    entries: &'static [HotkeyEntry],
}

const HOTKEY_SECTIONS: &[HotkeySection] = &[
    HotkeySection {
        title: "Settings & Navigation",
        entries: &[
            HotkeyEntry {
                keys: "Ctrl+,",
                description: "Open or close Settings (restores last active category)",
            },
            HotkeyEntry {
                keys: "Ctrl+Shift+P",
                description: "Open Settings directly to SSH Profiles & Connections",
            },
            HotkeyEntry {
                keys: "Esc",
                description: "Close Settings or the Notification Center panel",
            },
        ],
    },
    HotkeySection {
        title: "Tabs & Layout",
        entries: &[
            HotkeyEntry {
                keys: "Ctrl+Shift+T",
                description: "Open a new default shell tab",
            },
            HotkeyEntry {
                keys: "Ctrl+Shift+W",
                description: "Close the active tab",
            },
            HotkeyEntry {
                keys: "Ctrl+Tab",
                description: "Switch to next tab",
            },
            HotkeyEntry {
                keys: "Ctrl+Shift+Tab",
                description: "Switch to previous tab",
            },
            HotkeyEntry {
                keys: "Ctrl+1..9",
                description: "Jump to tab 1–8, or last tab with Ctrl+9",
            },
            HotkeyEntry {
                keys: "Ctrl+Shift+,",
                description: "Toggle Vertical / Horizontal tab layout",
            },
        ],
    },
    HotkeySection {
        title: "Terminal & Zoom",
        entries: &[
            HotkeyEntry {
                keys: "Ctrl++ / Ctrl+=",
                description: "Zoom terminal font size in",
            },
            HotkeyEntry {
                keys: "Ctrl+-",
                description: "Zoom terminal font size out",
            },
            HotkeyEntry {
                keys: "Ctrl+0",
                description: "Reset terminal font size to 14px",
            },
            HotkeyEntry {
                keys: "Ctrl+C / Ctrl+Shift+C",
                description: "Copy selected text (Ctrl+C sends SIGINT when nothing is selected)",
            },
            HotkeyEntry {
                keys: "Ctrl+Shift+V / Shift+Insert",
                description: "Paste clipboard text into terminal",
            },
            HotkeyEntry {
                keys: "Enter",
                description: "Reconnect an exited or disconnected session",
            },
        ],
    },
    HotkeySection {
        title: "Mouse & Scrollback",
        entries: &[
            HotkeyEntry {
                keys: "Shift+Click / Drag",
                description: "Bypass terminal mouse reporting for local text selection",
            },
            HotkeyEntry {
                keys: "Shift+PageUp / PageDown",
                description: "Scroll terminal history by one page",
            },
            HotkeyEntry {
                keys: "Shift+Home / End",
                description: "Jump to top or bottom of scrollback history",
            },
        ],
    },
    HotkeySection {
        title: "SFTP",
        entries: &[HotkeyEntry {
            keys: "Ctrl+Shift+E",
            description: "Toggle SFTP file browser sidebar on SSH tabs",
        }],
    },
];

pub(super) fn render_hotkeys_category(ui: &mut Ui<'_>) {
    for section in HOTKEY_SECTIONS {
        ui.column()
            .w_fill()
            .rounded(8)
            .bg(Color::hex(0x161b26))
            .border(1, ChromeColors::BORDER)
            .overflow_hidden()
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(10)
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
                            ui.kbd(entry.keys);
                        });
                }
            });
    }
}
