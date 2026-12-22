use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

use crate::doc::{BlockKind, ChapterDoc, InlineRun, StyleFlags};
use crate::layout::width::{WidthPolicy, is_cjk_char};
use crate::layout::{CellSpan, LaidOutChapter, LinePrefix, VisualLine, VisualLineKind};
use crate::settings::{CjkLetterSpacing, LayoutConfig, LineSpacing};

pub fn layout_chapter(doc: &ChapterDoc, width: u16, policy: &WidthPolicy) -> LaidOutChapter {
    layout_chapter_with_config(doc, width, policy, LayoutConfig::minimal())
}

struct LayoutScratch {
    atoms: Vec<GraphemeAtom>,
    allow_break: Vec<bool>,
    gap_after: Vec<u16>,
    prio1: Vec<usize>,
    prio2: Vec<usize>,
    prio3: Vec<usize>,
}

impl LayoutScratch {
    fn new() -> Self {
        Self {
            atoms: Vec::with_capacity(512),
            allow_break: Vec::with_capacity(512),
            gap_after: Vec::with_capacity(128),
            prio1: Vec::with_capacity(64),
            prio2: Vec::with_capacity(64),
            prio3: Vec::with_capacity(64),
        }
    }
}

pub fn layout_chapter_with_config(
    doc: &ChapterDoc,
    width: u16,
    policy: &WidthPolicy,
    cfg: LayoutConfig,
) -> LaidOutChapter {
    let width = width.max(8);
    let mut lines: Vec<VisualLine> = Vec::with_capacity(doc.blocks.len() * 4);
    let mut cells: Vec<CellSpan> = Vec::with_capacity(doc.text.len() / 2);
    let mut scratch = LayoutScratch::new();

    let relaxed = cfg.line_spacing == LineSpacing::Relaxed;
    let para_gap = cfg.paragraph_spacing as usize + usize::from(relaxed);
    let h1_top_gap = (para_gap + 1).max(2);
    let h_top_gap = para_gap.max(1);

    let block_count = doc.blocks.len();
    for (blk_i, block) in doc.blocks.iter().enumerate() {
        let block_idx = blk_i as u32;
        let prev_kind = if blk_i > 0 {
            Some(&doc.blocks[blk_i - 1].kind)
        } else {
            None
        };

        if blk_i > 0 {
            match &block.kind {
                BlockKind::Heading(1) => {
                    ensure_trailing_blanks(
                        &mut lines,
                        block_idx,
                        block.text_range.start,
                        h1_top_gap,
                    );
                }
                BlockKind::Heading(_) => {
                    ensure_trailing_blanks(
                        &mut lines,
                        block_idx,
                        block.text_range.start,
                        h_top_gap,
                    );
                }
                BlockKind::ListItem { .. } => {
                    if !matches!(prev_kind, Some(BlockKind::ListItem { .. })) {
                        ensure_trailing_blanks(
                            &mut lines,
                            block_idx,
                            block.text_range.start,
                            para_gap.max(1),
                        );
                    } else if relaxed {
                        ensure_trailing_blanks(&mut lines, block_idx, block.text_range.start, 1);
                    }
                }
                BlockKind::Image(_) | BlockKind::ImagePlaceholder => {
                    ensure_trailing_blanks(
                        &mut lines,
                        block_idx,
                        block.text_range.start,
                        para_gap.max(1),
                    );
                }
                _ => {
                    if para_gap > 0 {
                        ensure_trailing_blanks(
                            &mut lines,
                            block_idx,
                            block.text_range.start,
                            para_gap,
                        );
                    }
                }
            }
        }

        match &block.kind {
            BlockKind::Rule => {
                lines.push(VisualLine {
                    block_idx,
                    byte_range: block.text_range.clone(),
                    cells: cells.len() as u32..cells.len() as u32,
                    prefix_cols: 0,
                    prefix: LinePrefix::None,
                    kind: VisualLineKind::Rule,
                    is_heading: false,
                    is_quote: false,
                    is_code: false,
                    is_placeholder: false,
                });
            }
            BlockKind::CodeBlock => {
                layout_code_block(
                    doc,
                    block_idx,
                    block.text_range.clone(),
                    doc.block_runs(blk_i),
                    width,
                    policy,
                    &mut scratch,
                    &mut lines,
                    &mut cells,
                );
            }
            BlockKind::Heading(_)
            | BlockKind::Paragraph
            | BlockKind::Quote
            | BlockKind::ListItem { .. }
            | BlockKind::Image(_)
            | BlockKind::ImagePlaceholder => {
                let is_heading = matches!(block.kind, BlockKind::Heading(_));
                let is_quote = matches!(block.kind, BlockKind::Quote);
                let is_placeholder = matches!(
                    block.kind,
                    BlockKind::Image(_) | BlockKind::ImagePlaceholder
                );
                let use_indent = match &block.kind {
                    BlockKind::Paragraph if !block.centered => {
                        if cfg.css_indent_only {
                            cfg.first_line_indent && block.indent
                        } else {
                            cfg.first_line_indent && !block.explicit_no_indent
                        }
                    }
                    _ => false,
                };
                let first_prefix = match &block.kind {
                    BlockKind::Quote => LinePrefix::QuoteBar,
                    BlockKind::ListItem { marker, depth } => LinePrefix::ListMarker {
                        indent_cols: (*depth as u16).saturating_mul(2),
                        marker: marker.clone(),
                    },
                    BlockKind::Paragraph if use_indent => LinePrefix::Indent(4),
                    _ => LinePrefix::None,
                };
                let cont_prefix = match &block.kind {
                    BlockKind::Quote => LinePrefix::QuoteBar,
                    BlockKind::ListItem { marker, depth } => {
                        let marker_w = policy.str_width(marker) as u16;
                        LinePrefix::Indent((*depth as u16).saturating_mul(2) + marker_w)
                    }
                    _ => LinePrefix::None,
                };

                layout_prose_block(
                    doc,
                    block_idx,
                    block.text_range.clone(),
                    doc.block_runs(blk_i),
                    width,
                    policy,
                    cfg,
                    &first_prefix,
                    &cont_prefix,
                    block.centered,
                    is_heading,
                    is_quote,
                    is_placeholder,
                    &mut scratch,
                    &mut lines,
                    &mut cells,
                );
            }
        }

        if blk_i + 1 < block_count
            && matches!(
                block.kind,
                BlockKind::Heading(_) | BlockKind::Image(_) | BlockKind::ImagePlaceholder
            )
        {
            ensure_trailing_blanks(&mut lines, block_idx, block.text_range.end, para_gap.max(1));
        }
    }

    if lines.is_empty() {
        lines.push(VisualLine {
            block_idx: 0,
            byte_range: 0..0,
            cells: 0..0,
            prefix_cols: 0,
            prefix: LinePrefix::None,
            kind: VisualLineKind::Blank,
            is_heading: false,
            is_quote: false,
            is_code: false,
            is_placeholder: false,
        });
    }

    LaidOutChapter {
        chapter_idx: doc.chapter_idx,
        width,
        policy_sig: policy.signature,
        config_sig: cfg.signature(),
        lines,
        cells,
    }
}

