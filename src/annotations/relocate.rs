use std::collections::HashMap;

use crate::annotations::model::{Annotation, HighlightColor, HighlightStyle, TextPos};
use crate::doc::ChapterDoc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHighlight {
    pub id: String,
    pub doc_start: u32,
    pub doc_end: u32,
    pub color: HighlightColor,
    pub style: HighlightStyle,
    pub has_note: bool,
}

const SEARCH_MARK_ID: &str = "\u{1}match";
const SEARCH_CURRENT_ID: &str = "\u{1}match-current";

impl ResolvedHighlight {
    /// A search match drawn through the highlight pipeline without being a stored annotation.
    pub fn search_mark(doc_start: u32, doc_end: u32, current: bool) -> Self {
        Self {
            id: if current {
                SEARCH_CURRENT_ID
            } else {
                SEARCH_MARK_ID
            }
            .to_owned(),
            doc_start,
            doc_end,
            color: HighlightColor::Yellow,
            style: HighlightStyle::Marker,
            has_note: false,
        }
    }

    /// `Some(is_current)` when this is a search match rather than an annotation.
    #[inline]
    pub fn search_state(&self) -> Option<bool> {
        if !self.id.starts_with('\u{1}') {
            return None;
        }
        Some(self.id == SEARCH_CURRENT_ID)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocateOutcome {
    Exact { doc_start: u32, doc_end: u32 },
    Relocated { doc_start: u32, doc_end: u32 },
    Invalid,
}

pub fn doc_span_to_text_positions(
    doc: &ChapterDoc,
    doc_start: u32,
    doc_end: u32,
) -> Option<(TextPos, TextPos, String)> {
    if doc_start >= doc_end || doc.blocks.is_empty() {
        return None;
    }

    let mut first: Option<TextPos> = None;
    let mut last: Option<TextPos> = None;
    let mut out = String::new();

    for (blk_idx, blk) in doc.blocks.iter().enumerate() {
        let b_start = blk.text_range.start.max(doc_start);
        let b_end = blk.text_range.end.min(doc_end);
        if b_start < b_end {
            let s = floor_char_boundary(&doc.text, b_start as usize);
            let e = ceil_char_boundary(&doc.text, b_end as usize);
            if s < e {
                if first.is_none() {
                    first = Some(TextPos {
                        block: blk_idx as u32,
                        byte: (s as u32).saturating_sub(blk.text_range.start),
                    });
                } else {
                    out.push_str("\n\n");
                }
                last = Some(TextPos {
                    block: blk_idx as u32,
                    byte: (e as u32).saturating_sub(blk.text_range.start),
                });
                out.push_str(&doc.text[s..e]);
            }
        }
    }

    match (first, last) {
        (Some(s), Some(e)) if !out.is_empty() => Some((s, e, out)),
        _ => None,
    }
}

pub fn extract_text_for_positions(
    doc: &ChapterDoc,
    start: TextPos,
    end: TextPos,
) -> Option<(u32, u32, String)> {
    if start >= end {
        return None;
    }
    let b0 = doc.blocks.get(start.block as usize)?;
    let b1 = doc.blocks.get(end.block as usize)?;
    let doc_start = b0.text_range.start.checked_add(start.byte)?;
    let doc_end = b1.text_range.start.checked_add(end.byte)?;
    if doc_start > b0.text_range.end || doc_end > b1.text_range.end || doc_start >= doc_end {
        return None;
    }
    if !doc.text.is_char_boundary(doc_start as usize)
        || !doc.text.is_char_boundary(doc_end as usize)
    {
        return None;
    }

    let mut out = String::new();
    let mut first_block = true;
    for blk_idx in start.block..=end.block {
        let blk = doc.blocks.get(blk_idx as usize)?;
        let s = if blk_idx == start.block {
            doc_start
        } else {
            blk.text_range.start
        };
        let e = if blk_idx == end.block {
            doc_end
        } else {
            blk.text_range.end
        };
        if s < e {
            if !first_block {
                out.push_str("\n\n");
            }
            first_block = false;
            out.push_str(&doc.text[s as usize..e as usize]);
        }
    }
    Some((doc_start, doc_end, out))
}

pub fn resolve_chapter_annotations(
    annotations: &mut [Annotation],
    doc: &ChapterDoc,
) -> (Vec<ResolvedHighlight>, bool) {
    let mut resolved = Vec::new();
    let mut changed = false;
    let mut flat_cache: Option<FlatChapter> = None;

    for ann in annotations.iter_mut() {
        if ann.chapter != doc.chapter_idx {
            continue;
        }
        let prev_start = ann.start;
        let prev_end = ann.end;
        let prev_stale = ann.stale;

        let outcome = resolve_one(ann, doc, &mut flat_cache);
        if ann.start != prev_start || ann.end != prev_end || ann.stale != prev_stale {
            changed = true;
        }
        match outcome {
            RelocateOutcome::Exact { doc_start, doc_end }
            | RelocateOutcome::Relocated { doc_start, doc_end } => {
                resolved.push(ResolvedHighlight {
                    id: ann.id.clone(),
                    doc_start,
                    doc_end,
                    color: ann.color,
                    style: ann.style,
                    has_note: !ann.note.trim().is_empty(),
                });
            }
            RelocateOutcome::Invalid => {}
        }
    }

    (resolved, changed)
}

pub fn resolve_annotation(ann: &mut Annotation, doc: &ChapterDoc) -> RelocateOutcome {
    let mut flat_cache = None;
    resolve_one(ann, doc, &mut flat_cache)
}

fn resolve_one(
    ann: &mut Annotation,
    doc: &ChapterDoc,
    flat_cache: &mut Option<FlatChapter>,
) -> RelocateOutcome {
    if ann.text.is_empty() {
        ann.stale = true;
        return RelocateOutcome::Invalid;
    }

    if let Some((doc_start, doc_end, extracted)) =
        extract_text_for_positions(doc, ann.start, ann.end)
        && (extracted == ann.text || normalize_compact(&extracted) == normalize_compact(&ann.text))
    {
        ann.stale = false;
        return RelocateOutcome::Exact { doc_start, doc_end };
    }

    let flat = flat_cache.get_or_insert_with(|| FlatChapter::build(doc));

    if let Some((new_start, new_end, doc_start, doc_end)) =
        relocate_exact_substring(flat, doc, &ann.text, ann.start)
    {
        ann.start = new_start;
        ann.end = new_end;
        ann.stale = false;
        return RelocateOutcome::Relocated { doc_start, doc_end };
    }

    if let Some((new_start, new_end, doc_start, doc_end)) =
        relocate_normalized(flat, doc, &ann.text, ann.start)
    {
        ann.start = new_start;
        ann.end = new_end;
        ann.stale = false;
        return RelocateOutcome::Relocated { doc_start, doc_end };
    }

    if let Some((new_start, new_end, doc_start, doc_end)) =
        relocate_fuzzy_prefix_suffix(flat, doc, &ann.text, ann.start)
    {
        ann.start = new_start;
        ann.end = new_end;
        ann.stale = false;
        return RelocateOutcome::Relocated { doc_start, doc_end };
    }

    ann.stale = true;
    RelocateOutcome::Invalid
}

struct FlatSegment {
    flat_start: usize,
    flat_end: usize,
    block_idx: u32,
    doc_start: u32,
}

struct FlatChapter {
    text: String,
    segments: Vec<FlatSegment>,
    norm_text: String,
    norm_to_flat_start: Vec<usize>,
    norm_to_flat_end: Vec<usize>,
}

impl FlatChapter {
    fn build(doc: &ChapterDoc) -> Self {
        let mut text = String::with_capacity(doc.text.len() + doc.blocks.len() * 2);
        let mut segments = Vec::with_capacity(doc.blocks.len());

        for (idx, blk) in doc.blocks.iter().enumerate() {
            if blk.text_range.start >= blk.text_range.end {
                continue;
            }
            if !segments.is_empty() {
                text.push_str("\n\n");
            }
            let flat_start = text.len();
            let slice = &doc.text[blk.text_range.start as usize..blk.text_range.end as usize];
            text.push_str(slice);
            let flat_end = text.len();
            segments.push(FlatSegment {
                flat_start,
                flat_end,
                block_idx: idx as u32,
                doc_start: blk.text_range.start,
            });
        }

        let mut norm_text = String::with_capacity(text.len());
        let mut norm_to_flat_start = Vec::with_capacity(text.len());
        let mut norm_to_flat_end = Vec::with_capacity(text.len());
        for (byte_idx, ch) in text.char_indices() {
            if is_ignored_in_norm(ch) {
                continue;
            }
            let ch_end = byte_idx + ch.len_utf8();
            let start_len = norm_text.len();
            norm_text.push(ch);
            for _ in start_len..norm_text.len() {
                norm_to_flat_start.push(byte_idx);
                norm_to_flat_end.push(ch_end);
            }
        }

        Self {
            text,
            segments,
            norm_text,
            norm_to_flat_start,
            norm_to_flat_end,
        }
    }

    fn map_flat_range(
        &self,
        doc: &ChapterDoc,
        flat_start: usize,
        flat_end: usize,
    ) -> Option<(TextPos, TextPos, u32, u32)> {
        if flat_start >= flat_end {
            return None;
        }
        let mut doc_start: Option<u32> = None;
        let mut doc_end: Option<u32> = None;

        for seg in &self.segments {
            if seg.flat_end <= flat_start {
                continue;
            }
            if seg.flat_start >= flat_end {
                break;
            }
            let s = flat_start.max(seg.flat_start);
            let e = flat_end.min(seg.flat_end);
            if s < e {
                let ds = seg.doc_start + (s - seg.flat_start) as u32;
                let de = seg.doc_start + (e - seg.flat_start) as u32;
                if doc_start.is_none() {
                    doc_start = Some(ds);
                }
                doc_end = Some(de);
            }
        }

        let (ds, de) = (doc_start?, doc_end?);
        let (pos_s, pos_e, _) = doc_span_to_text_positions(doc, ds, de)?;
        Some((pos_s, pos_e, ds, de))
    }

    fn flat_pos_distance(&self, flat_start: usize, orig: TextPos) -> (u32, u32) {
        let pos = self.segments.partition_point(|s| s.flat_end <= flat_start);
        if let Some(seg) = self.segments.get(pos) {
            let rel = flat_start.saturating_sub(seg.flat_start) as u32;
            (seg.block_idx.abs_diff(orig.block), rel.abs_diff(orig.byte))
        } else {
            (u32::MAX, u32::MAX)
        }
    }
}

fn relocate_exact_substring(
    flat: &FlatChapter,
    doc: &ChapterDoc,
    needle: &str,
    orig: TextPos,
) -> Option<(TextPos, TextPos, u32, u32)> {
    let mut best: Option<((u32, u32), usize, usize)> = None;
    for (idx, _) in flat.text.match_indices(needle) {
        let dist = flat.flat_pos_distance(idx, orig);
        if best.is_none_or(|(b_dist, _, _)| dist < b_dist) {
            best = Some((dist, idx, idx + needle.len()));
        }
    }
    let (_, fs, fe) = best?;
    flat.map_flat_range(doc, fs, fe)
}

fn relocate_normalized(
    flat: &FlatChapter,
    doc: &ChapterDoc,
    needle: &str,
    orig: TextPos,
) -> Option<(TextPos, TextPos, u32, u32)> {
    let norm_needle = normalize_compact(needle);
    if norm_needle.is_empty() {
        return None;
    }
    let mut best: Option<((u32, u32), usize, usize)> = None;
    for (norm_idx, _) in flat.norm_text.match_indices(&norm_needle) {
        let norm_end = norm_idx + norm_needle.len();
        let fs = *flat.norm_to_flat_start.get(norm_idx)?;
        let fe = *flat.norm_to_flat_end.get(norm_end - 1)?;
        let dist = flat.flat_pos_distance(fs, orig);
        if best.is_none_or(|(b_dist, _, _)| dist < b_dist) {
            best = Some((dist, fs, fe));
        }
    }
    let (_, fs, fe) = best?;
    flat.map_flat_range(doc, fs, fe)
}

fn relocate_fuzzy_prefix_suffix(
    flat: &FlatChapter,
    doc: &ChapterDoc,
    needle: &str,
    orig: TextPos,
) -> Option<(TextPos, TextPos, u32, u32)> {
    let norm_needle = normalize_compact(needle);
    let chars: Vec<(usize, char)> = norm_needle.char_indices().collect();
    if chars.len() < 12 {
        return None;
    }

    let anchor_chars = (chars.len() / 3).clamp(4, 8);
    let prefix_end_byte = chars[anchor_chars].0;
    let suffix_start_byte = chars[chars.len() - anchor_chars].0;
    let prefix = &norm_needle[..prefix_end_byte];
    let suffix = &norm_needle[suffix_start_byte..];

    let min_bytes = (norm_needle.len() * 7) / 10;
    let max_bytes = (norm_needle.len() * 13) / 10 + 16;

    let mut best: Option<(u32, (u32, u32), usize, usize)> = None;

    for (p_idx, _) in flat.norm_text.match_indices(prefix) {
        let search_start = (p_idx + prefix.len()).min(flat.norm_text.len());
        let search_end = (p_idx + max_bytes).min(flat.norm_text.len());
        if search_start >= search_end {
            continue;
        }
        let search_end = floor_char_boundary(&flat.norm_text, search_end);
        if search_end <= search_start {
            continue;
        }
        let window = &flat.norm_text[search_start..search_end];
        for (rel_s, _) in window.match_indices(suffix) {
            let cand_end = search_start + rel_s + suffix.len();
            let cand_len = cand_end - p_idx;
            if cand_len < min_bytes || cand_len > max_bytes {
                continue;
            }
            let candidate = &flat.norm_text[p_idx..cand_end];
            let sim = bigram_dice_milli(&norm_needle, candidate);
            if sim < 700 {
                continue;
            }
            let Some(&fs) = flat.norm_to_flat_start.get(p_idx) else {
                continue;
            };
            let Some(&fe) = flat.norm_to_flat_end.get(cand_end - 1) else {
                continue;
            };
            let dist = flat.flat_pos_distance(fs, orig);
            let is_better = match best {
                None => true,
                Some((b_sim, b_dist, _, _)) => sim > b_sim || (sim == b_sim && dist < b_dist),
            };
            if is_better {
                best = Some((sim, dist, fs, fe));
            }
        }
    }

    let (_, _, fs, fe) = best?;
    flat.map_flat_range(doc, fs, fe)
}

fn is_ignored_in_norm(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{00AD}' | '\u{200B}' | '\u{FEFF}')
}

fn normalize_compact(s: &str) -> String {
    s.chars().filter(|&c| !is_ignored_in_norm(c)).collect()
}

fn bigram_dice_milli(a: &str, b: &str) -> u32 {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    if ca.len() < 2 || cb.len() < 2 {
        return if a == b { 1000 } else { 0 };
    }
    let mut counts: HashMap<(char, char), u32> = HashMap::with_capacity(ca.len());
    for w in ca.windows(2) {
        *counts.entry((w[0], w[1])).or_insert(0) += 1;
    }
    let mut overlap = 0u32;
    for w in cb.windows(2) {
        if let Some(c) = counts.get_mut(&(w[0], w[1]))
            && *c > 0
        {
            *c -= 1;
            overlap += 1;
        }
    }
    let total = (ca.len() - 1 + cb.len() - 1) as u32;
    (overlap * 2000) / total.max(1)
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
    use crate::doc::css::CssSheet;
    use crate::doc::html::parse_chapter_html;

    fn make_doc(html: &str) -> ChapterDoc {
        parse_chapter_html(
            0,
            "Test Chapter",
            "Test Book",
            html.as_bytes(),
            &CssSheet::new(),
        )
    }

    fn make_ann(start: TextPos, end: TextPos, text: &str) -> Annotation {
        Annotation {
            id: "ann-1".into(),
            chapter: 0,
            start,
            end,
            text: text.into(),
            color: HighlightColor::Yellow,
            style: Default::default(),
            note: "Note".into(),
            created: "2026-12-21T06:00:00Z".into(),
            updated: "2026-12-21T06:00:00Z".into(),
            stale: false,
        }
    }

    #[test]
    fn anchor_roundtrip_and_exact_verification() {
        let doc = make_doc(
            "<html><body><p>First paragraph land finance is a major local revenue source.</p><p>Second paragraph continues fiscal analysis.</p></body></html>",
        );
        let start_b = doc.text.find("land finance").unwrap() as u32;
        let end_b =
            doc.text.find("Second paragraph").unwrap() as u32 + "Second paragraph".len() as u32;
        let (s, e, text) = doc_span_to_text_positions(&doc, start_b, end_b).unwrap();
        assert_eq!(s.block, 0);
        assert_eq!(e.block, 1);
        assert!(text.contains("\n\n"));

        let mut ann = make_ann(s, e, &text);
        let outcome = resolve_annotation(&mut ann, &doc);
        assert!(matches!(outcome, RelocateOutcome::Exact { .. }));
        assert!(!ann.stale);
    }

    #[test]
    fn relocates_shifted_blocks_picks_nearest_duplicate_and_marks_unmatched_stale() {
        let revised = make_doc(
            "<html><body>\
             <p>A newly inserted preface paragraph shifts all following block indices.</p>\
             <p>This is the earlier occurrence of core mechanism explanation.</p>\
             <p>Middle filler paragraph content.</p>\
             <p>This is the later occurrence of core mechanism explanation.</p>\
             <p>Land finance is the most important off-budget funding source driving urbanization.</p>\
             </body></html>",
        );

        let mut dup = make_ann(
            TextPos { block: 3, byte: 99 },
            TextPos {
                block: 3,
                byte: 111,
            },
            "core mechanism",
        );
        let out_dup = resolve_annotation(&mut dup, &revised);
        assert!(matches!(out_dup, RelocateOutcome::Relocated { .. }));
        assert_eq!(dup.start.block, 3);
        assert!(!dup.stale);

        let mut fuzzy = make_ann(
            TextPos { block: 99, byte: 0 },
            TextPos {
                block: 99,
                byte: 30,
            },
            "Land finance is the most important on-budget funding source driving urbanization.",
        );
        let out_fuzzy = resolve_annotation(&mut fuzzy, &revised);
        assert!(matches!(out_fuzzy, RelocateOutcome::Relocated { .. }));
        assert_eq!(fuzzy.start.block, 4);
        assert!(!fuzzy.stale);

        let mut gone = make_ann(
            TextPos { block: 1, byte: 0 },
            TextPos { block: 1, byte: 12 },
            "This passage was completely deleted from the revised edition",
        );
        let out_gone = resolve_annotation(&mut gone, &revised);
        assert_eq!(out_gone, RelocateOutcome::Invalid);
        assert!(gone.stale);
        assert_eq!(gone.note, "Note");
    }

    #[test]
    fn tier3_normalized_relocation_survives_paragraph_merge() {
        let doc =
            make_doc("<html><body><p>Alpha segmentBeta segment merged into one.</p></body></html>");
        let mut ann = make_ann(
            TextPos { block: 5, byte: 0 },
            TextPos { block: 6, byte: 12 },
            "Alpha segment\n\nBeta segment",
        );
        let out = resolve_annotation(&mut ann, &doc);
        assert!(matches!(out, RelocateOutcome::Relocated { .. }));
        assert_eq!(ann.start.block, 0);
        assert_eq!(ann.end.block, 0);
        assert!(!ann.stale);
    }
}
