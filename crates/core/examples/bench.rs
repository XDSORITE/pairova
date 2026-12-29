//! Sends one big file, then many small ones, between two copies on this computer.
//! `cargo run --release -p pairova-core --example bench [MB] [FILES]`

use pairova_core::{Command, Config, Event, Kind, Handle};
use std::{fs, io::Write, path::Path, sync::mpsc::{channel, Receiver}, time::Instant};

fn start(dir: &Path, name: &str) -> (Handle, Receiver<Event>, String, u16) {
    let (tx, rx) = channel();
    let cfg = Config { dir: dir.join(name), downloads: dir.join(name).join("in"), name: name.into(), kind: Kind::Linux, port: 0 };
    let h = pairova_core::start(cfg, move |e| drop(tx.send(e))).unwrap();
    let Event::State { id, port, .. } = wait(&rx, |e| matches!(e, Event::State { .. })) else { unreachable!() };
    (h, rx, id, port)
}

fn wait(rx: &Receiver<Event>, f: impl Fn(&Event) -> bool) -> Event {
    loop {
        let e = rx.recv().expect("the core stopped");
        if f(&e) {
            return e;
        }
    }
}

/// Processor seconds of this process: both sides together.
fn cpu() -> f64 {
    let s = fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let v: Vec<f64> = s.rsplit(')').next().unwrap_or("").split_whitespace().filter_map(|x| x.parse().ok()).collect();
    v.get(10).zip(v.get(11)).map_or(0.0, |(a, b)| (a + b) / 100.0)
}

fn main() {
    let arg = |i, d| std::env::args().nth(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let (mb, files): (usize, usize) = (arg(1, 1024), arg(2, 10_000));
    let tmp = tempfile::tempdir().unwrap();
    let (a, arx, _, _) = start(tmp.path(), "a");
    let (b, brx, bid, bport) = start(tmp.path(), "b");
    a.send(Command::Connect { addr: format!("127.0.0.1:{bport}") });
    let Event::PairCode { id: x, .. } = wait(&arx, |e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
    let Event::PairCode { id: y, .. } = wait(&brx, |e| matches!(e, Event::PairCode { .. })) else { unreachable!() };
    a.send(Command::PairAnswer { id: x, accept: true });
    b.send(Command::PairAnswer { id: y, accept: true });
    wait(&arx, |e| matches!(e, Event::PairDone { .. }));

    let big = tmp.path().join("big.bin");
    let noise: Vec<u8> = (0..1u32 << 20).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let mut f = fs::File::create(&big).unwrap();
    (0..mb).for_each(|_| f.write_all(&noise).unwrap());
    let small = tmp.path().join("small");
    fs::create_dir(&small).unwrap();
    for i in 0..files {
        fs::write(small.join(format!("{i}.txt")), &noise[..1 + i * 7 % 4096]).unwrap();
    }
    for (what, path, n) in [("big file", big, mb), ("small files", small, files)] {
        let (t, c) = (Instant::now(), cpu());
        a.send(Command::Send { id: bid.clone(), paths: vec![path.to_string_lossy().into()] });
        let e = wait(&brx, |e| matches!(e, Event::Transfer(t) if !matches!(t.status.as_str(), "waiting" | "active")));
        let Event::Transfer(v) = e else { unreachable!() };
        assert_eq!(v.status, "done", "{}", v.error);
        let (s, c) = (t.elapsed().as_secs_f64(), cpu() - c);
        println!("{what}: {s:.2} s, {:.0} {}/s, {c:.2} s of processor time", n as f64 / s, if what == "big file" { "MB" } else { "files" });
    }
    let hwm = fs::read_to_string("/proc/self/status").unwrap_or_default();
    println!("peak memory: {}", hwm.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap_or("?").trim());
}
