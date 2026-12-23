//! Reusable UI chrome modules for Termc (titlebar, statusbar, SSH profiles & modals).

pub mod profiles;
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
