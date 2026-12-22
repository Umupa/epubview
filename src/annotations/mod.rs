pub mod export;
pub mod model;
pub mod relocate;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use crate::doc::ChapterDoc;
pub use model::{
    ANNOTATIONS_SCHEMA_VERSION, Annotation, AnnotationsFile, HighlightColor, HighlightStyle,
    TextPos, format_display_time, generate_id, now_rfc3339_utc,
};
pub use relocate::{
    RelocateOutcome, ResolvedHighlight, doc_span_to_text_positions, extract_text_for_positions,
    resolve_annotation, resolve_chapter_annotations,
};
pub(crate) use store::sha256_file;
pub use store::{AnnotationStore, compute_book_hash};

pub struct AnnotationManager {
    store: AnnotationStore,
    chapter_cache: HashMap<usize, Vec<ResolvedHighlight>>,
    validated_chapters: HashSet<usize>,
    search_marks: HashMap<usize, Vec<ResolvedHighlight>>,
}

impl AnnotationManager {
    pub fn load_default(book_path: &Path, book_title: &str, book_author: &str) -> Self {
        Self::from_store(AnnotationStore::load_default(
            book_path,
            book_title,
            book_author,
        ))
    }

    pub fn from_store(store: AnnotationStore) -> Self {
        Self {
            store,
            chapter_cache: HashMap::new(),
            validated_chapters: HashSet::new(),
            search_marks: HashMap::new(),
        }
    }

    pub fn annotations(&self) -> &[Annotation] {
        &self.store.file.annotations
    }

    pub fn is_empty(&self) -> bool {
        self.store.file.annotations.is_empty()
    }

    pub fn len(&self) -> usize {
        self.store.file.annotations.len()
    }

    pub fn get(&self, id: &str) -> Option<&Annotation> {
        self.store.file.annotations.iter().find(|a| a.id == id)
    }

    pub fn ensure_chapter_resolved(&mut self, doc: &ChapterDoc) -> &[ResolvedHighlight] {
        let ch = doc.chapter_idx;
        if !self.validated_chapters.contains(&ch) {
            let (resolved, changed) =
                resolve_chapter_annotations(&mut self.store.file.annotations, doc);
            self.validated_chapters.insert(ch);
            self.chapter_cache.insert(ch, resolved);
            if changed {
                self.store
                    .file
                    .annotations
                    .sort_by(|a, b| a.cmp_book_order(b));
                self.store.mark_dirty();
                let _ = self.store.save();
            }
        }
        self.chapter_cache
            .get(&ch)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn resolved_for_chapter(&self, chapter: usize) -> &[ResolvedHighlight] {
        self.chapter_cache
            .get(&chapter)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn hit_test(
        &self,
        chapter: usize,
        byte_start: u32,
        byte_end: u32,
    ) -> Option<&ResolvedHighlight> {
        let list = self.resolved_for_chapter(chapter);
        let mut best: Option<&ResolvedHighlight> = None;
        for hl in list {
            if byte_start < hl.doc_end && byte_end > hl.doc_start {
                let len = hl.doc_end.saturating_sub(hl.doc_start);
                if best.is_none_or(|b| len <= b.doc_end.saturating_sub(b.doc_start)) {
                    best = Some(hl);
                }
            }
        }
        best
    }

    pub fn add_highlight(
        &mut self,
        chapter: usize,
        start: TextPos,
        end: TextPos,
        text: String,
        color: HighlightColor,
        note: String,
    ) -> io::Result<String> {
        let now = now_rfc3339_utc();
        if let Some(existing) = self
            .store
            .file
            .annotations
            .iter_mut()
            .find(|a| a.chapter == chapter && a.start == start && a.end == end)
        {
            existing.color = color;
            if !note.is_empty() {
                existing.note = note;
            }
            existing.text = text;
            existing.updated = now;
            existing.stale = false;
            let id = existing.id.clone();
            self.invalidate_chapter(chapter);
            self.store.mark_dirty();
            self.store.save()?;
            return Ok(id);
        }

        let id = generate_id();
        self.store.file.annotations.push(Annotation {
            id: id.clone(),
            chapter,
            start,
            end,
            text,
            color,
            style: HighlightStyle::default(),
            note,
            created: now.clone(),
            updated: now,
            stale: false,
        });
        self.store
            .file
            .annotations
            .sort_by(|a, b| a.cmp_book_order(b));
        self.invalidate_chapter(chapter);
        self.store.mark_dirty();
        self.store.save()?;
        Ok(id)
    }

    pub fn set_color(&mut self, id: &str, color: HighlightColor) -> io::Result<bool> {
        let Some(ann) = self.store.file.annotations.iter_mut().find(|a| a.id == id) else {
            return Ok(false);
        };
        let ch = ann.chapter;
        ann.color = color;
        ann.updated = now_rfc3339_utc();
        self.invalidate_chapter(ch);
        self.store.mark_dirty();
        self.store.save()?;
        Ok(true)
    }

    pub fn set_note(&mut self, id: &str, note: String) -> io::Result<bool> {
        let Some(ann) = self.store.file.annotations.iter_mut().find(|a| a.id == id) else {
            return Ok(false);
        };
        let ch = ann.chapter;
        ann.note = note;
        ann.updated = now_rfc3339_utc();
        self.invalidate_chapter(ch);
        self.store.mark_dirty();
        self.store.save()?;
        Ok(true)
    }

    pub fn delete(&mut self, id: &str) -> io::Result<bool> {
        let Some(pos) = self.store.file.annotations.iter().position(|a| a.id == id) else {
            return Ok(false);
        };
        let ch = self.store.file.annotations[pos].chapter;
        self.store.file.annotations.remove(pos);
        self.invalidate_chapter(ch);
        self.store.mark_dirty();
        self.store.save()?;
        Ok(true)
    }

    pub fn set_style(&mut self, id: &str, style: HighlightStyle) -> io::Result<bool> {
        let Some(ann) = self.store.file.annotations.iter_mut().find(|a| a.id == id) else {
            return Ok(false);
        };
        let ch = ann.chapter;
        ann.style = style;
        ann.updated = now_rfc3339_utc();
        self.invalidate_chapter(ch);
        self.store.mark_dirty();
        self.store.save()?;
        Ok(true)
    }

    /// Puts a previously deleted annotation back.
    pub fn restore(&mut self, ann: Annotation) -> io::Result<()> {
        let ch = ann.chapter;
        self.store.file.annotations.retain(|a| a.id != ann.id);
        self.store.file.annotations.push(ann);
        self.store
            .file
            .annotations
            .sort_by(|a, b| a.cmp_book_order(b));
        self.invalidate_chapter(ch);
        self.store.mark_dirty();
        self.store.save()
    }

    pub fn set_search_marks(&mut self, marks: HashMap<usize, Vec<ResolvedHighlight>>) {
        self.search_marks = marks;
    }

    /// Annotations plus search matches, in paint order.
    pub fn painted_for_chapter(&self, chapter: usize) -> Vec<ResolvedHighlight> {
        let mut out = self.resolved_for_chapter(chapter).to_vec();
        if let Some(marks) = self.search_marks.get(&chapter) {
            out.extend_from_slice(marks);
        }
        out
    }

    pub fn invalidate_chapter(&mut self, chapter: usize) {
        self.validated_chapters.remove(&chapter);
        self.chapter_cache.remove(&chapter);
    }

    pub fn flush_if_dirty(&mut self) {
        if self.store.is_dirty() {
            let _ = self.store.save();
        }
    }
}
