//! CPU cell-grid terminal renderer built on `cpui::Frame::cell_ascii_run` & `cell_char_in`.

use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::RenderableCursor;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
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

    /// Map a local pointer coordinate `(x, y)` inside the terminal area to 1-based
    /// `(col, row)` coordinates clamped to `1..=cols` and `1..=rows` for VT mouse reporting.
    pub fn hit_test_1based(&self, x: f32, y: f32, cols: usize, rows: usize) -> (usize, usize) {
        let (col, row, _) = self.hit_test(x, y, cols, rows);
        (col + 1, row + 1)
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

    /// Vertical padding above and below the glyph line box inside a cell row.
    #[inline]
    fn vertical_pad(&self) -> f32 {
        ((self.cell_h - (self.ascent + self.descent)) * 0.5).max(0.0)
    }
}

/// Shared per-frame layout, palette, and cursor state passed to row and cursor render helpers.
struct RenderContext<'a> {
    cm: CellMetrics,
    origin_x: f32,
    origin_y: f32,
    vertical_pad: f32,
    clip: Rect,
    cols: usize,
    rows: usize,
    display_offset: i32,
    palette: &'a TerminalPalette,
    colors: &'a Colors,
    selection: Option<SelectionRange>,
    cursor: RenderableCursor,
    is_focused: bool,
    cursor_visible: bool,
    font_size: f32,
    base_font: Font,
}

impl RenderContext<'_> {
    #[inline]
    fn cell_x(&self, col: usize) -> f32 {
        self.origin_x + col as f32 * self.cm.cell_w
    }

    #[inline]
    fn row_y(&self, row: usize) -> f32 {
        self.origin_y + row as f32 * self.cm.cell_h
    }

    #[inline]
    fn baseline_for_y(&self, y: f32) -> f32 {
        y + self.vertical_pad + self.cm.ascent
    }

    #[inline]
    fn is_block_cursor_cell(&self, point: Point, flags: Flags) -> bool {
        self.cursor_visible
            && is_cell_cursor_block(
                self.is_focused,
                self.cursor.shape,
                self.cursor.point,
                point,
                flags,
            )
    }

    #[inline]
    fn is_block_cursor_origin(&self, point: Point) -> bool {
        self.is_focused
            && self.cursor_visible
            && self.cursor.shape == CursorShape::Block
            && self.cursor.point == point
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

    let content = state.term.renderable_content();
    let ctx = RenderContext {
        cm,
        origin_x: rect.x + TERMINAL_PADDING_X,
        origin_y: rect.y + TERMINAL_PADDING_Y,
        vertical_pad: cm.vertical_pad(),
        clip: rect,
        cols: state.term.columns(),
        rows: state.term.screen_lines(),
        display_offset: content.display_offset as i32,
        palette,
        colors: content.colors,
        selection: content.selection,
        cursor: content.cursor,
        is_focused: state.term.is_focused,
        cursor_visible,
        font_size,
        base_font,
    };

    // 2. Render row by row directly from the grid so we can batch background spans
    //    and contiguous ASCII text runs cleanly.
    let grid = state.term.grid();
    let mut ascii_buf = String::with_capacity(ctx.cols);

    for row in 0..ctx.rows {
        let line = Line(row as i32 - ctx.display_offset);
        let y = ctx.row_y(row);
        let grid_row = &grid[line];

        render_row_backgrounds(frame, &ctx, grid_row, line, y);
        render_row_glyphs(frame, &ctx, grid_row, line, y, &mut ascii_buf);
    }

    // 3. Non-block cursor (Beam / Underline / HollowBlock) and inline IME preedit overlay.
    render_cursor_and_preedit(frame, &ctx, grid, state.preedit());
}

