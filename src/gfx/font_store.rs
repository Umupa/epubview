//! Fonts that can be fetched on demand. Files are pinned by SHA-256, so any mirror will do.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::annotations::sha256_file;

struct FontFile {
    name: &'static str,
    size: u64,
    sha256: &'static str,
    urls: &'static [&'static str],
}

struct RemoteFont {
    family: &'static str,
    files: &'static [FontFile],
}

/// All of these are published under the SIL Open Font License or the IPA Font License.
const REMOTE_FONTS: &[RemoteFont] = &[
    RemoteFont {
        family: "Source Han Serif CN",
        files: &[
            FontFile {
                name: "SourceHanSerifCN-Regular.otf",
                size: 11_626_108,
                sha256: "3754ea669c530e2473354f8f6d9f79680a44d7e26ec7d00eeabee4a7e0753c5d",
                urls: &[
                    "https://cdn.jsdelivr.net/gh/adobe-fonts/source-han-serif@2.003R/SubsetOTF/CN/SourceHanSerifCN-Regular.otf",
                    "https://raw.githubusercontent.com/adobe-fonts/source-han-serif/2.003R/SubsetOTF/CN/SourceHanSerifCN-Regular.otf",
                ],
            },
            FontFile {
                name: "SourceHanSerifCN-Bold.otf",
                size: 12_094_680,
                sha256: "4ee555ae58b3d22f6a95c2c494f2c36b7cccfc1d2224635f6461a03756f0e3c1",
                urls: &[
                    "https://cdn.jsdelivr.net/gh/adobe-fonts/source-han-serif@2.003R/SubsetOTF/CN/SourceHanSerifCN-Bold.otf",
                    "https://raw.githubusercontent.com/adobe-fonts/source-han-serif/2.003R/SubsetOTF/CN/SourceHanSerifCN-Bold.otf",
                ],
            },
        ],
    },
    RemoteFont {
        family: "LXGW WenKai",
        files: &[
            FontFile {
                name: "LXGWWenKai-Regular.ttf",
                size: 24_744_500,
                sha256: "8d6ba638ac9553413354cfaab97637c1cd778444e259441ea1e5f8fb2c697fba",
                urls: &[
                    "https://cdn.jsdelivr.net/npm/@fontpkg/lxgw-wen-kai@1.520.0/LXGWWenKai-Regular.ttf",
                    "https://unpkg.com/@fontpkg/lxgw-wen-kai@1.520.0/LXGWWenKai-Regular.ttf",
                    "https://github.com/lxgw/LxgwWenKai/releases/download/v1.520/LXGWWenKai-Regular.ttf",
                ],
            },
            FontFile {
                name: "LXGWWenKai-Medium.ttf",
                size: 24_289_708,
                sha256: "d7a98ff8898087f019e5617d026c3f83158926ec9e657184920dc4bc7d7d97c8",
                urls: &[
                    "https://cdn.jsdelivr.net/npm/@fontpkg/lxgw-wen-kai@1.520.0/LXGWWenKai-Medium.ttf",
                    "https://unpkg.com/@fontpkg/lxgw-wen-kai@1.520.0/LXGWWenKai-Medium.ttf",
                    "https://github.com/lxgw/LxgwWenKai/releases/download/v1.520/LXGWWenKai-Medium.ttf",
                ],
            },
        ],
    },
    RemoteFont {
        family: "Zhuque Fangsong (technical preview)",
        files: &[FontFile {
            name: "ZhuqueFangsong-Regular.ttf",
            size: 8_824_084,
            sha256: "558c62730844fe54ba220146ed62f859d4e2880188d92d985f8921c6e3743bc4",
            urls: &[
                "https://cdn.jsdelivr.net/npm/@fontpkg/zhuque-fangsong-technical-preview@0.212.0/ZhuqueFangsong-Regular.ttf",
                "https://unpkg.com/@fontpkg/zhuque-fangsong-technical-preview@0.212.0/ZhuqueFangsong-Regular.ttf",
            ],
        }],
    },
    RemoteFont {
        family: "LXGW Neo ZhiSong",
        files: &[FontFile {
            name: "LXGWNeoZhiSong.ttf",
            size: 10_483_620,
            sha256: "fd5856f9e43513ab1ed6e50abd057b37b50f15faae1ff292c028049f168cb44f",
            urls: &[
                "https://github.com/lxgw/LxgwNeoZhiSong/releases/download/v1.071/LXGWNeoZhiSong.ttf",
            ],
        }],
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontStatus {
    Downloading {
        percent: u8,
    },
    /// Files are in place and registered; reported once.
    Ready,
    Failed(String),
}

#[derive(Default)]
struct Downloads {
    status: HashMap<&'static str, FontStatus>,
    workers: Vec<JoinHandle<()>>,
}

static DOWNLOADS: Mutex<Option<Downloads>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);

fn downloads() -> MutexGuard<'static, Option<Downloads>> {
    let mut guard = DOWNLOADS.lock().unwrap_or_else(PoisonError::into_inner);
    guard.get_or_insert_with(Downloads::default);
    guard
}

