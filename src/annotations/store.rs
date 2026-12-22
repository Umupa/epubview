use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::annotations::model::{ANNOTATIONS_SCHEMA_VERSION, AnnotationsFile};
use crate::state::StateStore;

const FINGERPRINT_CHUNK: usize = 64 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct AnnotationStore {
    dir: PathBuf,
    book_hash: String,
    canonical_path: String,
    pub file: AnnotationsFile,
    dirty: bool,
}

impl AnnotationStore {
    pub fn load_default(book_path: &Path, book_title: &str, book_author: &str) -> Self {
        match StateStore::resolve_default_dir() {
            Some(state_dir) => {
                Self::load_from_state_dir(state_dir, book_path, book_title, book_author)
            }
            None => Self::in_memory(book_path, book_title, book_author),
        }
    }

    pub fn in_memory(book_path: &Path, book_title: &str, book_author: &str) -> Self {
        Self {
            dir: PathBuf::new(),
            book_hash: compute_book_hash(book_path),
            canonical_path: StateStore::canonical_key(book_path),
            file: AnnotationsFile {
                version: ANNOTATIONS_SCHEMA_VERSION,
                book_title: book_title.to_owned(),
                book_author: book_author.to_owned(),
                annotations: Vec::new(),
            },
            dirty: false,
        }
    }

    pub fn load_from_state_dir(
        state_dir: PathBuf,
        book_path: &Path,
        book_title: &str,
        book_author: &str,
    ) -> Self {
        let dir = state_dir.join("annotations");
        let book_hash = compute_book_hash(book_path);
        let canonical_path = StateStore::canonical_key(book_path);

        let direct_path = dir.join(format!("{book_hash}.json"));
        let mut loaded = read_annotations_file(&direct_path);
        let mut loaded_from_replaced_path = false;

        if loaded.is_none() {
            let by_path = read_path_index(&dir);
            if let Some(old_hash) = by_path.get(&canonical_path)
                && old_hash != &book_hash
            {
                let old_file = dir.join(format!("{old_hash}.json"));
                if let Some(file) = read_annotations_file(&old_file) {
                    loaded = Some(file);
                    loaded_from_replaced_path = true;
                }
            }
        }

        let mut file = loaded.unwrap_or_default();
        file.version = ANNOTATIONS_SCHEMA_VERSION;
        if !book_title.is_empty() {
            file.book_title = book_title.to_owned();
        }
        if !book_author.is_empty() {
            file.book_author = book_author.to_owned();
        }
        file.annotations.sort_by(|a, b| a.cmp_book_order(b));

        Self {
            dir,
            book_hash,
            canonical_path,
            file,
            dirty: loaded_from_replaced_path,
        }
    }

    pub fn book_hash(&self) -> &str {
        &self.book_hash
    }

    pub fn file_path(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.book_hash))
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn save(&mut self) -> io::Result<()> {
        if self.dir.as_os_str().is_empty() {
            self.dirty = false;
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_vec_pretty(&self.file)
            .map_err(|e| io::Error::other(format!("serialize annotations failed: {e}")))?;
        atomic_write(&self.dir, &format!("{}.json", self.book_hash), &json)?;

        let mut index = read_path_index(&self.dir);
        if index.get(&self.canonical_path).map(String::as_str) != Some(self.book_hash.as_str()) {
            index.insert(self.canonical_path.clone(), self.book_hash.clone());
            if let Ok(idx_bytes) = serde_json::to_vec_pretty(&index) {
                let _ = atomic_write(&self.dir, "by_path.json", &idx_bytes);
            }
        }

        self.dirty = false;
        Ok(())
    }
}

fn read_annotations_file(path: &Path) -> Option<AnnotationsFile> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<AnnotationsFile>(&raw).ok()
}

