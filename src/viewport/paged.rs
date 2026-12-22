use std::ops::Range;

use crate::layout::{LaidOutChapter, VisualLineKind};

#[derive(Debug, Clone, Default)]
pub struct PageIndex {
    pub pages: Vec<Range<usize>>,
    pub view_height: usize,
}

impl PageIndex {
    pub fn build(layout: &LaidOutChapter, view_height: usize) -> Self {
        let h = view_height.max(1);
        let pages = paginate_forward(layout, 0, layout.lines.len(), h);
        Self {
            pages,
            view_height: h,
        }
    }

    pub fn build_anchored(
        layout: &LaidOutChapter,
        view_height: usize,
        anchor_line: usize,
    ) -> (Self, usize) {
        let h = view_height.max(1);
        let total = layout.lines.len();
        if total == 0 {
            return (
                Self {
                    pages: std::iter::once(0..0).collect(),
                    view_height: h,
                },
                0,
            );
        }

        let mut target = anchor_line.min(total.saturating_sub(1));
        while target < total && layout.lines[target].kind == VisualLineKind::Blank {
            target += 1;
        }
        if target >= total {
            let idx = Self::build(layout, h);
            let p = idx.page_count().saturating_sub(1);
            return (idx, p);
        }

        let has_visible_before = layout.lines[..target]
            .iter()
            .any(|l| l.kind != VisualLineKind::Blank);
        if !has_visible_before {
            let idx = Self::build(layout, h);
            let p = idx.page_for_line(target);
            return (idx, p);
        }

        let mut before_pages = Vec::new();
        let mut end = target;
        while end > 0 {
            let mut trimmed_end = end;
            while trimmed_end > 0 && layout.lines[trimmed_end - 1].kind == VisualLineKind::Blank {
                trimmed_end -= 1;
            }
            if trimmed_end == 0 {
                break;
            }
            let mut start = trimmed_end.saturating_sub(h);
            while start < trimmed_end && layout.lines[start].kind == VisualLineKind::Blank {
                start += 1;
            }
            if start < trimmed_end {
                before_pages.push(start..trimmed_end);
            }
            end = start;
        }
        before_pages.reverse();

        let after_pages = paginate_forward(layout, target, total, h);
        let cur_page = before_pages.len();
        let mut pages = before_pages;
        pages.extend(after_pages);

        if pages.is_empty() {
            pages.push(0..1.min(total));
            return (
                Self {
                    pages,
                    view_height: h,
                },
                0,
            );
        }
        let cur_page = cur_page.min(pages.len() - 1);
        (
            Self {
                pages,
                view_height: h,
            },
            cur_page,
        )
    }

    #[inline]
    pub fn page_count(&self) -> usize {
        self.pages.len().max(1)
    }

    pub fn page_range(&self, page: usize) -> Range<usize> {
        let idx = page.min(self.pages.len().saturating_sub(1));
        self.pages.get(idx).cloned().unwrap_or(0..0)
    }

    pub fn page_for_line(&self, line_idx: usize) -> usize {
        for (i, r) in self.pages.iter().enumerate() {
            if line_idx < r.end {
                return i;
            }
        }
        self.pages.len().saturating_sub(1)
    }
}

fn paginate_forward(
    layout: &LaidOutChapter,
    start_line: usize,
    total: usize,
    h: usize,
) -> Vec<Range<usize>> {
    let lines = &layout.lines;
    let mut pages = Vec::new();
    if start_line >= total {
        pages.push(start_line..start_line);
        return pages;
    }

    let mut cursor = start_line;
    while cursor < total {
        while cursor < total && lines[cursor].kind == VisualLineKind::Blank {
            cursor += 1;
        }
        if cursor >= total {
            if pages.is_empty() {
                pages.push(start_line..total.min(start_line + h));
            }
            break;
        }

        let mut end = (cursor + h).min(total);

        if end < total && h >= 4 {
            let mut probe = end;
            while probe > cursor && lines[probe - 1].kind == VisualLineKind::Blank {
                probe -= 1;
            }
            if probe > cursor && lines[probe - 1].is_heading {
                let heading_blk = lines[probe - 1].block_idx;
                let mut h_start = probe - 1;
                while h_start > cursor
                    && lines[h_start - 1].block_idx == heading_blk
                    && lines[h_start - 1].is_heading
                {
                    h_start -= 1;
                }
                let has_prior_content = lines[cursor..h_start]
                    .iter()
                    .any(|l| l.kind != VisualLineKind::Blank);
                if has_prior_content && h_start > cursor {
                    end = h_start;
                }
            }
        }

        if end == cursor {
            end = (cursor + 1).min(total);
        }
        pages.push(cursor..end);
        cursor = end;
    }

    if pages.is_empty() {
        pages.push(start_line..(start_line + 1).min(total));
    }
    pages
}
