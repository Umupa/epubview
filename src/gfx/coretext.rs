use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::Range;
use std::ptr;
use std::sync::Arc;
use std::time::Instant;

use unicode_segmentation::UnicodeSegmentation;

use crate::annotations::{HighlightStyle, ResolvedHighlight};
use crate::doc::{BlockKind, ChapterDoc, ImageRef, StyleFlags};
use crate::gfx::chrome::{ChromeRenderer, GfxChromeState, GfxPanelSnapshot, GfxUiHitMap};
use crate::gfx::fonts::{FontEntry, resolve_font_entry};
use crate::images::{DecodedImage, fit_dimensions};
use crate::layout::contains_cjk;
use crate::selection::Selection;
use crate::settings::Settings;
use crate::term::palette::{Color, Palette};
use crate::term::probe::Rgb;
use crate::ui::ToastAlign;

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFAttributedStringRef = *const c_void;
type CFMutableAttributedStringRef = *mut c_void;
type CTFontRef = *const c_void;
type CTTypesetterRef = *const c_void;
type CTLineRef = *const c_void;
type CGColorSpaceRef = *const c_void;
type CGContextRef = *mut c_void;
type CGColorRef = *const c_void;
type CGPathRef = *const c_void;
type CGDataProviderRef = *const c_void;
type CGImageRef = *const c_void;
type CFIndex = isize;
type CGFloat = f64;

