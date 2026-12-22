#[cfg(target_os = "macos")]
pub mod backend;
#[cfg(target_os = "macos")]
pub mod chrome;
#[cfg(target_os = "macos")]
pub mod coretext;
pub mod font_store;
pub mod fonts;
pub mod protocol;

use std::io::{self, Write};

use self::protocol::{GfxProbe, probe_gfx_in_raw_alt_screen};

pub fn probe_gfx_standalone() -> io::Result<GfxProbe> {
    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x1b[?1049h\x1b[?25l");
    let _ = stdout.flush();

    let res = probe_gfx_in_raw_alt_screen();

    let _ = stdout.write_all(b"\x1b[?25h\x1b[?1049l");
    let _ = stdout.flush();
    let _ = crossterm::terminal::disable_raw_mode();
    Ok(res)
}
