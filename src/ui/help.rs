use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

use crate::layout::WidthPolicy;
use crate::term::grid::CellGrid;
use crate::term::palette::Palette;
use crate::ui::OverlayRect;
use crate::viewport::ReadingMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpAction {
    Noop,
    Redraw,
    Closed,
}

#[derive(Debug, Default)]
pub struct HelpState {
    pub is_open: bool,
    pub scroll: usize,
}

impl HelpState {
    pub fn open(&mut self) {
        self.is_open = true;
        self.scroll = 0;
    }

    pub fn close(&mut self) {
        self.is_open = false;
        self.scroll = 0;
    }

    pub fn toggle(&mut self) {
        if self.is_open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn entries(active_mode: ReadingMode) -> [(&'static str, &'static str); 8] {
        let mode_target = match active_mode {
            ReadingMode::Paged => "Scroll",
            ReadingMode::Scroll => "Paged",
        };
        [
            ("Space", "Next"),
            ("Tab", "TOC"),
            ("←", "Prev"),
            ("i", "Notes"),
            ("m", mode_target),
            (",", "Prefs"),
            ("Drag", "Copy"),
            ("q", "Quit"),
        ]
    }

    pub fn rect(cols: u16, rows: u16) -> OverlayRect {
        if cols >= 32 && rows >= 6 {
            let w = 32u16;
            let h = 6u16;
            OverlayRect {
                x: cols.saturating_sub(w) / 2,
                y: rows.saturating_sub(h) / 2,
                w,
                h,
            }
        } else if cols >= 24 && rows >= 5 {
            let w = 24u16;
            let h = 6u16.min(rows);
            OverlayRect {
                x: cols.saturating_sub(w) / 2,
                y: rows.saturating_sub(h) / 2,
                w,
                h,
            }
        } else {
            OverlayRect {
                x: 0,
                y: 0,
                w: cols,
                h: rows,
            }
        }
    }

    fn needs_scroll(cols: u16, rows: u16) -> bool {
        (cols < 24 || rows < 5) && (rows as usize) < 8
    }

    pub fn handle_key(&mut self, key: KeyEvent, cols: u16, rows: u16) -> HelpAction {
        if Self::needs_scroll(cols, rows) {
            let max_scroll = 8usize.saturating_sub(rows as usize);
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    if self.scroll < max_scroll {
                        self.scroll += 1;
                        return HelpAction::Redraw;
                    }
                    return HelpAction::Noop;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    if self.scroll > 0 {
                        self.scroll -= 1;
                        return HelpAction::Redraw;
                    }
                    return HelpAction::Noop;
                }
                _ => {}
            }
        }
        self.close();
        HelpAction::Closed
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, cols: u16, rows: u16) -> HelpAction {
        let rect = Self::rect(cols, rows);
        match mouse.kind {
            MouseEventKind::ScrollDown if Self::needs_scroll(cols, rows) => {
                let max_scroll = 8usize.saturating_sub(rows as usize);
                if self.scroll < max_scroll {
                    self.scroll += 1;
                    HelpAction::Redraw
                } else {
                    HelpAction::Noop
                }
            }
            MouseEventKind::ScrollUp if Self::needs_scroll(cols, rows) => {
                if self.scroll > 0 {
                    self.scroll -= 1;
                    HelpAction::Redraw
                } else {
                    HelpAction::Noop
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !rect.contains(mouse.column, mouse.row) {
                    self.close();
                    HelpAction::Closed
                } else {
                    HelpAction::Noop
                }
            }
            _ => HelpAction::Noop,
        }
    }

    pub fn paint(
        &self,
        grid: &mut CellGrid,
        active_mode: ReadingMode,
        policy: &WidthPolicy,
        palette: &Palette,
    ) {
        let cols = grid.cols();
        let rows = grid.rows();
        let rect = Self::rect(cols, rows);
        let bg = palette.surface_elevated_bg;
        let bg_style = palette.text_on(bg);
        let key_style = palette.text_on(bg);
        let desc_style = palette.muted_on(bg);

        grid.fill_rect(rect.x, rect.y, rect.w, rect.h, bg_style);

        let items = Self::entries(active_mode);

        if rect.w >= 32 && rect.h >= 6 {
            let left_key_x = rect.x + 3;
            let left_desc_x = left_key_x + 6;
            let right_key_x = rect.x + 19;
            let right_desc_x = right_key_x + 5;

            for row_idx in 0..4u16 {
                let y = rect.y + 1 + row_idx;
                if y >= rect.y + rect.h {
                    break;
                }
                let (lk, ld) = items[(row_idx * 2) as usize];
                let (rk, rd) = items[(row_idx * 2 + 1) as usize];
                grid.put_str(left_key_x, y, 6, lk, policy, key_style);
                grid.put_str(left_desc_x, y, 6, ld, policy, desc_style);
                grid.put_str(right_key_x, y, 5, rk, policy, key_style);
                grid.put_str(
                    right_desc_x,
                    y,
                    (rect.x + rect.w).saturating_sub(right_desc_x + 1),
                    rd,
                    policy,
                    desc_style,
                );
            }
        } else if rect.w >= 24 && rect.h >= 5 {
            let top_pad = u16::from(rect.h >= 6);
            let left_key_x = rect.x + 1;
            let left_desc_x = left_key_x + 6;
            let right_key_x = rect.x + 14;
            let right_desc_x = right_key_x + 4;

            for row_idx in 0..4u16 {
                let y = rect.y + top_pad + row_idx;
                if y >= rect.y + rect.h {
                    break;
                }
                let (lk, ld) = items[(row_idx * 2) as usize];
                let (rk, rd) = items[(row_idx * 2 + 1) as usize];
                grid.put_str(left_key_x, y, 6, lk, policy, key_style);
                grid.put_str(left_desc_x, y, 6, ld, policy, desc_style);
                grid.put_str(right_key_x, y, 4, rk, policy, key_style);
                grid.put_str(right_desc_x, y, 5, rd, policy, desc_style);
            }
        } else {
            let max_scroll = items.len().saturating_sub(rect.h as usize);
            let start = self.scroll.min(max_scroll);
            let pad_y = u16::from(rect.h as usize >= items.len() + 2);
            let kx = rect.x + 1;
            let dx = kx + 5;
            for (row_offset, (k, d)) in items.iter().skip(start).enumerate() {
                let y = rect.y + pad_y + row_offset as u16;
                if y >= rect.y + rect.h {
                    break;
                }
                grid.put_str(kx, y, 5, k, policy, key_style);
                let dw = (rect.x + rect.w).saturating_sub(dx + 1);
                if dw > 0 {
                    grid.put_str(dx, y, dw, d, policy, desc_style);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::grid::FrameRenderer;
    use crossterm::event::KeyCode;
    use std::num::NonZeroU16;

    #[test]
    fn help_card_is_borderless_minimal_dynamic_and_closes_on_any_key() {
        let policy = WidthPolicy::narrow();
        let palette = Palette::fallback();
        let mut help = HelpState::default();
        help.open();

        let mut renderer = FrameRenderer::new(80, 24);
        help.paint(renderer.grid_mut(), ReadingMode::Paged, &policy, &palette);
        let (bytes, _) = renderer.encode_frame();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(24).unwrap(),
            NonZeroU16::new(80).unwrap(),
            0,
        );
        vt.process(bytes);
        let screen = vt.screen().contents();

        for required in [
            "Space", "Next", "←", "Prev", "m", "Scroll", "Drag", "Copy", "Tab", "TOC", "i",
            "Notes", ",", "Prefs", "q", "Quit",
        ] {
            assert!(
                screen.contains(required),
                "help missing `{required}`:\n{screen}"
            );
        }
        for forbidden in ["┌", "┐", "└", "┘", "│", "─", "Help", "Esc", "PgDn", "Ctrl"] {
            assert!(
                !screen.contains(forbidden),
                "help must not contain `{forbidden}`:\n{screen}"
            );
        }

        renderer.grid_mut().clear();
        help.paint(renderer.grid_mut(), ReadingMode::Scroll, &policy, &palette);
        let (bytes2, _) = renderer.encode_frame();
        vt.process(bytes2);
        let screen_scroll = vt.screen().contents();
        assert!(screen_scroll.contains("Paged"));
        assert!(!screen_scroll.contains("Scroll"));

        let osc_palette = Palette::from_fg_bg(
            crate::term::probe::Rgb {
                r: 220,
                g: 225,
                b: 235,
            },
            crate::term::probe::Rgb {
                r: 22,
                g: 27,
                b: 32,
            },
        );
        for (cols, rows) in [(62u16, 46u16), (120, 40), (200, 50)] {
            let r = HelpState::rect(cols, rows);
            assert_eq!((r.w, r.h), (32, 6));
            let mut rend = FrameRenderer::new(cols, rows);
            help.paint(rend.grid_mut(), ReadingMode::Paged, &policy, &osc_palette);
            let (b, _) = rend.encode_frame();
            let mut v = vt100::Parser::new(
                NonZeroU16::new(rows).unwrap(),
                NonZeroU16::new(cols).unwrap(),
                0,
            );
            v.process(b);
            let row1_y = r.y + 1;
            let row2_y = r.y + 2;
            assert!(
                v.screen()
                    .cell(row1_y, r.x + 2)
                    .unwrap()
                    .contents()
                    .trim()
                    .is_empty()
            );
            assert_eq!(v.screen().cell(row1_y, r.x + 3).unwrap().contents(), "S");
            assert_eq!(v.screen().cell(row2_y, r.x + 28).unwrap().contents(), "s");
            assert!(
                v.screen()
                    .cell(row2_y, r.x + 29)
                    .unwrap()
                    .contents()
                    .trim()
                    .is_empty()
            );
            assert!(
                v.screen()
                    .cell(row2_y, r.x + 30)
                    .unwrap()
                    .contents()
                    .trim()
                    .is_empty()
            );
            assert!(
                v.screen()
                    .cell(row2_y, r.x + 31)
                    .unwrap()
                    .contents()
                    .trim()
                    .is_empty()
            );
        }

        {
            let mut rend24 = FrameRenderer::new(24, 6);
            rend24.grid_mut().put_str(
                0,
                0,
                24,
                "Long book title text……",
                &policy,
                crate::term::grid::CellStyle::default(),
            );
            rend24.grid_mut().put_str(
                21,
                5,
                3,
                "0%",
                &policy,
                crate::term::grid::CellStyle::default(),
            );
            help.paint(rend24.grid_mut(), ReadingMode::Paged, &policy, &palette);
            let (b24, _) = rend24.encode_frame();
            let mut v24 =
                vt100::Parser::new(NonZeroU16::new(6).unwrap(), NonZeroU16::new(24).unwrap(), 0);
            v24.process(b24);
            let s24 = v24.screen().contents();
            for req in [
                "Space", "Next", "Tab", "TOC", "←", "Prev", "i", "Notes", "m", "Scroll", ",",
                "Prefs", "Drag", "Copy", "q", "Quit",
            ] {
                assert!(s24.contains(req), "24x6 help missing `{req}`:\n{s24}");
            }
            assert!(!s24.contains('…'), "24x6 help must not bleed `…`:\n{s24}");
            assert!(!s24.contains('%'), "24x6 help must not bleed `%`:\n{s24}");
            assert!(
                v24.screen().cell(0, 0).unwrap().inverse(),
                "fallback palette help card must render with visible SGR 7 reverse surface"
            );
        }

        {
            help.open();
            assert_eq!(
                help.handle_key(KeyEvent::from(KeyCode::Char('j')), 20, 5),
                HelpAction::Redraw
            );
            assert_eq!(help.scroll, 1);
            assert_eq!(
                help.handle_key(KeyEvent::from(KeyCode::Esc), 20, 5),
                HelpAction::Closed
            );
        }

        for code in [
            KeyCode::Char(' '),
            KeyCode::Char('a'),
            KeyCode::Char('q'),
            KeyCode::Esc,
            KeyCode::Char('?'),
        ] {
            help.open();
            assert_eq!(
                help.handle_key(KeyEvent::from(code), 80, 24),
                HelpAction::Closed
            );
            assert!(!help.is_open);
        }
    }
}
