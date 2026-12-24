//! Starting the virtual machine. It runs on its own: closing this program does not stop it.
use crate::config::Profile;
use anyhow::{Context, Result, bail};
use std::{fs, net::TcpListener, os::unix::{ffi::OsStrExt, process::CommandExt}, path::{Path, PathBuf}, process::{Command, Stdio}};

/// `guestshare __machine NAME` stays with the VM and cleans up after it.
pub const HELPER: &str = "__machine";
/// How the VM is started: index 0 is "not from here".
pub const STARTS: &[(&str, &str)] = &[("none", "I start it myself"), ("86box", "86Box"), ("command", "A command")];

const SECTION: &str = "[SLiRP Port Forwarding #1]";

pub fn home(p: &str) -> PathBuf {
    match p.trim().strip_prefix("~/") { Some(r) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(r), None => p.trim().into() }
}
fn section(port: u16) -> String { format!("\n{SECTION}\n0_protocol = tcp\n0_external = {port}\n0_internal = 22\n\n") }

/// Removes only the section made here; a port forwarding made by the user is left alone.
fn without_section(cfg: &str, port: u16) -> Result<String> {
    let Some(a) = cfg.find(SECTION) else { return Ok(cfg.into()) };
    let body = &cfg[a + SECTION.len()..];
    let end = body.find("\n[").map_or(body.len(), |i| i + 1);
    let mut keys: Vec<&str> = body[..end].lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    keys.sort();
    if keys != [&format!("0_external = {port}")[..], "0_internal = 22", "0_protocol = tcp"] {
        bail!("this VM already has port forwarding of its own; remove it in 86Box first");
    }
    Ok(format!("{}{}{}", cfg[..a].trim_end_matches('\n'), "\n\n", &body[end..]).trim_end_matches('\n').to_string() + "\n")
}

fn write(path: &Path, s: &str) -> Result<()> {
    let tmp = path.with_extension("cfg.new");
    fs::write(&tmp, s)?;
    fs::set_permissions(&tmp, fs::metadata(path)?.permissions())?;
    fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
}

/// The 86Box process using this machine's folder.
fn box_pid(dir: &Path) -> Option<u32> {
    fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let pid = e.file_name().to_str()?.parse().ok()?;
        let c = fs::read(e.path().join("cmdline")).ok()?;
        let a: Vec<&[u8]> = c.split(|b| *b == 0).collect();
        (a[0].ends_with(b"/86Box") && a.iter().any(|x| x.strip_suffix(b"/").unwrap_or(x) == dir.as_os_str().as_bytes())).then_some(pid)
    })
}

pub fn running(p: &Profile) -> bool {
    match p.start.as_str() {
        "86box" => !p.vm_dir.trim().is_empty() && box_pid(&home(&p.vm_dir)).is_some(),
        "command" => !p.window.trim().is_empty() && crate::mouse::windows().is_ok_and(|w| w.iter().any(|t| t.contains(&p.window))),
        _ => false,
    }
}

/// Is nobody listening on the SSH port of this 86Box machine? Asks without connecting to it.
pub fn lacks_ssh(p: &Profile) -> bool {
    p.start == "86box" && p.use_ssh && TcpListener::bind(("127.0.0.1", p.vm_ssh_port)).is_ok()
}

const PASTA: [&str; 8] = ["--config-net", "--no-map-gw", "-u", "none", "-T", "none", "-U", "none"];

/// A pasta from `reattach` outlives its machine and would keep the port.
fn clear_leftovers(port: u16) {
    let Ok(all) = fs::read_dir("/proc") else { return };
    for e in all.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let c = fs::read_to_string(e.path().join("cmdline")).unwrap_or_default();
        let a: Vec<&str> = c.trim_end_matches('\0').split('\0').collect();
        let ours = a[0].rsplit('/').next().is_some_and(|n| n.starts_with("pasta")) && a.contains(&format!("127.0.0.1/{port}").as_str());
        let gone = a.last().and_then(|l| l.parse::<u32>().ok()).is_some_and(|m| !Path::new(&format!("/proc/{m}")).exists());
        if ours && gone { unsafe { libc::kill(pid, libc::SIGTERM); } }
    }
    for _ in 0..20 { if TcpListener::bind(("127.0.0.1", port)).is_ok() { break; } std::thread::sleep(std::time::Duration::from_millis(50)); }
}

