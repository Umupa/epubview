use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::viewport::{ReadingAnchor, ReadingMode};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedProgress {
    pub chapter: usize,
    pub block: u32,
    pub byte_offset: u32,
    pub mode: ReadingMode,
}

impl SavedProgress {
    pub fn from_anchor(anchor: ReadingAnchor, mode: ReadingMode) -> Self {
        Self {
            chapter: anchor.chapter,
            block: anchor.block,
            byte_offset: anchor.byte_offset,
            mode,
        }
    }

    pub fn anchor(self) -> ReadingAnchor {
        ReadingAnchor {
            chapter: self.chapter,
            block: self.block,
            byte_offset: self.byte_offset,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StateFileData {
    last_book: Option<String>,
    books: HashMap<String, SavedProgress>,
    seen_first_run_hint: bool,
}

pub struct StateStore {
    dir: PathBuf,
    data: StateFileData,
    key_cache: HashMap<PathBuf, String>,
}

impl StateStore {
    pub fn resolve_default_dir() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("EPUBVIEW_STATE_DIR")
            && !dir.is_empty()
        {
            return Some(PathBuf::from(dir));
        }
        if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("epubview"));
        }
        std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| {
            PathBuf::from(h)
                .join(".local")
                .join("state")
                .join("epubview")
        })
    }

    pub fn load_default() -> Self {
        match Self::resolve_default_dir() {
            Some(dir) => Self::load_from_dir(dir),
            None => Self {
                dir: PathBuf::new(),
                data: StateFileData::default(),
                key_cache: HashMap::new(),
            },
        }
    }

    pub fn load_from_dir(dir: PathBuf) -> Self {
        let path = dir.join("state.json");
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<StateFileData>(&s).ok())
            .unwrap_or_default();
        Self {
            dir,
            data,
            key_cache: HashMap::new(),
        }
    }

    pub fn canonical_key(book_path: &Path) -> String {
        fs::canonicalize(book_path)
            .unwrap_or_else(|_| book_path.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }

    pub fn last_book(&self) -> Option<PathBuf> {
        self.data.last_book.as_ref().map(PathBuf::from)
    }

    pub fn has_seen_first_run_hint(&self) -> bool {
        self.data.seen_first_run_hint
    }

    pub fn mark_first_run_hint_seen(&mut self) -> io::Result<()> {
        if !self.data.seen_first_run_hint {
            self.data.seen_first_run_hint = true;
            self.save()?;
        }
        Ok(())
    }

    fn cached_key(&mut self, book_path: &Path) -> String {
        if let Some(k) = self.key_cache.get(book_path) {
            return k.clone();
        }
        let key = Self::canonical_key(book_path);
        self.key_cache.insert(book_path.to_path_buf(), key.clone());
        key
    }

    pub fn get_progress(&self, book_path: &Path) -> Option<SavedProgress> {
        let key = self
            .key_cache
            .get(book_path)
            .cloned()
            .unwrap_or_else(|| Self::canonical_key(book_path));
        self.data.books.get(&key).copied()
    }

    pub fn update_in_memory(&mut self, book_path: &Path, anchor: ReadingAnchor, mode: ReadingMode) {
        let key = self.cached_key(book_path);
        self.data.last_book = Some(key.clone());
        self.data
            .books
            .insert(key, SavedProgress::from_anchor(anchor, mode));
    }

    pub fn update_and_save(
        &mut self,
        book_path: &Path,
        anchor: ReadingAnchor,
        mode: ReadingMode,
    ) -> io::Result<()> {
        self.update_in_memory(book_path, anchor, mode);
        self.save()
    }

    pub fn save(&self) -> io::Result<()> {
        if self.dir.as_os_str().is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_vec_pretty(&self.data)
            .map_err(|e| io::Error::other(format!("serialize state failed: {e}")))?;

        let tmp_path = self
            .dir
            .join(format!("state.json.tmp.{}", std::process::id()));
        let final_path = self.dir.join("state.json");
        fs::write(&tmp_path, json)?;
        fs::rename(&tmp_path, &final_path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn saves_and_restores_book_progress_and_last_book() {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("state");
        let fake_book = tmp.path().join("demo.epub");
        fs::write(&fake_book, b"dummy").unwrap();

        let anchor = ReadingAnchor {
            chapter: 3,
            block: 12,
            byte_offset: 456,
        };
        let mut store = StateStore::load_from_dir(state_dir.clone());
        store
            .update_and_save(&fake_book, anchor, ReadingMode::Scroll)
            .unwrap();

        let reloaded = StateStore::load_from_dir(state_dir);
        let last = reloaded.last_book().unwrap();
        assert_eq!(
            StateStore::canonical_key(&last),
            StateStore::canonical_key(&fake_book)
        );
        let prog = reloaded.get_progress(&fake_book).unwrap();
        assert_eq!(prog.anchor(), anchor);
        assert_eq!(prog.mode, ReadingMode::Scroll);
    }

    #[test]
    fn old_state_file_defaults_first_run_hint_false_and_persists_true() {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(
            state_dir.join("state.json"),
            r#"{"last_book": null, "books": {}}"#,
        )
        .unwrap();

        let mut store = StateStore::load_from_dir(state_dir.clone());
        assert!(!store.has_seen_first_run_hint());

        store.mark_first_run_hint_seen().unwrap();
        assert!(store.has_seen_first_run_hint());

        let reloaded = StateStore::load_from_dir(state_dir);
        assert!(reloaded.has_seen_first_run_hint());
    }
}
