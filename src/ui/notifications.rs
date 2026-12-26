//! VS Code-style Notification Center model, toast stack, and expandable panel.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use cpui::{Align, Color, IconName, Place, Rect, Scrollbar, Side, Ui};

use crate::i18n::t;
use crate::ui::ChromeColors;

/// Maximum number of notifications retained in history (newest-first).
pub const MAX_NOTIFICATION_HISTORY: usize = 50;

/// Maximum number of floating toast cards displayed simultaneously.
pub const MAX_VISIBLE_TOASTS: usize = 3;

/// Auto-hide duration for `Info` floating toasts (stays in history afterwards).
pub const INFO_TOAST_DURATION: Duration = Duration::from_secs(6);

/// Auto-hide duration for `Warning` floating toasts (stays in history afterwards).
pub const WARNING_TOAST_DURATION: Duration = Duration::from_secs(12);

/// Window within which identical notifications are deduplicated and collapsed.
pub const DEDUP_WINDOW: Duration = Duration::from_secs(5);

/// Width of the expanded Notification Center panel in logical pixels.
pub const NOTIFICATION_PANEL_WIDTH: f32 = 400.0;

/// Width of floating toast cards in logical pixels.
pub const NOTIFICATION_TOAST_WIDTH: f32 = 380.0;

/// Maximum scrollable list height inside the expanded Notification Center panel.
pub const NOTIFICATION_LIST_MAX_HEIGHT: f32 = 340.0;

const PANEL_BG: Color = Color::hex(0x141821);
const CARD_BG: Color = Color::hex(0x181d27);
const CARD_HOVER_BG: Color = Color::hex(0x1e2432);

/// Severity level for an [`AppNotification`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotificationLevel {
    Info,
    Warning,
    Error,
}

impl NotificationLevel {
    /// Icon representing this severity level.
    pub const fn icon(self) -> IconName {
        match self {
            Self::Info => IconName::Info,
            Self::Warning => IconName::Warning,
            Self::Error => IconName::Error,
        }
    }

    /// Accent color matching Termc's dark chrome palette.
    pub const fn color(self) -> Color {
        match self {
            Self::Info => ChromeColors::TAB_ACCENT,
            Self::Warning => ChromeColors::STATUS_CONNECTING,
            Self::Error => ChromeColors::STATUS_EXITED,
        }
    }

    /// Auto-hide timeout for floating toasts (`None` stays until dismissed or opened).
    pub const fn toast_duration(self) -> Option<Duration> {
        match self {
            Self::Info => Some(INFO_TOAST_DURATION),
            Self::Warning => Some(WARNING_TOAST_DURATION),
            Self::Error => None,
        }
    }

    /// Short human-readable level name.
    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Info => t!("notifications.level.info"),
            Self::Warning => t!("notifications.level.warning"),
            Self::Error => t!("notifications.level.error"),
        }
    }
}

/// A single notification entry stored in [`NotificationCenter`].
#[derive(Debug, Clone)]
pub struct AppNotification {
    pub id: u64,
    pub level: NotificationLevel,
    pub title: String,
    pub message: String,
    pub source: Option<String>,
    pub updated_at: Instant,
    pub read: bool,
    pub toast_visible: bool,
    pub toast_expires_at: Option<Instant>,
    pub repeat_count: u32,
}

impl AppNotification {
    /// Format a timezone-independent relative timestamp for this notification.
    pub fn age_label(&self, now: Instant) -> String {
        format_age_label(now.saturating_duration_since(self.updated_at))
    }
}

/// Format an elapsed duration as a compact relative age label.
pub fn format_age_label(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 5 {
        t!("notifications.age.just_now").into_owned()
    } else if secs < 60 {
        t!("notifications.age.seconds", count = secs).into_owned()
    } else if secs < 3_600 {
        t!("notifications.age.minutes", count = secs / 60).into_owned()
    } else if secs < 86_400 {
        t!("notifications.age.hours", count = secs / 3_600).into_owned()
    } else {
        t!("notifications.age.days", count = secs / 86_400).into_owned()
    }
}

