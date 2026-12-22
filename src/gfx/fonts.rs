use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct FontEntry {
    pub family: &'static str,
    pub label: &'static str,
    pub regular_ps: &'static str,
    pub bold_ps: &'static str,
    pub latin_italic_ps: &'static str,
}

const CANDIDATE_FONTS: &[FontEntry] = &[
    FontEntry {
        family: "Songti SC",
        label: "Songti",
        regular_ps: "STSongti-SC-Regular",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "PingFang SC",
        label: "PingFang",
        regular_ps: "PingFangSC-Regular",
        bold_ps: "PingFangSC-Semibold",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "Kaiti SC",
        label: "Kaiti",
        regular_ps: "STKaitiSC-Regular",
        bold_ps: "STKaitiSC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Hiragino Sans GB",
        label: "Hiragino",
        regular_ps: "HiraginoSansGB-W3",
        bold_ps: "HiraginoSansGB-W6",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "STSong",
        label: "STSong",
        regular_ps: "STSong",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Heiti SC",
        label: "Heiti",
        regular_ps: "STHeitiSC-Light",
        bold_ps: "STHeitiSC-Medium",
        latin_italic_ps: "HelveticaNeue-Italic",
    },
    FontEntry {
        family: "STFangsong",
        label: "FangSong",
        regular_ps: "STFangsong",
        bold_ps: "STSongti-SC-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
    FontEntry {
        family: "Georgia",
        label: "Georgia",
        regular_ps: "Georgia",
        bold_ps: "Georgia-Bold",
        latin_italic_ps: "Georgia-Italic",
    },
];

static AVAILABLE_FONTS: OnceLock<Vec<&'static FontEntry>> = OnceLock::new();

pub fn available_fonts() -> &'static [&'static FontEntry] {
    AVAILABLE_FONTS
        .get_or_init(|| {
            let mut found = Vec::new();
            for entry in CANDIDATE_FONTS {
                if is_font_installed(entry.family) {
                    found.push(entry);
                }
            }
            if found.is_empty() {
                found.push(&CANDIDATE_FONTS[0]);
            }
            found
        })
        .as_slice()
}

pub fn resolve_font_entry(family: &str) -> &'static FontEntry {
    let list = available_fonts();
    let needle = family.trim();
    if let Some(hit) = list.iter().find(|e| {
        e.family.eq_ignore_ascii_case(needle)
            || e.label == needle
            || e.regular_ps.eq_ignore_ascii_case(needle)
    }) {
        return hit;
    }
    list[0]
}

pub fn step_font_family(current: &str, delta: i8) -> &'static str {
    let list = available_fonts();
    if list.is_empty() {
        return "Songti SC";
    }
    let idx = list
        .iter()
        .position(|e| {
            e.family.eq_ignore_ascii_case(current.trim())
                || e.label == current.trim()
                || e.regular_ps.eq_ignore_ascii_case(current.trim())
        })
        .unwrap_or(0);
    let next = if delta >= 0 {
        (idx + 1) % list.len()
    } else if idx == 0 {
        list.len() - 1
    } else {
        idx - 1
    };
    list[next].family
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
        let first_word = family.split_whitespace().next().unwrap_or(family);
        resolved
            .to_ascii_lowercase()
            .contains(&first_word.to_ascii_lowercase())
    }
}

#[cfg(not(target_os = "macos"))]
fn is_font_installed(_family: &str) -> bool {
    false
}
