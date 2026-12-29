mod reader;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};

use crate::annotations::{
    AnnotationManager, HighlightColor, HighlightStyle, doc_span_to_text_positions, export,
};
use crate::app::reader::ReaderState;
pub use crate::app::reader::{NextBook, ReadingEnd};
use crate::doc::{ChapterDoc, StyleFlags};
use crate::epub::EpubBook;
#[cfg(target_os = "macos")]
use crate::gfx::backend::{GfxBackend, GfxCanvasRect, GfxFrameResult};
#[cfg(target_os = "macos")]
use crate::gfx::chrome::{
    GfxAnnEntry, GfxChromeState, GfxPanelSnapshot, GfxPopoverSnapshot, GfxTocEntry, rect_contains,
};
#[cfg(target_os = "macos")]
use crate::gfx::coretext::PxRect;
use crate::gfx::font_store;
use crate::gfx::protocol::{PixelGeometry, TransferMedium};
use crate::i18n::{self, tr};
use crate::layout::{LinePrefix, VisualLineKind, WidthPolicy, contains_cjk};
use crate::perf::{FrameMetrics, PerfLogger};
use crate::selection::{
    ReleaseOutcome, Selection, handle_selection_mouse_up, paragraph_bounds, word_bounds_at,
};
use crate::settings::{
    ColumnMode, MAX_CONTENT_WIDTH, MIN_CONTENT_WIDTH, RenderMode, Settings, SettingsStore,
};
use crate::state::StateStore;
use crate::term::TerminalSession;
use crate::term::clipboard::{SystemClipboard, copy_text};
use crate::term::grid::{CellAttrs, CellStyle, FrameRenderer};
use crate::term::palette::{Color, Palette};
use crate::term::probe::{self, ProbeResult, SizeTracker};
use crate::term::theme;
use crate::toc_ui::{TocLayoutMode, TocState, TocVisualRow, WIDE_SCREEN_COLS};
use crate::ui::annotation_list::{
    AnnotationListState, TabBarHit, paint_panel_tabs, untitled_chapter,
};
use crate::ui::help::{HelpAction, HelpState};
use crate::ui::picker::{PickerEvent, PickerState, paint_picker};
use crate::ui::popover::{
    AnchorRect, NoteEditor, NoteKeyResult, NoteTarget, PopoverHitAction, PopoverHitMap,
    PopoverState, note_editor_inner_width, paint_footnote, paint_highlight_popover,
    paint_note_editor, paint_selection_popover,
};
use crate::ui::settings_ui::{SettingsAction, SettingsOverlayState};
use crate::ui::toast::ToastState;
use crate::ui::{HighlightFlash, PanelTab, Toast, ToastAlign, paint_toast, truncate_to_width};
use crate::viewport::scroll::ScreenRow;
use crate::viewport::{ReadingAnchor, ReadingMode, Viewport};

pub const MIN_TERMINAL_COLS: u16 = 20;
pub const MIN_TERMINAL_ROWS: u16 = 5;
pub const COLUMN_GAP: u16 = 6;
const TOP_MARGIN: u16 = 2;
const BOTTOM_MARGIN: u16 = 1;
const RESIZE_SETTLE_MS: u64 = 40;
const IDLE_POLL_MS: u64 = 100;
const IDLE_CHROME_FADE_MS: u64 = 2000;

#[inline]
pub const fn is_terminal_too_small(cols: u16, rows: u16) -> bool {
    cols < MIN_TERMINAL_COLS || rows < MIN_TERMINAL_ROWS
}

pub fn paint_too_small(
    grid: &mut crate::term::grid::CellGrid,
    policy: &WidthPolicy,
    muted_style: CellStyle,
) {
    let cols = grid.cols();
    let rows = grid.rows();
    if cols == 0 || rows == 0 {
        return;
    }
    let msg = if cols >= 16 {
        tr("Window too small", "窗口太小了")
    } else if cols >= 9 {
        tr("Too small", "太小了")
    } else if cols >= 5 {
        tr("Small", "太小")
    } else {
        "…"
    };
    let msg_w = policy.str_width(msg) as u16;
    let x = cols.saturating_sub(msg_w) / 2;
    let y = rows / 2;
    grid.put_str(x, y, cols.saturating_sub(x), msg, policy, muted_style);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TocRect {
    pub mode: TocLayoutMode,
    pub outer_x: u16,
    pub outer_y: u16,
    pub outer_w: u16,
    pub outer_h: u16,
    pub tab_y: u16,
    pub inner_x: u16,
    pub list_y: u16,
    pub inner_w: u16,
    pub list_h: usize,
}

impl TocRect {
    #[inline]
    pub fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.outer_x
            && col < self.outer_x + self.outer_w
            && row >= self.outer_y
            && row < self.outer_y + self.outer_h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub content_width: u16,
    pub view_height: usize,
    pub toc: TocRect,
    pub reader_x: u16,
    pub reader_right_x: Option<u16>,
    pub columns: u8,
}

pub fn compute_geometry(cols: u16, rows: u16, toc_open: bool) -> Geometry {
    compute_geometry_with_settings(
        cols,
        rows,
        toc_open,
        &Settings::default(),
        ReadingMode::Paged,
    )
}

pub fn compute_geometry_with_settings(
    cols: u16,
    rows: u16,
    toc_open: bool,
    settings: &Settings,
    mode: ReadingMode,
) -> Geometry {
    let cols = cols.max(MIN_TERMINAL_COLS);
    let rows = rows.max(MIN_TERMINAL_ROWS);
    let toc_mode = TocState::layout_mode(cols);

    let toc = match toc_mode {
        TocLayoutMode::Sidebar => {
            let w = TocState::panel_width(cols);
            let tab_y = u16::from(rows > 6);
            let list_y = tab_y + if rows > 7 { 2 } else { 1 };
            let bottom_pad = u16::from(rows > 6);
            TocRect {
                mode: TocLayoutMode::Sidebar,
                outer_x: 0,
                outer_y: 0,
                outer_w: w,
                outer_h: rows,
                tab_y,
                inner_x: 2,
                list_y,
                inner_w: w.saturating_sub(4).max(12),
                list_h: rows.saturating_sub(list_y + bottom_pad).max(1) as usize,
            }
        }
        TocLayoutMode::Overlay => {
            let outer_w = 56.min(cols.saturating_sub(4)).max(16);
            let outer_h = rows.saturating_sub(2).max(3);
            let outer_x = cols.saturating_sub(outer_w) / 2;
            let outer_y = rows.saturating_sub(outer_h) / 2;
            let top_pad = u16::from(outer_h >= 6);
            let tab_y = outer_y + top_pad;
            let list_y = tab_y + if outer_h >= 8 { 2 } else { 1 };
            let bottom_pad = u16::from(outer_h >= 6);
            TocRect {
                mode: TocLayoutMode::Overlay,
                outer_x,
                outer_y,
                outer_w,
                outer_h,
                tab_y,
                inner_x: outer_x + 2,
                list_y,
                inner_w: outer_w.saturating_sub(4).max(12),
                list_h: (outer_y + outer_h)
                    .saturating_sub(list_y + bottom_pad)
                    .max(1) as usize,
            }
        }
    };

    let (avail_start, avail_w) = if toc_open && toc.mode == TocLayoutMode::Sidebar {
        let start = toc.outer_w + 1;
        (start, cols.saturating_sub(start))
    } else {
        (0, cols)
    };

    let desired_cw = settings
        .content_width
        .clamp(MIN_CONTENT_WIDTH, MAX_CONTENT_WIDTH);
    let can_double_auto = mode == ReadingMode::Paged
        && avail_w >= desired_cw.saturating_mul(2).saturating_add(COLUMN_GAP + 4);
    let can_double_forced = mode == ReadingMode::Paged
        && avail_w
            >= MIN_CONTENT_WIDTH
                .saturating_mul(2)
                .saturating_add(COLUMN_GAP + 4);
    let use_double = match settings.columns {
        ColumnMode::Auto => can_double_auto,
        ColumnMode::Single => false,
        ColumnMode::Double => can_double_forced,
    };

    let (columns, content_width, reader_x, reader_right_x) = if use_double {
        let max_col = avail_w.saturating_sub(COLUMN_GAP + 4) / 2;
        let cw = desired_cw.min(max_col).max(MIN_CONTENT_WIDTH);
        let total_w = cw * 2 + COLUMN_GAP;
        let left_x = avail_start + avail_w.saturating_sub(total_w) / 2;
        let right_x = left_x + cw + COLUMN_GAP;
        (2u8, cw, left_x, Some(right_x))
    } else {
        let cw = desired_cw.min(avail_w.saturating_sub(4)).max(16);
        let x = avail_start + avail_w.saturating_sub(cw) / 2;
        (1u8, cw, x, None)
    };

    let view_height = rows.saturating_sub(TOP_MARGIN + BOTTOM_MARGIN).max(1) as usize;
    Geometry {
        content_width,
        view_height,
        toc,
        reader_x,
        reader_right_x,
        columns,
    }
}

#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    pub render_mode_override: Option<RenderMode>,
    pub chapter_override: Option<usize>,
    pub gfx_medium_override: Option<TransferMedium>,
    pub gfx_transparent_override: bool,
    pub gfx_font_override: Option<String>,
    pub gfx_line_height_override: Option<f64>,
}

fn startup_gfx_fallback_notice(effective_render: RenderMode, gfx_capable: bool) -> Option<Toast> {
    if effective_render == RenderMode::Graphics && !gfx_capable {
        Some(Toast::right_hint(
            tr("Graphics unsupported", "终端不支持图形模式"),
            Duration::from_millis(1200),
        ))
    } else {
        None
    }
}

pub struct App {
    book_path: PathBuf,
    viewport: Viewport,
    toc: TocState,
    selection: Option<Selection>,
    state_store: StateStore,
    settings_store: SettingsStore,
    help: HelpState,
    settings_ui: SettingsOverlayState,
    mode_toasts: ToastState,
    palette: Palette,
    text_palette: Palette,
    gfx_palette: Palette,
    gfx_fg: probe::Rgb,
    gfx_bg: probe::Rgb,
    gfx_capable: bool,
    gfx_active: bool,
    gfx_medium: TransferMedium,
    gfx_pixel_geom: PixelGeometry,
    sgr_pixel_supported: bool,
    sgr_pixel_active: bool,
    cli_render_override: Option<RenderMode>,
    pending_gfx_wire: Vec<u8>,
    last_gfx_layout_us: u64,
    last_gfx_raster_us: u64,
    last_gfx_encode_us: u64,
    last_gfx_cache_hit: bool,
    #[cfg(target_os = "macos")]
    gfx: Option<GfxBackend>,
    gfx_toc_scroll: usize,
    gfx_toc_last_cursor: usize,
    gfx_ann_scroll: usize,
    gfx_ann_last_cursor: usize,
    policy: WidthPolicy,
    renderer: FrameRenderer,
    perf: PerfLogger,
    cols: u16,
    rows: u16,
    size_tracker: SizeTracker,
    last_visible_rows: Vec<ScreenRow>,
    last_visible_rows_right: Option<Vec<ScreenRow>>,
    last_toc_rows: Vec<TocVisualRow>,
    last_click: Option<(Instant, u16, u16, u8)>,
    last_wheel_event: Option<Instant>,
    last_page_flip_wheel: Option<Instant>,
    resize_settle_at: Option<Instant>,
    dirty: bool,
    quit: bool,
    annotations: AnnotationManager,
    panel_tab: PanelTab,
    ann_list: AnnotationListState,
    last_tab_bar: TabBarHit,
    popover: PopoverState,
    last_popover_hits: PopoverHitMap,
    last_note_markers: Vec<(u16, u16, u16, String)>,
    flash: Option<HighlightFlash>,
    last_flash_bright: bool,
    notice_toast: Option<Toast>,
    pending_auto_copy: bool,
    last_activity: Instant,
    chrome_faded: bool,
    state_dirty_since: Option<Instant>,
    x: ReaderState,
}

