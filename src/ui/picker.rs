use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

use crate::layout::WidthPolicy;
use crate::term::grid::{CellAttrs, CellGrid};
use crate::term::palette::Palette;
use crate::ui::{OverlayRect, truncate_to_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PickerKind {
    Search,
    Shelf,
    Goto,
    Fonts,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PickerItem {
    /// Shown above this item; set on the first item of each group.
    pub heading: Option<String>,
    pub text: String,
    /// Emphasized part of `text`.
    pub mark: Range<usize>,
    pub trailing: String,
    /// PostScript name of the face to show `text` in, where the renderer can.
    pub font: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PickerRow {
    Heading(String),
    Item {
        idx: usize,
        text: String,
        mark: Range<usize>,
        trailing: String,
        selected: bool,
        font: Option<&'static str>,
    },
}

/// What a renderer needs for one frame.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PickerView {
    pub kind: PickerKind,
    pub query: String,
    pub count: String,
    pub rows: Vec<PickerRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerEvent {
    None,
    Moved,
    QueryChanged,
    Accept,
    Cancel,
}

#[derive(Debug)]
pub struct PickerState {
    pub kind: PickerKind,
    pub query: String,
    pub items: Vec<PickerItem>,
    pub cursor: usize,
    scroll: usize,
    view_rows: usize,
}

impl PickerState {
    pub fn new(kind: PickerKind) -> Self {
        Self {
            kind,
            query: String::new(),
            items: Vec::new(),
            cursor: 0,
            scroll: 0,
            view_rows: 10,
        }
    }

    pub fn set_items(&mut self, items: Vec<PickerItem>, cursor: usize) {
        self.items = items;
        self.cursor = cursor.min(self.items.len().saturating_sub(1));
        self.scroll = 0;
        self.scroll = self.cursor_row().saturating_sub(self.view_rows / 3);
        self.keep_cursor_visible();
    }

    /// New contents for the same list; the cursor and scroll position stay.
    pub fn refresh_items(&mut self, items: Vec<PickerItem>) {
        self.items = items;
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
        self.keep_cursor_visible();
    }

    pub fn set_view_rows(&mut self, rows: usize) {
        if self.view_rows != rows.max(1) {
            self.view_rows = rows.max(1);
            self.keep_cursor_visible();
        }
    }

    fn row_count(&self) -> usize {
        self.items.len() + self.items.iter().filter(|i| i.heading.is_some()).count()
    }

    fn cursor_row(&self) -> usize {
        let headings = self
            .items
            .iter()
            .take(self.cursor + 1)
            .filter(|i| i.heading.is_some())
            .count();
        self.cursor + headings
    }

    fn keep_cursor_visible(&mut self) {
        if self.items.is_empty() {
            self.scroll = 0;
            return;
        }
        let row = self.cursor_row();
        let top = row - usize::from(self.items[self.cursor].heading.is_some());
        if top < self.scroll {
            self.scroll = top;
        } else if row >= self.scroll + self.view_rows {
            self.scroll = row + 1 - self.view_rows;
        }
        self.scroll = self
            .scroll
            .min(self.row_count().saturating_sub(self.view_rows));
    }

    pub fn move_cursor(&mut self, delta: isize) -> PickerEvent {
        let last = self.items.len().saturating_sub(1);
        let next = self.cursor.saturating_add_signed(delta).min(last);
        if next == self.cursor {
            return PickerEvent::None;
        }
        self.cursor = next;
        self.keep_cursor_visible();
        PickerEvent::Moved
    }

    pub fn insert_str(&mut self, s: &str) -> PickerEvent {
        let digits_only = self.kind == PickerKind::Goto;
        let before = self.query.len();
        self.query.extend(
            s.chars()
                .filter(|c| !c.is_control() && (!digits_only || c.is_ascii_digit())),
        );
        if self.query.len() == before {
            PickerEvent::None
        } else {
            PickerEvent::QueryChanged
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerEvent {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view_rows.saturating_sub(1).max(1) as isize;
        match key.code {
            KeyCode::Esc => PickerEvent::Cancel,
            KeyCode::Char('c' | 'g') if ctrl => PickerEvent::Cancel,
            KeyCode::Enter => PickerEvent::Accept,
            KeyCode::Down | KeyCode::Tab => self.move_cursor(1),
            KeyCode::Up | KeyCode::BackTab => self.move_cursor(-1),
            KeyCode::Char('n' | 'j') if ctrl => self.move_cursor(1),
            KeyCode::Char('p' | 'k') if ctrl => self.move_cursor(-1),
            KeyCode::PageDown => self.move_cursor(page),
            KeyCode::PageUp => self.move_cursor(-page),
            KeyCode::Backspace => {
                let Some((i, _)) = self.query.grapheme_indices(true).next_back() else {
                    return PickerEvent::Cancel;
                };
                self.query.truncate(i);
                PickerEvent::QueryChanged
            }
            KeyCode::Char('u' | 'w') if ctrl => {
                self.query.clear();
                PickerEvent::QueryChanged
            }
            KeyCode::Char(c) if !ctrl => self.insert_str(c.encode_utf8(&mut [0; 4])),
            _ => PickerEvent::None,
        }
    }

    pub fn view(&self) -> PickerView {
        let mut rows = Vec::with_capacity(self.view_rows);
        let mut row = 0usize;
        'items: for (idx, item) in self.items.iter().enumerate() {
            let heading = item.heading.iter().cloned().map(PickerRow::Heading);
            let body = std::iter::once_with(|| PickerRow::Item {
                idx,
                text: item.text.clone(),
                mark: item.mark.clone(),
                trailing: item.trailing.clone(),
                selected: idx == self.cursor,
                font: item.font,
            });
            for r in heading.chain(body) {
                if row >= self.scroll + self.view_rows {
                    break 'items;
                }
                if row >= self.scroll {
                    rows.push(r);
                }
                row += 1;
            }
        }
        let count = match self.kind {
            PickerKind::Goto => "%".to_owned(),
            PickerKind::Fonts => String::new(),
            PickerKind::Search if self.query.trim().is_empty() => String::new(),
            _ if self.items.is_empty() => "0".to_owned(),
            _ => format!("{}/{}", self.cursor + 1, self.items.len()),
        };
        PickerView {
            kind: self.kind,
            query: self.query.clone(),
            count,
            rows,
        }
    }

    pub fn max_rows_for(rows: u16) -> usize {
        rows.saturating_sub(8).clamp(1, 18) as usize
    }
}

#[derive(Debug, Default, Clone)]
pub struct PickerHits {
    pub outer: OverlayRect,
    pub rows: Vec<(u16, usize)>,
    pub caret: (u16, u16),
}

impl PickerHits {
    pub fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        self.outer
            .contains(col, row)
            .then(|| self.rows.iter().find(|(y, _)| *y == row).map(|(_, i)| *i))
            .flatten()
    }
}

pub fn paint_picker(
    grid: &mut CellGrid,
    view: &PickerView,
    policy: &WidthPolicy,
    palette: &Palette,
) -> PickerHits {
    let (cols, rows) = (grid.cols(), grid.rows());
    let want_w = if view.kind == PickerKind::Goto {
        24
    } else {
        76
    };
    let w = want_w.min(cols.saturating_sub(2)).max(cols.min(20));
    let list_h = view.rows.len() as u16;
    let h = (list_h + if list_h > 0 { 4 } else { 3 }).min(rows);
    let rect = OverlayRect {
        x: (cols - w) / 2,
        y: ((rows - h) / 2).min(rows / 6),
        w,
        h,
    };
    let bg = palette.surface_elevated_bg;
    let text = palette.text_on(bg);
    let muted = palette.muted_on(bg);
    grid.fill_rect(rect.x, rect.y, rect.w, rect.h, text);

    let x = rect.x + 3;
    let inner_w = rect.w.saturating_sub(6);
    let input_y = rect.y + 1;
    let count_w = policy.str_width(&view.count) as u16;
    grid.put_str(
        (x + inner_w).saturating_sub(count_w),
        input_y,
        count_w,
        &view.count,
        policy,
        muted,
    );
    let query_w = inner_w.saturating_sub(count_w + 2);
    let shown = tail_to_width(&view.query, query_w, policy);
    let used = grid.put_str(x, input_y, query_w, shown, policy, text);
    let caret = (x + used, input_y);
    let mut caret_style = text;
    if palette.surface_reverse {
        caret_style.attrs = CellAttrs::NONE;
    } else {
        caret_style.attrs = caret_style.attrs.union(CellAttrs::REVERSE);
    }
    grid.put_grapheme(caret.0, caret.1, " ", 1, caret_style);

    let mut hits = PickerHits {
        outer: rect,
        rows: Vec::new(),
        caret,
    };
    for (i, row) in view.rows.iter().enumerate() {
        let y = rect.y + 3 + i as u16;
        if y >= rect.y + rect.h {
            break;
        }
        match row {
            PickerRow::Heading(title) => {
                let t = truncate_to_width(title, inner_w, policy);
                grid.put_str(x, y, inner_w, &t, policy, muted);
            }
            PickerRow::Item {
                idx,
                text: body,
                mark,
                trailing,
                selected,
                ..
            } => {
                let base = if *selected {
                    let cs = palette.cursor_style();
                    grid.fill_rect(rect.x, y, rect.w, 1, cs);
                    cs
                } else {
                    text
                };
                let trail_w = policy.str_width(trailing) as u16;
                let body_w = inner_w.saturating_sub(trail_w + u16::from(trail_w > 0) * 2);
                let shown = truncate_to_width(body, body_w, policy);
                let mut cx = x;
                for (off, g) in shown.grapheme_indices(true) {
                    let mut st = base;
                    if mark.contains(&off) {
                        st.attrs = st.attrs.union(CellAttrs::BOLD).union(CellAttrs::UNDERLINE);
                    }
                    let gw = policy.grapheme_width(g).max(1);
                    grid.put_grapheme(cx, y, g, gw, st);
                    cx += gw as u16;
                }
                let mut trail_style = if *selected { base } else { muted };
                trail_style.fg = muted.fg;
                grid.put_str(
                    (x + inner_w).saturating_sub(trail_w),
                    y,
                    trail_w,
                    trailing,
                    policy,
                    trail_style,
                );
                hits.rows.push((y, *idx));
            }
        }
    }
    hits
}

/// The longest suffix of `s` that fits, so the caret stays in view while typing.
fn tail_to_width<'a>(s: &'a str, max: u16, policy: &WidthPolicy) -> &'a str {
    let mut used = 0u16;
    let mut start = s.len();
    for (i, g) in s.grapheme_indices(true).rev() {
        used += policy.grapheme_width(g).max(1) as u16;
        if used > max {
            break;
        }
        start = i;
    }
    &s[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: usize) -> Vec<PickerItem> {
        (0..n)
            .map(|i| PickerItem {
                heading: (i % 5 == 0).then(|| format!("H{i}")),
                text: format!("item {i}"),
                ..Default::default()
            })
            .collect()
    }

    fn selected_visible(p: &PickerState) -> bool {
        p.view()
            .rows
            .iter()
            .any(|r| matches!(r, PickerRow::Item { selected: true, .. }))
    }

    #[test]
    fn cursor_stays_visible_through_headings_in_both_directions() {
        let mut p = PickerState::new(PickerKind::Search);
        p.set_view_rows(6);
        p.set_items(items(40), 17);
        assert!(selected_visible(&p));
        while p.move_cursor(1) == PickerEvent::Moved {
            assert!(selected_visible(&p));
        }
        assert_eq!(p.cursor, 39);
        while p.move_cursor(-1) == PickerEvent::Moved {
            assert!(selected_visible(&p));
        }
        assert_eq!(p.view().rows[0], PickerRow::Heading("H0".into()));
    }

    #[test]
    fn goto_accepts_digits_only_and_backspace_on_empty_cancels() {
        let mut p = PickerState::new(PickerKind::Goto);
        assert_eq!(
            p.handle_key(KeyEvent::from(KeyCode::Char('x'))),
            PickerEvent::None
        );
        p.handle_key(KeyEvent::from(KeyCode::Char('4')));
        assert_eq!(p.query, "4");
        p.handle_key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(
            p.handle_key(KeyEvent::from(KeyCode::Backspace)),
            PickerEvent::Cancel
        );
    }
}
