use crate::annotations::ResolvedHighlight;
use crate::term::grid::{CellAttrs, CellStyle};
use crate::term::probe::{ProbeResult, Rgb};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Rgb(u8, u8, u8),
    Ansi(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightPalette {
    pub bg: Color,
    pub flash_bg: Color,
    pub flash_reverse: bool,
    pub dot_fg: Color,
}

const HIGHLIGHT_ANSI_INDICES: [u8; 4] = [3, 2, 4, 5];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub has_osc_colors: bool,
    pub muted_fg: Color,
    pub muted_dim: bool,
    pub faint_fg: Color,
    pub faint_dim: bool,
    pub selection_bg: Color,
    pub selection_copy_flash_bg: Color,
    pub selection_reverse: bool,
    pub toc_cursor_bg: Color,
    pub toc_cursor_reverse: bool,
    pub cjk_em_fg: Color,
    pub cjk_em_underline: bool,
    pub highlights: [HighlightPalette; 4],
    pub surface_bg: Color,
    pub surface_elevated_bg: Color,
    pub popover_bg: Color,
    pub surface_reverse: bool,
}

impl Palette {
    pub fn from_probe(probe: &ProbeResult) -> Self {
        let mut palette = match (probe.fg, probe.bg) {
            (Some(fg), Some(bg)) => Self::from_fg_bg(fg, bg),
            _ => Self::fallback(),
        };
        palette.highlights = Self::derive_highlights(probe.bg, probe.osc4_highlights);
        palette
    }

    pub fn gfx_fg_bg(probe: &ProbeResult) -> (Rgb, Rgb) {
        let fg = probe.fg.unwrap_or(Rgb {
            r: 0xd2,
            g: 0xd4,
            b: 0xd9,
        });
        let bg = probe.bg.unwrap_or(Rgb {
            r: 0x17,
            g: 0x19,
            b: 0x1d,
        });
        (fg, bg)
    }

    pub fn for_graphics(probe: &ProbeResult) -> Self {
        if probe.fg.is_some() && probe.bg.is_some() {
            return Self::from_probe(probe);
        }
        let (fg, bg) = Self::gfx_fg_bg(probe);
        let mut palette = Self::from_fg_bg(fg, bg);
        let default_accents = [
            Rgb {
                r: 0xe5,
                g: 0xc0,
                b: 0x7b,
            },
            Rgb {
                r: 0x98,
                g: 0xc3,
                b: 0x79,
            },
            Rgb {
                r: 0x61,
                g: 0xaf,
                b: 0xef,
            },
            Rgb {
                r: 0xc6,
                g: 0x78,
                b: 0xdd,
            },
        ];
        let mut merged = [None; 4];
        for i in 0..4 {
            merged[i] = Some(probe.osc4_highlights[i].unwrap_or(default_accents[i]));
        }
        palette.highlights = Self::derive_highlights(Some(bg), merged);
        palette
    }

    /// Paint for an annotation or, in neutral tones, for a search match.
    pub fn paint_for(&self, hl: &ResolvedHighlight) -> HighlightPalette {
        match hl.search_state() {
            None => self.highlights[hl.color.index()],
            Some(current) => HighlightPalette {
                bg: if current {
                    self.selection_copy_flash_bg
                } else {
                    self.selection_bg
                },
                flash_bg: self.selection_copy_flash_bg,
                flash_reverse: self.selection_reverse,
                dot_fg: Color::Default,
            },
        }
    }

    pub fn derive_highlights(bg: Option<Rgb>, osc4: [Option<Rgb>; 4]) -> [HighlightPalette; 4] {
        let mut out = Self::fallback_highlights();
        for i in 0..4 {
            let ansi_idx = HIGHLIGHT_ANSI_INDICES[i];
            if let (Some(term_bg), Some(accent)) = (bg, osc4[i]) {
                out[i] = HighlightPalette {
                    bg: mix(accent, term_bg, 0.26),
                    flash_bg: mix(accent, term_bg, 0.52),
                    flash_reverse: false,
                    dot_fg: Color::Rgb(accent.r, accent.g, accent.b),
                };
            } else {
                out[i] = HighlightPalette {
                    bg: Color::Ansi(ansi_idx),
                    flash_bg: Color::Ansi(ansi_idx),
                    flash_reverse: true,
                    dot_fg: Color::Ansi(ansi_idx),
                };
            }
        }
        out
    }

