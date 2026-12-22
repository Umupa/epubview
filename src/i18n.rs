use std::cell::Cell;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    Auto,
    Chinese,
    English,
}

impl Language {
    const ALL: [Self; 3] = [Self::Auto, Self::Chinese, Self::English];

    pub fn step(self, delta: i8) -> Self {
        let cur = Self::ALL.iter().position(|l| *l == self).unwrap_or(0) as i32;
        Self::ALL[(cur + delta as i32).rem_euclid(3) as usize]
    }

    /// Languages name themselves, so the way back is readable from either one.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("Auto", "自动"),
            Self::Chinese => "中文",
            Self::English => "English",
        }
    }
}

thread_local! {
    static CHINESE: Cell<bool> = const { Cell::new(false) };
}

/// Sets the language of the calling (UI) thread.
pub fn set_language(lang: Language) {
    CHINESE.set(match lang {
        Language::Auto => system_prefers_chinese(),
        Language::Chinese => true,
        Language::English => false,
    });
}

pub fn is_chinese() -> bool {
    CHINESE.get()
}

/// Both wordings live at the place they are used.
pub fn tr<'a>(en: &'a str, zh: &'a str) -> &'a str {
    if is_chinese() { zh } else { en }
}

fn system_prefers_chinese() -> bool {
    let env = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    env.is_some_and(|v| v.starts_with("zh")) || macos_prefers_chinese()
}

#[cfg(target_os = "macos")]
fn macos_prefers_chinese() -> bool {
    use std::ffi::c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(a: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(a: *const c_void, i: isize) -> *const c_void;
        fn CFStringGetCString(s: *const c_void, buf: *mut u8, len: isize, enc: u32) -> bool;
        fn CFRelease(cf: *const c_void);
    }

    unsafe {
        let langs = CFLocaleCopyPreferredLanguages();
        if langs.is_null() {
            return false;
        }
        let mut buf = [0u8; 32];
        let ok = CFArrayGetCount(langs) > 0
            && CFStringGetCString(
                CFArrayGetValueAtIndex(langs, 0),
                buf.as_mut_ptr(),
                buf.len() as isize,
                0x0800_0100,
            );
        CFRelease(langs);
        ok && buf.starts_with(b"zh")
    }
}

#[cfg(not(target_os = "macos"))]
fn macos_prefers_chinese() -> bool {
    false
}

/// Maps punctuation typed through a Chinese input method back to the key that produced it.
pub fn ascii_punctuation(c: char) -> char {
    match c {
        '，' => ',',
        '。' => '.',
        '、' => '/',
        '《' => '<',
        '》' => '>',
        '【' => '[',
        '】' => ']',
        '「' => '{',
        '」' => '}',
        '—' => '_',
        '·' => '`',
        '\u{3000}' => ' ',
        '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_switches_and_punctuation_maps_to_ascii_keys() {
        set_language(Language::Chinese);
        assert_eq!(tr("Copy", "复制"), "复制");
        set_language(Language::English);
        assert_eq!(tr("Copy", "复制"), "Copy");
        let typed: String = "？，：、《》｛｝＋－"
            .chars()
            .map(ascii_punctuation)
            .collect();
        assert_eq!(typed, "?,:/<>{}+-");
        assert_eq!(ascii_punctuation('中'), '中');
    }
}
