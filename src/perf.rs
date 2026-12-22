use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;

pub struct PerfLogger {
    writer: Option<BufWriter<std::fs::File>>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FrameMetrics {
    pub event: &'static str,
    pub parse_us: u64,
    pub layout_us: u64,
    pub paint_us: u64,
    pub write_us: u64,
    pub write_bytes: usize,
    pub full_redraw: bool,
    pub cols: u16,
    pub rows: u16,
    pub gfx_active: bool,
    pub gfx_raster_us: u64,
    pub gfx_encode_us: u64,
    pub gfx_cache_hit: bool,
}

#[cfg(unix)]
pub fn max_rss_kb() -> u64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    if rc != 0 {
        return 0;
    }
    #[cfg(target_os = "macos")]
    {
        (ru.ru_maxrss.max(0) as u64) / 1024
    }
    #[cfg(not(target_os = "macos"))]
    {
        ru.ru_maxrss.max(0) as u64
    }
}

#[cfg(not(unix))]
pub fn max_rss_kb() -> u64 {
    0
}

impl PerfLogger {
    pub fn from_env() -> Self {
        match std::env::var_os("EPUBVIEW_PERF_LOG") {
            Some(path) if !path.is_empty() => Self::open(Path::new(&path)),
            _ => Self { writer: None },
        }
    }

    pub fn open(path: &Path) -> Self {
        let file = OpenOptions::new().create(true).append(true).open(path).ok();
        Self {
            writer: file.map(BufWriter::new),
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.writer.is_some()
    }

    pub fn log_startup(
        &mut self,
        open_us: u64,
        parse_us: u64,
        layout_us: u64,
        first_frame_us: u64,
        write_bytes: usize,
    ) {
        if let Some(w) = &mut self.writer {
            let _ = writeln!(
                w,
                "kind=startup open_us={open_us} parse_us={parse_us} layout_us={layout_us} first_frame_us={first_frame_us} total_us={} write_bytes={write_bytes}",
                open_us + parse_us + layout_us + first_frame_us
            );
            let _ = w.flush();
        }
    }

    pub fn log_warning(&mut self, msg: &str) {
        if let Some(w) = &mut self.writer {
            let _ = writeln!(w, "kind=warn msg={msg}");
            let _ = w.flush();
        }
    }

    pub fn log_info(&mut self, msg: &str) {
        if let Some(w) = &mut self.writer {
            let _ = writeln!(w, "kind=info {msg}");
            let _ = w.flush();
        }
    }

    pub fn log_frame(&mut self, m: FrameMetrics) {
        if let Some(w) = &mut self.writer {
            if m.gfx_active {
                let _ = writeln!(
                    w,
                    "kind=frame event={} gfx=1 parse_us={} layout_us={} raster_us={} encode_us={} cache_hit={} paint_us={} write_us={} write_bytes={} full={} size={}x{} max_rss_kb={}",
                    m.event,
                    m.parse_us,
                    m.layout_us,
                    m.gfx_raster_us,
                    m.gfx_encode_us,
                    u8::from(m.gfx_cache_hit),
                    m.paint_us,
                    m.write_us,
                    m.write_bytes,
                    u8::from(m.full_redraw),
                    m.cols,
                    m.rows,
                    max_rss_kb(),
                );
            } else {
                let _ = writeln!(
                    w,
                    "kind=frame event={} parse_us={} layout_us={} paint_us={} write_us={} write_bytes={} full={} size={}x{}",
                    m.event,
                    m.parse_us,
                    m.layout_us,
                    m.paint_us,
                    m.write_us,
                    m.write_bytes,
                    u8::from(m.full_redraw),
                    m.cols,
                    m.rows,
                );
            }
            let _ = w.flush();
        }
    }
}