fn set_status(family: &'static str, status: FontStatus) {
    if let Some(d) = downloads().as_mut() {
        d.status.insert(family, status);
    }
}

fn remote(family: &str) -> Option<&'static RemoteFont> {
    REMOTE_FONTS.iter().find(|f| f.family == family)
}

pub fn is_downloadable(family: &str) -> bool {
    remote(family).is_some()
}

pub fn download_megabytes(family: &str) -> u64 {
    let bytes: u64 = remote(family).map_or(0, |f| f.files.iter().map(|x| x.size).sum());
    bytes.div_ceil(1_000_000)
}

pub fn status(family: &str) -> Option<FontStatus> {
    downloads().as_ref()?.status.get(family).cloned()
}

/// Progress of running downloads plus finished and failed ones, for change detection.
pub fn snapshot() -> Vec<u8> {
    let guard = downloads();
    let Some(d) = guard.as_ref() else {
        return Vec::new();
    };
    let mut rows: Vec<(&str, u8)> = d
        .status
        .iter()
        .map(|(f, s)| {
            let code = match s {
                FontStatus::Downloading { percent } => *percent,
                FontStatus::Ready => 200,
                FontStatus::Failed(_) => 201,
            };
            (*f, code)
        })
        .collect();
    rows.sort_unstable();
    rows.into_iter().map(|(_, c)| c).collect()
}

/// Families that finished since the last call.
pub fn take_ready() -> Vec<&'static str> {
    let mut guard = downloads();
    let Some(d) = guard.as_mut() else {
        return Vec::new();
    };
    let ready: Vec<_> = d
        .status
        .iter()
        .filter(|(_, s)| **s == FontStatus::Ready)
        .map(|(f, _)| *f)
        .collect();
    d.status.retain(|_, s| *s != FontStatus::Ready);
    ready
}

pub fn start_download(family: &str, dir: PathBuf) {
    let Some(font) = remote(family) else { return };
    let mut guard = downloads();
    let Some(d) = guard.as_mut() else { return };
    if matches!(
        d.status.get(font.family),
        Some(FontStatus::Downloading { .. })
    ) {
        return;
    }
    d.status
        .insert(font.family, FontStatus::Downloading { percent: 0 });
    d.workers.push(thread::spawn(move || {
        let result = fetch(font, &dir);
        set_status(
            font.family,
            match result {
                Ok(()) => FontStatus::Ready,
                Err(err) => FontStatus::Failed(err.to_string()),
            },
        );
    }));
}

/// Stops running downloads; called once before the process exits.
pub fn shutdown() {
    CANCEL.store(true, Ordering::SeqCst);
    let workers = downloads()
        .as_mut()
        .map(|d| std::mem::take(&mut d.workers))
        .unwrap_or_default();
    for w in workers {
        let _ = w.join();
    }
}

