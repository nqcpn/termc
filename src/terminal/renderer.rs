//! CPU cell-grid terminal renderer built on `cpui::Frame::cell_ascii_run` & `cell_char_in`.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor};
use cpui::{CellSpan, Color, Font, Frame, Metrics, Rect};

use super::palette::{TerminalPalette, dim_color};
use super::state::TerminalState;

/// Inner padding around the terminal grid inside the custom area (logical pixels).
pub const TERMINAL_PADDING_X: f32 = 10.0;
pub const TERMINAL_PADDING_Y: f32 = 8.0;

/// Pixel-aligned monospaced cell geometry derived from `cpui::Metrics`.
#[derive(Debug, Clone, Copy)]
pub struct CellMetrics {
    pub cell_w: f32,
    pub cell_h: f32,
    pub ascent: f32,
    pub descent: f32,
}

impl CellMetrics {
    /// Compute pixel-grid-aligned cell dimensions at display `scale`.
    pub fn from_metrics(metrics: Metrics, scale: f32) -> Self {
        let aligned = metrics.on_pixel_grid(scale);
        let raw_h = (aligned.ascent + aligned.descent).ceil() + 3.0;
        // Snap row height to whole physical pixels so horizontal box-drawing lines never seam.
        let cell_h = ((raw_h * scale).round().max(1.0)) / scale;
        Self {
            cell_w: aligned.cell.max(1.0),
            cell_h,
            ascent: aligned.ascent,
            descent: aligned.descent,
        }
    }

    /// Calculate how many `(cols, rows)` fit inside a terminal viewport of `(width, height)`.
    pub fn grid_dimensions(&self, width: f32, height: f32) -> (usize, usize) {
        let inner_w = (width - TERMINAL_PADDING_X * 2.0).max(self.cell_w * 2.0);
        let inner_h = (height - TERMINAL_PADDING_Y * 2.0).max(self.cell_h);
        let cols = (inner_w / self.cell_w).floor().max(2.0) as usize;
        let rows = (inner_h / self.cell_h).floor().max(1.0) as usize;
        (cols, rows)
    }

    /// Map a local pointer coordinate `(x, y)` inside the terminal area to `(col, row, is_right_half)`.
    pub fn hit_test(&self, x: f32, y: f32, cols: usize, rows: usize) -> (usize, usize, bool) {
        let rel_x = (x - TERMINAL_PADDING_X).max(0.0);
        let rel_y = (y - TERMINAL_PADDING_Y).max(0.0);
        let col_f = rel_x / self.cell_w;
        let col = (col_f.floor() as usize).min(cols.saturating_sub(1));
        let row = ((rel_y / self.cell_h).floor() as usize).min(rows.saturating_sub(1));
        let right_half = col_f.fract() >= 0.5;
        (col, row, right_half)
    }

    /// Compute the local rectangle of cell `(col, row)` inside the terminal area (for IME caret).
    pub fn cell_rect_local(&self, col: usize, row: usize) -> Rect {
        Rect::new(
            TERMINAL_PADDING_X + col as f32 * self.cell_w,
            TERMINAL_PADDING_Y + row as f32 * self.cell_h,
            self.cell_w,
            self.cell_h,
        )
    }
}

