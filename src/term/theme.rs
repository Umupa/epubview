use std::io::{self, Write};

use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::term::palette::{Color, Palette};
use crate::term::probe::{ProbeResult, Rgb};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// White or dark, whichever matches the terminal background.
    #[default]
    Auto,
    White,
    Sepia,
    Green,
    Dark,
    /// The terminal's own colors, untouched.
    Terminal,
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

impl Theme {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::White,
        Self::Sepia,
        Self::Green,
        Self::Dark,
        Self::Terminal,
    ];

    pub fn step(self, delta: i8) -> Self {
        let n = Self::ALL.len() as i32;
        let cur = Self::ALL.iter().position(|t| *t == self).unwrap_or(0) as i32;
        Self::ALL[(cur + delta as i32).rem_euclid(n) as usize]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("Auto", "自动"),
            Self::White => tr("White", "白色"),
            Self::Sepia => tr("Sepia", "羊皮纸"),
            Self::Green => tr("Green", "护眼绿"),
            Self::Dark => tr("Dark", "深色"),
            Self::Terminal => tr("Terminal", "终端配色"),
        }
    }

    /// Text and page colors, or `None` to keep the terminal's own.
    pub fn colors(self, terminal_bg: Option<Rgb>) -> Option<(Rgb, Rgb)> {
        match self {
            Self::Auto => match terminal_bg {
                Some(bg) if !is_dark(bg) => Self::White.colors(None),
                _ => Self::Dark.colors(None),
            },
            Self::White => Some((rgb(0x0d141e), rgb(0xffffff))),
            Self::Sepia => Some((rgb(0x3d3427), rgb(0xf5eedc))),
            Self::Green => Some((rgb(0x1f2d22), rgb(0xcee9cf))),
            Self::Dark => Some((rgb(0xd0d3d8), rgb(0x1c1c1d))),
            Self::Terminal => None,
        }
    }
}

pub fn is_dark(bg: Rgb) -> bool {
    (bg.r as u32 * 299 + bg.g as u32 * 587 + bg.b as u32 * 114) < 128_000
}

#[derive(Debug, Clone, Copy)]
pub struct ThemeColors {
    pub text: Palette,
    pub gfx: Palette,
    pub fg: Rgb,
    pub bg: Rgb,
}

/// Themes repaint the terminal's default colors, so they need one that reports and accepts them.
pub fn is_supported(probe: &ProbeResult) -> bool {
    probe.fg.is_some() && probe.bg.is_some()
}

pub fn resolve(theme: Theme, probe: &ProbeResult) -> ThemeColors {
    let picked = is_supported(probe)
        .then(|| theme.colors(probe.bg))
        .flatten();
    let Some((fg, bg)) = picked else {
        let (fg, bg) = Palette::gfx_fg_bg(probe);
        return ThemeColors {
            text: Palette::from_probe(probe),
            gfx: Palette::for_graphics(probe),
            fg,
            bg,
        };
    };

    let accents = [rgb(0xf5b43c), rgb(0x35b979), rgb(0x2493ee), rgb(0xa972f0)];
    let mut palette = Palette::from_fg_bg(fg, bg);
    palette.highlights = Palette::derive_highlights(Some(bg), accents.map(Some));
    let blue = accents[2];
    palette.selection_bg = blend(blue, bg, 0.25);
    palette.selection_copy_flash_bg = blend(blue, bg, 0.45);
    ThemeColors {
        text: palette,
        gfx: palette,
        fg,
        bg,
    }
}

fn blend(a: Rgb, b: Rgb, w: f32) -> Color {
    let m = |x: u8, y: u8| (x as f32 * w + y as f32 * (1.0 - w)).round() as u8;
    Color::Rgb(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// Sets (or with `None` restores) the terminal's default foreground and background.
pub fn write_terminal_colors<W: Write>(out: &mut W, colors: Option<(Rgb, Rgb)>) -> io::Result<()> {
    match colors {
        Some((fg, bg)) => write!(
            out,
            "\x1b]10;#{:02x}{:02x}{:02x}\x1b\\\x1b]11;#{:02x}{:02x}{:02x}\x1b\\",
            fg.r, fg.g, fg.b, bg.r, bg.g, bg.b
        )?,
        None => out.write_all(b"\x1b]110\x1b\\\x1b]111\x1b\\")?,
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_terminal_brightness_and_terminal_theme_keeps_probe_colors() {
        let mut probe = ProbeResult::unavailable(80, 24);
        probe.fg = Some(rgb(0x222222));
        probe.bg = Some(rgb(0xfafafa));
        assert_eq!(resolve(Theme::Auto, &probe).bg, rgb(0xffffff));
        probe.bg = Some(rgb(0x101010));
        assert_eq!(resolve(Theme::Auto, &probe).bg, rgb(0x1c1c1d));
        assert_eq!(resolve(Theme::Terminal, &probe).bg, rgb(0x101010));

        probe.bg = None;
        assert!(!is_supported(&probe));
        assert!(!resolve(Theme::Sepia, &probe).text.has_osc_colors);
    }

    #[test]
    fn stepping_cycles_both_ways() {
        assert_eq!(Theme::Auto.step(-1), Theme::Terminal);
        assert_eq!(Theme::Terminal.step(1), Theme::Auto);
    }
}
