use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

use crate::i18n::tr;
use crate::layout::WidthPolicy;
use crate::term::grid::{CellAttrs, CellGrid};
use crate::term::palette::Palette;
use crate::ui::{OverlayRect, truncate_to_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpAction {
    Noop,
    Redraw,
    Closed,
}

pub type HelpEntry = (&'static str, &'static str);

/// Key, English, Chinese.
type Shortcut = (&'static str, &'static str, &'static str);

const MOVE: [Shortcut; 7] = [
    ("Space  →", "Next page", "下一页"),
    ("b  ←", "Previous page", "上一页"),
    ("j  k", "Down, up", "向下、向上"),
    ("{  }", "Chapter", "上一章、下一章"),
    ("g  G", "Chapter start, end", "章首、章末"),
    ("o  O", "Back, forward", "回到刚才、再前进"),
    (":", "Go to percent", "跳到百分比"),
];
const FIND: [Shortcut; 7] = [
    ("/", "Search", "全书搜索"),
    ("n  N", "Next, previous match", "下一处、上一处"),
    ("Tab", "Contents", "目录"),
    ("i", "Notes", "笔记"),
    ("B", "Books", "换一本书"),
    ("f  F", "Next, previous link", "下一个、上一个链接"),
    ("Enter", "Open link", "打开链接或注释"),
];
const MARK: [Shortcut; 7] = [
    ("v  j  k", "Select sentences", "逐句选择"),
    ("J  K", "Grow, shrink", "多选一句、少选一句"),
    ("1 – 4", "Highlight", "划线"),
    ("s", "Highlight style", "换划线样式"),
    ("n", "Note", "写想法"),
    ("y", "Copy", "复制"),
    ("d  u", "Delete, undo", "删除、撤销"),
];
const LOOK_GFX: [Shortcut; 7] = [
    ("+  -", "Text size", "字号"),
    ("<  >", "Page width", "页宽"),
    ("T", "Fonts", "字体"),
    ("c", "Theme", "主题"),
    ("m", "Pages or scroll", "翻页或滚动"),
    (",", "Settings", "设置"),
    ("q", "Close, quit", "关闭、退出"),
];
const LOOK_TEXT: [Shortcut; 7] = [
    ("<  >", "Page width", "页宽"),
    ("c", "Theme", "主题"),
    ("m", "Pages or scroll", "翻页或滚动"),
    (",", "Settings", "设置"),
    ("Ctrl l", "Redraw", "重画屏幕"),
    ("Esc", "Dismiss", "收起"),
    ("q", "Close, quit", "关闭、退出"),
];

fn localized((key, en, zh): Shortcut) -> HelpEntry {
    let key = match key {
        "Space  →" => tr(key, "空格  →"),
        "Enter" => tr(key, "回车"),
        _ => key,
    };
    (key, tr(en, zh))
}

/// Name, what this is, a word to the reader, and a gap.
pub const INTRO_ROWS: usize = 4;

const TWO_COLUMN_MIN_COLS: u16 = 68;
pub const KEY_COLS: u16 = 10;

/// Help as printable lines. `None` is a gap between groups.
pub struct HelpSheet {
    pub columns: Vec<Vec<Option<HelpEntry>>>,
}

impl HelpSheet {
    pub fn new(cols: u16, gfx: bool) -> Self {
        let look = if gfx { LOOK_GFX } else { LOOK_TEXT };
        let stack = |groups: &[[Shortcut; 7]]| {
            let mut out = Vec::new();
            for (i, g) in groups.iter().enumerate() {
                if i > 0 {
                    out.push(None);
                }
                out.extend(g.iter().copied().map(localized).map(Some));
            }
            out
        };
        let columns = if cols >= TWO_COLUMN_MIN_COLS {
            vec![stack(&[MOVE, MARK]), stack(&[FIND, look])]
        } else {
            vec![stack(&[MOVE, FIND, MARK, look])]
        };
        Self { columns }
    }

    pub fn line_count(&self) -> usize {
        INTRO_ROWS + self.columns.iter().map(Vec::len).max().unwrap_or(0)
    }
}

#[derive(Debug, Default)]
pub struct HelpState {
    pub is_open: bool,
    pub scroll: usize,
    pub gfx: bool,
    /// The first [`INTRO_ROWS`] lines, without the gap.
    pub intro: Vec<String>,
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

    pub fn rect(cols: u16, rows: u16, gfx: bool) -> OverlayRect {
        let sheet = HelpSheet::new(cols, gfx);
        let want_w = if sheet.columns.len() == 2 { 66 } else { 36 };
        let w = want_w.min(cols);
        let h = (sheet.line_count() as u16 + 2).min(rows);
        OverlayRect {
            x: (cols - w) / 2,
            y: (rows - h) / 2,
            w,
            h,
        }
    }

    pub fn max_scroll(cols: u16, rows: u16, gfx: bool) -> usize {
        let visible = Self::rect(cols, rows, gfx).inner_h() as usize;
        HelpSheet::new(cols, gfx)
            .line_count()
            .saturating_sub(visible)
    }

    fn scroll_by(&mut self, delta: isize, cols: u16, rows: u16) -> HelpAction {
        let max = Self::max_scroll(cols, rows, self.gfx);
        let next = self.scroll.saturating_add_signed(delta).min(max);
        if next == self.scroll {
            return HelpAction::Noop;
        }
        self.scroll = next;
        HelpAction::Redraw
    }

    pub fn handle_key(&mut self, key: KeyEvent, cols: u16, rows: u16) -> HelpAction {
        if Self::max_scroll(cols, rows, self.gfx) > 0 {
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => return self.scroll_by(1, cols, rows),
                KeyCode::Char('k') | KeyCode::Up => return self.scroll_by(-1, cols, rows),
                KeyCode::Char(' ') | KeyCode::PageDown => {
                    return self.scroll_by(rows as isize / 2, cols, rows);
                }
                KeyCode::PageUp => return self.scroll_by(-(rows as isize / 2), cols, rows),
                _ => {}
            }
        }
        self.close();
        HelpAction::Closed
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, cols: u16, rows: u16) -> HelpAction {
        match mouse.kind {
            MouseEventKind::ScrollDown => self.scroll_by(1, cols, rows),
            MouseEventKind::ScrollUp => self.scroll_by(-1, cols, rows),
            MouseEventKind::Down(MouseButton::Left)
                if !Self::rect(cols, rows, self.gfx).contains(mouse.column, mouse.row) =>
            {
                self.close();
                HelpAction::Closed
            }
            _ => HelpAction::Noop,
        }
    }

    pub fn paint(&self, grid: &mut CellGrid, policy: &WidthPolicy, palette: &Palette) {
        let (cols, rows) = (grid.cols(), grid.rows());
        let rect = Self::rect(cols, rows, false);
        let bg = palette.surface_elevated_bg;
        let key_style = palette.text_on(bg);
        let desc_style = palette.muted_on(bg);
        grid.fill_rect(rect.x, rect.y, rect.w, rect.h, key_style);

        let sheet = HelpSheet::new(cols, false);
        let intro_w = rect.w.saturating_sub(6);
        for (i, line) in self.intro.iter().enumerate().skip(self.scroll) {
            let row = i - self.scroll;
            if row >= rect.inner_h() as usize {
                break;
            }
            let mut style = desc_style;
            if i == 0 {
                style = key_style;
                style.attrs = style.attrs.union(CellAttrs::BOLD);
            }
            let line = truncate_to_width(line, intro_w, policy);
            let y = rect.inner_y() + row as u16;
            grid.put_str(rect.x + 3, y, intro_w, &line, policy, style);
        }
        let col_w = rect.w / sheet.columns.len() as u16;
        for (c, column) in sheet.columns.iter().enumerate() {
            let x = rect.x + 3 + c as u16 * col_w;
            let x_end = (rect.x + (c as u16 + 1) * col_w).min(rect.x + rect.w);
            for (i, entry) in column.iter().enumerate() {
                let Some(row) = (i + INTRO_ROWS).checked_sub(self.scroll) else {
                    continue;
                };
                if row >= rect.inner_h() as usize {
                    break;
                }
                let Some((key, desc)) = entry else { continue };
                let y = rect.inner_y() + row as u16;
                grid.put_str(x, y, x_end.saturating_sub(x), key, policy, key_style);
                let dx = x + KEY_COLS;
                grid.put_str(dx, y, x_end.saturating_sub(dx), desc, policy, desc_style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::grid::FrameRenderer;
    use std::num::NonZeroU16;

    fn render(help: &HelpState, cols: u16, rows: u16) -> String {
        let mut renderer = FrameRenderer::new(cols, rows);
        help.paint(
            renderer.grid_mut(),
            &WidthPolicy::narrow(),
            &Palette::fallback(),
        );
        let (bytes, _) = renderer.encode_frame();
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            0,
        );
        vt.process(bytes);
        vt.screen().contents()
    }

    #[test]
    fn standard_terminal_shows_every_shortcut_at_once() {
        let mut help = HelpState::default();
        help.open();
        assert_eq!(HelpState::max_scroll(80, 24, false), 0);
        let screen = render(&help, 80, 24);
        for group in [MOVE, FIND, MARK, LOOK_TEXT] {
            for (key, desc, _) in group {
                assert!(screen.contains(key), "missing key `{key}`:\n{screen}");
                assert!(screen.contains(desc), "missing `{desc}`:\n{screen}");
            }
        }
    }

    #[test]
    fn chinese_help_introduces_itself_and_localizes_every_entry() {
        crate::i18n::set_language(crate::i18n::Language::Chinese);
        let mut help = HelpState {
            intro: vec!["epubview".into(), "安静读书".into(), "晚上好".into()],
            ..Default::default()
        };
        help.open();
        let screen = render(&help, 80, 24);
        for want in [
            "epubview",
            "安静读书",
            "晚上好",
            "空格",
            "全书搜索",
            "写想法",
        ] {
            assert!(screen.contains(want), "missing `{want}`:\n{screen}");
        }
        assert!(!screen.contains("Search"));
    }

    #[test]
    fn small_terminal_scrolls_to_the_last_entry_and_other_keys_close() {
        let (cols, rows) = (40, 12);
        let mut help = HelpState::default();
        help.open();
        assert!(!render(&help, cols, rows).contains("Close, quit"));
        while help.handle_key(KeyEvent::from(KeyCode::Char('j')), cols, rows) == HelpAction::Redraw
        {
        }
        assert!(render(&help, cols, rows).contains("Close, quit"));
        assert_eq!(
            help.handle_key(KeyEvent::from(KeyCode::Esc), cols, rows),
            HelpAction::Closed
        );
        assert!(!help.is_open);
    }
}
