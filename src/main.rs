mod clipboard;
mod config;
mod engine;
mod machine;
mod mouse;
mod remote;
mod rfb;
mod ui;

use anyhow::{Context, Result, bail};
use std::{path::Path, process::exit, sync::{Mutex, atomic::AtomicBool}};

const HELP: &str = "guestshare: everything for a virtual machine in one place

  guestshare                      the window
  guestshare start                start the VM
  guestshare share                free mouse and shared clipboard, without the window
  guestshare shell                POSIX shell (Windows NT 4.0) or terminal in the guest
  guestshare prompt               NT command prompt
  guestshare exec [-p] COMMAND    run a command in the guest; -p: with NT's POSIX tools
  guestshare build [-r COMMAND] DIR [NMAKE OPTIONS]
                                  compile a folder on NT 4.0, then run COMMAND there
  guestshare list                 names of the guests
  guestshare windows              titles of the windows it can follow

With several guests, choose one first: guestshare -g NAME shell";

fn main() {
    if let Err(e) = start() { eprintln!("guestshare: {e:#}"); exit(1); }
}

fn start() -> Result<()> {
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    let mut name = None;
    if a.len() >= 2 && a[0] == "-g" { name = Some(a.remove(1)); a.remove(0); }
    let guest = |name: Option<&str>| -> Result<config::Profile> {
        let mut all = config::Config::load()?.guests;
        match name {
            Some(n) => all.into_iter().find(|g| g.name == n).with_context(|| format!("no guest called \"{n}\"; see: guestshare list")),
            None if all.is_empty() => bail!("no guest yet: open guestshare and add one"),
            None => Ok(all.swap_remove(0)),
        }
    };
    let name = name.as_deref();
    let code = |s: std::process::ExitStatus| -> ! { exit(s.code().unwrap_or(1)) };
    match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => ui::run(name),
        [clipboard::HELPER] => clipboard::helper(),
        [machine::HELPER, n] => machine::helper(&guest(Some(n))?),
        ["list"] => { for g in config::Config::load()?.guests { println!("{}", g.name); } Ok(()) }
        ["windows"] => { for w in mouse::windows()? { println!("{w}"); } Ok(()) }
        ["start"] => { machine::start(&guest(name)?)?; println!("Starting. It takes a minute or two."); Ok(()) }
        ["share"] => {
            let last = Mutex::new(String::new());
            if !engine::run(&guest(name)?, &AtomicBool::new(false), &|_, m| { let mut l = last.lock().unwrap(); if *l != m { println!("{m}"); *l = m; } }) { exit(1); }
            Ok(())
        }
        ["shell"] | ["shell", "0"] | ["prompt"] | ["shell", "1"] => {
            let s = remote::shell(&guest(name)?, usize::from(a[0] == "prompt" || a.len() == 2 && a[1] == "1"))?;
            remote::wait_on_failure(s.code() != Some(255));
            code(s)
        }
        ["exec", "-p", ref c @ ..] if !c.is_empty() => code(remote::exec(&guest(name)?, true, &c.join(" "))?),
        ["exec", ref c @ ..] if !c.is_empty() => code(remote::exec(&guest(name)?, false, &c.join(" "))?),
        ["build", ..] => {
            let mut r = a[1..].to_vec();
            let run = if r.len() >= 2 && r[0] == "-r" { r.remove(0); r.remove(0) } else { String::new() };
            if r.is_empty() { bail!("which folder? guestshare build DIR"); }
            let dir = r.remove(0);
            if !remote::build(&guest(name)?, Path::new(&dir), &r, &run, &mut |l| println!("{l}"))? { exit(1); }
            Ok(())
        }
        ["-h" | "--help" | "help"] => { println!("{HELP}"); Ok(()) }
        _ => { eprintln!("{HELP}"); exit(2) }
    }
}