impl App {
    /// Reads one book until the reader leaves it.
    pub fn run_with_options(
        book_path: PathBuf,
        book: EpubBook,
        open_us: u64,
        mut state_store: StateStore,
        session: &TerminalSession,
        options: &AppOptions,
    ) -> io::Result<ReadingEnd> {
        let mut perf = PerfLogger::from_env();
        if let Some(msg) = session.probe.effective_size().warning_message() {
            perf.log_warning(&msg);
        }
        for w in &book.warnings {
            perf.log_warning(w);
        }

        let mut settings_store = SettingsStore::load_default();
        if options.gfx_transparent_override {
            settings_store.settings.gfx_transparent = true;
        }
        if let Some(font) = &options.gfx_font_override {
            settings_store.settings.gfx_font = font.clone();
        }
        if let Some(lh) = options.gfx_line_height_override {
            let tenths = (lh * 10.0).round().clamp(13.0, 18.0) as u8;
            settings_store.settings.gfx_line_height_tenths = tenths;
        }
        settings_store.settings.sanitize();
        i18n::set_language(settings_store.settings.language);

        let toc = TocState::from_items(&book.toc);
        let annotations =
            AnnotationManager::load_default(&book_path, book.title(), &book.package.author);
        let saved = state_store.get_progress(&book_path);
        let initial_anchor = if let Some(ch) = options.chapter_override {
            ReadingAnchor {
                chapter: ch.min(book.chapter_count().saturating_sub(1)),
                block: 0,
                byte_offset: 0,
            }
        } else {
            saved.map(|s| s.anchor()).unwrap_or_default()
        };
        let initial_mode = saved
            .map(|s| s.mode)
            .unwrap_or(settings_store.settings.reading_mode);

        let initial_eff = session.probe.effective_size();
        let size_tracker = SizeTracker::from_effective(initial_eff);
        let cols = size_tracker.cols;
        let rows = size_tracker.rows;
        let geom = compute_geometry_with_settings(
            cols,
            rows,
            false,
            &settings_store.settings,
            initial_mode,
        );

        let theme = settings_store.settings.theme;
        let colors = theme::resolve(theme, &session.probe);
        let themed = theme::is_supported(&session.probe) && theme != theme::Theme::Terminal;
        TerminalSession::set_terminal_colors(themed.then_some((colors.fg, colors.bg)))?;
        let text_palette = colors.text;
        let gfx_palette = colors.gfx;
        let (gfx_fg, gfx_bg) = (colors.fg, colors.bg);
        let sgr_pixel_supported = session.probe.sgr_pixel_1016.is_supported();
        let gfx_pixel_geom = session.probe.pixel_geometry;

        #[cfg(target_os = "macos")]
        let gfx_capable = session.probe.gfx_medium.is_supported();
        #[cfg(not(target_os = "macos"))]
        let gfx_capable = false;

        let gfx_medium = options
            .gfx_medium_override
            .filter(|m| m.is_supported())
            .unwrap_or(session.probe.gfx_medium);
        let effective_render = options
            .render_mode_override
            .unwrap_or(settings_store.settings.render_mode);
        let gfx_active = effective_render.resolves_to_graphics(gfx_capable);
        if gfx_capable && let Some(dir) = reader::fonts_dir() {
            font_store::register_downloaded(&dir);
        }

        let mut viewport = if gfx_active {
            Viewport::new_lazy_for_gfx(
                book,
                geom.content_width,
                geom.view_height,
                session.width_policy.clone(),
                settings_store.settings.layout_config(),
                initial_anchor,
                initial_mode,
            )?
        } else {
            Viewport::new_with_config(
                book,
                geom.content_width,
                geom.view_height,
                session.width_policy.clone(),
                settings_store.settings.layout_config(),
                initial_anchor,
                initial_mode,
            )?
        };
        let (parse_us, layout_us) = viewport.take_perf_us();

        let show_first_run = !state_store.has_seen_first_run_hint();
        if show_first_run {
            let _ = state_store.mark_first_run_hint_seen();
        }
        let mode_toasts = ToastState::new(show_first_run);
        let startup_notice_toast = startup_gfx_fallback_notice(effective_render, gfx_capable);
        if startup_notice_toast.is_some() {
            perf.log_warning(
                "graphics mode requested but terminal lacks Kitty graphics support; falling back to text mode",
            );
        }

        let mut sgr_pixel_active = false;
        #[cfg(target_os = "macos")]
        let mut gfx_backend = if gfx_active {
            let img_loader = viewport.window.book.spawn_image_loader().ok();
            let mut backend = GfxBackend::new(
                gfx_medium,
                gfx_pixel_geom,
                gfx_fg,
                gfx_bg,
                gfx_palette,
                img_loader,
            );
            backend.sync_from_anchor(
                &mut viewport.window,
                &settings_store.settings,
                geom,
                initial_anchor,
            )?;
            TerminalSession::mark_gfx_active();
            if sgr_pixel_supported && TerminalSession::set_sgr_pixel_mouse(true).is_ok() {
                sgr_pixel_active = true;
            }
            Some(backend)
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let _ = &mut gfx_backend;

        let active_palette = if gfx_active {
            gfx_palette
        } else {
            text_palette
        };

        perf.log_info(&format!(
            "render={} medium={} cell_px={}x{} dpi={:.2} sgr1016={} osc_fg_bg={}",
            if gfx_active { "gfx" } else { "text" },
            gfx_medium.as_str(),
            gfx_pixel_geom.cell_w,
            gfx_pixel_geom.cell_h,
            gfx_pixel_geom.dpi_scale(),
            u8::from(sgr_pixel_active),
            u8::from(session.probe.fg.is_some() && session.probe.bg.is_some()),
        ));

        let mut settings_ui = SettingsOverlayState::default();
        settings_ui.set_gfx_active(gfx_active);

        let _ = state_store.update_and_save(&book_path, initial_anchor, viewport.mode);

        let mut app = Self {
            book_path,
            viewport,
            toc,
            selection: None,
            state_store,
            settings_store,
            help: HelpState::default(),
            settings_ui,
            mode_toasts,
            palette: active_palette,
            text_palette,
            gfx_palette,
            gfx_fg,
            gfx_bg,
            gfx_capable,
            gfx_active,
            gfx_medium,
            gfx_pixel_geom,
            sgr_pixel_supported,
            sgr_pixel_active,
            cli_render_override: options.render_mode_override,
            pending_gfx_wire: Vec::new(),
            last_gfx_layout_us: 0,
            last_gfx_raster_us: 0,
            last_gfx_encode_us: 0,
            last_gfx_cache_hit: false,
            #[cfg(target_os = "macos")]
            gfx: gfx_backend,
            gfx_toc_scroll: 0,
            gfx_toc_last_cursor: usize::MAX,
            gfx_ann_scroll: 0,
            gfx_ann_last_cursor: usize::MAX,
            policy: session.width_policy.clone(),
            renderer: FrameRenderer::new(cols, rows),
            perf,
            cols,
            rows,
            size_tracker,
            last_visible_rows: Vec::new(),
            last_visible_rows_right: None,
            last_toc_rows: Vec::new(),
            last_click: None,
            last_wheel_event: None,
            last_page_flip_wheel: None,
            resize_settle_at: None,
            dirty: true,
            quit: false,
            annotations,
            panel_tab: PanelTab::Toc,
            ann_list: AnnotationListState::default(),
            last_tab_bar: TabBarHit::default(),
            popover: PopoverState::None,
            last_popover_hits: PopoverHitMap::default(),
            last_note_markers: Vec::new(),
            flash: None,
            last_flash_bright: false,
            notice_toast: startup_notice_toast,
            pending_auto_copy: false,
            last_activity: Instant::now(),
            chrome_faded: false,
            state_dirty_since: None,
            x: ReaderState::new(session.probe.clone(), theme),
        };

        if let Some((c, r)) = app.size_tracker.reconcile_winsize(probe::query_winsize()) {
            app.apply_resize_inner(c, r, true)?;
        }

        let t_first = Instant::now();
        let write_bytes = app.draw_and_present("startup")?;
        let first_frame_us = t_first.elapsed().as_micros() as u64;
        app.perf
            .log_startup(open_us, parse_us, layout_us, first_frame_us, write_bytes);

        let result = app.event_loop();
        let final_anchor = app.current_anchor();
        app.record_shelf();
        let _ = app
            .state_store
            .update_and_save(&app.book_path, final_anchor, app.viewport.mode);
        app.annotations.flush_if_dirty();
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &mut app.gfx {
            // The next book draws into the same screen.
            use std::io::Write;
            let mut wire = Vec::new();
            gfx.clear_displayed_images(&mut wire);
            let mut stdout = io::stdout().lock();
            stdout.write_all(&wire)?;
            stdout.flush()?;
        }
        result.map(|()| match app.x.next_book.take() {
            Some(next) => ReadingEnd::NextBook(Box::new(next)),
            None => ReadingEnd::Closed(app.farewell()),
        })
    }

    fn event_loop(&mut self) -> io::Result<()> {
        while !self.quit {
            if let Some(deadline) = self.resize_settle_at
                && Instant::now() >= deadline
            {
                self.resize_settle_at = None;
                let (eff, fresh_px) = probe::query_effective_size_and_pixels(self.gfx_capable);
                if let Some(msg) = eff.warning_message() {
                    self.perf.log_warning(&msg);
                }
                let dpi_changed =
                    fresh_px.is_some_and(|px| self.apply_fresh_gfx_pixel_geometry(px));
                if let Some((nc, nr)) = self.size_tracker.apply_verified(eff) {
                    self.apply_resize_inner(nc, nr, false)?;
                    self.draw_and_present("resize_settle")?;
                } else if dpi_changed {
                    let anchor = self.current_anchor();
                    self.sync_gfx_to_anchor(anchor)?;
                    self.renderer.mark_full_redraw();
                    self.draw_and_present("dpi_change")?;
                }
            }

            if self.tick_ui_timers() {
                self.draw_and_present("ui_timer")?;
            }

            self.viewport.window.poll_prefetched();
            if self.poll_gfx_background()? {
                self.draw_and_present("img_ready")?;
            }

            let timeout = self.next_poll_timeout();

            if !event::poll(timeout)? {
                if let Some((nc, nr)) = self.size_tracker.reconcile_winsize(probe::query_winsize())
                {
                    self.apply_resize(nc, nr)?;
                    self.draw_and_present("idle_winsize")?;
                }
                continue;
            }

            let mut batch = Vec::with_capacity(8);
            batch.push(event::read()?);
            while event::poll(Duration::ZERO)? {
                batch.push(event::read()?);
            }

            let mut event_label = self.process_event_batch(batch)?;
            if self.quit {
                break;
            }

            if let Some((nc, nr)) = self.size_tracker.reconcile_winsize(probe::query_winsize()) {
                self.apply_resize(nc, nr)?;
                event_label = "input_winsize";
            }

            if self.dirty {
                self.draw_and_present(event_label)?;
            }
        }
        Ok(())
    }

    fn process_event_batch(&mut self, batch: Vec<Event>) -> io::Result<&'static str> {
        let mut latest_resize: Option<(u16, u16)> = None;
        let mut reader_wheel_delta: i32 = 0;
        let mut toc_wheel_delta: i32 = 0;
        let mut label: &'static str = "event";

        if !batch.is_empty() {
            // A long silence means the reader walked away, not a very long page.
            let gap = self.last_activity.elapsed();
            if gap <= Duration::from_secs(180) {
                self.x.reading_ms += gap.as_millis() as u64;
            }
            self.last_activity = Instant::now();
            if self.chrome_faded {
                self.chrome_faded = false;
                self.dirty = true;
            }
        }

        for ev in batch {
            match ev {
                Event::Resize(c, r) => {
                    latest_resize = Some((c, r));
                }
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    label = self.handle_key(key)?;
                    if self.quit {
                        return Ok("quit");
                    }
                }
                Event::Paste(text) => {
                    if let Some(picker) = &mut self.x.picker {
                        let event = picker.insert_str(&text);
                        label = self.handle_picker_event(event)?;
                    } else if let PopoverState::NoteEditor(ed) = &mut self.popover {
                        ed.insert_str(&text);
                        self.dirty = true;
                        label = "note_paste";
                    }
                }
                Event::Mouse(mouse) => {
                    let (cell_col, cell_row, px_x, px_y) =
                        self.decode_mouse_coords(mouse.column, mouse.row);
                    let cell_mouse = MouseEvent {
                        column: cell_col,
                        row: cell_row,
                        ..mouse
                    };
                    match mouse.kind {
                        MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                            if self.is_lightbox_open() {
                                continue;
                            }
                            let dir = if matches!(mouse.kind, MouseEventKind::ScrollDown) {
                                1
                            } else {
                                -1
                            };
                            if let Some(picker) = &mut self.x.picker {
                                let event = picker.move_cursor(dir as isize);
                                label = self.handle_picker_event(event)?;
                                continue;
                            }
                            if self.gfx_active {
                                if self.help.is_open {
                                    self.scroll_gfx_help(dir as isize);
                                    continue;
                                }
                                if self.settings_ui.is_open || self.popover.is_note_editor() {
                                    continue;
                                }
                                let geom = self.geometry();
                                let wheel_in_toc = self.toc.is_open
                                    && (geom.toc.mode == TocLayoutMode::Overlay
                                        || self.gfx_point_in_panel(px_x, px_y));
                                if wheel_in_toc {
                                    toc_wheel_delta += dir;
                                } else {
                                    reader_wheel_delta += dir;
                                }
                            } else if self.help.is_open {
                                if self.help.handle_mouse(cell_mouse, self.cols, self.rows)
                                    != HelpAction::Noop
                                {
                                    self.dirty = true;
                                    label = "help_wheel";
                                }
                            } else if self.settings_ui.is_open {
                                let act = self.settings_ui.handle_mouse(
                                    cell_mouse,
                                    &mut self.settings_store.settings,
                                    self.cols,
                                    self.rows,
                                );
                                label = self.handle_settings_action(act)?;
                            } else if self.popover.is_note_editor() {
                                continue;
                            } else {
                                let geom = self.geometry();
                                let wheel_in_toc = self.toc.is_open
                                    && (geom.toc.mode == TocLayoutMode::Overlay
                                        || geom.toc.contains(cell_col, cell_row));
                                if wheel_in_toc {
                                    toc_wheel_delta += dir;
                                } else {
                                    reader_wheel_delta += dir;
                                }
                            }
                        }
                        _ => {
                            label = self.handle_mouse(mouse)?;
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some((c, r)) = latest_resize {
            let fresh = probe::query_winsize().or(Some((c, r)));
            if let Some((nc, nr)) = self.size_tracker.reconcile_winsize(fresh) {
                self.apply_resize(nc, nr)?;
            } else if c != self.cols || r != self.rows {
                self.apply_resize(c, r)?;
            } else {
                self.resize_settle_at =
                    Some(Instant::now() + Duration::from_millis(RESIZE_SETTLE_MS));
            }
            label = "resize";
        }

        if toc_wheel_delta != 0 {
            let geom = self.geometry();
            if self.gfx_active {
                self.scroll_gfx_panel((toc_wheel_delta * 3) as isize);
            } else if self.panel_tab == PanelTab::Annotations {
                let book = &self.viewport.window.book;
                self.ann_list.scroll_by(
                    (toc_wheel_delta * 3) as isize,
                    self.annotations.annotations(),
                    |ch| book.chapter_title(ch).to_owned(),
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                );
            } else {
                self.toc.scroll_by(
                    (toc_wheel_delta * 3) as isize,
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                );
            }
            self.dirty = true;
            label = "toc_wheel";
        }

        if reader_wheel_delta != 0 {
            if matches!(
                self.popover,
                PopoverState::Highlight { .. } | PopoverState::Footnote { .. }
            ) {
                self.popover = PopoverState::None;
                self.selection = None;
                self.dirty = true;
            }
            self.handle_reader_wheel(reader_wheel_delta)?;
            label = "wheel";
        }

        Ok(label)
    }

    fn apply_resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        self.apply_resize_inner(cols, rows, true)
    }

    fn apply_resize_inner(
        &mut self,
        cols: u16,
        rows: u16,
        schedule_settle: bool,
    ) -> io::Result<()> {
        let anchor = self.current_anchor();
        let cols = cols.max(1);
        let rows = rows.max(1);
        self.cols = cols;
        self.rows = rows;
        self.gfx_pixel_geom.cols = cols;
        self.gfx_pixel_geom.rows = rows;
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &mut self.gfx {
            gfx.pixel_geom.cols = cols;
            gfx.pixel_geom.rows = rows;
            gfx.force_retransmit();
        }
        if !is_terminal_too_small(cols, rows) {
            let geom = self.geometry();
            if self.gfx_active {
                self.viewport.set_pending_geometry(
                    geom.content_width,
                    geom.view_height,
                    self.settings_store.settings.layout_config(),
                );
            } else {
                self.viewport.resize(geom.content_width, geom.view_height)?;
            }
            self.sync_gfx_to_anchor(anchor)?;
            if self.toc.is_open {
                if geom.toc.mode == TocLayoutMode::Overlay && !self.toc.focused {
                    self.toc.close();
                } else {
                    self.toc.ensure_cursor_visible(
                        geom.toc.inner_w,
                        geom.toc.list_h,
                        &self.policy,
                        false,
                    );
                }
            }
        }
        self.renderer.resize(cols, rows);
        if schedule_settle {
            self.resize_settle_at = Some(Instant::now() + Duration::from_millis(RESIZE_SETTLE_MS));
        }
        self.dirty = true;
        Ok(())
    }

    fn handle_reader_wheel(&mut self, wheel_delta: i32) -> io::Result<()> {
        let now = Instant::now();
        let prev_wheel = self.last_wheel_event.replace(now);
        let geom = self.geometry();

        match self.viewport.mode {
            ReadingMode::Scroll => {
                if self.gfx_active {
                    #[cfg(target_os = "macos")]
                    if let Some(gfx) = &mut self.gfx {
                        let prev_ch = gfx.cur_chapter;
                        let step_px = gfx.line_step_px(&self.settings_store.settings) * 3.0;
                        if gfx.scroll_pixels(
                            &mut self.viewport.window,
                            &self.settings_store.settings,
                            geom,
                            wheel_delta as f64 * step_px,
                        )? {
                            self.dirty = true;
                            if gfx.cur_chapter != prev_ch {
                                self.save_progress_quiet();
                            }
                        }
                    }
                } else {
                    if self.viewport.scroll_lines((wheel_delta * 3) as isize)? {
                        self.dirty = true;
                    }
                }
            }
            ReadingMode::Paged => {
                let is_new_gesture = prev_wheel
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(100));
                let flip_cooldown_done = self
                    .last_page_flip_wheel
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(350));
                if is_new_gesture || flip_cooldown_done {
                    let step = geom.columns as usize;
                    let moved = if self.gfx_active {
                        self.gfx_step_page(wheel_delta > 0, geom, step)?
                    } else if wheel_delta > 0 {
                        self.viewport.next_page_step(step)?
                    } else {
                        self.viewport.prev_page_step(step)?
                    };
                    if moved {
                        self.last_page_flip_wheel = Some(now);
                        self.selection = None;
                        self.dirty = true;
                        self.save_progress_debounced();
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_key(&mut self, mut key: KeyEvent) -> io::Result<&'static str> {
        let typing = self.popover.is_note_editor() || self.x.picker.is_some();
        if !typing && let KeyCode::Char(c) = key.code {
            key.code = KeyCode::Char(i18n::ascii_punctuation(c));
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if self.popover.is_note_editor() {
            if ctrl && matches!(key.code, KeyCode::Char('l') | KeyCode::Char('L')) {
                let eff = probe::query_effective_size();
                if let Some(msg) = eff.warning_message() {
                    self.perf.log_warning(&msg);
                }
                if let Some((nc, nr)) = self.size_tracker.apply_verified(eff) {
                    self.apply_resize_inner(nc, nr, false)?;
                } else {
                    self.renderer.mark_full_redraw();
                    self.dirty = true;
                }
                return Ok("redraw");
            }
            if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
                self.popover = PopoverState::None;
                self.dirty = true;
                return Ok("note_cancel");
            }
            return self.handle_note_editor_key(key);
        }

        if ctrl && matches!(key.code, KeyCode::Char('l') | KeyCode::Char('L')) {
            let (eff, fresh_px) = probe::query_effective_size_and_pixels(self.gfx_capable);
            if let Some(msg) = eff.warning_message() {
                self.perf.log_warning(&msg);
            }
            let dpi_changed = fresh_px.is_some_and(|px| self.apply_fresh_gfx_pixel_geometry(px));
            if let Some((nc, nr)) = self.size_tracker.apply_verified(eff) {
                self.apply_resize_inner(nc, nr, false)?;
            } else {
                if dpi_changed {
                    let anchor = self.current_anchor();
                    self.sync_gfx_to_anchor(anchor)?;
                }
                #[cfg(target_os = "macos")]
                if let Some(gfx) = &mut self.gfx {
                    gfx.force_retransmit();
                }
                self.renderer.mark_full_redraw();
                self.dirty = true;
            }
            return Ok("redraw");
        }
        if self.x.picker.is_some() {
            return self.handle_picker_key(key);
        }
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            if self.copy_active_selection()? {
                return Ok("copy");
            }
            self.quit = true;
            return Ok("quit");
        }

        if self.is_lightbox_open() {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char(' ') | KeyCode::Enter
            ) {
                self.close_lightbox();
                return Ok("lightbox_close");
            }
            return Ok("lightbox_noop");
        }

        if self.help.is_open && self.gfx_active && self.scroll_gfx_help_key(key) {
            return Ok("help_scroll");
        }
        if self.help.is_open {
            return Ok(match self.help.handle_key(key, self.cols, self.rows) {
                HelpAction::Closed => {
                    self.dirty = true;
                    "help_close"
                }
                HelpAction::Redraw => {
                    self.dirty = true;
                    "help_scroll"
                }
                HelpAction::Noop => "help_noop",
            });
        }
        if self.settings_ui.is_open {
            if matches!(key.code, KeyCode::Char('?')) && !ctrl {
                self.settings_ui.close();
                self.help.gfx = self.gfx_active;
                self.help.intro = self.help_intro();
                self.help.open();
                self.mode_toasts.dismiss_first_run_hint();
                self.dirty = true;
                return Ok("help_open");
            }
            let act = self.settings_ui.handle_key(
                key,
                &mut self.settings_store.settings,
                self.cols,
                self.rows,
            );
            return self.handle_settings_action(act);
        }

        let has_selection = self.selection.is_some_and(|s| !s.dragging);
        if matches!(key.code, KeyCode::Char('q')) && !ctrl {
            // `q` closes the topmost thing first and quits from the bare page.
            let covered =
                has_selection || self.popover.is_open() || (self.toc.is_open && self.toc.focused);
            if !covered {
                self.quit = true;
                return Ok("quit");
            }
            return self.handle_key(KeyEvent::from(KeyCode::Esc));
        }
        if matches!(key.code, KeyCode::Char('?')) && !ctrl {
            if self.toc.is_open && self.geometry().toc.mode == TocLayoutMode::Overlay {
                self.toc.close();
            }
            if matches!(self.popover, PopoverState::Highlight { .. }) {
                self.popover = PopoverState::None;
            }
            self.help.gfx = self.gfx_active;
            self.help.intro = self.help_intro();
            self.help.open();
            self.mode_toasts.dismiss_first_run_hint();
            self.dirty = true;
            return Ok("help_open");
        }
        let s_opens_settings = !has_selection && !self.popover.is_open();
        if !ctrl
            && (key.code == KeyCode::Char(',')
                || (key.code == KeyCode::Char('s') && s_opens_settings))
        {
            if self.toc.is_open && self.geometry().toc.mode == TocLayoutMode::Overlay {
                self.toc.close();
            }
            if matches!(self.popover, PopoverState::Highlight { .. }) {
                self.popover = PopoverState::None;
            }
            self.settings_store.settings.reading_mode = self.viewport.mode;
            self.settings_ui.open_for_mode(self.gfx_active);
            self.dirty = true;
            return Ok("settings_open");
        }

        if self.toc.is_open && self.toc.focused {
            let geom = self.geometry();
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            if !ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char(']')) {
                self.switch_panel_tab(self.panel_tab.toggled());
                return Ok("panel_tab");
            }
            if !ctrl && matches!(key.code, KeyCode::Char('i')) {
                if self.panel_tab == PanelTab::Annotations {
                    self.toc.close();
                    self.sync_viewport_geometry()?;
                    self.dirty = true;
                    return Ok("ann_close");
                }
                self.switch_panel_tab(PanelTab::Annotations);
                return Ok("panel_tab");
            }
            if self.panel_tab == PanelTab::Annotations {
                return self.handle_annotation_list_key(key);
            }
            match key.code {
                KeyCode::Tab | KeyCode::Char('t') | KeyCode::Esc => {
                    self.toc.close();
                    self.sync_viewport_geometry()?;
                    self.dirty = true;
                    return Ok("toc_close");
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    self.toc
                        .move_down(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_nav");
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    self.toc
                        .move_up(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_nav");
                }
                KeyCode::Char('H') => {
                    self.toc
                        .collapse_all(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold_all");
                }
                KeyCode::Char('L') => {
                    self.toc
                        .expand_all(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold_all");
                }
                KeyCode::Char('h') if shift => {
                    self.toc
                        .collapse_all(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold_all");
                }
                KeyCode::Char('l') if shift => {
                    self.toc
                        .expand_all(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold_all");
                }
                KeyCode::Char('h') | KeyCode::Left => {
                    self.toc
                        .collapse_or_parent(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold");
                }
                KeyCode::Char('l') | KeyCode::Right => {
                    self.toc
                        .expand_or_child(geom.toc.inner_w, geom.toc.list_h, &self.policy);
                    self.dirty = true;
                    return Ok("toc_fold");
                }
                KeyCode::Enter => {
                    if let Some((ch, anchor)) = self.toc.selected_target() {
                        self.remember_position();
                        let target = self.jump_to_chapter_active(ch, anchor.as_deref())?;
                        self.selection = None;
                        if geom.toc.mode == TocLayoutMode::Overlay {
                            self.toc.close();
                            self.sync_viewport_geometry_at(target)?;
                        } else {
                            self.toc.focused = false;
                            self.sync_gfx_to_anchor(target)?;
                        }
                        self.save_progress_quiet();
                        self.dirty = true;
                    }
                    return Ok("toc_jump");
                }
                _ => return Ok("toc_noop"),
            }
        }

        if matches!(self.popover, PopoverState::Highlight { .. })
            && let Some(lbl) = self.handle_highlight_popover_key(key)?
        {
            return Ok(lbl);
        }

        if !matches!(key.code, KeyCode::Enter)
            && matches!(self.popover, PopoverState::Footnote { .. })
        {
            self.popover = PopoverState::None;
            self.selection = None;
            self.dirty = true;
            if key.code == KeyCode::Esc {
                return Ok("footnote_close");
            }
        }
        if let Some(label) = self.handle_reader_key(key)? {
            return Ok(label);
        }

        match key.code {
            KeyCode::Tab | KeyCode::Char('t') if !ctrl => {
                if self.toc.is_open {
                    self.toc.close();
                    self.sync_viewport_geometry()?;
                    self.dirty = true;
                    return Ok("toc_close");
                } else {
                    self.panel_tab = PanelTab::Toc;
                    self.popover = PopoverState::None;
                    let geom = self.geometry();
                    let anchor = self.current_anchor();
                    let doc = self.viewport.window.doc_ref(anchor.chapter);
                    self.toc.open_at_position(
                        anchor.chapter,
                        anchor.block,
                        doc,
                        geom.toc.inner_w,
                        geom.toc.list_h,
                        &self.policy,
                    );
                    self.gfx_toc_last_cursor = usize::MAX;
                    self.sync_viewport_geometry_at(anchor)?;
                    self.dirty = true;
                    return Ok("toc_open");
                }
            }
            KeyCode::Char('i') if !ctrl => {
                self.open_annotations_panel()?;
                return Ok("ann_open");
            }
            KeyCode::Char('a') if !ctrl => {
                return self.action_highlight_selection();
            }
            KeyCode::Char('n') if !ctrl => {
                return self.action_note_selection();
            }
            KeyCode::Esc => {
                if self.selection.take().is_some() || self.popover.is_open() {
                    self.popover = PopoverState::None;
                    self.dirty = true;
                    return Ok("sel_clear");
                }
                if self.toc.is_open {
                    self.toc.close();
                    self.sync_viewport_geometry()?;
                    self.dirty = true;
                    return Ok("toc_close");
                }
            }
            KeyCode::Char('y') if !ctrl => {
                if self.copy_active_selection()? {
                    self.popover = PopoverState::None;
                    self.mode_toasts.trigger_copy_flash();
                    self.dirty = true;
                    return Ok("copy");
                }
            }
            KeyCode::Char('m') if !ctrl => {
                self.set_reading_mode(self.viewport.mode.toggled())?;
                self.mode_toasts.trigger_label(match self.viewport.mode {
                    ReadingMode::Paged => tr("Pages", "左右翻页"),
                    ReadingMode::Scroll => tr("Scroll", "上下滚动"),
                });
                self.save_settings();
                return Ok("mode_toggle");
            }
            KeyCode::Char('{') => {
                let ch = self.current_chapter();
                if ch > 0 {
                    let target_ch = ch - 1;
                    let target = self.jump_to_chapter_active(target_ch, None)?;
                    self.sync_gfx_to_anchor(target)?;
                    self.selection = None;
                    self.save_progress_quiet();
                    self.dirty = true;
                    return Ok("prev_chapter");
                }
            }
            KeyCode::Char('}') => {
                let ch = self.current_chapter();
                if ch + 1 < self.viewport.window.chapter_count() {
                    let target_ch = ch + 1;
                    let target = self.jump_to_chapter_active(target_ch, None)?;
                    self.sync_gfx_to_anchor(target)?;
                    self.selection = None;
                    self.save_progress_quiet();
                    self.dirty = true;
                    return Ok("next_chapter");
                }
            }
            KeyCode::Char('g') | KeyCode::Home if !ctrl => {
                self.remember_position();
                let ch = self.current_chapter();
                let target = self.jump_to_chapter_active(ch, None)?;
                self.sync_gfx_to_anchor(target)?;
                self.selection = None;
                self.dirty = true;
                return Ok("chapter_top");
            }
            KeyCode::Char('G') | KeyCode::End if !ctrl => {
                self.remember_position();
                if self.gfx_active {
                    let geom = self.geometry();
                    #[cfg(target_os = "macos")]
                    if let Some(gfx) = &mut self.gfx {
                        gfx.jump_to_chapter_end(
                            &mut self.viewport.window,
                            &self.settings_store.settings,
                            geom,
                        )?;
                    }
                    self.selection = None;
                    self.dirty = true;
                    return Ok("chapter_end");
                }
                let ch = self.viewport.current_chapter();
                if let Some(laid) = self.viewport.window.layout_ref(ch) {
                    let last_line = laid.lines.len().saturating_sub(1);
                    let (blk, off) = laid.anchor_at_line(last_line);
                    let target = ReadingAnchor {
                        chapter: ch,
                        block: blk,
                        byte_offset: off,
                    };
                    self.jump_to_anchor(target)?;
                    self.dirty = true;
                    return Ok("chapter_end");
                }
            }
            _ => match self.viewport.mode {
                ReadingMode::Paged => return self.handle_paged_key(key),
                ReadingMode::Scroll => return self.handle_scroll_key(key),
            },
        }
        Ok("noop")
    }

    fn handle_paged_key(&mut self, key: KeyEvent) -> io::Result<&'static str> {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let geom = self.geometry();
        let step = geom.columns as usize;
        let code = match key.code {
            KeyCode::Char('d' | 'f') if ctrl => KeyCode::PageDown,
            KeyCode::Char('u' | 'b') if ctrl => KeyCode::PageUp,
            _ if ctrl => return Ok("noop"),
            code => code,
        };
        match code {
            KeyCode::Char(' ') if shift => {
                let moved = if self.gfx_active {
                    self.gfx_step_page(false, geom, step)?
                } else {
                    self.viewport.prev_page_step(step)?
                };
                if moved {
                    self.selection = None;
                    self.save_progress_debounced();
                    self.dirty = true;
                }
                Ok("prev_page")
            }
            KeyCode::Char(' ')
            | KeyCode::PageDown
            | KeyCode::Right
            | KeyCode::Char('l')
            | KeyCode::Char('j')
            | KeyCode::Down => {
                let moved = if self.gfx_active {
                    self.gfx_step_page(true, geom, step)?
                } else {
                    self.viewport.next_page_step(step)?
                };
                if moved {
                    self.selection = None;
                    self.save_progress_debounced();
                    self.dirty = true;
                }
                if !moved {
                    self.notice_book_finished();
                }
                Ok("next_page")
            }
            KeyCode::PageUp
            | KeyCode::Left
            | KeyCode::Char('h')
            | KeyCode::Char('k')
            | KeyCode::Up
            | KeyCode::Char('b') => {
                let moved = if self.gfx_active {
                    self.gfx_step_page(false, geom, step)?
                } else {
                    self.viewport.prev_page_step(step)?
                };
                if moved {
                    self.selection = None;
                    self.save_progress_debounced();
                    self.dirty = true;
                }
                Ok("prev_page")
            }
            _ => Ok("noop"),
        }
    }

    fn handle_scroll_key(&mut self, key: KeyEvent) -> io::Result<&'static str> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let page = match key.code {
            KeyCode::Char(' ') if !ctrl => Some(!shift),
            KeyCode::PageDown | KeyCode::Right => Some(true),
            KeyCode::PageUp | KeyCode::Left => Some(false),
            KeyCode::Char('l') if !ctrl => Some(true),
            KeyCode::Char('h' | 'b') if !ctrl => Some(false),
            KeyCode::Char('f') if ctrl => Some(true),
            KeyCode::Char('b') if ctrl => Some(false),
            _ => None,
        };
        if self.gfx_active {
            let geom = self.geometry();
            #[cfg(target_os = "macos")]
            if let (Some(forward), Some(gfx)) = (page, &mut self.gfx) {
                if gfx.scroll_page(
                    &mut self.viewport.window,
                    &self.settings_store.settings,
                    geom,
                    forward,
                )? {
                    self.selection = None;
                    self.dirty = true;
                    self.save_progress_debounced();
                } else if forward {
                    self.notice_book_finished();
                }
                return Ok("scroll");
            }
            #[cfg(target_os = "macos")]
            if let Some(gfx) = &mut self.gfx {
                let line_px = gfx.line_step_px(&self.settings_store.settings);
                let view_h = gfx.canvas_height_px(geom);
                let delta_px: Option<f64> = match key.code {
                    KeyCode::Char('j') | KeyCode::Down if !ctrl => Some(line_px),
                    KeyCode::Char('k') | KeyCode::Up if !ctrl => Some(-line_px),
                    KeyCode::Char('d') if ctrl => Some(view_h * 0.5),
                    KeyCode::Char('u') if ctrl => Some(-view_h * 0.5),
                    _ => None,
                };
                if let Some(d) = delta_px {
                    let prev_ch = gfx.cur_chapter;
                    if gfx.scroll_pixels(
                        &mut self.viewport.window,
                        &self.settings_store.settings,
                        geom,
                        d,
                    )? {
                        self.dirty = true;
                        if gfx.cur_chapter != prev_ch {
                            self.save_progress_quiet();
                        } else {
                            self.save_progress_debounced();
                        }
                    }
                    return Ok("scroll");
                }
            }
            return Ok("noop");
        }

        let half = (self.viewport.view_height / 2).max(1) as isize;
        let full = self.viewport.view_height.saturating_sub(2).max(1) as isize;

        let delta: Option<isize> = match key.code {
            KeyCode::Char('j') | KeyCode::Down if !ctrl => Some(1),
            KeyCode::Char('k') | KeyCode::Up if !ctrl => Some(-1),
            KeyCode::Char('d') if ctrl => Some(half),
            KeyCode::Char('u') if ctrl => Some(-half),
            _ => page.map(|forward| if forward { full } else { -full }),
        };

        if let Some(d) = delta {
            let prev_ch = self.viewport.current_chapter();
            if self.viewport.scroll_lines(d)? {
                self.dirty = true;
                if self.viewport.current_chapter() != prev_ch {
                    self.save_progress_quiet();
                } else {
                    self.save_progress_debounced();
                }
            }
            return Ok("scroll");
        }
        Ok("noop")
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) -> io::Result<&'static str> {
        if is_terminal_too_small(self.cols, self.rows) {
            return Ok("mouse_noop");
        }
        if self.is_lightbox_open() {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                self.close_lightbox();
                return Ok("lightbox_close");
            }
            return Ok("lightbox_noop");
        }
        let (col, row, px_x, px_y) = self.decode_mouse_coords(mouse.column, mouse.row);
        let cell_mouse = MouseEvent {
            column: col,
            row,
            ..mouse
        };
        if self.x.picker.is_some() {
            return self.handle_picker_mouse(mouse.kind, (col, row), (px_x, px_y));
        }
        if self.gfx_active {
            if let Some(lbl) = self.handle_gfx_modal_mouse(mouse.kind, px_x, px_y)? {
                return Ok(lbl);
            }
        } else {
            if self.help.is_open {
                return Ok(
                    match self.help.handle_mouse(cell_mouse, self.cols, self.rows) {
                        HelpAction::Closed => {
                            self.dirty = true;
                            "help_close"
                        }
                        HelpAction::Redraw => {
                            self.dirty = true;
                            "help_scroll"
                        }
                        HelpAction::Noop => "help_noop",
                    },
                );
            }
            if self.settings_ui.is_open {
                let act = self.settings_ui.handle_mouse(
                    cell_mouse,
                    &mut self.settings_store.settings,
                    self.cols,
                    self.rows,
                );
                return self.handle_settings_action(act);
            }
        }

        let geom = self.geometry();

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if self.gfx_active {
                    if let Some(lbl) = self.handle_gfx_chrome_mouse_down(px_x, px_y, geom)? {
                        return Ok(lbl);
                    }
                } else {
                    if let Some(lbl) = self.handle_popover_mouse_down(col, row)? {
                        return Ok(lbl);
                    }
                    if self.toc.is_open {
                        if geom.toc.contains(col, row) {
                            self.toc.focused = true;
                            if let Some(tab) = self.last_tab_bar.hit_test(col, row) {
                                self.switch_panel_tab(tab);
                                return Ok("panel_tab");
                            }
                            if self.panel_tab == PanelTab::Annotations {
                                return self.handle_annotation_list_click(col, row, geom);
                            }
                            let list_end = geom.toc.list_y + geom.toc.list_h as u16;
                            if row >= geom.toc.list_y
                                && row < list_end
                                && col >= geom.toc.inner_x
                                && col < geom.toc.inner_x + geom.toc.inner_w
                            {
                                let idx = self.toc.scroll_row + (row - geom.toc.list_y) as usize;
                                let rel_col = col - geom.toc.inner_x;
                                if let Some(vrow) = self.last_toc_rows.get(idx).cloned() {
                                    self.toc.cursor = vrow.visible_idx;
                                    let hit_arrow = vrow.arrow_col.is_some_and(|ac| {
                                        let aligned_ac = ac.saturating_sub(1);
                                        rel_col >= aligned_ac
                                            && rel_col <= aligned_ac.saturating_add(1)
                                    });
                                    if hit_arrow {
                                        self.toc.toggle_node(vrow.node_idx);
                                        self.dirty = true;
                                        return Ok("toc_mouse_fold");
                                    }
                                    if let Some((ch, anchor)) =
                                        self.toc.target_for_node(vrow.node_idx)
                                    {
                                        self.remember_position();
                                        self.viewport.jump_to_chapter(ch, anchor.as_deref())?;
                                        let target = self.viewport.anchor();
                                        self.selection = None;
                                        if geom.toc.mode == TocLayoutMode::Overlay {
                                            self.toc.close();
                                            self.sync_viewport_geometry_at(target)?;
                                        } else {
                                            self.toc.focused = true;
                                            self.sync_gfx_to_anchor(target)?;
                                        }
                                        self.save_progress_quiet();
                                        self.dirty = true;
                                        return Ok("toc_mouse_jump");
                                    }
                                }
                            }
                            self.dirty = true;
                            return Ok("toc_click");
                        } else if geom.toc.mode == TocLayoutMode::Overlay {
                            self.toc.close();
                            self.dirty = true;
                            return Ok("toc_close");
                        } else {
                            if self.toc.focused {
                                self.toc.focused = false;
                                self.dirty = true;
                            }
                        }
                    }

                    if let Some((_, _, _, ann_id)) = self
                        .last_note_markers
                        .iter()
                        .find(|(x0, x1, y, _)| row == *y && col >= *x0 && col < *x1)
                        .cloned()
                    {
                        self.selection = None;
                        self.popover = PopoverState::Highlight { ann_id };
                        self.dirty = true;
                        return Ok("hl_popover");
                    }
                }

                let now = Instant::now();
                let click_count = match self.last_click {
                    Some((prev_t, prev_c, prev_r, count))
                        if now.saturating_duration_since(prev_t) <= Duration::from_millis(400)
                            && prev_r == row
                            && prev_c.abs_diff(col) <= 1 =>
                    {
                        if count >= 3 {
                            1
                        } else {
                            count + 1
                        }
                    }
                    _ => 1,
                };
                self.last_click = Some((now, col, row, click_count));

                if let Some((ch, hit)) = self.hit_test_body(col, row, px_x, px_y, false) {
                    if click_count == 2 {
                        if let Some(doc) = self.viewport.window.doc_ref(ch) {
                            let (ws, we) =
                                word_bounds_at(doc, hit.block_idx, hit.byte_start, hit.byte_end);
                            self.selection = Some(Selection::from_range(ch, ws, we));
                            self.popover = PopoverState::Selection;
                            self.pending_auto_copy = true;
                            self.dirty = true;
                            return Ok("sel_word");
                        }
                    } else if click_count == 3 {
                        if let Some(doc) = self.viewport.window.doc_ref(ch)
                            && let Some((ps, pe)) = paragraph_bounds(doc, hit.block_idx)
                        {
                            self.selection = Some(Selection::from_range(ch, ps, pe));
                            self.popover = PopoverState::Selection;
                            self.pending_auto_copy = true;
                            self.dirty = true;
                            return Ok("sel_para");
                        }
                    } else {
                        self.selection =
                            Some(Selection::start_drag(ch, hit.byte_start, hit.byte_end));
                        self.popover = PopoverState::None;
                        self.pending_auto_copy = false;
                        self.dirty = true;
                        return Ok("sel_start");
                    }
                } else if self.try_open_lightbox_at(px_x, px_y) {
                    return Ok("lightbox_open");
                } else if self.selection.take().is_some() || self.popover.is_open() {
                    self.popover = PopoverState::None;
                    self.pending_auto_copy = false;
                    self.dirty = true;
                    return Ok("sel_clear");
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = &self.selection
                    && sel.dragging
                {
                    let (top_rows, min_py, max_py) = if self.gfx_active {
                        #[cfg(target_os = "macos")]
                        {
                            let sidebar_open =
                                self.toc.is_open && geom.toc.mode == TocLayoutMode::Sidebar;
                            let c = GfxCanvasRect::from_geometry(
                                geom,
                                self.gfx_pixel_geom,
                                sidebar_open,
                            );
                            let min_y = c.header_h_px as f64;
                            let max_y =
                                (c.full_h_px.saturating_sub(c.footer_h_px) as f64 - 1.0).max(min_y);
                            (c.header_rows, min_y, max_y)
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let min_y = TOP_MARGIN as f64 * self.gfx_pixel_geom.cell_h as f64;
                            let max_y = (self.rows.saturating_sub(BOTTOM_MARGIN) as f64
                                * self.gfx_pixel_geom.cell_h as f64
                                - 1.0)
                                .max(min_y);
                            (TOP_MARGIN, min_y, max_y)
                        }
                    } else {
                        let min_y = TOP_MARGIN as f64 * self.gfx_pixel_geom.cell_h as f64;
                        let max_y = (self.rows.saturating_sub(BOTTOM_MARGIN) as f64
                            * self.gfx_pixel_geom.cell_h as f64
                            - 1.0)
                            .max(min_y);
                        (TOP_MARGIN, min_y, max_y)
                    };

                    if self.viewport.mode == ReadingMode::Scroll {
                        if self.gfx_active {
                            #[cfg(target_os = "macos")]
                            if let Some(gfx) = &mut self.gfx {
                                let step_px = gfx.line_step_px(&self.settings_store.settings);
                                if row < top_rows {
                                    let _ = gfx.scroll_pixels(
                                        &mut self.viewport.window,
                                        &self.settings_store.settings,
                                        geom,
                                        -step_px,
                                    );
                                } else if row >= self.rows.saturating_sub(BOTTOM_MARGIN) {
                                    let _ = gfx.scroll_pixels(
                                        &mut self.viewport.window,
                                        &self.settings_store.settings,
                                        geom,
                                        step_px,
                                    );
                                }
                            }
                        } else if row < TOP_MARGIN {
                            let _ = self.viewport.scroll_lines(-1);
                            self.last_visible_rows = self.viewport.visible_rows()?;
                        } else if row >= self.rows.saturating_sub(BOTTOM_MARGIN) {
                            let _ = self.viewport.scroll_lines(1);
                            self.last_visible_rows = self.viewport.visible_rows()?;
                        }
                    }
                    let clamped_row = row.clamp(
                        TOP_MARGIN,
                        self.rows.saturating_sub(BOTTOM_MARGIN + 1).max(TOP_MARGIN),
                    );
                    let clamped_py = px_y.clamp(min_py, max_py);
                    if let Some((ch, hit)) =
                        self.hit_test_body(col, clamped_row, px_x, clamped_py, true)
                        && let Some(sel_mut) = &mut self.selection
                    {
                        sel_mut.update_drag(ch, hit.byte_start, hit.byte_end);
                        self.dirty = true;
                        return Ok("sel_drag");
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left)
                if self.selection.is_some_and(|s| s.dragging) || self.pending_auto_copy =>
            {
                let mut clip = SystemClipboard;
                match handle_selection_mouse_up(
                    &mut self.selection,
                    &mut self.pending_auto_copy,
                    self.settings_store.settings.auto_copy_on_select,
                    &mut self.viewport.window,
                    &mut clip,
                )? {
                    ReleaseOutcome::Cleared => {
                        let hit = self.hit_test_body(col, row, px_x, px_y, false);
                        if let Some((ch, h)) = hit
                            && self.follow_link_at(ch, h.byte_start)?
                        {
                            return Ok("link_click");
                        }
                        if let Some((ch, hit)) = hit
                            && let Some(hl) =
                                self.annotations.hit_test(ch, hit.byte_start, hit.byte_end)
                        {
                            self.popover = PopoverState::Highlight {
                                ann_id: hl.id.clone(),
                            };
                        } else {
                            self.popover = PopoverState::None;
                        }
                    }
                    ReleaseOutcome::Selected { copied } => {
                        self.popover = PopoverState::Selection;
                        if copied {
                            self.mode_toasts.trigger_copy_flash();
                        }
                    }
                }
                self.dirty = true;
                return Ok("sel_end");
            }
            _ => {}
        }
        Ok("mouse_noop")
    }

    fn hit_test_screen(
        &self,
        screen_col: u16,
        screen_row: u16,
        clamped: bool,
    ) -> Option<(usize, crate::layout::HitResult)> {
        if screen_row < TOP_MARGIN {
            return None;
        }
        let body_row = (screen_row - TOP_MARGIN) as usize;
        let geom = self.geometry();

        let (rows_slice, col_x) = if let (Some(right_x), Some(right_rows)) =
            (geom.reader_right_x, self.last_visible_rows_right.as_ref())
        {
            if !clamped {
                if screen_col >= geom.reader_x
                    && screen_col < geom.reader_x + geom.content_width + 2
                {
                    (&self.last_visible_rows, geom.reader_x)
                } else if screen_col >= right_x && screen_col < right_x + geom.content_width + 2 {
                    (right_rows, right_x)
                } else {
                    return None;
                }
            } else {
                let midpoint = geom.reader_x + geom.content_width + COLUMN_GAP / 2;
                if screen_col < midpoint {
                    (&self.last_visible_rows, geom.reader_x)
                } else if matches!(
                    right_rows.get(body_row),
                    Some(ScreenRow::ChapterLine { .. })
                ) {
                    (right_rows, right_x)
                } else {
                    (&self.last_visible_rows, geom.reader_x)
                }
            }
        } else {
            (&self.last_visible_rows, geom.reader_x)
        };

        // Double spacing leaves blank rows between lines; aim at the text next to them.
        let has_text = |row: usize| match rows_slice.get(row) {
            Some(&ScreenRow::ChapterLine {
                chapter_idx,
                line_idx,
            }) => self
                .viewport
                .window
                .layout_ref(chapter_idx)
                .is_some_and(|l| !l.line_cells(line_idx).is_empty()),
            _ => false,
        };
        let body_row = [Some(body_row), body_row.checked_sub(1), Some(body_row + 1)]
            .into_iter()
            .flatten()
            .find(|&r| has_text(r))?;
        let ScreenRow::ChapterLine {
            chapter_idx,
            line_idx,
        } = *rows_slice.get(body_row)?
        else {
            return None;
        };

        let laid = self.viewport.window.layout_ref(chapter_idx)?;

        if !clamped {
            if screen_col < col_x || screen_col >= col_x + geom.content_width + 2 {
                return None;
            }
            let rel_col = screen_col - col_x;
            laid.hit_test(line_idx, rel_col).map(|h| (chapter_idx, h))
        } else {
            let rel_col = screen_col.saturating_sub(col_x);
            laid.hit_test_clamped(line_idx, rel_col)
                .map(|h| (chapter_idx, h))
        }
    }

    fn copy_active_selection(&mut self) -> io::Result<bool> {
        let Some(sel) = self.selection else {
            return Ok(false);
        };
        let text = sel.extract_text(&mut self.viewport.window);
        if text.is_empty() {
            return Ok(false);
        }
        let mut stdout = io::stdout();
        copy_text(&text, &mut stdout)?;
        Ok(true)
    }

    fn jump_to_chapter_active(
        &mut self,
        chapter_idx: usize,
        anchor_id: Option<&str>,
    ) -> io::Result<ReadingAnchor> {
        if self.gfx_active {
            let ch = chapter_idx.min(self.viewport.window.chapter_count().saturating_sub(1));
            let (doc, _) = self.viewport.window.get_doc(ch)?;
            let (blk, off) = anchor_id
                .and_then(|id| doc.anchors.get(id).copied())
                .unwrap_or((0, 0));
            let target = ReadingAnchor {
                chapter: ch,
                block: blk,
                byte_offset: off,
            };
            self.viewport.set_anchor_lazy(target);
            self.viewport.window.request_prefetch_neighbors(ch);
            Ok(target)
        } else {
            self.viewport.jump_to_chapter(chapter_idx, anchor_id)?;
            Ok(self.viewport.anchor())
        }
    }

    fn jump_to_anchor(&mut self, anchor: ReadingAnchor) -> io::Result<()> {
        self.viewport.jump_to_anchor(anchor)
    }

    fn save_progress_debounced(&mut self) {
        let anchor = self.current_anchor();
        self.state_store
            .update_in_memory(&self.book_path, anchor, self.viewport.mode);
        self.state_dirty_since.get_or_insert_with(Instant::now);
    }

    fn save_progress_quiet(&mut self) {
        let anchor = self.current_anchor();
        self.state_dirty_since = None;
        self.record_shelf();
        let _ = self
            .state_store
            .update_and_save(&self.book_path, anchor, self.viewport.mode);
    }

    fn record_shelf(&mut self) {
        self.state_store.add_reading_time(self.x.reading_ms / 1000);
        self.x.reading_ms %= 1000;
        let percent = self.current_percent(self.geometry().columns);
        let title = self.viewport.window.book.title().to_owned();
        self.state_store
            .record_shelf(&self.book_path, &title, percent);
    }

    #[inline]
    fn geometry(&self) -> Geometry {
        let mut geom = compute_geometry_with_settings(
            self.cols,
            self.rows,
            self.toc.is_open,
            &self.settings_store.settings,
            self.viewport.mode,
        );
        // A lone cover belongs in the middle, not on the left page of an empty spread.
        if let Some(right_x) = geom.reader_right_x
            && self
                .viewport
                .window
                .doc_ref(self.current_chapter())
                .is_some_and(ChapterDoc::is_cover_page)
        {
            geom.reader_x = (geom.reader_x + right_x) / 2;
            geom.reader_right_x = None;
            geom.columns = 1;
        }
        geom
    }

    fn sync_viewport_geometry(&mut self) -> io::Result<()> {
        let anchor = self.current_anchor();
        self.sync_viewport_geometry_at(anchor)
    }

    fn sync_viewport_geometry_at(&mut self, anchor: ReadingAnchor) -> io::Result<()> {
        if !is_terminal_too_small(self.cols, self.rows) {
            let geom = self.geometry();
            if self.gfx_active {
                self.viewport.set_pending_geometry(
                    geom.content_width,
                    geom.view_height,
                    self.settings_store.settings.layout_config(),
                );
            } else {
                self.viewport.update_layout(
                    geom.content_width,
                    geom.view_height,
                    self.settings_store.settings.layout_config(),
                )?;
            }
            self.sync_gfx_to_anchor(anchor)?;
        }
        Ok(())
    }

    fn handle_settings_action(&mut self, action: SettingsAction) -> io::Result<&'static str> {
        match action {
            SettingsAction::Noop => Ok("settings_noop"),
            SettingsAction::Redraw => {
                self.dirty = true;
                Ok("settings_nav")
            }
            SettingsAction::OpenFonts => {
                self.settings_ui.close();
                Ok(self.open_fonts())
            }
            SettingsAction::Closed => {
                self.dirty = true;
                Ok("settings_close")
            }
            SettingsAction::Changed {
                layout_changed,
                render_mode_changed,
            } => {
                i18n::set_language(self.settings_store.settings.language);
                self.apply_theme()?;
                let wanted_mode = self.settings_store.settings.reading_mode;
                if wanted_mode != self.viewport.mode {
                    self.set_reading_mode(wanted_mode)?;
                }
                if render_mode_changed {
                    self.apply_render_mode_change()?;
                } else if layout_changed {
                    self.sync_viewport_geometry()?;
                }
                self.save_settings();
                self.dirty = true;
                Ok("settings_change")
            }
        }
    }

    fn draw_and_present(&mut self, event_name: &'static str) -> io::Result<usize> {
        if self.renderer.is_full_redraw_pending() && self.gfx_active {
            #[cfg(target_os = "macos")]
            if let Some(gfx) = &mut self.gfx {
                gfx.force_retransmit();
            }
        }

        let t_paint = Instant::now();
        self.paint_frame()?;
        let paint_us = t_paint.elapsed().as_micros() as u64;

        let t_write = Instant::now();
        let mut stdout = io::stdout().lock();
        let (write_bytes, full_redraw) = if self.gfx_active {
            #[cfg(target_os = "macos")]
            {
                let wire = self
                    .gfx
                    .as_ref()
                    .map(|g| g.wire_buf.as_slice())
                    .unwrap_or(&[]);
                self.renderer.present_with_gfx(&mut stdout, wire)?
            }
            #[cfg(not(target_os = "macos"))]
            {
                self.renderer.present(&mut stdout)?
            }
        } else if !self.pending_gfx_wire.is_empty() {
            let res = self
                .renderer
                .present_with_gfx(&mut stdout, &self.pending_gfx_wire)?;
            self.pending_gfx_wire.clear();
            res
        } else {
            self.renderer.present(&mut stdout)?
        };
        if let Some((col, row)) = self.x.caret {
            use std::io::Write;
            write!(stdout, "\x1b[{};{}H", row + 1, col + 1)?;
            stdout.flush()?;
        }
        let write_us = t_write.elapsed().as_micros() as u64;

        let (parse_us, mut layout_us) = self.viewport.take_perf_us();
        if self.gfx_active {
            layout_us += self.last_gfx_layout_us;
        }
        self.perf.log_frame(FrameMetrics {
            event: event_name,
            parse_us,
            layout_us,
            paint_us,
            write_us,
            write_bytes,
            full_redraw,
            cols: self.cols,
            rows: self.rows,
            gfx_active: self.gfx_active,
            gfx_raster_us: self.last_gfx_raster_us,
            gfx_encode_us: self.last_gfx_encode_us,
            gfx_cache_hit: self.last_gfx_cache_hit,
        });

        self.dirty = false;
        Ok(write_bytes)
    }

    fn paint_frame(&mut self) -> io::Result<()> {
        let now = Instant::now();
        let geom = self.geometry();
        self.last_gfx_layout_us = 0;
        self.last_gfx_raster_us = 0;
        self.last_gfx_encode_us = 0;
        self.last_gfx_cache_hit = false;

        let muted_style = CellStyle {
            fg: self.palette.muted_fg,
            bg: Color::Default,
            attrs: if self.palette.muted_dim {
                CellAttrs::DIM
            } else {
                CellAttrs::NONE
            },
            ..CellStyle::default()
        };
        let faint_style = CellStyle {
            fg: self.palette.faint_fg,
            bg: Color::Default,
            attrs: if self.palette.faint_dim {
                CellAttrs::DIM
            } else {
                CellAttrs::NONE
            },
            ..CellStyle::default()
        };
        let chrome_style = if self.chrome_faded && self.palette.has_osc_colors {
            faint_style
        } else {
            muted_style
        };

        self.renderer.grid_mut().clear();

        let too_small = is_terminal_too_small(self.cols, self.rows);
        self.x.caret = None;
        self.x.picker_hits = Default::default();
        #[cfg(target_os = "macos")]
        let gfx_rows = self
            .gfx
            .as_ref()
            .filter(|_| self.gfx_active)
            .map(GfxBackend::picker_max_rows);
        #[cfg(not(target_os = "macos"))]
        let gfx_rows = None;
        if let Some(picker) = &mut self.x.picker {
            picker.set_view_rows(gfx_rows.unwrap_or_else(|| PickerState::max_rows_for(self.rows)));
        }
        let narrow_toc_overlay = self.toc.is_open
            && geom.toc.mode == TocLayoutMode::Overlay
            && !self.help.is_open
            && !self.settings_ui.is_open
            && self.x.picker.is_none();

        if self.gfx_active {
            self.last_popover_hits = PopoverHitMap::default();
            self.last_note_markers.clear();

            let flash_bright_id = self
                .flash
                .as_ref()
                .filter(|f| !f.is_expired(now) && f.is_bright(now))
                .map(|f| f.ann_id.clone());
            let copy_flash_active = self.mode_toasts.is_copy_flash_active(now);
            let active_hl_popover_id = self.popover.highlight_id().map(ToOwned::to_owned);

            #[cfg(target_os = "macos")]
            {
                let chrome = self.build_gfx_chrome_state(now, geom, too_small);
                let gfx_res = if let Some(gfx) = &mut self.gfx {
                    gfx.render_frame(
                        &mut self.viewport.window,
                        &mut self.annotations,
                        &self.settings_store.settings,
                        geom,
                        self.viewport.mode,
                        self.selection,
                        copy_flash_active,
                        flash_bright_id.as_deref(),
                        active_hl_popover_id.as_deref(),
                        &chrome,
                    )?
                } else {
                    GfxFrameResult::default()
                };
                self.last_gfx_layout_us = gfx_res.layout_us;
                self.last_gfx_raster_us = gfx_res.raster_us;
                self.last_gfx_encode_us = gfx_res.encode_us;
                self.last_gfx_cache_hit = gfx_res.cache_hit;
                self.x.caret = self
                    .gfx
                    .as_ref()
                    .and_then(|g| g.ui_hits.caret_px)
                    .map(|(x, y)| {
                        let g = self.gfx_pixel_geom;
                        (
                            (x / g.cell_w.max(1) as f64) as u16,
                            (y / g.cell_h.max(1) as f64) as u16,
                        )
                    });
            }
            // With nothing opaque on top, a terminal that ignores conceal would show the words twice.
            if !too_small && !self.settings_store.settings.gfx_transparent {
                self.paint_page_text()?;
            }
            return Ok(());
        }

        let (left_rows, right_rows) = self.viewport.visible_spread_rows(geom.columns)?;
        self.last_visible_rows = left_rows;
        self.last_visible_rows_right = right_rows;

        if too_small {
            paint_too_small(self.renderer.grid_mut(), &self.policy, muted_style);
            return Ok(());
        }

        if narrow_toc_overlay {
            self.last_popover_hits = PopoverHitMap::default();
            self.last_note_markers.clear();
            self.paint_toc(geom);
            self.paint_active_toast(muted_style, 0, None);
            return Ok(());
        }

        for srow in self
            .last_visible_rows
            .iter()
            .chain(self.last_visible_rows_right.iter().flatten())
        {
            if let ScreenRow::ChapterLine { chapter_idx, .. } = *srow
                && let Some(doc) = self.viewport.window.doc_ref(chapter_idx)
            {
                self.annotations.ensure_chapter_resolved(doc);
            }
        }

        let mut paint_ctx = ColumnPaintCtx {
            flash_bright_id: self
                .flash
                .as_ref()
                .filter(|f| !f.is_expired(now) && f.is_bright(now))
                .map(|f| f.ann_id.clone()),
            copy_flash_active: self.mode_toasts.is_copy_flash_active(now),
            active_hl_popover_id: self.popover.highlight_id().map(ToOwned::to_owned),
            selection_anchor: None,
            active_hl_anchor: None,
            note_line_last: HashMap::new(),
        };

        if self.settings_store.settings.show_chapter_title {
            let title = self.header_title();
            if !title.is_empty() {
                let area_w = if geom.columns >= 2 {
                    geom.content_width
                        .saturating_mul(2)
                        .saturating_add(COLUMN_GAP)
                } else {
                    geom.content_width
                };
                let fitted = truncate_to_width(&title, area_w, &self.policy);
                let tx = geom.reader_x;
                self.renderer.grid_mut().put_str(
                    tx,
                    0,
                    area_w,
                    &fitted,
                    &self.policy,
                    chrome_style,
                );
            }
        }

        let left_snapshot = std::mem::take(&mut self.last_visible_rows);
        self.paint_column(
            geom.reader_x,
            geom.content_width,
            &left_snapshot,
            muted_style,
            faint_style,
            &mut paint_ctx,
        );
        self.last_visible_rows = left_snapshot;
        if let Some(right_x) = geom.reader_right_x
            && let Some(right_snapshot) = self.last_visible_rows_right.take()
        {
            self.paint_column(
                right_x,
                geom.content_width,
                &right_snapshot,
                muted_style,
                faint_style,
                &mut paint_ctx,
            );
            self.last_visible_rows_right = Some(right_snapshot);
        }

        self.last_note_markers.clear();
        let marker_w = self.policy.str_width("✎") as u16;
        let mut occupied_marker_slots: Vec<(u16, u16)> = Vec::new();
        for (ann_id, (y, col_margin_x, last_right_x)) in paint_ctx.note_line_last {
            let mx = if col_margin_x + marker_w <= self.cols {
                col_margin_x
            } else if last_right_x + 1 + marker_w <= self.cols {
                last_right_x + 1
            } else {
                continue;
            };
            if occupied_marker_slots.contains(&(y, mx)) {
                continue;
            }
            self.renderer
                .grid_mut()
                .put_str(mx, y, marker_w, "✎", &self.policy, faint_style);
            self.last_note_markers.push((mx, mx + marker_w, y, ann_id));
            occupied_marker_slots.push((y, mx));
        }

        let has_right_notice = self
            .notice_toast
            .as_ref()
            .is_some_and(|t| !t.is_expired(now) && t.align == ToastAlign::Right);
        let toast_min_x = self.popover_min_x(geom);
        if has_right_notice {
            self.paint_active_toast(muted_style, toast_min_x, None);
        } else {
            let bottom_right = self
                .mode_toasts
                .first_run_hint_label(now)
                .map(str::to_string)
                .unwrap_or_else(|| self.footer_label(geom.columns));
            let text_end = geom.reader_right_x.unwrap_or(geom.reader_x) + geom.content_width;
            let avail = text_end - geom.reader_x;
            let bottom_right = truncate_to_width(&bottom_right, avail, &self.policy);
            let prog_w = self.policy.str_width(&bottom_right) as u16;
            let prog_x = text_end.saturating_sub(prog_w);
            let prog_y = self.rows.saturating_sub(1);
            self.renderer.grid_mut().put_str(
                prog_x,
                prog_y,
                self.cols.saturating_sub(prog_x),
                &bottom_right,
                &self.policy,
                chrome_style,
            );
            self.paint_active_toast(muted_style, toast_min_x, Some(prog_x.saturating_sub(2)));
        }

        if self.toc.is_open {
            self.paint_toc(geom);
        }

        if self.x.picker.is_none() && !self.help.is_open && !self.settings_ui.is_open {
            self.paint_active_popover(geom, paint_ctx.selection_anchor, paint_ctx.active_hl_anchor);
            self.x.caret = self.last_popover_hits.caret;
            self.mode_toasts.paint_label(
                now,
                self.renderer.grid_mut(),
                &self.policy,
                &self.palette,
            );
        } else {
            self.last_popover_hits = PopoverHitMap::default();
        }
        if self.settings_ui.is_open {
            self.settings_ui.paint(
                self.renderer.grid_mut(),
                &self.settings_store.settings,
                &self.policy,
                &self.palette,
            );
        }
        if self.help.is_open {
            self.help
                .paint(self.renderer.grid_mut(), &self.policy, &self.palette);
        }
        if let Some(picker) = &self.x.picker {
            let hits = paint_picker(
                self.renderer.grid_mut(),
                &picker.view(),
                &self.policy,
                &self.palette,
            );
            self.x.caret = Some(hits.caret);
            self.x.picker_hits = hits;
        }

        Ok(())
    }

    fn paint_column(
        &mut self,
        col_x: u16,
        content_width: u16,
        rows: &[ScreenRow],
        muted_style: CellStyle,
        faint_style: CellStyle,
        ctx: &mut ColumnPaintCtx,
    ) {
        let col_margin_x = col_x + content_width + 1;
        for (r_idx, &srow) in rows.iter().enumerate() {
            let y = TOP_MARGIN + r_idx as u16;
            if y >= self.rows.saturating_sub(BOTTOM_MARGIN) {
                break;
            }
            match srow {
                ScreenRow::Empty => {}
                ScreenRow::ChapterDivider {
                    chapter_idx,
                    divider_row,
                } => {
                    if divider_row == 1 {
                        let ch_title = self.viewport.window.book.chapter_title(chapter_idx);
                        let has_heading = self
                            .viewport
                            .window
                            .doc_ref(chapter_idx)
                            .is_some_and(ChapterDoc::starts_with_heading);
                        let label = if ch_title.is_empty() || has_heading {
                            "────────".to_string()
                        } else {
                            format!("───  {ch_title}  ───")
                        };
                        let w = self.policy.str_width(&label) as u16;
                        let pad = content_width.saturating_sub(w) / 2;
                        self.renderer.grid_mut().put_str(
                            col_x + pad,
                            y,
                            content_width,
                            &label,
                            &self.policy,
                            faint_style,
                        );
                    }
                }
                ScreenRow::ChapterLine {
                    chapter_idx,
                    line_idx,
                } => {
                    let (Some(doc), Some(laid)) = (
                        self.viewport.window.doc_ref(chapter_idx),
                        self.viewport.window.layout_ref(chapter_idx),
                    ) else {
                        continue;
                    };
                    let Some(line) = laid.lines.get(line_idx) else {
                        continue;
                    };
                    match line.kind {
                        VisualLineKind::Blank => {}
                        VisualLineKind::Rule => {
                            let rule_len = (content_width / 2).clamp(8, 24) as usize;
                            let rule = "─".repeat(rule_len);
                            let pad = content_width.saturating_sub(rule_len as u16) / 2;
                            self.renderer.grid_mut().put_str(
                                col_x + pad,
                                y,
                                content_width,
                                &rule,
                                &self.policy,
                                faint_style,
                            );
                        }
                        VisualLineKind::Text => {
                            match &line.prefix {
                                LinePrefix::QuoteBar => {
                                    self.renderer.grid_mut().put_str(
                                        col_x,
                                        y,
                                        2,
                                        "│ ",
                                        &self.policy,
                                        faint_style,
                                    );
                                }
                                LinePrefix::ListMarker {
                                    indent_cols,
                                    marker,
                                } => {
                                    self.renderer.grid_mut().put_str(
                                        col_x + indent_cols,
                                        y,
                                        content_width.saturating_sub(*indent_cols),
                                        marker,
                                        &self.policy,
                                        muted_style,
                                    );
                                }
                                LinePrefix::None | LinePrefix::Indent(_) => {}
                            }

                            let spans = laid.line_cells(line_idx);
                            let chapter_hls = self.annotations.painted_for_chapter(chapter_idx);
                            let grid = self.renderer.grid_mut();
                            let col_limit = (col_x + content_width + 2).min(self.cols);
                            for span in spans {
                                let gx = col_x + span.col;
                                if gx + span.width as u16 > col_limit {
                                    continue;
                                }
                                let glyph = span.text(doc);
                                let mut style = CellStyle::default();
                                if line.is_heading || span.style.contains(StyleFlags::BOLD) {
                                    style.attrs = style.attrs.union(CellAttrs::BOLD);
                                }
                                let is_bold_cover_title =
                                    line.is_placeholder && span.style.contains(StyleFlags::BOLD);
                                if !is_bold_cover_title
                                    && (line.is_quote
                                        || line.is_code
                                        || line.is_placeholder
                                        || span.style.contains(StyleFlags::CODE))
                                {
                                    style.fg = self.palette.muted_fg;
                                    if self.palette.muted_dim {
                                        style.attrs = style.attrs.union(CellAttrs::DIM);
                                    }
                                }
                                if span.style.contains(StyleFlags::ITALIC) && !line.is_quote {
                                    if contains_cjk(glyph) {
                                        style.fg = self.palette.cjk_em_fg;
                                        if self.palette.cjk_em_underline {
                                            style.attrs = style.attrs.union(CellAttrs::UNDERLINE);
                                        }
                                    } else {
                                        style.attrs = style.attrs.union(CellAttrs::ITALIC);
                                    }
                                }
                                if span.style.contains(StyleFlags::LINK) {
                                    style.attrs = style.attrs.union(CellAttrs::UNDERLINE);
                                }

                                let span_x0 = gx;
                                let span_x1 = span_x0 + span.width.saturating_sub(1) as u16;
                                let span_end_x = span_x0 + span.width as u16;

                                if !chapter_hls.is_empty() {
                                    let mut winning_hl = None;
                                    for hl in &chapter_hls {
                                        if span.byte_start < hl.doc_end
                                            && span.byte_end() > hl.doc_start
                                        {
                                            if hl.has_note {
                                                let entry = ctx
                                                    .note_line_last
                                                    .entry(hl.id.clone())
                                                    .or_insert((y, col_margin_x, span_end_x));
                                                if col_margin_x > entry.1
                                                    || (col_margin_x == entry.1
                                                        && (y > entry.0
                                                            || (y == entry.0
                                                                && span_end_x > entry.2)))
                                                {
                                                    *entry = (y, col_margin_x, span_end_x);
                                                }
                                            }
                                            if ctx.active_hl_popover_id.as_deref()
                                                == Some(hl.id.as_str())
                                            {
                                                expand_anchor(
                                                    &mut ctx.active_hl_anchor,
                                                    y,
                                                    span_x0,
                                                    span_x1,
                                                );
                                            }
                                            let is_flash = ctx.flash_bright_id.as_deref()
                                                == Some(hl.id.as_str());
                                            if is_flash || winning_hl.is_none() {
                                                winning_hl = Some((hl, is_flash));
                                            } else if let Some((prev, prev_flash)) = winning_hl
                                                && !prev_flash
                                                && hl.doc_end.saturating_sub(hl.doc_start)
                                                    <= prev.doc_end.saturating_sub(prev.doc_start)
                                            {
                                                winning_hl = Some((hl, false));
                                            }
                                        }
                                    }
                                    if let Some((hl, is_flash)) = winning_hl {
                                        let hp = self.palette.paint_for(hl);
                                        if hl.style != HighlightStyle::Marker && !is_flash {
                                            style.underline = hp.dot_fg;
                                            style.attrs = style.attrs.union(
                                                if hl.style == HighlightStyle::Wave {
                                                    CellAttrs::UNDERCURL
                                                } else {
                                                    CellAttrs::UNDERLINE
                                                },
                                            );
                                        } else if hl.search_state().is_some()
                                            && self.palette.selection_reverse
                                        {
                                            style.attrs = style.attrs.union(CellAttrs::REVERSE);
                                            if hl.search_state() == Some(true) {
                                                style.attrs = style.attrs.union(CellAttrs::BOLD);
                                            }
                                        } else if is_flash {
                                            style.fg = Color::Default;
                                            style.bg = hp.flash_bg;
                                            if hp.flash_reverse {
                                                style.attrs = style.attrs.union(CellAttrs::REVERSE);
                                            }
                                        } else {
                                            style.fg = Color::Default;
                                            style.bg = hp.bg;
                                        }
                                    }
                                }

                                if let Some(sel) = &self.selection
                                    && sel.contains_span(
                                        chapter_idx,
                                        span.byte_start,
                                        span.byte_end(),
                                    )
                                {
                                    expand_anchor(&mut ctx.selection_anchor, y, span_x0, span_x1);
                                    if self.palette.selection_reverse {
                                        style.attrs = style.attrs.union(CellAttrs::REVERSE);
                                        if ctx.copy_flash_active {
                                            style.attrs = style.attrs.union(CellAttrs::BOLD);
                                        }
                                    } else {
                                        style.bg = if ctx.copy_flash_active {
                                            self.palette.selection_copy_flash_bg
                                        } else {
                                            self.palette.selection_bg
                                        };
                                        style.fg = Color::Default;
                                    }
                                }

                                grid.put_grapheme(span_x0, y, glyph, span.width, style);
                            }
                        }
                    }
                }
            }
        }
    }

    fn paint_toc(&mut self, geom: Geometry) {
        let tr = geom.toc;
        let toc_rows = self.toc.build_visual_rows(tr.inner_w, &self.policy);
        let anchor = self.current_anchor();
        let active_node = self.toc.find_node_for_position(
            anchor.chapter,
            anchor.block,
            self.viewport.window.doc_ref(anchor.chapter),
        );

        let panel_bg = match tr.mode {
            TocLayoutMode::Sidebar => self.palette.surface_bg,
            TocLayoutMode::Overlay => self.palette.surface_elevated_bg,
        };

        let grid = self.renderer.grid_mut();
        grid.fill_rect(
            tr.outer_x,
            tr.outer_y,
            tr.outer_w,
            tr.outer_h,
            self.palette.text_on(panel_bg),
        );

        self.last_tab_bar = paint_panel_tabs(
            grid,
            tr,
            self.panel_tab,
            self.annotations.len(),
            panel_bg,
            &self.policy,
            &self.palette,
        );

        if self.panel_tab == PanelTab::Annotations {
            let book = &self.viewport.window.book;
            self.ann_list.paint(
                grid,
                tr,
                self.annotations.annotations(),
                |ch| book.chapter_title(ch).to_owned(),
                self.toc.focused,
                panel_bg,
                &self.policy,
                &self.palette,
            );
            return;
        }

        let bar_w = self.policy.grapheme_width("▎").max(1);
        for i in 0..tr.list_h {
            let idx = self.toc.scroll_row + i;
            let Some(vrow) = toc_rows.get(idx) else {
                break;
            };
            let y = tr.list_y + i as u16;
            let is_cursor = self.toc.focused && vrow.visible_idx == self.toc.cursor;
            let is_active = active_node == Some(vrow.node_idx);

            let mut row_style = if is_cursor {
                let cs = self.palette.cursor_style();
                grid.fill_rect(tr.outer_x, y, tr.outer_w, 1, cs);
                cs
            } else {
                self.palette.text_on(panel_bg)
            };
            if is_active {
                row_style.attrs = row_style.attrs.union(CellAttrs::BOLD);
            }

            if is_active {
                grid.put_grapheme(tr.outer_x, y, "▎", bar_w, row_style);
            }

            let aligned_indent = vrow.indent_cols.saturating_sub(1);
            if vrow.is_first_line && vrow.has_children {
                let arrow = if vrow.expanded { "⌄" } else { "›" };
                let arrow_w = self.policy.grapheme_width(arrow).max(1);
                let arrow_style = if (is_cursor && self.palette.toc_cursor_reverse) || is_active {
                    row_style
                } else {
                    self.palette.muted_on(row_style.bg)
                };
                grid.put_grapheme(tr.inner_x + aligned_indent, y, arrow, arrow_w, arrow_style);
            }

            let text_rel_x = aligned_indent + 2;
            let max_text_w = tr.inner_w.saturating_sub(text_rel_x);
            grid.put_str(
                tr.inner_x + text_rel_x,
                y,
                max_text_w,
                &vrow.text,
                &self.policy,
                row_style,
            );
        }

        self.last_toc_rows = toc_rows;
    }
}

struct ColumnPaintCtx {
    flash_bright_id: Option<String>,
    copy_flash_active: bool,
    active_hl_popover_id: Option<String>,
    selection_anchor: Option<AnchorRect>,
    active_hl_anchor: Option<AnchorRect>,
    note_line_last: HashMap<String, (u16, u16, u16)>,
}

impl App {
    fn tick_ui_timers(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = self.mode_toasts.expire(now);
        changed |= self.poll_fonts();

        if self.palette.has_osc_colors {
            let should_fade = now.saturating_duration_since(self.last_activity)
                >= Duration::from_millis(IDLE_CHROME_FADE_MS);
            if should_fade != self.chrome_faded {
                self.chrome_faded = should_fade;
                changed = true;
            }
        }

        if let Some(flash) = &self.flash {
            if flash.is_expired(now) {
                self.flash = None;
                self.last_flash_bright = false;
                changed = true;
            } else {
                let bright = flash.is_bright(now);
                if bright != self.last_flash_bright {
                    self.last_flash_bright = bright;
                    changed = true;
                }
            }
        }

        if let Some(toast) = &self.notice_toast
            && toast.is_expired(now)
        {
            self.notice_toast = None;
            changed = true;
        }

        if let Some(dirty_at) = self.state_dirty_since
            && now.saturating_duration_since(dirty_at) >= Duration::from_millis(1200)
        {
            self.state_dirty_since = None;
            let _ = self.state_store.save();
        }

        changed
    }

    fn next_poll_timeout(&self) -> Duration {
        let now = Instant::now();
        let mut timeout = Duration::from_millis(IDLE_POLL_MS);
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && self
                .gfx
                .as_ref()
                .is_some_and(GfxBackend::has_pending_background_work)
        {
            timeout = timeout.min(Duration::from_millis(10));
        }
        if let Some(dirty_at) = self.state_dirty_since {
            let flush_at = dirty_at + Duration::from_millis(1200);
            timeout = timeout.min(flush_at.saturating_duration_since(now));
        }
        if let Some(deadline) = self.resize_settle_at {
            timeout = timeout.min(deadline.saturating_duration_since(now));
        }
        if let Some(deadline) = self.mode_toasts.next_deadline() {
            timeout = timeout.min(deadline.saturating_duration_since(now));
        }
        if self.palette.has_osc_colors && !self.chrome_faded {
            let fade_at = self.last_activity + Duration::from_millis(IDLE_CHROME_FADE_MS);
            timeout = timeout.min(fade_at.saturating_duration_since(now));
        }
        if let Some(flash) = &self.flash
            && let Some(deadline) = flash.next_deadline(now)
        {
            timeout = timeout.min(deadline.saturating_duration_since(now));
        }
        if let Some(toast) = &self.notice_toast {
            timeout = timeout.min(toast.expires_at.saturating_duration_since(now));
        }
        timeout
    }

    fn popover_min_x(&self, geom: Geometry) -> u16 {
        if self.toc.is_open && geom.toc.mode == TocLayoutMode::Sidebar {
            geom.toc.outer_w + 1
        } else {
            0
        }
    }

    fn paint_active_toast(
        &mut self,
        muted_style: CellStyle,
        min_left_x: u16,
        max_left_end_x: Option<u16>,
    ) {
        let now = Instant::now();
        if let Some(toast) = &self.notice_toast
            && !toast.is_expired(now)
        {
            paint_toast(
                self.renderer.grid_mut(),
                toast,
                &self.policy,
                muted_style,
                min_left_x,
                max_left_end_x,
            );
        }
    }

    fn paint_active_popover(
        &mut self,
        geom: Geometry,
        selection_anchor: Option<AnchorRect>,
        active_hl_anchor: Option<AnchorRect>,
    ) {
        let min_x = self.popover_min_x(geom);
        let hits = match &mut self.popover {
            PopoverState::None => PopoverHitMap::default(),
            PopoverState::Selection => {
                if self.selection.is_some_and(|s| !s.dragging)
                    && let Some(anchor) = selection_anchor
                {
                    paint_selection_popover(
                        self.renderer.grid_mut(),
                        &self.policy,
                        &self.palette,
                        anchor,
                        min_x,
                        self.settings_store.settings.highlight_color,
                    )
                } else {
                    PopoverHitMap::default()
                }
            }
            PopoverState::Highlight { ann_id } => {
                if let (Some(ann), Some(anchor)) = (self.annotations.get(ann_id), active_hl_anchor)
                {
                    paint_highlight_popover(
                        self.renderer.grid_mut(),
                        &self.policy,
                        &self.palette,
                        ann,
                        anchor,
                        min_x,
                    )
                } else {
                    PopoverHitMap::default()
                }
            }
            PopoverState::Footnote { text, .. } => match selection_anchor {
                Some(anchor) => paint_footnote(
                    self.renderer.grid_mut(),
                    &self.policy,
                    &self.palette,
                    text,
                    anchor,
                    min_x,
                ),
                None => PopoverHitMap::default(),
            },
            PopoverState::NoteEditor(ed) => paint_note_editor(
                self.renderer.grid_mut(),
                &self.policy,
                &self.palette,
                ed,
                min_x,
            ),
        };
        self.last_popover_hits = hits;
    }

    fn open_annotations_panel(&mut self) -> io::Result<()> {
        if self.toc.is_open && self.panel_tab == PanelTab::Annotations {
            self.toc.close();
            self.sync_viewport_geometry()?;
            self.dirty = true;
            return Ok(());
        }
        self.popover = PopoverState::None;
        self.panel_tab = PanelTab::Annotations;
        self.toc.is_open = true;
        self.toc.focused = true;
        self.gfx_ann_last_cursor = usize::MAX;
        self.sync_viewport_geometry()?;
        let geom = self.geometry();
        let book = &self.viewport.window.book;
        self.ann_list.ensure_cursor_visible(
            self.annotations.annotations(),
            |ch| book.chapter_title(ch).to_owned(),
            geom.toc.inner_w,
            geom.toc.list_h,
            &self.policy,
            true,
        );
        self.dirty = true;
        Ok(())
    }

    fn switch_panel_tab(&mut self, tab: PanelTab) {
        self.panel_tab = tab;
        let geom = self.geometry();
        match tab {
            PanelTab::Toc => {
                let anchor = self.current_anchor();
                let doc = self.viewport.window.doc_ref(anchor.chapter);
                self.toc.open_at_position(
                    anchor.chapter,
                    anchor.block,
                    doc,
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                );
                self.gfx_toc_last_cursor = usize::MAX;
            }
            PanelTab::Annotations => {
                let book = &self.viewport.window.book;
                self.ann_list.ensure_cursor_visible(
                    self.annotations.annotations(),
                    |ch| book.chapter_title(ch).to_owned(),
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                    false,
                );
                self.gfx_ann_last_cursor = usize::MAX;
            }
        }
        self.dirty = true;
    }

    fn selection_to_annotation_span(
        &mut self,
        sel: Selection,
    ) -> Option<(
        usize,
        crate::annotations::TextPos,
        crate::annotations::TextPos,
        String,
    )> {
        let (start_pos, end_pos) = sel.bounds();
        if start_pos >= end_pos {
            return None;
        }
        let ch = start_pos.chapter;
        let (doc, _) = self.viewport.window.get_doc(ch).ok()?;
        let doc_end = if end_pos.chapter == ch {
            end_pos.byte_offset
        } else {
            doc.text.len() as u32
        };
        let (start_tp, end_tp, text) =
            doc_span_to_text_positions(&doc, start_pos.byte_offset, doc_end)?;
        Some((ch, start_tp, end_tp, text))
    }

    fn action_highlight_selection(&mut self) -> io::Result<&'static str> {
        let color = self.settings_store.settings.highlight_color;
        self.action_highlight_selection_with(color, None)
    }

    /// Highlights the selection; the choice becomes the default for the next one.
    fn action_highlight_selection_with(
        &mut self,
        color: HighlightColor,
        style: Option<HighlightStyle>,
    ) -> io::Result<&'static str> {
        let Some(sel) = self.selection.filter(|s| !s.dragging) else {
            self.notice(tr(
                "Select text first, or press v",
                "先选中文字，或按 v 逐句选",
            ));
            return Ok("hl_need_sel");
        };
        let style = style.unwrap_or(self.settings_store.settings.highlight_style);
        let Some((ch, start, end, text)) = self.selection_to_annotation_span(sel) else {
            return Ok("noop");
        };
        let added = self
            .annotations
            .add_highlight(ch, start, end, text, color, String::new())
            .and_then(|id| self.annotations.set_style(&id, style).map(|_| id));
        match added {
            Ok(ann_id) => {
                self.selection = None;
                self.mode_toasts.clear_copy_flash();
                self.popover = PopoverState::Highlight { ann_id };
                self.remember_highlight_look(color, style);
                self.dirty = true;
                Ok("hl_add")
            }
            Err(err) => {
                self.notice(format!("{}: {err}", tr("Highlight failed", "划线没有保存")));
                Ok("hl_failed")
            }
        }
    }

    fn remember_highlight_look(&mut self, color: HighlightColor, style: HighlightStyle) {
        let settings = &mut self.settings_store.settings;
        if (settings.highlight_color, settings.highlight_style) != (color, style) {
            settings.highlight_color = color;
            settings.highlight_style = style;
            self.save_settings();
        }
    }

    fn recolor_highlight(&mut self, ann_id: &str, color: HighlightColor) {
        let _ = self.annotations.set_color(ann_id, color);
        let style = self.settings_store.settings.highlight_style;
        self.remember_highlight_look(color, style);
        self.dirty = true;
    }

    fn restyle_highlight(&mut self, ann_id: &str, style: HighlightStyle) {
        let _ = self.annotations.set_style(ann_id, style);
        let color = self.settings_store.settings.highlight_color;
        self.remember_highlight_look(color, style);
        self.dirty = true;
    }

    fn action_note_selection(&mut self) -> io::Result<&'static str> {
        let Some(sel) = self.selection.filter(|s| !s.dragging) else {
            self.notice(tr(
                "Select text first, or press v",
                "先选中文字，或按 v 逐句选",
            ));
            return Ok("note_need_sel");
        };
        if let Some((ch, start, end, text)) = self.selection_to_annotation_span(sel) {
            self.popover =
                PopoverState::NoteEditor(NoteEditor::for_selection(ch, start, end, text));
            self.dirty = true;
            return Ok("note_open");
        }
        Ok("noop")
    }

