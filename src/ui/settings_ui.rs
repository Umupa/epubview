use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

use crate::gfx::fonts::{resolve_font_entry, step_font_family};
use crate::i18n::tr;
use crate::layout::WidthPolicy;
use crate::settings::{
    MAX_CONTENT_WIDTH, MAX_GFX_FONT_SIZE, MAX_GFX_LINE_HEIGHT_TENTHS, MAX_PARAGRAPH_SPACING,
    MIN_CONTENT_WIDTH, MIN_GFX_FONT_SIZE, MIN_GFX_LINE_HEIGHT_TENTHS, Settings,
};
use crate::term::grid::{CellGrid, CellStyle};
use crate::term::palette::Palette;
use crate::toc_ui::WIDE_SCREEN_COLS;
use crate::ui::{OverlayRect, truncate_to_width};
use crate::viewport::ReadingMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingItem {
    Theme,
    GfxFont,
    GfxFontSize,
    GfxLineHeight,
    LineSpacing,
    ParagraphSpacing,
    CjkLetterSpacing,
    ContentWidth,
    Columns,
    FirstLineIndent,
    Justify,
    ReadingMode,
    ShowChapterTitle,
    Progress,
    AutoCopyOnSelect,
    RenderMode,
    Language,
    ResetDefaults,
}

const GFX_ITEMS: &[SettingItem] = &[
    SettingItem::Theme,
    SettingItem::GfxFont,
    SettingItem::GfxFontSize,
    SettingItem::GfxLineHeight,
    SettingItem::ParagraphSpacing,
    SettingItem::ContentWidth,
    SettingItem::Columns,
    SettingItem::FirstLineIndent,
    SettingItem::Justify,
    SettingItem::ReadingMode,
    SettingItem::ShowChapterTitle,
    SettingItem::Progress,
    SettingItem::AutoCopyOnSelect,
    SettingItem::RenderMode,
    SettingItem::Language,
    SettingItem::ResetDefaults,
];

const TEXT_ITEMS: &[SettingItem] = &[
    SettingItem::Theme,
    SettingItem::LineSpacing,
    SettingItem::ParagraphSpacing,
    SettingItem::CjkLetterSpacing,
    SettingItem::ContentWidth,
    SettingItem::Columns,
    SettingItem::FirstLineIndent,
    SettingItem::Justify,
    SettingItem::ReadingMode,
    SettingItem::ShowChapterTitle,
    SettingItem::Progress,
    SettingItem::AutoCopyOnSelect,
    SettingItem::RenderMode,
    SettingItem::Language,
    SettingItem::ResetDefaults,
];

pub fn visible_setting_items(gfx_active: bool) -> &'static [SettingItem] {
    if gfx_active { GFX_ITEMS } else { TEXT_ITEMS }
}