/// Classify a session error string into a concise notification title.
pub fn classify_session_error(is_ssh: bool, err: &str) -> Cow<'static, str> {
    if !is_ssh {
        return t!("notifications.session_error.terminal");
    }
    let lower = err.to_ascii_lowercase();
    if lower.contains("unknown key")
        || lower.contains("server key")
        || lower.contains("host key")
        || lower.contains("fingerprint")
    {
        t!("notifications.session_error.ssh_host_key")
    } else if lower.contains("authentication")
        || lower.contains("private key")
        || lower.contains("passphrase")
        || lower.contains("encrypted")
        || lower.contains("public key")
    {
        t!("notifications.session_error.ssh_auth")
    } else if lower.contains("channel") || lower.contains("pty") || lower.contains("remote shell") {
        t!("notifications.session_error.ssh_session")
    } else {
        t!("notifications.session_error.ssh_connection")
    }
}

/// Bounded, newest-first notification store driving both floating toasts and
/// the expandable VS Code-style Notification Center panel.
#[derive(Debug)]
pub struct NotificationCenter {
    items: VecDeque<AppNotification>,
    next_id: u64,
    panel_open: bool,
    max_history: usize,
}

impl Default for NotificationCenter {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationCenter {
    pub fn new() -> Self {
        Self::with_max_history(MAX_NOTIFICATION_HISTORY)
    }

    pub fn with_max_history(max_history: usize) -> Self {
        Self {
            items: VecDeque::new(),
            next_id: 1,
            panel_open: false,
            max_history: max_history.max(1),
        }
    }

    pub fn push(
        &mut self,
        level: NotificationLevel,
        title: impl Into<String>,
        message: impl Into<String>,
        source: Option<String>,
    ) -> u64 {
        self.push_at(level, title, message, source, Instant::now())
    }

    pub fn push_at(
        &mut self,
        level: NotificationLevel,
        title: impl Into<String>,
        message: impl Into<String>,
        source: Option<String>,
        now: Instant,
    ) -> u64 {
        let raw_title = title.into();
        let trimmed_title = raw_title.trim();
        let title = if trimmed_title.is_empty() {
            level.label().to_string()
        } else {
            trimmed_title.to_string()
        };
        let message = message.into().trim().to_string();
        let source = source
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(idx) = self.items.iter().position(|item| {
            item.level == level
                && item.title == title
                && item.message == message
                && item.source == source
                && now.saturating_duration_since(item.updated_at) <= DEDUP_WINDOW
        }) {
            let mut existing = self.items.remove(idx).expect("index verified");
            existing.repeat_count = existing.repeat_count.saturating_add(1);
            existing.updated_at = now;
            if !self.panel_open {
                existing.read = false;
                existing.toast_visible = true;
                existing.toast_expires_at = level.toast_duration().map(|d| now + d);
            }
            let id = existing.id;
            self.items.push_front(existing);
            return id;
        }

        let id = self.next_id;
        self.next_id += 1;
        let show_toast = !self.panel_open;
        let toast_expires_at = show_toast
            .then(|| level.toast_duration().map(|d| now + d))
            .flatten();

        self.items.push_front(AppNotification {
            id,
            level,
            title,
            message,
            source,
            updated_at: now,
            read: self.panel_open,
            toast_visible: show_toast,
            toast_expires_at,
            repeat_count: 1,
        });

        while self.items.len() > self.max_history {
            self.items.pop_back();
        }
        id
    }

    pub fn info(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        source: Option<String>,
    ) -> u64 {
        self.push(NotificationLevel::Info, title, message, source)
    }

    pub fn warning(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        source: Option<String>,
    ) -> u64 {
        self.push(NotificationLevel::Warning, title, message, source)
    }

    pub fn error(
        &mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        source: Option<String>,
    ) -> u64 {
        self.push(NotificationLevel::Error, title, message, source)
    }

    pub fn items(&self) -> &VecDeque<AppNotification> {
        &self.items
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn unread_count(&self) -> usize {
        self.items.iter().filter(|item| !item.read).count()
    }

    pub fn highest_unread_level(&self) -> Option<NotificationLevel> {
        self.items
            .iter()
            .filter(|item| !item.read)
            .map(|item| item.level)
            .max()
    }

    pub fn is_panel_open(&self) -> bool {
        self.panel_open
    }

    /// Up to [`MAX_VISIBLE_TOASTS`] newest notifications currently shown as floating toasts.
    pub fn visible_toasts(&self) -> Vec<&AppNotification> {
        if self.panel_open {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|item| item.toast_visible)
            .take(MAX_VISIBLE_TOASTS)
            .collect()
    }

    pub fn open_panel(&mut self) {
        self.panel_open = true;
        for item in &mut self.items {
            item.read = true;
            item.toast_visible = false;
            item.toast_expires_at = None;
        }
    }

    pub fn close_panel(&mut self) {
        self.panel_open = false;
    }

    pub fn toggle_panel(&mut self) -> bool {
        if self.panel_open {
            self.close_panel();
        } else {
            self.open_panel();
        }
        self.panel_open
    }

    #[cfg(test)]
    pub fn mark_all_read(&mut self) {
        for item in &mut self.items {
            item.read = true;
        }
    }

    /// Hide a floating toast and mark it read while keeping it in history.
    pub fn dismiss_toast(&mut self, id: u64) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.toast_visible = false;
            item.toast_expires_at = None;
            item.read = true;
            true
        } else {
            false
        }
    }

