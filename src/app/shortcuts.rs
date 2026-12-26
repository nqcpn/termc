//! Global multi-tab & manager keyboard shortcuts and terminal-claimed keys.

use cpui::{Key, KeyCode, Shortcut, Ui};

use super::TermcApp;

/// Keys claimed by the terminal custom area while focused.
pub(super) const TERMINAL_CLAIMED_KEYS: &[Key] = &[
    Key::Enter,
    Key::Tab,
    Key::Backspace,
    Key::Delete,
    Key::Insert,
    Key::Escape,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// Consume a plain `Esc` press (no modifiers) via `ui.shortcut_pressed(...)` +
/// `ui.take_key(Key::Escape)` so it is never left unconsumed in `shortcuts` or
/// `keys` for downstream handlers in the same frame, while respecting popups or
/// widgets that already claimed `Shortcut::new(Key::Escape)`.
pub(super) fn take_plain_escape(ui: &mut Ui<'_>) -> bool {
    let esc_shortcut = Shortcut::new(Key::Escape);
    let esc_shortcut_pressed = ui.shortcut_pressed(esc_shortcut);
    let has_any_esc_shortcut = ui.input().shortcuts.iter().any(|s| {
        !s.mods.ctrl
            && !s.mods.alt
            && !s.mods.shift
            && !s.mods.cmd
            && s.key == KeyCode::Named(Key::Escape)
    });
    let raw_esc = !has_any_esc_shortcut && ui.take_key(Key::Escape);
    if esc_shortcut_pressed || raw_esc {
        let _ = ui.take_key(Key::Escape);
        true
    } else {
        false
    }
}

impl TermcApp {
    /// Process global multi-tab & SSH manager keyboard shortcuts before forwarding keys to the PTY.
    pub(super) fn handle_global_shortcuts(&mut self, ui: &mut Ui<'_>) -> Option<Shortcut> {
        // Don't hijack typing when a modal dialog or SFTP modal is active.
        if self.has_modal_input_capture() {
            return None;
        }

        // Let Esc close the Notification Center panel without leaking `\x1b` to the PTY
        // or falling through to Settings in the same frame.
        if self.window.notifications.is_panel_open() && take_plain_escape(ui) {
            self.window.notifications.close_panel();
            self.window.notification_panel_rect = None;
            if !self.has_blocking_modal(ui) {
                self.window.viewport.request_focus();
            }
            return Some(Shortcut::new(Key::Escape));
        }

        let shortcuts: Vec<Shortcut> = ui.input().shortcuts.clone();
        let mut consumed = None;

        for shortcut in shortcuts {
            // Ctrl+, -> Toggle Settings view (opens to last active category)
            if shortcut.mods.ctrl
                && !shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char(',')
            {
                self.toggle_settings(ui);
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+, -> Toggle Vertical / Horizontal Tabs (Edge shortcut)
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && matches!(shortcut.key, KeyCode::Char(',' | '<'))
            {
                self.window.vertical_tabs = !self.window.vertical_tabs;
                self.window.reset_vertical_rail_peek();
                if !self.has_blocking_modal(ui) {
                    self.window.viewport.request_focus();
                }
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+E -> Toggle SFTP sidebar (when active pane is SSH)
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('e')
            {
                self.toggle_active_tab_sftp();
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+P -> Open Settings directly to SSH Profiles & Connections
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('p')
            {
                self.open_settings_to_profiles(ui);
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+T -> New default tab
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('t')
            {
                let shell = self.services.default_shell();
                let waker = ui.waker();
                self.spawn_tab(&shell, waker);
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Shift+W -> Close active tab
            if shortcut.mods.ctrl
                && shortcut.mods.shift
                && !shortcut.mods.alt
                && shortcut.key == KeyCode::Char('w')
            {
                if let Some(id) = self.window.tabs.active_tab().map(|t| t.id) {
                    self.handle_tab_close(id, ui);
                }
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+Tab / Ctrl+Shift+Tab -> Next / Previous tab
            if shortcut.mods.ctrl && !shortcut.mods.alt && shortcut.key == KeyCode::Named(Key::Tab)
            {
                let _ = ui.take_key(Key::Tab);
                if shortcut.mods.shift {
                    self.window.tabs.select_prev();
                } else {
                    self.window.tabs.select_next();
                }
                self.window.viewport.on_tab_switched();
                consumed = Some(shortcut);
                break;
            }

            // Ctrl+1..=9 -> Direct tab jump (Ctrl+9 jumps to last tab)
            if shortcut.mods.ctrl
                && !shortcut.mods.alt
                && !shortcut.mods.shift
                && let KeyCode::Char(d @ '1'..='9') = shortcut.key
            {
                let num = (d as u8 - b'1') as usize;
                let target = if d == '9' {
                    self.window.tabs.len().saturating_sub(1)
                } else {
                    num
                };
                if self.window.tabs.select_index(target) {
                    self.window.viewport.on_tab_switched();
                }
                consumed = Some(shortcut);
                break;
            }
        }

        consumed
    }
}
