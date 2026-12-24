mod clipboard;
mod config;
mod engine;
mod mouse;
mod rfb;
mod ui;

use anyhow::{Context, Result};
use std::{sync::{Mutex, atomic::AtomicBool}};

const HELP: &str = "guestshare: a mouse that is never captured, and a shared clipboard, for VM windows

  guestshare              settings window
  guestshare run NAME     share without a window; Ctrl+C stops it
  guestshare list         names of the saved guests
  guestshare windows      titles of the windows it can follow";

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => ui::run(),
        [clipboard::HELPER] => clipboard::helper(),
        ["list"] => { for g in config::Config::load()?.guests { println!("{}", g.name); } Ok(()) }
        ["windows"] => { for w in mouse::windows()? { println!("{w}"); } Ok(()) }
        ["run", name] => {
            let c = config::Config::load()?;
            let p = c.guests.iter().find(|g| g.name == name).with_context(|| format!("no guest called \"{name}\"; see: guestshare list"))?;
            let last = Mutex::new(String::new());
            let ok = engine::run(p, &AtomicBool::new(false), &|_, m| { let mut l = last.lock().unwrap(); if *l != m { println!("{m}"); *l = m; } });
            if !ok { std::process::exit(1); }
            Ok(())
        }
        _ => { println!("{HELP}"); Ok(()) }
    }
}
