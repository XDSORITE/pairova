//! Changes this computer's addresses and records its traffic, so it needs administrator rights and only runs when asked:
//! `cargo test -p pairova-core --test network -- --ignored`
#![cfg(any(target_os = "linux", windows))]

#[cfg(target_os = "linux")]
mod common;

use pairova_core::{Config, Event, Kind};
use std::{process::Command, sync::mpsc::channel, time::{Duration, Instant}};

const IP: &str = "10.213.47.1";

fn address(add: bool) -> bool {
    let what = if add { "add" } else { "del" };
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("netsh");
        c.args(["interface", "ipv4", if add { what } else { "delete" }, "address", "Loopback Pseudo-Interface 1", IP]);
        if add {
            c.arg("255.255.255.0");
        }
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("ip");
        c.args(["addr", what, &format!("{IP}/24"), "dev", "lo"]);
        c
    };
    c.status().is_ok_and(|s| s.success())
}

#[test]
#[ignore = "changes network settings"]
fn a_new_address_is_noticed_right_away() {
    let d = tempfile::tempdir().unwrap();
    let (tx, rx) = channel();
    let cfg = Config { dir: d.path().join("c"), downloads: d.path().join("in"), name: "a".into(), kind: Kind::Linux, port: 0 };
    let _core = pairova_core::start(cfg, move |e| drop(tx.send(e))).unwrap();
    // Well below the 10 seconds that regular checking used to take.
    let shows = |want: bool| {
        let end = Instant::now() + Duration::from_secs(6);
        while let Ok(e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if matches!(&e, Event::State { addrs, .. } if addrs.contains(IP) == want) {
                return true;
            }
        }
        false
    };
    assert!(shows(false), "the address was already there");
    std::thread::sleep(Duration::from_secs(1));
    while rx.try_recv().is_ok() {}
    assert!(address(true), "couldn't add an address");
    let came = shows(true);
    assert!(address(false), "couldn't remove the address again");
    assert!(came, "the new address went unnoticed");
    assert!(shows(false), "the removed address went unnoticed");
}

/// Records every packet on this computer while two devices share things, the way someone on the
/// same network could, and looks for what was shared.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "listens to network traffic"]
fn nobody_on_the_network_can_read_along() {
    use pairova_core::Command as Do;
    use socket2::{Domain, Protocol, Socket, Type};
    use std::{fs, io::{Read, Write}, net::{TcpListener, TcpStream}, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc}};

    let all = i32::from((libc::ETH_P_ALL as u16).to_be());
    let mut tap = Socket::new(Domain::from(libc::AF_PACKET), Type::RAW, Some(Protocol::from(all))).expect("needs administrator rights");
    tap.set_recv_buffer_size(64 << 20).unwrap();
    tap.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let recorder = std::thread::spawn(move || {
        let (mut all, mut packet) = (Vec::new(), vec![0u8; 1 << 18]);
        while !stopped.load(Relaxed) {
            if let Ok(n) = tap.read(&mut packet) {
                all.extend_from_slice(&packet[..n]);
            }
        }
        all
    });

    // First something unencrypted, to prove that this test would notice.
    let open = TcpListener::bind("127.0.0.1:0").unwrap();
    TcpStream::connect(open.local_addr().unwrap()).unwrap().write_all(b"sent-without-encryption").unwrap();

    let (a, b) = common::pair();
    let file = a.dir.path().join("secret-file-name.txt");
    fs::write(&file, "secret-file-content ".repeat(100_000)).unwrap();
    a.h.send(Do::Send { id: b.id.clone(), paths: vec![file.to_string_lossy().into()] });
    assert_eq!(b.finished().status, "done");
    a.h.send(Do::Clip { text: "secret-clipboard".into(), id: None, force: true });
    b.wait(|e| matches!(e, Event::Clip { .. }));
    a.h.send(Do::App { id: None, body: serde_json::json!({"k": "notify", "op": "post", "text": "secret-notification"}) });
    b.wait(|e| matches!(e, Event::App { .. }));
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Relaxed);
    let heard = recorder.join().unwrap();

    let has = |what: &str| heard.windows(what.len()).any(|w| w == what.as_bytes());
    assert!(has("sent-without-encryption"), "the recording is empty, so this test proves nothing");
    assert!(heard.len() > 2_000_000, "the transfer is missing from the recording ({} bytes)", heard.len());
    for secret in ["secret-file-name", "secret-file-content", "secret-clipboard", "secret-notification"] {
        assert!(!has(secret), "{secret} was readable on the network");
    }
}
