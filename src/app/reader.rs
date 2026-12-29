//! Search, links, history, sentence selection, bookshelf and theme: everything the reader can do
//! beyond turning pages.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::*;
use crate::annotations::{Annotation, ResolvedHighlight};
use crate::doc::{BlockKind, DocLink, LinkTarget};
use crate::gfx::font_store::FontStatus;
use crate::gfx::fonts::{self, FontEntry};
use crate::layout::is_cjk_char;
use crate::search::{SearchIndex, SearchMatch};
use crate::selection::sentence_ranges;
use crate::state::{ShelfBook, local_day_and_hour};
use crate::term::theme::{self, Theme};
use crate::ui::picker::{PickerEvent, PickerHits, PickerItem, PickerKind, PickerState};

const HISTORY_LIMIT: usize = 100;
const TOAST: Duration = Duration::from_millis(2500);

struct ActiveSearch {
    query: String,
    matches: Vec<SearchMatch>,
    current: usize,
}

/// A sentence inside a chapter: block index and position within the block.
type SentenceId = (usize, usize);

#[derive(Clone, Copy)]
struct SentenceSelection {
    chapter: usize,
    anchor: SentenceId,
    head: SentenceId,
}

pub struct NextBook {
    pub path: PathBuf,
    pub book: EpubBook,
    pub open_us: u64,
}

pub enum ReadingEnd {
    NextBook(Box<NextBook>),
    /// A closing line for the shell.
    Closed(String),
}

pub(super) fn fonts_dir() -> Option<PathBuf> {
    StateStore::resolve_default_dir().map(|d| d.join("fonts"))
}

#[derive(Default)]
pub(super) struct ReaderState {
    pub probe: Option<ProbeResult>,
    pub applied_theme: Theme,
    pub picker: Option<PickerState>,
    pub picker_hits: PickerHits,
    /// Cell where typed text goes, so the terminal can place its IME window there.
    pub caret: Option<(u16, u16)>,
    pub next_book: Option<NextBook>,
    /// Reading time not yet written to the state file.
    pub reading_ms: u64,
    /// Font to switch to once its download completes.
    wanted_font: Option<&'static str>,
    font_percents: Vec<u8>,
    index: Option<SearchIndex>,
    found: Vec<SearchMatch>,
    search: Option<ActiveSearch>,
    shelf: Vec<ShelfBook>,
    back: Vec<ReadingAnchor>,
    forward: Vec<ReadingAnchor>,
    sentence: Option<SentenceSelection>,
    undo: Option<Annotation>,
}

impl ReaderState {
    pub fn new(probe: ProbeResult, theme: Theme) -> Self {
        Self {
            probe: Some(probe),
            applied_theme: theme,
            ..Default::default()
        }
    }
}

fn anchor_at(doc: &ChapterDoc, byte: u32) -> ReadingAnchor {
    ReadingAnchor {
        chapter: doc.chapter_idx,
        block: doc.block_at(byte) as u32,
        byte_offset: byte,
    }
}

fn is_readable(kind: &BlockKind) -> bool {
    !matches!(
        kind,
        BlockKind::Image(_) | BlockKind::ImagePlaceholder | BlockKind::Rule
    )
}

impl App {
    pub(super) fn notice(&mut self, text: impl Into<String>) {
        self.notice_toast = Some(Toast::right_hint(text, TOAST));
        self.dirty = true;
    }

    // ---- keys -------------------------------------------------------------------------------

