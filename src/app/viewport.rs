//! Terminal viewport rendering, cursor blink/resize coordination, pointer/mouse
//! interaction, and keyboard/IME input dispatch.
//!
//! Pointer handling (`handle_pointer_input`) is intentionally isolated from
//! keyboard/IME dispatch (`handle_keyboard_and_ime_input`) and grid/blink
//! management so terminal mouse-event reporting can plug cleanly into the
//! pointer seam.

use std::time::{Duration, Instant};

use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use cpui::{CursorIcon, Font, Frame, Key, KeyCode, Rect, Response, Shortcut, Sizing, Ui};

use crate::terminal::input::{encode_paste, encode_shortcut};
use crate::terminal::renderer::{CellMetrics, render_terminal};
use crate::terminal::state::{GridSize, TerminalState, cursor_viewport_point};

use super::TermcApp;
use super::shortcuts::TERMINAL_CLAIMED_KEYS;

pub(super) const TERMINAL_AREA_TAG: u32 = 1;
pub(super) const DEFAULT_FONT_SIZE: f32 = 14.0;
const MIN_FONT_SIZE: f32 = 10.0;
const MAX_FONT_SIZE: f32 = 28.0;
const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(450);
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Tracks rapid repeated mouse presses on the same terminal cell so double-click
/// word selection and triple-click line selection fire immediately on press.
#[derive(Debug, Default)]
struct ClickTracker {
    last_press: Option<(Instant, usize, usize)>,
    count: u8,
}

impl ClickTracker {
    fn record_press(&mut self, now: Instant, col: usize, row: usize) -> SelectionType {
        let is_repeat = self
            .last_press
            .is_some_and(|(prev_at, prev_col, prev_row)| {
                prev_col == col
                    && prev_row == row
                    && now.saturating_duration_since(prev_at) <= MULTI_CLICK_INTERVAL
            });

        self.count = if is_repeat {
            match self.count {
                1 => 2,
                2 => 3,
                _ => 1,
            }
        } else {
            1
        };
        self.last_press = Some((now, col, row));

        match self.count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        }
    }

    fn reset(&mut self) {
        self.last_press = None;
        self.count = 0;
    }
}

/// Per-window terminal viewport interaction, resize, focus, and cursor blink state.
pub(super) struct ViewportState {
    selecting: bool,
    click_tracker: ClickTracker,
    scroll_accum: f32,
    pub(super) last_grid_size: GridSize,
    pub(super) pending_focus_terminal: bool,
    pub(super) terminal_focused: bool,
    cursor_blink_epoch: Instant,
    cursor_blink_visible: bool,
}

impl ViewportState {
    pub(super) fn new() -> Self {
        Self {
            selecting: false,
            click_tracker: ClickTracker::default(),
            scroll_accum: 0.0,
            last_grid_size: GridSize::new(100, 30),
            pending_focus_terminal: true,
            terminal_focused: true,
            cursor_blink_epoch: Instant::now(),
            cursor_blink_visible: true,
        }
    }

    pub(super) fn reset_cursor_blink(&mut self) {
        self.cursor_blink_epoch = Instant::now();
        self.cursor_blink_visible = true;
    }

    pub(super) fn request_focus(&mut self) {
        self.pending_focus_terminal = true;
    }

    pub(super) fn clear_selection_drag(&mut self) {
        self.selecting = false;
    }

    pub(super) fn on_session_started(&mut self) {
        self.pending_focus_terminal = true;
        self.selecting = false;
        self.click_tracker.reset();
        self.reset_cursor_blink();
    }

    pub(super) fn on_tab_switched(&mut self) {
        self.pending_focus_terminal = true;
        self.selecting = false;
        self.reset_cursor_blink();
    }

    fn sync_blink(&mut self, ui: &mut Ui<'_>, should_blink: bool) {
        if should_blink {
            let (visible, next_delay) = cursor_blink_state(Instant::now(), self.cursor_blink_epoch);
            self.cursor_blink_visible = visible;
            ui.request_repaint_after(next_delay);
        } else {
            self.cursor_blink_visible = true;
        }
    }

    fn combined_revision(&self, pane_id_bits: u64, term_rev: u64) -> u64 {
        let blink_bit = u64::from(self.cursor_blink_visible) << 47;
        ((pane_id_bits & 0xffff) << 48) | blink_bit | (term_rev & 0x0000_7fff_ffff_ffff)
    }

    fn sync_focus(&mut self, focused: bool, window_focused: bool) -> bool {
        let effective_focus = focused && window_focused;
        if effective_focus != self.terminal_focused {
            self.terminal_focused = effective_focus;
            if effective_focus {
                self.reset_cursor_blink();
            }
        }
        effective_focus
    }
}

