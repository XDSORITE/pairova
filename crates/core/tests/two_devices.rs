//! Two complete cores talking over loopback.

use pairova_core::{start, Command, Config, Event, Handle, Kind};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver},
    time::{Duration, Instant},
};

struct Dev {
    h: Handle,
    rx: Receiver<Event>,
    id: String,
    port: u16,
    dir: tempfile::TempDir,
}

impl Dev {
    fn new(name: &str) -> Self {
        Self::at(name, tempfile::tempdir().unwrap())
    }
    fn at(name: &str, dir: tempfile::TempDir) -> Self {
        let (tx, rx) = channel();
        let cfg = Config { dir: dir.path().join("cfg"), downloads: dir.path().join("in"), name: name.into(), kind: Kind::Linux, port: 0 };
        let h = start(cfg, move |e| drop(tx.send(e))).unwrap();
        let mut d = Dev { h, rx, id: String::new(), port: 0, dir };
        let Event::State { id, port, .. } = d.wait(|e| matches!(e, Event::State { .. })) else { unreachable!() };
        (d.id, d.port) = (id, port);
        d
    }
    fn wait(&self, f: impl Fn(&Event) -> bool) -> Event {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let e = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("event did not arrive in time");
            if f(&e) {
                return e;
            }
        }
    }
    fn quiet(&self, f: impl Fn(&Event) -> bool, ms: u64) -> bool {
        let end = Instant::now() + Duration::from_millis(ms);
        while let Ok(e) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if f(&e) {
                return false;
            }
        }
        true
    }
    fn code(&self) -> String {
        let Event::PairCode { code, .. } = self.wait(|e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
        code
    }
    fn inbox(&self) -> PathBuf {
        self.dir.path().join("in")
    }
    fn finished(&self) -> pairova_core::TransferView {
        let e = self.wait(|e| matches!(e, Event::Transfer(t) if !matches!(t.status.as_str(), "waiting" | "active")));
        let Event::Transfer(t) = e else { unreachable!() };
        t
    }
}

fn pair() -> (Dev, Dev) {
    let (a, b) = (Dev::new("Laptop"), Dev::new("Phone"));
    pair_these(&a, &b);
    (a, b)
}

fn pair_these(a: &Dev, b: &Dev) {
    a.h.send(Command::Connect { addr: format!("127.0.0.1:{}", b.port) });
    let (ca, cb) = (a.code(), b.code());
    assert_eq!(ca, cb, "both screens must show the same code");
    a.h.send(Command::PairAnswer { id: b.id.clone(), accept: true });
    b.h.send(Command::PairAnswer { id: a.id.clone(), accept: true });
    a.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
    b.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
}

