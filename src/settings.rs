use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::annotations::{HighlightColor, HighlightStyle};
use crate::i18n::{Language, tr};
use crate::selection::auto_copy_on_select;
use crate::state::StateStore;
use crate::term::theme::Theme;
use crate::viewport::ReadingMode;

/// Version 2 moved the reading defaults to a WeRead-like page.
pub const SETTINGS_VERSION: u32 = 2;
pub const DEFAULT_CONTENT_WIDTH: u16 = 76;
pub const MIN_CONTENT_WIDTH: u16 = 40;
pub const MAX_CONTENT_WIDTH: u16 = 120;
pub const CONTENT_WIDTH_STEP: u16 = 4;

pub const DEFAULT_GFX_FONT: &str = "PingFang SC";
pub const DEFAULT_GFX_FONT_SIZE: u16 = 20;
pub const MIN_GFX_FONT_SIZE: u16 = 12;
pub const MAX_GFX_FONT_SIZE: u16 = 42;
pub const DEFAULT_GFX_LINE_HEIGHT_TENTHS: u8 = 18;
pub const MIN_GFX_LINE_HEIGHT_TENTHS: u8 = 13;
pub const MAX_GFX_LINE_HEIGHT_TENTHS: u8 = 24;
pub const MAX_PARAGRAPH_SPACING: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderMode {
    #[default]
    Auto,
    Graphics,
    Text,
}