struct PointerOutcome {
    copy_text: Option<String>,
}

struct KeyboardOutcome {
    reconnect_requested: bool,
    font_delta: f32,
    font_reset: bool,
    copy_text: Option<String>,
    wrote_user_input: bool,
}

impl Default for KeyboardOutcome {
    fn default() -> Self {
        Self {
            reconnect_requested: false,
            font_delta: 0.0,
            font_reset: false,
            copy_text: None,
            wrote_user_input: false,
        }
    }
}

/// Resize the terminal grid whenever the viewport rect changes.
fn sync_terminal_grid_size(
    rect: Rect,
    cm: &CellMetrics,
    last_grid_size: &mut GridSize,
    term: &mut TerminalState,
) {
    if rect.w > 1.0 && rect.h > 1.0 {
        let (cols, rows) = cm.grid_dimensions(rect.w, rect.h);
        *last_grid_size = GridSize::new(cols, rows);
        term.resize(cols, rows);
    }
}

/// Handle all pointer/mouse interactions for the terminal viewport:
/// wheel scrollback, click/drag selection, and right-click smart copy/paste.
///
/// This function is the seam where terminal mouse-event reporting (e.g. X10 /
/// Normal / SGR modes) will intercept pointer events before falling back to
/// local scrollback and selection.
fn handle_pointer_input(
    ui: &mut Ui<'_>,
    area: &Response,
    rect: Rect,
    cm: &CellMetrics,
    term: &mut TerminalState,
    viewport: &mut ViewportState,
) -> PointerOutcome {
    handle_mouse_wheel(ui, area, cm, term, viewport);
    handle_mouse_selection(ui, area, rect, cm, term, viewport);
    let copy_text = handle_secondary_click(ui, area, term);
    PointerOutcome { copy_text }
}

fn handle_mouse_wheel(
    ui: &Ui<'_>,
    area: &Response,
    cm: &CellMetrics,
    term: &mut TerminalState,
    viewport: &mut ViewportState,
) {
    if area.hovered() {
        let scroll_px = ui.input().scroll;
        if scroll_px != 0.0 {
            viewport.scroll_accum += scroll_px;
            let lines = (viewport.scroll_accum / cm.cell_h).trunc() as i32;
            if lines != 0 {
                viewport.scroll_accum -= lines as f32 * cm.cell_h;
                term.scroll_lines(-lines);
            }
        }
    }
}

fn handle_mouse_selection(
    ui: &mut Ui<'_>,
    area: &Response,
    rect: Rect,
    cm: &CellMetrics,
    term: &mut TerminalState,
    viewport: &mut ViewportState,
) {
    let grid_size = term.size();
    if area.pressed() && ui.input().pressed {
        ui.focus(area);
        if let Some((px, py)) = ui.pointer() {
            let (col, row, right_half) =
                cm.hit_test(px - rect.x, py - rect.y, grid_size.cols, grid_size.rows);
            let side = if right_half { Side::Right } else { Side::Left };
            let kind = viewport
                .click_tracker
                .record_press(Instant::now(), col, row);
            term.start_selection(col, row, side, kind);
            viewport.selecting = true;
        }
    } else if viewport.selecting && ui.input().down {
        if let Some((px, py)) = ui.pointer() {
            let (col, row, right_half) =
                cm.hit_test(px - rect.x, py - rect.y, grid_size.cols, grid_size.rows);
            let side = if right_half { Side::Right } else { Side::Left };
            term.update_selection(col, row, side);
        }
    } else if viewport.selecting && !ui.input().down {
        viewport.selecting = false;
    }
}

fn handle_secondary_click(
    ui: &mut Ui<'_>,
    area: &Response,
    term: &mut TerminalState,
) -> Option<String> {
    if !area.secondary_clicked() {
        return None;
    }
    ui.focus(area);
    if let Some(selected) = term.selected_text() {
        term.clear_selection();
        Some(selected)
    } else {
        if let Some(clip) = ui.clipboard_text() {
            let bytes = encode_paste(&clip, term.mode());
            term.write_input(&bytes);
        }
        None
    }
}

