//! Which addresses a script-reachable request may not connect to (private, loopback, link-local
//! and the like), for the core's `block_private` flag. No ESP-IDF types, so it builds and
//! tests on the host (`rustc --edition 2024 --test addr.rs`, run by CI).
//!
//! The check is on the resolved address, so a name that resolves to a private one is refused
//! too. Not wired in yet: the flag is not on main (branch net-safety); see `check_public`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};

pub fn is_private_v4(a: Ipv4Addr) -> bool {
    let [a0, a1, ..] = a.octets();
    a0 == 10
        || a0 == 127
        || a0 == 0
        || (a0 == 172 && (16..=31).contains(&a1))
        || (a0 == 192 && a1 == 168)
        || (a0 == 169 && a1 == 254)
        || (a0 == 100 && (64..=127).contains(&a1))
}

pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => is_private_v4(a),
        IpAddr::V6(a) => is_private_v6(a),
    }
}

fn is_private_v6(a: Ipv6Addr) -> bool {
    // ::ffff:a.b.c.d (and the deprecated ::a.b.c.d) are judged as the IPv4 address inside.
    if let Some(v4) = a.to_ipv4_mapped() {
        return is_private_v4(v4);
    }
    let s = a.segments();
    a.is_loopback()
        || a.is_unspecified()
        || (s[0] & 0xfe00) == 0xfc00 // fc00::/7
        || (s[0] & 0xffc0) == 0xfe80 // fe80::/10
        || (s[..6] == [0; 6] && s[6] != 0) // ::a.b.c.d compatible form
}

/// Resolve `host` and refuse it if any address is private (any, not the first: the connection
/// may use another). The connection itself resolves again, so a rebinding answer between the
/// two is possible; connect to the address checked here where the transport allows it.
pub fn check_public(host: &str, port: u16) -> Result<(), String> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?;
    let mut any = false;
    for a in addrs {
        any = true;
        if is_private(a.ip()) {
            return Err(format!("{host} resolves to a private address"));
        }
    }
    if any { Ok(()) } else { Err(format!("{host} did not resolve")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> bool {
        is_private(s.parse().unwrap())
    }

    #[test]
    fn private_ranges_are_refused() {
        for a in [
            "10.1.2.3", "127.0.0.1", "0.0.0.0", "172.16.0.1", "172.31.255.255", "192.168.0.1",
            "169.254.1.1", "100.64.0.1", "100.127.255.255", "::1", "::", "fc00::1", "fdff::1",
            "fe80::1", "febf::1", "::ffff:10.0.0.1", "::ffff:127.0.0.1", "::ffff:192.168.1.1",
            "::10.0.0.1",
        ] {
            assert!(p(a), "{a}");
        }
    }

    #[test]
    fn public_addresses_pass() {
        for a in [
            "8.8.8.8", "172.15.0.1", "172.32.0.1", "100.63.0.1", "100.128.0.1", "192.169.0.1",
            "169.253.0.1", "11.0.0.1", "2001:db8::1", "2606:4700::1", "fec0::1", "::ffff:8.8.8.8",
        ] {
            assert!(!p(a), "{a}");
        }
    }

    #[test]
    fn literals_resolve_without_a_network() {
        assert!(check_public("127.0.0.1", 80).is_err());
        assert!(check_public("[::1]", 80).is_err());
        assert!(check_public("192.168.1.1", 443).is_err());
        assert!(check_public("8.8.8.8", 443).is_ok());
    }
}
