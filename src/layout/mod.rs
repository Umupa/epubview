pub mod width;
pub mod wrap;

use std::ops::Range;

use crate::doc::{ChapterDoc, StyleFlags};
pub use width::{
    AmbiguousWidthOption, WidthPolicy, contains_cjk, is_cjk_char, sanitize_nfc, sanitize_nfc_cow,
};
pub use wrap::{
    is_cjk_letter, is_no_line_end, is_no_line_start, layout_chapter, layout_chapter_with_config,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSpan {
    pub col: u16,
    pub width: u8,
    pub byte_start: u32,
    pub byte_len: u16,
    pub style: StyleFlags,
}

impl CellSpan {
    #[inline]
    pub fn byte_end(self) -> u32 {
        self.byte_start + self.byte_len as u32
    }

    #[inline]
    pub fn text(self, doc: &ChapterDoc) -> &str {
        &doc.text[self.byte_start as usize..self.byte_end() as usize]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinePrefix {
    None,
    Indent(u16),
    QuoteBar,
    ListMarker { indent_cols: u16, marker: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualLineKind {
    Text,
    Blank,
    Rule,
}

#[derive(Debug, Clone)]
pub struct VisualLine {
    pub block_idx: u32,
    pub byte_range: Range<u32>,
    pub cells: Range<u32>,
    pub prefix_cols: u16,
    pub prefix: LinePrefix,
    pub kind: VisualLineKind,
    pub is_heading: bool,
    pub is_quote: bool,
    pub is_code: bool,
    pub is_placeholder: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitResult {
    pub block_idx: u32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub span_col: u16,
    pub span_width: u8,
}

#[derive(Debug, Clone)]
pub struct LaidOutChapter {
    pub chapter_idx: usize,
    pub width: u16,
    pub policy_sig: u64,
    pub config_sig: u64,
    pub lines: Vec<VisualLine>,
    pub cells: Vec<CellSpan>,
}

impl LaidOutChapter {
    #[inline]
    pub fn line_cells(&self, line_idx: usize) -> &[CellSpan] {
        let r = &self.lines[line_idx].cells;
        &self.cells[r.start as usize..r.end as usize]
    }

    pub fn line_text(&self, doc: &ChapterDoc, line_idx: usize) -> String {
        let mut s = String::new();
        for span in self.line_cells(line_idx) {
            s.push_str(span.text(doc));
        }
        s
    }

    pub fn anchor_at_line(&self, line_idx: usize) -> (u32, u32) {
        if self.lines.is_empty() {
            return (0, 0);
        }
        let idx = line_idx.min(self.lines.len() - 1);
        let line = &self.lines[idx];
        if line.kind == VisualLineKind::Blank {
            for next in &self.lines[idx..] {
                if next.kind == VisualLineKind::Text {
                    return (next.block_idx, next.byte_range.start);
                }
            }
        }
        (line.block_idx, line.byte_range.start)
    }

    pub fn line_for_anchor(&self, block_idx: u32, byte_offset: u32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let first_in_block = self.lines.partition_point(|l| l.block_idx < block_idx);
        if first_in_block >= self.lines.len() {
            return self.lines.len() - 1;
        }

        let mut end_of_block = first_in_block;
        while end_of_block < self.lines.len() && self.lines[end_of_block].block_idx == block_idx {
            end_of_block += 1;
        }

        let slice = &self.lines[first_in_block..end_of_block];
        let mut best_text_line: Option<usize> = None;
        for (offset, line) in slice.iter().enumerate() {
            if line.kind == VisualLineKind::Blank {
                continue;
            }
            if best_text_line.is_none() {
                best_text_line = Some(first_in_block + offset);
            }
            if byte_offset >= line.byte_range.start && byte_offset < line.byte_range.end {
                return first_in_block + offset;
            }
            if byte_offset >= line.byte_range.start {
                best_text_line = Some(first_in_block + offset);
            }
        }
        best_text_line.unwrap_or(first_in_block)
    }

    pub fn hit_test(&self, line_idx: usize, rel_col: u16) -> Option<HitResult> {
        let line = self.lines.get(line_idx)?;
        let spans = self.line_cells(line_idx);
        if spans.is_empty() {
            return None;
        }
        let pos = spans.partition_point(|s| s.col <= rel_col);
        if pos == 0 {
            return None;
        }
        let span = spans[pos - 1];
        if rel_col < span.col + span.width as u16 {
            Some(HitResult {
                block_idx: line.block_idx,
                byte_start: span.byte_start,
                byte_end: span.byte_end(),
                span_col: span.col,
                span_width: span.width,
            })
        } else {
            None
        }
    }

    pub fn hit_test_clamped(&self, line_idx: usize, rel_col: u16) -> Option<HitResult> {
        let line = self.lines.get(line_idx)?;
        let spans = self.line_cells(line_idx);
        if spans.is_empty() {
            return None;
        }
        if let Some(exact) = self.hit_test(line_idx, rel_col) {
            return Some(exact);
        }
        let span = if rel_col < spans[0].col {
            spans[0]
        } else {
            *spans.last().unwrap()
        };
        Some(HitResult {
            block_idx: line.block_idx,
            byte_start: span.byte_start,
            byte_end: span.byte_end(),
            span_col: span.col,
            span_width: span.width,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::css::CssSheet;
    use crate::doc::html::parse_chapter_html;

    #[test]
    fn cjk_kinsoku_and_inseparable_dashes_ellipses_across_widths() {
        let html = concat!(
            "<html><body><p>",
            "\u{90A3}\u{662F}\u{4EBA}\u{7C7B}\u{7B2C}\u{4E00}\u{6B21}\u{8BD5}\u{56FE}\u{5411}\u{5B87}\u{5B99}\u{6DF1}\u{5904}\u{53D1}\u{51FA}\u{6E05}\u{6670}\u{58F0}\u{97F3}",
            "\u{2014}\u{2014}",
            "\u{5C3D}\u{7BA1}\u{5F53}\u{65F6}\u{6CA1}\u{6709}\u{4E00}\u{4E2A}\u{4EBA}\u{80FD}\u{9884}\u{6599}\u{5230}\u{FF0C}\u{8FD9}\u{675F}\u{7535}\u{6CE2}\u{5C06}\u{5728}\u{56DB}\u{5E74}\u{540E}\u{6536}\u{5230}\u{56DE}\u{97F3}",
            "\u{2026}\u{2026}",
            "\u{201C}\u{771F}\u{7684}\u{5417}\u{FF1F}\u{201D}\u{FF08}\u{662F}\u{7684}\u{FF01}\u{FF09}\u{300A}\u{4E09}\u{4F53}\u{300B}\u{662F}\u{4E00}\u{90E8}\u{5C0F}\u{8BF4}\u{FF0C}\u{5305}\u{542B} English words \u{548C} 2026\u{3002}",
            "</p></body></html>"
        )
        .as_bytes();
        let doc = parse_chapter_html(0, "Test", "", html, &CssSheet::new());

        for policy in [
            WidthPolicy::narrow(),
            WidthPolicy::wide(),
            WidthPolicy::new(1, vec![('—', 2), ('…', 2), ('“', 1), ('”', 1)]),
        ] {
            for width in [16u16, 20, 25, 31, 40, 53, 72] {
                let laid = layout_chapter(&doc, width, &policy);
                assert!(!laid.lines.is_empty());

                for idx in 0..laid.lines.len() {
                    let spans = laid.line_cells(idx);
                    if spans.is_empty() {
                        continue;
                    }
                    let last = spans.last().unwrap();
                    assert!(
                        last.col + last.width as u16 <= width,
                        "overflow at width={width}: col={} w={}",
                        last.col,
                        last.width
                    );

                    let text = laid.line_text(&doc, idx);
                    let first_ch = text.chars().next().unwrap();
                    let last_ch = text.chars().next_back().unwrap();

                    assert!(
                        !is_no_line_start(first_ch),
                        "line-start kinsoku violation at width={width} line='{text}'"
                    );
                    assert!(
                        !is_no_line_end(last_ch),
                        "line-end kinsoku violation at width={width} line='{text}'"
                    );
                    if last_ch == '—' {
                        assert!(
                            text.ends_with("——"),
                            "split em-dash at width={width} line='{text}'"
                        );
                    }
                    if last_ch == '…' {
                        assert!(
                            text.ends_with("……"),
                            "split ellipsis at width={width} line='{text}'"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn anchor_roundtrip_across_different_widths() {
        let html = br#"<html><body>
            <h1>Chapter 1</h1>
            <p>The first paragraph contains plenty of words and punctuation to verify that repeatedly reflowing across narrow and wide widths restores the exact logical reading anchor without jumping.</p>
            <p>Designing microservices platforms with NATS requires careful thinking about subjects, JetStream streams, and consumer acknowledgements.</p>
            <p>The closing paragraph verifies multi-paragraph anchor stability across all target column widths.</p>
        </body></html>"#;
        let doc = parse_chapter_html(0, "Chapter 1", "", html, &CssSheet::new());
        let policy = WidthPolicy::narrow();

        let l72 = layout_chapter(&doc, 72, &policy);
        let l30 = layout_chapter(&doc, 30, &policy);
        let l100 = layout_chapter(&doc, 100, &policy);

        for (line_idx, line) in l72.lines.iter().enumerate() {
            if line.kind != VisualLineKind::Text {
                continue;
            }
            let (blk, off) = l72.anchor_at_line(line_idx);
            let idx30 = l30.line_for_anchor(blk, off);
            let target30 = &l30.lines[idx30];
            assert_eq!(target30.block_idx, blk);
            assert!(
                off >= target30.byte_range.start && off < target30.byte_range.end,
                "anchor ({blk},{off}) not inside width=30 line {:?}",
                target30.byte_range
            );
            let idx100 = l100.line_for_anchor(blk, off);
            assert_eq!(l100.lines[idx100].block_idx, blk);
            let idx72_back = l72.line_for_anchor(blk, off);
            assert_eq!(idx72_back, line_idx);
        }
    }

    #[test]
    fn hit_test_matches_both_halves_of_double_width_chars() {
        let html =
            "<html><body><p>\u{4E2D}A\u{6587}\u{201C}\u{6D4B}\u{201D}</p></body></html>".as_bytes();
        let doc = parse_chapter_html(0, "", "", html, &CssSheet::new());
        let policy = WidthPolicy::narrow();
        let laid = layout_chapter(&doc, 40, &policy);

        let h0 = laid.hit_test(0, 0).unwrap();
        let h1 = laid.hit_test(0, 1).unwrap();
        assert_eq!(h0, h1);
        assert_eq!(
            &doc.text[h0.byte_start as usize..h0.byte_end as usize],
            "\u{4E2D}"
        );

        let h2 = laid.hit_test(0, 2).unwrap();
        assert_eq!(&doc.text[h2.byte_start as usize..h2.byte_end as usize], "A");

        let h3 = laid.hit_test(0, 3).unwrap();
        let h4 = laid.hit_test(0, 4).unwrap();
        assert_eq!(h3, h4);
        assert_eq!(
            &doc.text[h3.byte_start as usize..h3.byte_end as usize],
            "\u{6587}"
        );

        let h5 = laid.hit_test(0, 5).unwrap();
        assert_eq!(
            &doc.text[h5.byte_start as usize..h5.byte_end as usize],
            "\u{201C}"
        );

        let h6 = laid.hit_test(0, 6).unwrap();
        let h7 = laid.hit_test(0, 7).unwrap();
        assert_eq!(h6, h7);
        assert_eq!(
            &doc.text[h6.byte_start as usize..h6.byte_end as usize],
            "\u{6D4B}"
        );

        assert!(laid.hit_test(0, 20).is_none());
        let clamped = laid.hit_test_clamped(0, 20).unwrap();
        assert_eq!(
            &doc.text[clamped.byte_start as usize..clamped.byte_end as usize],
            "\u{201D}"
        );
    }

    #[test]
    fn justify_aligns_right_edge_without_spaces_between_hanzi() {
        use crate::settings::{CjkLetterSpacing, LayoutConfig, LineSpacing};

        let cjk_html = concat!(
            "<html><body><p>",
            "\u{8FD9}\u{672C}\u{4E66}\u{8BB2}\u{7684}\u{662F}\u{6211}\u{4EEC}\u{56FD}\u{5BB6}\u{7684}\u{7ECF}\u{6D4E}\u{6545}\u{4E8B}\u{FF0C}\u{5176}\u{4E2D}\u{6709}\u{8BA9}\u{6211}\u{4EEC}\u{9A84}\u{50B2}\u{7684}\u{7E41}\u{534E}\u{FF0C}\u{4E5F}\u{6709}\u{8BA9}\u{6211}\u{4EEC}\u{68A6}\u{788E}\u{7684}\u{623F}\u{4EF7}\u{3002}",
            "\u{8FD9}\u{672C}\u{4E66}\u{5199}\u{7ED9}\u{5BF9}\u{7ECF}\u{6D4E}\u{8BDD}\u{9898}\u{611F}\u{5174}\u{8DA3}\u{7684}\u{8BFB}\u{8005}\u{FF0C}\u{5E0C}\u{671B}\u{80FD}\u{5E2E}\u{4ED6}\u{4EEC}\u{7406}\u{89E3}\u{8EAB}\u{8FB9}\u{7684}\u{4E16}\u{754C}\u{FF0C}\u{4ECE}\u{65B0}\u{95FB}\u{4E0E}2026\u{6570}\u{636E}\u{4E2D}\u{770B}\u{51FA}\u{95E8}\u{9053}\u{3002}",
            "</p></body></html>"
        )
        .as_bytes();
        let doc = parse_chapter_html(0, "", "", cjk_html, &CssSheet::new());
        let policy = WidthPolicy::narrow();

        let cfg = LayoutConfig {
            line_spacing: LineSpacing::Compact,
            paragraph_spacing: 1,
            first_line_indent: true,
            justify: true,
            cjk_letter_spacing: CjkLetterSpacing::Normal,
            css_indent_only: false,
        };
        let laid = layout_chapter_with_config(&doc, 40, &policy, cfg);
        assert!(laid.lines.len() >= 3);

        for i in 0..laid.lines.len() {
            let spans = laid.line_cells(i);
            for w in spans.windows(2) {
                let a = w[0].text(&doc).chars().next().unwrap();
                let b = w[1].text(&doc).chars().next().unwrap();
                if is_cjk_letter(a) && is_cjk_letter(b) {
                    assert_eq!(
                        w[1].col,
                        w[0].col + w[0].width as u16,
                        "illegal space inserted between Hanzi '{a}' and '{b}' on line {i}"
                    );
                }
            }
        }

        let en_html = r#"<html><body>
            <p>Designing microservices platforms with NATS requires careful thinking about subjects, JetStream streams, and consumer acknowledgements in production systems.</p>
        </body></html>"#
            .as_bytes();
        let en_doc = parse_chapter_html(0, "", "", en_html, &CssSheet::new());
        let en_cfg = LayoutConfig {
            first_line_indent: false,
            justify: true,
            ..cfg
        };
        let en_laid = layout_chapter_with_config(&en_doc, 40, &policy, en_cfg);
        assert!(en_laid.lines.len() >= 3);
        for i in 0..en_laid.lines.len() - 1 {
            let last = en_laid.line_cells(i).last().unwrap();
            assert_eq!(
                last.col + last.width as u16,
                40,
                "English justified line {i} did not reach right edge 40: '{}'",
                en_laid.line_text(&en_doc, i)
            );
        }
    }

    #[test]
    fn layout_options_line_spacing_para_spacing_indent_and_cjk_letter_spacing() {
        use crate::settings::{CjkLetterSpacing, LayoutConfig, LineSpacing};

        let html = concat!(
            "<html><body>",
            "<p>\u{7B2C}\u{4E00}\u{6BB5}\u{5F88}\u{957F}\u{7684}\u{4E2D}\u{6587}\u{5185}\u{5BB9}\u{7528}\u{6765}\u{6D4B}\u{8BD5}\u{81EA}\u{52A8}\u{6362}\u{884C}\u{4E0E}\u{884C}\u{95F4}\u{8DDD}\u{4EE5}\u{53CA}\u{5B57}\u{95F4}\u{8DDD}\u{8BBE}\u{7F6E}\u{662F}\u{5426}\u{751F}\u{6548}\u{3002}</p>",
            "<p>\u{7B2C}\u{4E8C}\u{6BB5}\u{5185}\u{5BB9}\u{7528}\u{4E8E}\u{9A8C}\u{8BC1}\u{6BB5}\u{95F4}\u{8DDD}\u{4E0E}\u{9996}\u{884C}\u{7F29}\u{8FDB}\u{5F00}\u{5173}\u{3002}</p>",
            "</body></html>"
        )
        .as_bytes();
        let doc = parse_chapter_html(0, "", "", html, &CssSheet::new());
        let policy = WidthPolicy::narrow();

        let l0 = layout_chapter_with_config(
            &doc,
            24,
            &policy,
            LayoutConfig {
                line_spacing: LineSpacing::Compact,
                paragraph_spacing: 0,
                first_line_indent: false,
                justify: false,
                cjk_letter_spacing: CjkLetterSpacing::Normal,
                css_indent_only: false,
            },
        );
        assert!(l0.lines.iter().all(|l| l.kind != VisualLineKind::Blank));
        assert_eq!(l0.lines[0].prefix_cols, 0);

        let l2 = layout_chapter_with_config(
            &doc,
            24,
            &policy,
            LayoutConfig {
                line_spacing: LineSpacing::Compact,
                paragraph_spacing: 2,
                first_line_indent: true,
                justify: false,
                cjk_letter_spacing: CjkLetterSpacing::Normal,
                css_indent_only: false,
            },
        );
        let blanks_between = l2
            .lines
            .iter()
            .filter(|l| l.kind == VisualLineKind::Blank)
            .count();
        assert_eq!(blanks_between, 2);
        assert_eq!(l2.lines[0].prefix_cols, 4);

        let l_relaxed = layout_chapter_with_config(
            &doc,
            24,
            &policy,
            LayoutConfig {
                line_spacing: LineSpacing::Relaxed,
                paragraph_spacing: 1,
                first_line_indent: false,
                justify: false,
                cjk_letter_spacing: CjkLetterSpacing::Normal,
                css_indent_only: false,
            },
        );
        assert!(l_relaxed.lines.len() > l0.lines.len() * 2 - 2);

        let l_wide = layout_chapter_with_config(
            &doc,
            24,
            &policy,
            LayoutConfig {
                line_spacing: LineSpacing::Compact,
                paragraph_spacing: 0,
                first_line_indent: false,
                justify: false,
                cjk_letter_spacing: CjkLetterSpacing::Wide,
                css_indent_only: false,
            },
        );
        let first_spans = l_wide.line_cells(0);
        assert_eq!(first_spans[0].col, 0);
        assert_eq!(first_spans[1].col, 3);
        assert!(doc.block_text(0).starts_with("\u{7B2C}\u{4E00}\u{6BB5}"));
    }
}
