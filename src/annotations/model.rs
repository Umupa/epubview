use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};

pub const ANNOTATIONS_SCHEMA_VERSION: u32 = 1;

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct TextPos {
    pub block: u32,
    pub byte: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HighlightColor {
    #[default]
    Yellow,
    Green,
    Blue,
    Magenta,
}

impl HighlightColor {
    pub const ALL: [Self; 4] = [Self::Yellow, Self::Green, Self::Blue, Self::Magenta];

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::Yellow => 0,
            Self::Green => 1,
            Self::Blue => 2,
            Self::Magenta => 3,
        }
    }

    #[inline]
    pub const fn next(self) -> Self {
        match self {
            Self::Yellow => Self::Green,
            Self::Green => Self::Blue,
            Self::Blue => Self::Magenta,
            Self::Magenta => Self::Yellow,
        }
    }

    #[inline]
    pub const fn from_digit(c: char) -> Option<Self> {
        match c {
            '1' => Some(Self::Yellow),
            '2' => Some(Self::Green),
            '3' => Some(Self::Blue),
            '4' => Some(Self::Magenta),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HighlightStyle {
    #[default]
    Marker,
    Wave,
    Line,
}

impl HighlightStyle {
    pub const ALL: [Self; 3] = [Self::Marker, Self::Wave, Self::Line];

    #[inline]
    pub const fn next(self) -> Self {
        match self {
            Self::Marker => Self::Wave,
            Self::Wave => Self::Line,
            Self::Line => Self::Marker,
        }
    }
}

impl<'de> Deserialize<'de> for HighlightStyle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(match s.to_ascii_lowercase().as_str() {
            "wave" => Self::Wave,
            "line" => Self::Line,
            _ => Self::Marker,
        })
    }
}

impl<'de> Deserialize<'de> for HighlightColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(match s.to_ascii_lowercase().as_str() {
            "green" => Self::Green,
            "blue" => Self::Blue,
            "magenta" => Self::Magenta,
            _ => Self::Yellow,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub chapter: usize,
    pub start: TextPos,
    pub end: TextPos,
    pub text: String,
    #[serde(default)]
    pub color: HighlightColor,
    #[serde(default)]
    pub style: HighlightStyle,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

impl Annotation {
    pub fn cmp_book_order(&self, other: &Self) -> std::cmp::Ordering {
        (
            self.chapter,
            self.start,
            self.end,
            self.created.as_str(),
            self.id.as_str(),
        )
            .cmp(&(
                other.chapter,
                other.start,
                other.end,
                other.created.as_str(),
                other.id.as_str(),
            ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationsFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub book_title: String,
    #[serde(default)]
    pub book_author: String,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

impl Default for AnnotationsFile {
    fn default() -> Self {
        Self {
            version: ANNOTATIONS_SCHEMA_VERSION,
            book_title: String::new(),
            book_author: String::new(),
            annotations: Vec::new(),
        }
    }
}

fn default_version() -> u32 {
    ANNOTATIONS_SCHEMA_VERSION
}

pub fn generate_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{ms}-{seq}")
}

pub fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_rfc3339(secs)
}

pub fn format_unix_secs_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

pub fn format_display_time(rfc3339: &str) -> String {
    if rfc3339.len() >= 16 && rfc3339.as_bytes()[10] == b'T' {
        let date = &rfc3339[..10];
        let hm = &rfc3339[11..16];
        if rfc3339.ends_with('Z') {
            return format!("{date} {hm} UTC");
        }
        return format!("{date} {hm}");
    }
    rfc3339.to_owned()
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_timestamp_formats_known_dates_accurately() {
        assert_eq!(format_unix_secs_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_rfc3339(1_709_210_096),
            "2024-02-29T12:34:56Z"
        );
        assert_eq!(
            format_display_time("2026-12-21T06:40:00Z"),
            "2026-12-21 06:40 UTC"
        );
    }

    #[test]
    fn json_roundtrip_and_forward_compat_unknown_color_and_missing_fields() {
        let legacy_or_future = r#"{
            "annotations": [
                {
                    "id": "a1",
                    "chapter": 1,
                    "start": {"block": 2, "byte": 6},
                    "end": {"block": 2, "byte": 18},
                    "text": "Sample excerpt",
                    "color": "ultraviolet",
                    "extra_future_field": true
                }
            ]
        }"#;
        let parsed: AnnotationsFile = serde_json::from_str(legacy_or_future).unwrap();
        assert_eq!(parsed.version, ANNOTATIONS_SCHEMA_VERSION);
        assert_eq!(parsed.annotations.len(), 1);
        assert_eq!(parsed.annotations[0].color, HighlightColor::Yellow);
        assert_eq!(parsed.annotations[0].note, "");
        assert!(!parsed.annotations[0].stale);

        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized.contains("\"stale\""));
        let reparsed: AnnotationsFile = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reparsed, parsed);
    }
}
