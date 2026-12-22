pub mod paged;
pub mod scroll;

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::doc::ChapterDoc;
use crate::epub::EpubBook;
use crate::layout::{LaidOutChapter, WidthPolicy, layout_chapter_with_config};
use crate::settings::LayoutConfig;
use crate::viewport::paged::PageIndex;
use crate::viewport::scroll::{CHAPTER_DIVIDER_ROWS, ScreenRow, ScrollPos};

const LRU_CAPACITY: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReadingAnchor {
    pub chapter: usize,
    pub block: u32,
    pub byte_offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReadingMode {
    #[default]
    Paged,
    Scroll,
}

impl ReadingMode {
    pub fn toggled(self) -> Self {
        match self {
            Self::Paged => Self::Scroll,
            Self::Scroll => Self::Paged,
        }
    }
}

struct CachedChapter {
    doc: Arc<ChapterDoc>,
    layout: Option<LaidOutChapter>,
    last_used: u64,
}

pub struct ChapterWindow {
    pub book: EpubBook,
    cache: HashMap<usize, CachedChapter>,
    tick: u64,
    prefetch_tx: Option<Sender<usize>>,
    prefetch_rx: Option<Receiver<(usize, Arc<ChapterDoc>)>>,
    in_flight: HashSet<usize>,
    _worker: Option<JoinHandle<()>>,
}

impl ChapterWindow {
    pub fn new(book: EpubBook) -> Self {
        let (prefetch_tx, prefetch_rx, worker) = match book.spawn_loader() {
            Ok(mut loader) => {
                let (req_tx, req_rx) = mpsc::channel::<usize>();
                let (res_tx, res_rx) = mpsc::channel::<(usize, Arc<ChapterDoc>)>();
                let handle = thread::Builder::new()
                    .name("epubview-prefetch".to_string())
                    .spawn(move || {
                        while let Ok(ch_idx) = req_rx.recv() {
                            if let Ok(doc) = loader.load_chapter(ch_idx)
                                && res_tx.send((ch_idx, Arc::new(doc))).is_err()
                            {
                                break;
                            }
                        }
                    })
                    .ok();
                (Some(req_tx), Some(res_rx), handle)
            }
            Err(_) => (None, None, None),
        };

        Self {
            book,
            cache: HashMap::with_capacity(LRU_CAPACITY + 2),
            tick: 0,
            prefetch_tx,
            prefetch_rx,
            in_flight: HashSet::new(),
            _worker: worker,
        }
    }

    pub fn chapter_count(&self) -> usize {
        self.book.chapter_count()
    }

    pub fn poll_prefetched(&mut self) {
        let mut received = Vec::new();
        if let Some(rx) = &self.prefetch_rx {
            while let Ok(item) = rx.try_recv() {
                received.push(item);
            }
        }
        for (idx, doc) in received {
            self.in_flight.remove(&idx);
            if !self.cache.contains_key(&idx) {
                self.tick += 1;
                let t = self.tick;
                self.cache.insert(
                    idx,
                    CachedChapter {
                        doc,
                        layout: None,
                        last_used: t,
                    },
                );
                self.evict_if_needed(idx);
            }
        }
    }

    pub fn request_prefetch_neighbors(&mut self, center_chapter: usize) {
        let total = self.book.chapter_count();
        let neighbors = [
            center_chapter.checked_add(1).filter(|&i| i < total),
            center_chapter.checked_sub(1),
        ];
        for idx in neighbors.into_iter().flatten() {
            if !self.cache.contains_key(&idx)
                && !self.in_flight.contains(&idx)
                && let Some(tx) = &self.prefetch_tx
                && tx.send(idx).is_ok()
            {
                self.in_flight.insert(idx);
            }
        }
    }

    pub fn get_doc(&mut self, chapter_idx: usize) -> io::Result<(Arc<ChapterDoc>, u64)> {
        self.poll_prefetched();
        if let Some(entry) = self.cache.get_mut(&chapter_idx) {
            self.tick += 1;
            entry.last_used = self.tick;
            return Ok((Arc::clone(&entry.doc), 0));
        }

        let t0 = Instant::now();
        let doc = Arc::new(self.book.load_chapter(chapter_idx)?);
        let parse_us = t0.elapsed().as_micros() as u64;

        self.tick += 1;
        let t = self.tick;
        self.cache.insert(
            chapter_idx,
            CachedChapter {
                doc: Arc::clone(&doc),
                layout: None,
                last_used: t,
            },
        );
        self.evict_if_needed(chapter_idx);
        Ok((doc, parse_us))
    }

    pub fn ensure_laid_out(
        &mut self,
        chapter_idx: usize,
        width: u16,
        policy: &WidthPolicy,
        cfg: LayoutConfig,
    ) -> io::Result<(u64, u64)> {
        let (_, parse_us) = self.get_doc(chapter_idx)?;
        let entry = self.cache.get_mut(&chapter_idx).unwrap();
        let cfg_sig = cfg.signature();
        let needs_layout = match &entry.layout {
            Some(l) => {
                l.width != width || l.policy_sig != policy.signature || l.config_sig != cfg_sig
            }
            None => true,
        };
        if needs_layout {
            let t0 = Instant::now();
            let laid = layout_chapter_with_config(&entry.doc, width, policy, cfg);
            let layout_us = t0.elapsed().as_micros() as u64;
            entry.layout = Some(laid);
            Ok((parse_us, layout_us))
        } else {
            Ok((parse_us, 0))
        }
    }

    pub fn doc_ref(&self, chapter_idx: usize) -> Option<&ChapterDoc> {
        self.cache.get(&chapter_idx).map(|e| e.doc.as_ref())
    }

    pub fn doc_arc(&self, chapter_idx: usize) -> Option<Arc<ChapterDoc>> {
        self.cache.get(&chapter_idx).map(|e| Arc::clone(&e.doc))
    }

    pub fn layout_ref(&self, chapter_idx: usize) -> Option<&LaidOutChapter> {
        self.cache.get(&chapter_idx).and_then(|e| e.layout.as_ref())
    }

    fn evict_if_needed(&mut self, protect: usize) {
        while self.cache.len() > LRU_CAPACITY {
            let victim = self
                .cache
                .iter()
                .filter(|&(&k, _)| k != protect)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(&k, _)| k);
            match victim {
                Some(k) => {
                    self.cache.remove(&k);
                }
                None => break,
            }
        }
    }
}