/// Pass A: Render batched cell backgrounds, selection highlights, and focused block cursor fill.
fn render_row_backgrounds(
    frame: &mut Frame<'_>,
    ctx: &RenderContext<'_>,
    grid_row: &Row<Cell>,
    line: Line,
    y: f32,
) {
    let mut bg_run_start = 0usize;
    let mut bg_run_color: Option<Color> = None;

    for col in 0..ctx.cols {
        let cell = &grid_row[Column(col)];
        let point = Point::new(line, Column(col));
        let is_selected = ctx
            .selection
            .is_some_and(|sel| is_cell_selected(sel, point, cell.flags, ctx.cols));
        let is_cursor_block = ctx.is_block_cursor_cell(point, cell.flags);

        let (_, resolved_bg) = resolve_cell_colors(cell, ctx.palette, ctx.colors);
        let final_bg = if is_cursor_block {
            Some(ctx.palette.cursor)
        } else if is_selected {
            Some(blend_over(ctx.palette.selection_bg, resolved_bg))
        } else if resolved_bg != ctx.palette.background {
            Some(resolved_bg)
        } else {
            None
        };

        if final_bg != bg_run_color {
            if let Some(bg) = bg_run_color {
                let bx = ctx.cell_x(bg_run_start);
                let bw = (col - bg_run_start) as f32 * ctx.cm.cell_w;
                frame.rect_clipped(Rect::new(bx, y, bw, ctx.cm.cell_h), 0.0, bg, ctx.clip);
            }
            bg_run_start = col;
            bg_run_color = final_bg;
        }
    }

    if let Some(bg) = bg_run_color {
        let bx = ctx.cell_x(bg_run_start);
        let bw = (ctx.cols - bg_run_start) as f32 * ctx.cm.cell_w;
        frame.rect_clipped(Rect::new(bx, y, bw, ctx.cm.cell_h), 0.0, bg, ctx.clip);
    }
}

