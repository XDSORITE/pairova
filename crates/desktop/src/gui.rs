//! The window. A separate short-lived process, so closing it gives all its memory back.

use crate::{decoder_dir, human, ipc};
use pairova_video::codec;
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

slint::include_modules!();

#[derive(Default)]
struct Model {
    state: Value,
    transfers: Vec<Value>,
    asking: Vec<String>,
    notes: HashMap<String, Vec<Value>>,
    info: HashMap<(String, String), Value>,
    send: Vec<String>,
    client: Option<Rc<ipc::Client>>,
    toast: slint::Timer,
}

thread_local!(static M: RefCell<Model> = RefCell::default());

fn s(v: &Value) -> SharedString {
    v.as_str().unwrap_or("").into()
}

fn send(v: Value) {
    let c = M.with_borrow(|m| m.client.clone());
    if let Some(c) = c {
        c.send(v);
    }
}

/// Call this before opening the first window.
pub fn use_light_drawing() {
    // Drawing on the CPU uses far less memory than starting a graphics driver for a small window.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        // SAFETY: nothing else is running yet.
        unsafe { std::env::set_var("SLINT_BACKEND", "winit-software") };
    }
}

pub fn run(args: Vec<String>) -> Result<(), String> {
    use_light_drawing();
    let app = App::new().map_err(|e| format!("can't open a window: {e}"))?;
    #[cfg(target_os = "linux")]
    let _ = slint::set_xdg_app_id("pairova");

    let mut pick = None;
    match args.first().map(String::as_str) {
        Some("--send") => {
            let n = args.len() - 1;
            app.set_sending(if n == 1 { file_name(&args[1]).into() } else { format!("{n} items").into() });
            M.with_borrow_mut(|m| m.send = args[1..].to_vec());
        }
        Some("--pick") => pick = args.get(1).cloned(),
        _ => {}
    }

    let w = app.as_weak();
    let client = ipc::Client::connect(move |v| {
        let _ = w.upgrade_in_event_loop(move |app| match v {
            Some(v) => on_event(&app, v),
            None => drop(slint::quit_event_loop()),
        });
    })
    .map_err(|e| e.to_string())?;
    client.send(json!({"do": "subscribe", "window": true}));
    client.send(json!({"cmd": "refresh"}));
    M.with_borrow_mut(|m| m.client = Some(Rc::new(client)));
    wire(&app);
    if let Some(id) = pick {
        app.set_picked(id.as_str().into());
        choose(id, false);
    }

    // Only while the window is open: keep the list of nearby devices fresh.
    let t = slint::Timer::default();
    t.start(slint::TimerMode::Repeated, Duration::from_secs(12), || send(json!({"cmd": "refresh"})));
    app.run().map_err(|e| e.to_string())?;
    M.with_borrow_mut(|m| m.client = None);
    Ok(())
}

fn file_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.into())
}

fn toast(app: &App, text: &str) {
    app.set_toast(text.into());
    let w = app.as_weak();
    M.with_borrow(|m| {
        m.toast.start(slint::TimerMode::SingleShot, Duration::from_secs(6), move || {
            if let Some(a) = w.upgrade() {
                a.set_toast("".into());
            }
        })
    });
}

