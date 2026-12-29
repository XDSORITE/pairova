//! Everything Pairova asks of a Linux desktop.

mod clipboard;
mod input;
mod menus;
mod media;

use crate::daemon::{Act, Dev, Hub};
use futures_util::StreamExt;
use ksni::TrayMethods;
use pairova_core::Kind;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    sync::{Arc, Mutex},
};
use zbus::{Connection, MatchRule, MessageStream, Variant};

pub use menus::{forget_browsers, menus, setup, unsetup};

pub const KIND: Kind = Kind::Linux;

pub fn attach_console() {}

pub fn device_name() -> String {
    // The name people give their machine, if they gave it one.
    let pretty = std::fs::read_to_string("/etc/machine-info").ok().and_then(|s| {
        s.lines().find_map(|l| l.strip_prefix("PRETTY_HOSTNAME=")).map(|v| v.trim_matches('"').to_string())
    });
    pretty
        .filter(|s| !s.is_empty())
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .unwrap_or_else(|| "Linux PC".into())
}

pub fn downloads() -> PathBuf {
    let home = crate::home();
    let conf = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    std::fs::read_to_string(conf.join("user-dirs.dirs"))
        .ok()
        .and_then(|s| {
            let v = s.lines().find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?.trim_matches('"').to_string();
            Some(PathBuf::from(v.replace("$HOME", &home.to_string_lossy())))
        })
        .filter(|p| p.is_absolute() && *p != home)
        .unwrap_or_else(|| home.join("Downloads"))
}

fn launch(cmd: &str, args: &[&str]) -> bool {
    let child = Process::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match child {
        Ok(mut c) => {
            let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || drop(c.wait()));
            true
        }
        Err(_) => false,
    }
}

/// Open a web address in the browser.
pub fn open(url: &str) {
    launch("xdg-open", &[url]);
}

/// Show a received file. Folders open directly; files get highlighted where that is supported.
pub fn show(path: &str) {
    let p = PathBuf::from(path);
    if p.is_dir() {
        launch("xdg-open", &[path]);
        return;
    }
    let path = path.to_string();
    tokio::spawn(async move {
        let uri = format!("file://{}", menus::percent(&path));
        let shown = async {
            let c = Connection::session().await?;
            c.call_method(Some("org.freedesktop.FileManager1"), "/org/freedesktop/FileManager1", Some("org.freedesktop.FileManager1"), "ShowItems", &(vec![uri], "")).await
        }
        .await;
        if shown.is_err() {
            if let Some(d) = Path::new(&path).parent() {
                launch("xdg-open", &[&d.to_string_lossy()]);
            }
        }
    });
}

pub fn battery() -> Option<(u32, bool)> {
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default().trim().to_string();
        // "scope" is only set for peripherals such as wireless mice.
        if read("type") == "Battery" && read("scope") != "Device" {
            if let Ok(level) = read("capacity").parse() {
                return Some((level, read("status") != "Discharging"));
            }
        }
    }
    None
}

pub fn ring(on: bool) {
    static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
    let mut c = CHILD.lock().unwrap();
    if let Some(mut old) = c.take() {
        // SAFETY: plain signal to the process group we created below.
        unsafe { libc::kill(-(old.id() as i32), libc::SIGTERM) };
        let _ = old.wait();
    }
    if on {
        // Stops by itself after half a minute.
        let script = "for i in $(seq 15); do for f in /usr/share/sounds/freedesktop/stereo/alarm-clock-elapsed.oga /usr/share/sounds/freedesktop/stereo/bell.oga; do [ -f $f ] && { pw-play $f || paplay $f; } 2>/dev/null && break; done || printf '\\a'; sleep 1; done";
        use std::os::unix::process::CommandExt;
        *c = Process::new("sh").args(["-c", script]).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
    }
}

