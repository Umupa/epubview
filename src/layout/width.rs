use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidthPolicy {
    pub ambiguous_default: u8,
    pub overrides: Vec<(char, u8)>,
    pub signature: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbiguousWidthOption {
    Auto,
    Narrow,
    Wide,
}

impl Default for WidthPolicy {
    fn default() -> Self {
        Self::new(1, Vec::new())
    }
}

impl WidthPolicy {
    pub fn new(ambiguous_default: u8, mut overrides: Vec<(char, u8)>) -> Self {
        let ambiguous_default = if ambiguous_default >= 2 { 2 } else { 1 };
        for (_, w) in &mut overrides {
            *w = (*w).clamp(1, 2);
        }
        overrides.sort_by_key(|&(c, _)| c);
        overrides.dedup_by_key(|(c, _)| *c);
        let signature = compute_signature(ambiguous_default, &overrides);
        Self {
            ambiguous_default,
            overrides,
            signature,
        }
    }

    pub fn narrow() -> Self {
        Self::new(1, Vec::new())
    }

    pub fn wide() -> Self {
        Self::new(2, Vec::new())
    }

    #[inline]
    pub fn override_for(&self, c: char) -> Option<u8> {
        self.overrides
            .binary_search_by_key(&c, |&(ch, _)| ch)
            .ok()
            .map(|idx| self.overrides[idx].1)
    }

    #[inline]
    pub fn char_width(&self, c: char) -> u8 {
        let u = c as u32;
        if (0x20..=0x7E).contains(&u) {
            return 1;
        }
        if is_zero_width_char(c) {
            return 0;
        }
        if self.overrides.is_empty()
            && ((0x4E00..=0x9FFF).contains(&u)
                || (0x3400..=0x4DBF).contains(&u)
                || (0xFF01..=0xFF60).contains(&u))
        {
            return 2;
        }
        if let Some(w) = self.override_for(c) {
            return w;
        }
        let w = if self.ambiguous_default == 2 {
            c.width_cjk().unwrap_or(0)
        } else {
            c.width().unwrap_or(0)
        };
        w.min(2) as u8
    }

    #[inline]
    pub fn grapheme_width(&self, g: &str) -> u8 {
        if g.is_empty() {
            return 0;
        }
        let bytes = g.as_bytes();
        if bytes.len() == 1 {
            let b = bytes[0];
            return if b < 0x20 || b == 0x7F { 0 } else { 1 };
        }

        let mut chars = g.chars();
        let first = match chars.next() {
            Some(c) => c,
            None => return 0,
        };
        if chars.next().is_none() {
            if is_zero_width_char(first) {
                return 0;
            }
            if let Some(w) = self.override_for(first) {
                return w;
            }
            let w = if self.ambiguous_default == 2 {
                first.width_cjk().unwrap_or(0)
            } else {
                first.width().unwrap_or(0)
            };
            return w.min(2) as u8;
        }

        if g.chars().all(is_zero_width_char) {
            return 0;
        }
        if let Some(w) = self.override_for(first) {
            return w;
        }
        let w = if self.ambiguous_default == 2 {
            g.width_cjk()
        } else {
            g.width()
        };
        w.min(2) as u8
    }

    pub fn str_width(&self, s: &str) -> usize {
        if s.is_ascii() {
            return s.bytes().filter(|&b| b >= 0x20 && b != 0x7F).count();
        }
        s.graphemes(true)
            .map(|g| self.grapheme_width(g) as usize)
            .sum()
    }
}

pub fn sanitize_nfc_cow(input: &str) -> std::borrow::Cow<'_, str> {
    if is_fast_clean_nfc(input) {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    for c in input.nfc() {
        match c {
            '\u{FEFF}' | '\u{00AD}' | '\r' => {}
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

#[inline]
fn is_fast_clean_nfc(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes
        .iter()
        .all(|&b| (0x20..0x7F).contains(&b) || b == b'\n' || b == b'\t')
    {
        return true;
    }
    for c in s.chars() {
        let u = c as u32;
        let ok = (0x20..0x7F).contains(&u)
            || u == 0x0A
            || u == 0x09
            || (0x2010..=0x2027).contains(&u)
            || (0x3000..=0x3029).contains(&u)
            || (0x3041..=0x3096).contains(&u)
            || (0x30A1..=0x30FA).contains(&u)
            || (0x4E00..=0x9FFF).contains(&u)
            || (0x3400..=0x4DBF).contains(&u)
            || (0xFF01..=0xFF5E).contains(&u);
        if !ok {
            return false;
        }
    }
    true
}

pub fn sanitize_nfc(input: &str) -> String {
    sanitize_nfc_cow(input).into_owned()
}

#[inline]
pub fn is_zero_width_char(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{00AD}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

#[inline]
pub fn is_cjk_char(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x3000..=0x303F
        | 0x3040..=0x30FF
        | 0x3100..=0x312F
        | 0x31F0..=0x31FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x2CEAF
        | 0x2CEB0..=0x323AF
    )
}

#[inline]
pub fn contains_cjk(s: &str) -> bool {
    !s.is_ascii() && s.chars().any(is_cjk_char)
}

fn compute_signature(ambiguous_default: u8, overrides: &[(char, u8)]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mix = |h: &mut u64, byte: u8| {
        *h ^= byte as u64;
        *h = h.wrapping_mul(0x100000001b3);
    };
    mix(&mut h, ambiguous_default);
    for &(c, w) in overrides {
        for b in (c as u32).to_le_bytes() {
            mix(&mut h, b);
        }
        mix(&mut h, w);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_policy_narrow_vs_wide_and_overrides() {
        let narrow = WidthPolicy::narrow();
        assert_eq!(narrow.grapheme_width("a"), 1);
        assert_eq!(narrow.grapheme_width("\u{4E2D}"), 2);
        assert_eq!(narrow.grapheme_width("\u{201C}"), 1);
        assert_eq!(narrow.grapheme_width("\u{2014}"), 1);
        assert_eq!(narrow.grapheme_width("\u{2026}"), 1);
        assert_eq!(narrow.grapheme_width("\u{200B}"), 0);
        assert_eq!(narrow.grapheme_width("\u{FEFF}"), 0);

        let wide = WidthPolicy::wide();
        assert_eq!(wide.grapheme_width("\u{201C}"), 2);
        assert_eq!(wide.grapheme_width("\u{2014}"), 2);
        assert_eq!(wide.grapheme_width("\u{2026}"), 2);

        let mixed = WidthPolicy::new(1, vec![('\u{2014}', 2), ('\u{2026}', 2), ('\u{201C}', 1)]);
        assert_eq!(mixed.grapheme_width("\u{201C}"), 1);
        assert_eq!(mixed.grapheme_width("\u{2014}"), 2);
        assert_eq!(mixed.grapheme_width("\u{2026}"), 2);
        assert_ne!(narrow.signature, mixed.signature);
    }

    #[test]
    fn sanitize_nfc_handles_nfd_and_separators() {
        let nfd = "e\u{0301}\u{FEFF}\u{2029}\u{4E2D}";
        let clean = sanitize_nfc(nfd);
        assert_eq!(clean, "\u{00E9}\n\u{4E2D}");
    }

    #[test]
    fn m8_ui_glyphs_have_verified_width_policy_widths() {
        let narrow = WidthPolicy::narrow();
        let wide = WidthPolicy::wide();

        for g in ["◉", "✎", "✕", "‹", "›", "⌄"] {
            assert_eq!(
                narrow.grapheme_width(g),
                1,
                "narrow width mismatch for `{g}`"
            );
            assert_eq!(wide.grapheme_width(g), 1, "wide width mismatch for `{g}`");
        }

        for g in ["●", "○", "▎", "━", "─"] {
            assert_eq!(
                narrow.grapheme_width(g),
                1,
                "narrow width mismatch for `{g}`"
            );
            assert_eq!(wide.grapheme_width(g), 2, "wide width mismatch for `{g}`");
        }

        assert_eq!(narrow.grapheme_width("\u{4E2D}"), 2);
        assert_eq!(wide.grapheme_width("\u{4E2D}"), 2);
    }
}
