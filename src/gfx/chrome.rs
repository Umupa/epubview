use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use crate::annotations::{Annotation, HighlightColor};
use crate::gfx::coretext::PxRect;
use crate::settings::{MAX_CONTENT_WIDTH, MIN_CONTENT_WIDTH, Settings};
use crate::term::palette::{Color, Palette};
use crate::term::probe::Rgb;
use crate::toc_ui::TocLayoutMode;
use crate::ui::help::HelpState;
use crate::ui::popover::{NoteEditor, PopoverHitAction};
use crate::ui::settings_ui::{SettingItem, SettingsOverlayState, visible_setting_items};
use crate::ui::{PanelTab, ToastAlign};
use crate::viewport::ReadingMode;

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFAttributedStringRef = *const c_void;
type CTFontRef = *const c_void;
type CTTypesetterRef = *const c_void;
type CTLineRef = *const c_void;
type CGContextRef = *mut c_void;
type CGColorSpaceRef = *const c_void;
type CGColorRef = *const c_void;
type CGPathRef = *const c_void;
type CGImageRef = *const c_void;
type CFIndex = isize;
type CGFloat = f64;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_CG_BITMAP_BYTE_ORDER_32_BIG: u32 = 4 << 12;
const K_CG_LINE_CAP_ROUND: i32 = 1;
const K_CG_LINE_JOIN_ROUND: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    w: CGFloat,
    h: CGFloat,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: CGFloat,
    y: CGFloat,
    w: CGFloat,
    h: CGFloat,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: CFIndex,
    length: CFIndex,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external: bool,
    ) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFAttributedStringCreate(
        alloc: CFAllocatorRef,
        s: CFStringRef,
        attributes: CFDictionaryRef,
    ) -> CFAttributedStringRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontCreateWithName(name: CFStringRef, size: CGFloat, matrix: *const c_void) -> CTFontRef;
    fn CTFontGetAscent(font: CTFontRef) -> CGFloat;
    fn CTFontGetDescent(font: CTFontRef) -> CGFloat;
    fn CTTypesetterCreateWithAttributedString(string: CFAttributedStringRef) -> CTTypesetterRef;
    fn CTTypesetterSuggestLineBreak(
        typesetter: CTTypesetterRef,
        start_index: CFIndex,
        width: f64,
    ) -> CFIndex;
    fn CTTypesetterCreateLine(typesetter: CTTypesetterRef, string_range: CFRange) -> CTLineRef;
    fn CTLineGetTypographicBounds(
        line: CTLineRef,
        ascent: *mut CGFloat,
        descent: *mut CGFloat,
        leading: *mut CGFloat,
    ) -> f64;
    fn CTLineGetOffsetForStringIndex(
        line: CTLineRef,
        char_index: CFIndex,
        secondary_offset: *mut CGFloat,
    ) -> CGFloat;
    fn CTLineDraw(line: CTLineRef, ctx: CGContextRef);
    static kCTFontAttributeName: CFStringRef;
    static kCTForegroundColorAttributeName: CFStringRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGBitmapContextCreateImage(ctx: CGContextRef) -> CGImageRef;
    fn CGContextRelease(ctx: CGContextRef);
    fn CGContextSetAllowsAntialiasing(ctx: CGContextRef, allows: bool);
    fn CGContextSetShouldAntialias(ctx: CGContextRef, should: bool);
    fn CGImageRelease(image: CGImageRef);
    fn CGContextDrawImage(ctx: CGContextRef, rect: CGRect, image: CGImageRef);
    fn CGColorCreateGenericRGB(r: CGFloat, g: CGFloat, b: CGFloat, a: CGFloat) -> CGColorRef;
    fn CGColorRelease(color: CGColorRef);
    fn CGContextSaveGState(ctx: CGContextRef);
    fn CGContextRestoreGState(ctx: CGContextRef);
    fn CGContextSetRGBFillColor(ctx: CGContextRef, r: CGFloat, g: CGFloat, b: CGFloat, a: CGFloat);
    fn CGContextSetRGBStrokeColor(
        ctx: CGContextRef,
        r: CGFloat,
        g: CGFloat,
        b: CGFloat,
        a: CGFloat,
    );
    fn CGContextSetLineWidth(ctx: CGContextRef, width: CGFloat);
    fn CGContextSetLineCap(ctx: CGContextRef, cap: i32);
    fn CGContextSetLineJoin(ctx: CGContextRef, join: i32);
    fn CGContextSetShadowWithColor(
        ctx: CGContextRef,
        offset: CGSize,
        blur: CGFloat,
        color: CGColorRef,
    );
    fn CGContextFillRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextFillEllipseInRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextStrokeEllipseInRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextBeginPath(ctx: CGContextRef);
    fn CGContextMoveToPoint(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGContextAddLineToPoint(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGContextStrokePath(ctx: CGContextRef);
    fn CGContextAddPath(ctx: CGContextRef, path: CGPathRef);
    fn CGContextFillPath(ctx: CGContextRef);
    fn CGContextClipToRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextSetTextPosition(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGPathCreateWithRoundedRect(
        rect: CGRect,
        corner_width: CGFloat,
        corner_height: CGFloat,
        transform: *const c_void,
    ) -> CGPathRef;
    fn CGPathRelease(path: CGPathRef);
}

unsafe fn cf_str(s: &str) -> CFStringRef {
    unsafe {
        CFStringCreateWithBytes(
            ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            false,
        )
    }
}

unsafe fn make_font(name: &str, size: f64) -> CTFontRef {
    unsafe {
        let cf = cf_str(name);
        let f = CTFontCreateWithName(cf, size, ptr::null());
        CFRelease(cf);
        f
    }
}

#[inline]
fn color_to_rgb(c: Color, fallback: Rgb) -> Rgb {
    match c {
        Color::Rgb(r, g, b) => Rgb { r, g, b },
        _ => fallback,
    }
}

#[inline]
fn blend_rgb(fg: Rgb, bg: Rgb, w: f32) -> Rgb {
    let inv = 1.0 - w;
    Rgb {
        r: (fg.r as f32 * w + bg.r as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        g: (fg.g as f32 * w + bg.g as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        b: (fg.b as f32 * w + bg.b as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
    }
}

#[inline]
fn is_dark_bg(bg: Rgb) -> bool {
    (bg.r as u32 * 299 + bg.g as u32 * 587 + bg.b as u32 * 114) < 128_000
}

#[inline]
pub fn rect_contains(r: PxRect, x: f64, y: f64) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

#[derive(Debug, Clone, Copy)]
pub struct GfxTocRowHit {
    pub row_rect: PxRect,
    pub arrow_rect: Option<PxRect>,
    pub visible_idx: usize,
    pub node_idx: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct GfxSettingRowHit {
    pub row_rect: PxRect,
    pub dec_rect: Option<PxRect>,
    pub inc_rect: Option<PxRect>,
    pub item_idx: usize,
}

#[derive(Debug, Default, Clone)]
pub struct GfxUiHitMap {
    pub panel_rect: Option<PxRect>,
    pub toc_tab_rect: Option<PxRect>,
    pub ann_tab_rect: Option<PxRect>,
    pub toc_rows: Vec<GfxTocRowHit>,
    pub ann_rows: Vec<(PxRect, usize)>,
    pub settings_rect: Option<PxRect>,
    pub settings_rows: Vec<GfxSettingRowHit>,
    pub help_rect: Option<PxRect>,
    pub popover_outer: Option<PxRect>,
    pub popover_items: Vec<(PxRect, PopoverHitAction)>,
    pub note_markers: Vec<(PxRect, String)>,
}

impl GfxUiHitMap {
    pub fn clear(&mut self) {
        self.panel_rect = None;
        self.toc_tab_rect = None;
        self.ann_tab_rect = None;
        self.toc_rows.clear();
        self.ann_rows.clear();
        self.settings_rect = None;
        self.settings_rows.clear();
        self.help_rect = None;
        self.popover_outer = None;
        self.popover_items.clear();
        self.note_markers.clear();
    }

    pub fn hit_test_popover(&self, x: f64, y: f64) -> Option<PopoverHitAction> {
        for (r, act) in &self.popover_items {
            if rect_contains(*r, x, y) {
                return Some(act.clone());
            }
        }
        if let Some(outer) = self.popover_outer
            && rect_contains(outer, x, y)
        {
            return Some(PopoverHitAction::InsideBox);
        }
        None
    }

    pub fn hit_test_note_marker(&self, x: f64, y: f64) -> Option<&str> {
        self.note_markers
            .iter()
            .find(|(r, _)| rect_contains(*r, x, y))
            .map(|(_, id)| id.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct GfxTocEntry {
    pub visible_idx: usize,
    pub node_idx: usize,
    pub depth: u8,
    pub has_children: bool,
    pub expanded: bool,
    pub is_active: bool,
    pub is_cursor: bool,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct GfxAnnEntry {
    pub ann_idx: usize,
    pub chapter_heading: Option<String>,
    pub color: HighlightColor,
    pub excerpt: String,
    pub note: String,
    pub stale: bool,
    pub is_cursor: bool,
    pub confirm_delete: bool,
}

#[derive(Debug, Clone)]
pub struct GfxPanelSnapshot {
    pub mode: TocLayoutMode,
    pub active_tab: PanelTab,
    pub focused: bool,
    pub sidebar_width_px: f64,
    pub ann_count: usize,
    pub toc_scroll: usize,
    pub toc_entries: Vec<GfxTocEntry>,
    pub ann_scroll: usize,
    pub ann_entries: Vec<GfxAnnEntry>,
}

#[derive(Debug, Clone)]
pub enum GfxPopoverSnapshot {
    None,
    Selection { show_copy: bool },
    Highlight { ann: Annotation },
    NoteEditor(NoteEditor),
}

#[derive(Debug, Clone)]
pub struct GfxChromeState {
    pub too_small: bool,
    pub header_title: Option<String>,
    pub chrome_faded: bool,
    pub footer_right: String,
    pub notice_toast: Option<(String, ToastAlign)>,
    pub panel: Option<GfxPanelSnapshot>,
    pub help_open: bool,
    pub reading_mode: ReadingMode,
    pub settings_open: bool,
    pub settings_cursor: usize,
    pub is_wide: bool,
    pub popover: GfxPopoverSnapshot,
    pub mode_toast: Option<ReadingMode>,
}

impl GfxChromeState {
    pub fn has_floating_overlay(&self) -> bool {
        self.too_small
            || self.help_open
            || self.settings_open
            || !matches!(self.popover, GfxPopoverSnapshot::None)
            || self.mode_toast.is_some()
            || self
                .panel
                .as_ref()
                .is_some_and(|p| p.mode == TocLayoutMode::Overlay)
    }

    pub fn has_narrow_toc_overlay(&self) -> bool {
        !self.too_small
            && !self.help_open
            && !self.settings_open
            && self
                .panel
                .as_ref()
                .is_some_and(|p| p.mode == TocLayoutMode::Overlay)
    }

    pub fn chrome_signature(&self, settings: &Settings) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        fn mix(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x100000001b3);
            }
        }
        mix(
            &mut h,
            &[
                u8::from(self.too_small),
                u8::from(self.chrome_faded),
                u8::from(self.help_open),
                u8::from(self.settings_open),
                self.settings_cursor as u8,
                u8::from(self.is_wide),
                match self.reading_mode {
                    ReadingMode::Paged => 0,
                    ReadingMode::Scroll => 1,
                },
            ],
        );
        if let Some(t) = &self.header_title {
            mix(&mut h, t.as_bytes());
        }
        mix(&mut h, b"|");
        mix(&mut h, self.footer_right.as_bytes());
        if let Some((txt, align)) = &self.notice_toast {
            mix(
                &mut h,
                &[match align {
                    ToastAlign::Left => 1,
                    ToastAlign::Right => 2,
                }],
            );
            mix(&mut h, txt.as_bytes());
        }
        if let Some(m) = self.mode_toast {
            mix(
                &mut h,
                &[
                    0xAA,
                    match m {
                        ReadingMode::Paged => 1,
                        ReadingMode::Scroll => 2,
                    },
                ],
            );
        }
        if self.settings_open {
            mix(&mut h, settings.gfx_font.as_bytes());
            mix(&mut h, &settings.gfx_font_size.to_le_bytes());
            mix(
                &mut h,
                &[
                    settings.gfx_line_height_tenths,
                    settings.paragraph_spacing,
                    u8::from(settings.first_line_indent),
                    u8::from(settings.justify),
                    u8::from(settings.show_chapter_title),
                    u8::from(settings.auto_copy_on_select),
                    settings.render_mode as u8,
                    settings.columns as u8,
                ],
            );
            mix(&mut h, &settings.content_width.to_le_bytes());
        }
        if let Some(p) = &self.panel {
            mix(
                &mut h,
                &[
                    0xBB,
                    match p.mode {
                        TocLayoutMode::Sidebar => 1,
                        TocLayoutMode::Overlay => 2,
                    },
                    match p.active_tab {
                        PanelTab::Toc => 1,
                        PanelTab::Annotations => 2,
                    },
                    u8::from(p.focused),
                ],
            );
            mix(&mut h, &p.ann_count.to_le_bytes());
            mix(&mut h, &p.toc_scroll.to_le_bytes());
            mix(&mut h, &p.ann_scroll.to_le_bytes());
            for e in &p.toc_entries {
                mix(&mut h, &e.node_idx.to_le_bytes());
                mix(
                    &mut h,
                    &[
                        u8::from(e.expanded),
                        u8::from(e.is_active),
                        u8::from(e.is_cursor),
                    ],
                );
            }
            for a in &p.ann_entries {
                mix(&mut h, &a.ann_idx.to_le_bytes());
                mix(
                    &mut h,
                    &[
                        a.color.index() as u8,
                        u8::from(a.is_cursor),
                        u8::from(a.confirm_delete),
                    ],
                );
                mix(&mut h, a.note.as_bytes());
            }
        }
        match &self.popover {
            GfxPopoverSnapshot::None => mix(&mut h, &[0xCC, 0]),
            GfxPopoverSnapshot::Selection { show_copy } => {
                mix(&mut h, &[0xCC, 1, u8::from(*show_copy)]);
            }
            GfxPopoverSnapshot::Highlight { ann } => {
                mix(&mut h, &[0xCC, 2, ann.color.index() as u8]);
                mix(&mut h, ann.id.as_bytes());
                mix(&mut h, ann.note.as_bytes());
            }
            GfxPopoverSnapshot::NoteEditor(ed) => {
                mix(&mut h, &[0xCC, 3]);
                mix(&mut h, ed.text.as_bytes());
                mix(&mut h, &ed.cursor_byte.to_le_bytes());
            }
        }
        h
    }
}

struct OwnedChromeLine(CTLineRef);

impl Drop for OwnedChromeLine {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct CachedShadowCard {
    cg_img: CGImageRef,
    pad_x: f64,
    pad_bot: f64,
    img_w: f64,
    img_h: f64,
}

impl Drop for CachedShadowCard {
    fn drop(&mut self) {
        if !self.cg_img.is_null() {
            unsafe { CGImageRelease(self.cg_img) };
        }
    }
}

type ShadowCacheKey = (u32, u32, u32, u8, u8, u8);
type ChromeLineMap = HashMap<String, (OwnedChromeLine, f64)>;

pub struct ChromeRenderer {
    pub scale: f64,
    pub fg: Rgb,
    pub bg: Rgb,
    pub palette: Palette,
    pub surface_rgb: Rgb,
    pub elevated_rgb: Rgb,
    pub cursor_rgb: Rgb,
    pub muted_rgb: Rgb,
    pub faint_rgb: Rgb,
    cs: CGColorSpaceRef,
    font_header: CTFontRef,
    font_header_ascent: f64,
    font_header_descent: f64,
    font_ui: CTFontRef,
    font_ui_ascent: f64,
    font_ui_descent: f64,
    font_ui_med: CTFontRef,
    font_ui_med_ascent: f64,
    font_small: CTFontRef,
    font_small_ascent: f64,
    font_key: CTFontRef,
    font_key_ascent: f64,
    col_fg: CGColorRef,
    col_muted: CGColorRef,
    col_faint: CGColorRef,
    col_shadow: CGColorRef,
    attrs_cache: [(CTFontRef, CGColorRef, CFDictionaryRef); 12],
    shadow_cache: RefCell<HashMap<ShadowCacheKey, CachedShadowCard>>,
    line_cache: RefCell<HashMap<(usize, usize), ChromeLineMap>>,
    line_cache_total: std::cell::Cell<usize>,
    trunc_cache: RefCell<HashMap<(usize, u32), HashMap<String, String>>>,
    trunc_cache_total: std::cell::Cell<usize>,
}

unsafe fn make_chrome_dict(font: CTFontRef, color: CGColorRef) -> CFDictionaryRef {
    unsafe {
        let keys = [
            kCTFontAttributeName as CFTypeRef,
            kCTForegroundColorAttributeName as CFTypeRef,
        ];
        let vals = [font as CFTypeRef, color as CFTypeRef];
        CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            2,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    }
}

impl ChromeRenderer {
    pub fn new(scale: f64, fg: Rgb, bg: Rgb, palette: Palette) -> Self {
        let scale = scale.clamp(0.75, 3.5);
        let surface_rgb = color_to_rgb(palette.surface_bg, blend_rgb(fg, bg, 0.06));
        let elevated_rgb = color_to_rgb(palette.surface_elevated_bg, blend_rgb(fg, bg, 0.09));
        let cursor_rgb = color_to_rgb(palette.toc_cursor_bg, blend_rgb(fg, bg, 0.15));
        let muted_rgb = color_to_rgb(palette.muted_fg, blend_rgb(fg, bg, 0.50));
        let faint_rgb = color_to_rgb(palette.faint_fg, blend_rgb(fg, bg, 0.30));

        unsafe {
            let cs = CGColorSpaceCreateDeviceRGB();
            let font_header = make_font("PingFangSC-Regular", 12.0 * scale);
            let font_header_ascent = CTFontGetAscent(font_header);
            let font_header_descent = CTFontGetDescent(font_header);

            let font_ui = make_font("PingFangSC-Regular", 13.0 * scale);
            let font_ui_ascent = CTFontGetAscent(font_ui);
            let font_ui_descent = CTFontGetDescent(font_ui);

            let font_ui_med = make_font("PingFangSC-Medium", 13.0 * scale);
            let font_ui_med_ascent = CTFontGetAscent(font_ui_med);

            let font_small = make_font("PingFangSC-Regular", 11.5 * scale);
            let font_small_ascent = CTFontGetAscent(font_small);

            let font_key = make_font("Menlo-Regular", 12.0 * scale);
            let font_key_ascent = CTFontGetAscent(font_key);

            let col_fg = CGColorCreateGenericRGB(
                fg.r as f64 / 255.0,
                fg.g as f64 / 255.0,
                fg.b as f64 / 255.0,
                1.0,
            );
            let col_muted = CGColorCreateGenericRGB(
                muted_rgb.r as f64 / 255.0,
                muted_rgb.g as f64 / 255.0,
                muted_rgb.b as f64 / 255.0,
                1.0,
            );
            let col_faint = CGColorCreateGenericRGB(
                faint_rgb.r as f64 / 255.0,
                faint_rgb.g as f64 / 255.0,
                faint_rgb.b as f64 / 255.0,
                1.0,
            );
            let shadow_alpha = if is_dark_bg(bg) { 0.44 } else { 0.16 };
            let col_shadow = CGColorCreateGenericRGB(0.0, 0.0, 0.0, shadow_alpha);

            let attrs_cache = [
                (font_header, col_fg, make_chrome_dict(font_header, col_fg)),
                (
                    font_header,
                    col_muted,
                    make_chrome_dict(font_header, col_muted),
                ),
                (
                    font_header,
                    col_faint,
                    make_chrome_dict(font_header, col_faint),
                ),
                (font_ui, col_fg, make_chrome_dict(font_ui, col_fg)),
                (font_ui, col_muted, make_chrome_dict(font_ui, col_muted)),
                (font_ui, col_faint, make_chrome_dict(font_ui, col_faint)),
                (font_ui_med, col_fg, make_chrome_dict(font_ui_med, col_fg)),
                (
                    font_ui_med,
                    col_muted,
                    make_chrome_dict(font_ui_med, col_muted),
                ),
                (font_small, col_fg, make_chrome_dict(font_small, col_fg)),
                (
                    font_small,
                    col_muted,
                    make_chrome_dict(font_small, col_muted),
                ),
                (
                    font_small,
                    col_faint,
                    make_chrome_dict(font_small, col_faint),
                ),
                (font_key, col_fg, make_chrome_dict(font_key, col_fg)),
            ];

            Self {
                scale,
                fg,
                bg,
                palette,
                surface_rgb,
                elevated_rgb,
                cursor_rgb,
                muted_rgb,
                faint_rgb,
                cs,
                font_header,
                font_header_ascent,
                font_header_descent,
                font_ui,
                font_ui_ascent,
                font_ui_descent,
                font_ui_med,
                font_ui_med_ascent,
                font_small,
                font_small_ascent,
                font_key,
                font_key_ascent,
                col_fg,
                col_muted,
                col_faint,
                col_shadow,
                attrs_cache,
                shadow_cache: RefCell::new(HashMap::with_capacity(8)),
                line_cache: RefCell::new(HashMap::with_capacity(12)),
                line_cache_total: std::cell::Cell::new(0),
                trunc_cache: RefCell::new(HashMap::with_capacity(8)),
                trunc_cache_total: std::cell::Cell::new(0),
            }
        }
    }

    #[inline]
    fn cached_attrs(&self, font: CTFontRef, color: CGColorRef) -> Option<CFDictionaryRef> {
        for &(f, c, d) in &self.attrs_cache {
            if f == font && c == color {
                return Some(d);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn floating_overlay_bounds(
        &self,
        full_w: f64,
        full_h: f64,
        header_h: f64,
        footer_h: f64,
        chrome: &GfxChromeState,
        selection_anchor_px: Option<PxRect>,
        active_hl_anchor_px: Option<PxRect>,
    ) -> Option<PxRect> {
        if chrome.too_small || chrome.has_narrow_toc_overlay() {
            return None;
        }
        let s = self.scale;
        let sidebar_w = chrome
            .panel
            .as_ref()
            .filter(|p| p.mode == TocLayoutMode::Sidebar)
            .map(|p| p.sidebar_width_px)
            .unwrap_or(0.0);

        let mut union_rect: Option<PxRect> = None;
        let mut expand = |r: PxRect| match &mut union_rect {
            Some(u) => {
                u.left = u.left.min(r.left);
                u.top = u.top.min(r.top);
                u.right = u.right.max(r.right);
                u.bottom = u.bottom.max(r.bottom);
            }
            None => union_rect = Some(r),
        };

        if !chrome.help_open && !chrome.settings_open {
            match &chrome.popover {
                GfxPopoverSnapshot::None => {}
                GfxPopoverSnapshot::Selection { show_copy } => {
                    if let Some(anchor) = selection_anchor_px {
                        let pill_h = 36.0 * s;
                        let pad_x = 14.0 * s;
                        let dot_step = 26.0 * s;
                        let sep_w = 14.0 * s;
                        let icon_step = 28.0 * s;
                        let icons = if *show_copy { 2 } else { 1 };
                        let pill_w =
                            pad_x * 2.0 + 4.0 * dot_step + sep_w + icons as f64 * icon_step
                                - 4.0 * s;
                        expand(place_floating_rect(
                            anchor,
                            pill_w,
                            pill_h,
                            full_w,
                            full_h,
                            header_h,
                            footer_h,
                            sidebar_w,
                            5.5 * s,
                            12.0 * s,
                        ));
                    }
                }
                GfxPopoverSnapshot::Highlight { ann } => {
                    if let Some(anchor) = active_hl_anchor_px {
                        let bar_h = 36.0 * s;
                        let pad_x = 14.0 * s;
                        let dot_step = 26.0 * s;
                        let sep_w = 14.0 * s;
                        let icon_step = 28.0 * s;
                        let base_w =
                            pad_x * 2.0 + 4.0 * dot_step + sep_w + 2.0 * icon_step - 4.0 * s;
                        let note_trimmed = ann.note.trim();
                        let max_card_w = (320.0 * s).min(full_w - sidebar_w - 24.0 * s).max(base_w);
                        let (card_w, card_h) = if note_trimmed.is_empty() {
                            (base_w, bar_h)
                        } else {
                            let note_line_h = 20.0 * s;
                            (max_card_w, bar_h + 6.0 * s + 3.0 * note_line_h + 12.0 * s)
                        };
                        expand(place_floating_rect(
                            anchor,
                            card_w,
                            card_h,
                            full_w,
                            full_h,
                            header_h,
                            footer_h,
                            sidebar_w,
                            5.5 * s,
                            12.0 * s,
                        ));
                    }
                }
                GfxPopoverSnapshot::NoteEditor(_) => {
                    let avail_w = (full_w - sidebar_w).max(200.0 * s);
                    let card_w = (440.0 * s).min(avail_w - 32.0 * s).max(220.0 * s);
                    let pad_y = 16.0 * s;
                    let line_h = 22.0 * s;
                    let card_h = pad_y * 2.0 + 22.0 * s + 12.0 * s + 4.0 * line_h;
                    let left = sidebar_w + (avail_w - card_w) * 0.5;
                    let top = (full_h - card_h) * 0.5;
                    expand(PxRect {
                        left,
                        top,
                        right: left + card_w,
                        bottom: top + card_h,
                    });
                }
            }
            if chrome.mode_toast.is_some() {
                let pill_w = 120.0 * s;
                let pill_h = 38.0 * s;
                let avail_w = (full_w - sidebar_w).max(pill_w);
                let left = sidebar_w + (avail_w - pill_w) * 0.5;
                let top = (full_h - pill_h) * 0.5;
                expand(PxRect {
                    left,
                    top,
                    right: left + pill_w,
                    bottom: top + pill_h,
                });
            }
        }

        if chrome.settings_open {
            let items = visible_setting_items(true);
            let row_h = 28.0 * s;
            let pad_y = 16.0 * s;
            let spacer_h = 10.0 * s;
            let card_w = (284.0 * s).min(full_w - 24.0 * s).max(200.0 * s);
            let card_h =
                (pad_y * 2.0 + items.len() as f64 * row_h + spacer_h).min(full_h - 24.0 * s);
            let left = if chrome.is_wide {
                (full_w - card_w - 24.0 * s).max(12.0 * s)
            } else {
                (full_w - card_w) * 0.5
            };
            let top = (full_h - card_h) * 0.5;
            expand(PxRect {
                left,
                top,
                right: left + card_w,
                bottom: top + card_h,
            });
        }

        if chrome.help_open {
            let two_col = full_w >= 340.0 * s;
            let card_w = if two_col {
                (336.0 * s).min(full_w - 24.0 * s)
            } else {
                (184.0 * s).min(full_w - 24.0 * s)
            };
            let row_h = 28.0 * s;
            let pad_y = 18.0 * s;
            let rows_count = if two_col { 4 } else { 8 };
            let card_h = (pad_y * 2.0 + rows_count as f64 * row_h).min(full_h - 16.0 * s);
            let left = (full_w - card_w) * 0.5;
            let top = (full_h - card_h) * 0.5;
            expand(PxRect {
                left,
                top,
                right: left + card_w,
                bottom: top + card_h,
            });
        }

        union_rect.map(|r| PxRect {
            left: (r.left - 26.0 * s).max(0.0),
            top: (r.top - 22.0 * s).max(0.0),
            right: (r.right + 26.0 * s).min(full_w),
            bottom: (r.bottom + 32.0 * s).min(full_h),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn paint_floating_overlay_only(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        header_h: f64,
        footer_h: f64,
        chrome: &GfxChromeState,
        settings: &Settings,
        selection_anchor_px: Option<PxRect>,
        active_hl_anchor_px: Option<PxRect>,
        hits: &mut GfxUiHitMap,
    ) {
        let sidebar_w = chrome
            .panel
            .as_ref()
            .filter(|p| p.mode == TocLayoutMode::Sidebar)
            .map(|p| p.sidebar_width_px)
            .unwrap_or(0.0);

        unsafe {
            if !chrome.help_open && !chrome.settings_open {
                match &chrome.popover {
                    GfxPopoverSnapshot::None => {}
                    GfxPopoverSnapshot::Selection { show_copy } => {
                        if let Some(anchor) = selection_anchor_px {
                            self.draw_selection_pill(
                                ctx, full_w, full_h, header_h, footer_h, anchor, sidebar_w,
                                *show_copy, hits,
                            );
                        }
                    }
                    GfxPopoverSnapshot::Highlight { ann } => {
                        if let Some(anchor) = active_hl_anchor_px {
                            self.draw_highlight_pill(
                                ctx, full_w, full_h, header_h, footer_h, anchor, sidebar_w, ann,
                                hits,
                            );
                        }
                    }
                    GfxPopoverSnapshot::NoteEditor(ed) => {
                        self.draw_note_editor(ctx, full_w, full_h, sidebar_w, ed, hits);
                    }
                }
                if let Some(mode) = chrome.mode_toast {
                    self.draw_mode_toast(ctx, full_w, full_h, sidebar_w, mode);
                }
            }

            if chrome.settings_open {
                self.draw_settings_panel(
                    ctx,
                    full_w,
                    full_h,
                    chrome.is_wide,
                    settings,
                    chrome.settings_cursor,
                    hits,
                );
            }

            if chrome.help_open {
                self.draw_help_card(ctx, full_w, full_h, chrome.reading_mode, hits);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn paint_all_chrome(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        header_h: f64,
        footer_h: f64,
        body_area_left: f64,
        body_area_w: f64,
        chrome: &GfxChromeState,
        settings: &Settings,
        selection_anchor_px: Option<PxRect>,
        active_hl_anchor_px: Option<PxRect>,
        hits: &mut GfxUiHitMap,
    ) {
        unsafe {
            if chrome.too_small {
                self.draw_too_small(ctx, full_w, full_h);
                return;
            }

            if chrome.has_narrow_toc_overlay() {
                if let Some(panel) = &chrome.panel {
                    self.draw_panel(ctx, full_w, full_h, panel, hits);
                }
                if let Some((txt, align)) = &chrome.notice_toast {
                    self.draw_footer_bar(
                        ctx,
                        full_w,
                        full_h,
                        footer_h,
                        0.0,
                        "",
                        chrome.chrome_faded,
                        Some((txt.as_str(), *align)),
                    );
                }
                return;
            }

            if let Some(title) = &chrome.header_title {
                self.draw_header_bar(
                    ctx,
                    full_h,
                    header_h,
                    body_area_left,
                    body_area_w,
                    title,
                    chrome.chrome_faded,
                );
            }

            let sidebar_w = chrome
                .panel
                .as_ref()
                .filter(|p| p.mode == TocLayoutMode::Sidebar)
                .map(|p| p.sidebar_width_px)
                .unwrap_or(0.0);
            self.draw_footer_bar(
                ctx,
                full_w,
                full_h,
                footer_h,
                sidebar_w,
                &chrome.footer_right,
                chrome.chrome_faded,
                chrome.notice_toast.as_ref().map(|(s, a)| (s.as_str(), *a)),
            );

            if let Some(panel) = &chrome.panel
                && panel.mode == TocLayoutMode::Sidebar
            {
                self.draw_panel(ctx, full_w, full_h, panel, hits);
            }

            if !chrome.help_open && !chrome.settings_open {
                match &chrome.popover {
                    GfxPopoverSnapshot::None => {}
                    GfxPopoverSnapshot::Selection { show_copy } => {
                        if let Some(anchor) = selection_anchor_px {
                            self.draw_selection_pill(
                                ctx, full_w, full_h, header_h, footer_h, anchor, sidebar_w,
                                *show_copy, hits,
                            );
                        }
                    }
                    GfxPopoverSnapshot::Highlight { ann } => {
                        if let Some(anchor) = active_hl_anchor_px {
                            self.draw_highlight_pill(
                                ctx, full_w, full_h, header_h, footer_h, anchor, sidebar_w, ann,
                                hits,
                            );
                        }
                    }
                    GfxPopoverSnapshot::NoteEditor(ed) => {
                        self.draw_note_editor(ctx, full_w, full_h, sidebar_w, ed, hits);
                    }
                }
                if let Some(mode) = chrome.mode_toast {
                    self.draw_mode_toast(ctx, full_w, full_h, sidebar_w, mode);
                }
            }

            if chrome.settings_open {
                self.draw_settings_panel(
                    ctx,
                    full_w,
                    full_h,
                    chrome.is_wide,
                    settings,
                    chrome.settings_cursor,
                    hits,
                );
            }

            if chrome.help_open {
                self.draw_help_card(ctx, full_w, full_h, chrome.reading_mode, hits);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn draw_header_bar(
        &self,
        ctx: *mut c_void,
        canvas_h: f64,
        header_h: f64,
        area_left: f64,
        area_w: f64,
        title: &str,
        faded: bool,
    ) {
        if title.is_empty() || area_w < 30.0 {
            return;
        }
        unsafe {
            let color = if faded && self.palette.has_osc_colors {
                self.col_faint
            } else {
                self.col_muted
            };
            let max_w = (area_w - 24.0 * self.scale).max(24.0);
            let fitted = self.truncate_text(title, self.font_header, max_w);
            let tw = self.measure_text(&fitted, self.font_header);
            let tx = area_left + ((area_w - tw) * 0.5).max(0.0);
            let text_h = self.font_header_ascent + self.font_header_descent;
            let y_top = ((header_h - text_h) * 0.55).max(4.0 * self.scale);
            let baseline = canvas_h - (y_top + self.font_header_ascent);
            self.draw_text(ctx, &fitted, self.font_header, color, tx, baseline);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn draw_footer_bar(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        canvas_h: f64,
        footer_h: f64,
        min_left_x: f64,
        right_label: &str,
        faded: bool,
        notice: Option<(&str, ToastAlign)>,
    ) {
        unsafe {
            let text_h = self.font_header_ascent + self.font_header_descent;
            let y_top = canvas_h - footer_h + ((footer_h - text_h) * 0.45).max(2.0 * self.scale);
            let baseline = canvas_h - (y_top + self.font_header_ascent);
            let pad_x = 18.0 * self.scale;

            let right_color = if faded && self.palette.has_osc_colors {
                self.col_faint
            } else {
                self.col_muted
            };

            let mut right_start = full_w - pad_x;
            if let Some((txt, ToastAlign::Right)) = notice {
                let fitted = self.truncate_text(
                    txt,
                    self.font_header,
                    (full_w - min_left_x - pad_x * 2.0).max(40.0),
                );
                let tw = self.measure_text(&fitted, self.font_header);
                let tx = (full_w - pad_x - tw).max(min_left_x + pad_x);
                self.draw_text(ctx, &fitted, self.font_header, self.col_muted, tx, baseline);
                return;
            }

            if !right_label.is_empty() {
                let tw = self.measure_text(right_label, self.font_header);
                let tx = (full_w - pad_x - tw).max(pad_x);
                self.draw_text(
                    ctx,
                    right_label,
                    self.font_header,
                    right_color,
                    tx,
                    baseline,
                );
                right_start = tx - 16.0 * self.scale;
            }

            if let Some((txt, ToastAlign::Left)) = notice {
                let lx = min_left_x + pad_x;
                let max_w = (right_start - lx).max(40.0);
                let fitted = self.truncate_text(txt, self.font_header, max_w);
                self.draw_text(ctx, &fitted, self.font_header, self.col_muted, lx, baseline);
            }
        }
    }

    pub(crate) unsafe fn draw_panel(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        panel: &GfxPanelSnapshot,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let is_overlay = panel.mode == TocLayoutMode::Overlay;
        let rect = if is_overlay {
            let w = (380.0 * s).min(full_w - 32.0 * s).max(180.0 * s);
            let h = (full_h - 48.0 * s).max(160.0 * s).min(full_h - 16.0 * s);
            PxRect {
                left: (full_w - w) * 0.5,
                top: (full_h - h) * 0.5,
                right: (full_w + w) * 0.5,
                bottom: (full_h + h) * 0.5,
            }
        } else {
            PxRect {
                left: 0.0,
                top: 0.0,
                right: panel.sidebar_width_px.min(full_w * 0.45),
                bottom: full_h,
            }
        };
        hits.panel_rect = Some(rect);

        unsafe {
            let panel_w = rect.right - rect.left;
            let panel_h = rect.bottom - rect.top;
            if is_overlay {
                self.fill_rounded_rect_shadow(
                    ctx,
                    rect.left,
                    full_h - rect.bottom,
                    panel_w,
                    panel_h,
                    10.0 * s,
                    self.elevated_rgb,
                );
            } else {
                self.fill_rect(
                    ctx,
                    rect.left,
                    full_h - rect.bottom,
                    panel_w,
                    panel_h,
                    self.surface_rgb,
                );
            }

            CGContextSaveGState(ctx);
            CGContextClipToRect(
                ctx,
                CGRect {
                    x: rect.left,
                    y: full_h - rect.bottom,
                    w: panel_w,
                    h: panel_h,
                },
            );

            let pad_x = 18.0 * s;
            let tab_y = rect.top + 18.0 * s;
            let tab_baseline = full_h - (tab_y + self.font_ui_med_ascent);

            let toc_font = if panel.active_tab == PanelTab::Toc {
                self.font_ui_med
            } else {
                self.font_ui
            };
            let toc_col = if panel.active_tab == PanelTab::Toc {
                self.col_fg
            } else {
                self.col_muted
            };
            let toc_w = self.measure_text("Contents", toc_font);
            let toc_x = rect.left + pad_x;
            self.draw_text(ctx, "Contents", toc_font, toc_col, toc_x, tab_baseline);
            hits.toc_tab_rect = Some(PxRect {
                left: toc_x - 6.0 * s,
                top: tab_y - 6.0 * s,
                right: toc_x + toc_w + 6.0 * s,
                bottom: tab_y + 22.0 * s,
            });

            let ann_label = if panel.ann_count > 0 {
                format!("Notes {}", panel.ann_count)
            } else {
                "Notes".to_string()
            };
            let ann_font = if panel.active_tab == PanelTab::Annotations {
                self.font_ui_med
            } else {
                self.font_ui
            };
            let ann_col = if panel.active_tab == PanelTab::Annotations {
                self.col_fg
            } else {
                self.col_muted
            };
            let ann_x = toc_x + toc_w + 20.0 * s;
            let ann_w = self.measure_text(&ann_label, ann_font);
            self.draw_text(ctx, &ann_label, ann_font, ann_col, ann_x, tab_baseline);
            hits.ann_tab_rect = Some(PxRect {
                left: ann_x - 6.0 * s,
                top: tab_y - 6.0 * s,
                right: ann_x + ann_w + 6.0 * s,
                bottom: tab_y + 22.0 * s,
            });

            let list_top = tab_y + 34.0 * s;
            let list_bottom = rect.bottom - 14.0 * s;

            match panel.active_tab {
                PanelTab::Toc => {
                    self.draw_toc_list(ctx, full_h, rect, list_top, list_bottom, panel, hits);
                }
                PanelTab::Annotations => {
                    self.draw_ann_list(ctx, full_h, rect, list_top, list_bottom, panel, hits);
                }
            }

            CGContextRestoreGState(ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_toc_list(
        &self,
        ctx: *mut c_void,
        full_h: f64,
        rect: PxRect,
        list_top: f64,
        list_bottom: f64,
        panel: &GfxPanelSnapshot,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let row_h = 28.0 * s;
        let text_h = self.font_ui_ascent + self.font_ui_descent;
        let is_overlay = panel.mode == TocLayoutMode::Overlay;
        let pad_x = if is_overlay { 22.0 * s } else { 16.0 * s };
        let mut y = list_top;

        unsafe {
            for entry in panel.toc_entries.iter().skip(panel.toc_scroll) {
                if y + row_h * 0.7 > list_bottom {
                    break;
                }
                let row_rect = PxRect {
                    left: rect.left + 8.0 * s,
                    top: y,
                    right: rect.right - 8.0 * s,
                    bottom: y + row_h,
                };

                if panel.focused && entry.is_cursor {
                    self.fill_rounded_rect(
                        ctx,
                        row_rect.left,
                        full_h - row_rect.bottom,
                        row_rect.right - row_rect.left,
                        row_h,
                        6.0 * s,
                        self.cursor_rgb,
                    );
                }

                if entry.is_active {
                    let bar_h = 15.0 * s;
                    let bar_y = y + (row_h - bar_h) * 0.5;
                    let bar_x = if is_overlay {
                        rect.left + 13.0 * s
                    } else {
                        rect.left + 3.0 * s
                    };
                    self.fill_rounded_rect(
                        ctx,
                        bar_x,
                        full_h - (bar_y + bar_h),
                        3.0 * s,
                        bar_h,
                        1.5 * s,
                        self.fg,
                    );
                }

                let indent = (entry.depth.min(4) as f64) * 14.0 * s;
                let chevron_x = rect.left + pad_x + indent;
                let mut arrow_rect = None;
                if entry.has_children {
                    let cy = full_h - (y + row_h * 0.5);
                    let ch_col = if entry.is_active || (panel.focused && entry.is_cursor) {
                        self.fg
                    } else {
                        self.muted_rgb
                    };
                    self.stroke_chevron(
                        ctx,
                        chevron_x + 4.0 * s,
                        cy,
                        3.6 * s,
                        entry.expanded,
                        ch_col,
                    );
                    arrow_rect = Some(PxRect {
                        left: chevron_x - 6.0 * s,
                        top: y,
                        right: chevron_x + 16.0 * s,
                        bottom: y + row_h,
                    });
                }

                let tx = chevron_x + 16.0 * s;
                let max_tw = (rect.right - 14.0 * s - tx).max(24.0);
                let font = if entry.is_active {
                    self.font_ui_med
                } else {
                    self.font_ui
                };
                let color = if entry.is_active || (panel.focused && entry.is_cursor) {
                    self.col_fg
                } else {
                    self.col_muted
                };
                let fitted = self.truncate_text(&entry.title, font, max_tw);
                let baseline = full_h - (y + (row_h - text_h) * 0.5 + self.font_ui_ascent);
                self.draw_text(ctx, &fitted, font, color, tx, baseline);

                hits.toc_rows.push(GfxTocRowHit {
                    row_rect,
                    arrow_rect,
                    visible_idx: entry.visible_idx,
                    node_idx: entry.node_idx,
                });
                y += row_h;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_ann_list(
        &self,
        ctx: *mut c_void,
        full_h: f64,
        rect: PxRect,
        list_top: f64,
        list_bottom: f64,
        panel: &GfxPanelSnapshot,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let pad_x = 18.0 * s;
        let mut y = list_top;

        unsafe {
            if panel.ann_entries.is_empty() {
                let baseline = full_h - (y + self.font_ui_ascent + 4.0 * s);
                self.draw_text(
                    ctx,
                    "No annotations",
                    self.font_ui,
                    self.col_muted,
                    rect.left + pad_x,
                    baseline,
                );
                return;
            }

            for entry in panel.ann_entries.iter().skip(panel.ann_scroll) {
                if y + 24.0 * s > list_bottom {
                    break;
                }
                if let Some(ch_title) = &entry.chapter_heading {
                    if y > list_top + 2.0 {
                        y += 6.0 * s;
                    }
                    let max_cw = (rect.right - rect.left - pad_x * 2.0).max(40.0);
                    let fitted = self.truncate_text(ch_title, self.font_small, max_cw);
                    let bl = full_h - (y + self.font_small_ascent + 2.0 * s);
                    self.draw_text(
                        ctx,
                        &fitted,
                        self.font_small,
                        self.col_faint,
                        rect.left + pad_x,
                        bl,
                    );
                    y += 22.0 * s;
                }

                let has_note = !entry.note.is_empty() || entry.confirm_delete;
                let card_h = if has_note { 48.0 * s } else { 28.0 * s };
                if y + card_h * 0.6 > list_bottom {
                    break;
                }

                let card_rect = PxRect {
                    left: rect.left + 8.0 * s,
                    top: y,
                    right: rect.right - 8.0 * s,
                    bottom: y + card_h,
                };
                if panel.focused && entry.is_cursor {
                    self.fill_rounded_rect(
                        ctx,
                        card_rect.left,
                        full_h - card_rect.bottom,
                        card_rect.right - card_rect.left,
                        card_h,
                        6.0 * s,
                        self.cursor_rgb,
                    );
                }

                let bar_rgb = if entry.stale {
                    self.faint_rgb
                } else {
                    self.highlight_dot_rgb(entry.color)
                };
                let bar_pad = 6.0 * s;
                self.fill_rounded_rect(
                    ctx,
                    rect.left + 16.0 * s,
                    full_h - (y + card_h - bar_pad),
                    3.0 * s,
                    (card_h - bar_pad * 2.0).max(10.0 * s),
                    1.5 * s,
                    bar_rgb,
                );

                let tx = rect.left + 26.0 * s;
                let max_tw = (rect.right - 14.0 * s - tx).max(24.0);
                let ex_col = if entry.stale {
                    self.col_faint
                } else {
                    self.col_fg
                };
                let fitted_ex = self.truncate_text(&entry.excerpt, self.font_ui, max_tw);
                let ex_bl = full_h - (y + 5.0 * s + self.font_ui_ascent);
                self.draw_text(ctx, &fitted_ex, self.font_ui, ex_col, tx, ex_bl);

                if entry.confirm_delete {
                    let del_bl = full_h - (y + 26.0 * s + self.font_small_ascent);
                    self.draw_text(
                        ctx,
                        "Press d to delete",
                        self.font_small,
                        self.col_muted,
                        tx,
                        del_bl,
                    );
                } else if !entry.note.is_empty() {
                    let fitted_n = self.truncate_text(&entry.note, self.font_small, max_tw);
                    let n_bl = full_h - (y + 26.0 * s + self.font_small_ascent);
                    self.draw_text(ctx, &fitted_n, self.font_small, self.col_muted, tx, n_bl);
                }

                hits.ann_rows.push((card_rect, entry.ann_idx));
                y += card_h + 4.0 * s;
            }
        }
    }

    pub(crate) unsafe fn draw_help_card(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        active_mode: ReadingMode,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let items = HelpState::entries(active_mode);
        let two_col = full_w >= 340.0 * s;
        let card_w = if two_col {
            (336.0 * s).min(full_w - 24.0 * s)
        } else {
            (184.0 * s).min(full_w - 24.0 * s)
        };
        let row_h = 28.0 * s;
        let pad_y = 18.0 * s;
        let pad_x = 26.0 * s;
        let rows_count = if two_col { 4 } else { 8 };
        let card_h = (pad_y * 2.0 + rows_count as f64 * row_h).min(full_h - 16.0 * s);

        let left = (full_w - card_w) * 0.5;
        let top = (full_h - card_h) * 0.5;
        let rect = PxRect {
            left,
            top,
            right: left + card_w,
            bottom: top + card_h,
        };
        hits.help_rect = Some(rect);

        unsafe {
            self.fill_rounded_rect_shadow(
                ctx,
                left,
                full_h - rect.bottom,
                card_w,
                card_h,
                10.0 * s,
                self.elevated_rgb,
            );

            let text_h = self.font_ui_ascent + self.font_ui_descent;
            if two_col {
                let col_w = (card_w - pad_x * 2.0 - 28.0 * s) * 0.5;
                let left_kx = left + pad_x;
                let left_dx = left_kx + 56.0 * s;
                let right_kx = left + pad_x + col_w + 28.0 * s;
                let right_dx = right_kx + 50.0 * s;

                for r in 0..4 {
                    let y = top + pad_y + r as f64 * row_h;
                    let bl_ui = full_h - (y + (row_h - text_h) * 0.5 + self.font_ui_ascent);
                    let bl_key = full_h - (y + (row_h - text_h) * 0.5 + self.font_key_ascent);
                    let (lk, ld) = items[r * 2];
                    let (rk, rd) = items[r * 2 + 1];

                    let l_is_ascii = lk.is_ascii();
                    let r_is_ascii = rk.is_ascii();
                    self.draw_text(
                        ctx,
                        lk,
                        if l_is_ascii {
                            self.font_key
                        } else {
                            self.font_ui_med
                        },
                        self.col_fg,
                        left_kx,
                        if l_is_ascii { bl_key } else { bl_ui },
                    );
                    self.draw_text(ctx, ld, self.font_ui, self.col_muted, left_dx, bl_ui);
                    self.draw_text(
                        ctx,
                        rk,
                        if r_is_ascii {
                            self.font_key
                        } else {
                            self.font_ui_med
                        },
                        self.col_fg,
                        right_kx,
                        if r_is_ascii { bl_key } else { bl_ui },
                    );
                    self.draw_text(ctx, rd, self.font_ui, self.col_muted, right_dx, bl_ui);
                }
            } else {
                let kx = left + pad_x;
                let dx = kx + 56.0 * s;
                for (i, (k, d)) in items.iter().enumerate() {
                    let y = top + pad_y + i as f64 * row_h;
                    if y + row_h > rect.bottom {
                        break;
                    }
                    let bl_ui = full_h - (y + (row_h - text_h) * 0.5 + self.font_ui_ascent);
                    self.draw_text(ctx, k, self.font_ui_med, self.col_fg, kx, bl_ui);
                    self.draw_text(ctx, d, self.font_ui, self.col_muted, dx, bl_ui);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn draw_settings_panel(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        is_wide: bool,
        settings: &Settings,
        cursor: usize,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let items = visible_setting_items(true);
        let row_h = 28.0 * s;
        let pad_y = 16.0 * s;
        let pad_x = 20.0 * s;
        let spacer_h = 10.0 * s;

        let card_w = (284.0 * s).min(full_w - 24.0 * s).max(200.0 * s);
        let card_h = (pad_y * 2.0 + items.len() as f64 * row_h + spacer_h).min(full_h - 24.0 * s);
        let left = if is_wide {
            (full_w - card_w - 24.0 * s).max(12.0 * s)
        } else {
            (full_w - card_w) * 0.5
        };
        let top = (full_h - card_h) * 0.5;
        let rect = PxRect {
            left,
            top,
            right: left + card_w,
            bottom: top + card_h,
        };
        hits.settings_rect = Some(rect);

        unsafe {
            self.fill_rounded_rect_shadow(
                ctx,
                left,
                full_h - rect.bottom,
                card_w,
                card_h,
                10.0 * s,
                self.elevated_rgb,
            );

            let text_h = self.font_ui_ascent + self.font_ui_descent;
            let mut y = top + pad_y;
            let right_edge = rect.right - pad_x;
            let ctrl_left = rect.right - 152.0 * s;

            for (idx, &item) in items.iter().enumerate() {
                if item == SettingItem::ResetDefaults {
                    y += spacer_h;
                }
                if y + row_h > rect.bottom - 6.0 * s {
                    break;
                }
                let is_cur = idx == cursor;
                let row_rect = PxRect {
                    left: left + 8.0 * s,
                    top: y,
                    right: rect.right - 8.0 * s,
                    bottom: y + row_h,
                };

                if is_cur {
                    self.fill_rounded_rect(
                        ctx,
                        row_rect.left,
                        full_h - row_rect.bottom,
                        row_rect.right - row_rect.left,
                        row_h,
                        6.0 * s,
                        self.cursor_rgb,
                    );
                }

                let bl = full_h - (y + (row_h - text_h) * 0.5 + self.font_ui_ascent);
                let label_col = if is_cur { self.col_fg } else { self.col_muted };
                self.draw_text(ctx, item.label(), self.font_ui, label_col, left + pad_x, bl);

                let mut dec_rect = None;
                let mut inc_rect = None;

                if item == SettingItem::ResetDefaults {
                } else if let Some(on) = SettingsOverlayState::item_toggle_state(item, settings) {
                    let r = 4.2 * s;
                    let cx = right_edge - r - 2.0 * s;
                    let cy = full_h - (y + row_h * 0.5);
                    if on {
                        self.fill_circle(ctx, cx, cy, r, self.fg);
                    } else {
                        self.stroke_circle(ctx, cx, cy, r, 1.3 * s, self.muted_rgb);
                    }
                } else if item == SettingItem::ContentWidth {
                    let val_str = SettingsOverlayState::format_item_value(item, settings);
                    let val_w = self.measure_text(&val_str, self.font_ui);
                    let (can_dec, can_inc) = SettingsOverlayState::item_can_step(item, settings);
                    let arrow_pad = if is_cur { 14.0 * s } else { 0.0 };
                    let val_x = right_edge - arrow_pad - val_w;
                    self.draw_text(ctx, &val_str, self.font_ui, self.col_fg, val_x, bl);

                    let track_r = val_x - 10.0 * s;
                    let track_l = (ctrl_left + 14.0 * s).min(track_r - 36.0 * s);
                    let track_w = (track_r - track_l).max(28.0 * s);
                    let track_h = 3.5 * s;
                    let track_y = full_h - (y + row_h * 0.5 + track_h * 0.5);
                    self.fill_rounded_rect(
                        ctx,
                        track_l,
                        track_y,
                        track_w,
                        track_h,
                        track_h * 0.5,
                        self.faint_rgb,
                    );
                    let frac = ((settings.content_width.saturating_sub(MIN_CONTENT_WIDTH)) as f64
                        / (MAX_CONTENT_WIDTH - MIN_CONTENT_WIDTH).max(1) as f64)
                        .clamp(0.0, 1.0);
                    let fill_w = (track_w * frac).max(track_h);
                    self.fill_rounded_rect(
                        ctx,
                        track_l,
                        track_y,
                        fill_w,
                        track_h,
                        track_h * 0.5,
                        self.fg,
                    );

                    if is_cur {
                        let cy = full_h - (y + row_h * 0.5);
                        if can_dec {
                            self.stroke_step_arrow(
                                ctx,
                                track_l - 10.0 * s,
                                cy,
                                3.5 * s,
                                false,
                                self.muted_rgb,
                            );
                        }
                        if can_inc {
                            self.stroke_step_arrow(
                                ctx,
                                right_edge - 4.0 * s,
                                cy,
                                3.5 * s,
                                true,
                                self.muted_rgb,
                            );
                        }
                    }
                    dec_rect = Some(PxRect {
                        left: track_l - 22.0 * s,
                        top: y,
                        right: track_l + track_w * 0.45,
                        bottom: y + row_h,
                    });
                    inc_rect = Some(PxRect {
                        left: track_l + track_w * 0.55,
                        top: y,
                        right: rect.right - 4.0 * s,
                        bottom: y + row_h,
                    });
                } else {
                    let val_str = SettingsOverlayState::format_item_value(item, settings);
                    let val_w = self.measure_text(&val_str, self.font_ui);
                    let (can_dec, can_inc) = SettingsOverlayState::item_can_step(item, settings);
                    let arrow_pad = if is_cur { 14.0 * s } else { 0.0 };
                    let val_x = right_edge - arrow_pad - val_w;
                    self.draw_text(ctx, &val_str, self.font_ui, self.col_fg, val_x, bl);

                    if is_cur {
                        let cy = full_h - (y + row_h * 0.5);
                        let dec_x = (val_x - 12.0 * s).max(ctrl_left + 8.0 * s);
                        if can_dec {
                            self.stroke_step_arrow(ctx, dec_x, cy, 3.5 * s, false, self.muted_rgb);
                        }
                        if can_inc {
                            self.stroke_step_arrow(
                                ctx,
                                right_edge - 4.0 * s,
                                cy,
                                3.5 * s,
                                true,
                                self.muted_rgb,
                            );
                        }
                        dec_rect = Some(PxRect {
                            left: dec_x - 14.0 * s,
                            top: y,
                            right: dec_x + 14.0 * s,
                            bottom: y + row_h,
                        });
                        inc_rect = Some(PxRect {
                            left: right_edge - 18.0 * s,
                            top: y,
                            right: rect.right - 4.0 * s,
                            bottom: y + row_h,
                        });
                    } else {
                        dec_rect = Some(PxRect {
                            left: ctrl_left,
                            top: y,
                            right: (ctrl_left + right_edge) * 0.5,
                            bottom: y + row_h,
                        });
                        inc_rect = Some(PxRect {
                            left: (ctrl_left + right_edge) * 0.5,
                            top: y,
                            right: rect.right - 4.0 * s,
                            bottom: y + row_h,
                        });
                    }
                }

                hits.settings_rows.push(GfxSettingRowHit {
                    row_rect,
                    dec_rect,
                    inc_rect,
                    item_idx: idx,
                });
                y += row_h;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn draw_selection_pill(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        header_h: f64,
        footer_h: f64,
        anchor: PxRect,
        min_x: f64,
        show_copy: bool,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let pill_h = 36.0 * s;
        let pad_x = 14.0 * s;
        let dot_step = 26.0 * s;
        let sep_w = 14.0 * s;
        let icon_step = 28.0 * s;
        let icons = if show_copy { 2 } else { 1 };
        let pill_w = pad_x * 2.0 + 4.0 * dot_step + sep_w + icons as f64 * icon_step - 4.0 * s;

        let rect = place_floating_rect(
            anchor,
            pill_w,
            pill_h,
            full_w,
            full_h,
            header_h,
            footer_h,
            min_x,
            5.5 * s,
            12.0 * s,
        );
        hits.popover_outer = Some(rect);

        unsafe {
            self.fill_rounded_rect_shadow(
                ctx,
                rect.left,
                full_h - rect.bottom,
                pill_w,
                pill_h,
                10.0 * s,
                self.elevated_rgb,
            );

            let cy_top = rect.top + pill_h * 0.5;
            let cy_cg = full_h - cy_top;
            let mut x = rect.left + pad_x;

            for color in HighlightColor::ALL {
                let cx = x + dot_step * 0.5 - 2.0 * s;
                self.fill_circle(ctx, cx, cy_cg, 6.2 * s, self.highlight_dot_rgb(color));
                hits.popover_items.push((
                    PxRect {
                        left: x - 2.0 * s,
                        top: rect.top,
                        right: x + dot_step - 2.0 * s,
                        bottom: rect.bottom,
                    },
                    PopoverHitAction::PickColor(color),
                ));
                x += dot_step;
            }

            let sep_x = x + sep_w * 0.35;
            self.fill_rect(
                ctx,
                sep_x,
                cy_cg - 8.0 * s,
                1.0 * s,
                16.0 * s,
                self.faint_rgb,
            );
            x += sep_w;

            let nx = x + icon_step * 0.45;
            self.stroke_pencil(ctx, nx, cy_cg, 5.5 * s, self.muted_rgb);
            hits.popover_items.push((
                PxRect {
                    left: x,
                    top: rect.top,
                    right: x + icon_step,
                    bottom: rect.bottom,
                },
                PopoverHitAction::Note,
            ));
            x += icon_step;

            if show_copy {
                let cx = x + icon_step * 0.45;
                self.stroke_copy_icon(ctx, cx, cy_cg, 5.0 * s, self.muted_rgb);
                hits.popover_items.push((
                    PxRect {
                        left: x,
                        top: rect.top,
                        right: x + icon_step,
                        bottom: rect.bottom,
                    },
                    PopoverHitAction::Copy,
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn draw_highlight_pill(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        header_h: f64,
        footer_h: f64,
        anchor: PxRect,
        min_x: f64,
        ann: &Annotation,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let bar_h = 36.0 * s;
        let pad_x = 14.0 * s;
        let dot_step = 26.0 * s;
        let sep_w = 14.0 * s;
        let icon_step = 28.0 * s;
        let base_w = pad_x * 2.0 + 4.0 * dot_step + sep_w + 2.0 * icon_step - 4.0 * s;

        let note_trimmed = ann.note.trim();
        let max_card_w = (320.0 * s).min(full_w - min_x - 24.0 * s).max(base_w);
        let note_lines: Vec<String> = if note_trimmed.is_empty() {
            Vec::new()
        } else {
            unsafe { self.wrap_text(note_trimmed, self.font_ui, max_card_w - pad_x * 2.0, 3) }
        };

        let card_w = if note_lines.is_empty() {
            base_w
        } else {
            let max_lw = note_lines
                .iter()
                .map(|l| unsafe { self.measure_text(l, self.font_ui) })
                .fold(0.0f64, f64::max);
            (max_lw + pad_x * 2.0).clamp(base_w, max_card_w)
        };
        let note_line_h = 20.0 * s;
        let card_h = if note_lines.is_empty() {
            bar_h
        } else {
            bar_h + 6.0 * s + note_lines.len() as f64 * note_line_h + 10.0 * s
        };

        let rect = place_floating_rect(
            anchor,
            card_w,
            card_h,
            full_w,
            full_h,
            header_h,
            footer_h,
            min_x,
            5.5 * s,
            12.0 * s,
        );
        hits.popover_outer = Some(rect);

        unsafe {
            self.fill_rounded_rect_shadow(
                ctx,
                rect.left,
                full_h - rect.bottom,
                card_w,
                card_h,
                10.0 * s,
                self.elevated_rgb,
            );

            let cy_top = rect.top + bar_h * 0.5;
            let cy_cg = full_h - cy_top;
            let mut x = rect.left + pad_x;

            for color in HighlightColor::ALL {
                let cx = x + dot_step * 0.5 - 2.0 * s;
                let col = self.highlight_dot_rgb(color);
                if color == ann.color {
                    self.fill_circle(ctx, cx, cy_cg, 4.8 * s, col);
                    self.stroke_circle(ctx, cx, cy_cg, 7.6 * s, 1.5 * s, col);
                } else {
                    self.fill_circle(ctx, cx, cy_cg, 6.0 * s, col);
                }
                hits.popover_items.push((
                    PxRect {
                        left: x - 2.0 * s,
                        top: rect.top,
                        right: x + dot_step - 2.0 * s,
                        bottom: rect.top + bar_h,
                    },
                    PopoverHitAction::PickColor(color),
                ));
                x += dot_step;
            }

            let sep_x = x + sep_w * 0.35;
            self.fill_rect(
                ctx,
                sep_x,
                cy_cg - 8.0 * s,
                1.0 * s,
                16.0 * s,
                self.faint_rgb,
            );
            x += sep_w;

            let nx = x + icon_step * 0.45;
            self.stroke_pencil(ctx, nx, cy_cg, 5.5 * s, self.muted_rgb);
            hits.popover_items.push((
                PxRect {
                    left: x,
                    top: rect.top,
                    right: x + icon_step,
                    bottom: rect.top + bar_h,
                },
                PopoverHitAction::Note,
            ));
            x += icon_step;

            let dx = x + icon_step * 0.45;
            self.stroke_cross(ctx, dx, cy_cg, 4.6 * s, self.muted_rgb);
            hits.popover_items.push((
                PxRect {
                    left: x,
                    top: rect.top,
                    right: x + icon_step,
                    bottom: rect.top + bar_h,
                },
                PopoverHitAction::Delete,
            ));

            if !note_lines.is_empty() {
                let div_y = rect.top + bar_h + 1.0 * s;
                self.fill_rect(
                    ctx,
                    rect.left + pad_x,
                    full_h - div_y,
                    card_w - pad_x * 2.0,
                    1.0 * s,
                    blend_rgb(self.fg, self.elevated_rgb, 0.10),
                );
                let mut ny = div_y + 7.0 * s;
                for line in &note_lines {
                    let bl = full_h - (ny + self.font_ui_ascent);
                    self.draw_text(
                        ctx,
                        line,
                        self.font_ui,
                        self.col_muted,
                        rect.left + pad_x,
                        bl,
                    );
                    ny += note_line_h;
                }
            }
        }
    }

    pub(crate) unsafe fn draw_note_editor(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        min_x: f64,
        ed: &NoteEditor,
        hits: &mut GfxUiHitMap,
    ) {
        let s = self.scale;
        let avail_w = (full_w - min_x).max(200.0 * s);
        let card_w = (440.0 * s).min(avail_w - 32.0 * s).max(220.0 * s);
        let pad_x = 20.0 * s;
        let pad_y = 16.0 * s;
        let inner_w = (card_w - pad_x * 2.0).max(80.0);
        let line_h = 22.0 * s;
        let visible_lines = 4usize;
        let card_h = pad_y * 2.0 + 22.0 * s + 12.0 * s + visible_lines as f64 * line_h;

        let left = min_x + (avail_w - card_w) * 0.5;
        let top = (full_h - card_h) * 0.5;
        let rect = PxRect {
            left,
            top,
            right: left + card_w,
            bottom: top + card_h,
        };
        hits.popover_outer = Some(rect);

        unsafe {
            self.fill_rounded_rect_shadow(
                ctx,
                left,
                full_h - rect.bottom,
                card_w,
                card_h,
                10.0 * s,
                self.elevated_rgb,
            );

            let ex = self.truncate_text(&ed.excerpt, self.font_small, inner_w);
            let ex_y = top + pad_y;
            self.draw_text(
                ctx,
                &ex,
                self.font_small,
                self.col_muted,
                left + pad_x,
                full_h - (ex_y + self.font_small_ascent),
            );

            let div_y = ex_y + 22.0 * s;
            self.fill_rect(
                ctx,
                left + pad_x,
                full_h - div_y,
                inner_w,
                1.0 * s,
                blend_rgb(self.fg, self.elevated_rgb, 0.12),
            );

            let text_top = div_y + 10.0 * s;
            let (lines, cur_row, cur_byte_in_line) =
                self.wrap_editor_text(&ed.text, ed.cursor_byte, self.font_ui, inner_w);
            let start_row = cur_row.saturating_sub(visible_lines - 1);

            for i in 0..visible_lines {
                let row_idx = start_row + i;
                let y = text_top + i as f64 * line_h;
                let bl = full_h - (y + self.font_ui_ascent);
                if let Some(seg) = lines.get(row_idx) {
                    self.draw_text(ctx, seg, self.font_ui, self.col_fg, left + pad_x, bl);
                    if row_idx == cur_row {
                        let prefix = &seg[..cur_byte_in_line.min(seg.len())];
                        let cx = left + pad_x + self.measure_text(prefix, self.font_ui);
                        let caret_h = 16.0 * s;
                        self.fill_rect(
                            ctx,
                            cx,
                            full_h - (y + caret_h + 1.0 * s),
                            1.6 * s,
                            caret_h,
                            self.fg,
                        );
                    }
                } else if row_idx == 0 && lines.is_empty() {
                    let caret_h = 16.0 * s;
                    self.fill_rect(
                        ctx,
                        left + pad_x,
                        full_h - (y + caret_h + 1.0 * s),
                        1.6 * s,
                        caret_h,
                        self.fg,
                    );
                }
            }
        }
    }

    pub(crate) unsafe fn draw_mode_toast(
        &self,
        ctx: *mut c_void,
        full_w: f64,
        full_h: f64,
        min_x: f64,
        mode: ReadingMode,
    ) {
        let s = self.scale;
        let label = match mode {
            ReadingMode::Paged => "Paged",
            ReadingMode::Scroll => "Scroll",
        };
        unsafe {
            let tw = self.measure_text(label, self.font_ui_med);
            let pill_w = tw + 36.0 * s;
            let pill_h = 34.0 * s;
            let avail_w = (full_w - min_x).max(pill_w);
            let left = min_x + (avail_w - pill_w) * 0.5;
            let top = (full_h - pill_h) * 0.5;
            self.fill_rounded_rect_shadow(
                ctx,
                left,
                full_h - (top + pill_h),
                pill_w,
                pill_h,
                10.0 * s,
                self.elevated_rgb,
            );
            let text_h = self.font_ui_ascent + self.font_ui_descent;
            let bl = full_h - (top + (pill_h - text_h) * 0.5 + self.font_ui_med_ascent);
            self.draw_text(
                ctx,
                label,
                self.font_ui_med,
                self.col_muted,
                left + (pill_w - tw) * 0.5,
                bl,
            );
        }
    }

    pub(crate) unsafe fn draw_too_small(&self, ctx: *mut c_void, full_w: f64, full_h: f64) {
        unsafe {
            let msg = "Window too small";
            let tw = self.measure_text(msg, self.font_ui);
            let text_h = self.font_ui_ascent + self.font_ui_descent;
            let tx = ((full_w - tw) * 0.5).max(4.0);
            let bl = full_h - ((full_h - text_h) * 0.5 + self.font_ui_ascent);
            self.draw_text(ctx, msg, self.font_ui, self.col_muted, tx, bl);
        }
    }

    fn highlight_dot_rgb(&self, color: HighlightColor) -> Rgb {
        let defaults = [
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
        color_to_rgb(
            self.palette.highlights[color.index()].dot_fg,
            defaults[color.index()],
        )
    }

    unsafe fn fill_rect(&self, ctx: CGContextRef, x: f64, y: f64, w: f64, h: f64, rgb: Rgb) {
        unsafe {
            CGContextSetRGBFillColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextFillRect(ctx, CGRect { x, y, w, h });
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn fill_rounded_rect(
        &self,
        ctx: CGContextRef,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        rgb: Rgb,
    ) {
        unsafe {
            let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
            let path = CGPathCreateWithRoundedRect(CGRect { x, y, w, h }, r, r, ptr::null());
            CGContextSetRGBFillColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextAddPath(ctx, path);
            CGContextFillPath(ctx);
            CGPathRelease(path);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn fill_rounded_rect_shadow(
        &self,
        ctx: CGContextRef,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        rgb: Rgb,
    ) {
        let key: ShadowCacheKey = (
            (w * 2.0).round().max(1.0) as u32,
            (h * 2.0).round().max(1.0) as u32,
            (radius * 2.0).round().max(0.0) as u32,
            rgb.r,
            rgb.g,
            rgb.b,
        );
        unsafe {
            let mut cache = self.shadow_cache.borrow_mut();
            if let Some(card) = cache.get(&key) {
                CGContextDrawImage(
                    ctx,
                    CGRect {
                        x: x - card.pad_x,
                        y: y - card.pad_bot,
                        w: card.img_w,
                        h: card.img_h,
                    },
                    card.cg_img,
                );
                return;
            }

            let pad_x = (26.0 * self.scale).ceil();
            let pad_top = (22.0 * self.scale).ceil();
            let pad_bot = (32.0 * self.scale).ceil();
            let img_w = (w + pad_x * 2.0).ceil().max(1.0) as usize;
            let img_h = (h + pad_bot + pad_top).ceil().max(1.0) as usize;

            let mut buf = vec![0u8; img_w * img_h * 4];
            let off_ctx = CGBitmapContextCreate(
                buf.as_mut_ptr() as *mut c_void,
                img_w,
                img_h,
                8,
                img_w * 4,
                self.cs,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG,
            );
            if off_ctx.is_null() {
                drop(cache);
                CGContextSaveGState(ctx);
                CGContextSetShadowWithColor(
                    ctx,
                    CGSize {
                        w: 0.0,
                        h: -5.0 * self.scale,
                    },
                    18.0 * self.scale,
                    self.col_shadow,
                );
                self.fill_rounded_rect(ctx, x, y, w, h, radius, rgb);
                CGContextRestoreGState(ctx);
                return;
            }
            CGContextSetAllowsAntialiasing(off_ctx, true);
            CGContextSetShouldAntialias(off_ctx, true);
            CGContextSetShadowWithColor(
                off_ctx,
                CGSize {
                    w: 0.0,
                    h: -5.0 * self.scale,
                },
                18.0 * self.scale,
                self.col_shadow,
            );
            self.fill_rounded_rect(off_ctx, pad_x, pad_bot, w, h, radius, rgb);
            let cg_img = CGBitmapContextCreateImage(off_ctx);
            CGContextRelease(off_ctx);

            if cg_img.is_null() {
                drop(cache);
                CGContextSaveGState(ctx);
                CGContextSetShadowWithColor(
                    ctx,
                    CGSize {
                        w: 0.0,
                        h: -5.0 * self.scale,
                    },
                    18.0 * self.scale,
                    self.col_shadow,
                );
                self.fill_rounded_rect(ctx, x, y, w, h, radius, rgb);
                CGContextRestoreGState(ctx);
                return;
            }

            if cache.len() >= 8 {
                cache.clear();
            }
            let card = CachedShadowCard {
                cg_img,
                pad_x,
                pad_bot,
                img_w: img_w as f64,
                img_h: img_h as f64,
            };
            CGContextDrawImage(
                ctx,
                CGRect {
                    x: x - card.pad_x,
                    y: y - card.pad_bot,
                    w: card.img_w,
                    h: card.img_h,
                },
                card.cg_img,
            );
            cache.insert(key, card);
        }
    }

    unsafe fn fill_circle(&self, ctx: CGContextRef, cx: f64, cy: f64, r: f64, rgb: Rgb) {
        unsafe {
            CGContextSetRGBFillColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextFillEllipseInRect(
                ctx,
                CGRect {
                    x: cx - r,
                    y: cy - r,
                    w: r * 2.0,
                    h: r * 2.0,
                },
            );
        }
    }

    unsafe fn stroke_circle(
        &self,
        ctx: CGContextRef,
        cx: f64,
        cy: f64,
        r: f64,
        line_w: f64,
        rgb: Rgb,
    ) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, line_w);
            CGContextStrokeEllipseInRect(
                ctx,
                CGRect {
                    x: cx - r,
                    y: cy - r,
                    w: r * 2.0,
                    h: r * 2.0,
                },
            );
        }
    }

    unsafe fn stroke_chevron(
        &self,
        ctx: CGContextRef,
        cx: f64,
        cy: f64,
        sz: f64,
        expanded: bool,
        rgb: Rgb,
    ) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, (1.3 * self.scale).max(1.0));
            CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
            CGContextSetLineJoin(ctx, K_CG_LINE_JOIN_ROUND);
            CGContextBeginPath(ctx);
            if expanded {
                CGContextMoveToPoint(ctx, cx - sz, cy + sz * 0.45);
                CGContextAddLineToPoint(ctx, cx, cy - sz * 0.55);
                CGContextAddLineToPoint(ctx, cx + sz, cy + sz * 0.45);
            } else {
                CGContextMoveToPoint(ctx, cx - sz * 0.45, cy + sz);
                CGContextAddLineToPoint(ctx, cx + sz * 0.55, cy);
                CGContextAddLineToPoint(ctx, cx - sz * 0.45, cy - sz);
            }
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn stroke_step_arrow(
        &self,
        ctx: CGContextRef,
        cx: f64,
        cy: f64,
        sz: f64,
        right: bool,
        rgb: Rgb,
    ) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, (1.3 * self.scale).max(1.0));
            CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
            CGContextSetLineJoin(ctx, K_CG_LINE_JOIN_ROUND);
            CGContextBeginPath(ctx);
            let dir = if right { 1.0 } else { -1.0 };
            CGContextMoveToPoint(ctx, cx - dir * sz * 0.45, cy + sz);
            CGContextAddLineToPoint(ctx, cx + dir * sz * 0.55, cy);
            CGContextAddLineToPoint(ctx, cx - dir * sz * 0.45, cy - sz);
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn stroke_pencil(&self, ctx: CGContextRef, cx: f64, cy: f64, r: f64, rgb: Rgb) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, (1.4 * self.scale).max(1.1));
            CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
            CGContextSetLineJoin(ctx, K_CG_LINE_JOIN_ROUND);
            CGContextBeginPath(ctx);
            CGContextMoveToPoint(ctx, cx - r * 0.85, cy - r * 0.85);
            CGContextAddLineToPoint(ctx, cx + r * 0.55, cy + r * 0.95);
            CGContextAddLineToPoint(ctx, cx + r * 0.95, cy + r * 0.55);
            CGContextAddLineToPoint(ctx, cx - r * 0.45, cy - r * 0.95);
            CGContextAddLineToPoint(ctx, cx - r * 0.95, cy - r * 0.95);
            CGContextAddLineToPoint(ctx, cx - r * 0.85, cy - r * 0.85);
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn stroke_cross(&self, ctx: CGContextRef, cx: f64, cy: f64, r: f64, rgb: Rgb) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, (1.5 * self.scale).max(1.2));
            CGContextSetLineCap(ctx, K_CG_LINE_CAP_ROUND);
            CGContextBeginPath(ctx);
            CGContextMoveToPoint(ctx, cx - r, cy - r);
            CGContextAddLineToPoint(ctx, cx + r, cy + r);
            CGContextMoveToPoint(ctx, cx - r, cy + r);
            CGContextAddLineToPoint(ctx, cx + r, cy - r);
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn stroke_copy_icon(&self, ctx: CGContextRef, cx: f64, cy: f64, r: f64, rgb: Rgb) {
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextSetLineWidth(ctx, (1.3 * self.scale).max(1.0));
            CGContextSetLineJoin(ctx, K_CG_LINE_JOIN_ROUND);
            let w = r * 1.3;
            let h = r * 1.5;
            CGContextBeginPath(ctx);
            CGContextMoveToPoint(ctx, cx - w * 0.7, cy - h * 0.7);
            CGContextAddLineToPoint(ctx, cx + w * 0.3, cy - h * 0.7);
            CGContextAddLineToPoint(ctx, cx + w * 0.3, cy + h * 0.3);
            CGContextAddLineToPoint(ctx, cx - w * 0.7, cy + h * 0.3);
            CGContextAddLineToPoint(ctx, cx - w * 0.7, cy - h * 0.7);
            CGContextMoveToPoint(ctx, cx - w * 0.3, cy + h * 0.3);
            CGContextAddLineToPoint(ctx, cx - w * 0.3, cy + h * 0.7);
            CGContextAddLineToPoint(ctx, cx + w * 0.7, cy + h * 0.7);
            CGContextAddLineToPoint(ctx, cx + w * 0.7, cy - h * 0.3);
            CGContextAddLineToPoint(ctx, cx + w * 0.3, cy - h * 0.3);
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn make_ct_line(&self, text: &str, font: CTFontRef, color: CGColorRef) -> CTLineRef {
        unsafe {
            let cached = self.cached_attrs(font, color);
            let attrs = if let Some(d) = cached {
                d
            } else {
                let keys = [
                    kCTFontAttributeName as CFTypeRef,
                    kCTForegroundColorAttributeName as CFTypeRef,
                ];
                let vals = [font as CFTypeRef, color as CFTypeRef];
                CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    2,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                )
            };
            let cf_s = cf_str(text);
            let len = CFStringGetLength(cf_s);
            let attr_s = CFAttributedStringCreate(ptr::null(), cf_s, attrs);
            let ts = CTTypesetterCreateWithAttributedString(attr_s);
            let line = CTTypesetterCreateLine(
                ts,
                CFRange {
                    location: 0,
                    length: len,
                },
            );
            CFRelease(ts);
            CFRelease(attr_s);
            CFRelease(cf_s);
            if cached.is_none() {
                CFRelease(attrs);
            }
            line
        }
    }

    unsafe fn measure_text(&self, text: &str, font: CTFontRef) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let bucket_key = (font as usize, self.col_fg as usize);
        {
            let cache = self.line_cache.borrow();
            if let Some(bucket) = cache.get(&bucket_key)
                && let Some((_, w)) = bucket.get(text)
            {
                return *w;
            }
        }
        unsafe {
            let line = self.make_ct_line(text, font, self.col_fg);
            let w =
                CTLineGetTypographicBounds(line, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            let mut cache = self.line_cache.borrow_mut();
            if self.line_cache_total.get() >= 512 {
                cache.clear();
                self.line_cache_total.set(0);
            }
            cache
                .entry(bucket_key)
                .or_default()
                .insert(text.to_owned(), (OwnedChromeLine(line), w));
            self.line_cache_total.set(self.line_cache_total.get() + 1);
            w
        }
    }

    unsafe fn draw_text(
        &self,
        ctx: CGContextRef,
        text: &str,
        font: CTFontRef,
        color: CGColorRef,
        x: f64,
        baseline_y: f64,
    ) {
        if text.is_empty() {
            return;
        }
        let bucket_key = (font as usize, color as usize);
        unsafe {
            {
                let cache = self.line_cache.borrow();
                if let Some(bucket) = cache.get(&bucket_key)
                    && let Some((cached_line, _)) = bucket.get(text)
                {
                    CGContextSetTextPosition(ctx, x, baseline_y);
                    CTLineDraw(cached_line.0, ctx);
                    return;
                }
            }
            let line = self.make_ct_line(text, font, color);
            CGContextSetTextPosition(ctx, x, baseline_y);
            CTLineDraw(line, ctx);
            if self.cached_attrs(font, color).is_some() {
                let w = CTLineGetTypographicBounds(
                    line,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                let mut cache = self.line_cache.borrow_mut();
                if self.line_cache_total.get() >= 512 {
                    cache.clear();
                    self.line_cache_total.set(0);
                }
                cache
                    .entry(bucket_key)
                    .or_default()
                    .insert(text.to_owned(), (OwnedChromeLine(line), w));
                self.line_cache_total.set(self.line_cache_total.get() + 1);
            } else {
                CFRelease(line);
            }
        }
    }

    unsafe fn truncate_text(&self, text: &str, font: CTFontRef, max_w: f64) -> String {
        if text.is_empty() {
            return String::new();
        }
        let tkey = (font as usize, (max_w * 2.0).round().max(0.0) as u32);
        {
            let cache = self.trunc_cache.borrow();
            if let Some(bucket) = cache.get(&tkey)
                && let Some(hit) = bucket.get(text)
            {
                return hit.clone();
            }
        }
        let result = unsafe {
            if self.measure_text(text, font) <= max_w {
                text.to_string()
            } else {
                let ell_w = self.measure_text("…", font);
                let budget = (max_w - ell_w).max(0.0);
                let boundaries: Vec<usize> =
                    text.char_indices().map(|(i, c)| i + c.len_utf8()).collect();
                let mut lo = 0usize;
                let mut hi = boundaries.len();
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let end = boundaries[mid];
                    if self.measure_text(&text[..end], font) <= budget {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                let end = if lo == 0 { 0 } else { boundaries[lo - 1] };
                let mut out = text[..end].trim_end().to_string();
                out.push('…');
                out
            }
        };
        let mut cache = self.trunc_cache.borrow_mut();
        if self.trunc_cache_total.get() >= 512 {
            cache.clear();
            self.trunc_cache_total.set(0);
        }
        cache
            .entry(tkey)
            .or_default()
            .insert(text.to_owned(), result.clone());
        self.trunc_cache_total.set(self.trunc_cache_total.get() + 1);
        result
    }

    unsafe fn wrap_text(
        &self,
        text: &str,
        font: CTFontRef,
        max_w: f64,
        max_lines: usize,
    ) -> Vec<String> {
        let mut out = Vec::new();
        if text.is_empty() || max_lines == 0 {
            return out;
        }
        unsafe {
            for para in text.split('\n') {
                if out.len() >= max_lines {
                    break;
                }
                if para.is_empty() {
                    out.push(String::new());
                    continue;
                }
                let keys = [
                    kCTFontAttributeName as CFTypeRef,
                    kCTForegroundColorAttributeName as CFTypeRef,
                ];
                let vals = [font as CFTypeRef, self.col_fg as CFTypeRef];
                let attrs = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    2,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                );
                let cf_s = cf_str(para);
                let total_u16 = CFStringGetLength(cf_s);
                let attr_s = CFAttributedStringCreate(ptr::null(), cf_s, attrs);
                let ts = CTTypesetterCreateWithAttributedString(attr_s);

                let mut start_u16 = 0isize;
                while start_u16 < total_u16 && out.len() < max_lines {
                    let count = CTTypesetterSuggestLineBreak(ts, start_u16, max_w.max(24.0));
                    if count <= 0 {
                        break;
                    }
                    let b0 = utf16_to_utf8(para, start_u16 as usize);
                    let b1 = utf16_to_utf8(para, (start_u16 + count) as usize);
                    let mut piece = para[b0..b1].trim_end().to_string();
                    let more_follows = start_u16 + count < total_u16;
                    if out.len() + 1 == max_lines && more_follows {
                        piece = self.truncate_text(&format!("{piece}…"), font, max_w);
                    }
                    out.push(piece);
                    start_u16 += count;
                }

                CFRelease(ts);
                CFRelease(attr_s);
                CFRelease(cf_s);
                CFRelease(attrs);
            }
        }
        out
    }

    unsafe fn wrap_editor_text(
        &self,
        text: &str,
        cursor_byte: usize,
        font: CTFontRef,
        max_w: f64,
    ) -> (Vec<String>, usize, usize) {
        let mut lines = Vec::new();
        let mut cur_row = 0usize;
        let mut cur_byte_in_line = 0usize;
        let mut placed = false;

        let mut seg_start = 0usize;
        for part in text.split('\n') {
            let seg_end = seg_start + part.len();
            if part.is_empty() {
                let row_idx = lines.len();
                lines.push(String::new());
                if !placed && cursor_byte >= seg_start && cursor_byte <= seg_end {
                    cur_row = row_idx;
                    cur_byte_in_line = 0;
                    placed = true;
                }
            } else {
                unsafe {
                    let keys = [
                        kCTFontAttributeName as CFTypeRef,
                        kCTForegroundColorAttributeName as CFTypeRef,
                    ];
                    let vals = [font as CFTypeRef, self.col_fg as CFTypeRef];
                    let attrs = CFDictionaryCreate(
                        ptr::null(),
                        keys.as_ptr(),
                        vals.as_ptr(),
                        2,
                        &kCFTypeDictionaryKeyCallBacks,
                        &kCFTypeDictionaryValueCallBacks,
                    );
                    let cf_s = cf_str(part);
                    let total_u16 = CFStringGetLength(cf_s);
                    let attr_s = CFAttributedStringCreate(ptr::null(), cf_s, attrs);
                    let ts = CTTypesetterCreateWithAttributedString(attr_s);
                    let mut start_u16 = 0isize;
                    while start_u16 < total_u16 {
                        let count = CTTypesetterSuggestLineBreak(ts, start_u16, max_w.max(24.0));
                        if count <= 0 {
                            break;
                        }
                        let b0 = utf16_to_utf8(part, start_u16 as usize);
                        let b1 = utf16_to_utf8(part, (start_u16 + count) as usize);
                        let row_idx = lines.len();
                        lines.push(part[b0..b1].to_string());
                        let abs0 = seg_start + b0;
                        let abs1 = seg_start + b1;
                        let is_last = start_u16 + count >= total_u16;
                        if !placed
                            && cursor_byte >= abs0
                            && (cursor_byte < abs1 || (is_last && cursor_byte == abs1))
                        {
                            cur_row = row_idx;
                            cur_byte_in_line = cursor_byte - abs0;
                            placed = true;
                        }
                        start_u16 += count;
                    }
                    CFRelease(ts);
                    CFRelease(attr_s);
                    CFRelease(cf_s);
                    CFRelease(attrs);
                }
            }
            seg_start = seg_end + 1;
        }
        if !placed && !lines.is_empty() {
            cur_row = lines.len() - 1;
            cur_byte_in_line = lines[cur_row].len();
        }
        let _ = CTLineGetOffsetForStringIndex;
        (lines, cur_row, cur_byte_in_line)
    }
}

impl Drop for ChromeRenderer {
    fn drop(&mut self) {
        self.shadow_cache.borrow_mut().clear();
        self.line_cache.borrow_mut().clear();
        self.trunc_cache.borrow_mut().clear();
        unsafe {
            for &(_, _, d) in &self.attrs_cache {
                CFRelease(d);
            }
            CGColorRelease(self.col_shadow);
            CGColorRelease(self.col_faint);
            CGColorRelease(self.col_muted);
            CGColorRelease(self.col_fg);
            CFRelease(self.font_key);
            CFRelease(self.font_small);
            CFRelease(self.font_ui_med);
            CFRelease(self.font_ui);
            CFRelease(self.font_header);
            CGColorSpaceRelease(self.cs);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn place_floating_rect(
    anchor: PxRect,
    w: f64,
    h: f64,
    full_w: f64,
    full_h: f64,
    header_h: f64,
    footer_h: f64,
    min_x: f64,
    gap: f64,
    edge_pad: f64,
) -> PxRect {
    let mid_x = (anchor.left + anchor.right) * 0.5;
    let left = (mid_x - w * 0.5)
        .max(min_x + edge_pad)
        .min((full_w - edge_pad - w).max(min_x + edge_pad));

    let above_top = anchor.top - h - gap;
    let below_top = anchor.bottom + gap;
    let top = if above_top >= header_h + 4.0 {
        above_top
    } else if below_top + h <= full_h - footer_h - 4.0 {
        below_top
    } else {
        above_top.clamp(
            header_h + 4.0,
            (full_h - footer_h - h - 4.0).max(header_h + 4.0),
        )
    };

    PxRect {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

fn utf16_to_utf8(s: &str, target_u16: usize) -> usize {
    let mut acc = 0usize;
    for (idx, ch) in s.char_indices() {
        if acc >= target_u16 {
            return idx;
        }
        acc += ch.len_utf16();
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_pill_places_above_with_clearance_and_never_overlaps_selection() {
        let anchor = PxRect {
            left: 600.0,
            top: 420.0,
            right: 1100.0,
            bottom: 490.0,
        };
        let r = place_floating_rect(
            anchor, 220.0, 72.0, 2160.0, 1368.0, 64.0, 56.0, 0.0, 20.0, 24.0,
        );
        assert!(
            r.bottom <= anchor.top - 19.0,
            "pill must stay cleanly above anchor: {r:?}"
        );
        assert!(r.left >= 24.0 && r.right <= 2136.0);

        let top_anchor = PxRect {
            left: 600.0,
            top: 80.0,
            right: 1000.0,
            bottom: 130.0,
        };
        let r2 = place_floating_rect(
            top_anchor, 220.0, 72.0, 2160.0, 1368.0, 64.0, 56.0, 0.0, 20.0, 24.0,
        );
        assert!(
            r2.top >= top_anchor.bottom + 19.0,
            "near-top pill must flip cleanly below: {r2:?}"
        );
    }
}