fn noise(p: &Path, len: usize) -> Vec<u8> {
    let mut x = len as u64 | 1;
    let v: Vec<u8> = (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    fs::write(p, &v).unwrap();
    v
}

#[test]
fn clipboard_goes_both_ways_without_echo() {
    let (a, b) = pair();
    a.h.send(Command::Clip { text: "héllo".into(), id: None, force: false });
    let Event::Clip { text, name, .. } = b.wait(|e| matches!(e, Event::Clip { .. })) else { unreachable!() };
    assert_eq!((text.as_str(), name.as_str()), ("héllo", "Laptop"));
    // The clipboard watcher on b now reports the same text. It must not bounce back.
    b.h.send(Command::Clip { text: "héllo".into(), id: None, force: false });
    assert!(a.quiet(|e| matches!(e, Event::Clip { .. }), 400));
    b.h.send(Command::Clip { text: "reply".into(), id: None, force: false });
    a.wait(|e| matches!(e, Event::Clip { text, .. } if text == "reply"));
}

#[test]
fn a_new_name_reaches_connected_devices() {
    let (a, b) = pair();
    b.h.send(Command::Rename { name: "Ada's phone".into() });
    a.wait(|e| matches!(e, Event::State { devices, .. } if devices.iter().any(|d| d.paired && d.name == "Ada's phone")));
}

#[test]
fn unchanged_reports_are_not_sent_again() {
    let (a, b) = pair();
    let battery = |level: u32| a.h.send(Command::App { id: None, body: serde_json::json!({"k": "battery", "level": level}) });
    let level = |want: u32| move |e: &Event| matches!(e, Event::App { body, .. } if body["level"] == want);
    battery(80);
    b.wait(level(80));
    battery(80);
    assert!(b.quiet(level(80), 300), "the same report came twice");
    battery(79);
    b.wait(level(79));
    battery(80);
    b.wait(level(80));
    // Whoever sends a media command gets an answer, even when it changed nothing.
    let media = || a.h.send(Command::App { id: None, body: serde_json::json!({"k": "media", "op": "state", "volume": 50}) });
    let state = |e: &Event| matches!(e, Event::App { body, .. } if body["op"] == "state");
    media();
    b.wait(state);
    b.h.send(Command::App { id: None, body: serde_json::json!({"k": "media", "op": "volume", "level": 50}) });
    a.wait(|e| matches!(e, Event::App { body, .. } if body["op"] == "volume"));
    media();
    b.wait(state);
    // Anything that isn't a report has to arrive every time.
    for _ in 0..2 {
        a.h.send(Command::App { id: None, body: serde_json::json!({"k": "ring", "on": true}) });
        b.wait(|e| matches!(e, Event::App { body, .. } if body["k"] == "ring"));
    }
}

#[test]
fn pressing_pair_twice_changes_nothing() {
    for _ in 0..5 {
        let (a, b) = (Dev::new("Laptop"), Dev::new("Phone"));
        a.h.send(Command::Connect { addr: format!("127.0.0.1:{}", b.port) });
        let Event::PairCode { id: b_id, code, .. } = a.wait(|e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
        a.h.send(Command::Pair { id: b_id.clone() });
        let Event::PairCode { id: a_id, code: other, .. } = b.wait(|e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
        assert_eq!(code, other);
        a.h.send(Command::PairAnswer { id: b_id, accept: true });
        b.h.send(Command::PairAnswer { id: a_id, accept: true });
        a.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
        b.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
    }
}

#[test]
fn a_large_clipboard_right_after_pairing() {
    let (a, b) = pair();
    let text = "word ".repeat(40_000);
    a.h.send(Command::Clip { text: text.clone(), id: None, force: false });
    b.wait(|e| matches!(e, Event::Clip { text: t, .. } if *t == text));
    b.h.send(Command::Clip { text: format!("{text}!"), id: None, force: false });
    a.wait(|e| matches!(e, Event::Clip { text: t, .. } if t.ends_with('!')));
}

#[test]
fn folders_arrive_intact_and_resending_skips_them() {
    let (a, b) = pair();
    let src = a.dir.path().join("Holiday");
    fs::create_dir_all(src.join("deep/er")).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    let big = noise(&src.join("big.bin"), 3_000_001);
    for i in 0..600 {
        fs::write(src.join(format!("deep/er/{i}.txt")), format!("file {i}")).unwrap();
    }
    fs::write(src.join("zero"), "").unwrap();
    let send = || a.h.send(Command::Send { id: b.id.clone(), paths: vec![src.to_string_lossy().into()] });
    send();
    let (ta, tb) = (a.finished(), b.finished());
    assert_eq!((ta.status.as_str(), tb.status.as_str()), ("done", "done"), "{} {}", ta.error, tb.error);
    let got = b.inbox().join("Holiday");
    assert_eq!(fs::read(got.join("big.bin")).unwrap(), big);
    assert_eq!(fs::read_to_string(got.join("deep/er/599.txt")).unwrap(), "file 599");
    assert!(got.join("empty").is_dir() && got.join("zero").is_file());

    send();
    assert_eq!(b.finished().status, "done");
    let n = fs::read_dir(&got).unwrap().count();
    assert_eq!(n, 4, "resending must not create copies");
}

#[test]
fn a_different_file_with_the_same_name_is_kept_apart() {
    let (a, b) = pair();
    fs::create_dir_all(b.inbox()).unwrap();
    fs::write(b.inbox().join("note.txt"), "mine").unwrap();
    let f = a.dir.path().join("note.txt");
    fs::write(&f, "theirs!").unwrap();
    a.h.send(Command::Send { id: b.id.clone(), paths: vec![f.to_string_lossy().into()] });
    let t = b.finished();
    assert_eq!(t.status, "done");
    assert!(t.path.ends_with("note (1).txt"), "{}", t.path);
    assert_eq!(fs::read_to_string(b.inbox().join("note.txt")).unwrap(), "mine");
}

#[test]
fn asking_first_and_declining() {
    let (a, b) = pair();
    let mut s = pairova_core::Settings { auto_accept: false, ..Default::default() };
    s.download_dir = b.inbox().to_string_lossy().into();
    b.h.send(Command::Settings { settings: s });
    b.wait(|e| matches!(e, Event::State { settings, .. } if !settings.auto_accept));
    let f = a.dir.path().join("x.bin");
    noise(&f, 1000);
    a.h.send(Command::Send { id: b.id.clone(), paths: vec![f.to_string_lossy().into()] });
    let Event::Offer { xfer, bytes, .. } = b.wait(|e| matches!(e, Event::Offer { .. })) else { unreachable!() };
    assert_eq!(bytes, 1000);
    b.h.send(Command::Answer { xfer, accept: false });
    assert_eq!(a.finished().status, "cancelled");
    assert!(!b.inbox().join("x.bin").exists());
}

#[test]
fn strangers_get_nothing() {
    let (a, b) = (Dev::new("Stranger"), Dev::new("Victim"));
    a.h.send(Command::Connect { addr: format!("127.0.0.1:{}", b.port) });
    b.code();
    a.code();
    // The stranger says yes, the victim does not.
    a.h.send(Command::PairAnswer { id: b.id.clone(), accept: true });
    a.h.send(Command::Clip { text: "gotcha".into(), id: None, force: true });
    a.h.send(Command::App { id: None, body: serde_json::json!({"k": "input"}) });
    assert!(b.quiet(|e| matches!(e, Event::Clip { .. } | Event::App { .. } | Event::PairDone { ok: true, .. } | Event::Connected { .. }), 600));
    b.h.send(Command::PairAnswer { id: a.id.clone(), accept: false });
    a.wait(|e| matches!(e, Event::PairDone { ok: false, .. }));
}

#[test]
fn junk_on_the_port_does_no_harm() {
    let (a, b) = pair();
    for junk in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0xff; 600], &[]] {
        let mut s = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
        let _ = s.write_all(junk);
    }
    a.h.send(Command::Clip { text: "still alive".into(), id: None, force: false });
    b.wait(|e| matches!(e, Event::Clip { .. }));
}

#[test]
fn unpairing_reaches_the_other_side() {
    let (a, b) = pair();
    a.h.send(Command::Unpair { id: b.id.clone() });
    b.wait(|e| matches!(e, Event::PairDone { ok: false, .. }));
    a.h.send(Command::Clip { text: "no".into(), id: None, force: true });
    assert!(b.quiet(|e| matches!(e, Event::Clip { .. }), 300));
}

/// Forwards a port and cuts every connection after `limit` bytes, for the first `cuts` big ones.
fn flaky_proxy(to: u16, limit: usize, cuts: usize) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let cuts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(cuts));
        for c in l.incoming().flatten() {
            let up = TcpStream::connect(("127.0.0.1", to)).unwrap();
            let (mut c2, mut up2) = (c.try_clone().unwrap(), up.try_clone().unwrap());
            std::thread::spawn(move || std::io::copy(&mut up2, &mut c2));
            let (mut c, mut up, cuts) = (c, up, cuts.clone());
            std::thread::spawn(move || {
                let (mut n, mut b) = (0, [0u8; 16384]);
                while let Ok(k) = c.read(&mut b) {
                    if k == 0 || up.write_all(&b[..k]).is_err() {
                        break;
                    }
                    n += k;
                    if n > limit && cuts.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |c| c.checked_sub(1)).is_ok() {
                        break;
                    }
                }
                let _ = c.shutdown(std::net::Shutdown::Both);
                let _ = up.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    port
}

#[test]
fn a_dropped_connection_resumes() {
    // Rewrite b's advertised port so every data connection crosses the flaky proxy.
    let (a, b) = pair();
    let proxy = flaky_proxy(b.port, 2_000_000, 2);
    a.h.send(Command::TestPort { id: b.id.clone(), port: proxy });
    let f = a.dir.path().join("movie.bin");
    let data = noise(&f, 9_000_000);
    a.h.send(Command::Send { id: b.id.clone(), paths: vec![f.to_string_lossy().into()] });
    let t = b.finished();
    assert_eq!(t.status, "done", "{}", t.error);
    assert_eq!(fs::read(b.inbox().join("movie.bin")).unwrap(), data);
    let left = fs::read_dir(b.inbox()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("pairova-part")).count();
    assert_eq!(left, 0);
}

#[test]
fn paired_devices_find_each_other_after_a_restart() {
    let (a, b) = pair();
    let (bid, aport) = (b.id.clone(), a.port);
    let Dev { h, rx, dir, .. } = b;
    drop((h, rx));
    a.wait(|e| matches!(e, Event::Disconnected { .. }));
    let b = Dev::at("Phone", dir);
    assert_eq!(b.id, bid, "identity must survive");
    // No broadcast on loopback, so dial by hand. No code may be needed this time.
    b.h.send(Command::Connect { addr: format!("127.0.0.1:{aport}") });
    a.wait(|e| matches!(e, Event::Connected { .. }));
    b.wait(|e| matches!(e, Event::Connected { .. }));
}
