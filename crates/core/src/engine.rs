use crate::{
    discovery::{self, Beacon},
    files::{self, Item, Sink},
    frame,
    identity::{commit, direct_credentials, hex, id_of, pair_code, random, Identity},
    net::{self, Link},
    screen,
    store::{clean_name, Paired, Store},
    tls::{self, Stream, Tls},
    transfer::{self, Fail},
    watch::Watch,
    wire::{Command, DeviceView, Event, FdItem, Kind, TransferView, Wire},
};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc, oneshot, Notify},
    task::{spawn_blocking, AbortHandle},
    time::{sleep, sleep_until, timeout},
};

const VERSION: u32 = 1;
const HELLO_WAIT: Duration = Duration::from_secs(10);
/// Bigger transfers are worth a moment of measuring when there is more than one route.
const PROBE_FROM: u64 = 64 << 20;
const PROBE_SIZE: u32 = 4 << 20;
const RESUME_WINDOW: Duration = Duration::from_secs(90);

pub struct Config {
    /// Holds the device key and settings.
    pub dir: PathBuf,
    pub downloads: PathBuf,
    pub name: String,
    pub kind: Kind,
    pub port: u16,
}

/// A running core. Dropping it shuts everything down.
#[derive(Clone)]
pub struct Handle {
    tx: mpsc::UnboundedSender<Command>,
    screen: screen::Shared,
}

impl Handle {
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }

    /// Phone: let this device open one link to our screen. Replaces an earlier session.
    pub fn screen_open(&self, id: &str) {
        self.screen.open(id);
    }

    /// Phone: hand over a packet (see [`screen`](crate::screen)). Never waits. Returns 0 when queued, 1 when it
    /// was dropped and only a key frame helps, 2 while nobody is connected and 3 when the session is over.
    pub fn screen_push(&self, kind: u8, key: bool, ms: u32, data: &[u8]) -> u8 {
        self.screen.push(kind, key, ms, data)
    }

    /// Phone: end the session and its link.
    pub fn screen_close(&self) {
        self.screen.close();
    }

    /// Computer: connect to the screen of a phone that said "started". Yields the raw bytes of its packets,
    /// cut anywhere, and ends with the session. Dropping the receiver ends the session.
    pub fn screen_view(&self, id: &str) -> mpsc::Receiver<Vec<u8>> {
        let (to, rx) = mpsc::channel(2);
        self.send(Command::ScreenView { id: id.into(), to });
        rx
    }
}

type Emit = Box<dyn Fn(Event) + Send + Sync>;

pub fn start(cfg: Config, emit: impl Fn(Event) + Send + Sync + 'static) -> io::Result<Handle> {
    std::fs::create_dir_all(&cfg.dir)?;
    let me = Identity::load_or_create(&cfg.dir)?;
    let store = Store::open(cfg.dir.join("pairova.json"), &cfg.name, &cfg.downloads.to_string_lossy())?;
    let tls = Tls::new(&me).map_err(io::Error::other)?;
    let (tx, rx) = mpsc::unbounded_channel();
    let rt = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().max_blocking_threads(8).build()?;
    let (listener, udp) = {
        let _in = rt.enter();
        (listen(cfg.port)?, discovery::open(cfg.port)?)
    };
    let port = listener.local_addr()?.port();
    let screen = screen::Shared::default();
    let core = Arc::new(Core { me, tls, kind: cfg.kind, port, emit: Box::new(emit), store: Mutex::new(store), st: Default::default(), lost: Notify::new(), screen: screen.clone() });
    std::thread::Builder::new().name("pairova-core".into()).spawn(move || {
        rt.block_on(core.run(rx, listener, udp));
        rt.shutdown_background();
    })?;
    Ok(Handle { tx, screen })
}

fn listen(port: u16) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let v6 = |port: u16| -> io::Result<TcpListener> {
        let s = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        s.set_only_v6(false)?;
        // Windows would let another program share the port with this flag, so only set it elsewhere.
        #[cfg(unix)]
        s.set_reuse_address(true)?;
        s.set_nonblocking(true)?;
        s.bind(&SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())?;
        s.listen(16)?;
        TcpListener::from_std(s.into())
    };
    let v4 = |port: u16| -> io::Result<TcpListener> {
        let l = std::net::TcpListener::bind(("0.0.0.0", port))?;
        l.set_nonblocking(true)?;
        TcpListener::from_std(l)
    };
    v6(port).or_else(|_| v4(port)).or_else(|_| v6(0)).or_else(|_| v4(0))
}

struct Core {
    me: Identity,
    tls: Tls,
    kind: Kind,
    port: u16,
    emit: Emit,
    store: Mutex<Store>,
    st: Mutex<State>,
    /// Told when a paired device drops off.
    lost: Notify,
    screen: screen::Shared,
}

#[derive(Default)]
struct State {
    seen: HashMap<String, Seen>,
    peers: HashMap<String, Peer>,
    pairing: HashMap<String, Pairing>,
    outs: HashMap<String, Out>,
    ins: HashMap<String, In>,
    /// Newest last. Finished entries stay for a while so the apps can show them.
    views: Vec<TransferView>,
    last_clip: Option<String>,
    tried: HashMap<String, Instant>,
    conns: u64,
    strangers: usize,
    ticking: bool,
    /// Discovery beacons still to send in the current burst.
    burst: u8,
}

struct Seen {
    name: String,
    kind: Kind,
    ip: IpAddr,
    port: u16,
    at: Instant,
}

struct Peer {
    tx: mpsc::UnboundedSender<Wire>,
    conn: u64,
    initiated: bool,
    since: Instant,
    name: String,
    kind: Kind,
    ip: IpAddr,
    port: u16,
    addrs: Vec<String>,
    exporter: [u8; 32],
    fp: String,
    /// The last battery and media report it got from us.
    told: HashMap<&'static str, serde_json::Value>,
}

struct Pairing {
    initiator: bool,
    mine: String,
    commit: String,
    code: Option<String>,
    yes: bool,
    their_yes: bool,
    at: Instant,
}

struct Out {
    id: String,
    items: Arc<Vec<Item>>,
    done: Arc<AtomicU64>,
    pull: Option<oneshot::Sender<Stream>>,
    task: Option<AbortHandle>,
}

