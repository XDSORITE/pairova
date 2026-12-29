//! Changes this computer's addresses, so it needs administrator rights and only runs when asked:
//! `cargo test -p pairova-core --test network -- --ignored`
#![cfg(any(target_os = "linux", windows))]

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