    /// Remove a notification completely from history.
    pub fn dismiss(&mut self, id: u64) -> bool {
        if let Some(idx) = self.items.iter().position(|item| item.id == id) {
            self.items.remove(idx);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn tick_toasts(&mut self) -> Option<Duration> {
        self.tick_toasts_at(Instant::now())
    }

    /// Expire elapsed floating toasts (leaving them in history) and return the
    /// shortest remaining duration among still-expiring visible toasts.
    pub fn tick_toasts_at(&mut self, now: Instant) -> Option<Duration> {
        let mut next_expiry: Option<Duration> = None;
        for item in &mut self.items {
            if !item.toast_visible {
                continue;
            }
            if let Some(expires_at) = item.toast_expires_at {
                if expires_at <= now {
                    item.toast_visible = false;
                    item.toast_expires_at = None;
                } else {
                    let remaining = expires_at.saturating_duration_since(now);
                    next_expiry = Some(next_expiry.map_or(remaining, |min| min.min(remaining)));
                }
            }
        }
        next_expiry
    }
}

/// Geometry and events produced while rendering the notification overlay.
#[derive(Debug, Clone, Default)]
pub struct NotificationOverlayOutput {
    pub panel_rect: Option<Rect>,
    pub toast_rects: Vec<Rect>,
    pub closed_panel: bool,
}

/// Render floating toast cards (when closed) or the VS Code-style Notification
/// Center panel (when open), anchored above the bottom-right statusbar.
pub fn render_notifications_overlay(
    ui: &mut Ui<'_>,
    center: &mut NotificationCenter,
    bottom_inset: f32,
) -> NotificationOverlayOutput {
    let mut output = NotificationOverlayOutput::default();
    if let Some(delay) = center.tick_toasts() {
        ui.request_repaint_after(delay.max(Duration::from_millis(50)));
    }

    let now = Instant::now();
    let (win_w, win_h) = ui.window_size();
    let anchor = Rect::new(
        (win_w - 10.0).max(0.0),
        (win_h - bottom_inset - 2.0).max(0.0),
        0.0,
        0.0,
    );
    let place = Place::Anchored {
        anchor,
        side: Side::Top,
        align: Align::End,
    };

    if center.is_panel_open() {
        let panel_w = NOTIFICATION_PANEL_WIDTH.min((win_w - 20.0).max(240.0));
        let list_max_h =
            NOTIFICATION_LIST_MAX_HEIGHT.min((win_h - bottom_inset - 120.0).max(120.0));
        let mut close_clicked = false;
        let mut clear_all_clicked = false;
        let mut dismiss_id = None;
        let item_count = center.items().len();

        let (_, panel_resp) = ui
            .overlay(place)
            .w(panel_w)
            .bg(PANEL_BG)
            .border(1, ChromeColors::TAB_BORDER)
            .rounded(8)
            .shadow(20, 6, Color::hex(0x000000).alpha(0.55))
            .children_with_response(|ui| {
                // Header bar.
                ui.row()
                    .w_fill()
                    .h(34)
                    .px(12)
                    .gap(6)
                    .rounded_t(7)
                    .bg(ChromeColors::TITLEBAR_BG)
                    .items_center()
                    .children(|ui| {
                        ui.icon(IconName::Bell)
                            .size(13)
                            .text_color(ChromeColors::TEXT_MUTED);
                        ui.text(t!("notifications.title"))
                            .text_size(12)
                            .font_semibold()
                            .text_color(ChromeColors::TEXT_PRIMARY);
                        ui.row()
                            .px(6)
                            .py(1)
                            .rounded(4)
                            .bg(ChromeColors::TAB_INACTIVE_HOVER)
                            .children(|ui| {
                                ui.text(format_args!("{item_count}"))
                                    .text_size(10.5)
                                    .text_color(ChromeColors::TEXT_MUTED);
                            });

                        ui.spacer();

                        if item_count > 0
                            && ui
                                .button(t!("notifications.clear_all"))
                                .small()
                                .ghost()
                                .clicked()
                        {
                            clear_all_clicked = true;
                        }

                        if small_icon_button(
                            ui,
                            IconName::Close,
                            &t!("notifications.close"),
                            &t!("notifications.close_tooltip"),
                            22,
                        ) {
                            close_clicked = true;
                        }
                    });

                // 1px header divider.
                ui.row()
                    .w_fill()
                    .h(1)
                    .bg(ChromeColors::BORDER)
                    .children(|_| {});

                if item_count == 0 {
                    ui.column()
                        .w_fill()
                        .py(28)
                        .gap(8)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            ui.icon(IconName::Bell)
                                .size(18)
                                .text_color(ChromeColors::TEXT_MUTED.alpha(0.5));
                            ui.text(t!("notifications.empty"))
                                .text_size(12)
                                .text_color(ChromeColors::TEXT_MUTED);
                        });
                } else {
                    ui.scroll()
                        .flex_col()
                        .w_fill()
                        .max_h(list_max_h)
                        .p(8)
                        .gap(6)
                        .scrollbar(Scrollbar::Auto)
                        .children(|ui| {
                            for item in center.items() {
                                ui.key(("notif-item", item.id), |ui| {
                                    if render_panel_item(ui, item, now) {
                                        dismiss_id = Some(item.id);
                                    }
                                });
                            }
                        });
                }
            });

        output.panel_rect = Some(panel_resp.rect());

        if let Some(id) = dismiss_id {
            center.dismiss(id);
        }
        if clear_all_clicked {
            center.clear();
        }
        if close_clicked {
            center.close_panel();
            output.closed_panel = true;
        }
        return output;
    }

