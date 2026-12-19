//! Which addresses the phone link listens on and which peers it accepts.
//! Only a Tailscale (tailnet) address and a private LAN address are ever
//! bound, never `0.0.0.0`, `::` or a public address, and a connection is
//! accepted only from a peer in the same kind of network as the address it
//! reached. The addresses are the ones the routing table would use to
//! reach Tailscale's resolver and the internet; finding them sends nothing
//! (a UDP `connect` only picks a route).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

/// Where an address lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Tailscale: 100.64.0.0/10 or fd7a:115c:a1e0::/48 (WireGuard underneath).
    Tailnet,
    /// RFC 1918 or a unique local IPv6 address.
    Private,
    Loopback,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Tailnet => "tailnet",
            Kind::Private => "private",
            Kind::Loopback => "loopback",
            Kind::Other => "other",
        }
    }
}

/// The kind of `ip` (an IPv4-mapped IPv6 address counts as its IPv4).
pub fn classify(ip: IpAddr) -> Kind {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => classify_v4(v4),
            None => classify_v6(v6),
        },
    }
}

fn classify_v4(ip: Ipv4Addr) -> Kind {
    let [a, b, ..] = ip.octets();
    if ip.is_loopback() {
        Kind::Loopback
    } else if a == 100 && (64..128).contains(&b) {
        Kind::Tailnet
    } else if ip.is_private() {
        Kind::Private
    } else {
        Kind::Other
    }
}

fn classify_v6(ip: Ipv6Addr) -> Kind {
    let s = ip.segments();
    if ip.is_loopback() {
        Kind::Loopback
    } else if s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 {
        Kind::Tailnet
    } else if s[0] & 0xfe00 == 0xfc00 {
        Kind::Private
    } else {
        Kind::Other
    }
}

/// Whether a peer at `peer` may talk to the listener bound to `local`.
pub fn peer_allowed(local: IpAddr, peer: IpAddr) -> bool {
    let kind = classify(local);
    kind != Kind::Other && classify(peer) == kind
}

/// The source address the routing table picks to reach `target`.
fn route_source(target: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = match target {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.connect(target).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// The addresses to listen on now: this Mac's tailnet addresses and its
/// private LAN address, when it has them.
pub fn listen_addresses() -> Vec<IpAddr> {
    let probes: [(SocketAddr, Kind); 3] = [
        // Tailscale's MagicDNS resolver, reachable only through the tailnet.
        ((Ipv4Addr::new(100, 100, 100, 100), 53).into(), Kind::Tailnet),
        ((Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53), 53).into(), Kind::Tailnet),
        // The default route: the LAN address unless traffic leaves through an exit node.
        ((Ipv4Addr::new(192, 0, 2, 1), 9).into(), Kind::Private),
    ];
    let mut out = Vec::new();
    for (target, want) in probes {
        if let Some(ip) = route_source(target).filter(|ip| classify(*ip) == want && !out.contains(ip)) {
            out.push(ip);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn kinds() {
        assert_eq!(classify(ip("100.68.218.124")), Kind::Tailnet);
        assert_eq!(classify(ip("100.128.0.1")), Kind::Other);
        assert_eq!(classify(ip("100.63.255.255")), Kind::Other);
        assert_eq!(classify(ip("fd7a:115c:a1e0::e63b:da7e")), Kind::Tailnet);
        assert_eq!(classify(ip("10.88.88.34")), Kind::Private);
        assert_eq!(classify(ip("172.31.0.1")), Kind::Private);
        assert_eq!(classify(ip("192.168.64.1")), Kind::Private);
        assert_eq!(classify(ip("fd00::1")), Kind::Private);
        assert_eq!(classify(ip("::ffff:10.0.0.1")), Kind::Private);
        assert_eq!(classify(ip("8.8.8.8")), Kind::Other);
        assert_eq!(classify(ip("2001:4860::1")), Kind::Other);
        assert_eq!(classify(ip("127.0.0.1")), Kind::Loopback);
    }

    #[test]
    fn peers_must_share_the_listeners_network() {
        assert!(peer_allowed(ip("100.68.218.124"), ip("100.101.1.2")));
        assert!(peer_allowed(ip("100.68.218.124"), ip("fd7a:115c:a1e0::1")));
        assert!(!peer_allowed(ip("100.68.218.124"), ip("10.88.88.10")));
        assert!(peer_allowed(ip("10.88.88.34"), ip("10.88.88.10")));
        assert!(!peer_allowed(ip("10.88.88.34"), ip("8.8.8.8")));
        assert!(!peer_allowed(ip("8.8.4.4"), ip("8.8.8.8")));
    }

    #[test]
    fn listen_addresses_are_never_public_or_unspecified() {
        for ip in listen_addresses() {
            assert!(matches!(classify(ip), Kind::Tailnet | Kind::Private));
            assert!(!ip.is_unspecified());
        }
    }

    proptest! {
        #[test]
        fn public_peers_are_never_allowed(local in any::<IpAddr>(), peer in any::<IpAddr>()) {
            if classify(peer) == Kind::Other || classify(local) == Kind::Other {
                prop_assert!(!peer_allowed(local, peer));
            }
        }
    }
}
