use crate::annotations::{Annotation, HighlightColor};
use crate::app::TocRect;
use crate::layout::WidthPolicy;
use crate::term::grid::{CellAttrs, CellGrid, CellStyle};
use crate::term::palette::{Color, Palette};
use crate::ui::{PanelTab, truncate_to_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabBarHit {
    pub y: u16,
    pub toc_x_start: u16,
    pub toc_x_end: u16,
    pub ann_x_start: u16,
    pub ann_x_end: u16,
}

impl TabBarHit {
    pub fn hit_test(&self, col: u16, row: u16) -> Option<PanelTab> {
        if row != self.y {
            return None;
        }
        if col >= self.toc_x_start && col < self.toc_x_end {
            Some(PanelTab::Toc)
        } else if col >= self.ann_x_start && col < self.ann_x_end {
            Some(PanelTab::Annotations)
        } else {
            None
        }
    }
}

pub fn paint_panel_tabs(
    grid: &mut CellGrid,
    tr: TocRect,
    active_tab: PanelTab,
    ann_count: usize,
    panel_bg: Color,
    policy: &WidthPolicy,
    palette: &Palette,
) -> TabBarHit {
    let mut active_style = palette.text_on(panel_bg);
    active_style.attrs = active_style.attrs.union(CellAttrs::BOLD);
    let inactive_style = palette.muted_on(panel_bg);

    let toc_style = if active_tab == PanelTab::Toc {
        active_style
    } else {
        inactive_style
    };
    let ann_style = if active_tab == PanelTab::Annotations {
        active_style
    } else {
        inactive_style
    };

    let ann_label = if ann_count > 0 {
        format!("Notes {ann_count}")
    } else {
        "Notes".to_owned()
    };

    let y = tr.tab_y;
    let start_x = tr.inner_x;
    let max_x = tr.inner_x + tr.inner_w;
    let mut x = start_x;

    let toc_x_start = x;
    let toc_w = grid.put_str(x, y, max_x.saturating_sub(x), "Contents", policy, toc_style);
    x += toc_w;
    let toc_x_end = x;

    x = x.saturating_add(2);

    let ann_x_start = x;
    let ann_w = grid.put_str(x, y, max_x.saturating_sub(x), &ann_label, policy, ann_style);
    x += ann_w;
    let ann_x_end = x;

    TabBarHit {
        y,
        toc_x_start,
        toc_x_end,
        ann_x_start,
        ann_x_end,
    }
}

#[derive(Debug, Clone)]
pub enum AnnRowKind {
    ChapterGroup(String),
    Excerpt {
        color: HighlightColor,
        text: String,
        stale: bool,
    },
    Note {
        color: HighlightColor,
        text: String,
        stale: bool,
    },
    Spacer,
}

#[derive(Debug, Clone)]
pub struct AnnVisualRow {
    pub ann_idx: Option<usize>,
    pub kind: AnnRowKind,
}

#[derive(Debug, Default)]
pub struct AnnotationListState {
    pub cursor: usize,
    pub scroll_row: usize,
    pub confirm_delete_id: Option<String>,
    pub last_rows: Vec<AnnVisualRow>,
}

impl AnnotationListState {
    pub fn clamp_cursor(&mut self, count: usize) {
        if count == 0 {
            self.cursor = 0;
            self.scroll_row = 0;
            self.confirm_delete_id = None;
        } else if self.cursor >= count {
            self.cursor = count - 1;
        }
    }

    pub fn cancel_delete(&mut self) {
        self.confirm_delete_id = None;
    }

    pub fn selected_id<'a>(&self, annotations: &'a [Annotation]) -> Option<&'a str> {
        annotations.get(self.cursor).map(|a| a.id.as_str())
    }

    pub fn move_down<F>(
        &mut self,
        annotations: &[Annotation],
        chapter_title_for: F,
        inner_w: u16,
        list_h: usize,
        policy: &WidthPolicy,
    ) where
        F: Fn(usize) -> String,
    {
        self.confirm_delete_id = None;
        if self.cursor + 1 < annotations.len() {
            self.cursor += 1;
            self.ensure_cursor_visible(
                annotations,
                chapter_title_for,
                inner_w,
                list_h,
                policy,
                false,
            );
        }
    }

    pub fn move_up<F>(
        &mut self,
        annotations: &[Annotation],
        chapter_title_for: F,
        inner_w: u16,
        list_h: usize,
        policy: &WidthPolicy,
    ) where
        F: Fn(usize) -> String,
    {
        self.confirm_delete_id = None;
        if self.cursor > 0 {
            self.cursor -= 1;
            self.ensure_cursor_visible(
                annotations,
                chapter_title_for,
                inner_w,
                list_h,
                policy,
                false,
            );
        }
    }

    pub fn scroll_by<F>(
        &mut self,
        delta: isize,
        annotations: &[Annotation],
        chapter_title_for: F,
        inner_w: u16,
        list_h: usize,
        policy: &WidthPolicy,
    ) where
        F: Fn(usize) -> String,
    {
        let total = self
            .build_visual_rows(annotations, chapter_title_for, inner_w, policy)
            .len();
        let max_scroll = total.saturating_sub(list_h);
        if delta > 0 {
            self.scroll_row = self
                .scroll_row
                .saturating_add(delta as usize)
                .min(max_scroll);
        } else {
            self.scroll_row = self.scroll_row.saturating_sub((-delta) as usize);
        }
    }

    pub fn ensure_cursor_visible<F>(
        &mut self,
        annotations: &[Annotation],
        chapter_title_for: F,
        inner_w: u16,
        list_h: usize,
        policy: &WidthPolicy,
        center: bool,
    ) where
        F: Fn(usize) -> String,
    {
        self.clamp_cursor(annotations.len());
        if list_h == 0 || annotations.is_empty() {
            self.scroll_row = 0;
            return;
        }
        let rows = self.build_visual_rows(annotations, chapter_title_for, inner_w, policy);
        let Some(first_row) = rows.iter().position(|r| r.ann_idx == Some(self.cursor)) else {
            self.scroll_row = 0;
            return;
        };
        let last_row = rows
            .iter()
            .rposition(|r| r.ann_idx == Some(self.cursor))
            .unwrap_or(first_row);

        let max_scroll = rows.len().saturating_sub(list_h);
        if center {
            self.scroll_row = first_row.saturating_sub(list_h / 2).min(max_scroll);
        } else if first_row < self.scroll_row {
            self.scroll_row = first_row;
        } else if last_row >= self.scroll_row + list_h {
            self.scroll_row = (last_row + 1).saturating_sub(list_h).min(max_scroll);
        }
    }

    pub fn press_delete(&mut self, annotations: &[Annotation]) -> Option<String> {
        let cur_id = self.selected_id(annotations)?.to_owned();
        if self.confirm_delete_id.as_deref() == Some(cur_id.as_str()) {
            self.confirm_delete_id = None;
            Some(cur_id)
        } else {
            self.confirm_delete_id = Some(cur_id);
            None
        }
    }

    pub fn hit_test_row(&self, rel_row: usize) -> Option<usize> {
        let idx = self.scroll_row + rel_row;
        self.last_rows.get(idx)?.ann_idx
    }

    pub fn build_visual_rows<F>(
        &self,
        annotations: &[Annotation],
        chapter_title_for: F,
        inner_w: u16,
        policy: &WidthPolicy,
    ) -> Vec<AnnVisualRow>
    where
        F: Fn(usize) -> String,
    {
        let mut rows = Vec::with_capacity(annotations.len() * 3 + 4);
        let bar_w = policy.grapheme_width("▎").max(1) as u16;
        let header_avail = inner_w.max(4);
        let text_avail = inner_w.saturating_sub(bar_w + 1).max(4);

        let mut last_chapter: Option<usize> = None;
        for (idx, ann) in annotations.iter().enumerate() {
            if last_chapter != Some(ann.chapter) {
                if last_chapter.is_some() {
                    rows.push(AnnVisualRow {
                        ann_idx: None,
                        kind: AnnRowKind::Spacer,
                    });
                }
                let raw_ch = chapter_title_for(ann.chapter);
                let ch_label = if raw_ch.trim().is_empty() {
                    format!("Chapter {}", ann.chapter + 1)
                } else {
                    raw_ch.trim().to_owned()
                };
                rows.push(AnnVisualRow {
                    ann_idx: None,
                    kind: AnnRowKind::ChapterGroup(truncate_to_width(
                        &ch_label,
                        header_avail,
                        policy,
                    )),
                });
                last_chapter = Some(ann.chapter);
            } else {
                rows.push(AnnVisualRow {
                    ann_idx: None,
                    kind: AnnRowKind::Spacer,
                });
            }

            let excerpt_single: String = ann.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let excerpt_display = if ann.stale {
                format!("{excerpt_single} [stale]")
            } else {
                excerpt_single
            };
            rows.push(AnnVisualRow {
                ann_idx: Some(idx),
                kind: AnnRowKind::Excerpt {
                    color: ann.color,
                    text: truncate_to_width(&excerpt_display, text_avail, policy),
                    stale: ann.stale,
                },
            });

            if let Some(first_note_line) = ann.note.lines().find(|l| !l.trim().is_empty()) {
                rows.push(AnnVisualRow {
                    ann_idx: Some(idx),
                    kind: AnnRowKind::Note {
                        color: ann.color,
                        text: truncate_to_width(first_note_line.trim(), text_avail, policy),
                        stale: ann.stale,
                    },
                });
            }
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint<F>(
        &mut self,
        grid: &mut CellGrid,
        tr: TocRect,
        annotations: &[Annotation],
        chapter_title_for: F,
        focused: bool,
        panel_bg: Color,
        policy: &WidthPolicy,
        palette: &Palette,
    ) where
        F: Fn(usize) -> String,
    {
        self.clamp_cursor(annotations.len());
        let rows = self.build_visual_rows(annotations, chapter_title_for, tr.inner_w, policy);

        let muted_style = palette.muted_on(panel_bg);

        if annotations.is_empty() {
            self.last_rows.clear();
            if tr.list_h >= 1 {
                grid.put_str(
                    tr.inner_x,
                    tr.list_y,
                    tr.inner_w,
                    &truncate_to_width("No annotations", tr.inner_w, policy),
                    policy,
                    muted_style,
                );
            }
            return;
        }

        let has_confirm = self.confirm_delete_id.is_some();
        let body_h = if has_confirm && tr.list_h > 1 {
            tr.list_h - 1
        } else {
            tr.list_h
        };
        let bar_w = policy.grapheme_width("▎").max(1);
        let text_x = tr.inner_x + bar_w as u16 + 1;
        let text_max_w = (tr.inner_x + tr.inner_w).saturating_sub(text_x);

        for i in 0..body_h {
            let idx = self.scroll_row + i;
            let Some(vrow) = rows.get(idx) else {
                break;
            };
            let y = tr.list_y + i as u16;
            let is_cursor = focused && vrow.ann_idx == Some(self.cursor);

            let row_bg = if is_cursor {
                let cs = palette.cursor_style();
                grid.fill_rect(tr.outer_x, y, tr.outer_w, 1, cs);
                cs
            } else {
                palette.text_on(panel_bg)
            };

            match &vrow.kind {
                AnnRowKind::ChapterGroup(title) => {
                    grid.put_str(tr.inner_x, y, tr.inner_w, title, policy, muted_style);
                }
                AnnRowKind::Excerpt { color, text, stale } => {
                    let hp = palette.highlights[color.index()];
                    let bar_fg = if *stale { palette.faint_fg } else { hp.dot_fg };
                    let bar_style = if is_cursor {
                        CellStyle {
                            fg: bar_fg,
                            bg: row_bg.bg,
                            attrs: row_bg.attrs,
                        }
                    } else {
                        palette.dot_on(bar_fg, panel_bg, false)
                    };
                    grid.put_grapheme(tr.inner_x, y, "▎", bar_w, bar_style);

                    let excerpt_style = if *stale && !is_cursor {
                        palette.muted_on(panel_bg)
                    } else {
                        row_bg
                    };
                    grid.put_str(text_x, y, text_max_w, text, policy, excerpt_style);
                }
                AnnRowKind::Note { color, text, stale } => {
                    let hp = palette.highlights[color.index()];
                    let bar_fg = if *stale { palette.faint_fg } else { hp.dot_fg };
                    let bar_style = if is_cursor {
                        CellStyle {
                            fg: bar_fg,
                            bg: row_bg.bg,
                            attrs: row_bg.attrs,
                        }
                    } else {
                        palette.dot_on(bar_fg, panel_bg, false)
                    };
                    grid.put_grapheme(tr.inner_x, y, "▎", bar_w, bar_style);

                    let note_style = if is_cursor && palette.surface_reverse {
                        CellStyle {
                            fg: Color::Default,
                            bg: Color::Default,
                            attrs: CellAttrs::DIM,
                        }
                    } else if is_cursor && palette.toc_cursor_reverse {
                        row_bg
                    } else {
                        palette.muted_on(row_bg.bg)
                    };
                    grid.put_str(text_x, y, text_max_w, text, policy, note_style);
                }
                AnnRowKind::Spacer => {}
            }
        }

        if has_confirm && tr.list_h >= 1 {
            let cy = tr.list_y + (tr.list_h - 1) as u16;
            let mut confirm_style = palette.cursor_style();
            confirm_style.attrs = confirm_style.attrs.union(CellAttrs::BOLD);
            grid.fill_rect(tr.outer_x, cy, tr.outer_w, 1, confirm_style);
            let prompt = truncate_to_width("Delete? d / Esc", tr.inner_w, policy);
            grid.put_str(tr.inner_x, cy, tr.inner_w, &prompt, policy, confirm_style);
        }

        self.last_rows = rows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::TextPos;
    use crate::app::compute_geometry;
    use crate::term::grid::FrameRenderer;
    use std::num::NonZeroU16;

    fn sample_anns() -> Vec<Annotation> {
        vec![
            Annotation {
                id: "1".into(),
                chapter: 0,
                start: TextPos { block: 0, byte: 0 },
                end: TextPos { block: 0, byte: 18 },
                text: "First highlighted excerpt text".into(),
                color: HighlightColor::Yellow,
                note: "First note line\nSecond note line".into(),
                created: "2026-12-21T06:00:00Z".into(),
                updated: "2026-12-21T06:00:00Z".into(),
                stale: false,
            },
            Annotation {
                id: "1b".into(),
                chapter: 0,
                start: TextPos { block: 2, byte: 0 },
                end: TextPos { block: 2, byte: 12 },
                text: "Second excerpt in same chapter".into(),
                color: HighlightColor::Green,
                note: String::new(),
                created: "2026-12-21T06:02:00Z".into(),
                updated: "2026-12-21T06:02:00Z".into(),
                stale: false,
            },
            Annotation {
                id: "2".into(),
                chapter: 1,
                start: TextPos { block: 2, byte: 0 },
                end: TextPos { block: 2, byte: 12 },
                text: "Chapter two excerpt without note".into(),
                color: HighlightColor::Magenta,
                note: String::new(),
                created: "2026-12-21T06:05:00Z".into(),
                updated: "2026-12-21T06:05:00Z".into(),
                stale: true,
            },
        ]
    }

    #[test]
    fn delete_requires_two_step_confirmation_and_nav_cancels() {
        let anns = sample_anns();
        let policy = WidthPolicy::narrow();
        let mut st = AnnotationListState::default();

        assert_eq!(st.press_delete(&anns), None);
        assert_eq!(st.confirm_delete_id.as_deref(), Some("1"));

        st.move_down(&anns, |_| "Ch".into(), 28, 20, &policy);
        assert_eq!(st.cursor, 1);
        assert_eq!(st.confirm_delete_id, None);

        assert_eq!(st.press_delete(&anns), None);
        assert_eq!(st.press_delete(&anns).as_deref(), Some("1b"));
    }

    #[test]
    fn tab_bar_and_grouped_annotation_cards_paint_borderless_and_hit_test_cleanly() {
        let policy = WidthPolicy::narrow();
        let palette = Palette::fallback();
        let geom = compute_geometry(80, 24, true);
        let mut renderer = FrameRenderer::new(80, 24);
        let panel_bg = palette.surface_elevated_bg;

        let tabs = paint_panel_tabs(
            renderer.grid_mut(),
            geom.toc,
            PanelTab::Annotations,
            3,
            panel_bg,
            &policy,
            &palette,
        );
        assert_eq!(tabs.hit_test(tabs.toc_x_start, tabs.y), Some(PanelTab::Toc));
        assert_eq!(
            tabs.hit_test(tabs.ann_x_start, tabs.y),
            Some(PanelTab::Annotations)
        );
        assert_eq!(tabs.hit_test(tabs.toc_x_start, tabs.y + 1), None);

        let anns = sample_anns();
        let mut list = AnnotationListState::default();
        list.paint(
            renderer.grid_mut(),
            geom.toc,
            &anns,
            |ch| format!("Ch {}", ch + 1),
            true,
            panel_bg,
            &policy,
            &palette,
        );
        assert_eq!(list.hit_test_row(0), None);
        assert_eq!(list.hit_test_row(1), Some(0));
        assert_eq!(list.hit_test_row(2), Some(0));
        assert_eq!(list.hit_test_row(3), None);
        assert_eq!(list.hit_test_row(4), Some(1));
        assert_eq!(list.hit_test_row(6), None);
        assert_eq!(list.hit_test_row(7), Some(2));

        let (bytes, _) = renderer.encode_frame();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(24).unwrap(),
            NonZeroU16::new(80).unwrap(),
            0,
        );
        vt.process(bytes);
        let screen = vt.screen().contents();
        assert!(screen.contains("Contents  Notes 3"));
        assert!(!screen.contains('|'));
        assert!(!screen.contains("(3)"));
        assert!(!screen.contains('↳'));
        assert!(screen.contains('▎'));
        assert_eq!(screen.matches("Ch 1").count(), 1);
        assert_eq!(screen.matches("Ch 2").count(), 1);
    }
}
