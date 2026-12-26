//! Terminal emulation state wrapping `alacritty_terminal::Term` and a `SessionBackend`.

use std::sync::Arc;

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config as TermConfig, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi;
use parking_lot::Mutex;

use crate::session::{HostKeyPrompt, PtySize, SessionBackend, SessionEvent};

/// Mouse tracking level requested by the terminal application via DEC private modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseTrackingMode {
    /// No mouse reporting requested.
    None,
    /// DECSET 1000 (`TermMode::MOUSE_REPORT_CLICK`): press, release, and wheel.
    Click,
    /// DECSET 1002 (`TermMode::MOUSE_DRAG`): click/wheel plus motion while a button is held.
    Drag,
    /// DECSET 1003 (`TermMode::MOUSE_MOTION`): click/wheel plus all pointer motion.
    Motion,
}

/// Coordinate wire format for VT mouse reports requested by the terminal application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEncoding {
    /// Legacy X10 / normal encoding (`CSI M Cb Cx Cy`, coordinates clamped to 223).
    Legacy,
    /// DECSET 1005 (`TermMode::UTF8_MOUSE`): UTF-8 encoded `Cb Cx Cy` (clamped to 2015).
    Utf8,
    /// DECSET 1006 (`TermMode::SGR_MOUSE`): `CSI < Cb ; Cx ; Cy M/m` (unbounded coordinates).
    Sgr,
}

/// Snapshot of mouse-relevant terminal modes derived from [`TermMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReportingState {
    pub tracking: MouseTrackingMode,
    pub encoding: MouseEncoding,
    pub alt_screen: bool,
    pub alternate_scroll: bool,
    pub app_cursor: bool,
}