/// Render the active terminal grid, selection, cursor, and IME preedit directly into `frame`.
pub fn render_terminal(
    frame: &mut Frame<'_>,
    rect: Rect,
    state: &TerminalState,
    palette: &TerminalPalette,
    font_size: f32,
    cursor_visible: bool,
) {
    // 1. Opaque terminal background fill.
    frame.rect(rect, palette.background);

    let base_font = Font::mono(font_size);
    let scale = frame.scale();
    let cm = CellMetrics::from_metrics(frame.metrics(base_font), scale);

    let origin_x = rect.x + TERMINAL_PADDING_X;
    let origin_y = rect.y + TERMINAL_PADDING_Y;
    let vertical_pad = ((cm.cell_h - (cm.ascent + cm.descent)) * 0.5).max(0.0);

    let content = state.term.renderable_content();
    let display_offset = content.display_offset as i32;
    let cols = state.term.columns();
    let rows = state.term.screen_lines();
    let colors = content.colors;
    let selection = content.selection;
    let cursor = content.cursor;
    let is_focused = state.term.is_focused;

    let clip = rect;

    // 2. Render row by row directly from the grid so we can batch background spans
    //    and contiguous ASCII text runs cleanly.
    let grid = state.term.grid();
    let mut ascii_buf = String::with_capacity(cols);

    for row in 0..rows {
        let line = Line(row as i32 - display_offset);
        let y = origin_y + row as f32 * cm.cell_h;
        let baseline = y + vertical_pad + cm.ascent;
        let grid_row = &grid[line];

        // --- Pass A: Batched cell backgrounds + selection highlights ---
        let mut bg_run_start = 0usize;
        let mut bg_run_color: Option<Color> = None;

        for col in 0..cols {
            let cell = &grid_row[Column(col)];
            let point = Point::new(line, Column(col));
            let is_selected =
                selection.is_some_and(|sel| is_cell_selected(sel, point, cell.flags, cols));
            let is_cursor_block = cursor_visible
                && is_cell_cursor_block(is_focused, cursor.shape, cursor.point, point, cell.flags);

            let (_, resolved_bg) = resolve_cell_colors(cell, palette, colors);
            let final_bg = if is_cursor_block {
                Some(palette.cursor)
            } else if is_selected {
                Some(blend_over(palette.selection_bg, resolved_bg))
            } else if resolved_bg != palette.background {
                Some(resolved_bg)
            } else {
                None
            };

            if final_bg != bg_run_color {
                if let Some(bg) = bg_run_color {
                    let bx = origin_x + bg_run_start as f32 * cm.cell_w;
                    let bw = (col - bg_run_start) as f32 * cm.cell_w;
                    frame.rect_clipped(Rect::new(bx, y, bw, cm.cell_h), 0.0, bg, clip);
                }
                bg_run_start = col;
                bg_run_color = final_bg;
            }
        }
        if let Some(bg) = bg_run_color {
            let bx = origin_x + bg_run_start as f32 * cm.cell_w;
            let bw = (cols - bg_run_start) as f32 * cm.cell_w;
            frame.rect_clipped(Rect::new(bx, y, bw, cm.cell_h), 0.0, bg, clip);
        }

        // --- Pass B: Glyphs (fast ASCII runs + cell_char_in for CJK/symbols/icons) ---
        let mut col = 0usize;
        while col < cols {
            let cell = &grid_row[Column(col)];
            let flags = cell.flags;

            // Skip trailing spacer of a 2-cell wide glyph.
            if flags.contains(Flags::WIDE_CHAR_SPACER)
                || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                col += 1;
                continue;
            }

            if flags.contains(Flags::HIDDEN) || (cell.c == ' ' && !has_line_decor(flags)) {
                col += 1;
                continue;
            }

            let point = Point::new(line, Column(col));
            let is_cursor_block = is_focused
                && cursor_visible
                && cursor.shape == CursorShape::Block
                && cursor.point == point;

            let (mut fg, _) = resolve_cell_colors(cell, palette, colors);
            if is_cursor_block {
                fg = palette.cursor_text;
            }

            let font = styled_mono_font(font_size, flags);

            // Fast path: batch consecutive single-cell printable ASCII characters
            // sharing identical style & foreground color.
            if cell.c.is_ascii()
                && !cell.c.is_ascii_control()
                && !flags.contains(Flags::WIDE_CHAR)
                && !has_line_decor(flags)
                && !is_cursor_block
            {
                ascii_buf.clear();
                let run_start = col;
                let run_fg = fg;
                let run_style = flags & (Flags::BOLD | Flags::ITALIC | Flags::DIM | Flags::INVERSE);

                while col < cols {
                    let c_cell = &grid_row[Column(col)];
                    let c_flags = c_cell.flags;
                    let c_point = Point::new(line, Column(col));
                    let c_is_cursor = is_focused
                        && cursor_visible
                        && cursor.shape == CursorShape::Block
                        && cursor.point == c_point;

                    if c_is_cursor
                        || !c_cell.c.is_ascii()
                        || c_cell.c.is_ascii_control()
                        || c_flags.contains(Flags::WIDE_CHAR)
                        || c_flags.contains(Flags::WIDE_CHAR_SPACER)
                        || c_flags.contains(Flags::HIDDEN)
                        || has_line_decor(c_flags)
                    {
                        break;
                    }

                    let c_style =
                        c_flags & (Flags::BOLD | Flags::ITALIC | Flags::DIM | Flags::INVERSE);
                    let (c_fg, _) = resolve_cell_colors(c_cell, palette, colors);
                    if c_style != run_style || c_fg != run_fg {
                        break;
                    }

                    ascii_buf.push(c_cell.c);
                    col += 1;
                }

                if !ascii_buf.is_empty() {
                    let x = origin_x + run_start as f32 * cm.cell_w;
                    frame.cell_ascii_run(font, (x, baseline), cm.cell_w, &ascii_buf, run_fg, clip);
                }
                continue;
            }

            // General single-cell or 2-cell wide character (CJK, Nerd Font icons, box drawing, decorated).
            let span_cells = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let spare = if span_cells == 1
                && !cell.c.is_ascii()
                && col + 1 < cols
                && grid_row[Column(col + 1)].c == ' '
            {
                1
            } else {
                0
            };

            let x = origin_x + col as f32 * cm.cell_w;
            if cell.c != ' ' {
                frame.cell_char_in(
                    font,
                    (x, baseline),
                    cm.cell_w,
                    CellSpan::new(span_cells).with_spare(spare),
                    cell.c,
                    fg,
                    clip,
                );
            }

            // Underline & strikeout decorations.
            let decor_w = span_cells as f32 * cm.cell_w;
            if flags.intersects(Flags::ALL_UNDERLINES) {
                let uy = (baseline + 2.0).min(y + cm.cell_h - 1.0);
                frame.rect_clipped(Rect::new(x, uy, decor_w, 1.0), 0.0, fg, clip);
            }
            if flags.contains(Flags::STRIKEOUT) {
                let sy = y + cm.cell_h * 0.5;
                frame.rect_clipped(Rect::new(x, sy, decor_w, 1.0), 0.0, fg, clip);
            }

            col += span_cells;
        }
    }

    // 3. Non-block cursor (Beam / Underline / HollowBlock when unfocused).
    let cursor_row_i32 = cursor.point.line.0 + display_offset;
    if cursor_row_i32 >= 0
        && (cursor_row_i32 as usize) < rows
        && cursor.shape != CursorShape::Hidden
    {
        let cx = origin_x + cursor.point.column.0 as f32 * cm.cell_w;
        let cy = origin_y + cursor_row_i32 as usize as f32 * cm.cell_h;
        let cursor_cell = &grid[cursor.point.line][cursor.point.column];
        let cw = if cursor_cell.flags.contains(Flags::WIDE_CHAR) {
            cm.cell_w * 2.0
        } else {
            cm.cell_w
        };

        if !is_focused {
            // Steady hollow rectangle cursor when window/terminal is unfocused.
            draw_hollow_rect(
                frame,
                Rect::new(cx, cy, cw, cm.cell_h),
                1.0,
                palette.cursor,
                clip,
            );
        } else if cursor_visible {
            match cursor.shape {
                CursorShape::Block => {
                    // Already drawn in background/glyph pass.
                }
                CursorShape::Beam => {
                    frame.rect_clipped(
                        Rect::new(cx, cy, 2.0, cm.cell_h),
                        0.0,
                        palette.cursor,
                        clip,
                    );
                }
                CursorShape::Underline => {
                    frame.rect_clipped(
                        Rect::new(cx, cy + cm.cell_h - 2.0, cw, 2.0),
                        0.0,
                        palette.cursor,
                        clip,
                    );
                }
                CursorShape::HollowBlock => {
                    draw_hollow_rect(
                        frame,
                        Rect::new(cx, cy, cw, cm.cell_h),
                        1.0,
                        palette.cursor,
                        clip,
                    );
                }
                CursorShape::Hidden => {}
            }
        }

        // 4. Inline IME preedit composition overlay right at the cursor.
        let preedit = state.preedit();
        if is_focused && !preedit.is_empty() {
            let preedit_w = estimate_preedit_width(preedit, cm.cell_w);
            let box_rect = Rect::new(cx, cy, preedit_w.max(cm.cell_w), cm.cell_h);
            frame.rect_clipped(box_rect, 0.0, Color::hex(0x283142), clip);
            frame.rect_clipped(
                Rect::new(box_rect.x, box_rect.y + box_rect.h - 2.0, box_rect.w, 2.0),
                0.0,
                palette.cursor,
                clip,
            );
            let baseline = cy + vertical_pad + cm.ascent;
            let mut px = cx;
            for ch in preedit.chars() {
                let cells = if ch.is_ascii() { 1 } else { 2 };
                frame.cell_char(
                    base_font,
                    (px, baseline),
                    cm.cell_w,
                    cells,
                    ch,
                    palette.foreground,
                    clip,
                );
                px += cells as f32 * cm.cell_w;
            }
        }
    }
}