fn on_event(app: &App, v: Value) {
    match v["ev"].as_str().unwrap_or("") {
        "state" => {
            M.with_borrow_mut(|m| {
                m.transfers = v["transfers"].as_array().cloned().unwrap_or_default();
                m.state = v;
            });
        }
        "transfer" => M.with_borrow_mut(|m| {
            match m.transfers.iter_mut().find(|t| t["xfer"] == v["xfer"]) {
                Some(t) => *t = v,
                None => m.transfers.push(v),
            }
        }),
        "offer" => M.with_borrow_mut(|m| m.asking.push(v["xfer"].as_str().unwrap_or("").into())),
        "app" => {
            let (id, b) = (v["id"].as_str().unwrap_or("").to_string(), v["body"].clone());
            M.with_borrow_mut(|m| match (b["k"].as_str().unwrap_or(""), b["op"].as_str().unwrap_or("")) {
                ("notify", op) => {
                    let n = m.notes.entry(id).or_default();
                    n.retain(|x| x["key"] != b["key"]);
                    if op == "post" {
                        n.insert(0, b);
                    }
                }
                (k, _) => {
                    m.info.insert((id, k.into()), b);
                }
            });
        }
        "disconnected" => M.with_borrow_mut(|m| {
            let id = v["id"].as_str().unwrap_or("").to_string();
            m.notes.remove(&id);
            m.info.retain(|k, _| k.0 != id);
        }),
        "pair_code" => {
            app.set_pair_id(s(&v["id"]));
            app.set_pair_name(s(&v["name"]));
            app.set_pair_code(s(&v["code"]));
            app.set_pair_waiting(false);
            raise(app);
        }
        "pair_done" => {
            if app.get_pair_id() == s(&v["id"]) {
                app.set_pair_code("".into());
            }
            let name = v["name"].as_str().unwrap_or("");
            if v["ok"] == true {
                app.set_settings(false);
                app.set_picked(s(&v["id"]));
                toast(app, &format!("Paired with {name}"));
            } else {
                toast(app, &format!("Not paired with {name}"));
            }
        }
        "raise" => raise(app),
        "error" => toast(app, v["text"].as_str().unwrap_or("")),
        _ => return,
    }
    render(app);
}

fn raise(app: &App) {
    app.window().set_minimized(false);
    let _ = app.show();
}

/// Reuse the model when the row count is unchanged so buttons do not lose hover and focus.
fn fill<T: Clone + 'static>(old: ModelRc<T>, new: Vec<T>) -> ModelRc<T> {
    use slint::Model;
    if old.row_count() == new.len() && !new.is_empty() {
        for (i, v) in new.into_iter().enumerate() {
            old.set_row_data(i, v);
        }
        return old;
    }
    ModelRc::new(VecModel::from(new))
}

fn render(app: &App) {
    M.with_borrow(|m| {
        let list = m.state["devices"].as_array().cloned().unwrap_or_default();
        let devs: Vec<Device> = list
            .iter()
            .map(|d| {
                let id = d["id"].as_str().unwrap_or("").to_string();
                let (paired, online) = (d["paired"] == true, d["online"] == true);
                let status = if !paired {
                    "Ready to pair".to_string()
                } else if !online {
                    "Offline".into()
                } else {
                    match m.info.get(&(id.clone(), "battery".into())) {
                        Some(b) => format!("Connected, battery {}%{}", b["level"], if b["charging"] == true { " charging" } else { "" }),
                        None => "Connected".into(),
                    }
                };
                Device { id: id.into(), name: s(&d["name"]), kind: s(&d["kind"]), paired, online, status: status.into() }
            })
            .collect();
        if !devs.iter().any(|d| d.id == app.get_picked()) {
            app.set_picked(devs.first().map(|d| d.id.clone()).unwrap_or_default());
        }
        let id = app.get_picked();
        app.set_device(devs.iter().find(|d| d.id == id).cloned().unwrap_or_default());
        app.set_devices(fill(app.get_devices(), devs));

        let transfers: Vec<Transfer> = m.transfers.iter().rev().filter(|t| t["id"] == id.as_str()).take(12).map(|t| transfer(t, &m.asking)).collect();
        app.set_transfers(fill(app.get_transfers(), transfers));
        let notes = m.notes.get(id.as_str()).map(|n| n.iter().map(|n| Note { key: s(&n["key"]), app: s(&n["app"]), title: s(&n["title"]), text: s(&n["text"]) }).collect()).unwrap_or_default();
        app.set_notes(fill(app.get_notes(), notes));
        let media = m.info.get(&(id.to_string(), "media".into())).cloned().unwrap_or_default();
        let players = media["players"].as_array().into_iter().flatten().map(|p| Player { id: s(&p["id"]), name: s(&p["name"]), title: s(&p["title"]), artist: s(&p["artist"]), playing: p["playing"] == true }).collect();
        app.set_players(fill(app.get_players(), players));
        app.set_volume(media["volume"].as_f64().unwrap_or(-1.0) as f32);

        let p = &m.state["settings"];
        let on = |k: &str| p[k] == true;
        app.set_prefs(Prefs {
            clipboard: on("clipboard"),
            auto_accept: on("auto_accept"),
            notifications: on("notifications"),
            media: on("media"),
            remote_input: on("remote_input"),
            file_menu: on("file_menu"),
            download_dir: s(&p["download_dir"]),
        });
        if app.get_my_name() != s(&m.state["name"]) {
            app.set_my_name(s(&m.state["name"]));
        }
        app.set_my_addrs(s(&m.state["addrs"]));
    });
}

