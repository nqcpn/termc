//! Reusable UI chrome modules for Termc (titlebar, statusbar, notifications, settings, SSH profiles & modals).

pub mod notifications;
pub mod profiles;
pub mod settings;
pub mod sftp;
pub mod statusbar;
pub mod titlebar;

use cpui::Color;

/// Palette for the frameless Tabby-style window chrome.
pub struct ChromeColors;

impl ChromeColors {
    pub const TITLEBAR_BG: Color = Color::hex(0x0d1016);
    pub const TAB_ACTIVE_BG: Color = Color::hex(0x14171f);
    pub const TAB_INACTIVE_BG: Color = Color::hex(0x10141c);
    pub const TAB_INACTIVE_HOVER: Color = Color::hex(0x181d28);
    pub const TAB_BORDER: Color = Color::hex(0x272d3b);
    pub const TAB_ACCENT: Color = Color::hex(0x61afef);
    pub const STATUSBAR_BG: Color = Color::hex(0x0d1016);
    pub const BORDER: Color = Color::hex(0x222735);
    pub const TEXT_PRIMARY: Color = Color::hex(0xe2e8f0);
    pub const TEXT_MUTED: Color = Color::hex(0x8892a6);
    pub const STATUS_ONLINE: Color = Color::hex(0x4ade80);
    pub const STATUS_CONNECTING: Color = Color::hex(0xf59e0b);
    pub const STATUS_EXITED: Color = Color::hex(0xf87171);
    pub const WINDOW_BTN_HOVER: Color = Color::hex(0x232938);
    pub const CLOSE_BTN_HOVER: Color = Color::hex(0xdc2626);
}

/// Truncate `text` with a trailing `…` so its measured width does not exceed `max_width`.
///
/// Shared across the titlebar tab pills, SFTP file list, and future vertical tab rail.
pub(crate) fn truncate_for_width(
    text: &str,
    max_width: f32,
    measure: impl Fn(&str) -> f32,
) -> String {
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
    use super::truncate_for_width;

    fn char_width(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    #[test]
    fn truncate_for_width_preserves_text_that_fits() {
        assert_eq!(
            truncate_for_width("PowerShell", 100.0, char_width),
            "PowerShell"
        );
        assert_eq!(
            truncate_for_width("PowerShell", 120.0, char_width),
            "PowerShell"
        );
    }

    #[test]
    fn truncate_for_width_truncates_ascii_and_utf8_with_ellipsis() {
        assert_eq!(truncate_for_width("PowerShell", 50.0, char_width), "Powe…");
        assert_eq!(
            truncate_for_width("终端配置管理界面", 40.0, char_width),
            "终端配…"
        );
    }

    #[test]
    fn truncate_for_width_returns_ellipsis_when_width_fits_at_most_ellipsis() {
        assert_eq!(truncate_for_width("PowerShell", 10.0, char_width), "…");
        assert_eq!(truncate_for_width("PowerShell", 5.0, char_width), "…");
    }
}
