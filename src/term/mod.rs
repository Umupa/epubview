pub mod clipboard;
pub mod grid;
pub mod palette;
pub mod probe;
pub mod theme;

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::layout::{AmbiguousWidthOption, WidthPolicy};
use crate::term::palette::Palette;
use crate::term::probe::{ModeSupport, ProbeResult};

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static ENABLED_2027: AtomicBool = AtomicBool::new(false);
static ENABLED_2031: AtomicBool = AtomicBool::new(false);
static ENABLED_1016: AtomicBool = AtomicBool::new(false);
static THEMED: AtomicBool = AtomicBool::new(false);
static GFX_CLEANUP_NEEDED: AtomicBool = AtomicBool::new(false);

pub struct TerminalSession {
    pub probe: ProbeResult,
    pub palette: Palette,
    pub width_policy: WidthPolicy,
}

impl TerminalSession {
    pub fn enter(ambiguous_opt: AmbiguousWidthOption) -> io::Result<Self> {
        install_panic_hook();

        crossterm::terminal::enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        let _ = crossterm::event::poll(std::time::Duration::ZERO);

        {
            let mut stdout = io::stdout();
            stdout.write_all(b"\x1b[?1049h\x1b[?25l")?;
            stdout.flush()?;
        }

        let probe = probe::probe_in_raw_alt_screen();
        let palette = Palette::from_probe(&probe);
        let width_policy = probe.width_policy(ambiguous_opt);

        let mut init_seq = Vec::with_capacity(64);
        if matches!(
            probe.grapheme_2027,
            ModeSupport::Supported {
                initially_set: false
            }
        ) {
            init_seq.extend_from_slice(b"\x1b[?2027h");
            ENABLED_2027.store(true, Ordering::SeqCst);
        }
        if matches!(
            probe.theme_2031,
            ModeSupport::Supported {
                initially_set: false
            }
        ) {
            init_seq.extend_from_slice(b"\x1b[?2031h");
            ENABLED_2031.store(true, Ordering::SeqCst);
        }
        init_seq.extend_from_slice(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2004h");

        {
            let mut stdout = io::stdout();
            stdout.write_all(&init_seq)?;
            stdout.flush()?;
        }

        Ok(Self {
            probe,
            palette,
            width_policy,
        })
    }

    pub fn set_terminal_colors(colors: Option<(probe::Rgb, probe::Rgb)>) -> io::Result<()> {
        let was = THEMED.swap(colors.is_some(), Ordering::SeqCst);
        if !was && colors.is_none() {
            return Ok(());
        }
        theme::write_terminal_colors(&mut io::stdout(), colors)
    }

    pub fn mark_gfx_active() {
        GFX_CLEANUP_NEEDED.store(true, Ordering::SeqCst);
    }

    pub fn set_sgr_pixel_mouse(enable: bool) -> io::Result<()> {
        let was = ENABLED_1016.swap(enable, Ordering::SeqCst);
        if was == enable {
            return Ok(());
        }
        let mut stdout = io::stdout();
        if enable {
            stdout.write_all(b"\x1b[?1006l\x1b[?1016h")?;
        } else {
            stdout.write_all(b"\x1b[?1016l\x1b[?1006h")?;
        }
        stdout.flush()
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        restore_terminal();
    }
}

pub fn restore_terminal() {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }

    let mut seq = Vec::with_capacity(140);
    if GFX_CLEANUP_NEEDED.swap(false, Ordering::SeqCst) {
        seq.extend_from_slice(b"\x1b_Ga=d,d=A,q=2\x1b\\");
    }
    if ENABLED_1016.swap(false, Ordering::SeqCst) {
        seq.extend_from_slice(b"\x1b[?1016l");
    }
    if THEMED.swap(false, Ordering::SeqCst) {
        let _ = theme::write_terminal_colors(&mut seq, None);
    }
    seq.extend_from_slice(b"\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l");
    if ENABLED_2027.swap(false, Ordering::SeqCst) {
        seq.extend_from_slice(b"\x1b[?2027l");
    }
    if ENABLED_2031.swap(false, Ordering::SeqCst) {
        seq.extend_from_slice(b"\x1b[?2031l");
    }
    seq.extend_from_slice(b"\x1b[0m\x1b[?25h\x1b[?1049l");

    let mut stdout = io::stdout();
    let _ = stdout.write_all(&seq);
    let _ = stdout.flush();
    let _ = crossterm::terminal::disable_raw_mode();
}

fn install_panic_hook() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            default_hook(info);
        }));
    });
}