/// If pasta has died, gives a running machine a new one. Returns false for a machine
/// started elsewhere, such as in the 86Box manager, which never had one.
pub fn reattach(p: &Profile) -> bool {
    let Some(pid) = box_pid(&home(&p.vm_dir)) else { return false };
    let ns = |who: &str| fs::read_link(format!("/proc/{who}/ns/net")).ok();
    if ns(&pid.to_string()).is_none_or(|n| Some(n) == ns("self")) { return false; }
    let mut c = Command::new("pasta");
    c.args(PASTA).args(["-t", &format!("127.0.0.1/{}", p.vm_ssh_port), &pid.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe { c.pre_exec(|| { libc::setsid(); Ok(()) }) };
    c.status().is_ok_and(|s| s.success()) // it goes on in the background by itself
}

fn need(program: &str, package: &str) -> Result<()> {
    let found = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()));
    if !found { bail!("{program} is missing (package {package})"); }
    Ok(())
}

/// Everything that can be checked before starting, so that errors reach the user.
fn check(p: &Profile) -> Result<()> {
    match p.start.as_str() {
        "86box" => {
            if p.vm_dir.trim().is_empty() || !home(&p.vm_dir).join("86box.cfg").is_file() { bail!("choose the folder of the 86Box machine in Settings"); }
            if !home(&p.emulator).is_file() { bail!("86Box not found: {}", p.emulator); }
            if running(p) { bail!("it is already running"); }
            if p.use_ssh {
                need("pasta", "passt")?;
                without_section(&fs::read_to_string(home(&p.vm_dir).join("86box.cfg"))?, p.vm_ssh_port)?;
                TcpListener::bind(("127.0.0.1", p.vm_ssh_port)).with_context(|| format!("port {} is in use", p.vm_ssh_port))?;
            }
        }
        "command" => { if p.start_command.trim().is_empty() { bail!("enter the start command in Settings"); } }
        _ => bail!("this guest is not started from here"),
    }
    Ok(())
}

pub fn start(p: &Profile) -> Result<()> {
    if p.start == "86box" && p.use_ssh && !running(p) { clear_leftovers(p.vm_ssh_port); }
    check(p)?;
    let mut c = Command::new(std::env::current_exe()?);
    c.args([HELPER, &p.name]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe { c.pre_exec(|| { libc::setsid(); Ok(()) }) };
    let mut child = c.spawn()?;
    std::thread::spawn(move || child.wait()); // no zombie while this program lives
    Ok(())
}

fn signals(how: libc::sighandler_t) { for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] { unsafe { libc::signal(s, how); } } }

pub fn helper(p: &Profile) -> Result<()> {
    check(p)?;
    signals(libc::SIG_IGN); // the settings must be cleaned up after the VM
    let normal = |c: &mut Command| { unsafe { c.pre_exec(|| { signals(libc::SIG_DFL); Ok(()) }) }; };
    if p.start == "command" {
        let mut c = Command::new("sh");
        c.args(["-c", &p.start_command]);
        normal(&mut c);
        c.status()?;
        return Ok(());
    }
    let (dir, cfg) = (home(&p.vm_dir), home(&p.vm_dir).join("86box.cfg"));
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home("~/.local/share"));
    // 86Box 6.0 quits when this PC uses a port that it forwards itself. pasta sits in
    // between, which avoids that, and opens the port to this PC only.
    let mut c = if p.use_ssh {
        let clean = without_section(&fs::read_to_string(&cfg)?, p.vm_ssh_port)?;
        write(&cfg, &(clean + &section(p.vm_ssh_port)))?;
        let mut c = Command::new("pasta");
        c.args(PASTA).args(["-t", &format!("127.0.0.1/{}", p.vm_ssh_port), "--"]).arg(home(&p.emulator));
        c
    } else { Command::new(home(&p.emulator)) };
    c.args(["-N", "-R"]).arg(base.join("86Box/roms")).arg("-P").arg(&dir).env("APPIMAGE_EXTRACT_AND_RUN", "1").env("QT_QPA_PLATFORM", "xcb");
    normal(&mut c);
    let r = c.status();
    // only for that run, so the 86Box manager never uses it
    if p.use_ssh { write(&cfg, &without_section(&fs::read_to_string(&cfg)?, p.vm_ssh_port)?)?; }
    r?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_forwarding_is_added_and_removed_without_a_trace() {
        for cfg in ["[General]\na = 1\n\n[Network]\nb = 2\n", "[General]\na = 1\n"] {
            let on = cfg.to_string() + &section(2222);
            assert_eq!(without_section(&on, 2222).unwrap(), cfg);
            assert_eq!(without_section(cfg, 2222).unwrap(), cfg);
        }
        // 86Box may sort its sections when it saves
        assert_eq!(without_section(&format!("[A]\na = 1\n{}[Z]\nz = 1\n", section(2222)), 2222).unwrap(), "[A]\na = 1\n\n[Z]\nz = 1\n");
        assert!(without_section("[SLiRP Port Forwarding #1]\n0_external = 80\n0_internal = 80\n0_protocol = tcp\n", 2222).is_err());
    }
}
