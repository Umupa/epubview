use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

use crate::annotations::{Annotation, HighlightColor, HighlightStyle, TextPos};
use crate::i18n::tr;
use crate::layout::WidthPolicy;
use crate::term::grid::{CellAttrs, CellGrid, CellStyle};
use crate::term::palette::{Color, HighlightPalette, Palette};
use crate::ui::truncate_to_width;
use crate::viewport::ReadingAnchor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    #[inline]
    pub fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.x && col < self.x + self.w && row >= self.y && row < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorRect {
    pub top_y: u16,
    pub bottom_y: u16,
    pub left_x: u16,
    pub right_x: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopoverHitAction {
    Highlight,
    Note,
    Copy,
    Delete,
    PickColor(HighlightColor),
    PickStyle(HighlightStyle),
    InsideBox,
}

#[derive(Debug, Clone, Default)]
pub struct PopoverHitMap {
    pub outer: Rect,
    pub items: Vec<(Rect, PopoverHitAction)>,
    /// Text caret cell, for placing the terminal cursor (and with it the IME window).
    pub caret: Option<(u16, u16)>,
}

impl PopoverHitMap {
    pub fn hit_test(&self, col: u16, row: u16) -> Option<PopoverHitAction> {
        for (rect, action) in &self.items {
            if rect.contains(col, row) {
                return Some(action.clone());
            }
        }
        if self.outer.contains(col, row) {
            return Some(PopoverHitAction::InsideBox);
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteTarget {
    NewFromSelection {
        chapter: usize,
        start: TextPos,
        end: TextPos,
        text: String,
    },
    Existing {
        ann_id: String,
    },
}

#[derive(Debug, Clone)]
pub struct NoteEditor {
    pub target: NoteTarget,
    pub excerpt: String,
    pub text: String,
    pub cursor_byte: usize,
    pub scroll_row: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteKeyResult {
    Continue,
    Save,
    Cancel,
}

#[derive(Debug, Clone)]
pub enum PopoverState {
    None,
    Selection,
    Highlight {
        ann_id: String,
    },
    /// Note text for the selected link, and where it lives if it has a place in the book.
    Footnote {
        text: String,
        source: Option<ReadingAnchor>,
    },
    NoteEditor(NoteEditor),
}

impl PopoverState {
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn is_note_editor(&self) -> bool {
        matches!(self, Self::NoteEditor(_))
    }

    pub fn highlight_id(&self) -> Option<&str> {
        match self {
            Self::Highlight { ann_id } => Some(ann_id.as_str()),
            _ => None,
        }
    }
}

impl NoteEditor {
    pub fn for_selection(chapter: usize, start: TextPos, end: TextPos, text: String) -> Self {
        let excerpt = collapse_excerpt(&text);
        Self {
            target: NoteTarget::NewFromSelection {
                chapter,
                start,
                end,
                text,
            },
            excerpt,
            text: String::new(),
            cursor_byte: 0,
            scroll_row: 0,
        }
    }

    pub fn for_existing(ann: &Annotation) -> Self {
        let cursor_byte = ann.note.len();
        Self {
            target: NoteTarget::Existing {
                ann_id: ann.id.clone(),
            },
            excerpt: collapse_excerpt(&ann.text),
            text: ann.note.clone(),
            cursor_byte,
            scroll_row: 0,
        }
    }

    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor_byte, c);
        self.cursor_byte += c.len_utf8();
    }

    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor_byte, &normalized);
        self.cursor_byte += normalized.len();
    }

    pub fn backspace(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        let prev = prev_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor_byte >= self.text.len() {
            return;
        }
        let next = next_grapheme_boundary(&self.text, self.cursor_byte);
        self.text.drain(self.cursor_byte..next);
    }

    pub fn move_left(&mut self) {
        if self.cursor_byte > 0 {
            self.cursor_byte = prev_grapheme_boundary(&self.text, self.cursor_byte);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor_byte < self.text.len() {
            self.cursor_byte = next_grapheme_boundary(&self.text, self.cursor_byte);
        }
    }

    pub fn move_line_start(&mut self) {
        let before = &self.text[..self.cursor_byte];
        self.cursor_byte = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    }

    pub fn move_line_end(&mut self) {
        let after = &self.text[self.cursor_byte..];
        self.cursor_byte = after
            .find('\n')
            .map(|i| self.cursor_byte + i)
            .unwrap_or(self.text.len());
    }

    pub fn move_vertical(&mut self, delta: isize, inner_w: u16, policy: &WidthPolicy) {
        let (lines, cur_row, cur_col) = self.wrap_lines(inner_w, policy);
        let target_row = if delta < 0 {
            cur_row.saturating_sub((-delta) as usize)
        } else {
            (cur_row + delta as usize).min(lines.len().saturating_sub(1))
        };
        if target_row == cur_row {
            return;
        }
        let line = &lines[target_row];
        let mut col = 0u16;
        let mut best_byte = line.byte_start;
        for (rel_idx, g) in self.text[line.byte_start..line.byte_end].grapheme_indices(true) {
            let gw = policy.grapheme_width(g).max(1) as u16;
            if col + gw > cur_col {
                if cur_col.saturating_sub(col) < (col + gw).saturating_sub(cur_col) {
                    best_byte = line.byte_start + rel_idx;
                } else {
                    best_byte = line.byte_start + rel_idx + g.len();
                }
                self.cursor_byte = best_byte.min(line.byte_end);
                return;
            }
            col += gw;
            best_byte = line.byte_start + rel_idx + g.len();
        }
        self.cursor_byte = best_byte.min(line.byte_end);
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        inner_w: u16,
        policy: &WidthPolicy,
    ) -> NoteKeyResult {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        match key.code {
            // Leaving must not lose what was typed; Ctrl-C discards.
            KeyCode::Esc => NoteKeyResult::Save,
            KeyCode::Enter if shift || alt => {
                self.insert_char('\n');
                NoteKeyResult::Continue
            }
            KeyCode::Enter => NoteKeyResult::Save,
            KeyCode::Char('j') | KeyCode::Char('J') if ctrl => {
                self.insert_char('\n');
                NoteKeyResult::Continue
            }
            KeyCode::Char('a') | KeyCode::Char('A') if ctrl => {
                self.move_line_start();
                NoteKeyResult::Continue
            }
            KeyCode::Char('e') | KeyCode::Char('E') if ctrl => {
                self.move_line_end();
                NoteKeyResult::Continue
            }
            KeyCode::Backspace => {
                self.backspace();
                NoteKeyResult::Continue
            }
            KeyCode::Delete => {
                self.delete();
                NoteKeyResult::Continue
            }
            KeyCode::Left => {
                self.move_left();
                NoteKeyResult::Continue
            }
            KeyCode::Right => {
                self.move_right();
                NoteKeyResult::Continue
            }
            KeyCode::Up => {
                self.move_vertical(-1, inner_w, policy);
                NoteKeyResult::Continue
            }
            KeyCode::Down => {
                self.move_vertical(1, inner_w, policy);
                NoteKeyResult::Continue
            }
            KeyCode::Home => {
                self.move_line_start();
                NoteKeyResult::Continue
            }
            KeyCode::End => {
                self.move_line_end();
                NoteKeyResult::Continue
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.insert_char(c);
                NoteKeyResult::Continue
            }
            _ => NoteKeyResult::Continue,
        }
    }

    fn wrap_lines(&self, inner_w: u16, policy: &WidthPolicy) -> (Vec<EditorLine>, usize, u16) {
        let max_w = inner_w.max(2) as usize;
        let mut lines = Vec::new();
        let mut cursor_row = 0usize;
        let mut cursor_col = 0u16;
        let mut cursor_placed = false;

        let mut seg_start = 0usize;
        loop {
            let seg_end = self.text[seg_start..]
                .find('\n')
                .map(|i| seg_start + i)
                .unwrap_or(self.text.len());
            let is_last_seg = seg_end == self.text.len();

            if seg_start == seg_end {
                let row_idx = lines.len();
                lines.push(EditorLine {
                    byte_start: seg_start,
                    byte_end: seg_start,
                });
                if !cursor_placed && self.cursor_byte == seg_start {
                    cursor_row = row_idx;
                    cursor_col = 0;
                    cursor_placed = true;
                }
            } else {
                let mut line_start = seg_start;
                let mut used_w = 0usize;
                for (rel_idx, g) in self.text[seg_start..seg_end].grapheme_indices(true) {
                    let abs_idx = seg_start + rel_idx;
                    let gw = policy.grapheme_width(g).max(1) as usize;

                    if !cursor_placed && self.cursor_byte == abs_idx {
                        if used_w + gw > max_w && abs_idx > line_start {
                            lines.push(EditorLine {
                                byte_start: line_start,
                                byte_end: abs_idx,
                            });
                            line_start = abs_idx;
                            used_w = 0;
                        }
                        cursor_row = lines.len();
                        cursor_col = used_w as u16;
                        cursor_placed = true;
                    } else if used_w + gw > max_w && abs_idx > line_start {
                        lines.push(EditorLine {
                            byte_start: line_start,
                            byte_end: abs_idx,
                        });
                        line_start = abs_idx;
                        used_w = 0;
                    }
                    used_w += gw;
                }
                let row_idx = lines.len();
                lines.push(EditorLine {
                    byte_start: line_start,
                    byte_end: seg_end,
                });
                if !cursor_placed && self.cursor_byte == seg_end {
                    if used_w >= max_w {
                        lines.push(EditorLine {
                            byte_start: seg_end,
                            byte_end: seg_end,
                        });
                        cursor_row = row_idx + 1;
                        cursor_col = 0;
                    } else {
                        cursor_row = row_idx;
                        cursor_col = used_w as u16;
                    }
                    cursor_placed = true;
                }
            }

            if is_last_seg {
                break;
            }
            seg_start = seg_end + 1;
        }

        if lines.is_empty() {
            lines.push(EditorLine {
                byte_start: 0,
                byte_end: 0,
            });
        }
        (lines, cursor_row, cursor_col)
    }
}

#[derive(Debug, Clone, Copy)]
struct EditorLine {
    byte_start: usize,
    byte_end: usize,
}

pub fn place_popover(anchor: AnchorRect, w: u16, h: u16, min_x: u16, cols: u16, rows: u16) -> Rect {
    let clamped_w = w.min(cols.saturating_sub(min_x)).max(1);
    let clamped_h = h.min(rows).max(1);

    let center_x = (anchor.left_x as u32 + anchor.right_x as u32) / 2;
    let desired_x = center_x.saturating_sub((clamped_w / 2) as u32) as u16;
    let max_x = cols.saturating_sub(clamped_w).max(min_x);
    let x = desired_x.clamp(min_x, max_x);

    let y = if anchor.top_y > clamped_h {
        anchor.top_y - clamped_h
    } else if anchor.bottom_y.saturating_add(1).saturating_add(clamped_h) <= rows.saturating_sub(1)
    {
        anchor.bottom_y + 1
    } else if anchor.top_y >= clamped_h {
        anchor.top_y - clamped_h
    } else if anchor.bottom_y.saturating_add(1).saturating_add(clamped_h) <= rows {
        anchor.bottom_y + 1
    } else {
        rows.saturating_sub(clamped_h) / 2
    };

    Rect {
        x,
        y,
        w: clamped_w,
        h: clamped_h,
    }
}

/// The `A` that stands for a highlight style, drawn in that style.
pub fn style_sample(style: HighlightStyle, base: CellStyle, paint: &HighlightPalette) -> CellStyle {
    let mut out = base;
    match style {
        HighlightStyle::Marker => {
            out.bg = paint.bg;
            out.attrs = CellAttrs::NONE;
            out.fg = Color::Default;
        }
        HighlightStyle::Wave => {
            out.attrs = out.attrs.union(CellAttrs::UNDERCURL);
            out.underline = paint.dot_fg;
        }
        HighlightStyle::Line => {
            out.attrs = out.attrs.union(CellAttrs::UNDERLINE);
            out.underline = paint.dot_fg;
        }
    }
    out
}

struct PillButton {
    glyph: &'static str,
    style: CellStyle,
    action: PopoverHitAction,
    group_start: bool,
}

/// One row of buttons: colors, styles, then actions. `current` marks an existing highlight.
#[allow(clippy::too_many_arguments)]
fn paint_pill(
    grid: &mut CellGrid,
    policy: &WidthPolicy,
    palette: &Palette,
    anchor: AnchorRect,
    min_x: u16,
    current: Option<(HighlightColor, HighlightStyle)>,
    default_color: HighlightColor,
    actions: &[(&'static str, PopoverHitAction)],
    note: Option<&str>,
) -> PopoverHitMap {
    let bg = palette.surface_elevated_bg;
    let text = palette.text_on(bg);
    let muted = palette.muted_on(bg);
    let mut buttons = Vec::with_capacity(10);
    for (i, color) in HighlightColor::ALL.into_iter().enumerate() {
        let on = current.is_some_and(|(c, _)| c == color);
        buttons.push(PillButton {
            glyph: if on { "◉" } else { "●" },
            style: palette.dot_on(palette.highlights[color.index()].dot_fg, bg, on),
            action: PopoverHitAction::PickColor(color),
            group_start: i == 0,
        });
    }
    let sample_color = current.map_or(default_color, |(c, _)| c);
    let paint = &palette.highlights[sample_color.index()];
    for (i, style) in HighlightStyle::ALL.into_iter().enumerate() {
        let on = current.is_none_or(|(_, s)| s == style);
        buttons.push(PillButton {
            glyph: "A",
            style: style_sample(style, if on { text } else { muted }, paint),
            action: PopoverHitAction::PickStyle(style),
            group_start: i == 0,
        });
    }
    for (i, (glyph, action)) in actions.iter().enumerate() {
        buttons.push(PillButton {
            glyph,
            style: text,
            action: action.clone(),
            group_start: i == 0,
        });
    }

    let width_of = |b: &PillButton| policy.str_width(b.glyph).max(1) as u16;
    let gap_of = |i: usize, b: &PillButton| match (i, b.group_start) {
        (0, _) => 0,
        (_, true) => 4,
        _ => 2,
    };
    let pill_w = 4 + buttons
        .iter()
        .enumerate()
        .map(|(i, b)| gap_of(i, b) + width_of(b))
        .sum::<u16>();

    let max_note_w = 48.min(grid.cols().saturating_sub(min_x)).saturating_sub(4);
    let note_lines = note
        .map(|n| wrap_to_width(n, max_note_w.max(pill_w - 4), 6, policy))
        .unwrap_or_default();
    let note_w = note_lines
        .iter()
        .map(|l| policy.str_width(l) as u16)
        .max()
        .unwrap_or(0);
    let outer = place_popover(
        anchor,
        pill_w.max(note_w + 4),
        1 + note_lines.len() as u16,
        min_x,
        grid.cols(),
        grid.rows(),
    );
    grid.fill_rect(outer.x, outer.y, outer.w, outer.h, text);

    let mut hits = PopoverHitMap {
        outer,
        items: Vec::with_capacity(buttons.len()),
        caret: None,
    };
    let max_x = outer.x + outer.w;
    let mut x = outer.x + 2;
    for (i, b) in buttons.into_iter().enumerate() {
        let w = width_of(&b);
        x += gap_of(i, &b);
        if x + w > max_x {
            break;
        }
        grid.put_str(x, outer.y, w, b.glyph, policy, b.style);
        let hit_x = x.saturating_sub(1).max(outer.x);
        hits.items.push((
            Rect {
                x: hit_x,
                y: outer.y,
                w: (x + w + 1).min(max_x) - hit_x,
                h: 1,
            },
            b.action,
        ));
        x += w;
    }
    for (i, line) in note_lines.iter().enumerate() {
        let y = outer.y + 1 + i as u16;
        if y < outer.y + outer.h {
            grid.put_str(
                outer.x + 2,
                y,
                outer.w.saturating_sub(4),
                line,
                policy,
                muted,
            );
        }
    }
    hits
}

pub fn paint_selection_popover(
    grid: &mut CellGrid,
    policy: &WidthPolicy,
    palette: &Palette,
    anchor: AnchorRect,
    min_x: u16,
    default_color: HighlightColor,
) -> PopoverHitMap {
    paint_pill(
        grid,
        policy,
        palette,
        anchor,
        min_x,
        None,
        default_color,
        &[
            ("✎", PopoverHitAction::Note),
            (tr("Copy", "复制"), PopoverHitAction::Copy),
        ],
        None,
    )
}

pub fn paint_highlight_popover(
    grid: &mut CellGrid,
    policy: &WidthPolicy,
    palette: &Palette,
    ann: &Annotation,
    anchor: AnchorRect,
    min_x: u16,
) -> PopoverHitMap {
    let note = ann.note.trim();
    paint_pill(
        grid,
        policy,
        palette,
        anchor,
        min_x,
        Some((ann.color, ann.style)),
        ann.color,
        &[
            ("✎", PopoverHitAction::Note),
            ("✕", PopoverHitAction::Delete),
        ],
        (!note.is_empty()).then_some(note),
    )
}

pub fn paint_footnote(
    grid: &mut CellGrid,
    policy: &WidthPolicy,
    palette: &Palette,
    text: &str,
    anchor: AnchorRect,
    min_x: u16,
) -> PopoverHitMap {
    let (cols, rows) = (grid.cols(), grid.rows());
    let max_w = 60.min(cols.saturating_sub(min_x)).saturating_sub(6).max(8);
    let max_lines = (rows as usize / 2).clamp(1, 12);
    let lines = wrap_to_width(text, max_w, max_lines, policy);
    let w = lines
        .iter()
        .map(|l| policy.str_width(l) as u16)
        .max()
        .unwrap_or(0);
    let outer = place_popover(anchor, w + 6, lines.len() as u16 + 2, min_x, cols, rows);
    let style = palette.text_on(palette.surface_elevated_bg);
    grid.fill_rect(outer.x, outer.y, outer.w, outer.h, style);
    for (i, line) in lines.iter().enumerate() {
        let y = outer.y + 1 + i as u16;
        if y < outer.y + outer.h {
            grid.put_str(
                outer.x + 3,
                y,
                outer.w.saturating_sub(4),
                line,
                policy,
                style,
            );
        }
    }
    PopoverHitMap {
        outer,
        items: Vec::new(),
        caret: None,
    }
}

/// Wraps at grapheme boundaries; the last kept line ends in an ellipsis when text is cut.
fn wrap_to_width(text: &str, max_w: u16, max_lines: usize, policy: &WidthPolicy) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut line = String::new();
        let mut used = 0u16;
        for g in para.graphemes(true) {
            let w = policy.grapheme_width(g) as u16;
            if used + w > max_w && !line.is_empty() {
                // Latin words move down whole.
                let split = line
                    .rfind(' ')
                    .filter(|_| g.is_ascii() && g != " " && !line.ends_with(' '))
                    .filter(|i| line[*i..].is_ascii());
                let rest = split.map(|i| line.split_off(i + 1)).unwrap_or_default();
                lines.push(std::mem::take(&mut line));
                used = policy.str_width(&rest) as u16;
                line = rest;
            }
            line.push_str(g);
            used += w;
        }
        lines.push(line);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            *last = truncate_to_width(&format!("{last}  …"), max_w, policy);
            if !last.ends_with('…') {
                last.push('…');
            }
        }
    }
    lines
}

pub fn note_editor_inner_width(cols: u16, min_x: u16) -> u16 {
    let avail = cols.saturating_sub(min_x);
    let outer_w = 56.min(avail.saturating_sub(2)).max(24).min(avail);
    outer_w.saturating_sub(4).max(8)
}

pub fn paint_note_editor(
    grid: &mut CellGrid,
    policy: &WidthPolicy,
    palette: &Palette,
    editor: &mut NoteEditor,
    min_x: u16,
) -> PopoverHitMap {
    let cols = grid.cols();
    let rows = grid.rows();
    let avail_w = cols.saturating_sub(min_x);
    let outer_w = 56.min(avail_w.saturating_sub(2)).max(24).min(avail_w);
    let show_excerpt = rows >= 9 && !editor.excerpt.is_empty();
    let input_rows: u16 = if rows >= 14 {
        4
    } else if rows >= 9 {
        3
    } else {
        2
    };
    let outer_h = (input_rows + if show_excerpt { 4 } else { 2 }).min(rows);
    let outer_x = min_x + avail_w.saturating_sub(outer_w) / 2;
    let outer_y = rows.saturating_sub(outer_h) / 2;
    let outer = Rect {
        x: outer_x,
        y: outer_y,
        w: outer_w,
        h: outer_h,
    };

    let bg = palette.surface_elevated_bg;
    let text_style = palette.text_on(bg);
    let muted_style = palette.muted_on(bg);
    let faint_style = palette.faint_on(bg);

    grid.fill_rect(outer.x, outer.y, outer.w, outer.h, text_style);

    let inner_x = outer.x + 2;
    let inner_w = outer.w.saturating_sub(4).max(4);
    let mut cur_y = outer.y + 1;

    if show_excerpt && cur_y + 2 < outer.y + outer.h {
        let bar_w = policy.grapheme_width("▎").max(1);
        grid.put_grapheme(inner_x, cur_y, "▎", bar_w, faint_style);
        let ex_x = inner_x + bar_w as u16 + 1;
        let ex_w = inner_w.saturating_sub(bar_w as u16 + 1);
        let truncated = truncate_to_width(&editor.excerpt, ex_w, policy);
        grid.put_str(ex_x, cur_y, ex_w, &truncated, policy, muted_style);
        cur_y += 2;
    }

    let visible_input_rows = outer
        .y
        .saturating_add(outer.h)
        .saturating_sub(cur_y + 1)
        .max(1) as usize;
    let (lines, cur_row, cur_col) = editor.wrap_lines(inner_w, policy);
    if cur_row < editor.scroll_row {
        editor.scroll_row = cur_row;
    } else if cur_row >= editor.scroll_row + visible_input_rows {
        editor.scroll_row = cur_row + 1 - visible_input_rows;
    }

    let mut caret = None;
    for r in 0..visible_input_rows {
        let y = cur_y + r as u16;
        if y >= outer.y + outer.h {
            break;
        }
        let line_idx = editor.scroll_row + r;
        if let Some(eline) = lines.get(line_idx) {
            let slice = &editor.text[eline.byte_start..eline.byte_end];
            grid.put_str(inner_x, y, inner_w, slice, policy, text_style);
        }
        if line_idx == cur_row {
            let cx = inner_x + cur_col.min(inner_w.saturating_sub(1));
            caret = Some((cx, y));
            let cursor_style = if palette.surface_reverse {
                CellStyle {
                    fg: Color::Default,
                    bg: Color::Default,
                    attrs: CellAttrs::NONE,
                    ..CellStyle::default()
                }
            } else {
                CellStyle {
                    fg: Color::Default,
                    bg,
                    attrs: CellAttrs::REVERSE,
                    ..CellStyle::default()
                }
            };
            let under_glyph = editor.text[editor.cursor_byte..]
                .graphemes(true)
                .next()
                .filter(|&g| g != "\n");
            match under_glyph {
                Some(g) => {
                    let gw = policy.grapheme_width(g).max(1);
                    if cx + gw as u16 <= inner_x + inner_w {
                        grid.put_grapheme(cx, y, g, gw, cursor_style);
                    } else {
                        grid.put_grapheme(cx, y, " ", 1, cursor_style);
                    }
                }
                None => {
                    grid.put_grapheme(cx, y, " ", 1, cursor_style);
                }
            }
        }
    }

    PopoverHitMap {
        outer,
        items: Vec::new(),
        caret,
    }
}

fn collapse_excerpt(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn prev_grapheme_boundary(s: &str, cursor: usize) -> usize {
    let mut prev = 0usize;
    for (idx, _) in s[..cursor].grapheme_indices(true) {
        prev = idx;
    }
    prev
}

fn next_grapheme_boundary(s: &str, cursor: usize) -> usize {
    if let Some(g) = s[cursor..].graphemes(true).next() {
        cursor + g.len()
    } else {
        s.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_popover_prefers_above_then_falls_back_below_and_clamps_x() {
        let r1 = place_popover(
            AnchorRect {
                top_y: 10,
                bottom_y: 11,
                left_x: 30,
                right_x: 50,
            },
            22,
            3,
            0,
            120,
            40,
        );
        assert_eq!(r1.y, 7);
        assert_eq!(r1.x, 29);

        let r2 = place_popover(
            AnchorRect {
                top_y: 1,
                bottom_y: 2,
                left_x: 2,
                right_x: 8,
            },
            22,
            3,
            0,
            80,
            24,
        );
        assert_eq!(r2.y, 3);
        assert_eq!(r2.x, 0);

        let r3 = place_popover(
            AnchorRect {
                top_y: 10,
                bottom_y: 10,
                left_x: 32,
                right_x: 36,
            },
            22,
            3,
            31,
            120,
            40,
        );
        assert!(r3.x >= 31);

        let r4 = place_popover(
            AnchorRect {
                top_y: 1,
                bottom_y: 1,
                left_x: 20,
                right_x: 30,
            },
            18,
            1,
            0,
            120,
            40,
        );
        assert_eq!(r4.y, 2);
    }

    #[test]
    fn note_editor_handles_cjk_ime_multiline_backspace_and_cursor_movement() {
        let policy = WidthPolicy::narrow();
        let mut ed = NoteEditor::for_selection(
            0,
            TextPos { block: 0, byte: 0 },
            TextPos { block: 0, byte: 6 },
            "excerpt".into(),
        );
        for c in "\u{4E2D}\u{6587}\u{7B14}\u{8BB0}".chars() {
            assert_eq!(
                ed.handle_key(
                    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                    20,
                    &policy
                ),
                NoteKeyResult::Continue
            );
        }
        assert_eq!(ed.text, "\u{4E2D}\u{6587}\u{7B14}\u{8BB0}");

        ed.handle_key(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            20,
            &policy,
        );
        assert_eq!(ed.text, "\u{4E2D}\u{6587}\u{7B14}");

        ed.handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            20,
            &policy,
        );
        ed.handle_key(
            KeyEvent::new(KeyCode::Char('\u{597D}'), KeyModifiers::NONE),
            20,
            &policy,
        );
        assert_eq!(ed.text, "\u{4E2D}\u{6587}\u{597D}\u{7B14}");

        ed.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), 20, &policy);
        ed.handle_key(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
            20,
            &policy,
        );
        for c in "line2".chars() {
            ed.handle_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                20,
                &policy,
            );
        }
        assert_eq!(ed.text, "\u{4E2D}\u{6587}\u{597D}\u{7B14}\nline2");

        ed.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), 20, &policy);
        assert!(ed.cursor_byte <= "\u{4E2D}\u{6587}\u{597D}\u{7B14}".len());

        assert_eq!(
            ed.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                20,
                &policy
            ),
            NoteKeyResult::Save
        );
        assert_eq!(
            ed.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), 20, &policy),
            NoteKeyResult::Save
        );
    }

    #[test]
    fn selection_and_highlight_popovers_produce_accurate_hit_maps() {
        use crate::term::grid::FrameRenderer;
        use std::num::NonZeroU16;

        let policy = WidthPolicy::narrow();
        let palette = Palette::fallback();
        let anchor = AnchorRect {
            top_y: 10,
            bottom_y: 10,
            left_x: 30,
            right_x: 50,
        };

        let mut renderer = FrameRenderer::new(100, 30);
        let sel_hits = paint_selection_popover(
            renderer.grid_mut(),
            &policy,
            &palette,
            anchor,
            0,
            HighlightColor::Yellow,
        );
        assert_eq!(sel_hits.outer.h, 1);
        assert_eq!(sel_hits.outer.y, 9);
        assert_eq!(sel_hits.items.len(), 9);
        assert_eq!(
            sel_hits.hit_test(sel_hits.items[0].0.x + 1, sel_hits.items[0].0.y),
            Some(PopoverHitAction::PickColor(HighlightColor::Yellow))
        );
        assert_eq!(
            sel_hits.hit_test(sel_hits.items[2].0.x + 1, sel_hits.items[2].0.y),
            Some(PopoverHitAction::PickColor(HighlightColor::Blue))
        );
        assert_eq!(
            sel_hits.hit_test(sel_hits.items[7].0.x + 1, sel_hits.items[7].0.y),
            Some(PopoverHitAction::Note)
        );
        let (b1, _) = renderer.encode_frame();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(30).unwrap(),
            NonZeroU16::new(100).unwrap(),
            0,
        );
        vt.process(b1);
        let screen_sel = vt.screen().contents();
        assert!(screen_sel.contains('●') && screen_sel.contains('✎'));
        for x in sel_hits.outer.x..sel_hits.outer.x + sel_hits.outer.w {
            assert!(
                vt.screen()
                    .cell(sel_hits.outer.y, x)
                    .is_some_and(|c| c.inverse() || c.contents() == "A"),
                "fallback selection pill col {x} must carry SGR 7 reverse surface"
            );
        }
        for forbidden in ["┌", "┐", "└", "┘", "│", "─", "Highlight"] {
            assert!(
                !screen_sel.contains(forbidden),
                "selection pill must not contain `{forbidden}`:\n{screen_sel}"
            );
        }

        assert_eq!(
            sel_hits.hit_test(sel_hits.items[5].0.x + 1, sel_hits.items[5].0.y),
            Some(PopoverHitAction::PickStyle(HighlightStyle::Wave))
        );
        assert_eq!(
            sel_hits.hit_test(sel_hits.items[8].0.x + 1, sel_hits.items[8].0.y),
            Some(PopoverHitAction::Copy)
        );

        let ann = Annotation {
            id: "a1".into(),
            chapter: 0,
            start: TextPos { block: 0, byte: 0 },
            end: TextPos { block: 0, byte: 6 },
            text: "excerpt".into(),
            color: HighlightColor::Green,
            style: Default::default(),
            note: "My note".into(),
            created: "2026-12-21T06:00:00Z".into(),
            updated: "2026-12-21T06:00:00Z".into(),
            stale: false,
        };
        renderer.grid_mut().clear();
        let hl_hits =
            paint_highlight_popover(renderer.grid_mut(), &policy, &palette, &ann, anchor, 0);
        assert_eq!(hl_hits.items.len(), 9);
        assert_eq!(hl_hits.outer.h, 2);
        assert_eq!(
            hl_hits.hit_test(hl_hits.items[2].0.x + 1, hl_hits.items[2].0.y),
            Some(PopoverHitAction::PickColor(HighlightColor::Blue))
        );
        assert_eq!(
            hl_hits.hit_test(hl_hits.items[8].0.x + 1, hl_hits.items[8].0.y),
            Some(PopoverHitAction::Delete)
        );
        let (b2, _) = renderer.encode_frame();
        vt.process(b2);
        let screen_hl = vt.screen().contents();
        assert!(screen_hl.contains('◉') && screen_hl.contains('✎') && screen_hl.contains('✕'));
        assert!(screen_hl.contains("My note"));
        for y in hl_hits.outer.y..hl_hits.outer.y + hl_hits.outer.h {
            for x in hl_hits.outer.x..hl_hits.outer.x + hl_hits.outer.w {
                let cell = vt.screen().cell(y, x).unwrap();
                if !cell.is_wide_continuation() {
                    assert!(
                        cell.inverse() || cell.contents() == "A",
                        "fallback highlight pill ({x},{y}) `{}` must carry SGR 7 reverse surface",
                        cell.contents()
                    );
                }
            }
        }
        for forbidden in ["┌", "┐", "└", "┘", "│", "─", "Delete"] {
            assert!(!screen_hl.contains(forbidden));
        }

        let mut ed = NoteEditor::for_existing(&ann);
        renderer.grid_mut().clear();
        paint_note_editor(renderer.grid_mut(), &policy, &palette, &mut ed, 0);
        let (b3, _) = renderer.encode_frame();
        vt.process(b3);
        let screen_ed = vt.screen().contents();
        assert!(screen_ed.contains("My note"));
        assert!(screen_ed.contains('▎'));
        for forbidden in ["┌", "┐", "└", "┘", "├", "┤", "Enter Save", "Esc Cancel"] {
            assert!(!screen_ed.contains(forbidden));
        }
    }
}