fn read_path_index(dir: &Path) -> HashMap<String, String> {
    let path = dir.join("by_path.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn atomic_write(dir: &Path, filename: &str, bytes: &[u8]) -> io::Result<()> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!("{filename}.tmp.{}.{seq}", std::process::id()));
    let final_path = dir.join(filename);
    fs::write(&tmp_path, bytes)?;
    fs::rename(&tmp_path, &final_path)?;
    Ok(())
}

pub fn compute_book_hash(book_path: &Path) -> String {
    let mut hasher = Sha256::new();
    let hashed_content = if book_path.is_file() {
        hash_epub_file(book_path, &mut hasher).is_ok()
    } else if book_path.is_dir() {
        hash_epub_dir(book_path, &mut hasher).is_ok()
    } else {
        false
    };

    if !hashed_content {
        hasher.update(b"path:");
        hasher.update(StateStore::canonical_key(book_path).as_bytes());
    }

    let digest = hasher.finalize();
    hex_prefix_16(&digest)
}

fn hash_epub_file(path: &Path, hasher: &mut Sha256) -> io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    hasher.update(b"epub-file:");
    hasher.update(&len.to_le_bytes());

    let mut buf = vec![0u8; FINGERPRINT_CHUNK.min(len as usize)];
    if !buf.is_empty() {
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    if len as usize > FINGERPRINT_CHUNK {
        let tail_len = FINGERPRINT_CHUNK.min(len as usize - FINGERPRINT_CHUNK);
        file.seek(SeekFrom::End(-(tail_len as i64)))?;
        buf.resize(tail_len, 0);
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    Ok(())
}

fn hash_epub_dir(dir: &Path, hasher: &mut Sha256) -> io::Result<()> {
    let container_path = dir.join("META-INF").join("container.xml");
    let container = fs::read(&container_path)?;
    hasher.update(b"epub-dir:");
    hasher.update(&container);

    if let Ok(text) = std::str::from_utf8(&container)
        && let Some(idx) = text.find("full-path=\"")
    {
        let rest = &text[idx + "full-path=\"".len()..];
        if let Some(end) = rest.find('"') {
            let opf_rel = &rest[..end];
            if let Ok(opf_bytes) = fs::read(dir.join(opf_rel)) {
                hasher.update(b"|opf|");
                hasher.update(&opf_bytes);
            }
        }
    }
    Ok(())
}

pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn hex_prefix_16(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(16);
    for &b in &digest[..8] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::H0,
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&ki, &wi) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::model::{Annotation, HighlightColor, TextPos};
    use tempfile::TempDir;

    #[test]
    fn sha256_matches_nist_vector() {
        let mut h = Sha256::new();
        h.update(b"abc");
        let digest = h.finalize();
        assert_eq!(hex_prefix_16(&digest), "ba7816bf8f01cfea");
    }

    #[test]
    fn store_follows_moved_book_by_content_and_replaced_book_by_path() {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("state");
        let book_a = tmp.path().join("book_v1.epub");
        fs::write(&book_a, b"EPUB-CONTENT-VERSION-ONE").unwrap();

        let mut store =
            AnnotationStore::load_from_state_dir(state_dir.clone(), &book_a, "Test Book", "Author");
        store.file.annotations.push(Annotation {
            id: "1".into(),
            chapter: 0,
            start: TextPos { block: 0, byte: 0 },
            end: TextPos { block: 0, byte: 6 },
            text: "Sample".into(),
            color: HighlightColor::Yellow,
            style: Default::default(),
            note: "My note".into(),
            created: "2026-12-21T06:00:00Z".into(),
            updated: "2026-12-21T06:00:00Z".into(),
            stale: false,
        });
        store.save().unwrap();

        let book_moved = tmp.path().join("renamed_folder_copy.epub");
        fs::copy(&book_a, &book_moved).unwrap();
        let loaded_moved = AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &book_moved,
            "Test Book",
            "Author",
        );
        assert_eq!(loaded_moved.file.annotations.len(), 1);
        assert_eq!(loaded_moved.file.annotations[0].note, "My note");

        fs::write(&book_a, b"EPUB-CONTENT-VERSION-TWO-REVISED").unwrap();
        let loaded_replaced =
            AnnotationStore::load_from_state_dir(state_dir, &book_a, "Test Book", "Author");
        assert_eq!(loaded_replaced.file.annotations.len(), 1);
        assert_eq!(loaded_replaced.file.annotations[0].text, "Sample");
        assert!(loaded_replaced.is_dirty());
    }
}