    let visible: Vec<AppNotification> = center.visible_toasts().into_iter().cloned().collect();
    if visible.is_empty() {
        return output;
    }

    let toast_w = NOTIFICATION_TOAST_WIDTH.min((win_w - 20.0).max(240.0));
    let mut dismiss_toast_id = None;

    ui.overlay(place).w(toast_w).gap(8).children(|ui| {
        // Render oldest-of-visible on top so the newest toast sits closest to the bell.
        for item in visible.iter().rev() {
            ui.key(("notif-toast", item.id), |ui| {
                let (rect, dismissed) = render_toast_card(ui, item, now);
                output.toast_rects.push(rect);
                if dismissed {
                    dismiss_toast_id = Some(item.id);
                }
            });
        }
    });

    if let Some(id) = dismiss_toast_id {
        center.dismiss_toast(id);
    }

    output
}

fn render_panel_item(ui: &mut Ui<'_>, item: &AppNotification, now: Instant) -> bool {
    let mut dismissed = false;
    let level_color = item.level.color();

    ui.column()
        .w_fill()
        .p(10)
        .gap(4)
        .rounded(6)
        .bg(CARD_BG)
        .border(1, ChromeColors::BORDER)
        .hover(|s| s.bg(CARD_HOVER_BG))
        .children(|ui| {
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.icon(item.level.icon()).size(13).text_color(level_color);
                ui.text(&item.title)
                    .text_size(12)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_PRIMARY)
                    .truncate()
                    .w_fill();
                if item.repeat_count > 1 {
                    render_repeat_pill(ui, item.repeat_count);
                }
                if small_icon_button(
                    ui,
                    IconName::Close,
                    &t!("notifications.dismiss_notification"),
                    &t!("notifications.dismiss"),
                    18,
                ) {
                    dismissed = true;
                }
            });

            if !item.message.is_empty() {
                ui.column().w_fill().children(|ui| {
                    ui.text(&item.message)
                        .text_size(11.5)
                        .text_color(ChromeColors::TEXT_PRIMARY.alpha(0.88))
                        .w_fill();
                });
            }

            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if let Some(src) = &item.source {
                    ui.text(src)
                        .text_size(10.5)
                        .text_color(ChromeColors::TEXT_MUTED)
                        .truncate()
                        .w_fill();
                } else {
                    ui.spacer();
                }
                ui.text(item.age_label(now))
                    .text_size(10.5)
                    .text_color(ChromeColors::TEXT_MUTED);
            });
        });

    dismissed
}

