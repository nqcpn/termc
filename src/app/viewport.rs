//! Terminal viewport rendering, cursor blink/resize coordination, pointer/mouse
//! interaction, and keyboard/IME input dispatch.
//!
//! Pointer handling (`handle_pointer_input`) is intentionally isolated from
//! keyboard/IME dispatch (`handle_keyboard_and_ime_input`) and grid/blink
//! management so terminal mouse-event reporting integrates cleanly at the
//! pointer seam.

use std::time::{Duration, Instant};

use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use cpui::{CursorIcon, Font, Frame, Key, KeyCode, Rect, Response, Shortcut, Sizing, Ui};

use crate::i18n::t;
use crate::settings::{DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE};
use crate::terminal::input::{
    MouseButton, MouseEvent, MouseEventKind, MouseModifiers, MouseWheel, encode_mouse_event,
    encode_paste, encode_shortcut,
};
use crate::terminal::renderer::{CellMetrics, render_terminal};
use crate::terminal::state::{GridSize, MouseReportingState, TerminalState, cursor_viewport_point};

use super::TermcApp;
use super::shortcuts::TERMINAL_CLAIMED_KEYS;

pub(super) const TERMINAL_AREA_TAG: u32 = 1;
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

/// Tracks in-flight button presses and the last reported 1-based terminal cell
/// so VT drag/motion events are deduplicated by cell and releases are always
/// cleaned up if the pointer leaves, focus cancels the drag, or mouse mode
/// turns off mid-drag.
#[derive(Debug, Default)]
struct MouseReportingTracker {
    pressed_button: Option<MouseButton>,
    last_cell: Option<(usize, usize)>,
}

/// Per-frame pointer state mapped onto the terminal grid.
#[derive(Debug, Clone, Copy, Default)]
struct PointerSnapshot {
    /// 1-based `(col, row)` clamped to the terminal grid, or `None` when pointer is absent.
    cell: Option<(usize, usize)>,
    hovered: bool,
    left_pressed_on_area: bool,
    left_down: bool,
    left_released: bool,
    middle_pressed_on_area: bool,
    middle_down: bool,
    middle_released: bool,
    right_pressed_on_area: bool,
    cancel: bool,
    shift: bool,
    mods: MouseModifiers,
    /// Truncated vertical scroll delta in lines (negative = wheel up, positive = wheel down).
    wheel_lines: i32,
}

#[derive(Debug, Default)]
struct MouseStepOutcome {
    events: Vec<MouseEvent>,
    request_focus: bool,
    clear_local_selection: bool,
    suppress_local_selection: bool,
    suppress_local_secondary: bool,
    suppress_local_wheel: bool,
}

impl MouseReportingTracker {
    fn reset(&mut self) {
        self.pressed_button = None;
        self.last_cell = None;
    }