#[repr(C)]
#[derive(Clone, Copy)]
struct CFRange {
    location: CFIndex,
    length: CFIndex,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: CGFloat,
    y: CGFloat,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: CGFloat,
    y: CGFloat,
    w: CGFloat,
    h: CGFloat,
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_CG_BITMAP_BYTE_ORDER_32_BIG: u32 = 4 << 12;
const K_CG_INTERPOLATION_HIGH: i32 = 3;
const K_CG_RENDERING_INTENT_DEFAULT: i32 = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external: bool,
    ) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFNumberCreate(alloc: CFAllocatorRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_cb: *const c_void,
        val_cb: *const c_void,
    ) -> CFDictionaryRef;
    fn CFAttributedStringCreate(
        alloc: CFAllocatorRef,
        str_: CFStringRef,
        attrs: CFDictionaryRef,
    ) -> CFAttributedStringRef;
    fn CFAttributedStringCreateMutableCopy(
        alloc: CFAllocatorRef,
        max_len: CFIndex,
        a_str: CFAttributedStringRef,
    ) -> CFMutableAttributedStringRef;
    fn CFAttributedStringSetAttribute(
        a_str: CFMutableAttributedStringRef,
        range: CFRange,
        attr_name: CFStringRef,
        value: CFTypeRef,
    );
}

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontAttributeName: CFStringRef;
    static kCTForegroundColorAttributeName: CFStringRef;
    static kCTUnderlineStyleAttributeName: CFStringRef;
    static kCTUnderlineColorAttributeName: CFStringRef;
    static kCTBaselineOffsetAttributeName: CFStringRef;
    fn CTFontCreateWithName(name: CFStringRef, size: CGFloat, matrix: *const c_void) -> CTFontRef;
    fn CTFontGetAscent(font: CTFontRef) -> CGFloat;
    fn CTTypesetterCreateWithAttributedString(s: CFAttributedStringRef) -> CTTypesetterRef;
    fn CTTypesetterSuggestLineBreak(
        ts: CTTypesetterRef,
        start_index: CFIndex,
        width: CGFloat,
    ) -> CFIndex;
    fn CTTypesetterCreateLine(ts: CTTypesetterRef, range: CFRange) -> CTLineRef;
    fn CTLineCreateJustifiedLine(
        line: CTLineRef,
        justification_factor: CGFloat,
        justification_width: CGFloat,
    ) -> CTLineRef;
    fn CTLineGetTypographicBounds(
        line: CTLineRef,
        ascent: *mut CGFloat,
        descent: *mut CGFloat,
        leading: *mut CGFloat,
    ) -> CGFloat;
    fn CTLineGetStringIndexForPosition(line: CTLineRef, position: CGPoint) -> CFIndex;
    fn CTLineGetOffsetForStringIndex(
        line: CTLineRef,
        char_index: CFIndex,
        secondary_offset: *mut CGFloat,
    ) -> CGFloat;
    fn CTLineDraw(line: CTLineRef, ctx: CGContextRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(cs: CGColorSpaceRef);
    fn CGColorCreate(cs: CGColorSpaceRef, components: *const CGFloat) -> CGColorRef;
    fn CGColorRelease(c: CGColorRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextRelease(ctx: CGContextRef);
    fn CGContextSaveGState(ctx: CGContextRef);
    fn CGContextRestoreGState(ctx: CGContextRef);
    fn CGContextTranslateCTM(ctx: CGContextRef, tx: CGFloat, ty: CGFloat);
    fn CGContextClipToRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextSetRGBFillColor(ctx: CGContextRef, r: CGFloat, g: CGFloat, b: CGFloat, a: CGFloat);
    fn CGContextFillRect(ctx: CGContextRef, rect: CGRect);
    fn CGContextAddPath(ctx: CGContextRef, path: CGPathRef);
    fn CGContextFillPath(ctx: CGContextRef);
    fn CGContextBeginPath(ctx: CGContextRef);
    fn CGContextMoveToPoint(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGContextAddQuadCurveToPoint(
        ctx: CGContextRef,
        cx: CGFloat,
        cy: CGFloat,
        x: CGFloat,
        y: CGFloat,
    );
    fn CGContextAddLineToPoint(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGContextStrokePath(ctx: CGContextRef);
    fn CGContextSetLineWidth(ctx: CGContextRef, width: CGFloat);
    fn CGContextSetRGBStrokeColor(
        ctx: CGContextRef,
        r: CGFloat,
        g: CGFloat,
        b: CGFloat,
        a: CGFloat,
    );
    fn CGPathCreateWithRoundedRect(
        rect: CGRect,
        corner_width: CGFloat,
        corner_height: CGFloat,
        transform: *const c_void,
    ) -> CGPathRef;
    fn CGPathRelease(path: CGPathRef);
    fn CGContextSetShouldAntialias(ctx: CGContextRef, should: bool);
    fn CGContextSetAllowsAntialiasing(ctx: CGContextRef, allows: bool);
    fn CGContextSetShouldSmoothFonts(ctx: CGContextRef, should: bool);
    fn CGContextSetAllowsFontSubpixelPositioning(ctx: CGContextRef, allows: bool);
    fn CGContextSetShouldSubpixelPositionFonts(ctx: CGContextRef, should: bool);
    fn CGContextSetTextPosition(ctx: CGContextRef, x: CGFloat, y: CGFloat);
    fn CGContextSetInterpolationQuality(ctx: CGContextRef, quality: i32);
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release_data: *const c_void,
    ) -> CGDataProviderRef;
    fn CGDataProviderRelease(provider: CGDataProviderRef);
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
        provider: CGDataProviderRef,
        decode: *const CGFloat,
        should_interpolate: bool,
        intent: i32,
    ) -> CGImageRef;
    fn CGImageRelease(image: CGImageRef);
    fn CGContextDrawImage(ctx: CGContextRef, rect: CGRect, image: CGImageRef);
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

fn create_font(name: &str, size: f64) -> CTFontRef {
    unsafe {
        let cf = cf_str(name);
        let f = CTFontCreateWithName(cf, size, ptr::null());
        CFRelease(cf);
        f
    }
}

fn create_color(cs: CGColorSpaceRef, rgb: Rgb, alpha: f64) -> CGColorRef {
    let comps: [CGFloat; 4] = [
        rgb.r as f64 / 255.0,
        rgb.g as f64 / 255.0,
        rgb.b as f64 / 255.0,
        alpha,
    ];
    unsafe { CGColorCreate(cs, comps.as_ptr()) }
}

fn blend_rgb(fg: Rgb, bg: Rgb, fg_w: f64) -> Rgb {
    let inv = 1.0 - fg_w;
    Rgb {
        r: (fg.r as f64 * fg_w + bg.r as f64 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        g: (fg.g as f64 * fg_w + bg.g as f64 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        b: (fg.b as f64 * fg_w + bg.b as f64 * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
    }
}

fn color_to_rgb(c: Color, fallback: Rgb) -> Rgb {
    match c {
        Color::Rgb(r, g, b) => Rgb { r, g, b },
        _ => fallback,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GfxStyleConfig {
    pub font_family: String,
    pub font_size_px: f64,
    pub line_height: f64,
    pub paragraph_spacing: u8,
    pub justify: bool,
    pub first_line_indent: bool,
    pub transparent_bg: bool,
    pub fg: Rgb,
    pub bg: Rgb,
    pub palette: Palette,
    pub col_width_px: u32,
    pub col_height_px: u32,
    pub margin_x_px: f64,
    pub margin_top_px: f64,
    pub margin_bottom_px: f64,
    pub dpi_scale: f64,
}

impl GfxStyleConfig {
    pub fn font_entry(&self) -> &'static FontEntry {
        resolve_font_entry(&self.font_family)
    }

    pub fn para_gap_px(&self) -> f64 {
        let mult = match self.paragraph_spacing {
            0 => 0.0,
            1 => 0.5,
            2 => 0.9,
            _ => 1.4,
        };
        self.font_size_px * mult
    }

    pub fn layout_signature(&self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut feed = |b: u8| {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        };
        for &b in self.font_family.as_bytes() {
            feed(b);
        }
        for b in (self.font_size_px.to_bits()).to_le_bytes() {
            feed(b);
        }
        for b in (self.line_height.to_bits()).to_le_bytes() {
            feed(b);
        }
        feed(self.paragraph_spacing);
        feed(u8::from(self.justify));
        feed(u8::from(self.first_line_indent));
        feed(u8::from(self.transparent_bg));
        for b in self.col_width_px.to_le_bytes() {
            feed(b);
        }
        for b in self.col_height_px.to_le_bytes() {
            feed(b);
        }
        for b in [
            self.fg.r, self.fg.g, self.fg.b, self.bg.r, self.bg.g, self.bg.b,
        ] {
            feed(b);
        }
        h
    }
}

struct OwnedCTLine(CTLineRef);

unsafe impl Send for OwnedCTLine {}

impl Drop for OwnedCTLine {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum GfxLineKind {
    Text,
    Rule,
    Image {
        image: ImageRef,
        draw_w: f64,
        draw_h: f64,
    },
}

struct GfxLine {
    kind: GfxLineKind,
    ct_line: Option<OwnedCTLine>,
    block_idx: u32,
    byte_range: Range<u32>,
    prefix_u16: usize,
    u16_range: Range<usize>,
    x_px: f64,
    line_width_px: f64,
    ascent_px: f64,
    step_px: f64,
    gap_after_px: f64,
    scroll_y_px: f64,
    is_heading: bool,
    is_quote: bool,
    quote_bar_x: f64,
}

struct GfxPage {
    line_range: Range<usize>,
    line_ys: Vec<f64>,
}

pub struct GfxChapterLayout {
    pub chapter_idx: usize,
    pub layout_sig: u64,
    pub col_width_px: u32,
    pub col_height_px: u32,
    lines: Vec<GfxLine>,
    pages: Vec<GfxPage>,
    pub total_scroll_height_px: f64,
    pub layout_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GfxHitResult {
    pub chapter_idx: usize,
    pub block_idx: u32,
    pub byte_start: u32,
    pub byte_end: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PxRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl PxRect {
    fn expand(&mut self, other: PxRect) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }
}

pub struct GfxOverlays<'a> {
    pub highlights: &'a [ResolvedHighlight],
    pub selection: Option<Selection>,
    pub copy_flash_active: bool,
    pub flash_bright_id: Option<&'a str>,
    pub active_hl_popover_id: Option<&'a str>,
}

#[derive(Debug, Default)]
pub struct GfxRasterMeta {
    pub raster_us: u64,
    pub selection_anchor_px: Option<PxRect>,
    pub active_hl_anchor_px: Option<PxRect>,
    pub note_markers_px: Vec<(f64, f64, f64, f64, String)>,
}

/// Gap kept above the first line after a snapped scroll.
const PAGE_SNAP_PX: f64 = 4.0;

impl GfxChapterLayout {
    pub fn page_count(&self) -> usize {
        self.pages.len().max(1)
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn anchor_for_page(&self, page_idx: usize) -> (u32, u32) {
        let Some(page) = self.pages.get(page_idx) else {
            return (0, 0);
        };
        for line in &self.lines[page.line_range.clone()] {
            if matches!(line.kind, GfxLineKind::Text | GfxLineKind::Image { .. }) {
                return (line.block_idx, line.byte_range.start);
            }
        }
        (0, 0)
    }

    pub fn page_for_anchor(&self, block_idx: u32, byte_offset: u32) -> usize {
        if self.pages.is_empty() || self.lines.is_empty() {
            return 0;
        }
        let target_line = self.line_for_anchor(block_idx, byte_offset);
        let p = self
            .pages
            .partition_point(|pg| pg.line_range.end <= target_line);
        p.min(self.pages.len().saturating_sub(1))
    }

    pub fn scroll_y_for_anchor(&self, block_idx: u32, byte_offset: u32) -> f64 {
        if self.lines.is_empty() {
            return 0.0;
        }
        let idx = self.line_for_anchor(block_idx, byte_offset);
        if let Some(line) = self.lines.get(idx)
            && (line.block_idx > block_idx
                || (line.block_idx == block_idx
                    && byte_offset < line.byte_range.end.max(line.byte_range.start + 1)))
        {
            return if idx == 0 {
                0.0
            } else {
                (line.scroll_y_px - PAGE_SNAP_PX).max(0.0)
            };
        }
        0.0
    }

    pub fn anchor_for_scroll_y(&self, scroll_y_px: f64) -> (u32, u32) {
        let Some(first) = self.lines.first() else {
            return (0, 0);
        };
        let top_margin = first.scroll_y_px;
        let target = scroll_y_px + top_margin + 1.0;
        let idx = self
            .lines
            .partition_point(|l| l.scroll_y_px + l.step_px < target);
        for line in &self.lines[idx..] {
            if matches!(line.kind, GfxLineKind::Text | GfxLineKind::Image { .. }) {
                return (line.block_idx, line.byte_range.start);
            }
        }
        self.lines
            .last()
            .map(|l| (l.block_idx, l.byte_range.start))
            .unwrap_or((0, 0))
    }

    pub fn line_for_anchor(&self, block_idx: u32, byte_offset: u32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let idx = self.lines.partition_point(|line| {
            line.block_idx < block_idx
                || (line.block_idx == block_idx
                    && byte_offset >= line.byte_range.end.max(line.byte_range.start + 1))
        });
        idx.min(self.lines.len().saturating_sub(1))
    }

    fn text_byte_range(&self, lines: Range<usize>) -> Option<Range<u32>> {
        let mut text = self.lines[lines]
            .iter()
            .filter(|l| l.kind == GfxLineKind::Text)
            .map(|l| l.byte_range.clone());
        let first = text.next()?;
        let end = text.next_back().map_or(first.end, |l| l.end);
        Some(first.start..end)
    }

    pub fn page_byte_range(&self, page_idx: usize) -> Option<Range<u32>> {
        self.text_byte_range(self.pages.get(page_idx)?.line_range.clone())
    }

    /// Text on lines that are entirely inside the window `[top, top + view_h]`.
    pub fn scroll_byte_range(&self, top: f64, view_h: f64) -> Option<Range<u32>> {
        let start = self.lines.partition_point(|l| l.scroll_y_px < top);
        let end = self
            .lines
            .partition_point(|l| l.scroll_y_px + l.step_px <= top + view_h);
        (start < end)
            .then(|| self.text_byte_range(start..end))
            .flatten()
    }

    pub fn anchor_line_y(&self, block_idx: u32, byte_offset: u32) -> (f64, f64) {
        let line = &self.lines[self.line_for_anchor(block_idx, byte_offset)];
        (line.scroll_y_px, line.step_px)
    }

    /// Scroll offset that puts the first line cut off at the bottom at the top instead.
    /// `None` once the last line is already fully visible.
    pub fn scroll_page_down(&self, scroll_y: f64, view_h: f64) -> Option<f64> {
        let top = self.lines.iter().find(|l| {
            l.scroll_y_px + l.step_px > scroll_y + view_h && l.scroll_y_px > scroll_y + 1.0
        })?;
        Some((top.scroll_y_px - PAGE_SNAP_PX).max(0.0))
    }

    pub fn scroll_page_up(&self, scroll_y: f64, view_h: f64) -> f64 {
        let first_visible = self
            .lines
            .iter()
            .find(|l| l.scroll_y_px >= scroll_y - 1.0)
            .map_or(scroll_y, |l| l.scroll_y_px);
        self.snap_to_line(first_visible - view_h)
            .min((scroll_y - 1.0).max(0.0))
    }

    /// Nearest offset at or below `y` that starts on a line instead of cutting through one.
    pub fn snap_to_line(&self, y: f64) -> f64 {
        if y <= 0.0 {
            return 0.0;
        }
        self.lines
            .iter()
            .find(|l| l.scroll_y_px - PAGE_SNAP_PX >= y)
            .map_or(y, |l| l.scroll_y_px - PAGE_SNAP_PX)
    }

    pub fn repaginate_anchored(
        &mut self,
        block_idx: u32,
        byte_offset: u32,
        margin_top_px: f64,
        margin_bottom_px: f64,
    ) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let target = self
            .line_for_anchor(block_idx, byte_offset)
            .min(self.lines.len().saturating_sub(1));
        if target == 0 {
            return self.page_for_anchor(block_idx, byte_offset);
        }

        let body_top = margin_top_px;
        let body_bottom = self.col_height_px as f64 - margin_bottom_px;
        let avail_h = (body_bottom - body_top).max(1.0);

        let mut before_pages = Vec::new();
        let mut end = target;
        while end > 0 {
            let mut used = 0.0f64;
            let mut start = end;
            while start > 0 {
                let line = &self.lines[start - 1];
                let h = if start == end {
                    line.step_px
                } else {
                    line.step_px + line.gap_after_px
                };
                if start < end && used + h > avail_h {
                    break;
                }
                used += h;
                start -= 1;
            }
            if start == end {
                start = end - 1;
            }
            let mut y = body_top;
            let mut ys = Vec::with_capacity(end - start);
            for line in &self.lines[start..end] {
                ys.push(y);
                y += line.step_px + line.gap_after_px;
            }
            before_pages.push(GfxPage {
                line_range: start..end,
                line_ys: ys,
            });
            end = start;
        }
        before_pages.reverse();

        let mut after_pages = Vec::new();
        let mut cur = target;
        while cur < self.lines.len() {
            let mut y = body_top;
            let mut page_end = cur;
            let mut ys = Vec::with_capacity(32);
            while page_end < self.lines.len() {
                let line = &self.lines[page_end];
                if page_end > cur && y + line.step_px > body_bottom {
                    break;
                }
                ys.push(y);
                y += line.step_px + line.gap_after_px;
                page_end += 1;
            }
            if page_end == cur {
                ys.push(y);
                page_end = cur + 1;
            }
            if page_end < self.lines.len()
                && page_end - cur >= 2
                && self.lines[page_end - 1].is_heading
            {
                let mut back = page_end - 1;
                while back > cur && self.lines[back - 1].is_heading {
                    back -= 1;
                }
                if back > cur {
                    ys.truncate(back - cur);
                    page_end = back;
                }
            }
            after_pages.push(GfxPage {
                line_range: cur..page_end,
                line_ys: ys,
            });
            cur = page_end;
        }

        let cur_page = before_pages.len();
        let mut pages = before_pages;
        pages.extend(after_pages);
        if !pages.is_empty() {
            self.pages = pages;
            cur_page.min(self.pages.len() - 1)
        } else {
            0
        }
    }

    pub fn page_progress_fraction(&self, right_page_idx: usize) -> f64 {
        let total = self.lines.len().max(1);
        let end_line = self
            .pages
            .get(right_page_idx)
            .map(|p| p.line_range.end)
            .unwrap_or(total);
        (end_line as f64 / total as f64).clamp(0.0, 1.0)
    }

    pub fn scroll_progress_fraction(&self, scroll_y_px: f64, view_h_px: f64) -> f64 {
        let total = self.total_scroll_height_px.max(1.0);
        ((scroll_y_px + view_h_px) / total).clamp(0.0, 1.0)
    }

    pub fn hit_test_page_image(&self, page_idx: usize, x_px: f64, y_px: f64) -> Option<&ImageRef> {
        let page = self.pages.get(page_idx)?;
        for (offset, line_idx) in page.line_range.clone().enumerate() {
            let line = &self.lines[line_idx];
            if let GfxLineKind::Image {
                image,
                draw_w,
                draw_h,
            } = &line.kind
            {
                let top = page.line_ys[offset];
                if x_px >= line.x_px
                    && x_px <= line.x_px + *draw_w
                    && y_px >= top
                    && y_px <= top + *draw_h
                {
                    return Some(image);
                }
            }
        }
        None
    }

    pub fn hit_test_scroll_image(
        &self,
        scroll_y_px: f64,
        x_px: f64,
        y_px: f64,
    ) -> Option<&ImageRef> {
        let doc_y = scroll_y_px + y_px;
        let start = self
            .lines
            .partition_point(|l| l.scroll_y_px + l.step_px < doc_y);
        for line in &self.lines[start..] {
            if line.scroll_y_px > doc_y {
                break;
            }
            if let GfxLineKind::Image {
                image,
                draw_w,
                draw_h,
            } = &line.kind
                && x_px >= line.x_px
                && x_px <= line.x_px + *draw_w
                && doc_y >= line.scroll_y_px
                && doc_y <= line.scroll_y_px + *draw_h
            {
                return Some(image);
            }
        }
        None
    }

    pub fn hit_test_page_pixel(
        &self,
        doc: &ChapterDoc,
        page_idx: usize,
        x_px: f64,
        y_px: f64,
        clamped: bool,
    ) -> Option<GfxHitResult> {
        let page = self.pages.get(page_idx)?;
        if page.line_range.is_empty() {
            return None;
        }

        let mut best_line: Option<usize> = None;
        let mut best_dist = f64::INFINITY;
        for (offset, line_idx) in page.line_range.clone().enumerate() {
            let line = &self.lines[line_idx];
            if line.kind != GfxLineKind::Text {
                continue;
            }
            let top = page.line_ys[offset];
            let bot = top + line.step_px;
            if y_px >= top && y_px <= bot {
                best_line = Some(line_idx);
                break;
            }
            if clamped {
                let dist = if y_px < top { top - y_px } else { y_px - bot };
                if dist < best_dist {
                    best_dist = dist;
                    best_line = Some(line_idx);
                }
            }
        }

        let line_idx = best_line?;
        self.hit_test_line(doc, &self.lines[line_idx], x_px, clamped)
    }

    pub fn hit_test_scroll_pixel(
        &self,
        doc: &ChapterDoc,
        scroll_y_px: f64,
        x_px: f64,
        y_px: f64,
        clamped: bool,
    ) -> Option<GfxHitResult> {
        if self.lines.is_empty() {
            return None;
        }
        let doc_y = scroll_y_px + y_px;
        let idx = self
            .lines
            .partition_point(|l| l.scroll_y_px + l.step_px < doc_y);

        if let Some(line) = self.lines.get(idx)
            && line.kind == GfxLineKind::Text
            && doc_y >= line.scroll_y_px
            && doc_y <= line.scroll_y_px + line.step_px
        {
            return self.hit_test_line(doc, line, x_px, clamped);
        }

        if !clamped {
            return None;
        }

        let mut best_line: Option<usize> = None;
        let mut best_dist = f64::INFINITY;
        for j in (0..idx).rev() {
            let line = &self.lines[j];
            if line.kind == GfxLineKind::Text {
                let dist = (doc_y - (line.scroll_y_px + line.step_px)).abs();
                best_dist = dist;
                best_line = Some(j);
                break;
            }
        }
        for j in idx..self.lines.len() {
            let line = &self.lines[j];
            if line.kind == GfxLineKind::Text {
                let top = line.scroll_y_px;
                let bot = top + line.step_px;
                let dist = if doc_y < top {
                    top - doc_y
                } else if doc_y > bot {
                    doc_y - bot
                } else {
                    0.0
                };
                if dist < best_dist {
                    best_line = Some(j);
                }
                break;
            }
        }
        let line_idx = best_line?;
        self.hit_test_line(doc, &self.lines[line_idx], x_px, clamped)
    }

    fn hit_test_line(
        &self,
        doc: &ChapterDoc,
        line: &GfxLine,
        x_px: f64,
        clamped: bool,
    ) -> Option<GfxHitResult> {
        let ct = line.ct_line.as_ref()?;
        if !clamped && (x_px < line.x_px - 6.0 || x_px > line.x_px + line.line_width_px + 8.0) {
            return None;
        }
        let rel_x = (x_px - line.x_px).clamp(0.0, line.line_width_px.max(1.0));
        let idx_u16 =
            unsafe { CTLineGetStringIndexForPosition(ct.0, CGPoint { x: rel_x, y: 0.0 }) };
        if idx_u16 < 0 {
            return None;
        }

        let blk_idx = line.block_idx as usize;
        let blk_text = doc.block_text(blk_idx);
        let blk_base = doc.blocks[blk_idx].text_range.start;
        let line_rel_start = line.byte_range.start.saturating_sub(blk_base) as usize;
        let line_rel_end = line.byte_range.end.saturating_sub(blk_base) as usize;
        let line_slice = blk_text.get(line_rel_start..line_rel_end)?;
        if line_slice.is_empty() {
            return None;
        }

        let u16_in_para = (idx_u16 as usize).clamp(line.u16_range.start, line.u16_range.end);
        let u16_in_blk = u16_in_para.saturating_sub(line.prefix_u16);
        let raw_rel_byte =
            utf16_offset_to_utf8(blk_text, u16_in_blk).clamp(line_rel_start, line_rel_end);

        let in_line = raw_rel_byte.saturating_sub(line_rel_start);
        let mut chosen: Option<(usize, usize)> = None;
        for (g_off, g) in line_slice.grapheme_indices(true) {
            let g_end = g_off + g.len();
            chosen = Some((g_off, g_end));
            if in_line < g_end {
                break;
            }
        }
        let (gs, ge) = chosen?;
        Some(GfxHitResult {
            chapter_idx: self.chapter_idx,
            block_idx: line.block_idx,
            byte_start: blk_base + (line_rel_start + gs) as u32,
            byte_end: blk_base + (line_rel_start + ge) as u32,
        })
    }
}

pub struct CoreTextEngine {
    cs: CGColorSpaceRef,
    config: GfxStyleConfig,
    body_font: CTFontRef,
    bold_font: CTFontRef,
    latin_italic_font: CTFontRef,
    code_font: CTFontRef,
    h1_font: CTFontRef,
    h2_font: CTFontRef,
    h3_font: CTFontRef,
    ui_font: CTFontRef,
    note_ref_font: CTFontRef,
    note_ref_offset: CFTypeRef,
    underline_single: CFTypeRef,
    fg_color: CGColorRef,
    muted_color: CGColorRef,
    faint_color: CGColorRef,
    cjk_em_color: CGColorRef,
    quote_color: CGColorRef,
    body_attrs: CFDictionaryRef,
    h1_attrs: CFDictionaryRef,
    h2_attrs: CFDictionaryRef,
    h3_attrs: CFDictionaryRef,
    quote_attrs: CFDictionaryRef,
    code_attrs: CFDictionaryRef,
    muted_attrs: CFDictionaryRef,
    ui_faint_attrs: CFDictionaryRef,
    note_marker_line: OwnedCTLine,
    note_marker_w: f64,
    bar_rgb: Rgb,
    body_ascent: f64,
    h1_ascent: f64,
    h2_ascent: f64,
    h3_ascent: f64,
    ui_ascent: f64,
    resized_img_cache: RefCell<HashMap<(String, u32, u32), Arc<DecodedImage>>>,
}

const K_CF_NUMBER_SINT32: CFIndex = 3;
const K_CF_NUMBER_FLOAT64: CFIndex = 6;

unsafe fn cf_i32(v: i32) -> CFTypeRef {
    unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_SINT32,
            &raw const v as *const c_void,
        )
    }
}

unsafe fn cf_f64(v: f64) -> CFTypeRef {
    unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_FLOAT64,
            &raw const v as *const c_void,
        )
    }
}

unsafe fn make_attr_dict(font: CTFontRef, color: CGColorRef) -> CFDictionaryRef {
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

unsafe impl Send for CoreTextEngine {}

impl CoreTextEngine {
    pub fn new(config: GfxStyleConfig) -> Self {
        let fe = config.font_entry();
        unsafe {
            let cs = CGColorSpaceCreateDeviceRGB();
            let fs = config.font_size_px;
            let body_font = create_font(fe.regular_ps, fs);
            let bold_font = create_font(fe.bold_ps, fs);
            let latin_italic_font = create_font(fe.latin_italic_ps, fs);
            let code_font = create_font("Menlo-Regular", fs * 0.86);
            let h1_font = create_font(fe.bold_ps, fs * 1.48);
            let h2_font = create_font(fe.bold_ps, fs * 1.28);
            let h3_font = create_font(fe.bold_ps, fs * 1.12);
            let ui_font = create_font("PingFangSC-Regular", (fs * 0.68).max(11.0));

            let note_ref_font = create_font("PingFangSC-Regular", fs * 0.62);
            let note_ref_offset = cf_f64(fs * 0.36);
            let underline_single = cf_i32(1);

            let fg_color = create_color(cs, config.fg, 1.0);
            let muted_rgb = blend_rgb(config.fg, config.bg, 0.50);
            let muted_color = create_color(cs, muted_rgb, 1.0);
            let faint_rgb = blend_rgb(config.fg, config.bg, 0.30);
            let faint_color = create_color(cs, faint_rgb, 1.0);
            let cjk_em_rgb = blend_rgb(config.fg, config.bg, 0.78);
            let cjk_em_color = create_color(cs, cjk_em_rgb, 1.0);
            let quote_rgb = blend_rgb(config.fg, config.bg, 0.76);
            let quote_color = create_color(cs, quote_rgb, 1.0);
            let bar_rgb = blend_rgb(config.fg, config.bg, 0.30);

            let body_attrs = make_attr_dict(body_font, fg_color);
            let h1_attrs = make_attr_dict(h1_font, fg_color);
            let h2_attrs = make_attr_dict(h2_font, fg_color);
            let h3_attrs = make_attr_dict(h3_font, fg_color);
            let quote_attrs = make_attr_dict(body_font, quote_color);
            let code_attrs = make_attr_dict(code_font, quote_color);
            let muted_attrs = make_attr_dict(body_font, muted_color);
            let ui_faint_attrs = make_attr_dict(ui_font, faint_color);

            let note_cf = cf_str("✎");
            let note_as = CFAttributedStringCreate(ptr::null(), note_cf, ui_faint_attrs);
            let note_ts = CTTypesetterCreateWithAttributedString(note_as);
            let note_len = CFStringGetLength(note_cf);
            let note_line = CTTypesetterCreateLine(
                note_ts,
                CFRange {
                    location: 0,
                    length: note_len,
                },
            );
            let note_marker_w = CTLineGetTypographicBounds(
                note_line,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            CFRelease(note_ts);
            CFRelease(note_as);
            CFRelease(note_cf);

            let body_ascent = CTFontGetAscent(body_font);
            let h1_ascent = CTFontGetAscent(h1_font);
            let h2_ascent = CTFontGetAscent(h2_font);
            let h3_ascent = CTFontGetAscent(h3_font);
            let ui_ascent = CTFontGetAscent(ui_font);

            Self {
                cs,
                config,
                body_font,
                bold_font,
                latin_italic_font,
                code_font,
                h1_font,
                h2_font,
                h3_font,
                ui_font,
                note_ref_font,
                note_ref_offset,
                underline_single,
                fg_color,
                muted_color,
                faint_color,
                cjk_em_color,
                quote_color,
                body_attrs,
                h1_attrs,
                h2_attrs,
                h3_attrs,
                quote_attrs,
                code_attrs,
                muted_attrs,
                ui_faint_attrs,
                note_marker_line: OwnedCTLine(note_line),
                note_marker_w,
                bar_rgb,
                body_ascent,
                h1_ascent,
                h2_ascent,
                h3_ascent,
                ui_ascent,
                resized_img_cache: RefCell::new(HashMap::with_capacity(8)),
            }
        }
    }

    pub fn config(&self) -> &GfxStyleConfig {
        &self.config
    }

    pub fn layout_chapter(
        &self,
        doc: &ChapterDoc,
        image_dims: &HashMap<String, (u32, u32)>,
    ) -> GfxChapterLayout {
        let t0 = Instant::now();
        let cfg = &self.config;
        let full_text_w = (cfg.col_width_px as f64 - cfg.margin_x_px * 2.0).max(60.0);
        let body_h =
            (cfg.col_height_px as f64 - cfg.margin_top_px - cfg.margin_bottom_px).max(80.0);
        let fs = cfg.font_size_px;
        let base_step = fs * cfg.line_height;
        let para_gap = cfg.para_gap_px();
        let is_cover_page = doc.is_cover_page();

        let (mut lines, _) = self.layout_block_range(
            doc,
            image_dims,
            0..doc.blocks.len(),
            is_cover_page,
            full_text_w,
            body_h,
            fs,
            base_step,
            para_gap,
        );

        let mut sy = cfg.margin_top_px;
        for line in &mut lines {
            line.scroll_y_px = sy;
            sy += line.step_px + line.gap_after_px;
        }
        let total_scroll_height_px = (sy + cfg.margin_bottom_px).max(cfg.col_height_px as f64);

        let body_top = cfg.margin_top_px;
        let body_bottom = cfg.col_height_px as f64 - cfg.margin_bottom_px;
        let mut pages = Vec::new();
        let mut cur = 0usize;

        while cur < lines.len() {
            let mut y = body_top;
            let mut end = cur;
            let mut ys = Vec::with_capacity(32);

            while end < lines.len() {
                let line = &lines[end];
                if end > cur && y + line.step_px > body_bottom {
                    break;
                }
                ys.push(y);
                y += line.step_px + line.gap_after_px;
                end += 1;
            }
            if end == cur {
                ys.push(y);
                end = cur + 1;
            }

            if end < lines.len() && end - cur >= 2 && lines[end - 1].is_heading {
                let mut back = end - 1;
                while back > cur && lines[back - 1].is_heading {
                    back -= 1;
                }
                if back > cur {
                    ys.truncate(back - cur);
                    end = back;
                }
            }

            let pure_cover_or_img = (is_cover_page
                || (doc.blocks.len() == 1
                    && matches!(
                        doc.blocks[0].kind,
                        BlockKind::Image(_) | BlockKind::ImagePlaceholder
                    )))
                && end > cur;
            if pure_cover_or_img {
                let content_h = (ys.last().copied().unwrap_or(body_top) + lines[end - 1].step_px
                    - body_top)
                    .max(0.0);
                let avail_h = (body_bottom - body_top).max(0.0);
                let shift = ((avail_h - content_h) * 0.48).max(0.0);
                for py in &mut ys {
                    *py += shift;
                }
            }

            pages.push(GfxPage {
                line_range: cur..end,
                line_ys: ys,
            });
            cur = end;
        }

        GfxChapterLayout {
            chapter_idx: doc.chapter_idx,
            layout_sig: cfg.layout_signature(),
            col_width_px: cfg.col_width_px,
            col_height_px: cfg.col_height_px,
            lines,
            pages,
            total_scroll_height_px,
            layout_us: t0.elapsed().as_micros() as u64,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_block_range(
        &self,
        doc: &ChapterDoc,
        image_dims: &HashMap<String, (u32, u32)>,
        block_range: Range<usize>,
        is_cover_page: bool,
        full_text_w: f64,
        body_h: f64,
        fs: f64,
        base_step: f64,
        para_gap: f64,
    ) -> (Vec<GfxLine>, f64) {
        let cfg = &self.config;
        let mut lines: Vec<GfxLine> = Vec::with_capacity(block_range.len() * 4);
        let mut para_buf = String::with_capacity(512);
        let mut first_gap_before = 0.0f64;

        for blk_idx in block_range {
            let block = &doc.blocks[blk_idx];
            let blk_text = doc.block_text(blk_idx);
            let blk_start = block.text_range.start;

            if let BlockKind::Image(ref img) = block.kind {
                let is_cover = img.is_cover || is_cover_page || doc.blocks.len() == 1;
                let max_w = if is_cover {
                    (cfg.col_width_px as f64 - cfg.margin_x_px * 1.2).max(60.0)
                } else {
                    full_text_w
                };
                let max_h = if is_cover {
                    (body_h * 0.94).max(120.0)
                } else {
                    (body_h * 0.68).max(120.0)
                };
                let (nat_w, nat_h) = img
                    .intrinsic
                    .or_else(|| image_dims.get(&img.href).copied())
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .unwrap_or((
                        max_w.round() as u32,
                        ((max_w * 0.62).min(max_h)).round() as u32,
                    ));
                let scaled_nat_w = if is_cover {
                    nat_w
                } else {
                    ((nat_w as f64 * cfg.dpi_scale.min(1.5)).round() as u32).max(1)
                };
                let scaled_nat_h = if is_cover {
                    nat_h
                } else {
                    ((nat_h as f64 * cfg.dpi_scale.min(1.5)).round() as u32).max(1)
                };
                let (fit_w, fit_h) = fit_dimensions(
                    scaled_nat_w,
                    scaled_nat_h,
                    max_w.round().max(1.0) as u32,
                    max_h.round().max(1.0) as u32,
                    is_cover,
                );
                let draw_w = fit_w as f64;
                let draw_h = fit_h as f64;
                let x_px = ((cfg.col_width_px as f64 - draw_w) * 0.5).max(0.0);
                lines.push(GfxLine {
                    kind: GfxLineKind::Image {
                        image: img.clone(),
                        draw_w,
                        draw_h,
                    },
                    ct_line: None,
                    block_idx: blk_idx as u32,
                    byte_range: blk_start..block.text_range.end,
                    prefix_u16: 0,
                    u16_range: 0..0,
                    x_px,
                    line_width_px: draw_w,
                    ascent_px: draw_h,
                    step_px: draw_h,
                    gap_after_px: if is_cover { 0.0 } else { para_gap * 1.4 },
                    scroll_y_px: 0.0,
                    is_heading: false,
                    is_quote: false,
                    quote_bar_x: 0.0,
                });
                continue;
            }

            match &block.kind {
                BlockKind::Rule => {
                    lines.push(GfxLine {
                        kind: GfxLineKind::Rule,
                        ct_line: None,
                        block_idx: blk_idx as u32,
                        byte_range: blk_start..blk_start,
                        prefix_u16: 0,
                        u16_range: 0..0,
                        x_px: cfg.margin_x_px,
                        line_width_px: full_text_w,
                        ascent_px: fs * 0.5,
                        step_px: fs * 1.2,
                        gap_after_px: para_gap,
                        scroll_y_px: 0.0,
                        is_heading: false,
                        is_quote: false,
                        quote_bar_x: 0.0,
                    });
                    continue;
                }
                _ => {
                    if blk_text.trim().is_empty() {
                        continue;
                    }
                }
            }

            let is_heading = matches!(block.kind, BlockKind::Heading(_));
            let is_quote = matches!(block.kind, BlockKind::Quote);
            let is_code = matches!(block.kind, BlockKind::CodeBlock);
            let is_placeholder = matches!(block.kind, BlockKind::ImagePlaceholder);

            let (base_attrs, ascent, step, gap_before, gap_after) = match &block.kind {
                BlockKind::Heading(1) => (
                    self.h1_attrs,
                    self.h1_ascent,
                    fs * 1.48 * 1.35,
                    fs * 1.6,
                    fs * 1.5,
                ),
                BlockKind::Heading(2) => (
                    self.h2_attrs,
                    self.h2_ascent,
                    fs * 1.28 * 1.35,
                    fs * 1.3,
                    fs * 1.0,
                ),
                BlockKind::Heading(_) => (
                    self.h3_attrs,
                    self.h3_ascent,
                    fs * 1.12 * 1.35,
                    fs * 1.0,
                    fs * 0.7,
                ),
                BlockKind::Quote => (
                    self.quote_attrs,
                    self.body_ascent,
                    base_step,
                    0.0,
                    para_gap * 1.15,
                ),
                BlockKind::CodeBlock => (
                    self.code_attrs,
                    self.body_ascent * 0.88,
                    fs * 1.32,
                    0.0,
                    para_gap * 1.15,
                ),
                BlockKind::ImagePlaceholder => {
                    (self.muted_attrs, self.body_ascent, base_step, 0.0, para_gap)
                }
                BlockKind::Paragraph
                | BlockKind::ListItem { .. }
                | BlockKind::Rule
                | BlockKind::Image(_) => {
                    (self.body_attrs, self.body_ascent, base_step, 0.0, para_gap)
                }
            };

            if gap_before > 0.0 {
                if let Some(prev) = lines.last_mut() {
                    prev.gap_after_px = prev.gap_after_px.max(gap_before);
                } else {
                    first_gap_before = gap_before;
                }
            }

            let left_pad = match &block.kind {
                BlockKind::Quote => fs * 1.2,
                BlockKind::ListItem { depth, .. } => fs * (1.2 + (*depth as f64) * 0.8),
                BlockKind::CodeBlock => fs * 0.8,
                _ => 0.0,
            };
            let quote_bar_x = cfg.margin_x_px + fs * 0.35;
            let avail_w = (full_text_w - left_pad).max(60.0);

            let (full_para, prefix_u16): (&str, usize) = match &block.kind {
                BlockKind::Paragraph => {
                    let already_indented = blk_text.starts_with('\u{3000}');
                    let want_indent = cfg.first_line_indent
                        && !block.centered
                        && !block.explicit_no_indent
                        && !already_indented;
                    if want_indent {
                        para_buf.clear();
                        para_buf.push_str("\u{3000}\u{3000}");
                        para_buf.push_str(blk_text);
                        (para_buf.as_str(), 2)
                    } else {
                        (blk_text, 0)
                    }
                }
                BlockKind::ListItem { marker, .. } => {
                    para_buf.clear();
                    para_buf.push_str(marker);
                    para_buf.push(' ');
                    let p_u16 = fast_utf16_len(&para_buf);
                    para_buf.push_str(blk_text);
                    (para_buf.as_str(), p_u16)
                }
                _ => (blk_text, 0),
            };

            self.layout_paragraph_lines(
                doc,
                blk_idx,
                full_para,
                prefix_u16,
                blk_start,
                base_attrs,
                avail_w,
                cfg.margin_x_px + left_pad,
                block.centered || is_placeholder,
                cfg.justify && !is_heading && !is_code && !block.centered && !is_placeholder,
                ascent,
                step,
                is_heading,
                is_quote,
                quote_bar_x,
                &mut lines,
            );
            if let Some(last) = lines.last_mut() {
                last.gap_after_px = gap_after;
            }
        }

        (lines, first_gap_before)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_paragraph_lines(
        &self,
        doc: &ChapterDoc,
        blk_idx: usize,
        full_para: &str,
        prefix_u16: usize,
        blk_start: u32,
        base_attrs: CFDictionaryRef,
        avail_w: f64,
        base_x: f64,
        centered: bool,
        justify: bool,
        ascent: f64,
        step: f64,
        is_heading: bool,
        is_quote: bool,
        quote_bar_x: f64,
        out: &mut Vec<GfxLine>,
    ) {
        let blk_text = doc.block_text(blk_idx);

        if full_para.contains('\n') {
            let mut byte_cursor = 0usize;
            for (seg_idx, seg) in full_para.split('\n').enumerate() {
                let seg_prefix_u16 = if seg_idx == 0 { prefix_u16 } else { 0 };
                let seg_blk_start = blk_start + byte_cursor as u32;
                let seg_text = if seg_idx == 0 {
                    let prefix_bytes = full_para.len() - blk_text.len();
                    &seg[prefix_bytes.min(seg.len())..]
                } else {
                    seg
                };
                self.layout_single_segment(
                    doc,
                    blk_idx,
                    seg,
                    seg_text,
                    seg_prefix_u16,
                    seg_blk_start,
                    base_attrs,
                    avail_w,
                    base_x,
                    centered,
                    justify,
                    ascent,
                    step,
                    is_heading,
                    is_quote,
                    quote_bar_x,
                    false,
                    out,
                );
                if seg_idx == 0 {
                    let prefix_bytes = full_para.len() - blk_text.len();
                    byte_cursor += seg.len().saturating_sub(prefix_bytes) + 1;
                } else {
                    byte_cursor += seg.len() + 1;
                }
            }
            return;
        }

        self.layout_single_segment(
            doc,
            blk_idx,
            full_para,
            blk_text,
            prefix_u16,
            blk_start,
            base_attrs,
            avail_w,
            base_x,
            centered,
            justify,
            ascent,
            step,
            is_heading,
            is_quote,
            quote_bar_x,
            true,
            out,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_single_segment(
        &self,
        doc: &ChapterDoc,
        blk_idx: usize,
        text: &str,
        blk_text_slice: &str,
        prefix_u16: usize,
        blk_start: u32,
        base_attrs: CFDictionaryRef,
        avail_w: f64,
        base_x: f64,
        centered: bool,
        justify: bool,
        ascent: f64,
        step: f64,
        is_heading: bool,
        is_quote: bool,
        quote_bar_x: f64,
        apply_runs: bool,
        out: &mut Vec<GfxLine>,
    ) {
        if text.is_empty() {
            return;
        }

        unsafe {
            let cf_s = cf_str(text);
            let total_u16 = CFStringGetLength(cf_s);
            let immutable = CFAttributedStringCreate(ptr::null(), cf_s, base_attrs);

            let block_runs = if apply_runs && !is_heading {
                doc.block_runs(blk_idx)
            } else {
                &[]
            };
            let has_styled_runs = block_runs.iter().any(|r| !r.style.is_empty());

            let ts = if has_styled_runs {
                let mutable =
                    CFAttributedStringCreateMutableCopy(ptr::null(), total_u16, immutable);
                CFRelease(immutable);

                let mut u16_cursor = prefix_u16;
                let mut prev_byte = doc.blocks[blk_idx].text_range.start as usize;
                for run in block_runs {
                    let rs = run.text_range.start as usize;
                    let re = run.text_range.end as usize;
                    if rs > prev_byte {
                        u16_cursor += fast_utf16_len(&doc.text[prev_byte..rs]);
                    }
                    let slice = &doc.text[rs..re];
                    let run_u16 = fast_utf16_len(slice);
                    if run_u16 > 0 && !run.style.is_empty() {
                        let range = CFRange {
                            location: u16_cursor as CFIndex,
                            length: run_u16 as CFIndex,
                        };
                        if (range.location + range.length) <= total_u16 {
                            let is_note_ref = run.style.contains(StyleFlags::LINK)
                                && doc
                                    .link_at(run.text_range.start)
                                    .is_some_and(|l| doc.is_note_ref(l));
                            if is_note_ref {
                                for (name, value) in [
                                    (kCTFontAttributeName, self.note_ref_font),
                                    (kCTForegroundColorAttributeName, self.muted_color),
                                    (kCTBaselineOffsetAttributeName, self.note_ref_offset),
                                ] {
                                    CFAttributedStringSetAttribute(mutable, range, name, value);
                                }
                                u16_cursor += run_u16;
                                prev_byte = re;
                                continue;
                            }
                            if run.style.contains(StyleFlags::LINK) {
                                for (name, value) in [
                                    (kCTUnderlineStyleAttributeName, self.underline_single),
                                    (kCTUnderlineColorAttributeName, self.faint_color),
                                ] {
                                    CFAttributedStringSetAttribute(mutable, range, name, value);
                                }
                            }
                            if run.style.contains(StyleFlags::CODE) {
                                CFAttributedStringSetAttribute(
                                    mutable,
                                    range,
                                    kCTFontAttributeName,
                                    self.code_font,
                                );
                            } else if run.style.contains(StyleFlags::BOLD) {
                                CFAttributedStringSetAttribute(
                                    mutable,
                                    range,
                                    kCTFontAttributeName,
                                    self.bold_font,
                                );
                            } else if run.style.contains(StyleFlags::ITALIC) {
                                if contains_cjk(slice) {
                                    CFAttributedStringSetAttribute(
                                        mutable,
                                        range,
                                        kCTForegroundColorAttributeName,
                                        self.cjk_em_color,
                                    );
                                } else {
                                    CFAttributedStringSetAttribute(
                                        mutable,
                                        range,
                                        kCTFontAttributeName,
                                        self.latin_italic_font,
                                    );
                                }
                            }
                        }
                    }
                    u16_cursor += run_u16;
                    prev_byte = re;
                }
                let ts = CTTypesetterCreateWithAttributedString(mutable);
                CFRelease(mutable);
                ts
            } else {
                let ts = CTTypesetterCreateWithAttributedString(immutable);
                CFRelease(immutable);
                ts
            };

            let mut start: CFIndex = 0;
            let mut cur_byte = 0usize;
            let mut cur_u16 = 0usize;

            while start < total_u16 {
                let count = CTTypesetterSuggestLineBreak(ts, start, avail_w);
                if count <= 0 {
                    break;
                }
                let is_last = start + count >= total_u16;
                let raw_line = CTTypesetterCreateLine(
                    ts,
                    CFRange {
                        location: start,
                        length: count,
                    },
                );
                let mut line_w = CTLineGetTypographicBounds(
                    raw_line,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );

                let final_line = if justify && !is_last && line_w >= avail_w * 0.62 {
                    let just = CTLineCreateJustifiedLine(raw_line, 1.0, avail_w);
                    if !just.is_null() {
                        CFRelease(raw_line);
                        line_w = avail_w;
                        just
                    } else {
                        raw_line
                    }
                } else {
                    raw_line
                };

                let x_px = if centered {
                    base_x + ((avail_w - line_w) * 0.5).max(0.0)
                } else {
                    base_x
                };

                let start_u16 = start as usize;
                let end_u16 = (start + count) as usize;
                let b_start = advance_utf16_to_utf8(
                    blk_text_slice,
                    &mut cur_byte,
                    &mut cur_u16,
                    start_u16.saturating_sub(prefix_u16),
                );
                let b_end = advance_utf16_to_utf8(
                    blk_text_slice,
                    &mut cur_byte,
                    &mut cur_u16,
                    end_u16.saturating_sub(prefix_u16),
                );

                out.push(GfxLine {
                    kind: GfxLineKind::Text,
                    ct_line: Some(OwnedCTLine(final_line)),
                    block_idx: blk_idx as u32,
                    byte_range: (blk_start + b_start as u32)..(blk_start + b_end as u32),
                    prefix_u16,
                    u16_range: start_u16..end_u16,
                    x_px,
                    line_width_px: line_w,
                    ascent_px: ascent,
                    step_px: step,
                    gap_after_px: 0.0,
                    scroll_y_px: 0.0,
                    is_heading,
                    is_quote,
                    quote_bar_x,
                });
                start += count;
            }

            CFRelease(ts);
            CFRelease(cf_s);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_paged_canvas_into_slice(
        &self,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        canvas_w: u32,
        canvas_h: u32,
        right_col_x_px: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) -> GfxRasterMeta {
        let t0 = Instant::now();
        let w = canvas_w as usize;
        let h = canvas_h as usize;
        debug_assert_eq!(rgba_out.len(), w * h * 4);
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }

        let mut meta = GfxRasterMeta::default();
        let mut note_last: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);

            if let Some(page) = layout.pages.get(left_page_idx) {
                self.paint_page_into_ctx(
                    ctx,
                    doc,
                    layout,
                    page,
                    0.0,
                    0.0,
                    h as f64,
                    overlays,
                    images,
                    &mut meta,
                    &mut note_last,
                );
            }

            if let Some(rp_idx) = right_page_idx
                && let Some(page) = layout.pages.get(rp_idx)
            {
                self.paint_page_into_ctx(
                    ctx,
                    doc,
                    layout,
                    page,
                    right_col_x_px,
                    0.0,
                    h as f64,
                    overlays,
                    images,
                    &mut meta,
                    &mut note_last,
                );
            }

            self.draw_note_markers(ctx, h as f64, &note_last, &mut meta);

            CGContextRelease(ctx);
        }

        meta.raster_us = t0.elapsed().as_micros() as u64;
        meta
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_paged_canvas(
        &self,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        canvas_w: u32,
        canvas_h: u32,
        right_col_x_px: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut Vec<u8>,
    ) -> GfxRasterMeta {
        rgba_out.resize(canvas_w as usize * canvas_h as usize * 4, 0);
        self.rasterize_paged_canvas_into_slice(
            doc,
            layout,
            left_page_idx,
            right_page_idx,
            canvas_w,
            canvas_h,
            right_col_x_px,
            overlays,
            images,
            rgba_out,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_paged_full_window(
        &self,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        full_w: u32,
        full_h: u32,
        header_h: f64,
        footer_h: f64,
        body_left_x: f64,
        body_right_x: f64,
        body_area_left: f64,
        body_area_w: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        settings: &Settings,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut Vec<u8>,
    ) -> GfxRasterMeta {
        let t0 = Instant::now();
        let w = full_w as usize;
        let h = full_h as usize;
        rgba_out.resize(w * h * 4, 0);
        if self.config.transparent_bg {
            rgba_out.fill(0);
        }

        let mut meta = GfxRasterMeta::default();
        let mut note_last: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();
        ui_hits.clear();
        let hide_body = chrome.too_small || chrome.has_narrow_toc_overlay();

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);

            if !hide_body {
                if let Some(page) = layout.pages.get(left_page_idx) {
                    self.paint_page_into_ctx(
                        ctx,
                        doc,
                        layout,
                        page,
                        body_left_x,
                        header_h,
                        h as f64,
                        overlays,
                        images,
                        &mut meta,
                        &mut note_last,
                    );
                }

                if let Some(rp_idx) = right_page_idx
                    && let Some(page) = layout.pages.get(rp_idx)
                {
                    self.paint_page_into_ctx(
                        ctx,
                        doc,
                        layout,
                        page,
                        body_right_x,
                        header_h,
                        h as f64,
                        overlays,
                        images,
                        &mut meta,
                        &mut note_last,
                    );
                }

                self.draw_note_markers(ctx, h as f64, &note_last, &mut meta);
                for (mx, my, mw, mh, id) in &meta.note_markers_px {
                    ui_hits.note_markers.push((
                        PxRect {
                            left: *mx - 4.0,
                            top: *my,
                            right: *mx + *mw + 6.0,
                            bottom: *my + *mh,
                        },
                        id.clone(),
                    ));
                }
            }

            chrome_renderer.paint_all_chrome(
                ctx,
                w as f64,
                h as f64,
                header_h,
                footer_h,
                body_area_left,
                body_area_w,
                chrome,
                settings,
                meta.selection_anchor_px,
                meta.active_hl_anchor_px,
                ui_hits,
            );

            CGContextRelease(ctx);
        }

        meta.raster_us = t0.elapsed().as_micros() as u64;
        meta
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_scroll_full_window(
        &self,
        segments: &[ScrollSegment<'_>],
        scroll_y_px: f64,
        full_w: u32,
        full_h: u32,
        header_h: f64,
        footer_h: f64,
        body_left_x: f64,
        body_col_w: f64,
        body_area_left: f64,
        body_area_w: f64,
        images: &HashMap<String, Arc<DecodedImage>>,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        settings: &Settings,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut Vec<u8>,
    ) -> GfxRasterMeta {
        let t0 = Instant::now();
        let w = full_w as usize;
        let h = full_h as usize;
        rgba_out.resize(w * h * 4, 0);
        if self.config.transparent_bg {
            rgba_out.fill(0);
        }

        let mut meta = GfxRasterMeta::default();
        let mut note_last: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();
        ui_hits.clear();
        let hide_body = chrome.too_small || chrome.has_narrow_toc_overlay();
        let view_h = (h as f64 - header_h - footer_h).max(1.0);
        let bottom_doc = scroll_y_px + view_h;

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);

            if !hide_body {
                CGContextSaveGState(ctx);
                CGContextClipToRect(
                    ctx,
                    CGRect {
                        x: body_left_x,
                        y: footer_h,
                        w: body_col_w,
                        h: view_h,
                    },
                );

                for seg in segments {
                    if let Some(div_title) = seg.divider_label() {
                        let div_y_doc = seg.y_offset_px - seg.divider_height_px * 0.5;
                        if div_y_doc >= scroll_y_px - 60.0 && div_y_doc <= bottom_doc + 60.0 {
                            let screen_y = header_h + (div_y_doc - scroll_y_px);
                            self.draw_chapter_divider_at(
                                ctx,
                                div_title,
                                body_left_x,
                                body_col_w,
                                h as f64,
                                screen_y,
                            );
                        }
                    }

                    let start_idx = seg.layout.lines.partition_point(|l| {
                        seg.y_offset_px + l.scroll_y_px + l.step_px < scroll_y_px
                    });
                    for line in &seg.layout.lines[start_idx..] {
                        let doc_top = seg.y_offset_px + line.scroll_y_px;
                        if doc_top > bottom_doc {
                            break;
                        }
                        let screen_y_top = header_h + (doc_top - scroll_y_px);
                        self.paint_single_line(
                            ctx,
                            seg.doc,
                            seg.layout,
                            line,
                            body_left_x,
                            screen_y_top,
                            h as f64,
                            &seg.overlays,
                            images,
                            &mut meta,
                            &mut note_last,
                        );
                    }
                }

                self.draw_note_markers(ctx, h as f64, &note_last, &mut meta);
                for (mx, my, mw, mh, id) in &meta.note_markers_px {
                    ui_hits.note_markers.push((
                        PxRect {
                            left: *mx - 4.0,
                            top: *my,
                            right: *mx + *mw + 6.0,
                            bottom: *my + *mh,
                        },
                        id.clone(),
                    ));
                }
                CGContextRestoreGState(ctx);
            }

            chrome_renderer.paint_all_chrome(
                ctx,
                w as f64,
                h as f64,
                header_h,
                footer_h,
                body_area_left,
                body_area_w,
                chrome,
                settings,
                meta.selection_anchor_px,
                meta.active_hl_anchor_px,
                ui_hits,
            );

            CGContextRelease(ctx);
        }

        meta.raster_us = t0.elapsed().as_micros() as u64;
        meta
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_floating_overlay_tight_into_slice(
        &self,
        full_w: u32,
        full_h: u32,
        header_h: f64,
        footer_h: f64,
        box_x_px: u32,
        box_y_px: u32,
        box_w_px: u32,
        box_h_px: u32,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        settings: &Settings,
        selection_anchor_px: Option<PxRect>,
        active_hl_anchor_px: Option<PxRect>,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) -> u64 {
        let t0 = Instant::now();
        let w = box_w_px.max(1) as usize;
        let h = box_h_px.max(1) as usize;
        debug_assert_eq!(rgba_out.len(), w * h * 4);
        if !pre_zeroed {
            rgba_out.fill(0);
        }

        unsafe {
            let ctx = CGBitmapContextCreate(
                rgba_out.as_mut_ptr() as *mut c_void,
                w,
                h,
                8,
                w * 4,
                self.cs,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG,
            );
            CGContextSetAllowsAntialiasing(ctx, true);
            CGContextSetShouldAntialias(ctx, true);
            CGContextSetShouldSmoothFonts(ctx, false);
            CGContextSetAllowsFontSubpixelPositioning(ctx, true);
            CGContextSetShouldSubpixelPositionFonts(ctx, true);

            let tx = -(box_x_px as f64);
            let ty = -(full_h as f64 - (box_y_px as f64 + h as f64));
            CGContextTranslateCTM(ctx, tx, ty);

            chrome_renderer.paint_floating_overlay_only(
                ctx,
                full_w as f64,
                full_h as f64,
                header_h,
                footer_h,
                chrome,
                settings,
                selection_anchor_px,
                active_hl_anchor_px,
                ui_hits,
            );

            CGContextRelease(ctx);
        }
        t0.elapsed().as_micros() as u64
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_floating_overlay_tight(
        &self,
        full_w: u32,
        full_h: u32,
        header_h: f64,
        footer_h: f64,
        box_x_px: u32,
        box_y_px: u32,
        box_w_px: u32,
        box_h_px: u32,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        settings: &Settings,
        selection_anchor_px: Option<PxRect>,
        active_hl_anchor_px: Option<PxRect>,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut Vec<u8>,
    ) -> u64 {
        rgba_out.resize(box_w_px.max(1) as usize * box_h_px.max(1) as usize * 4, 0);
        self.rasterize_floating_overlay_tight_into_slice(
            full_w,
            full_h,
            header_h,
            footer_h,
            box_x_px,
            box_y_px,
            box_w_px,
            box_h_px,
            chrome,
            chrome_renderer,
            settings,
            selection_anchor_px,
            active_hl_anchor_px,
            ui_hits,
            rgba_out,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_opaque_overlay_full_into_slice(
        &self,
        full_w: u32,
        full_h: u32,
        footer_h: f64,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) -> u64 {
        let t0 = Instant::now();
        let w = full_w.max(1) as usize;
        let h = full_h.max(1) as usize;
        debug_assert_eq!(rgba_out.len(), w * h * 4);
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);
            if chrome.too_small {
                chrome_renderer.draw_too_small(ctx, w as f64, h as f64);
            } else if let Some(panel) = &chrome.panel {
                chrome_renderer.draw_panel(ctx, w as f64, h as f64, panel, ui_hits);
                if let Some((txt, align)) = &chrome.notice_toast {
                    chrome_renderer.draw_footer_bar(
                        ctx,
                        h as f64,
                        footer_h,
                        (20.0, w as f64 - 20.0),
                        "",
                        chrome.chrome_faded,
                        Some((txt.as_str(), *align)),
                    );
                }
            }
            CGContextRelease(ctx);
        }
        t0.elapsed().as_micros() as u64
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_opaque_overlay_full(
        &self,
        full_w: u32,
        full_h: u32,
        footer_h: f64,
        chrome: &GfxChromeState,
        chrome_renderer: &ChromeRenderer,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut Vec<u8>,
    ) -> u64 {
        rgba_out.resize(full_w.max(1) as usize * full_h.max(1) as usize * 4, 0);
        self.rasterize_opaque_overlay_full_into_slice(
            full_w,
            full_h,
            footer_h,
            chrome,
            chrome_renderer,
            ui_hits,
            rgba_out,
            false,
        )
    }

    pub fn selection_vertical_bounds_paged(
        &self,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        selection: Selection,
    ) -> Option<(f64, f64)> {
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for page_idx in std::iter::once(left_page_idx).chain(right_page_idx) {
            if let Some(page) = layout.pages.get(page_idx) {
                for (offset, line_idx) in page.line_range.clone().enumerate() {
                    let line = &layout.lines[line_idx];
                    if line.kind == GfxLineKind::Text
                        && selection_overlap_for_line(
                            selection,
                            layout.chapter_idx,
                            &line.byte_range,
                        )
                        .is_some()
                    {
                        let top = page.line_ys[offset];
                        let bot = top + line.step_px;
                        min_y = min_y.min(top);
                        max_y = max_y.max(bot);
                    }
                }
            }
        }
        if min_y.is_finite() {
            Some((min_y, max_y))
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_paged_band_into_slice(
        &self,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        canvas_w: u32,
        canvas_h: u32,
        band_y_px: u32,
        band_h_px: u32,
        right_col_x_px: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) -> GfxRasterMeta {
        let t0 = Instant::now();
        let w = canvas_w.max(1) as usize;
        let bh = band_h_px.max(1) as usize;
        debug_assert_eq!(rgba_out.len(), w * bh * 4);
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }

        let mut meta = GfxRasterMeta::default();
        let mut note_last: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();
        let band_top = band_y_px as f64;
        let band_bot = band_top + bh as f64;
        let full_h = canvas_h as f64;

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, bh);
            let ty = -(full_h - (band_top + bh as f64));
            CGContextTranslateCTM(ctx, 0.0, ty);

            for (p_idx, col_x) in std::iter::once((left_page_idx, 0.0))
                .chain(right_page_idx.map(|rp| (rp, right_col_x_px)))
            {
                if let Some(page) = layout.pages.get(p_idx) {
                    for (offset, line_idx) in page.line_range.clone().enumerate() {
                        let line = &layout.lines[line_idx];
                        let y_top = page.line_ys[offset];
                        let y_bot = y_top + line.step_px;
                        if y_bot < band_top - 8.0 || y_top > band_bot + 8.0 {
                            if let Some(sel) = overlays.selection
                                && line.kind == GfxLineKind::Text
                                && let Some(ct) = &line.ct_line
                                && let Some((ov_s, ov_e)) = selection_overlap_for_line(
                                    sel,
                                    layout.chapter_idx,
                                    &line.byte_range,
                                )
                                && let Some((x0, x1)) = self.byte_span_to_line_x(
                                    doc,
                                    line,
                                    ct.0,
                                    ov_s,
                                    ov_e,
                                    col_x + line.x_px,
                                )
                            {
                                let px_rect = PxRect {
                                    left: x0,
                                    top: y_top,
                                    right: x1,
                                    bottom: y_top + line.step_px,
                                };
                                match &mut meta.selection_anchor_px {
                                    Some(r) => r.expand(px_rect),
                                    None => meta.selection_anchor_px = Some(px_rect),
                                }
                            }
                            continue;
                        }
                        self.paint_single_line(
                            ctx,
                            doc,
                            layout,
                            line,
                            col_x,
                            y_top,
                            full_h,
                            overlays,
                            images,
                            &mut meta,
                            &mut note_last,
                        );
                    }
                }
            }

            self.draw_note_markers(ctx, full_h, &note_last, &mut meta);
            CGContextRelease(ctx);
        }

        meta.raster_us = t0.elapsed().as_micros() as u64;
        meta
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_paged_band(
        &self,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        left_page_idx: usize,
        right_page_idx: Option<usize>,
        canvas_w: u32,
        canvas_h: u32,
        band_y_px: u32,
        band_h_px: u32,
        right_col_x_px: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut Vec<u8>,
    ) -> GfxRasterMeta {
        rgba_out.resize(canvas_w.max(1) as usize * band_h_px.max(1) as usize * 4, 0);
        self.rasterize_paged_band_into_slice(
            doc,
            layout,
            left_page_idx,
            right_page_idx,
            canvas_w,
            canvas_h,
            band_y_px,
            band_h_px,
            right_col_x_px,
            overlays,
            images,
            rgba_out,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compute_scroll_overlay_anchors(
        &self,
        segments: &[ScrollSegment<'_>],
        scroll_y_px: f64,
        view_h_px: f64,
        header_h: f64,
        body_left_x: f64,
    ) -> (Option<PxRect>, Option<PxRect>) {
        let mut sel_anchor: Option<PxRect> = None;
        let mut hl_anchor: Option<PxRect> = None;
        let bottom_doc = scroll_y_px + view_h_px;

        for seg in segments {
            let start_idx = seg
                .layout
                .lines
                .partition_point(|l| seg.y_offset_px + l.scroll_y_px + l.step_px < scroll_y_px);
            for line in &seg.layout.lines[start_idx..] {
                let doc_top = seg.y_offset_px + line.scroll_y_px;
                if doc_top > bottom_doc {
                    break;
                }
                if line.kind != GfxLineKind::Text {
                    continue;
                }
                let Some(ct) = &line.ct_line else {
                    continue;
                };
                let draw_x = body_left_x + line.x_px;
                let screen_y_top = header_h + (doc_top - scroll_y_px);

                if let Some(target_hl_id) = seg.overlays.active_hl_popover_id {
                    for hl in seg.overlays.highlights {
                        if hl.id.as_str() == target_hl_id
                            && line.byte_range.start < hl.doc_end
                            && line.byte_range.end > hl.doc_start
                        {
                            let ov_s = line.byte_range.start.max(hl.doc_start);
                            let ov_e = line.byte_range.end.min(hl.doc_end);
                            if let Some((x0, x1)) = unsafe {
                                self.byte_span_to_line_x(seg.doc, line, ct.0, ov_s, ov_e, draw_x)
                            } {
                                let r = PxRect {
                                    left: x0,
                                    top: screen_y_top,
                                    right: x1,
                                    bottom: screen_y_top + line.step_px,
                                };
                                match &mut hl_anchor {
                                    Some(acc) => acc.expand(r),
                                    None => hl_anchor = Some(r),
                                }
                            }
                        }
                    }
                }

                if let Some(sel) = seg.overlays.selection
                    && let Some((ov_s, ov_e)) =
                        selection_overlap_for_line(sel, seg.layout.chapter_idx, &line.byte_range)
                    && let Some((x0, x1)) =
                        unsafe { self.byte_span_to_line_x(seg.doc, line, ct.0, ov_s, ov_e, draw_x) }
                {
                    let r = PxRect {
                        left: x0,
                        top: screen_y_top,
                        right: x1,
                        bottom: screen_y_top + line.step_px,
                    };
                    match &mut sel_anchor {
                        Some(acc) => acc.expand(r),
                        None => sel_anchor = Some(r),
                    }
                }
            }
        }
        (sel_anchor, hl_anchor)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_header_strip_into_slice(
        &self,
        full_w: u32,
        header_h: u32,
        area_left: f64,
        area_w: f64,
        title: Option<&str>,
        faded: bool,
        chrome_renderer: &ChromeRenderer,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) {
        let w = full_w as usize;
        let h = header_h as usize;
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }
        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);
            if let Some(t) = title {
                chrome_renderer
                    .draw_header_bar(ctx, h as f64, h as f64, area_left, area_w, t, faded);
            }
            CGContextRelease(ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_header_strip(
        &self,
        full_w: u32,
        header_h: u32,
        area_left: f64,
        area_w: f64,
        title: Option<&str>,
        faded: bool,
        chrome_renderer: &ChromeRenderer,
        rgba_out: &mut Vec<u8>,
    ) {
        rgba_out.resize(full_w as usize * header_h as usize * 4, 0);
        self.rasterize_header_strip_into_slice(
            full_w,
            header_h,
            area_left,
            area_w,
            title,
            faded,
            chrome_renderer,
            rgba_out,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_footer_strip_into_slice(
        &self,
        full_w: u32,
        footer_h: u32,
        span: (f64, f64),
        right_label: &str,
        faded: bool,
        notice: Option<(&str, ToastAlign)>,
        chrome_renderer: &ChromeRenderer,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) {
        let w = full_w as usize;
        let h = footer_h as usize;
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }
        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);
            chrome_renderer.draw_footer_bar(
                ctx,
                h as f64,
                h as f64,
                span,
                right_label,
                faded,
                notice,
            );
            CGContextRelease(ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_footer_strip(
        &self,
        full_w: u32,
        footer_h: u32,
        span: (f64, f64),
        right_label: &str,
        faded: bool,
        notice: Option<(&str, ToastAlign)>,
        chrome_renderer: &ChromeRenderer,
        rgba_out: &mut Vec<u8>,
    ) {
        rgba_out.resize(full_w as usize * footer_h as usize * 4, 0);
        self.rasterize_footer_strip_into_slice(
            full_w,
            footer_h,
            span,
            right_label,
            faded,
            notice,
            chrome_renderer,
            rgba_out,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_sidebar_strip_into_slice(
        &self,
        sidebar_w: u32,
        full_h: u32,
        panel: &GfxPanelSnapshot,
        chrome_renderer: &ChromeRenderer,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) {
        let w = sidebar_w as usize;
        let h = full_h as usize;
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }
        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);
            chrome_renderer.draw_panel(ctx, w as f64 * 3.0, h as f64, panel, ui_hits);
            CGContextRelease(ctx);
        }
    }

    pub fn rasterize_sidebar_strip(
        &self,
        sidebar_w: u32,
        full_h: u32,
        panel: &GfxPanelSnapshot,
        chrome_renderer: &ChromeRenderer,
        ui_hits: &mut GfxUiHitMap,
        rgba_out: &mut Vec<u8>,
    ) {
        rgba_out.resize(sidebar_w as usize * full_h as usize * 4, 0);
        self.rasterize_sidebar_strip_into_slice(
            sidebar_w,
            full_h,
            panel,
            chrome_renderer,
            ui_hits,
            rgba_out,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_scroll_strip_into_slice(
        &self,
        segments: &[ScrollSegment<'_>],
        strip_top_px: f64,
        canvas_w: u32,
        strip_h: u32,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut [u8],
        pre_zeroed: bool,
    ) -> GfxRasterMeta {
        let t0 = Instant::now();
        let w = canvas_w as usize;
        let h = strip_h as usize;
        debug_assert_eq!(rgba_out.len(), w * h * 4);
        if self.config.transparent_bg && !pre_zeroed {
            rgba_out.fill(0);
        }

        let mut meta = GfxRasterMeta::default();
        let mut note_last: HashMap<String, (f64, f64, f64, f64)> = HashMap::new();
        let strip_bottom_px = strip_top_px + h as f64;

        unsafe {
            let ctx = self.begin_bitmap_context(rgba_out, w, h);

            for seg in segments {
                if let Some(div_title) = seg.divider_label() {
                    let div_y_doc = seg.y_offset_px - seg.divider_height_px * 0.5;
                    if div_y_doc >= strip_top_px - 60.0 && div_y_doc <= strip_bottom_px + 60.0 {
                        let local_y = div_y_doc - strip_top_px;
                        self.draw_chapter_divider(ctx, div_title, w as f64, h as f64, local_y);
                    }
                }

                let start_idx = seg.layout.lines.partition_point(|l| {
                    seg.y_offset_px + l.scroll_y_px + l.step_px < strip_top_px
                });
                for line in &seg.layout.lines[start_idx..] {
                    let doc_top = seg.y_offset_px + line.scroll_y_px;
                    if doc_top > strip_bottom_px {
                        break;
                    }
                    let y_top = doc_top - strip_top_px;
                    self.paint_single_line(
                        ctx,
                        seg.doc,
                        seg.layout,
                        line,
                        0.0,
                        y_top,
                        h as f64,
                        &seg.overlays,
                        images,
                        &mut meta,
                        &mut note_last,
                    );
                }
            }

            self.draw_note_markers(ctx, h as f64, &note_last, &mut meta);
            CGContextRelease(ctx);
        }

        meta.raster_us = t0.elapsed().as_micros() as u64;
        meta
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_scroll_strip(
        &self,
        segments: &[ScrollSegment<'_>],
        strip_top_px: f64,
        canvas_w: u32,
        strip_h: u32,
        images: &HashMap<String, Arc<DecodedImage>>,
        rgba_out: &mut Vec<u8>,
    ) -> GfxRasterMeta {
        rgba_out.resize(canvas_w as usize * strip_h as usize * 4, 0);
        self.rasterize_scroll_strip_into_slice(
            segments,
            strip_top_px,
            canvas_w,
            strip_h,
            images,
            rgba_out,
            false,
        )
    }

    pub fn rasterize_lightbox(
        &self,
        image: &DecodedImage,
        canvas_w: u32,
        canvas_h: u32,
        rgba_out: &mut Vec<u8>,
    ) -> u64 {
        let t0 = Instant::now();
        let w = canvas_w as usize;
        let h = canvas_h as usize;
        rgba_out.resize(w * h * 4, 0);

        unsafe {
            let ctx = CGBitmapContextCreate(
                rgba_out.as_mut_ptr() as *mut c_void,
                w,
                h,
                8,
                w * 4,
                self.cs,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG,
            );
            CGContextSetRGBFillColor(
                ctx,
                self.config.bg.r as f64 / 255.0,
                self.config.bg.g as f64 / 255.0,
                self.config.bg.b as f64 / 255.0,
                1.0,
            );
            CGContextFillRect(
                ctx,
                CGRect {
                    x: 0.0,
                    y: 0.0,
                    w: w as f64,
                    h: h as f64,
                },
            );

            let pad_x = (w as f64 * 0.05).max(16.0);
            let pad_y = (h as f64 * 0.05).max(16.0);
            let avail_w = (w as f64 - pad_x * 2.0).max(32.0).round() as u32;
            let avail_h = (h as f64 - pad_y * 2.0).max(32.0).round() as u32;
            let (fit_w, fit_h) = image.fit_within_allow_upscale(avail_w, avail_h);
            let draw_w = fit_w as f64;
            let draw_h = fit_h as f64;
            let x = (w as f64 - draw_w) * 0.5;
            let y = (h as f64 - draw_h) * 0.5;
            if let Ok(resized) = image.resize_to(fit_w, fit_h) {
                self.draw_decoded_image(ctx, &resized, x, y, draw_w, draw_h);
            } else {
                self.draw_decoded_image(ctx, image, x, y, draw_w, draw_h);
            }
            CGContextRelease(ctx);
        }
        t0.elapsed().as_micros() as u64
    }

    unsafe fn begin_bitmap_context(&self, rgba_out: &mut [u8], w: usize, h: usize) -> CGContextRef {
        unsafe {
            let ctx = CGBitmapContextCreate(
                rgba_out.as_mut_ptr() as *mut c_void,
                w,
                h,
                8,
                w * 4,
                self.cs,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG,
            );
            CGContextSetAllowsAntialiasing(ctx, true);
            CGContextSetShouldAntialias(ctx, true);
            CGContextSetShouldSmoothFonts(
                ctx,
                !self.config.transparent_bg && self.config.dpi_scale < 1.5,
            );
            CGContextSetAllowsFontSubpixelPositioning(ctx, true);
            CGContextSetShouldSubpixelPositionFonts(ctx, true);

            if !self.config.transparent_bg {
                CGContextSetRGBFillColor(
                    ctx,
                    self.config.bg.r as f64 / 255.0,
                    self.config.bg.g as f64 / 255.0,
                    self.config.bg.b as f64 / 255.0,
                    1.0,
                );
                CGContextFillRect(
                    ctx,
                    CGRect {
                        x: 0.0,
                        y: 0.0,
                        w: w as f64,
                        h: h as f64,
                    },
                );
            }
            ctx
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_page_into_ctx(
        &self,
        ctx: CGContextRef,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        page: &GfxPage,
        col_x_offset: f64,
        y_offset_px: f64,
        canvas_h: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        meta: &mut GfxRasterMeta,
        note_last: &mut HashMap<String, (f64, f64, f64, f64)>,
    ) {
        for (offset, line_idx) in page.line_range.clone().enumerate() {
            let line = &layout.lines[line_idx];
            let y_top = y_offset_px + page.line_ys[offset];
            unsafe {
                self.paint_single_line(
                    ctx,
                    doc,
                    layout,
                    line,
                    col_x_offset,
                    y_top,
                    canvas_h,
                    overlays,
                    images,
                    meta,
                    note_last,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_single_line(
        &self,
        ctx: CGContextRef,
        doc: &ChapterDoc,
        layout: &GfxChapterLayout,
        line: &GfxLine,
        col_x_offset: f64,
        y_top: f64,
        canvas_h: f64,
        overlays: &GfxOverlays<'_>,
        images: &HashMap<String, Arc<DecodedImage>>,
        meta: &mut GfxRasterMeta,
        note_last: &mut HashMap<String, (f64, f64, f64, f64)>,
    ) {
        let draw_x = col_x_offset + line.x_px;
        unsafe {
            match &line.kind {
                GfxLineKind::Image {
                    image,
                    draw_w,
                    draw_h,
                } => {
                    let cg_y = canvas_h - (y_top + *draw_h);
                    if let Some(img) = images.get(&image.href) {
                        let tw = (*draw_w).round().max(1.0) as u32;
                        let th = (*draw_h).round().max(1.0) as u32;
                        if img.width > tw.saturating_mul(3) / 2
                            || img.height > th.saturating_mul(3) / 2
                        {
                            let cached = self
                                .resized_img_cache
                                .borrow()
                                .get(&(image.href.clone(), tw, th))
                                .cloned();
                            if let Some(resized) = cached {
                                self.draw_decoded_image(
                                    ctx, &resized, draw_x, cg_y, *draw_w, *draw_h,
                                );
                            } else if let Ok(resized) = img.resize_to(tw, th) {
                                let arc_r = Arc::new(resized);
                                self.draw_decoded_image(
                                    ctx, &arc_r, draw_x, cg_y, *draw_w, *draw_h,
                                );
                                let mut cache = self.resized_img_cache.borrow_mut();
                                if cache.len() >= 16 {
                                    cache.clear();
                                }
                                cache.insert((image.href.clone(), tw, th), arc_r);
                            } else {
                                self.draw_decoded_image(ctx, img, draw_x, cg_y, *draw_w, *draw_h);
                            }
                        } else {
                            self.draw_decoded_image(ctx, img, draw_x, cg_y, *draw_w, *draw_h);
                        }
                    } else {
                        let surface_rgb = color_to_rgb(
                            self.config.palette.surface_bg,
                            blend_rgb(self.config.fg, self.config.bg, 0.06),
                        );
                        self.fill_rounded_rect(
                            ctx,
                            draw_x,
                            cg_y,
                            *draw_w,
                            *draw_h,
                            6.0 * self.config.dpi_scale,
                            surface_rgb,
                            if self.config.transparent_bg { 0.6 } else { 1.0 },
                        );
                        let label = if !image.alt.is_empty() {
                            image.alt.as_str()
                        } else {
                            "Image"
                        };
                        self.draw_centered_muted_label(
                            ctx,
                            label,
                            draw_x,
                            cg_y + *draw_h * 0.5 - self.ui_ascent * 0.5,
                            *draw_w,
                        );
                    }
                }
                GfxLineKind::Rule => {
                    CGContextSetRGBFillColor(
                        ctx,
                        self.bar_rgb.r as f64 / 255.0,
                        self.bar_rgb.g as f64 / 255.0,
                        self.bar_rgb.b as f64 / 255.0,
                        1.0,
                    );
                    let rule_w =
                        (self.config.col_width_px as f64 - self.config.margin_x_px * 2.0) * 0.35;
                    let rule_x = col_x_offset + (self.config.col_width_px as f64 - rule_w) * 0.5;
                    let rule_y = canvas_h - (y_top + line.step_px * 0.5);
                    let rule_h = (self.config.font_size_px * 0.06).max(1.0);
                    CGContextFillRect(
                        ctx,
                        CGRect {
                            x: rule_x,
                            y: rule_y,
                            w: rule_w,
                            h: rule_h,
                        },
                    );
                }
                GfxLineKind::Text => {
                    if line.is_quote {
                        CGContextSetRGBFillColor(
                            ctx,
                            self.bar_rgb.r as f64 / 255.0,
                            self.bar_rgb.g as f64 / 255.0,
                            self.bar_rgb.b as f64 / 255.0,
                            1.0,
                        );
                        let bar_w = (self.config.font_size_px * 0.10).max(2.0);
                        let bar_h = line.step_px * 0.85;
                        let bar_y = canvas_h - (y_top + bar_h);
                        CGContextFillRect(
                            ctx,
                            CGRect {
                                x: col_x_offset + line.quote_bar_x,
                                y: bar_y,
                                w: bar_w,
                                h: bar_h,
                            },
                        );
                    }

                    let Some(ct) = &line.ct_line else {
                        return;
                    };

                    let pad_y = (self.config.font_size_px * 0.12).max(2.0);
                    let rect_h = self.config.font_size_px * 1.24;
                    let rect_top = y_top
                        + (line.ascent_px - self.config.font_size_px * 0.92).max(0.0)
                        - pad_y * 0.5;
                    let radius = (4.0 * self.config.dpi_scale).min(rect_h * 0.3);
                    let raw_margin_x = col_x_offset
                        + (self.config.col_width_px as f64 - self.config.margin_x_px)
                        + self.config.font_size_px * 0.35;
                    let max_margin_x = col_x_offset
                        + (self.config.col_width_px as f64 - self.config.font_size_px * 0.78)
                            .max(0.0);
                    let col_right_margin_x = raw_margin_x.min(max_margin_x);

                    for hl in overlays.highlights {
                        if line.byte_range.start < hl.doc_end && line.byte_range.end > hl.doc_start
                        {
                            let ov_s = line.byte_range.start.max(hl.doc_start);
                            let ov_e = line.byte_range.end.min(hl.doc_end);
                            if let Some((x0, x1)) =
                                self.byte_span_to_line_x(doc, line, ct.0, ov_s, ov_e, draw_x)
                            {
                                let hp = self.config.palette.paint_for(hl);
                                let is_flash = overlays.flash_bright_id == Some(hl.id.as_str());
                                if hl.style != HighlightStyle::Marker && !is_flash {
                                    self.draw_text_underline(
                                        ctx,
                                        hl.style,
                                        x0,
                                        x1,
                                        canvas_h - (rect_top + rect_h),
                                        color_to_rgb(hp.dot_fg, self.config.fg),
                                    );
                                }
                                let fill_rgb = if is_flash {
                                    color_to_rgb(
                                        hp.flash_bg,
                                        blend_rgb(self.config.fg, self.config.bg, 0.45),
                                    )
                                } else {
                                    color_to_rgb(
                                        hp.bg,
                                        blend_rgb(self.config.fg, self.config.bg, 0.25),
                                    )
                                };
                                if hl.style == HighlightStyle::Marker || is_flash {
                                    self.fill_rounded_rect(
                                        ctx,
                                        x0 - 2.0,
                                        canvas_h - (rect_top + rect_h),
                                        (x1 - x0 + 4.0).max(4.0),
                                        rect_h,
                                        radius,
                                        fill_rgb,
                                        if self.config.transparent_bg {
                                            0.55
                                        } else {
                                            1.0
                                        },
                                    );
                                }

                                let px_rect = PxRect {
                                    left: x0,
                                    top: y_top,
                                    right: x1,
                                    bottom: y_top + line.step_px,
                                };
                                if overlays.active_hl_popover_id == Some(hl.id.as_str()) {
                                    match &mut meta.active_hl_anchor_px {
                                        Some(r) => r.expand(px_rect),
                                        None => meta.active_hl_anchor_px = Some(px_rect),
                                    }
                                }
                                if hl.has_note {
                                    let entry = note_last.entry(hl.id.clone()).or_insert((
                                        col_right_margin_x,
                                        y_top,
                                        line.ascent_px,
                                        line.step_px,
                                    ));
                                    if col_right_margin_x > entry.0
                                        || ((col_right_margin_x - entry.0).abs() < 1.0
                                            && y_top >= entry.1)
                                    {
                                        *entry = (
                                            col_right_margin_x,
                                            y_top,
                                            line.ascent_px,
                                            line.step_px,
                                        );
                                    }
                                }
                            }
                        }
                    }

                    if let Some(sel) = overlays.selection
                        && let Some((ov_s, ov_e)) =
                            selection_overlap_for_line(sel, layout.chapter_idx, &line.byte_range)
                        && let Some((x0, x1)) =
                            self.byte_span_to_line_x(doc, line, ct.0, ov_s, ov_e, draw_x)
                    {
                        let sel_rgb = if overlays.copy_flash_active {
                            color_to_rgb(
                                self.config.palette.selection_copy_flash_bg,
                                blend_rgb(self.config.fg, self.config.bg, 0.34),
                            )
                        } else {
                            color_to_rgb(
                                self.config.palette.selection_bg,
                                blend_rgb(self.config.fg, self.config.bg, 0.18),
                            )
                        };
                        self.fill_rounded_rect(
                            ctx,
                            x0 - 1.5,
                            canvas_h - (rect_top + rect_h),
                            (x1 - x0 + 3.0).max(4.0),
                            rect_h,
                            radius,
                            sel_rgb,
                            if self.config.transparent_bg {
                                0.48
                            } else {
                                1.0
                            },
                        );
                        let px_rect = PxRect {
                            left: x0,
                            top: y_top,
                            right: x1,
                            bottom: y_top + line.step_px,
                        };
                        match &mut meta.selection_anchor_px {
                            Some(r) => r.expand(px_rect),
                            None => meta.selection_anchor_px = Some(px_rect),
                        }
                    }

                    let baseline_y = canvas_h - (y_top + line.ascent_px);
                    CGContextSetTextPosition(ctx, draw_x, baseline_y);
                    CTLineDraw(ct.0, ctx);
                }
            }
        }
    }

    unsafe fn draw_text_underline(
        &self,
        ctx: CGContextRef,
        style: HighlightStyle,
        x0: f64,
        x1: f64,
        y: f64,
        rgb: Rgb,
    ) {
        let s = self.config.dpi_scale;
        unsafe {
            CGContextSetRGBStrokeColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextBeginPath(ctx);
            CGContextMoveToPoint(ctx, x0, y);
            if style == HighlightStyle::Line {
                CGContextSetLineWidth(ctx, 2.0 * s);
                CGContextAddLineToPoint(ctx, x1, y);
            } else {
                CGContextSetLineWidth(ctx, 1.6 * s);
                let half = 5.0 * s;
                let amp = 3.6 * s;
                let mut x = x0;
                let mut up = true;
                while x < x1 {
                    let nx = (x + half).min(x1);
                    let peak = if up { y + amp } else { y - amp };
                    CGContextAddQuadCurveToPoint(ctx, (x + nx) * 0.5, peak, nx, y);
                    x = nx;
                    up = !up;
                }
            }
            CGContextStrokePath(ctx);
        }
    }

    unsafe fn byte_span_to_line_x(
        &self,
        doc: &ChapterDoc,
        line: &GfxLine,
        ct_line: CTLineRef,
        byte_start: u32,
        byte_end: u32,
        draw_x: f64,
    ) -> Option<(f64, f64)> {
        if byte_start >= byte_end {
            return None;
        }
        let blk = &doc.blocks[line.block_idx as usize];
        let blk_base = blk.text_range.start;
        let blk_text = doc.block_text(line.block_idx as usize);

        let mut rel_s = byte_start
            .saturating_sub(blk_base)
            .min(blk_text.len() as u32) as usize;
        while rel_s > 0 && !blk_text.is_char_boundary(rel_s) {
            rel_s -= 1;
        }
        let mut rel_e = byte_end.saturating_sub(blk_base).min(blk_text.len() as u32) as usize;
        while rel_e < blk_text.len() && !blk_text.is_char_boundary(rel_e) {
            rel_e += 1;
        }
        let u16_s = (line.prefix_u16 + blk_text[..rel_s].encode_utf16().count())
            .clamp(line.u16_range.start, line.u16_range.end);
        let u16_e = (line.prefix_u16 + blk_text[..rel_e].encode_utf16().count())
            .clamp(line.u16_range.start, line.u16_range.end);
        if u16_s >= u16_e {
            return None;
        }
        unsafe {
            let x0 = CTLineGetOffsetForStringIndex(ct_line, u16_s as CFIndex, ptr::null_mut());
            let x1 = CTLineGetOffsetForStringIndex(ct_line, u16_e as CFIndex, ptr::null_mut());
            let left = draw_x + x0.min(x1);
            let right = draw_x + x0.max(x1);
            Some((left, right))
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
        alpha: f64,
    ) {
        unsafe {
            let r = radius.min(w * 0.45).min(h * 0.45).max(0.0);
            let path = CGPathCreateWithRoundedRect(CGRect { x, y, w, h }, r, r, ptr::null());
            CGContextSetRGBFillColor(
                ctx,
                rgb.r as f64 / 255.0,
                rgb.g as f64 / 255.0,
                rgb.b as f64 / 255.0,
                alpha,
            );
            CGContextAddPath(ctx, path);
            CGContextFillPath(ctx);
            CGPathRelease(path);
        }
    }

    unsafe fn draw_note_markers(
        &self,
        ctx: CGContextRef,
        canvas_h: f64,
        note_last: &HashMap<String, (f64, f64, f64, f64)>,
        meta: &mut GfxRasterMeta,
    ) {
        if note_last.is_empty() {
            return;
        }
        let lw = self.note_marker_w.max(14.0);
        unsafe {
            for (ann_id, &(mx, y_top, ascent, step)) in note_last {
                let baseline_y = canvas_h - (y_top + ascent);
                CGContextSetTextPosition(ctx, mx, baseline_y);
                CTLineDraw(self.note_marker_line.0, ctx);
                meta.note_markers_px
                    .push((mx, y_top, lw, step, ann_id.clone()));
            }
        }
    }

    unsafe fn draw_chapter_divider(
        &self,
        ctx: CGContextRef,
        title: &str,
        canvas_w: f64,
        canvas_h: f64,
        local_y: f64,
    ) {
        unsafe {
            self.draw_chapter_divider_at(ctx, title, 0.0, canvas_w, canvas_h, local_y);
        }
    }

    unsafe fn draw_chapter_divider_at(
        &self,
        ctx: CGContextRef,
        title: &str,
        x_offset: f64,
        col_w: f64,
        canvas_h: f64,
        local_y: f64,
    ) {
        unsafe {
            let rule_w = (col_w - self.config.margin_x_px * 2.0) * 0.28;
            let rx = x_offset + (col_w - rule_w) * 0.5;
            let ry = canvas_h - local_y;
            CGContextSetRGBFillColor(
                ctx,
                self.bar_rgb.r as f64 / 255.0,
                self.bar_rgb.g as f64 / 255.0,
                self.bar_rgb.b as f64 / 255.0,
                1.0,
            );
            CGContextFillRect(
                ctx,
                CGRect {
                    x: rx,
                    y: ry,
                    w: rule_w,
                    h: (self.config.dpi_scale).max(1.0),
                },
            );

            if !title.is_empty() {
                let keys = [
                    kCTFontAttributeName as CFTypeRef,
                    kCTForegroundColorAttributeName as CFTypeRef,
                ];
                let vals = [self.ui_font as CFTypeRef, self.faint_color as CFTypeRef];
                let attrs = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    2,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                );
                let cf_s = cf_str(title);
                let attr_s = CFAttributedStringCreate(ptr::null(), cf_s, attrs);
                let ts = CTTypesetterCreateWithAttributedString(attr_s);
                let len = CFStringGetLength(cf_s);
                let line = CTTypesetterCreateLine(
                    ts,
                    CFRange {
                        location: 0,
                        length: len,
                    },
                );
                let lw = CTLineGetTypographicBounds(
                    line,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                let tx = x_offset + ((col_w - lw) * 0.5).max(self.config.margin_x_px);
                let baseline = canvas_h - (local_y + self.ui_ascent + 12.0 * self.config.dpi_scale);
                CGContextSetTextPosition(ctx, tx, baseline);
                CTLineDraw(line, ctx);
                CFRelease(line);
                CFRelease(ts);
                CFRelease(attr_s);
                CFRelease(cf_s);
                CFRelease(attrs);
            }
        }
    }

    unsafe fn draw_centered_muted_label(
        &self,
        ctx: CGContextRef,
        label: &str,
        box_x: f64,
        baseline_y: f64,
        box_w: f64,
    ) {
        if label.is_empty() {
            return;
        }
        unsafe {
            let keys = [
                kCTFontAttributeName as CFTypeRef,
                kCTForegroundColorAttributeName as CFTypeRef,
            ];
            let vals = [self.ui_font as CFTypeRef, self.faint_color as CFTypeRef];
            let attrs = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                2,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            let cf_s = cf_str(label);
            let attr_s = CFAttributedStringCreate(ptr::null(), cf_s, attrs);
            let ts = CTTypesetterCreateWithAttributedString(attr_s);
            let len = CFStringGetLength(cf_s);
            let line = CTTypesetterCreateLine(
                ts,
                CFRange {
                    location: 0,
                    length: len,
                },
            );
            let lw =
                CTLineGetTypographicBounds(line, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            let tx = box_x + ((box_w - lw) * 0.5).max(8.0);
            CGContextSetTextPosition(ctx, tx, baseline_y);
            CTLineDraw(line, ctx);
            CFRelease(line);
            CFRelease(ts);
            CFRelease(attr_s);
            CFRelease(cf_s);
            CFRelease(attrs);
        }
    }

    unsafe fn draw_decoded_image(
        &self,
        ctx: CGContextRef,
        img: &DecodedImage,
        x: f64,
        cg_y: f64,
        w: f64,
        h: f64,
    ) {
        if img.width == 0
            || img.height == 0
            || img.rgba.len() < (img.width * img.height * 4) as usize
        {
            return;
        }
        unsafe {
            let provider = CGDataProviderCreateWithData(
                ptr::null_mut(),
                img.rgba.as_ptr() as *const c_void,
                img.rgba.len(),
                ptr::null(),
            );
            if provider.is_null() {
                return;
            }
            const K_CG_IMAGE_ALPHA_LAST: u32 = 3;
            let cg_img = CGImageCreate(
                img.width as usize,
                img.height as usize,
                8,
                32,
                img.width as usize * 4,
                self.cs,
                K_CG_IMAGE_ALPHA_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG,
                provider,
                ptr::null(),
                true,
                K_CG_RENDERING_INTENT_DEFAULT,
            );
            if !cg_img.is_null() {
                CGContextSetInterpolationQuality(ctx, K_CG_INTERPOLATION_HIGH);
                CGContextDrawImage(ctx, CGRect { x, y: cg_y, w, h }, cg_img);
                CGImageRelease(cg_img);
            }
            CGDataProviderRelease(provider);
        }
    }
}

pub struct ScrollSegment<'a> {
    pub doc: &'a ChapterDoc,
    pub layout: &'a GfxChapterLayout,
    pub y_offset_px: f64,
    pub divider_title: Option<&'a str>,
    pub divider_height_px: f64,
    pub overlays: GfxOverlays<'a>,
}

impl ScrollSegment<'_> {
    /// Chapters that open with their own heading need only the rule, not the title twice.
    fn divider_label(&self) -> Option<&str> {
        let title = self.divider_title?;
        Some(if self.doc.starts_with_heading() {
            ""
        } else {
            title
        })
    }
}

impl Drop for CoreTextEngine {
    fn drop(&mut self) {
        unsafe {
            CFRelease(self.ui_faint_attrs);
            CFRelease(self.muted_attrs);
            CFRelease(self.code_attrs);
            CFRelease(self.quote_attrs);
            CFRelease(self.h3_attrs);
            CFRelease(self.h2_attrs);
            CFRelease(self.h1_attrs);
            CFRelease(self.body_attrs);
            CGColorRelease(self.quote_color);
            CGColorRelease(self.cjk_em_color);
            CGColorRelease(self.faint_color);
            CGColorRelease(self.muted_color);
            CGColorRelease(self.fg_color);
            CFRelease(self.ui_font);
            CFRelease(self.note_ref_font);
            CFRelease(self.note_ref_offset);
            CFRelease(self.underline_single);
            CFRelease(self.h3_font);
            CFRelease(self.h2_font);
            CFRelease(self.h1_font);
            CFRelease(self.code_font);
            CFRelease(self.latin_italic_font);
            CFRelease(self.bold_font);
            CFRelease(self.body_font);
            CGColorSpaceRelease(self.cs);
        }
    }
}

fn selection_overlap_for_line(
    sel: Selection,
    chapter_idx: usize,
    line_range: &Range<u32>,
) -> Option<(u32, u32)> {
    let (start, end) = sel.bounds();
    if chapter_idx < start.chapter || chapter_idx > end.chapter {
        return None;
    }
    let ch_s = if chapter_idx == start.chapter {
        start.byte_offset
    } else {
        0
    };
    let ch_e = if chapter_idx == end.chapter {
        end.byte_offset
    } else {
        u32::MAX
    };
    let ov_s = line_range.start.max(ch_s);
    let ov_e = line_range.end.min(ch_e);
    (ov_s < ov_e).then_some((ov_s, ov_e))
}

#[inline]
fn fast_utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    let mut count = 0usize;
    for &b in s.as_bytes() {
        count += usize::from((b & 0xC0) != 0x80);
        count += usize::from(b >= 0xF0);
    }
    count
}

#[inline]
fn advance_utf16_to_utf8(
    s: &str,
    byte_pos: &mut usize,
    u16_pos: &mut usize,
    target_u16: usize,
) -> usize {
    if target_u16 < *u16_pos {
        *byte_pos = 0;
        *u16_pos = 0;
    }
    let bytes = s.as_bytes();
    while *u16_pos < target_u16 && *byte_pos < bytes.len() {
        let b = bytes[*byte_pos];
        let (b_step, u_step) = if b < 0x80 {
            (1, 1)
        } else if b < 0xE0 {
            (2, 1)
        } else if b < 0xF0 {
            (3, 1)
        } else {
            (4, 2)
        };
        *byte_pos = (*byte_pos + b_step).min(bytes.len());
        *u16_pos += u_step;
    }
    *byte_pos
}

fn utf16_offset_to_utf8(s: &str, target_u16: usize) -> usize {
    let mut b = 0usize;
    let mut u = 0usize;
    advance_utf16_to_utf8(s, &mut b, &mut u, target_u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::HighlightColor;
    use crate::doc::css::CssSheet;
    use crate::doc::html::parse_chapter_html;

    fn test_config() -> GfxStyleConfig {
        let fg = Rgb {
            r: 0xd2,
            g: 0xd4,
            b: 0xd9,
        };
        let bg = Rgb {
            r: 0x17,
            g: 0x19,
            b: 0x1d,
        };
        GfxStyleConfig {
            font_family: "Songti SC".to_string(),
            font_size_px: 34.0,
            line_height: 1.6,
            paragraph_spacing: 0,
            justify: true,
            first_line_indent: true,
            transparent_bg: false,
            fg,
            bg,
            palette: Palette::from_fg_bg(fg, bg),
            col_width_px: 1080,
            col_height_px: 720,
            margin_x_px: 64.0,
            margin_top_px: 32.0,
            margin_bottom_px: 28.0,
            dpi_scale: 2.0,
        }
    }

    #[test]
    fn coretext_layouts_justifies_rasterizes_highlights_and_hit_tests() {
        let html = b"<html><body>
            <h1>Chapter 1 The Art of Active Reading</h1>
            <p>This book is for readers who still gather knowledge from the written word (<i>readers</i>) to better understand the world around them through careful study.</p>
            <blockquote><p>Blockquotes should have a left bar and use muted ink.</p></blockquote>
        </body></html>";
        let doc = parse_chapter_html(0, "Chapter 1", "Test Book", html, &CssSheet::new());
        let engine = CoreTextEngine::new(test_config());
        let laid = engine.layout_chapter(&doc, &HashMap::new());
        assert!(laid.page_count() >= 1);

        let p1_start = doc.blocks[1].text_range.start;
        let hl = ResolvedHighlight {
            id: "hl-1".into(),
            color: HighlightColor::Yellow,
            doc_start: p1_start,
            doc_end: p1_start + 18,
            style: Default::default(),
            has_note: true,
        };
        let sel = Selection::from_range(0, p1_start + 18, p1_start + 36);
        let overlays = GfxOverlays {
            highlights: &[hl],
            selection: Some(sel),
            copy_flash_active: false,
            flash_bright_id: None,
            active_hl_popover_id: Some("hl-1"),
        };

        let mut rgba = Vec::new();
        let meta = engine.rasterize_paged_canvas(
            &doc,
            &laid,
            0,
            None,
            1080,
            720,
            0.0,
            &overlays,
            &HashMap::new(),
            &mut rgba,
        );
        assert_eq!(rgba.len(), 1080 * 720 * 4);
        assert!(meta.selection_anchor_px.is_some());
        assert!(meta.active_hl_anchor_px.is_some());
        assert_eq!(meta.note_markers_px.len(), 1);

        let hit = laid
            .hit_test_page_pixel(&doc, 0, 100.0, 48.0, false)
            .expect("expected pixel hit on heading");
        assert_eq!(hit.block_idx, 0);
        let ch_str = &doc.text[hit.byte_start as usize..hit.byte_end as usize];
        assert!(!ch_str.is_empty());

        let sy = laid.scroll_y_for_anchor(1, p1_start);
        assert!(sy > 0.0);
        let hit_scroll = laid
            .hit_test_scroll_pixel(&doc, sy, 200.0, 40.0, true)
            .expect("expected scroll pixel hit");
        assert_eq!(hit_scroll.chapter_idx, 0);
    }

    #[test]
    fn coretext_layouts_rasterizes_and_hit_tests_embedded_images_and_lightbox() {
        use crate::doc::Block;

        let img_ref = ImageRef {
            href: "images/chart.png".to_string(),
            alt: "Fig 1-1".to_string(),
            intrinsic: Some((600, 400)),
            is_cover: false,
        };
        let cap = "Fig 1-1";
        let full = "Fig 1-1 caption text";
        let cap_len = cap.len() as u32;
        let doc = ChapterDoc {
            chapter_idx: 0,
            title: "Image Test".to_string(),
            text: full.to_string(),
            blocks: vec![
                Block {
                    kind: BlockKind::Image(img_ref.clone()),
                    text_range: 0..cap_len,
                    runs: 0..0,
                    centered: true,
                    indent: false,
                    explicit_no_indent: true,
                },
                Block {
                    kind: BlockKind::Paragraph,
                    text_range: cap_len..full.len() as u32,
                    runs: 0..0,
                    centered: false,
                    indent: true,
                    explicit_no_indent: false,
                },
            ],
            runs: Vec::new(),
            anchors: HashMap::new(),
            links: Vec::new(),
        };

        let engine = CoreTextEngine::new(test_config());
        let laid = engine.layout_chapter(&doc, &HashMap::new());
        assert_eq!(laid.page_count(), 1);

        let decoded = Arc::new(DecodedImage {
            width: 600,
            height: 400,
            rgba: [40u8, 120, 220, 255].repeat(600 * 400),
        });
        let mut images = HashMap::new();
        images.insert(img_ref.href.clone(), Arc::clone(&decoded));

        let overlays = GfxOverlays {
            highlights: &[],
            selection: None,
            copy_flash_active: false,
            flash_bright_id: None,
            active_hl_popover_id: None,
        };
        let mut rgba = Vec::new();
        engine.rasterize_paged_canvas(
            &doc, &laid, 0, None, 1080, 720, 0.0, &overlays, &images, &mut rgba,
        );
        assert_eq!(rgba.len(), 1080 * 720 * 4);

        let hit = laid
            .hit_test_page_image(0, 540.0, 200.0)
            .expect("center of illustration must hit-test");
        assert_eq!(hit.href, "images/chart.png");

        let mut lb_rgba = Vec::new();
        let _us = engine.rasterize_lightbox(&decoded, 1080, 720, &mut lb_rgba);
        assert_eq!(lb_rgba.len(), 1080 * 720 * 4);
    }
}
