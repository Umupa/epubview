use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ShelfEntry {
    pub title: String,
    pub percent: u8,
    /// Unix seconds.
    pub opened: u64,
}

/// Time spent reading on one local day.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
struct DayLog {
    /// Year * 1000 + day of year.
    day: u32,
    seconds: u64,
}

/// Local calendar day and hour.
pub fn local_day_and_hour() -> (u32, u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    let tm = unsafe {
        libc::localtime_r(&now, tm.as_mut_ptr());
        tm.assume_init()
    };
    (
        (tm.tm_year + 1900) as u32 * 1000 + tm.tm_yday as u32,
        tm.tm_hour as u32,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfBook {
    pub path: PathBuf,
    pub title: String,
    pub percent: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct StateFileData {
    last_book: Option<String>,
    books: HashMap<String, SavedProgress>,
    shelf: HashMap<String, ShelfEntry>,
    today: DayLog,
    seen_first_run_hint: bool,
}

fn file_title(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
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

    pub fn add_reading_time(&mut self, seconds: u64) {
        let (day, _) = local_day_and_hour();
        if self.data.today.day != day {
            self.data.today = DayLog { day, seconds: 0 };
        }
        self.data.today.seconds += seconds;
    }

    pub fn minutes_today(&self) -> u64 {
        let log = self.data.today;
        if log.day == local_day_and_hour().0 {
            log.seconds / 60
        } else {
            0
        }
    }

    pub fn record_shelf(&mut self, book_path: &Path, title: &str, percent: u8) {
        let key = self.cached_key(book_path);
        let opened = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.data.shelf.insert(
            key,
            ShelfEntry {
                title: title.trim().to_owned(),
                percent,
                opened,
            },
        );
    }

    /// Books read before, most recent first, then unread EPUBs sitting next to them.
    pub fn shelf(&self) -> Vec<ShelfBook> {
        let mut read: Vec<(u64, ShelfBook)> = self
            .data
            .books
            .keys()
            .filter(|key| Path::new(key).exists())
            .map(|key| {
                let path = PathBuf::from(key);
                let meta = self.data.shelf.get(key);
                let title = meta
                    .map(|m| m.title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| file_title(&path));
                (
                    meta.map_or(0, |m| m.opened),
                    ShelfBook {
                        path,
                        title,
                        percent: meta.map(|m| m.percent),
                    },
                )
            })
            .collect();
        read.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
        let mut out: Vec<ShelfBook> = read.into_iter().map(|(_, b)| b).collect();

        let mut dirs: Vec<PathBuf> = out
            .iter()
            .filter_map(|b| b.path.parent().map(Path::to_path_buf))
            .collect();
        dirs.sort();
        dirs.dedup();
        let mut unread: Vec<ShelfBook> = dirs
            .iter()
            .filter_map(|d| fs::read_dir(d).ok())
            .flat_map(|entries| entries.flatten().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("epub"))
                    && !out.iter().any(|b| b.path == *p)
            })
            .map(|path| ShelfBook {
                title: file_title(&path),
                path,
                percent: None,
            })
            .collect();
        unread.sort_by(|a, b| a.title.cmp(&b.title));
        out.append(&mut unread);
        out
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
