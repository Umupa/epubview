use std::io::{self, Cursor};

use base64::Engine as _;
use fast_image_resize::images::{Image, ImageRef as FirImageRef};
use fast_image_resize::{FilterType, MulDiv, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use crate::epub::archive::{ArchiveSource, parent_dir, resolve_href};
use crate::epub::opf::parse_xml_allowing_dtd;

const MAX_DECODE_DIM: u32 = 16_384;
const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
const HEADER_PROBE_PREFIX_BYTES: usize = 64 * 1024;
const MAX_SVG_REDIRECT_DEPTH: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub fn fit_within(&self, max_w: u32, max_h: u32) -> (u32, u32) {
        fit_dimensions(self.width, self.height, max_w, max_h, false)
    }

    pub fn fit_within_allow_upscale(&self, max_w: u32, max_h: u32) -> (u32, u32) {
        fit_dimensions(self.width, self.height, max_w, max_h, true)
    }

    pub fn resize_to(&self, target_w: u32, target_h: u32) -> io::Result<DecodedImage> {
        let target_w = target_w.max(1);
        let target_h = target_h.max(1);
        if self.width == 0 || self.height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot resize empty image",
            ));
        }
        if target_w == self.width && target_h == self.height {
            return Ok(self.clone());
        }

        let has_alpha = rgba_has_non_opaque_alpha(&self.rgba);
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
        let mut dst = Image::new(target_w, target_h, PixelType::U8x4);

        thread_local! {
            static TL_RESIZER: std::cell::RefCell<Resizer> = std::cell::RefCell::new(Resizer::new());
        }

        TL_RESIZER.with(|cell| -> io::Result<()> {
            let mut resizer = cell.borrow_mut();
            if has_alpha {
                let mut src_buf = self.rgba.clone();
                let mut src =
                    Image::from_slice_u8(self.width, self.height, &mut src_buf, PixelType::U8x4)
                        .map_err(map_fir_err)?;
                let mul_div = MulDiv::default();
                mul_div
                    .multiply_alpha_inplace(&mut src)
                    .map_err(map_fir_err)?;
                resizer
                    .resize(&src, &mut dst, Some(&options))
                    .map_err(map_fir_err)?;
                mul_div
                    .divide_alpha_inplace(&mut dst)
                    .map_err(map_fir_err)?;
            } else {
                let src = FirImageRef::new(self.width, self.height, &self.rgba, PixelType::U8x4)
                    .map_err(map_fir_err)?;
                resizer
                    .resize(&src, &mut dst, Some(&options))
                    .map_err(map_fir_err)?;
            }
            Ok(())
        })?;

        Ok(DecodedImage {
            width: target_w,
            height: target_h,
            rgba: dst.into_vec(),
        })
    }

    pub fn resize_to_fit(&self, max_w: u32, max_h: u32) -> io::Result<DecodedImage> {
        let (w, h) = self.fit_within(max_w, max_h);
        self.resize_to(w, h)
    }
}

pub fn fit_dimensions(
    src_w: u32,
    src_h: u32,
    max_w: u32,
    max_h: u32,
    allow_upscale: bool,
) -> (u32, u32) {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if src_w == 0 || src_h == 0 {
        return (max_w, max_h);
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let mut scale = scale_w.min(scale_h);
    if !allow_upscale {
        scale = scale.min(1.0);
    }
    let out_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
    let out_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);
    (out_w, out_h)
}

fn rgba_has_non_opaque_alpha(rgba: &[u8]) -> bool {
    let mut chunks = rgba.chunks_exact(32);
    for c in &mut chunks {
        let a = c[3] & c[7] & c[11] & c[15] & c[19] & c[23] & c[27] & c[31];
        if a != 255 {
            return true;
        }
    }
    chunks.remainder().chunks_exact(4).any(|px| px[3] != 255)
}

fn map_fir_err<E: std::fmt::Display>(err: E) -> io::Error {
    io::Error::other(format!("image resize error: {err}"))
}

fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

pub fn probe_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let (w, h) = reader.into_dimensions().ok()?;
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

pub fn decode_bytes(bytes: &[u8]) -> io::Result<DecodedImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("image format error: {e}"),
            )
        })?;
    reader.limits(decode_limits());
    let mut decoder = reader.into_decoder().map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("image decoder error: {e}"),
        )
    })?;
    let orientation = decoder.orientation().ok();
    let mut dynamic = DynamicImage::from_decoder(decoder).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("image decode failed: {e}"),
        )
    })?;
    if let Some(orient) = orientation {
        dynamic.apply_orientation(orient);
    }
    let rgba = dynamic.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

pub fn extract_svg_image_href(svg_bytes: &[u8]) -> Option<(String, Option<(u32, u32)>)> {
    let text = std::str::from_utf8(svg_bytes).ok()?;
    let doc = parse_xml_allowing_dtd(text).ok()?;
    let root = doc.root_element();
    let svg_viewbox_dims = parse_svg_viewbox_dims(root.attribute("viewBox"))
        .or_else(|| parse_pixel_dims(root.attribute("width"), root.attribute("height")));

    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name().eq_ignore_ascii_case("image") {
            let href = node
                .attributes()
                .find(|a| {
                    a.name().eq_ignore_ascii_case("href")
                        || a.name().eq_ignore_ascii_case("xlink:href")
                })
                .map(|a| a.value().trim())
                .filter(|v| !v.is_empty());
            if let Some(raw_href) = href {
                let dims = parse_pixel_dims(node.attribute("width"), node.attribute("height"))
                    .or(svg_viewbox_dims);
                return Some((raw_href.to_owned(), dims));
            }
        }
    }
    None
}