fn fetch(font: &'static RemoteFont, dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let total: u64 = font.files.iter().map(|f| f.size).sum();
    let mut before = 0u64;
    for file in font.files {
        let dest = dir.join(file.name);
        if !is_intact(&dest, file) {
            let part = dir.join(format!("{}.part", file.name));
            let mut last_err = io::Error::other("no source");
            let mut done = false;
            for url in file.urls {
                let progress = |bytes: u64| {
                    let sum = before + bytes.min(file.size);
                    let percent = (sum * 100 / total.max(1)).min(99) as u8;
                    set_status(font.family, FontStatus::Downloading { percent });
                };
                match curl(url, &part, progress) {
                    Ok(()) if is_intact(&part, file) => {
                        fs::rename(&part, &dest)?;
                        done = true;
                        break;
                    }
                    Ok(()) => last_err = io::Error::other("checksum mismatch"),
                    Err(e) => last_err = e,
                }
                let _ = fs::remove_file(&part);
                if CANCEL.load(Ordering::SeqCst) {
                    break;
                }
            }
            if !done {
                return Err(last_err);
            }
        }
        before += file.size;
    }
    for file in font.files {
        register(&dir.join(file.name));
    }
    super::fonts::refresh_available();
    Ok(())
}

fn is_intact(path: &Path, file: &FontFile) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() == file.size)
        && sha256_file(path).is_ok_and(|h| h == file.sha256)
}

fn curl(url: &str, out: &Path, progress: impl Fn(u64)) -> io::Result<()> {
    let mut child = Command::new("/usr/bin/curl")
        .args(["--fail", "--silent", "--location", "--proto", "=https"])
        .args(["--proto-redir", "=https", "--connect-timeout", "10"])
        .args(["--speed-limit", "4096", "--speed-time", "20", "--output"])
        .arg(out)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let status = loop {
        if CANCEL.load(Ordering::SeqCst) {
            stop(&mut child);
            return Err(io::Error::other("cancelled"));
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        progress(fs::metadata(out).map_or(0, |m| m.len()));
        thread::sleep(Duration::from_millis(120));
    };
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(match status.code() {
            Some(6 | 7) => "network unreachable".to_owned(),
            Some(28) => "network too slow".to_owned(),
            Some(c) => format!("curl {c}"),
            None => "interrupted".to_owned(),
        }))
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Makes previously downloaded fonts usable in this process.
pub fn register_downloaded(dir: &Path) {
    let mut any = false;
    for file in REMOTE_FONTS.iter().flat_map(|f| f.files) {
        let path = dir.join(file.name);
        if path.is_file() {
            register(&path);
            any = true;
        }
    }
    if any {
        super::fonts::refresh_available();
    }
}

#[cfg(target_os = "macos")]
fn register(path: &Path) {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            buf: *const u8,
            len: isize,
            is_dir: bool,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterFontsForURL(
            url: *const c_void,
            scope: u32,
            error: *mut *const c_void,
        ) -> bool;
    }
    const PROCESS_SCOPE: u32 = 1;

    let bytes = path.as_os_str().as_bytes();
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            ptr::null(),
            bytes.as_ptr(),
            bytes.len() as isize,
            false,
        );
        if !url.is_null() {
            // Fails harmlessly when the file is already registered.
            CTFontManagerRegisterFontsForURL(url, PROCESS_SCOPE, ptr::null_mut());
            CFRelease(url);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn register(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_remote_font_has_a_list_entry_and_a_pinned_hash() {
        for font in REMOTE_FONTS {
            assert!(super::super::fonts::entry(font.family).is_some());
            for f in font.files {
                assert_eq!(f.sha256.len(), 64);
                assert!(f.urls.iter().all(|u| u.starts_with("https://")));
            }
        }
    }

    #[test]
    fn damaged_files_are_not_accepted() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("x");
        fs::write(&path, b"abc").unwrap();
        let mut file = FontFile {
            name: "x",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            urls: &[],
        };
        assert!(is_intact(&path, &file));
        file.sha256 = "00";
        assert!(!is_intact(&path, &file));
    }
}
