use std::io;

use crate::doc::ChapterDoc;
use crate::layout::is_cjk_char;
use crate::term::clipboard::ClipboardSink;
use crate::viewport::ChapterWindow;

pub const AUTO_COPY_ON_SELECT: bool = true;

#[inline]
pub const fn auto_copy_on_select() -> bool {
    AUTO_COPY_ON_SELECT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    Cleared,
    Selected { copied: bool },
}

pub fn handle_selection_mouse_up(
    selection: &mut Option<Selection>,
    pending_multi_click: &mut bool,
    auto_copy: bool,
    window: &mut ChapterWindow,
    clipboard: &mut dyn ClipboardSink,
) -> io::Result<ReleaseOutcome> {
    let should_copy = if let Some(sel) = selection.as_mut() {
        if sel.dragging {
            *pending_multi_click = false;
            if !sel.finish_drag() {
                *selection = None;
                return Ok(ReleaseOutcome::Cleared);
            }
            true
        } else if *pending_multi_click {
            *pending_multi_click = false;
            true
        } else {
            return Ok(ReleaseOutcome::Selected { copied: false });
        }
    } else {
        *pending_multi_click = false;
        return Ok(ReleaseOutcome::Cleared);
    };

    let mut copied = false;
    if should_copy
        && auto_copy
        && let Some(sel) = *selection
    {
        let text = sel.extract_text(window);
        if !text.is_empty() {
            clipboard.copy(&text)?;
            copied = true;
        }
    }
    Ok(ReleaseOutcome::Selected { copied })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogicalPos {
    pub chapter: usize,
    pub byte_offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    anchor_start: LogicalPos,
    anchor_end: LogicalPos,
    head_start: LogicalPos,
    head_end: LogicalPos,
    pub dragging: bool,
}

impl Selection {
    pub fn start_drag(chapter: usize, byte_start: u32, byte_end: u32) -> Self {
        let a_start = LogicalPos {
            chapter,
            byte_offset: byte_start,
        };
        let a_end = LogicalPos {
            chapter,
            byte_offset: byte_end,
        };
        Self {
            anchor_start: a_start,
            anchor_end: a_end,
            head_start: a_start,
            head_end: a_end,
            dragging: true,
        }
    }

    pub fn from_range(chapter: usize, start_byte: u32, end_byte: u32) -> Self {
        let s = LogicalPos {
            chapter,
            byte_offset: start_byte,
        };
        let e = LogicalPos {
            chapter,
            byte_offset: end_byte,
        };
        Self {
            anchor_start: s,
            anchor_end: s,
            head_start: e,
            head_end: e,
            dragging: false,
        }
    }

    pub fn update_drag(&mut self, chapter: usize, byte_start: u32, byte_end: u32) {
        self.head_start = LogicalPos {
            chapter,
            byte_offset: byte_start,
        };
        self.head_end = LogicalPos {
            chapter,
            byte_offset: byte_end,
        };
    }

    pub fn finish_drag(&mut self) -> bool {
        self.dragging = false;
        !(self.anchor_start == self.head_start && self.anchor_end == self.head_end)
    }

    #[inline]
    pub fn bounds(&self) -> (LogicalPos, LogicalPos) {
        let start = self.anchor_start.min(self.head_start);
        let end = self.anchor_end.max(self.head_end);
        (start, end)
    }

    #[inline]
    pub fn contains_span(&self, chapter: usize, byte_start: u32, byte_end: u32) -> bool {
        let (start, end) = self.bounds();
        let sp_start = LogicalPos {
            chapter,
            byte_offset: byte_start,
        };
        let sp_end = LogicalPos {
            chapter,
            byte_offset: byte_end,
        };
        sp_start < end && sp_end > start
    }

    pub fn extract_text(&self, window: &mut ChapterWindow) -> String {
        let (start, end) = self.bounds();
        if start >= end {
            return String::new();
        }
        let mut out = String::new();
        let mut first_block = true;

        for ch in start.chapter..=end.chapter {
            let Ok((doc, _)) = window.get_doc(ch) else {
                continue;
            };
            let ch_start = if ch == start.chapter {
                start.byte_offset
            } else {
                0
            };
            let ch_end = if ch == end.chapter {
                end.byte_offset
            } else {
                doc.text.len() as u32
            };

            for blk in &doc.blocks {
                let b_start = blk.text_range.start.max(ch_start);
                let b_end = blk.text_range.end.min(ch_end);
                if b_start < b_end {
                    if !first_block {
                        out.push_str("\n\n");
                    }
                    first_block = false;
                    let s = floor_char_boundary(&doc.text, b_start as usize);
                    let e = ceil_char_boundary(&doc.text, b_end as usize);
                    if s < e {
                        out.push_str(&doc.text[s..e]);
                    }
                }
            }
        }
        out
    }
}

pub fn word_bounds_at(
    doc: &ChapterDoc,
    block_idx: u32,
    byte_start: u32,
    byte_end: u32,
) -> (u32, u32) {
    let Some(block) = doc.blocks.get(block_idx as usize) else {
        return (byte_start, byte_end);
    };
    let b_start = block.text_range.start as usize;
    let b_end = block.text_range.end as usize;
    let text = &doc.text[b_start..b_end];
    let rel = (byte_start as usize).saturating_sub(b_start);
    let Some(ch) = text.get(rel..).and_then(|s| s.chars().next()) else {
        return (byte_start, byte_end);
    };

    let cls = char_word_class(ch);
    if cls == WordClass::Other {
        return (byte_start, byte_end);
    }

    let mut left = rel;
    for (i, c) in text[..rel].char_indices().rev() {
        if char_word_class(c) == cls {
            left = i;
        } else {
            break;
        }
    }

    let mut right = rel + ch.len_utf8();
    for (i, c) in text[right..].char_indices() {
        if char_word_class(c) == cls {
            right = rel + ch.len_utf8() + i + c.len_utf8();
        } else {
            break;
        }
    }

    ((b_start + left) as u32, (b_start + right) as u32)
}

/// Sentence ranges of a block, in document bytes. Closing quotes stay with their sentence.
pub fn sentence_ranges(doc: &ChapterDoc, block_idx: usize) -> Vec<(u32, u32)> {
    let Some(block) = doc.blocks.get(block_idx) else {
        return Vec::new();
    };
    let base = block.text_range.start;
    let text = doc.block_text(block_idx);
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut push = |from: usize, to: usize| {
        let seg = &text[from..to];
        let lead = seg.len() - seg.trim_start().len();
        let len = seg.trim().len();
        if len > 0 {
            let s = base + (from + lead) as u32;
            out.push((s, s + len as u32));
        }
    };
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let mut end = i + c.len_utf8();
        let ends = match c {
            '。' | '！' | '？' | '；' | '…' | '\n' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|(_, n)| {
                n.is_whitespace() || matches!(n, '"' | '\'' | ')' | '”' | '’')
            }),
            _ => false,
        };
        if !ends {
            continue;
        }
        while let Some(&(j, n)) = chars.peek() {
            if !matches!(
                n,
                '。' | '！'
                    | '？'
                    | '…'
                    | '”'
                    | '’'
                    | '」'
                    | '』'
                    | '）'
                    | '》'
                    | '"'
                    | '\''
                    | ')'
            ) {
                break;
            }
            end = j + n.len_utf8();
            chars.next();
        }
        push(start, end);
        start = end;
    }
    push(start, text.len());
    out
}

