//! Bottom statusbar displaying concise connection state, session metadata,
//! scrollback/reconnect controls, SFTP toggle, grid info, and notification bell.

use std::borrow::Cow;

use cpui::{Color, Font, IconName, Rect, Ui};

use crate::i18n::t;
use crate::ui::ChromeColors;
use crate::ui::notifications::NotificationLevel;

pub const STATUSBAR_HEIGHT: f32 = 24.0;

/// Coarse connection state shown at the bottom-left edge of the statusbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatusKind {
    Connected,
    Connecting,
    Disconnected,
    Exited,
    Error,
}

/// Concise bottom-left status badge (guaranteed never to contain raw error text).
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionStatusBadge {
    pub kind: ConnectionStatusKind,
    pub label: Cow<'static, str>,
    pub color: Color,
}

/// Map raw session flags into a crisp 1-word bottom-left status label and color.
pub fn format_connection_status(
    alive: bool,
    connected: bool,
    is_ssh: bool,
    has_error: bool,
    has_active_session: bool,
) -> ConnectionStatusBadge {
    if has_error {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Error,
            label: t!("statusbar.status.error"),
            color: ChromeColors::STATUS_EXITED,
        }
    } else if !has_active_session {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Disconnected,
            label: t!("statusbar.status.disconnected"),
            color: ChromeColors::TEXT_MUTED,
        }
    } else if alive && !connected {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Connecting,
            label: t!("statusbar.status.connecting"),
            color: ChromeColors::STATUS_CONNECTING,
        }
    } else if alive {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Connected,
            label: t!("statusbar.status.connected"),
            color: ChromeColors::STATUS_ONLINE,
        }
    } else if is_ssh {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Disconnected,
            label: t!("statusbar.status.disconnected"),
            color: ChromeColors::STATUS_EXITED,
        }
    } else {
        ConnectionStatusBadge {
            kind: ConnectionStatusKind::Exited,
            label: t!("statusbar.status.exited"),
            color: ChromeColors::STATUS_EXITED,
        }
    }
}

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
    pub has_error: bool,
    pub scroll_offset: usize,
    pub unread_notifications: usize,
    pub highest_unread_level: Option<NotificationLevel>,
    pub notifications_open: bool,
}

/// Actions emitted from the statusbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusbarAction {
    Reconnect,
    ScrollToBottom,
    ToggleSftp,
    ToggleNotifications,
    OpenNotifications,
}

/// Output produced by [`render_statusbar`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusbarOutput {
    pub action: Option<StatusbarAction>,
    pub bell_rect: Rect,
    pub error_status_rect: Option<Rect>,
}

