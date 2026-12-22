use base64::Engine;
use std::io::{self, Write};
use std::process::{Command, Stdio};

pub trait ClipboardSink {
    fn copy(&mut self, text: &str) -> io::Result<()>;
}

pub struct SystemClipboard;

impl ClipboardSink for SystemClipboard {
    fn copy(&mut self, text: &str) -> io::Result<()> {
        let mut stdout = io::stdout();
        copy_text(text, &mut stdout)
    }
}

pub fn copy_text<W: Write>(text: &str, term_out: &mut W) -> io::Result<()> {
    write_osc52(text, term_out)?;
    #[cfg(target_os = "macos")]
    {
        let _ = copy_pbcopy(text);
    }
    Ok(())
}

pub fn write_osc52<W: Write>(text: &str, out: &mut W) -> io::Result<()> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    out.write_all(b"\x1b]52;c;")?;
    out.write_all(encoded.as_bytes())?;
    out.write_all(b"\x1b\\")?;
    out.flush()
}

#[cfg(target_os = "macos")]
fn copy_pbcopy(text: &str) -> io::Result<()> {
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let _ = child.wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_encodes_utf8_properly() {
        let mut buf = Vec::new();
        write_osc52("\u{4F60}\u{597D}", &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.starts_with("\x1b]52;c;"));
        assert!(s.ends_with("\x1b\\"));
        let b64 = &s["\x1b]52;c;".len()..s.len() - 2];
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "\u{4F60}\u{597D}");
    }
}