    fn process(
        &mut self,
        snapshot: PointerSnapshot,
        mode: TermMode,
        alive: bool,
        selecting: bool,
    ) -> MouseStepOutcome {
        let mut outcome = MouseStepOutcome::default();
        let mouse_state = MouseReportingState::from_term_mode(mode);

        // If the session exited or the application disabled mouse reporting,
        // drop any in-flight drag state without emitting a stray release.
        if !alive || !mouse_state.is_active() {
            self.reset();
            return outcome;
        }

        // An in-flight local Shift-selection stays local until released, even if
        // the user lets go of Shift mid-drag.
        if selecting {
            self.reset();
            return outcome;
        }

        // Continue or finish an in-flight mouse-reported button drag first so
        // the terminal application always receives its matching release even if
        // Shift is pressed mid-drag, the pointer leaves, or focus cancels it.
        let mut released_drag = false;
        if let Some(btn) = self.pressed_button {
            let (pressed_again, down, released) = match btn {
                MouseButton::Left => (
                    snapshot.left_pressed_on_area,
                    snapshot.left_down,
                    snapshot.left_released,
                ),
                MouseButton::Middle => (
                    snapshot.middle_pressed_on_area,
                    snapshot.middle_down,
                    snapshot.middle_released,
                ),
                MouseButton::Right => (false, false, true),
            };

            let release_cell = snapshot.cell.or(self.last_cell).unwrap_or((1, 1));
            if released && pressed_again && down {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Release(btn),
                    release_cell.0,
                    release_cell.1,
                    snapshot.mods,
                ));
                self.pressed_button = None;
                released_drag = true;
            } else if released || snapshot.cancel || !down {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Release(btn),
                    release_cell.0,
                    release_cell.1,
                    snapshot.mods,
                ));
                self.pressed_button = None;
                self.last_cell = snapshot.hovered.then_some(snapshot.cell).flatten();
                released_drag = true;
            } else if mouse_state.tracks_drag()
                && let Some(cell) = snapshot.cell
                && self.last_cell != Some(cell)
            {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Drag(btn),
                    cell.0,
                    cell.1,
                    snapshot.mods,
                ));
                self.last_cell = Some(cell);
            }
        }

        // Shift bypasses mouse reporting so the user can still select text or
        // copy/paste inside htop, tmux, vim, etc.
        if snapshot.shift {
            if self.pressed_button.is_none() {
                self.last_cell = None;
            }
            if self.pressed_button.is_some() || released_drag {
                outcome.suppress_local_selection = true;
            }
            return outcome;
        }

        // Mouse reporting owns pointer interactions while active and Shift is not held.
        outcome.suppress_local_selection = true;
        outcome.suppress_local_secondary = true;
        outcome.suppress_local_wheel = true;

        if self.pressed_button.is_none() && snapshot.left_pressed_on_area {
            let cell = snapshot.cell.unwrap_or((1, 1));
            outcome.request_focus = true;
            outcome.clear_local_selection = true;
            outcome.events.push(MouseEvent::new(
                MouseEventKind::Press(MouseButton::Left),
                cell.0,
                cell.1,
                snapshot.mods,
            ));
            self.last_cell = Some(cell);
            if snapshot.left_released && !snapshot.left_down {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Release(MouseButton::Left),
                    cell.0,
                    cell.1,
                    snapshot.mods,
                ));
            } else if snapshot.left_down {
                self.pressed_button = Some(MouseButton::Left);
            }
        } else if self.pressed_button.is_none() && snapshot.middle_pressed_on_area {
            let cell = snapshot.cell.unwrap_or((1, 1));
            outcome.request_focus = true;
            outcome.clear_local_selection = true;
            outcome.events.push(MouseEvent::new(
                MouseEventKind::Press(MouseButton::Middle),
                cell.0,
                cell.1,
                snapshot.mods,
            ));
            self.last_cell = Some(cell);
            if snapshot.middle_released && !snapshot.middle_down {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Release(MouseButton::Middle),
                    cell.0,
                    cell.1,
                    snapshot.mods,
                ));
            } else if snapshot.middle_down {
                self.pressed_button = Some(MouseButton::Middle);
            }
        }

        // `cpui` exposes secondary (right) mouse button as a press edge without a
        // separate release event, so emit Press + Release cleanly so TUI apps never
        // observe a stuck right button.
        if snapshot.right_pressed_on_area {
            let cell = snapshot.cell.unwrap_or((1, 1));
            outcome.request_focus = true;
            outcome.clear_local_selection = true;
            outcome.events.push(MouseEvent::new(
                MouseEventKind::Press(MouseButton::Right),
                cell.0,
                cell.1,
                snapshot.mods,
            ));
            outcome.events.push(MouseEvent::new(
                MouseEventKind::Release(MouseButton::Right),
                cell.0,
                cell.1,
                snapshot.mods,
            ));
            self.last_cell = Some(cell);
        }

        if self.pressed_button.is_none() {
            if mouse_state.tracks_motion()
                && snapshot.hovered
                && !snapshot.left_down
                && !snapshot.middle_down
                && let Some(cell) = snapshot.cell
            {
                if self.last_cell != Some(cell) {
                    outcome.events.push(MouseEvent::new(
                        MouseEventKind::Motion,
                        cell.0,
                        cell.1,
                        snapshot.mods,
                    ));
                    self.last_cell = Some(cell);
                }
            } else if !snapshot.hovered {
                self.last_cell = None;
            }
        }

        if snapshot.wheel_lines != 0 {
            let cell = snapshot.cell.unwrap_or((1, 1));
            let wheel = if snapshot.wheel_lines < 0 {
                MouseWheel::Up
            } else {
                MouseWheel::Down
            };
            for _ in 0..snapshot.wheel_lines.unsigned_abs().min(10) {
                outcome.events.push(MouseEvent::new(
                    MouseEventKind::Wheel(wheel),
                    cell.0,
                    cell.1,
                    snapshot.mods,
                ));
            }
        }

        outcome
    }
}

