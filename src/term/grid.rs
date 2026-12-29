use std::io::{self, Write};
use unicode_segmentation::UnicodeSegmentation;

use crate::layout::WidthPolicy;
use crate::term::palette::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellAttrs(u8);

impl CellAttrs {
    pub const NONE: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const REVERSE: Self = Self(1 << 4);
    pub const UNDERCURL: Self = Self(1 << 5);
    /// Present in the cells, never drawn.
    pub const CONCEAL: Self = Self(1 << 6);

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg: Color,
    pub bg: Color,
    pub attrs: CellAttrs,
    pub underline: Color,
}

impl CellStyle {
    pub const fn is_default(self) -> bool {
        matches!(self.fg, Color::Default)
            && matches!(self.bg, Color::Default)
            && self.attrs.is_empty()
            && matches!(self.underline, Color::Default)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Glyph {
    #[default]
    Empty,
    Inline {
        len: u8,
        buf: [u8; 15],
    },
    Continuation,
    Overflow(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub glyph: Glyph,
    pub width: u8,
    pub style: CellStyle,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            glyph: Glyph::Empty,
            width: 1,
            style: CellStyle::default(),
        }
    }
}

impl Cell {
    #[inline]
    pub fn is_blank_default(&self) -> bool {
        matches!(self.glyph, Glyph::Empty) && self.style.is_default()
    }
}

#[derive(Debug, Clone)]
pub struct CellGrid {
    cols: u16,
    rows: u16,
    cells: Vec<Cell>,
    overflow: Vec<String>,
    is_blank: bool,
}

impl CellGrid {
    pub fn new(cols: u16, rows: u16) -> Self {
        let len = cols as usize * rows as usize;
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); len],
            overflow: Vec::new(),
            is_blank: true,
        }
    }

    #[inline]
    pub fn cols(&self) -> u16 {
        self.cols
    }

    #[inline]
    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        let len = cols as usize * rows as usize;
        self.cells.clear();
        self.cells.resize(len, Cell::default());
        self.overflow.clear();
        self.is_blank = true;
    }

    pub fn clear(&mut self) {
        if self.is_blank {
            return;
        }
        self.cells.fill(Cell::default());
        self.overflow.clear();
        self.is_blank = true;
    }

    pub fn copy_from(&mut self, other: &Self) {
        if self.is_blank
            && other.is_blank
            && self.cols == other.cols
            && self.rows == other.rows
            && self.cells.len() == other.cells.len()
        {
            return;
        }
        self.cols = other.cols;
        self.rows = other.rows;
        self.is_blank = other.is_blank;
        if self.cells.len() == other.cells.len() {
            self.cells.copy_from_slice(&other.cells);
        } else {
            self.cells.clear();
            self.cells.extend_from_slice(&other.cells);
        }
        if !self.overflow.is_empty() || !other.overflow.is_empty() {
            self.overflow.clear();
            self.overflow.extend(other.overflow.iter().cloned());
        }
    }

    #[inline]
    fn idx(&self, x: u16, y: u16) -> usize {
        y as usize * self.cols as usize + x as usize
    }

    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        if x < self.cols && y < self.rows {
            Some(&self.cells[self.idx(x, y)])
        } else {
            None
        }
    }

    pub fn glyph_str<'a>(&'a self, glyph: &'a Glyph) -> &'a str {
        match glyph {
            Glyph::Empty | Glyph::Continuation => " ",
            Glyph::Inline { len, buf } => std::str::from_utf8(&buf[..*len as usize]).unwrap_or(" "),
            Glyph::Overflow(idx) => self
                .overflow
                .get(*idx as usize)
                .map(String::as_str)
                .unwrap_or(" "),
        }
    }

    fn store_glyph(&mut self, g: &str) -> Glyph {
        if g.is_empty() || g == " " {
            return Glyph::Empty;
        }
        let bytes = g.as_bytes();
        if bytes.len() <= 15 {
            let mut buf = [0u8; 15];
            buf[..bytes.len()].copy_from_slice(bytes);
            Glyph::Inline {
                len: bytes.len() as u8,
                buf,
            }
        } else {
            let idx = self.overflow.len().min(u16::MAX as usize) as u16;
            if self.overflow.len() < u16::MAX as usize {
                self.overflow.push(g.to_owned());
            }
            Glyph::Overflow(idx)
        }
    }

    fn clear_overlapping_wide(&mut self, x: u16, y: u16) {
        let idx = self.idx(x, y);
        let cell = self.cells[idx];
        if matches!(cell.glyph, Glyph::Continuation) && x > 0 {
            let lead = &mut self.cells[idx - 1];
            lead.glyph = Glyph::Empty;
            lead.width = 1;
        } else if cell.width == 2 && x + 1 < self.cols {
            let trail = &mut self.cells[idx + 1];
            trail.glyph = Glyph::Empty;
            trail.width = 1;
        }
    }

    pub fn put_grapheme(&mut self, x: u16, y: u16, g: &str, width: u8, style: CellStyle) {
        if x >= self.cols || y >= self.rows || width == 0 {
            return;
        }
        self.is_blank = false;
        self.clear_overlapping_wide(x, y);

        let idx = self.idx(x, y);
        if width >= 2 {
            if x + 1 >= self.cols {
                self.cells[idx] = Cell {
                    glyph: Glyph::Empty,
                    width: 1,
                    style,
                };
                return;
            }
            self.clear_overlapping_wide(x + 1, y);
            let glyph = self.store_glyph(g);
            self.cells[idx] = Cell {
                glyph,
                width: 2,
                style,
            };
            self.cells[idx + 1] = Cell {
                glyph: Glyph::Continuation,
                width: 0,
                style,
            };
        } else {
            let glyph = self.store_glyph(g);
            self.cells[idx] = Cell {
                glyph,
                width: 1,
                style,
            };
        }
    }

    pub fn put_str(
        &mut self,
        x: u16,
        y: u16,
        max_cols: u16,
        s: &str,
        policy: &WidthPolicy,
        style: CellStyle,
    ) -> u16 {
        if y >= self.rows || x >= self.cols || max_cols == 0 {
            return 0;
        }
        let limit = max_cols.min(self.cols.saturating_sub(x));
        let mut used = 0u16;
        for g in s.graphemes(true) {
            let w = policy.grapheme_width(g);
            if w == 0 {
                continue;
            }
            if used + w as u16 > limit {
                break;
            }
            self.put_grapheme(x + used, y, g, w, style);
            used += w as u16;
        }
        used
    }

    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, style: CellStyle) {
        let x_end = x.saturating_add(w).min(self.cols);
        let y_end = y.saturating_add(h).min(self.rows);
        for row in y..y_end {
            for col in x..x_end {
                self.put_grapheme(col, row, " ", 1, style);
            }
        }
    }
}

