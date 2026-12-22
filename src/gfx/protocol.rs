use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::{Compress, Compression, Crc, FlushCompress, Status};

use crate::term::probe::{Rgb, is_tty};

static FRAME_SEQ: AtomicU64 = AtomicU64::new(1);

pub const BELOW_BACKGROUND_Z: i32 = -(1 << 30) - 1;

pub const LIGHTBOX_Z: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMedium {
    Shm,
    TempFile,
    Direct,
    Unsupported,
}

impl TransferMedium {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shm => "shm(t=s)",
            Self::TempFile => "temp(t=t)",
            Self::Direct => "direct(t=d)",
            Self::Unsupported => "unsupported",
        }
    }

    pub fn is_supported(self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelGeometry {
    pub cols: u16,
    pub rows: u16,
    pub cell_w: u32,
    pub cell_h: u32,
    pub area_w: u32,
    pub area_h: u32,
}

impl PixelGeometry {
    pub fn fallback(cols: u16, rows: u16) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let cell_w = 18;
        let cell_h = 36;
        Self {
            cols,
            rows,
            cell_w,
            cell_h,
            area_w: cols as u32 * cell_w,
            area_h: rows as u32 * cell_h,
        }
    }

    pub fn dpi_scale(self) -> f64 {
        (self.cell_h as f64 / 18.0).clamp(0.75, 3.5)
    }
}

#[derive(Debug, Clone)]
pub struct GfxProbe {
    pub medium: TransferMedium,
    pub supports_shm: bool,
    pub supports_temp: bool,
    pub supports_direct: bool,
    pub sgr_pixel_1016: bool,
    pub sync_2026: bool,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub winsize: Option<(u16, u16, u16, u16)>,
    pub csi_14t_px: Option<(u32, u32)>,
    pub csi_16t_px: Option<(u32, u32)>,
    pub geometry: PixelGeometry,
    pub elapsed_us: u64,
}