fn transfer(t: &Value, asking: &[String]) -> Transfer {
    let n = |k: &str| t[k].as_u64().unwrap_or(0);
    let (done, total, rate) = (n("done"), n("total"), n("rate"));
    let status = t["status"].as_str().unwrap_or("");
    let out = t["outgoing"] == true;
    let asking = status == "waiting" && !out && asking.iter().any(|x| t["xfer"] == x.as_str());
    let detail = match status {
        "waiting" if asking => human(total),
        "waiting" => "Waiting for the other device".into(),
        "active" => {
            let left = if rate > 0 { format!(", {} left", time((total.saturating_sub(done)) / rate)) } else { String::new() };
            format!("{} of {} over {}, {}/s{left}", human(done), human(total), t["route"].as_str().unwrap_or(""), human(rate))
        }
        "done" => format!("{} {}", if out { "Sent" } else { "Received" }, human(total)),
        "cancelled" if t["error"] == "" => "Cancelled".into(),
        _ => t["error"].as_str().unwrap_or("").to_string(),
    };
    Transfer {
        xfer: s(&t["xfer"]),
        title: s(&t["label"]),
        detail: detail.into(),
        progress: if total == 0 { 0.0 } else { (done as f64 / total as f64) as f32 },
        busy: matches!(status, "waiting" | "active"),
        asking,
        failed: status == "failed",
        path: s(&t["path"]),
    }
}