impl SettingItem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Theme => tr("Theme", "主题"),
            Self::RenderMode => tr("Renderer", "渲染"),
            Self::GfxFont => tr("Font", "字体"),
            Self::GfxFontSize => tr("Text size", "字号"),
            Self::GfxLineHeight => tr("Line height", "行高"),
            Self::ContentWidth => tr("Page width", "页宽"),
            Self::LineSpacing => tr("Line spacing", "行距"),
            Self::ParagraphSpacing => tr("Paragraphs", "段距"),
            Self::FirstLineIndent => tr("Indent", "首行缩进"),
            Self::Justify => tr("Justify", "两端对齐"),
            Self::CjkLetterSpacing => tr("Letter gap", "字距"),
            Self::Columns => tr("Columns", "分栏"),
            Self::ReadingMode => tr("Reading", "翻页"),
            Self::ShowChapterTitle => tr("Header", "顶栏"),
            Self::Progress => tr("Progress", "进度"),
            Self::AutoCopyOnSelect => tr("Auto copy", "选中即复制"),
            Self::Language => tr("Language", "语言"),
            Self::ResetDefaults => tr("Reset", "恢复默认"),
        }
    }

    /// Items that open a new visual group.
    pub fn starts_group(self) -> bool {
        matches!(
            self,
            Self::ContentWidth | Self::ReadingMode | Self::ResetDefaults
        )
    }

    pub fn is_toggle(self) -> bool {
        matches!(
            self,
            Self::LineSpacing
                | Self::FirstLineIndent
                | Self::Justify
                | Self::CjkLetterSpacing
                | Self::ShowChapterTitle
                | Self::AutoCopyOnSelect
        )
    }

    fn can_decrease(self, settings: &Settings) -> bool {
        match self {
            Self::ContentWidth => settings.content_width > MIN_CONTENT_WIDTH,
            Self::GfxFontSize => settings.gfx_font_size > MIN_GFX_FONT_SIZE,
            Self::GfxLineHeight => settings.gfx_line_height_tenths > MIN_GFX_LINE_HEIGHT_TENTHS,
            Self::ParagraphSpacing => settings.paragraph_spacing > 0,
            Self::ResetDefaults => false,
            _ => true,
        }
    }

    fn can_increase(self, settings: &Settings) -> bool {
        match self {
            Self::ContentWidth => settings.content_width < MAX_CONTENT_WIDTH,
            Self::GfxFontSize => settings.gfx_font_size < MAX_GFX_FONT_SIZE,
            Self::GfxLineHeight => settings.gfx_line_height_tenths < MAX_GFX_LINE_HEIGHT_TENTHS,
            Self::ParagraphSpacing => settings.paragraph_spacing < MAX_PARAGRAPH_SPACING,
            Self::ResetDefaults => false,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsAction {
    Noop,
    Redraw,
    Changed {
        layout_changed: bool,
        render_mode_changed: bool,
    },
    Closed,
    /// Show the list of fonts.
    OpenFonts,
}

#[derive(Debug, Clone, Copy)]
enum PanelRow {
    Blank,
    Item(usize),
}

fn build_panel_rows(items: &[SettingItem]) -> Vec<PanelRow> {
    let mut rows = Vec::with_capacity(items.len() + 5);
    rows.push(PanelRow::Blank);
    for (idx, item) in items.iter().enumerate() {
        if item.starts_group() {
            rows.push(PanelRow::Blank);
        }
        rows.push(PanelRow::Item(idx));
    }
    rows.push(PanelRow::Blank);
    rows
}

#[derive(Debug, Default)]
pub struct SettingsOverlayState {
    pub is_open: bool,
    pub cursor: usize,
    pub scroll: usize,
    pub gfx_active: bool,
    /// Reset was pressed once and waits for a second press.
    pub confirm_reset: bool,
}

impl SettingsOverlayState {
    pub fn open(&mut self) {
        self.open_for_mode(self.gfx_active);
    }

    pub fn open_for_mode(&mut self, gfx_active: bool) {
        self.is_open = true;
        self.gfx_active = gfx_active;
        let len = visible_setting_items(gfx_active).len();
        self.cursor = self.cursor.min(len.saturating_sub(1));
    }

    pub fn set_gfx_active(&mut self, gfx_active: bool) {
        if self.gfx_active != gfx_active {
            let cur_item = visible_setting_items(self.gfx_active)
                .get(self.cursor)
                .copied();
            self.gfx_active = gfx_active;
            let new_items = visible_setting_items(gfx_active);
            if let Some(item) = cur_item
                && let Some(pos) = new_items.iter().position(|&i| i == item)
            {
                self.cursor = pos;
            } else {
                self.cursor = self.cursor.min(new_items.len().saturating_sub(1));
            }
        }
    }

    pub fn close(&mut self) {
        self.confirm_reset = false;
        self.is_open = false;
    }

    pub fn rect(&self, cols: u16, rows: u16) -> OverlayRect {
        Self::rect_for_mode(cols, rows, self.gfx_active)
    }

    pub fn rect_for_mode(cols: u16, rows: u16, gfx_active: bool) -> OverlayRect {
        let w = 36u16.min(cols.saturating_sub(2)).max(20.min(cols));
        let desired_h = build_panel_rows(visible_setting_items(gfx_active)).len() as u16;
        let h = desired_h.min(rows.saturating_sub(2)).max(5.min(rows));
        let x = if cols >= WIDE_SCREEN_COLS {
            cols.saturating_sub(w + 2)
        } else {
            cols.saturating_sub(w) / 2
        };
        let y = rows.saturating_sub(h) / 2;
        OverlayRect { x, y, w, h }
    }

    fn control_columns(rect: OverlayRect) -> (u16, u16) {
        let inc_x = rect.x + rect.w.saturating_sub(3);
        let ctrl_span = 18u16.min(rect.w.saturating_sub(14)).max(7);
        let dec_x = inc_x.saturating_sub(ctrl_span - 1);
        (dec_x, inc_x)
    }

    fn ensure_cursor_visible(&mut self, rect: OverlayRect, panel_rows: &[PanelRow]) {
        let view_h = rect.h as usize;
        if view_h == 0 || panel_rows.len() <= view_h {
            self.scroll = 0;
            return;
        }
        let cursor_row = panel_rows
            .iter()
            .position(|r| matches!(r, PanelRow::Item(idx) if *idx == self.cursor))
            .unwrap_or(0);
        if cursor_row < self.scroll {
            self.scroll = cursor_row;
        } else if cursor_row >= self.scroll + view_h {
            self.scroll = cursor_row + 1 - view_h;
        }
        let max_s = panel_rows.len().saturating_sub(view_h);
        self.scroll = self.scroll.min(max_s);
    }

    pub fn click_item(
        &mut self,
        item_idx: usize,
        delta: Option<i8>,
        settings: &mut Settings,
    ) -> SettingsAction {
        let items = visible_setting_items(self.gfx_active);
        let Some(&item) = items.get(item_idx) else {
            return SettingsAction::Noop;
        };
        self.cursor = item_idx;
        match delta {
            None if item == SettingItem::GfxFont => SettingsAction::OpenFonts,
            _ => self.adjust_item(item, delta.unwrap_or(1), settings),
        }
    }

    pub fn format_item_value(item: SettingItem, settings: &Settings) -> String {
        match item {
            SettingItem::Theme => settings.theme.label().to_string(),
            SettingItem::Language => settings.language.label().to_string(),
            SettingItem::RenderMode => settings.render_mode.label().to_string(),
            SettingItem::GfxFont => resolve_font_entry(&settings.gfx_font).label().to_string(),
            SettingItem::GfxFontSize => settings.gfx_font_size.to_string(),
            SettingItem::GfxLineHeight => format!("{:.1}", settings.gfx_line_height()),
            SettingItem::ContentWidth => settings.content_width.to_string(),
            SettingItem::LineSpacing => settings.line_spacing.label().to_string(),
            SettingItem::ParagraphSpacing => match settings.paragraph_spacing {
                0 => tr("Tight", "紧凑"),
                1 => tr("Normal", "标准"),
                2 => tr("Loose", "宽松"),
                _ => tr("Wide", "很宽"),
            }
            .to_string(),
            SettingItem::CjkLetterSpacing => settings.cjk_letter_spacing.label().to_string(),
            SettingItem::Columns => settings.columns.label().to_string(),
            SettingItem::ReadingMode => match settings.reading_mode {
                ReadingMode::Paged => tr("Pages", "左右翻页"),
                ReadingMode::Scroll => tr("Scroll", "上下滚动"),
            }
            .to_string(),
            SettingItem::Progress => settings.progress.label().to_string(),
            SettingItem::FirstLineIndent
            | SettingItem::Justify
            | SettingItem::ShowChapterTitle
            | SettingItem::AutoCopyOnSelect
            | SettingItem::ResetDefaults => String::new(),
        }
    }

    pub fn item_toggle_state(item: SettingItem, settings: &Settings) -> Option<bool> {
        match item {
            SettingItem::FirstLineIndent => Some(settings.first_line_indent),
            SettingItem::Justify => Some(settings.justify),
            SettingItem::ShowChapterTitle => Some(settings.show_chapter_title),
            SettingItem::AutoCopyOnSelect => Some(settings.auto_copy_on_select),
            _ => None,
        }
    }

    pub fn item_can_step(item: SettingItem, settings: &Settings) -> (bool, bool) {
        (item.can_decrease(settings), item.can_increase(settings))
    }

    pub fn item_label(&self, item: SettingItem) -> &'static str {
        if item == SettingItem::ResetDefaults && self.confirm_reset {
            tr("Reset everything?", "再按一次确认恢复")
        } else {
            item.label()
        }
    }

    fn adjust_item(
        &mut self,
        item: SettingItem,
        delta: i8,
        settings: &mut Settings,
    ) -> SettingsAction {
        if item == SettingItem::ResetDefaults && !self.confirm_reset {
            self.confirm_reset = true;
            return SettingsAction::Redraw;
        }
        self.confirm_reset = false;
        match item {
            SettingItem::Theme => {
                settings.theme = settings.theme.step(delta);
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::Language => {
                settings.language = settings.language.step(delta);
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::ReadingMode => {
                settings.reading_mode = settings.reading_mode.toggled();
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::Progress => {
                settings.progress = settings.progress.step(delta);
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::RenderMode => {
                settings.render_mode = if delta >= 0 {
                    settings.render_mode.next()
                } else {
                    settings.render_mode.prev()
                };
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: true,
                }
            }
            SettingItem::GfxFont => {
                let next = step_font_family(&settings.gfx_font, delta);
                if next != settings.gfx_font {
                    settings.gfx_font = next.to_string();
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: false,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
            SettingItem::GfxFontSize => {
                let prev = settings.gfx_font_size;
                settings.step_gfx_font_size(delta as i16);
                if settings.gfx_font_size != prev {
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: false,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
            SettingItem::GfxLineHeight => {
                let prev = settings.gfx_line_height_tenths;
                settings.step_gfx_line_height(delta);
                if settings.gfx_line_height_tenths != prev {
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: false,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
            SettingItem::ContentWidth => {
                let prev = settings.content_width;
                settings.step_content_width(delta as i16);
                if settings.content_width != prev {
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: false,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
            SettingItem::LineSpacing => {
                settings.line_spacing = settings.line_spacing.toggled();
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: false,
                }
            }
            SettingItem::ParagraphSpacing => {
                let prev = settings.paragraph_spacing;
                settings.step_paragraph_spacing(delta);
                if settings.paragraph_spacing != prev {
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: false,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
            SettingItem::FirstLineIndent => {
                settings.first_line_indent = !settings.first_line_indent;
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: false,
                }
            }
            SettingItem::Justify => {
                settings.justify = !settings.justify;
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: false,
                }
            }
            SettingItem::CjkLetterSpacing => {
                settings.cjk_letter_spacing = settings.cjk_letter_spacing.toggled();
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: false,
                }
            }
            SettingItem::Columns => {
                settings.columns = if delta >= 0 {
                    settings.columns.next()
                } else {
                    settings.columns.prev()
                };
                SettingsAction::Changed {
                    layout_changed: true,
                    render_mode_changed: false,
                }
            }
            SettingItem::ShowChapterTitle => {
                settings.show_chapter_title = !settings.show_chapter_title;
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::AutoCopyOnSelect => {
                settings.auto_copy_on_select = !settings.auto_copy_on_select;
                SettingsAction::Changed {
                    layout_changed: false,
                    render_mode_changed: false,
                }
            }
            SettingItem::ResetDefaults => {
                let prev_rm = settings.render_mode;
                let defaults = Settings {
                    language: settings.language,
                    reading_mode: settings.reading_mode,
                    ..Settings::default()
                };
                if *settings != defaults {
                    *settings = defaults;
                    SettingsAction::Changed {
                        layout_changed: true,
                        render_mode_changed: settings.render_mode != prev_rm,
                    }
                } else {
                    SettingsAction::Noop
                }
            }
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        settings: &mut Settings,
        cols: u16,
        rows: u16,
    ) -> SettingsAction {
        let items = visible_setting_items(self.gfx_active);
        let panel_rows = build_panel_rows(items);
        let rect = self.rect(cols, rows);
        match key.code {
            KeyCode::Esc | KeyCode::Char(',') | KeyCode::Char('s') | KeyCode::Char('q') => {
                self.close();
                SettingsAction::Closed
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.cursor + 1 < items.len() {
                    self.cursor += 1;
                    self.confirm_reset = false;
                    self.ensure_cursor_visible(rect, &panel_rows);
                    SettingsAction::Redraw
                } else {
                    SettingsAction::Noop
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.confirm_reset = false;
                    self.ensure_cursor_visible(rect, &panel_rows);
                    SettingsAction::Redraw
                } else {
                    SettingsAction::Noop
                }
            }
            KeyCode::Char('h') | KeyCode::Left => {
                let item = items[self.cursor.min(items.len() - 1)];
                if item == SettingItem::ResetDefaults {
                    return SettingsAction::Noop;
                }
                self.adjust_item(item, -1, settings)
            }
            KeyCode::Char('l') | KeyCode::Right => {
                let item = items[self.cursor.min(items.len() - 1)];
                if item == SettingItem::ResetDefaults {
                    return SettingsAction::Noop;
                }
                self.adjust_item(item, 1, settings)
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let item = items[self.cursor.min(items.len() - 1)];
                if item == SettingItem::GfxFont {
                    return SettingsAction::OpenFonts;
                }
                self.adjust_item(item, 1, settings)
            }
            _ => SettingsAction::Noop,
        }
    }

    pub fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        settings: &mut Settings,
        cols: u16,
        rows: u16,
    ) -> SettingsAction {
        let items = visible_setting_items(self.gfx_active);
        let panel_rows = build_panel_rows(items);
        let rect = self.rect(cols, rows);
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                if self.cursor + 1 < items.len() {
                    self.cursor += 1;
                    self.confirm_reset = false;
                    self.ensure_cursor_visible(rect, &panel_rows);
                    SettingsAction::Redraw
                } else {
                    SettingsAction::Noop
                }
            }
            MouseEventKind::ScrollUp => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.confirm_reset = false;
                    self.ensure_cursor_visible(rect, &panel_rows);
                    SettingsAction::Redraw
                } else {
                    SettingsAction::Noop
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !rect.contains(mouse.column, mouse.row) {
                    self.close();
                    return SettingsAction::Closed;
                }
                let panel_idx = self.scroll + (mouse.row - rect.y) as usize;
                let Some(PanelRow::Item(item_idx)) = panel_rows.get(panel_idx).copied() else {
                    return SettingsAction::Noop;
                };
                self.cursor = item_idx;
                let item = items[item_idx];
                if item == SettingItem::ResetDefaults {
                    return self.adjust_item(item, 1, settings);
                }

                let (dec_x, inc_x) = Self::control_columns(rect);
                if mouse.column >= dec_x && mouse.column <= dec_x.saturating_add(1) {
                    return self.adjust_item(item, -1, settings);
                }
                if mouse.column >= inc_x.saturating_sub(1) && mouse.column <= inc_x + 1 {
                    return self.adjust_item(item, 1, settings);
                }
                if item.is_toggle() {
                    return self.adjust_item(item, 1, settings);
                }
                SettingsAction::Redraw
            }
            _ => SettingsAction::Noop,
        }
    }

    pub fn paint(
        &mut self,
        grid: &mut CellGrid,
        settings: &Settings,
        policy: &WidthPolicy,
        palette: &Palette,
    ) {
        let items = visible_setting_items(self.gfx_active);
        let panel_rows = build_panel_rows(items);
        let rect = self.rect(grid.cols(), grid.rows());
        self.cursor = self.cursor.min(items.len().saturating_sub(1));
        self.ensure_cursor_visible(rect, &panel_rows);

        let surface_bg = palette.surface_elevated_bg;
        grid.fill_rect(rect.x, rect.y, rect.w, rect.h, palette.text_on(surface_bg));

        let view_h = rect.h as usize;
        if rect.w < 14 || view_h == 0 {
            return;
        }

        let (dec_x, inc_x) = Self::control_columns(rect);
        let label_x = rect.x + 2;
        let val_right_x = inc_x.saturating_sub(1);

        for row_offset in 0..view_h {
            let Some(prow) = panel_rows.get(self.scroll + row_offset).copied() else {
                break;
            };
            let y = rect.y + row_offset as u16;
            let PanelRow::Item(idx) = prow else {
                continue;
            };
            let item = items[idx];
            let is_cursor = idx == self.cursor;

            let row_style = if is_cursor {
                let cs = palette.cursor_style();
                grid.fill_rect(rect.x, y, rect.w, 1, cs);
                cs
            } else {
                palette.text_on(surface_bg)
            };

            let label_style = if is_cursor {
                row_style
            } else {
                palette.muted_on(surface_bg)
            };

            if item == SettingItem::ResetDefaults {
                let max_w = rect.w.saturating_sub(4);
                grid.put_str(
                    label_x,
                    y,
                    max_w,
                    self.item_label(item),
                    policy,
                    label_style,
                );
                continue;
            }

            let label_max = dec_x.saturating_sub(label_x + 1);
            let label = truncate_to_width(item.label(), label_max, policy);
            grid.put_str(label_x, y, label_max, &label, policy, label_style);

            if is_cursor {
                let arrow_style = |enabled: bool| -> CellStyle {
                    if enabled {
                        row_style
                    } else if palette.surface_reverse {
                        CellStyle {
                            fg: crate::term::palette::Color::Default,
                            bg: crate::term::palette::Color::Default,
                            attrs: crate::term::grid::CellAttrs::DIM,
                            ..CellStyle::default()
                        }
                    } else if palette.toc_cursor_reverse {
                        row_style
                    } else {
                        palette.faint_on(row_style.bg)
                    }
                };
                grid.put_grapheme(
                    dec_x,
                    y,
                    "‹",
                    policy.grapheme_width("‹"),
                    arrow_style(item.can_decrease(settings)),
                );
                grid.put_grapheme(
                    inc_x,
                    y,
                    "›",
                    policy.grapheme_width("›"),
                    arrow_style(item.can_increase(settings)),
                );
            }

            let val_slot_start = dec_x + 2;
            let val_slot_w = val_right_x.saturating_sub(val_slot_start);
            self.paint_value(
                grid,
                item,
                settings,
                val_slot_start,
                val_right_x,
                val_slot_w,
                y,
                is_cursor,
                row_style,
                policy,
                palette,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_value(
        &self,
        grid: &mut CellGrid,
        item: SettingItem,
        settings: &Settings,
        slot_start: u16,
        slot_end: u16,
        slot_w: u16,
        y: u16,
        is_cursor: bool,
        row_style: CellStyle,
        policy: &WidthPolicy,
        palette: &Palette,
    ) {
        let on_bg = row_style.bg;
        let dim_style = if is_cursor && palette.surface_reverse {
            CellStyle {
                fg: crate::term::palette::Color::Default,
                bg: crate::term::palette::Color::Default,
                attrs: crate::term::grid::CellAttrs::DIM,
                ..CellStyle::default()
            }
        } else if is_cursor && palette.toc_cursor_reverse {
            row_style
        } else {
            palette.muted_on(on_bg)
        };
        let faint_style = if is_cursor && palette.surface_reverse {
            CellStyle {
                fg: crate::term::palette::Color::Default,
                bg: crate::term::palette::Color::Default,
                attrs: crate::term::grid::CellAttrs::DIM,
                ..CellStyle::default()
            }
        } else if is_cursor && palette.toc_cursor_reverse {
            row_style
        } else {
            palette.faint_on(on_bg)
        };

        match item {
            SettingItem::ContentWidth => {
                let num = format!("{:>3}", settings.content_width);
                let num_w = policy.str_width(&num) as u16;
                let bar_unit_w = policy.grapheme_width("━").max(1) as u16;
                let avail_for_bar = slot_w.saturating_sub(num_w + 1);
                let bar_cells = (avail_for_bar / bar_unit_w).min(10);
                if bar_cells >= 4 {
                    let filled = (1
                        + ((settings.content_width - MIN_CONTENT_WIDTH) as u32
                            * (bar_cells - 1) as u32
                            + (MAX_CONTENT_WIDTH - MIN_CONTENT_WIDTH) as u32 / 2)
                            / (MAX_CONTENT_WIDTH - MIN_CONTENT_WIDTH) as u32)
                        .clamp(1, bar_cells as u32) as u16;
                    let total_w = bar_cells * bar_unit_w + 1 + num_w;
                    let mut x = slot_end.saturating_sub(total_w).max(slot_start);
                    for i in 0..bar_cells {
                        let (g, st) = if i < filled {
                            ("━", row_style)
                        } else {
                            ("─", faint_style)
                        };
                        grid.put_grapheme(x, y, g, bar_unit_w as u8, st);
                        x += bar_unit_w;
                    }
                    grid.put_str(x + 1, y, num_w, &num, policy, dim_style);
                } else {
                    let x = slot_end.saturating_sub(num_w).max(slot_start);
                    grid.put_str(x, y, num_w, &num, policy, row_style);
                }
            }
            SettingItem::FirstLineIndent
            | SettingItem::Justify
            | SettingItem::ShowChapterTitle
            | SettingItem::AutoCopyOnSelect => {
                let on = match item {
                    SettingItem::FirstLineIndent => settings.first_line_indent,
                    SettingItem::Justify => settings.justify,
                    SettingItem::ShowChapterTitle => settings.show_chapter_title,
                    SettingItem::AutoCopyOnSelect => settings.auto_copy_on_select,
                    _ => false,
                };
                let (glyph, st) = if on {
                    ("●", row_style)
                } else {
                    ("○", dim_style)
                };
                let gw = policy.grapheme_width(glyph).max(1);
                let x = slot_end.saturating_sub(gw as u16).max(slot_start);
                grid.put_grapheme(x, y, glyph, gw, st);
            }
            SettingItem::ResetDefaults => {}
            _ => {
                let val =
                    truncate_to_width(&Self::format_item_value(item, settings), slot_w, policy);
                let vw = policy.str_width(&val) as u16;
                let x = slot_end.saturating_sub(vw).max(slot_start);
                grid.put_str(x, y, vw, &val, policy, row_style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::grid::FrameRenderer;
    use std::num::NonZeroU16;

    fn render(ui: &mut SettingsOverlayState, settings: &Settings, cols: u16, rows: u16) -> String {
        let mut renderer = FrameRenderer::new(cols, rows);
        ui.paint(
            renderer.grid_mut(),
            settings,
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

    fn select(ui: &mut SettingsOverlayState, item: SettingItem) {
        ui.cursor = visible_setting_items(ui.gfx_active)
            .iter()
            .position(|i| *i == item)
            .unwrap();
    }

    fn press(ui: &mut SettingsOverlayState, s: &mut Settings, code: KeyCode) -> SettingsAction {
        ui.handle_key(KeyEvent::from(code), s, 140, 40)
    }

    #[test]
    fn each_renderer_lists_only_its_own_settings() {
        let mut ui = SettingsOverlayState::default();
        let settings = Settings::default();
        for gfx in [false, true] {
            ui.open_for_mode(gfx);
            let screen = render(&mut ui, &settings, 140, 40);
            for item in visible_setting_items(gfx) {
                assert!(screen.contains(item.label()), "{item:?}:\n{screen}");
            }
            assert_eq!(screen.contains("Text size"), gfx);
            assert_eq!(screen.contains("Letter gap"), !gfx);
            assert_eq!(screen.matches('‹').count(), 1);
        }
    }

    #[test]
    fn every_item_can_be_reached_and_seen_in_a_short_terminal() {
        let mut ui = SettingsOverlayState::default();
        let mut settings = Settings::default();
        ui.open_for_mode(true);
        for item in visible_setting_items(true) {
            assert!(render(&mut ui, &settings, 60, 10).contains(item.label()));
            ui.handle_key(KeyEvent::from(KeyCode::Down), &mut settings, 60, 10);
        }
    }

    #[test]
    fn arrows_step_values_and_clicks_hit_the_same_controls() {
        let mut ui = SettingsOverlayState::default();
        let mut settings = Settings::default();
        ui.open_for_mode(false);
        select(&mut ui, SettingItem::ContentWidth);
        let before = settings.content_width;
        press(&mut ui, &mut settings, KeyCode::Right);
        assert!(settings.content_width > before);

        let rect = ui.rect(140, 40);
        let (dec_x, _) = SettingsOverlayState::control_columns(rect);
        let row = build_panel_rows(TEXT_ITEMS)
            .iter()
            .position(|r| matches!(r, PanelRow::Item(i) if *i == ui.cursor))
            .unwrap() as u16;
        ui.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: dec_x,
                row: rect.y + row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            &mut settings,
            140,
            40,
        );
        assert_eq!(settings.content_width, before);
    }

    #[test]
    fn reset_needs_a_second_press_and_moving_away_cancels_it() {
        let mut ui = SettingsOverlayState::default();
        let mut settings = Settings {
            justify: false,
            ..Settings::default()
        };
        ui.open_for_mode(false);
        select(&mut ui, SettingItem::ResetDefaults);
        press(&mut ui, &mut settings, KeyCode::Enter);
        assert!(!settings.justify);
        press(&mut ui, &mut settings, KeyCode::Up);
        press(&mut ui, &mut settings, KeyCode::Down);
        press(&mut ui, &mut settings, KeyCode::Enter);
        assert!(!settings.justify);
        press(&mut ui, &mut settings, KeyCode::Enter);
        assert_eq!(settings, Settings::default());
    }
}