pub fn parse_pixel_dims(width: Option<&str>, height: Option<&str>) -> Option<(u32, u32)> {
    let w = parse_pixel_len(width?)?;
    let h = parse_pixel_len(height?)?;
    Some((w, h))
}

fn parse_pixel_len(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() || s.ends_with('%') {
        return None;
    }
    let stripped = s
        .strip_suffix("px")
        .or_else(|| s.strip_suffix("PX"))
        .unwrap_or(s)
        .trim();
    if let Ok(v) = stripped.parse::<u32>() {
        return (v > 0).then_some(v);
    }
    if let Ok(f) = stripped.parse::<f64>()
        && f.is_finite()
        && f >= 1.0
        && f <= MAX_DECODE_DIM as f64
    {
        return Some(f.round() as u32);
    }
    None
}

pub fn parse_svg_viewbox_dims(viewbox: Option<&str>) -> Option<(u32, u32)> {
    let vb = viewbox?;
    let nums: Vec<f64> = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    if nums.len() == 4
        && nums[2].is_finite()
        && nums[3].is_finite()
        && nums[2] >= 1.0
        && nums[3] >= 1.0
    {
        Some((nums[2].round() as u32, nums[3].round() as u32))
    } else {
        None
    }
}

pub fn decode_data_uri(uri: &str) -> io::Result<Vec<u8>> {
    let rest = uri
        .strip_prefix("data:")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a data: URI"))?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed data: URI"))?;
    let is_base64 = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    if !is_base64 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only base64 data: image URIs are supported",
        ));
    }
    let compact: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(compact)
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("base64 decode error: {e}"),
            )
        })
}

fn looks_like_svg(href: &str, head: &[u8]) -> bool {
    if href.to_ascii_lowercase().ends_with(".svg") {
        return true;
    }
    let trimmed = head
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .take(64)
        .collect::<Vec<_>>();
    let s = String::from_utf8_lossy(&trimmed).to_ascii_lowercase();
    s.starts_with("<svg")
        || (s.starts_with("<?xml") && head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg")))
}

pub fn probe_archive_dimensions(archive: &mut ArchiveSource, href: &str) -> Option<(u32, u32)> {
    probe_archive_dimensions_inner(archive, href, 0)
}

fn probe_archive_dimensions_inner(
    archive: &mut ArchiveSource,
    href: &str,
    depth: u8,
) -> Option<(u32, u32)> {
    if depth > MAX_SVG_REDIRECT_DEPTH || href.is_empty() {
        return None;
    }
    if href.starts_with("data:") {
        let bytes = decode_data_uri(href).ok()?;
        return probe_dimensions_from_bytes(&bytes);
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return None;
    }

    let prefix = archive.read_prefix(href, HEADER_PROBE_PREFIX_BYTES).ok()?;
    if looks_like_svg(href, &prefix) {
        let full = if prefix.len() < HEADER_PROBE_PREFIX_BYTES {
            prefix
        } else {
            archive.read_bytes(href).ok()?
        };
        let (target_raw, svg_dims) = extract_svg_image_href(&full)?;
        let resolved = if target_raw.starts_with("data:") {
            target_raw
        } else {
            resolve_href(parent_dir(href), &target_raw)
        };
        return probe_archive_dimensions_inner(archive, &resolved, depth + 1).or(svg_dims);
    }

    if let Some(dims) = probe_dimensions_from_bytes(&prefix) {
        return Some(dims);
    }
    if prefix.len() >= HEADER_PROBE_PREFIX_BYTES {
        let full = archive.read_bytes(href).ok()?;
        return probe_dimensions_from_bytes(&full);
    }
    None
}

pub fn decode_from_archive(archive: &mut ArchiveSource, href: &str) -> io::Result<DecodedImage> {
    decode_from_archive_inner(archive, href, 0)
}

fn decode_from_archive_inner(
    archive: &mut ArchiveSource,
    href: &str,
    depth: u8,
) -> io::Result<DecodedImage> {
    if depth > MAX_SVG_REDIRECT_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cyclic SVG image reference: {href}"),
        ));
    }
    if href.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty image href",
        ));
    }
    if href.starts_with("data:") {
        let bytes = decode_data_uri(href)?;
        return decode_bytes(&bytes);
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("remote image URLs are not fetched offline: {href}"),
        ));
    }

    let bytes = archive.read_bytes(href)?;
    if looks_like_svg(href, &bytes) {
        let Some((target_raw, _)) = extract_svg_image_href(&bytes) else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("vector SVG without embedded <image> href is unsupported: {href}"),
            ));
        };
        let resolved = if target_raw.starts_with("data:") {
            target_raw
        } else {
            resolve_href(parent_dir(href), &target_raw)
        };
        return decode_from_archive_inner(archive, &resolved, depth + 1);
    }

    decode_bytes(&bytes)
}