fn ensure_trailing_blanks(
    lines: &mut Vec<VisualLine>,
    block_idx: u32,
    byte_pos: u32,
    needed: usize,
) {
    let existing = lines
        .iter()
        .rev()
        .take_while(|l| l.kind == VisualLineKind::Blank)
        .count();
    for _ in existing..needed {
        lines.push(VisualLine {
            block_idx,
            byte_range: byte_pos..byte_pos,
            cells: 0..0,
            prefix_cols: 0,
            prefix: LinePrefix::None,
            kind: VisualLineKind::Blank,
            is_heading: false,
            is_quote: false,
            is_code: false,
            is_placeholder: false,
        });
    }
}

#[derive(Debug, Clone, Copy)]
struct GraphemeAtom {
    byte_start: u32,
    byte_end: u32,
    width: u8,
    style: StyleFlags,
    first_char: char,
    is_ascii_space: bool,
}

#[allow(clippy::too_many_arguments)]
fn layout_prose_block(
    doc: &ChapterDoc,
    block_idx: u32,
    block_range: std::ops::Range<u32>,
    runs: &[InlineRun],
    total_width: u16,
    policy: &WidthPolicy,
    cfg: LayoutConfig,
    first_prefix: &LinePrefix,
    cont_prefix: &LinePrefix,
    centered: bool,
    is_heading: bool,
    is_quote: bool,
    is_placeholder: bool,
    scratch: &mut LayoutScratch,
    out_lines: &mut Vec<VisualLine>,
    out_cells: &mut Vec<CellSpan>,
) {
    let block_str = &doc.text[block_range.start as usize..block_range.end as usize];
    if block_str.is_empty() {
        return;
    }

    let first_prefix_w = prefix_width(first_prefix, policy).min(total_width.saturating_sub(4));
    let cont_prefix_w = prefix_width(cont_prefix, policy).min(total_width.saturating_sub(4));
    let relaxed = cfg.line_spacing == LineSpacing::Relaxed && !is_placeholder;
    let wide_cjk = cfg.cjk_letter_spacing == CjkLetterSpacing::Wide && !is_placeholder;

    let mut is_first_visual_line = true;
    let mut seg_rel_start = 0usize;
    let mut wrapped_line_parity = 0usize;
    let block_start_line_idx = out_lines.len();

    for raw_seg in block_str.split('\n') {
        let seg_abs_start = block_range.start as usize + seg_rel_start;
        seg_rel_start += raw_seg.len() + 1;

        if raw_seg.is_empty() {
            if !is_first_visual_line {
                out_lines.push(VisualLine {
                    block_idx,
                    byte_range: seg_abs_start as u32..seg_abs_start as u32,
                    cells: out_cells.len() as u32..out_cells.len() as u32,
                    prefix_cols: cont_prefix_w,
                    prefix: cont_prefix.clone(),
                    kind: VisualLineKind::Text,
                    is_heading,
                    is_quote,
                    is_code: false,
                    is_placeholder,
                });
            }
            continue;
        }

        build_atoms_into(raw_seg, seg_abs_start, runs, policy, &mut scratch.atoms);
        if scratch.atoms.is_empty() {
            continue;
        }

        compute_break_opportunities_into(raw_seg, &scratch.atoms, &mut scratch.allow_break);
        let atoms = &scratch.atoms;
        let allow_break = &scratch.allow_break;

        let mut cursor = 0usize;
        while cursor < atoms.len() {
            if !is_first_visual_line {
                while cursor < atoms.len() && atoms[cursor].is_ascii_space {
                    cursor += 1;
                }
                if cursor >= atoms.len() {
                    break;
                }
            }

            let (line_prefix, p_cols) = if is_first_visual_line {
                (first_prefix.clone(), first_prefix_w)
            } else {
                (cont_prefix.clone(), cont_prefix_w)
            };
            let avail = total_width.saturating_sub(p_cols).max(2);

            let mut cur_w = 0u16;
            let mut last_break: Option<usize> = None;
            let mut i = cursor;

            while i < atoms.len() {
                let extra_cjk = if wide_cjk && i > cursor {
                    cjk_letter_gap(atoms[i - 1].first_char, atoms[i].first_char)
                } else {
                    0
                };
                if i > cursor && allow_break[i] {
                    let trimmed_w = cur_w.saturating_sub(trailing_space_width(&atoms[cursor..i]));
                    if trimmed_w <= avail {
                        last_break = Some(i);
                    }
                }
                let gw = atoms[i].width as u16;
                if cur_w + extra_cjk + gw > avail {
                    if atoms[i].is_ascii_space {
                        last_break = Some(i + 1);
                    }
                    break;
                }
                cur_w += extra_cjk + gw;
                i += 1;
            }

            let mut hung_punct = false;
            let line_end = if i == atoms.len() {
                atoms.len()
            } else if cfg.justify
                && !centered
                && !is_heading
                && !is_placeholder
                && i > cursor
                && is_hangable_cjk_punct(atoms[i].first_char)
                && (i + 1 == atoms.len() || allow_break[i + 1])
                && cur_w + atoms[i].width as u16 <= avail + 2
            {
                hung_punct = true;
                i + 1
            } else if let Some(brk) = last_break {
                brk
            } else {
                i.max(cursor + 1)
            };

            let is_soft_wrapped = line_end < atoms.len();

            let mut visual_end = line_end;
            while visual_end > cursor && atoms[visual_end - 1].is_ascii_space {
                visual_end -= 1;
            }

            let slice = &atoms[cursor..visual_end];
            scratch.gap_after.clear();
            scratch.gap_after.resize(slice.len(), 0);
            let mut used_w = 0u16;
            for idx in 0..slice.len() {
                used_w += slice[idx].width as u16;
                if wide_cjk && idx + 1 < slice.len() {
                    let g = cjk_letter_gap(slice[idx].first_char, slice[idx + 1].first_char);
                    scratch.gap_after[idx] += g;
                    used_w += g;
                }
            }

            if cfg.justify
                && is_soft_wrapped
                && !hung_punct
                && !centered
                && !is_heading
                && !is_placeholder
                && slice.len() >= 2
                && used_w < avail
            {
                let slack = avail - used_w;
                apply_justification(
                    slice,
                    &mut scratch.gap_after,
                    slack,
                    wrapped_line_parity,
                    &mut scratch.prio1,
                    &mut scratch.prio2,
                    &mut scratch.prio3,
                );
            }

            let center_pad = if centered && p_cols == 0 && used_w < total_width {
                (total_width - used_w) / 2
            } else {
                0
            };

            if relaxed && out_lines.len() > block_start_line_idx {
                out_lines.push(VisualLine {
                    block_idx,
                    byte_range: atoms[cursor].byte_start..atoms[cursor].byte_start,
                    cells: out_cells.len() as u32..out_cells.len() as u32,
                    prefix_cols: cont_prefix_w,
                    prefix: if is_quote {
                        LinePrefix::QuoteBar
                    } else {
                        LinePrefix::None
                    },
                    kind: VisualLineKind::Blank,
                    is_heading: false,
                    is_quote,
                    is_code: false,
                    is_placeholder: false,
                });
            }

            let cells_start = out_cells.len() as u32;
            let mut col = p_cols + center_pad;
            for (idx, atom) in slice.iter().enumerate() {
                if atom.width > 0 {
                    let byte_len = (atom.byte_end - atom.byte_start).min(u16::MAX as u32) as u16;
                    out_cells.push(CellSpan {
                        col,
                        width: atom.width,
                        byte_start: atom.byte_start,
                        byte_len,
                        style: atom.style,
                    });
                    col += atom.width as u16 + scratch.gap_after[idx];
                }
            }
            let cells_end = out_cells.len() as u32;

            let byte_start = atoms[cursor].byte_start;
            let byte_end = atoms[line_end - 1].byte_end;

            out_lines.push(VisualLine {
                block_idx,
                byte_range: byte_start..byte_end,
                cells: cells_start..cells_end,
                prefix_cols: p_cols,
                prefix: line_prefix,
                kind: VisualLineKind::Text,
                is_heading,
                is_quote,
                is_code: false,
                is_placeholder,
            });

            is_first_visual_line = false;
            wrapped_line_parity += 1;
            cursor = line_end;
        }
    }
}

