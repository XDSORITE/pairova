//! The background service: owns the core and connects it to the desktop.

use crate::{human, ipc, sys};
use pairova_core::{Command, Config, Event, Handle, Kind, Settings, PORT};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

/// Things the desktop side reports.
pub enum Act {
    Clipboard(String),
    /// The user closed a phone notification here.
    NoteClosed(String),
    /// The user clicked a notification, or one of its buttons.
    NoteClicked(String, String),
    MediaChanged,
    OpenWindow,
    SendClipboard(Option<String>),
    PickFiles(String),
    /// See and control a phone.
    ViewScreen(String),
    Quit,
}

enum Op {
    Core(Event),
    Client(ipc::FromClient),
    Act(Act),
}

#[derive(Clone)]
pub struct Hub(Arc<UnboundedSender<Op>>);

impl Hub {
    pub fn act(&self, a: Act) {
        let _ = self.0.send(Op::Act(a));
    }
}

#[derive(Clone, PartialEq)]
pub struct Dev {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub phone: bool,
}

struct Client {
    tx: UnboundedSender<ipc::Out>,
    subscribed: bool,
    window: bool,
    /// The phone whose screen it shows.
    viewer: Option<String>,
}

struct Daemon {
    core: Handle,
    sys: sys::Sys,
    clients: HashMap<u64, Client>,
    settings: Settings,
    devices: Vec<Dev>,
    state: Option<String>,
    /// Phone notifications still showing, oldest first.
    notes: Vec<(String, String, Value)>,
    /// Latest battery and media report from each device.
    info: HashMap<(String, String), Value>,
    /// Files from several file manager launches that belong together.
    pending: HashMap<String, (Vec<String>, Instant)>,
    menus: Option<Vec<Dev>>,
    last_paths: HashMap<String, String>,
    media_due: Option<Instant>,
}

pub fn run() -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().max_blocking_threads(4).build().map_err(|e| e.to_string())?;
    rt.block_on(main())
}