struct Tray {
    hub: Hub,
    devices: Vec<Dev>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "pairova".into()
    }
    fn title(&self) -> String {
        "Pairova".into()
    }
    fn icon_name(&self) -> String {
        // Empty makes panels use the pixmap, which is always right even before installation.
        String::new()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon { width: 44, height: 44, data: include_bytes!("../../../../assets/tray-44.argb").to_vec() }]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        let on: Vec<&str> = self.devices.iter().filter(|d| d.online).map(|d| d.name.as_str()).collect();
        let description = if on.is_empty() { "No devices connected".into() } else { format!("Connected to {}", on.join(", ")) };
        ksni::ToolTip { title: "Pairova".into(), description, ..Default::default() }
    }
    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        self.hub.act(Act::OpenWindow);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let item = |label: &str, act: Box<dyn Fn() -> Act + Send + Sync>| -> ksni::MenuItem<Self> {
            // Underscores mark shortcut keys in menus, so double them.
            StandardItem { label: label.replace('_', "__"), activate: Box::new(move |t: &mut Tray, _| t.hub.act(act())), ..Default::default() }.into()
        };
        let mut m = vec![item("Open Pairova", Box::new(|| Act::OpenWindow)), ksni::MenuItem::Separator];
        for d in self.devices.iter().filter(|d| d.online) {
            let (a, b, c) = (d.id.clone(), d.id.clone(), d.id.clone());
            let mut sub = vec![
                item("Send files", Box::new(move || Act::PickFiles(a.clone()))),
                item("Send clipboard", Box::new(move || Act::SendClipboard(Some(b.clone())))),
            ];
            if d.phone {
                sub.push(item("Control phone", Box::new(move || Act::ViewScreen(c.clone()))));
            }
            m.push(Submenu { label: d.name.replace('_', "__"), submenu: sub, ..Default::default() }.into());
        }
        if self.devices.iter().any(|d| d.online) {
            m.push(ksni::MenuItem::Separator);
        }
        m.push(item("Quit", Box::new(|| Act::Quit)));
        m
    }
}

#[derive(Clone)]
pub struct Sys {
    bus: Option<Connection>,
    tray: Option<ksni::Handle<Tray>>,
    clip: Arc<clipboard::Clipboard>,
    note_tx: tokio::sync::mpsc::Sender<Note>,
    input: tokio::sync::mpsc::Sender<Value>,
}

enum Note {
    Show { key: String, title: String, body: String, actions: Vec<String> },
    Close(String),
}

const NOTIFY: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";

impl Sys {
    pub async fn start(hub: Hub) -> Self {
        // A program that hangs must not take us with it, so no call waits longer than this.
        let bus = zbus::connection::Builder::session().method_timeout(std::time::Duration::from_secs(3)).build().await.ok();
        let tray = Tray { hub: hub.clone(), devices: vec![] }.assume_sni_available(true).spawn().await.ok();
        let clip = Arc::new(clipboard::Clipboard::start(hub.clone()));
        // Our notification key to the number the desktop gave it.
        let notes: Arc<Mutex<HashMap<String, u32>>> = Default::default();
        let (note_tx, note_rx) = tokio::sync::mpsc::channel(64);
        if let Some(b) = &bus {
            tokio::spawn(note_worker(b.clone(), notes.clone(), note_rx));
            tokio::spawn(note_events(b.clone(), notes.clone(), hub.clone()));
            tokio::spawn(media::watch(b.clone(), hub));
        }
        // Input runs on its own, because the permission prompt can stay open for a while.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(256);
        let b = bus.clone();
        tokio::spawn(async move {
            let mut i = input::Input::default();
            while let Some(m) = rx.recv().await {
                i.handle(b.as_ref(), &m).await;
            }
        });
        Sys { bus, tray, clip, note_tx, input: tx }
    }

    pub async fn stop(&self) {
        if let Some(t) = &self.tray {
            t.shutdown().await;
        }
        ring(false);
    }

    pub async fn tray(&self, devices: &[Dev]) {
        if let Some(t) = &self.tray {
            let d = devices.to_vec();
            t.update(move |t| t.devices = d).await;
        }
    }

    pub fn watch_clipboard(&self, on: bool) {
        self.clip.watch(on);
    }
    pub fn set_clipboard(&self, text: String) {
        self.clip.set(text);
    }
    pub async fn get_clipboard(&self) -> Option<String> {
        let c = self.clip.clone();
        tokio::task::spawn_blocking(move || c.get()).await.ok().flatten()
    }

    pub async fn note(&self, key: &str, title: &str, body: &str, actions: &[(&str, &str)]) {
        let mut acts: Vec<String> = vec!["default".into(), "Open".into()];
        for (id, label) in actions {
            acts.extend([id.to_string(), label.to_string()]);
        }
        // Bodies may contain markup, and this text comes from other devices.
        let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let _ = self.note_tx.try_send(Note::Show { key: key.into(), title: title.into(), body, actions: acts });
    }

    pub async fn close_note(&self, key: &str) {
        let _ = self.note_tx.try_send(Note::Close(key.into()));
    }