fn apply_justification(
    slice: &[GraphemeAtom],
    gap_after: &mut [u16],
    slack: u16,
    line_parity: usize,
    prio1_spaces: &mut Vec<usize>,
    prio2_punct: &mut Vec<usize>,
    prio3_script: &mut Vec<usize>,
) {
    if slack == 0 || slice.len() < 2 {
        return;
    }
    let has_cjk = slice.iter().any(|a| is_cjk_char(a.first_char));

    if has_cjk {
        if slack > 4 {
            return;
        }
        prio1_spaces.clear();
        prio2_punct.clear();
        prio3_script.clear();

        for k in 0..slice.len() - 1 {
            let a = slice[k];
            let b = slice[k + 1];

            if is_cjk_letter(a.first_char) && is_cjk_letter(b.first_char) {
                continue;
            }
            if (a.first_char == '—' && b.first_char == '—')
                || (a.first_char == '…' && b.first_char == '…')
            {
                continue;
            }

            if a.is_ascii_space {
                prio1_spaces.push(k);
            } else if (is_cjk_closing_or_clause_punct(a.first_char)
                && !is_cjk_closing_or_clause_punct(b.first_char))
                || (is_cjk_opening_punct(b.first_char) && !is_cjk_opening_punct(a.first_char))
            {
                prio2_punct.push(k);
            } else if (is_cjk_letter(a.first_char) && b.first_char.is_ascii_alphanumeric())
                || (a.first_char.is_ascii_alphanumeric() && is_cjk_letter(b.first_char))
            {
                prio3_script.push(k);
            }
        }

        let mut rem = slack;
        for slots in [
            prio1_spaces.as_slice(),
            prio2_punct.as_slice(),
            prio3_script.as_slice(),
        ] {
            if rem == 0 || slots.is_empty() {
                continue;
            }
            distribute_one_pass(slots, gap_after, &mut rem, line_parity);
        }
        if rem > 0 && !prio1_spaces.is_empty() {
            distribute_one_pass(prio1_spaces, gap_after, &mut rem, line_parity + 1);
        }
    } else {
        prio1_spaces.clear();
        for (k, atom) in slice.iter().enumerate().take(slice.len() - 1) {
            if atom.is_ascii_space {
                prio1_spaces.push(k);
            }
        }
        if prio1_spaces.is_empty() {
            return;
        }
        if slack > (prio1_spaces.len() as u16) * 3 {
            return;
        }
        let base = slack / prio1_spaces.len() as u16;
        let mut rem = slack % prio1_spaces.len() as u16;
        for &idx in prio1_spaces.iter() {
            gap_after[idx] += base;
        }
        if rem > 0 {
            distribute_one_pass(prio1_spaces, gap_after, &mut rem, line_parity);
        }
    }
}

