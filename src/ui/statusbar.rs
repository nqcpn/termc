//! Bottom statusbar displaying session metadata, tab counter, scrollback state, and grid info.

use cpui::{Color, IconName, Ui};

use crate::ui::ChromeColors;

pub const STATUSBAR_HEIGHT: f32 = 24.0;

/// Snapshot of state shown in the statusbar.
pub struct StatusbarView<'a> {
    pub target_label: &'a str,
    pub is_ssh: bool,
    pub sftp_open: bool,
    pub tab_index: usize,
    pub tab_count: usize,
    pub cols: usize,
    pub rows: usize,
    pub font_size: f32,
    pub alive: bool,
    pub connected: bool,
    pub status_message: Option<&'a str>,
    pub exit_code: Option<u32>,
    pub scroll_offset: usize,
    pub last_error: Option<&'a str>,
}

/// Actions emitted from the statusbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusbarAction {
    Reconnect,
    ScrollToBottom,
    ToggleSftp,
}

/// Render the statusbar and return an optional user action.
pub fn render_statusbar(ui: &mut Ui<'_>, view: &StatusbarView<'_>) -> Option<StatusbarAction> {
    let mut action = None;

    let (status_label, status_color) = if let Some(err) = view.last_error {
        (format!("Error: {err}"), Color::hex(0xf87171))
    } else if view.alive && !view.connected {
        let msg = view.status_message.unwrap_or("Connecting…");
        (msg.to_string(), ChromeColors::STATUS_CONNECTING)
    } else if view.alive {
        let ok_text = if view.is_ssh {
            "SSH Online"
        } else {
            "ConPTY Online"
        };
        (ok_text.to_string(), ChromeColors::STATUS_ONLINE)
    } else if let Some(code) = view.exit_code {
        (format!("Exited ({code})"), ChromeColors::STATUS_EXITED)
    } else {
        ("Exited".to_string(), ChromeColors::STATUS_EXITED)
    };

    // 1px top divider above the statusbar.
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});

    ui.row()
        .w_fill()
        .h(STATUSBAR_HEIGHT)
        .px(12)
        .gap(14)
        .bg(ChromeColors::STATUSBAR_BG)
        .items_center()
        .children(|ui| {
            ui.text(format_args!(
                "Tab {}/{} · {}",
                view.tab_index + 1,
                view.tab_count.max(1),
                view.target_label
            ))
            .text_size(11)
            .text_color(ChromeColors::TEXT_MUTED);

            if view.scroll_offset > 0 {
                let jump = ui
                    .button(format!("Scrollback +{} (Shift+End)", view.scroll_offset))
                    .small()
                    .ghost();
                if jump.clicked() {
                    action = Some(StatusbarAction::ScrollToBottom);
                }
            }

            if !view.alive {
                let reconnect = ui
                    .button("Reconnect (Enter)")
                    .icon(IconName::Refresh)
                    .small()
                    .ghost();
                if reconnect.clicked() {
                    action = Some(StatusbarAction::Reconnect);
                }
            }

            ui.spacer();

            if view.is_ssh {
                let sftp_icon = if view.sftp_open {
                    IconName::PanelRight
                } else {
                    IconName::PanelRightCollapsed
                };
                let sftp_btn = if view.sftp_open {
                    ui.button("SFTP").icon(sftp_icon).small().primary()
                } else {
                    ui.button("SFTP").icon(sftp_icon).small().ghost()
                };
                if sftp_btn.clicked() {
                    action = Some(StatusbarAction::ToggleSftp);
                }
            }

            ui.text(format_args!(
                "{}x{} · {:.0}px",
                view.cols, view.rows, view.font_size
            ))
            .text_size(11)
            .text_color(ChromeColors::TEXT_MUTED);

            ui.text(&status_label)
                .text_size(11)
                .text_color(status_color);
        });

    action
}
