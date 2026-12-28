use super::{MAX, OURS, SECRET};
use crate::daemon::{Act, Hub};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use x11rb::{
    connection::{Connection, RequestConnection as _},
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::*,
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie { CLIPBOARD, UTF8_STRING, TARGETS, INCR, PAIROVA_DATA, PAIROVA_TARGETS, SECRET: SECRET.as_bytes(), OURS: OURS.as_bytes(), }
}

struct Shared {
    conn: RustConnection,
    win: Window,
    a: Atoms,
    on: AtomicBool,
    text: Mutex<String>,
    /// Someone is waiting in `get`.
    ask: Mutex<Option<mpsc::Sender<Option<String>>>>,
}

pub struct X(Arc<Shared>);

impl X {
    pub fn start(hub: Hub) -> Option<Self> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let a = Atoms::new(&conn).ok()?.reply().ok()?;
        let win = conn.generate_id().ok()?;
        conn.create_window(COPY_DEPTH_FROM_PARENT, win, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).ok()?;
        conn.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        conn.xfixes_select_selection_input(win, a.CLIPBOARD, SelectionEventMask::SET_SELECTION_OWNER).ok()?;
        conn.flush().ok()?;
        let s = Arc::new(Shared { conn, win, a, on: AtomicBool::new(false), text: Mutex::default(), ask: Mutex::default() });
        let me = s.clone();
        std::thread::Builder::new()
            .name("clipboard".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                while let Ok(e) = me.conn.wait_for_event() {
                    let _ = me.on_event(e, &hub);
                    let _ = me.conn.flush();
                }
            })
            .ok()?;
        Some(X(s))
    }

    pub fn watch(&self, on: bool) {
        self.0.on.store(on, Relaxed);
    }

    pub fn set(&self, text: String) {
        *self.0.text.lock().unwrap() = text;
        let _ = self.0.conn.set_selection_owner(self.0.win, self.0.a.CLIPBOARD, CURRENT_TIME);
        let _ = self.0.conn.flush();
    }

    pub fn get(&self) -> Option<String> {
        let s = &self.0;
        if s.conn.get_selection_owner(s.a.CLIPBOARD).ok()?.reply().ok()?.owner == s.win {
            return Some(s.text.lock().unwrap().clone());
        }
        let (tx, rx) = mpsc::channel();
        *s.ask.lock().unwrap() = Some(tx);
        s.request().ok()?;
        s.conn.flush().ok()?;
        rx.recv_timeout(Duration::from_secs(3)).ok()?
    }
}

type R = Result<(), x11rb::errors::ReplyError>;

impl Shared {
    /// Ask what formats there are first, to respect password managers.
    fn request(&self) -> R {
        self.conn.convert_selection(self.win, self.a.CLIPBOARD, self.a.TARGETS, self.a.PAIROVA_TARGETS, CURRENT_TIME)?;
        Ok(())
    }

    fn done(&self, text: Option<String>, hub: &Hub) {
        if let Some(tx) = self.ask.lock().unwrap().take() {
            let _ = tx.send(text);
        } else if let (Some(t), true) = (text, self.on.load(Relaxed)) {
            hub.act(Act::Clipboard(t));
        }
    }

    fn on_event(&self, e: Event, hub: &Hub) -> R {
        let a = &self.a;
        match e {
            Event::XfixesSelectionNotify(n) if n.owner != self.win && n.owner != 0 && self.on.load(Relaxed) => self.request()?,
            Event::SelectionNotify(n) if n.property == x11rb::NONE => self.done(None, hub),
            Event::SelectionNotify(n) if n.target == a.TARGETS => {
                let p = self.conn.get_property(true, self.win, a.PAIROVA_TARGETS, AtomEnum::ANY, 0, 1024)?.reply()?;
                let list: Vec<Atom> = p.value32().map(|v| v.collect()).unwrap_or_default();
                if list.contains(&a.SECRET) || list.contains(&a.OURS) || !list.contains(&a.UTF8_STRING) {
                    self.done(None, hub);
                } else {
                    self.conn.convert_selection(self.win, a.CLIPBOARD, a.UTF8_STRING, a.PAIROVA_DATA, CURRENT_TIME)?;
                }
            }
            Event::SelectionNotify(n) if n.target == a.UTF8_STRING => {
                let p = self.conn.get_property(true, self.win, a.PAIROVA_DATA, AtomEnum::ANY, 0, (MAX / 4) as u32)?.reply()?;
                // Very large text arrives in pieces (INCR). Skip it rather than send a fragment.
                let ok = p.type_ != a.INCR && p.bytes_after == 0 && !p.value.is_empty();
                self.done(ok.then(|| String::from_utf8_lossy(&p.value).into_owned()), hub);
            }
            Event::SelectionRequest(r) => {
                let prop = if r.property == x11rb::NONE { r.target } else { r.property };
                let mut given = prop;
                if r.target == a.TARGETS {
                    let t = [a.TARGETS, a.UTF8_STRING, AtomEnum::STRING.into(), a.OURS];
                    self.conn.change_property32(PropMode::REPLACE, r.requestor, prop, AtomEnum::ATOM, &t)?;
                } else if r.target == a.UTF8_STRING || r.target == u32::from(AtomEnum::STRING) {
                    let t = self.text.lock().unwrap().clone();
                    if t.len() < self.conn.maximum_request_bytes() - 64 {
                        self.conn.change_property8(PropMode::REPLACE, r.requestor, prop, r.target, t.as_bytes())?;
                    } else {
                        given = x11rb::NONE;
                    }
                } else {
                    given = x11rb::NONE;
                }
                let reply = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property: given,
                };
                self.conn.send_event(false, r.requestor, EventMask::NO_EVENT, reply)?;
            }
            _ => {}
        }
        Ok(())
    }
}