/// Dispatch keyboard shortcuts, claimed keys, and IME text/preedit while the
/// terminal custom area has focus.
fn handle_keyboard_and_ime_input(
    ui: &mut Ui<'_>,
    area: &Response,
    cm: &CellMetrics,
    term: &mut TerminalState,
    consumed_shortcut: Option<Shortcut>,
) -> KeyboardOutcome {
    let mut outcome = KeyboardOutcome::default();

    let ctrl_tab_consumed = consumed_shortcut.is_some_and(|s| s.key == KeyCode::Named(Key::Tab));
    let took_tab = if ctrl_tab_consumed {
        let _ = ui.take_key(Key::Tab);
        false
    } else {
        ui.take_key(Key::Tab)
    };
    let tab_shift = ui.input().shift;

    let mut pasted_via_ime = false;
    let mut pending_writes: Vec<Vec<u8>> = Vec::new();
    let mut preedit_snapshot = String::new();
    let mode = term.mode();

    let has_alt_shortcut = has_encoded_alt_shortcut(&ui.input().shortcuts, consumed_shortcut, mode);

    if let Some(ime) = ui.ime_on(area) {
        preedit_snapshot.push_str(ime.preedit());
        if ime.pasted() {
            pasted_via_ime = true;
            let pasted_str = if !ime.text().is_empty() {
                Some(ime.text().to_owned())
            } else {
                ui.clipboard_text()
            };
            if let Some(text) = pasted_str {
                pending_writes.push(encode_paste(&text, mode));
            }
        } else if !has_alt_shortcut && !ime.text().is_empty() {
            pending_writes.push(ime.text().as_bytes().to_vec());
        }
    }

    if took_tab && term.is_alive() {
        let seq: &[u8] = if tab_shift { b"\x1b[Z" } else { b"\t" };
        pending_writes.push(seq.to_vec());
    }

    for &shortcut in &ui.input().shortcuts {
        if consumed_shortcut == Some(shortcut) {
            continue;
        }
        if pasted_via_ime && is_paste_shortcut(shortcut) {
            continue;
        }

        // Press Enter in an exited tab to reconnect immediately.
        if !term.is_alive()
            && !shortcut.mods.ctrl
            && !shortcut.mods.alt
            && shortcut.key == KeyCode::Named(Key::Enter)
        {
            outcome.reconnect_requested = true;
            continue;
        }

        // Scrollback navigation shortcuts (Shift+PageUp/PageDown/Home/End) when not in alt-screen.
        if shortcut.mods.shift
            && !shortcut.mods.ctrl
            && !shortcut.mods.alt
            && !mode.contains(TermMode::ALT_SCREEN)
        {
            match shortcut.key {
                KeyCode::Named(Key::PageUp) => {
                    term.scroll_page(1);
                    continue;
                }
                KeyCode::Named(Key::PageDown) => {
                    term.scroll_page(-1);
                    continue;
                }
                KeyCode::Named(Key::Home) => {
                    term.scroll_to_top();
                    continue;
                }
                KeyCode::Named(Key::End) => {
                    term.scroll_to_bottom();
                    continue;
                }
                _ => {}
            }
        }

        // Font zoom shortcuts: Ctrl+= / Ctrl++ (zoom in), Ctrl+- (zoom out), Ctrl+0 (reset).
        // Leave Ctrl+Shift+- (Ctrl+_) untouched so it reaches the PTY as 0x1f.
        if let Some(zoom) = font_zoom_action(shortcut) {
            match zoom {
                FontZoomAction::In => outcome.font_delta += 1.0,
                FontZoomAction::Out => outcome.font_delta -= 1.0,
                FontZoomAction::Reset => outcome.font_reset = true,
            }
            continue;
        }

        // Copy: Ctrl+Shift+C always copies; Ctrl+C copies when text is selected,
        // otherwise sends 0x03 (SIGINT).
        if shortcut.mods.ctrl && !shortcut.mods.alt && shortcut.key == KeyCode::Char('c') {
            if shortcut.mods.shift {
                if let Some(selected) = term.selected_text() {
                    outcome.copy_text = Some(selected);
                    term.clear_selection();
                }
                continue;
            } else if let Some(selected) = term.selected_text() {
                outcome.copy_text = Some(selected);
                term.clear_selection();
                continue;
            }
        }

        // Paste fallback if Ctrl+Shift+V didn't trigger `ime.pasted()`.
        if shortcut.mods.ctrl
            && shortcut.mods.shift
            && !shortcut.mods.alt
            && shortcut.key == KeyCode::Char('v')
        {
            if let Some(clip) = ui.clipboard_text() {
                pending_writes.push(encode_paste(&clip, mode));
            }
            continue;
        }

        if let Some(bytes) = encode_shortcut(shortcut, mode) {
            pending_writes.push(bytes);
        }
    }

    term.set_preedit(&preedit_snapshot);

    if !pending_writes.is_empty() || !preedit_snapshot.is_empty() {
        outcome.wrote_user_input = true;
    }
    for bytes in pending_writes {
        term.write_input(&bytes);
    }

    if let Some((cx, cy)) = cursor_viewport_point(&term.term) {
        let caret = cm.cell_rect_local(cx, cy);
        ui.set_ime_caret(area, caret);
    }

    outcome
}

