//! Shells and builds in the guest, over SSH.
use crate::{config::Profile, machine::home};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::{BufRead, BufReader, IsTerminal}, path::{Path, PathBuf}, process::{Command, ExitStatus, Stdio}};

/// Puts the Resource Kit's POSIX tools first.
const POSIX: &str = "PATH=/cygdrive/c/NTRESKIT/POSIX:$PATH; export PATH;";

pub fn is_nt4(p: &Profile) -> bool { p.guest == "Windows NT 4.0" }

/// Labels of the shells this guest offers.
pub fn shells(p: &Profile) -> &'static [&'static str] {
    if !p.use_ssh { &[] } else if is_nt4(p) { &["POSIX shell", "Command prompt"] } else { &["Terminal"] }
}

fn ssh(p: &Profile, program: &str) -> Result<Command> {
    let t = p.ssh_target.trim();
    if !p.use_ssh || t.is_empty() || t.starts_with('-') { bail!("this needs SSH: turn it on in Settings"); }
    let mut c = Command::new(program);
    if !p.ssh_config.trim().is_empty() { c.arg("-F").arg(home(&p.ssh_config)); }
    Ok(c)
}

pub fn shell(p: &Profile, which: usize) -> Result<ExitStatus> {
    let mut c = ssh(p, "ssh")?;
    if is_nt4(p) {
        // No remote terminal (-T): with one, Ctrl+C during a POSIX program locks up NT's SSH server.
        c.arg("-T").arg(p.ssh_target.trim());
        if which == 0 { c.arg(format!("{POSIX} cd /cygdrive/c/LAB; exec sh -i")); } else { c.arg("exec cmd /q"); }
    } else { c.arg(p.ssh_target.trim()); }
    c.status().context("ssh is missing")
}

pub fn exec(p: &Profile, posix: bool, cmd: &str) -> Result<ExitStatus> {
    let mut c = ssh(p, "ssh")?;
    c.arg(p.ssh_target.trim()).arg(if posix { format!("{POSIX} {cmd}") } else { cmd.into() });
    c.status().context("ssh is missing")
}

