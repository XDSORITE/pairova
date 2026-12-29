//! A phone's screen going to a computer, over loopback.

mod common;
use common::{pair, pair_these, Dev};
use pairova_core::{
    screen::{Header, HEADER, MAX_PACKET, SIZE, VIDEO},
    Command, Event, Settings,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{error::TryRecvError, Receiver};

const DIMS: [u8; 4] = [2, 0x1c, 4, 0xb0];

fn allow(d: &Dev, on: bool) {
    d.h.send(Command::Settings { settings: Settings { screen: on, download_dir: d.inbox().to_string_lossy().into(), ..Default::default() } });
    d.wait(|e| matches!(e, Event::State { settings, .. } if settings.screen == on));
}

fn phone_and_pc() -> (Dev, Dev) {
    let (pc, phone) = pair();
    allow(&phone, true);
    (pc, phone)
}

/// `None` when the link closed.
fn bytes(rx: &mut Receiver<Vec<u8>>) -> Option<Vec<u8>> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(b) => return Some(b),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => assert!(Instant::now() < end, "nothing came"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn packet(rx: &mut Receiver<Vec<u8>>, left: &mut Vec<u8>) -> (Header, Vec<u8>) {
    while left.len() < HEADER {
        left.extend(bytes(rx).expect("closed early"));
    }
    let h = Header::parse(left[..HEADER].try_into().unwrap()).unwrap();
    while left.len() < HEADER + h.len {
        left.extend(bytes(rx).expect("closed early"));
    }
    let rest = left.split_off(HEADER + h.len);
    (h, std::mem::replace(left, rest).split_off(HEADER))
}

fn gone(d: &Dev, id: &str) {
    d.wait(|e| matches!(e, Event::ScreenGone { id: i } if i == id));
}

/// Wait until the viewer's link is up.
fn linked(phone: &Dev) {
    let end = Instant::now() + Duration::from_secs(10);
    while phone.h.screen_push(SIZE, false, 0, &DIMS) == 2 {
        assert!(Instant::now() < end, "nobody connected");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pictures_arrive_in_order_and_the_viewer_can_leave() {
    let (pc, phone) = phone_and_pc();
    assert_eq!(phone.h.screen_push(VIDEO, true, 1, b"x"), 3, "no session yet");
    phone.h.screen_open(&pc.id);
    assert_eq!(phone.h.screen_push(SIZE, false, 0, &DIMS), 2);
    let mut rx = pc.h.screen_view(&phone.id);
    let mut left = vec![];
    // The size was pushed before anyone was connected and still comes first.
    let (h, p) = packet(&mut rx, &mut left);
    assert_eq!((h.kind, &p[..]), (SIZE, &DIMS[..]));
    assert_eq!(phone.h.screen_push(VIDEO, false, 5, b"needs a key frame first"), 1);
    let big = vec![7u8; 300_000];
    assert_eq!(phone.h.screen_push(VIDEO, true, 6, &big), 0);
    assert_eq!(phone.h.screen_push(VIDEO, false, 7, b"next"), 0);
    let (h, p) = packet(&mut rx, &mut left);
    assert_eq!(h, Header { kind: VIDEO, key: true, len: big.len(), ms: 6 });
    assert!(p == big);
    let (h, p) = packet(&mut rx, &mut left);
    assert_eq!((h.key, h.ms, &p[..]), (false, 7, &b"next"[..]));
    drop(rx);
    gone(&phone, &pc.id);
    assert_eq!(phone.h.screen_push(VIDEO, true, 8, b"x"), 3);
}

#[test]
fn the_phone_can_stop() {
    let (pc, phone) = phone_and_pc();
    phone.h.screen_open(&pc.id);
    let mut rx = pc.h.screen_view(&phone.id);
    linked(&phone);
    phone.h.screen_close();
    while bytes(&mut rx).is_some() {}
    assert!(phone.quiet(|e| matches!(e, Event::ScreenGone { .. }), 300), "the app already knows");
}

#[test]
fn a_slow_viewer_makes_the_phone_drop_pictures() {
    let (pc, phone) = phone_and_pc();
    phone.h.screen_open(&pc.id);
    let mut rx = pc.h.screen_view(&phone.id);
    linked(&phone);
    // Nobody reads, so once the network is full the queue is too.
    let picture = vec![1u8; 1 << 20];
    assert_eq!(phone.h.screen_push(VIDEO, true, 0, &picture), 0);
    let mut sent = 0;
    while phone.h.screen_push(VIDEO, false, 1, &picture) == 0 {
        sent += 1;
        assert!(sent < 60, "it queued everything");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(phone.h.screen_push(VIDEO, false, 2, b"small"), 1, "useless without the one before");
    assert_eq!(phone.h.screen_push(VIDEO, true, 3, b"fresh"), 0);
    // The key frame took the place of everything that was still waiting.
    let (mut left, mut after) = (vec![], 0);
    loop {
        let (h, p) = packet(&mut rx, &mut left);
        if h.ms == 3 {
            assert_eq!(p, b"fresh");
            break;
        }
        assert!(h.kind == SIZE || p.len() == picture.len(), "packets must stay whole");
        after += 1;
    }
    assert!(after <= sent + 2 - 3 + 1, "{after} of {sent} came before the key frame");
    // Closing has to work while a write is stuck, too.
    phone.h.screen_push(VIDEO, true, 4, &vec![2u8; MAX_PACKET]);
    std::thread::sleep(Duration::from_millis(200));
    phone.h.screen_close();
    let end = Instant::now() + Duration::from_secs(5);
    while bytes(&mut rx).is_some() {
        assert!(Instant::now() < end);
    }
}

#[test]
fn oversize_packets_are_refused() {
    let (pc, phone) = phone_and_pc();
    phone.h.screen_open(&pc.id);
    let _rx = pc.h.screen_view(&phone.id);
    linked(&phone);
    assert_eq!(phone.h.screen_push(VIDEO, true, 0, &vec![0; MAX_PACKET + 1]), 1);
    assert_eq!(phone.h.screen_push(VIDEO, false, 0, b"x"), 1, "what follows depends on it");
    assert_eq!(phone.h.screen_push(SIZE, false, 0, b"too long"), 1);
    assert_eq!(phone.h.screen_push(9, false, 0, b"x"), 1);
    let mut h = [0u8; HEADER];
    h[0] = VIDEO;
    h[4..8].copy_from_slice(&(MAX_PACKET as u32 + 1).to_be_bytes());
    assert!(Header::parse(&h).is_err());
    h[4..8].copy_from_slice(&(MAX_PACKET as u32).to_be_bytes());
    assert!(Header::parse(&h).is_ok());
    h[4..8].fill(0);
    assert!(Header::parse(&h).is_err(), "an empty picture");
}

#[test]
fn only_the_approved_device_gets_a_link() {
    let (pc, phone) = phone_and_pc();
    let refused = |from: &Dev| {
        let mut rx = from.h.screen_view(&phone.id);
        assert!(bytes(&mut rx).is_none());
    };
    refused(&pc); // no session

    let other = Dev::new("Other computer");
    pair_these(&other, &phone);
    phone.h.screen_open(&pc.id);
    refused(&other); // paired, but someone else's session
    refused(&Dev::new("Stranger"));

    let mut rx = pc.h.screen_view(&phone.id);
    linked(&phone);
    refused(&pc); // one link is enough
    bytes(&mut rx).expect("the first link stays");

    // Turning the setting off ends the session, and nothing opens while it is off.
    allow_off(&phone);
    while bytes(&mut rx).is_some() {}
    phone.h.screen_open(&pc.id);
    refused(&pc);
}

fn allow_off(phone: &Dev) {
    phone.h.send(Command::Settings { settings: Settings { download_dir: phone.inbox().to_string_lossy().into(), ..Default::default() } });
    phone.wait(|e| matches!(e, Event::ScreenGone { .. }));
}

#[test]
fn unpairing_and_losing_the_link_end_the_session() {
    let (pc, phone) = phone_and_pc();
    phone.h.screen_open(&pc.id);
    let mut rx = pc.h.screen_view(&phone.id);
    linked(&phone);
    phone.h.send(Command::Unpair { id: pc.id.clone() });
    gone(&phone, &pc.id);
    while bytes(&mut rx).is_some() {}

    let (pc, phone) = phone_and_pc();
    phone.h.screen_open(&pc.id);
    let id = pc.id.clone();
    drop(pc); // before it ever connected
    gone(&phone, &id);
}

#[test]
fn settings_from_older_versions_keep_the_screen_off() {
    let s: Settings = serde_json::from_str(r#"{"clipboard":true,"media":false}"#).unwrap();
    assert!(!s.screen && s.clipboard && !s.media);
}