impl TermcApp {
    fn render_empty_viewport(&mut self, ui: &mut Ui<'_>) {
        let err_msg = self
            .window
            .spawn_error
            .clone()
            .unwrap_or_else(|| "No active terminal session.".to_string());
        let mut retry = false;
        ui.column()
            .fill()
            .bg(self.window.palette.background)
            .p(24)
            .gap(12)
            .children(|ui| {
                ui.heading("Failed to start local shell");
                ui.text(&err_msg).muted();
                if ui.button("Launch Default Shell").primary().clicked() {
                    retry = true;
                }
            });
        if retry {
            let shell = self.services.default_shell.clone();
            let waker = ui.waker();
            self.spawn_tab(&shell, waker);
        }
    }

    pub(super) fn render_terminal_viewport(
        &mut self,
        ui: &mut Ui<'_>,
        consumed_shortcut: Option<Shortcut>,
    ) {
        if self.window.tabs.is_empty() {
            self.render_empty_viewport(ui);
            return;
        }

        // Compute cursor blink state BEFORE declaring `custom_area` so blink toggles
        // enter `combined_revision` on the exact frame they flip (zero 1-frame lag).
        let window_focused = ui.window_focused();
        let (pane_id_bits, term_rev, should_blink) = match self.window.tabs.active_pane() {
            Some(pane) => {
                let cursor_shape = pane.terminal.term.renderable_content().cursor.shape;
                let blink = self.window.viewport.terminal_focused
                    && window_focused
                    && pane.terminal.is_alive()
                    && pane.terminal.preedit().is_empty()
                    && cursor_shape != CursorShape::Hidden;
                (pane.id.0, pane.terminal.revision(), blink)
            }
            None => return,
        };

        self.window.viewport.sync_blink(ui, should_blink);
        let combined_revision = self
            .window
            .viewport
            .combined_revision(pane_id_bits, term_rev);

        let area = ui
            .custom_area(TERMINAL_AREA_TAG, Sizing::FILL, Sizing::FILL)
            .opaque()
            .ime()
            .keys(TERMINAL_CLAIMED_KEYS)
            .revision(combined_revision)
            .response();

        ui.focus_on_open(&area);
        if !ui.input().pressed
            && !self.has_blocking_modal(ui)
            && std::mem::take(&mut self.window.viewport.pending_focus_terminal)
        {
            ui.focus(&area);
        }

        if area.hovered() {
            ui.set_cursor(CursorIcon::Text);
        }

        let scale = ui.scale_factor();
        let base_font = Font::mono(self.window.font_size);
        let cm = CellMetrics::from_metrics(ui.font_system().metrics(base_font), scale);
        let rect = area.rect();

        let focused = area.focused();
        let effective_focus = self.window.viewport.sync_focus(focused, window_focused);

        let mut pointer_outcome = PointerOutcome { copy_text: None };
        let mut keyboard_outcome = KeyboardOutcome::default();

        if let Some(pane) = self.window.tabs.active_pane_mut() {
            let term = &mut pane.terminal;
            sync_terminal_grid_size(rect, &cm, &mut self.window.viewport.last_grid_size, term);
            term.set_focused(effective_focus);

            pointer_outcome =
                handle_pointer_input(ui, &area, rect, &cm, term, &mut self.window.viewport);

            if focused {
                keyboard_outcome =
                    handle_keyboard_and_ime_input(ui, &area, &cm, term, consumed_shortcut);

                if keyboard_outcome.font_reset {
                    self.window.font_size = DEFAULT_FONT_SIZE;
                    term.bump_revision();
                } else if keyboard_outcome.font_delta != 0.0 {
                    let next = (self.window.font_size + keyboard_outcome.font_delta)
                        .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    if (next - self.window.font_size).abs() > f32::EPSILON {
                        self.window.font_size = next;
                        term.bump_revision();
                    }
                }
            } else {
                term.set_preedit("");
            }
        }

        if keyboard_outcome.wrote_user_input {
            self.reset_cursor_blink();
        }

        if let Some(copied) = keyboard_outcome.copy_text.or(pointer_outcome.copy_text) {
            ui.copy_text(copied);
        }

        if keyboard_outcome.reconnect_requested {
            self.reconnect_active_tab(ui);
        }
    }