pub struct FrameRenderer {
    prev: CellGrid,
    curr: CellGrid,
    buf: Vec<u8>,
    force_full: bool,
}

impl FrameRenderer {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            prev: CellGrid::new(cols, rows),
            curr: CellGrid::new(cols, rows),
            buf: Vec::with_capacity(32 * 1024),
            force_full: true,
        }
    }

    #[inline]
    pub fn cols(&self) -> u16 {
        self.curr.cols()
    }

    #[inline]
    pub fn rows(&self) -> u16 {
        self.curr.rows()
    }

    #[inline]
    pub fn grid_mut(&mut self) -> &mut CellGrid {
        &mut self.curr
    }

    #[inline]
    pub fn grid(&self) -> &CellGrid {
        &self.curr
    }

    #[inline]
    pub fn is_full_redraw_pending(&self) -> bool {
        self.force_full
    }

    pub fn mark_full_redraw(&mut self) {
        self.force_full = true;
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.prev.resize(cols, rows);
        self.curr.resize(cols, rows);
        self.force_full = true;
    }

    pub fn encode_frame(&mut self) -> (&[u8], bool) {
        self.buf.clear();
        let was_full = self.force_full;

        self.buf.extend_from_slice(b"\x1b[?2026h");

        if self.force_full {
            self.encode_full();
            self.force_full = false;
        } else {
            self.encode_diff();
        }

        self.buf.extend_from_slice(b"\x1b[0m\x1b[?2026l");
        self.prev.copy_from(&self.curr);

        (&self.buf, was_full)
    }

    pub fn present<W: Write>(&mut self, writer: &mut W) -> io::Result<(usize, bool)> {
        let (bytes, was_full) = self.encode_frame();
        let len = bytes.len();
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok((len, was_full))
    }

    pub fn present_with_gfx<W: Write>(
        &mut self,
        writer: &mut W,
        gfx_payload: &[u8],
    ) -> io::Result<(usize, bool)> {
        if gfx_payload.is_empty() {
            return self.present(writer);
        }
        self.buf.clear();
        let was_full = self.force_full;
        self.buf.extend_from_slice(b"\x1b[?2026h");
        if self.force_full {
            self.encode_full();
            self.force_full = false;
        } else {
            self.encode_diff();
        }
        self.buf.extend_from_slice(gfx_payload);
        self.buf.extend_from_slice(b"\x1b[0m\x1b[?2026l");
        self.prev.copy_from(&self.curr);

        let len = self.buf.len();
        writer.write_all(&self.buf)?;
        writer.flush()?;
        Ok((len, was_full))
    }

    fn encode_full(&mut self) {
        self.buf.extend_from_slice(b"\x1b[0;39;49m\x1b[2J\x1b[H");
        let rows = self.curr.rows;
        let cols = self.curr.cols;
        let mut cur_style = CellStyle::default();

        for row in 0..rows {
            write_cup(&mut self.buf, row + 1, 1);

            let row_start = row as usize * cols as usize;
            let row_slice = &self.curr.cells[row_start..row_start + cols as usize];

            let mut last_col: Option<usize> = None;
            for c in (0..cols as usize).rev() {
                let cell = &row_slice[c];
                if !cell.is_blank_default() && !matches!(cell.glyph, Glyph::Continuation) {
                    last_col = Some(c);
                    break;
                }
            }

            if let Some(end_c) = last_col {
                let mut c = 0usize;
                while c <= end_c {
                    let cell = row_slice[c];
                    if matches!(cell.glyph, Glyph::Continuation) {
                        c += 1;
                        continue;
                    }
                    if cell.style != cur_style {
                        write_sgr(&mut self.buf, cell.style);
                        cur_style = cell.style;
                    }
                    let s = self.curr.glyph_str(&cell.glyph);
                    self.buf.extend_from_slice(s.as_bytes());
                    c += cell.width.max(1) as usize;
                }
            }

            if !cur_style.is_default() {
                self.buf.extend_from_slice(b"\x1b[0m");
                cur_style = CellStyle::default();
            }
            self.buf.extend_from_slice(b"\x1b[K");
        }
    }

    fn encode_diff(&mut self) {
        if self.curr.is_blank && self.prev.is_blank {
            return;
        }
        let rows = self.curr.rows;
        let cols = self.curr.cols;
        let no_overflow = self.curr.overflow.is_empty() && self.prev.overflow.is_empty();
        let mut cur_style: Option<CellStyle> = None;
        let mut cursor_row: Option<u16> = None;
        let mut cursor_col: u16 = 0;

        for row in 0..rows {
            let row_start = row as usize * cols as usize;
            let row_end = row_start + cols as usize;
            if no_overflow
                && self.curr.cells[row_start..row_end] == self.prev.cells[row_start..row_end]
            {
                continue;
            }
            let mut col = 0u16;
            let mut just_emitted_wide = false;

            while col < cols {
                let idx = row_start + col as usize;
                if cells_equal(&self.curr, &self.prev, idx) {
                    just_emitted_wide = false;
                    col += 1;
                    continue;
                }

                let mut emit_col = col;
                let mut cell = self.curr.cells[idx];
                if matches!(cell.glyph, Glyph::Continuation) {
                    if just_emitted_wide {
                        just_emitted_wide = false;
                        col += 1;
                        continue;
                    }
                    if emit_col > 0 {
                        emit_col -= 1;
                        cell = self.curr.cells[row_start + emit_col as usize];
                    } else {
                        col += 1;
                        continue;
                    }
                }

                if cursor_row != Some(row) || cursor_col != emit_col {
                    write_cup(&mut self.buf, row + 1, emit_col + 1);
                }

                if cur_style != Some(cell.style) {
                    write_sgr(&mut self.buf, cell.style);
                    cur_style = Some(cell.style);
                }

                let s = self.curr.glyph_str(&cell.glyph);
                self.buf.extend_from_slice(s.as_bytes());

                let w = cell.width.max(1) as u16;
                cursor_row = Some(row);
                cursor_col = emit_col + w;
                just_emitted_wide = w >= 2;
                col = emit_col + w;
            }
        }
    }
}

