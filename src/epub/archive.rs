use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use zip::ZipArchive;

pub enum ArchiveSource {
    Zip {
        path: PathBuf,
        archive: ZipArchive<File>,
        index: HashMap<String, (usize, u64)>,
        lower_index: HashMap<String, usize>,
    },
    Dir {
        root: PathBuf,
    },
}

impl ArchiveSource {
    pub fn open(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        if meta.is_dir() {
            let container = path.join("META-INF").join("container.xml");
            if !container.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "not an EPUB package directory (missing META-INF/container.xml): {}",
                        path.display()
                    ),
                ));
            }
            return Ok(Self::Dir {
                root: path.to_path_buf(),
            });
        }
        let file = File::open(path)?;
        let archive = ZipArchive::new(file)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid zip: {e}")))?;

        let len = archive.len();
        let mut index = HashMap::with_capacity(len);
        let mut lower_index = HashMap::with_capacity(len);

        for i in 0..len {
            if let Ok(entry) = archive.by_index_data(i)
                && let Ok(raw_name) = entry.name()
            {
                let norm = normalize_posix_path(&raw_name);
                let size = entry.size();
                lower_index.entry(norm.to_ascii_lowercase()).or_insert(i);
                index.insert(norm, (i, size));
            }
        }

        Ok(Self::Zip {
            path: path.to_path_buf(),
            archive,
            index,
            lower_index,
        })
    }

    pub fn reopen(&self) -> io::Result<Self> {
        match self {
            Self::Zip { path, .. } => Self::open(path),
            Self::Dir { root } => Ok(Self::Dir { root: root.clone() }),
        }
    }

    pub fn source_path(&self) -> &Path {
        match self {
            Self::Zip { path, .. } => path,
            Self::Dir { root } => root,
        }
    }

    pub fn entry_size(&self, rel_path: &str) -> Option<u64> {
        let norm = normalize_posix_path(rel_path);
        match self {
            Self::Zip {
                index, lower_index, ..
            } => {
                if let Some(&(_, sz)) = index.get(&norm) {
                    return Some(sz);
                }
                let decoded = percent_decode(&norm);
                if let Some(&(_, sz)) = index.get(&decoded) {
                    return Some(sz);
                }
                if let Some(&idx) = lower_index
                    .get(&decoded.to_ascii_lowercase())
                    .or_else(|| lower_index.get(&norm.to_ascii_lowercase()))
                {
                    return index.values().find(|&&(i, _)| i == idx).map(|&(_, sz)| sz);
                }
                None
            }
            Self::Dir { root } => {
                let decoded = percent_decode(&norm);
                fs::metadata(root.join(&decoded))
                    .or_else(|_| fs::metadata(root.join(&norm)))
                    .ok()
                    .map(|m| m.len())
            }
        }
    }

    pub fn read_bytes(&mut self, rel_path: &str) -> io::Result<Vec<u8>> {
        let norm = normalize_posix_path(rel_path);
        let decoded = percent_decode(&norm);
        match self {
            Self::Zip {
                archive,
                index,
                lower_index,
                ..
            } => {
                let zip_idx = index
                    .get(&norm)
                    .or_else(|| index.get(&decoded))
                    .map(|&(idx, _)| idx)
                    .or_else(|| lower_index.get(&decoded.to_ascii_lowercase()).copied())
                    .or_else(|| lower_index.get(&norm.to_ascii_lowercase()).copied())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("epub entry not found: {rel_path}"),
                        )
                    })?;
                let mut entry = archive.by_index(zip_idx).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("zip read error: {e}"))
                })?;
                let mut buf = Vec::with_capacity(entry.size() as usize);
                entry.read_to_end(&mut buf)?;
                Ok(buf)
            }
            Self::Dir { root } => {
                let p1 = root.join(&decoded);
                if p1.is_file() {
                    return fs::read(p1);
                }
                let p2 = root.join(&norm);
                if p2.is_file() {
                    return fs::read(p2);
                }
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("epub dir entry not found: {rel_path}"),
                ))
            }
        }
    }

    pub fn read_prefix(&mut self, rel_path: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        let norm = normalize_posix_path(rel_path);
        let decoded = percent_decode(&norm);
        match self {
            Self::Zip {
                archive,
                index,
                lower_index,
                ..
            } => {
                let zip_idx = index
                    .get(&norm)
                    .or_else(|| index.get(&decoded))
                    .map(|&(idx, _)| idx)
                    .or_else(|| lower_index.get(&decoded.to_ascii_lowercase()).copied())
                    .or_else(|| lower_index.get(&norm.to_ascii_lowercase()).copied())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("epub entry not found: {rel_path}"),
                        )
                    })?;
                let entry = archive.by_index(zip_idx).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("zip read error: {e}"))
                })?;
                let cap = (entry.size() as usize).min(max_bytes);
                let mut buf = Vec::with_capacity(cap);
                entry.take(max_bytes as u64).read_to_end(&mut buf)?;
                Ok(buf)
            }
            Self::Dir { root } => {
                let p1 = root.join(&decoded);
                let path = if p1.is_file() {
                    p1
                } else {
                    let p2 = root.join(&norm);
                    if p2.is_file() {
                        p2
                    } else {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("epub dir entry not found: {rel_path}"),
                        ));
                    }
                };
                let file = File::open(path)?;
                let mut buf = Vec::with_capacity(max_bytes.min(65_536));
                file.take(max_bytes as u64).read_to_end(&mut buf)?;
                Ok(buf)
            }
        }
    }

    pub fn find_first_opf(&self) -> Option<String> {
        match self {
            Self::Zip { index, .. } => index
                .keys()
                .find(|k| k.to_ascii_lowercase().ends_with(".opf"))
                .cloned(),
            Self::Dir { .. } => None,
        }
    }
}

pub fn split_href(href: &str) -> (&str, Option<&str>) {
    let without_query_or_frag = href;
    if let Some((path, frag)) = without_query_or_frag.split_once('#') {
        let p = path.split('?').next().unwrap_or(path);
        let f = if frag.is_empty() { None } else { Some(frag) };
        (p, f)
    } else {
        let p = href.split('?').next().unwrap_or(href);
        (p, None)
    }
}

pub fn parent_dir(path: &str) -> &str {
    match path.rfind('/') {
        Some(pos) => &path[..pos],
        None => "",
    }
}

pub fn resolve_href(base_dir: &str, href: &str) -> String {
    let (raw_path, _) = split_href(href);
    let decoded = percent_decode(raw_path.trim());
    if decoded.starts_with('/') {
        return normalize_posix_path(&decoded);
    }
    if base_dir.is_empty() {
        normalize_posix_path(&decoded)
    } else {
        normalize_posix_path(&format!("{base_dir}/{decoded}"))
    }
}

pub fn normalize_posix_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

pub fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_owned();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_and_resolve_chinese_paths() {
        let base = "OEBPS/Text";
        let resolved = resolve_href(base, "../text/33%20-%20%E5%89%AF%E6%9C%AC.html#sec1");
        assert_eq!(resolved, "OEBPS/text/33 - \u{526F}\u{672C}.html");
        assert_eq!(
            split_href("chapter1.xhtml#p2"),
            ("chapter1.xhtml", Some("p2"))
        );
    }
}