    pub(super) fn paint_terminal_viewport(&self, frame: &mut Frame<'_>, rect: Rect) {
        if let Some(pane) = self.window.tabs.active_pane() {
            render_terminal(
                frame,
                rect,
                &pane.terminal,
                &self.window.palette,
                self.window.font_size,
                self.window.viewport.cursor_blink_visible,
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontZoomAction {
    In,
    Out,
    Reset,
}

fn font_zoom_action(shortcut: Shortcut) -> Option<FontZoomAction> {
    if !shortcut.mods.ctrl || shortcut.mods.alt || shortcut.mods.cmd {
        return None;
    }
    match shortcut.key {
        KeyCode::Char('=') | KeyCode::Char('+') => Some(FontZoomAction::In),
        KeyCode::Char('-') if !shortcut.mods.shift => Some(FontZoomAction::Out),
        KeyCode::Char('0') if !shortcut.mods.shift => Some(FontZoomAction::Reset),
        _ => None,
    }
}

/// Compute `(cursor_visible, delay_until_next_toggle)` from `epoch` using
/// `CURSOR_BLINK_INTERVAL`.
fn cursor_blink_state(now: Instant, epoch: Instant) -> (bool, Duration) {
    let interval_ms = CURSOR_BLINK_INTERVAL.as_millis() as u64;
    let elapsed_ms = now.saturating_duration_since(epoch).as_millis() as u64;
    let visible = (elapsed_ms / interval_ms).is_multiple_of(2);
    let remaining_ms = (interval_ms - (elapsed_ms % interval_ms)).max(1);
    (visible, Duration::from_millis(remaining_ms))
}

fn is_paste_shortcut(shortcut: Shortcut) -> bool {
    (shortcut.mods.ctrl && shortcut.key == KeyCode::Char('v'))
        || (shortcut.mods.shift
            && !shortcut.mods.ctrl
            && shortcut.key == KeyCode::Named(Key::Insert))
}

fn has_encoded_alt_shortcut(
    shortcuts: &[Shortcut],
    consumed_shortcut: Option<Shortcut>,
    mode: TermMode,
) -> bool {
    shortcuts.iter().any(|&shortcut| {
        consumed_shortcut != Some(shortcut)
            && shortcut.mods.alt
            && !shortcut.mods.ctrl
            && !shortcut.mods.cmd
            && encode_shortcut(shortcut, mode).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_tracker_cycles_single_double_triple_and_resets() {
        let mut tracker = ClickTracker::default();
        let t0 = Instant::now();

        assert_eq!(tracker.record_press(t0, 5, 2), SelectionType::Simple);
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(120), 5, 2),
            SelectionType::Semantic
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(240), 5, 2),
            SelectionType::Lines
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(320), 5, 2),
            SelectionType::Simple
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(360), 6, 2),
            SelectionType::Simple
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(900), 6, 2),
            SelectionType::Simple
        );
    }

    #[test]
    fn alt_shortcut_detection_prevents_double_text_send() {
        let alt_b = Shortcut::new('b').alt();
        assert!(has_encoded_alt_shortcut(&[alt_b], None, TermMode::empty()));

        let plain_a = Shortcut::new('a');
        let enter = Shortcut::new(Key::Enter);
        assert!(!has_encoded_alt_shortcut(
            &[plain_a, enter],
            None,
            TermMode::empty()
        ));
    }

    #[test]
    fn font_zoom_shortcuts_match_and_leave_ctrl_underscore_for_pty() {
        assert_eq!(
            font_zoom_action(Shortcut::new('=').ctrl()),
            Some(FontZoomAction::In)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('+').ctrl()),
            Some(FontZoomAction::In)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('-').ctrl()),
            Some(FontZoomAction::Out)
        );
        assert_eq!(
            font_zoom_action(Shortcut::new('0').ctrl()),
            Some(FontZoomAction::Reset)
        );
        assert_eq!(font_zoom_action(Shortcut::new('-').ctrl().shift()), None);
    }

    #[test]
    fn cursor_blink_toggles_every_interval_and_reports_remaining_delay() {
        let epoch = Instant::now();
        let (vis0, rem0) = cursor_blink_state(epoch, epoch);
        assert!(vis0);
        assert_eq!(rem0, CURSOR_BLINK_INTERVAL);

        let (vis1, rem1) = cursor_blink_state(epoch + Duration::from_millis(200), epoch);
        assert!(vis1);
        assert_eq!(rem1, Duration::from_millis(330));

        let (vis2, rem2) = cursor_blink_state(epoch + CURSOR_BLINK_INTERVAL, epoch);
        assert!(!vis2);
        assert_eq!(rem2, CURSOR_BLINK_INTERVAL);

        let (vis3, _) = cursor_blink_state(epoch + CURSOR_BLINK_INTERVAL * 2, epoch);
        assert!(vis3);
    }
}