#[inline]
fn cells_equal(a: &CellGrid, b: &CellGrid, idx: usize) -> bool {
    let ca = &a.cells[idx];
    let cb = &b.cells[idx];
    if ca.width != cb.width || ca.style != cb.style {
        return false;
    }
    match (ca.glyph, cb.glyph) {
        (Glyph::Overflow(_), _) | (_, Glyph::Overflow(_)) => {
            a.glyph_str(&ca.glyph) == b.glyph_str(&cb.glyph)
        }
        (ga, gb) => ga == gb,
    }
}

#[inline]
fn write_cup(buf: &mut Vec<u8>, row_1based: u16, col_1based: u16) {
    buf.extend_from_slice(b"\x1b[");
    write_u16(buf, row_1based);
    buf.push(b';');
    write_u16(buf, col_1based);
    buf.push(b'H');
}

fn write_sgr(buf: &mut Vec<u8>, style: CellStyle) {
    if style.is_default() {
        buf.extend_from_slice(b"\x1b[0m");
        return;
    }
    buf.extend_from_slice(b"\x1b[0");
    if style.attrs.contains(CellAttrs::BOLD) {
        buf.extend_from_slice(b";1");
    }
    if style.attrs.contains(CellAttrs::DIM) {
        buf.extend_from_slice(b";2");
    }
    if style.attrs.contains(CellAttrs::ITALIC) {
        buf.extend_from_slice(b";3");
    }
    if style.attrs.contains(CellAttrs::UNDERLINE) {
        buf.extend_from_slice(b";4");
    }
    if style.attrs.contains(CellAttrs::UNDERCURL) {
        // Plain underline first, for terminals that skip the colon form.
        buf.extend_from_slice(b";4;4:3");
    }
    if style.attrs.contains(CellAttrs::REVERSE) {
        buf.extend_from_slice(b";7");
    }
    if style.attrs.contains(CellAttrs::CONCEAL) {
        buf.extend_from_slice(b";8");
    }
    if let Color::Rgb(r, g, b) = style.underline {
        buf.extend_from_slice(b";58:2::");
        write_u8(buf, r);
        buf.push(b':');
        write_u8(buf, g);
        buf.push(b':');
        write_u8(buf, b);
    }
    match style.fg {
        Color::Default => {}
        Color::Rgb(r, g, b) => {
            buf.extend_from_slice(b";38;2;");
            write_u8(buf, r);
            buf.push(b';');
            write_u8(buf, g);
            buf.push(b';');
            write_u8(buf, b);
        }
        Color::Ansi(idx) if idx < 8 => {
            buf.push(b';');
            write_u8(buf, 30 + idx);
        }
        Color::Ansi(_) => {}
    }
    match style.bg {
        Color::Default => {}
        Color::Rgb(r, g, b) => {
            buf.extend_from_slice(b";48;2;");
            write_u8(buf, r);
            buf.push(b';');
            write_u8(buf, g);
            buf.push(b';');
            write_u8(buf, b);
        }
        Color::Ansi(idx) if idx < 8 => {
            buf.push(b';');
            write_u8(buf, 40 + idx);
        }
        Color::Ansi(_) => {}
    }
    buf.push(b'm');
}