fn distribute_one_pass(slots: &[usize], gap_after: &mut [u16], rem: &mut u16, line_parity: usize) {
    if line_parity.is_multiple_of(2) {
        for &idx in slots {
            if *rem == 0 {
                break;
            }
            gap_after[idx] += 1;
            *rem -= 1;
        }
    } else {
        for &idx in slots.iter().rev() {
            if *rem == 0 {
                break;
            }
            gap_after[idx] += 1;
            *rem -= 1;
        }
    }
}

#[inline]
fn cjk_letter_gap(prev: char, next: char) -> u16 {
    if (prev == '—' && next == '—') || (prev == '…' && next == '…') {
        return 0;
    }
    if is_cjk_letter(prev) && is_cjk_letter(next) {
        1
    } else {
        0
    }
}

#[inline]
pub fn is_cjk_letter(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2CEAF
            | 0x2CEB0..=0x323AF
    )
}

#[inline]
fn is_hangable_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '\u{FF0C}' | '\u{3002}' | '\u{3001}' | '\u{FF1B}' | '\u{FF1A}'
    )
}

#[inline]
fn is_cjk_closing_or_clause_punct(c: char) -> bool {
    matches!(
        c,
        '\u{FF0C}'
            | '\u{3002}'
            | '\u{3001}'
            | '\u{FF1B}'
            | '\u{FF1A}'
            | '\u{FF1F}'
            | '\u{FF01}'
            | '\u{300B}'
            | '\u{300D}'
            | '\u{300F}'
            | '\u{3011}'
            | '\u{3015}'
            | '\u{3009}'
            | '\u{FF09}'
            | '\u{FF3D}'
            | '\u{FF5D}'
            | '\u{201D}'
            | '\u{2019}'
    )
}

