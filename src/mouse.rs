//! Follows the pointer over the VM's window (X11 or Xwayland) and sends it to the
//! guest. Clicks on the guest's screen are taken before the emulator sees them,
//! so it never captures the mouse; clicks on its menus are passed back to it.
use crate::rfb::{Piece, Writer};
use anyhow::{Context, Result, bail};
use std::{os::fd::AsRawFd, sync::{atomic::{AtomicBool, Ordering::Relaxed}, mpsc::Receiver}, time::{Duration, Instant}};
use x11rb::{connection::Connection, protocol::{Event, xfixes::ConnectionExt as _, xinput::{self, ConnectionExt as _}, xproto::*}, rust_connection::RustConnection};

pub struct Options { pub window: String, pub wheel: bool, pub hide: bool, pub auto: bool, pub margins: [u16; 4] }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
#[derive(PartialEq, Debug)]
pub enum End { Stopped, Resized }

const STEP: Duration = Duration::from_millis(25); // at most 40 positions a second
const CHECK: Duration = Duration::from_millis(500);
const STRIP: u16 = 28;
const MAX_FRAME: i32 = 200;

fn title(c: &RustConnection, w: Window, utf8: (Atom, Atom)) -> String {
    let get = |p: Atom, t: Atom| c.get_property(false, w, p, t, 0, 256).ok()?.reply().ok().filter(|r| !r.value.is_empty()).map(|r| String::from_utf8_lossy(&r.value).into_owned());
    get(utf8.0, utf8.1).or_else(|| get(AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())).unwrap_or_default()
}

/// Top-level windows as (window, parent, title), with or without a frame around them.
fn list(c: &RustConnection, root: Window) -> Result<Vec<(Window, Window, String)>> {
    let utf8 = (c.intern_atom(false, b"_NET_WM_NAME")?.reply()?.atom, c.intern_atom(false, b"UTF8_STRING")?.reply()?.atom);
    let mut out = vec![];
    for w in c.query_tree(root)?.reply()?.children {
        out.push((w, root, title(c, w, utf8)));
        if let Ok(t) = c.query_tree(w)?.reply() { for k in t.children { out.push((k, w, title(c, k, utf8))); } }
    }
    out.retain(|w| !w.2.is_empty());
    Ok(out)
}

/// Titles of windows big enough to be a VM, for the settings window.
pub fn windows() -> Result<Vec<String>> {
    let (c, n) = x11rb::connect(None).context("no X11 or Xwayland display")?;
    let root = c.setup().roots[n].root;
    let mut out = vec![];
    for (w, _, t) in list(&c, root)? {
        let Ok(g) = c.get_geometry(w)?.reply() else { continue };
        if g.width >= 300 && g.height >= 200 && !out.contains(&t) { out.push(t); }
    }
    Ok(out)
}

fn wait(c: &RustConnection, t: Duration) {
    let mut p = libc::pollfd { fd: c.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut p, 1, t.as_millis().max(1) as i32) };
}

/// Finds a strip of the guest's picture in a taller and maybe wider picture of the window.
/// Both are 4 bytes a pixel. Returns the offset, if there is exactly one good match.
pub fn find(strip: &[u8], sw: usize, sh: usize, win: &[u8], ww: usize, wh: usize) -> Option<(usize, usize)> {
    if sw > ww || sh > wh || strip.len() < sw * sh * 4 || win.len() < ww * wh * 4 { return None; }
    let at: Vec<(usize, usize)> = (0..sh).step_by(2).flat_map(|y| (y % 5..sw).step_by(5).map(move |x| (x, y))).collect();
    let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
    for &(x, y) in &at { for c in 0..3 { let v = strip[(y * sw + x) * 4 + c]; lo[c] = lo[c].min(v); hi[c] = hi[c].max(v); } }
    if (0..3).all(|c| hi[c] - lo[c] < 40) { return None; } // plain: it would match anywhere
    let mut scores = vec![];
    for dy in 0..=wh - sh { for dx in 0..=ww - sw {
        let sum: u64 = at.iter().map(|&(x, y)| { let (a, b) = ((y * sw + x) * 4, ((y + dy) * ww + x + dx) * 4);
            (0..3).map(|c| strip[a + c].abs_diff(win[b + c]) as u64).sum::<u64>() }).sum();
        scores.push((sum as f64 / (at.len() * 3) as f64, dx, dy));
    } }
    scores.sort_by(|a, b| a.0.total_cmp(&b.0));
    let clear = scores.get(1).is_none_or(|s| s.0 > scores[0].0 + 1.5);
    (scores[0].0 < 7.0 && clear).then_some((scores[0].1, scores[0].2))
}

