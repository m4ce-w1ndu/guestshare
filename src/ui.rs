//! The settings window. Every change is saved at once.
use crate::{config::{Config, ENCODINGS, GUESTS, Profile}, engine::{self, State}, machine::{self, STARTS}, mouse, remote};
use anyhow::Result;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::{cell::RefCell, path::Path, process::{Command, Stdio}, os::{linux::net::SocketAddrExt, unix::net::{SocketAddr, UnixListener, UnixStream}}, rc::Rc, time::{Duration, Instant}, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}, thread::JoinHandle};

slint::include_modules!();

struct Run { stop: Arc<AtomicBool>, thread: JoinHandle<()>, with: Profile }
struct Entry { id: u64, p: Profile, state: State, message: String, run: Option<Run>,
    /// Is the VM running? Was it just started? Did the user disconnect by hand?
    vm: bool, started: Option<Instant>, by_hand: bool, problem: String, build: (bool, String, String) }
#[derive(Default)]
struct Data { all: Vec<Entry>, now: usize, next: u64 }

impl Entry {
    fn light(&self) -> i32 { if self.state == State::Off && (self.vm || self.started.is_some()) { 1 } else { number(self.state) } }
    fn headline(&self) -> &'static str {
        match (self.state, self.vm || self.started.is_some()) {
            (State::On, _) => match (self.p.mouse, self.p.clipboard) { (true, true) => "Running, mouse and clipboard connected", (true, false) => "Running, mouse connected", (false, true) => "Running, clipboard connected", _ => "Connected" },
            (State::Waiting, true) => "Starting up",
            (State::Waiting, false) => "Trying to connect",
            (State::Failed, _) => "Could not connect",
            (State::Off, true) if self.problem == ELSEWHERE => "Running, but not reachable",
            (State::Off, true) => "Running, mouse and clipboard not connected",
            (State::Off, false) => if self.p.start == "none" { "Not connected" } else { "Turned off" },
        }
    }
    fn connect(&mut self, w: &Weak<App>) {
        if self.run.is_some() { return; }
        let (stop, p, id, w) = (Arc::new(AtomicBool::new(false)), self.p.clone(), self.id, w.clone());
        let s = stop.clone();
        (self.state, self.message) = (State::Waiting, "Connecting".into());
        let thread = std::thread::spawn(move || { engine::run(&p, &s, &|state, m| status(&w, id, state, m)); });
        self.run = Some(Run { stop, thread, with: self.p.clone() });
    }
    fn disconnect(&mut self) { if let Some(r) = &self.run { r.stop.store(true, Relaxed); self.message = "Disconnecting".into(); } }
}

// Workers report through the window's own event loop.
thread_local! { static DATA: RefCell<Option<Rc<RefCell<Data>>>> = const { RefCell::new(None) }; }
fn later(ui: &Weak<App>, id: u64, f: impl FnOnce(&mut Entry) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(move |ui| DATA.with_borrow(|d| {
        let Some(d) = d else { return };
        let mut d = d.borrow_mut();
        if let Some(e) = d.all.iter_mut().find(|e| e.id == id) { f(e); }
        refresh(&ui, &d);
    }));
}
fn status(ui: &Weak<App>, id: u64, state: State, message: String) {
    later(ui, id, move |e| {
        (e.state, e.message) = (state, if state == State::Off { String::new() } else { message });
        if matches!(state, State::Off | State::Failed) { if let Some(r) = e.run.take() { let _ = r.thread.join(); } }
    });
}

const ELSEWHERE: &str = "This machine was not started from here, so Guest Share cannot reach it. Shut it down from its own menu, then use the Start button.";

/// Watches the VMs: connects when one starts, disconnects when it is turned off.
fn watch(ui: &App, d: &mut Data) {
    let mut any = false;
    for e in &mut d.all {
        if e.p.start == "none" { continue; }
        let vm = machine::running(&e.p);
        if vm || e.started.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
            if !vm { e.problem = "The virtual machine did not start.".into(); }
            any |= e.started.take().is_some();
        }
        if vm != e.vm {
            (e.vm, any) = (vm, true);
            if vm { e.problem.clear(); } else { e.by_hand = false; e.disconnect(); }
        }
        if vm && e.state != State::On && machine::lacks_ssh(&e.p) != (e.problem == ELSEWHERE) {
            let lost = e.problem != ELSEWHERE && !machine::reattach(&e.p);
            if lost { e.problem = ELSEWHERE.into(); e.disconnect(); } else { e.problem.clear(); }
            any = true;
        }
        if vm && e.problem.is_empty() && e.p.auto_share && !e.by_hand && e.run.is_none() && e.state == State::Off { e.connect(&ui.as_weak()); any = true; }
    }
    if any { refresh(ui, d); }
}

