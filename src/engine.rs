//! One running guest: tunnel, VNC connection, mouse and clipboard, with
//! reconnection when the guest restarts or changes its resolution.
use crate::{clipboard, config::Profile, mouse, rfb::{self, Fatal}};
use anyhow::{Context, Result, anyhow, bail};
use std::{io::Read, net::{TcpListener, TcpStream, ToSocketAddrs}, os::unix::process::CommandExt, process::{Child, Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering::Relaxed}, mpsc}, thread, time::{Duration, Instant}};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State { Off, Waiting, On, Failed }
pub type Report<'a> = &'a (dyn Fn(State, String) + Sync);

/// Helpers end with this program, even if it is killed.
pub fn die_with_us(c: &mut Command) {
    unsafe { c.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }) };
}

struct Helper(Child);
impl Drop for Helper { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

fn dial(host: &str, port: u16) -> Result<TcpStream> {
    let mut last = anyhow!("{host}: unknown address");
    for a in (host, port).to_socket_addrs().with_context(|| format!("unknown host {host}"))? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(5)) { Ok(s) => return Ok(s), Err(e) => last = anyhow!("{host}:{port}: {e}") }
    }
    Err(last)
}

fn connect(p: &Profile, stop: &AtomicBool) -> Result<(TcpStream, Option<Helper>)> {
    if !p.use_ssh { return Ok((dial(&p.host, p.port)?, None)); }
    let target = p.ssh_target.trim();
    if target.is_empty() || target.starts_with('-') { return Err(Fatal("enter the SSH destination first".into()).into()); }
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let mut c = Command::new("ssh");
    if !p.ssh_config.trim().is_empty() { c.arg("-F").arg(crate::machine::home(&p.ssh_config)); }
    c.args(["-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=30", "-N", "-L"])
        .arg(format!("127.0.0.1:{port}:{}:{}", p.host, p.port)).arg("--").arg(target)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    die_with_us(&mut c);
    let mut ssh = Helper(c.spawn().context("ssh is missing")?);
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if ssh.0.try_wait()?.is_some() {
            let mut why = String::new();
            let _ = ssh.0.stderr.take().unwrap().read_to_string(&mut why);
            bail!("SSH: {}", why.trim().lines().last().unwrap_or("closed"));
        }
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) { return Ok((s, Some(ssh))); }
        if stop.load(Relaxed) || Instant::now() > end { bail!("SSH does not answer"); }
        thread::sleep(Duration::from_millis(200));
    }
}

enum Event { Guest(Vec<u8>), Linux(String), Lost(anyhow::Error), Mouse(Result<mouse::End>) }

/// Ok(true) means: connect again at once.
fn session(p: &Profile, stop: &AtomicBool, report: Report) -> Result<bool> {
    report(State::Waiting, "Connecting".into());
    let (stream, _ssh) = connect(p, stop)?;
    let (mut reader, writer, screen) = rfb::login(stream, &p.password)?;
    report(State::On, format!("Connected to {} ({}x{})", screen.name, screen.size.0, screen.size.1));
    let (tx, rx) = mpsc::channel();
    let (piece_tx, pieces) = mpsc::channel();
    let done = AtomicBool::new(false);
    let mut clip = if p.clipboard {
        clipboard::watch().map_err(|e| report(State::On, format!("No clipboard: {e:#}"))).ok()
    } else { None };
    let clip_out = clip.take().map(|(c, out)| (Helper(c), out));
    let (_watcher, clip_out) = clip_out.map_or((None, None), |(c, o)| (Some(c), Some(o)));
    let o = mouse::Options { window: p.window.clone(), wheel: p.wheel, hide: p.hide_pointer, auto: p.auto_position, margins: [p.top, p.bottom, p.left, p.right] };
    thread::scope(|s| {
        let _watcher = _watcher; // stopped before the threads are joined
        let t = tx.clone();
        s.spawn(move || loop {
            match reader.next(|x| { let _ = piece_tx.send(x); }) {
                Ok(rfb::Message::Text(b)) => { let _ = t.send(Event::Guest(b)); }
                Ok(rfb::Message::Other) => {}
                Err(e) => { let _ = t.send(Event::Lost(e)); break; }
            }
        });
        if let Some(mut out) = clip_out {
            let t = tx.clone();
            s.spawn(move || while let Ok(x) = clipboard::next(&mut out) { if t.send(Event::Linux(x)).is_err() { break; } });
        }
        if p.mouse {
            let (t, o, writer, done) = (tx.clone(), &o, &writer, &done);
            s.spawn(move || { let r = mouse::run(o, screen.size, writer, &pieces, done, &|m| report(State::On, m)); let _ = t.send(Event::Mouse(r)); });
        }
        let mut last = String::new();
        let result = loop {
            if stop.load(Relaxed) { break Ok(false); }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Guest(b)) if p.clipboard => {
                    let x = clipboard::decode(&b, &p.encoding);
                    if !x.is_empty() && x != last { last = x; if let Err(e) = clipboard::set(&last) { report(State::On, format!("Clipboard: {e:#}")); } }
                }
                Ok(Event::Linux(x)) => {
                    let b = clipboard::encode(&x, &p.encoding);
                    let same = clipboard::decode(&b, &p.encoding); // what the guest will have
                    if !same.is_empty() && same != last { last = same; writer.text(&b); }
                }
                Ok(Event::Lost(e)) => break Err(match e.downcast_ref::<std::io::Error>() {
                    Some(_) => anyhow!("The guest closed the connection"),
                    None => e.context("connection lost"),
                }),
                Ok(Event::Mouse(Ok(mouse::End::Resized))) => break Ok(true),
                Ok(Event::Mouse(Err(e))) => report(State::On, format!("No mouse: {e:#}")),
                _ => {}
            }
        };
        done.store(true, Relaxed);
        writer.close();
        drop(_watcher);
        result
    })
}

/// Returns false if it gave up because of the settings.
pub fn run(p: &Profile, stop: &AtomicBool, report: Report) -> bool {
    while !stop.load(Relaxed) {
        match session(p, stop, report) {
            Ok(again) => { if !again { break; } }
            Err(e) if e.is::<Fatal>() => { report(State::Failed, format!("{e:#}")); return false; }
            Err(e) => {
                report(State::Waiting, format!("{e:#}. Trying again every 5 seconds"));
                let end = Instant::now() + Duration::from_secs(5);
                while Instant::now() < end && !stop.load(Relaxed) { thread::sleep(Duration::from_millis(100)); }
            }
        }
    }
    report(State::Off, "Stopped".into());
    true
}
