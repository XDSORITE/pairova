//! Interfaces, sockets and picking the best route to a device.

use socket2::{SockRef, TcpKeepalive};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    // Worst to best.
    Virtual,
    Vpn,
    Wifi,
    WifiDirect,
    Wired,
    Local,
}

impl Link {
    pub fn label(self) -> &'static str {
        match self {
            Link::Virtual => "Virtual network",
            Link::Vpn => "VPN",
            Link::Wifi => "Wi-Fi",
            Link::WifiDirect => "Wi-Fi Direct",
            Link::Wired => "Ethernet",
            Link::Local => "This computer",
        }
    }
}

pub struct Iface {
    pub ip: IpAddr,
    pub broadcast: Option<Ipv4Addr>,
    pub link: Link,
}

pub fn classify(name: &str) -> Link {
    let n = name.to_ascii_lowercase();
    let has = |list: &[&str]| list.iter().any(|p| n.contains(p));
    let starts = |list: &[&str]| list.iter().any(|p| n.starts_with(p));
    if starts(&["p2p"]) || n.contains("local area connection*") {
        Link::WifiDirect
    } else if starts(&["docker", "veth", "br-", "virbr", "vmnet", "vbox", "lxc", "cni", "flannel", "podman", "waydroid"])
        || has(&["vethernet", "virtualbox", "vmware"])
    {
        Link::Virtual
    } else if starts(&["tun", "tap", "wg", "ppp", "zt", "utun", "rmnet", "ccmni"]) || has(&["tailscale", "vpn", "wireguard", "zerotier"]) {
        Link::Vpn
    } else if starts(&["wl", "ap", "swlan"]) || has(&["wi-fi", "wifi", "wireless"]) {
        Link::Wifi
    } else {
        Link::Wired
    }
}

/// Usable interfaces. Container bridges are left out: they only ever lead back to this machine.
pub fn interfaces() -> Vec<Iface> {
    let mut v: Vec<Iface> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter(|i| !["docker", "veth", "br-", "rmnet", "ccmni"].iter().any(|p| i.name.starts_with(p)))
        .filter_map(|i| {
            let link = classify(&i.name);
            match i.addr {
                if_addrs::IfAddr::V4(a) if !a.ip.is_link_local() => {
                    Some(Iface { ip: a.ip.into(), broadcast: a.broadcast, link })
                }
                if_addrs::IfAddr::V6(a) if a.ip.segments()[0] & 0xffc0 != 0xfe80 => {
                    Some(Iface { ip: a.ip.into(), broadcast: None, link })
                }
                _ => None,
            }
        })
        .collect();
    v.sort_by(|a, b| b.link.cmp(&a.link).then(a.ip.is_ipv6().cmp(&b.ip.is_ipv6())));
    v.truncate(16);
    v
}

pub fn local_addrs() -> Vec<String> {
    interfaces().iter().map(|i| i.ip.to_string()).collect()
}

fn link_of(local: IpAddr) -> Link {
    if local.is_loopback() {
        return Link::Local;
    }
    interfaces().iter().find(|i| i.ip == local).map_or(Link::Wired, |i| i.link)
}

/// Notice dead links without waking a phone's radio more than necessary.
pub fn tune(s: &TcpStream) {
    let _ = s.set_nodelay(true);
    // Computers do the asking. A phone that asks too would only wake itself up more often.
    let quiet = if cfg!(target_os = "android") { 900 } else { 240 };
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(quiet)).with_interval(Duration::from_secs(15));
    let sock = SockRef::from(s);
    let _ = sock.set_tcp_keepalive(&ka);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = sock.set_tcp_user_timeout(Some(Duration::from_secs(20)));
}

/// For the link that carries a screen: data waiting in the system is delay, and a dead link must show soon.
pub fn for_screen(s: &TcpStream) {
    let sock = SockRef::from(s);
    let _ = sock.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(10)).with_interval(Duration::from_secs(5)));
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let _ = sock.set_tcp_notsent_lowat(32 * 1024);
        // Also what is on its way. A slow router would otherwise collect seconds of it.
        let _ = sock.set_send_buffer_size(64 * 1024);
    }
}

pub struct Route {
    pub stream: TcpStream,
    pub link: Link,
    pub rtt: Duration,
}

/// Dial every address at once and return the ones that answered, best first.
///
/// The first answer starts a short grace period so a slightly slower but better link, such as
/// Ethernet next to Wi-Fi, still gets a chance to show up.
pub async fn dial(addrs: Vec<SocketAddr>) -> Vec<Route> {
    let mut set = JoinSet::new();
    for a in addrs {
        set.spawn(async move {
            let t = Instant::now();
            let stream = timeout(Duration::from_secs(3), TcpStream::connect(a)).await.ok()?.ok()?;
            let rtt = t.elapsed();
            tune(&stream);
            let link = link_of(stream.local_addr().ok()?.ip());
            Some(Route { stream, link, rtt })
        });
    }
    let mut out: Vec<Route> = Vec::new();
    let mut deadline = Instant::now() + Duration::from_secs(3);
    while let Ok(Some(r)) = tokio::time::timeout_at(deadline.into(), set.join_next()).await {
        if let Ok(Some(route)) = r {
            if out.is_empty() {
                deadline = Instant::now() + Duration::from_millis(150);
            }
            out.push(route);
        }
    }
    out.sort_by(|a, b| b.link.cmp(&a.link).then(a.rtt.cmp(&b.rtt)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_names() {
        for (name, link) in [
            ("wlp2s0", Link::Wifi),
            ("Wi-Fi 2", Link::Wifi),
            ("wlan0", Link::Wifi),
            ("enp3s0", Link::Wired),
            ("Ethernet", Link::Wired),
            ("p2p-wlan0-0", Link::WifiDirect),
            ("Local Area Connection* 10", Link::WifiDirect),
            ("tailscale0", Link::Vpn),
            ("vEthernet (WSL)", Link::Virtual),
        ] {
            assert_eq!(classify(name), link, "{name}");
        }
        assert!(Link::Wired > Link::WifiDirect && Link::WifiDirect > Link::Wifi && Link::Wifi > Link::Vpn);
    }
}