impl GfxProbe {
    pub fn format_summary(&self) -> String {
        format!(
            "medium={} (shm={} temp={} direct={}) cell={}x{} area={}x{} grid={}x{} scale={:.2}x 1016={} 2026={} fg={} bg={} probe_ms={:.2}",
            self.medium.as_str(),
            self.supports_shm,
            self.supports_temp,
            self.supports_direct,
            self.geometry.cell_w,
            self.geometry.cell_h,
            self.geometry.area_w,
            self.geometry.area_h,
            self.geometry.cols,
            self.geometry.rows,
            self.geometry.dpi_scale(),
            self.sgr_pixel_1016,
            self.sync_2026,
            self.fg
                .map(|c| c.to_string())
                .unwrap_or_else(|| "none".into()),
            self.bg
                .map(|c| c.to_string())
                .unwrap_or_else(|| "none".into()),
            self.elapsed_us as f64 / 1000.0
        )
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TransmitStats {
    pub encode_us: u64,
    pub write_us: u64,
    pub raw_bytes: usize,
    pub payload_bytes: usize,
    pub wire_bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct ImagePlacement {
    pub image_id: u32,
    pub prev_image_id: Option<u32>,
    pub origin_col: u16,
    pub origin_row: u16,
    pub place_cols: u16,
    pub place_rows: u16,
    pub width_px: u32,
    pub height_px: u32,
    pub z_index: i32,
    pub clear_screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb24,
    Rgba32,
}

impl PixelFormat {
    #[inline]
    pub const fn kitty_code(self) -> u8 {
        match self {
            Self::Rgb24 => 24,
            Self::Rgba32 => 32,
        }
    }
}

pub fn query_winsize_full() -> Option<(u16, u16, u16, u16)> {
    #[cfg(unix)]
    {
        for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO] {
            let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
            let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
            if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                return Some((ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel));
            }
        }
    }
    None
}

pub fn resolve_pixel_geometry(
    winsize: Option<(u16, u16, u16, u16)>,
    csi_14t: Option<(u32, u32)>,
    csi_16t: Option<(u32, u32)>,
) -> PixelGeometry {
    let (cols, rows, ws_xp, ws_yp) = winsize.unwrap_or((80, 24, 0, 0));
    let cols = cols.max(1);
    let rows = rows.max(1);

    let (cell_w, cell_h) = if let Some((cw, ch)) = csi_16t.filter(|&(w, h)| w > 0 && h > 0) {
        (cw, ch)
    } else if let Some((aw, ah)) = csi_14t.filter(|&(w, h)| w >= cols as u32 && h >= rows as u32) {
        ((aw / cols as u32).max(1), (ah / rows as u32).max(1))
    } else if ws_xp >= cols && ws_yp >= rows {
        (
            (ws_xp as u32 / cols as u32).max(1),
            (ws_yp as u32 / rows as u32).max(1),
        )
    } else {
        (9, 18)
    };

    let (area_w, area_h) = if let Some((aw, ah)) = csi_14t.filter(|&(w, h)| w > 0 && h > 0) {
        (aw, ah)
    } else if ws_xp > 0 && ws_yp > 0 {
        (ws_xp as u32, ws_yp as u32)
    } else {
        (cols as u32 * cell_w, rows as u32 * cell_h)
    };

    PixelGeometry {
        cols,
        rows,
        cell_w,
        cell_h,
        area_w,
        area_h,
    }
}

pub fn probe_gfx_in_raw_alt_screen() -> GfxProbe {
    let start = Instant::now();
    let winsize = query_winsize_full();
    if !is_tty() {
        let geometry = resolve_pixel_geometry(winsize, None, None);
        return GfxProbe {
            medium: TransferMedium::Unsupported,
            supports_shm: false,
            supports_temp: false,
            supports_direct: false,
            sgr_pixel_1016: false,
            sync_2026: false,
            fg: None,
            bg: None,
            winsize,
            csi_14t_px: None,
            csi_16t_px: None,
            geometry,
            elapsed_us: 0,
        };
    }

    let pid = std::process::id();
    let pixel_1x1 = [0x00u8, 0x00, 0x00, 0xFF];

    let shm_name = format!("/tty-graphics-protocol-q{:04x}", pid & 0xFFFF);
    let shm_created = write_posix_shm(&shm_name, &pixel_1x1).is_ok();

    let tmp_path = format!("/tmp/tty-graphics-protocol-q-{pid}");
    let tmp_created = std::fs::write(&tmp_path, pixel_1x1).is_ok();

    let mut seq = Vec::with_capacity(512);
    seq.extend_from_slice(
        b"\x1b[14t\x1b[16t\x1b[?1016$p\x1b[?2026$p\x1b]10;?\x1b\\\x1b]11;?\x1b\\",
    );
    if shm_created {
        let b64 = BASE64.encode(shm_name.as_bytes());
        let _ = write!(seq, "\x1b_Gi=31,a=q,t=s,f=32,s=1,v=1,S=4;{b64}\x1b\\");
    }
    if tmp_created {
        let b64 = BASE64.encode(tmp_path.as_bytes());
        let _ = write!(seq, "\x1b_Gi=32,a=q,t=t,f=32,s=1,v=1;{b64}\x1b\\");
    }
    seq.extend_from_slice(b"\x1b_Gi=33,a=q,t=d,f=32,s=1,v=1;AAAAAA==\x1b\\");
    seq.extend_from_slice(b"\x1b[c");

    let mut stdout = io::stdout();
    let raw = if stdout.write_all(&seq).is_ok() && stdout.flush().is_ok() {
        read_until_da1(Duration::from_millis(250))
    } else {
        Vec::new()
    };

    if shm_created {
        unlink_posix_shm(&shm_name);
    }
    if tmp_created {
        let _ = std::fs::remove_file(&tmp_path);
    }

    let mut parsed = parse_gfx_probe(&raw, winsize);
    parsed.elapsed_us = start.elapsed().as_micros() as u64;
    parsed
}

pub fn requery_pixel_geometry() -> PixelGeometry {
    let winsize = query_winsize_full();
    if !is_tty() {
        return resolve_pixel_geometry(winsize, None, None);
    }
    let mut stdout = io::stdout();
    if stdout.write_all(b"\x1b[14t\x1b[16t\x1b[c").is_ok() && stdout.flush().is_ok() {
        let raw = read_until_da1(Duration::from_millis(40));
        let parsed = parse_gfx_probe(&raw, winsize);
        return parsed.geometry;
    }
    resolve_pixel_geometry(winsize, None, None)
}

pub fn parse_gfx_probe(data: &[u8], winsize: Option<(u16, u16, u16, u16)>) -> GfxProbe {
    let mut supports_shm = false;
    let mut supports_temp = false;
    let mut supports_direct = false;
    let mut sgr_pixel_1016 = false;
    let mut sync_2026 = false;
    let mut fg = None;
    let mut bg = None;
    let mut csi_14t_px = None;
    let mut csi_16t_px = None;

    let mut i = 0;
    while i < data.len() {
        if data[i] != 0x1B || i + 1 >= data.len() {
            i += 1;
            continue;
        }
        match data[i + 1] {
            b'[' => {
                let start = i + 2;
                let mut end = start;
                while end < data.len() && !(0x40..=0x7E).contains(&data[end]) {
                    end += 1;
                }
                if end < data.len() {
                    let final_b = data[end];
                    let params = &data[start..end];
                    if final_b == b't' {
                        if let Some((kind, h, w)) = parse_three_nums(params) {
                            if kind == 4 && w > 0 && h > 0 {
                                csi_14t_px = Some((w, h));
                            } else if kind == 6 && w > 0 && h > 0 {
                                csi_16t_px = Some((w, h));
                            }
                        }
                    } else if final_b == b'y'
                        && params.starts_with(b"?")
                        && params.ends_with(b"$")
                        && let Some((mode, status)) = parse_two_nums(&params[1..params.len() - 1])
                    {
                        let ok = matches!(status, 1..=3);
                        match mode {
                            1016 => sgr_pixel_1016 = ok,
                            2026 => sync_2026 = ok,
                            _ => {}
                        }
                    }
                    i = end + 1;
                    continue;
                }
                break;
            }
            b']' => {
                let start = i + 2;
                let (end, next_i) = find_osc_end(data, start);
                if end < data.len() {
                    let body = &data[start..end];
                    if let Some(rest) = body.strip_prefix(b"10;") {
                        fg = parse_osc_rgb(rest);
                    } else if let Some(rest) = body.strip_prefix(b"11;") {
                        bg = parse_osc_rgb(rest);
                    }
                    i = next_i;
                    continue;
                }
                break;
            }
            b'_' => {
                let start = i + 2;
                let (end, next_i) = find_st_end(data, start);
                if end < data.len() {
                    let body = &data[start..end];
                    if let Some(rest) = body.strip_prefix(b"G")
                        && let Some((meta, status)) = split_once_byte(rest, b';')
                        && status == b"OK"
                        && let Some(id) = parse_kitty_id(meta)
                    {
                        match id {
                            31 => supports_shm = true,
                            32 => supports_temp = true,
                            33 => supports_direct = true,
                            _ => {}
                        }
                    }
                    i = next_i;
                    continue;
                }
                break;
            }
            _ => i += 1,
        }
    }

    let medium = if supports_shm {
        TransferMedium::Shm
    } else if supports_temp {
        TransferMedium::TempFile
    } else if supports_direct {
        TransferMedium::Direct
    } else {
        TransferMedium::Unsupported
    };

    let geometry = resolve_pixel_geometry(winsize, csi_14t_px, csi_16t_px);
    GfxProbe {
        medium,
        supports_shm,
        supports_temp,
        supports_direct,
        sgr_pixel_1016,
        sync_2026,
        fg,
        bg,
        winsize,
        csi_14t_px,
        csi_16t_px,
        geometry,
        elapsed_us: 0,
    }
}

pub fn transmit_image<W: Write>(
    writer: &mut W,
    medium: TransferMedium,
    format: PixelFormat,
    pixels: &[u8],
    placement: ImagePlacement,
    scratch: &mut Vec<u8>,
) -> io::Result<TransmitStats> {
    let t_enc = Instant::now();
    scratch.clear();
    scratch.extend_from_slice(b"\x1b[?2026h");
    if placement.clear_screen {
        scratch.extend_from_slice(b"\x1b[0;39;49m\x1b[2J");
    }
    let _ = write!(
        scratch,
        "\x1b[{};{}H",
        placement.origin_row + 1,
        placement.origin_col + 1
    );

    let seq_num = FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let fcode = format.kitty_code();
    let payload_bytes: usize;

    match medium {
        TransferMedium::Shm => {
            let shm_name = format!(
                "/tty-graphics-protocol-{:02x}{:04x}",
                pid & 0xFF,
                seq_num & 0xFFFF
            );
            write_posix_shm(&shm_name, pixels)?;
            let name_b64 = BASE64.encode(shm_name.as_bytes());
            let _ = write!(
                scratch,
                "\x1b_Gi={},p=1,a=T,t=s,f={fcode},s={},v={},S={},c={},r={},z={},C=1,q=2;{name_b64}\x1b\\",
                placement.image_id,
                placement.width_px,
                placement.height_px,
                pixels.len(),
                placement.place_cols,
                placement.place_rows,
                placement.z_index,
            );
            payload_bytes = pixels.len();
        }
        TransferMedium::TempFile => {
            let path = format!("/tmp/tty-graphics-protocol-{pid}-{seq_num}");
            std::fs::write(&path, pixels)?;
            let path_b64 = BASE64.encode(path.as_bytes());
            let _ = write!(
                scratch,
                "\x1b_Gi={},p=1,a=T,t=t,f={fcode},s={},v={},c={},r={},z={},C=1,q=2;{path_b64}\x1b\\",
                placement.image_id,
                placement.width_px,
                placement.height_px,
                placement.place_cols,
                placement.place_rows,
                placement.z_index,
            );
            payload_bytes = pixels.len();
        }
        TransferMedium::Direct => {
            let compressed = compress_zlib_fast(pixels)?;
            payload_bytes = compressed.len();
            write_direct_chunks(
                scratch,
                &compressed,
                placement.image_id,
                "T",
                false,
                fcode,
                placement.width_px,
                placement.height_px,
                &format!(
                    ",p=1,c={},r={},z={},C=1",
                    placement.place_cols, placement.place_rows, placement.z_index
                ),
            );
        }
        TransferMedium::Unsupported => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Kitty graphics protocol unsupported",
            ));
        }
    }

    if let Some(old_id) = placement.prev_image_id
        && old_id != placement.image_id
    {
        let _ = write!(scratch, "\x1b_Ga=d,d=i,i={old_id},q=2\x1b\\");
    }

    scratch.extend_from_slice(b"\x1b[?2026l");
    let encode_us = t_enc.elapsed().as_micros() as u64;

    let t_wr = Instant::now();
    writer.write_all(scratch)?;
    writer.flush()?;
    let write_us = t_wr.elapsed().as_micros() as u64;

    Ok(TransmitStats {
        encode_us,
        write_us,
        raw_bytes: pixels.len(),
        payload_bytes,
        wire_bytes: scratch.len(),
    })
}