/// Pass B: Render glyphs for one row using batched ASCII runs and per-cell rendering for wide/decorated cells.
fn render_row_glyphs(
    frame: &mut Frame<'_>,
    ctx: &RenderContext<'_>,
    grid_row: &Row<Cell>,
    line: Line,
    y: f32,
    ascii_buf: &mut String,
) {
    let baseline = ctx.baseline_for_y(y);
    let mut col = 0usize;

    while col < ctx.cols {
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
        let is_cursor_block = ctx.is_block_cursor_origin(point);

        let (mut fg, _) = resolve_cell_colors(cell, ctx.palette, ctx.colors);
        if is_cursor_block {
            fg = ctx.palette.cursor_text;
        }

        let font = styled_mono_font(ctx.font_size, flags);

        // Fast path: batch consecutive single-cell printable ASCII characters
        // sharing identical style & foreground color.
        if cell.c.is_ascii()
            && !cell.c.is_ascii_control()
            && !flags.contains(Flags::WIDE_CHAR)
            && !has_line_decor(flags)
            && !is_cursor_block
        {
            let run_start = col;
            col = collect_ascii_run(ctx, grid_row, line, col, flags, fg, ascii_buf);
            if !ascii_buf.is_empty() {
                let x = ctx.cell_x(run_start);
                frame.cell_ascii_run(font, (x, baseline), ctx.cm.cell_w, ascii_buf, fg, ctx.clip);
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
            && col + 1 < ctx.cols
            && grid_row[Column(col + 1)].c == ' '
        {
            1
        } else {
            0
        };

        let x = ctx.cell_x(col);
        if cell.c != ' ' {
            frame.cell_char_in(
                font,
                (x, baseline),
                ctx.cm.cell_w,
                CellSpan::new(span_cells).with_spare(spare),
                cell.c,
                fg,
                ctx.clip,
            );
        }

        if has_line_decor(flags) {
            let cell_rect = Rect::new(x, y, span_cells as f32 * ctx.cm.cell_w, ctx.cm.cell_h);
            render_cell_decorations(frame, ctx, cell_rect, baseline, flags, fg);
        }
        col += span_cells;
    }
}

/// Collect a contiguous run of single-cell printable ASCII glyphs sharing `start_flags` style and `run_fg`.
fn collect_ascii_run(
    ctx: &RenderContext<'_>,
    grid_row: &Row<Cell>,
    line: Line,
    mut col: usize,
    start_flags: Flags,
    run_fg: Color,
    ascii_buf: &mut String,
) -> usize {
    const STYLE_MASK: Flags = Flags::BOLD
        .union(Flags::ITALIC)
        .union(Flags::DIM)
        .union(Flags::INVERSE);

    ascii_buf.clear();
    let run_style = start_flags & STYLE_MASK;

    while col < ctx.cols {
        let cell = &grid_row[Column(col)];
        let flags = cell.flags;
        let point = Point::new(line, Column(col));

        if ctx.is_block_cursor_origin(point)
            || !cell.c.is_ascii()
            || cell.c.is_ascii_control()
            || flags.contains(Flags::WIDE_CHAR)
            || flags.contains(Flags::WIDE_CHAR_SPACER)
            || flags.contains(Flags::HIDDEN)
            || has_line_decor(flags)
        {
            break;
        }

        let style = flags & STYLE_MASK;
        let (fg, _) = resolve_cell_colors(cell, ctx.palette, ctx.colors);
        if style != run_style || fg != run_fg {
            break;
        }

        ascii_buf.push(cell.c);
        col += 1;
    }

    col
}

/// Render underline and strikeout line decorations for a single glyph span.
fn render_cell_decorations(
    frame: &mut Frame<'_>,
    ctx: &RenderContext<'_>,
    cell_rect: Rect,
    baseline: f32,
    flags: Flags,
    fg: Color,
) {
    if flags.intersects(Flags::ALL_UNDERLINES) {
        let uy = (baseline + 2.0).min(cell_rect.y + cell_rect.h - 1.0);
        frame.rect_clipped(
            Rect::new(cell_rect.x, uy, cell_rect.w, 1.0),
            0.0,
            fg,
            ctx.clip,
        );
    }
    if flags.contains(Flags::STRIKEOUT) {
        let sy = cell_rect.y + cell_rect.h * 0.5;
        frame.rect_clipped(
            Rect::new(cell_rect.x, sy, cell_rect.w, 1.0),
            0.0,
            fg,
            ctx.clip,
        );
    }
}

/// Pass C: Render non-block cursor shapes and any active inline IME preedit overlay.
fn render_cursor_and_preedit(
    frame: &mut Frame<'_>,
    ctx: &RenderContext<'_>,
    grid: &Grid<Cell>,
    preedit: &str,
) {
    let cursor_row_i32 = ctx.cursor.point.line.0 + ctx.display_offset;
    if cursor_row_i32 < 0
        || (cursor_row_i32 as usize) >= ctx.rows
        || ctx.cursor.shape == CursorShape::Hidden
    {
        return;
    }

    let cx = ctx.cell_x(ctx.cursor.point.column.0);
    let cy = ctx.row_y(cursor_row_i32 as usize);
    let cursor_cell = &grid[ctx.cursor.point.line][ctx.cursor.point.column];
    let cw = if cursor_cell.flags.contains(Flags::WIDE_CHAR) {
        ctx.cm.cell_w * 2.0
    } else {
        ctx.cm.cell_w
    };

    if !ctx.is_focused {
        // Steady hollow rectangle cursor when window/terminal is unfocused.
        draw_hollow_rect(
            frame,
            Rect::new(cx, cy, cw, ctx.cm.cell_h),
            1.0,
            ctx.palette.cursor,
            ctx.clip,
        );
    } else if ctx.cursor_visible {
        match ctx.cursor.shape {
            CursorShape::Block => {
                // Already drawn in background/glyph pass.
            }
            CursorShape::Beam => {
                frame.rect_clipped(
                    Rect::new(cx, cy, 2.0, ctx.cm.cell_h),
                    0.0,
                    ctx.palette.cursor,
                    ctx.clip,
                );
            }
            CursorShape::Underline => {
                frame.rect_clipped(
                    Rect::new(cx, cy + ctx.cm.cell_h - 2.0, cw, 2.0),
                    0.0,
                    ctx.palette.cursor,
                    ctx.clip,
                );
            }
            CursorShape::HollowBlock => {
                draw_hollow_rect(
                    frame,
                    Rect::new(cx, cy, cw, ctx.cm.cell_h),
                    1.0,
                    ctx.palette.cursor,
                    ctx.clip,
                );
            }
            CursorShape::Hidden => {}
        }
    }

    if ctx.is_focused && !preedit.is_empty() {
        render_ime_preedit(frame, ctx, cx, cy, preedit);
    }
}

/// Render the inline IME composition preedit overlay anchored at cursor position `(cx, cy)`.
fn render_ime_preedit(
    frame: &mut Frame<'_>,
    ctx: &RenderContext<'_>,
    cx: f32,
    cy: f32,
    preedit: &str,
) {
    let preedit_w = estimate_preedit_width(preedit, ctx.cm.cell_w);
    let box_rect = Rect::new(cx, cy, preedit_w.max(ctx.cm.cell_w), ctx.cm.cell_h);
    frame.rect_clipped(box_rect, 0.0, Color::hex(0x283142), ctx.clip);
    frame.rect_clipped(
        Rect::new(box_rect.x, box_rect.y + box_rect.h - 2.0, box_rect.w, 2.0),
        0.0,
        ctx.palette.cursor,
        ctx.clip,
    );
    let baseline = ctx.baseline_for_y(cy);
    let mut px = cx;
    for ch in preedit.chars() {
        let cells = if ch.is_ascii() { 1 } else { 2 };
        frame.cell_char(
            ctx.base_font,
            (px, baseline),
            ctx.cm.cell_w,
            cells,
            ch,
            ctx.palette.foreground,
            ctx.clip,
        );
        px += cells as f32 * ctx.cm.cell_w;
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
    cell: &Cell,
    palette: &TerminalPalette,
    overrides: &Colors,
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
    fn cell_metrics_grid_dimensions_hit_test_and_rect_align() {
        let cm = CellMetrics {
            cell_w: 10.0,
            cell_h: 20.0,
            ascent: 14.0,
            descent: 3.0,
        };

        // Viewport of 820x500 minus 2*10 horizontal and 2*8 vertical padding -> 80x24 cells.
        assert_eq!(cm.grid_dimensions(820.0, 496.0), (80, 24));
        // Tiny viewports clamp safely to minimum 2x1 grid.
        assert_eq!(cm.grid_dimensions(0.0, 0.0), (2, 1));

        // Every cell's local rect maps back to the same (col, row) on left and right halves.
        let r = cm.cell_rect_local(5, 3);
        assert_eq!(
            r,
            Rect::new(
                TERMINAL_PADDING_X + 50.0,
                TERMINAL_PADDING_Y + 60.0,
                10.0,
                20.0
            )
        );
        assert_eq!(cm.hit_test(r.x + 2.0, r.y + 5.0, 80, 24), (5, 3, false));
        assert_eq!(cm.hit_test(r.x + 7.5, r.y + 5.0, 80, 24), (5, 3, true));

        // Coordinates outside the grid clamp to grid bounds.
        assert_eq!(cm.hit_test(-5.0, -5.0, 80, 24), (0, 0, false));
        assert_eq!(cm.hit_test(10_000.0, 10_000.0, 80, 24).0, 79);
        assert_eq!(cm.hit_test(10_000.0, 10_000.0, 80, 24).1, 23);

        // 1-based VT mouse coordinates match hit_test + 1 and clamp to 1..=cols / 1..=rows.
        assert_eq!(cm.hit_test_1based(r.x + 2.0, r.y + 5.0, 80, 24), (6, 4));
        assert_eq!(cm.hit_test_1based(-5.0, -5.0, 80, 24), (1, 1));
        assert_eq!(cm.hit_test_1based(10_000.0, 10_000.0, 80, 24), (80, 24));
    }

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