    fn fallback_highlights() -> [HighlightPalette; 4] {
        HIGHLIGHT_ANSI_INDICES.map(|ansi_idx| HighlightPalette {
            bg: Color::Ansi(ansi_idx),
            flash_bg: Color::Ansi(ansi_idx),
            flash_reverse: true,
            dot_fg: Color::Ansi(ansi_idx),
        })
    }

    pub fn from_fg_bg(fg: Rgb, bg: Rgb) -> Self {
        let elevated = mix(fg, bg, 0.08);
        Self {
            has_osc_colors: true,
            muted_fg: mix(fg, bg, 0.50),
            muted_dim: false,
            faint_fg: mix(fg, bg, 0.28),
            faint_dim: false,
            selection_bg: mix(fg, bg, 0.18),
            selection_copy_flash_bg: mix(fg, bg, 0.34),
            selection_reverse: false,
            toc_cursor_bg: mix(fg, bg, 0.14),
            toc_cursor_reverse: false,
            cjk_em_fg: mix(fg, bg, 0.72),
            cjk_em_underline: false,
            highlights: Self::fallback_highlights(),
            surface_bg: mix(fg, bg, 0.06),
            surface_elevated_bg: elevated,
            popover_bg: elevated,
            surface_reverse: false,
        }
    }

    pub fn fallback() -> Self {
        Self {
            has_osc_colors: false,
            muted_fg: Color::Default,
            muted_dim: true,
            faint_fg: Color::Default,
            faint_dim: true,
            selection_bg: Color::Default,
            selection_copy_flash_bg: Color::Default,
            selection_reverse: true,
            toc_cursor_bg: Color::Default,
            toc_cursor_reverse: true,
            cjk_em_fg: Color::Default,
            cjk_em_underline: true,
            highlights: Self::fallback_highlights(),
            surface_bg: Color::Default,
            surface_elevated_bg: Color::Default,
            popover_bg: Color::Default,
            surface_reverse: true,
        }
    }

    #[inline]
    pub fn text_on(&self, bg: Color) -> CellStyle {
        if self.surface_reverse {
            CellStyle {
                fg: Color::Default,
                bg: Color::Default,
                attrs: CellAttrs::REVERSE,
                ..CellStyle::default()
            }
        } else {
            CellStyle {
                fg: Color::Default,
                bg,
                attrs: CellAttrs::NONE,
                ..CellStyle::default()
            }
        }
    }

    #[inline]
    pub fn muted_on(&self, bg: Color) -> CellStyle {
        if self.surface_reverse {
            CellStyle {
                fg: Color::Default,
                bg: Color::Default,
                attrs: CellAttrs::REVERSE.union(CellAttrs::DIM),
                ..CellStyle::default()
            }
        } else {
            CellStyle {
                fg: self.muted_fg,
                bg,
                attrs: if self.muted_dim {
                    CellAttrs::DIM
                } else {
                    CellAttrs::NONE
                },
                ..CellStyle::default()
            }
        }
    }

    #[inline]
    pub fn faint_on(&self, bg: Color) -> CellStyle {
        if self.surface_reverse {
            CellStyle {
                fg: Color::Default,
                bg: Color::Default,
                attrs: CellAttrs::REVERSE.union(CellAttrs::DIM),
                ..CellStyle::default()
            }
        } else {
            CellStyle {
                fg: self.faint_fg,
                bg,
                attrs: if self.faint_dim {
                    CellAttrs::DIM
                } else {
                    CellAttrs::NONE
                },
                ..CellStyle::default()
            }
        }
    }

    #[inline]
    pub fn dot_on(&self, fg: Color, bg: Color, bold: bool) -> CellStyle {
        let mut attrs = if self.surface_reverse {
            CellAttrs::REVERSE
        } else {
            CellAttrs::NONE
        };
        if bold {
            attrs = attrs.union(CellAttrs::BOLD);
        }
        CellStyle {
            fg,
            bg: if self.surface_reverse {
                Color::Default
            } else {
                bg
            },
            attrs,
            ..CellStyle::default()
        }
    }