    /// Keys that only make sense while reading. `None` lets the caller try its own bindings.
    pub(super) fn handle_reader_key(&mut self, key: KeyEvent) -> io::Result<Option<&'static str>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.x.sentence.is_some()
            && self.selection.is_some()
            && let Some(label) = self.handle_sentence_key(key)?
        {
            return Ok(Some(label));
        }
        let selected = self.selection.is_some_and(|s| !s.dragging);
        let label = match key.code {
            KeyCode::Char('o') if ctrl => self.go_back()?,
            KeyCode::Backspace | KeyCode::Char('o') => self.go_back()?,
            KeyCode::Char('O') => self.go_forward()?,
            _ if ctrl => return Ok(None),
            KeyCode::Char('/') => self.open_search()?,
            KeyCode::Char(':') => self.open_picker(PickerKind::Goto),
            KeyCode::Char('B') => self.open_shelf(),
            KeyCode::Char('f') => self.focus_link(true)?,
            KeyCode::Char('F') => self.focus_link(false)?,
            KeyCode::Enter => return self.follow_focused_link(),
            KeyCode::Char('v') => self.start_sentence_selection()?,
            KeyCode::Char('u') => self.undo_delete(),
            KeyCode::Char('c') => self.step_theme(1)?,
            KeyCode::Char('T') => self.open_fonts(),
            KeyCode::Char('+' | '=') => self.step_text_size(1)?,
            KeyCode::Char('-' | '_') => self.step_text_size(-1)?,
            KeyCode::Char('>' | '.') => self.step_width(1)?,
            KeyCode::Char('<') => self.step_width(-1)?,
            KeyCode::Char('n') if !selected && self.x.search.is_some() => self.step_match(1)?,
            KeyCode::Char('N') if self.x.search.is_some() => self.step_match(-1)?,
            KeyCode::Char('s') if selected => self.action_highlight_selection()?,
            KeyCode::Char(d @ '1'..='4') if selected => {
                let color = HighlightColor::from_digit(d).unwrap_or_default();
                self.action_highlight_selection_with(color, None)?
            }
            KeyCode::Esc if !selected && !self.popover.is_open() && self.x.search.is_some() => {
                self.clear_search()
            }
            _ => return Ok(None),
        };
        Ok(Some(label))
    }

    // ---- picker ----------------------------------------------------------------------------

    fn open_picker(&mut self, kind: PickerKind) -> &'static str {
        self.close_transient();
        self.x.picker = Some(PickerState::new(kind));
        "picker_open"
    }

    /// Clears whatever a new card would cover.
    fn close_transient(&mut self) {
        if self.toc.is_open && self.geometry().toc.mode == TocLayoutMode::Overlay {
            self.toc.close();
        }
        self.popover = PopoverState::None;
        self.selection = None;
        self.x.sentence = None;
        self.dirty = true;
    }

    pub(super) fn handle_picker_key(&mut self, key: KeyEvent) -> io::Result<&'static str> {
        let Some(picker) = &mut self.x.picker else {
            return Ok("noop");
        };
        let event = picker.handle_key(key);
        self.handle_picker_event(event)
    }

    pub(super) fn handle_picker_event(&mut self, event: PickerEvent) -> io::Result<&'static str> {
        self.dirty |= event != PickerEvent::None;
        match event {
            PickerEvent::None => Ok("picker_noop"),
            PickerEvent::Moved => Ok("picker_move"),
            PickerEvent::Cancel => {
                self.x.picker = None;
                Ok("picker_close")
            }
            PickerEvent::QueryChanged => {
                match self.x.picker.as_ref().map(|p| p.kind) {
                    Some(PickerKind::Search) => self.refresh_search_items(),
                    Some(PickerKind::Shelf) => self.refresh_shelf_items(),
                    Some(PickerKind::Fonts) => {
                        let items = self.font_items();
                        if let Some(p) = &mut self.x.picker {
                            p.set_items(items, 0);
                        }
                    }
                    _ => {}
                }
                Ok("picker_query")
            }
            PickerEvent::Accept => self.accept_picker(),
        }
    }

    pub(super) fn accept_picker_item(&mut self, idx: usize) -> io::Result<&'static str> {
        if let Some(p) = &mut self.x.picker {
            p.cursor = idx;
        }
        self.accept_picker()
    }

    fn accept_picker(&mut self) -> io::Result<&'static str> {
        let Some(picker) = self.x.picker.take() else {
            return Ok("noop");
        };
        self.dirty = true;
        match picker.kind {
            PickerKind::Search => {
                if self.x.found.is_empty() {
                    self.x.picker = Some(picker);
                    return Ok("picker_noop");
                }
                self.remember_position();
                self.x.search = Some(ActiveSearch {
                    query: picker.query.trim().to_owned(),
                    matches: std::mem::take(&mut self.x.found),
                    current: picker.cursor,
                });
                self.show_current_match()?;
                Ok("search_jump")
            }
            PickerKind::Goto => {
                if let Ok(pct) = picker.query.parse::<u32>() {
                    self.remember_position();
                    self.go_to_percent(pct.min(100))?;
                }
                Ok("goto")
            }
            PickerKind::Fonts => {
                let chosen = self
                    .filtered_fonts(&picker.query)
                    .get(picker.cursor)
                    .copied();
                self.x.picker = Some(picker);
                match chosen {
                    Some(font) => self.choose_font(font),
                    None => Ok("picker_noop"),
                }
            }
            PickerKind::Shelf => {
                let chosen = picker.items.get(picker.cursor).and_then(|_| {
                    self.filtered_shelf(&picker.query)
                        .nth(picker.cursor)
                        .cloned()
                });
                if let Some(entry) = chosen {
                    self.switch_book(entry.path);
                }
                Ok("shelf_open")
            }
        }
    }

    // ---- search ----------------------------------------------------------------------------

    fn open_search(&mut self) -> io::Result<&'static str> {
        let seed = match self.selection {
            Some(sel) => sel.extract_text(&mut self.viewport.window),
            None => String::new(),
        };
        if self.x.index.is_none() {
            self.x.index = Some(SearchIndex::build(&self.viewport.window.book)?);
        }
        self.open_picker(PickerKind::Search);
        self.x.found.clear();
        if !seed.is_empty()
            && seed.chars().count() <= 40
            && !seed.contains('\n')
            && let Some(p) = &mut self.x.picker
        {
            p.insert_str(&seed);
            self.refresh_search_items();
        }
        Ok("search_open")
    }

    fn refresh_search_items(&mut self) {
        let here = self.current_anchor();
        let (Some(index), Some(picker)) = (&self.x.index, &mut self.x.picker) else {
            return;
        };
        let found = index.find(&picker.query);
        let book = &self.viewport.window.book;
        let mut last_chapter = None;
        let items = found
            .iter()
            .map(|m| {
                let (text, mark) = index.snippet(m);
                let heading = (last_chapter != Some(m.chapter)).then(|| {
                    let title = book.chapter_title(m.chapter);
                    if title.is_empty() {
                        untitled_chapter(m.chapter)
                    } else {
                        title.to_owned()
                    }
                });
                last_chapter = Some(m.chapter);
                PickerItem {
                    heading,
                    text,
                    mark,
                    ..Default::default()
                }
            })
            .collect();
        // Start from where the reader is, like any in-page search.
        let start = found
            .iter()
            .position(|m| (m.chapter, m.start) >= (here.chapter, here.byte_offset))
            .unwrap_or(0);
        picker.set_items(items, start);
        self.x.found = found;
    }

    fn step_match(&mut self, delta: isize) -> io::Result<&'static str> {
        if let Some(s) = &mut self.x.search {
            let n = s.matches.len() as isize;
            s.current = (s.current as isize + delta).rem_euclid(n) as usize;
            self.show_current_match()?;
        }
        Ok("search_step")
    }

    fn show_current_match(&mut self) -> io::Result<()> {
        let Some(search) = &self.x.search else {
            return Ok(());
        };
        let mut marks: HashMap<usize, Vec<ResolvedHighlight>> = HashMap::new();
        for (i, m) in search.matches.iter().enumerate() {
            marks
                .entry(m.chapter)
                .or_default()
                .push(ResolvedHighlight::search_mark(
                    m.start,
                    m.end,
                    i == search.current,
                ));
        }
        let m = search.matches[search.current];
        self.annotations.set_search_marks(marks);
        self.selection = None;
        self.popover = PopoverState::None;
        self.reveal(ReadingAnchor {
            chapter: m.chapter,
            block: m.block,
            byte_offset: m.start,
        })
    }

    fn clear_search(&mut self) -> &'static str {
        self.x.search = None;
        self.annotations.set_search_marks(HashMap::new());
        self.dirty = true;
        "search_clear"
    }

    // ---- moving around -----------------------------------------------------------------------

    pub(super) fn remember_position(&mut self) {
        let here = self.current_anchor();
        if self.x.back.last() != Some(&here) {
            self.x.back.push(here);
            if self.x.back.len() > HISTORY_LIMIT {
                self.x.back.remove(0);
            }
        }
        self.x.forward.clear();
    }

    fn go_back(&mut self) -> io::Result<&'static str> {
        let here = self.current_anchor();
        while let Some(target) = self.x.back.pop() {
            if target != here {
                self.x.forward.push(here);
                self.go_to(target)?;
                return Ok("history_back");
            }
        }
        Ok("noop")
    }

    fn go_forward(&mut self) -> io::Result<&'static str> {
        let here = self.current_anchor();
        while let Some(target) = self.x.forward.pop() {
            if target != here {
                self.x.back.push(here);
                self.go_to(target)?;
                return Ok("history_forward");
            }
        }
        Ok("noop")
    }

    /// Puts `target` at the top of the page.
    fn go_to(&mut self, target: ReadingAnchor) -> io::Result<()> {
        if self.gfx_active {
            self.viewport.set_anchor_lazy(target);
            self.sync_gfx_to_anchor(target)?;
            self.viewport
                .window
                .request_prefetch_neighbors(target.chapter);
        } else {
            self.jump_to_anchor(target)?;
        }
        self.selection = None;
        self.popover = PopoverState::None;
        self.save_progress_debounced();
        self.dirty = true;
        Ok(())
    }

    /// Makes `target` visible, leaving the page alone when it already is.
    fn reveal(&mut self, target: ReadingAnchor) -> io::Result<()> {
        self.dirty = true;
        #[cfg(target_os = "macos")]
        if self.gfx_active {
            let geom = self.geometry();
            if let Some(gfx) = &mut self.gfx {
                gfx.reveal(
                    &mut self.viewport.window,
                    &self.settings_store.settings,
                    geom,
                    self.viewport.mode,
                    target,
                )?;
            }
            let here = self.current_anchor();
            self.viewport.set_anchor_lazy(here);
            self.save_progress_debounced();
            return Ok(());
        }
        let visible = self
            .visible_text()?
            .iter()
            .any(|(ch, r)| *ch == target.chapter && r.contains(&target.byte_offset));
        if !visible {
            self.jump_to_anchor(target)?;
            self.save_progress_debounced();
        }
        Ok(())
    }

    fn go_to_percent(&mut self, percent: u32) -> io::Result<()> {
        let (ch, frac) = self
            .viewport
            .window
            .book
            .locate_progress(percent as f64 / 100.0);
        let (doc, _) = self.viewport.window.get_doc(ch)?;
        let mut byte = (doc.text.len() as f64 * frac) as usize;
        byte = byte.min(doc.text.len().saturating_sub(1));
        while byte > 0 && !doc.text.is_char_boundary(byte) {
            byte -= 1;
        }
        self.go_to(anchor_at(&doc, byte as u32))
    }

    pub(super) fn visible_text(&mut self) -> io::Result<Vec<(usize, Range<u32>)>> {
        #[cfg(target_os = "macos")]
        if self.gfx_active {
            return Ok(self
                .gfx
                .as_ref()
                .map(|g| g.visible_text(self.viewport.mode))
                .unwrap_or_default());
        }
        let columns = self.geometry().columns;
        let (left, right) = self.viewport.visible_spread_rows(columns)?;
        let mut out: Vec<(usize, Range<u32>)> = Vec::new();
        for row in left.into_iter().chain(right.into_iter().flatten()) {
            let ScreenRow::ChapterLine {
                chapter_idx,
                line_idx,
            } = row
            else {
                continue;
            };
            let Some(laid) = self.viewport.window.layout_ref(chapter_idx) else {
                continue;
            };
            let cells = laid.line_cells(line_idx);
            let (Some(first), Some(last)) = (cells.first(), cells.last()) else {
                continue;
            };
            match out.last_mut() {
                Some((ch, r)) if *ch == chapter_idx => r.end = r.end.max(last.byte_end()),
                _ => out.push((chapter_idx, first.byte_start..last.byte_end())),
            }
        }
        Ok(out)
    }

    /// In graphics mode the page is a picture, so the terminal itself holds no words. Leave the
    /// same page in the cells, concealed, for whatever reads the pane: `rex capture`,
    /// `kitty @ get-text`, an agent in the next split, a screen reader.
    pub(super) fn paint_page_text(&mut self) -> io::Result<()> {
        let style = CellStyle {
            attrs: CellAttrs::CONCEAL,
            ..CellStyle::default()
        };
        let mut lines = vec![self.viewport.window.book.title().to_owned()];
        for (ch, range) in self.visible_text()? {
            lines.push(self.viewport.window.book.chapter_title(ch).to_owned());
            let Some(doc) = self.viewport.window.doc_ref(ch) else {
                continue;
            };
            for block in &doc.blocks {
                let start = block.text_range.start.max(range.start) as usize;
                let end = block.text_range.end.min(range.end) as usize;
                lines.extend(doc.text.get(start..end).map(str::to_owned));
            }
        }
        lines.dedup();
        // Stay under the page image, so a terminal that ignores conceal still shows nothing extra.
        let geom = self.geometry();
        let (x, cols) = (geom.reader_x, geom.content_width);
        let (mut row, bottom) = (2, self.rows.saturating_sub(1));
        for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
            let mut rest = line;
            while !rest.is_empty() && row < bottom {
                let mut width = 0;
                let cut = rest
                    .grapheme_indices(true)
                    .find(|(_, g)| {
                        width += self.policy.grapheme_width(g) as u16;
                        width > cols
                    })
                    .map_or(rest.len(), |(i, _)| i);
                if cut == 0 {
                    break;
                }
                self.renderer
                    .grid_mut()
                    .put_str(x, row, cols, &rest[..cut], &self.policy, style);
                rest = &rest[cut..];
                row += 1;
            }
        }
        Ok(())
    }

    // ---- links -------------------------------------------------------------------------------

    fn focus_link(&mut self, forward: bool) -> io::Result<&'static str> {
        let mut links: Vec<(usize, Range<u32>)> = Vec::new();
        for (ch, visible) in self.visible_text()? {
            if let Some(doc) = self.viewport.window.doc_ref(ch) {
                links.extend(
                    doc.links
                        .iter()
                        .filter(|l| visible.contains(&l.range.start))
                        .map(|l| (ch, l.range.clone())),
                );
            }
        }
        if links.is_empty() {
            self.notice(tr("No links here", "这一页没有链接"));
            return Ok("link_none");
        }
        let current = self.selection.and_then(|sel| {
            let (s, e) = sel.bounds();
            links.iter().position(|(ch, r)| {
                *ch == s.chapter && r.start == s.byte_offset && r.end == e.byte_offset
            })
        });
        let n = links.len();
        let next = match (current, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        let (ch, range) = links[next].clone();
        self.x.sentence = None;
        self.selection = Some(Selection::from_range(ch, range.start, range.end));
        self.popover = PopoverState::None;
        self.dirty = true;
        Ok("link_focus")
    }

    fn follow_focused_link(&mut self) -> io::Result<Option<&'static str>> {
        if let PopoverState::Footnote { source, .. } = &self.popover {
            if let Some(target) = *source {
                self.remember_position();
                self.go_to(target)?;
            }
            return Ok(Some("footnote_open"));
        }
        let Some(sel) = self.selection else {
            return Ok(None);
        };
        let (s, e) = sel.bounds();
        let link = self
            .viewport
            .window
            .doc_ref(s.chapter)
            .and_then(|d| d.link_at(s.byte_offset))
            .filter(|l| l.range.start == s.byte_offset && l.range.end == e.byte_offset)
            .cloned();
        match link {
            Some(link) => self.follow_link(s.chapter, &link).map(Some),
            None => Ok(None),
        }
    }

    pub(super) fn follow_link_at(&mut self, ch: usize, byte: u32) -> io::Result<bool> {
        let link = self
            .viewport
            .window
            .doc_ref(ch)
            .and_then(|d| d.link_at(byte))
            .cloned();
        let Some(link) = link else {
            return Ok(false);
        };
        self.follow_link(ch, &link)?;
        Ok(true)
    }

    fn follow_link(&mut self, ch: usize, link: &DocLink) -> io::Result<&'static str> {
        self.dirty = true;
        let (path, fragment) = match &link.target {
            LinkTarget::Note(text) => {
                self.show_footnote(ch, link, text.clone(), None);
                return Ok("footnote");
            }
            LinkTarget::External(url) => {
                match open_external(url) {
                    Ok(()) => self.notice(tr("Opened in browser", "已在浏览器打开")),
                    Err(_) => self.notice(tr("Could not open link", "链接打不开")),
                }
                return Ok("link_external");
            }
            LinkTarget::Internal { path, fragment } => (path, fragment),
        };

        let target_ch = if path.is_empty() {
            Some(ch)
        } else {
            self.viewport.window.book.chapter_for_path(path)
        };
        let Some(target_ch) = target_ch else {
            self.notice(tr("Link target is missing", "书里找不到这个链接的去处"));
            return Ok("link_broken");
        };
        let is_ref = self
            .viewport
            .window
            .doc_ref(ch)
            .is_some_and(|d| d.is_note_ref(link));
        let (doc, _) = self.viewport.window.get_doc(target_ch)?;
        let position = fragment.as_ref().and_then(|f| doc.anchors.get(f)).copied();
        let (block, byte_offset) = position.unwrap_or((0, 0));
        let target = ReadingAnchor {
            chapter: target_ch,
            block,
            byte_offset,
        };

        // Notes sit after the text that cites them; a marker pointing backwards is the way home.
        let points_ahead = (target_ch, byte_offset) > (ch, link.range.start);
        if is_ref && position.is_some() && points_ahead {
            let text = footnote_text(&doc, block as usize);
            if !text.is_empty() {
                self.show_footnote(ch, link, text, Some(target));
                return Ok("footnote");
            }
        }
        self.remember_position();
        self.go_to(target)?;
        Ok("link_jump")
    }

    fn show_footnote(
        &mut self,
        ch: usize,
        link: &DocLink,
        text: String,
        source: Option<ReadingAnchor>,
    ) {
        self.x.sentence = None;
        self.selection = Some(Selection::from_range(ch, link.range.start, link.range.end));
        self.popover = PopoverState::Footnote { text, source };
        self.dirty = true;
    }

    // ---- sentence selection ------------------------------------------------------------------

    fn start_sentence_selection(&mut self) -> io::Result<&'static str> {
        let selected_at = self.selection.map(|s| s.bounds().0);
        for (ch, visible) in self.visible_text()? {
            let (doc, _) = self.viewport.window.get_doc(ch)?;
            let from = selected_at
                .filter(|p| p.chapter == ch)
                .map(|p| p.byte_offset);
            let first_block = doc.block_at(from.unwrap_or(visible.start));
            for block in first_block..doc.blocks.len() {
                if !is_readable(&doc.blocks[block].kind) {
                    continue;
                }
                let hit = sentence_ranges(&doc, block)
                    .iter()
                    .position(|&(s, e)| match from {
                        Some(byte) => e > byte,
                        None => s >= visible.start && s < visible.end,
                    });
                if let Some(i) = hit {
                    self.x.sentence = Some(SentenceSelection {
                        chapter: ch,
                        anchor: (block, i),
                        head: (block, i),
                    });
                    self.apply_sentence_selection(&doc)?;
                    return Ok("sentence_start");
                }
            }
        }
        Ok("noop")
    }

    fn handle_sentence_key(&mut self, key: KeyEvent) -> io::Result<Option<&'static str>> {
        let Some(sel) = self.x.sentence else {
            return Ok(None);
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(None);
        }
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let (doc, _) = self.viewport.window.get_doc(sel.chapter)?;
        let (first, last) = (sel.anchor.min(sel.head), sel.anchor.max(sel.head));
        let extend = |head: Option<SentenceId>| head.map(|head| SentenceSelection { head, ..sel });
        let collapse = |chapter, id| SentenceSelection {
            chapter,
            anchor: id,
            head: id,
        };
        let next = match key.code {
            KeyCode::Char('J') => extend(step_sentence(&doc, sel.head, true)),
            KeyCode::Char('K') => extend(step_sentence(&doc, sel.head, false)),
            KeyCode::Down if shift => extend(step_sentence(&doc, sel.head, true)),
            KeyCode::Up if shift => extend(step_sentence(&doc, sel.head, false)),
            KeyCode::Char('j') | KeyCode::Down => match step_sentence(&doc, last, true) {
                Some(id) => Some(collapse(sel.chapter, id)),
                None => self.edge_sentence(sel.chapter + 1, true)?,
            },
            KeyCode::Char('k') | KeyCode::Up => match step_sentence(&doc, first, false) {
                Some(id) => Some(collapse(sel.chapter, id)),
                None if sel.chapter > 0 => self.edge_sentence(sel.chapter - 1, false)?,
                None => None,
            },
            KeyCode::Char('p') => {
                let end = sentence_ranges(&doc, last.0).len().saturating_sub(1);
                Some(SentenceSelection {
                    anchor: (first.0, 0),
                    head: (last.0, end),
                    ..sel
                })
            }
            KeyCode::Char('h' | 'l' | 'H' | 'L') | KeyCode::Left | KeyCode::Right => {
                self.trim_selection(&doc, key.code, shift);
                return Ok(Some("sentence_trim"));
            }
            KeyCode::Char('v') => {
                self.selection = None;
                self.popover = PopoverState::None;
                self.x.sentence = None;
                self.dirty = true;
                return Ok(Some("sentence_end"));
            }
            _ => return Ok(None),
        };
        if let Some(next) = next {
            self.x.sentence = Some(next);
            let (doc, _) = self.viewport.window.get_doc(next.chapter)?;
            self.apply_sentence_selection(&doc)?;
        }
        Ok(Some("sentence_move"))
    }

    fn edge_sentence(&mut self, ch: usize, first: bool) -> io::Result<Option<SentenceSelection>> {
        if ch >= self.viewport.window.chapter_count() {
            return Ok(None);
        }
        let (doc, _) = self.viewport.window.get_doc(ch)?;
        let id = if first {
            let start = (0, 0);
            match sentence_at(&doc, start) {
                Some(_) => Some(start),
                None => step_sentence(&doc, start, true),
            }
        } else {
            step_sentence(&doc, (doc.blocks.len(), 0), false)
        };
        Ok(id.map(|id| SentenceSelection {
            chapter: ch,
            anchor: id,
            head: id,
        }))
    }

    fn apply_sentence_selection(&mut self, doc: &ChapterDoc) -> io::Result<()> {
        let Some(sel) = self.x.sentence else {
            return Ok(());
        };
        let (Some(a), Some(b)) = (
            sentence_at(doc, sel.anchor.min(sel.head)),
            sentence_at(doc, sel.anchor.max(sel.head)),
        ) else {
            return Ok(());
        };
        self.selection = Some(Selection::from_range(sel.chapter, a.0, b.1));
        self.popover = PopoverState::Selection;
        self.dirty = true;
        let head = sentence_at(doc, sel.head).map_or(a.0, |s| s.0);
        self.reveal(anchor_at(doc, head))
    }

    /// Moves one end of the selection by a clause: `h`/`l` the end, `H`/`L` the start.
    fn trim_selection(&mut self, doc: &ChapterDoc, code: KeyCode, shift: bool) {
        let Some(sel) = self.selection else { return };
        let (s, e) = sel.bounds();
        let (start, end) = (s.byte_offset, e.byte_offset);
        let move_start = shift || matches!(code, KeyCode::Char('H' | 'L'));
        let forward = matches!(code, KeyCode::Char('l' | 'L') | KeyCode::Right);
        let edge = if move_start { start } else { end };
        let block = doc.block_at(if move_start {
            start
        } else {
            end.saturating_sub(1)
        });
        let stops = clause_stops(doc, block);
        let target = if forward {
            stops.iter().copied().find(|&b| b > edge)
        } else {
            stops.iter().copied().rev().find(|&b| b < edge)
        };
        let Some(target) = target else { return };
        let (start, end) = if move_start {
            (target, end)
        } else {
            (start, target)
        };
        if start < end {
            self.selection = Some(Selection::from_range(s.chapter, start, end));
            self.popover = PopoverState::Selection;
            self.dirty = true;
        }
    }

    // ---- annotations -------------------------------------------------------------------------

    pub(super) fn delete_annotation(&mut self, id: &str) {
        let Some(ann) = self.annotations.get(id).cloned() else {
            return;
        };
        match self.annotations.delete(id) {
            Ok(_) => {
                self.x.undo = Some(ann);
                self.ann_list.clamp_cursor(self.annotations.len());
                self.notice(tr("Deleted, u to undo", "已删除，按 u 撤销"));
            }
            Err(err) => self.notice(format!("{}: {err}", tr("Delete failed", "删除失败"))),
        }
    }

    pub(super) fn undo_delete(&mut self) -> &'static str {
        let Some(ann) = self.x.undo.take() else {
            return "noop";
        };
        let id = ann.id.clone();
        match self.annotations.restore(ann) {
            Ok(()) => {
                self.flash = Some(HighlightFlash::new(id));
                self.last_flash_bright = true;
                self.notice_toast = None;
                self.dirty = true;
            }
            Err(err) => self.notice(format!("{}: {err}", tr("Undo failed", "撤销失败"))),
        }
        "undo"
    }

    // ---- look --------------------------------------------------------------------------------

    fn step_theme(&mut self, delta: i8) -> io::Result<&'static str> {
        if !self.x.probe.as_ref().is_some_and(theme::is_supported) {
            self.notice(tr(
                "This terminal keeps its own colors",
                "这个终端不支持更换配色",
            ));
            return Ok("theme_unsupported");
        }
        let next = self.settings_store.settings.theme.step(delta);
        self.settings_store.settings.theme = next;
        self.mode_toasts.trigger_label(next.label());
        self.apply_theme()?;
        self.save_settings();
        Ok("theme")
    }

    pub(super) fn apply_theme(&mut self) -> io::Result<()> {
        let wanted = self.settings_store.settings.theme;
        let Some(probe) = &self.x.probe else {
            return Ok(());
        };
        if self.x.applied_theme == wanted {
            return Ok(());
        }
        let colors = theme::resolve(wanted, probe);
        let themed = theme::is_supported(probe) && wanted != Theme::Terminal;
        TerminalSession::set_terminal_colors(themed.then_some((colors.fg, colors.bg)))?;
        self.x.applied_theme = wanted;
        self.text_palette = colors.text;
        self.gfx_palette = colors.gfx;
        self.gfx_fg = colors.fg;
        self.gfx_bg = colors.bg;
        self.palette = if self.gfx_active {
            colors.gfx
        } else {
            colors.text
        };
        let anchor = self.current_anchor();
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &mut self.gfx {
            gfx.set_colors(colors.fg, colors.bg, colors.gfx);
        }
        self.sync_gfx_to_anchor(anchor)?;
        self.renderer.mark_full_redraw();
        self.dirty = true;
        Ok(())
    }

    fn step_text_size(&mut self, delta: i8) -> io::Result<&'static str> {
        if !self.gfx_active {
            return self.step_width(delta);
        }
        self.settings_store
            .settings
            .step_gfx_font_size(delta as i16);
        let size = self.settings_store.settings.gfx_font_size;
        self.mode_toasts.trigger_label(size.to_string());
        self.after_layout_change()?;
        Ok("text_size")
    }

    fn step_width(&mut self, delta: i8) -> io::Result<&'static str> {
        self.settings_store
            .settings
            .step_content_width(delta as i16);
        let width = self.settings_store.settings.content_width;
        self.mode_toasts.trigger_label(width.to_string());
        self.after_layout_change()?;
        Ok("width")
    }

    fn after_layout_change(&mut self) -> io::Result<()> {
        self.sync_viewport_geometry()?;
        self.save_settings();
        self.dirty = true;
        Ok(())
    }

    pub(super) fn save_settings(&mut self) {
        if let Err(err) = self.settings_store.save() {
            self.notice(format!(
                "{}: {err}",
                tr("Settings not saved", "设置没有保存")
            ));
        }
    }

    pub(super) fn set_reading_mode(&mut self, mode: ReadingMode) -> io::Result<()> {
        let anchor = self.current_anchor();
        if self.gfx_active {
            self.viewport.mode = mode;
            self.viewport.set_anchor_lazy(anchor);
        } else {
            self.viewport.set_mode_at_anchor(mode, anchor)?;
        }
        self.sync_viewport_geometry_at(anchor)?;
        self.settings_store.settings.reading_mode = mode;
        self.selection = None;
        self.popover = PopoverState::None;
        self.save_progress_quiet();
        self.dirty = true;
        Ok(())
    }

    // ---- fonts -------------------------------------------------------------------------------

    pub(super) fn open_fonts(&mut self) -> &'static str {
        if !self.gfx_active {
            self.notice(tr(
                "Fonts follow the terminal in text mode",
                "文字模式使用终端自己的字体",
            ));
            return "fonts_text_mode";
        }
        self.open_picker(PickerKind::Fonts);
        let current = fonts::resolve_font_entry(&self.settings_store.settings.gfx_font);
        let list = self.filtered_fonts("");
        let cursor = list.iter().position(|e| e.family == current.family);
        let items = self.font_items();
        if let Some(p) = &mut self.x.picker {
            p.set_items(items, cursor.unwrap_or(0));
        }
        "fonts_open"
    }

    fn filtered_fonts(&self, query: &str) -> Vec<&'static FontEntry> {
        let needle = query.trim().to_lowercase();
        let mut list = fonts::listed_fonts();
        list.retain(|e| {
            e.label().to_lowercase().contains(&needle) || e.family.to_lowercase().contains(&needle)
        });
        list
    }

    fn font_items(&self) -> Vec<PickerItem> {
        let query = self.x.picker.as_ref().map_or("", |p| p.query.as_str());
        let current = fonts::resolve_font_entry(&self.settings_store.settings.gfx_font).family;
        self.filtered_fonts(query)
            .into_iter()
            .map(|e| {
                let ready = e.is_available();
                let trailing = match font_store::status(e.family) {
                    Some(FontStatus::Downloading { percent }) => format!("{percent}%"),
                    Some(FontStatus::Failed(_)) => {
                        tr("Failed, Enter to retry", "没下载成，回车重试").to_owned()
                    }
                    _ if e.family == current => "✓".to_owned(),
                    _ if ready => String::new(),
                    _ => format!(
                        "{} {} MB",
                        tr("Download", "下载"),
                        font_store::download_megabytes(e.family)
                    ),
                };
                PickerItem {
                    text: e.label().to_owned(),
                    trailing,
                    font: ready.then_some(e.regular_ps),
                    ..Default::default()
                }
            })
            .collect()
    }

    fn choose_font(&mut self, font: &'static FontEntry) -> io::Result<&'static str> {
        self.dirty = true;
        if font.is_available() {
            self.x.wanted_font = None;
            self.x.picker = None;
            self.use_font(font)?;
            return Ok("font_set");
        }
        let Some(dir) = fonts_dir() else {
            self.notice(tr("No place to keep fonts", "找不到存放字体的目录"));
            return Ok("font_no_dir");
        };
        self.x.wanted_font = Some(font.family);
        font_store::start_download(font.family, dir);
        self.refresh_font_picker();
        Ok("font_download")
    }

    fn use_font(&mut self, font: &'static FontEntry) -> io::Result<()> {
        self.settings_store.settings.gfx_font = font.family.to_owned();
        self.mode_toasts.trigger_label(font.label());
        self.after_layout_change()
    }

    fn refresh_font_picker(&mut self) {
        if self.x.picker.as_ref().map(|p| p.kind) == Some(PickerKind::Fonts) {
            let items = self.font_items();
            if let Some(p) = &mut self.x.picker {
                p.refresh_items(items);
            }
        }
    }

    /// Picks up download progress. Returns whether anything on screen changed.
    pub(super) fn poll_fonts(&mut self) -> bool {
        let ready = font_store::take_ready();
        let percents = font_store::snapshot();
        if ready.is_empty() && percents == self.x.font_percents {
            return false;
        }
        self.x.font_percents = percents;
        for family in ready {
            // Only the font asked for last takes over the page.
            if self.x.wanted_font == Some(family)
                && let Some(font) = fonts::entry(family)
            {
                self.x.wanted_font = None;
                if self.gfx_active && self.use_font(font).is_err() {
                    self.notice(tr("Font could not be used", "字体没能启用"));
                }
            }
        }
        if let Some(family) = self.x.wanted_font
            && let Some(FontStatus::Failed(err)) = font_store::status(family)
        {
            self.x.wanted_font = None;
            self.notice(format!("{}: {err}", tr("Download failed", "字体下载失败")));
        }
        self.refresh_font_picker();
        true
    }

    // ---- words to the reader -------------------------------------------------------------------

    fn short_title(&self) -> String {
        short_title(self.viewport.window.book.title())
    }

    pub(super) fn help_intro(&self) -> Vec<String> {
        let (_, hour) = local_day_and_hour();
        let greeting = match hour {
            5..=10 => tr("Good morning", "早上好"),
            11..=12 => tr("Good day", "中午好"),
            13..=17 => tr("Good afternoon", "下午好"),
            18..=22 => tr("Good evening", "晚上好"),
            _ => tr("It's late, take it slow", "夜深了，慢慢读"),
        };
        let title = self.short_title();
        let percent = self.current_percent(self.geometry().columns);
        let minutes = self.state_store.minutes_today() + self.x.reading_ms / 60_000;
        let about = match (i18n::is_chinese(), minutes) {
            (true, 0) => format!("{greeting}。《{title}》读到 {percent}%。"),
            (true, m) => format!("{greeting}。今天读了 {m} 分钟，《{title}》到了 {percent}%。"),
            (false, 0) => format!("{greeting}. You are {percent}% into {title}."),
            (false, m) => {
                format!("{greeting}. {m} min today, {percent}% into {title}.")
            }
        };
        vec![
            "epubview".to_owned(),
            tr(
                "A quiet place to read, right in your terminal.",
                "在终端里，安静地读一本书。",
            )
            .to_owned(),
            about,
        ]
    }

    pub(super) fn farewell(&self) -> String {
        let title = self.short_title();
        let percent = self.current_percent(self.geometry().columns);
        match (i18n::is_chinese(), percent) {
            (true, 100) => format!("《{title}》读完了。"),
            (true, p) => format!("《{title}》读到 {p}%，下次接着读。"),
            (false, 100) => format!("You finished {title}."),
            (false, p) => format!("{title}, {p}%. See you next time."),
        }
    }

    pub(super) fn notice_book_finished(&mut self) {
        let last = self.viewport.window.chapter_count().saturating_sub(1);
        if self.current_chapter() == last {
            self.notice(tr(
                "The end. Press B for another book",
                "读完了。按 B 换一本",
            ));
        }
    }

    // ---- header and footer -------------------------------------------------------------------

    /// The section being read, falling back to the chapter and then the book.
    pub(super) fn header_title(&self) -> String {
        let anchor = self.current_anchor();
        let book = &self.viewport.window.book;
        let section = self
            .toc
            .find_node_for_position(
                anchor.chapter,
                anchor.block,
                self.viewport.window.doc_ref(anchor.chapter),
            )
            .filter(|&n| self.toc.nodes[n].chapter_idx.is_some())
            .map(|n| self.toc.nodes[n].title.trim());
        [section.unwrap_or(""), book.chapter_title(anchor.chapter)]
            .into_iter()
            .find(|t| !t.is_empty())
            .unwrap_or_else(|| book.title())
            .to_owned()
    }

    pub(super) fn footer_label(&self, columns: u8) -> String {
        use crate::settings::ProgressStyle;
        let percent = self.current_percent(columns);
        let progress = match self.settings_store.settings.progress {
            ProgressStyle::Off => String::new(),
            ProgressStyle::Percent => format!("{percent}%"),
            ProgressStyle::Pages => {
                let (cur, total) = self.chapter_page();
                format!("{cur}/{total}    {percent}%")
            }
        };
        match &self.x.search {
            Some(s) => format!(
                "{}  {}/{}    {progress}",
                s.query,
                s.current + 1,
                s.matches.len()
            )
            .trim_end()
            .to_owned(),
            None => progress,
        }
    }

    fn chapter_page(&self) -> (usize, usize) {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &self.gfx
        {
            return gfx.chapter_page(self.viewport.mode);
        }
        self.viewport.page_info()
    }

    // ---- bookshelf ---------------------------------------------------------------------------

    fn open_shelf(&mut self) -> &'static str {
        let here = StateStore::canonical_key(&self.book_path);
        self.x.shelf = self
            .state_store
            .shelf()
            .into_iter()
            .filter(|b| b.path != Path::new(&here))
            .collect();
        self.open_picker(PickerKind::Shelf);
        self.refresh_shelf_items();
        "shelf_open"
    }

    fn filtered_shelf<'a>(&'a self, query: &str) -> impl Iterator<Item = &'a ShelfBook> {
        let needle = query.trim().to_lowercase();
        self.x
            .shelf
            .iter()
            .filter(move |b| b.title.to_lowercase().contains(&needle))
    }

    fn refresh_shelf_items(&mut self) {
        let Some(query) = self.x.picker.as_ref().map(|p| p.query.clone()) else {
            return;
        };
        let items = self
            .filtered_shelf(&query)
            .map(|b| PickerItem {
                text: b.title.clone(),
                trailing: b.percent.map(|p| format!("{p}%")).unwrap_or_default(),
                ..Default::default()
            })
            .collect();
        if let Some(p) = &mut self.x.picker {
            p.set_items(items, 0);
        }
    }

    fn switch_book(&mut self, path: PathBuf) {
        let t0 = Instant::now();
        match EpubBook::open(&path) {
            Ok(book) => {
                self.x.next_book = Some(NextBook {
                    path,
                    book,
                    open_us: t0.elapsed().as_micros() as u64,
                });
                self.quit = true;
            }
            Err(err) => self.notice(format!("{}: {err}", tr("Cannot open", "打不开这本书"))),
        }
    }
}

