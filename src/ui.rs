//! The settings window. Every change is saved at once.
use crate::{config::{Config, ENCODINGS, GUESTS, Profile}, engine::{self, State}, mouse};
use anyhow::Result;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::{cell::RefCell, rc::Rc, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}, thread::JoinHandle};

slint::include_modules!();

struct Run { stop: Arc<AtomicBool>, thread: JoinHandle<()>, with: Profile }
struct Entry { id: u64, p: Profile, state: State, message: String, run: Option<Run> }
#[derive(Default)]
struct Data { all: Vec<Entry>, now: usize, next: u64 }

impl Data {
    fn add(&mut self, p: Profile) {
        self.next += 1;
        self.all.push(Entry { id: self.next, p, state: State::Off, message: "Not started".into(), run: None });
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
    }
}

/// Shows everything except the fields being edited.
fn refresh(ui: &App, d: &Data) {
    ui.set_rows(ModelRc::new(VecModel::from(d.all.iter().map(|e| Item { name: (&e.p.name).into(), system: (&e.p.guest).into(), state: number(e.state) }).collect::<Vec<_>>())));
    let Some(e) = d.all.get(d.now) else { ui.set_selected(-1); return };
    ui.set_selected(d.now as i32);
    ui.set_state(number(e.state));
    ui.set_message((&e.message).into());
    ui.set_restart_needed(e.run.as_ref().is_some_and(|r| r.with != e.p));
    ui.set_advice(GUESTS.iter().find(|g| g.0 == e.p.guest).map_or("", |g| g.1).into());
}
fn show(ui: &App, d: &Data) {
    if let Some(e) = d.all.get(d.now) { ui.set_guest(to_ui(&e.p)); }
    refresh(ui, d);
}

pub fn run() -> Result<()> {
    let mut data = Data::default();
    for p in Config::load()?.guests { data.add(p); }
    let _ = slint::set_xdg_app_id("guestshare");
    let ui = App::new()?;
    ui.set_systems(strings(GUESTS.iter().map(|g| g.0)));
    ui.set_encodings(strings(ENCODINGS.iter().copied()));
    let find = |ui: &App| ui.set_windows(strings(mouse::windows().unwrap_or_default().iter().map(String::as_str).filter(|t| *t != "Guest Share")));
    find(&ui);
    show(&ui, &data);
    let data = Rc::new(RefCell::new(data));

    // status from the worker threads arrives through the window's own event loop
    thread_local! { static DATA: RefCell<Option<Rc<RefCell<Data>>>> = const { RefCell::new(None) }; }
    DATA.set(Some(data.clone()));
    fn status(ui: &Weak<App>, id: u64, state: State, message: String) {
        let _ = ui.upgrade_in_event_loop(move |ui| DATA.with_borrow(|d| {
            let Some(d) = d else { return };
            let mut d = d.borrow_mut();
            if let Some(e) = d.all.iter_mut().find(|e| e.id == id) {
                e.state = state;
                e.message = message;
                if matches!(state, State::Off | State::Failed) { if let Some(r) = e.run.take() { let _ = r.thread.join(); } }
            }
            refresh(&ui, &d);
        }));
    }
    let save = |ui: &App, d: &Data| if let Err(e) = d.save() { ui.set_message(format!("Not saved: {e:#}").into()); };

    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_choose(move |i| { let ui = w.unwrap(); let mut d = d.borrow_mut(); d.now = i as usize; show(&ui, &d); });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_add(move || { let ui = w.unwrap(); let mut d = d.borrow_mut(); d.add(Profile::default()); d.now = d.all.len() - 1; show(&ui, &d); save(&ui, &d); });
    let (w, d) = (ui.as_weak(), data.clone());
    ui.on_remove(move || {
        let ui = w.unwrap(); let mut d = d.borrow_mut();
        let now = d.now;
        if now >= d.all.len() { return; }
        if let Some(r) = d.all.remove(now).run { r.stop.store(true, Relaxed); }
        d.now = now.min(d.all.len().saturating_sub(1));
        show(&ui, &d); save(&ui, &d);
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
        if let Some(r) = &e.run {
            r.stop.store(true, Relaxed);
            e.message = "Stopping".into();
        } else {
            let (stop, p, id, w) = (Arc::new(AtomicBool::new(false)), e.p.clone(), e.id, w.clone());
            let s = stop.clone();
            (e.state, e.message) = (State::Waiting, "Connecting".into());
            let thread = std::thread::spawn(move || { engine::run(&p, &s, &|state, m| status(&w, id, state, m)); });
            e.run = Some(Run { stop, thread, with: e.p.clone() });
        }
        refresh(&ui, &d);
    });

    ui.run()?;
    let runs: Vec<Run> = data.borrow_mut().all.iter_mut().filter_map(|e| e.run.take()).collect();
    for r in &runs { r.stop.store(true, Relaxed); }
    for r in runs { let _ = r.thread.join(); }
    Ok(())
}
