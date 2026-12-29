//! A phone's screen on its way to a computer: packets, and the phone's short queue.
//!
//! Nothing here runs or takes memory until an app opens a session.

use crate::tls::Stream;
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};

pub const HEADER: usize = 12;
/// Larger packets are refused on both ends.
pub const MAX_PACKET: usize = 4 << 20;
/// Packet types.
pub const SIZE: u8 = 1;
pub const VIDEO: u8 = 2;
/// More would only add delay.
const QUEUE: usize = 3;

/// Answers of [`push`](Shared::push).
const QUEUED: u8 = 0;
const DROPPED: u8 = 1;
const NOBODY: u8 = 2;
const OVER: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: u8,
    pub key: bool,
    pub len: usize,
    pub ms: u32,
}

impl Header {
    fn encode(&self) -> [u8; HEADER] {
        let mut b = [0; HEADER];
        b[0] = self.kind;
        b[1] = self.key as u8;
        b[4..8].copy_from_slice(&(self.len as u32).to_be_bytes());
        b[8..].copy_from_slice(&self.ms.to_be_bytes());
        b
    }

    /// The bytes come from another device. Fails for anything that isn't a packet of a sensible size.
    pub fn parse(b: &[u8; HEADER]) -> io::Result<Self> {
        let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let h = Self { kind: b[0], key: b[1] & 1 == 1, len: n(4) as usize, ms: n(8) };
        let ok = match h.kind {
            SIZE => h.len == 4,
            VIDEO => (1..=MAX_PACKET).contains(&h.len),
            _ => h.len <= MAX_PACKET, // from a newer version, to be skipped
        };
        if ok {
            Ok(h)
        } else {
            Err(io::Error::new(io::ErrorKind::InvalidData, "bad packet"))
        }
    }
}

struct Session {
    id: String,
    /// Tells this session apart from a later one with the same device.
    round: u64,
    linked: bool,
    /// Drop pictures until the next key frame.
    skip: bool,
    /// Every viewer has to hear the size first, also one that connects late.
    size: Option<Vec<u8>>,
    queue: VecDeque<Vec<u8>>,
    wake: Arc<Notify>,
    /// Also interrupts a write that is stuck on a dead link.
    over: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    now: Option<Session>,
    rounds: u64,
}

/// The one open session, shared by the app's encoder thread and the network.
#[derive(Clone, Default)]
pub(crate) struct Shared(Arc<Mutex<Inner>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    pub fn open(&self, id: &str) {
        self.close();
        let mut s = self.lock();
        s.rounds += 1;
        let round = s.rounds;
        s.now = Some(Session { id: id.into(), round, linked: false, skip: true, size: None, queue: VecDeque::new(), wake: Arc::default(), over: Arc::default() });
    }

    /// Ends the session and returns whose it was.
    pub fn close(&self) -> Option<String> {
        self.close_if(|_| true)
    }

    /// Ends the session if it belongs to this device.
    pub fn close_for(&self, id: &str) -> bool {
        self.close_if(|s| s.id == id).is_some()
    }

    fn close_if(&self, f: impl Fn(&Session) -> bool) -> Option<String> {
        let mut s = self.lock();
        if !s.now.as_ref().is_some_and(f) {
            return None;
        }
        let old = s.now.take()?;
        old.over.notify_one();
        Some(old.id)
    }

    pub fn push(&self, kind: u8, key: bool, ms: u32, data: &[u8]) -> u8 {
        let mut s = self.lock();
        let Some(s) = &mut s.now else { return OVER };
        let head = Header { kind, key: key && kind == VIDEO, len: data.len(), ms };
        if !matches!(kind, SIZE | VIDEO) || Header::parse(&head.encode()).is_err() {
            s.skip = true;
            return DROPPED;
        }
        let packet = || [&head.encode()[..], data].concat();
        if kind == SIZE {
            s.size = Some(packet());
            // What is still waiting has the old shape.
            s.queue.clear();
            s.skip = true;
        }
        if !s.linked {
            return NOBODY;
        }
        if kind == VIDEO {
            if key {
                // A key frame needs nothing before it, so skip what hasn't left yet.
                s.queue.retain(|p| p[0] == SIZE);
                s.skip = false;
            } else if s.skip || s.queue.len() >= QUEUE {
                s.skip = true;
                return DROPPED;
            }
        }
        s.queue.push_back(packet());
        s.wake.notify_one();
        QUEUED
    }

    /// Claim the session for a link that just came in. Only the first one gets it.
    fn link(&self, id: &str) -> Option<(u64, Arc<Notify>, Arc<Notify>)> {
        let mut s = self.lock();
        let s = s.now.as_mut().filter(|s| s.id == id && !s.linked)?;
        s.linked = true;
        s.queue.extend(s.size.clone());
        Some((s.round, s.wake.clone(), s.over.clone()))
    }

    /// `None` once the session is over.
    fn next(&self, round: u64) -> Option<Option<Vec<u8>>> {
        self.lock().now.as_mut().filter(|s| s.round == round).map(|s| s.queue.pop_front())
    }

    /// Write packets until either side stops. Returns true if the viewer was the one to leave.
    pub async fn serve(&self, s: Stream, id: &str) -> bool {
        let Some((round, wake, over)) = self.link(id) else { return false };
        let (mut rd, mut wr) = tokio::io::split(s);
        let write = async {
            loop {
                match self.next(round) {
                    None => break,
                    Some(None) => wake.notified().await,
                    Some(Some(p)) => {
                        if wr.write_all(&p).await.is_err() || wr.flush().await.is_err() {
                            break;
                        }
                    }
                }
            }
        };
        // The viewer never says anything, so this only ends when it leaves.
        let gone = async { drop(rd.read_u8().await) };
        tokio::select! { _ = write => {}, _ = gone => {}, _ = over.notified() => {} }
        self.close_if(|s| s.round == round).is_some()
    }
}