    #[inline]
    pub fn cursor_style(&self) -> CellStyle {
        if self.surface_reverse && self.toc_cursor_reverse {
            CellStyle {
                fg: Color::Default,
                bg: Color::Default,
                attrs: CellAttrs::BOLD,
                ..CellStyle::default()
            }
        } else if self.toc_cursor_reverse {
            CellStyle {
                fg: Color::Default,
                bg: Color::Default,
                attrs: CellAttrs::REVERSE,
                ..CellStyle::default()
            }
        } else {
            CellStyle {
                fg: Color::Default,
                bg: self.toc_cursor_bg,
                attrs: CellAttrs::NONE,
                ..CellStyle::default()
            }
        }
    }
}

fn mix(fg: Rgb, bg: Rgb, fg_weight: f32) -> Color {
    let w = fg_weight.clamp(0.0, 1.0);
    let inv = 1.0 - w;
    let r = (fg.r as f32 * w + bg.r as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    let g = (fg.g as f32 * w + bg.g as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    let b = (fg.b as f32 * w + bg.b as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    Color::Rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_blends_from_osc_or_falls_back() {
        let p = Palette::from_fg_bg(
            Rgb {
                r: 200,
                g: 200,
                b: 200,
            },
            Rgb { r: 0, g: 0, b: 0 },
        );
        assert!(p.has_osc_colors);
        assert_eq!(p.muted_fg, Color::Rgb(100, 100, 100));
        assert_eq!(p.faint_fg, Color::Rgb(56, 56, 56));
        assert_eq!(p.surface_bg, Color::Rgb(12, 12, 12));
        assert_eq!(p.surface_elevated_bg, Color::Rgb(16, 16, 16));
        assert_eq!(p.selection_bg, Color::Rgb(36, 36, 36));
        assert_eq!(p.selection_copy_flash_bg, Color::Rgb(68, 68, 68));
        assert!(!p.muted_dim);
        assert!(!p.selection_reverse);

        let light = Palette::from_fg_bg(
            Rgb {
                r: 29,
                g: 29,
                b: 31,
            },
            Rgb {
                r: 255,
                g: 255,
                b: 255,
            },
        );
        assert_eq!(light.surface_bg, Color::Rgb(241, 241, 242));
        assert_eq!(light.surface_elevated_bg, Color::Rgb(237, 237, 237));

        let fb = Palette::fallback();
        assert!(!fb.has_osc_colors);
        assert!(fb.surface_reverse);
        assert_eq!(fb.muted_fg, Color::Default);
        assert_eq!(fb.surface_bg, Color::Default);
        assert_eq!(fb.surface_elevated_bg, Color::Default);
        assert!(fb.muted_dim);
        assert!(fb.selection_reverse);
        assert!(
            fb.text_on(fb.surface_elevated_bg)
                .attrs
                .contains(CellAttrs::REVERSE)
        );
        assert!(
            fb.muted_on(fb.surface_elevated_bg)
                .attrs
                .contains(CellAttrs::REVERSE)
        );
        assert!(
            fb.dot_on(Color::Ansi(2), fb.surface_elevated_bg, false)
                .attrs
                .contains(CellAttrs::REVERSE)
        );
        assert!(!fb.cursor_style().attrs.contains(CellAttrs::REVERSE));
        assert!(fb.cursor_style().attrs.contains(CellAttrs::BOLD));
    }

    #[test]
    fn highlight_palette_blends_osc4_with_bg_or_falls_back_to_ansi() {
        let bg = Rgb {
            r: 20,
            g: 20,
            b: 20,
        };
        let yellow = Rgb {
            r: 220,
            g: 200,
            b: 100,
        };
        let hl = Palette::derive_highlights(Some(bg), [Some(yellow), None, None, None]);
        assert!(matches!(hl[0].bg, Color::Rgb(_, _, _)));
        assert!(!hl[0].flash_reverse);
        assert_eq!(hl[0].dot_fg, Color::Rgb(220, 200, 100));
        assert_eq!(hl[1].bg, Color::Ansi(2));
        assert_eq!(hl[2].bg, Color::Ansi(4));
        assert_eq!(hl[3].bg, Color::Ansi(5));
        assert!(hl[1].flash_reverse);
    }
}