#[inline]
fn has_line_decor(flags: Flags) -> bool {
    flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
}

#[inline]
fn styled_mono_font(size: f32, flags: Flags) -> Font {
    let mut font = Font::mono(size);
    if flags.contains(Flags::BOLD) {
        font = font.bold();
    }
    if flags.contains(Flags::ITALIC) {
        font = font.italic();
    }
    font
}

#[inline]
fn resolve_cell_colors(
    cell: &alacritty_terminal::term::cell::Cell,
    palette: &TerminalPalette,
    overrides: &alacritty_terminal::term::color::Colors,
) -> (Color, Color) {
    let mut fg_ansi = cell.fg;
    let bg_ansi = cell.bg;

    // Classic terminal convention: bold on standard ANSI 0..7 promotes to bright 8..15.
    if cell.flags.contains(Flags::BOLD)
        && let AnsiColor::Named(named) = fg_ansi
    {
        fg_ansi = AnsiColor::Named(promote_bold_named(named));
    }

    let mut fg = palette.resolve(fg_ansi, overrides);
    let mut bg = palette.resolve(bg_ansi, overrides);

    if cell.flags.contains(Flags::DIM) {
        fg = dim_color(fg);
    }

    if cell.flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }

    (fg, bg)
}

#[inline]
fn promote_bold_named(named: NamedColor) -> NamedColor {
    match named {
        NamedColor::Black => NamedColor::BrightBlack,
        NamedColor::Red => NamedColor::BrightRed,
        NamedColor::Green => NamedColor::BrightGreen,
        NamedColor::Yellow => NamedColor::BrightYellow,
        NamedColor::Blue => NamedColor::BrightBlue,
        NamedColor::Magenta => NamedColor::BrightMagenta,
        NamedColor::Cyan => NamedColor::BrightCyan,
        NamedColor::White => NamedColor::BrightWhite,
        other => other,
    }
}