#[inline]
fn is_cjk_opening_punct(c: char) -> bool {
    matches!(
        c,
        '\u{300A}'
            | '\u{300C}'
            | '\u{300E}'
            | '\u{3010}'
            | '\u{3014}'
            | '\u{3008}'
            | '\u{FF08}'
            | '\u{FF3B}'
            | '\u{FF5B}'
            | '\u{201C}'
            | '\u{2018}'
    )
}

#[allow(clippy::too_many_arguments)]
fn layout_code_block(
    doc: &ChapterDoc,
    block_idx: u32,
    block_range: std::ops::Range<u32>,
    runs: &[InlineRun],
    total_width: u16,
    policy: &WidthPolicy,
    scratch: &mut LayoutScratch,
    out_lines: &mut Vec<VisualLine>,
    out_cells: &mut Vec<CellSpan>,
) {
    let block_str = &doc.text[block_range.start as usize..block_range.end as usize];
    let code_indent: u16 = 2;
    let avail = total_width.saturating_sub(code_indent).max(4);
    let mut seg_rel_start = 0usize;

    for raw_line in block_str.split('\n') {
        let seg_abs_start = block_range.start as usize + seg_rel_start;
        seg_rel_start += raw_line.len() + 1;

        if raw_line.is_empty() {
            out_lines.push(VisualLine {
                block_idx,
                byte_range: seg_abs_start as u32..seg_abs_start as u32,
                cells: out_cells.len() as u32..out_cells.len() as u32,
                prefix_cols: code_indent,
                prefix: LinePrefix::Indent(code_indent),
                kind: VisualLineKind::Text,
                is_heading: false,
                is_quote: false,
                is_code: true,
                is_placeholder: false,
            });
            continue;
        }

        build_atoms_into(raw_line, seg_abs_start, runs, policy, &mut scratch.atoms);
        let atoms = &scratch.atoms;
        let mut cursor = 0usize;
        while cursor < atoms.len() {
            let cells_start = out_cells.len() as u32;
            let mut col = code_indent;
            let mut used = 0u16;
            let mut i = cursor;
            while i < atoms.len() {
                let gw = atoms[i].width as u16;
                if used > 0 && used + gw > avail {
                    break;
                }
                if atoms[i].width > 0 {
                    let byte_len =
                        (atoms[i].byte_end - atoms[i].byte_start).min(u16::MAX as u32) as u16;
                    out_cells.push(CellSpan {
                        col,
                        width: atoms[i].width,
                        byte_start: atoms[i].byte_start,
                        byte_len,
                        style: atoms[i].style.union(StyleFlags::CODE),
                    });
                    col += gw;
                    used += gw;
                }
                i += 1;
            }
            if i == cursor {
                i += 1;
            }
            let cells_end = out_cells.len() as u32;
            out_lines.push(VisualLine {
                block_idx,
                byte_range: atoms[cursor].byte_start..atoms[i - 1].byte_end,
                cells: cells_start..cells_end,
                prefix_cols: code_indent,
                prefix: LinePrefix::Indent(code_indent),
                kind: VisualLineKind::Text,
                is_heading: false,
                is_quote: false,
                is_code: true,
                is_placeholder: false,
            });
            cursor = i;
        }
    }
}