pub struct Viewport {
    pub window: ChapterWindow,
    pub mode: ReadingMode,
    pub content_width: u16,
    pub view_height: usize,
    pub policy: WidthPolicy,
    pub layout_config: LayoutConfig,
    anchor: ReadingAnchor,
    page_index: PageIndex,
    cur_page: usize,
    scroll_top: ScrollPos,
    last_parse_us: u64,
    last_layout_us: u64,
}

impl Viewport {
    pub fn new(
        book: EpubBook,
        content_width: u16,
        view_height: usize,
        policy: WidthPolicy,
        initial_anchor: ReadingAnchor,
        initial_mode: ReadingMode,
    ) -> io::Result<Self> {
        Self::new_with_config(
            book,
            content_width,
            view_height,
            policy,
            LayoutConfig::default(),
            initial_anchor,
            initial_mode,
        )
    }

    pub fn new_with_config(
        book: EpubBook,
        content_width: u16,
        view_height: usize,
        policy: WidthPolicy,
        layout_config: LayoutConfig,
        initial_anchor: ReadingAnchor,
        initial_mode: ReadingMode,
    ) -> io::Result<Self> {
        let mut window = ChapterWindow::new(book);
        let ch_count = window.chapter_count();
        let chapter = initial_anchor.chapter.min(ch_count.saturating_sub(1));
        let anchor = ReadingAnchor {
            chapter,
            block: initial_anchor.block,
            byte_offset: initial_anchor.byte_offset,
        };

        let (parse_us, layout_us) =
            window.ensure_laid_out(chapter, content_width, &policy, layout_config)?;
        let laid = window.layout_ref(chapter).unwrap();
        let line_idx = laid.line_for_anchor(anchor.block, anchor.byte_offset);
        let (page_index, cur_page) = PageIndex::build_anchored(laid, view_height, line_idx);
        let scroll_top = ScrollPos::Line {
            chapter,
            line: line_idx,
        };

        window.request_prefetch_neighbors(chapter);

        let mut vp = Self {
            window,
            mode: initial_mode,
            content_width,
            view_height: view_height.max(1),
            policy,
            layout_config,
            anchor,
            page_index,
            cur_page,
            scroll_top,
            last_parse_us: parse_us,
            last_layout_us: layout_us,
        };
        vp.sync_anchor_from_view();
        Ok(vp)
    }

    pub fn new_lazy_for_gfx(
        book: EpubBook,
        content_width: u16,
        view_height: usize,
        policy: WidthPolicy,
        layout_config: LayoutConfig,
        initial_anchor: ReadingAnchor,
        initial_mode: ReadingMode,
    ) -> io::Result<Self> {
        let mut window = ChapterWindow::new(book);
        let ch_count = window.chapter_count();
        let chapter = initial_anchor.chapter.min(ch_count.saturating_sub(1));
        let anchor = ReadingAnchor {
            chapter,
            block: initial_anchor.block,
            byte_offset: initial_anchor.byte_offset,
        };

        let (_, parse_us) = window.get_doc(chapter)?;
        window.request_prefetch_neighbors(chapter);

        Ok(Self {
            window,
            mode: initial_mode,
            content_width,
            view_height: view_height.max(1),
            policy,
            layout_config,
            anchor,
            page_index: PageIndex::default(),
            cur_page: 0,
            scroll_top: ScrollPos::Line { chapter, line: 0 },
            last_parse_us: parse_us,
            last_layout_us: 0,
        })
    }

