use std::fmt;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::gfx::protocol::{
    PixelGeometry, TransferMedium, query_winsize_full, resolve_pixel_geometry, unlink_posix_shm,
    write_posix_shm,
};
use crate::layout::{AmbiguousWidthOption, WidthPolicy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeSupport {
    Supported { initially_set: bool },
    Permanent,
    Unsupported,
    Unknown,
}

impl ModeSupport {
    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported { .. } | Self::Permanent)
    }
}

impl fmt::Display for ModeSupport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Supported {
                initially_set: true,
            } => write!(f, "supported (set)"),
            Self::Supported {
                initially_set: false,
            } => write!(f, "supported (reset)"),
            Self::Permanent => write!(f, "permanent"),
            Self::Unsupported => write!(f, "unsupported"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveSize {
    pub cols: u16,
    pub rows: u16,
    pub winsize: Option<(u16, u16)>,
    pub cpr_size: Option<(u16, u16)>,
    pub mismatched: bool,
}

impl EffectiveSize {
    pub fn warning_message(&self) -> Option<String> {
        if !self.mismatched {
            return None;
        }
        let (wc, wr) = self.winsize?;
        let (cc, cr) = self.cpr_size?;
        Some(format!(
            "size mismatch: tiocgwinsz={wc}x{wr} cpr={cc}x{cr} effective={}x{}",
            self.cols, self.rows
        ))
    }
}

pub fn resolve_effective_size(
    winsize: Option<(u16, u16)>,
    cpr_size: Option<(u16, u16)>,
) -> EffectiveSize {
    let winsize = winsize.filter(|&(c, r)| c > 0 && r > 0);
    let cpr_size = cpr_size.filter(|&(c, r)| c > 0 && r > 0);
    match (winsize, cpr_size) {
        (Some((wc, wr)), Some((cc, cr))) => EffectiveSize {
            cols: wc.min(cc).max(1),
            rows: wr.min(cr).max(1),
            winsize,
            cpr_size,
            mismatched: (wc, wr) != (cc, cr),
        },
        (Some((wc, wr)), None) => EffectiveSize {
            cols: wc.max(1),
            rows: wr.max(1),
            winsize,
            cpr_size: None,
            mismatched: false,
        },
        (None, Some((cc, cr))) => EffectiveSize {
            cols: cc.max(1),
            rows: cr.max(1),
            winsize: None,
            cpr_size,
            mismatched: false,
        },
        (None, None) => EffectiveSize {
            cols: 80,
            rows: 24,
            winsize: None,
            cpr_size: None,
            mismatched: false,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeTracker {
    pub cols: u16,
    pub rows: u16,
    last_winsize: Option<(u16, u16)>,
}

impl SizeTracker {
    pub fn from_effective(eff: EffectiveSize) -> Self {
        Self {
            cols: eff.cols.max(1),
            rows: eff.rows.max(1),
            last_winsize: eff.winsize,
        }
    }

    pub fn reconcile_winsize(&mut self, winsize: Option<(u16, u16)>) -> Option<(u16, u16)> {
        let (wc, wr) = winsize.filter(|&(c, r)| c > 0 && r > 0)?;
        if self.last_winsize == Some((wc, wr)) {
            return None;
        }
        self.last_winsize = Some((wc, wr));
        if self.cols != wc || self.rows != wr {
            self.cols = wc;
            self.rows = wr;
            Some((wc, wr))
        } else {
            None
        }
    }

    pub fn apply_verified(&mut self, eff: EffectiveSize) -> Option<(u16, u16)> {
        if eff.winsize.is_some() {
            self.last_winsize = eff.winsize;
        }
        let nc = eff.cols.max(1);
        let nr = eff.rows.max(1);
        if self.cols != nc || self.rows != nr {
            self.cols = nc;
            self.rows = nr;
            Some((nc, nr))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub sync_update_2026: ModeSupport,
    pub grapheme_2027: ModeSupport,
    pub theme_2031: ModeSupport,
    pub sgr_pixel_1016: ModeSupport,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub osc4_highlights: [Option<Rgb>; 4],
    pub width_lquote: Option<u8>,
    pub width_emdash: Option<u8>,
    pub width_ellipsis: Option<u8>,
    pub cols: u16,
    pub rows: u16,
    pub winsize: Option<(u16, u16)>,
    pub cpr_size: Option<(u16, u16)>,
    pub size_mismatched: bool,
    pub gfx_medium: TransferMedium,
    pub gfx_supports_shm: bool,
    pub gfx_supports_temp: bool,
    pub gfx_supports_direct: bool,
    pub csi_14t_px: Option<(u32, u32)>,
    pub csi_16t_px: Option<(u32, u32)>,
    pub pixel_geometry: PixelGeometry,
    pub elapsed_us: u64,
    pub is_tty: bool,
}

impl ProbeResult {
    pub fn unavailable(cols: u16, rows: u16) -> Self {
        let pixel_geometry = resolve_pixel_geometry(Some((cols, rows, 0, 0)), None, None);
        Self {
            sync_update_2026: ModeSupport::Unknown,
            grapheme_2027: ModeSupport::Unknown,
            theme_2031: ModeSupport::Unknown,
            sgr_pixel_1016: ModeSupport::Unknown,
            fg: None,
            bg: None,
            osc4_highlights: [None; 4],
            width_lquote: None,
            width_emdash: None,
            width_ellipsis: None,
            cols,
            rows,
            winsize: Some((cols, rows)),
            cpr_size: None,
            size_mismatched: false,
            gfx_medium: TransferMedium::Unsupported,
            gfx_supports_shm: false,
            gfx_supports_temp: false,
            gfx_supports_direct: false,
            csi_14t_px: None,
            csi_16t_px: None,
            pixel_geometry,
            elapsed_us: 0,
            is_tty: false,
        }
    }

    pub fn effective_size(&self) -> EffectiveSize {
        EffectiveSize {
            cols: self.cols,
            rows: self.rows,
            winsize: self.winsize,
            cpr_size: self.cpr_size,
            mismatched: self.size_mismatched,
        }
    }

    pub fn width_policy(&self, opt: AmbiguousWidthOption) -> WidthPolicy {
        match opt {
            AmbiguousWidthOption::Narrow => WidthPolicy::narrow(),
            AmbiguousWidthOption::Wide => WidthPolicy::wide(),
            AmbiguousWidthOption::Auto => {
                let mut overrides = Vec::new();
                let mut wide_votes = 0u8;
                let mut narrow_votes = 0u8;

                let mut vote = |w: u8| {
                    if w >= 2 {
                        wide_votes += 1;
                    } else {
                        narrow_votes += 1;
                    }
                };

                if let Some(w) = self.width_lquote {
                    vote(w);
                    for c in ['\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}'] {
                        overrides.push((c, w));
                    }
                }
                if let Some(w) = self.width_emdash {
                    vote(w);
                    for c in ['\u{2014}', '\u{2015}', '\u{2013}'] {
                        overrides.push((c, w));
                    }
                }
                if let Some(w) = self.width_ellipsis {
                    vote(w);
                    overrides.push(('\u{2026}', w));
                }

                let ambiguous_default = if wide_votes > narrow_votes { 2 } else { 1 };
                WidthPolicy::new(ambiguous_default, overrides)
            }
        }
    }

    pub fn format_report(&self) -> String {
        let fmt_opt_rgb = |c: Option<Rgb>| match c {
            Some(rgb) => format!("{rgb} (rgb:{},{},{})", rgb.r, rgb.g, rgb.b),
            None => "unavailable".to_string(),
        };
        let fmt_opt_w = |w: Option<u8>| match w {
            Some(v) => format!("{v} col(s)"),
            None => "unavailable (fallback: 1)".to_string(),
        };
        let fmt_winsize = match self.winsize {
            Some((c, r)) => format!("{c}x{r}"),
            None => "unavailable".to_string(),
        };
        let fmt_cpr = match (self.winsize, self.cpr_size) {
            (Some((wc, wr)), Some((cc, cr))) if (wc, wr) == (cc, cr) => {
                format!("{cc}x{cr} (match)")
            }
            (Some((wc, wr)), Some((cc, cr))) => {
                format!(
                    "{cc}x{cr} (MISMATCH: winsize={wc}x{wr} vs cpr={cc}x{cr} -> effective={}x{})",
                    self.cols, self.rows
                )
            }
            (None, Some((cc, cr))) => format!("{cc}x{cr}"),
            (_, None) => "unavailable".to_string(),
        };
        format!(
            concat!(
                "epubview terminal probe\n",
                "  tty:              {}\n",
                "  size (effective): {}x{}\n",
                "  size (winsize):   {}\n",
                "  size (cpr):       {}\n",
                "  mode 2026:        {} (synchronized output)\n",
                "  mode 2027:        {} (grapheme clustering)\n",
                "  mode 2031:        {} (theme change notifications)\n",
                "  mode 1016:        {} (SGR-pixel mouse)\n",
                "  kitty graphics:   {} (shm={} temp={} direct={})\n",
                "  cell pixels:      {}x{} (area {}x{}, scale {:.2}x)\n",
                "  osc 10 (fg):      {}\n",
                "  osc 11 (bg):      {}\n",
                "  width U+201C “:   {}\n",
                "  width U+2014 —:   {}\n",
                "  width U+2026 …:   {}\n",
                "  probe time:       {:.2} ms\n"
            ),
            self.is_tty,
            self.cols,
            self.rows,
            fmt_winsize,
            fmt_cpr,
            self.sync_update_2026,
            self.grapheme_2027,
            self.theme_2031,
            self.sgr_pixel_1016,
            self.gfx_medium.as_str(),
            self.gfx_supports_shm,
            self.gfx_supports_temp,
            self.gfx_supports_direct,
            self.pixel_geometry.cell_w,
            self.pixel_geometry.cell_h,
            self.pixel_geometry.area_w,
            self.pixel_geometry.area_h,
            self.pixel_geometry.dpi_scale(),
            fmt_opt_rgb(self.fg),
            fmt_opt_rgb(self.bg),
            fmt_opt_w(self.width_lquote),
            fmt_opt_w(self.width_emdash),
            fmt_opt_w(self.width_ellipsis),
            self.elapsed_us as f64 / 1000.0,
        )
    }
}

const PROBE_PREFIX: &str = concat!(
    "\x1b[?2026$p",
    "\x1b[?2027$p",
    "\x1b[?2031$p",
    "\x1b[?1016$p",
    "\x1b[14t",
    "\x1b[16t",
    "\x1b]10;?\x1b\\",
    "\x1b]11;?\x1b\\",
    "\x1b]4;3;?\x1b\\",
    "\x1b]4;2;?\x1b\\",
    "\x1b]4;4;?\x1b\\",
    "\x1b]4;5;?\x1b\\",
    "\x1b[1;1H\x1b[2K\u{201C}\x1b[6n",
    "\x1b[1;1H\x1b[2K\u{2014}\x1b[6n",
    "\x1b[1;1H\x1b[2K\u{2026}\x1b[6n",
    "\x1b[1;1H\x1b[2K",
    "\x1b[9999;9999H\x1b[6n",
    "\x1b[1;1H",
);

const CPR_SIZE_SEQUENCE: &str = "\x1b[s\x1b[9999;9999H\x1b[6n\x1b[u\x1b[c";

const CPR_AND_PIXELS_SEQUENCE: &str = "\x1b[s\x1b[9999;9999H\x1b[6n\x1b[u\x1b[14t\x1b[16t\x1b[c";

pub fn probe_standalone() -> io::Result<ProbeResult> {
    let (cols, rows) = query_winsize().unwrap_or((80, 24));
    if !is_tty() {
        return Ok(ProbeResult::unavailable(cols, rows));
    }

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x1b[?1049h\x1b[?25l");
    let _ = stdout.flush();

    let result = probe_in_raw_alt_screen();

    let _ = stdout.write_all(b"\x1b[?25h\x1b[?1049l");
    let _ = stdout.flush();
    let _ = crossterm::terminal::disable_raw_mode();

    Ok(result)
}

pub fn probe_in_raw_alt_screen() -> ProbeResult {
    let ws_full_before = query_winsize_full();
    let winsize_before = ws_full_before.map(|(c, r, _, _)| (c, r));
    let (fallback_c, fallback_r) = winsize_before.unwrap_or((80, 24));
    if !is_tty() {
        return ProbeResult::unavailable(fallback_c, fallback_r);
    }

    let start = Instant::now();
    let pid = std::process::id();
    let pixel_1x1 = [0x00u8, 0x00, 0x00, 0xFF];
    let shm_name = format!("/tty-graphics-protocol-p{:04x}", pid & 0xFFFF);
    let shm_created = write_posix_shm(&shm_name, &pixel_1x1).is_ok();
    let tmp_path = format!("/tmp/tty-graphics-protocol-p-{pid}");
    let tmp_created = std::fs::write(&tmp_path, pixel_1x1).is_ok();

    let mut seq = Vec::with_capacity(PROBE_PREFIX.len() + 320);
    seq.extend_from_slice(PROBE_PREFIX.as_bytes());
    if shm_created {
        let b64 = BASE64.encode(shm_name.as_bytes());
        let _ = write!(seq, "\x1b_Gi=31,a=q,t=s,f=32,s=1,v=1,S=4;{b64}\x1b\\");
    }
    if tmp_created {
        let b64 = BASE64.encode(tmp_path.as_bytes());
        let _ = write!(seq, "\x1b_Gi=32,a=q,t=t,f=32,s=1,v=1;{b64}\x1b\\");
    }
    seq.extend_from_slice(b"\x1b_Gi=33,a=q,t=d,f=32,s=1,v=1;AAAAAA==\x1b\\\x1b[c");

    let mut stdout = io::stdout();
    let write_ok = stdout.write_all(&seq).is_ok() && stdout.flush().is_ok();
    let raw = if write_ok {
        read_until_da1(Duration::from_millis(220))
    } else {
        Vec::new()
    };

    if shm_created {
        unlink_posix_shm(&shm_name);
    }
    if tmp_created {
        let _ = std::fs::remove_file(&tmp_path);
    }

    if !write_ok {
        return ProbeResult::unavailable(fallback_c, fallback_r);
    }

    let mut parsed = parse_probe_responses(&raw);

    let ws_full_after = query_winsize_full().or(ws_full_before);
    let winsize_after = ws_full_after.map(|(c, r, _, _)| (c, r));
    let cpr_final = if winsize_before.is_some() && winsize_after != winsize_before {
        probe_cpr_size()
    } else {
        parsed.cpr_size
    };

    let eff = resolve_effective_size(winsize_after, cpr_final);
    parsed.cols = eff.cols;
    parsed.rows = eff.rows;
    parsed.winsize = eff.winsize;
    parsed.cpr_size = eff.cpr_size;
    parsed.size_mismatched = eff.mismatched;
    let ws_px = ws_full_after.map(|(_, _, xp, yp)| (eff.cols, eff.rows, xp, yp));
    parsed.pixel_geometry = resolve_pixel_geometry(ws_px, parsed.csi_14t_px, parsed.csi_16t_px);
    parsed.elapsed_us = start.elapsed().as_micros() as u64;
    parsed.is_tty = true;
    parsed
}

pub fn probe_cpr_size() -> Option<(u16, u16)> {
    if !is_tty() {
        return None;
    }
    let mut stdout = io::stdout();
    stdout.write_all(CPR_SIZE_SEQUENCE.as_bytes()).ok()?;
    stdout.flush().ok()?;
    let raw = read_until_da1(Duration::from_millis(35));
    parse_cpr_size_response(&raw)
}

pub fn query_effective_size() -> EffectiveSize {
    let ws = query_winsize();
    let cpr = probe_cpr_size();
    resolve_effective_size(ws, cpr)
}

pub fn query_effective_size_and_pixels(
    include_pixels: bool,
) -> (EffectiveSize, Option<PixelGeometry>) {
    let ws_full = query_winsize_full();
    let ws = ws_full.map(|(c, r, _, _)| (c, r));
    if !is_tty() {
        let eff = resolve_effective_size(ws, None);
        let px = include_pixels.then(|| {
            let ws_px = ws_full.map(|(_, _, xp, yp)| (eff.cols, eff.rows, xp, yp));
            resolve_pixel_geometry(ws_px, None, None)
        });
        return (eff, px);
    }

    let seq = if include_pixels {
        CPR_AND_PIXELS_SEQUENCE
    } else {
        CPR_SIZE_SEQUENCE
    };
    let mut stdout = io::stdout();
    let raw = if stdout.write_all(seq.as_bytes()).is_ok() && stdout.flush().is_ok() {
        read_until_da1(Duration::from_millis(40))
    } else {
        Vec::new()
    };

    let cpr = parse_cpr_size_response(&raw);
    let eff = resolve_effective_size(ws, cpr);
    let px = include_pixels.then(|| {
        let mut csi_14t = None;
        let mut csi_16t = None;
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == 0x1B && i + 1 < raw.len() && raw[i + 1] == b'[' {
                let start = i + 2;
                let mut end = start;
                while end < raw.len() && !(0x40..=0x7E).contains(&raw[end]) {
                    end += 1;
                }
                if end < raw.len() {
                    if raw[end] == b't'
                        && let Some((kind, h, w)) = parse_three_nums(&raw[start..end])
                    {
                        if kind == 4 && w > 0 && h > 0 {
                            csi_14t = Some((w, h));
                        } else if kind == 6 && w > 0 && h > 0 {
                            csi_16t = Some((w, h));
                        }
                    }
                    i = end + 1;
                    continue;
                }
                break;
            }
            i += 1;
        }
        let ws_px = ws_full.map(|(_, _, xp, yp)| (eff.cols, eff.rows, xp, yp));
        resolve_pixel_geometry(ws_px, csi_14t, csi_16t)
    });
    (eff, px)
}

pub fn parse_cpr_size_response(data: &[u8]) -> Option<(u16, u16)> {
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x1B && i + 1 < data.len() && data[i + 1] == b'[' {
            let start = i + 2;
            let mut end = start;
            while end < data.len() && !(0x40..=0x7E).contains(&data[end]) {
                end += 1;
            }
            if end < data.len() {
                if data[end] == b'R'
                    && let Some((row, col)) = parse_two_nums(&data[start..end])
                    && row > 0
                    && col > 0
                {
                    return Some((
                        col.min(u16::MAX as u32) as u16,
                        row.min(u16::MAX as u32) as u16,
                    ));
                }
                i = end + 1;
                continue;
            }
            break;
        }
        i += 1;
    }
    None
}

pub fn query_winsize() -> Option<(u16, u16)> {
    #[cfg(unix)]
    {
        for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO] {
            let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
            let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
            if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                return Some((ws.ws_col, ws.ws_row));
            }
        }
    }
    crossterm::terminal::size().ok()
}

pub fn is_tty() -> bool {
    #[cfg(unix)]
    unsafe {
        libc::isatty(libc::STDIN_FILENO) != 0 && libc::isatty(libc::STDOUT_FILENO) != 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn read_until_da1(timeout: Duration) -> Vec<u8> {
    let mut buf = Vec::with_capacity(512);
    let deadline = Instant::now() + timeout;
    let mut tmp = [0u8; 256];

    #[cfg(unix)]
    {
        let fd = libc::STDIN_FILENO;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining_ms = (deadline - now).as_millis().min(80) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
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
                if contains_da1_response(&buf) {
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

fn contains_da1_response(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1B && buf[i + 1] == b'[' {
            let mut j = i + 2;
            if j < buf.len() && buf[j] == b'?' {
                j += 1;
                let param_start = j;
                while j < buf.len() && (buf[j].is_ascii_digit() || buf[j] == b';') {
                    j += 1;
                }
                if j > param_start && j < buf.len() && buf[j] == b'c' {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub fn parse_probe_responses(data: &[u8]) -> ProbeResult {
    let mut res = ProbeResult::unavailable(80, 24);
    let mut cprs: Vec<(u32, u32)> = Vec::with_capacity(4);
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
                    let final_byte = data[end];
                    let params = &data[start..end];
                    if final_byte == b'y' && params.ends_with(b"$") && params.starts_with(b"?") {
                        let body = &params[1..params.len() - 1];
                        if let Some((mode, status)) = parse_two_nums(body) {
                            let support = match status {
                                1 => ModeSupport::Supported {
                                    initially_set: true,
                                },
                                2 => ModeSupport::Supported {
                                    initially_set: false,
                                },
                                3 => ModeSupport::Permanent,
                                0 | 4 => ModeSupport::Unsupported,
                                _ => ModeSupport::Unknown,
                            };
                            match mode {
                                2026 => res.sync_update_2026 = support,
                                2027 => res.grapheme_2027 = support,
                                2031 => res.theme_2031 = support,
                                1016 => res.sgr_pixel_1016 = support,
                                _ => {}
                            }
                        }
                    } else if final_byte == b't' {
                        if let Some((kind, h, w)) = parse_three_nums(params)
                            && w > 0
                            && h > 0
                        {
                            if kind == 4 {
                                res.csi_14t_px = Some((w, h));
                            } else if kind == 6 {
                                res.csi_16t_px = Some((w, h));
                            }
                        }
                    } else if final_byte == b'R'
                        && let Some((row, col)) = parse_two_nums(params)
                        && row > 0
                        && col > 0
                    {
                        cprs.push((row, col));
                    }
                    i = end + 1;
                    continue;
                }
                break;
            }
            b']' => {
                let start = i + 2;
                let mut end = start;
                let mut next_i = data.len();
                while end < data.len() {
                    if data[end] == 0x07 {
                        next_i = end + 1;
                        break;
                    }
                    if data[end] == 0x1B && end + 1 < data.len() && data[end + 1] == b'\\' {
                        next_i = end + 2;
                        break;
                    }
                    end += 1;
                }
                if end < data.len() {
                    let body = &data[start..end];
                    if let Some(rest) = body.strip_prefix(b"10;") {
                        if let Some(rgb) = parse_osc_rgb(rest) {
                            res.fg = Some(rgb);
                        }
                    } else if let Some(rest) = body.strip_prefix(b"11;")
                        && let Some(rgb) = parse_osc_rgb(rest)
                    {
                        res.bg = Some(rgb);
                    } else if let Some(rest) = body.strip_prefix(b"4;") {
                        parse_osc4_highlights(rest, &mut res.osc4_highlights);
                    }
                    i = next_i;
                    continue;
                }
                break;
            }
            b'_' => {
                let start = i + 2;
                let mut end = start;
                let mut next_i = data.len();
                while end + 1 < data.len() {
                    if data[end] == 0x1B && data[end + 1] == b'\\' {
                        next_i = end + 2;
                        break;
                    }
                    end += 1;
                }
                if end < data.len() {
                    let body = &data[start..end];
                    if let Some(rest) = body.strip_prefix(b"G")
                        && let Some(pos) = rest.iter().position(|&b| b == b';')
                    {
                        let meta = &rest[..pos];
                        let status = &rest[pos + 1..];
                        if status == b"OK"
                            && let Some(id) = parse_kitty_id_meta(meta)
                        {
                            match id {
                                31 => res.gfx_supports_shm = true,
                                32 => res.gfx_supports_temp = true,
                                33 => res.gfx_supports_direct = true,
                                _ => {}
                            }
                        }
                    }
                    i = next_i;
                    continue;
                }
                break;
            }
            _ => {
                i += 1;
            }
        }
    }

    res.gfx_medium = if res.gfx_supports_shm {
        TransferMedium::Shm
    } else if res.gfx_supports_temp {
        TransferMedium::TempFile
    } else if res.gfx_supports_direct {
        TransferMedium::Direct
    } else {
        TransferMedium::Unsupported
    };

    if cprs.len() >= 4 {
        if cprs[0].0 == 1 && (2..=3).contains(&cprs[0].1) {
            res.width_lquote = Some((cprs[0].1 - 1) as u8);
        }
        if cprs[1].0 == 1 && (2..=3).contains(&cprs[1].1) {
            res.width_emdash = Some((cprs[1].1 - 1) as u8);
        }
        if cprs[2].0 == 1 && (2..=3).contains(&cprs[2].1) {
            res.width_ellipsis = Some((cprs[2].1 - 1) as u8);
        }
        let (rows, cols) = cprs[3];
        res.cpr_size = Some((
            cols.min(u16::MAX as u32) as u16,
            rows.min(u16::MAX as u32) as u16,
        ));
    } else {
        let mut widths = Vec::with_capacity(3);
        for &(row, col) in &cprs {
            if widths.len() < 3 && row == 1 && (2..=3).contains(&col) {
                widths.push((col - 1) as u8);
            } else {
                res.cpr_size = Some((
                    col.min(u16::MAX as u32) as u16,
                    row.min(u16::MAX as u32) as u16,
                ));
            }
        }
        if let Some(&w) = widths.first() {
            res.width_lquote = Some(w);
        }
        if let Some(&w) = widths.get(1) {
            res.width_emdash = Some(w);
        }
        if let Some(&w) = widths.get(2) {
            res.width_ellipsis = Some(w);
        }
    }
    res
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

fn parse_kitty_id_meta(meta: &[u8]) -> Option<u32> {
    let s = std::str::from_utf8(meta).ok()?;
    for part in s.split(',') {
        if let Some(val) = part.strip_prefix("i=") {
            return val.parse().ok();
        }
    }
    None
}

fn parse_osc4_highlights(bytes: &[u8], out: &mut [Option<Rgb>; 4]) {
    let Ok(s) = std::str::from_utf8(bytes) else {
        return;
    };
    let mut parts = s.split(';');
    while let (Some(idx_str), Some(val_str)) = (parts.next(), parts.next()) {
        let Ok(idx) = idx_str.parse::<u8>() else {
            continue;
        };
        let slot = match idx {
            3 => 0,
            2 => 1,
            4 => 2,
            5 => 3,
            _ => continue,
        };
        if let Some(rgb) = parse_osc_rgb(val_str.as_bytes()) {
            out[slot] = Some(rgb);
        }
    }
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
    let scaled = match hex.len() {
        1 => (val * 0x11) as u8,
        2 => val as u8,
        3 => ((val as u32 * 255 + 0x7FF) / 0xFFF) as u8,
        4 => (val >> 8) as u8,
        _ => return None,
    };
    Some(scaled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full_probe_response_st_and_bel() {
        let raw = concat!(
            "\x1b[?2026;2$y",
            "\x1b[?2027;1$y",
            "\x1b[?2031;0$y",
            "\x1b]10;rgb:e5e5/e9e9/f0f0\x1b\\",
            "\x1b]11;rgb:2e/34/40\x07",
            "\x1b[1;2R",
            "\x1b[1;3R",
            "\x1b[1;3R",
            "\x1b[40;120R",
            "\x1b[?62;22c",
        )
        .as_bytes();

        assert!(contains_da1_response(raw));
        let p = parse_probe_responses(raw);
        assert_eq!(p.cpr_size, Some((120, 40)));
        assert_eq!(
            p.sync_update_2026,
            ModeSupport::Supported {
                initially_set: false
            }
        );
        assert_eq!(
            p.grapheme_2027,
            ModeSupport::Supported {
                initially_set: true
            }
        );
        assert_eq!(p.theme_2031, ModeSupport::Unsupported);
        assert_eq!(
            p.fg,
            Some(Rgb {
                r: 0xe5,
                g: 0xe9,
                b: 0xf0
            })
        );
        assert_eq!(
            p.bg,
            Some(Rgb {
                r: 0x2e,
                g: 0x34,
                b: 0x40
            })
        );
        assert_eq!(p.width_lquote, Some(1));
        assert_eq!(p.width_emdash, Some(2));
        assert_eq!(p.width_ellipsis, Some(2));

        let policy = p.width_policy(AmbiguousWidthOption::Auto);
        assert_eq!(policy.grapheme_width("“"), 1);
        assert_eq!(policy.grapheme_width("”"), 1);
        assert_eq!(policy.grapheme_width("—"), 2);
        assert_eq!(policy.grapheme_width("…"), 2);
        assert_eq!(policy.ambiguous_default, 2);
    }

    #[test]
    fn resolve_effective_size_takes_min_and_flags_mismatch() {
        let m = resolve_effective_size(Some((100, 40)), Some((100, 40)));
        assert_eq!((m.cols, m.rows), (100, 40));
        assert!(!m.mismatched);
        assert!(m.warning_message().is_none());

        let rex = resolve_effective_size(Some((120, 40)), Some((76, 32)));
        assert_eq!((rex.cols, rex.rows), (76, 32));
        assert!(rex.mismatched);
        let warn = rex.warning_message().unwrap();
        assert!(warn.contains("tiocgwinsz=120x40"));
        assert!(warn.contains("cpr=76x32"));
        assert!(warn.contains("effective=76x32"));

        let mixed = resolve_effective_size(Some((70, 50)), Some((90, 30)));
        assert_eq!((mixed.cols, mixed.rows), (70, 30));
        assert!(mixed.mismatched);

        let no_cpr = resolve_effective_size(Some((80, 24)), None);
        assert_eq!((no_cpr.cols, no_cpr.rows), (80, 24));
        assert!(!no_cpr.mismatched);

        assert_eq!(
            parse_cpr_size_response(b"\x1b[28;84R\x1b[?62;22c"),
            Some((84, 28))
        );
    }

    #[test]
    fn size_tracker_reconciles_missed_sigwinch_and_preserves_cpr_clamp() {
        let init = resolve_effective_size(Some((120, 40)), Some((120, 40)));
        let mut tracker = SizeTracker::from_effective(init);
        assert_eq!((tracker.cols, tracker.rows), (120, 40));

        assert_eq!(tracker.reconcile_winsize(Some((120, 40))), None);

        assert_eq!(tracker.reconcile_winsize(Some((62, 46))), Some((62, 46)));
        assert_eq!((tracker.cols, tracker.rows), (62, 46));
        assert_eq!(tracker.reconcile_winsize(Some((62, 46))), None);

        assert_eq!(tracker.reconcile_winsize(Some((24, 6))), Some((24, 6)));
        assert_eq!(tracker.reconcile_winsize(Some((100, 35))), Some((100, 35)));

        let clamped = resolve_effective_size(Some((100, 35)), Some((80, 24)));
        assert_eq!(tracker.apply_verified(clamped), Some((80, 24)));
        assert_eq!((tracker.cols, tracker.rows), (80, 24));

        assert_eq!(tracker.reconcile_winsize(Some((100, 35))), None);
        assert_eq!((tracker.cols, tracker.rows), (80, 24));

        assert_eq!(tracker.reconcile_winsize(Some((62, 46))), Some((62, 46)));
        assert_eq!((tracker.cols, tracker.rows), (62, 46));

        let confirmed = resolve_effective_size(Some((62, 46)), Some((62, 46)));
        assert_eq!(tracker.apply_verified(confirmed), None);
    }

    #[test]
    fn parse_osc4_highlight_palette_single_and_chained() {
        let raw = concat!(
            "\x1b]11;rgb:1e1e/2222/2a2a\x1b\\",
            "\x1b]4;3;rgb:ebeb/cbcb/8b8b\x1b\\",
            "\x1b]4;2;rgb:a3a3/bebe/8c8c\x07",
            "\x1b]4;4;rgb:81/a1/c1;5;rgb:b4b4/8e8e/adad\x1b\\",
            "\x1b[?62;22c",
        )
        .as_bytes();
        let p = parse_probe_responses(raw);
        assert_eq!(
            p.osc4_highlights[0],
            Some(Rgb {
                r: 0xeb,
                g: 0xcb,
                b: 0x8b
            })
        );
        assert_eq!(
            p.osc4_highlights[1],
            Some(Rgb {
                r: 0xa3,
                g: 0xbe,
                b: 0x8c
            })
        );
        assert_eq!(
            p.osc4_highlights[2],
            Some(Rgb {
                r: 0x81,
                g: 0xa1,
                b: 0xc1
            })
        );
        assert_eq!(
            p.osc4_highlights[3],
            Some(Rgb {
                r: 0xb4,
                g: 0x8e,
                b: 0xad
            })
        );
    }
}