struct In {
    id: String,
    sink: Arc<Sink>,
    done: Arc<AtomicU64>,
    count: u64,
    bytes: u64,
    accepted: bool,
    task: Option<AbortHandle>,
    /// Bumped on every connection so a stale timeout can tell it is stale.
    round: u64,
}

fn addr_list(addrs: &[String], extra: IpAddr, port: u16) -> Vec<SocketAddr> {
    let mut v: Vec<IpAddr> = vec![extra];
    v.extend(addrs.iter().take(16).filter_map(|a| a.parse::<IpAddr>().ok()));
    let mut out: Vec<SocketAddr> = Vec::new();
    for ip in v {
        let ip = ip.to_canonical();
        let a = SocketAddr::new(ip, port);
        if !ip.is_unspecified() && !ip.is_multicast() && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

impl Core {
    fn st(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }
    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }
    fn emit(&self, e: Event) {
        (self.emit)(e)
    }
    fn error(&self, text: impl Into<String>) {
        self.emit(Event::Error { text: text.into() });
    }
    fn is_paired(&self, id: &str) -> bool {
        self.store().get(id).is_some()
    }

    fn changed(&self) {
        let (devices, transfers) = {
            let (st, store) = (self.st(), self.store());
            let mut v: Vec<DeviceView> = store
                .paired()
                .iter()
                .map(|(id, p)| {
                    let peer = st.peers.get(id);
                    let name = peer.map_or(&p.name, |x| &x.name);
                    DeviceView {
                        id: id.clone(),
                        name: name.clone(),
                        was: if *name == p.first_name { String::new() } else { p.first_name.clone() },
                        kind: p.kind,
                        paired: true,
                        online: peer.is_some(),
                        addr: peer.map(|x| x.ip.to_string()).unwrap_or_default(),
                    }
                })
                .collect();
            for (id, s) in st.seen.iter().filter(|(id, _)| store.get(id).is_none()) {
                v.push(DeviceView {
                    id: id.clone(),
                    name: s.name.clone(),
                    kind: s.kind,
                    paired: false,
                    online: true,
                    addr: s.ip.to_string(),
                    was: String::new(),
                });
            }
            v.sort_by(|a, b| (b.paired, b.online, &a.name, &a.id).cmp(&(a.paired, a.online, &b.name, &b.id)));
            (v, st.views.clone())
        };
        let (name, settings) = {
            let s = self.store();
            (s.name().to_string(), s.settings().clone())
        };
        let mut addrs = net::interfaces().into_iter().filter(|i| i.ip.is_ipv4() && i.link > Link::Virtual).map(|i| i.ip.to_string()).collect::<Vec<_>>().join(", ");
        if self.port != crate::PORT {
            addrs += &format!(" (port {})", self.port);
        }
        self.emit(Event::State { id: self.me.id().into(), name, port: self.port, addrs, devices, transfers, settings });
    }

    // ---- main loop -------------------------------------------------------------------------

    async fn run(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<Command>, tcp: TcpListener, mut udp: UdpSocket) {
        let mobile = self.kind == Kind::Android;
        discovery::join(&udp);
        let mut nets = net::local_addrs();
        self.st().burst = 4;
        self.changed();
        let mut next_beacon = Instant::now();
        let mut watch = Watch::new();
        // The system tells us about new addresses. The slow check is only there in case it forgets.
        let every = Duration::from_secs(if watch.works() { 600 } else { 10 });
        let mut next_check = Instant::now() + every;
        let mut buf = [0u8; 1024];
        loop {
            // Android tells us about network changes, so it never needs to check.
            let wake = if mobile { next_beacon } else { next_beacon.min(next_check) };
            tokio::select! {
                c = rx.recv() => {
                    let Some(c) = c else { return };
                    if matches!(c, Command::Refresh) {
                        // Older Android ties a socket to the network it was made on, and that may be gone.
                        if mobile {
                            let port = udp.local_addr().map_or(crate::PORT, |a| a.port());
                            if let Ok(spare) = discovery::open(0) {
                                udp = spare; // lets go of the port
                                if let Ok(new) = discovery::open(port) {
                                    udp = new;
                                }
                            }
                        }
                        self.refresh(&udp);
                        nets = net::local_addrs();
                        next_beacon = Instant::now();
                    }
                    self.command(c);
                }
                Ok((s, from)) = tcp.accept() => { tokio::spawn(self.clone().inbound(s, from)); }
                // A link just broke. Look for that device now, not at the next slow beacon.
                _ = self.lost.notified() => next_beacon = next_beacon.min(Instant::now() + Duration::from_millis(500)),
                // Addresses change in bursts when a network comes up. Look once it settles.
                _ = watch.changed() => next_check = Instant::now() + Duration::from_millis(500),
                Ok((n, from)) = udp.recv_from(&mut buf) => self.beacon(&udp, &buf[..n], from).await,
                _ = sleep_until(wake.into()) => {
                    let now = Instant::now();
                    if !mobile && now >= next_check {
                        next_check = now + every;
                        let cur = net::local_addrs();
                        if cur != nets {
                            nets = cur;
                            self.refresh(&udp);
                            self.changed(); // the window shows our addresses
                            next_beacon = now;
                        }
                    }
                    if now >= next_beacon {
                        next_beacon = now + self.announce(&udp, mobile).await;
                    }
                }
            }
        }
    }

    fn refresh(&self, udp: &UdpSocket) {
        discovery::join(udp);
        let mut st = self.st();
        st.burst = 4;
        st.tried.clear();
        st.seen.retain(|_, s| s.at.elapsed() < Duration::from_secs(30));
        drop(st);
        self.tell_about_us();
    }

    /// Give connected devices our current name and addresses.
    fn tell_about_us(&self) {
        let (addrs, name) = (net::local_addrs(), self.store().name().to_string());
        for p in self.st().peers.values() {
            let _ = p.tx.send(Wire::Addrs { port: self.port, addrs: addrs.clone(), name: name.clone() });
        }
    }

    /// Returns how long to wait before the next beacon.
    async fn announce(&self, udp: &UdpSocket, mobile: bool) -> Duration {
        let (missing, burst): (Vec<IpAddr>, u8) = {
            let (mut st, store) = (self.st(), self.store());
            let burst = st.burst;
            st.burst = burst.saturating_sub(1);
            let offline = store.paired().iter().filter(|(id, _)| !st.peers.contains_key(*id));
            (offline.flat_map(|(_, p)| p.addrs.iter().filter_map(|a| a.parse().ok())).collect(), burst)
        };
        let all_here = {
            let (st, store) = (self.st(), self.store());
            store.paired().keys().all(|id| st.peers.contains_key(id))
        };
        // Nothing to look for: stay silent until something changes.
        if burst > 0 || !all_here {
            let b = self.my_beacon(true);
            discovery::announce(udp, &b, &missing).await;
        }
        match burst {
            4 => Duration::from_millis(800),
            3 => Duration::from_secs(3),
            2 => Duration::from_secs(10),
            _ if mobile => Duration::from_secs(600),
            _ => Duration::from_secs(60),
        }
    }

    fn my_beacon(&self, q: bool) -> Beacon {
        let name = self.store().name().to_string();
        Beacon { pairova: VERSION, id: self.me.id().into(), name, kind: self.kind, port: self.port, q }
    }

    async fn beacon(self: &Arc<Self>, udp: &UdpSocket, data: &[u8], from: SocketAddr) {
        let Some(b) = discovery::parse(data) else { return };
        if b.id == self.me.id() {
            return;
        }
        if b.q {
            if let Ok(d) = serde_json::to_vec(&self.my_beacon(false)) {
                let _ = udp.send_to(&d, from).await;
            }
        }
        let paired = self.is_paired(&b.id);
        let name = clean_name(&b.name);
        let (news, dial) = {
            let mut st = self.st();
            if st.seen.len() >= 64 && !st.seen.contains_key(&b.id) {
                return;
            }
            let seen = Seen { name: name.clone(), kind: b.kind, ip: from.ip(), port: b.port, at: Instant::now() };
            let old = st.seen.insert(b.id.clone(), seen);
            let news = !paired && old.is_none_or(|o| o.name != name || o.ip != from.ip());
            (news, paired && !st.peers.contains_key(&b.id))
        };
        if news {
            self.changed();
        }
        if dial {
            let me = self.clone();
            tokio::spawn(async move {
                // Both sides usually notice each other together. Let one of them go first.
                if me.me.id() > b.id.as_str() {
                    sleep(Duration::from_millis(1200)).await;
                }
                me.reconnect(&b.id, SocketAddr::new(from.ip(), b.port)).await;
            });
        }
    }

    async fn reconnect(self: Arc<Self>, id: &str, addr: SocketAddr) {
        {
            let mut st = self.st();
            if st.peers.contains_key(id) || st.tried.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                return;
            }
            st.tried.insert(id.into(), Instant::now());
        }
        let _ = self.dial_control(vec![addr], Some(id), false).await;
    }

    async fn dial_control(self: &Arc<Self>, addrs: Vec<SocketAddr>, expect: Option<&str>, pair: bool) -> Result<(), String> {
        let Some(route) = net::dial(addrs).await.into_iter().next() else {
            return Err("Couldn't reach that device. Check that both are on the same network and Pairova is open there.".into());
        };
        let ip = route.stream.peer_addr().map_err(|e| e.to_string())?.ip();
        let (s, fp) = timeout(HELLO_WAIT, self.tls.connect(route.stream))
            .await
            .map_err(|_| "The device did not answer".to_string())?
            .map_err(|e| format!("Secure connection failed: {e}"))?;
        if expect.is_some_and(|id| id != id_of(&fp)) {
            return Err("A different device answered at that address".into());
        }
        if fp == self.me.fp {
            return Err("That address is this device".into());
        }
        tokio::spawn(self.clone().control(s, fp, ip, true, pair, None));
        Ok(())
    }

    async fn inbound(self: Arc<Self>, s: TcpStream, from: SocketAddr) {
        struct Slot(Arc<Core>);
        impl Drop for Slot {
            fn drop(&mut self) {
                self.0.st().strangers -= 1;
            }
        }
        {
            let mut st = self.st();
            if st.strangers >= 16 {
                return;
            }
            st.strangers += 1;
        }
        let slot = Slot(self.clone());
        net::tune(&s);
        let Ok(Ok((mut s, fp))) = timeout(HELLO_WAIT, self.tls.accept(s)).await else { return };
        let id = id_of(&fp).to_string();
        loop {
            let Ok(Ok(first)) = timeout(HELLO_WAIT, frame::read::<_, Wire>(&mut s, frame::MAX_UNPAIRED)).await else { return };
            let trusted = self.store().get(&id).is_some_and(|p| p.fp == fp);
            match first {
                Wire::Hello { .. } => {
                    // A stranger keeps its slot for as long as it stays connected.
                    let keep = (!trusted).then_some(slot);
                    self.control(s, fp, from.ip().to_canonical(), false, false, Some(first)).await;
                    drop(keep);
                    return;
                }
                Wire::Probe { n } if trusted && n <= PROBE_SIZE => {
                    let mut left = n as usize;
                    let mut b = vec![0u8; 64 * 1024];
                    while left > 0 {
                        let want = left.min(b.len());
                        match timeout(HELLO_WAIT, s.read(&mut b[..want])).await {
                            Ok(Ok(k)) if k > 0 => left -= k,
                            _ => return,
                        }
                    }
                    if frame::write(&mut s, &Wire::Ok).await.is_err() {
                        return;
                    }
                }
                Wire::Data { xfer } if trusted => {
                    drop(slot);
                    self.data(s, id, xfer);
                    return;
                }
                Wire::Screen {} if trusted && self.store().settings().screen => {
                    drop(slot);
                    net::for_screen(s.get_ref().0.get_ref());
                    if self.screen.serve(s, &id).await {
                        self.emit(Event::ScreenGone { id });
                    }
                    return;
                }
                _ => return,
            }
        }
    }

    // ---- control link ----------------------------------------------------------------------

    async fn control(self: Arc<Self>, mut s: Stream, fp: String, ip: IpAddr, initiated: bool, pair: bool, first: Option<Wire>) {
        let id = id_of(&fp).to_string();
        let hello = {
            let store = self.store();
            Wire::Hello {
                v: VERSION,
                name: store.name().into(),
                kind: self.kind,
                port: self.port,
                addrs: net::local_addrs(),
                paired: store.get(&id).is_some(),
            }
        };
        if frame::write(&mut s, &hello).await.is_err() {
            return;
        }
        let first = match first {
            Some(f) => f,
            None => match timeout(HELLO_WAIT, frame::read(&mut s, frame::MAX_UNPAIRED)).await {
                Ok(Ok(f)) => f,
                _ => return,
            },
        };
        let Wire::Hello { v, name, kind, port, addrs, paired: they_know_us } = first else { return };
        let name = clean_name(&name);
        if v != VERSION {
            return self.error(format!("{name} runs an incompatible version of Pairova. Update both devices."));
        }
        let Ok(exporter) = tls::exporter(&s) else { return };

        // They removed us while we were away.
        if !they_know_us && self.store().remove(&id) {
            self.emit(Event::PairDone { id: id.clone(), name: name.clone(), ok: false });
        }
        let paired = self.is_paired(&id);

        let (tx, mut rx) = mpsc::unbounded_channel::<Wire>();
        let conn = {
            let mut st = self.st();
            if let Some(old) = st.peers.get(&id) {
                // Both sides dialled at once: keep the link started by the lower id, on both ends.
                let ours_wins = self.me.id() < id.as_str();
                let keep_old = old.since.elapsed() < Duration::from_secs(5) && old.initiated != initiated && old.initiated == ours_wins;
                if keep_old {
                    return;
                }
            }
            st.conns += 1;
            let conn = st.conns;
            st.seen.insert(id.clone(), Seen { name: name.clone(), kind, ip, port, at: Instant::now() });
            st.pairing.remove(&id);
            let peer = Peer {
                tx: tx.clone(),
                conn,
                initiated,
                since: Instant::now(),
                name: name.clone(),
                kind,
                ip,
                port,
                addrs: addrs.clone(),
                exporter,
                fp: fp.clone(),
                told: HashMap::new(),
            };
            st.peers.insert(id.clone(), peer);
            conn
        };
        drop(tx);
        if paired {
            self.remember(&id);
            self.emit(Event::Connected { id: id.clone(), name: name.clone() });
        }
        self.changed();
        if pair {
            self.begin_pair(&id);
        }

        let (mut rd, mut wr) = tokio::io::split(s);
        let writer = async {
            // Ends when a newer link replaces this one and drops its sender.
            while let Some(m) = rx.recv().await {
                if frame::write(&mut wr, &m).await.is_err() {
                    break;
                }
            }
            let _ = timeout(Duration::from_secs(1), wr.shutdown()).await;
        };
        let reader = async {
            loop {
                let max = || if self.is_paired(&id) { frame::MAX_PAIRED } else { frame::MAX_UNPAIRED };
                let mut read = std::pin::pin!(frame::read_limited::<_, Wire>(&mut rd, max));
                let msg = match timeout(Duration::from_secs(180), &mut read).await {
                    Ok(m) => m,
                    Err(_) if self.is_paired(&id) => read.await,
                    Err(_) => break,
                };
                match msg {
                    Ok(m) => self.on_wire(&id, m),
                    Err(e) => {
                        if std::env::var_os("PAIROVA_DEBUG").is_some() {
                            eprintln!("link to {name} ended: {e}");
                        }
                        break;
                    }
                }
            }
        };
        tokio::select! { _ = writer => {}, _ = reader => {} }

        let current = {
            let mut st = self.st();
            let current = st.peers.get(&id).is_some_and(|p| p.conn == conn);
            if current {
                st.peers.remove(&id);
                st.burst = 4;
            }
            current
        };
        if current {
            self.end_screen(&id);
            if self.st().pairing.remove(&id).is_some() {
                self.emit(Event::PairDone { id: id.clone(), name: name.clone(), ok: false });
            }
            if self.is_paired(&id) {
                self.emit(Event::Disconnected { id, name });
                self.lost.notify_one();
            }
            self.changed();
        }
    }

    fn remember(&self, id: &str) {
        let known = self.st().peers.get(id).map(|p| {
            let mut a: Vec<String> = addr_list(&p.addrs, p.ip, p.port).iter().map(|a| a.ip().to_string()).collect();
            a.truncate(8);
            (p.name.clone(), a)
        });
        if let Some((name, addrs)) = known {
            self.store().touch(id, &name, addrs);
        }
    }

    fn tell(&self, id: &str, m: Wire) -> bool {
        self.st().peers.get(id).is_some_and(|p| p.tx.send(m).is_ok())
    }

    /// Send a report to whoever doesn't have it yet. Repeats would wake a sleeping phone for nothing.
    fn report(&self, id: Option<String>, kind: &'static str, body: serde_json::Value) {
        let (mut st, store) = (self.st(), self.store());
        for (pid, p) in st.peers.iter_mut().filter(|(pid, _)| id.as_ref().is_none_or(|i| i == *pid)) {
            if store.get(pid).is_some() && p.told.get(kind) != Some(&body) {
                p.told.insert(kind, body.clone());
                let _ = p.tx.send(Wire::App { body: body.clone() });
            }
        }
    }

    fn name_of(&self, id: &str) -> String {
        if let Some(p) = self.st().peers.get(id) {
            return p.name.clone();
        }
        self.store().get(id).map(|p| p.name.clone()).unwrap_or_default()
    }

    fn on_wire(self: &Arc<Self>, id: &str, m: Wire) {
        match m {
            Wire::PairReq { .. } | Wire::PairNonce { .. } | Wire::PairReveal { .. } | Wire::PairYes | Wire::PairNo => {
                return self.on_pair(id, m)
            }
            _ if !self.is_paired(id) => return,
            _ => {}
        }
        let name = self.name_of(id);
        match m {
            Wire::Unpair => {
                self.store().remove(id);
                self.st().peers.remove(id);
                self.end_screen(id);
                self.emit(Event::PairDone { id: id.into(), name, ok: false });
                self.changed();
            }
            Wire::Addrs { port, addrs, name: new } => {
                let renamed = !new.is_empty() && clean_name(&new) != name;
                if let Some(p) = self.st().peers.get_mut(id) {
                    p.port = port;
                    p.addrs = addrs;
                    if renamed {
                        p.name = clean_name(&new);
                    }
                }
                self.remember(id);
                if renamed {
                    self.changed();
                }
            }
            Wire::Clip { text } => {
                if self.store().settings().clipboard {
                    self.st().last_clip = Some(text.clone());
                    self.emit(Event::Clip { id: id.into(), name, text });
                }
            }
            Wire::App { body } => {
                // After a media command, answer with the outcome even if nothing changed.
                if body["k"] == "media" && report(&body).is_none() {
                    if let Some(p) = self.st().peers.get_mut(id) {
                        p.told.remove("media");
                    }
                }
                self.emit(Event::App { id: id.into(), name, body });
            }
            Wire::Offer { xfer, label, count, bytes } => self.on_offer(id, name, xfer, label, count, bytes),
            Wire::Accept { xfer } => {
                let mut st = self.st();
                if let Some(o) = st.outs.get_mut(&xfer).filter(|o| o.id == id && o.task.is_none()) {
                    o.task = Some(tokio::spawn(self.clone().run_out(xfer)).abort_handle());
                }
            }
            Wire::Reject { xfer } => {
                if self.st().outs.get(&xfer).is_some_and(|o| o.id == id) {
                    self.finish(&xfer, "cancelled", "Declined on the other device", None);
                }
            }
            Wire::Cancel { xfer } => {
                let ours = {
                    let st = self.st();
                    st.outs.get(&xfer).is_some_and(|o| o.id == id) || st.ins.get(&xfer).is_some_and(|i| i.id == id)
                };
                if ours {
                    self.finish(&xfer, "cancelled", "Cancelled on the other device", None);
                }
            }
            Wire::Pull { xfer } => {
                let ok = self.st().ins.get(&xfer).is_some_and(|i| i.id == id && i.accepted);
                if ok {
                    let (me, id) = (self.clone(), id.to_string());
                    tokio::spawn(async move {
                        if let Some((mut s, _)) = me.route(&id, 0).await {
                            if frame::write(&mut s, &Wire::Data { xfer: xfer.clone() }).await.is_ok() {
                                me.data(s, id, xfer);
                            }
                        }
                    });
                }
            }
            _ => {}
        }
    }

    // ---- pairing ---------------------------------------------------------------------------

    fn begin_pair(&self, id: &str) {
        // Pressing Pair twice must not swap the code while someone is comparing it.
        let running = self.st().pairing.get(id).is_some_and(|p| p.at.elapsed() < Duration::from_secs(120));
        if running || self.is_paired(id) {
            return;
        }
        let mine = hex(&random::<32>());
        let msg = Wire::PairReq { commit: commit(&mine) };
        let p = Pairing { initiator: true, mine, commit: String::new(), code: None, yes: false, their_yes: false, at: Instant::now() };
        self.st().pairing.insert(id.into(), p);
        self.tell(id, msg);
    }

    fn on_pair(self: &Arc<Self>, id: &str, m: Wire) {
        let name = self.name_of(id);
        let mut st = self.st();
        match m {
            Wire::PairReq { commit } => {
                // One request at a time, so a stranger cannot bury the screen in prompts.
                st.pairing.retain(|_, p| p.at.elapsed() < Duration::from_secs(120));
                let ours_wins = self.me.id() < id;
                let clash = st.pairing.get(id).is_some_and(|p| p.initiator && ours_wins);
                let busy = st.pairing.keys().any(|k| k != id);
                if clash {
                    return; // both pressed Pair; the other side answers ours
                }
                if busy || commit.len() != 64 {
                    drop(st);
                    self.tell(id, Wire::PairNo);
                    return;
                }
                let mine = hex(&random::<32>());
                let p = Pairing { initiator: false, mine: mine.clone(), commit, code: None, yes: false, their_yes: false, at: Instant::now() };
                st.pairing.insert(id.into(), p);
                drop(st);
                self.tell(id, Wire::PairNonce { nonce: mine });
            }
            Wire::PairNonce { nonce } | Wire::PairReveal { nonce } => {
                let State { peers, pairing, .. } = &mut *st;
                let (Some(peer), Some(p)) = (peers.get(id), pairing.get_mut(id)) else { return };
                if p.code.is_some() || nonce.len() != 64 {
                    return;
                }
                if !p.initiator && commit(&nonce) != p.commit {
                    pairing.remove(id);
                    drop(st);
                    self.tell(id, Wire::PairNo);
                    self.error(format!("Pairing with {name} was stopped because the connection may have been tampered with."));
                    return;
                }
                let code = if p.initiator {
                    pair_code(&self.me.fp, &peer.fp, &p.mine, &nonce, &peer.exporter)
                } else {
                    pair_code(&peer.fp, &self.me.fp, &nonce, &p.mine, &peer.exporter)
                };
                p.code = Some(code.clone());
                let reveal = p.initiator.then(|| p.mine.clone());
                drop(st);
                if let Some(nonce) = reveal {
                    self.tell(id, Wire::PairReveal { nonce });
                }
                self.emit(Event::PairCode { id: id.into(), name, code });
            }
            Wire::PairYes => {
                if let Some(p) = st.pairing.get_mut(id).filter(|p| p.code.is_some()) {
                    p.their_yes = true;
                }
                drop(st);
                self.finish_pair(id);
            }
            _ => {
                let had = st.pairing.remove(id).is_some();
                drop(st);
                if had {
                    self.emit(Event::PairDone { id: id.into(), name, ok: false });
                }
            }
        }
    }

    fn finish_pair(&self, id: &str) {
        let done = {
            let mut st = self.st();
            if !st.pairing.get(id).is_some_and(|p| p.yes && p.their_yes) {
                return;
            }
            st.pairing.remove(id);
            st.peers.get(id).map(|p| Paired {
                fp: p.fp.clone(),
                name: p.name.clone(),
                first_name: p.name.clone(),
                kind: p.kind,
                addrs: vec![],
                secret: hex(&p.exporter),
            })
        };
        if let Some(p) = done {
            let name = p.name.clone();
            self.store().add(id, p);
            self.remember(id);
            self.emit(Event::PairDone { id: id.into(), name: name.clone(), ok: true });
            self.emit(Event::Connected { id: id.into(), name });
            self.changed();
        }
    }

    // ---- commands --------------------------------------------------------------------------

    fn command(self: &Arc<Self>, c: Command) {
        match c {
            Command::State | Command::Refresh => self.changed(),
            Command::Connect { addr } => {
                let a = addr.trim();
                let parsed = a.parse::<SocketAddr>().ok().or_else(|| a.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, crate::PORT)));
                let Some(a) = parsed else { return self.error("Enter an IP address, such as 192.168.1.20") };
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.dial_control(vec![a], None, true).await {
                        me.error(e);
                    }
                });
            }
            Command::Pair { id } => {
                if self.st().peers.contains_key(&id) {
                    return self.begin_pair(&id);
                }
                let addr = self.st().seen.get(&id).map(|s| SocketAddr::new(s.ip, s.port));
                let Some(addr) = addr else { return self.error("That device is no longer nearby") };
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.dial_control(vec![addr], Some(&id), true).await {
                        me.error(e);
                    }
                });
            }
            Command::PairAnswer { id, accept } => {
                let known = {
                    let mut st = self.st();
                    if accept {
                        st.pairing.get_mut(&id).filter(|p| p.code.is_some()).map(|p| p.yes = true).is_some()
                    } else {
                        st.pairing.remove(&id).is_some()
                    }
                };
                if known {
                    self.tell(&id, if accept { Wire::PairYes } else { Wire::PairNo });
                    self.finish_pair(&id);
                }
            }
            Command::Unpair { id } => {
                self.tell(&id, Wire::Unpair);
                self.store().remove(&id);
                // Dropping the sender lets the queued message out, then closes the link.
                self.st().peers.remove(&id);
                self.end_screen(&id);
                self.changed();
            }
            Command::Send { id, paths } => {
                let me = self.clone();
                tokio::spawn(async move {
                    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
                    if let Ok((items, skipped)) = spawn_blocking(move || files::collect(&paths)).await {
                        me.offer(id, items, skipped);
                    }
                });
            }
            Command::SendFds { id, items } => self.offer(id, from_fds(items), 0),
            Command::Answer { xfer, accept } => {
                let id = {
                    let mut st = self.st();
                    let Some(i) = st.ins.get_mut(&xfer).filter(|i| !i.accepted) else { return };
                    i.accepted = accept;
                    i.id.clone()
                };
                if accept {
                    self.tell(&id, Wire::Accept { xfer: xfer.clone() });
                    self.expect_data(xfer);
                } else {
                    self.tell(&id, Wire::Reject { xfer: xfer.clone() });
                    self.finish(&xfer, "cancelled", "", None);
                }
            }
            Command::Cancel { xfer } => {
                let id = {
                    let st = self.st();
                    st.outs.get(&xfer).map(|o| o.id.clone()).or_else(|| st.ins.get(&xfer).map(|i| i.id.clone()))
                };
                if let Some(id) = id {
                    self.tell(&id, Wire::Cancel { xfer: xfer.clone() });
                    self.finish(&xfer, "cancelled", "", None);
                }
            }
            Command::Clip { text, id, force } => {
                if text.is_empty() || text.len() > 4 << 20 || !(force || self.store().settings().clipboard) {
                    return;
                }
                let mut st = self.st();
                if !force && st.last_clip.as_deref() == Some(&text) {
                    return;
                }
                st.last_clip = Some(text.clone());
                drop(st);
                self.broadcast(id, Wire::Clip { text });
            }
            Command::App { id, body } => match report(&body) {
                Some(kind) => self.report(id, kind, body),
                None => self.broadcast(id, Wire::App { body }),
            },
            Command::ScreenView { id, to } => {
                tokio::spawn(self.clone().view_screen(id, to));
            }
            Command::Settings { settings } => {
                if !settings.screen {
                    if let Some(id) = self.screen.close() {
                        self.emit(Event::ScreenGone { id });
                    }
                }
                self.store().set_settings(settings);
                self.changed();
            }
            Command::Rename { name } => {
                self.store().set_name(&name);
                self.tell_about_us();
                self.changed();
            }
            Command::TestPort { id, port } => {
                if let Some(p) = self.st().peers.get_mut(&id) {
                    p.port = port;
                }
            }
            Command::Direct { id } => {
                let secret = self.store().get(&id).map(|p| p.secret.clone());
                if let Some(s) = secret {
                    let (ssid, pass) = direct_credentials(&s);
                    self.emit(Event::Direct { id, ssid, pass });
                }
            }
        }
    }

    fn broadcast(&self, id: Option<String>, m: Wire) {
        let (st, store) = (self.st(), self.store());
        for (pid, p) in &st.peers {
            if store.get(pid).is_some() && id.as_ref().is_none_or(|i| i == pid) {
                let _ = p.tx.send(m.clone());
            }
        }
    }

    // ---- screen ----------------------------------------------------------------------------

    fn end_screen(&self, id: &str) {
        if self.screen.close_for(id) {
            self.emit(Event::ScreenGone { id: id.into() });
        }
    }

    /// Pass a phone's packets on as they come. If the app falls behind, so does the reading here, and the
    /// phone starts to drop pictures.
    async fn view_screen(self: Arc<Self>, id: String, to: mpsc::Sender<Vec<u8>>) {
        let connect = async {
            let (mut s, _) = self.route(&id, 0).await?;
            net::for_screen(s.get_ref().0.get_ref());
            frame::write(&mut s, &Wire::Screen {}).await.ok()?;
            Some(s)
        };
        let mut s = tokio::select! {
            s = connect => match s { Some(s) => s, None => return },
            _ = to.closed() => return,
        };
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            tokio::select! {
                r = s.read(&mut buf) => match r {
                    Ok(n) if n > 0 => if to.send(buf[..n].to_vec()).await.is_err() { return },
                    _ => return,
                },
                _ = to.closed() => return,
            }
        }
    }

    // ---- transfers -------------------------------------------------------------------------

    fn add_view(&self, v: TransferView) {
        let mut st = self.st();
        while st.views.len() >= 30 {
            let Some(i) = st.views.iter().position(|v| !matches!(v.status.as_str(), "waiting" | "active")) else { break };
            st.views.remove(i);
        }
        st.views.push(v.clone());
        drop(st);
        self.emit(Event::Transfer(v));
    }

    fn update_view(&self, xfer: &str, f: impl FnOnce(&mut TransferView)) {
        let v = {
            let mut st = self.st();
            let Some(v) = st.views.iter_mut().find(|v| v.xfer == xfer) else { return };
            f(v);
            v.clone()
        };
        self.emit(Event::Transfer(v));
    }

    fn offer(self: &Arc<Self>, id: String, items: Vec<Item>, skipped: u64) {
        let name = self.name_of(&id);
        if items.is_empty() {
            return self.error("There was nothing to send. The files may have been moved or can't be read.");
        }
        if !self.is_paired(&id) || !self.st().peers.contains_key(&id) {
            let who = if name.is_empty() { "That device" } else { &name };
            return self.error(format!("{who} is not connected"));
        }
        if skipped > 0 {
            self.error(format!("{skipped} items can't be read and were left out"));
        }
        let xfer = hex(&random::<16>());
        let count = items.len() as u64;
        let bytes = items.iter().map(|i| i.entry.s).sum();
        let first = items[0].entry.p.clone();
        let tops = items.iter().filter(|i| !i.entry.p.contains('/')).count();
        let label = if tops > 1 { format!("{first} and {} more", tops - 1) } else { first };
        self.st().outs.insert(
            xfer.clone(),
            Out { id: id.clone(), items: Arc::new(items), done: Default::default(), pull: None, task: None },
        );
        self.add_view(view(&xfer, &id, &name, &label, count, bytes, true));
        self.tell(&id, Wire::Offer { xfer, label, count, bytes });
    }

    fn on_offer(self: &Arc<Self>, id: &str, name: String, xfer: String, label: String, count: u64, bytes: u64) {
        let hex_id = xfer.len() == 32 && xfer.bytes().all(|b| b.is_ascii_hexdigit());
        let auto = self.store().settings().auto_accept;
        {
            let mut st = self.st();
            if !hex_id || st.ins.contains_key(&xfer) || st.outs.contains_key(&xfer) || st.ins.len() >= 64 {
                return;
            }
            let root = PathBuf::from(&self.store().settings().download_dir);
            let sink = Arc::new(Sink::new(root, id));
            st.ins.insert(
                xfer.clone(),
                In { id: id.into(), sink, done: Default::default(), count, bytes, accepted: auto, task: None, round: 0 },
            );
        }
        let label: String = label.chars().filter(|c| !c.is_control()).take(120).collect();
        self.add_view(view(&xfer, id, &name, &label, count, bytes, false));
        if auto {
            self.tell(id, Wire::Accept { xfer: xfer.clone() });
            self.expect_data(xfer);
        } else {
            self.emit(Event::Offer { xfer, id: id.into(), name, label, count, bytes });
        }
    }

    /// Find the quickest path to a paired device and open an encrypted connection on it.
    async fn route(&self, id: &str, bytes: u64) -> Option<(Stream, Link)> {
        let fp = self.store().get(id)?.fp.clone();
        let addrs = {
            let st = self.st();
            match st.peers.get(id) {
                Some(p) => addr_list(&p.addrs, p.ip, p.port),
                None => {
                    let s = st.seen.get(id)?;
                    let known = self.store().get(id).map(|p| p.addrs.clone()).unwrap_or_default();
                    addr_list(&known, s.ip, s.port)
                }
            }
        };
        let mut routes = net::dial(addrs).await;
        // One candidate per kind of link is enough, the list is already sorted.
        routes.dedup_by_key(|r| r.link);
        let measure = bytes >= PROBE_FROM && routes.len() > 1;
        let mut best: Option<(Stream, Link, f64)> = None;
        for r in routes.into_iter().take(3) {
            let link = r.link;
            let Ok(Ok((mut s, got))) = timeout(HELLO_WAIT, self.tls.connect(r.stream)).await else { continue };
            if got != fp {
                continue;
            }
            if !measure {
                return Some((s, link));
            }
            let t = Instant::now();
            let ok = timeout(Duration::from_secs(2), async {
                s.write_all(&frame::encode(&Wire::Probe { n: PROBE_SIZE })).await?;
                let block = vec![0u8; 64 * 1024];
                for _ in 0..PROBE_SIZE as usize / block.len() {
                    s.write_all(&block).await?;
                }
                s.flush().await?;
                frame::read::<_, Wire>(&mut s, frame::MAX_UNPAIRED).await
            })
            .await;
            if !matches!(ok, Ok(Ok(Wire::Ok))) {
                continue; // slower than 2 MB/s, or broken
            }
            let speed = PROBE_SIZE as f64 / t.elapsed().as_secs_f64().max(1e-6);
            if best.as_ref().is_none_or(|b| speed > b.2) {
                best = Some((s, link, speed));
            }
        }
        if best.is_none() && measure {
            return Box::pin(self.route(id, 0)).await;
        }
        best.map(|(s, l, _)| (s, l))
    }

    async fn run_out(self: Arc<Self>, xfer: String) {
        let Some((id, items, done, total)) = self.st().outs.get(&xfer).map(|o| {
            (o.id.clone(), o.items.clone(), o.done.clone(), o.items.iter().map(|i| i.entry.s).sum::<u64>())
        }) else {
            return;
        };
        let mut why = String::from("The other device can't be reached");
        let (mut tries, mut best) = (0u32, 0u64);
        while tries < 6 {
            if tries > 0 {
                sleep(Duration::from_millis(500 << (tries - 1).min(4))).await;
            }
            tries += 1;
            let direct = match self.route(&id, total - best.min(total)).await {
                Some((mut s, link)) => frame::write(&mut s, &Wire::Data { xfer: xfer.clone() }).await.is_ok().then_some((s, link.label())),
                None => None,
            };
            let (stream, label) = match direct {
                Some(x) => x,
                None => {
                    // Probably a firewall on their side. Ask them to dial us instead.
                    let (tx, rx) = oneshot::channel();
                    if let Some(o) = self.st().outs.get_mut(&xfer) {
                        o.pull = Some(tx);
                    }
                    if !self.tell(&id, Wire::Pull { xfer: xfer.clone() }) {
                        continue;
                    }
                    match timeout(Duration::from_secs(12), rx).await {
                        Ok(Ok(s)) => (s, "Local network"),
                        _ => continue,
                    }
                }
            };
            self.activate(&xfer, label);
            let r = transfer::send(stream, items.clone(), done.clone()).await;
            let got = done.load(Relaxed);
            match r {
                Ok(()) => return self.finish(&xfer, "done", "", None),
                Err(Fail::Final(e)) => return self.finish(&xfer, "failed", &e, None),
                Err(Fail::Net(e)) => why = e,
            }
            if got > best {
                best = got;
                tries = 1; // it is moving, so keep going
            }
        }
        self.tell(&id, Wire::Cancel { xfer: xfer.clone() });
        self.finish(&xfer, "failed", &why, None);
    }

    /// A data connection arrived. Hand it to whichever transfer it belongs to.
    fn data(self: &Arc<Self>, s: Stream, id: String, xfer: String) {
        let mut st = self.st();
        if let Some(o) = st.outs.get_mut(&xfer).filter(|o| o.id == id) {
            if let Some(p) = o.pull.take() {
                let _ = p.send(s);
            }
            return;
        }
        let Some(i) = st.ins.get_mut(&xfer).filter(|i| i.id == id && i.accepted) else { return };
        let old = i.task.take();
        if let Some(t) = &old {
            t.abort();
        }
        i.round += 1;
        let (sink, done, count, bytes, me) = (i.sink.clone(), i.done.clone(), i.count, i.bytes, self.clone());
        let local = s.get_ref().0.get_ref().local_addr().map(|a| a.ip().to_canonical());
        let link = local.ok().and_then(|ip| net::interfaces().into_iter().find(|i| i.ip == ip)).map_or("Local network", |i| i.link.label());
        let x = xfer.clone();
        let task = tokio::spawn(async move {
            if old.is_some() {
                sleep(Duration::from_millis(200)).await; // let the previous writer close its file
            }
            me.activate(&x, link);
            match transfer::receive(s, sink.clone(), done, count, bytes).await {
                Ok(()) => {
                    let p = sink.result();
                    me.finish(&x, "done", "", Some(p));
                }
                Err(Fail::Final(e)) => me.finish(&x, "failed", &e, None),
                Err(Fail::Net(_)) => {
                    me.update_view(&x, |v| v.status = "waiting".into());
                    me.expect_data(x);
                }
            }
        });
        i.task = Some(task.abort_handle());
    }

    /// Give up on an incoming transfer if no connection shows up in time.
    fn expect_data(self: &Arc<Self>, xfer: String) {
        let Some(round) = self.st().ins.get(&xfer).map(|i| i.round) else { return };
        let me = self.clone();
        tokio::spawn(async move {
            sleep(RESUME_WINDOW).await;
            if me.st().ins.get(&xfer).is_some_and(|i| i.round == round) {
                me.finish(&xfer, "failed", "The connection was lost. Send it again to continue where it stopped.", None);
            }
        });
    }

    fn activate(self: &Arc<Self>, xfer: &str, route: &str) {
        self.update_view(xfer, |v| {
            v.status = "active".into();
            v.route = route.into();
        });
        let mut st = self.st();
        if !std::mem::replace(&mut st.ticking, true) {
            tokio::spawn(self.clone().ticker());
        }
    }

    /// Report progress twice a second while something is moving, and stop when nothing is.
    async fn ticker(self: Arc<Self>) {
        let mut last: HashMap<String, (u64, Instant)> = HashMap::new();
        loop {
            sleep(Duration::from_millis(500)).await;
            let out: Vec<TransferView> = {
                let mut st = self.st();
                let State { views, outs, ins, ticking, .. } = &mut *st;
                let mut out = vec![];
                for v in views.iter_mut().filter(|v| v.status == "active") {
                    let done = outs.get(&v.xfer).map(|o| &o.done).or(ins.get(&v.xfer).map(|i| &i.done));
                    let Some(done) = done.map(|d| d.load(Relaxed)) else { continue };
                    let now = Instant::now();
                    let (was, at) = last.insert(v.xfer.clone(), (done, now)).unwrap_or((done, now));
                    let secs = (now - at).as_secs_f64();
                    if secs > 0.0 {
                        let r = done.saturating_sub(was) as f64 / secs;
                        v.rate = if v.rate == 0 { r } else { v.rate as f64 * 0.6 + r * 0.4 } as u64;
                    }
                    v.done = done;
                    out.push(v.clone());
                }
                if out.is_empty() {
                    *ticking = false;
                    return;
                }
                out
            };
            for v in out {
                self.emit(Event::Transfer(v));
            }
        }
    }

    fn finish(&self, xfer: &str, status: &str, error: &str, path: Option<PathBuf>) {
        let (done, task) = {
            let mut st = self.st();
            if let Some(o) = st.outs.remove(xfer) {
                (o.done.load(Relaxed), o.task)
            } else if let Some(i) = st.ins.remove(xfer) {
                if status == "cancelled" {
                    let sink = i.sink.clone();
                    // Wait for the writer to let go of the file, which Windows insists on.
                    tokio::spawn(async move {
                        sleep(Duration::from_millis(300)).await;
                        let _ = spawn_blocking(move || sink.discard()).await;
                    });
                }
                (i.done.load(Relaxed), i.task)
            } else {
                return;
            }
        };
        self.update_view(xfer, |v| {
            v.status = status.into();
            v.error = error.into();
            v.done = done;
            v.rate = 0;
            v.path = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        });
        // Last, because this may be the very task that is running.
        if let Some(t) = task {
            t.abort();
        }
    }
}

