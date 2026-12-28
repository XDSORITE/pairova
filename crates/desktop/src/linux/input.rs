//! Pointer and keyboard control from a paired phone.
//!
//! Wayland only allows this through the desktop's RemoteDesktop portal, which asks the user once.
//! On X11 the XTEST extension does the job.

use futures_util::StreamExt;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};
use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    protocol::{
        xproto::{ConnectionExt as _, Keycode, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};
use zbus::{Connection, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

#[derive(Default)]
pub struct Input {
    back: Option<Backend>,
    /// Do not reopen the permission prompt over and over after a refusal.
    refused: Option<std::time::Instant>,
}

enum Backend {
    Portal(OwnedObjectPath),
    X { conn: RustConnection, root: u32, spare: Keycode },
}

/// Linux input event codes.
fn button(b: &str) -> i32 {
    match b {
        "right" => 0x111,
        "middle" => 0x112,
        _ => 0x110,
    }
}

fn keysym(name: &str) -> Option<u32> {
    Some(match name {
        "enter" => 0xff0d,
        "backspace" => 0xff08,
        "tab" => 0xff09,
        "escape" => 0xff1b,
        "delete" => 0xffff,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "f5" => 0xffc2,
        "f11" => 0xffc8,
        "space" => 0x20,
        "ctrl" => 0xffe3,
        "shift" => 0xffe1,
        "alt" => 0xffe9,
        "super" => 0xffeb,
        _ => return None,
    })
}

fn char_sym(c: char) -> u32 {
    match c as u32 {
        0x0a => 0xff0d,
        0x09 => 0xff09,
        n @ (0x20..=0x7e | 0xa0..=0xff) => n,
        n => 0x0100_0000 | n,
    }
}

impl Input {
    pub async fn handle(&mut self, bus: Option<&Connection>, m: &Value) {
        if self.back.is_none() {
            if self.refused.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
                return;
            }
            self.back = open(bus).await;
            if self.back.is_none() {
                self.refused = Some(std::time::Instant::now());
                return;
            }
        }
        let num = |k: &str| m[k].as_f64().unwrap_or(0.0).clamp(-2000.0, 2000.0);
        let s = |k: &str| m[k].as_str().unwrap_or("");
        let ok = match s("op") {
            "move" => self.motion(bus, num("dx"), num("dy")).await,
            "scroll" => self.scroll(bus, num("dx"), num("dy")).await,
            "click" => self.button(bus, button(s("b")), true).await && self.button(bus, button(s("b")), false).await,
            "down" => self.button(bus, button(s("b")), true).await,
            "up" => self.button(bus, button(s("b")), false).await,
            "text" => {
                let mut ok = true;
                for c in s("s").chars().take(2000) {
                    ok = ok && self.key(bus, char_sym(c), true).await && self.key(bus, char_sym(c), false).await;
                }
                ok
            }
            "key" => {
                let mut keys: Vec<u32> = m["mods"].as_array().into_iter().flatten().filter_map(|k| keysym(k.as_str()?)).collect();
                let name = s("key");
                let main = keysym(name).or_else(|| {
                    let mut c = name.chars();
                    c.next().filter(|_| c.next().is_none()).map(char_sym)
                });
                keys.extend(main);
                let mut ok = true;
                for k in &keys {
                    ok = self.key(bus, *k, true).await && ok;
                }
                for k in keys.iter().rev() {
                    ok = self.key(bus, *k, false).await && ok; // always release what was pressed
                }
                ok
            }
            _ => true,
        };
        if !ok {
            self.back = None; // the session ended, start a new one next time
        }
    }

    async fn portal<B>(bus: Option<&Connection>, method: &str, body: &B) -> bool
    where
        B: serde::Serialize + zbus::wire::DynamicType,
    {
        match bus {
            Some(b) => b.call_method(Some(DEST), PATH, Some(IFACE), method, body).await.is_ok(),
            None => false,
        }
    }

    async fn motion(&self, bus: Option<&Connection>, dx: f64, dy: f64) -> bool {
        match self.back.as_ref() {
            Some(Backend::Portal(s)) => Self::portal(bus, "NotifyPointerMotion", &(s, opts(), dx, dy)).await,
            Some(Backend::X { conn, root, .. }) => {
                let sent = conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 1, 0, *root, dx.round() as i16, dy.round() as i16, 0).is_ok();
                sent && conn.flush().is_ok()
            }
            None => false,
        }
    }

    async fn scroll(&self, bus: Option<&Connection>, dx: f64, dy: f64) -> bool {
        match self.back.as_ref() {
            Some(Backend::Portal(s)) => Self::portal(bus, "NotifyPointerAxis", &(s, opts(), dx, dy)).await,
            Some(Backend::X { conn, root, .. }) => {
                for (d, back, fwd) in [(dy, 4u8, 5u8), (dx, 6, 7)] {
                    let b = if d < 0.0 { back } else { fwd };
                    for _ in 0..(d.abs() / 15.0).ceil() as u32 {
                        let _ = conn.xtest_fake_input(BUTTON_PRESS_EVENT, b, 0, *root, 0, 0, 0);
                        let _ = conn.xtest_fake_input(BUTTON_RELEASE_EVENT, b, 0, *root, 0, 0, 0);
                    }
                }
                conn.flush().is_ok()
            }
            None => false,
        }
    }

    async fn button(&self, bus: Option<&Connection>, code: i32, down: bool) -> bool {
        match self.back.as_ref() {
            Some(Backend::Portal(s)) => Self::portal(bus, "NotifyPointerButton", &(s, opts(), code, down as u32)).await,
            Some(Backend::X { conn, root, .. }) => {
                let b = match code {
                    0x111 => 3,
                    0x112 => 2,
                    _ => 1,
                };
                let t = if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT };
                conn.xtest_fake_input(t, b, 0, *root, 0, 0, 0).is_ok() && conn.flush().is_ok()
            }
            None => false,
        }
    }

    async fn key(&self, bus: Option<&Connection>, sym: u32, down: bool) -> bool {
        match self.back.as_ref() {
            Some(Backend::Portal(s)) => Self::portal(bus, "NotifyKeyboardKeysym", &(s, opts(), sym as i32, down as u32)).await,
            Some(Backend::X { conn, root, spare }) => x_key(conn, *root, *spare, sym, down).is_some(),
            None => false,
        }
    }
}