fn sentence_at(doc: &ChapterDoc, id: SentenceId) -> Option<(u32, u32)> {
    doc.blocks
        .get(id.0)
        .filter(|b| is_readable(&b.kind))
        .and_then(|_| sentence_ranges(doc, id.0).get(id.1).copied())
}

fn step_sentence(doc: &ChapterDoc, from: SentenceId, forward: bool) -> Option<SentenceId> {
    let count = |b: usize| {
        if is_readable(&doc.blocks[b].kind) {
            sentence_ranges(doc, b).len()
        } else {
            0
        }
    };
    if forward {
        if from.0 < doc.blocks.len() && from.1 + 1 < count(from.0) {
            return Some((from.0, from.1 + 1));
        }
        (from.0 + 1..doc.blocks.len())
            .find(|&b| count(b) > 0)
            .map(|b| (b, 0))
    } else {
        if from.1 > 0 {
            return Some((from.0, from.1 - 1));
        }
        (0..from.0.min(doc.blocks.len()))
            .rev()
            .find_map(|b| count(b).checked_sub(1).map(|i| (b, i)))
    }
}

/// Byte positions where a clause begins or ends, in order.
fn clause_stops(doc: &ChapterDoc, block: usize) -> Vec<u32> {
    let base = doc.blocks[block].text_range.start;
    let text = doc.block_text(block);
    let mut out = vec![base];
    for (i, c) in text.char_indices() {
        if c.is_whitespace() || "，、；：。！？,;:.!?”’）》".contains(c) {
            let end = base + (i + c.len_utf8()) as u32;
            // Runs of punctuation count as one stop.
            if out.len() > 1 && out.last() == Some(&(base + i as u32)) {
                out.pop();
            }
            out.push(end);
        }
    }
    let end = doc.blocks[block].text_range.end;
    if out.last() != Some(&end) {
        out.push(end);
    }
    out
}