pub fn paragraph_bounds(doc: &ChapterDoc, block_idx: u32) -> Option<(u32, u32)> {
    let block = doc.blocks.get(block_idx as usize)?;
    if block.text_range.start < block.text_range.end {
        Some((block.text_range.start, block.text_range.end))
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    AsciiWord,
    CjkWord,
    Other,
}

fn char_word_class(c: char) -> WordClass {
    if c.is_ascii_alphanumeric() || c == '_' {
        WordClass::AsciiWord
    } else if is_cjk_char(c) && !is_cjk_punct(c) {
        WordClass::CjkWord
    } else {
        WordClass::Other
    }
}

fn is_cjk_punct(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x3000..=0x303F | 0xFF00..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::EpubBook;
    use crate::epub::test_support::write_epub2_ncx;
    use crate::layout::{WidthPolicy, layout_chapter};
    use tempfile::TempDir;

    #[test]
    fn drag_selection_across_wrapped_lines_strips_soft_wraps_and_handles_wide_halves() {
        let tmp = TempDir::new().unwrap();
        let path = write_epub2_ncx(tmp.path(), "sel.epub");
        let book = EpubBook::open(&path).unwrap();
        let mut win = ChapterWindow::new(book);
        let policy = WidthPolicy::narrow();

        let (doc, _) = win.get_doc(0).unwrap();
        let laid = layout_chapter(&doc, 16, &policy);

        let line_a = laid.line_for_anchor(1, doc.blocks[1].text_range.start);
        let line_b = line_a + 1;

        let h_start = laid.hit_test(line_a, 5).unwrap();
        assert_eq!(
            &doc.text[h_start.byte_start as usize..h_start.byte_end as usize],
            "\u{4E2D}"
        );

        let cells_b = laid.line_cells(line_b);
        let target_b = cells_b[cells_b.len() / 2];
        let h_end = laid.hit_test(line_b, target_b.col).unwrap();

        let mut sel = Selection::start_drag(0, h_start.byte_start, h_start.byte_end);
        sel.update_drag(0, h_end.byte_start, h_end.byte_end);
        assert!(sel.finish_drag());

        let copied = sel.extract_text(&mut win);
        assert!(
            !copied.contains('\n'),
            "soft wrap leaked into copy: {copied:?}"
        );
        assert!(copied.starts_with("\u{4E2D}"));

        let of_pos = doc.text.find("of").unwrap() as u32;
        let (ws, we) = word_bounds_at(&doc, 1, of_pos, of_pos + 1);
        assert_eq!(&doc.text[ws as usize..we as usize], "of");

        let (ps, pe) = paragraph_bounds(&doc, 1).unwrap();
        assert_eq!(&doc.text[ps as usize..pe as usize], doc.block_text(1));
    }

    #[derive(Default)]
    struct MockClipboard {
        entries: Vec<String>,
    }

    impl ClipboardSink for MockClipboard {
        fn copy(&mut self, text: &str) -> io::Result<()> {
            self.entries.push(text.to_owned());
            Ok(())
        }
    }

    #[test]
    fn sentences_keep_closing_quotes_and_do_not_split_decimals() {
        let html =
            "<html><body><p>他说：“走吧。”然后走了！增长 3.5 倍。Done. Next</p></body></html>";
        let doc = crate::doc::html::parse_chapter_html(
            0,
            "",
            "",
            html.as_bytes(),
            &crate::doc::css::CssSheet::new(),
        );
        let got: Vec<&str> = sentence_ranges(&doc, 0)
            .into_iter()
            .map(|(s, e)| &doc.text[s as usize..e as usize])
            .collect();
        assert_eq!(
            got,
            [
                "他说：“走吧。”",
                "然后走了！",
                "增长 3.5 倍。",
                "Done.",
                "Next"
            ]
        );
    }

    #[test]
    fn auto_copy_on_select_copies_on_drag_double_and_triple_click_release() {
        let tmp = TempDir::new().unwrap();
        let path = write_epub2_ncx(tmp.path(), "autocopy.epub");
        let book = EpubBook::open(&path).unwrap();
        let mut win = ChapterWindow::new(book);
        let policy = WidthPolicy::narrow();
        let (doc, _) = win.get_doc(0).unwrap();
        let laid = layout_chapter(&doc, 16, &policy);

        let mut clip = MockClipboard::default();
        let mut pending_multi = false;

        let line_a = laid.line_for_anchor(1, doc.blocks[1].text_range.start);
        let h_start = laid.hit_test(line_a, 4).unwrap();
        let mut sel = Some(Selection::start_drag(
            0,
            h_start.byte_start,
            h_start.byte_end,
        ));
        let out_click = handle_selection_mouse_up(
            &mut sel,
            &mut pending_multi,
            auto_copy_on_select(),
            &mut win,
            &mut clip,
        )
        .unwrap();
        assert_eq!(out_click, ReleaseOutcome::Cleared);
        assert!(sel.is_none());
        assert!(clip.entries.is_empty());

        let line_b = line_a + 1;
        let last_b = *laid.line_cells(line_b).last().unwrap();
        let mut drag = Selection::start_drag(0, h_start.byte_start, h_start.byte_end);
        drag.update_drag(0, last_b.byte_start, last_b.byte_end());
        sel = Some(drag);
        let out_drag =
            handle_selection_mouse_up(&mut sel, &mut pending_multi, true, &mut win, &mut clip)
                .unwrap();
        assert_eq!(out_drag, ReleaseOutcome::Selected { copied: true });
        assert!(sel.is_some());
        assert_eq!(clip.entries.len(), 1);
        assert!(!clip.entries[0].contains('\n'));
        assert!(clip.entries[0].starts_with("\u{4E2D}\u{6587}"));

        let of_pos = doc.text.find("of").unwrap() as u32;
        let (ws, we) = word_bounds_at(&doc, 1, of_pos, of_pos + 1);
        sel = Some(Selection::from_range(0, ws, we));
        pending_multi = true;
        let out_word =
            handle_selection_mouse_up(&mut sel, &mut pending_multi, true, &mut win, &mut clip)
                .unwrap();
        assert_eq!(out_word, ReleaseOutcome::Selected { copied: true });
        assert!(!pending_multi);
        assert_eq!(clip.entries.last().map(String::as_str), Some("of"));

        let (ps, pe) = paragraph_bounds(&doc, 1).unwrap();
        sel = Some(Selection::from_range(0, ps, pe));
        pending_multi = true;
        let out_para =
            handle_selection_mouse_up(&mut sel, &mut pending_multi, true, &mut win, &mut clip)
                .unwrap();
        assert_eq!(out_para, ReleaseOutcome::Selected { copied: true });
        assert_eq!(
            clip.entries.last().map(String::as_str),
            Some(doc.block_text(1))
        );

        let before_len = clip.entries.len();
        sel = Some(Selection::from_range(0, ws, we));
        pending_multi = true;
        let out_off =
            handle_selection_mouse_up(&mut sel, &mut pending_multi, false, &mut win, &mut clip)
                .unwrap();
        assert_eq!(out_off, ReleaseOutcome::Selected { copied: false });
        assert!(sel.is_some());
        assert_eq!(clip.entries.len(), before_len);
    }
}