pub fn delete_all_images<W: Write>(writer: &mut W) -> io::Result<()> {
    writer.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\")?;
    writer.flush()
}

pub fn append_delete_image(buf: &mut Vec<u8>, image_id: u32) {
    let _ = write!(buf, "\x1b_Ga=d,d=i,i={image_id},q=2\x1b\\");
}

#[derive(Debug, Clone)]
pub enum PreEncodedPayload {
    Zlib(Vec<u8>),
    Png(Vec<u8>),
}

#[allow(clippy::too_many_arguments)]
pub fn encode_transmit_command(
    buf: &mut Vec<u8>,
    medium: TransferMedium,
    format: PixelFormat,
    pixels: &[u8],
    preencoded: Option<&PreEncodedPayload>,
    image_id: u32,
    width_px: u32,
    height_px: u32,
    place: Option<CropPlacement>,
) -> io::Result<usize> {
    let seq_num = FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let fcode = format.kitty_code();

    let (action_str, place_kv) = match place {
        Some(p) => {
            let _ = write!(buf, "\x1b[{};{}H", p.origin_row + 1, p.origin_col + 1);
            let crop = if p.src_w > 0 && p.src_h > 0 {
                format!(",x={},y={},w={},h={}", p.src_x, p.src_y, p.src_w, p.src_h)
            } else {
                String::new()
            };
            (
                "T",
                format!(
                    ",p=1{crop},c={},r={},z={},C=1",
                    p.place_cols, p.place_rows, p.z_index
                ),
            )
        }
        None => ("t", String::new()),
    };

    match medium {
        TransferMedium::Shm => {
            let (data, z_flag) = match preencoded {
                Some(PreEncodedPayload::Zlib(z)) => (z.as_slice(), ",o=z"),
                _ => (pixels, ""),
            };
            let shm_name = format!(
                "/tty-graphics-protocol-{:02x}{:04x}",
                pid & 0xFF,
                seq_num & 0xFFFF
            );
            write_posix_shm(&shm_name, data)?;
            let name_b64 = BASE64.encode(shm_name.as_bytes());
            let _ = write!(
                buf,
                "\x1b_Gi={image_id},a={action_str},t=s,f={fcode}{z_flag},s={width_px},v={height_px},S={}{place_kv},q=2;{name_b64}\x1b\\",
                data.len(),
            );
            Ok(data.len())
        }
        TransferMedium::TempFile => {
            let (data, z_flag) = match preencoded {
                Some(PreEncodedPayload::Zlib(z)) => (z.as_slice(), ",o=z"),
                _ => (pixels, ""),
            };
            let path = format!("/tmp/tty-graphics-protocol-{pid}-{seq_num}");
            std::fs::write(&path, data)?;
            let path_b64 = BASE64.encode(path.as_bytes());
            let _ = write!(
                buf,
                "\x1b_Gi={image_id},a={action_str},t=t,f={fcode}{z_flag},s={width_px},v={height_px}{place_kv},q=2;{path_b64}\x1b\\",
            );
            Ok(data.len())
        }
        TransferMedium::Direct => {
            let owned_payload;
            let payload_ref: &PreEncodedPayload = if let Some(p) = preencoded {
                p
            } else {
                owned_payload = encode_direct_payload(format, pixels, width_px, height_px)?;
                &owned_payload
            };
            let (is_png, wire_data): (bool, &[u8]) = match payload_ref {
                PreEncodedPayload::Png(p) => (true, p.as_slice()),
                PreEncodedPayload::Zlib(z) => (false, z.as_slice()),
            };
            write_direct_chunks(
                buf, wire_data, image_id, action_str, is_png, fcode, width_px, height_px, &place_kv,
            );
            Ok(wire_data.len())
        }
        TransferMedium::Unsupported => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Kitty graphics protocol unsupported",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn write_direct_chunks(
    buf: &mut Vec<u8>,
    wire_data: &[u8],
    image_id: u32,
    action_str: &str,
    is_png: bool,
    fcode: u8,
    width_px: u32,
    height_px: u32,
    place_kv: &str,
) {
    const RAW_CHUNK: usize = 3072;
    let total_b64 = wire_data.len().div_ceil(3) * 4;
    let num_chunks = wire_data.len().div_ceil(RAW_CHUNK).max(1);
    buf.reserve(total_b64 + num_chunks * 24 + 96);

    let mut offset = 0usize;
    let mut first = true;
    while offset < wire_data.len() || first {
        let end = (offset + RAW_CHUNK).min(wire_data.len());
        let more = usize::from(end < wire_data.len());
        if first {
            if is_png {
                let _ = write!(
                    buf,
                    "\x1b_Gi={image_id},a={action_str},t=d,f=100{place_kv},q=2,m={more};",
                );
            } else {
                let _ = write!(
                    buf,
                    "\x1b_Gi={image_id},a={action_str},t=d,f={fcode},o=z,s={width_px},v={height_px}{place_kv},q=2,m={more};",
                );
            }
            first = false;
        } else if more == 1 {
            buf.extend_from_slice(b"\x1b_Gm=1,q=2;");
        } else {
            buf.extend_from_slice(b"\x1b_Gm=0,q=2;");
        }
        let chunk = &wire_data[offset..end];
        if !chunk.is_empty() {
            let b64_len = chunk.len().div_ceil(3) * 4;
            let dst_start = buf.len();
            buf.resize(dst_start + b64_len, 0);
            let written = BASE64
                .encode_slice(chunk, &mut buf[dst_start..])
                .expect("base64 buffer sized exactly");
            buf.truncate(dst_start + written);
        }
        buf.extend_from_slice(b"\x1b\\");
        offset = end;
    }
}

pub fn encode_direct_payload(
    format: PixelFormat,
    pixels: &[u8],
    width_px: u32,
    height_px: u32,
) -> io::Result<PreEncodedPayload> {
    if format == PixelFormat::Rgb24
        && let Some(png) = encode_indexed8_png_if_possible(pixels, width_px, height_px)
    {
        return Ok(PreEncodedPayload::Png(png));
    }
    Ok(PreEncodedPayload::Zlib(compress_zlib_fast(pixels)?))
}

pub fn encode_direct_payload_from_opaque_rgba(
    rgba: &[u8],
    width_px: u32,
    height_px: u32,
    rgb_scratch: &mut Vec<u8>,
) -> io::Result<PreEncodedPayload> {
    if let Some(png) = encode_indexed8_png_from_rgba(rgba, width_px, height_px) {
        return Ok(PreEncodedPayload::Png(png));
    }
    rgba_to_rgb(rgba, rgb_scratch);
    Ok(PreEncodedPayload::Zlib(compress_zlib_fast(rgb_scratch)?))
}

thread_local! {
    static TL_FILTERED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static TL_COMPRESS: RefCell<Compress> = RefCell::new(Compress::new(Compression::fast(), true));
}

pub fn encode_indexed8_png_from_rgba(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba.len() != w * h * 4 {
        return None;
    }

    const MASK: usize = 511;
    let mut table = [(0u32, 0u8); 512];
    let mut palette = Vec::<u8>::with_capacity(256 * 3);

    let bg_r = rgba[0];
    let bg_g = rgba[1];
    let bg_b = rgba[2];
    let bg_rgb = u32::from_le_bytes([bg_r, bg_g, bg_b, 0]);
    let bg_key = bg_rgb | 0x0100_0000;
    let bg_slot = ((bg_key.wrapping_mul(0x9e37_79b1)) as usize >> 23) & MASK;
    table[bg_slot] = (bg_key, 0);
    palette.push(bg_r);
    palette.push(bg_g);
    palette.push(bg_b);
    let mut num_colors = 1usize;
    let mut last_rgb = bg_rgb;
    let mut last_idx = 0u8;

    #[inline(always)]
    fn lookup_or_insert(
        rgb: u32,
        bg_rgb: u32,
        last_rgb: &mut u32,
        last_idx: &mut u8,
        table: &mut [(u32, u8); 512],
        palette: &mut Vec<u8>,
        num_colors: &mut usize,
    ) -> Option<u8> {
        if rgb == bg_rgb {
            return Some(0);
        }
        if rgb == *last_rgb {
            return Some(*last_idx);
        }
        let key = rgb | 0x0100_0000;
        let mut slot = ((key.wrapping_mul(0x9e37_79b1)) as usize >> 23) & MASK;
        let found = loop {
            let (k, v) = unsafe { *table.get_unchecked(slot) };
            if k == key {
                break v;
            }
            if k == 0 {
                if *num_colors >= 256 {
                    return None;
                }
                let new_idx = *num_colors as u8;
                *num_colors += 1;
                unsafe {
                    *table.get_unchecked_mut(slot) = (key, new_idx);
                }
                palette.push((rgb & 0xFF) as u8);
                palette.push(((rgb >> 8) & 0xFF) as u8);
                palette.push(((rgb >> 16) & 0xFF) as u8);
                break new_idx;
            }
            slot = (slot + 1) & MASK;
        };
        *last_rgb = rgb;
        *last_idx = found;
        Some(found)
    }

    TL_FILTERED.with(|cell| {
        let mut filtered = cell.borrow_mut();
        let need = h * (w + 1);
        if filtered.len() < need {
            filtered.resize(need, 0);
        }
        let dst_slice = &mut filtered[..need];

        unsafe {
            let mut sp = rgba.as_ptr();
            let mut dp = dst_slice.as_mut_ptr();

            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            let (mask_vec, bg_vec) = {
                use std::arch::aarch64::vdupq_n_u32;
                (vdupq_n_u32(0x00FF_FFFF), vdupq_n_u32(bg_rgb))
            };

            for _ in 0..h {
                *dp = 0;
                dp = dp.add(1);
                let mut x = 0usize;

                #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
                {
                    use std::arch::aarch64::{
                        vandq_u32, veorq_u32, vld1q_u32, vmaxvq_u32, vorrq_u32,
                    };
                    while x + 8 <= w {
                        let v0 = vandq_u32(vld1q_u32(sp as *const u32), mask_vec);
                        let v1 = vandq_u32(vld1q_u32(sp.add(16) as *const u32), mask_vec);
                        let diff = vorrq_u32(veorq_u32(v0, bg_vec), veorq_u32(v1, bg_vec));
                        if vmaxvq_u32(diff) == 0 {
                            (dp as *mut u64).write_unaligned(0);
                            sp = sp.add(32);
                            dp = dp.add(8);
                            x += 8;
                            continue;
                        }
                        for k in 0..8 {
                            let p = (sp.add(k * 4) as *const u32).read_unaligned() & 0x00FF_FFFF;
                            let idx = lookup_or_insert(
                                p,
                                bg_rgb,
                                &mut last_rgb,
                                &mut last_idx,
                                &mut table,
                                &mut palette,
                                &mut num_colors,
                            )?;
                            *dp.add(k) = idx;
                        }
                        sp = sp.add(32);
                        dp = dp.add(8);
                        x += 8;
                    }
                }

                #[cfg(all(not(target_arch = "aarch64"), target_endian = "little"))]
                while x + 4 <= w {
                    let p0 = (sp as *const u32).read_unaligned() & 0x00FF_FFFF;
                    let p1 = (sp.add(4) as *const u32).read_unaligned() & 0x00FF_FFFF;
                    let p2 = (sp.add(8) as *const u32).read_unaligned() & 0x00FF_FFFF;
                    let p3 = (sp.add(12) as *const u32).read_unaligned() & 0x00FF_FFFF;
                    if ((p0 ^ bg_rgb) | (p1 ^ bg_rgb) | (p2 ^ bg_rgb) | (p3 ^ bg_rgb)) == 0 {
                        (dp as *mut u32).write_unaligned(0);
                        sp = sp.add(16);
                        dp = dp.add(4);
                        x += 4;
                        continue;
                    }
                    *dp = lookup_or_insert(
                        p0,
                        bg_rgb,
                        &mut last_rgb,
                        &mut last_idx,
                        &mut table,
                        &mut palette,
                        &mut num_colors,
                    )?;
                    *dp.add(1) = lookup_or_insert(
                        p1,
                        bg_rgb,
                        &mut last_rgb,
                        &mut last_idx,
                        &mut table,
                        &mut palette,
                        &mut num_colors,
                    )?;
                    *dp.add(2) = lookup_or_insert(
                        p2,
                        bg_rgb,
                        &mut last_rgb,
                        &mut last_idx,
                        &mut table,
                        &mut palette,
                        &mut num_colors,
                    )?;
                    *dp.add(3) = lookup_or_insert(
                        p3,
                        bg_rgb,
                        &mut last_rgb,
                        &mut last_idx,
                        &mut table,
                        &mut palette,
                        &mut num_colors,
                    )?;
                    sp = sp.add(16);
                    dp = dp.add(4);
                    x += 4;
                }

                while x < w {
                    let p = u32::from_le_bytes([*sp, *sp.add(1), *sp.add(2), 0]);
                    let idx = lookup_or_insert(
                        p,
                        bg_rgb,
                        &mut last_rgb,
                        &mut last_idx,
                        &mut table,
                        &mut palette,
                        &mut num_colors,
                    )?;
                    *dp = idx;
                    sp = sp.add(4);
                    dp = dp.add(1);
                    x += 1;
                }
            }
        }

        build_indexed8_png(width, height, &palette, dst_slice)
    })
}

pub fn encode_indexed8_png_if_possible(rgb: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgb.len() != w * h * 3 {
        return None;
    }

    const MASK: usize = 511;
    let mut table = [(0u32, 0u8); 512];
    let mut palette = Vec::<u8>::with_capacity(256 * 3);
    let mut num_colors = 0usize;
    let mut last_key = 0u32;
    let mut last_idx = 0u8;

    TL_FILTERED.with(|cell| {
        let mut filtered = cell.borrow_mut();
        let need = h * (w + 1);
        if filtered.len() < need {
            filtered.resize(need, 0);
        }
        let dst_slice = &mut filtered[..need];

        let mut src = 0usize;
        let mut dst = 0usize;
        for _ in 0..h {
            dst_slice[dst] = 0;
            dst += 1;
            let row_end = dst + w;
            while dst < row_end {
                let r = rgb[src];
                let g = rgb[src + 1];
                let b = rgb[src + 2];
                src += 3;
                let key = (1u32 << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
                let idx = if key == last_key {
                    last_idx
                } else {
                    let mut slot = ((key.wrapping_mul(0x9e37_79b1)) as usize >> 23) & MASK;
                    let found = loop {
                        let (k, v) = table[slot];
                        if k == key {
                            break v;
                        }
                        if k == 0 {
                            if num_colors >= 256 {
                                return None;
                            }
                            let new_idx = num_colors as u8;
                            num_colors += 1;
                            table[slot] = (key, new_idx);
                            palette.push(r);
                            palette.push(g);
                            palette.push(b);
                            break new_idx;
                        }
                        slot = (slot + 1) & MASK;
                    };
                    last_key = key;
                    last_idx = found;
                    found
                };
                dst_slice[dst] = idx;
                dst += 1;
            }
        }

        build_indexed8_png(width, height, &palette, dst_slice)
    })
}

fn build_indexed8_png(width: u32, height: u32, palette: &[u8], filtered: &[u8]) -> Option<Vec<u8>> {
    let idat = compress_zlib_fast(filtered).ok()?;

    let mut png = Vec::with_capacity(64 + palette.len() + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 3;
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"PLTE", palette);
    write_png_chunk(&mut png, *b"IDAT", &idat);
    write_png_chunk(&mut png, *b"IEND", &[]);
    Some(png)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut crc = Crc::new();
    crc.update(&chunk_type);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropPlacement {
    pub origin_col: u16,
    pub origin_row: u16,
    pub place_cols: u16,
    pub place_rows: u16,
    pub src_x: u32,
    pub src_y: u32,
    pub src_w: u32,
    pub src_h: u32,
    pub z_index: i32,
}

pub fn encode_place_cropped(buf: &mut Vec<u8>, image_id: u32, p: CropPlacement) {
    if p.src_w > 0 && p.src_h > 0 {
        let _ = write!(
            buf,
            "\x1b[{};{}H\x1b_Ga=p,i={image_id},p=1,x={},y={},w={},h={},c={},r={},z={},C=1,q=2\x1b\\",
            p.origin_row + 1,
            p.origin_col + 1,
            p.src_x,
            p.src_y,
            p.src_w,
            p.src_h,
            p.place_cols,
            p.place_rows,
            p.z_index,
        );
    } else {
        let _ = write!(
            buf,
            "\x1b[{};{}H\x1b_Ga=p,i={image_id},p=1,c={},r={},z={},C=1,q=2\x1b\\",
            p.origin_row + 1,
            p.origin_col + 1,
            p.place_cols,
            p.place_rows,
            p.z_index,
        );
    }
}

pub fn compress_zlib_fast(pixels: &[u8]) -> io::Result<Vec<u8>> {
    TL_COMPRESS.with(|cell| {
        let mut comp = cell.borrow_mut();
        comp.reset();
        let mut out = Vec::with_capacity((pixels.len() / 12).max(1024));
        let mut in_off = 0usize;
        loop {
            if out.len() == out.capacity() {
                out.reserve(out.capacity().max(65_536));
            }
            let before_in = comp.total_in();
            let status = comp
                .compress_vec(&pixels[in_off..], &mut out, FlushCompress::Finish)
                .map_err(|e| io::Error::other(format!("zlib compress error: {e}")))?;
            in_off += (comp.total_in() - before_in) as usize;
            match status {
                Status::StreamEnd => return Ok(out),
                Status::Ok | Status::BufError => {
                    out.reserve(out.capacity().max(65_536));
                }
            }
        }
    })
}

pub fn rgba_to_rgb(rgba: &[u8], out: &mut Vec<u8>) {
    let n_px = rgba.len() / 4;
    let rgb_len = n_px * 3;
    out.clear();
    out.reserve(rgb_len);
    unsafe {
        let src_ptr = rgba.as_ptr();
        let dst_ptr = out.spare_capacity_mut().as_mut_ptr() as *mut u8;
        let mut i = 0usize;

        #[cfg(target_arch = "aarch64")]
        {
            use std::arch::aarch64::{uint8x16x3_t, vld4q_u8, vst3q_u8};
            while i + 32 <= n_px {
                let v0 = vld4q_u8(src_ptr.add(i * 4));
                let v1 = vld4q_u8(src_ptr.add((i + 16) * 4));
                vst3q_u8(dst_ptr.add(i * 3), uint8x16x3_t(v0.0, v0.1, v0.2));
                vst3q_u8(dst_ptr.add((i + 16) * 3), uint8x16x3_t(v1.0, v1.1, v1.2));
                i += 32;
            }
            while i + 16 <= n_px {
                let v = vld4q_u8(src_ptr.add(i * 4));
                vst3q_u8(dst_ptr.add(i * 3), uint8x16x3_t(v.0, v.1, v.2));
                i += 16;
            }
        }

        while i < n_px {
            let s = src_ptr.add(i * 4);
            let d = dst_ptr.add(i * 3);
            *d = *s;
            *d.add(1) = *s.add(1);
            *d.add(2) = *s.add(2);
            i += 1;
        }
        out.set_len(rgb_len);
    }
}

const UNPREMUL_RECIP: [u32; 256] = {
    let mut lut = [0u32; 256];
    let mut a = 1usize;
    while a < 256 {
        lut[a] = ((255u32 << 16) + (a as u32 / 2)) / (a as u32);
        a += 1;
    }
    lut
};

pub fn unpremultiply_rgba_in_place(rgba: &mut [u8]) {
    let mut chunks = rgba.chunks_exact_mut(32);
    for c in &mut chunks {
        let a_and = c[3] & c[7] & c[11] & c[15] & c[19] & c[23] & c[27] & c[31];
        if a_and == 255 {
            continue;
        }
        let a_or = c[3] | c[7] | c[11] | c[15] | c[19] | c[23] | c[27] | c[31];
        if a_or == 0 {
            c.fill(0);
            continue;
        }
        for px in c.chunks_exact_mut(4) {
            let a = px[3];
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                let rcp = UNPREMUL_RECIP[a as usize];
                px[0] = (((px[0] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
                px[1] = (((px[1] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
                px[2] = (((px[2] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
            }
        }
    }
    for px in chunks.into_remainder().chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let rcp = UNPREMUL_RECIP[a as usize];
            px[0] = (((px[0] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
            px[1] = (((px[1] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
            px[2] = (((px[2] as u32 * rcp + 0x8000) >> 16).min(255)) as u8;
        }
    }
}

#[cfg(unix)]
pub(crate) fn write_posix_shm(name: &str, data: &[u8]) -> io::Result<()> {
    use std::ffi::CString;
    let c_name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid shm name"))?;
    unsafe {
        libc::shm_unlink(c_name.as_ptr());
        let fd = libc::shm_open(
            c_name.as_ptr(),
            libc::O_CREAT | libc::O_RDWR | libc::O_EXCL,
            0o600 as libc::c_uint,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::ftruncate(fd, data.len() as libc::off_t) != 0 {
            let err = io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(c_name.as_ptr());
            return Err(err);
        }
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            data.len().max(1),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        if ptr == libc::MAP_FAILED {
            let err = io::Error::last_os_error();
            libc::close(fd);
            libc::shm_unlink(c_name.as_ptr());
            return Err(err);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        libc::munmap(ptr, data.len().max(1));
        libc::close(fd);
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn write_posix_shm(_name: &str, _data: &[u8]) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "POSIX shm unsupported on this platform",
    ))
}

#[cfg(unix)]
pub(crate) fn unlink_posix_shm(name: &str) {
    if let Ok(c_name) = std::ffi::CString::new(name) {
        unsafe {
            libc::shm_unlink(c_name.as_ptr());
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn unlink_posix_shm(_name: &str) {}

fn read_until_da1(timeout: Duration) -> Vec<u8> {
    let mut buf = Vec::with_capacity(512);
    let deadline = Instant::now() + timeout;
    let mut tmp = [0u8; 512];

    #[cfg(unix)]
    {
        let fd = libc::STDIN_FILENO;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let rem_ms = (deadline - now).as_millis().min(80) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
            if rc < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if rc == 0 {
                break;
            }
            if (pfd.revents & libc::POLLIN) != 0 {
                let n = unsafe { libc::read(fd, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
                if n < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n as usize]);
                if contains_da1(&buf) {
                    loop {
                        let mut p2 = libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let r2 = unsafe { libc::poll(&mut p2, 1, 0) };
                        if r2 <= 0 || (p2.revents & libc::POLLIN) == 0 {
                            break;
                        }
                        let m = unsafe {
                            libc::read(fd, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len())
                        };
                        if m <= 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..m as usize]);
                    }
                    break;
                }
            } else {
                break;
            }
        }
    }
    buf
}

fn contains_da1(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1B && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut j = i + 3;
            let start = j;
            while j < buf.len() && (buf[j].is_ascii_digit() || buf[j] == b';') {
                j += 1;
            }
            if j > start && j < buf.len() && buf[j] == b'c' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn find_osc_end(data: &[u8], start: usize) -> (usize, usize) {
    let mut end = start;
    while end < data.len() {
        if data[end] == 0x07 {
            return (end, end + 1);
        }
        if data[end] == 0x1B && end + 1 < data.len() && data[end + 1] == b'\\' {
            return (end, end + 2);
        }
        end += 1;
    }
    (data.len(), data.len())
}

fn find_st_end(data: &[u8], start: usize) -> (usize, usize) {
    let mut end = start;
    while end + 1 < data.len() {
        if data[end] == 0x1B && data[end + 1] == b'\\' {
            return (end, end + 2);
        }
        end += 1;
    }
    (data.len(), data.len())
}

fn split_once_byte(bytes: &[u8], delim: u8) -> Option<(&[u8], &[u8])> {
    let pos = bytes.iter().position(|&b| b == delim)?;
    Some((&bytes[..pos], &bytes[pos + 1..]))
}

fn parse_kitty_id(meta: &[u8]) -> Option<u32> {
    let s = std::str::from_utf8(meta).ok()?;
    for part in s.split(',') {
        if let Some(val) = part.strip_prefix("i=") {
            return val.parse().ok();
        }
    }
    None
}

fn parse_two_nums(bytes: &[u8]) -> Option<(u32, u32)> {
    let s = std::str::from_utf8(bytes).ok()?;
    let (a, b) = s.split_once(';')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn parse_three_nums(bytes: &[u8]) -> Option<(u32, u32, u32)> {
    let s = std::str::from_utf8(bytes).ok()?;
    let mut it = s.split(';');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

fn parse_osc_rgb(bytes: &[u8]) -> Option<Rgb> {
    let s = std::str::from_utf8(bytes).ok()?;
    let rest = s.strip_prefix("rgb:")?;
    let mut parts = rest.split('/');
    let r = parse_hex_channel(parts.next()?)?;
    let g = parse_hex_channel(parts.next()?)?;
    let b = parse_hex_channel(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(Rgb { r, g, b })
}

fn parse_hex_channel(hex: &str) -> Option<u8> {
    if hex.is_empty() || hex.len() > 4 {
        return None;
    }
    let val = u16::from_str_radix(hex, 16).ok()?;
    Some(match hex.len() {
        1 => (val * 0x11) as u8,
        2 => val as u8,
        3 => ((val as u32 * 255 + 0x7FF) / 0xFFF) as u8,
        4 => (val >> 8) as u8,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rex_and_herdr_and_unsupported_probe_responses() {
        let rex = concat!(
            "\x1b[4;1440;2160t",
            "\x1b[6;36;18t",
            "\x1b[?1016;2$y",
            "\x1b[?2026;2$y",
            "\x1b]10;rgb:d2d2/d4d4/d9d9\x1b\\",
            "\x1b]11;rgb:1717/1919/1d1d\x1b\\",
            "\x1b_Gi=31;OK\x1b\\",
            "\x1b_Gi=32;OK\x1b\\",
            "\x1b_Gi=33;OK\x1b\\",
            "\x1b[?62;22c",
        )
        .as_bytes();
        let p = parse_gfx_probe(rex, Some((120, 40, 2160, 1440)));
        assert_eq!(p.medium, TransferMedium::Shm);
        assert!(p.supports_shm && p.supports_temp && p.supports_direct);
        assert!(p.sgr_pixel_1016 && p.sync_2026);
        assert_eq!((p.geometry.cell_w, p.geometry.cell_h), (18, 36));
        assert!((p.geometry.dpi_scale() - 2.0).abs() < 0.01);

        let herdr = concat!(
            "\x1b[4;720;1080t",
            "\x1b[6;18;9t",
            "\x1b_Gi=31;EINVAL: unsupported medium\x1b\\",
            "\x1b_Gi=32;EINVAL: unsupported medium\x1b\\",
            "\x1b_Gi=33;OK\x1b\\",
            "\x1b[?62;22c",
        )
        .as_bytes();
        let ph = parse_gfx_probe(herdr, Some((120, 40, 0, 0)));
        assert_eq!(ph.medium, TransferMedium::Direct);
        assert!(!ph.supports_shm && !ph.supports_temp && ph.supports_direct);
        assert_eq!((ph.geometry.cell_w, ph.geometry.cell_h), (9, 18));
        assert!((ph.geometry.dpi_scale() - 1.0).abs() < 0.01);

        let plain = b"\x1b[?1;2c";
        let pp = parse_gfx_probe(plain, Some((80, 24, 0, 0)));
        assert_eq!(pp.medium, TransferMedium::Unsupported);
        assert!(!pp.medium.is_supported());
    }

    #[test]
    fn unpremultiply_restores_straight_rgba_and_zeroes_transparent() {
        let mut buf = vec![0, 0, 0, 0, 105, 106, 108, 128, 210, 212, 217, 255];
        unpremultiply_rgba_in_place(&mut buf);
        assert_eq!(&buf[0..4], &[0, 0, 0, 0]);
        assert!((buf[4] as i32 - 209).abs() <= 1);
        assert!((buf[5] as i32 - 211).abs() <= 1);
        assert!((buf[6] as i32 - 215).abs() <= 1);
        assert_eq!(buf[7], 128);
        assert_eq!(&buf[8..12], &[210, 212, 217, 255]);
    }

    #[test]
    fn indexed8_png_roundtrips_pixel_exact_and_bails_above_256_colors() {
        let mut rgb = Vec::with_capacity(16 * 8 * 3);
        for y in 0..8 {
            for x in 0..16 {
                if (x + y) % 5 == 0 {
                    rgb.extend_from_slice(&[210, 212, 217]);
                } else if y == 3 {
                    rgb.extend_from_slice(&[117, 119, 123]);
                } else {
                    rgb.extend_from_slice(&[23, 25, 29]);
                }
            }
        }
        let png = encode_indexed8_png_if_possible(&rgb, 16, 8)
            .expect("<= 256 color page must encode as Indexed-8 PNG");
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .expect("PNG must decode cleanly")
            .to_rgb8();
        assert_eq!((decoded.width(), decoded.height()), (16, 8));
        assert_eq!(decoded.as_raw().as_slice(), rgb.as_slice());

        let mut many = Vec::with_capacity(300 * 3);
        for i in 0..300u32 {
            many.push((i & 0xFF) as u8);
            many.push(((i >> 8) & 0xFF) as u8);
            many.push(42);
        }
        assert!(encode_indexed8_png_if_possible(&many, 300, 1).is_none());
    }
}