/// The note at `block`, plus the next block when the first holds nothing but its number.
fn footnote_text(doc: &ChapterDoc, block: usize) -> String {
    let mut out = String::new();
    for b in block..(block + 2).min(doc.blocks.len()) {
        if !is_readable(&doc.blocks[b].kind) {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(doc.block_text(b).trim());
        if out.chars().filter(|c| c.is_alphabetic()).count() > 1 {
            break;
        }
    }
    out
}

/// The name people call a book by, without subtitle or blurb.
fn short_title(title: &str) -> String {
    let title = title.trim();
    let cut = title
        .find(['【', '（', '(', '[', '：', ':'])
        .map_or(title, |i| title[..i].trim());
    let short = match cut.split_once(' ') {
        // Chinese titles set the subtitle off with a space; in English it separates words.
        Some((head, _)) if head.chars().count() >= 2 && head.chars().all(is_cjk_char) => head,
        _ => cut,
    };
    if short.is_empty() { title } else { short }.to_owned()
}

fn open_external(url: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::super::tests::text_app;
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;

    fn book(dir: &Path) -> PathBuf {
        let filler = "<p>填充段落，用来把页面撑开。第二句在这里。</p>".repeat(60);
        let c1 = format!(
            "<h1>第一章</h1><p>开头第一句。开头第二句！开头第三句。</p>\
             <p>正文<a href=\"#n1\">(1)</a>与<a href=\"c2.xhtml#mid\">见下一章</a>。</p>\
             {filler}<p id=\"n1\">(1) 这是脚注内容</p>"
        );
        let c2 = format!("<h1>第二章</h1>{filler}<p id=\"mid\">独特目标段落</p>{filler}");
        let path = dir.join("links.epub");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let wrap = |b: &str| format!("<html><body>{b}</body></html>");
        for (name, body) in [
            (
                "META-INF/container.xml",
                "<container><rootfiles><rootfile full-path=\"o.opf\"/></rootfiles></container>"
                    .to_owned(),
            ),
            (
                "o.opf",
                "<package xmlns:dc=\"d\"><metadata><dc:title>T</dc:title></metadata><manifest>\
                 <item id=\"a\" href=\"c1.xhtml\" media-type=\"application/xhtml+xml\"/>\
                 <item id=\"b\" href=\"c2.xhtml\" media-type=\"application/xhtml+xml\"/>\
                 </manifest><spine><itemref idref=\"a\"/><itemref idref=\"b\"/></spine></package>"
                    .to_owned(),
            ),
            ("c1.xhtml", wrap(&c1)),
            ("c2.xhtml", wrap(&c2)),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn press(app: &mut App, code: KeyCode) -> &'static str {
        let label = app.handle_key(KeyEvent::from(code)).unwrap();
        app.paint_frame().unwrap();
        label
    }

    fn type_keys(app: &mut App, keys: &str) {
        for c in keys.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn selected(app: &mut App) -> String {
        let sel = app.selection.expect("selection");
        sel.extract_text(&mut app.viewport.window)
    }

    fn open(tmp: &TempDir) -> App {
        let path = book(tmp.path());
        let mut app = text_app(tmp.path(), path, 90, 24);
        app.paint_frame().unwrap();
        app
    }

    #[test]
    fn search_jumps_across_chapters_and_back_returns() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        let start = app.current_anchor();
        type_keys(&mut app, "/独特目标");
        assert_eq!(press(&mut app, KeyCode::Enter), "search_jump");
        assert_eq!(app.current_chapter(), 1);
        let hit = app.x.search.as_ref().unwrap().matches[0];
        assert!(
            app.visible_text()
                .unwrap()
                .iter()
                .any(|(ch, r)| *ch == hit.chapter && r.contains(&hit.start))
        );
        assert!(app.footer_label(1).starts_with("独特目标  1/1"));

        let there = app.current_anchor();
        press(&mut app, KeyCode::Char('o'));
        assert_eq!(app.current_anchor(), start);
        press(&mut app, KeyCode::Char('O'));
        assert_eq!(app.current_anchor(), there);
        press(&mut app, KeyCode::Esc);
        assert!(app.x.search.is_none());
    }

    #[test]
    fn note_markers_open_in_place_and_other_links_jump() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        let start = app.current_anchor();
        press(&mut app, KeyCode::Char('f'));
        assert_eq!(selected(&mut app), "(1)");
        assert_eq!(press(&mut app, KeyCode::Enter), "footnote");
        assert!(
            matches!(&app.popover, PopoverState::Footnote { text, .. } if text.contains("脚注内容"))
        );
        assert_eq!(app.current_anchor(), start, "the page must not move");
        press(&mut app, KeyCode::Esc);

        type_keys(&mut app, "ff");
        assert_eq!(press(&mut app, KeyCode::Enter), "link_jump");
        assert_eq!(app.current_chapter(), 1);
    }

    #[test]
    fn sentences_can_be_selected_grown_and_highlighted_from_the_keyboard() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        type_keys(&mut app, "v");
        assert_eq!(selected(&mut app), "第一章");
        type_keys(&mut app, "j");
        assert_eq!(selected(&mut app), "开头第一句。");
        type_keys(&mut app, "J");
        assert_eq!(selected(&mut app), "开头第一句。开头第二句！");
        type_keys(&mut app, "K");
        assert_eq!(selected(&mut app), "开头第一句。");

        type_keys(&mut app, "3s");
        let ann = app.annotations.annotations()[0].clone();
        assert_eq!(ann.text, "开头第一句。");
        assert_eq!(ann.color, HighlightColor::Blue);
        assert_eq!(ann.style, HighlightStyle::Wave);

        type_keys(&mut app, "d");
        assert!(app.annotations.is_empty());
        type_keys(&mut app, "u");
        assert_eq!(app.annotations.annotations()[0].text, ann.text);
    }

    #[test]
    fn q_closes_what_is_open_before_quitting() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        type_keys(&mut app, "tq");
        assert!(!app.toc.is_open && !app.quit);
        type_keys(&mut app, "vq");
        assert!(app.selection.is_none() && !app.quit);
        type_keys(&mut app, "q");
        assert!(app.quit);
    }

    #[test]
    fn goto_percent_lands_near_the_requested_place() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        type_keys(&mut app, ":75");
        press(&mut app, KeyCode::Enter);
        let got = app.current_percent(1) as i32;
        assert!((got - 75).abs() <= 8, "landed at {got}%");
    }

    #[test]
    fn keys_typed_through_a_chinese_input_method_still_work() {
        let tmp = TempDir::new().unwrap();
        let mut app = open(&tmp);
        type_keys(&mut app, "？");
        assert!(app.help.is_open);
        press(&mut app, KeyCode::Esc);
        type_keys(&mut app, "，");
        assert!(app.settings_ui.is_open);
        press(&mut app, KeyCode::Esc);
        type_keys(&mut app, "、？");
        assert_eq!(
            app.x.picker.as_ref().unwrap().query,
            "？",
            "typed text stays as is"
        );
    }

    #[test]
    fn short_titles_drop_subtitles_and_blurbs() {
        assert_eq!(
            short_title("置身事内 中国政府与经济发展【推荐】"),
            "置身事内"
        );
        assert_eq!(
            short_title("人生只有一件事:教你如何活得更好"),
            "人生只有一件事"
        );
        assert_eq!(short_title("How to Read a Book"), "How to Read a Book");
        assert_eq!(short_title("【合集】三体"), "【合集】三体");
    }
}