/// Opens a terminal window that runs `guestshare shell`.
pub fn terminal(p: &Profile, which: usize) -> Result<()> {
    ssh(p, "ssh")?;
    let me = std::env::current_exe()?;
    let own = std::env::var("TERMINAL").unwrap_or_default();
    for (t, flag) in [(own.as_str(), "-e"), ("xdg-terminal-exec", ""), ("konsole", "-e"), ("gnome-terminal", "--"), ("kgx", "--"), ("xfce4-terminal", "-x"), ("alacritty", "-e"), ("kitty", ""), ("foot", ""), ("xterm", "-e")] {
        if t.is_empty() { continue; }
        let mut c = Command::new(t);
        if !flag.is_empty() { c.arg(flag); }
        c.arg(&me).args(["-g", &p.name, "shell", &which.to_string()]).env("GUESTSHARE_WAIT", "1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Ok(mut c) = c.spawn() { std::thread::spawn(move || c.wait()); return Ok(()); }
    }
    bail!("no terminal program found; set TERMINAL to yours")
}

/// In a window opened from the main screen, an error must stay readable.
pub fn wait_on_failure(ok: bool) {
    if !ok && std::env::var_os("GUESTSHARE_WAIT").is_some() && std::io::stdin().is_terminal() {
        println!("\nThe connection has ended. Press Enter to close this window.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

/// Files to send, as "hash  ./path". Hidden and compiled files stay here.
fn files(dir: &Path, at: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let mut all: Vec<_> = fs::read_dir(at)?.collect::<Result<_, _>>()?;
    all.sort_by_key(|e| e.file_name());
    for e in all {
        let (path, name) = (e.path(), e.file_name());
        let Some(name) = name.to_str() else { bail!("strange file name: {}", path.display()) };
        if name.starts_with('.') || name.contains(['\n', '\r']) { continue; }
        let kind = e.file_type()?;
        if kind.is_dir() { files(dir, &path, out)?; }
        else if kind.is_file() && !matches!(name.to_ascii_lowercase().rsplit_once('.'), Some((_, "obj" | "exe"))) {
            let hash: String = Sha256::digest(fs::read(&path)?).iter().map(|b| format!("{b:02x}")).collect();
            let rel = path.strip_prefix(dir)?.to_path_buf();
            out.push((format!("{hash}  ./{}", rel.display()), rel));
        }
    }
    Ok(())
}

struct Temp(PathBuf);
impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn lines(c: &mut Command, say: &mut dyn FnMut(String)) -> Result<ExitStatus> {
    let mut c = c.stdin(Stdio::null()).stdout(Stdio::piped()).spawn().context("ssh is missing")?;
    let mut r = BufReader::new(c.stdout.take().unwrap());
    let mut b = vec![];
    while r.read_until(b'\n', &mut b)? > 0 {
        say(String::from_utf8_lossy(&b).trim_end_matches(['\n', '\r']).to_string());
        b.clear();
    }
    Ok(c.wait()?)
}

/// Sends the changed files of `dir` to C:\WORK\<name>, runs nmake there and then, if
/// given, `run` with the POSIX tools. NT's clock dates the files, so nmake rebuilds
/// what is needed. Returns whether everything worked.
pub fn build(p: &Profile, dir: &Path, args: &[String], run: &str, say: &mut dyn FnMut(String)) -> Result<bool> {
    if !is_nt4(p) { bail!("building is only for the Windows NT 4.0 guest"); }
    let dir = fs::canonicalize(dir).with_context(|| format!("no folder {}", dir.display()))?;
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let plain = |s: &str| !s.is_empty() && !s.starts_with(['.', '-']) && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !plain(name) { bail!("use a simple folder name: letters, digits, dot, _ and -"); }
    if !dir.join("makefile").exists() && !dir.join("Makefile").exists() { bail!("there is no makefile in {}", dir.display()); }
    let (target, work) = (p.ssh_target.trim(), format!("/cygdrive/c/WORK/{name}"));
    let mut now = vec![];
    files(&dir, &dir, &mut now)?;
    let old = ssh(p, "ssh")?.arg(target).arg(format!("mkdir -p {work}; if [ -f {work}/.sent ]; then while read l; do echo \"$l\"; done < {work}/.sent; fi")).stdin(Stdio::null()).output()?;
    if !old.status.success() { bail!("{}", String::from_utf8_lossy(&old.stderr).trim().lines().last().unwrap_or("NT does not answer")); }
    let old = String::from_utf8_lossy(&old.stdout).replace('\r', "");
    let old: HashSet<&str> = old.lines().collect();
    let new: Vec<_> = now.iter().filter(|f| !old.contains(f.0.as_str())).collect();
    let made = Command::new("mktemp").arg("-d").output()?;
    if !made.status.success() { bail!("no temporary folder"); }
    let temp = Temp(String::from_utf8(made.stdout)?.trim().into());
    let scp = |from: &Path, to: String| -> Result<()> {
        let o = ssh(p, "scp")?.args(["-q", "-O", "-r"]).arg(from).arg(format!("{target}:{to}")).stdin(Stdio::null()).output()?;
        if !o.status.success() { bail!("copying failed: {}", String::from_utf8_lossy(&o.stderr).trim()); }
        Ok(())
    };
    if !new.is_empty() {
        let up = temp.0.join("up");
        for (_, f) in &new { let to = up.join(f); fs::create_dir_all(to.parent().unwrap())?; fs::copy(dir.join(f), to)?; }
        scp(&up.join("."), format!("{work}/"))?;
        // the list goes last: an interrupted copy is then simply repeated
        fs::write(temp.0.join(".sent"), now.iter().map(|f| f.0.clone() + "\n").collect::<String>())?;
        scp(&temp.0.join(".sent"), format!("{work}/.sent"))?;
        say(format!("Sent {} file(s)", new.len()));
    }
    let script = temp.0.join("build.cmd");
    fs::write(&script, format!("@echo off\r\ncall C:\\POSIXDEV\\setenv.cmd C:\\POSIXDEV\r\ncd /d C:\\WORK\\{name}\r\nnmake -nologo {}\r\n", args.join(" ")))?;
    scp(&script, format!("/cygdrive/c/WORK/_{name}.cmd"))?;
    // cmd /c loses nmake's exit code, so nmake's own verdict counts
    let mut bad = false;
    let s = lines(ssh(p, "ssh")?.arg(target).arg(format!("cmd /c 'C:\\WORK\\_{name}.cmd' 2>&1")), &mut |l| {
        bad |= (l.starts_with("NMAKE") && l.contains("fatal error")) || l.contains(" error U") || l.contains("error U1");
        say(l);
    })?;
    if bad || s.code() == Some(255) { return Ok(false); }
    if run.trim().is_empty() { return Ok(true); }
    say(format!("> {run}"));
    Ok(lines(ssh(p, "ssh")?.arg(target).arg(format!("{POSIX} cd {work} && {{ {run}\n}} 2>&1")), say)?.success())
}
