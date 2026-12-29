use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::annotations::{AnnotationManager, ResolvedHighlight};
use crate::app::{COLUMN_GAP, Geometry};
use crate::doc::{BlockKind, ChapterDoc, ImageRef};
use crate::epub::EpubBook;
use crate::gfx::chrome::{ChromeRenderer, GfxChromeState, GfxUiHitMap};
use crate::gfx::coretext::{
    CoreTextEngine, GfxChapterLayout, GfxHitResult, GfxOverlays, GfxStyleConfig, PxRect,
    ScrollSegment,
};
use crate::gfx::protocol::{
    CropPlacement, LIGHTBOX_Z, PixelFormat, PixelGeometry, PreEncodedPayload, TransferMedium,
    append_delete_image, compress_zlib_fast, encode_direct_payload_from_opaque_rgba,
    encode_place_cropped, encode_transmit_command, rgba_to_rgb, unpremultiply_rgba_in_place,
};
use crate::images::{self, DecodedImage, ImageLoader, ImageStatus};
use crate::selection::Selection;
use crate::settings::Settings;
use crate::term::palette::Palette;
use crate::term::probe::Rgb;
use crate::toc_ui::TocLayoutMode;
use crate::viewport::{ChapterWindow, ReadingAnchor, ReadingMode};

type ImageDimMap = HashMap<String, (u32, u32)>;
type ImagePixelMap = HashMap<String, Arc<DecodedImage>>;
type ChapterLayoutResult = (Arc<ChapterDoc>, ImagePixelMap, u64);

const CHAPTER_LAYOUT_LRU: usize = 5;
const PRERENDER_CACHE_CAP: usize = 6;
const SCROLL_DIVIDER_HEIGHT_MULT: f64 = 3.2;

/// Over the concealed page text, see `paint_page_text`.
const SCROLL_BODY_Z: i32 = 0;
const PAGED_BODY_Z: i32 = 0;
const SEL_BAND_Z: i32 = 1;
const CHROME_BAR_Z: i32 = 2;
const SIDEBAR_Z: i32 = 3;
const OVERLAY_Z: i32 = 5;

const PAGED_SLOT_IDS: [u32; 4] = [1, 2, 3, 4];
const SEL_BAND_ID: u32 = 15;
const HEADER_ID: u32 = 30;
const FOOTER_ID: u32 = 31;
const SIDEBAR_ID: u32 = 32;
const OVERLAY_ID: u32 = 33;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GfxCanvasRect {
    pub full_cols: u16,
    pub full_rows: u16,
    pub full_w_px: u32,
    pub full_h_px: u32,
    pub header_rows: u16,
    pub footer_rows: u16,
    pub header_h_px: u32,
    pub footer_h_px: u32,
    pub origin_col: u16,
    pub origin_row: u16,
    pub place_cols: u16,
    pub place_rows: u16,
    pub body_left_x_px: u32,
    pub body_right_x_px: u32,
    pub col_width_px: u32,
    pub canvas_w_px: u32,
    pub canvas_h_px: u32,
    pub sidebar_cols: u16,
    pub sidebar_w_px: u32,
    pub columns: u8,
}

impl GfxCanvasRect {
    pub fn from_geometry(geom: Geometry, px: PixelGeometry, sidebar_open: bool) -> Self {
        let full_cols = px.cols.max(1);
        let full_rows = px.rows.max(1);
        let full_w_px = full_cols as u32 * px.cell_w;
        let full_h_px = full_rows as u32 * px.cell_h;

        let header_rows = if full_rows >= 10 { 2u16 } else { 1u16 };
        let footer_rows = 1u16;
        let header_h_px = header_rows as u32 * px.cell_h;
        let footer_h_px = footer_rows as u32 * px.cell_h;

        let place_rows = full_rows.saturating_sub(header_rows + footer_rows).max(1);
        let col_cols = geom.content_width.max(12);
        let columns = geom.columns.clamp(1, 2);
        let place_cols = if columns >= 2 {
            col_cols
                .saturating_mul(2)
                .saturating_add(COLUMN_GAP)
                .min(full_cols.saturating_sub(geom.reader_x))
        } else {
            col_cols.min(full_cols.saturating_sub(geom.reader_x))
        }
        .max(1);

        let col_width_px = col_cols as u32 * px.cell_w;
        let canvas_w_px = place_cols as u32 * px.cell_w;
        let canvas_h_px = place_rows as u32 * px.cell_h;
        let body_left_x_px = geom.reader_x as u32 * px.cell_w;
        let body_right_x_px = if columns >= 2 {
            body_left_x_px + (col_cols as u32 + COLUMN_GAP as u32) * px.cell_w
        } else {
            body_left_x_px
        };

        let sidebar_cols = if sidebar_open && geom.toc.mode == TocLayoutMode::Sidebar {
            geom.toc.outer_w
        } else {
            0
        };
        let sidebar_w_px = sidebar_cols as u32 * px.cell_w;

        Self {
            full_cols,
            full_rows,
            full_w_px,
            full_h_px,
            header_rows,
            footer_rows,
            header_h_px,
            footer_h_px,
            origin_col: geom.reader_x,
            origin_row: header_rows,
            place_cols,
            place_rows,
            body_left_x_px,
            body_right_x_px,
            col_width_px,
            canvas_w_px,
            canvas_h_px,
            sidebar_cols,
            sidebar_w_px,
            columns,
        }
    }