/// A second start only brings the first window back.
fn only_one() -> Option<UnixListener> {
    let id = unsafe { libc::getuid() };
    let a = SocketAddr::from_abstract_name(format!("guestshare-{id}-{}", crate::config::path().display())).ok()?;
    match UnixListener::bind_addr(&a) {
        Ok(l) => Some(l),
        Err(_) => { let _ = UnixStream::connect_addr(&a); println!("Guest Share is already open."); None }
    }
}
fn has_tray() -> bool {
    Command::new("busctl").args(["--user", "status", "org.kde.StatusNotifierWatcher"]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}
fn bring_back(ui: &App) { ui.window().set_minimized(false); let _ = ui.show(); }

/// The desktop's own folder dialog, off the window's thread.
fn pick(w: Weak<App>, from: String, done: impl FnOnce(App, String) + Send + 'static) {
    std::thread::spawn(move || {
        let from = if from.is_empty() { std::env::var("HOME").unwrap_or_default() } else { machine::home(&from).display().to_string() };
        let out = Command::new("kdialog").args(["--getexistingdirectory", &from]).output()
            .or_else(|_| Command::new("zenity").args(["--file-selection", "--directory", &format!("--filename={from}/")]).output());
        let Ok(out) = out else { return };
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !dir.is_empty() { let _ = w.upgrade_in_event_loop(move |ui| done(ui, dir)); }
    });
}

impl Data {
    fn add(&mut self, p: Profile) {
        self.next += 1;
        self.all.push(Entry { id: self.next, p, state: State::Off, message: String::new(), run: None, vm: false, started: None, by_hand: false, problem: String::new(), build: Default::default() });
    }
    fn save(&self) -> Result<()> { Config { guests: self.all.iter().map(|e| e.p.clone()).collect() }.save() }
}

fn strings<'a>(v: impl IntoIterator<Item = &'a str>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}
fn number(s: State) -> i32 { match s { State::Off => 0, State::Waiting => 1, State::On => 2, State::Failed => 3 } }

fn to_ui(p: &Profile) -> Guest {
    Guest {
        name: (&p.name).into(), window: (&p.window).into(), host: (&p.host).into(), port: p.port.to_string().into(),
        system: GUESTS.iter().position(|g| g.0 == p.guest).unwrap_or(GUESTS.len() - 1) as i32,
        password: (&p.password).into(), use_ssh: p.use_ssh, ssh_target: (&p.ssh_target).into(), ssh_config: (&p.ssh_config).into(),
        mouse: p.mouse, wheel: p.wheel, hide_pointer: p.hide_pointer, clipboard: p.clipboard,
        encoding: ENCODINGS.iter().position(|e| *e == p.encoding).unwrap_or(0) as i32,
        auto_position: p.auto_position, top: p.top.into(), bottom: p.bottom.into(), left: p.left.into(), right: p.right.into(),
        start: STARTS.iter().position(|s| s.0 == p.start).unwrap_or(0) as i32, vm_dir: (&p.vm_dir).into(), emulator: (&p.emulator).into(),
        vm_ssh_port: p.vm_ssh_port.to_string().into(), start_command: (&p.start_command).into(), auto_share: p.auto_share,
    }
}

fn from_ui(g: &Guest, old: &Profile) -> Profile {
    Profile {
        name: g.name.to_string(), window: g.window.to_string(), host: g.host.trim().into(), port: g.port.trim().parse().unwrap_or(old.port),
        guest: GUESTS.get(g.system as usize).map_or(old.guest.clone(), |s| s.0.into()),
        password: g.password.to_string(), use_ssh: g.use_ssh, ssh_target: g.ssh_target.trim().into(), ssh_config: g.ssh_config.trim().into(),
        mouse: g.mouse, wheel: g.wheel, hide_pointer: g.hide_pointer, clipboard: g.clipboard,
        encoding: ENCODINGS.get(g.encoding as usize).map_or(old.encoding.clone(), |e| e.to_string()),
        auto_position: g.auto_position, top: g.top as u16, bottom: g.bottom as u16, left: g.left as u16, right: g.right as u16,
        start: STARTS.get(g.start as usize).map_or("none", |s| s.0).into(), vm_dir: g.vm_dir.trim().into(), emulator: g.emulator.trim().into(),
        vm_ssh_port: g.vm_ssh_port.trim().parse().unwrap_or(old.vm_ssh_port), start_command: g.start_command.to_string(), auto_share: g.auto_share,
        build_dir: old.build_dir.clone(), build_run: old.build_run.clone(),
    }
}

