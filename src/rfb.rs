//! The part of the VNC protocol (RFB 3.3 to 3.8) needed here: log in, send the
//! pointer and text, receive text, and fetch a small piece of the picture.
use anyhow::{Result, anyhow, bail};
use des::{Des, cipher::{Array, BlockCipherEncrypt, KeyInit}};
use std::{fmt, io::{Read, Write}, net::{Shutdown, TcpStream}, sync::Mutex, time::Duration};

/// An error that trying again will not fix.
#[derive(Debug)]
pub struct Fatal(pub String);
impl fmt::Display for Fatal { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Fatal {}

/// A guest is not trusted: longer texts are skipped, never stored.
pub const MAX_TEXT: usize = 1 << 20;

pub struct Piece { pub x: u16, pub y: u16, pub w: u16, pub h: u16, pub bgrx: Vec<u8> }
pub enum Message { Text(Vec<u8>), Other }

pub struct Writer { stream: Mutex<TcpStream> }
pub struct Reader { stream: TcpStream, size: (u16, u16) }
pub struct Screen { pub size: (u16, u16), pub name: String }

fn bytes<const N: usize>(s: &mut impl Read) -> Result<[u8; N]> { let mut b = [0; N]; s.read_exact(&mut b)?; Ok(b) }
fn u32be(s: &mut impl Read) -> Result<u32> { Ok(u32::from_be_bytes(bytes(s)?)) }
fn text(s: &mut impl Read) -> Result<String> {
    let n = u32be(s)? as usize;
    if n > 65536 { bail!("the VNC server sent nonsense"); }
    let mut b = vec![0; n];
    s.read_exact(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// Classic VNC password check: DES with the bits of every key byte reversed.
pub fn answer(password: &str, challenge: [u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, c) in key.iter_mut().zip(password.chars()) { *k = (c as u32 as u8).reverse_bits(); }
    let des = Des::new(&Array::from(key));
    let mut out = [0; 16];
    for (o, c) in out.chunks_exact_mut(8).zip(challenge.chunks_exact(8)) {
        let mut b = Array::from(<[u8; 8]>::try_from(c).unwrap());
        des.encrypt_block(&mut b);
        o.copy_from_slice(&b);
    }
    out
}

fn refuse(s: &mut impl Read) -> anyhow::Error {
    anyhow!("the VNC server refused: {}", text(s).unwrap_or_else(|_| "no reason given".into()))
}

pub fn login(mut s: TcpStream, password: &str) -> Result<(Reader, Writer, Screen)> {
    s.set_read_timeout(Some(Duration::from_secs(20)))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    s.set_nodelay(true)?;
    let v: [u8; 12] = bytes(&mut s)?;
    if &v[..4] != b"RFB " { return Err(Fatal("this port does not answer as a VNC server".into()).into()); }
    let num = |r: std::ops::Range<usize>| std::str::from_utf8(&v[r]).ok().and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
    let minor = match (num(4..7), num(8..11)) { (3, 7) => 7, (3, m) if m < 7 => 3, _ => 8 };
    s.write_all(format!("RFB 003.00{minor}\n").as_bytes())?;
    let kind = if minor == 3 {
        u32be(&mut s)? as u8
    } else {
        let [n] = bytes(&mut s)?;
        let mut kinds = vec![0; n as usize];
        s.read_exact(&mut kinds)?;
        let k = if n == 0 { 0 } else if kinds.contains(&1) { 1 } else if kinds.contains(&2) { 2 } else {
            return Err(Fatal(format!("the VNC server wants a login method that is not supported here (types {kinds:?})")).into());
        };
        if k != 0 { s.write_all(&[k])?; }
        k
    };
    match kind {
        0 => return Err(refuse(&mut s)),
        1 => {}
        2 => { let c = bytes(&mut s)?; s.write_all(&answer(password, c))?; }
        k => return Err(Fatal(format!("login method {k} is not supported")).into()),
    }
    if (kind == 2 || minor == 8) && u32be(&mut s)? != 0 {
        return Err(Fatal(if kind == 2 { "wrong VNC password" } else { "the VNC server refused the login" }.into()).into());
    }
    s.write_all(&[1])?; // share the desktop with other viewers
    let size = (u16::from_be_bytes(bytes(&mut s)?), u16::from_be_bytes(bytes(&mut s)?));
    let _: [u8; 16] = bytes(&mut s)?;
    let name = text(&mut s)?;
    if size.0 == 0 || size.1 == 0 { bail!("the guest has no screen yet"); }
    // 32 bits a pixel, blue first; raw pictures only
    s.write_all(&[0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 2, 0, 0, 1, 0, 0, 0, 0])?;
    s.set_read_timeout(None)?;
    Ok((Reader { stream: s.try_clone()?, size }, Writer { stream: Mutex::new(s) }, Screen { size, name }))
}

impl Writer {
    /// A failed write closes the connection, which the reader then reports.
    fn send(&self, b: &[u8]) {
        let mut s = self.stream.lock().unwrap();
        if s.write_all(b).is_err() { let _ = s.shutdown(Shutdown::Both); }
    }
    pub fn pointer(&self, buttons: u8, x: u16, y: u16) {
        let (x, y) = (x.to_be_bytes(), y.to_be_bytes());
        self.send(&[5, buttons, x[0], x[1], y[0], y[1]]);
    }
    pub fn text(&self, t: &[u8]) {
        let mut b = vec![6, 0, 0, 0];
        b.extend((t.len() as u32).to_be_bytes());
        b.extend(t);
        self.send(&b);
    }
    pub fn ask_picture(&self, x: u16, y: u16, w: u16, h: u16) {
        let mut b = vec![3, 0];
        for v in [x, y, w, h] { b.extend(v.to_be_bytes()); }
        self.send(&b);
    }
    pub fn close(&self) { let _ = self.stream.lock().unwrap().shutdown(Shutdown::Both); }
}

impl Reader {
    fn skip(&mut self, n: u64) -> Result<()> {
        if std::io::copy(&mut (&mut self.stream).take(n), &mut std::io::sink())? < n { bail!("connection closed"); }
        Ok(())
    }
    /// Waits for the next message. Pictures come one piece at a time through `piece`.
    pub fn next(&mut self, mut piece: impl FnMut(Piece)) -> Result<Message> {
        let [kind] = bytes(&mut self.stream)?;
        match kind {
            0 => {
                let [_, a, b] = bytes(&mut self.stream)?;
                for _ in 0..u16::from_be_bytes([a, b]) {
                    let r: [u8; 12] = bytes(&mut self.stream)?;
                    let v = |i: usize| u16::from_be_bytes([r[i], r[i + 1]]);
                    let (x, y, w, h) = (v(0), v(2), v(4), v(6));
                    if r[8..] != [0; 4] || x as u32 + w as u32 > self.size.0 as u32 || y as u32 + h as u32 > self.size.1 as u32 {
                        bail!("the VNC server sent a picture that was not asked for");
                    }
                    let mut bgrx = vec![0; w as usize * h as usize * 4];
                    self.stream.read_exact(&mut bgrx)?;
                    piece(Piece { x, y, w, h, bgrx });
                }
                Ok(Message::Other)
            }
            1 => { let b: [u8; 5] = bytes(&mut self.stream)?; self.skip(u16::from_be_bytes([b[3], b[4]]) as u64 * 6)?; Ok(Message::Other) }
            2 => Ok(Message::Other),
            3 => {
                let _: [u8; 3] = bytes(&mut self.stream)?;
                let n = u32be(&mut self.stream)?;
                if n as usize > MAX_TEXT { self.skip(n as u64)?; return Ok(Message::Other); }
                let mut b = vec![0; n as usize];
                self.stream.read_exact(&mut b)?;
                Ok(Message::Text(b))
            }
            k => bail!("unexpected message {k} from the VNC server"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn password_matches_known_vnc_value() {
        // The well-known fixed-key encryption of "password" in .vnc/passwd files.
        let key: String = [23u8, 82, 107, 6, 35, 78, 88, 7].iter().map(|b| *b as char).collect();
        let mut c = [0; 16];
        c[..8].copy_from_slice(b"password");
        assert_eq!(answer(&key, c)[..8], [0xdb, 0xd8, 0x3c, 0xfd, 0x72, 0x7a, 0x14, 0x58]);
    }
}