fn render_toast_card(ui: &mut Ui<'_>, item: &AppNotification, now: Instant) -> (Rect, bool) {
    let mut dismissed = false;
    let level_color = item.level.color();
    let border_color = ChromeColors::TAB_BORDER.mix(level_color, 0.35);

    let (_, resp) = ui
        .column()
        .w_fill()
        .p(10)
        .gap(4)
        .rounded(8)
        .bg(PANEL_BG)
        .border(1, border_color)
        .shadow(16, 4, Color::hex(0x000000).alpha(0.5))
        .children_with_response(|ui| {
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.icon(item.level.icon()).size(14).text_color(level_color);
                ui.text(&item.title)
                    .text_size(12)
                    .font_semibold()
                    .text_color(ChromeColors::TEXT_PRIMARY)
                    .truncate()
                    .w_fill();
                if item.repeat_count > 1 {
                    render_repeat_pill(ui, item.repeat_count);
                }
                if small_icon_button(
                    ui,
                    IconName::Close,
                    &t!("notifications.dismiss_toast"),
                    &t!("notifications.dismiss"),
                    18,
                ) {
                    dismissed = true;
                }
            });

            if !item.message.is_empty() {
                ui.column().w_fill().children(|ui| {
                    ui.text(&item.message)
                        .text_size(11.5)
                        .text_color(ChromeColors::TEXT_PRIMARY.alpha(0.88))
                        .line_clamp(4)
                        .w_fill();
                });
            }

            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if let Some(src) = &item.source {
                    ui.text(src)
                        .text_size(10.5)
                        .text_color(ChromeColors::TEXT_MUTED)
                        .truncate()
                        .w_fill();
                } else {
                    ui.spacer();
                }
                ui.text(item.age_label(now))
                    .text_size(10.5)
                    .text_color(ChromeColors::TEXT_MUTED);
            });
        });

    (resp.rect(), dismissed)
}

fn render_repeat_pill(ui: &mut Ui<'_>, count: u32) {
    ui.row()
        .px(5)
        .py(1)
        .rounded(4)
        .bg(ChromeColors::TAB_INACTIVE_HOVER)
        .children(|ui| {
            ui.text(format_args!("×{count}"))
                .text_size(10)
                .text_color(ChromeColors::TEXT_MUTED);
        });
}

