//! Profiles, one per guest, in ~/.config/guestshare/config.toml.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    /// Index into `GUESTS`: only a hint for the user and the default text encoding.
    pub guest: String,
    /// Part of the title of the VM's window.
    pub window: String,
    pub host: String,
    pub port: u16,
    pub password: String,
    pub use_ssh: bool,
    /// Destination as given to ssh: a host alias or user@host.
    pub ssh_target: String,
    /// Optional file for `ssh -F`.
    pub ssh_config: String,
    pub mouse: bool,
    pub wheel: bool,
    pub hide_pointer: bool,
    pub clipboard: bool,
    pub encoding: String,
    /// Find the guest's screen inside the window by comparing pictures.
    pub auto_position: bool,
    /// Rows and columns around the guest's screen, if it is not found.
    pub top: u16,
    pub bottom: u16,
    pub left: u16,
    pub right: u16,
    /// "none", "86box" or "command"; see machine.rs.
    pub start: String,
    pub vm_dir: String,
    pub emulator: String,
    /// Port on this PC that leads to the guest's SSH server.
    pub vm_ssh_port: u16,
    pub start_command: String,
    /// Connect mouse and clipboard as soon as the VM runs.
    pub auto_share: bool,
    pub build_dir: String,
    pub build_run: String,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            name: "New guest".into(), guest: GUESTS[0].0.into(), window: String::new(),
            host: "127.0.0.1".into(), port: 5900, password: String::new(),
            use_ssh: false, ssh_target: String::new(), ssh_config: String::new(),
            mouse: true, wheel: true, hide_pointer: true, clipboard: true,
            encoding: "windows-1252".into(), auto_position: true,
            top: 0, bottom: 0, left: 0, right: 0,
            start: "none".into(), vm_dir: String::new(), emulator: "~/Applications/86Box.appimage".into(), vm_ssh_port: 2222,
            start_command: String::new(), auto_share: true, build_dir: String::new(), build_run: String::new(),
        }
    }
}

/// Guest systems, with a VNC server to install in each.
pub const GUESTS: &[(&str, &str)] = &[
    ("Windows NT 4.0", "Use TightVNC 1.3.10, installed as a service."),
    ("Windows 95, 98, ME", "Use TightVNC 1.3.10."),
    ("Windows 2000 and later", "Use a VNC server made for that version, such as TightVNC."),
    ("Linux, BSD, other Unix", "Use x11vnc for a running X11 desktop."),
    ("Other", "Any VNC server works if it accepts the mouse and has no password or a classic VNC password."),
];

pub const ENCODINGS: &[&str] =
    &["windows-1252", "utf-8", "windows-1250", "windows-1251", "macintosh", "shift_jis"];

#[derive(Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, rename = "guest")]
    pub guests: Vec<Profile>,
}

pub fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("GUESTSHARE_CONFIG") { return p.into(); }
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("guestshare/config.toml")
}

impl Config {
    pub fn load() -> Result<Config> {
        let p = path();
        if !p.exists() { return Ok(Config::default()); }
        let s = fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
        toml::from_str(&s).with_context(|| format!("{} is not valid", p.display()))
    }

    /// Written to a new file first, readable by the user only: it holds the VNC passwords.
    pub fn save(&self) -> Result<()> {
        let p = path();
        if let Some(d) = p.parent() { fs::create_dir_all(d)?; }
        let tmp = p.with_extension("new");
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(toml::to_string(self)?.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &p).with_context(|| format!("cannot write {}", p.display()))
    }
}