async fn main() -> Result<(), String> {
    let (tx, mut rx) = unbounded_channel::<Op>();
    let t = tx.clone();
    match ipc::serve(move |m| drop(t.send(Op::Client(m)))).await {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Ok(()), // already running
        r => r.map_err(|e| format!("can't open the local socket: {e}"))?,
    }
    let t = tx.clone();
    let cfg = Config {
        dir: crate::config_dir(),
        downloads: sys::downloads().join("Pairova"),
        name: sys::device_name(),
        kind: sys::KIND,
        port: std::env::var("PAIROVA_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT),
    };
    let core = pairova_core::start(cfg, move |e| drop(t.send(Op::Core(e)))).map_err(|e| format!("can't start: {e}"))?;
    let hub = Hub(Arc::new(tx));
    let sys = sys::Sys::start(hub).await;
    sys::forget_browsers();

    let mut d = Daemon {
        core,
        sys,
        clients: HashMap::new(),
        settings: Settings::default(),
        devices: vec![],
        state: None,
        notes: vec![],
        info: HashMap::new(),
        pending: HashMap::new(),
        menus: None,
        last_paths: HashMap::new(),
        media_due: None,
    };
    let mut battery_at = Instant::now() + Duration::from_secs(300);
    loop {
        // With nobody connected there is nothing to report, so sleep until something happens.
        let mut wake = Instant::now() + Duration::from_secs(86_400);
        if d.devices.iter().any(|x| x.online) {
            wake = wake.min(battery_at);
        }
        if let Some(t) = d.pending.values().map(|(_, t)| *t).chain(d.media_due).min() {
            wake = wake.min(t);
        }
        tokio::select! {
            op = rx.recv() => match op {
                Some(Op::Core(e)) => d.on_core(e).await,
                Some(Op::Client(c)) => {
                    if d.on_client(c).await {
                        break;
                    }
                }
                Some(Op::Act(Act::Quit)) | None => break,
                Some(Op::Act(a)) => d.on_act(a).await,
            },
            _ = tokio::time::sleep_until(wake.into()) => {
                let now = Instant::now();
                let due: Vec<String> = d.pending.iter().filter(|(_, (_, t))| *t <= now).map(|(k, _)| k.clone()).collect();
                for id in due {
                    if let Some((paths, _)) = d.pending.remove(&id) {
                        d.core.send(Command::Send { id, paths });
                    }
                }
                if d.media_due.is_some_and(|t| t <= now) {
                    d.media_due = None;
                    d.share_media(None);
                }
                if battery_at <= now {
                    battery_at = now + Duration::from_secs(300);
                    d.share_battery(None);
                }
            }
        }
    }
    d.sys.stop().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    Ok(())
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

impl Daemon {
    fn window_open(&self) -> bool {
        self.clients.values().any(|c| c.window)
    }

    fn tell_clients(&self, line: &str) {
        for c in self.clients.values().filter(|c| c.subscribed) {
            let _ = c.tx.send(line.to_string().into());
        }
    }

    fn open_window(&self) {
        if self.window_open() {
            self.tell_clients(r#"{"ev":"raise"}"#);
        } else {
            let _ = ipc::spawn_self(&["gui"]);
        }
    }

    fn app(&self, id: Option<&str>, body: Value) {
        self.core.send(Command::App { id: id.map(String::from), body });
    }

    fn share_battery(&self, id: Option<&str>) {
        if let Some((level, charging)) = sys::battery() {
            self.app(id, json!({"k": "battery", "level": level, "charging": charging}));
        }
    }

    /// Asks other programs, any of which may be stuck, so it must not hold up the main loop.
    fn share_media(&self, id: Option<&str>) {
        if self.settings.media {
            let (sys, core, id) = (self.sys.clone(), self.core.clone(), id.map(String::from));
            tokio::spawn(async move {
                let mut m = sys.media().await;
                m["k"] = "media".into();
                m["op"] = "state".into();
                core.send(Command::App { id, body: m });
            });
        }
    }

    async fn on_core(&mut self, e: Event) {
        let line = serde_json::to_string(&e).unwrap_or_default();
        match e {
            Event::State { devices, settings, .. } => {
                self.state = Some(line.clone());
                self.settings = settings;
                self.sys.watch_clipboard(self.settings.clipboard);
                let devs: Vec<Dev> = devices.iter().filter(|d| d.paired).map(|d| Dev { id: d.id.clone(), name: d.name.clone(), online: d.online, phone: d.kind == Kind::Android }).collect();
                if devs != self.devices {
                    self.devices = devs;
                    self.sys.tray(&self.devices).await;
                }
                self.sync_menus();
            }
            Event::Connected { id, .. } => {
                self.share_battery(Some(&id));
                self.share_media(Some(&id));
            }
            Event::Disconnected { id, .. } => {
                self.info.retain(|k, _| k.0 != id);
                let gone: Vec<String> = self.notes.iter().filter(|n| n.0 == id).map(|n| n.1.clone()).collect();
                self.notes.retain(|n| n.0 != id);
                for k in gone {
                    self.sys.close_note(&format!("n:{id}:{k}")).await;
                }
            }
            Event::Clip { text, .. } => self.sys.set_clipboard(text),
            Event::PairCode { id, name, code } if !self.window_open() => {
                self.sys.note(&format!("p:{id}"), &format!("{name} wants to pair"), &format!("Code {code}. Open Pairova to compare it."), &[("open", "Open Pairova")]).await;
            }
            Event::PairDone { id, name, ok } => {
                self.sys.close_note(&format!("p:{id}")).await;
                if ok && !self.window_open() {
                    self.sys.note(&format!("d:{id}"), &format!("Paired with {name}"), "", &[]).await;
                }
            }
            Event::Offer { xfer, name, label, bytes, .. } => {
                let body = format!("{label} ({})", human(bytes));
                self.sys.note(&format!("o:{xfer}"), &format!("{name} wants to send you files"), &body, &[("accept", "Accept"), ("decline", "Decline")]).await;
            }
            Event::Transfer(t) => {
                if t.status != "waiting" {
                    self.sys.close_note(&format!("o:{}", t.xfer)).await;
                }
                let key = format!("t:{}", t.xfer);
                match t.status.as_str() {
                    "done" if !t.outgoing => {
                        self.last_paths.insert(key.clone(), t.path.clone());
                        self.sys.note(&key, &format!("Received from {}", t.name), &t.label, &[("show", "Show in folder")]).await;
                    }
                    "failed" => self.sys.note(&key, &format!("Couldn't transfer {}", t.label), &t.error, &[]).await,
                    _ => {}
                }
            }
            Event::App { id, name, body } => {
                if !self.feature(&id, &name, body).await {
                    return;
                }
            }
            Event::Direct { ssid, pass, .. } => {
                let sys = self.sys.clone();
                let clients: Vec<_> = self.clients.values().filter(|c| c.subscribed).map(|c| c.tx.clone()).collect();
                tokio::spawn(async move {
                    let text = match sys.join_direct(&ssid, &pass).await {
                        Ok(()) => "Joined the phone's direct link".to_string(),
                        Err(e) => format!("Couldn't join the direct link: {e}"),
                    };
                    for c in clients {
                        let _ = c.send(json!({"ev": "error", "text": text}).to_string().into());
                    }
                });
                return; // keep the password out of client logs
            }
            Event::Error { ref text } if !self.window_open() => {
                self.sys.note("e", "Pairova", text, &[]).await;
            }
            _ => {}
        }
        self.tell_clients(&line);
    }

    /// Handle a feature message. Returns whether windows should see it too.
    async fn feature(&mut self, id: &str, name: &str, body: Value) -> bool {
        match (text(&body, "k"), text(&body, "op")) {
            ("notify", "post") if self.settings.notifications => {
                let key = text(&body, "key").to_string();
                let (app, title, msg) = (text(&body, "app").to_string(), text(&body, "title").to_string(), text(&body, "text").to_string());
                let known = self.notes.iter().position(|n| n.0 == id && n.1 == key);
                if let Some(i) = known {
                    self.notes.remove(i);
                } else if self.notes.len() >= 50 {
                    self.notes.remove(0);
                }
                self.notes.push((id.into(), key.clone(), body.clone()));
                // A sync after connecting fills the list without a burst of pop-ups.
                if body["quiet"] != true {
                    let head = if title.is_empty() { app.clone() } else { title };
                    self.sys.note(&format!("n:{id}:{key}"), &head, &format!("{msg}\n{app} on {name}"), &[]).await;
                }
            }
            ("notify", "gone") => {
                let key = text(&body, "key");
                self.notes.retain(|n| !(n.0 == id && n.1 == key));
                self.sys.close_note(&format!("n:{id}:{key}")).await;
            }
            ("notify", _) => return false,
            ("battery", _) | ("media", "state") => {
                self.info.insert((id.into(), text(&body, "k").into()), body);
            }
            ("media", op) if self.settings.media => {
                let (sys, op) = (self.sys.clone(), op.to_string());
                tokio::spawn(async move {
                    match op.as_str() {
                        "cmd" => sys.media_do(text(&body, "player"), text(&body, "act")).await,
                        "volume" => sys.set_volume(body["level"].as_u64().unwrap_or(0).min(100) as u32).await,
                        _ => {}
                    }
                });
                self.media_due = Some(Instant::now() + Duration::from_millis(300));
                return false;
            }
            ("input", op) => {
                if self.settings.remote_input {
                    self.sys.input(&body).await;
                } else if op == "start" {
                    self.app(Some(id), json!({"k": "input", "op": "off"}));
                }
                return false;
            }
            ("ring", _) => {
                sys::ring(body["on"] == true);
                return false;
            }
            ("url", _) => {
                let u = text(&body, "url");
                if u.starts_with("https://") || u.starts_with("http://") {
                    sys::open(u);
                }
                return false;
            }
            ("direct", "up") => {
                self.core.send(Command::Direct { id: id.into() });
                return false;
            }
            _ => {}
        }
        true
    }

    fn sync_menus(&mut self) {
        let want = if self.settings.file_menu { self.devices.clone() } else { vec![] };
        // Online state does not appear in the menus, so do not rewrite files for it.
        let same = self.menus.as_ref().is_some_and(|m| m.iter().map(|d| (&d.id, &d.name)).eq(want.iter().map(|d| (&d.id, &d.name))));
        if !same {
            let w = want.clone();
            tokio::task::spawn_blocking(move || sys::menus(&w));
            self.menus = Some(want);
        }
    }

    fn queue(&mut self, id: String, paths: Vec<String>) {
        let e = self.pending.entry(id).or_insert_with(|| (vec![], Instant::now()));
        e.0.extend(paths);
        e.1 = Instant::now() + Duration::from_millis(400);
    }

    /// Returns true when asked to quit.
    async fn on_client(&mut self, c: ipc::FromClient) -> bool {
        match c {
            ipc::FromClient::Open(n, tx) => {
                self.clients.insert(n, Client { tx, subscribed: false, window: false, viewer: None });
            }
            ipc::FromClient::Closed(n) => {
                // Also when the viewer was killed while the phone was still asking.
                if let Some(id) = self.clients.remove(&n).and_then(|c| c.viewer) {
                    self.app(Some(&id), json!({"k": "screen", "op": "stop"}));
                }
            }
            ipc::FromClient::Line(n, v) => {
                if v["cmd"].is_string() {
                    if let Ok(c) = serde_json::from_value::<Command>(v) {
                        self.core.send(c);
                    }
                    return false;
                }
                let id = v["id"].as_str().map(String::from);
                match text(&v, "do") {
                    "subscribe" => {
                        // One window per phone is enough.
                        if let Some(id) = v["viewer"].as_str() {
                            let other = self.clients.values().find(|c| c.viewer.as_deref() == Some(id));
                            if let Some(o) = other {
                                let _ = o.tx.send(r#"{"ev":"raise"}"#.to_string().into());
                            }
                            let taken = other.is_some();
                            let Some(c) = self.clients.get_mut(&n) else { return false };
                            if taken {
                                let _ = c.tx.send(r#"{"ev":"taken"}"#.to_string().into());
                                return false;
                            }
                            c.viewer = Some(id.into());
                        }
                        let Some(c) = self.clients.get_mut(&n) else { return false };
                        c.subscribed = true;
                        c.window = v["window"] == true;
                        if let Some(s) = &self.state {
                            let _ = c.tx.send(s.clone().into());
                        }
                        let notes = self.notes.iter().map(|(id, _, b)| (id, b));
                        for (id, body) in notes.chain(self.info.iter().map(|((id, _), b)| (id, b))) {
                            let _ = c.tx.send(json!({"ev": "app", "id": id, "name": "", "body": body}).to_string().into());
                        }
                        self.core.send(Command::State);
                    }
                    "send" => {
                        let paths = v["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)).collect();
                        if let Some(id) = id {
                            self.queue(id, paths);
                        }
                    }
                    // This connection now carries the picture. Closing it, from either end, ends the session.
                    "screen" => {
                        if let (Some(id), Some(c)) = (id, self.clients.get(&n)) {
                            let _ = c.tx.send(ipc::Out::Raw(self.core.screen_view(&id)));
                        }
                    }
                    "clip" => self.on_act(Act::SendClipboard(id)).await,
                    "dismiss" => {
                        if let Some(id) = id {
                            self.dismiss(&id, text(&v, "key")).await;
                        }
                    }
                    "show" => sys::show(text(&v, "path")),
                    "gui" => self.open_window(),
                    "menus" => {
                        self.menus = None;
                        self.sync_menus();
                    }
                    "quit" => return true,
                    _ => {}
                }
            }
        }
        false
    }

    async fn dismiss(&mut self, id: &str, key: &str) {
        self.notes.retain(|n| !(n.0 == id && n.1 == key));
        self.app(Some(id), json!({"k": "notify", "op": "dismiss", "key": key}));
        self.sys.close_note(&format!("n:{id}:{key}")).await;
        self.tell_clients(&json!({"ev": "app", "id": id, "name": "", "body": {"k": "notify", "op": "gone", "key": key}}).to_string());
    }

    async fn on_act(&mut self, a: Act) {
        match a {
            Act::Clipboard(text) => self.core.send(Command::Clip { text, id: None, force: false }),
            Act::SendClipboard(id) => {
                let sys = self.sys.clone();
                let core = self.core.clone();
                tokio::spawn(async move {
                    if let Some(text) = sys.get_clipboard().await {
                        core.send(Command::Clip { text, id, force: true });
                    }
                });
            }
            Act::NoteClosed(key) => {
                if let Some((id, k)) = key.strip_prefix("n:").and_then(|r| r.split_once(':')) {
                    let (id, k) = (id.to_string(), k.to_string());
                    self.dismiss(&id, &k).await;
                }
            }
            Act::NoteClicked(key, action) => match (key.split_once(':').unwrap_or((&key, "")), action.as_str()) {
                (("o", x), "accept" | "decline") => self.core.send(Command::Answer { xfer: x.into(), accept: action == "accept" }),
                (("t", _), _) if self.last_paths.contains_key(&key) => sys::show(&self.last_paths[&key]),
                _ => self.open_window(),
            },
            Act::MediaChanged => {
                if self.media_due.is_none() && self.devices.iter().any(|d| d.online) {
                    self.media_due = Some(Instant::now() + Duration::from_millis(300));
                }
            }
            Act::OpenWindow => self.open_window(),
            Act::PickFiles(id) => drop(ipc::spawn_self(&["gui", "--pick", &id])),
            Act::ViewScreen(id) => drop(ipc::spawn_self(&["screen", &id])),
            Act::Quit => {}
        }
    }
}