struct Mouse<'a> {
    c: &'a RustConnection, root: Window, win: Window, parent: Window, o: &'a Options, guest: (u16, u16),
    out: &'a Writer, pieces: &'a Receiver<Piece>, stop: &'a AtomicBool, log: &'a dyn Fn(String),
    area: Option<Area>, sent: Option<(u8, u16, u16)>, mask: u8, held: bool, hidden: bool,
}

impl Mouse<'_> {
    fn strip(&self, y: u16, h: u16) -> Option<Vec<u8>> {
        while self.pieces.try_recv().is_ok() {}
        let w = self.guest.0;
        self.out.ask_picture(0, y, w, h);
        let (mut buf, mut got, end) = (vec![0; w as usize * h as usize * 4], 0, Instant::now() + Duration::from_secs(15));
        while got < w as usize * h as usize {
            if self.stop.load(Relaxed) || Instant::now() > end { return None; }
            let Ok(p) = self.pieces.recv_timeout(Duration::from_millis(200)) else { continue };
            for r in 0..p.h { if p.y + r >= y && p.y + r < y + h {
                let (d, s, n) = (((p.y + r - y) as usize * w as usize + p.x as usize) * 4, r as usize * p.w as usize * 4, p.w as usize * 4);
                buf[d..d + n].copy_from_slice(&p.bgrx[s..s + n]);
                got += p.w as usize;
            } }
        }
        Some(buf)
    }

    fn locate(&self, ww: i32, wh: i32) -> Option<Area> {
        let (gw, gh) = (self.guest.0 as i32, self.guest.1 as i32);
        let (ex, ey) = (ww - gw, wh - gh);
        if !(0..=MAX_FRAME).contains(&ex) || !(0..=MAX_FRAME).contains(&ey) { return None; }
        if ex == 0 && ey == 0 { return Some(Area { x: 0, y: 0, w: gw, h: gh }); }
        let h = STRIP.min(self.guest.1);
        // only the part of the window inside the display can be read
        let s = self.c.get_geometry(self.root).ok()?.reply().ok()?;
        let at = self.c.translate_coordinates(self.win, self.root, 0, 0).ok()?.reply().ok()?;
        let (left, up) = ((-at.dst_x as i32).max(0), (-at.dst_y as i32).max(0));
        let (right, down) = (ww.min(s.width as i32 - at.dst_x as i32), wh.min(s.height as i32 - at.dst_y as i32));
        let (cols, iw) = (right - ex - left, right - left);
        if cols < 100 { return None; }
        for y in [self.guest.1 - h, 0, (self.guest.1 - h) / 2] {
            let ih = h as i32 + ey;
            if (y as i32) < up || y as i32 + ih > down { continue; }
            let strip = self.strip(y, h)?;
            let part: Vec<u8> = strip.chunks_exact(gw as usize * 4).flat_map(|r| &r[left as usize * 4..(left + cols) as usize * 4]).copied().collect();
            let Ok(img) = self.c.get_image(ImageFormat::Z_PIXMAP, self.win, left as i16, y as i16, iw as u16, ih as u16, !0).ok()?.reply() else { return None };
            if let Some((x, dy)) = find(&part, cols as usize, h as usize, &img.data, iw as usize, ih as usize) {
                return Some(Area { x: x as i32, y: dy as i32, w: gw, h: gh });
            }
        }
        None
    }

    /// Returns false if the place is only an estimate and worth another try.
    fn measure(&mut self, ww: i32, wh: i32) -> bool {
        let found = if self.o.auto { self.locate(ww, wh) } else { None };
        let [t, b, l, r] = self.o.margins.map(i32::from);
        let a = found.unwrap_or(Area { x: l, y: t, w: (ww - l - r).max(1), h: (wh - t - b).max(1) });
        if self.area != Some(a) {
            (self.log)(format!("Guest screen {} at {},{} ({}x{})", if found.is_some() { "found" } else if self.o.auto { "not found yet, using your margins:" } else { "set" }, a.x, a.y, a.w, a.h));
        }
        self.area = Some(a);
        found.is_some() || !self.o.auto
    }

    fn over(&self, x: i16, y: i16) -> bool {
        self.area.is_some_and(|a| (a.x..a.x + a.w).contains(&(x as i32)) && (a.y..a.y + a.h).contains(&(y as i32)))
    }

    fn point(&mut self, x: i16, y: i16, mask: u8) {
        let Some(a) = self.area else { return };
        let (x, y) = ((x as i32 - a.x).clamp(0, a.w - 1), (y as i32 - a.y).clamp(0, a.h - 1));
        let p = (mask, (x * self.guest.0 as i32 / a.w) as u16, (y * self.guest.1 as i32 / a.h) as u16);
        if self.sent != Some(p) { self.sent = Some(p); self.out.pointer(p.0, p.1, p.2); }
    }

    fn hide(&mut self, on: bool) -> Result<()> {
        if self.o.hide && on != self.hidden {
            if on { self.c.xfixes_hide_cursor(self.root)?; } else { self.c.xfixes_show_cursor(self.root)?; }
            self.hidden = on;
        }
        Ok(())
    }

    fn follow_pointer(&mut self) -> Result<()> {
        let top = self.c.query_pointer(self.root)?.reply()?.child;
        let p = self.c.query_pointer(self.win)?.reply()?;
        let here = self.held || ((top == self.win || (top == self.parent && top != self.root)) && self.over(p.win_x, p.win_y));
        if here { self.point(p.win_x, p.win_y, self.mask); }
        self.hide(here)
    }

    fn event(&mut self, e: Event, moved: &mut bool) -> Result<()> {
        match e {
            Event::XinputRawMotion(_) => *moved = true,
            Event::MotionNotify(_) => *moved = true,
            Event::ButtonPress(e) => {
                let bit = match e.detail { 1..=3 => 1u8 << (e.detail - 1), _ => 0 };
                if self.held || self.over(e.event_x, e.event_y) {
                    self.held = true;
                    self.mask |= bit;
                    self.point(e.event_x, e.event_y, self.mask);
                    if self.o.wheel && matches!(e.detail, 4 | 5) {
                        self.point(e.event_x, e.event_y, self.mask | 1 << (e.detail - 1));
                        self.point(e.event_x, e.event_y, self.mask);
                    }
                    self.c.allow_events(Allow::ASYNC_POINTER, e.time)?;
                } else {
                    self.c.allow_events(Allow::REPLAY_POINTER, e.time)?;
                }
            }
            Event::ButtonRelease(e) if self.held => {
                if let 1..=3 = e.detail { self.mask &= !(1 << (e.detail - 1)); }
                self.point(e.event_x, e.event_y, self.mask);
                self.held = self.mask != 0;
            }
            _ => {}
        }
        Ok(())
    }

    /// Runs until the window goes away (None), or the session must end.
    fn follow(&mut self, shape: &mut Option<(u16, u16)>) -> Result<Option<End>> {
        let (mut check, mut retry, mut moved, mut last) = (Instant::now(), None::<Instant>, true, Instant::now());
        while !self.stop.load(Relaxed) {
            let now = Instant::now();
            if now >= check {
                check = now + CHECK;
                let Ok(a) = self.c.get_window_attributes(self.win)?.reply() else { return Ok(None) };
                if a.map_state != MapState::VIEWABLE {
                    self.area = None;
                } else if !self.held {
                    let Ok(g) = self.c.get_geometry(self.win)?.reply() else { return Ok(None) };
                    let size = (g.width, g.height);
                    if shape.is_some_and(|s| s != size) { return Ok(Some(End::Resized)); }
                    if self.area.is_none() || retry.is_some_and(|r| now > r) {
                        *shape = Some(size);
                        retry = (!self.measure(size.0.into(), size.1.into())).then(|| Instant::now() + Duration::from_secs(20));
                        moved = true;
                    }
                }
            }
            if moved && last.elapsed() >= STEP { moved = false; last = Instant::now(); self.follow_pointer()?; }
            let mut any = false;
            while let Some(e) = self.c.poll_for_event()? { any = true; self.event(e, &mut moved)?; }
            self.c.flush()?;
            if any { continue; }
            wait(self.c, if moved { STEP.saturating_sub(last.elapsed()) } else { check.saturating_duration_since(Instant::now()) });
        }
        if self.mask != 0 { self.mask = 0; if let Some((_, x, y)) = self.sent { self.out.pointer(0, x, y); } }
        Ok(Some(End::Stopped))
    }
}