/// Shows everything except the fields being edited.
fn refresh(ui: &App, d: &Data) {
    ui.set_rows(ModelRc::new(VecModel::from(d.all.iter().map(|e| Item { name: (&e.p.name).into(), system: (&e.p.guest).into(), state: e.light() }).collect::<Vec<_>>())));
    let Some(e) = d.all.get(d.now) else { ui.set_selected(-1); return };
    ui.set_selected(d.now as i32);
    ui.set_state(e.light());
    ui.set_message(if e.state == State::Waiting && e.p.start != "none" { format!("This takes a minute or two. It connects by itself. ({})", e.message.split(". Trying").next().unwrap_or("")).into() } else { (&e.message).into() });
    ui.set_headline(e.headline().into());
    ui.set_problem((&e.problem).into());
    ui.set_linked(e.run.is_some());
    ui.set_vm_running(e.vm || e.started.is_some());
    ui.set_shells(strings(remote::shells(&e.p).iter().copied()));
    ui.set_ready(e.p.start == "none" || e.state == State::On || (e.vm && e.run.is_none() && e.problem != ELSEWHERE));
    ui.set_can_build(e.p.use_ssh && remote::is_nt4(&e.p));
    ui.set_building(e.build.0);
    ui.set_build_result((&e.build.1).into());
    ui.set_build_log((&e.build.2).into());
    ui.set_restart_needed(e.run.as_ref().is_some_and(|r| { let mut a = r.with.clone(); (a.build_dir, a.build_run) = (e.p.build_dir.clone(), e.p.build_run.clone()); a != e.p }));
    ui.set_advice(GUESTS.iter().find(|g| g.0 == e.p.guest).map_or("", |g| g.1).into());
}
fn show(ui: &App, d: &Data) {
    if let Some(e) = d.all.get(d.now) { ui.set_guest(to_ui(&e.p)); ui.set_build_dir((&e.p.build_dir).into()); ui.set_build_run((&e.p.build_run).into()); }
    refresh(ui, d);
}