    pub fn set_pending_geometry(
        &mut self,
        content_width: u16,
        view_height: usize,
        layout_config: LayoutConfig,
    ) {
        self.content_width = content_width;
        self.view_height = view_height.max(1);
        self.layout_config = layout_config;
    }

    pub fn set_anchor_lazy(&mut self, anchor: ReadingAnchor) {
        self.anchor = anchor;
    }

    pub fn take_perf_us(&mut self) -> (u64, u64) {
        let out = (self.last_parse_us, self.last_layout_us);
        self.last_parse_us = 0;
        self.last_layout_us = 0;
        out
    }

    #[inline]
    pub fn anchor(&self) -> ReadingAnchor {
        self.anchor
    }

    #[inline]
    pub fn current_chapter(&self) -> usize {
        self.anchor.chapter
    }

    pub fn page_info(&self) -> (usize, usize) {
        (self.cur_page + 1, self.page_index.page_count())
    }

    pub fn resize(&mut self, content_width: u16, view_height: usize) -> io::Result<()> {
        self.update_layout(content_width, view_height, self.layout_config)
    }

    pub fn update_layout(
        &mut self,
        content_width: u16,
        view_height: usize,
        layout_config: LayoutConfig,
    ) -> io::Result<()> {
        let new_h = view_height.max(1);
        if self.content_width == content_width
            && self.view_height == new_h
            && self.layout_config == layout_config
        {
            return Ok(());
        }
        let anchor = self.anchor;
        self.content_width = content_width;
        self.view_height = new_h;
        self.layout_config = layout_config;

        let (p, l) = self.window.ensure_laid_out(
            anchor.chapter,
            self.content_width,
            &self.policy,
            self.layout_config,
        )?;
        self.last_parse_us += p;
        self.last_layout_us += l;

        let laid = self.window.layout_ref(anchor.chapter).unwrap();
        let line_idx = laid.line_for_anchor(anchor.block, anchor.byte_offset);
        let (page_index, cur_page) = PageIndex::build_anchored(laid, self.view_height, line_idx);
        self.page_index = page_index;
        self.cur_page = cur_page;
        self.scroll_top = ScrollPos::Line {
            chapter: anchor.chapter,
            line: line_idx,
        };
        self.sync_anchor_from_view();
        Ok(())
    }

    pub fn set_mode(&mut self, target_mode: ReadingMode) -> io::Result<()> {
        if self.mode != target_mode {
            self.toggle_mode()?;
        }
        Ok(())
    }

    pub fn toggle_mode(&mut self) -> io::Result<()> {
        self.set_mode_at_anchor(self.mode.toggled(), self.anchor)
    }

    pub fn set_mode_at_anchor(
        &mut self,
        target_mode: ReadingMode,
        anchor: ReadingAnchor,
    ) -> io::Result<()> {
        let ch = anchor
            .chapter
            .min(self.window.chapter_count().saturating_sub(1));
        self.mode = target_mode;

        let (p, l) = self.window.ensure_laid_out(
            ch,
            self.content_width,
            &self.policy,
            self.layout_config,
        )?;
        self.last_parse_us += p;
        self.last_layout_us += l;

        let laid = self.window.layout_ref(ch).unwrap();
        let line_idx = laid.line_for_anchor(anchor.block, anchor.byte_offset);
        match self.mode {
            ReadingMode::Paged => {
                let (page_index, cur_page) =
                    PageIndex::build_anchored(laid, self.view_height, line_idx);
                self.page_index = page_index;
                self.cur_page = cur_page;
            }
            ReadingMode::Scroll => {
                self.scroll_top = ScrollPos::Line {
                    chapter: ch,
                    line: line_idx,
                };
            }
        }
        self.anchor = ReadingAnchor {
            chapter: ch,
            block: anchor.block,
            byte_offset: anchor.byte_offset,
        };
        self.window.request_prefetch_neighbors(ch);
        self.sync_anchor_from_view();
        Ok(())
    }