/// Render the statusbar and return any emitted action plus anchor rectangles.
pub fn render_statusbar(ui: &mut Ui<'_>, view: &StatusbarView<'_>) -> StatusbarOutput {
    let mut output = StatusbarOutput::default();
    let badge = format_connection_status(
        view.alive,
        view.connected,
        view.is_ssh,
        view.has_error,
        view.tab_count > 0,
    );

    // 1px top divider above the statusbar.
    ui.row()
        .w_fill()
        .h(1)
        .bg(ChromeColors::BORDER)
        .children(|_| {});

    ui.row()
        .w_fill()
        .h(STATUSBAR_HEIGHT)
        .pl(8)
        .pr(6)
        .gap(12)
        .bg(ChromeColors::STATUSBAR_BG)
        .items_center()
        .children(|ui| {
            // Bottom-left compact connection status indicator (dot + 1-word label).
            let is_error = badge.kind == ConnectionStatusKind::Error;
            let (_, status_resp) = ui
                .row()
                .h(20)
                .px(6)
                .gap(5)
                .rounded(4)
                .items_center()
                .when(is_error, |r| {
                    r.hover(|s| s.bg(ChromeColors::WINDOW_BTN_HOVER))
                })
                .children_with_response(|ui| {
                    ui.row()
                        .size(6, 6)
                        .rounded_full()
                        .bg(badge.color)
                        .children(|_| {});
                    ui.text(&*badge.label).text_size(11).text_color(badge.color);
                });
            let status_tip = match badge.kind {
                ConnectionStatusKind::Error => t!("statusbar.tooltip.error"),
                ConnectionStatusKind::Connected => t!("statusbar.tooltip.connected"),
                ConnectionStatusKind::Connecting => t!("statusbar.tooltip.connecting"),
                ConnectionStatusKind::Disconnected => t!("statusbar.tooltip.disconnected"),
                ConnectionStatusKind::Exited => t!("statusbar.tooltip.exited"),
            };
            ui.tooltip(&status_resp, &status_tip);
            if is_error {
                output.error_status_rect = Some(status_resp.rect());
                if status_resp.clicked() {
                    output.action = Some(StatusbarAction::OpenNotifications);
                }
            }

            let session_meta = if view.tab_count > 0 {
                t!(
                    "statusbar.tab_meta",
                    index = view.tab_index + 1,
                    count = view.tab_count,
                    target = view.target_label
                )
                .into_owned()
            } else {
                view.target_label.to_string()
            };
            ui.text(&session_meta)
                .text_size(11)
                .text_color(ChromeColors::TEXT_MUTED);

            if view.scroll_offset > 0 {
                let jump_label = t!("statusbar.scrollback", lines = view.scroll_offset);
                if statusbar_pill_button(ui, None, &jump_label, false) {
                    output.action = Some(StatusbarAction::ScrollToBottom);
                }
            }

            if !view.alive {
                let reconnect_label = t!("statusbar.reconnect");
                if statusbar_pill_button(ui, Some(IconName::Refresh), &reconnect_label, false) {
                    output.action = Some(StatusbarAction::Reconnect);
                }
            }

            ui.spacer();

            if view.is_ssh {
                let sftp_icon = if view.sftp_open {
                    IconName::PanelRight
                } else {
                    IconName::PanelRightCollapsed
                };
                let sftp_label = t!("statusbar.sftp");
                if statusbar_pill_button(ui, Some(sftp_icon), &sftp_label, view.sftp_open) {
                    output.action = Some(StatusbarAction::ToggleSftp);
                }
            }

            ui.text(format_args!(
                "{}x{} · {:.0}px",
                view.cols, view.rows, view.font_size
            ))
            .text_size(11)
            .text_color(ChromeColors::TEXT_MUTED);

            // Far bottom-right Notification Bell button.
            let unread = view.unread_notifications;
            let count_text = if unread > 99 {
                "99+".to_string()
            } else {
                unread.to_string()
            };
            let bell_w: u32 = if unread == 0 {
                24
            } else {
                let count_w = ui.font_system().measure(Font::ui(10.5), &count_text);
                (22.0 + count_w + 6.0).ceil().max(32.0) as u32
            };
            let accent = view
                .highest_unread_level
                .unwrap_or(NotificationLevel::Info)
                .color();
            let notifications_open = view.notifications_open;
            let bell_resp = ui
                .canvas(bell_w, 20)
                .aria_label(t!("statusbar.notifications"))
                .paint(|p| {
                    let (w, h) = p.size();
                    let hovered = p.response().hovered();
                    let btn_bg = if notifications_open {
                        ChromeColors::TAB_ACCENT.alpha(0.22)
                    } else if hovered {
                        ChromeColors::WINDOW_BTN_HOVER
                    } else {
                        ChromeColors::STATUSBAR_BG
                    };
                    if notifications_open || hovered {
                        p.rounded(Rect::new(0.0, 0.0, w, h), 4.0, btn_bg);
                    }

                    let icon_color = if unread > 0 {
                        accent
                    } else if notifications_open || hovered {
                        ChromeColors::TEXT_PRIMARY
                    } else {
                        ChromeColors::TEXT_MUTED
                    };
                    let icon_x = if unread == 0 { (w - 13.0) * 0.5 } else { 5.0 };
                    let icon_y = (h - 13.0) * 0.5;
                    p.icon(
                        IconName::Bell,
                        Rect::new(icon_x, icon_y, 13.0, 13.0),
                        icon_color,
                    );

                    if unread > 0 {
                        // Subtle cutout ring + unread severity dot on top-right of the bell.
                        p.rounded(Rect::new(13.5, 1.5, 7.0, 7.0), 3.5, btn_bg);
                        p.rounded(Rect::new(14.5, 2.5, 5.0, 5.0), 2.5, accent);

                        let font = Font::ui(10.5);
                        p.text(font, (22.0, (h - 12.5) * 0.5), &count_text, accent);
                    }
                });

            let bell_tip = if unread == 0 {
                t!("statusbar.notifications")
            } else {
                t!("statusbar.notifications_unread", count = unread)
            };
            ui.tooltip(&bell_resp, &bell_tip);
            output.bell_rect = bell_resp.rect();
            if bell_resp.clicked() {
                output.action = Some(StatusbarAction::ToggleNotifications);
            }
        });

    output
}

