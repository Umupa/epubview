use std::sync::RwLock;

use super::font_store;
use crate::i18n::tr;

#[derive(Debug, Clone)]
pub struct FontEntry {
    pub family: &'static str,
    label_en: &'static str,
    label_zh: &'static str,
    pub regular_ps: &'static str,
    pub bold_ps: &'static str,
    pub latin_italic_ps: &'static str,
}

const CANDIDATE_FONTS: &[FontEntry] = &[
    FontEntry {
        family: "PingFang SC",
        label_en: "PingFang",
        label_zh: "苹方",
        regular_ps: "PingFangSC-Regular",
        bold_ps: "PingFangSC-Semibold",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "Songti SC",
        label_en: "Songti",
        label_zh: "宋体",
        regular_ps: "STSongti-SC-Regular",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Source Han Serif CN",
        label_en: "Source Han Serif",
        label_zh: "思源宋体",
        regular_ps: "SourceHanSerifCN-Regular",
        bold_ps: "SourceHanSerifCN-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "LXGW Neo ZhiSong",
        label_en: "LXGW Neo ZhiSong",
        label_zh: "霞鹜新致宋",
        regular_ps: "LXGWNeoZhiSong",
        bold_ps: "LXGWNeoZhiSong",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Zhuque Fangsong (technical preview)",
        label_en: "Zhuque Fangsong",
        label_zh: "朱雀仿宋",
        regular_ps: "ZhuqueFangsong-Regular",
        bold_ps: "ZhuqueFangsong-Regular",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Source Han Serif SC",
        label_en: "Source Han Serif",
        label_zh: "思源宋体",
        regular_ps: "SourceHanSerifSC-Regular",
        bold_ps: "SourceHanSerifSC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Noto Serif CJK SC",
        label_en: "Noto Serif",
        label_zh: "思源宋体 Noto",
        regular_ps: "NotoSerifCJKsc-Regular",
        bold_ps: "NotoSerifCJKsc-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "TsangerJinKai02 W04",
        label_en: "TsangerJinKai",
        label_zh: "苍耳今楷",
        regular_ps: "TsangerJinKai02-W04",
        bold_ps: "TsangerJinKai02-W05",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "LXGW WenKai",
        label_en: "LXGW WenKai",
        label_zh: "霞鹜文楷",
        regular_ps: "LXGWWenKai-Regular",
        bold_ps: "LXGWWenKai-Medium",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Kaiti SC",
        label_en: "Kaiti",
        label_zh: "楷体",
        regular_ps: "STKaitiSC-Regular",
        bold_ps: "STKaitiSC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Hiragino Sans GB",
        label_en: "Hiragino",
        label_zh: "冬青黑体",
        regular_ps: "HiraginoSansGB-W3",
        bold_ps: "HiraginoSansGB-W6",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "STSong",
        label_en: "STSong",
        label_zh: "华文宋体",
        regular_ps: "STSong",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Heiti SC",
        label_en: "Heiti",
        label_zh: "黑体",
        regular_ps: "STHeitiSC-Light",
        bold_ps: "STHeitiSC-Medium",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "STFangsong",
        label_en: "FangSong",
        label_zh: "仿宋",
        regular_ps: "STFangsong",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Georgia",
        label_en: "Georgia",
        label_zh: "Georgia",
        regular_ps: "Georgia",
        bold_ps: "Georgia-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
];

impl FontEntry {
    pub fn label(&self) -> &'static str {
        tr(self.label_en, self.label_zh)
    }

    pub fn is_available(&self) -> bool {
        available_fonts().iter().any(|e| e.family == self.family)
    }

    fn matches(&self, name: &str) -> bool {
        self.family.eq_ignore_ascii_case(name)
            || self.label_en == name
            || self.regular_ps.eq_ignore_ascii_case(name)
    }
}

static AVAILABLE_FONTS: RwLock<Option<Vec<&'static FontEntry>>> = RwLock::new(None);

/// Fonts usable right now, in list order. Never empty.
pub fn available_fonts() -> Vec<&'static FontEntry> {
    if let Ok(guard) = AVAILABLE_FONTS.read()
        && let Some(list) = guard.as_ref()
    {
        return list.clone();
    }
    refresh_available()
}

/// Looks at the installed fonts again, after one was added.
pub fn refresh_available() -> Vec<&'static FontEntry> {
    let mut found: Vec<&'static FontEntry> = CANDIDATE_FONTS
        .iter()
        .filter(|e| is_font_installed(e.family))
        .collect();
    if found.is_empty() {
        found.push(&CANDIDATE_FONTS[0]);
    }
    if let Ok(mut guard) = AVAILABLE_FONTS.write() {
        *guard = Some(found.clone());
    }
    found
}

pub fn entry(family: &str) -> Option<&'static FontEntry> {
    CANDIDATE_FONTS.iter().find(|e| e.family == family)
}

/// Everything worth offering: usable fonts first, then the ones that can be downloaded.
pub fn listed_fonts() -> Vec<&'static FontEntry> {
    let mut list = available_fonts();
    let missing = CANDIDATE_FONTS
        .iter()
        .filter(|e| font_store::is_downloadable(e.family) && !e.is_available());
    list.extend(missing);
    list
}

pub fn resolve_font_entry(family: &str) -> &'static FontEntry {
    let list = available_fonts();
    let needle = family.trim();
    list.iter()
        .find(|e| e.matches(needle))
        .copied()
        .unwrap_or(list[0])
}

pub fn step_font_family(current: &str, delta: i8) -> &'static str {
    let list = available_fonts();
    let idx = list
        .iter()
        .position(|e| e.matches(current.trim()))
        .unwrap_or(0) as i32;
    list[(idx + delta.signum() as i32).rem_euclid(list.len() as i32) as usize].family
}

#[cfg(target_os = "macos")]
fn is_font_installed(family: &str) -> bool {
    use std::ffi::c_void;
    use std::ptr;

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CTFontRef = *const c_void;
    type CFIndex = isize;
    type CGFloat = f64;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external: bool,
        ) -> CFStringRef;
        fn CFStringGetCString(
            s: CFStringRef,
            buf: *mut u8,
            buf_size: CFIndex,
            encoding: u32,
        ) -> bool;
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontCreateWithName(
            name: CFStringRef,
            size: CGFloat,
            matrix: *const c_void,
        ) -> CTFontRef;
        fn CTFontCopyFamilyName(font: CTFontRef) -> CFStringRef;
    }

    unsafe {
        let cf_req = CFStringCreateWithBytes(
            ptr::null(),
            family.as_ptr(),
            family.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            false,
        );
        if cf_req.is_null() {
            return false;
        }
        let font = CTFontCreateWithName(cf_req, 16.0, ptr::null());
        CFRelease(cf_req);
        if font.is_null() {
            return false;
        }
        let cf_fam = CTFontCopyFamilyName(font);
        CFRelease(font);
        if cf_fam.is_null() {
            return false;
        }
        let mut buf = [0u8; 128];
        let ok = CFStringGetCString(
            cf_fam,
            buf.as_mut_ptr(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        );
        CFRelease(cf_fam);
        if !ok {
            return false;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let resolved = std::str::from_utf8(&buf[..end]).unwrap_or("");
        resolved.eq_ignore_ascii_case(family)
    }
}

#[cfg(not(target_os = "macos"))]
fn is_font_installed(_family: &str) -> bool {
    false
}