#[inline]
fn write_u16(buf: &mut Vec<u8>, mut v: u16) {
    let mut digits = [0u8; 5];
    let mut len = 0usize;
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in (0..len).rev() {
        buf.push(digits[i]);
    }
}

#[inline]
fn write_u8(buf: &mut Vec<u8>, v: u8) {
    write_u16(buf, v as u16);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_wrapped_in_2026h_and_2026l() {
        let policy = WidthPolicy::narrow();
        let mut r = FrameRenderer::new(40, 10);
        r.grid_mut().put_str(
            2,
            1,
            30,
            "\u{4F60}\u{597D}\u{4E16}\u{754C} Hello",
            &policy,
            CellStyle::default(),
        );

        let (frame1, full1) = r.encode_frame();
        assert!(full1);
        assert!(frame1.starts_with(b"\x1b[?2026h"));
        assert!(frame1.ends_with(b"\x1b[?2026l"));
        assert!(frame1.windows(4).any(|w| w == b"\x1b[2J"));
        let el_count = frame1.windows(3).filter(|&w| w == b"\x1b[K").count();
        assert_eq!(el_count, 10);
        let frame1_len = frame1.len();

        r.grid_mut().put_str(
            2,
            1,
            30,
            "\u{4F60}\u{597D}\u{5730}\u{7403} Hello",
            &policy,
            CellStyle::default(),
        );
        let (frame2, full2) = r.encode_frame();
        assert!(!full2);
        assert!(frame2.starts_with(b"\x1b[?2026h"));
        assert!(frame2.ends_with(b"\x1b[?2026l"));
        assert!(frame2.len() < frame1_len);
    }

    #[test]
    fn wide_char_overwrite_clears_orphaned_half() {
        let policy = WidthPolicy::narrow();
        let mut grid = CellGrid::new(10, 2);
        grid.put_str(
            0,
            0,
            10,
            "\u{4E2D}\u{6587}\u{6D4B}\u{8BD5}",
            &policy,
            CellStyle::default(),
        );
        grid.put_grapheme(1, 0, "X", 1, CellStyle::default());
        assert!(matches!(grid.cell(0, 0).unwrap().glyph, Glyph::Empty));
        assert_eq!(grid.glyph_str(&grid.cell(1, 0).unwrap().glyph), "X");
        grid.put_grapheme(2, 0, "Y", 1, CellStyle::default());
        assert_eq!(grid.glyph_str(&grid.cell(2, 0).unwrap().glyph), "Y");
        assert!(matches!(grid.cell(3, 0).unwrap().glyph, Glyph::Empty));
    }

    #[test]
    fn vt100_resize_full_redraw_leaves_no_stale_right_half() {
        use std::num::NonZeroU16;
        let policy = WidthPolicy::narrow();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(10).unwrap(),
            NonZeroU16::new(40).unwrap(),
            0,
        );
        let mut r = FrameRenderer::new(40, 10);

        for row in 0..10 {
            r.grid_mut()
                .put_str(0, row, 40, &"X".repeat(40), &policy, CellStyle::default());
        }
        let (f1, _) = r.encode_frame();
        vt.process(f1);
        assert_eq!(vt.screen().cell(0, 39).unwrap().contents(), "X");

        vt.screen_mut()
            .set_size(NonZeroU16::new(10).unwrap(), NonZeroU16::new(80).unwrap());
        vt.process(b"\x1b[1;60HSTALE");
        assert_eq!(vt.screen().cell(0, 59).unwrap().contents(), "S");

        r.resize(80, 10);
        r.grid_mut().put_str(
            10,
            0,
            20,
            "\u{5C45}\u{4E2D}\u{4E2D}\u{6587}\u{6D4B}\u{8BD5}",
            &policy,
            CellStyle::default(),
        );
        let (f2, full2) = r.encode_frame();
        assert!(full2);
        assert!(f2.starts_with(b"\x1b[?2026h"));
        assert!(f2.ends_with(b"\x1b[?2026l"));
        assert!(f2.windows(4).any(|w| w == b"\x1b[2J"));
        assert_eq!(f2.windows(3).filter(|&w| w == b"\x1b[K").count(), 10);

        vt.process(f2);
        for col in 30..80 {
            assert_eq!(vt.screen().cell(0, col).unwrap().contents(), "");
        }
        assert_eq!(vt.screen().cell(0, 10).unwrap().contents(), "\u{5C45}");
        assert_eq!(vt.screen().cell(0, 12).unwrap().contents(), "\u{4E2D}");
    }

    #[test]
    fn write_sgr_emits_standard_ansi_codes_for_fallback_highlights() {
        let mut buf = Vec::new();
        write_sgr(
            &mut buf,
            CellStyle {
                fg: Color::Ansi(3),
                bg: Color::Ansi(2),
                attrs: CellAttrs::NONE,
                ..CellStyle::default()
            },
        );
        assert_eq!(std::str::from_utf8(&buf).unwrap(), "\x1b[0;33;42m");
    }
}
