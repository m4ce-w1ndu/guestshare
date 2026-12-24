//! Text clipboard of the Linux desktop, through wl-clipboard (Wayland).
use crate::rfb::MAX_TEXT;
use anyhow::{Context, Result, bail};
use encoding_rs::Encoding;
use std::{io::{Read, Write}, process::{Child, ChildStdout, Command, Stdio}};

/// `wl-paste --watch` runs this program with this argument for every new clipboard.
pub const HELPER: &str = "__clipboard";

/// The helper: passes the text on with its length in front, except what a
/// password manager marks as sensitive.
pub fn helper() -> Result<()> {
    if std::env::var("CLIPBOARD_STATE").is_ok_and(|s| s == "sensitive") { return Ok(()); }
    let mut t = vec![];
    std::io::stdin().take(MAX_TEXT as u64 + 1).read_to_end(&mut t)?;
    if t.is_empty() || t.len() > MAX_TEXT { return Ok(()); }
    let mut b = (t.len() as u32).to_be_bytes().to_vec();
    b.extend(t);
    std::io::stdout().write_all(&b)?;
    Ok(())
}

pub fn watch() -> Result<(Child, ChildStdout)> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() { bail!("the shared clipboard needs a Wayland desktop"); }
    let mut c = Command::new("wl-paste");
    c.args(["--no-newline", "--type", "text", "--watch"]).arg(std::env::current_exe()?).arg(HELPER)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    crate::engine::die_with_us(&mut c);
    let mut c = c.spawn().context("wl-paste is missing (package wl-clipboard)")?;
    let out = c.stdout.take().unwrap();
    Ok((c, out))
}

pub fn next(s: &mut ChildStdout) -> Result<String> {
    let mut n = [0; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX_TEXT { bail!("clipboard helper out of step"); }
    let mut b = vec![0; n];
    s.read_exact(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

pub fn set(t: &str) -> Result<()> {
    let mut c = Command::new("wl-copy").args(["--type", "text/plain;charset=utf-8"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    c.stdin.take().unwrap().write_all(t.as_bytes())?;
    c.wait()?;
    Ok(())
}

fn encoding(name: &str) -> &'static Encoding { Encoding::for_label(name.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252) }

/// For the guest: line ends as LF, and "?" for letters it does not have.
pub fn encode(t: &str, name: &str) -> Vec<u8> {
    let (e, mut out, mut buf) = (encoding(name), vec![], [0; 4]);
    for c in t.chars().filter(|c| *c != '\r') {
        let (b, _, bad) = e.encode(c.encode_utf8(&mut buf));
        if bad { out.push(b'?') } else { out.extend(&*b) }
    }
    out
}

pub fn decode(b: &[u8], name: &str) -> String { encoding(name).decode_without_bom_handling(b).0.replace('\r', "") }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_survives_or_becomes_a_question_mark() {
        assert_eq!(encode("perché €\r\n漢", "windows-1252"), b"perch\xe9 \x80\n?");
        assert_eq!(decode(b"perch\xe9 \x80\r\n", "windows-1252"), "perché €\n");
        assert_eq!(decode(&encode("漢字", "utf-8"), "utf-8"), "漢字");
    }
}