impl MouseReportingState {
    pub fn from_term_mode(mode: TermMode) -> Self {
        let tracking = if mode.contains(TermMode::MOUSE_MOTION) {
            MouseTrackingMode::Motion
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            MouseTrackingMode::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseTrackingMode::Click
        } else {
            MouseTrackingMode::None
        };

        let encoding = if mode.contains(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if mode.contains(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::Legacy
        };

        Self {
            tracking,
            encoding,
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            alternate_scroll: mode.contains(TermMode::ALTERNATE_SCROLL),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
        }
    }

    /// True when any mouse reporting mode (1000, 1002, or 1003) is enabled.
    pub fn is_active(self) -> bool {
        self.tracking != MouseTrackingMode::None
    }

    /// True when drag motion while a button is held (1002 or 1003) is reported.
    pub fn tracks_drag(self) -> bool {
        matches!(
            self.tracking,
            MouseTrackingMode::Drag | MouseTrackingMode::Motion
        )
    }

    /// True when hover motion with no button held (1003) is reported.
    pub fn tracks_motion(self) -> bool {
        self.tracking == MouseTrackingMode::Motion
    }

    /// True when mouse reporting is off and alternate-screen wheel-to-Up/Down fallback applies.
    pub fn alternate_scroll_active(self) -> bool {
        !self.is_active() && self.alt_screen && self.alternate_scroll
    }
}

/// Minimal dimensions descriptor implementing `alacritty_terminal::grid::Dimensions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl GridSize {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols: cols.max(2),
            rows: rows.max(1),
        }
    }

    pub fn to_pty_size(self) -> PtySize {
        PtySize {
            cols: self.cols.min(u16::MAX as usize) as u16,
            rows: self.rows.min(u16::MAX as usize) as u16,
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Shared queue collecting events emitted by `alacritty_terminal` while parsing VT streams.
#[derive(Clone, Default)]
pub struct TermEventProxy {
    events: Arc<Mutex<Vec<TermEvent>>>,
}

impl TermEventProxy {
    fn drain(&self) -> Vec<TermEvent> {
        std::mem::take(&mut *self.events.lock())
    }
}

impl EventListener for TermEventProxy {
    fn send_event(&self, event: TermEvent) {
        self.events.lock().push(event);
    }
}

/// One-shot lifecycle or error notice drained by the app into the Notification Center.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalNotice {
    Error(String),
    Exited {
        exit_code: Option<u32>,
        was_connected: bool,
        had_error: bool,
    },
}

/// Runtime state of a single terminal pane.
pub struct TerminalState {
    pub term: Term<TermEventProxy>,
    parser: ansi::Processor,
    events: TermEventProxy,
    session: Box<dyn SessionBackend>,
    default_title: String,
    osc_title: Option<String>,
    size: GridSize,
    alive: bool,
    connected: bool,
    status_message: Option<String>,
    pending_host_key: Option<HostKeyPrompt>,
    exit_code: Option<u32>,
    last_error: Option<String>,
    pending_notices: Vec<TerminalNotice>,
    /// Monotonically incremented whenever visible state changes, passed to
    /// `Ui::custom_area(...).revision(...)` for zero-overhead idle frames.
    revision: u64,
    /// True when the last `poll_session` hit the per-frame byte budget and
    /// additional queued output may still be waiting in the backend channel.
    pending_output: bool,
    /// Current IME preedit string rendered inline at the terminal cursor.
    preedit: String,
    /// Scrollback history capacity configured at creation time.
    #[cfg(test)]
    scrollback_lines: usize,
}

impl TerminalState {
    #[cfg(test)]
    pub fn new(
        default_title: impl Into<String>,
        size: GridSize,
        session: Box<dyn SessionBackend>,
    ) -> Self {
        Self::with_scrollback(
            default_title,
            size,
            session,
            crate::settings::DEFAULT_SCROLLBACK_LINES,
        )
    }

    pub fn with_scrollback(
        default_title: impl Into<String>,
        size: GridSize,
        session: Box<dyn SessionBackend>,
        scrollback_lines: usize,
    ) -> Self {
        let clamped = scrollback_lines.clamp(
            crate::settings::MIN_SCROLLBACK_LINES,
            crate::settings::MAX_SCROLLBACK_LINES,
        );
        let config = TermConfig {
            scrolling_history: clamped,
            ..Default::default()
        };

        let events = TermEventProxy::default();
        let term = Term::new(config, &size, events.clone());

        Self {
            term,
            parser: ansi::Processor::new(),
            events,
            session,
            default_title: default_title.into(),
            osc_title: None,
            size,
            alive: true,
            connected: true,
            status_message: None,
            pending_host_key: None,
            exit_code: None,
            last_error: None,
            pending_notices: Vec::new(),
            revision: 1,
            pending_output: false,
            preedit: String::new(),
            #[cfg(test)]
            scrollback_lines: clamped,
        }
    }

    pub fn set_scrollback_lines(&mut self, scrollback_lines: usize) {
        let clamped = scrollback_lines.clamp(
            crate::settings::MIN_SCROLLBACK_LINES,
            crate::settings::MAX_SCROLLBACK_LINES,
        );
        let config = TermConfig {
            scrolling_history: clamped,
            ..Default::default()
        };
        self.term.set_options(config);
        #[cfg(test)]
        {
            self.scrollback_lines = clamped;
        }
        self.bump_revision();
    }

    #[cfg(test)]
    pub fn scrollback_lines(&self) -> usize {
        self.scrollback_lines
    }

    pub fn title(&self) -> &str {
        self.osc_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.default_title)
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    pub fn is_alive(&self) -> bool {
        self.alive
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn set_connecting(&mut self, msg: impl Into<String>) {
        self.connected = false;
        self.status_message = Some(msg.into());
        self.bump_revision();
    }

    #[allow(dead_code)]
    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    pub fn pending_host_key(&self) -> Option<&HostKeyPrompt> {
        self.pending_host_key.as_ref()
    }

    pub fn take_pending_host_key(&mut self) -> Option<HostKeyPrompt> {
        self.pending_host_key.take()
    }

    pub fn ssh_client_handle(
        &self,
    ) -> Option<Arc<russh::client::Handle<crate::session::ssh::SshClientHandler>>> {
        self.session.ssh_client_handle()
    }

    #[allow(dead_code)]
    pub fn exit_code(&self) -> Option<u32> {
        self.exit_code
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn drain_notices(&mut self) -> Vec<TerminalNotice> {
        std::mem::take(&mut self.pending_notices)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the last [`poll_session`](Self::poll_session) stopped early at
    /// the per-frame byte budget so the caller must schedule another wake.
    pub fn has_pending_output(&self) -> bool {
        self.pending_output
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Snapshot of active mouse reporting, encoding, and alternate-scroll modes.
    pub fn mouse_reporting(&self) -> MouseReportingState {
        MouseReportingState::from_term_mode(self.mode())
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn set_preedit(&mut self, preedit: &str) {
        if self.preedit != preedit {
            self.preedit.clear();
            self.preedit.push_str(preedit);
            self.bump_revision();
        }
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.term.is_focused != focused {
            self.term.is_focused = focused;
            if self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
                let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
                let _ = self.session.write(seq);
            }
            self.bump_revision();
        }
    }

    /// Drain all pending PTY/session events into the terminal emulator.
    ///
    /// Multiple output chunks are coalesced into a single revision bump so
    /// high-throughput output stays responsive on the CPU renderer.
    pub fn poll_session(&mut self) -> bool {
        let mut changed = false;
        self.pending_output = false;

        // Limit per-frame byte budget slightly so massive `cat` bursts still yield frames.
        const MAX_BYTES_PER_POLL: usize = 256 * 1024;
        let mut processed_bytes = 0usize;

        while let Some(event) = self.session.try_recv() {
            match event {
                SessionEvent::Output(bytes) => {
                    processed_bytes += bytes.len();
                    self.parser.advance(&mut self.term, &bytes);
                    changed = true;
                    // Flush any PtyWrite responses immediately (critical for Windows ConPTY ESC[6n]).
                    self.process_term_events();
                    if processed_bytes >= MAX_BYTES_PER_POLL {
                        self.pending_output = true;
                        break;
                    }
                }
                SessionEvent::Status(msg) => {
                    self.status_message = Some(msg);
                    changed = true;
                }
                SessionEvent::Connected => {
                    self.connected = true;
                    self.status_message = None;
                    changed = true;
                }
                SessionEvent::HostKeyPrompt(prompt) => {
                    self.status_message = Some(
                        crate::i18n::t!(
                            "app.terminal.verify_host_key",
                            host = prompt.host,
                            port = prompt.port
                        )
                        .into_owned(),
                    );
                    self.pending_host_key = Some(prompt);
                    changed = true;
                }
                SessionEvent::Exited(code) => {
                    let was_connected = self.connected;
                    let had_error = self.last_error.is_some();
                    self.alive = false;
                    self.connected = false;
                    self.status_message = None;
                    self.pending_host_key = None;
                    self.exit_code = code;
                    self.pending_notices.push(TerminalNotice::Exited {
                        exit_code: code,
                        was_connected,
                        had_error,
                    });
                    changed = true;
                }
                SessionEvent::Error(err) => {
                    self.pending_notices
                        .push(TerminalNotice::Error(err.clone()));
                    self.last_error = Some(err);
                    changed = true;
                }
            }
        }

        if self.process_term_events() {
            changed = true;
        }

        if changed {
            self.bump_revision();
        }
        changed
    }

    fn process_term_events(&mut self) -> bool {
        let mut changed = false;
        for event in self.events.drain() {
            match event {
                TermEvent::PtyWrite(text) => {
                    if let Err(err) = self.session.write(text.as_bytes()) {
                        log::debug!("PtyWrite failed: {err}");
                    }
                }
                TermEvent::Title(title) => {
                    self.osc_title = Some(title);
                    changed = true;
                }
                TermEvent::ResetTitle => {
                    self.osc_title = None;
                    changed = true;
                }
                TermEvent::Wakeup | TermEvent::Bell => {
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// Write raw input bytes to the session and snap the viewport back to bottom.
    pub fn write_input(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || !self.alive {
            return;
        }
        if self.display_offset() > 0 {
            self.term.scroll_display(Scroll::Bottom);
            self.bump_revision();
        }
        if self.term.selection.is_some() {
            self.term.selection = None;
            self.bump_revision();
        }
        if let Err(err) = self.session.write(bytes) {
            let msg = err.to_string();
            self.pending_notices
                .push(TerminalNotice::Error(msg.clone()));
            self.last_error = Some(msg);
            self.bump_revision();
        }
    }

    /// Write encoded mouse-reporting bytes to the session without disturbing
    /// an existing local selection (e.g. Shift+drag selection during mode 1003).
    pub fn write_mouse_input(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || !self.alive {
            return;
        }
        if let Err(err) = self.session.write(bytes) {
            let msg = err.to_string();
            self.pending_notices
                .push(TerminalNotice::Error(msg.clone()));
            self.last_error = Some(msg);
            self.bump_revision();
        }
    }

    #[cfg(test)]
    pub(crate) fn feed_bytes(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        self.process_term_events();
        self.bump_revision();
    }

    /// Resize both the emulator grid and the underlying PTY if dimensions changed.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let next = GridSize::new(cols, rows);
        if next == self.size {
            return;
        }
        self.size = next;
        self.term.resize(next);
        if self.alive
            && let Err(err) = self.session.resize(next.to_pty_size())
        {
            log::warn!("PTY resize failed: {err}");
        }
        self.bump_revision();
    }

    /// Scroll the viewport by `delta` lines (positive scrolls up into history,
    /// negative scrolls down toward live output).
    pub fn scroll_lines(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        let mouse = self.mouse_reporting();
        if mouse.alternate_scroll_active() {
            if !self.alive {
                return;
            }
            // In alt-screen (less, vim, htop) with mouse reporting off, translate
            // wheel scroll into Up/Down cursor keys.
            let seq: &[u8] = if delta > 0 {
                if mouse.app_cursor {
                    b"\x1bOA"
                } else {
                    b"\x1b[A"
                }
            } else if mouse.app_cursor {
                b"\x1bOB"
            } else {
                b"\x1b[B"
            };
            for _ in 0..delta.unsigned_abs().min(10) {
                let _ = self.session.write(seq);
            }
            return;
        }
        let before = self.display_offset();
        self.term.scroll_display(Scroll::Delta(delta));
        if self.display_offset() != before {
            self.bump_revision();
        }
    }

    /// Scroll by whole pages in scrollback history (`pages > 0` scrolls up, `pages < 0` down).
    /// No-op while in the alternate screen buffer so full-screen apps keep their keys.
    pub fn scroll_page(&mut self, pages: i32) {
        if pages == 0 || self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let before = self.display_offset();
        let scroll = if pages > 0 {
            Scroll::PageUp
        } else {
            Scroll::PageDown
        };
        for _ in 0..pages.unsigned_abs() {
            self.term.scroll_display(scroll);
        }
        if self.display_offset() != before {
            self.bump_revision();
        }
    }

    /// Jump to the top of scrollback history (ignored in alternate screen).
    pub fn scroll_to_top(&mut self) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let before = self.display_offset();
        self.term.scroll_display(Scroll::Top);
        if self.display_offset() != before {
            self.bump_revision();
        }
    }

    /// Jump back to the bottom live terminal output.
    pub fn scroll_to_bottom(&mut self) {
        let before = self.display_offset();
        self.term.scroll_display(Scroll::Bottom);
        if self.display_offset() != before {
            self.bump_revision();
        }
    }

    /// Begin a new mouse selection at viewport cell `(col, row)`.
    pub fn start_selection(&mut self, col: usize, row: usize, side: Side, kind: SelectionType) {
        let point = self.viewport_cell_to_point(col, row);
        self.term.selection = Some(Selection::new(kind, point, side));
        self.bump_revision();
    }

    /// Extend the active mouse selection to viewport cell `(col, row)`.
    pub fn update_selection(&mut self, col: usize, row: usize, side: Side) {
        let point = self.viewport_cell_to_point(col, row);
        if let Some(sel) = &mut self.term.selection {
            sel.update(point, side);
            self.bump_revision();
        }
    }

    pub fn clear_selection(&mut self) {
        if self.term.selection.take().is_some() {
            self.bump_revision();
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    pub fn close(&mut self) {
        self.alive = false;
        self.session.close();
    }

    fn viewport_cell_to_point(&self, col: usize, row: usize) -> Point {
        let col = col.min(self.size.cols.saturating_sub(1));
        let row = row.min(self.size.rows.saturating_sub(1));
        viewport_to_point(self.display_offset(), Point::new(row, Column(col)))
    }
}

/// Return the cursor's viewport `(col, row)` position when visible in the current viewport.
pub fn cursor_viewport_point(term: &Term<TermEventProxy>) -> Option<(usize, usize)> {
    let content = term.renderable_content();
    let display_offset = content.display_offset;
    let line = content.cursor.point.line.0 + display_offset as i32;
    if line < 0 {
        return None;
    }
    let row = line as usize;
    if row >= term.screen_lines() {
        return None;
    }
    Some((content.cursor.point.column.0, row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{LocalPtySession, ShellProfile};
    use alacritty_terminal::index::Line;
    use std::time::{Duration, Instant};

    #[test]
    fn conpty_dsr_autoreply_and_ansi_cjk_parsing() {
        #[cfg(windows)]
        let shell = ShellProfile {
            id: "test-cmd".into(),
            name: "Test CMD".into(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "echo TERMC_OK_123".into()],
            cwd: None,
        };
        #[cfg(not(windows))]
        let shell = ShellProfile {
            id: "test-sh".into(),
            name: "Test sh".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo TERMC_OK_123".into()],
            cwd: None,
        };

        let size = GridSize::new(80, 24);
        let session = LocalPtySession::spawn(&shell, size.to_pty_size(), Arc::new(|| {}))
            .expect("spawn test shell");
        let mut state = TerminalState::new("Test", size, Box::new(session));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = false;
        while Instant::now() < deadline {
            state.poll_session();
            let grid = state.term.grid();
            for r in 0..size.rows {
                let row = &grid[Line(r as i32)];
                let text: String = (0..size.cols).map(|c| row[Column(c)].c).collect();
                if text.contains("TERMC_OK_123") {
                    found = true;
                    break;
                }
            }
            if found && !state.is_alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        assert!(
            found,
            "TerminalState should auto-reply ConPTY DSR and parse output"
        );
        assert!(!state.is_alive(), "short-lived shell should report exited");

        // Also feed ANSI truecolor + CJK wide characters directly to verify grid flags.
        state.parser.advance(
            &mut state.term,
            "\r\n\x1b[38;2;97;175;239m中文ABC\x1b[0m".as_bytes(),
        );
        let grid = state.term.grid();
        let mut saw_wide_cjk = false;
        for r in 0..size.rows {
            let row = &grid[Line(r as i32)];
            for c in 0..size.cols {
                if row[Column(c)].c == '中' {
                    assert!(
                        row[Column(c)]
                            .flags
                            .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR),
                        "CJK char must carry WIDE_CHAR flag"
                    );
                    saw_wide_cjk = true;
                }
            }
        }
        assert!(saw_wide_cjk, "expected wide CJK character in terminal grid");
    }

    #[test]
    fn poll_session_marks_pending_output_when_exceeding_frame_budget() {
        use std::collections::VecDeque;

        struct BurstSession {
            events: Mutex<VecDeque<SessionEvent>>,
        }

        impl SessionBackend for BurstSession {
            fn write(&self, _data: &[u8]) -> std::io::Result<()> {
                Ok(())
            }
            fn resize(&self, _size: PtySize) -> std::io::Result<()> {
                Ok(())
            }
            fn try_recv(&self) -> Option<SessionEvent> {
                self.events.lock().pop_front()
            }
            fn is_alive(&self) -> bool {
                true
            }
            fn close(&self) {}
        }

        // Queue ~384 KB across 48 x 8 KB chunks, ending with a sentinel line.
        let mut queue = VecDeque::new();
        for _ in 0..48 {
            queue.push_back(SessionEvent::Output(vec![b'x'; 8 * 1024]));
        }
        queue.push_back(SessionEvent::Output(b"\r\nBURST_END_SENTINEL\r\n".to_vec()));

        let session = BurstSession {
            events: Mutex::new(queue),
        };
        let size = GridSize::new(80, 24);
        let mut state = TerminalState::new("Burst", size, Box::new(session));

        // First poll hits the 256 KB per-frame cap and signals `has_pending_output()`.
        assert!(state.poll_session());
        assert!(
            state.has_pending_output(),
            "burst exceeding per-frame budget must signal pending output for follow-up wake"
        );

        // Second poll drains the remainder and clears `has_pending_output()`.
        assert!(state.poll_session());
        assert!(!state.has_pending_output());

        let grid = state.term.grid();
        let mut saw_sentinel = false;
        for r in 0..size.rows {
            let row = &grid[Line(r as i32)];
            let text: String = (0..size.cols).map(|c| row[Column(c)].c).collect();
            if text.contains("BURST_END_SENTINEL") {
                saw_sentinel = true;
                break;
            }
        }
        assert!(
            saw_sentinel,
            "tail of burst must be parsed after follow-up poll"
        );
    }

    struct RecordingSession {
        written: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl RecordingSession {
        fn new() -> (Self, Arc<Mutex<Vec<Vec<u8>>>>) {
            let written = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    written: Arc::clone(&written),
                },
                written,
            )
        }
    }

    impl SessionBackend for RecordingSession {
        fn write(&self, data: &[u8]) -> std::io::Result<()> {
            self.written.lock().push(data.to_vec());
            Ok(())
        }
        fn resize(&self, _size: PtySize) -> std::io::Result<()> {
            Ok(())
        }
        fn try_recv(&self) -> Option<SessionEvent> {
            None
        }
        fn is_alive(&self) -> bool {
            true
        }
        fn close(&self) {}
    }

    #[test]
    fn mouse_reporting_state_tracks_decset_decrst_modes() {
        let (session, _written) = RecordingSession::new();
        let mut state = TerminalState::new("Modes", GridSize::new(80, 24), Box::new(session));

        // Defaults: mouse reporting off, alternate scroll enabled by alacritty default.
        let initial = state.mouse_reporting();
        assert!(!initial.is_active());
        assert_eq!(initial.tracking, MouseTrackingMode::None);
        assert_eq!(initial.encoding, MouseEncoding::Legacy);
        assert!(!initial.alt_screen);
        assert!(initial.alternate_scroll);
        assert!(!initial.app_cursor);
        assert!(!initial.alternate_scroll_active());

        // Mode 1000 (click) + 1006 (SGR).
        state.feed_bytes(b"\x1b[?1000h\x1b[?1006h");
        let s = state.mouse_reporting();
        assert!(s.is_active());
        assert_eq!(s.tracking, MouseTrackingMode::Click);
        assert_eq!(s.encoding, MouseEncoding::Sgr);
        assert!(!s.tracks_drag());
        assert!(!s.tracks_motion());

        // Mode 1002 (drag) replaces 1000; 1005 (UTF-8) replaces 1006.
        state.feed_bytes(b"\x1b[?1002h\x1b[?1005h");
        let s = state.mouse_reporting();
        assert_eq!(s.tracking, MouseTrackingMode::Drag);
        assert_eq!(s.encoding, MouseEncoding::Utf8);
        assert!(s.tracks_drag());
        assert!(!s.tracks_motion());

        // Mode 1003 (motion) replaces 1002; 1005 disabled -> Legacy.
        state.feed_bytes(b"\x1b[?1003h\x1b[?1005l");
        let s = state.mouse_reporting();
        assert_eq!(s.tracking, MouseTrackingMode::Motion);
        assert_eq!(s.encoding, MouseEncoding::Legacy);
        assert!(s.tracks_drag());
        assert!(s.tracks_motion());

        // Disabling 1003 turns mouse reporting off; alt-screen + app cursor toggles.
        state.feed_bytes(b"\x1b[?1003l\x1b[?1049h\x1b[?1h");
        let s = state.mouse_reporting();
        assert!(!s.is_active());
        assert!(s.alt_screen);
        assert!(s.alternate_scroll);
        assert!(s.app_cursor);
        assert!(s.alternate_scroll_active());

        // Disabling alternate scroll (1007l) turns off alt-screen wheel fallback.
        state.feed_bytes(b"\x1b[?1007l");
        let s = state.mouse_reporting();
        assert!(!s.alternate_scroll);
        assert!(!s.alternate_scroll_active());

        // Re-enabling 1007h and 1000h suppresses alternate_scroll_active because mouse mode wins.
        state.feed_bytes(b"\x1b[?1007h\x1b[?1000h");
        assert!(!state.mouse_reporting().alternate_scroll_active());
    }

    #[test]
    fn scroll_lines_alternate_scroll_uses_app_cursor_and_respects_alive() {
        let (session, written) = RecordingSession::new();
        let mut state = TerminalState::new("AltScroll", GridSize::new(80, 24), Box::new(session));

        // Enter alt-screen (normal cursor mode).
        state.feed_bytes(b"\x1b[?1049h");
        state.scroll_lines(2);
        state.scroll_lines(-1);
        assert_eq!(
            *written.lock(),
            vec![b"\x1b[A".to_vec(), b"\x1b[A".to_vec(), b"\x1b[B".to_vec()]
        );

        // Enable APP_CURSOR (DECCKM 1h).
        written.lock().clear();
        state.feed_bytes(b"\x1b[?1h");
        state.scroll_lines(1);
        state.scroll_lines(-2);
        assert_eq!(
            *written.lock(),
            vec![b"\x1bOA".to_vec(), b"\x1bOB".to_vec(), b"\x1bOB".to_vec()]
        );

        // Closing the session prevents further writes.
        written.lock().clear();
        state.close();
        state.scroll_lines(3);
        assert!(written.lock().is_empty());
    }

    #[test]
    fn with_scrollback_applies_and_clamps_history_capacity() {
        let (s_small, _) = RecordingSession::new();
        let mut small =
            TerminalState::with_scrollback("Small", GridSize::new(80, 10), Box::new(s_small), 10);
        assert_eq!(
            small.scrollback_lines(),
            crate::settings::MIN_SCROLLBACK_LINES
        );

        let (s_2k, _) = RecordingSession::new();
        let mut term_2k =
            TerminalState::with_scrollback("2k", GridSize::new(80, 10), Box::new(s_2k), 2_000);
        assert_eq!(term_2k.scrollback_lines(), 2_000);

        let (s_5k, _) = RecordingSession::new();
        let mut term_5k =
            TerminalState::with_scrollback("5k", GridSize::new(80, 10), Box::new(s_5k), 5_000);
        assert_eq!(term_5k.scrollback_lines(), 5_000);

        let (s_huge, _) = RecordingSession::new();
        let huge = TerminalState::with_scrollback(
            "Huge",
            GridSize::new(80, 10),
            Box::new(s_huge),
            999_999,
        );
        assert_eq!(
            huge.scrollback_lines(),
            crate::settings::MAX_SCROLLBACK_LINES
        );

        let mut payload = Vec::new();
        for i in 0..2_500 {
            payload.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        small.feed_bytes(&payload);
        term_2k.feed_bytes(&payload);
        term_5k.feed_bytes(&payload);

        assert_eq!(
            small.term.grid().history_size(),
            crate::settings::MIN_SCROLLBACK_LINES
        );
        assert_eq!(term_2k.term.grid().history_size(), 2_000);
        assert!(term_5k.term.grid().history_size() > 2_000);
    }
}