pub fn run(o: &Options, guest: (u16, u16), out: &Writer, pieces: &Receiver<Piece>, stop: &AtomicBool, log: &dyn Fn(String)) -> Result<End> {
    if o.window.trim().is_empty() { bail!("choose the VM's window first"); }
    let (c, n) = x11rb::connect(None).context("no X11 or Xwayland display")?;
    let root = c.setup().roots[n].root;
    c.xfixes_query_version(5, 0)?.reply()?;
    c.xinput_xi_query_version(2, 2)?.reply()?;
    // raw motion wakes this up only when the pointer really moves
    c.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 1, mask: vec![xinput::XIEventMask::RAW_MOTION] }])?.check()?;
    let (mut shape, mut said) = (None, false);
    while !stop.load(Relaxed) {
        let Some((win, parent, name)) = list(&c, root)?.into_iter().find(|w| w.2.contains(&o.window)) else {
            if !said { log(format!("Waiting for a window called \"{}\"", o.window)); said = true; }
            std::thread::sleep(CHECK);
            continue;
        };
        c.grab_button(false, win, EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
            GrabMode::SYNC, GrabMode::ASYNC, x11rb::NONE, x11rb::NONE, ButtonIndex::ANY, ModMask::ANY)?
            .check().context("another program already takes this window's clicks; is sharing running twice?")?;
        log(format!("Following \"{name}\""));
        said = false;
        let mut m = Mouse { c: &c, root, win, parent, o, guest, out, pieces, stop, log, area: None, sent: None, mask: 0, held: false, hidden: false };
        let end = m.follow(&mut shape);
        let _ = m.hide(false);
        let _ = c.flush();
        if let Some(e) = end? { return Ok(e); }
    }
    Ok(End::Stopped)
}

#[cfg(test)]
mod tests {
    use super::find;
    fn noise(n: usize) -> Vec<u8> { let mut s = 7u32; (0..n * 4).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 24) as u8 }).collect() }
    #[test]
    fn finds_the_strip_and_rejects_plain_ones() {
        let (sw, sh, ww, wh) = (100, 28, 110, 90);
        let strip = noise(sw * sh);
        let mut win = vec![90u8; ww * wh * 4];
        for y in 0..sh { for x in 0..sw { for c in 0..4 {
            win[((y + 31) * ww + x + 6) * 4 + c] = strip[(y * sw + x) * 4 + c].saturating_add(3);
        } } }
        assert_eq!(find(&strip, sw, sh, &win, ww, wh), Some((6, 31)));
        assert_eq!(find(&vec![90; sw * sh * 4], sw, sh, &win, ww, wh), None);
        assert_eq!(find(&noise(sw * sh * 2)[sw * sh * 4..], sw, sh, &win, ww, wh), None);
    }
}