/// Per-window terminal viewport interaction, resize, focus, and cursor blink state.
pub(super) struct ViewportState {
    selecting: bool,
    click_tracker: ClickTracker,
    mouse_tracker: MouseReportingTracker,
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
            mouse_tracker: MouseReportingTracker::default(),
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
        self.mouse_tracker.reset();
    }

    pub(super) fn on_session_started(&mut self) {
        self.pending_focus_terminal = true;
        self.selecting = false;
        self.scroll_accum = 0.0;
        self.click_tracker.reset();
        self.mouse_tracker.reset();
        self.reset_cursor_blink();
    }

    pub(super) fn on_tab_switched(&mut self) {
        self.pending_focus_terminal = true;
        self.selecting = false;
        self.scroll_accum = 0.0;
        self.mouse_tracker.reset();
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
/// VT mouse-event reporting (X10 / Normal / UTF-8 / SGR), alternate-screen
/// wheel fallback, local scrollback, click/drag selection, and right-click
/// smart copy/paste.
fn handle_pointer_input(
    ui: &mut Ui<'_>,
    area: &Response,
    rect: Rect,
    cm: &CellMetrics,
    term: &mut TerminalState,
    viewport: &mut ViewportState,
) -> PointerOutcome {
    let grid_size = term.size();
    let wheel_lines = accumulate_wheel_lines(ui, area, cm, viewport);

    let snapshot = {
        let input = ui.input();
        let cell = input.pointer.map(|(px, py)| {
            cm.hit_test_1based(px - rect.x, py - rect.y, grid_size.cols, grid_size.rows)
        });
        PointerSnapshot {
            cell,
            hovered: area.hovered(),
            left_pressed_on_area: input.pressed && (area.pressed() || area.released()),
            left_down: input.down,
            left_released: input.released,
            middle_pressed_on_area: input.middle_pressed && area.hovered(),
            middle_down: input.middle_down,
            middle_released: input.middle_released,
            right_pressed_on_area: area.secondary_clicked(),
            cancel: input.cancel,
            shift: input.shift,
            mods: mouse_modifiers_from_input(input),
            wheel_lines,
        }
    };

    let mode = term.mode();
    let mouse_outcome =
        viewport
            .mouse_tracker
            .process(snapshot, mode, term.is_alive(), viewport.selecting);

    if mouse_outcome.request_focus {
        ui.focus(area);
    }
    if mouse_outcome.clear_local_selection {
        term.clear_selection();
    }
    for event in mouse_outcome.events {
        if let Some(bytes) = encode_mouse_event(event, mode) {
            term.write_mouse_input(&bytes);
        }
    }

    if !mouse_outcome.suppress_local_wheel && wheel_lines != 0 {
        term.scroll_lines(-wheel_lines);
    }
    if !mouse_outcome.suppress_local_selection {
        handle_mouse_selection(ui, area, rect, cm, term, viewport);
    }
    let copy_text = if mouse_outcome.suppress_local_secondary {
        None
    } else {
        handle_secondary_click(ui, area, term)
    };
    PointerOutcome { copy_text }
}

fn mouse_modifiers_from_input(input: &cpui::Input) -> MouseModifiers {
    MouseModifiers {
        shift: input.shift,
        alt: false,
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        ctrl: false,
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        ctrl: input.command,
    }
}

fn accumulate_wheel_lines(
    ui: &Ui<'_>,
    area: &Response,
    cm: &CellMetrics,
    viewport: &mut ViewportState,
) -> i32 {
    if !area.hovered() {
        return 0;
    }
    let input = ui.input();
    // `cpui` maps Shift+vertical-wheel to `scroll_x`; accept it as vertical
    // scroll so Shift+wheel still scrolls locally when bypassing mouse mode.
    let scroll_px = if input.scroll != 0.0 {
        input.scroll
    } else if input.shift {
        input.scroll_x
    } else {
        0.0
    };
    if scroll_px == 0.0 {
        return 0;
    }
    viewport.scroll_accum += scroll_px;
    let lines = (viewport.scroll_accum / cm.cell_h).trunc() as i32;
    if lines != 0 {
        viewport.scroll_accum -= lines as f32 * cm.cell_h;
    }
    lines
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
            .unwrap_or_else(|| t!("app.viewport.no_active_session").into_owned());
        let mut retry = false;
        ui.column()
            .fill()
            .bg(self.window.palette.background)
            .p(24)
            .gap(12)
            .children(|ui| {
                ui.heading(t!("app.viewport.shell_start_failed"));
                ui.text(&err_msg).muted();
                if ui
                    .button(t!("app.viewport.launch_default_shell"))
                    .primary()
                    .clicked()
                {
                    retry = true;
                }
            });
        if retry {
            let shell = self.services.default_shell();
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
        let (pane_id_bits, term_rev, should_blink, mouse_state, term_alive) =
            match self.window.tabs.active_pane() {
                Some(pane) => {
                    let cursor_shape = pane.terminal.term.renderable_content().cursor.shape;
                    let blink = self.window.cursor_blink
                        && self.window.viewport.terminal_focused
                        && window_focused
                        && pane.terminal.is_alive()
                        && pane.terminal.preedit().is_empty()
                        && cursor_shape != CursorShape::Hidden;
                    (
                        pane.id.0,
                        pane.terminal.revision(),
                        blink,
                        pane.terminal.mouse_reporting(),
                        pane.terminal.is_alive(),
                    )
                }
                None => return,
            };

        self.window.viewport.sync_blink(ui, should_blink);
        let combined_revision = self
            .window
            .viewport
            .combined_revision(pane_id_bits, term_rev);

        let mut area_elem = ui
            .custom_area(TERMINAL_AREA_TAG, Sizing::FILL, Sizing::FILL)
            .opaque()
            .ime()
            .keys(TERMINAL_CLAIMED_KEYS)
            .revision(combined_revision);
        if term_alive && mouse_state.tracks_motion() {
            area_elem = area_elem.track_pointer();
        }
        let area = area_elem.response();

        ui.focus_on_open(&area);
        if !ui.input().pressed
            && !self.has_blocking_modal(ui)
            && std::mem::take(&mut self.window.viewport.pending_focus_terminal)
        {
            ui.focus(&area);
        }

        if area.hovered() {
            let app_owns_mouse = term_alive && mouse_state.is_active() && !ui.input().shift;
            ui.set_cursor(if app_owns_mouse {
                CursorIcon::Default
            } else {
                CursorIcon::Text
            });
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

    #[test]
    fn mouse_tracker_click_drag_dedup_and_release() {
        let mut tracker = MouseReportingTracker::default();
        let drag_mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;

        // Press at (5, 3).
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((5, 3)),
                hovered: true,
                left_pressed_on_area: true,
                left_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(out.request_focus);
        assert!(out.suppress_local_selection);
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Press(MouseButton::Left),
                5,
                3,
                MouseModifiers::default()
            )]
        );

        // Sub-cell drag remaining in (5, 3) is deduplicated.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((5, 3)),
                hovered: true,
                left_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(out.events.is_empty());

        // Moving to (6, 3) emits a single Drag event.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((6, 3)),
                hovered: true,
                left_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Drag(MouseButton::Left),
                6,
                3,
                MouseModifiers::default()
            )]
        );

        // Release at (6, 3).
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((6, 3)),
                hovered: true,
                left_released: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Release(MouseButton::Left),
                6,
                3,
                MouseModifiers::default()
            )]
        );
        assert_eq!(tracker.pressed_button, None);

        // Single-frame press+release emits both Press and Release cleanly.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((8, 2)),
                hovered: true,
                left_pressed_on_area: true,
                left_released: true,
                left_down: false,
                ..Default::default()
            },
            TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![
                MouseEvent::new(
                    MouseEventKind::Press(MouseButton::Left),
                    8,
                    2,
                    MouseModifiers::default()
                ),
                MouseEvent::new(
                    MouseEventKind::Release(MouseButton::Left),
                    8,
                    2,
                    MouseModifiers::default()
                ),
            ]
        );
        assert_eq!(tracker.pressed_button, None);
    }

    #[test]
    fn mouse_tracker_hover_motion_dedup_and_leave_reset() {
        let mut tracker = MouseReportingTracker::default();
        let motion_mode = TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;

        // First hover at (4, 4) emits Motion.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((4, 4)),
                hovered: true,
                ..Default::default()
            },
            motion_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Motion,
                4,
                4,
                MouseModifiers::default()
            )]
        );

        // Same cell hover is deduplicated.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((4, 4)),
                hovered: true,
                ..Default::default()
            },
            motion_mode,
            true,
            false,
        );
        assert!(out.events.is_empty());

        // Leaving clears last_cell so re-entering at (4, 4) reports again.
        let out = tracker.process(
            PointerSnapshot {
                cell: None,
                hovered: false,
                ..Default::default()
            },
            motion_mode,
            true,
            false,
        );
        assert!(out.events.is_empty());

        let out = tracker.process(
            PointerSnapshot {
                cell: Some((4, 4)),
                hovered: true,
                ..Default::default()
            },
            motion_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Motion,
                4,
                4,
                MouseModifiers::default()
            )]
        );
    }

    #[test]
    fn mouse_tracker_middle_right_and_wheel_routing() {
        let mut tracker = MouseReportingTracker::default();
        let drag_mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;

        // Middle press -> drag -> release.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((3, 3)),
                hovered: true,
                middle_pressed_on_area: true,
                middle_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(out.request_focus);
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Press(MouseButton::Middle),
                3,
                3,
                MouseModifiers::default()
            )]
        );

        let out = tracker.process(
            PointerSnapshot {
                cell: Some((4, 3)),
                hovered: true,
                middle_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Drag(MouseButton::Middle),
                4,
                3,
                MouseModifiers::default()
            )]
        );

        let out = tracker.process(
            PointerSnapshot {
                cell: Some((4, 3)),
                hovered: true,
                middle_released: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            out.events,
            vec![MouseEvent::new(
                MouseEventKind::Release(MouseButton::Middle),
                4,
                3,
                MouseModifiers::default()
            )]
        );

        // Right click emits Press + Release and suppresses local secondary copy/paste.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((7, 9)),
                hovered: true,
                right_pressed_on_area: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(out.request_focus);
        assert!(out.suppress_local_secondary);
        assert_eq!(
            out.events,
            vec![
                MouseEvent::new(
                    MouseEventKind::Press(MouseButton::Right),
                    7,
                    9,
                    MouseModifiers::default()
                ),
                MouseEvent::new(
                    MouseEventKind::Release(MouseButton::Right),
                    7,
                    9,
                    MouseModifiers::default()
                ),
            ]
        );

        // Wheel up (negative lines) and wheel down (positive lines).
        let up = tracker.process(
            PointerSnapshot {
                cell: Some((7, 9)),
                hovered: true,
                wheel_lines: -2,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(up.suppress_local_wheel);
        assert_eq!(
            up.events,
            vec![
                MouseEvent::new(
                    MouseEventKind::Wheel(MouseWheel::Up),
                    7,
                    9,
                    MouseModifiers::default()
                );
                2
            ]
        );

        let down = tracker.process(
            PointerSnapshot {
                cell: Some((7, 9)),
                hovered: true,
                wheel_lines: 3,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            down.events,
            vec![
                MouseEvent::new(
                    MouseEventKind::Wheel(MouseWheel::Down),
                    7,
                    9,
                    MouseModifiers::default()
                );
                3
            ]
        );
    }

    #[test]
    fn mouse_tracker_shift_bypass_and_mid_drag_cleanup() {
        let mut tracker = MouseReportingTracker::default();
        let drag_mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;

        // Holding Shift bypasses mouse reporting so local selection/right-click/wheel work.
        let out = tracker.process(
            PointerSnapshot {
                cell: Some((5, 5)),
                hovered: true,
                left_pressed_on_area: true,
                left_down: true,
                right_pressed_on_area: true,
                wheel_lines: -1,
                shift: true,
                mods: MouseModifiers {
                    shift: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert!(out.events.is_empty());
        assert!(!out.suppress_local_selection);
        assert!(!out.suppress_local_secondary);
        assert!(!out.suppress_local_wheel);

        // Starting a mouse drag without Shift, then pointer leaves and loses down (focus cancel):
        // Release is synthesized cleanly at the last known cell.
        let _ = tracker.process(
            PointerSnapshot {
                cell: Some((10, 4)),
                hovered: true,
                left_pressed_on_area: true,
                left_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        let cancel_out = tracker.process(
            PointerSnapshot {
                cell: None,
                hovered: false,
                left_down: false,
                cancel: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(
            cancel_out.events,
            vec![MouseEvent::new(
                MouseEventKind::Release(MouseButton::Left),
                10,
                4,
                MouseModifiers::default()
            )]
        );
        assert_eq!(tracker.pressed_button, None);

        // Mouse mode turning off mid-drag drops tracked state cleanly without emitting a stray release.
        let _ = tracker.process(
            PointerSnapshot {
                cell: Some((10, 4)),
                hovered: true,
                left_pressed_on_area: true,
                left_down: true,
                ..Default::default()
            },
            drag_mode,
            true,
            false,
        );
        assert_eq!(tracker.pressed_button, Some(MouseButton::Left));
        let off_out = tracker.process(
            PointerSnapshot {
                cell: Some((11, 4)),
                hovered: true,
                left_down: true,
                ..Default::default()
            },
            TermMode::empty(),
            true,
            false,
        );
        assert!(off_out.events.is_empty());
        assert_eq!(tracker.pressed_button, None);
    }

    #[test]
    fn empty_viewport_strings_translate_in_english_and_chinese() {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
            }
        }
        let _guard = Guard;

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::En);
        assert_eq!(
            t!("app.viewport.no_active_session"),
            "No active terminal session."
        );
        assert_eq!(
            t!("app.viewport.shell_start_failed"),
            "Failed to start local shell"
        );
        assert_eq!(
            t!("app.viewport.launch_default_shell"),
            "Launch Default Shell"
        );

        crate::i18n::apply_locale(crate::i18n::LanguagePreference::ZhCn);
        assert_eq!(
            t!("app.viewport.no_active_session"),
            "当前没有活动终端会话。"
        );
        assert_eq!(t!("app.viewport.shell_start_failed"), "无法启动本地 Shell");
        assert_eq!(t!("app.viewport.launch_default_shell"), "启动默认 Shell");
    }
}