#[inline]
fn blend_over(top: Color, bottom: Color) -> Color {
    let a = top.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Color {
        r: top.r * a + bottom.r * inv,
        g: top.g * a + bottom.g * inv,
        b: top.b * a + bottom.b * inv,
        a: 1.0,
    }
}

fn draw_hollow_rect(frame: &mut Frame<'_>, rect: Rect, thickness: f32, color: Color, clip: Rect) {
    frame.rect_clipped(
        Rect::new(rect.x, rect.y, rect.w, thickness),
        0.0,
        color,
        clip,
    );
    frame.rect_clipped(
        Rect::new(rect.x, rect.y + rect.h - thickness, rect.w, thickness),
        0.0,
        color,
        clip,
    );
    frame.rect_clipped(
        Rect::new(rect.x, rect.y, thickness, rect.h),
        0.0,
        color,
        clip,
    );
    frame.rect_clipped(
        Rect::new(rect.x + rect.w - thickness, rect.y, thickness, rect.h),
        0.0,
        color,
        clip,
    );
}

fn estimate_preedit_width(preedit: &str, cell_w: f32) -> f32 {
    let cells: usize = preedit
        .chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum();
    cells as f32 * cell_w
}

/// Whether cell at `point` (with `flags`) is covered by a focused block cursor,
/// including the trailing `WIDE_CHAR_SPACER` cell of a 2-cell CJK character.
#[inline]
fn is_cell_cursor_block(
    is_focused: bool,
    cursor_shape: CursorShape,
    cursor_point: Point,
    point: Point,
    flags: Flags,
) -> bool {
    if !is_focused || cursor_shape != CursorShape::Block {
        return false;
    }
    if cursor_point == point {
        return true;
    }
    point.column.0 > 0
        && flags.contains(Flags::WIDE_CHAR_SPACER)
        && cursor_point == Point::new(point.line, Column(point.column.0 - 1))
}

