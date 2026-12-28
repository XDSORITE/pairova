use super::{MAX, OURS, SECRET, TEXT};
use crate::daemon::{Act, Hub};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, FromRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use wayland_client::{
    event_created_child,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_registry, wl_seat},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::ext::data_control::v1::client as ext;
use wayland_protocols_wlr::data_control::v1::client as wlr;

/// The mime types of an offer, collected before the offer becomes the selection.
type Mimes = Mutex<Vec<String>>;

struct Shared {
    on: AtomicBool,
    current: Mutex<Option<Offer>>,
}

struct App {
    hub: Hub,
    shared: Arc<Shared>,
    conn: Connection,
}

enum Manager {
    Ext(ext::ext_data_control_manager_v1::ExtDataControlManagerV1, ext::ext_data_control_device_v1::ExtDataControlDeviceV1),
    Wlr(wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, wlr::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1),
}

#[derive(Clone)]
enum Offer {
    Ext(ext::ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}

impl Offer {
    fn mimes(&self) -> Vec<String> {
        match self {
            Self::Ext(o) => wayland_client::Proxy::data::<Mimes>(o).map(|m| m.lock().unwrap().clone()),
            Self::Wlr(o) => wayland_client::Proxy::data::<Mimes>(o).map(|m| m.lock().unwrap().clone()),
        }
        .unwrap_or_default()
    }
    fn destroy(&self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
    fn read(&self, conn: &Connection, own: bool) -> Option<String> {
        let mimes = self.mimes();
        if mimes.iter().any(|m| m == SECRET) || (!own && mimes.iter().any(|m| m == OURS)) {
            return None;
        }
        let mime = TEXT.iter().find(|t| mimes.iter().any(|m| m.eq_ignore_ascii_case(t)))?.to_string();
        let mut fds = [0; 2];
        // SAFETY: pipe2 fills both descriptors on success and we take ownership once.
        let (r, w) = unsafe {
            if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
                return None;
            }
            (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
        };
        match self {
            Self::Ext(o) => o.receive(mime, w.as_fd()),
            Self::Wlr(o) => o.receive(mime, w.as_fd()),
        }
        conn.flush().ok()?;
        drop(w);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let ok = File::from(r).take(MAX as u64 + 1).read_to_end(&mut b).is_ok();
            let _ = tx.send(ok.then_some(b));
        });
        // A frozen program must not take us down with it.
        let b = rx.recv_timeout(Duration::from_secs(3)).ok()??;
        (b.len() <= MAX && !b.is_empty()).then(|| String::from_utf8_lossy(&b).into_owned())
    }
}

pub struct Wl {
    conn: Connection,
    qh: QueueHandle<App>,
    manager: Manager,
    shared: Arc<Shared>,
}

impl Wl {
    pub fn start(hub: Hub) -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn).ok()?;
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).ok()?;
        let manager = if let Ok(m) = globals.bind::<ext::ext_data_control_manager_v1::ExtDataControlManagerV1, _, _>(&qh, 1..=1, ()) {
            let d = m.get_data_device(&seat, &qh, ());
            Manager::Ext(m, d)
        } else {
            let m: wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 = globals.bind(&qh, 1..=2, ()).ok()?;
            let d = m.get_data_device(&seat, &qh, ());
            Manager::Wlr(m, d)
        };
        let shared = Arc::new(Shared { on: AtomicBool::new(false), current: Mutex::new(None) });
        let mut app = App { hub, shared: shared.clone(), conn: conn.clone() };
        // Learn the current contents before reporting changes, so starting up sends nothing.
        queue.roundtrip(&mut app).ok()?;
        std::thread::Builder::new()
            .name("clipboard".into())
            .stack_size(256 * 1024)
            .spawn(move || while queue.blocking_dispatch(&mut app).is_ok() {})
            .ok()?;
        Some(Self { conn, qh, manager, shared })
    }

    pub fn watch(&self, on: bool) {
        self.shared.on.store(on, Relaxed);
    }

    pub fn set(&self, text: String) {
        let text = Arc::new(text);
        match &self.manager {
            Manager::Ext(m, d) => {
                let s = m.create_data_source(&self.qh, text);
                TEXT.iter().for_each(|t| s.offer(t.to_string()));
                s.offer(OURS.into());
                d.set_selection(Some(&s));
            }
            Manager::Wlr(m, d) => {
                let s = m.create_data_source(&self.qh, text);
                TEXT.iter().for_each(|t| s.offer(t.to_string()));
                s.offer(OURS.into());
                d.set_selection(Some(&s));
            }
        }
        let _ = self.conn.flush();
    }

    pub fn get(&self) -> Option<String> {
        let o = self.shared.current.lock().unwrap().clone();
        o?.read(&self.conn, true)
    }
}

impl App {
    fn selection(&mut self, new: Option<Offer>) {
        let old = std::mem::replace(&mut *self.shared.current.lock().unwrap(), new.clone());
        if let Some(o) = old {
            o.destroy();
        }
        if let (Some(o), true) = (new, self.shared.on.load(Relaxed)) {
            let (hub, conn) = (self.hub.clone(), self.conn.clone());
            std::thread::spawn(move || {
                if let Some(t) = o.read(&conn, false) {
                    hub.act(Act::Clipboard(t));
                }
            });
        }
    }
}

fn serve(fd: OwnedFd, text: &Arc<String>) {
    let text = text.clone();
    // The reader may be slow or stuck, so never write from the event thread.
    std::thread::spawn(move || drop(File::from(fd).write_all(text.as_bytes())));
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

macro_rules! data_control {
    ($variant:ident, $root:ident, $m:ident::$M:ident, $d:ident::$D:ident, $o:ident::$O:ident, $s:ident::$S:ident) => {
        impl Dispatch<$root::$m::$M, ()> for App {
            fn event(_: &mut Self, _: &$root::$m::$M, _: $root::$m::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
        impl Dispatch<$root::$d::$D, ()> for App {
            fn event(app: &mut Self, _: &$root::$d::$D, e: $root::$d::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                match e {
                    $root::$d::Event::Selection { id } => app.selection(id.map(Offer::$variant)),
                    $root::$d::Event::PrimarySelection { id: Some(o) } => o.destroy(),
                    _ => {}
                }
            }
            event_created_child!(App, $root::$d::$D, [
                $root::$d::EVT_DATA_OFFER_OPCODE => ($root::$o::$O, Mimes::default()),
            ]);
        }
        impl Dispatch<$root::$o::$O, Mimes> for App {
            fn event(_: &mut Self, _: &$root::$o::$O, e: $root::$o::Event, mimes: &Mimes, _: &Connection, _: &QueueHandle<Self>) {
                if let $root::$o::Event::Offer { mime_type } = e {
                    mimes.lock().unwrap().push(mime_type);
                }
            }
        }
        impl Dispatch<$root::$s::$S, Arc<String>> for App {
            fn event(_: &mut Self, s: &$root::$s::$S, e: $root::$s::Event, text: &Arc<String>, _: &Connection, _: &QueueHandle<Self>) {
                match e {
                    $root::$s::Event::Send { fd, .. } => serve(fd, text),
                    $root::$s::Event::Cancelled => s.destroy(),
                    _ => {}
                }
            }
        }
    };
}

data_control!(
    Ext, ext,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1
);
data_control!(
    Wlr, wlr,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1
);