    pub async fn media(&self) -> Value {
        match &self.bus {
            Some(b) => media::state(b).await,
            None => json!({"players": []}),
        }
    }
    pub async fn media_do(&self, player: &str, act: &str) {
        if let Some(b) = &self.bus {
            media::act(b, player, act).await;
        }
    }
    pub async fn set_volume(&self, level: u32) {
        media::set_volume(level).await;
    }

    pub async fn input(&self, body: &Value) {
        let _ = self.input.try_send(body.clone());
    }

    /// Join the Wi-Fi Direct group a phone is hosting, through NetworkManager.
    pub async fn join_direct(&self, ssid: &str, pass: &str) -> Result<(), String> {
        let (ssid, pass) = (ssid.to_string(), pass.to_string());
        tokio::task::spawn_blocking(move || {
            let nm = |args: &[&str]| -> Result<(), String> {
                let o = Process::new("nmcli").args(args).stdin(Stdio::null()).output().map_err(|_| "NetworkManager is not installed".to_string())?;
                if o.status.success() {
                    Ok(())
                } else {
                    Err(String::from_utf8_lossy(&o.stderr).trim().trim_start_matches("Error: ").to_string())
                }
            };
            let _ = nm(&["connection", "delete", "id", "Pairova Direct"]);
            // Group networks need a scan before they can be joined.
            let _ = nm(&["device", "wifi", "rescan", "ssid", &ssid]);
            nm(&[
                "connection", "add", "type", "wifi", "con-name", "Pairova Direct", "autoconnect", "no", "save", "no", "ssid", &ssid,
                "wifi-sec.key-mgmt", "wpa-psk", "wifi-sec.psk", &pass, "ipv4.never-default", "yes", "ipv6.method", "disabled",
            ])?;
            let mut last = String::new();
            for _ in 0..3 {
                match nm(&["--wait", "15", "connection", "up", "id", "Pairova Direct"]) {
                    Ok(()) => return Ok(()),
                    Err(e) => last = e,
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(last)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

/// Talks to the notification service, in order and off the main loop.
async fn note_worker(bus: Connection, notes: Arc<Mutex<HashMap<String, u32>>>, mut rx: tokio::sync::mpsc::Receiver<Note>) {
    while let Some(n) = rx.recv().await {
        match n {
            Note::Show { key, title, body, actions } => {
                let old = notes.lock().unwrap().get(&key).copied().unwrap_or(0);
                let hints = HashMap::from([("desktop-entry", Variant::from("pairova"))]);
                let args = ("Pairova", old, "pairova", title, body, actions, hints, -1i32);
                if let Ok(m) = bus.call_method(Some(NOTIFY), NOTIFY_PATH, Some(NOTIFY), "Notify", &args).await {
                    if let Ok(n) = m.body().deserialize::<u32>() {
                        notes.lock().unwrap().insert(key, n);
                    }
                }
            }
            Note::Close(key) => {
                let n = notes.lock().unwrap().remove(&key);
                if let Some(n) = n {
                    let _ = bus.call_method(Some(NOTIFY), NOTIFY_PATH, Some(NOTIFY), "CloseNotification", &(n,)).await;
                }
            }
        }
    }
}

/// Report clicks and dismissals of our notifications.
async fn note_events(bus: Connection, notes: Arc<Mutex<HashMap<String, u32>>>, hub: Hub) {
    let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(NOTIFY).path(NOTIFY_PATH).build();
    let Ok(rule) = rule else { return };
    let Ok(mut s) = MessageStream::for_match_rule(rule, &bus, None).await else { return };
    while let Some(Ok(m)) = s.next().await {
        let member = m.header().member().map(|m| m.to_string()).unwrap_or_default();
        let find = |n: u32| notes.lock().unwrap().iter().find(|(_, v)| **v == n).map(|(k, _)| k.clone());
        match member.as_str() {
            "ActionInvoked" => {
                if let Ok((n, a)) = m.body().deserialize::<(u32, String)>() {
                    if let Some(k) = find(n) {
                        hub.act(Act::NoteClicked(k, a));
                    }
                }
            }
            "NotificationClosed" => {
                if let Ok((n, why)) = m.body().deserialize::<(u32, u32)>() {
                    if let Some(k) = find(n) {
                        notes.lock().unwrap().remove(&k);
                        if why == 2 {
                            hub.act(Act::NoteClosed(k)); // closed by the user, not by a timeout
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