fn small_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    aria_label: &str,
    tooltip: &str,
    size: u32,
) -> bool {
    let fsize = size as f32;
    let icon_size = (fsize - 8.0).clamp(10.0, 14.0);
    let inset = (fsize - icon_size) * 0.5;
    let resp = ui.canvas(size, size).aria_label(aria_label).paint(|p| {
        let hovered = p.response().hovered();
        if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, fsize, fsize),
                4.0,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let color = if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        p.icon(icon, Rect::new(inset, inset, icon_size, icon_size), color);
    });
    ui.tooltip(&resp, tooltip);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};

    #[test]
    fn notification_center_add_order_unread_and_highest_level() {
        let mut center = NotificationCenter::new();
        let t0 = Instant::now();

        let id1 = center.push_at(
            NotificationLevel::Info,
            "Connected",
            "Session ready",
            Some("local".to_string()),
            t0,
        );
        let id2 = center.push_at(
            NotificationLevel::Warning,
            "Slow response",
            "Latency above threshold",
            Some("prod".to_string()),
            t0 + Duration::from_secs(1),
        );
        let id3 = center.push_at(
            NotificationLevel::Error,
            "Auth failed",
            "Permission denied",
            Some("prod".to_string()),
            t0 + Duration::from_secs(2),
        );

        assert_eq!(center.len(), 3);
        assert_eq!(center.unread_count(), 3);
        assert_eq!(
            center.highest_unread_level(),
            Some(NotificationLevel::Error)
        );
        // Newest-first ordering.
        let ids: Vec<u64> = center.items().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![id3, id2, id1]);

        center.dismiss_toast(id3);
        assert_eq!(center.unread_count(), 2);
        assert_eq!(
            center.highest_unread_level(),
            Some(NotificationLevel::Warning)
        );
        assert_eq!(center.len(), 3, "dismiss_toast must retain history");

        center.mark_all_read();
        assert_eq!(center.unread_count(), 0);
        assert_eq!(center.highest_unread_level(), None);
    }

    #[test]
    fn notification_center_deduplicates_within_window_and_splits_after() {
        let mut center = NotificationCenter::new();
        let t0 = Instant::now();

        let first = center.push_at(
            NotificationLevel::Error,
            "SSH Connection Failed",
            "Connection refused",
            Some("web-1".to_string()),
            t0,
        );
        let other = center.push_at(
            NotificationLevel::Info,
            "Info",
            "Something else",
            None,
            t0 + Duration::from_secs(1),
        );
        let dup = center.push_at(
            NotificationLevel::Error,
            "SSH Connection Failed",
            "Connection refused",
            Some("web-1".to_string()),
            t0 + Duration::from_secs(2),
        );

        assert_eq!(dup, first);
        assert_eq!(center.len(), 2);
        assert_eq!(center.unread_count(), 2);
        assert_eq!(center.items()[0].id, first, "dedup bubbles item to front");
        assert_eq!(center.items()[0].repeat_count, 2);
        assert_eq!(center.items()[1].id, other);

        // After the dedup window elapses, an identical notification creates a new entry.
        let later = center.push_at(
            NotificationLevel::Error,
            "SSH Connection Failed",
            "Connection refused",
            Some("web-1".to_string()),
            t0 + Duration::from_secs(2) + DEDUP_WINDOW + Duration::from_secs(1),
        );
        assert_ne!(later, first);
        assert_eq!(center.len(), 3);
        assert_eq!(center.items()[0].repeat_count, 1);
    }

    #[test]
    fn notification_center_enforces_bounded_history() {
        let mut center = NotificationCenter::new();
        let t0 = Instant::now();

        for i in 0..(MAX_NOTIFICATION_HISTORY + 15) {
            center.push_at(
                NotificationLevel::Info,
                format!("Event {i}"),
                format!("Detail {i}"),
                None,
                t0 + Duration::from_millis(i as u64 * 10),
            );
        }

        assert_eq!(center.len(), MAX_NOTIFICATION_HISTORY);
        assert_eq!(center.items().front().unwrap().title, "Event 64");
        assert_eq!(center.items().back().unwrap().title, "Event 15");
    }

    #[test]
    fn toast_expiry_hides_info_and_warning_while_keeping_errors_and_history() {
        let mut center = NotificationCenter::new();
        let t0 = Instant::now();

        let info_id = center.push_at(NotificationLevel::Info, "Info", "detail", None, t0);
        let warn_id = center.push_at(NotificationLevel::Warning, "Warn", "detail", None, t0);
        let err_id = center.push_at(NotificationLevel::Error, "Err", "detail", None, t0);

        let delay = center
            .tick_toasts_at(t0 + Duration::from_secs(2))
            .expect("info expiry pending");
        assert_eq!(delay, Duration::from_secs(4));
        assert_eq!(center.visible_toasts().len(), 3);

        // At 6s, Info expires from floating view while staying in history.
        let delay = center
            .tick_toasts_at(t0 + INFO_TOAST_DURATION)
            .expect("warning expiry pending");
        assert_eq!(delay, WARNING_TOAST_DURATION - INFO_TOAST_DURATION);
        let visible_ids: Vec<u64> = center.visible_toasts().iter().map(|n| n.id).collect();
        assert_eq!(visible_ids, vec![err_id, warn_id]);
        assert!(center.items().iter().any(|n| n.id == info_id));

        // At 12s, Warning expires while Error stays visible indefinitely.
        assert_eq!(center.tick_toasts_at(t0 + WARNING_TOAST_DURATION), None);
        let visible_ids: Vec<u64> = center.visible_toasts().iter().map(|n| n.id).collect();
        assert_eq!(visible_ids, vec![err_id]);
        assert_eq!(center.len(), 3);
    }

    #[test]
    fn panel_open_marks_read_hides_toasts_and_dismiss_clear_work() {
        let mut center = NotificationCenter::new();
        let t0 = Instant::now();
        let id1 = center.push_at(NotificationLevel::Error, "A", "msg", None, t0);
        let id2 = center.push_at(NotificationLevel::Info, "B", "msg", None, t0);

        center.open_panel();
        assert!(center.is_panel_open());
        assert_eq!(center.unread_count(), 0);
        assert!(center.visible_toasts().is_empty());

        // New notification while panel is open stays read and does not spawn a floating toast.
        let id3 = center.push_at(NotificationLevel::Error, "C", "msg", None, t0);
        assert_eq!(center.unread_count(), 0);
        assert!(center.visible_toasts().is_empty());

        assert!(center.dismiss(id2));
        assert!(!center.dismiss(9999));
        assert_eq!(center.len(), 2);
        assert_eq!(
            center.items().iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![id3, id1]
        );

        center.clear();
        assert!(center.is_empty());
        assert!(!center.toggle_panel());
        assert!(!center.is_panel_open());
    }

    #[test]
    fn classify_session_error_and_format_age_label() {
        assert_eq!(
            classify_session_error(false, "pipe broken"),
            "Terminal Error"
        );
        assert_eq!(
            classify_session_error(true, "SSH host key fingerprint mismatch"),
            "SSH Host Key Error"
        );
        assert_eq!(
            classify_session_error(true, "password authentication failed"),
            "SSH Authentication Failed"
        );
        assert_eq!(
            classify_session_error(true, "failed to load private key: encrypted"),
            "SSH Authentication Failed"
        );
        assert_eq!(
            classify_session_error(true, "failed to open SSH session channel"),
            "SSH Session Error"
        );
        assert_eq!(
            classify_session_error(true, "Connection refused (os error 10061)"),
            "SSH Connection Failed"
        );

        assert_eq!(format_age_label(Duration::from_secs(0)), "Just now");
        assert_eq!(format_age_label(Duration::from_secs(4)), "Just now");
        assert_eq!(format_age_label(Duration::from_secs(5)), "5s ago");
        assert_eq!(format_age_label(Duration::from_secs(59)), "59s ago");
        assert_eq!(format_age_label(Duration::from_secs(60)), "1m ago");
        assert_eq!(format_age_label(Duration::from_secs(3600)), "1h ago");
        assert_eq!(format_age_label(Duration::from_secs(86400)), "1d ago");
    }

    #[test]
    fn offscreen_floating_toasts_cap_at_three_and_dismiss_keeps_history() {
        struct ToastHarness {
            center: NotificationCenter,
            out: NotificationOverlayOutput,
        }

        impl App for ToastHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().bg(Color::hex(0x0b0e14)).children(|_| {});
                self.out = render_notifications_overlay(ui, &mut self.center, 24.0);
            }
        }

        let mut center = NotificationCenter::new();
        for i in 0..5 {
            center.push(
                if i == 4 {
                    NotificationLevel::Error
                } else {
                    NotificationLevel::Info
                },
                format!("Toast {i}"),
                "SSH connect to 10.0.0.1:22 failed: Connection refused after timeout",
                Some(format!("host-{i}")),
            );
        }

        let mut harness = ToastHarness {
            center,
            out: NotificationOverlayOutput::default(),
        };
        let mut target = Offscreen::new(900.0, 600.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);

        assert_eq!(harness.out.toast_rects.len(), 3);
        let newest_rect = harness.out.toast_rects[2];
        assert!(
            newest_rect.bottom() <= 576.0,
            "toasts must stay above bottom statusbar, got {newest_rect:?}"
        );
        assert!(
            newest_rect.right() <= 900.0,
            "toasts must stay inside right edge, got {newest_rect:?}"
        );

        let snap = target.snapshot();
        let has_error_red = snap.pixels.iter().any(|&px| {
            let r = ((px >> 16) & 0xff) as i32;
            let g = ((px >> 8) & 0xff) as i32;
            let b = (px & 0xff) as i32;
            (r - 0xf8).abs() <= 20 && (g - 0x71).abs() <= 20 && (b - 0x71).abs() <= 20
        });
        assert!(
            has_error_red,
            "newest error toast must render visible red severity accent"
        );

        // Click the dismiss 'x' button at the top-right corner of the newest toast.
        let dismiss_pt = (newest_rect.right() - 18.0, newest_rect.y + 18.0);
        ctx.input.pointer = Some(dismiss_pt);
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
            harness.center.len(),
            5,
            "dismissing toast must keep notification in history"
        );
        assert!(
            !harness.center.items()[0].toast_visible,
            "dismissed toast should hide from floating stack"
        );
    }

    #[test]
    fn offscreen_notification_panel_empty_populated_scroll_dismiss_and_clear() {
        struct PanelHarness {
            center: NotificationCenter,
            out: NotificationOverlayOutput,
        }

        impl App for PanelHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.column().fill().bg(Color::hex(0x0b0e14)).children(|_| {});
                self.out = render_notifications_overlay(ui, &mut self.center, 24.0);
            }
        }

        let mut center = NotificationCenter::new();
        center.open_panel();
        let mut harness = PanelHarness {
            center,
            out: NotificationOverlayOutput::default(),
        };
        let mut target = Offscreen::new(900.0, 600.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());

        // Empty state renders cleanly above statusbar.
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let empty_rect = harness.out.panel_rect.expect("empty panel rect");
        assert!(
            empty_rect.h >= 80.0 && empty_rect.bottom() <= 576.0,
            "unexpected empty_rect={empty_rect:?}"
        );

        // Single notification with long wrapping detail text grows cleanly.
        harness.center.push(
            NotificationLevel::Error,
            "SSH Connection Failed",
            "SSH connect to prod.example.com:2222 failed: Connection timed out after waiting \
             for TCP handshake on network interface eth0. Check VPN routing and firewall rules.",
            Some("prod.example.com".to_string()),
        );
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let single_rect = harness.out.panel_rect.expect("single item panel rect");
        assert!(
            single_rect.h > empty_rect.h,
            "panel should grow for wrapped detail item: empty={} single={}",
            empty_rect.h,
            single_rect.h
        );

        // 20 notifications cap height and stay cleanly inside the window.
        for i in 0..19 {
            harness.center.push(
                NotificationLevel::Warning,
                format!("Warning #{i}"),
                "Detailed diagnostic message explaining what happened during session operations.",
                Some(format!("node-{i}")),
            );
        }
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let full_rect = harness.out.panel_rect.expect("full panel rect");
        assert!(
            full_rect.h <= 420.0 && full_rect.y >= 4.0 && full_rect.bottom() <= 576.0,
            "scrolled panel must cap height inside window, got {full_rect:?}"
        );

        // Clicking Close button closes the panel.
        let close_pt = (full_rect.right() - 22.0, full_rect.y + 17.0);
        ctx.input.pointer = Some(close_pt);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert!(!harness.center.is_panel_open());

        // Reopen and click per-item dismiss button on the top item.
        harness.center.open_panel();
        ctx.frame(&mut target, &mut harness);
        ctx.frame(&mut target, &mut harness);
        let item_dismiss_pt = (full_rect.right() - 28.0, full_rect.y + 62.0);
        ctx.input.pointer = Some(item_dismiss_pt);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert_eq!(harness.center.len(), 19);

        // Click "Clear All" button in the header.
        let clear_pt = (full_rect.right() - 68.0, full_rect.y + 17.0);
        ctx.input.pointer = Some(clear_pt);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert!(harness.center.is_empty());
    }

    #[test]
    fn notifications_translations_render_in_english_and_chinese() {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::En);
        assert_eq!(t!("notifications.title"), "Notifications");
        assert_eq!(t!("notifications.clear_all"), "Clear All");
        assert_eq!(t!("notifications.empty"), "No notifications");
        assert_eq!(format_age_label(Duration::from_secs(0)), "Just now");
        assert_eq!(format_age_label(Duration::from_secs(12)), "12s ago");
        assert_eq!(format_age_label(Duration::from_secs(120)), "2m ago");
        assert_eq!(format_age_label(Duration::from_secs(7200)), "2h ago");
        assert_eq!(
            classify_session_error(true, "Connection refused"),
            "SSH Connection Failed"
        );
        assert_eq!(NotificationLevel::Warning.label(), "Warning");

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        assert_eq!(t!("notifications.title"), "通知");
        assert_eq!(t!("notifications.clear_all"), "全部清除");
        assert_eq!(t!("notifications.empty"), "暂无通知");
        assert_eq!(format_age_label(Duration::from_secs(0)), "刚刚");
        assert_eq!(format_age_label(Duration::from_secs(12)), "12 秒前");
        assert_eq!(format_age_label(Duration::from_secs(120)), "2 分钟前");
        assert_eq!(format_age_label(Duration::from_secs(7200)), "2 小时前");
        assert_eq!(
            classify_session_error(true, "Connection refused"),
            "SSH 连接失败"
        );
        assert_eq!(NotificationLevel::Warning.label(), "警告");
    }
}