fn time(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// Open the system file picker without freezing the window.
fn choose(id: String, folder: bool) {
    std::thread::spawn(move || {
        let d = rfd::FileDialog::new().set_title(if folder { "Choose folders to send" } else { "Choose files to send" });
        let picked = if folder { d.pick_folders() } else { d.pick_files() };
        let paths: Vec<String> = picked.into_iter().flatten().map(|p| p.to_string_lossy().into_owned()).collect();
        if !paths.is_empty() {
            let _ = slint::invoke_from_event_loop(move || send(json!({"do": "send", "id": id, "paths": paths})));
        }
    });
}

fn wire(app: &App) {
    let w = app.as_weak();
    let with = move |f: fn(&App, SharedString)| {
        let w: Weak<App> = w.clone();
        move |x: SharedString| {
            if let Some(a) = w.upgrade() {
                f(&a, x);
            }
        }
    };
    app.on_pick(with(|a, id| {
        a.set_picked(id);
        render(a);
    }));
    app.on_pair(|id| send(json!({"cmd": "pair", "id": id.as_str()})));
    app.on_unpair(|id| send(json!({"cmd": "unpair", "id": id.as_str()})));
    app.on_send_files(|id| choose(id.into(), false));
    app.on_send_folder(|id| choose(id.into(), true));
    app.on_send_clip(with(|a, id| {
        send(json!({"do": "clip", "id": id.as_str()}));
        toast(a, "Clipboard sent");
    }));
    app.on_ring(|id| send(json!({"cmd": "app", "id": id.as_str(), "body": {"k": "ring", "on": true}})));
    app.on_screen(|id| drop(ipc::spawn_self(&["screen", id.as_str()])));
    app.on_join(with(|a, id| {
        send(json!({"cmd": "direct", "id": id.as_str()}));
        toast(a, "Joining. Turn on Direct link in Pairova on the phone first.");
    }));
    app.on_answer(|x, yes| send(json!({"cmd": "answer", "xfer": x.as_str(), "accept": yes})));
    app.on_cancel(|x| send(json!({"cmd": "cancel", "xfer": x.as_str()})));
    app.on_show(|p| send(json!({"do": "show", "path": p.as_str()})));
    app.on_dismiss(with(|a, k| send(json!({"do": "dismiss", "id": a.get_picked().as_str(), "key": k.as_str()}))));
    app.on_rename(|n| send(json!({"cmd": "rename", "name": n.as_str()})));
    app.on_connect(|n| send(json!({"cmd": "connect", "addr": n.as_str()})));
    app.on_refresh(|| send(json!({"cmd": "refresh"})));
    let w = app.as_weak();
    app.on_media(move |p, act| {
        if let Some(a) = w.upgrade() {
            send(json!({"cmd": "app", "id": a.get_picked().as_str(), "body": {"k": "media", "op": "cmd", "player": p.as_str(), "act": act.as_str()}}));
        }
    });
    let w = app.as_weak();
    app.on_set_volume(move |v| {
        if let Some(a) = w.upgrade() {
            send(json!({"cmd": "app", "id": a.get_picked().as_str(), "body": {"k": "media", "op": "volume", "level": v.round() as u32}}));
        }
    });
    let w = app.as_weak();
    app.on_pair_answer(move |yes| {
        let Some(a) = w.upgrade() else { return };
        send(json!({"cmd": "pair_answer", "id": a.get_pair_id().as_str(), "accept": yes}));
        if yes {
            a.set_pair_waiting(true);
        } else {
            a.set_pair_code("".into());
        }
    });
    app.set_credit(codec::CREDIT.into());
    app.set_licence(licence().into());
    app.set_decoder_needed(codec::needed());
    let look = with(|a, _| a.set_decoder(codec::installed(&decoder_dir())));
    app.on_look_for_decoder(move || look("".into()));
    let remove = with(|a, _| {
        if let Err(e) = codec::remove(&decoder_dir()) {
            toast(a, &e);
        }
        a.set_decoder(codec::installed(&decoder_dir()));
    });
    app.on_remove_decoder(move || remove("".into()));
    let w = app.as_weak();
    app.on_send_to(move |id| {
        let paths = M.with_borrow_mut(|m| std::mem::take(&mut m.send));
        send(json!({"do": "send", "id": id.as_str(), "paths": paths}));
        if let Some(a) = w.upgrade() {
            a.set_sending("".into());
            a.set_picked(id);
            render(&a);
        }
    });
    let set = |k: String, v: Value| {
        let mut p = M.with_borrow(|m| m.state["settings"].clone());
        p[k.as_str()] = v;
        send(json!({"cmd": "settings", "settings": p}));
    };
    app.on_set_pref(move |k, v| set(k.into(), v.into()));
    app.on_choose_dir(move || {
        std::thread::spawn(move || {
            if let Some(p) = rfd::FileDialog::new().set_title("Save received files in").pick_folder() {
                let p = p.to_string_lossy().into_owned();
                let _ = slint::invoke_from_event_loop(move || set("download_dir".into(), p.into()));
            }
        });
    });
}

/// What NOTICE says about the decoder, with all of Cisco's text.
fn licence() -> String {
    let all = include_str!("../../../NOTICE").replace('\r', "");
    all.split_once("Software that Pairova can download").map(|(_, t)| t.trim().to_string()).unwrap_or(all)
}

#[cfg(test)]
mod tests {
    /// Cisco's conditions, among them that all of its text can be read here.
    #[test]
    fn the_licence_is_complete() {
        let t = super::licence();
        assert!(t.starts_with("To show a phone's screen"));
        for part in ["BSD License", "LICENSED UNDER THE AVC PATENT PORTFOLIO LICENSE", "1. The Cisco-provided", "2. The end user", "3. Third party", "4.  Any third-party", pairova_video::codec::CREDIT] {
            assert!(t.contains(part), "{part}");
        }
        assert!(t.ends_with("v1.0"));
    }
}