pub fn run(name: Option<&str>) -> Result<()> {
    let Some(calls) = only_one() else { return Ok(()) };
    let mut data = Data::default();
    for p in Config::load()?.guests { data.add(p); }
    if let Some(n) = name { data.now = data.all.iter().position(|e| e.p.name == n).unwrap_or(0); }
    let ui = App::new()?;
    // Must match the desktop file, or the taskbar shows no icon. Works only once a component exists.
    slint::set_xdg_app_id("io.github.m4ce_w1ndu.Guestshare")?;
    ui.set_systems(strings(GUESTS.iter().map(|g| g.0)));
    ui.set_starts(strings(STARTS.iter().map(|s| s.1)));
    ui.set_encodings(strings(ENCODINGS.iter().copied()));
    let find = |ui: &App| ui.set_windows(strings(mouse::windows().unwrap_or_default().iter().map(String::as_str).filter(|t| *t != "Guest Share")));
    find(&ui);
    show(&ui, &data);
    let data = Rc::new(RefCell::new(data));

    DATA.set(Some(data.clone()));
    let save = |ui: &App, d: &Data| if let Err(e) = d.save() { ui.set_message(format!("Not saved: {e:#}").into()); };

    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_choose(move |i| { let ui = w.unwrap(); let mut d = d.borrow_mut(); d.now = i as usize; show(&ui, &d); });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_add(move || { let ui = w.unwrap(); let mut d = d.borrow_mut(); d.add(Profile::default()); d.now = d.all.len() - 1; show(&ui, &d); ui.set_settings(true); save(&ui, &d); });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_remove(move || {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        if now >= d.all.len() { return; }
        if let Some(r) = d.all.remove(now).run { r.stop.store(true, Relaxed); }
        d.now = now.min(d.all.len().saturating_sub(1));
        ui.set_settings(false); show(&ui, &d); save(&ui, &d);
    });
    let (w, d) = (ui.as_weak(), data.clone());
    let edit = move |system: bool| {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        let Some(e) = d.all.get_mut(now) else { return };
        e.p = from_ui(&ui.get_guest(), &e.p);
        if system && e.p.name == "New guest" { e.p.name = e.p.guest.clone(); ui.set_guest(to_ui(&e.p)); }
        refresh(&ui, &d); save(&ui, &d);
    };
    let e = edit.clone();
    ui.on_changed(move || e(false));
    ui.on_system_changed(move || edit(true));
    let w = ui.as_weak();
    ui.on_find_windows(move || find(&w.unwrap()));
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_start_stop(move || {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        let Some(e) = d.all.get_mut(now) else { return };
        e.problem.clear();
        if e.run.is_some() { e.by_hand = true; e.disconnect(); } else { e.by_hand = false; e.connect(&w); }
        refresh(&ui, &d);
    });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_start_vm(move || {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        let Some(e) = d.all.get_mut(now) else { return };
        match machine::start(&e.p) {
            Ok(()) => { e.started = Some(Instant::now()); e.problem.clear(); }
            Err(x) => e.problem = format!("{x:#}"),
        }
        refresh(&ui, &d);
    });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_open_shell(move |i| {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        let Some(e) = d.all.get_mut(now) else { return };
        e.problem = remote::terminal(&e.p, i as usize).err().map_or(String::new(), |x| format!("{x:#}"));
        refresh(&ui, &d);
    });
    let w = ui.as_weak();
    ui.on_pick_build_dir(move || { let ui = w.unwrap(); pick(w.clone(), ui.get_build_dir().into(), |ui, dir| ui.set_build_dir(dir.into())); });
    let w = ui.as_weak();
    ui.on_pick_vm_dir(move || { let ui = w.unwrap(); pick(w.clone(), ui.get_guest().vm_dir.into(), |ui, dir| { let mut g = ui.get_guest(); g.vm_dir = dir.into(); ui.set_guest(g); ui.invoke_changed(); }); });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_build(move || {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        let Some(e) = d.all.get_mut(now) else { return };
        if e.build.0 { return; }
        (e.p.build_dir, e.p.build_run) = (ui.get_build_dir().trim().into(), ui.get_build_run().trim().into());
        e.build = (true, String::new(), String::new());
        let (p, id, w) = (e.p.clone(), e.id, w.clone());
        std::thread::spawn(move || {
            let r = remote::build(&p, &machine::home(Path::new(&p.build_dir).to_str().unwrap_or("")), &[], &p.build_run, &mut |l| later(&w, id, move |e| { if e.build.2.len() < 200_000 { e.build.2 += &l; e.build.2.push('\n'); } }));
            later(&w, id, move |e| { e.build.0 = false; e.build.1 = match r { Ok(true) => "Done, without errors".into(), Ok(false) => "Failed: see below".into(), Err(x) => format!("{x:#}") }; });
        });
        refresh(&ui, &d); save(&ui, &d);
    });

    let timer = slint::Timer::default();
    let (w, d) = (ui.as_weak(), data.clone());
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || { if let Some(ui) = w.upgrade() { watch(&ui, &mut d.borrow_mut()); } });
    watch(&ui, &mut data.borrow_mut());

    let w = ui.as_weak();
    ui.on_minimize(move || w.unwrap().window().set_minimized(true));
    // Closing keeps connected guests working from the tray, if the desktop has one.
    let tray = if has_tray() { Tray::new().ok() } else { None };
    if let Some(t) = &tray {
        ui.set_has_tray(true);
        let w = ui.as_weak();
        t.on_open(move || { if let Some(ui) = w.upgrade() { bring_back(&ui); } });
        t.on_quit(|| { let _ = slint::quit_event_loop(); });
        t.show()?;
    }
    let (d, tray_there) = (data.clone(), tray.is_some());
    ui.window().on_close_requested(move || {
        if !tray_there || d.borrow().all.iter().all(|e| e.run.is_none()) { let _ = slint::quit_event_loop(); }
        slint::CloseRequestResponse::HideWindow
    });
    if let Some(t) = &tray { t.set_state(ui.get_headline()); }
    let w = ui.as_weak();
    std::thread::spawn(move || for _ in calls.incoming() { let _ = w.upgrade_in_event_loop(|ui| bring_back(&ui)); });
    let (w, t) = (ui.as_weak(), tray.as_ref().map(|t| t.as_weak()));
    let tips = slint::Timer::default();
    tips.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || {
        if let (Some(ui), Some(t)) = (w.upgrade(), t.as_ref().and_then(|t| t.upgrade())) { t.set_state(ui.get_headline()); }
    });

    ui.show()?;
    slint::run_event_loop()?;
    if let Some(t) = &tray { let _ = t.hide(); }
    let runs: Vec<Run> = data.borrow_mut().all.iter_mut().filter_map(|e| e.run.take()).collect();
    for r in &runs { r.stop.store(true, Relaxed); }
    for r in runs { let _ = r.thread.join(); }
    Ok(())
}