/// Compact 20px-tall pill button sized to the measured width of `label` so
/// statusbar actions never clip vertically or horizontally inside the 24px bar.
fn statusbar_pill_button(
    ui: &mut Ui<'_>,
    icon: Option<IconName>,
    label: &str,
    primary: bool,
) -> bool {
    let font = Font::ui(11.0);
    let text_w = ui.font_system().measure(font, label);
    let icon_space = if icon.is_some() { 16.0 } else { 0.0 };
    let pad_x = 7.0;
    let width = (pad_x * 2.0 + icon_space + text_w).ceil().max(24.0) as u32;
    let label_owned = label.to_string();

    let resp = ui.canvas(width, 20).aria_label(&label_owned).paint(|p| {
        let (w, h) = p.size();
        let hovered = p.response().hovered();
        let bg = if primary {
            if hovered {
                ChromeColors::TAB_ACCENT.alpha(0.32)
            } else {
                ChromeColors::TAB_ACCENT.alpha(0.22)
            }
        } else if hovered {
            ChromeColors::WINDOW_BTN_HOVER
        } else {
            ChromeColors::STATUSBAR_BG
        };
        if primary || hovered {
            p.rounded(Rect::new(0.0, 0.0, w, h), 4.0, bg);
        }
        let fg = if primary {
            ChromeColors::TAB_ACCENT
        } else if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        let mut x = pad_x;
        if let Some(icon_name) = icon {
            p.icon(icon_name, Rect::new(x, (h - 12.0) * 0.5, 12.0, 12.0), fg);
            x += 16.0;
        }
        p.text(font, (x, (h - 13.5) * 0.5), &label_owned, fg);
    });
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};

    #[test]
    fn format_connection_status_returns_crisp_short_labels() {
        let cases = [
            (
                true,
                true,
                false,
                false,
                true,
                ConnectionStatusKind::Connected,
                "Connected",
            ),
            (
                true,
                true,
                true,
                false,
                true,
                ConnectionStatusKind::Connected,
                "Connected",
            ),
            (
                true,
                false,
                true,
                false,
                true,
                ConnectionStatusKind::Connecting,
                "Connecting",
            ),
            (
                false,
                false,
                true,
                false,
                true,
                ConnectionStatusKind::Disconnected,
                "Disconnected",
            ),
            (
                false,
                false,
                false,
                false,
                true,
                ConnectionStatusKind::Exited,
                "Exited",
            ),
            (
                false,
                false,
                false,
                false,
                false,
                ConnectionStatusKind::Disconnected,
                "Disconnected",
            ),
            (
                true,
                false,
                true,
                true,
                true,
                ConnectionStatusKind::Error,
                "Error",
            ),
            (
                false,
                false,
                false,
                true,
                false,
                ConnectionStatusKind::Error,
                "Error",
            ),
        ];

        for (alive, connected, is_ssh, has_error, has_active, expected_kind, expected_label) in
            cases
        {
            let badge = format_connection_status(alive, connected, is_ssh, has_error, has_active);
            assert_eq!(badge.kind, expected_kind);
            assert_eq!(badge.label, expected_label);
            assert!(
                badge.label.split_whitespace().count() <= 2,
                "status label must stay 1-2 words, got {:?}",
                badge.label
            );
            assert!(!badge.label.contains("SSH"));
            assert!(!badge.label.contains("ConPTY"));
            assert!(!badge.label.contains(':'));
        }
    }

    #[test]
    fn offscreen_statusbar_bell_and_error_badge_emit_actions() {
        struct BarHarness {
            out: StatusbarOutput,
            last_action: Option<StatusbarAction>,
        }

        impl App for BarHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().children(|ui| {
                    ui.spacer();
                    let view = StatusbarView {
                        target_label: "SSH · root@10.0.0.5:22",
                        is_ssh: true,
                        sftp_open: false,
                        tab_index: 0,
                        tab_count: 1,
                        cols: 80,
                        rows: 24,
                        font_size: 14.0,
                        alive: false,
                        connected: false,
                        has_error: true,
                        scroll_offset: 0,
                        unread_notifications: 3,
                        highest_unread_level: Some(NotificationLevel::Error),
                        notifications_open: false,
                    };
                    self.out = render_statusbar(ui, &view);
                    if self.out.action.is_some() {
                        self.last_action = self.out.action;
                    }
                });
            }
        }

        let mut harness = BarHarness {
            out: StatusbarOutput::default(),
            last_action: None,
        };
        let mut target = Offscreen::new(900.0, 120.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);

        let bell = harness.out.bell_rect;
        assert!(
            bell.right() >= 880.0 && bell.right() <= 900.0,
            "notification bell must sit at far right edge, got {bell:?}"
        );
        let err_rect = harness
            .out
            .error_status_rect
            .expect("error badge rect must be populated");
        assert!(
            err_rect.x < 100.0,
            "error badge must sit at bottom-left edge, got {err_rect:?}"
        );

        let snap = target.snapshot();
        let mut bell_has_red_badge = false;
        let x0 = bell.x.max(0.0) as usize;
        let x1 = bell.right().min(snap.width as f32) as usize;
        let y0 = bell.y.max(0.0) as usize;
        let y1 = bell.bottom().min(snap.height as f32) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let px = snap.pixels[y * snap.width as usize + x];
                let r = ((px >> 16) & 0xff) as i32;
                let g = ((px >> 8) & 0xff) as i32;
                let b = (px & 0xff) as i32;
                if (r - 0xf8).abs() <= 20 && (g - 0x71).abs() <= 20 && (b - 0x71).abs() <= 20 {
                    bell_has_red_badge = true;
                }
            }
        }
        assert!(
            bell_has_red_badge,
            "unread error bell must paint red accent indicator"
        );

        // Click the bell button.
        ctx.input.pointer = Some((bell.x + bell.w * 0.5, bell.y + bell.h * 0.5));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert_eq!(
            harness.last_action,
            Some(StatusbarAction::ToggleNotifications)
        );

        // Click the bottom-left Error badge.
        harness.last_action = None;
        ctx.input.pointer = Some((err_rect.x + err_rect.w * 0.5, err_rect.y + err_rect.h * 0.5));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert_eq!(
            harness.last_action,
            Some(StatusbarAction::OpenNotifications)
        );
    }

    #[test]
    fn statusbar_translations_render_in_english_and_chinese() {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::En);
        assert_eq!(
            format_connection_status(true, true, false, false, true).label,
            "Connected"
        );
        assert_eq!(
            format_connection_status(true, false, true, false, true).label,
            "Connecting"
        );
        assert_eq!(
            format_connection_status(false, false, true, false, true).label,
            "Disconnected"
        );
        assert_eq!(
            format_connection_status(false, false, false, false, true).label,
            "Exited"
        );
        assert_eq!(
            format_connection_status(false, false, true, true, true).label,
            "Error"
        );
        assert_eq!(t!("statusbar.reconnect"), "Reconnect (Enter)");
        assert_eq!(
            t!("statusbar.notifications_unread", count = 3),
            "Notifications (3 unread)"
        );

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        assert_eq!(
            format_connection_status(true, true, false, false, true).label,
            "已连接"
        );
        assert_eq!(
            format_connection_status(true, false, true, false, true).label,
            "连接中"
        );
        assert_eq!(
            format_connection_status(false, false, true, false, true).label,
            "已断开"
        );
        assert_eq!(
            format_connection_status(false, false, false, false, true).label,
            "已退出"
        );
        assert_eq!(
            format_connection_status(false, false, true, true, true).label,
            "错误"
        );
        assert_eq!(t!("statusbar.reconnect"), "重新连接 (Enter)");
        assert_eq!(
            t!("statusbar.notifications_unread", count = 3),
            "通知 (3 条未读)"
        );
    }
}