    pub fn jump_to_chapter(
        &mut self,
        chapter_idx: usize,
        anchor_id: Option<&str>,
    ) -> io::Result<()> {
        let ch = chapter_idx.min(self.window.chapter_count().saturating_sub(1));
        let (p, l) = self.window.ensure_laid_out(
            ch,
            self.content_width,
            &self.policy,
            self.layout_config,
        )?;
        self.last_parse_us += p;
        self.last_layout_us += l;

        let (blk, off) = anchor_id
            .and_then(|id| self.window.doc_ref(ch)?.anchors.get(id).copied())
            .unwrap_or((0, 0));

        let laid = self.window.layout_ref(ch).unwrap();
        let line_idx = laid.line_for_anchor(blk, off);
        let (page_index, cur_page) = PageIndex::build_anchored(laid, self.view_height, line_idx);
        self.page_index = page_index;
        self.cur_page = cur_page;
        self.scroll_top = ScrollPos::Line {
            chapter: ch,
            line: line_idx,
        };
        self.anchor = ReadingAnchor {
            chapter: ch,
            block: blk,
            byte_offset: off,
        };
        self.window.request_prefetch_neighbors(ch);
        self.sync_anchor_from_view();
        Ok(())
    }

    pub fn jump_to_anchor(&mut self, target: ReadingAnchor) -> io::Result<()> {
        let ch = target
            .chapter
            .min(self.window.chapter_count().saturating_sub(1));
        let (p, l) = self.window.ensure_laid_out(
            ch,
            self.content_width,
            &self.policy,
            self.layout_config,
        )?;
        self.last_parse_us += p;
        self.last_layout_us += l;

        let laid = self.window.layout_ref(ch).unwrap();
        let line_idx = laid.line_for_anchor(target.block, target.byte_offset);
        let page_index = PageIndex::build(laid, self.view_height);
        let cur_page = page_index.page_for_line(line_idx);
        self.page_index = page_index;
        self.cur_page = cur_page;
        self.scroll_top = ScrollPos::Line {
            chapter: ch,
            line: line_idx.saturating_sub(2),
        };
        self.anchor = ReadingAnchor {
            chapter: ch,
            block: target.block,
            byte_offset: target.byte_offset,
        };
        self.window.request_prefetch_neighbors(ch);
        self.sync_anchor_from_view();
        Ok(())
    }

    pub fn next_page(&mut self) -> io::Result<bool> {
        self.next_page_step(1)
    }