    #[inline]
    fn body_place(&self, z_index: i32) -> CropPlacement {
        CropPlacement {
            origin_col: self.origin_col,
            origin_row: self.origin_row,
            place_cols: self.place_cols,
            place_rows: self.place_rows,
            src_x: 0,
            src_y: 0,
            src_w: 0,
            src_h: 0,
            z_index,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PreRenderKey {
    chapter_idx: usize,
    left_page: usize,
    right_page: Option<usize>,
    layout_sig: u64,
    highlights_sig: u64,
    canvas_w: u32,
    canvas_h: u32,
    right_col_rel_x: u32,
}

struct PreRenderedFrame {
    format: PixelFormat,
    pixels: Arc<Vec<u8>>,
    preencoded: Option<Arc<PreEncodedPayload>>,
    note_markers_body: Vec<(f64, f64, f64, f64, String)>,
    used_tick: u64,
}

struct GpuPagedSlot {
    key: PreRenderKey,
    note_markers_body: Vec<(f64, f64, f64, f64, String)>,
    last_used: u64,
}

struct PreRenderedScrollStrip {
    chapter_idx: usize,
    strip_sig: u64,
    strip_top_px: f64,
    strip_h_px: u32,
    canvas_w_px: u32,
    format: PixelFormat,
    pixels: Vec<u8>,
    preencoded: Option<PreEncodedPayload>,
    segments_meta: Vec<(usize, f64, f64)>,
    note_markers_strip_px: Vec<(f64, f64, f64, f64, String)>,
}

enum WorkerJob {
    Paged {
        key: PreRenderKey,
        doc: Arc<ChapterDoc>,
        config: GfxStyleConfig,
        highlights: Vec<ResolvedHighlight>,
        images: ImagePixelMap,
        preencode_direct: bool,
    },
    ScrollStrip {
        chapter_idx: usize,
        strip_sig: u64,
        strip_top_px: f64,
        strip_h_px: u32,
        canvas_w_px: u32,
        cur_doc: Arc<ChapterDoc>,
        next_doc: Option<(Arc<ChapterDoc>, String, f64)>,
        config: GfxStyleConfig,
        cur_hls: Vec<ResolvedHighlight>,
        next_hls: Vec<ResolvedHighlight>,
        images: ImagePixelMap,
        preencode_direct: bool,
    },
}

struct LayoutJob {
    chapter_idx: usize,
    doc: Arc<ChapterDoc>,
    config: GfxStyleConfig,
    img_dims: ImageDimMap,
}

struct CachedLayout {
    layout: GfxChapterLayout,
    last_used: u64,
    had_unknown_image_dims: bool,
}

struct ScrollStripState {
    image_id: u32,
    chapter_idx: usize,
    strip_top_px: f64,
    strip_h_px: u32,
    canvas_w_px: u32,
    strip_sig: u64,
    last_crop_y: u32,
    segments_meta: Vec<(usize, f64, f64)>,
    note_markers_strip_px: Vec<(f64, f64, f64, f64, String)>,
}

#[derive(Debug, Default)]
pub struct GfxFrameResult {
    pub layout_us: u64,
    pub raster_us: u64,
    pub encode_us: u64,
    pub cache_hit: bool,
}

pub struct GfxBackend {
    pub medium: TransferMedium,
    pub pixel_geom: PixelGeometry,
    pub fg: Rgb,
    pub bg: Rgb,
    pub palette: Palette,
    engine: Option<CoreTextEngine>,
    engine_sig: u64,
    chrome_renderer: ChromeRenderer,
    chrome_scale_bits: u64,
    layouts: HashMap<usize, CachedLayout>,
    layout_tick: u64,
    image_loader: Option<ImageLoader>,
    failed_images: HashSet<String>,
    pub cur_chapter: usize,
    pub cur_page: usize,
    pub scroll_y_px: f64,
    last_scroll_dir: f64,
    active_page_id: Option<u32>,
    active_page_sig: Option<(u64, CropPlacement)>,
    active_clean_key: Option<PreRenderKey>,
    gpu_paged_slots: HashMap<u32, GpuPagedSlot>,
    gpu_slot_tick: u64,
    desired_neighbor_keys: Vec<PreRenderKey>,
    sel_band_active: bool,
    sel_band_sig: Option<u64>,
    prev_sel_y_bounds: Option<(f64, f64)>,
    cached_body_note_markers: Vec<(PxRect, String)>,
    cached_sel_anchor_px: Option<PxRect>,
    cached_hl_anchor_px: Option<PxRect>,
    scroll_strip: Option<ScrollStripState>,
    gpu_standby_strip: Option<ScrollStripState>,
    scroll_prefetch_inflight: Option<(usize, u64, i64)>,
    header_sig: Option<u64>,
    footer_sig: Option<u64>,
    sidebar_sig: Option<u64>,
    overlay_sig: Option<u64>,
    cached_sidebar_hits: GfxUiHitMap,
    cached_overlay_hits: GfxUiHitMap,
    pub lightbox_src: Option<ImageRef>,
    lightbox_shown_id: Option<u32>,
    rgba_buf: Vec<u8>,
    rgb_buf: Vec<u8>,
    pub wire_buf: Vec<u8>,
    pub ui_hits: GfxUiHitMap,
    prerender_cache: Arc<Mutex<HashMap<PreRenderKey, Arc<PreRenderedFrame>>>>,
    scroll_prefetch_ready: Arc<Mutex<Option<PreRenderedScrollStrip>>>,
    prerender_tx: Option<Sender<WorkerJob>>,
    _prerender_worker: Option<JoinHandle<()>>,
    layout_tx: Option<Sender<LayoutJob>>,
    layout_rx: Option<Receiver<(usize, u64, bool, GfxChapterLayout)>>,
    layout_inflight: HashSet<(usize, u64)>,
    _layout_worker: Option<JoinHandle<()>>,
    last_canvas: Option<GfxCanvasRect>,
    last_mode: ReadingMode,
}

impl GfxBackend {
    pub fn new(
        medium: TransferMedium,
        pixel_geom: PixelGeometry,
        fg: Rgb,
        bg: Rgb,
        palette: Palette,
        image_loader: Option<ImageLoader>,
    ) -> Self {
        let cache = Arc::new(Mutex::new(
            HashMap::<PreRenderKey, Arc<PreRenderedFrame>>::new(),
        ));
        let cache_bg = Arc::clone(&cache);
        let scroll_ready = Arc::new(Mutex::new(None::<PreRenderedScrollStrip>));
        let scroll_ready_bg = Arc::clone(&scroll_ready);
        let (tx, rx) = mpsc::channel::<WorkerJob>();

        let worker = thread::Builder::new()
            .name("epubview-gfx-prerender".to_string())
            .spawn(move || {
                let mut bg_engine: Option<(u64, CoreTextEngine)> = None;
                let mut bg_layouts: HashMap<usize, (u64, GfxChapterLayout)> = HashMap::new();
                let mut rgba = Vec::new();
                let mut rgb = Vec::new();
                let mut tick = 0u64;

                while let Ok(job) = rx.recv() {
                    let mut pending = vec![job];
                    while let Ok(next) = rx.try_recv() {
                        pending.push(next);
                    }
                    if pending.len() > 3 {
                        let start = pending.len() - 3;
                        pending.drain(0..start);
                    }

                    for job in pending {
                        match job {
                            WorkerJob::Paged {
                                key,
                                doc,
                                config,
                                highlights,
                                images,
                                preencode_direct,
                            } => {
                                if cache_bg.lock().is_ok_and(|c| c.contains_key(&key)) {
                                    continue;
                                }
                                let sig = config.layout_signature();
                                if bg_engine.as_ref().is_none_or(|(s, _)| *s != sig) {
                                    bg_engine = Some((sig, CoreTextEngine::new(config.clone())));
                                    bg_layouts.clear();
                                }
                                let engine = &bg_engine.as_ref().unwrap().1;
                                if bg_layouts
                                    .get(&key.chapter_idx)
                                    .is_none_or(|(s, _)| *s != sig)
                                {
                                    let img_dims: ImageDimMap = images
                                        .iter()
                                        .map(|(k, v)| (k.clone(), (v.width, v.height)))
                                        .collect();
                                    let laid = engine.layout_chapter(&doc, &img_dims);
                                    if bg_layouts.len() >= 3 {
                                        bg_layouts.clear();
                                    }
                                    bg_layouts.insert(key.chapter_idx, (sig, laid));
                                }
                                let laid = &bg_layouts[&key.chapter_idx].1;
                                if key.left_page >= laid.page_count() {
                                    continue;
                                }

                                let overlays = GfxOverlays {
                                    highlights: &highlights,
                                    selection: None,
                                    copy_flash_active: false,
                                    flash_bright_id: None,
                                    active_hl_popover_id: None,
                                };
                                let meta = engine.rasterize_paged_canvas(
                                    &doc,
                                    laid,
                                    key.left_page,
                                    key.right_page,
                                    key.canvas_w,
                                    key.canvas_h,
                                    key.right_col_rel_x as f64,
                                    &overlays,
                                    &images,
                                    &mut rgba,
                                );

                                let (format, pixels, preencoded) = encode_worker_buffer(
                                    &mut rgba,
                                    &mut rgb,
                                    key.canvas_w,
                                    key.canvas_h,
                                    config.transparent_bg,
                                    preencode_direct,
                                );

                                if let Ok(mut map) = cache_bg.lock() {
                                    tick += 1;
                                    map.insert(
                                        key.clone(),
                                        Arc::new(PreRenderedFrame {
                                            format,
                                            pixels: Arc::new(pixels),
                                            preencoded: preencoded.map(Arc::new),
                                            note_markers_body: meta.note_markers_px,
                                            used_tick: tick,
                                        }),
                                    );
                                    while map.len() > PRERENDER_CACHE_CAP {
                                        let victim = map
                                            .iter()
                                            .filter(|(k, _)| **k != key)
                                            .min_by_key(|(_, v)| v.used_tick)
                                            .map(|(k, _)| k.clone());
                                        if let Some(vk) = victim {
                                            map.remove(&vk);
                                        } else {
                                            break;
                                        }
                                    }
                                }
                            }
                            WorkerJob::ScrollStrip {
                                chapter_idx,
                                strip_sig,
                                strip_top_px,
                                strip_h_px,
                                canvas_w_px,
                                cur_doc,
                                next_doc,
                                config,
                                cur_hls,
                                next_hls,
                                images,
                                preencode_direct,
                            } => {
                                let sig = config.layout_signature();
                                if bg_engine.as_ref().is_none_or(|(s, _)| *s != sig) {
                                    bg_engine = Some((sig, CoreTextEngine::new(config.clone())));
                                    bg_layouts.clear();
                                }
                                let engine = &bg_engine.as_ref().unwrap().1;
                                let img_dims: ImageDimMap = images
                                    .iter()
                                    .map(|(k, v)| (k.clone(), (v.width, v.height)))
                                    .collect();
                                if bg_layouts.get(&chapter_idx).is_none_or(|(s, _)| *s != sig) {
                                    let laid = engine.layout_chapter(&cur_doc, &img_dims);
                                    if bg_layouts.len() >= 3 {
                                        bg_layouts.clear();
                                    }
                                    bg_layouts.insert(chapter_idx, (sig, laid));
                                }
                                if let Some((ref nd, _, _)) = next_doc
                                    && bg_layouts
                                        .get(&nd.chapter_idx)
                                        .is_none_or(|(s, _)| *s != sig)
                                {
                                    let laid = engine.layout_chapter(nd, &img_dims);
                                    bg_layouts.insert(nd.chapter_idx, (sig, laid));
                                }

                                let cur_laid = &bg_layouts[&chapter_idx].1;
                                let cur_h = cur_laid.total_scroll_height_px;
                                let mut segments = Vec::with_capacity(2);
                                let mut segments_meta = Vec::with_capacity(2);
                                segments.push(ScrollSegment {
                                    doc: &cur_doc,
                                    layout: cur_laid,
                                    y_offset_px: 0.0,
                                    divider_title: None,
                                    divider_height_px: 0.0,
                                    overlays: GfxOverlays {
                                        highlights: &cur_hls,
                                        selection: None,
                                        copy_flash_active: false,
                                        flash_bright_id: None,
                                        active_hl_popover_id: None,
                                    },
                                });
                                segments_meta.push((chapter_idx, 0.0, cur_h));

                                if let Some((ref nd, ref ntitle, div_h)) = next_doc
                                    && let Some((_, next_laid)) = bg_layouts.get(&nd.chapter_idx)
                                {
                                    let next_off = cur_h + div_h;
                                    segments.push(ScrollSegment {
                                        doc: nd,
                                        layout: next_laid,
                                        y_offset_px: next_off,
                                        divider_title: Some(ntitle.as_str()),
                                        divider_height_px: div_h,
                                        overlays: GfxOverlays {
                                            highlights: &next_hls,
                                            selection: None,
                                            copy_flash_active: false,
                                            flash_bright_id: None,
                                            active_hl_popover_id: None,
                                        },
                                    });
                                    segments_meta.push((
                                        nd.chapter_idx,
                                        next_off,
                                        next_laid.total_scroll_height_px,
                                    ));
                                }

                                let meta = engine.rasterize_scroll_strip(
                                    &segments,
                                    strip_top_px,
                                    canvas_w_px,
                                    strip_h_px,
                                    &images,
                                    &mut rgba,
                                );
                                let (format, pixels, preencoded) = encode_worker_buffer(
                                    &mut rgba,
                                    &mut rgb,
                                    canvas_w_px,
                                    strip_h_px,
                                    config.transparent_bg,
                                    preencode_direct,
                                );

                                if let Ok(mut slot) = scroll_ready_bg.lock() {
                                    *slot = Some(PreRenderedScrollStrip {
                                        chapter_idx,
                                        strip_sig,
                                        strip_top_px,
                                        strip_h_px,
                                        canvas_w_px,
                                        format,
                                        pixels,
                                        preencoded,
                                        segments_meta,
                                        note_markers_strip_px: meta.note_markers_px,
                                    });
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        let (l_tx, l_rx_worker) = mpsc::channel::<LayoutJob>();
        let (l_res_tx, l_res_rx) = mpsc::channel::<(usize, u64, bool, GfxChapterLayout)>();
        let layout_worker = thread::Builder::new()
            .name("epubview-gfx-layout".to_string())
            .spawn(move || {
                let mut l_engine: Option<(u64, CoreTextEngine)> = None;
                while let Ok(job) = l_rx_worker.recv() {
                    let sig = job.config.layout_signature();
                    if l_engine.as_ref().is_none_or(|(s, _)| *s != sig) {
                        l_engine = Some((sig, CoreTextEngine::new(job.config.clone())));
                    }
                    let had_unknown = job.doc.blocks.iter().any(|b| {
                        matches!(&b.kind, BlockKind::Image(img) if img.intrinsic.is_none() && !job.img_dims.contains_key(&img.href))
                    });
                    let laid = l_engine
                        .as_ref()
                        .unwrap()
                        .1
                        .layout_chapter(&job.doc, &job.img_dims);
                    if l_res_tx
                        .send((job.chapter_idx, sig, had_unknown, laid))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();

        let scale = pixel_geom.dpi_scale();
        Self {
            medium,
            pixel_geom,
            fg,
            bg,
            palette,
            engine: None,
            engine_sig: 0,
            chrome_renderer: ChromeRenderer::new(scale, fg, bg, palette),
            chrome_scale_bits: scale.to_bits(),
            layouts: HashMap::with_capacity(CHAPTER_LAYOUT_LRU + 2),
            layout_tick: 0,
            image_loader,
            failed_images: HashSet::new(),
            cur_chapter: 0,
            cur_page: 0,
            scroll_y_px: 0.0,
            last_scroll_dir: 1.0,
            active_page_id: None,
            active_page_sig: None,
            active_clean_key: None,
            gpu_paged_slots: HashMap::with_capacity(4),
            gpu_slot_tick: 0,
            desired_neighbor_keys: Vec::with_capacity(2),
            sel_band_active: false,
            sel_band_sig: None,
            prev_sel_y_bounds: None,
            cached_body_note_markers: Vec::new(),
            cached_sel_anchor_px: None,
            cached_hl_anchor_px: None,
            scroll_strip: None,
            gpu_standby_strip: None,
            scroll_prefetch_inflight: None,
            header_sig: None,
            footer_sig: None,
            sidebar_sig: None,
            overlay_sig: None,
            cached_sidebar_hits: GfxUiHitMap::default(),
            cached_overlay_hits: GfxUiHitMap::default(),
            lightbox_src: None,
            lightbox_shown_id: None,
            rgba_buf: Vec::new(),
            rgb_buf: Vec::new(),
            wire_buf: Vec::with_capacity(128 * 1024),
            ui_hits: GfxUiHitMap::default(),
            prerender_cache: cache,
            scroll_prefetch_ready: scroll_ready,
            prerender_tx: Some(tx),
            _prerender_worker: worker,
            layout_tx: Some(l_tx),
            layout_rx: Some(l_res_rx),
            layout_inflight: HashSet::new(),
            _layout_worker: layout_worker,
            last_canvas: None,
            last_mode: ReadingMode::Paged,
        }
    }

    pub fn update_pixel_geometry(&mut self, new_geom: PixelGeometry) {
        if self.pixel_geom != new_geom {
            self.pixel_geom = new_geom;
            let scale = new_geom.dpi_scale();
            if scale.to_bits() != self.chrome_scale_bits {
                self.chrome_renderer = ChromeRenderer::new(scale, self.fg, self.bg, self.palette);
                self.chrome_scale_bits = scale.to_bits();
            }
            self.invalidate_all_visuals();
        }
    }

    pub fn invalidate_all_visuals(&mut self) {
        self.active_page_sig = None;
        self.active_clean_key = None;
        self.gpu_paged_slots.clear();
        self.desired_neighbor_keys.clear();
        self.sel_band_sig = None;
        self.prev_sel_y_bounds = None;
        self.scroll_strip = None;
        self.gpu_standby_strip = None;
        self.scroll_prefetch_inflight = None;
        self.header_sig = None;
        self.footer_sig = None;
        self.sidebar_sig = None;
        self.overlay_sig = None;
        if let Ok(mut c) = self.prerender_cache.lock() {
            c.clear();
        }
        if let Ok(mut s) = self.scroll_prefetch_ready.lock() {
            *s = None;
        }
    }

    pub fn force_retransmit(&mut self) {
        self.active_page_sig = None;
        self.active_clean_key = None;
        self.gpu_paged_slots.clear();
        self.sel_band_sig = None;
        if let Some(strip) = &mut self.scroll_strip {
            strip.last_crop_y = u32::MAX;
        }
        self.gpu_standby_strip = None;
        self.header_sig = None;
        self.footer_sig = None;
        self.sidebar_sig = None;
        self.overlay_sig = None;
    }

    pub fn clear_displayed_images(&mut self, out_buf: &mut Vec<u8>) {
        let mut deleted = HashSet::new();
        if let Some(id) = self.active_page_id.take()
            && deleted.insert(id)
        {
            append_delete_image(out_buf, id);
        }
        for id in self.gpu_paged_slots.keys().copied() {
            if deleted.insert(id) {
                append_delete_image(out_buf, id);
            }
        }
        self.gpu_paged_slots.clear();
        if self.sel_band_active {
            self.sel_band_active = false;
            self.sel_band_sig = None;
            append_delete_image(out_buf, SEL_BAND_ID);
        }
        if let Some(strip) = self.scroll_strip.take() {
            append_delete_image(out_buf, strip.image_id);
        }
        if let Some(strip) = self.gpu_standby_strip.take() {
            append_delete_image(out_buf, strip.image_id);
        }
        if self.header_sig.take().is_some() {
            append_delete_image(out_buf, HEADER_ID);
        }
        if self.footer_sig.take().is_some() {
            append_delete_image(out_buf, FOOTER_ID);
        }
        if self.sidebar_sig.take().is_some() {
            append_delete_image(out_buf, SIDEBAR_ID);
        }
        if self.overlay_sig.take().is_some() {
            append_delete_image(out_buf, OVERLAY_ID);
        }
        if let Some(id) = self.lightbox_shown_id.take() {
            append_delete_image(out_buf, id);
        }
        self.active_page_sig = None;
        self.active_clean_key = None;
    }

    fn clear_scroll_body_into_wire(&mut self) {
        if let Some(strip) = self.scroll_strip.take() {
            append_delete_image(&mut self.wire_buf, strip.image_id);
        }
        if let Some(strip) = self.gpu_standby_strip.take() {
            append_delete_image(&mut self.wire_buf, strip.image_id);
        }
        self.scroll_prefetch_inflight = None;
    }

    fn clear_paged_body_into_wire(&mut self) {
        let mut deleted = HashSet::new();
        if let Some(id) = self.active_page_id.take()
            && deleted.insert(id)
        {
            append_delete_image(&mut self.wire_buf, id);
        }
        for id in self.gpu_paged_slots.keys().copied() {
            if deleted.insert(id) {
                append_delete_image(&mut self.wire_buf, id);
            }
        }
        self.gpu_paged_slots.clear();
        self.active_page_sig = None;
        self.active_clean_key = None;
        self.desired_neighbor_keys.clear();
        if self.sel_band_active {
            self.sel_band_active = false;
            self.sel_band_sig = None;
            self.prev_sel_y_bounds = None;
            append_delete_image(&mut self.wire_buf, SEL_BAND_ID);
        }
    }

    pub fn build_style_config(&self, settings: &Settings, canvas: GfxCanvasRect) -> GfxStyleConfig {
        let scale = self.pixel_geom.dpi_scale();
        let font_size_px = (settings.gfx_font_size as f64 * scale).clamp(12.0, 126.0);
        // A measure that is a whole number of characters keeps justified CJK lines evenly set.
        let col_w = canvas.col_width_px as f64;
        let min_margin = 24.0 * scale;
        let chars = ((col_w - min_margin * 2.0) / font_size_px).floor().max(4.0);
        let margin_x_px = ((col_w - chars * font_size_px) * 0.5).max(0.0);
        let margin_top_px = (canvas.canvas_h_px as f64 * 0.025).clamp(8.0 * scale, 28.0 * scale);
        let margin_bottom_px = (canvas.canvas_h_px as f64 * 0.025).clamp(8.0 * scale, 28.0 * scale);

        GfxStyleConfig {
            font_family: settings.gfx_font.clone(),
            font_size_px,
            line_height: settings.gfx_line_height(),
            paragraph_spacing: settings.paragraph_spacing,
            justify: settings.justify,
            first_line_indent: settings.first_line_indent,
            transparent_bg: settings.gfx_transparent,
            fg: self.fg,
            bg: self.bg,
            palette: self.palette,
            col_width_px: canvas.col_width_px,
            col_height_px: canvas.canvas_h_px,
            margin_x_px,
            margin_top_px,
            margin_bottom_px,
            dpi_scale: scale,
        }
    }

    fn ensure_engine(&mut self, cfg: &GfxStyleConfig) {
        let sig = cfg.layout_signature();
        if self.engine.is_none() || self.engine_sig != sig {
            self.engine = Some(CoreTextEngine::new(cfg.clone()));
            self.engine_sig = sig;
            self.layouts.clear();
            self.layout_inflight.clear();
            self.invalidate_all_visuals();
        }
    }

    pub fn has_pending_background_work(&self) -> bool {
        let pending_img = self
            .image_loader
            .as_ref()
            .is_some_and(ImageLoader::has_pending);
        let pending_paged_gpu = self.last_mode == ReadingMode::Paged
            && self
                .desired_neighbor_keys
                .iter()
                .any(|k| !self.gpu_paged_slots.values().any(|s| s.key == *k));
        let pending_scroll = self.scroll_prefetch_inflight.is_some();
        pending_img || pending_paged_gpu || pending_scroll || !self.layout_inflight.is_empty()
    }

    pub fn poll_images(&mut self) -> bool {
        let Some(loader) = &mut self.image_loader else {
            return false;
        };
        if loader.poll_ready() > 0 {
            self.invalidate_all_visuals();
            self.layouts.retain(|_, c| !c.had_unknown_image_dims);
            return true;
        }
        false
    }

    pub fn poll_background(&mut self) -> (bool, bool) {
        self.drain_bg_layouts();
        let img_ready = self.poll_images();
        if img_ready {
            return (true, false);
        }

        self.wire_buf.clear();

        if self.last_mode == ReadingMode::Paged
            && self.lightbox_src.is_none()
            && !self.desired_neighbor_keys.is_empty()
        {
            let keys_to_check = self.desired_neighbor_keys.clone();
            for key in keys_to_check {
                if self.active_clean_key.as_ref() == Some(&key)
                    || self.gpu_paged_slots.values().any(|s| s.key == key)
                {
                    continue;
                }
                let frame_opt = self
                    .prerender_cache
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&key).cloned());
                if let Some(frame) = frame_opt {
                    let slot_id = self.alloc_paged_slot(&key);
                    if encode_transmit_command(
                        &mut self.wire_buf,
                        self.medium,
                        frame.format,
                        &frame.pixels,
                        frame.preencoded.as_deref(),
                        slot_id,
                        key.canvas_w,
                        key.canvas_h,
                        None,
                    )
                    .is_ok()
                    {
                        self.gpu_slot_tick += 1;
                        self.gpu_paged_slots.insert(
                            slot_id,
                            GpuPagedSlot {
                                key,
                                note_markers_body: frame.note_markers_body.clone(),
                                last_used: self.gpu_slot_tick,
                            },
                        );
                    }
                }
            }
        }

        if self.last_mode == ReadingMode::Scroll
            && self.lightbox_src.is_none()
            && let Some(active) = &self.scroll_strip
        {
            let standby_id = if active.image_id == 10 { 11 } else { 10 };
            let ready_opt = self
                .scroll_prefetch_ready
                .lock()
                .ok()
                .and_then(|mut s| s.take());
            if let Some(ready) = ready_opt {
                self.scroll_prefetch_inflight = None;
                if ready.chapter_idx == active.chapter_idx
                    && ready.strip_sig == active.strip_sig
                    && ready.canvas_w_px == active.canvas_w_px
                    && encode_transmit_command(
                        &mut self.wire_buf,
                        self.medium,
                        ready.format,
                        &ready.pixels,
                        ready.preencoded.as_ref(),
                        standby_id,
                        ready.canvas_w_px,
                        ready.strip_h_px,
                        None,
                    )
                    .is_ok()
                {
                    self.gpu_standby_strip = Some(ScrollStripState {
                        image_id: standby_id,
                        chapter_idx: ready.chapter_idx,
                        strip_top_px: ready.strip_top_px,
                        strip_h_px: ready.strip_h_px,
                        canvas_w_px: ready.canvas_w_px,
                        strip_sig: ready.strip_sig,
                        last_crop_y: u32::MAX,
                        segments_meta: ready.segments_meta,
                        note_markers_strip_px: ready.note_markers_strip_px,
                    });
                }
            }
        }

        (false, !self.wire_buf.is_empty())
    }

    fn drain_bg_layouts(&mut self) {
        let mut completed = Vec::new();
        if let Some(rx) = &self.layout_rx {
            while let Ok(item) = rx.try_recv() {
                completed.push(item);
            }
        }
        for (ch_idx, sig, had_unknown, laid) in completed {
            self.layout_inflight.remove(&(ch_idx, sig));
            if sig == self.engine_sig && !self.layouts.contains_key(&ch_idx) {
                self.layout_tick += 1;
                self.layouts.insert(
                    ch_idx,
                    CachedLayout {
                        layout: laid,
                        last_used: self.layout_tick,
                        had_unknown_image_dims: had_unknown,
                    },
                );
                self.evict_layouts_if_needed(self.cur_chapter);
            }
        }
    }

    fn schedule_bg_chapter_layout(
        &mut self,
        window: &ChapterWindow,
        chapter_idx: usize,
        cfg: &GfxStyleConfig,
    ) {
        if chapter_idx >= window.chapter_count() {
            return;
        }
        let sig = self.engine_sig;
        if self
            .layouts
            .get(&chapter_idx)
            .is_some_and(|c| c.layout.layout_sig == sig)
            || self.layout_inflight.contains(&(chapter_idx, sig))
        {
            return;
        }
        let Some(doc) = window.doc_arc(chapter_idx) else {
            return;
        };
        let Some(tx) = &self.layout_tx else {
            return;
        };
        let mut img_dims = HashMap::new();
        for blk in &doc.blocks {
            if let BlockKind::Image(ref img_ref) = blk.kind
                && let Some(d) = img_ref.intrinsic
            {
                img_dims.insert(img_ref.href.clone(), d);
            }
        }
        if tx
            .send(LayoutJob {
                chapter_idx,
                doc,
                config: cfg.clone(),
                img_dims,
            })
            .is_ok()
        {
            self.layout_inflight.insert((chapter_idx, sig));
        }
    }

    fn alloc_paged_slot(&self, _target_key: &PreRenderKey) -> u32 {
        for id in PAGED_SLOT_IDS {
            if self.active_page_id != Some(id) && !self.gpu_paged_slots.contains_key(&id) {
                return id;
            }
        }
        for id in PAGED_SLOT_IDS {
            if self.active_page_id == Some(id) {
                continue;
            }
            if let Some(slot) = self.gpu_paged_slots.get(&id)
                && !self.desired_neighbor_keys.contains(&slot.key)
            {
                return id;
            }
        }
        PAGED_SLOT_IDS
            .iter()
            .copied()
            .filter(|&id| self.active_page_id != Some(id))
            .min_by_key(|id| {
                self.gpu_paged_slots
                    .get(id)
                    .map(|s| s.last_used)
                    .unwrap_or(0)
            })
            .unwrap_or(1)
    }

    fn collect_chapter_images(
        &mut self,
        book: &mut EpubBook,
        doc: &ChapterDoc,
    ) -> (ImageDimMap, ImagePixelMap, bool) {
        let mut dims = HashMap::new();
        let mut decoded = HashMap::new();
        let mut to_prefetch = Vec::new();
        let mut had_unknown = false;
        for blk in &doc.blocks {
            if let BlockKind::Image(ref img_ref) = blk.kind {
                if let Some(d) = img_ref.intrinsic {
                    dims.insert(img_ref.href.clone(), d);
                }
                if decoded.contains_key(&img_ref.href) || self.failed_images.contains(&img_ref.href)
                {
                    continue;
                }
                if let Some(loader) = &mut self.image_loader {
                    match loader.get_or_request(img_ref) {
                        ImageStatus::Ready(img) => {
                            dims.insert(img_ref.href.clone(), (img.width, img.height));
                            decoded.insert(img_ref.href.clone(), img);
                        }
                        ImageStatus::Pending | ImageStatus::NotLoaded => {
                            if img_ref.intrinsic.is_none() {
                                had_unknown = true;
                            }
                            to_prefetch.push(img_ref.clone());
                        }
                        ImageStatus::Failed(_) => {
                            self.failed_images.insert(img_ref.href.clone());
                        }
                    }
                } else if let Ok(img) = images::load(book, img_ref) {
                    dims.insert(img_ref.href.clone(), (img.width, img.height));
                    decoded.insert(img_ref.href.clone(), img);
                } else {
                    self.failed_images.insert(img_ref.href.clone());
                }
            }
        }
        if !to_prefetch.is_empty()
            && let Some(loader) = &mut self.image_loader
        {
            loader.prefetch(&to_prefetch);
        }
        (dims, decoded, had_unknown)
    }

    fn evict_layouts_if_needed(&mut self, protect: usize) {
        while self.layouts.len() > CHAPTER_LAYOUT_LRU {
            let victim = self
                .layouts
                .iter()
                .filter(|&(&k, _)| k != protect)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(&k, _)| k);
            if let Some(vk) = victim {
                self.layouts.remove(&vk);
            } else {
                break;
            }
        }
    }

    fn ensure_chapter_layout(
        &mut self,
        window: &mut ChapterWindow,
        chapter_idx: usize,
        cfg: &GfxStyleConfig,
    ) -> io::Result<ChapterLayoutResult> {
        self.ensure_engine(cfg);
        self.drain_bg_layouts();
        let (doc, _) = window.get_doc(chapter_idx)?;
        let (img_dims, img_map, had_unknown) = self.collect_chapter_images(&mut window.book, &doc);

        let sig = self.engine_sig;
        let needs = self
            .layouts
            .get(&chapter_idx)
            .is_none_or(|c| c.layout.layout_sig != sig);
        let mut layout_us = 0u64;
        if needs {
            let laid = self
                .engine
                .as_ref()
                .unwrap()
                .layout_chapter(&doc, &img_dims);
            layout_us = laid.layout_us;
            self.layout_tick += 1;
            let t = self.layout_tick;
            self.layouts.insert(
                chapter_idx,
                CachedLayout {
                    layout: laid,
                    last_used: t,
                    had_unknown_image_dims: had_unknown,
                },
            );
            self.evict_layouts_if_needed(chapter_idx);
        } else if let Some(entry) = self.layouts.get_mut(&chapter_idx) {
            self.layout_tick += 1;
            entry.last_used = self.layout_tick;
        }
        Ok((doc, img_map, layout_us))
    }

    pub fn sync_from_anchor(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        anchor: ReadingAnchor,
    ) -> io::Result<()> {
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        let ch = anchor.chapter.min(window.chapter_count().saturating_sub(1));
        self.ensure_chapter_layout(window, ch, &cfg)?;
        let laid = &mut self.layouts.get_mut(&ch).unwrap().layout;
        self.cur_chapter = ch;
        let anchored_page = laid.repaginate_anchored(
            anchor.block,
            anchor.byte_offset,
            cfg.margin_top_px,
            cfg.margin_bottom_px,
        );
        self.cur_page = anchored_page;
        self.scroll_y_px = laid.scroll_y_for_anchor(anchor.block, anchor.byte_offset);
        self.active_page_sig = None;
        self.active_clean_key = None;
        self.last_canvas = Some(canvas);
        Ok(())
    }

    pub fn line_step_px(&self, settings: &Settings) -> f64 {
        let scale = self.pixel_geom.dpi_scale();
        (settings.gfx_font_size as f64 * scale).clamp(12.0, 126.0) * settings.gfx_line_height()
    }

    fn full_size_px(&self) -> (f64, f64) {
        let g = self.pixel_geom;
        (
            g.cols as f64 * g.cell_w as f64,
            g.rows as f64 * g.cell_h as f64,
        )
    }

    pub fn help_max_scroll(&self) -> usize {
        let (w, h) = self.full_size_px();
        self.chrome_renderer.help_max_scroll(w, h)
    }

    pub fn picker_max_rows(&self) -> usize {
        self.chrome_renderer.picker_max_rows(self.full_size_px().1)
    }

    pub fn canvas_height_px(&self, geom: Geometry) -> f64 {
        GfxCanvasRect::from_geometry(geom, self.pixel_geom, false).canvas_h_px as f64
    }

    pub fn set_colors(&mut self, fg: Rgb, bg: Rgb, palette: Palette) {
        self.fg = fg;
        self.bg = bg;
        self.palette = palette;
        self.chrome_renderer = ChromeRenderer::new(self.pixel_geom.dpi_scale(), fg, bg, palette);
        self.engine = None;
        self.layouts.clear();
        self.layout_inflight.clear();
        self.invalidate_all_visuals();
    }

    /// Text currently on screen, as `(chapter, byte range)` in reading order.
    pub fn visible_text(&self, mode: ReadingMode) -> Vec<(usize, std::ops::Range<u32>)> {
        let (Some(canvas), Some(entry)) = (self.last_canvas, self.layouts.get(&self.cur_chapter))
        else {
            return Vec::new();
        };
        match mode {
            ReadingMode::Paged => (self.cur_page..self.cur_page + canvas.columns as usize)
                .filter_map(|p| entry.layout.page_byte_range(p))
                .map(|r| (self.cur_chapter, r))
                .collect(),
            ReadingMode::Scroll => {
                let view_h = canvas.canvas_h_px as f64;
                let single = [(self.cur_chapter, 0.0, 0.0)];
                let segments = self
                    .scroll_strip
                    .as_ref()
                    .filter(|s| s.chapter_idx == self.cur_chapter)
                    .map_or(&single[..], |s| s.segments_meta.as_slice());
                segments
                    .iter()
                    .filter_map(|&(ch, y_off, _)| {
                        let laid = &self.layouts.get(&ch)?.layout;
                        laid.scroll_byte_range(self.scroll_y_px - y_off, view_h)
                            .map(|r| (ch, r))
                    })
                    .collect()
            }
        }
    }

    /// Brings a position on screen, moving only when it is not already visible.
    pub fn reveal(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        mode: ReadingMode,
        target: ReadingAnchor,
    ) -> io::Result<()> {
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        let ch = target.chapter.min(window.chapter_count().saturating_sub(1));
        let same_chapter = ch == self.cur_chapter;
        self.ensure_chapter_layout(window, ch, &cfg)?;
        let laid = &self.layouts[&ch].layout;
        let view_h = canvas.canvas_h_px as f64;

        let cols = canvas.columns as usize;
        let page = laid.page_for_anchor(target.block, target.byte_offset);
        if !same_chapter || page < self.cur_page || page >= self.cur_page + cols {
            let base = if same_chapter {
                self.cur_page % cols
            } else {
                0
            };
            // Keep spreads aligned: pages of a chapter pair up from `base`.
            self.cur_page = page.saturating_sub((page + cols - base) % cols);
        }

        let mut scroll_y = if same_chapter { self.scroll_y_px } else { 0.0 };
        if laid.line_count() > 0 {
            let (y, step) = laid.anchor_line_y(target.block, target.byte_offset);
            let on_screen = y >= scroll_y && y + step <= scroll_y + view_h;
            if !on_screen {
                scroll_y = laid.snap_to_line(y - view_h * 0.3).min(y);
            }
        }
        self.cur_chapter = ch;
        self.scroll_y_px = scroll_y;
        if mode == ReadingMode::Scroll {
            let laid = &self.layouts[&ch].layout;
            let (b, o) = laid.anchor_for_scroll_y(scroll_y);
            self.cur_page = laid.page_for_anchor(b, o);
        } else {
            let laid = &self.layouts[&ch].layout;
            let (b, o) = laid.anchor_for_page(self.cur_page);
            self.scroll_y_px = laid.scroll_y_for_anchor(b, o);
        }
        self.last_canvas = Some(canvas);
        window.request_prefetch_neighbors(ch);
        Ok(())
    }

    /// Scrolls by a screenful without cutting through lines.
    pub fn scroll_page(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        forward: bool,
    ) -> io::Result<bool> {
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let view_h = canvas.canvas_h_px as f64;
        let y = self.scroll_y_px;
        let laid = &self.layouts[&self.cur_chapter].layout;
        self.last_scroll_dir = if forward { 1.0 } else { -1.0 };

        let next_y = if forward {
            laid.scroll_page_down(y, view_h)
        } else {
            (y > 1.0).then(|| laid.scroll_page_up(y, view_h))
        };
        match next_y {
            Some(ny) => self.scroll_y_px = ny,
            None if forward && self.cur_chapter + 1 < window.chapter_count() => {
                self.cur_chapter += 1;
                self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
                self.scroll_y_px = 0.0;
                window.request_prefetch_neighbors(self.cur_chapter);
            }
            None if !forward && self.cur_chapter > 0 => {
                self.cur_chapter -= 1;
                self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
                let laid = &self.layouts[&self.cur_chapter].layout;
                self.scroll_y_px = laid.snap_to_line(laid.total_scroll_height_px - view_h);
                window.request_prefetch_neighbors(self.cur_chapter);
            }
            None => return Ok(false),
        }
        let laid = &self.layouts[&self.cur_chapter].layout;
        let (b, o) = laid.anchor_for_scroll_y(self.scroll_y_px);
        self.cur_page = laid.page_for_anchor(b, o);
        Ok(true)
    }

    /// Screenful position inside the chapter, `(current, total)`, both 1-based.
    pub fn chapter_page(&self, mode: ReadingMode) -> (usize, usize) {
        let Some(entry) = self.layouts.get(&self.cur_chapter) else {
            return (1, 1);
        };
        match mode {
            ReadingMode::Paged => (self.cur_page + 1, entry.layout.page_count()),
            ReadingMode::Scroll => {
                let view_h = self.last_canvas.map_or(600.0, |c| c.canvas_h_px as f64);
                let total = (entry.layout.total_scroll_height_px / view_h)
                    .ceil()
                    .max(1.0);
                let cur = ((self.scroll_y_px + view_h * 0.5) / view_h).floor() + 1.0;
                (cur.min(total) as usize, total as usize)
            }
        }
    }

    pub fn jump_to_chapter_end(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
    ) -> io::Result<()> {
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let laid = &self.layouts[&self.cur_chapter].layout;
        let total = laid.page_count();
        self.cur_page = if canvas.columns >= 2 && total >= 2 {
            (total - 1) & !1
        } else {
            total.saturating_sub(1)
        };
        self.scroll_y_px = (laid.total_scroll_height_px - canvas.canvas_h_px as f64).max(0.0);
        self.last_canvas = Some(canvas);
        Ok(())
    }

    pub fn current_anchor(&self, mode: ReadingMode) -> ReadingAnchor {
        let Some(entry) = self.layouts.get(&self.cur_chapter) else {
            return ReadingAnchor {
                chapter: self.cur_chapter,
                block: 0,
                byte_offset: 0,
            };
        };
        let (block, byte_offset) = match mode {
            ReadingMode::Paged => entry.layout.anchor_for_page(self.cur_page),
            ReadingMode::Scroll => entry.layout.anchor_for_scroll_y(self.scroll_y_px),
        };
        ReadingAnchor {
            chapter: self.cur_chapter,
            block,
            byte_offset,
        }
    }

    pub fn progress_percent(&self, book: &EpubBook, mode: ReadingMode, columns: u8) -> u8 {
        let ch_frac = if let Some(entry) = self.layouts.get(&self.cur_chapter) {
            match mode {
                ReadingMode::Paged => {
                    let right_p = if columns >= 2 && self.cur_page + 1 < entry.layout.page_count() {
                        self.cur_page + 1
                    } else {
                        self.cur_page
                    };
                    entry.layout.page_progress_fraction(right_p)
                }
                ReadingMode::Scroll => {
                    let vh = self
                        .last_canvas
                        .map(|c| c.canvas_h_px as f64)
                        .unwrap_or(600.0);
                    entry.layout.scroll_progress_fraction(self.scroll_y_px, vh)
                }
            }
        } else {
            0.0
        };
        (book.book_progress(self.cur_chapter, ch_frac) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    }

    pub fn toc_visible_capacity(&self, is_overlay: bool) -> usize {
        let s = self.pixel_geom.dpi_scale();
        let full_h = self.pixel_geom.rows as f64 * self.pixel_geom.cell_h as f64;
        let panel_h = if is_overlay {
            (full_h - 48.0 * s).max(160.0 * s)
        } else {
            full_h
        };
        let list_h = (panel_h - 66.0 * s).max(28.0 * s);
        (list_h / (28.0 * s)).floor().max(1.0) as usize
    }

    pub fn next_page_step(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        step: usize,
    ) -> io::Result<bool> {
        let step = step.max(1);
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let total = self.layouts[&self.cur_chapter].layout.page_count();
        if self.cur_page + step < total {
            self.cur_page += step;
            let (b, o) = self.layouts[&self.cur_chapter]
                .layout
                .anchor_for_page(self.cur_page);
            self.scroll_y_px = self.layouts[&self.cur_chapter]
                .layout
                .scroll_y_for_anchor(b, o);
            return Ok(true);
        }
        if self.cur_chapter + 1 < window.chapter_count() {
            self.cur_chapter += 1;
            self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
            self.cur_page = 0;
            self.scroll_y_px = 0.0;
            window.request_prefetch_neighbors(self.cur_chapter);
            return Ok(true);
        }
        Ok(false)
    }

    pub fn prev_page_step(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        step: usize,
    ) -> io::Result<bool> {
        let step = step.max(1);
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        if self.cur_page > 0 {
            self.cur_page = self.cur_page.saturating_sub(step);
            let (b, o) = self.layouts[&self.cur_chapter]
                .layout
                .anchor_for_page(self.cur_page);
            self.scroll_y_px = self.layouts[&self.cur_chapter]
                .layout
                .scroll_y_for_anchor(b, o);
            return Ok(true);
        }
        if self.cur_chapter > 0 {
            self.cur_chapter -= 1;
            self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
            let total = self.layouts[&self.cur_chapter].layout.page_count();
            self.cur_page = if step >= 2 && total >= 2 {
                (total - 1) & !1
            } else {
                total.saturating_sub(1)
            };
            let (b, o) = self.layouts[&self.cur_chapter]
                .layout
                .anchor_for_page(self.cur_page);
            self.scroll_y_px = self.layouts[&self.cur_chapter]
                .layout
                .scroll_y_for_anchor(b, o);
            window.request_prefetch_neighbors(self.cur_chapter);
            return Ok(true);
        }
        Ok(false)
    }

    pub fn scroll_pixels(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        geom: Geometry,
        delta_px: f64,
    ) -> io::Result<bool> {
        if delta_px.abs() < 0.5 {
            return Ok(false);
        }
        self.last_scroll_dir = delta_px.signum();
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, false);
        let cfg = self.build_style_config(settings, canvas);
        self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let divider_h = cfg.font_size_px * SCROLL_DIVIDER_HEIGHT_MULT;
        let view_h = canvas.canvas_h_px as f64;
        let prev_ch = self.cur_chapter;
        let prev_y = self.scroll_y_px;

        let mut next_y = self.scroll_y_px + delta_px;
        let ch_count = window.chapter_count();

        if delta_px > 0.0 {
            let cur_h = self.layouts[&self.cur_chapter]
                .layout
                .total_scroll_height_px;
            if self.cur_chapter + 1 < ch_count {
                if next_y >= cur_h + divider_h {
                    let overflow = next_y - (cur_h + divider_h);
                    self.cur_chapter += 1;
                    self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
                    let new_h = self.layouts[&self.cur_chapter]
                        .layout
                        .total_scroll_height_px;
                    self.scroll_y_px = overflow.clamp(0.0, (new_h - view_h).max(0.0));
                    window.request_prefetch_neighbors(self.cur_chapter);
                } else {
                    self.scroll_y_px = next_y;
                }
            } else {
                let max_y = (cur_h - view_h).max(0.0);
                self.scroll_y_px = next_y.clamp(0.0, max_y);
            }
        } else if next_y < 0.0 {
            if self.cur_chapter > 0 {
                self.cur_chapter -= 1;
                self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
                let prev_h = self.layouts[&self.cur_chapter]
                    .layout
                    .total_scroll_height_px;
                next_y = (prev_h + divider_h + next_y).max(0.0);
                self.scroll_y_px = next_y;
                window.request_prefetch_neighbors(self.cur_chapter);
            } else {
                self.scroll_y_px = 0.0;
            }
        } else {
            self.scroll_y_px = next_y;
        }

        let (b, o) = self.layouts[&self.cur_chapter]
            .layout
            .anchor_for_scroll_y(self.scroll_y_px);
        self.cur_page = self.layouts[&self.cur_chapter].layout.page_for_anchor(b, o);

        Ok(self.cur_chapter != prev_ch || (self.scroll_y_px - prev_y).abs() >= 0.5)
    }

    pub fn hit_test_pixel(
        &self,
        window: &ChapterWindow,
        mode: ReadingMode,
        screen_x_px: f64,
        screen_y_px: f64,
        clamped: bool,
    ) -> Option<GfxHitResult> {
        let canvas = self.last_canvas?;
        let local_x = screen_x_px - canvas.body_left_x_px as f64;
        let local_y = screen_y_px - canvas.header_h_px as f64;

        if !clamped
            && (local_x < 0.0
                || local_y < 0.0
                || local_x > canvas.canvas_w_px as f64
                || local_y > canvas.canvas_h_px as f64)
        {
            return None;
        }

        match mode {
            ReadingMode::Paged => {
                let laid = &self.layouts.get(&self.cur_chapter)?.layout;
                let doc = window.doc_ref(self.cur_chapter)?;
                if canvas.columns >= 2 {
                    let right_rel = (canvas.body_right_x_px - canvas.body_left_x_px) as f64;
                    let mid = (canvas.col_width_px as f64 + right_rel) * 0.5;
                    if local_x >= mid && self.cur_page + 1 < laid.page_count() {
                        laid.hit_test_page_pixel(
                            doc,
                            self.cur_page + 1,
                            local_x - right_rel,
                            local_y,
                            clamped,
                        )
                    } else {
                        laid.hit_test_page_pixel(doc, self.cur_page, local_x, local_y, clamped)
                    }
                } else {
                    laid.hit_test_page_pixel(doc, self.cur_page, local_x, local_y, clamped)
                }
            }
            ReadingMode::Scroll => {
                if let Some(strip) = &self.scroll_strip {
                    let doc_y = self.scroll_y_px + local_y;
                    for &(ch, y_off, ch_h) in &strip.segments_meta {
                        if doc_y >= y_off
                            && doc_y <= y_off + ch_h
                            && let (Some(entry), Some(doc)) =
                                (self.layouts.get(&ch), window.doc_ref(ch))
                        {
                            return entry.layout.hit_test_scroll_pixel(
                                doc,
                                self.scroll_y_px - y_off,
                                local_x,
                                local_y,
                                clamped,
                            );
                        }
                    }
                }
                let laid = &self.layouts.get(&self.cur_chapter)?.layout;
                let doc = window.doc_ref(self.cur_chapter)?;
                laid.hit_test_scroll_pixel(doc, self.scroll_y_px, local_x, local_y, clamped)
            }
        }
    }

    pub fn hit_test_image(
        &self,
        mode: ReadingMode,
        screen_x_px: f64,
        screen_y_px: f64,
    ) -> Option<ImageRef> {
        let canvas = self.last_canvas?;
        let local_x = screen_x_px - canvas.body_left_x_px as f64;
        let local_y = screen_y_px - canvas.header_h_px as f64;
        if local_x < 0.0
            || local_y < 0.0
            || local_x > canvas.canvas_w_px as f64
            || local_y > canvas.canvas_h_px as f64
        {
            return None;
        }
        let laid = &self.layouts.get(&self.cur_chapter)?.layout;
        match mode {
            ReadingMode::Paged => {
                let right_rel = (canvas.body_right_x_px - canvas.body_left_x_px) as f64;
                if canvas.columns >= 2 && local_x >= right_rel {
                    if self.cur_page + 1 < laid.page_count() {
                        laid.hit_test_page_image(self.cur_page + 1, local_x - right_rel, local_y)
                            .cloned()
                    } else {
                        None
                    }
                } else {
                    laid.hit_test_page_image(self.cur_page, local_x, local_y)
                        .cloned()
                }
            }
            ReadingMode::Scroll => laid
                .hit_test_scroll_image(self.scroll_y_px, local_x, local_y)
                .cloned(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        window: &mut ChapterWindow,
        annotations: &mut AnnotationManager,
        settings: &Settings,
        geom: Geometry,
        mode: ReadingMode,
        selection: Option<Selection>,
        copy_flash_active: bool,
        flash_bright_id: Option<&str>,
        active_hl_popover_id: Option<&str>,
        chrome: &GfxChromeState,
    ) -> io::Result<GfxFrameResult> {
        self.wire_buf.clear();
        self.last_mode = mode;

        if let Some(src) = self.lightbox_src.clone() {
            self.ui_hits.clear();
            return self.render_lightbox_frame(window, settings, &src);
        }
        if let Some(lb_id) = self.lightbox_shown_id.take() {
            append_delete_image(&mut self.wire_buf, lb_id);
        }

        let sidebar_open = chrome
            .panel
            .as_ref()
            .is_some_and(|p| p.mode == TocLayoutMode::Sidebar);
        let canvas = GfxCanvasRect::from_geometry(geom, self.pixel_geom, sidebar_open);
        self.last_canvas = Some(canvas);

        if chrome.too_small || chrome.has_narrow_toc_overlay() {
            let cfg = self.build_style_config(settings, canvas);
            self.ensure_engine(&cfg);
            let mut res = GfxFrameResult::default();
            let o_sig = hash_full_opaque_overlay(canvas, chrome);
            if self.overlay_sig != Some(o_sig) {
                self.cached_overlay_hits.clear();
                res.raster_us = self.engine.as_ref().unwrap().rasterize_opaque_overlay_full(
                    canvas.full_w_px,
                    canvas.full_h_px,
                    canvas.footer_h_px as f64,
                    chrome,
                    &self.chrome_renderer,
                    &mut self.cached_overlay_hits,
                    &mut self.rgba_buf,
                );
                let t_enc = Instant::now();
                self.transmit_opaque_buf(
                    OVERLAY_ID,
                    canvas.full_w_px,
                    canvas.full_h_px,
                    CropPlacement {
                        origin_col: 0,
                        origin_row: 0,
                        place_cols: canvas.full_cols,
                        place_rows: canvas.full_rows,
                        src_x: 0,
                        src_y: 0,
                        src_w: 0,
                        src_h: 0,
                        z_index: OVERLAY_Z,
                    },
                )?;
                res.encode_us = t_enc.elapsed().as_micros() as u64;
                self.overlay_sig = Some(o_sig);
            } else {
                res.cache_hit = true;
            }
            self.ui_hits = self.cached_overlay_hits.clone();
            return Ok(res);
        }

        let mut res = match mode {
            ReadingMode::Paged => {
                self.clear_scroll_body_into_wire();
                self.render_paged_body(
                    window,
                    annotations,
                    settings,
                    canvas,
                    selection,
                    copy_flash_active,
                    flash_bright_id,
                    active_hl_popover_id,
                )?
            }
            ReadingMode::Scroll => {
                self.clear_paged_body_into_wire();
                self.render_scroll_body(
                    window,
                    annotations,
                    settings,
                    canvas,
                    selection,
                    copy_flash_active,
                    flash_bright_id,
                    active_hl_popover_id,
                )?
            }
        };

        let (chrome_raster_us, chrome_encode_us) =
            self.emit_chrome_layers(canvas, chrome, settings)?;
        res.raster_us += chrome_raster_us;
        res.encode_us += chrome_encode_us;

        self.assemble_ui_hits();

        Ok(res)
    }

    fn assemble_ui_hits(&mut self) {
        self.ui_hits.clear();
        self.ui_hits.note_markers = self.cached_body_note_markers.clone();
        self.ui_hits.panel_rect = self.cached_sidebar_hits.panel_rect;
        self.ui_hits.toc_tab_rect = self.cached_sidebar_hits.toc_tab_rect;
        self.ui_hits.ann_tab_rect = self.cached_sidebar_hits.ann_tab_rect;
        self.ui_hits.toc_rows = self.cached_sidebar_hits.toc_rows.clone();
        self.ui_hits.ann_rows = self.cached_sidebar_hits.ann_rows.clone();
        self.ui_hits.picker_rect = self.cached_overlay_hits.picker_rect;
        self.ui_hits.picker_rows = self.cached_overlay_hits.picker_rows.clone();
        self.ui_hits.caret_px = self.cached_overlay_hits.caret_px;
        self.ui_hits.settings_rect = self.cached_overlay_hits.settings_rect;
        self.ui_hits.settings_rows = self.cached_overlay_hits.settings_rows.clone();
        self.ui_hits.help_rect = self.cached_overlay_hits.help_rect;
        self.ui_hits.popover_outer = self.cached_overlay_hits.popover_outer;
        self.ui_hits.popover_items = self.cached_overlay_hits.popover_items.clone();
    }

    fn transmit_opaque_buf(
        &mut self,
        image_id: u32,
        w_px: u32,
        h_px: u32,
        place: CropPlacement,
    ) -> io::Result<()> {
        let transparent = self
            .engine
            .as_ref()
            .is_some_and(|e| e.config().transparent_bg);
        if transparent {
            unpremultiply_rgba_in_place(&mut self.rgba_buf);
            let pre = (self.medium == TransferMedium::Direct)
                .then(|| {
                    compress_zlib_fast(&self.rgba_buf)
                        .ok()
                        .map(PreEncodedPayload::Zlib)
                })
                .flatten();
            encode_transmit_command(
                &mut self.wire_buf,
                self.medium,
                PixelFormat::Rgba32,
                &self.rgba_buf,
                pre.as_ref(),
                image_id,
                w_px,
                h_px,
                Some(place),
            )?;
        } else if self.medium == TransferMedium::Direct {
            let pre = encode_direct_payload_from_opaque_rgba(
                &self.rgba_buf,
                w_px,
                h_px,
                &mut self.rgb_buf,
            )?;
            encode_transmit_command(
                &mut self.wire_buf,
                self.medium,
                PixelFormat::Rgb24,
                &[],
                Some(&pre),
                image_id,
                w_px,
                h_px,
                Some(place),
            )?;
        } else {
            rgba_to_rgb(&self.rgba_buf, &mut self.rgb_buf);
            encode_transmit_command(
                &mut self.wire_buf,
                self.medium,
                PixelFormat::Rgb24,
                &self.rgb_buf,
                None,
                image_id,
                w_px,
                h_px,
                Some(place),
            )?;
        }
        Ok(())
    }

    fn render_lightbox_frame(
        &mut self,
        window: &mut ChapterWindow,
        settings: &Settings,
        image_ref: &ImageRef,
    ) -> io::Result<GfxFrameResult> {
        let mut res = GfxFrameResult::default();
        if self.lightbox_shown_id.is_some() {
            return Ok(res);
        }
        let Ok(img) = images::load(&mut window.book, image_ref) else {
            self.lightbox_src = None;
            return Ok(res);
        };
        let full_cols = self.pixel_geom.cols;
        let full_rows = self.pixel_geom.rows;
        let w_px = full_cols as u32 * self.pixel_geom.cell_w;
        let h_px = full_rows as u32 * self.pixel_geom.cell_h;
        let dummy_canvas = GfxCanvasRect {
            full_cols,
            full_rows,
            full_w_px: w_px,
            full_h_px: h_px,
            header_rows: 1,
            footer_rows: 1,
            header_h_px: self.pixel_geom.cell_h,
            footer_h_px: self.pixel_geom.cell_h,
            origin_col: 0,
            origin_row: 0,
            place_cols: full_cols,
            place_rows: full_rows,
            body_left_x_px: 0,
            body_right_x_px: 0,
            col_width_px: w_px,
            canvas_w_px: w_px,
            canvas_h_px: h_px,
            sidebar_cols: 0,
            sidebar_w_px: 0,
            columns: 1,
        };
        let cfg = self.build_style_config(settings, dummy_canvas);
        self.ensure_engine(&cfg);
        res.raster_us =
            self.engine
                .as_ref()
                .unwrap()
                .rasterize_lightbox(&img, w_px, h_px, &mut self.rgba_buf);

        let t_enc = Instant::now();
        let lb_id = 20u32;
        rgba_to_rgb(&self.rgba_buf, &mut self.rgb_buf);
        let pre = (self.medium == TransferMedium::Direct)
            .then(|| {
                compress_zlib_fast(&self.rgb_buf)
                    .ok()
                    .map(PreEncodedPayload::Zlib)
            })
            .flatten();
        encode_transmit_command(
            &mut self.wire_buf,
            self.medium,
            PixelFormat::Rgb24,
            &self.rgb_buf,
            pre.as_ref(),
            lb_id,
            w_px,
            h_px,
            Some(CropPlacement {
                origin_col: 0,
                origin_row: 0,
                place_cols: full_cols,
                place_rows: full_rows,
                src_x: 0,
                src_y: 0,
                src_w: 0,
                src_h: 0,
                z_index: LIGHTBOX_Z,
            }),
        )?;
        self.lightbox_shown_id = Some(lb_id);
        res.encode_us = t_enc.elapsed().as_micros() as u64;
        Ok(res)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_paged_body(
        &mut self,
        window: &mut ChapterWindow,
        annotations: &mut AnnotationManager,
        settings: &Settings,
        canvas: GfxCanvasRect,
        selection: Option<Selection>,
        copy_flash_active: bool,
        flash_bright_id: Option<&str>,
        active_hl_popover_id: Option<&str>,
    ) -> io::Result<GfxFrameResult> {
        let cfg = self.build_style_config(settings, canvas);
        let (doc, img_map, layout_us) =
            self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let total_pages = self.layouts[&self.cur_chapter].layout.page_count();
        if self.cur_page >= total_pages {
            self.cur_page = total_pages.saturating_sub(1);
        }
        let right_page = if canvas.columns >= 2 && self.cur_page + 1 < total_pages {
            Some(self.cur_page + 1)
        } else {
            None
        };

        if self.cur_page + 3 >= total_pages && self.cur_chapter + 1 < window.chapter_count() {
            window.request_prefetch_neighbors(self.cur_chapter);
            self.schedule_bg_chapter_layout(window, self.cur_chapter + 1, &cfg);
        }

        annotations.ensure_chapter_resolved(&doc);
        let resolved_hls = annotations.painted_for_chapter(doc.chapter_idx);
        let hl_sig = hash_highlights(&resolved_hls);
        let right_col_rel_x = canvas.body_right_x_px.saturating_sub(canvas.body_left_x_px);
        let body_place = canvas.body_place(PAGED_BODY_Z);

        let body_sig = hash_paged_body(
            self.cur_chapter,
            self.cur_page,
            right_page,
            self.engine_sig,
            hl_sig,
            selection,
            copy_flash_active,
            flash_bright_id,
            active_hl_popover_id,
        );

        let mut res = GfxFrameResult {
            layout_us,
            ..Default::default()
        };

        if self.active_page_id.is_some() && self.active_page_sig == Some((body_sig, body_place)) {
            res.cache_hit = true;
            return Ok(res);
        }

        let clean_key = PreRenderKey {
            chapter_idx: self.cur_chapter,
            left_page: self.cur_page,
            right_page,
            layout_sig: self.engine_sig,
            highlights_sig: hl_sig,
            canvas_w: canvas.canvas_w_px,
            canvas_h: canvas.canvas_h_px,
            right_col_rel_x,
        };

        let is_clean_body = selection.is_none()
            && !copy_flash_active
            && flash_bright_id.is_none()
            && active_hl_popover_id.is_none();

        if let Some(sel) = selection
            && flash_bright_id.is_none()
            && active_hl_popover_id.is_none()
            && self.active_page_id.is_some()
            && self.active_clean_key.as_ref() == Some(&clean_key)
            && self.active_page_sig.is_some_and(|(_, p)| p == body_place)
        {
            let laid = &self.layouts[&self.cur_chapter].layout;
            let engine = self.engine.as_ref().unwrap();
            let curr_bounds =
                engine.selection_vertical_bounds_paged(laid, self.cur_page, right_page, sel);
            let union_bounds = match (self.prev_sel_y_bounds, curr_bounds) {
                (Some((a0, a1)), Some((b0, b1))) => Some((a0.min(b0), a1.max(b1))),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some((y_min, y_max)) = union_bounds {
                let cell_h = self.pixel_geom.cell_h.max(1);
                let pad = (cfg.font_size_px * 0.35).max(8.0);
                let band_row = ((y_min - pad).max(0.0) / cell_h as f64).floor() as u16;
                let band_row_end = (((y_max + pad) / cell_h as f64).ceil() as u16)
                    .clamp(band_row + 1, canvas.place_rows);
                let band_rows = band_row_end - band_row;

                if band_rows <= (canvas.place_rows * 2) / 3 {
                    let band_y_px = band_row as u32 * cell_h;
                    let band_h_px = band_rows as u32 * cell_h;
                    let overlays = GfxOverlays {
                        highlights: &resolved_hls,
                        selection: Some(sel),
                        copy_flash_active,
                        flash_bright_id: None,
                        active_hl_popover_id: None,
                    };
                    let meta = engine.rasterize_paged_band(
                        &doc,
                        laid,
                        self.cur_page,
                        right_page,
                        canvas.canvas_w_px,
                        canvas.canvas_h_px,
                        band_y_px,
                        band_h_px,
                        right_col_rel_x as f64,
                        &overlays,
                        &img_map,
                        &mut self.rgba_buf,
                    );
                    res.raster_us = meta.raster_us;

                    let t_enc = Instant::now();
                    self.transmit_opaque_buf(
                        SEL_BAND_ID,
                        canvas.canvas_w_px,
                        band_h_px,
                        CropPlacement {
                            origin_col: canvas.origin_col,
                            origin_row: canvas.origin_row + band_row,
                            place_cols: canvas.place_cols,
                            place_rows: band_rows,
                            src_x: 0,
                            src_y: 0,
                            src_w: 0,
                            src_h: 0,
                            z_index: SEL_BAND_Z,
                        },
                    )?;
                    res.encode_us = t_enc.elapsed().as_micros() as u64;
                    self.sel_band_active = true;
                    self.sel_band_sig = Some(body_sig);
                    self.prev_sel_y_bounds = curr_bounds;
                    self.active_page_sig = Some((body_sig, body_place));
                    self.cached_sel_anchor_px = meta.selection_anchor_px.map(|r| {
                        shift_px_rect(r, canvas.body_left_x_px as f64, canvas.header_h_px as f64)
                    });
                    self.cached_hl_anchor_px = None;
                    return Ok(res);
                }
            }
        }

        if self.sel_band_active {
            self.sel_band_active = false;
            self.sel_band_sig = None;
            self.prev_sel_y_bounds = None;
            append_delete_image(&mut self.wire_buf, SEL_BAND_ID);
        }

        if is_clean_body
            && self.active_page_id.is_some()
            && self.active_clean_key.as_ref() == Some(&clean_key)
            && self.active_page_sig.is_some_and(|(_, p)| p == body_place)
        {
            self.active_page_sig = Some((body_sig, body_place));
            self.cached_sel_anchor_px = None;
            self.cached_hl_anchor_px = None;
            res.cache_hit = true;
            return Ok(res);
        }

        if is_clean_body {
            let gpu_hit = self
                .gpu_paged_slots
                .iter()
                .find(|&(&id, slot)| self.active_page_id != Some(id) && slot.key == clean_key)
                .map(|(&id, slot)| (id, slot.note_markers_body.clone()));
            if let Some((slot_id, markers_body)) = gpu_hit {
                let t_enc = Instant::now();
                encode_place_cropped(&mut self.wire_buf, slot_id, body_place);
                if let Some(old_id) = self.active_page_id
                    && old_id != slot_id
                {
                    append_delete_image(&mut self.wire_buf, old_id);
                    self.gpu_paged_slots.remove(&old_id);
                }
                res.encode_us = t_enc.elapsed().as_micros() as u64;
                res.cache_hit = true;
                self.gpu_slot_tick += 1;
                if let Some(slot) = self.gpu_paged_slots.get_mut(&slot_id) {
                    slot.last_used = self.gpu_slot_tick;
                }
                self.active_page_id = Some(slot_id);
                self.active_page_sig = Some((body_sig, body_place));
                self.active_clean_key = Some(clean_key);
                self.cached_sel_anchor_px = None;
                self.cached_hl_anchor_px = None;
                self.set_body_note_markers(&markers_body, canvas);
                self.schedule_prerender_neighbors(
                    &doc,
                    &cfg,
                    canvas,
                    total_pages,
                    &resolved_hls,
                    hl_sig,
                    &img_map,
                );
                return Ok(res);
            }
        }

        let cached_ram = if is_clean_body {
            self.prerender_cache
                .lock()
                .ok()
                .and_then(|map| map.get(&clean_key).cloned())
        } else {
            None
        };

        let next_id = self.alloc_paged_slot(&clean_key);
        if let Some(frame) = cached_ram {
            let t_enc = Instant::now();
            encode_transmit_command(
                &mut self.wire_buf,
                self.medium,
                frame.format,
                &frame.pixels,
                frame.preencoded.as_deref(),
                next_id,
                canvas.canvas_w_px,
                canvas.canvas_h_px,
                Some(body_place),
            )?;
            if let Some(old_id) = self.active_page_id
                && old_id != next_id
            {
                append_delete_image(&mut self.wire_buf, old_id);
                self.gpu_paged_slots.remove(&old_id);
            }
            res.encode_us = t_enc.elapsed().as_micros() as u64;
            res.cache_hit = true;
            self.gpu_slot_tick += 1;
            self.gpu_paged_slots.insert(
                next_id,
                GpuPagedSlot {
                    key: clean_key.clone(),
                    note_markers_body: frame.note_markers_body.clone(),
                    last_used: self.gpu_slot_tick,
                },
            );
            self.active_page_id = Some(next_id);
            self.active_page_sig = Some((body_sig, body_place));
            self.active_clean_key = Some(clean_key);
            self.cached_sel_anchor_px = None;
            self.cached_hl_anchor_px = None;
            self.set_body_note_markers(&frame.note_markers_body, canvas);
        } else {
            let overlays = GfxOverlays {
                highlights: &resolved_hls,
                selection,
                copy_flash_active,
                flash_bright_id,
                active_hl_popover_id,
            };
            let laid = &self.layouts[&self.cur_chapter].layout;
            let meta = self.engine.as_ref().unwrap().rasterize_paged_canvas(
                &doc,
                laid,
                self.cur_page,
                right_page,
                canvas.canvas_w_px,
                canvas.canvas_h_px,
                right_col_rel_x as f64,
                &overlays,
                &img_map,
                &mut self.rgba_buf,
            );
            res.raster_us = meta.raster_us;

            let t_enc = Instant::now();
            let preencoded_opt: Option<PreEncodedPayload> = if cfg.transparent_bg {
                unpremultiply_rgba_in_place(&mut self.rgba_buf);
                let pre = (self.medium == TransferMedium::Direct)
                    .then(|| {
                        compress_zlib_fast(&self.rgba_buf)
                            .ok()
                            .map(PreEncodedPayload::Zlib)
                    })
                    .flatten();
                encode_transmit_command(
                    &mut self.wire_buf,
                    self.medium,
                    PixelFormat::Rgba32,
                    &self.rgba_buf,
                    pre.as_ref(),
                    next_id,
                    canvas.canvas_w_px,
                    canvas.canvas_h_px,
                    Some(body_place),
                )?;
                pre
            } else if self.medium == TransferMedium::Direct {
                let pre = encode_direct_payload_from_opaque_rgba(
                    &self.rgba_buf,
                    canvas.canvas_w_px,
                    canvas.canvas_h_px,
                    &mut self.rgb_buf,
                )?;
                encode_transmit_command(
                    &mut self.wire_buf,
                    self.medium,
                    PixelFormat::Rgb24,
                    &[],
                    Some(&pre),
                    next_id,
                    canvas.canvas_w_px,
                    canvas.canvas_h_px,
                    Some(body_place),
                )?;
                Some(pre)
            } else {
                rgba_to_rgb(&self.rgba_buf, &mut self.rgb_buf);
                encode_transmit_command(
                    &mut self.wire_buf,
                    self.medium,
                    PixelFormat::Rgb24,
                    &self.rgb_buf,
                    None,
                    next_id,
                    canvas.canvas_w_px,
                    canvas.canvas_h_px,
                    Some(body_place),
                )?;
                None
            };

            if let Some(old_id) = self.active_page_id
                && old_id != next_id
            {
                append_delete_image(&mut self.wire_buf, old_id);
                self.gpu_paged_slots.remove(&old_id);
            }
            res.encode_us = t_enc.elapsed().as_micros() as u64;

            self.active_page_id = Some(next_id);
            self.active_page_sig = Some((body_sig, body_place));
            self.set_body_note_markers(&meta.note_markers_px, canvas);
            self.cached_sel_anchor_px = meta
                .selection_anchor_px
                .map(|r| shift_px_rect(r, canvas.body_left_x_px as f64, canvas.header_h_px as f64));
            self.cached_hl_anchor_px = meta
                .active_hl_anchor_px
                .map(|r| shift_px_rect(r, canvas.body_left_x_px as f64, canvas.header_h_px as f64));

            if is_clean_body {
                self.active_clean_key = Some(clean_key.clone());
                self.gpu_slot_tick += 1;
                self.gpu_paged_slots.insert(
                    next_id,
                    GpuPagedSlot {
                        key: clean_key.clone(),
                        note_markers_body: meta.note_markers_px.clone(),
                        last_used: self.gpu_slot_tick,
                    },
                );
                if let Some(pre) = preencoded_opt
                    && let Ok(mut map) = self.prerender_cache.lock()
                {
                    map.insert(
                        clean_key,
                        Arc::new(PreRenderedFrame {
                            format: if cfg.transparent_bg {
                                PixelFormat::Rgba32
                            } else {
                                PixelFormat::Rgb24
                            },
                            pixels: Arc::new(Vec::new()),
                            preencoded: Some(Arc::new(pre)),
                            note_markers_body: meta.note_markers_px,
                            used_tick: u64::MAX / 2,
                        }),
                    );
                }
            } else {
                self.active_clean_key = None;
                self.gpu_paged_slots.remove(&next_id);
            }
        }

        if is_clean_body {
            self.schedule_prerender_neighbors(
                &doc,
                &cfg,
                canvas,
                total_pages,
                &resolved_hls,
                hl_sig,
                &img_map,
            );
        }

        Ok(res)
    }

    fn set_body_note_markers(
        &mut self,
        markers_body: &[(f64, f64, f64, f64, String)],
        canvas: GfxCanvasRect,
    ) {
        self.cached_body_note_markers.clear();
        let ox = canvas.body_left_x_px as f64;
        let oy = canvas.header_h_px as f64;
        for (mx, my, mw, mh, id) in markers_body {
            let sx = ox + *mx;
            let sy = oy + *my;
            self.cached_body_note_markers.push((
                PxRect {
                    left: sx - 4.0,
                    top: sy,
                    right: sx + *mw + 6.0,
                    bottom: sy + *mh,
                },
                id.clone(),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_prerender_neighbors(
        &mut self,
        doc: &Arc<ChapterDoc>,
        cfg: &GfxStyleConfig,
        canvas: GfxCanvasRect,
        total_pages: usize,
        highlights: &[ResolvedHighlight],
        hl_sig: u64,
        img_map: &ImagePixelMap,
    ) {
        self.desired_neighbor_keys.clear();
        let Some(tx) = &self.prerender_tx else {
            return;
        };
        let step = canvas.columns as usize;
        let preencode_direct = self.medium == TransferMedium::Direct;
        let right_col_rel_x = canvas.body_right_x_px.saturating_sub(canvas.body_left_x_px);
        let targets = [
            (self.cur_page + step < total_pages).then_some(self.cur_page + step),
            self.cur_page.checked_sub(step),
        ];
        for lp in targets.into_iter().flatten() {
            let rp = if canvas.columns >= 2 && lp + 1 < total_pages {
                Some(lp + 1)
            } else {
                None
            };
            let key = PreRenderKey {
                chapter_idx: self.cur_chapter,
                left_page: lp,
                right_page: rp,
                layout_sig: self.engine_sig,
                highlights_sig: hl_sig,
                canvas_w: canvas.canvas_w_px,
                canvas_h: canvas.canvas_h_px,
                right_col_rel_x,
            };
            self.desired_neighbor_keys.push(key.clone());
            if self
                .prerender_cache
                .lock()
                .is_ok_and(|m| m.contains_key(&key))
            {
                continue;
            }
            let _ = tx.send(WorkerJob::Paged {
                key,
                doc: Arc::clone(doc),
                config: cfg.clone(),
                highlights: highlights.to_vec(),
                images: img_map.clone(),
                preencode_direct,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_scroll_body(
        &mut self,
        window: &mut ChapterWindow,
        annotations: &mut AnnotationManager,
        settings: &Settings,
        canvas: GfxCanvasRect,
        selection: Option<Selection>,
        copy_flash_active: bool,
        flash_bright_id: Option<&str>,
        active_hl_popover_id: Option<&str>,
    ) -> io::Result<GfxFrameResult> {
        let cfg = self.build_style_config(settings, canvas);
        let (cur_doc, mut img_map, mut layout_us) =
            self.ensure_chapter_layout(window, self.cur_chapter, &cfg)?;
        let cur_h = self.layouts[&self.cur_chapter]
            .layout
            .total_scroll_height_px;
        let view_h = canvas.canvas_h_px as f64;
        let divider_h = cfg.font_size_px * SCROLL_DIVIDER_HEIGHT_MULT;

        let has_next = self.cur_chapter + 1 < window.chapter_count();
        if has_next && self.scroll_y_px + view_h * 4.5 >= cur_h {
            window.request_prefetch_neighbors(self.cur_chapter);
            self.schedule_bg_chapter_layout(window, self.cur_chapter + 1, &cfg);
        }

        let need_next = has_next && (self.scroll_y_px + view_h * 3.5 >= cur_h);
        let next_doc = if need_next {
            let (nd, nim, lus) = self.ensure_chapter_layout(window, self.cur_chapter + 1, &cfg)?;
            layout_us += lus;
            img_map.extend(nim);
            Some(nd)
        } else {
            None
        };

        annotations.ensure_chapter_resolved(&cur_doc);
        let cur_hls = annotations.painted_for_chapter(cur_doc.chapter_idx);
        let next_hls = if let Some(nd) = &next_doc {
            annotations.ensure_chapter_resolved(nd);
            annotations.painted_for_chapter(nd.chapter_idx)
        } else {
            Vec::new()
        };

        let mut res = GfxFrameResult {
            layout_us,
            ..Default::default()
        };

        let strip_sig = hash_scroll_strip(
            self.cur_chapter,
            self.engine_sig,
            hash_highlights(&cur_hls),
            hash_highlights(&next_hls),
            selection,
            copy_flash_active,
            flash_bright_id,
            active_hl_popover_id,
            next_doc.is_some(),
        );

        let max_total_h = if let Some(nd) = &next_doc {
            let nh = self.layouts[&nd.chapter_idx].layout.total_scroll_height_px;
            cur_h + divider_h + nh
        } else {
            cur_h
        };
        let strip_h_target = ((view_h * 4.0)
            .min(max_total_h.max(view_h))
            .min(5400.0)
            .ceil() as u32)
            .max(canvas.canvas_h_px);

        if selection.is_some() || active_hl_popover_id.is_some() {
            let cur_laid = &self.layouts[&self.cur_chapter].layout;
            let mut segs = Vec::with_capacity(2);
            segs.push(ScrollSegment {
                doc: &cur_doc,
                layout: cur_laid,
                y_offset_px: 0.0,
                divider_title: None,
                divider_height_px: 0.0,
                overlays: GfxOverlays {
                    highlights: &cur_hls,
                    selection,
                    copy_flash_active,
                    flash_bright_id,
                    active_hl_popover_id,
                },
            });
            if let Some(nd) = &next_doc {
                let next_laid = &self.layouts[&nd.chapter_idx].layout;
                segs.push(ScrollSegment {
                    doc: nd,
                    layout: next_laid,
                    y_offset_px: cur_h + divider_h,
                    divider_title: None,
                    divider_height_px: divider_h,
                    overlays: GfxOverlays {
                        highlights: &next_hls,
                        selection,
                        copy_flash_active,
                        flash_bright_id,
                        active_hl_popover_id,
                    },
                });
            }
            let (sa, ha) = self
                .engine
                .as_ref()
                .unwrap()
                .compute_scroll_overlay_anchors(
                    &segs,
                    self.scroll_y_px,
                    view_h,
                    canvas.header_h_px as f64,
                    canvas.body_left_x_px as f64,
                );
            self.cached_sel_anchor_px = sa;
            self.cached_hl_anchor_px = ha;
        } else {
            self.cached_sel_anchor_px = None;
            self.cached_hl_anchor_px = None;
        }

        let active_covers = self.scroll_strip.as_ref().is_some_and(|s| {
            s.chapter_idx == self.cur_chapter
                && s.strip_sig == strip_sig
                && s.canvas_w_px == canvas.canvas_w_px
                && self.scroll_y_px >= s.strip_top_px
                && self.scroll_y_px + view_h <= s.strip_top_px + s.strip_h_px as f64
        });
        if active_covers {
            let strip = self.scroll_strip.as_mut().unwrap();
            let rel_y = (self.scroll_y_px - strip.strip_top_px).round() as u32;
            let max_y = strip.strip_h_px.saturating_sub(canvas.canvas_h_px);
            let crop_y = rel_y.min(max_y);
            if strip.last_crop_y != crop_y {
                let t_enc = Instant::now();
                encode_place_cropped(
                    &mut self.wire_buf,
                    strip.image_id,
                    CropPlacement {
                        origin_col: canvas.origin_col,
                        origin_row: canvas.origin_row,
                        place_cols: canvas.place_cols,
                        place_rows: canvas.place_rows,
                        src_x: 0,
                        src_y: crop_y,
                        src_w: canvas.canvas_w_px,
                        src_h: canvas.canvas_h_px,
                        z_index: SCROLL_BODY_Z,
                    },
                );
                strip.last_crop_y = crop_y;
                res.encode_us = t_enc.elapsed().as_micros() as u64;
            }
            let s_top = strip.strip_top_px;
            let s_h = strip.strip_h_px as f64;
            let markers_clone = strip.note_markers_strip_px.clone();
            self.set_scroll_note_markers(&markers_clone, s_top, view_h, canvas);
            res.cache_hit = true;

            if selection.is_none()
                && !copy_flash_active
                && flash_bright_id.is_none()
                && active_hl_popover_id.is_none()
            {
                let strip_bot = s_top + s_h;
                let max_top = (max_total_h - strip_h_target as f64).max(0.0);
                let next_top_opt = if self.last_scroll_dir >= 0.0
                    && strip_bot - (self.scroll_y_px + view_h) < view_h * 1.4
                    && strip_bot < max_total_h - 1.0
                {
                    let cand = (strip_bot - view_h * 1.2).max(0.0).min(max_top);
                    (cand > s_top + view_h * 0.3).then_some(cand)
                } else if self.last_scroll_dir < 0.0
                    && self.scroll_y_px - s_top < view_h * 1.4
                    && s_top > 1.0
                {
                    let cand = (s_top + view_h * 1.2 - strip_h_target as f64).max(0.0);
                    (cand + view_h * 0.3 < s_top).then_some(cand)
                } else {
                    None
                };

                if let Some(next_top) = next_top_opt {
                    let already_standby = self.gpu_standby_strip.as_ref().is_some_and(|st| {
                        st.chapter_idx == self.cur_chapter
                            && st.strip_sig == strip_sig
                            && (st.strip_top_px - next_top).abs() < view_h * 0.5
                    });
                    if !already_standby {
                        self.schedule_scroll_strip_prefetch(
                            window,
                            &cur_doc,
                            next_doc.as_ref(),
                            &cfg,
                            &cur_hls,
                            &next_hls,
                            &img_map,
                            strip_sig,
                            next_top,
                            strip_h_target,
                            canvas.canvas_w_px,
                            divider_h,
                        );
                    }
                }
            }
            return Ok(res);
        }

        let standby_covers = self.gpu_standby_strip.as_ref().is_some_and(|s| {
            s.chapter_idx == self.cur_chapter
                && s.strip_sig == strip_sig
                && s.canvas_w_px == canvas.canvas_w_px
                && self.scroll_y_px >= s.strip_top_px
                && self.scroll_y_px + view_h <= s.strip_top_px + s.strip_h_px as f64
        });
        if standby_covers {
            let mut new_strip = self.gpu_standby_strip.take().unwrap();
            let rel_y = (self.scroll_y_px - new_strip.strip_top_px).round() as u32;
            let max_y = new_strip.strip_h_px.saturating_sub(canvas.canvas_h_px);
            let crop_y = rel_y.min(max_y);
            let t_enc = Instant::now();
            encode_place_cropped(
                &mut self.wire_buf,
                new_strip.image_id,
                CropPlacement {
                    origin_col: canvas.origin_col,
                    origin_row: canvas.origin_row,
                    place_cols: canvas.place_cols,
                    place_rows: canvas.place_rows,
                    src_x: 0,
                    src_y: crop_y,
                    src_w: canvas.canvas_w_px,
                    src_h: canvas.canvas_h_px,
                    z_index: SCROLL_BODY_Z,
                },
            );
            if let Some(old_strip) = self.scroll_strip.take() {
                append_delete_image(&mut self.wire_buf, old_strip.image_id);
            }
            new_strip.last_crop_y = crop_y;
            res.encode_us = t_enc.elapsed().as_micros() as u64;
            res.cache_hit = true;
            self.set_scroll_note_markers(
                &new_strip.note_markers_strip_px,
                new_strip.strip_top_px,
                view_h,
                canvas,
            );
            self.scroll_strip = Some(new_strip);
            return Ok(res);
        }

        let ram_ready = self.scroll_prefetch_ready.lock().ok().and_then(|mut s| {
            let matches = s.as_ref().is_some_and(|r| {
                r.chapter_idx == self.cur_chapter
                    && r.strip_sig == strip_sig
                    && r.canvas_w_px == canvas.canvas_w_px
                    && self.scroll_y_px >= r.strip_top_px
                    && self.scroll_y_px + view_h <= r.strip_top_px + r.strip_h_px as f64
            });
            if matches { s.take() } else { None }
        });
        if let Some(ready) = ram_ready {
            self.scroll_prefetch_inflight = None;
            if let Some(old_sb) = self.gpu_standby_strip.take() {
                append_delete_image(&mut self.wire_buf, old_sb.image_id);
            }
            let old_strip_id = self.scroll_strip.as_ref().map(|s| s.image_id);
            let new_strip_id = if old_strip_id == Some(10) { 11 } else { 10 };
            let crop_y = ((self.scroll_y_px - ready.strip_top_px).round().max(0.0) as u32)
                .min(ready.strip_h_px.saturating_sub(canvas.canvas_h_px));
            let t_enc = Instant::now();
            encode_transmit_command(
                &mut self.wire_buf,
                self.medium,
                ready.format,
                &ready.pixels,
                ready.preencoded.as_ref(),
                new_strip_id,
                ready.canvas_w_px,
                ready.strip_h_px,
                Some(CropPlacement {
                    origin_col: canvas.origin_col,
                    origin_row: canvas.origin_row,
                    place_cols: canvas.place_cols,
                    place_rows: canvas.place_rows,
                    src_x: 0,
                    src_y: crop_y,
                    src_w: canvas.canvas_w_px,
                    src_h: canvas.canvas_h_px,
                    z_index: SCROLL_BODY_Z,
                }),
            )?;
            if let Some(old_id) = old_strip_id {
                append_delete_image(&mut self.wire_buf, old_id);
            }
            res.encode_us = t_enc.elapsed().as_micros() as u64;
            res.cache_hit = true;
            self.set_scroll_note_markers(
                &ready.note_markers_strip_px,
                ready.strip_top_px,
                view_h,
                canvas,
            );
            self.scroll_strip = Some(ScrollStripState {
                image_id: new_strip_id,
                chapter_idx: self.cur_chapter,
                strip_top_px: ready.strip_top_px,
                strip_h_px: ready.strip_h_px,
                canvas_w_px: ready.canvas_w_px,
                strip_sig,
                last_crop_y: crop_y,
                segments_meta: ready.segments_meta,
                note_markers_strip_px: ready.note_markers_strip_px,
            });
            return Ok(res);
        }

        if let Some(old_sb) = self.gpu_standby_strip.take() {
            append_delete_image(&mut self.wire_buf, old_sb.image_id);
        }
        let strip_h = strip_h_target;
        let desired_top = if self.last_scroll_dir >= 0.0 {
            (self.scroll_y_px - view_h * 0.30).max(0.0)
        } else {
            (self.scroll_y_px - (strip_h as f64 - view_h * 1.30)).max(0.0)
        };
        let max_top = (max_total_h - strip_h as f64).max(0.0);
        let strip_top_px = desired_top.min(max_top).min(self.scroll_y_px).max(0.0);

        let cur_laid = &self.layouts[&self.cur_chapter].layout;
        let mut segments = Vec::with_capacity(2);
        let mut segments_meta = Vec::with_capacity(2);
        segments.push(ScrollSegment {
            doc: &cur_doc,
            layout: cur_laid,
            y_offset_px: 0.0,
            divider_title: None,
            divider_height_px: 0.0,
            overlays: GfxOverlays {
                highlights: &cur_hls,
                selection,
                copy_flash_active,
                flash_bright_id,
                active_hl_popover_id,
            },
        });
        segments_meta.push((self.cur_chapter, 0.0, cur_h));

        let next_title = next_doc
            .as_ref()
            .map(|nd| window.book.chapter_title(nd.chapter_idx).to_owned())
            .unwrap_or_default();
        if let Some(nd) = &next_doc {
            let next_laid = &self.layouts[&nd.chapter_idx].layout;
            let next_off = cur_h + divider_h;
            segments.push(ScrollSegment {
                doc: nd,
                layout: next_laid,
                y_offset_px: next_off,
                divider_title: Some(&next_title),
                divider_height_px: divider_h,
                overlays: GfxOverlays {
                    highlights: &next_hls,
                    selection,
                    copy_flash_active,
                    flash_bright_id,
                    active_hl_popover_id,
                },
            });
            segments_meta.push((nd.chapter_idx, next_off, next_laid.total_scroll_height_px));
        }

        let meta = self.engine.as_ref().unwrap().rasterize_scroll_strip(
            &segments,
            strip_top_px,
            canvas.canvas_w_px,
            strip_h,
            &img_map,
            &mut self.rgba_buf,
        );
        res.raster_us = meta.raster_us;

        let old_strip_id = self.scroll_strip.as_ref().map(|s| s.image_id);
        let new_strip_id = if old_strip_id == Some(10) { 11 } else { 10 };
        let crop_y = ((self.scroll_y_px - strip_top_px).round().max(0.0) as u32)
            .min(strip_h.saturating_sub(canvas.canvas_h_px));

        let t_enc = Instant::now();
        self.transmit_opaque_buf(
            new_strip_id,
            canvas.canvas_w_px,
            strip_h,
            CropPlacement {
                origin_col: canvas.origin_col,
                origin_row: canvas.origin_row,
                place_cols: canvas.place_cols,
                place_rows: canvas.place_rows,
                src_x: 0,
                src_y: crop_y,
                src_w: canvas.canvas_w_px,
                src_h: canvas.canvas_h_px,
                z_index: SCROLL_BODY_Z,
            },
        )?;
        if let Some(old_id) = old_strip_id {
            append_delete_image(&mut self.wire_buf, old_id);
        }
        res.encode_us = t_enc.elapsed().as_micros() as u64;

        self.set_scroll_note_markers(&meta.note_markers_px, strip_top_px, view_h, canvas);
        self.scroll_strip = Some(ScrollStripState {
            image_id: new_strip_id,
            chapter_idx: self.cur_chapter,
            strip_top_px,
            strip_h_px: strip_h,
            canvas_w_px: canvas.canvas_w_px,
            strip_sig,
            last_crop_y: crop_y,
            segments_meta,
            note_markers_strip_px: meta.note_markers_px,
        });
        Ok(res)
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_scroll_strip_prefetch(
        &mut self,
        window: &ChapterWindow,
        cur_doc: &Arc<ChapterDoc>,
        next_doc: Option<&Arc<ChapterDoc>>,
        cfg: &GfxStyleConfig,
        cur_hls: &[ResolvedHighlight],
        next_hls: &[ResolvedHighlight],
        img_map: &ImagePixelMap,
        strip_sig: u64,
        next_top_px: f64,
        strip_h_px: u32,
        canvas_w_px: u32,
        divider_h: f64,
    ) {
        let key = (self.cur_chapter, strip_sig, next_top_px.round() as i64);
        if self.scroll_prefetch_inflight == Some(key) {
            return;
        }
        let Some(tx) = &self.prerender_tx else {
            return;
        };
        let next_payload = next_doc.map(|nd| {
            let title = window.book.chapter_title(nd.chapter_idx).to_owned();
            (Arc::clone(nd), title, divider_h)
        });
        if tx
            .send(WorkerJob::ScrollStrip {
                chapter_idx: self.cur_chapter,
                strip_sig,
                strip_top_px: next_top_px,
                strip_h_px,
                canvas_w_px,
                cur_doc: Arc::clone(cur_doc),
                next_doc: next_payload,
                config: cfg.clone(),
                cur_hls: cur_hls.to_vec(),
                next_hls: next_hls.to_vec(),
                images: img_map.clone(),
                preencode_direct: self.medium == TransferMedium::Direct,
            })
            .is_ok()
        {
            self.scroll_prefetch_inflight = Some(key);
        }
    }

    fn set_scroll_note_markers(
        &mut self,
        markers_strip: &[(f64, f64, f64, f64, String)],
        strip_top_px: f64,
        view_h: f64,
        canvas: GfxCanvasRect,
    ) {
        let shift_y = self.scroll_y_px - strip_top_px;
        self.cached_body_note_markers.clear();
        for (mx, my, mw, mh, id) in markers_strip {
            let vy = *my - shift_y;
            if vy + *mh >= 0.0 && vy <= view_h {
                let sx = canvas.body_left_x_px as f64 + *mx;
                let sy = canvas.header_h_px as f64 + vy;
                self.cached_body_note_markers.push((
                    PxRect {
                        left: sx - 4.0,
                        top: sy,
                        right: sx + *mw + 6.0,
                        bottom: sy + *mh,
                    },
                    id.clone(),
                ));
            }
        }
    }

    fn emit_chrome_layers(
        &mut self,
        canvas: GfxCanvasRect,
        chrome: &GfxChromeState,
        settings: &Settings,
    ) -> io::Result<(u64, u64)> {
        let mut raster_us = 0u64;
        let mut encode_us = 0u64;

        // Header and footer line up with the edges of the text, not the window.
        let margin = self.build_style_config(settings, canvas).margin_x_px;
        let text_left = canvas.body_left_x_px as f64 + margin;
        let text_w = canvas.canvas_w_px as f64 - margin * 2.0;

        let mut h_sig = 0xcbf29ce484222325u64;
        fnv_mix(&mut h_sig, &margin.to_bits().to_le_bytes());
        fnv_mix(&mut h_sig, &canvas.full_w_px.to_le_bytes());
        fnv_mix(&mut h_sig, &canvas.header_h_px.to_le_bytes());
        fnv_mix(&mut h_sig, &canvas.body_left_x_px.to_le_bytes());
        fnv_mix(&mut h_sig, &canvas.canvas_w_px.to_le_bytes());
        fnv_mix(&mut h_sig, &[u8::from(chrome.chrome_faded)]);
        if let Some(t) = &chrome.header_title {
            fnv_mix(&mut h_sig, t.as_bytes());
        }
        if self.header_sig != Some(h_sig) {
            let t0 = Instant::now();
            self.engine.as_ref().unwrap().rasterize_header_strip(
                canvas.full_w_px,
                canvas.header_h_px,
                text_left,
                text_w,
                chrome.header_title.as_deref(),
                chrome.chrome_faded,
                &self.chrome_renderer,
                &mut self.rgba_buf,
            );
            raster_us += t0.elapsed().as_micros() as u64;
            let t1 = Instant::now();
            self.transmit_opaque_buf(
                HEADER_ID,
                canvas.full_w_px,
                canvas.header_h_px,
                CropPlacement {
                    origin_col: 0,
                    origin_row: 0,
                    place_cols: canvas.full_cols,
                    place_rows: canvas.header_rows,
                    src_x: 0,
                    src_y: 0,
                    src_w: 0,
                    src_h: 0,
                    z_index: CHROME_BAR_Z,
                },
            )?;
            encode_us += t1.elapsed().as_micros() as u64;
            self.header_sig = Some(h_sig);
        }

        let mut f_sig = 0xcbf29ce484222325u64;
        fnv_mix(&mut f_sig, &text_left.to_bits().to_le_bytes());
        fnv_mix(&mut f_sig, &text_w.to_bits().to_le_bytes());
        fnv_mix(&mut f_sig, &canvas.full_w_px.to_le_bytes());
        fnv_mix(&mut f_sig, &canvas.footer_h_px.to_le_bytes());
        fnv_mix(&mut f_sig, &canvas.sidebar_w_px.to_le_bytes());
        fnv_mix(&mut f_sig, &[u8::from(chrome.chrome_faded)]);
        fnv_mix(&mut f_sig, chrome.footer_right.as_bytes());
        if let Some((txt, _)) = &chrome.notice_toast {
            fnv_mix(&mut f_sig, txt.as_bytes());
        }
        if self.footer_sig != Some(f_sig) {
            let t0 = Instant::now();
            self.engine.as_ref().unwrap().rasterize_footer_strip(
                canvas.full_w_px,
                canvas.footer_h_px,
                (text_left, text_left + text_w),
                &chrome.footer_right,
                chrome.chrome_faded,
                chrome.notice_toast.as_ref().map(|(s, a)| (s.as_str(), *a)),
                &self.chrome_renderer,
                &mut self.rgba_buf,
            );
            raster_us += t0.elapsed().as_micros() as u64;
            let t1 = Instant::now();
            self.transmit_opaque_buf(
                FOOTER_ID,
                canvas.full_w_px,
                canvas.footer_h_px,
                CropPlacement {
                    origin_col: 0,
                    origin_row: canvas.full_rows.saturating_sub(canvas.footer_rows),
                    place_cols: canvas.full_cols,
                    place_rows: canvas.footer_rows,
                    src_x: 0,
                    src_y: 0,
                    src_w: 0,
                    src_h: 0,
                    z_index: CHROME_BAR_Z,
                },
            )?;
            encode_us += t1.elapsed().as_micros() as u64;
            self.footer_sig = Some(f_sig);
        }

        if let Some(panel) = &chrome.panel
            && panel.mode == TocLayoutMode::Sidebar
            && canvas.sidebar_cols > 0
        {
            let s_sig = hash_sidebar_panel(canvas.sidebar_w_px, canvas.full_h_px, panel);
            if self.sidebar_sig != Some(s_sig) {
                self.cached_sidebar_hits.clear();
                let t0 = Instant::now();
                self.engine.as_ref().unwrap().rasterize_sidebar_strip(
                    canvas.sidebar_w_px,
                    canvas.full_h_px,
                    panel,
                    &self.chrome_renderer,
                    &mut self.cached_sidebar_hits,
                    &mut self.rgba_buf,
                );
                raster_us += t0.elapsed().as_micros() as u64;
                let t1 = Instant::now();
                self.transmit_opaque_buf(
                    SIDEBAR_ID,
                    canvas.sidebar_w_px,
                    canvas.full_h_px,
                    CropPlacement {
                        origin_col: 0,
                        origin_row: 0,
                        place_cols: canvas.sidebar_cols,
                        place_rows: canvas.full_rows,
                        src_x: 0,
                        src_y: 0,
                        src_w: 0,
                        src_h: 0,
                        z_index: SIDEBAR_Z,
                    },
                )?;
                encode_us += t1.elapsed().as_micros() as u64;
                self.sidebar_sig = Some(s_sig);
            }
        } else if self.sidebar_sig.take().is_some() {
            append_delete_image(&mut self.wire_buf, SIDEBAR_ID);
            self.cached_sidebar_hits.clear();
        }

        if chrome.has_floating_overlay() {
            let bounds_opt = self.chrome_renderer.floating_overlay_bounds(
                canvas.full_w_px as f64,
                canvas.full_h_px as f64,
                canvas.header_h_px as f64,
                canvas.footer_h_px as f64,
                chrome,
                self.cached_sel_anchor_px,
                self.cached_hl_anchor_px,
            );
            if let Some(bounds) = bounds_opt {
                let o_sig = hash_floating_overlay(
                    canvas,
                    chrome,
                    settings,
                    self.cached_sel_anchor_px,
                    self.cached_hl_anchor_px,
                );
                if self.overlay_sig != Some(o_sig) {
                    let cw = self.pixel_geom.cell_w.max(1);
                    let ch = self.pixel_geom.cell_h.max(1);
                    let box_col = ((bounds.left / cw as f64).floor() as u16)
                        .min(canvas.full_cols.saturating_sub(1));
                    let box_row = ((bounds.top / ch as f64).floor() as u16)
                        .min(canvas.full_rows.saturating_sub(1));
                    let box_col_end = ((bounds.right / cw as f64).ceil() as u16)
                        .clamp(box_col + 1, canvas.full_cols);
                    let box_row_end = ((bounds.bottom / ch as f64).ceil() as u16)
                        .clamp(box_row + 1, canvas.full_rows);
                    let box_cols = box_col_end - box_col;
                    let box_rows = box_row_end - box_row;
                    let box_x_px = box_col as u32 * cw;
                    let box_y_px = box_row as u32 * ch;
                    let box_w_px = box_cols as u32 * cw;
                    let box_h_px = box_rows as u32 * ch;

                    self.cached_overlay_hits.clear();
                    raster_us += self
                        .engine
                        .as_ref()
                        .unwrap()
                        .rasterize_floating_overlay_tight(
                            canvas.full_w_px,
                            canvas.full_h_px,
                            canvas.header_h_px as f64,
                            canvas.footer_h_px as f64,
                            box_x_px,
                            box_y_px,
                            box_w_px,
                            box_h_px,
                            chrome,
                            &self.chrome_renderer,
                            settings,
                            self.cached_sel_anchor_px,
                            self.cached_hl_anchor_px,
                            &mut self.cached_overlay_hits,
                            &mut self.rgba_buf,
                        );

                    let t1 = Instant::now();
                    unpremultiply_rgba_in_place(&mut self.rgba_buf);
                    let pre = (self.medium == TransferMedium::Direct)
                        .then(|| {
                            compress_zlib_fast(&self.rgba_buf)
                                .ok()
                                .map(PreEncodedPayload::Zlib)
                        })
                        .flatten();
                    encode_transmit_command(
                        &mut self.wire_buf,
                        self.medium,
                        PixelFormat::Rgba32,
                        &self.rgba_buf,
                        pre.as_ref(),
                        OVERLAY_ID,
                        box_w_px,
                        box_h_px,
                        Some(CropPlacement {
                            origin_col: box_col,
                            origin_row: box_row,
                            place_cols: box_cols,
                            place_rows: box_rows,
                            src_x: 0,
                            src_y: 0,
                            src_w: 0,
                            src_h: 0,
                            z_index: OVERLAY_Z,
                        }),
                    )?;
                    encode_us += t1.elapsed().as_micros() as u64;
                    self.overlay_sig = Some(o_sig);
                }
            } else if self.overlay_sig.take().is_some() {
                append_delete_image(&mut self.wire_buf, OVERLAY_ID);
                self.cached_overlay_hits.clear();
            }
        } else if self.overlay_sig.take().is_some() {
            append_delete_image(&mut self.wire_buf, OVERLAY_ID);
            self.cached_overlay_hits.clear();
        }

        Ok((raster_us, encode_us))
    }
}

fn encode_worker_buffer(
    rgba: &mut [u8],
    rgb: &mut Vec<u8>,
    w_px: u32,
    h_px: u32,
    transparent_bg: bool,
    preencode_direct: bool,
) -> (PixelFormat, Vec<u8>, Option<PreEncodedPayload>) {
    if transparent_bg {
        unpremultiply_rgba_in_place(rgba);
        let pre = preencode_direct
            .then(|| compress_zlib_fast(rgba).ok().map(PreEncodedPayload::Zlib))
            .flatten();
        let pixels = if pre.is_some() {
            Vec::new()
        } else {
            rgba.to_vec()
        };
        (PixelFormat::Rgba32, pixels, pre)
    } else if preencode_direct {
        let pre = encode_direct_payload_from_opaque_rgba(rgba, w_px, h_px, rgb).ok();
        let pixels = if pre.is_some() {
            Vec::new()
        } else {
            rgba_to_rgb(rgba, rgb);
            rgb.clone()
        };
        (PixelFormat::Rgb24, pixels, pre)
    } else {
        rgba_to_rgb(rgba, rgb);
        (PixelFormat::Rgb24, rgb.clone(), None)
    }
}

#[inline]
fn shift_px_rect(r: PxRect, dx: f64, dy: f64) -> PxRect {
    PxRect {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

#[inline]
fn fnv_mix(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

fn hash_highlights(hls: &[ResolvedHighlight]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for hl in hls {
        fnv_mix(&mut h, hl.id.as_bytes());
        fnv_mix(
            &mut h,
            &[
                hl.color.index() as u8,
                hl.style as u8,
                u8::from(hl.has_note),
            ],
        );
        fnv_mix(&mut h, &hl.doc_start.to_le_bytes());
        fnv_mix(&mut h, &hl.doc_end.to_le_bytes());
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn hash_paged_body(
    ch: usize,
    lp: usize,
    rp: Option<usize>,
    layout_sig: u64,
    hl_sig: u64,
    sel: Option<Selection>,
    copy_flash: bool,
    flash_id: Option<&str>,
    popover_hl_id: Option<&str>,
) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    fnv_mix(&mut h, &ch.to_le_bytes());
    fnv_mix(&mut h, &lp.to_le_bytes());
    fnv_mix(&mut h, &rp.unwrap_or(usize::MAX).to_le_bytes());
    fnv_mix(&mut h, &layout_sig.to_le_bytes());
    fnv_mix(&mut h, &hl_sig.to_le_bytes());
    if let Some(s) = sel {
        let (a, b) = s.bounds();
        fnv_mix(&mut h, &[1]);
        fnv_mix(&mut h, &a.chapter.to_le_bytes());
        fnv_mix(&mut h, &a.byte_offset.to_le_bytes());
        fnv_mix(&mut h, &b.chapter.to_le_bytes());
        fnv_mix(&mut h, &b.byte_offset.to_le_bytes());
    }
    fnv_mix(&mut h, &[u8::from(copy_flash)]);
    if let Some(id) = flash_id {
        fnv_mix(&mut h, id.as_bytes());
    }
    if let Some(id) = popover_hl_id {
        fnv_mix(&mut h, &[0xFF]);
        fnv_mix(&mut h, id.as_bytes());
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn hash_scroll_strip(
    ch: usize,
    layout_sig: u64,
    cur_hl_sig: u64,
    next_hl_sig: u64,
    sel: Option<Selection>,
    copy_flash: bool,
    flash_id: Option<&str>,
    popover_hl_id: Option<&str>,
    has_next: bool,
) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    fnv_mix(&mut h, &ch.to_le_bytes());
    fnv_mix(&mut h, &layout_sig.to_le_bytes());
    fnv_mix(&mut h, &cur_hl_sig.to_le_bytes());
    fnv_mix(&mut h, &next_hl_sig.to_le_bytes());
    fnv_mix(&mut h, &[u8::from(has_next), u8::from(copy_flash)]);
    if let Some(s) = sel {
        let (a, b) = s.bounds();
        fnv_mix(&mut h, &[1]);
        fnv_mix(&mut h, &a.chapter.to_le_bytes());
        fnv_mix(&mut h, &a.byte_offset.to_le_bytes());
        fnv_mix(&mut h, &b.chapter.to_le_bytes());
        fnv_mix(&mut h, &b.byte_offset.to_le_bytes());
    }
    if let Some(id) = flash_id {
        fnv_mix(&mut h, id.as_bytes());
    }
    if let Some(id) = popover_hl_id {
        fnv_mix(&mut h, &[0xFF]);
        fnv_mix(&mut h, id.as_bytes());
    }
    h
}

fn hash_sidebar_panel(w_px: u32, h_px: u32, p: &crate::gfx::chrome::GfxPanelSnapshot) -> u64 {
    let mut h = DefaultHasher::new();
    (w_px, h_px).hash(&mut h);
    p.hash_into(&mut h);
    h.finish()
}

fn hash_px_rect(h: &mut u64, r: Option<PxRect>) {
    if let Some(rect) = r {
        fnv_mix(h, &[1]);
        fnv_mix(h, &(rect.left.round() as i32).to_le_bytes());
        fnv_mix(h, &(rect.top.round() as i32).to_le_bytes());
        fnv_mix(h, &(rect.right.round() as i32).to_le_bytes());
        fnv_mix(h, &(rect.bottom.round() as i32).to_le_bytes());
    } else {
        fnv_mix(h, &[0]);
    }
}

fn hash_floating_overlay(
    canvas: GfxCanvasRect,
    chrome: &GfxChromeState,
    settings: &Settings,
    sel_anchor: Option<PxRect>,
    hl_anchor: Option<PxRect>,
) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    fnv_mix(&mut h, &canvas.full_w_px.to_le_bytes());
    fnv_mix(&mut h, &canvas.full_h_px.to_le_bytes());
    fnv_mix(&mut h, &canvas.sidebar_w_px.to_le_bytes());
    fnv_mix(&mut h, &chrome.floating_signature(settings).to_le_bytes());
    use crate::gfx::chrome::GfxPopoverSnapshot as P;
    match &chrome.popover {
        P::Selection { .. } | P::Footnote { .. } => hash_px_rect(&mut h, sel_anchor),
        P::Highlight { .. } => hash_px_rect(&mut h, hl_anchor),
        P::None | P::NoteEditor(_) => {}
    }
    h
}

fn hash_full_opaque_overlay(canvas: GfxCanvasRect, chrome: &GfxChromeState) -> u64 {
    let mut h = 0x517cc1b727220a95u64;
    fnv_mix(&mut h, &canvas.full_w_px.to_le_bytes());
    fnv_mix(&mut h, &canvas.full_h_px.to_le_bytes());
    fnv_mix(&mut h, &chrome.full_overlay_signature().to_le_bytes());
    h
}
