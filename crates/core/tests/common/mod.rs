//! Two complete cores in one process.
#![allow(dead_code)] // each test file uses a part of this

use pairova_core::{start, Command, Config, Event, Handle, Kind};
use std::{
    path::PathBuf,
    sync::mpsc::{channel, Receiver},
    time::{Duration, Instant},
};

pub struct Dev {
    pub h: Handle,
    pub rx: Receiver<Event>,
    pub id: String,
    pub port: u16,
    pub dir: tempfile::TempDir,
}

impl Dev {
    pub fn new(name: &str) -> Self {
        Self::at(name, tempfile::tempdir().unwrap())
    }
    pub fn at(name: &str, dir: tempfile::TempDir) -> Self {
        let (tx, rx) = channel();
        let cfg = Config { dir: dir.path().join("cfg"), downloads: dir.path().join("in"), name: name.into(), kind: Kind::Linux, port: 0 };
        let h = start(cfg, move |e| drop(tx.send(e))).unwrap();
        let mut d = Dev { h, rx, id: String::new(), port: 0, dir };
        let Event::State { id, port, .. } = d.wait(|e| matches!(e, Event::State { .. })) else { unreachable!() };
        (d.id, d.port) = (id, port);
        d
    }
    pub fn wait(&self, f: impl Fn(&Event) -> bool) -> Event {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let e = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("event did not arrive in time");
            if f(&e) {
                return e;
            }
        }
    }
    pub fn quiet(&self, f: impl Fn(&Event) -> bool, ms: u64) -> bool {
        let end = Instant::now() + Duration::from_millis(ms);
        while let Ok(e) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if f(&e) {
                return false;
            }
        }
        true
    }
    pub fn code(&self) -> String {
        let Event::PairCode { code, .. } = self.wait(|e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
        code
    }
    pub fn inbox(&self) -> PathBuf {
        self.dir.path().join("in")
    }
    pub fn finished(&self) -> pairova_core::TransferView {
        let e = self.wait(|e| matches!(e, Event::Transfer(t) if !matches!(t.status.as_str(), "waiting" | "active")));
        let Event::Transfer(t) = e else { unreachable!() };
        t
    }
}

pub fn pair() -> (Dev, Dev) {
    let (a, b) = (Dev::new("Laptop"), Dev::new("Phone"));
    pair_these(&a, &b);
    (a, b)
}

pub fn pair_these(a: &Dev, b: &Dev) {
    a.h.send(Command::Connect { addr: format!("127.0.0.1:{}", b.port) });
    let (ca, cb) = (a.code(), b.code());
    assert_eq!(ca, cb, "both screens must show the same code");
    a.h.send(Command::PairAnswer { id: b.id.clone(), accept: true });
    b.h.send(Command::PairAnswer { id: a.id.clone(), accept: true });
    a.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
    b.wait(|e| matches!(e, Event::PairDone { ok: true, .. }));
}