    pub fn next_page_step(&mut self, step: usize) -> io::Result<bool> {
        let step = step.max(1);
        let total = self.page_index.page_count();
        if self.cur_page + step < total {
            self.cur_page += step;
            self.sync_anchor_from_view();
            return Ok(true);
        }
        let next_ch = self.anchor.chapter + 1;
        if next_ch < self.window.chapter_count() {
            self.jump_to_chapter(next_ch, None)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn prev_page(&mut self) -> io::Result<bool> {
        self.prev_page_step(1)
    }

    pub fn prev_page_step(&mut self, step: usize) -> io::Result<bool> {
        let step = step.max(1);
        if self.cur_page > 0 {
            self.cur_page = self.cur_page.saturating_sub(step);
            self.sync_anchor_from_view();
            return Ok(true);
        }
        if self.anchor.chapter > 0 {
            let prev_ch = self.anchor.chapter - 1;
            let (p, l) = self.window.ensure_laid_out(
                prev_ch,
                self.content_width,
                &self.policy,
                self.layout_config,
            )?;
            self.last_parse_us += p;
            self.last_layout_us += l;

            let laid = self.window.layout_ref(prev_ch).unwrap();
            self.page_index = PageIndex::build(laid, self.view_height);
            let total = self.page_index.page_count();
            self.cur_page = if step >= 2 && total >= 2 {
                (total - 1) & !1
            } else {
                total.saturating_sub(1)
            };
            self.anchor.chapter = prev_ch;
            self.window.request_prefetch_neighbors(prev_ch);
            self.sync_anchor_from_view();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn scroll_lines(&mut self, delta: isize) -> io::Result<bool> {
        if delta == 0 {
            return Ok(false);
        }
        let orig = self.scroll_top;
        if delta > 0 {
            for _ in 0..delta {
                if !self.can_scroll_down_one()? {
                    break;
                }
                if let Some(next) = self.step_pos_down(self.scroll_top)? {
                    self.scroll_top = next;
                } else {
                    break;
                }
            }
        } else {
            for _ in 0..(-delta) {
                if let Some(prev) = self.step_pos_up(self.scroll_top)? {
                    self.scroll_top = prev;
                } else {
                    break;
                }
            }
        }
        if self.scroll_top != orig {
            let ch = self.scroll_top.chapter();
            self.window.request_prefetch_neighbors(ch);
            self.sync_anchor_from_view();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn visible_rows(&mut self) -> io::Result<Vec<ScreenRow>> {
        self.window.poll_prefetched();
        match self.mode {
            ReadingMode::Paged => {
                let ch = self.anchor.chapter;
                let (p, l) = self.window.ensure_laid_out(
                    ch,
                    self.content_width,
                    &self.policy,
                    self.layout_config,
                )?;
                self.last_parse_us += p;
                self.last_layout_us += l;
                Ok(self.build_page_rows(ch, self.cur_page))
            }
            ReadingMode::Scroll => {
                let mut rows = Vec::with_capacity(self.view_height);
                let mut cur = Some(self.scroll_top);
                while rows.len() < self.view_height {
                    let Some(pos) = cur else {
                        rows.push(ScreenRow::Empty);
                        continue;
                    };
                    match pos {
                        ScrollPos::Line { chapter, line } => {
                            let (p, l) = self.window.ensure_laid_out(
                                chapter,
                                self.content_width,
                                &self.policy,
                                self.layout_config,
                            )?;
                            self.last_parse_us += p;
                            self.last_layout_us += l;
                            rows.push(ScreenRow::ChapterLine {
                                chapter_idx: chapter,
                                line_idx: line,
                            });
                        }
                        ScrollPos::Divider { chapter, row } => {
                            rows.push(ScreenRow::ChapterDivider {
                                chapter_idx: chapter,
                                divider_row: row,
                            });
                        }
                    }
                    cur = self.step_pos_down(pos)?;
                }
                Ok(rows)
            }
        }
    }

    pub fn visible_spread_rows(
        &mut self,
        columns: u8,
    ) -> io::Result<(Vec<ScreenRow>, Option<Vec<ScreenRow>>)> {
        let left = self.visible_rows()?;
        if columns >= 2 && self.mode == ReadingMode::Paged {
            let ch = self.anchor.chapter;
            let right = if self.cur_page + 1 < self.page_index.page_count() {
                self.build_page_rows(ch, self.cur_page + 1)
            } else {
                vec![ScreenRow::Empty; self.view_height]
            };
            Ok((left, Some(right)))
        } else {
            Ok((left, None))
        }
    }

    fn build_page_rows(&self, ch: usize, page_idx: usize) -> Vec<ScreenRow> {
        let mut rows = Vec::with_capacity(self.view_height);
        let range = self.page_index.page_range(page_idx);
        let line_count = range.end.saturating_sub(range.start);
        let is_pure_placeholder = line_count > 0
            && line_count < self.view_height
            && self.window.layout_ref(ch).is_some_and(|laid| {
                range
                    .clone()
                    .all(|idx| laid.lines.get(idx).is_some_and(|l| l.is_placeholder))
            });
        if is_pure_placeholder {
            let top_pad = (self.view_height - line_count) / 2;
            for _ in 0..top_pad {
                rows.push(ScreenRow::Empty);
            }
        }
        for line_idx in range {
            if rows.len() >= self.view_height {
                break;
            }
            rows.push(ScreenRow::ChapterLine {
                chapter_idx: ch,
                line_idx,
            });
        }
        while rows.len() < self.view_height {
            rows.push(ScreenRow::Empty);
        }
        rows
    }

    pub fn progress_label(&self) -> String {
        self.progress_label_for_columns(1)
    }

    pub fn progress_percent_label(&self, columns: u8) -> String {
        format!("{}%", self.progress_percent(columns))
    }

    fn progress_percent(&self, columns: u8) -> u8 {
        let ch = self.anchor.chapter;
        let (_, total) = self.page_info();
        let right_page =
            if columns >= 2 && self.mode == ReadingMode::Paged && self.cur_page + 1 < total {
                self.cur_page + 1
            } else {
                self.cur_page
            };

        let ch_frac = if let Some(laid) = self.window.layout_ref(ch) {
            let total_lines = laid.lines.len().max(1);
            let bottom_line = match self.mode {
                ReadingMode::Paged => {
                    let r = self.page_index.page_range(right_page);
                    r.end.min(total_lines)
                }
                ReadingMode::Scroll => {
                    let line = match self.scroll_top {
                        ScrollPos::Line { line, .. } => line,
                        ScrollPos::Divider { .. } => 0,
                    };
                    (line + self.view_height).min(total_lines)
                }
            };
            bottom_line as f64 / total_lines as f64
        } else {
            0.0
        };

        let book_frac = self.window.book.book_progress(ch, ch_frac);
        (book_frac * 100.0).round().clamp(0.0, 100.0) as u8
    }

    pub fn progress_label_for_columns(&self, columns: u8) -> String {
        let (cur, total) = self.page_info();
        let right_page =
            if columns >= 2 && self.mode == ReadingMode::Paged && self.cur_page + 1 < total {
                self.cur_page + 1
            } else {
                self.cur_page
            };
        let pct = self.progress_percent(columns);

        match self.mode {
            ReadingMode::Paged => {
                if right_page > self.cur_page {
                    format!("{}-{}/{total} · {pct}%", cur, cur + 1)
                } else {
                    format!("{cur}/{total} · {pct}%")
                }
            }
            ReadingMode::Scroll => format!("{pct}%"),
        }
    }

    fn sync_anchor_from_view(&mut self) {
        match self.mode {
            ReadingMode::Paged => {
                let ch = self.anchor.chapter;
                let range = self.page_index.page_range(self.cur_page);
                if let Some(laid) = self.window.layout_ref(ch) {
                    let (blk, off) = laid.anchor_at_line(range.start);
                    self.anchor = ReadingAnchor {
                        chapter: ch,
                        block: blk,
                        byte_offset: off,
                    };
                }
            }
            ReadingMode::Scroll => match self.scroll_top {
                ScrollPos::Line { chapter, line } => {
                    if let Some(laid) = self.window.layout_ref(chapter) {
                        let (blk, off) = laid.anchor_at_line(line);
                        self.anchor = ReadingAnchor {
                            chapter,
                            block: blk,
                            byte_offset: off,
                        };
                    } else {
                        self.anchor = ReadingAnchor {
                            chapter,
                            block: 0,
                            byte_offset: 0,
                        };
                    }
                }
                ScrollPos::Divider { chapter, .. } => {
                    self.anchor = ReadingAnchor {
                        chapter,
                        block: 0,
                        byte_offset: 0,
                    };
                }
            },
        }
    }

    fn can_scroll_down_one(&mut self) -> io::Result<bool> {
        let last_ch = self.window.chapter_count().saturating_sub(1);
        if self.scroll_top.chapter() < last_ch {
            return Ok(true);
        }
        let mut cur = Some(self.scroll_top);
        for _ in 0..self.view_height {
            match cur {
                Some(p) => cur = self.step_pos_down(p)?,
                None => return Ok(false),
            }
        }
        Ok(cur.is_some())
    }

    fn step_pos_down(&mut self, pos: ScrollPos) -> io::Result<Option<ScrollPos>> {
        let total_ch = self.window.chapter_count();
        match pos {
            ScrollPos::Divider { chapter, row } => {
                if row + 1 < CHAPTER_DIVIDER_ROWS {
                    Ok(Some(ScrollPos::Divider {
                        chapter,
                        row: row + 1,
                    }))
                } else {
                    Ok(Some(ScrollPos::Line { chapter, line: 0 }))
                }
            }
            ScrollPos::Line { chapter, line } => {
                let (p, l) = self.window.ensure_laid_out(
                    chapter,
                    self.content_width,
                    &self.policy,
                    self.layout_config,
                )?;
                self.last_parse_us += p;
                self.last_layout_us += l;
                let line_count = self.window.layout_ref(chapter).unwrap().lines.len();
                if line + 1 < line_count {
                    Ok(Some(ScrollPos::Line {
                        chapter,
                        line: line + 1,
                    }))
                } else if chapter + 1 < total_ch {
                    Ok(Some(ScrollPos::Divider {
                        chapter: chapter + 1,
                        row: 0,
                    }))
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn step_pos_up(&mut self, pos: ScrollPos) -> io::Result<Option<ScrollPos>> {
        match pos {
            ScrollPos::Line { chapter, line } => {
                if line > 0 {
                    Ok(Some(ScrollPos::Line {
                        chapter,
                        line: line - 1,
                    }))
                } else if chapter > 0 {
                    Ok(Some(ScrollPos::Divider {
                        chapter,
                        row: CHAPTER_DIVIDER_ROWS - 1,
                    }))
                } else {
                    Ok(None)
                }
            }
            ScrollPos::Divider { chapter, row } => {
                if row > 0 {
                    Ok(Some(ScrollPos::Divider {
                        chapter,
                        row: row - 1,
                    }))
                } else {
                    let prev_ch = chapter - 1;
                    let (p, l) = self.window.ensure_laid_out(
                        prev_ch,
                        self.content_width,
                        &self.policy,
                        self.layout_config,
                    )?;
                    self.last_parse_us += p;
                    self.last_layout_us += l;
                    let last_line = self
                        .window
                        .layout_ref(prev_ch)
                        .unwrap()
                        .lines
                        .len()
                        .saturating_sub(1);
                    Ok(Some(ScrollPos::Line {
                        chapter: prev_ch,
                        line: last_line,
                    }))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::test_support::write_epub2_ncx;
    use tempfile::TempDir;

    #[test]
    fn mode_toggle_preserves_anchor_and_scroll_crosses_chapters_seamlessly() {
        let tmp = TempDir::new().unwrap();
        let path = write_epub2_ncx(tmp.path(), "vp_test.epub");
        let book = EpubBook::open(&path).unwrap();
        let mut vp = Viewport::new(
            book,
            24,
            4,
            WidthPolicy::narrow(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();

        assert!(vp.next_page().unwrap());
        let anchor_before = vp.anchor();

        vp.toggle_mode().unwrap();
        assert_eq!(vp.mode, ReadingMode::Scroll);
        assert_eq!(vp.anchor(), anchor_before);

        vp.toggle_mode().unwrap();
        assert_eq!(vp.mode, ReadingMode::Paged);
        assert_eq!(vp.anchor(), anchor_before);

        vp.toggle_mode().unwrap();
        vp.scroll_lines(50).unwrap();
        let rows = vp.visible_rows().unwrap();
        assert!(
            rows.iter()
                .any(|r| matches!(r, ScreenRow::ChapterLine { chapter_idx: 1, .. })),
            "scroll should cross seamlessly into chapter 1: {rows:?}"
        );

        vp.scroll_lines(-50).unwrap();
        assert_eq!(vp.current_chapter(), 0);
    }

    #[test]
    fn resize_restores_reading_anchor() {
        let tmp = TempDir::new().unwrap();
        let path = write_epub2_ncx(tmp.path(), "resize_vp.epub");
        let book = EpubBook::open(&path).unwrap();
        let mut vp = Viewport::new(
            book,
            20,
            4,
            WidthPolicy::narrow(),
            ReadingAnchor::default(),
            ReadingMode::Scroll,
        )
        .unwrap();

        vp.scroll_lines(2).unwrap();
        let anchor = vp.anchor();
        vp.resize(60, 10).unwrap();
        assert_eq!(vp.anchor().chapter, anchor.chapter);
        assert_eq!(vp.anchor().block, anchor.block);
    }

    #[test]
    fn scroll_to_paged_preserves_exact_top_line_without_jumping_back() {
        use std::fs::File;
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("long_ch.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        zip.start_file("content.opf", opts).unwrap();
        zip.write_all(
            br#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Long</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        )
        .unwrap();

        let mut body = String::from("<html><body><h1>Section 1 Characteristics of Governance</h1>");
        for i in 1..=30 {
            body.push_str(&format!(
                "<p id=\"p{i}\">Paragraph {i} body content simulating a long chapter so scrolling halfway down and toggling back to paged mode preserves the top line.</p>"
            ));
        }
        body.push_str("</body></html>");
        zip.start_file("c1.xhtml", opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
        zip.finish().unwrap();

        let book = EpubBook::open(&path).unwrap();
        let mut vp = Viewport::new(
            book,
            40,
            30,
            WidthPolicy::narrow(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();

        vp.toggle_mode().unwrap();
        assert_eq!(vp.mode, ReadingMode::Scroll);
        assert!(vp.scroll_lines(16).unwrap());

        let scroll_rows = vp.visible_rows().unwrap();
        let top_scroll = scroll_rows[0];
        let scroll_anchor = vp.anchor();
        let scroll_pct = vp.progress_label();

        vp.toggle_mode().unwrap();
        assert_eq!(vp.mode, ReadingMode::Paged);
        let paged_rows = vp.visible_rows().unwrap();
        assert_eq!(
            paged_rows[0], top_scroll,
            "switching Scroll -> Paged jumped top line!"
        );
        assert_eq!(vp.anchor(), scroll_anchor);
        assert!(
            vp.progress_label().ends_with(&scroll_pct),
            "progress percentage jumped on mode toggle: scroll={scroll_pct} paged={}",
            vp.progress_label()
        );

        assert!(vp.prev_page().unwrap());
        let earlier = vp.visible_rows().unwrap();
        assert_eq!(
            earlier[0],
            ScreenRow::ChapterLine {
                chapter_idx: 0,
                line_idx: 0
            }
        );
    }

    #[test]
    fn same_document_fragment_anchor_jumps_to_target_section_even_on_tall_screen() {
        use std::fs::File;
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("same_doc_anchors.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        zip.start_file("content.opf", opts).unwrap();
        zip.write_all(
            br#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>NATS</dc:title></metadata>
              <manifest>
                <item id="nav" href="toc.xhtml" media-type="application/xhtml+xml" properties="nav"/>
                <item id="fm" href="fm.xhtml" media-type="application/xhtml+xml"/>
              </manifest>
              <spine><itemref idref="fm"/></spine>
            </package>"#,
        )
        .unwrap();
        zip.start_file("toc.xhtml", opts).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
              <nav epub:type="toc"><ol>
                <li><a href="fm.xhtml#_idParaDest-1">Title</a></li>
                <li><a href="fm.xhtml#_idParaDest-2">Contributors</a></li>
                <li><a href="fm.xhtml#_idParaDest-3">About the author</a></li>
              </ol></nav>
            </body></html>"#,
        )
        .unwrap();
        zip.start_file("fm.xhtml", opts).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
              <h1 id="_idParaDest-1">Title Page</h1>
              <p>Copyright notice.</p>
              <h1 id="_idParaDest-2"><a id="_idTextAnchor001"></a>Contributors</h1>
              <p>Contributor list.</p>
              <h1 id="_idParaDest-3"><a id="_idTextAnchor002"></a>About the author</h1>
              <p>Author bio.</p>
            </body></html>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let book = EpubBook::open(&path).unwrap();
        let toc_targets: Vec<_> = book
            .toc
            .iter()
            .map(|t| (t.chapter_idx.unwrap(), t.anchor.clone()))
            .collect();

        let mut vp = Viewport::new(
            book,
            72,
            100,
            WidthPolicy::narrow(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();

        vp.jump_to_chapter(toc_targets[1].0, toc_targets[1].1.as_deref())
            .unwrap();
        let rows = vp.visible_rows().unwrap();
        let ScreenRow::ChapterLine {
            chapter_idx,
            line_idx,
        } = rows[0]
        else {
            panic!("expected ChapterLine at top");
        };
        let top_text = vp
            .window
            .layout_ref(chapter_idx)
            .unwrap()
            .line_text(vp.window.doc_ref(chapter_idx).unwrap(), line_idx);
        assert_eq!(top_text, "Contributors");

        vp.jump_to_chapter(toc_targets[2].0, toc_targets[2].1.as_deref())
            .unwrap();
        let rows2 = vp.visible_rows().unwrap();
        let ScreenRow::ChapterLine {
            chapter_idx: ch2,
            line_idx: l2,
        } = rows2[0]
        else {
            panic!("expected ChapterLine at top");
        };
        let top_text2 = vp
            .window
            .layout_ref(ch2)
            .unwrap()
            .line_text(vp.window.doc_ref(ch2).unwrap(), l2);
        assert_eq!(top_text2, "About the author");
    }

    #[test]
    fn two_column_spread_navigation_and_progress_label() {
        use std::fs::File;
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("spread.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        zip.start_file("content.opf", opts).unwrap();
        zip.write_all(
            br#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Spread</dc:title></metadata>
              <manifest>
                <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
                <item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/>
              </manifest>
              <spine><itemref idref="c1"/><itemref idref="c2"/></spine>
            </package>"#,
        )
        .unwrap();

        let mut body1 = String::from("<html><body><h1>Chapter 1</h1>");
        for i in 1..=20 {
            body1.push_str(&format!(
                "<p>Paragraph {i} body content used to generate enough pages to verify two-column spread navigation and progress labels.</p>"
            ));
        }
        body1.push_str("</body></html>");
        zip.start_file("c1.xhtml", opts).unwrap();
        zip.write_all(body1.as_bytes()).unwrap();
        zip.start_file("c2.xhtml", opts).unwrap();
        zip.write_all(
            b"<html><body><h1>Chapter 2</h1><p>Chapter two opening paragraph.</p></body></html>",
        )
        .unwrap();
        zip.finish().unwrap();

        let book = EpubBook::open(&path).unwrap();
        let mut vp = Viewport::new(
            book,
            40,
            10,
            WidthPolicy::narrow(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();

        let (p, total) = vp.page_info();
        assert_eq!(p, 1);
        assert!(total >= 4, "expected at least 4 pages, got {total}");

        let (left, right) = vp.visible_spread_rows(2).unwrap();
        let right = right.expect("right column must exist in 2-col Paged mode");
        assert_ne!(left[0], right[0]);
        assert!(vp.progress_label_for_columns(2).starts_with("1-2/"));

        assert!(vp.next_page_step(2).unwrap());
        assert_eq!(vp.page_info().0, 3);
        assert!(vp.progress_label_for_columns(2).starts_with("3-"));

        while vp.current_chapter() == 0 {
            assert!(vp.next_page_step(2).unwrap());
        }
        assert_eq!(vp.current_chapter(), 1);
        assert_eq!(vp.page_info().0, 1);
        let (_, right_c2) = vp.visible_spread_rows(2).unwrap();
        assert!(right_c2.unwrap().iter().all(|r| *r == ScreenRow::Empty));

        assert!(vp.prev_page_step(2).unwrap());
        assert_eq!(vp.current_chapter(), 0);
        assert_eq!(vp.page_info().0, ((total - 1) & !1) + 1);
    }
}