impl RenderMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Graphics,
            Self::Graphics => Self::Text,
            Self::Text => Self::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Text,
            Self::Graphics => Self::Auto,
            Self::Text => Self::Graphics,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("Auto", "自动"),
            Self::Graphics => tr("Graphics", "图形"),
            Self::Text => tr("Text", "文字"),
        }
    }

    pub fn resolves_to_graphics(self, kitty_gfx_supported: bool) -> bool {
        #[cfg(target_os = "macos")]
        {
            match self {
                Self::Auto | Self::Graphics => kitty_gfx_supported,
                Self::Text => false,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = kitty_gfx_supported;
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineSpacing {
    Compact,
    #[default]
    Relaxed,
}

impl LineSpacing {
    pub fn toggled(self) -> Self {
        match self {
            Self::Compact => Self::Relaxed,
            Self::Relaxed => Self::Compact,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "1",
            Self::Relaxed => "2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CjkLetterSpacing {
    #[default]
    Normal,
    Wide,
}

impl CjkLetterSpacing {
    pub fn toggled(self) -> Self {
        match self {
            Self::Normal => Self::Wide,
            Self::Wide => Self::Normal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => tr("Normal", "标准"),
            Self::Wide => tr("Wide", "宽松"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnMode {
    #[default]
    Auto,
    Single,
    Double,
}

impl ColumnMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Single,
            Self::Single => Self::Double,
            Self::Double => Self::Auto,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Double,
            Self::Single => Self::Auto,
            Self::Double => Self::Single,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("Auto", "自动"),
            Self::Single => tr("Single", "单栏"),
            Self::Double => tr("Double", "双栏"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressStyle {
    #[default]
    Percent,
    Pages,
    Off,
}

impl ProgressStyle {
    const ALL: [Self; 3] = [Self::Percent, Self::Pages, Self::Off];

    pub fn step(self, delta: i8) -> Self {
        let cur = Self::ALL.iter().position(|p| *p == self).unwrap_or(0) as i32;
        Self::ALL[(cur + delta as i32).rem_euclid(3) as usize]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Percent => tr("Percent", "百分比"),
            Self::Pages => tr("Pages", "页码"),
            Self::Off => tr("Off", "关闭"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutConfig {
    pub line_spacing: LineSpacing,
    pub paragraph_spacing: u8,
    pub first_line_indent: bool,
    pub justify: bool,
    pub cjk_letter_spacing: CjkLetterSpacing,
    pub css_indent_only: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            line_spacing: LineSpacing::Relaxed,
            paragraph_spacing: 0,
            first_line_indent: true,
            justify: true,
            cjk_letter_spacing: CjkLetterSpacing::Normal,
            css_indent_only: false,
        }
    }
}

impl LayoutConfig {
    pub fn minimal() -> Self {
        Self {
            line_spacing: LineSpacing::Compact,
            paragraph_spacing: 1,
            first_line_indent: true,
            justify: false,
            cjk_letter_spacing: CjkLetterSpacing::Normal,
            css_indent_only: true,
        }
    }

    pub fn signature(self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let bytes = [
            match self.line_spacing {
                LineSpacing::Compact => 0,
                LineSpacing::Relaxed => 1,
            },
            self.paragraph_spacing,
            u8::from(self.first_line_indent),
            u8::from(self.justify),
            match self.cjk_letter_spacing {
                CjkLetterSpacing::Normal => 0,
                CjkLetterSpacing::Wide => 1,
            },
            u8::from(self.css_indent_only),
        ];
        for b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub language: Language,
    pub theme: Theme,
    pub render_mode: RenderMode,
    pub reading_mode: ReadingMode,
    pub content_width: u16,
    pub line_spacing: LineSpacing,
    pub paragraph_spacing: u8,
    pub first_line_indent: bool,
    pub justify: bool,
    pub cjk_letter_spacing: CjkLetterSpacing,
    pub columns: ColumnMode,
    pub show_chapter_title: bool,
    pub progress: ProgressStyle,
    pub highlight_color: HighlightColor,
    pub highlight_style: HighlightStyle,
    pub auto_copy_on_select: bool,
    pub gfx_font: String,
    pub gfx_font_size: u16,
    pub gfx_line_height_tenths: u8,
    pub gfx_transparent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            language: Language::Auto,
            theme: Theme::Auto,
            render_mode: RenderMode::Auto,
            reading_mode: ReadingMode::Paged,
            content_width: DEFAULT_CONTENT_WIDTH,
            line_spacing: LineSpacing::Relaxed,
            paragraph_spacing: 1,
            first_line_indent: true,
            justify: true,
            cjk_letter_spacing: CjkLetterSpacing::Normal,
            columns: ColumnMode::Auto,
            show_chapter_title: true,
            progress: ProgressStyle::Percent,
            highlight_color: HighlightColor::Yellow,
            highlight_style: HighlightStyle::Marker,
            auto_copy_on_select: auto_copy_on_select(),
            gfx_font: DEFAULT_GFX_FONT.to_string(),
            gfx_font_size: DEFAULT_GFX_FONT_SIZE,
            gfx_line_height_tenths: DEFAULT_GFX_LINE_HEIGHT_TENTHS,
            gfx_transparent: false,
        }
    }
}

impl Settings {
    pub fn sanitize(&mut self) {
        self.version = SETTINGS_VERSION;
        let clamped = self
            .content_width
            .clamp(MIN_CONTENT_WIDTH, MAX_CONTENT_WIDTH);
        let offset = clamped - MIN_CONTENT_WIDTH;
        let rounded = ((offset + CONTENT_WIDTH_STEP / 2) / CONTENT_WIDTH_STEP) * CONTENT_WIDTH_STEP;
        self.content_width = (MIN_CONTENT_WIDTH + rounded).min(MAX_CONTENT_WIDTH);
        self.paragraph_spacing = self.paragraph_spacing.min(MAX_PARAGRAPH_SPACING);
        if self.gfx_font.trim().is_empty() {
            self.gfx_font = DEFAULT_GFX_FONT.to_string();
        }
        self.gfx_font_size = self
            .gfx_font_size
            .clamp(MIN_GFX_FONT_SIZE, MAX_GFX_FONT_SIZE);
        self.gfx_line_height_tenths = self
            .gfx_line_height_tenths
            .clamp(MIN_GFX_LINE_HEIGHT_TENTHS, MAX_GFX_LINE_HEIGHT_TENTHS);
    }

    #[inline]
    pub fn gfx_line_height(&self) -> f64 {
        self.gfx_line_height_tenths as f64 / 10.0
    }

    pub fn step_gfx_font_size(&mut self, delta: i16) {
        let next = self.gfx_font_size as i32 + delta as i32;
        self.gfx_font_size = next.clamp(MIN_GFX_FONT_SIZE as i32, MAX_GFX_FONT_SIZE as i32) as u16;
    }

    pub fn step_gfx_line_height(&mut self, delta: i8) {
        let next = self.gfx_line_height_tenths as i16 + delta as i16;
        self.gfx_line_height_tenths = next.clamp(
            MIN_GFX_LINE_HEIGHT_TENTHS as i16,
            MAX_GFX_LINE_HEIGHT_TENTHS as i16,
        ) as u8;
    }

    /// Replaces page typography with the current defaults, leaving everything else alone.
    pub fn adopt_default_typography(&mut self) {
        let d = Self::default();
        self.gfx_font = d.gfx_font;
        self.gfx_font_size = d.gfx_font_size;
        self.gfx_line_height_tenths = d.gfx_line_height_tenths;
        self.content_width = d.content_width;
        self.line_spacing = d.line_spacing;
        self.paragraph_spacing = d.paragraph_spacing;
        self.first_line_indent = d.first_line_indent;
        self.justify = d.justify;
    }

    pub fn layout_config(&self) -> LayoutConfig {
        LayoutConfig {
            line_spacing: self.line_spacing,
            paragraph_spacing: self.paragraph_spacing,
            first_line_indent: self.first_line_indent,
            justify: self.justify,
            cjk_letter_spacing: self.cjk_letter_spacing,
            css_indent_only: false,
        }
    }

    pub fn step_content_width(&mut self, delta_steps: i16) {
        let cur = self.content_width as i32;
        let next = cur + (delta_steps as i32) * (CONTENT_WIDTH_STEP as i32);
        self.content_width = next.clamp(MIN_CONTENT_WIDTH as i32, MAX_CONTENT_WIDTH as i32) as u16;
    }

    pub fn step_paragraph_spacing(&mut self, delta: i8) {
        let next =
            (self.paragraph_spacing as i16 + delta as i16).clamp(0, MAX_PARAGRAPH_SPACING as i16);
        self.paragraph_spacing = next as u8;
    }
}

pub struct SettingsStore {
    dir: PathBuf,
    pub settings: Settings,
}

impl SettingsStore {
    pub fn load_default() -> Self {
        match StateStore::resolve_default_dir() {
            Some(dir) => Self::load_from_dir(dir),
            None => Self {
                dir: PathBuf::new(),
                settings: Settings::default(),
            },
        }
    }

    pub fn load_from_dir(dir: PathBuf) -> Self {
        let path = dir.join("settings.json");
        let mut settings = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default();
        let migrated = settings.version < 2;
        if migrated {
            settings.adopt_default_typography();
        }
        settings.sanitize();
        let store = Self { dir, settings };
        // Keep the old file: the migration overrides typography the reader chose earlier.
        if migrated && fs::copy(&path, store.dir.join("settings.v1.json")).is_ok() {
            let _ = store.save();
        }
        store
    }

    pub fn save(&self) -> io::Result<()> {
        if self.dir.as_os_str().is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_vec_pretty(&self.settings)
            .map_err(|e| io::Error::other(format!("serialize settings failed: {e}")))?;

        let tmp_path = self
            .dir
            .join(format!("settings.json.tmp.{}", std::process::id()));
        let final_path = self.dir.join("settings.json");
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
    fn settings_roundtrip_and_forward_backward_compatibility() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("state");

        let mut store = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(store.settings.content_width, DEFAULT_CONTENT_WIDTH);
        assert_eq!(store.settings.line_spacing, LineSpacing::Relaxed);
        assert_eq!(store.settings.paragraph_spacing, 1);
        assert!(store.settings.first_line_indent);
        assert!(store.settings.justify);
        assert!(store.settings.show_chapter_title);
        assert!(store.settings.auto_copy_on_select);

        store.settings.content_width = 76;
        store.settings.line_spacing = LineSpacing::Compact;
        store.settings.paragraph_spacing = 1;
        store.settings.cjk_letter_spacing = CjkLetterSpacing::Wide;
        store.settings.columns = ColumnMode::Double;
        store.settings.auto_copy_on_select = false;
        store.save().unwrap();

        let reloaded = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(reloaded.settings, store.settings);

        fs::write(
            dir.join("settings.json"),
            r#"{"version": 2, "content_width": 80}"#,
        )
        .unwrap();
        let from_old = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(from_old.settings.content_width, 80);
        assert_eq!(from_old.settings.line_spacing, LineSpacing::Relaxed);
        assert_eq!(from_old.settings.paragraph_spacing, 1);
        assert!(from_old.settings.first_line_indent);
        assert!(from_old.settings.justify);
        assert!(from_old.settings.show_chapter_title);
        assert!(from_old.settings.auto_copy_on_select);

        fs::write(
            dir.join("settings.json"),
            r#"{"version": 99, "content_width": 199, "paragraph_spacing": 9, "future_flag": true}"#,
        )
        .unwrap();
        let from_future = SettingsStore::load_from_dir(dir);
        assert_eq!(from_future.settings.version, SETTINGS_VERSION);
        assert_eq!(from_future.settings.content_width, MAX_CONTENT_WIDTH);
        assert_eq!(
            from_future.settings.paragraph_spacing,
            MAX_PARAGRAPH_SPACING
        );
    }

    #[test]
    fn legacy_settings_json_without_new_or_auto_copy_fields_loads_with_defaults() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("legacy_state");
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join("settings.json"),
            r#"{
                "version": 1,
                "reading_mode": "Scroll",
                "content_width": 72,
                "line_spacing": "compact",
                "paragraph_spacing": 2,
                "first_line_indent": false,
                "justify": false,
                "cjk_letter_spacing": "wide",
                "columns": "single",
                "show_chapter_title": false
            }"#,
        )
        .unwrap();
        let loaded = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(loaded.settings.version, SETTINGS_VERSION);
        assert_eq!(loaded.settings.reading_mode, ReadingMode::Scroll);
        assert_eq!(loaded.settings.content_width, DEFAULT_CONTENT_WIDTH);
        assert!(dir.join("settings.v1.json").exists());
        assert_eq!(loaded.settings.line_spacing, LineSpacing::Relaxed);
        assert_eq!(loaded.settings.paragraph_spacing, 1);
        assert!(loaded.settings.first_line_indent);
        assert!(loaded.settings.justify);
        assert_eq!(loaded.settings.cjk_letter_spacing, CjkLetterSpacing::Wide);
        assert_eq!(loaded.settings.columns, ColumnMode::Single);
        assert!(!loaded.settings.show_chapter_title);
        assert!(loaded.settings.auto_copy_on_select);

        fs::write(
            dir.join("settings.json"),
            r#"{"version": 0, "content_width": 60}"#,
        )
        .unwrap();
        let from_v0 = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(from_v0.settings.version, SETTINGS_VERSION);
        assert_eq!(from_v0.settings.content_width, DEFAULT_CONTENT_WIDTH);
        assert_eq!(from_v0.settings.reading_mode, ReadingMode::Paged);
        assert_eq!(from_v0.settings.line_spacing, LineSpacing::Relaxed);
        assert_eq!(from_v0.settings.paragraph_spacing, 1);
        assert!(from_v0.settings.first_line_indent);
        assert!(from_v0.settings.justify);
        assert!(from_v0.settings.show_chapter_title);
        assert!(from_v0.settings.auto_copy_on_select);

        fs::write(dir.join("settings.json"), "{}").unwrap();
        let from_empty = SettingsStore::load_from_dir(dir);
        assert_eq!(from_empty.settings, Settings::default());
    }

    #[test]
    fn render_mode_resolution_and_m9_graphics_settings_compat() {
        assert!(RenderMode::Auto.resolves_to_graphics(true));
        assert!(!RenderMode::Auto.resolves_to_graphics(false));
        assert!(RenderMode::Graphics.resolves_to_graphics(true));
        assert!(!RenderMode::Graphics.resolves_to_graphics(false));
        assert!(!RenderMode::Text.resolves_to_graphics(true));
        assert!(!RenderMode::Text.resolves_to_graphics(false));

        assert_eq!(RenderMode::Auto.next(), RenderMode::Graphics);
        assert_eq!(RenderMode::Graphics.next(), RenderMode::Text);
        assert_eq!(RenderMode::Text.next(), RenderMode::Auto);
        assert_eq!(RenderMode::Auto.prev(), RenderMode::Text);

        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("m8_compat");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("settings.json"),
            r#"{"version": 1, "content_width": 68, "auto_copy_on_select": true}"#,
        )
        .unwrap();
        let loaded = SettingsStore::load_from_dir(dir.clone());
        assert_eq!(loaded.settings.render_mode, RenderMode::Auto);
        assert_eq!(loaded.settings.gfx_font, DEFAULT_GFX_FONT);
        assert_eq!(loaded.settings.gfx_font_size, DEFAULT_GFX_FONT_SIZE);
        assert_eq!(
            loaded.settings.gfx_line_height_tenths,
            DEFAULT_GFX_LINE_HEIGHT_TENTHS
        );
        assert!(!loaded.settings.gfx_transparent);

        fs::write(
            dir.join("settings.json"),
            r#"{"render_mode":"text","gfx_font":"  ","gfx_font_size":99,"gfx_line_height_tenths":5}"#,
        )
        .unwrap();
        let clamped = SettingsStore::load_from_dir(dir);
        assert_eq!(clamped.settings.render_mode, RenderMode::Text);
        assert_eq!(clamped.settings.gfx_font, DEFAULT_GFX_FONT);
        assert_eq!(clamped.settings.gfx_font_size, MAX_GFX_FONT_SIZE);
        assert_eq!(
            clamped.settings.gfx_line_height_tenths,
            MIN_GFX_LINE_HEIGHT_TENTHS
        );
    }
}