fn opts() -> HashMap<&'static str, Variant<'static>> {
    HashMap::new()
}

/// X11 only knows key positions. Put the wanted symbol on an unused key and press that.
fn x_key(conn: &RustConnection, root: u32, spare: Keycode, sym: u32, down: bool) -> Option<()> {
    let (lo, hi) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(lo, hi - lo + 1).ok()?.reply().ok()?;
    let per = map.keysyms_per_keycode as usize;
    // Use a real key only when it needs no modifier.
    let real = map.keysyms.chunks(per).position(|k| k[0] == sym).map(|i| lo + i as u8);
    let code = real.unwrap_or(spare);
    if real.is_none() {
        conn.change_keyboard_mapping(1, spare, 2, &[sym, sym]).ok()?;
        conn.sync_now()?;
    }
    conn.xtest_fake_input(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, code, 0, root, 0, 0, 0).ok()?;
    conn.flush().ok()
}

trait SyncNow {
    fn sync_now(&self) -> Option<()>;
}
impl SyncNow for RustConnection {
    fn sync_now(&self) -> Option<()> {
        self.get_input_focus().ok()?.reply().ok().map(|_| ())
    }
}

async fn open(bus: Option<&Connection>) -> Option<Backend> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return portal_session(bus?).await.map(Backend::Portal);
    }
    let (conn, n) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[n].root;
    conn.extension_information("XTEST").ok()??;
    let (lo, hi) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(lo, hi - lo + 1).ok()?.reply().ok()?;
    let per = map.keysyms_per_keycode as usize;
    let spare = map.keysyms.chunks(per).rposition(|k| k.iter().all(|s| *s == 0)).map_or(hi, |i| lo + i as u8);
    Some(Backend::X { conn, root, spare })
}

fn token_file() -> std::path::PathBuf {
    crate::config_dir().join("input-permission")
}

async fn portal_session(bus: &Connection) -> Option<OwnedObjectPath> {
    let r = request(bus, "CreateSession", None, vec![("session_handle_token", Variant::from("pairova"))]).await?;
    let session = String::try_from(r.get("session_handle")?.try_clone().ok()?).ok()?;
    let session = OwnedObjectPath::try_from(session).ok()?;
    // Keyboard and pointer, remembered until the user revokes it.
    let mut o = vec![("types", Variant::from(3u32)), ("persist_mode", Variant::from(2u32))];
    if let Ok(t) = std::fs::read_to_string(token_file()) {
        o.push(("restore_token", Variant::from(t)));
    }
    request(bus, "SelectDevices", Some((&session, false)), o).await?;
    let r = request(bus, "Start", Some((&session, true)), vec![]).await?;
    if let Some(t) = r.get("restore_token").and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()) {
        let _ = std::fs::write(token_file(), t);
    }
    Some(session)
}

/// Portal calls answer later, through a signal on a request object.
async fn request(bus: &Connection, method: &str, session: Option<(&OwnedObjectPath, bool)>, mut o: Vec<(&'static str, Variant<'static>)>) -> Option<HashMap<String, OwnedVariant>> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let token = format!("pairova{}", N.fetch_add(1, Ordering::Relaxed));
    let me = bus.unique_name()?.trim_start_matches(':').replace('.', "_");
    let path = format!("/org/freedesktop/portal/desktop/request/{me}/{token}");
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface("org.freedesktop.portal.Request").member("Response").path(path).build().ok()?;
    let mut s = MessageStream::for_match_rule(rule, bus, None).await.ok()?;
    o.push(("handle_token", Variant::from(token)));
    let o: HashMap<&str, Variant> = o.into_iter().collect();
    match session {
        None => bus.call_method(Some(DEST), PATH, Some(IFACE), method, &(o,)).await.ok()?,
        Some((s, false)) => bus.call_method(Some(DEST), PATH, Some(IFACE), method, &(s, o)).await.ok()?,
        Some((s, true)) => bus.call_method(Some(DEST), PATH, Some(IFACE), method, &(s, "", o)).await.ok()?,
    };
    let m = tokio::time::timeout(Duration::from_secs(60), s.next()).await.ok()??.ok()?;
    let (code, r) = m.body().deserialize::<(u32, HashMap<String, OwnedVariant>)>().ok()?;
    (code == 0).then_some(r)
}