fn view(xfer: &str, id: &str, name: &str, label: &str, count: u64, total: u64, outgoing: bool) -> TransferView {
    TransferView {
        xfer: xfer.into(),
        id: id.into(),
        name: name.into(),
        label: label.into(),
        count,
        outgoing,
        done: 0,
        total,
        rate: 0,
        route: String::new(),
        status: "waiting".into(),
        error: String::new(),
        path: String::new(),
    }
}

#[cfg(unix)]
fn from_fds(items: Vec<FdItem>) -> Vec<Item> {
    use crate::{files::Source, wire::Entry};
    use std::os::fd::FromRawFd;
    items
        .into_iter()
        .filter(|i| i.fd >= 0)
        .map(|i| {
            // SAFETY: the Android app detaches each descriptor and gives up ownership.
            let f = unsafe { std::fs::File::from_raw_fd(i.fd) };
            Item { entry: Entry { p: i.name, s: i.size, m: i.mtime, d: false }, src: Source::Open(f) }
        })
        .collect()
}

#[cfg(not(unix))]
fn from_fds(_: Vec<FdItem>) -> Vec<Item> {
    Vec::new()
}

/// Messages that describe how things are now, so only the newest one counts.
fn report(body: &serde_json::Value) -> Option<&'static str> {
    match (body["k"].as_str()?, body["op"].as_str()) {
        ("battery", _) => Some("battery"),
        ("media", Some("state")) => Some("media"),
        _ => None,
    }
}