    fn handle_note_editor_key(&mut self, key: KeyEvent) -> io::Result<&'static str> {
        let geom = self.geometry();
        let inner_w = note_editor_inner_width(self.cols, self.popover_min_x(geom));
        let result = match &mut self.popover {
            PopoverState::NoteEditor(ed) => ed.handle_key(key, inner_w, &self.policy),
            _ => return Ok("noop"),
        };
        match result {
            NoteKeyResult::Continue => {
                self.dirty = true;
                Ok("note_edit")
            }
            NoteKeyResult::Cancel => {
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok("note_cancel")
            }
            NoteKeyResult::Save => {
                let PopoverState::NoteEditor(ed) =
                    std::mem::replace(&mut self.popover, PopoverState::None)
                else {
                    return Ok("noop");
                };
                let note_text = ed.text.trim().to_owned();
                match ed.target {
                    NoteTarget::NewFromSelection {
                        chapter,
                        start,
                        end,
                        text,
                    } => {
                        if note_text.is_empty() {
                            self.dirty = true;
                            return Ok("note_cancel");
                        }
                        let color = self.settings_store.settings.highlight_color;
                        let style = self.settings_store.settings.highlight_style;
                        let saved = self
                            .annotations
                            .add_highlight(chapter, start, end, text, color, note_text)
                            .and_then(|id| self.annotations.set_style(&id, style));
                        if let Err(err) = saved {
                            self.notice(format!("{}: {err}", tr("Note not saved", "想法没有保存")));
                        }
                        self.selection = None;
                    }
                    NoteTarget::Existing { ann_id } => {
                        if let Err(err) = self.annotations.set_note(&ann_id, note_text) {
                            self.notice(format!("{}: {err}", tr("Note not saved", "想法没有保存")));
                        }
                    }
                }
                self.dirty = true;
                Ok("note_save")
            }
        }
    }

    fn handle_highlight_popover_key(&mut self, key: KeyEvent) -> io::Result<Option<&'static str>> {
        let PopoverState::Highlight { ann_id } = self.popover.clone() else {
            return Ok(None);
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok(Some("hl_dismiss"))
            }
            KeyCode::Char(c @ ('1' | '2' | '3' | '4')) if !ctrl => {
                if let Some(color) = HighlightColor::from_digit(c) {
                    self.recolor_highlight(&ann_id, color);
                }
                Ok(Some("hl_color"))
            }
            KeyCode::Char('c') if !ctrl => {
                if let Some(next) = self.annotations.get(&ann_id).map(|a| a.color.next()) {
                    self.recolor_highlight(&ann_id, next);
                }
                Ok(Some("hl_color"))
            }
            KeyCode::Char('s') if !ctrl => {
                if let Some(next) = self.annotations.get(&ann_id).map(|a| a.style.next()) {
                    self.restyle_highlight(&ann_id, next);
                }
                Ok(Some("hl_style"))
            }
            KeyCode::Char('n') if !ctrl => {
                if let Some(ann) = self.annotations.get(&ann_id).cloned() {
                    self.popover = PopoverState::NoteEditor(NoteEditor::for_existing(&ann));
                    self.dirty = true;
                }
                Ok(Some("note_open"))
            }
            KeyCode::Char('y') if !ctrl => {
                if let Some(text) = self.annotations.get(&ann_id).map(|a| a.text.clone())
                    && !text.is_empty()
                {
                    let mut stdout = io::stdout();
                    copy_text(&text, &mut stdout)?;
                    self.flash = Some(HighlightFlash::new(ann_id));
                    self.last_flash_bright = true;
                }
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok(Some("hl_copy"))
            }
            KeyCode::Char('d') if !ctrl => {
                self.delete_annotation(&ann_id);
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok(Some("hl_delete"))
            }
            _ => {
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok(None)
            }
        }
    }

    fn apply_popover_hit_action(&mut self, action: PopoverHitAction) -> io::Result<&'static str> {
        match action {
            PopoverHitAction::InsideBox => Ok("popover_noop"),
            PopoverHitAction::Highlight => self.action_highlight_selection(),
            PopoverHitAction::Note => match self.popover.clone() {
                PopoverState::Selection => self.action_note_selection(),
                PopoverState::Highlight { ann_id } => {
                    if let Some(ann) = self.annotations.get(&ann_id).cloned() {
                        self.popover = PopoverState::NoteEditor(NoteEditor::for_existing(&ann));
                        self.dirty = true;
                    }
                    Ok("note_open")
                }
                _ => Ok("popover_noop"),
            },
            PopoverHitAction::Copy => {
                match self.popover.clone() {
                    PopoverState::Selection => {
                        if self.copy_active_selection()? {
                            self.mode_toasts.trigger_copy_flash();
                        }
                    }
                    PopoverState::Highlight { ann_id } => {
                        if let Some(text) = self.annotations.get(&ann_id).map(|a| a.text.clone())
                            && !text.is_empty()
                        {
                            let mut stdout = io::stdout();
                            copy_text(&text, &mut stdout)?;
                            self.flash = Some(HighlightFlash::new(ann_id));
                            self.last_flash_bright = true;
                        }
                    }
                    _ => {}
                }
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok("popover_copy")
            }
            PopoverHitAction::Delete => {
                if let PopoverState::Highlight { ann_id } = self.popover.clone() {
                    self.delete_annotation(&ann_id);
                }
                self.popover = PopoverState::None;
                self.dirty = true;
                Ok("hl_delete")
            }
            PopoverHitAction::PickColor(color) => match self.popover.clone() {
                PopoverState::Selection => self.action_highlight_selection_with(color, None),
                PopoverState::Highlight { ann_id } => {
                    self.recolor_highlight(&ann_id, color);
                    Ok("hl_color")
                }
                _ => Ok("popover_noop"),
            },
            PopoverHitAction::PickStyle(style) => match self.popover.clone() {
                PopoverState::Selection => {
                    let color = self.settings_store.settings.highlight_color;
                    self.action_highlight_selection_with(color, Some(style))
                }
                PopoverState::Highlight { ann_id } => {
                    self.restyle_highlight(&ann_id, style);
                    Ok("hl_style")
                }
                _ => Ok("popover_noop"),
            },
        }
    }

    fn handle_popover_mouse_down(
        &mut self,
        col: u16,
        row: u16,
    ) -> io::Result<Option<&'static str>> {
        if self.popover.is_note_editor() {
            if self.last_popover_hits.outer.contains(col, row) {
                return Ok(Some("note_click"));
            }
            return self
                .handle_note_editor_key(KeyEvent::from(KeyCode::Esc))
                .map(Some);
        }

        if !self.popover.is_open() {
            return Ok(None);
        }

        if let Some(action) = self.last_popover_hits.hit_test(col, row) {
            return self.apply_popover_hit_action(action).map(Some);
        }

        self.close_page_popover();
        Ok(None)
    }

    fn close_page_popover(&mut self) {
        if matches!(
            self.popover,
            PopoverState::Highlight { .. } | PopoverState::Footnote { .. }
        ) {
            self.popover = PopoverState::None;
            self.dirty = true;
        }
    }

    fn handle_picker_mouse(
        &mut self,
        kind: MouseEventKind,
        cell: (u16, u16),
        px: (f64, f64),
    ) -> io::Result<&'static str> {
        if !matches!(kind, MouseEventKind::Down(MouseButton::Left)) {
            return Ok("picker_noop");
        }
        let (inside, item) = if self.gfx_active {
            #[cfg(target_os = "macos")]
            {
                let hits = self.gfx.as_ref().map(|g| &g.ui_hits);
                let within = |r: PxRect| rect_contains(r, px.0, px.1);
                (
                    hits.and_then(|h| h.picker_rect).is_some_and(within),
                    hits.and_then(|h| h.picker_rows.iter().find(|(r, _)| within(*r)))
                        .map(|(_, i)| *i),
                )
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = px;
                (false, None)
            }
        } else {
            let hits = &self.x.picker_hits;
            (
                hits.outer.contains(cell.0, cell.1),
                hits.item_at(cell.0, cell.1),
            )
        };
        match item {
            Some(idx) => self.accept_picker_item(idx),
            None if inside => Ok("picker_noop"),
            None => self.handle_picker_event(PickerEvent::Cancel),
        }
    }

    fn scroll_gfx_help(&mut self, delta: isize) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &self.gfx {
            let max = gfx.help_max_scroll();
            let next = self.help.scroll.saturating_add_signed(delta).min(max);
            self.dirty |= next != self.help.scroll;
            self.help.scroll = next;
            return max > 0;
        }
        let _ = delta;
        false
    }

    fn scroll_gfx_help_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.scroll_gfx_help(1),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_gfx_help(-1),
            KeyCode::Char(' ') | KeyCode::PageDown => self.scroll_gfx_help(8),
            KeyCode::PageUp => self.scroll_gfx_help(-8),
            _ => false,
        }
    }

    fn handle_annotation_list_key(&mut self, key: KeyEvent) -> io::Result<&'static str> {
        let geom = self.geometry();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Tab | KeyCode::Char('t') if !ctrl => {
                self.toc.close();
                self.sync_viewport_geometry()?;
                self.dirty = true;
                Ok("ann_close")
            }
            KeyCode::Esc => {
                self.toc.close();
                self.sync_viewport_geometry()?;
                self.dirty = true;
                Ok("ann_close")
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let book = &self.viewport.window.book;
                self.ann_list.move_down(
                    self.annotations.annotations(),
                    |ch| book.chapter_title(ch).to_owned(),
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                );
                self.dirty = true;
                Ok("ann_nav")
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let book = &self.viewport.window.book;
                self.ann_list.move_up(
                    self.annotations.annotations(),
                    |ch| book.chapter_title(ch).to_owned(),
                    geom.toc.inner_w,
                    geom.toc.list_h,
                    &self.policy,
                );
                self.dirty = true;
                Ok("ann_nav")
            }
            KeyCode::Char('d') if !ctrl => {
                if let Some(id) = self.selected_annotation_id() {
                    self.delete_annotation(&id);
                }
                Ok("ann_delete")
            }
            KeyCode::Char('u') if !ctrl => Ok(self.undo_delete()),
            KeyCode::Char('n') if !ctrl => {
                let idx = self.ann_list.cursor;
                if let Some(ann) = self.annotations.annotations().get(idx).cloned() {
                    // The editor belongs next to its passage, so go there first.
                    self.jump_to_annotation_index(idx, geom, true)?;
                    self.popover = PopoverState::NoteEditor(NoteEditor::for_existing(&ann));
                }
                Ok("note_open")
            }
            KeyCode::Char(d @ '1'..='4') if !ctrl => {
                if let (Some(id), Some(color)) =
                    (self.selected_annotation_id(), HighlightColor::from_digit(d))
                {
                    self.recolor_highlight(&id, color);
                }
                Ok("hl_color")
            }
            KeyCode::Char('s') if !ctrl => {
                let idx = self.ann_list.cursor;
                if let Some(a) = self.annotations.annotations().get(idx) {
                    let (id, next) = (a.id.clone(), a.style.next());
                    self.restyle_highlight(&id, next);
                }
                Ok("hl_style")
            }
            KeyCode::Char('y') if !ctrl => {
                let idx = self.ann_list.cursor;
                if let Some(a) = self.annotations.annotations().get(idx) {
                    copy_text(&a.text, &mut io::stdout())?;
                    self.notice(tr("Copied", "已复制"));
                }
                Ok("ann_copy")
            }
            KeyCode::Char('g') | KeyCode::Home => {
                self.ann_list.cursor = 0;
                self.ann_list.scroll_row = 0;
                self.dirty = true;
                Ok("ann_nav")
            }
            KeyCode::Enter => {
                let idx = self.ann_list.cursor;
                self.jump_to_annotation_index(idx, geom, false)?;
                Ok("ann_jump")
            }
            KeyCode::Char('e') if !ctrl => {
                self.export_annotations_in_app();
                Ok("ann_export")
            }
            _ => Ok("ann_noop"),
        }
    }

    fn selected_annotation_id(&self) -> Option<String> {
        self.ann_list
            .selected_id(self.annotations.annotations())
            .map(str::to_owned)
    }

    fn handle_annotation_list_click(
        &mut self,
        col: u16,
        row: u16,
        geom: Geometry,
    ) -> io::Result<&'static str> {
        let list_end = geom.toc.list_y + geom.toc.list_h as u16;
        if row >= geom.toc.list_y
            && row < list_end
            && col >= geom.toc.inner_x
            && col < geom.toc.inner_x + geom.toc.inner_w
        {
            let rel_row = (row - geom.toc.list_y) as usize;
            if let Some(ann_idx) = self.ann_list.hit_test_row(rel_row) {
                self.ann_list.cursor = ann_idx;
                self.jump_to_annotation_index(ann_idx, geom, true)?;
                return Ok("ann_mouse_jump");
            }
        }
        self.dirty = true;
        Ok("ann_click")
    }

    fn jump_to_annotation_index(
        &mut self,
        ann_idx: usize,
        geom: Geometry,
        keep_sidebar_focus: bool,
    ) -> io::Result<()> {
        let Some(ann) = self.annotations.annotations().get(ann_idx).cloned() else {
            return Ok(());
        };
        let ch = ann
            .chapter
            .min(self.viewport.window.chapter_count().saturating_sub(1));
        if let Ok((doc, _)) = self.viewport.window.get_doc(ch) {
            self.annotations.ensure_chapter_resolved(&doc);
        }
        let updated = self.annotations.get(&ann.id).cloned().unwrap_or(ann);
        self.remember_position();
        let target_anchor = if updated.stale {
            let target = self.jump_to_chapter_active(ch, None)?;
            self.notice_toast = Some(Toast::right_hint(
                tr("Location outdated", "书的内容变了，原位置找不到"),
                Duration::from_millis(2000),
            ));
            target
        } else {
            let doc_byte = self
                .viewport
                .window
                .doc_ref(ch)
                .and_then(|d| d.blocks.get(updated.start.block as usize))
                .map(|b| b.text_range.start.saturating_add(updated.start.byte))
                .unwrap_or(0);
            let target = ReadingAnchor {
                chapter: ch,
                block: updated.start.block,
                byte_offset: doc_byte,
            };
            if self.gfx_active {
                self.viewport.set_anchor_lazy(target);
                self.viewport.window.request_prefetch_neighbors(ch);
            } else {
                self.viewport.jump_to_anchor(target)?;
            }
            self.flash = Some(HighlightFlash::new(updated.id));
            self.last_flash_bright = true;
            if self.gfx_active {
                target
            } else {
                self.viewport.anchor()
            }
        };
        self.selection = None;
        self.popover = PopoverState::None;
        if geom.toc.mode == TocLayoutMode::Overlay {
            self.toc.close();
            self.sync_viewport_geometry_at(target_anchor)?;
        } else {
            self.toc.focused = keep_sidebar_focus;
            self.sync_gfx_to_anchor(target_anchor)?;
        }
        self.save_progress_quiet();
        self.dirty = true;
        Ok(())
    }

    fn export_annotations_in_app(&mut self) {
        if self.annotations.is_empty() {
            self.notice_toast = Some(Toast::left_notice(
                tr("No annotations to export", "还没有可以导出的笔记"),
                Duration::from_millis(2500),
            ));
            self.dirty = true;
            return;
        }
        match export::export_to_downloads(
            &self.viewport.window.book,
            self.annotations.annotations(),
        ) {
            Ok((_, display_path)) => {
                self.notice_toast = Some(Toast::left_notice(
                    format!("{}: {display_path}", tr("Exported", "已导出")),
                    Duration::from_millis(3500),
                ));
            }
            Err(err) => {
                self.notice_toast = Some(Toast::left_notice(
                    format!("{}: {err}", tr("Export failed", "导出失败")),
                    Duration::from_millis(3500),
                ));
            }
        }
        self.dirty = true;
    }

    #[cfg(target_os = "macos")]
    fn build_gfx_chrome_state(
        &mut self,
        now: Instant,
        geom: Geometry,
        too_small: bool,
    ) -> GfxChromeState {
        let header_title = self
            .settings_store
            .settings
            .show_chapter_title
            .then(|| self.header_title());

        let footer_right = self
            .mode_toasts
            .first_run_hint_label(now)
            .map(str::to_string)
            .unwrap_or_else(|| self.footer_label(geom.columns));

        let notice_toast = self
            .notice_toast
            .as_ref()
            .filter(|t| !t.is_expired(now))
            .map(|t| (t.message.clone(), t.align));

        let panel = if self.toc.is_open {
            let is_overlay = geom.toc.mode == TocLayoutMode::Overlay;
            let cap = self
                .gfx
                .as_ref()
                .map(|g| g.toc_visible_capacity(is_overlay))
                .unwrap_or(16)
                .max(1);
            let anchor = self.current_anchor();
            let active_node = self.toc.find_node_for_position(
                anchor.chapter,
                anchor.block,
                self.viewport.window.doc_ref(anchor.chapter),
            );

            let toc_len = self.toc.visible.len();
            if toc_len > 0 {
                if self.toc.cursor != self.gfx_toc_last_cursor {
                    if self.gfx_toc_last_cursor == usize::MAX {
                        self.gfx_toc_scroll = self.toc.cursor.saturating_sub(cap / 2);
                    } else if self.toc.cursor < self.gfx_toc_scroll {
                        self.gfx_toc_scroll = self.toc.cursor;
                    } else if self.toc.cursor >= self.gfx_toc_scroll + cap {
                        self.gfx_toc_scroll = self.toc.cursor + 1 - cap;
                    }
                    self.gfx_toc_last_cursor = self.toc.cursor;
                }
                let max_scroll = toc_len.saturating_sub(cap);
                self.gfx_toc_scroll = self.gfx_toc_scroll.min(max_scroll);
            } else {
                self.gfx_toc_scroll = 0;
            }

            let toc_entries: Vec<GfxTocEntry> = self
                .toc
                .visible
                .iter()
                .enumerate()
                .map(|(vis_idx, &node_idx)| {
                    let node = &self.toc.nodes[node_idx];
                    GfxTocEntry {
                        visible_idx: vis_idx,
                        node_idx,
                        depth: node.depth,
                        has_children: !node.children.is_empty(),
                        expanded: node.expanded,
                        is_active: active_node == Some(node_idx),
                        is_cursor: vis_idx == self.toc.cursor,
                        title: node.title.clone(),
                    }
                })
                .collect();

            let ann_len = self.annotations.len();
            let ann_cap = (cap / 2).max(3);
            if ann_len > 0 {
                if self.ann_list.cursor != self.gfx_ann_last_cursor {
                    if self.gfx_ann_last_cursor == usize::MAX {
                        self.gfx_ann_scroll = self.ann_list.cursor.saturating_sub(ann_cap / 2);
                    } else if self.ann_list.cursor < self.gfx_ann_scroll {
                        self.gfx_ann_scroll = self.ann_list.cursor;
                    } else if self.ann_list.cursor >= self.gfx_ann_scroll + ann_cap {
                        self.gfx_ann_scroll = self.ann_list.cursor + 1 - ann_cap;
                    }
                    self.gfx_ann_last_cursor = self.ann_list.cursor;
                }
                let max_ann_scroll = ann_len.saturating_sub(1);
                self.gfx_ann_scroll = self.gfx_ann_scroll.min(max_ann_scroll);
            } else {
                self.gfx_ann_scroll = 0;
            }

            let mut prev_ch: Option<usize> = None;
            let ann_entries: Vec<GfxAnnEntry> = self
                .annotations
                .annotations()
                .iter()
                .enumerate()
                .map(|(idx, ann)| {
                    let chapter_heading = if prev_ch != Some(ann.chapter) {
                        prev_ch = Some(ann.chapter);
                        let raw = self.viewport.window.book.chapter_title(ann.chapter);
                        Some(if raw.is_empty() {
                            untitled_chapter(ann.chapter)
                        } else {
                            raw.to_owned()
                        })
                    } else {
                        None
                    };
                    GfxAnnEntry {
                        ann_idx: idx,
                        chapter_heading,
                        color: ann.color,
                        excerpt: ann.text.clone(),
                        note: ann.note.clone(),
                        stale: ann.stale,
                        is_cursor: idx == self.ann_list.cursor,
                    }
                })
                .collect();

            let sidebar_width_px = geom.toc.outer_w as f64 * self.gfx_pixel_geom.cell_w as f64;
            Some(GfxPanelSnapshot {
                mode: geom.toc.mode,
                active_tab: self.panel_tab,
                focused: self.toc.focused,
                sidebar_width_px,
                ann_count: ann_len,
                toc_scroll: self.gfx_toc_scroll,
                toc_entries,
                ann_scroll: self.gfx_ann_scroll,
                ann_entries,
            })
        } else {
            None
        };

        let popover = if self.help.is_open || self.settings_ui.is_open {
            GfxPopoverSnapshot::None
        } else {
            match &self.popover {
                PopoverState::None => GfxPopoverSnapshot::None,
                PopoverState::Selection => {
                    if self.selection.is_some_and(|s| !s.dragging) {
                        GfxPopoverSnapshot::Selection {
                            color: self.settings_store.settings.highlight_color,
                        }
                    } else {
                        GfxPopoverSnapshot::None
                    }
                }
                PopoverState::Highlight { ann_id } => self
                    .annotations
                    .get(ann_id)
                    .cloned()
                    .map(|ann| GfxPopoverSnapshot::Highlight { ann })
                    .unwrap_or(GfxPopoverSnapshot::None),
                PopoverState::Footnote { text, .. } => {
                    GfxPopoverSnapshot::Footnote { text: text.clone() }
                }
                PopoverState::NoteEditor(ed) => GfxPopoverSnapshot::NoteEditor(ed.clone()),
            }
        };

        let mode_toast = if !self.help.is_open && !self.settings_ui.is_open {
            self.mode_toasts.active_label(now).map(str::to_owned)
        } else {
            None
        };

        GfxChromeState {
            too_small,
            header_title,
            chrome_faded: self.chrome_faded && self.palette.has_osc_colors,
            footer_right,
            notice_toast,
            panel,
            help_open: self.help.is_open,
            help_scroll: self.help.scroll,
            help_intro: self.help.intro.clone(),
            picker: self.x.picker.as_ref().map(PickerState::view),
            settings_confirm_reset: self.settings_ui.confirm_reset,
            settings_open: self.settings_ui.is_open,
            settings_cursor: self.settings_ui.cursor,
            is_wide: self.cols >= WIDE_SCREEN_COLS,
            popover,
            mode_toast,
        }
    }

    fn gfx_point_in_panel(&self, px_x: f64, px_y: f64) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &self.gfx
            && let Some(r) = gfx.ui_hits.panel_rect
        {
            return rect_contains(r, px_x, px_y);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (px_x, px_y);
        false
    }

    fn scroll_gfx_panel(&mut self, delta: isize) {
        if self.panel_tab == PanelTab::Annotations {
            let max_s = self.annotations.len().saturating_sub(1);
            if delta >= 0 {
                self.gfx_ann_scroll = self
                    .gfx_ann_scroll
                    .saturating_add(delta as usize)
                    .min(max_s);
            } else {
                self.gfx_ann_scroll = self.gfx_ann_scroll.saturating_sub((-delta) as usize);
            }
        } else {
            #[cfg(target_os = "macos")]
            let cap = self
                .gfx
                .as_ref()
                .map(|g| g.toc_visible_capacity(self.geometry().toc.mode == TocLayoutMode::Overlay))
                .unwrap_or(16);
            #[cfg(not(target_os = "macos"))]
            let cap = 16usize;
            let max_s = self.toc.visible.len().saturating_sub(cap);
            if delta >= 0 {
                self.gfx_toc_scroll = self
                    .gfx_toc_scroll
                    .saturating_add(delta as usize)
                    .min(max_s);
            } else {
                self.gfx_toc_scroll = self.gfx_toc_scroll.saturating_sub((-delta) as usize);
            }
        }
    }

    fn handle_gfx_modal_mouse(
        &mut self,
        kind: MouseEventKind,
        px_x: f64,
        px_y: f64,
    ) -> io::Result<Option<&'static str>> {
        #[cfg(target_os = "macos")]
        {
            if self.help.is_open {
                if matches!(kind, MouseEventKind::Down(MouseButton::Left)) {
                    let inside = self
                        .gfx
                        .as_ref()
                        .and_then(|g| g.ui_hits.help_rect)
                        .is_some_and(|r| rect_contains(r, px_x, px_y));
                    if !inside {
                        self.help.close();
                        self.dirty = true;
                        return Ok(Some("help_close"));
                    }
                }
                return Ok(Some("help_noop"));
            }
            if self.settings_ui.is_open {
                if matches!(kind, MouseEventKind::Down(MouseButton::Left)) {
                    let hit_info = self.gfx.as_ref().map(|g| {
                        let inside = g
                            .ui_hits
                            .settings_rect
                            .is_some_and(|r| rect_contains(r, px_x, px_y));
                        let row = g
                            .ui_hits
                            .settings_rows
                            .iter()
                            .find(|r| rect_contains(r.row_rect, px_x, px_y))
                            .copied();
                        (inside, row)
                    });
                    if let Some((inside, row_opt)) = hit_info {
                        if !inside {
                            self.settings_ui.close();
                            self.dirty = true;
                            return Ok(Some("settings_close"));
                        }
                        if let Some(row_hit) = row_opt {
                            let delta = if row_hit
                                .dec_rect
                                .is_some_and(|r| rect_contains(r, px_x, px_y))
                            {
                                Some(-1)
                            } else if row_hit
                                .inc_rect
                                .is_some_and(|r| rect_contains(r, px_x, px_y))
                            {
                                Some(1)
                            } else {
                                None
                            };
                            let act = self.settings_ui.click_item(
                                row_hit.item_idx,
                                delta,
                                &mut self.settings_store.settings,
                            );
                            return self.handle_settings_action(act).map(Some);
                        }
                    }
                }
                return Ok(Some("settings_noop"));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (kind, px_x, px_y);
        Ok(None)
    }

    fn handle_gfx_chrome_mouse_down(
        &mut self,
        px_x: f64,
        px_y: f64,
        geom: Geometry,
    ) -> io::Result<Option<&'static str>> {
        #[cfg(target_os = "macos")]
        {
            if self.popover.is_note_editor() {
                let inside = self
                    .gfx
                    .as_ref()
                    .and_then(|g| g.ui_hits.popover_outer)
                    .is_some_and(|r| rect_contains(r, px_x, px_y));
                if inside {
                    return Ok(Some("note_click"));
                }
                return self
                    .handle_note_editor_key(KeyEvent::from(KeyCode::Esc))
                    .map(Some);
            }

            if self.popover.is_open() {
                let hit_action = self
                    .gfx
                    .as_ref()
                    .and_then(|g| g.ui_hits.hit_test_popover(px_x, px_y));
                if let Some(action) = hit_action {
                    return self.apply_popover_hit_action(action).map(Some);
                }
                self.close_page_popover();
            }

            if self.toc.is_open {
                let panel_hits = self.gfx.as_ref().map(|g| {
                    let in_panel = g
                        .ui_hits
                        .panel_rect
                        .is_some_and(|r| rect_contains(r, px_x, px_y));
                    let hit_toc_tab = g
                        .ui_hits
                        .toc_tab_rect
                        .is_some_and(|r| rect_contains(r, px_x, px_y));
                    let hit_ann_tab = g
                        .ui_hits
                        .ann_tab_rect
                        .is_some_and(|r| rect_contains(r, px_x, px_y));
                    let toc_row = g
                        .ui_hits
                        .toc_rows
                        .iter()
                        .find(|r| rect_contains(r.row_rect, px_x, px_y))
                        .copied();
                    let ann_idx = g
                        .ui_hits
                        .ann_rows
                        .iter()
                        .find(|(r, _)| rect_contains(*r, px_x, px_y))
                        .map(|(_, idx)| *idx);
                    (in_panel, hit_toc_tab, hit_ann_tab, toc_row, ann_idx)
                });
                if let Some((in_panel, hit_toc_tab, hit_ann_tab, toc_row, ann_idx)) = panel_hits {
                    if in_panel {
                        self.toc.focused = true;
                        if hit_toc_tab {
                            self.switch_panel_tab(PanelTab::Toc);
                            return Ok(Some("panel_tab"));
                        }
                        if hit_ann_tab {
                            self.switch_panel_tab(PanelTab::Annotations);
                            return Ok(Some("panel_tab"));
                        }
                        if self.panel_tab == PanelTab::Annotations {
                            if let Some(idx) = ann_idx {
                                self.ann_list.cursor = idx;
                                self.jump_to_annotation_index(idx, geom, true)?;
                                return Ok(Some("ann_mouse_jump"));
                            }
                            self.dirty = true;
                            return Ok(Some("ann_click"));
                        }
                        if let Some(row_hit) = toc_row {
                            self.toc.cursor = row_hit.visible_idx;
                            if row_hit
                                .arrow_rect
                                .is_some_and(|r| rect_contains(r, px_x, px_y))
                            {
                                self.toc.toggle_node(row_hit.node_idx);
                                self.dirty = true;
                                return Ok(Some("toc_mouse_fold"));
                            }
                            if let Some((ch, anchor)) = self.toc.target_for_node(row_hit.node_idx) {
                                self.remember_position();
                                let target = self.jump_to_chapter_active(ch, anchor.as_deref())?;
                                self.selection = None;
                                if geom.toc.mode == TocLayoutMode::Overlay {
                                    self.toc.close();
                                    self.sync_viewport_geometry_at(target)?;
                                } else {
                                    self.toc.focused = true;
                                    self.sync_gfx_to_anchor(target)?;
                                }
                                self.save_progress_quiet();
                                self.dirty = true;
                                return Ok(Some("toc_mouse_jump"));
                            }
                        }
                        self.dirty = true;
                        return Ok(Some("toc_click"));
                    } else if geom.toc.mode == TocLayoutMode::Overlay {
                        self.toc.close();
                        self.dirty = true;
                        return Ok(Some("toc_close"));
                    } else if self.toc.focused {
                        self.toc.focused = false;
                        self.dirty = true;
                    }
                }
            }

            if let Some(ann_id) = self
                .gfx
                .as_ref()
                .and_then(|g| g.ui_hits.hit_test_note_marker(px_x, px_y))
                .map(str::to_owned)
            {
                self.selection = None;
                self.popover = PopoverState::Highlight { ann_id };
                self.dirty = true;
                return Ok(Some("hl_popover"));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (px_x, px_y, geom);
        Ok(None)
    }

    #[inline]
    fn current_anchor(&self) -> ReadingAnchor {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &self.gfx
        {
            return gfx.current_anchor(self.viewport.mode);
        }
        self.viewport.anchor()
    }

    #[inline]
    fn current_chapter(&self) -> usize {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &self.gfx
        {
            return gfx.cur_chapter;
        }
        self.viewport.current_chapter()
    }

    fn current_percent(&self, columns: u8) -> u8 {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &self.gfx
        {
            return gfx.progress_percent(&self.viewport.window.book, self.viewport.mode, columns);
        }
        self.viewport.progress_percent(columns)
    }

    fn sync_gfx_to_anchor(&mut self, anchor: ReadingAnchor) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        if self.gfx_active && !is_terminal_too_small(self.cols, self.rows) {
            let geom = self.geometry();
            if let Some(gfx) = &mut self.gfx {
                gfx.sync_from_anchor(
                    &mut self.viewport.window,
                    &self.settings_store.settings,
                    geom,
                    anchor,
                )?;
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = anchor;
        Ok(())
    }

    fn gfx_step_page(&mut self, forward: bool, geom: Geometry, step: usize) -> io::Result<bool> {
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &mut self.gfx {
            return if forward {
                gfx.next_page_step(
                    &mut self.viewport.window,
                    &self.settings_store.settings,
                    geom,
                    step,
                )
            } else {
                gfx.prev_page_step(
                    &mut self.viewport.window,
                    &self.settings_store.settings,
                    geom,
                    step,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (forward, geom, step);
        Ok(false)
    }

    fn decode_mouse_coords(&self, raw_col: u16, raw_row: u16) -> (u16, u16, f64, f64) {
        decode_mouse_coords_with(
            raw_col,
            raw_row,
            self.sgr_pixel_active,
            self.cols,
            self.rows,
            self.gfx_pixel_geom,
        )
    }

    fn hit_test_body(
        &self,
        cell_col: u16,
        cell_row: u16,
        px_x: f64,
        px_y: f64,
        clamped: bool,
    ) -> Option<(usize, crate::layout::HitResult)> {
        if self.gfx_active {
            #[cfg(target_os = "macos")]
            if let Some(gfx) = &self.gfx {
                return gfx
                    .hit_test_pixel(
                        &self.viewport.window,
                        self.viewport.mode,
                        px_x,
                        px_y,
                        clamped,
                    )
                    .map(|h| {
                        (
                            h.chapter_idx,
                            crate::layout::HitResult {
                                block_idx: h.block_idx,
                                byte_start: h.byte_start,
                                byte_end: h.byte_end,
                                span_col: 0,
                                span_width: 0,
                            },
                        )
                    });
            }
            return None;
        }
        self.hit_test_screen(cell_col, cell_row, clamped)
    }

    #[inline]
    fn is_lightbox_open(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &self.gfx
        {
            return gfx.lightbox_src.is_some();
        }
        false
    }

    fn close_lightbox(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(gfx) = &mut self.gfx {
            gfx.lightbox_src = None;
            gfx.force_retransmit();
        }
        self.renderer.mark_full_redraw();
        self.dirty = true;
    }

    fn try_open_lightbox_at(&mut self, px_x: f64, px_y: f64) -> bool {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &mut self.gfx
            && let Some(src) = gfx.hit_test_image(self.viewport.mode, px_x, px_y)
        {
            gfx.lightbox_src = Some(src);
            self.selection = None;
            self.popover = PopoverState::None;
            self.pending_auto_copy = false;
            self.dirty = true;
            return true;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (px_x, px_y);
        false
    }

    fn apply_fresh_gfx_pixel_geometry(&mut self, fresh: PixelGeometry) -> bool {
        if !self.gfx_capable {
            return false;
        }
        if fresh.cell_w != self.gfx_pixel_geom.cell_w || fresh.cell_h != self.gfx_pixel_geom.cell_h
        {
            self.gfx_pixel_geom = fresh;
            #[cfg(target_os = "macos")]
            if let Some(gfx) = &mut self.gfx {
                gfx.update_pixel_geometry(fresh);
            }
            return true;
        }
        false
    }

    fn poll_gfx_background(&mut self) -> io::Result<bool> {
        #[cfg(target_os = "macos")]
        if self.gfx_active
            && let Some(gfx) = &mut self.gfx
        {
            let (needs_redraw, has_silent_wire) = gfx.poll_background();
            if has_silent_wire && !gfx.wire_buf.is_empty() {
                use std::io::Write;
                let mut stdout = io::stdout().lock();
                stdout.write_all(&gfx.wire_buf)?;
                stdout.flush()?;
                gfx.wire_buf.clear();
            }
            return Ok(needs_redraw);
        }
        Ok(false)
    }

    fn apply_render_mode_change(&mut self) -> io::Result<()> {
        self.cli_render_override = None;
        let requested = self.settings_store.settings.render_mode;
        let want_gfx = requested.resolves_to_graphics(self.gfx_capable);

        if want_gfx == self.gfx_active {
            if requested == RenderMode::Graphics && !self.gfx_capable {
                self.notice_toast = Some(Toast::right_hint(
                    tr("Graphics mode unsupported", "终端不支持图形模式"),
                    Duration::from_millis(2000),
                ));
            }
            return Ok(());
        }

        let anchor = self.current_anchor();
        self.selection = None;
        self.popover = PopoverState::None;

        if !want_gfx {
            #[cfg(target_os = "macos")]
            if let Some(gfx) = &mut self.gfx {
                gfx.clear_displayed_images(&mut self.pending_gfx_wire);
            }
            if self.sgr_pixel_active {
                let _ = TerminalSession::set_sgr_pixel_mouse(false);
                self.sgr_pixel_active = false;
            }
            self.gfx_active = false;
            self.palette = self.text_palette;
            self.settings_ui.set_gfx_active(false);
            let geom = self.geometry();
            self.viewport.update_layout(
                geom.content_width,
                geom.view_height,
                self.settings_store.settings.layout_config(),
            )?;
            let _ = self.viewport.set_mode_at_anchor(self.viewport.mode, anchor);
            self.renderer.mark_full_redraw();
        } else {
            #[cfg(target_os = "macos")]
            {
                if self.gfx.is_none() {
                    let img_loader = self.viewport.window.book.spawn_image_loader().ok();
                    self.gfx = Some(GfxBackend::new(
                        self.gfx_medium,
                        self.gfx_pixel_geom,
                        self.gfx_fg,
                        self.gfx_bg,
                        self.gfx_palette,
                        img_loader,
                    ));
                }
                TerminalSession::mark_gfx_active();
                if self.sgr_pixel_supported
                    && !self.sgr_pixel_active
                    && TerminalSession::set_sgr_pixel_mouse(true).is_ok()
                {
                    self.sgr_pixel_active = true;
                }
                self.gfx_active = true;
                self.palette = self.gfx_palette;
                self.settings_ui.set_gfx_active(true);
                let geom = self.geometry();
                if let Some(gfx) = &mut self.gfx {
                    gfx.sync_from_anchor(
                        &mut self.viewport.window,
                        &self.settings_store.settings,
                        geom,
                        anchor,
                    )?;
                    gfx.force_retransmit();
                }
                self.renderer.mark_full_redraw();
            }
        }
        Ok(())
    }
}

pub(crate) fn decode_mouse_coords_with(
    raw_col: u16,
    raw_row: u16,
    sgr_pixel_active: bool,
    cols: u16,
    rows: u16,
    px_geom: PixelGeometry,
) -> (u16, u16, f64, f64) {
    let cw = px_geom.cell_w.max(1);
    let ch = px_geom.cell_h.max(1);
    if sgr_pixel_active {
        let cell_col = ((raw_col as u32) / cw).min(cols.saturating_sub(1) as u32) as u16;
        let cell_row = ((raw_row as u32) / ch).min(rows.saturating_sub(1) as u32) as u16;
        (cell_col, cell_row, raw_col as f64, raw_row as f64)
    } else {
        let px_x = (raw_col as f64 + 0.5) * cw as f64;
        let px_y = (raw_row as f64 + 0.5) * ch as f64;
        (raw_col, raw_row, px_x, px_y)
    }
}

fn expand_anchor(slot: &mut Option<AnchorRect>, y: u16, x0: u16, x1: u16) {
    match slot {
        None => {
            *slot = Some(AnchorRect {
                top_y: y,
                bottom_y: y,
                left_x: x0,
                right_x: x1,
            });
        }
        Some(r) => {
            r.top_y = r.top_y.min(y);
            r.bottom_y = r.bottom_y.max(y);
            r.left_x = r.left_x.min(x0);
            r.right_x = r.right_x.max(x1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DEFAULT_CONTENT_WIDTH;

    /// A text-mode app on a book, with all state under `tmp`.
    pub(super) fn text_app(tmp: &Path, epub_path: PathBuf, cols: u16, rows: u16) -> App {
        use crate::annotations::AnnotationStore;
        use crate::term::probe::resolve_effective_size;

        let state_dir = tmp.join("text_state");
        let book = EpubBook::open(&epub_path).unwrap();
        let toc = TocState::from_items(&book.toc);
        let annotations = AnnotationManager::from_store(AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &epub_path,
            book.title(),
            &book.package.author,
        ));
        let policy = WidthPolicy::narrow();
        let settings_store = SettingsStore::load_from_dir(state_dir.clone());
        let state_store = StateStore::load_from_dir(state_dir);
        let geom = compute_geometry(cols, rows, false);
        let viewport = Viewport::new_with_config(
            book,
            geom.content_width,
            geom.view_height,
            policy.clone(),
            settings_store.settings.layout_config(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();
        let size_tracker =
            SizeTracker::from_effective(resolve_effective_size(Some((cols, rows)), None));
        App {
            book_path: epub_path,
            viewport,
            toc,
            selection: None,
            state_store,
            settings_store,
            help: HelpState::default(),
            settings_ui: SettingsOverlayState::default(),
            mode_toasts: ToastState::new(false),
            palette: Palette::fallback(),
            text_palette: Palette::fallback(),
            gfx_palette: Palette::fallback(),
            gfx_fg: probe::Rgb {
                r: 210,
                g: 212,
                b: 217,
            },
            gfx_bg: probe::Rgb {
                r: 23,
                g: 25,
                b: 29,
            },
            gfx_capable: false,
            gfx_active: false,
            gfx_medium: TransferMedium::Unsupported,
            gfx_pixel_geom: PixelGeometry::fallback(cols, rows),
            sgr_pixel_supported: false,
            sgr_pixel_active: false,
            cli_render_override: None,
            pending_gfx_wire: Vec::new(),
            last_gfx_layout_us: 0,
            last_gfx_raster_us: 0,
            last_gfx_encode_us: 0,
            last_gfx_cache_hit: false,
            #[cfg(target_os = "macos")]
            gfx: None,
            gfx_toc_scroll: 0,
            gfx_toc_last_cursor: usize::MAX,
            gfx_ann_scroll: 0,
            gfx_ann_last_cursor: usize::MAX,
            policy,
            renderer: FrameRenderer::new(cols, rows),
            perf: PerfLogger::open(&tmp.join("perf.log")),
            cols,
            rows,
            size_tracker,
            last_visible_rows: Vec::new(),
            last_visible_rows_right: None,
            last_toc_rows: Vec::new(),
            last_click: None,
            last_wheel_event: None,
            last_page_flip_wheel: None,
            resize_settle_at: None,
            dirty: true,
            quit: false,
            annotations,
            panel_tab: PanelTab::Toc,
            ann_list: AnnotationListState::default(),
            last_tab_bar: TabBarHit::default(),
            popover: PopoverState::None,
            last_popover_hits: PopoverHitMap::default(),
            last_note_markers: Vec::new(),
            flash: None,
            last_flash_bright: false,
            notice_toast: None,
            pending_auto_copy: false,
            last_activity: Instant::now(),
            chrome_faded: false,
            state_dirty_since: None,
            x: ReaderState::default(),
        }
    }

    #[test]
    fn narrow_80x24_uses_centered_overlay_and_preserves_content_width() {
        let closed_80 = compute_geometry(80, 24, false);
        let open_80 = compute_geometry(80, 24, true);
        assert_eq!(open_80.toc.mode, TocLayoutMode::Overlay);
        assert_eq!(closed_80.content_width, open_80.content_width);
        assert_eq!(closed_80.content_width, DEFAULT_CONTENT_WIDTH);
        assert_eq!(closed_80.reader_x, (80 - DEFAULT_CONTENT_WIDTH) / 2);
        assert_eq!(closed_80.columns, 1);
        assert!(closed_80.reader_x + closed_80.content_width <= 80);
        assert!(open_80.toc.outer_x > 0);
        assert!(open_80.toc.outer_x + open_80.toc.outer_w < 80);

        let open_120 = compute_geometry(120, 40, true);
        let closed_120 = compute_geometry(120, 40, false);
        assert_eq!(open_120.toc.mode, TocLayoutMode::Sidebar);
        assert_eq!(closed_120.content_width, open_120.content_width);
        assert!(open_120.reader_x > open_120.toc.outer_w);
        assert!(open_120.reader_x + open_120.content_width <= 120);

        let spread_200 = compute_geometry(200, 120, false);
        assert_eq!(spread_200.columns, 2);
        assert_eq!(spread_200.content_width, DEFAULT_CONTENT_WIDTH);
        let right_x = spread_200.reader_right_x.expect("right column expected");
        assert_eq!(
            right_x,
            spread_200.reader_x + spread_200.content_width + COLUMN_GAP
        );
        assert!(right_x + spread_200.content_width <= 200);

        let scroll_200 = compute_geometry_with_settings(
            200,
            120,
            false,
            &Settings::default(),
            ReadingMode::Scroll,
        );
        assert_eq!(scroll_200.columns, 1);
        assert_eq!(scroll_200.reader_right_x, None);

        let single_cfg = Settings {
            columns: ColumnMode::Single,
            ..Settings::default()
        };
        assert_eq!(
            compute_geometry_with_settings(200, 120, false, &single_cfg, ReadingMode::Paged)
                .columns,
            1
        );
        let double_cfg = Settings {
            columns: ColumnMode::Double,
            ..Settings::default()
        };
        let dbl_120 =
            compute_geometry_with_settings(120, 40, false, &double_cfg, ReadingMode::Paged);
        assert_eq!(dbl_120.columns, 2);
        assert!(dbl_120.reader_right_x.unwrap() + dbl_120.content_width <= 120);
        assert_eq!(
            compute_geometry_with_settings(80, 24, false, &double_cfg, ReadingMode::Paged).columns,
            1
        );

        let closed_50 = compute_geometry(50, 20, false);
        let open_50 = compute_geometry(50, 20, true);
        assert_eq!(closed_50.content_width, open_50.content_width);
        assert!(closed_50.reader_x + closed_50.content_width <= 50);

        assert!(!is_terminal_too_small(20, 5));
        let open_20x5 = compute_geometry(20, 5, true);
        assert!(open_20x5.toc.outer_x + open_20x5.toc.outer_w <= 20);
        assert!(open_20x5.toc.outer_y + open_20x5.toc.outer_h <= 5);
    }

    #[test]
    fn too_small_terminal_shows_only_single_centered_muted_hint() {
        use std::num::NonZeroU16;

        let policy = WidthPolicy::narrow();
        let muted = CellStyle {
            fg: Color::Default,
            bg: Color::Default,
            attrs: CellAttrs::DIM,
            ..CellStyle::default()
        };

        for (cols, rows, expected_hint) in [
            (12u16, 4u16, "Too small"),
            (12, 6, "Too small"),
            (19, 10, "Window too small"),
            (40, 4, "Window too small"),
            (6, 3, "Small"),
        ] {
            assert!(is_terminal_too_small(cols, rows));
            let mut renderer = FrameRenderer::new(cols, rows);
            paint_too_small(renderer.grid_mut(), &policy, muted);
            let (frame, full) = renderer.encode_frame();
            assert!(full);
            assert!(frame.starts_with(b"\x1b[?2026h"));
            assert!(frame.ends_with(b"\x1b[?2026l"));

            let mut vt = vt100::Parser::new(
                NonZeroU16::new(rows).unwrap(),
                NonZeroU16::new(cols).unwrap(),
                0,
            );
            vt.process(frame);

            let contents = vt.screen().contents();
            let non_empty_lines: Vec<&str> = contents
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            assert_eq!(
                non_empty_lines,
                vec![expected_hint],
                "unexpected output at {cols}x{rows}: {contents:?}"
            );
            let mid_row = rows / 2;
            let expected_x = cols.saturating_sub(policy.str_width(expected_hint) as u16) / 2;
            let cell = vt.screen().cell(mid_row, expected_x).unwrap();
            assert!(cell.dim(), "hint must be muted/dim at {cols}x{rows}");
        }
    }

    #[test]
    fn wide_sidebar_mouse_click_keeps_panel_focus_and_i_toggles_annotations_closed() {
        use crate::annotations::{AnnotationStore, TextPos};
        use crate::epub::test_support::write_epub2_ncx;
        use crate::term::probe::resolve_effective_size;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("state");
        let epub_path = write_epub2_ncx(tmp.path(), "panel_focus.epub");
        let book = EpubBook::open(&epub_path).unwrap();
        let toc = TocState::from_items(&book.toc);
        let mut annotations = AnnotationManager::from_store(AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &epub_path,
            book.title(),
            &book.package.author,
        ));
        annotations
            .add_highlight(
                0,
                TextPos { block: 1, byte: 0 },
                TextPos { block: 1, byte: 12 },
                "\u{4E2D}\u{6587}\u{6E90}\u{7801}".into(),
                HighlightColor::Yellow,
                "First note".into(),
            )
            .unwrap();
        annotations
            .add_highlight(
                1,
                TextPos { block: 0, byte: 0 },
                TextPos { block: 0, byte: 6 },
                "Chapter Two".into(),
                HighlightColor::Green,
                String::new(),
            )
            .unwrap();

        let policy = WidthPolicy::narrow();
        let settings_store = SettingsStore::load_from_dir(state_dir.clone());
        let state_store = StateStore::load_from_dir(state_dir);
        let cols = 120u16;
        let rows = 40u16;
        let geom = compute_geometry_with_settings(
            cols,
            rows,
            false,
            &settings_store.settings,
            ReadingMode::Paged,
        );
        let viewport = Viewport::new_with_config(
            book,
            geom.content_width,
            geom.view_height,
            policy.clone(),
            settings_store.settings.layout_config(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();
        let size_tracker =
            SizeTracker::from_effective(resolve_effective_size(Some((cols, rows)), None));

        let mut app = App {
            book_path: epub_path,
            viewport,
            toc,
            selection: None,
            state_store,
            settings_store,
            help: HelpState::default(),
            settings_ui: SettingsOverlayState::default(),
            mode_toasts: ToastState::new(false),
            palette: Palette::fallback(),
            text_palette: Palette::fallback(),
            gfx_palette: Palette::fallback(),
            gfx_fg: probe::Rgb {
                r: 210,
                g: 212,
                b: 217,
            },
            gfx_bg: probe::Rgb {
                r: 23,
                g: 25,
                b: 29,
            },
            gfx_capable: false,
            gfx_active: false,
            gfx_medium: TransferMedium::Unsupported,
            gfx_pixel_geom: PixelGeometry::fallback(cols, rows),
            sgr_pixel_supported: false,
            sgr_pixel_active: false,
            cli_render_override: None,
            pending_gfx_wire: Vec::new(),
            last_gfx_layout_us: 0,
            last_gfx_raster_us: 0,
            last_gfx_encode_us: 0,
            last_gfx_cache_hit: false,
            #[cfg(target_os = "macos")]
            gfx: None,
            gfx_toc_scroll: 0,
            gfx_toc_last_cursor: usize::MAX,
            gfx_ann_scroll: 0,
            gfx_ann_last_cursor: usize::MAX,
            policy,
            renderer: FrameRenderer::new(cols, rows),
            perf: PerfLogger::open(&tmp.path().join("perf.log")),
            cols,
            rows,
            size_tracker,
            last_visible_rows: Vec::new(),
            last_visible_rows_right: None,
            last_toc_rows: Vec::new(),
            last_click: None,
            last_wheel_event: None,
            last_page_flip_wheel: None,
            resize_settle_at: None,
            dirty: true,
            quit: false,
            annotations,
            panel_tab: PanelTab::Toc,
            ann_list: AnnotationListState::default(),
            last_tab_bar: TabBarHit::default(),
            popover: PopoverState::None,
            last_popover_hits: PopoverHitMap::default(),
            last_note_markers: Vec::new(),
            flash: None,
            last_flash_bright: false,
            notice_toast: None,
            pending_auto_copy: false,
            last_activity: Instant::now(),
            chrome_faded: false,
            state_dirty_since: None,
            x: ReaderState::default(),
        };

        use std::num::NonZeroU16;
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            0,
        );

        app.handle_key(KeyEvent::from(KeyCode::Char('i'))).unwrap();
        assert!(app.toc.is_open && app.toc.focused);
        assert_eq!(app.panel_tab, PanelTab::Annotations);
        app.paint_frame().unwrap();

        {
            let (frame, _) = app.renderer.encode_frame();
            vt.process(frame);
            let sidebar_end = (app.geometry().toc.outer_w + 1).min(cols);
            let sidebar: String = (0..rows)
                .map(|r| {
                    (0..sidebar_end)
                        .map(|c| {
                            vt.screen()
                                .cell(r, c)
                                .map(|cell| cell.contents())
                                .unwrap_or(" ")
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                sidebar.contains("Contents  Notes 2"),
                "expected borderless tab bar:\n{sidebar}"
            );
            assert!(sidebar.contains("▎"), "expected color bar `▎`:\n{sidebar}");
            assert!(
                vt.screen()
                    .cell(0, 0)
                    .map(|cell| cell.inverse())
                    .unwrap_or(false),
                "fallback sidebar without OSC 10/11 must use SGR 7 reverse surface"
            );
            for forbidden in ["┌", "┐", "└", "┘", "│", "↳", "(2)", "|"] {
                assert!(
                    !sidebar.contains(forbidden),
                    "wide sidebar must not contain `{forbidden}`:\n{sidebar}"
                );
            }
        }

        let click_ann0 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: app.geometry().toc.list_y + 1,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_ann0).unwrap(), "ann_mouse_jump");
        assert!(app.toc.is_open);
        assert!(
            app.toc.focused,
            "clicking annotation item in wide sidebar must keep panel focus"
        );

        let before = app.annotations.len();
        assert_eq!(
            app.handle_key(KeyEvent::from(KeyCode::Char('d'))).unwrap(),
            "ann_delete"
        );
        assert_eq!(app.annotations.len(), before - 1);
        app.handle_key(KeyEvent::from(KeyCode::Char('u'))).unwrap();
        assert_eq!(app.annotations.len(), before, "undo must bring it back");
        assert!(app.toc.is_open && app.toc.focused);
        assert_eq!(
            app.handle_key(KeyEvent::from(KeyCode::Char('j'))).unwrap(),
            "ann_nav"
        );
        assert_eq!(app.ann_list.cursor, 1);

        app.handle_key(KeyEvent::from(KeyCode::Char('['))).unwrap();
        assert_eq!(app.panel_tab, PanelTab::Toc);
        app.paint_frame().unwrap();
        {
            let (frame, _) = app.renderer.encode_frame();
            vt.process(frame);
            let sidebar_end = (app.geometry().toc.outer_w + 1).min(cols);
            let sidebar: String = (0..rows)
                .map(|r| {
                    (0..sidebar_end)
                        .map(|c| {
                            vt.screen()
                                .cell(r, c)
                                .map(|cell| cell.contents())
                                .unwrap_or(" ")
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                sidebar.contains("▎"),
                "active TOC row should show left `▎` bar:\n{sidebar}"
            );
            for forbidden in ["│", "┌", "●", "▸", "▾", "|"] {
                assert!(
                    !sidebar.contains(forbidden),
                    "borderless TOC must not contain `{forbidden}`:\n{sidebar}"
                );
            }
        }
        let ch1_row_idx = app
            .last_toc_rows
            .iter()
            .position(|r| app.toc.target_for_node(r.node_idx).map(|(c, _)| c) == Some(1))
            .expect("chapter 1 TOC row must exist");
        let click_toc1 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: app.geometry().toc.list_y + ch1_row_idx as u16,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_toc1).unwrap(), "toc_mouse_jump");
        assert_eq!(app.viewport.current_chapter(), 1);
        assert!(
            app.toc.is_open && app.toc.focused,
            "clicking TOC item in wide sidebar must keep panel focus"
        );

        app.handle_key(KeyEvent::from(KeyCode::Char('i'))).unwrap();
        assert!(app.toc.is_open && app.panel_tab == PanelTab::Annotations);
        assert_eq!(
            app.handle_key(KeyEvent::from(KeyCode::Char('i'))).unwrap(),
            "ann_close"
        );
        assert!(!app.toc.is_open);

        app.handle_key(KeyEvent::from(KeyCode::Char('i'))).unwrap();
        assert!(app.toc.is_open && app.toc.focused);
        let click_reader = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 60,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(click_reader).unwrap();
        assert!(app.toc.is_open && !app.toc.focused);
        app.handle_key(KeyEvent::from(KeyCode::Char('i'))).unwrap();
        assert!(
            !app.toc.is_open,
            "pressing `i` when Annotations tab is open (even unfocused) must close panel"
        );

        app.paint_frame().unwrap();
        {
            let (frame, _) = app.renderer.encode_frame();
            vt.process(frame);
            let bottom_row: String = (0..cols)
                .map(|c| {
                    vt.screen()
                        .cell(rows - 1, c)
                        .map(|cell| cell.contents())
                        .unwrap_or("")
                })
                .collect();
            let trimmed = bottom_row.trim();
            assert!(
                trimmed.ends_with('%') && !trimmed.contains('/'),
                "bottom-right progress should show minimal percent only, got `{trimmed}`"
            );
        }

        let cur_ch = app.viewport.current_chapter();
        app.selection = Some(Selection::from_range(cur_ch, 0, 12));
        app.popover = PopoverState::Selection;
        app.paint_frame().unwrap();
        let green_rect = app
            .last_popover_hits
            .items
            .iter()
            .find_map(|(r, a)| {
                (*a == PopoverHitAction::PickColor(HighlightColor::Green)).then_some(*r)
            })
            .expect("selection pill must expose green dot hit target");
        let click_green = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: green_rect.x + green_rect.w / 2,
            row: green_rect.y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_green).unwrap(), "hl_add");
        assert!(app.selection.is_none());
        let new_id = app
            .popover
            .highlight_id()
            .expect("should switch to highlight pill")
            .to_owned();
        assert_eq!(
            app.annotations.get(&new_id).unwrap().color,
            HighlightColor::Green
        );

        assert!(!app.tick_ui_timers());
        app.palette = Palette::from_fg_bg(
            crate::term::probe::Rgb {
                r: 230,
                g: 230,
                b: 230,
            },
            crate::term::probe::Rgb {
                r: 30,
                g: 30,
                b: 36,
            },
        );
        app.last_activity = Instant::now() - Duration::from_millis(IDLE_CHROME_FADE_MS + 100);
        assert!(app.tick_ui_timers());
        assert!(app.chrome_faded);
        app.process_event_batch(vec![Event::Key(KeyEvent::from(KeyCode::Null))])
            .unwrap();
        assert!(!app.chrome_faded);
    }

    #[test]
    fn sgr_1016_pixel_and_1006_cell_mouse_coordinate_decoding() {
        let pg = PixelGeometry {
            cols: 120,
            rows: 40,
            cell_w: 18,
            cell_h: 36,
            area_w: 2160,
            area_h: 1440,
        };
        let (cc, cr, px, py) = decode_mouse_coords_with(185, 75, true, 120, 40, pg);
        assert_eq!((cc, cr), (10, 2));
        assert!((px - 185.0).abs() < 1e-6 && (py - 75.0).abs() < 1e-6);

        let (cc2, cr2, _, _) = decode_mouse_coords_with(9999, 9999, true, 120, 40, pg);
        assert_eq!((cc2, cr2), (119, 39));

        let (cc3, cr3, px3, py3) = decode_mouse_coords_with(10, 2, false, 120, 40, pg);
        assert_eq!((cc3, cr3), (10, 2));
        assert!((px3 - 189.0).abs() < 1e-6 && (py3 - 90.0).abs() < 1e-6);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn graphics_mode_paged_scroll_hit_test_z_occlusion_and_live_text_switch() {
        use crate::annotations::AnnotationStore;
        use crate::epub::test_support::write_epub2_ncx;
        use crate::term::probe::{Rgb, resolve_effective_size};
        use std::num::NonZeroU16;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path().join("gfx_state");
        let epub_path = write_epub2_ncx(tmp.path(), "gfx_test.epub");
        let book = EpubBook::open(&epub_path).unwrap();
        let toc = TocState::from_items(&book.toc);
        let annotations = AnnotationManager::from_store(AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &epub_path,
            book.title(),
            &book.package.author,
        ));
        let policy = WidthPolicy::narrow();
        let settings_store = SettingsStore::load_from_dir(state_dir.clone());
        let state_store = StateStore::load_from_dir(state_dir);

        let cols = 120u16;
        let rows = 36u16;
        let pg = PixelGeometry {
            cols,
            rows,
            cell_w: 18,
            cell_h: 36,
            area_w: cols as u32 * 18,
            area_h: rows as u32 * 36,
        };
        let fg = Rgb {
            r: 220,
            g: 220,
            b: 220,
        };
        let bg = Rgb {
            r: 24,
            g: 26,
            b: 31,
        };
        let gfx_palette = Palette::from_fg_bg(fg, bg);
        let geom = compute_geometry_with_settings(
            cols,
            rows,
            false,
            &settings_store.settings,
            ReadingMode::Paged,
        );
        let mut viewport = Viewport::new_with_config(
            book,
            geom.content_width,
            geom.view_height,
            policy.clone(),
            settings_store.settings.layout_config(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();
        let mut backend = GfxBackend::new(TransferMedium::Direct, pg, fg, bg, gfx_palette, None);
        backend
            .sync_from_anchor(
                &mut viewport.window,
                &settings_store.settings,
                geom,
                ReadingAnchor::default(),
            )
            .unwrap();
        let size_tracker =
            SizeTracker::from_effective(resolve_effective_size(Some((cols, rows)), None));
        let mut settings_ui = SettingsOverlayState::default();
        settings_ui.set_gfx_active(true);

        let mut app = App {
            book_path: epub_path,
            viewport,
            toc,
            selection: None,
            state_store,
            settings_store,
            help: HelpState::default(),
            settings_ui,
            mode_toasts: ToastState::new(false),
            palette: gfx_palette,
            text_palette: Palette::fallback(),
            gfx_palette,
            gfx_fg: fg,
            gfx_bg: bg,
            gfx_capable: true,
            gfx_active: true,
            gfx_medium: TransferMedium::Direct,
            gfx_pixel_geom: pg,
            sgr_pixel_supported: false,
            sgr_pixel_active: false,
            cli_render_override: None,
            pending_gfx_wire: Vec::new(),
            last_gfx_layout_us: 0,
            last_gfx_raster_us: 0,
            last_gfx_encode_us: 0,
            last_gfx_cache_hit: false,
            gfx: Some(backend),
            gfx_toc_scroll: 0,
            gfx_toc_last_cursor: usize::MAX,
            gfx_ann_scroll: 0,
            gfx_ann_last_cursor: usize::MAX,
            policy,
            renderer: FrameRenderer::new(cols, rows),
            perf: PerfLogger::open(&tmp.path().join("perf.log")),
            cols,
            rows,
            size_tracker,
            last_visible_rows: Vec::new(),
            last_visible_rows_right: None,
            last_toc_rows: Vec::new(),
            last_click: None,
            last_wheel_event: None,
            last_page_flip_wheel: None,
            resize_settle_at: None,
            dirty: true,
            quit: false,
            annotations,
            panel_tab: PanelTab::Toc,
            ann_list: AnnotationListState::default(),
            last_tab_bar: TabBarHit::default(),
            popover: PopoverState::None,
            last_popover_hits: PopoverHitMap::default(),
            last_note_markers: Vec::new(),
            flash: None,
            last_flash_bright: false,
            notice_toast: None,
            pending_auto_copy: false,
            last_activity: Instant::now(),
            chrome_faded: false,
            state_dirty_since: None,
            x: ReaderState::default(),
        };

        app.paint_frame().unwrap();
        let (ch, range) = app.visible_text().unwrap().remove(0);
        let doc = app.viewport.window.doc_ref(ch).unwrap();
        let word = doc.text[range.start as usize..range.end as usize]
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        let wire = app.gfx.as_ref().unwrap().wire_buf.clone();
        assert!(
            !wire.is_empty(),
            "first graphics frame must produce Kitty APC"
        );
        let wire_str = String::from_utf8_lossy(&wire);
        assert!(
            wire_str.contains("z=0"),
            "full-window Paged graphics frame must be placed at z=0: {wire_str}"
        );
        let mut out = Vec::new();
        app.renderer.present_with_gfx(&mut out, &wire).unwrap();
        assert!(out.starts_with(b"\x1b[?2026h"));
        assert!(out.ends_with(b"\x1b[0m\x1b[?2026l"));
        let pos_2j = out.windows(4).position(|w| w == b"\x1b[2J").unwrap();
        let pos_apc = out.windows(3).position(|w| w == b"\x1b_G").unwrap();
        assert!(
            pos_apc > pos_2j,
            "Kitty graphics placement must follow CSI 2J inside the atomic 2026 frame"
        );
        let mut vt = vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            0,
        );
        vt.process(&out);
        let cells = vt.screen().contents();
        assert!(
            cells.contains(&word),
            "the page must be readable from the pane, got: {cells:?}"
        );
        assert!(
            out.windows(6).any(|w| w == b"\x1b[0;8m"),
            "page text in the cells must be concealed"
        );

        let g = app.geometry();
        let ox = g.reader_x as f64 * pg.cell_w as f64;
        let oy = 2.0 * pg.cell_h as f64;
        let mut found_hit = None;
        for dy in (40..500).step_by(20) {
            for dx in (80..500).step_by(25) {
                if let Some(hit) = app.hit_test_body(0, 0, ox + dx as f64, oy + dy as f64, false) {
                    found_hit = Some(hit);
                    break;
                }
            }
            if found_hit.is_some() {
                break;
            }
        }
        assert!(
            found_hit.is_some(),
            "graphics pixel hit-test must locate glyphs inside the rendered canvas"
        );

        let (sel_ch, sel_hit) = found_hit.unwrap();
        app.selection = Some(Selection::from_range(
            sel_ch,
            sel_hit.byte_start,
            sel_hit.byte_end,
        ));
        app.popover = PopoverState::Selection;
        app.paint_frame().unwrap();
        let green_px = app
            .gfx
            .as_ref()
            .unwrap()
            .ui_hits
            .popover_items
            .iter()
            .find_map(|(r, act)| {
                (*act == PopoverHitAction::PickColor(HighlightColor::Green)).then_some(*r)
            })
            .expect("Graphics selection pill must populate pixel hit target for Green dot");
        app.sgr_pixel_active = true;
        let click_green = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: ((green_px.left + green_px.right) * 0.5).round() as u16,
            row: ((green_px.top + green_px.bottom) * 0.5).round() as u16,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_green).unwrap(), "hl_add");
        assert!(app.selection.is_none());
        let hl_id = app
            .popover
            .highlight_id()
            .expect("clicking color dot must open Highlight pill")
            .to_owned();
        assert_eq!(
            app.annotations.get(&hl_id).unwrap().color,
            HighlightColor::Green
        );
        app.popover = PopoverState::None;

        app.handle_key(KeyEvent::from(KeyCode::Char(','))).unwrap();
        assert!(app.settings_ui.is_open);
        app.paint_frame().unwrap();
        let prev_size = app.settings_store.settings.gfx_font_size;
        let font_size_row = app
            .gfx
            .as_ref()
            .unwrap()
            .ui_hits
            .settings_rows
            .get(2)
            .copied()
            .expect("Settings row 2 (Font Size) hit target must exist");
        let inc_r = font_size_row
            .inc_rect
            .expect("Font Size inc_rect must exist");
        let click_inc = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: ((inc_r.left + inc_r.right) * 0.5).round() as u16,
            row: ((inc_r.top + inc_r.bottom) * 0.5).round() as u16,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_inc).unwrap(), "settings_change");
        assert!(app.settings_store.settings.gfx_font_size > prev_size);
        let click_outside = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(app.handle_mouse(click_outside).unwrap(), "settings_close");
        assert!(!app.settings_ui.is_open);

        app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
        assert_eq!(app.viewport.mode, ReadingMode::Scroll);
        app.mode_toasts = ToastState::new(false);
        app.paint_frame().unwrap();
        assert!(!app.gfx.as_ref().unwrap().wire_buf.is_empty());

        app.handle_key(KeyEvent::from(KeyCode::Char('j'))).unwrap();
        app.paint_frame().unwrap();
        let crop_wire = String::from_utf8_lossy(&app.gfx.as_ref().unwrap().wire_buf);
        if !crop_wire.is_empty() {
            assert!(
                crop_wire.contains("a=p") && crop_wire.len() < 256,
                "smooth scroll inside strip must use lightweight a=p crop, got: {crop_wire}"
            );
        }

        app.handle_key(KeyEvent::from(KeyCode::Char('?'))).unwrap();
        assert!(app.help.is_open);
        app.paint_frame().unwrap();
        assert!(app.gfx.as_ref().unwrap().ui_hits.help_rect.is_some());
        let help_wire = String::from_utf8_lossy(&app.gfx.as_ref().unwrap().wire_buf);
        assert!(
            help_wire.contains("i=33") && help_wire.contains("z=5"),
            "Help overlay in Scroll mode must composite opaque full-window id=33 at z=5"
        );
        assert_eq!(app.handle_mouse(click_outside).unwrap(), "help_close");
        assert!(!app.help.is_open);
        app.paint_frame().unwrap();
        let dismiss_wire = String::from_utf8_lossy(&app.gfx.as_ref().unwrap().wire_buf);
        assert!(
            dismiss_wire.contains("a=d,d=i,i=33"),
            "dismissing Help in Scroll mode must delete overlay id=33: {dismiss_wire}"
        );
        app.sgr_pixel_active = false;

        app.settings_store.settings.render_mode = RenderMode::Text;
        app.apply_render_mode_change().unwrap();
        assert!(!app.gfx_active);
        assert!(!app.settings_ui.gfx_active);
        let del_str = String::from_utf8_lossy(&app.pending_gfx_wire);
        assert!(
            del_str.contains("a=d,d=i"),
            "switching Graphics->Text must emit Kitty image deletion: {del_str}"
        );
    }

    #[test]
    fn scroll_to_paged_roundtrip_preserves_anchor_in_text_and_graphics_modes() {
        use crate::annotations::AnnotationStore;
        use crate::term::probe::resolve_effective_size;
        use std::io::Write;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let epub_path = tmp.path().join("long_chapter.epub");
        {
            let file = std::fs::File::create(&epub_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/epub+zip").unwrap();
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("META-INF/container.xml", opts).unwrap();
            zip.write_all(
                br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
            )
            .unwrap();
            zip.start_file("OEBPS/content.opf", opts).unwrap();
            zip.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Long Chapter Test</dc:title>
    <dc:creator>Test Author</dc:creator>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx"><itemref idref="ch1"/></spine>
</package>"#
                    .as_bytes(),
            )
            .unwrap();
            zip.start_file("OEBPS/toc.ncx", opts).unwrap();
            zip.write_all(
                r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <navMap>
    <navPoint id="n1" playOrder="1"><navLabel><text>Chapter One</text></navLabel><content src="ch1.xhtml"/></navPoint>
  </navMap>
</ncx>"#
                    .as_bytes(),
            )
            .unwrap();
            let mut body = String::from("<h1>Chapter One</h1>\n");
            for i in 0..25 {
                body.push_str(&format!(
                    "<p>Paragraph {:02}: This long test paragraph verifies that switching between scroll mode and paged mode preserves the exact reading anchor without jumping back to the chapter start, wrapping across multiple lines at standard terminal widths.</p>\n",
                    i
                ));
            }
            zip.start_file("OEBPS/ch1.xhtml", opts).unwrap();
            zip.write_all(
                format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter One</title></head><body>{body}</body></html>"#
                )
                .as_bytes(),
            )
            .unwrap();
            zip.finish().unwrap();
        }

        let state_dir = tmp.path().join("state");
        let cols = 120u16;
        let rows = 40u16;
        let book = EpubBook::open(&epub_path).unwrap();
        let toc = TocState::from_items(&book.toc);
        let annotations = AnnotationManager::from_store(AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &epub_path,
            book.title(),
            &book.package.author,
        ));
        let policy = WidthPolicy::narrow();
        let settings_store = SettingsStore::load_from_dir(state_dir.clone());
        let state_store = StateStore::load_from_dir(state_dir.clone());
        let geom = compute_geometry_with_settings(
            cols,
            rows,
            false,
            &settings_store.settings,
            ReadingMode::Paged,
        );
        let viewport = Viewport::new_with_config(
            book,
            geom.content_width,
            geom.view_height,
            policy.clone(),
            settings_store.settings.layout_config(),
            ReadingAnchor::default(),
            ReadingMode::Paged,
        )
        .unwrap();
        let size_tracker =
            SizeTracker::from_effective(resolve_effective_size(Some((cols, rows)), None));

        let mut app = App {
            book_path: epub_path.clone(),
            viewport,
            toc,
            selection: None,
            state_store,
            settings_store,
            help: HelpState::default(),
            settings_ui: SettingsOverlayState::default(),
            mode_toasts: ToastState::new(false),
            palette: Palette::fallback(),
            text_palette: Palette::fallback(),
            gfx_palette: Palette::fallback(),
            gfx_fg: probe::Rgb {
                r: 220,
                g: 220,
                b: 220,
            },
            gfx_bg: probe::Rgb {
                r: 24,
                g: 26,
                b: 31,
            },
            gfx_capable: false,
            gfx_active: false,
            gfx_medium: TransferMedium::Unsupported,
            gfx_pixel_geom: PixelGeometry::fallback(cols, rows),
            sgr_pixel_supported: false,
            sgr_pixel_active: false,
            cli_render_override: None,
            pending_gfx_wire: Vec::new(),
            last_gfx_layout_us: 0,
            last_gfx_raster_us: 0,
            last_gfx_encode_us: 0,
            last_gfx_cache_hit: false,
            #[cfg(target_os = "macos")]
            gfx: None,
            gfx_toc_scroll: 0,
            gfx_toc_last_cursor: usize::MAX,
            gfx_ann_scroll: 0,
            gfx_ann_last_cursor: usize::MAX,
            policy: policy.clone(),
            renderer: FrameRenderer::new(cols, rows),
            perf: PerfLogger::open(&tmp.path().join("perf.log")),
            cols,
            rows,
            size_tracker,
            last_visible_rows: Vec::new(),
            last_visible_rows_right: None,
            last_toc_rows: Vec::new(),
            last_click: None,
            last_wheel_event: None,
            last_page_flip_wheel: None,
            resize_settle_at: None,
            dirty: true,
            quit: false,
            annotations,
            panel_tab: PanelTab::Toc,
            ann_list: AnnotationListState::default(),
            last_tab_bar: TabBarHit::default(),
            popover: PopoverState::None,
            last_popover_hits: PopoverHitMap::default(),
            last_note_markers: Vec::new(),
            flash: None,
            last_flash_bright: false,
            notice_toast: None,
            pending_auto_copy: false,
            last_activity: Instant::now(),
            chrome_faded: false,
            state_dirty_since: None,
            x: ReaderState::default(),
        };

        app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
        assert_eq!(app.viewport.mode, ReadingMode::Scroll);
        for _ in 0..30 {
            app.handle_key(KeyEvent::from(KeyCode::Char('j'))).unwrap();
        }
        let scroll_anchor = app.current_anchor();
        assert!(
            scroll_anchor.block > 0,
            "30 scroll steps must advance past block 0, got {scroll_anchor:?}"
        );

        app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
        assert_eq!(app.viewport.mode, ReadingMode::Paged);
        let paged_anchor = app.current_anchor();
        assert_eq!(
            paged_anchor, scroll_anchor,
            "Scroll -> Paged must keep exact ReadingAnchor (must not reset to block 0)"
        );

        let reloaded_state = StateStore::load_from_dir(state_dir.clone());
        let saved = reloaded_state
            .get_progress(&epub_path)
            .expect("state.json must have entry after mode toggle");
        assert_eq!(saved.anchor(), scroll_anchor);

        app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
        assert_eq!(app.viewport.mode, ReadingMode::Scroll);
        assert_eq!(
            app.current_anchor(),
            scroll_anchor,
            "Paged -> Scroll round-trip must preserve ReadingAnchor"
        );

        #[cfg(target_os = "macos")]
        {
            let pg = PixelGeometry {
                cols,
                rows,
                cell_w: 18,
                cell_h: 36,
                area_w: cols as u32 * 18,
                area_h: rows as u32 * 36,
            };
            let fg = probe::Rgb {
                r: 220,
                g: 220,
                b: 220,
            };
            let bg = probe::Rgb {
                r: 24,
                g: 26,
                b: 31,
            };
            let gfx_palette = Palette::from_fg_bg(fg, bg);
            let mut backend =
                GfxBackend::new(TransferMedium::Direct, pg, fg, bg, gfx_palette, None);
            let start_anchor = ReadingAnchor::default();
            let g_scroll = app.geometry();
            backend
                .sync_from_anchor(
                    &mut app.viewport.window,
                    &app.settings_store.settings,
                    g_scroll,
                    start_anchor,
                )
                .unwrap();
            app.gfx_capable = true;
            app.gfx_active = true;
            app.gfx_pixel_geom = pg;
            app.gfx_palette = gfx_palette;
            app.palette = gfx_palette;
            app.gfx = Some(backend);
            app.viewport
                .set_mode_at_anchor(ReadingMode::Scroll, start_anchor)
                .unwrap();
            app.sync_viewport_geometry_at(start_anchor).unwrap();

            for _ in 0..30 {
                app.handle_key(KeyEvent::from(KeyCode::Char('j'))).unwrap();
            }
            let gfx_scroll_anchor = app.current_anchor();
            assert!(
                gfx_scroll_anchor.block > 0,
                "30 scroll steps in Graphics mode must advance past block 0, got {gfx_scroll_anchor:?}"
            );

            app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
            assert_eq!(app.viewport.mode, ReadingMode::Paged);
            let gfx_paged_anchor = app.current_anchor();
            assert_eq!(
                gfx_paged_anchor, gfx_scroll_anchor,
                "Graphics Scroll -> Paged must keep ReadingAnchor (got {gfx_paged_anchor:?}, expected {gfx_scroll_anchor:?})"
            );

            app.handle_key(KeyEvent::from(KeyCode::Char('m'))).unwrap();
            assert_eq!(app.viewport.mode, ReadingMode::Scroll);
            let gfx_back_anchor = app.current_anchor();
            assert_eq!(
                gfx_back_anchor, gfx_scroll_anchor,
                "Graphics Paged -> Scroll round-trip must preserve ReadingAnchor"
            );
        }
    }

    #[test]
    fn cover_pages_render_centered_title_and_author_in_text_mode() {
        use crate::annotations::AnnotationStore;
        use crate::term::probe::resolve_effective_size;
        use std::io::Write;
        use std::num::NonZeroU16;
        use tempfile::TempDir;

        let cover_variants = [
            (
                "table_img.epub",
                "How to Read a Book",
                "Mortimer J. Adler, Charles Van Doren",
                r#"<table><tr><td><img src="cover.jpg" alt=""/></td></tr></table>"#,
            ),
            (
                "svg_cover.epub",
                "Atomic Habits",
                "James Clear",
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 600 900"><image width="600" height="900" xlink:href="cover.jpg"/></svg>"#,
            ),
            (
                "div_nbsp_cover.epub",
                "Inside Local Governance",
                "Lan Xiaohuan",
                r#"<div class="cover"><img alt="cover.jpg" src="cover.jpg"/></div><p>&#160;</p>"#,
            ),
        ];

        for (filename, title, author, cover_body) in cover_variants {
            let tmp = TempDir::new().unwrap();
            let epub_path = tmp.path().join(filename);
            {
                let file = std::fs::File::create(&epub_path).unwrap();
                let mut zip = zip::ZipWriter::new(file);
                let stored = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                zip.start_file("mimetype", stored).unwrap();
                zip.write_all(b"application/epub+zip").unwrap();
                let opts = zip::write::SimpleFileOptions::default();
                zip.start_file("META-INF/container.xml", opts).unwrap();
                zip.write_all(
                    br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
                )
                .unwrap();
                zip.start_file("OEBPS/content.opf", opts).unwrap();
                zip.write_all(
                    format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{author}</dc:creator>
  </metadata>
  <manifest>
    <item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="cover"/><itemref idref="ch1"/></spine>
</package>"#
                    )
                    .as_bytes(),
                )
                .unwrap();
                zip.start_file("OEBPS/cover.xhtml", opts).unwrap();
                zip.write_all(
                    format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Cover</title></head><body>{cover_body}</body></html>"#
                    )
                    .as_bytes(),
                )
                .unwrap();
                zip.start_file("OEBPS/ch1.xhtml", opts).unwrap();
                zip.write_all(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Body</p></body></html>"#
                        .as_bytes(),
                )
                .unwrap();
                zip.finish().unwrap();
            }

            let state_dir = tmp.path().join("state");
            let cols = 120u16;
            let rows = 40u16;
            let book = EpubBook::open(&epub_path).unwrap();
            let toc = TocState::from_items(&book.toc);
            let annotations = AnnotationManager::from_store(AnnotationStore::load_from_state_dir(
                state_dir.clone(),
                &epub_path,
                book.title(),
                &book.package.author,
            ));
            let policy = WidthPolicy::narrow();
            let settings_store = SettingsStore::load_from_dir(state_dir.clone());
            let state_store = StateStore::load_from_dir(state_dir);
            let geom = compute_geometry_with_settings(
                cols,
                rows,
                false,
                &settings_store.settings,
                ReadingMode::Paged,
            );
            let viewport = Viewport::new_with_config(
                book,
                geom.content_width,
                geom.view_height,
                policy.clone(),
                settings_store.settings.layout_config(),
                ReadingAnchor::default(),
                ReadingMode::Paged,
            )
            .unwrap();
            let size_tracker =
                SizeTracker::from_effective(resolve_effective_size(Some((cols, rows)), None));

            let mut app = App {
                book_path: epub_path,
                viewport,
                toc,
                selection: None,
                state_store,
                settings_store,
                help: HelpState::default(),
                settings_ui: SettingsOverlayState::default(),
                mode_toasts: ToastState::new(false),
                palette: Palette::fallback(),
                text_palette: Palette::fallback(),
                gfx_palette: Palette::fallback(),
                gfx_fg: probe::Rgb {
                    r: 220,
                    g: 220,
                    b: 220,
                },
                gfx_bg: probe::Rgb {
                    r: 24,
                    g: 26,
                    b: 31,
                },
                gfx_capable: false,
                gfx_active: false,
                gfx_medium: TransferMedium::Unsupported,
                gfx_pixel_geom: PixelGeometry::fallback(cols, rows),
                sgr_pixel_supported: false,
                sgr_pixel_active: false,
                cli_render_override: None,
                pending_gfx_wire: Vec::new(),
                last_gfx_layout_us: 0,
                last_gfx_raster_us: 0,
                last_gfx_encode_us: 0,
                last_gfx_cache_hit: false,
                #[cfg(target_os = "macos")]
                gfx: None,
                gfx_toc_scroll: 0,
                gfx_toc_last_cursor: usize::MAX,
                gfx_ann_scroll: 0,
                gfx_ann_last_cursor: usize::MAX,
                policy,
                renderer: FrameRenderer::new(cols, rows),
                perf: PerfLogger::open(&tmp.path().join("perf.log")),
                cols,
                rows,
                size_tracker,
                last_visible_rows: Vec::new(),
                last_visible_rows_right: None,
                last_toc_rows: Vec::new(),
                last_click: None,
                last_wheel_event: None,
                last_page_flip_wheel: None,
                resize_settle_at: None,
                dirty: true,
                quit: false,
                annotations,
                panel_tab: PanelTab::Toc,
                ann_list: AnnotationListState::default(),
                last_tab_bar: TabBarHit::default(),
                popover: PopoverState::None,
                last_popover_hits: PopoverHitMap::default(),
                last_note_markers: Vec::new(),
                flash: None,
                last_flash_bright: false,
                notice_toast: None,
                pending_auto_copy: false,
                last_activity: Instant::now(),
                chrome_faded: false,
                state_dirty_since: None,
                x: ReaderState::default(),
            };

            app.paint_frame().unwrap();
            let (frame, _) = app.renderer.encode_frame();
            let mut vt = vt100::Parser::new(
                NonZeroU16::new(rows).unwrap(),
                NonZeroU16::new(cols).unwrap(),
                0,
            );
            vt.process(frame);
            let screen = vt.screen().contents();
            assert!(
                screen.contains(title),
                "{filename}: cover must display centered title `{title}`:\n{screen}"
            );
            assert!(
                screen.contains(author),
                "{filename}: cover must display centered author `{author}`:\n{screen}"
            );

            let first_title_char = title.chars().next().unwrap().to_string();
            let mut found_title_cell = None;
            for r in 12..26u16 {
                for c in 20..100u16 {
                    if let Some(cell) = vt.screen().cell(r, c)
                        && cell.contents() == first_title_char
                    {
                        found_title_cell = Some((r, c, cell.bold(), cell.dim()));
                        break;
                    }
                }
                if found_title_cell.is_some() {
                    break;
                }
            }
            let (_, _, is_bold, is_dim) = found_title_cell.unwrap_or_else(|| {
                panic!("{filename}: title `{title}` was not centered on screen:\n{screen}")
            });
            assert!(
                is_bold && !is_dim,
                "{filename}: cover title should be bold and crisp (not dim)"
            );
        }
    }

    #[test]
    fn startup_gfx_fallback_notice_triggers_only_for_explicit_graphics_mode() {
        let toast = startup_gfx_fallback_notice(RenderMode::Graphics, false)
            .expect("explicit graphics mode on unsupported terminal must emit notice");
        assert_eq!(toast.message, "Graphics unsupported");
        assert_eq!(toast.align, ToastAlign::Right);
        assert!(!toast.is_expired(Instant::now()));
        assert!(toast.is_expired(Instant::now() + Duration::from_millis(1300)));

        assert!(startup_gfx_fallback_notice(RenderMode::Auto, false).is_none());
        assert!(startup_gfx_fallback_notice(RenderMode::Text, false).is_none());
        assert!(startup_gfx_fallback_notice(RenderMode::Graphics, true).is_none());
    }
}