#[inline]
fn is_simple_standalone_grapheme(c: char) -> bool {
    let u = c as u32;
    (0x20..=0x7E).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x3000..=0x3029).contains(&u)
        || (0x3030..=0x303F).contains(&u)
        || (0x3041..=0x3096).contains(&u)
        || (0x30A1..=0x30FA).contains(&u)
        || (0x2010..=0x2027).contains(&u)
        || (0xFF01..=0xFF60).contains(&u)
        || (0x00A0..=0x024F).contains(&u)
}

fn build_atoms_into(
    seg: &str,
    seg_abs_start: usize,
    runs: &[InlineRun],
    policy: &WidthPolicy,
    atoms: &mut Vec<GraphemeAtom>,
) {
    atoms.clear();
    let mut run_idx = 0usize;

    let mut simple_ok = true;
    for (rel_off, c) in seg.char_indices() {
        if !is_simple_standalone_grapheme(c) {
            simple_ok = false;
            break;
        }
        let abs_start = (seg_abs_start + rel_off) as u32;
        let abs_end = abs_start + c.len_utf8() as u32;
        while run_idx < runs.len() && runs[run_idx].text_range.end <= abs_start {
            run_idx += 1;
        }
        let style = if run_idx < runs.len()
            && runs[run_idx].text_range.start <= abs_start
            && abs_start < runs[run_idx].text_range.end
        {
            runs[run_idx].style
        } else {
            StyleFlags::NONE
        };
        atoms.push(GraphemeAtom {
            byte_start: abs_start,
            byte_end: abs_end,
            width: policy.char_width(c),
            style,
            first_char: c,
            is_ascii_space: c == ' ',
        });
    }
    if simple_ok {
        return;
    }

    atoms.clear();
    run_idx = 0;
    for (rel_off, g) in seg.grapheme_indices(true) {
        let abs_start = (seg_abs_start + rel_off) as u32;
        let abs_end = abs_start + g.len() as u32;

        while run_idx < runs.len() && runs[run_idx].text_range.end <= abs_start {
            run_idx += 1;
        }
        let style = if run_idx < runs.len()
            && runs[run_idx].text_range.start <= abs_start
            && abs_start < runs[run_idx].text_range.end
        {
            runs[run_idx].style
        } else {
            StyleFlags::NONE
        };

        let width = policy.grapheme_width(g);
        let first_char = g.chars().next().unwrap_or(' ');
        atoms.push(GraphemeAtom {
            byte_start: abs_start,
            byte_end: abs_end,
            width,
            style,
            first_char,
            is_ascii_space: g == " ",
        });
    }
}