/// Whether cell at `point` (with `flags`) belongs to `selection`, ensuring both
/// halves of a 2-cell wide character highlight together at selection boundaries.
#[inline]
fn is_cell_selected(selection: SelectionRange, point: Point, flags: Flags, cols: usize) -> bool {
    if selection.contains(point) {
        return true;
    }
    if flags.contains(Flags::WIDE_CHAR) && point.column.0 + 1 < cols {
        return selection.contains(Point::new(point.line, Column(point.column.0 + 1)));
    }
    if flags.contains(Flags::WIDE_CHAR_SPACER) && point.column.0 > 0 {
        return selection.contains(Point::new(point.line, Column(point.column.0 - 1)));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_cursor_covers_both_cells_of_wide_cjk_char() {
        let cursor_pt = Point::new(Line(0), Column(4));
        let spacer_pt = Point::new(Line(0), Column(5));
        let next_pt = Point::new(Line(0), Column(6));

        assert!(is_cell_cursor_block(
            true,
            CursorShape::Block,
            cursor_pt,
            cursor_pt,
            Flags::WIDE_CHAR,
        ));
        assert!(is_cell_cursor_block(
            true,
            CursorShape::Block,
            cursor_pt,
            spacer_pt,
            Flags::WIDE_CHAR_SPACER,
        ));
        assert!(!is_cell_cursor_block(
            true,
            CursorShape::Block,
            cursor_pt,
            next_pt,
            Flags::empty(),
        ));
        // Unfocused or non-block cursor never highlights the cell background.
        assert!(!is_cell_cursor_block(
            false,
            CursorShape::Block,
            cursor_pt,
            spacer_pt,
            Flags::WIDE_CHAR_SPACER,
        ));
        assert!(!is_cell_cursor_block(
            true,
            CursorShape::Beam,
            cursor_pt,
            cursor_pt,
            Flags::WIDE_CHAR,
        ));
    }

    #[test]
    fn selection_covers_both_halves_of_wide_cjk_char_at_boundaries() {
        // Selection ends on the left cell (col 2) of a wide char spanning cols 2..=3.
        let sel = SelectionRange::new(
            Point::new(Line(0), Column(0)),
            Point::new(Line(0), Column(2)),
            false,
        );
        assert!(is_cell_selected(
            sel,
            Point::new(Line(0), Column(2)),
            Flags::WIDE_CHAR,
            80
        ));
        assert!(is_cell_selected(
            sel,
            Point::new(Line(0), Column(3)),
            Flags::WIDE_CHAR_SPACER,
            80
        ));

        // Selection starts on the right spacer cell (col 3) of a wide char spanning cols 2..=3.
        let sel2 = SelectionRange::new(
            Point::new(Line(0), Column(3)),
            Point::new(Line(0), Column(6)),
            false,
        );
        assert!(is_cell_selected(
            sel2,
            Point::new(Line(0), Column(2)),
            Flags::WIDE_CHAR,
            80
        ));
        assert!(is_cell_selected(
            sel2,
            Point::new(Line(0), Column(3)),
            Flags::WIDE_CHAR_SPACER,
            80
        ));
    }
}
