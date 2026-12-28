//! Finding devices on the local network with small UDP beacons.
//!
//! A beacon is only a hint about where a device might be. Nothing is trusted until the TLS
//! connection proves which device answered.

use crate::{net, wire::Kind, PORT};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};
use tokio::net::UdpSocket;

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 71, 10);

#[derive(Serialize, Deserialize)]
pub struct Beacon {
    /// Protocol version, and the marker that this is ours.
    pub pairova: u32,
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub port: u16,
    /// Asking others to answer.
    pub q: bool,
}

pub fn open(port: u16) -> io::Result<UdpSocket> {
    let make = |port| -> io::Result<UdpSocket> {
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_broadcast(true)?;
        s.set_nonblocking(true)?;
        s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
        UdpSocket::from_std(s.into())
    };
    // Without the usual port we can still ask and hear direct answers.
    make(port).or_else(|_| make(0))
}

pub fn join(s: &UdpSocket) {
    for i in net::interfaces() {
        if let IpAddr::V4(ip) = i.ip {
            let _ = s.join_multicast_v4(GROUP, ip);
        }
    }
}

pub fn parse(b: &[u8]) -> Option<Beacon> {
    let b: Beacon = serde_json::from_slice(b).ok()?;
    let valid = b.pairova == 1 && b.port != 0 && b.id.len() == 32 && b.id.bytes().all(|c| c.is_ascii_hexdigit());
    valid.then_some(b)
}

/// Announce on every network, plus directly to addresses that worked before.
pub async fn announce(s: &UdpSocket, b: &Beacon, known: &[IpAddr]) {
    let Ok(data) = serde_json::to_vec(b) else { return };
    let mut to: Vec<IpAddr> = vec![Ipv4Addr::BROADCAST.into(), GROUP.into()];
    to.extend(net::interfaces().iter().filter_map(|i| i.broadcast).map(IpAddr::from));
    to.extend(known.iter().filter(|a| a.is_ipv4()));
    to.sort();
    to.dedup();
    for a in to {
        let _ = s.send_to(&data, (a, PORT)).await;
    }
}