fn trailing_space_width(atoms: &[GraphemeAtom]) -> u16 {
    atoms
        .iter()
        .rev()
        .take_while(|a| a.is_ascii_space)
        .map(|a| a.width as u16)
        .sum()
}

fn compute_break_opportunities_into(seg: &str, atoms: &[GraphemeAtom], allow: &mut Vec<bool>) {
    let n = atoms.len();
    allow.clear();
    allow.resize(n, false);
    if n <= 1 {
        return;
    }

    let base_abs = atoms[0].byte_start as usize;

    let mut atom_idx = 0usize;
    for (brk_rel, _kind) in linebreaks(seg) {
        if brk_rel == 0 || brk_rel >= seg.len() {
            continue;
        }
        let target_abs = (base_abs + brk_rel) as u32;
        while atom_idx < n && atoms[atom_idx].byte_start < target_abs {
            atom_idx += 1;
        }
        if atom_idx > 0 && atom_idx < n && atoms[atom_idx].byte_start == target_abs {
            allow[atom_idx] = true;
        }
    }

    for i in 1..n {
        let prev = atoms[i - 1].first_char;
        let curr = atoms[i].first_char;

        if (prev == '\u{2014}' && curr == '\u{2014}')
            || (prev == '\u{2026}' && curr == '\u{2026}')
            || (prev == '\u{2015}' && curr == '\u{2015}')
        {
            allow[i] = false;
            continue;
        }

        if is_no_line_start(curr) {
            allow[i] = false;
            continue;
        }

        if is_no_line_end(prev) {
            allow[i] = false;
            continue;
        }
    }
}

#[inline]
pub fn is_no_line_start(c: char) -> bool {
    matches!(
        c,
        '\u{FF0C}'
            | '\u{3002}'
            | '\u{3001}'
            | '\u{FF1B}'
            | '\u{FF1A}'
            | '\u{FF1F}'
            | '\u{FF01}'
            | '\u{300B}'
            | '\u{300D}'
            | '\u{300F}'
            | '\u{3011}'
            | '\u{3015}'
            | '\u{3009}'
            | '\u{FF09}'
            | '\u{FF3D}'
            | '\u{FF5D}'
            | '\u{201D}'
            | '\u{2019}'
            | '\u{00B7}'
            | '\u{2026}'
            | '\u{2014}'
            | '\u{2015}'
            | '\u{FF5E}'
            | '\u{2236}'
            | '\u{FE51}'
            | '\u{FE52}'
            | '\u{FE54}'
            | '\u{FE55}'
            | '\u{FE56}'
            | '\u{FE57}'
            | '\u{FF05}'
            | '\u{2030}'
            | '\u{2103}'
            | '\u{2109}'
            | '\u{00B0}'
            | '\u{2032}'
            | '\u{2033}'
            | ','
            | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
    )
}

#[inline]
pub fn is_no_line_end(c: char) -> bool {
    matches!(
        c,
        '\u{300A}'
            | '\u{300C}'
            | '\u{300E}'
            | '\u{3010}'
            | '\u{3014}'
            | '\u{3008}'
            | '\u{FF08}'
            | '\u{FF3B}'
            | '\u{FF5B}'
            | '\u{201C}'
            | '\u{2018}'
            | '\u{FFE5}'
            | '\u{00A5}'
            | '$'
            | '\u{00A3}'
            | '\u{20AC}'
            | '('
            | '['
            | '{'
    )
}

pub fn prefix_width(prefix: &LinePrefix, policy: &WidthPolicy) -> u16 {
    match prefix {
        LinePrefix::None => 0,
        LinePrefix::Indent(cols) => *cols,
        LinePrefix::QuoteBar => 2,
        LinePrefix::ListMarker {
            indent_cols,
            marker,
        } => indent_cols.saturating_add(policy.str_width(marker) as u16),
    }
}
