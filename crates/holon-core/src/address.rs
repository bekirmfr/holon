//! Where a flow's calls go: what counts as a private address, which a flow needs granted
//! (`PrivateAddresses`) to reach, read the same by the host's outbound check, the deploy that
//! infers the need from the code, and the author's tools that show it.

use std::net::IpAddr;

/// Whether `ip` is somewhere a flow must not reach by default: this machine, its network, or a
/// cloud metadata service (OWASP's SSRF list). The host's outbound check refuses a call there
/// unless the deployment is granted private addresses, and a deploy infers that need from a host
/// written as one ([`is_private_host`]).
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local() // 169.254/16, cloud metadata included
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // 100.64/10, carrier-grade NAT
                || (a == 192 && b == 0 && v4.octets()[2] == 0) // 192.0.0/24, protocol assignments
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || a >= 240 // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let v4_at = |hi: u16, lo: u16| IpAddr::V4(std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8));
            // An IPv4 address carried inside one: private as it is. IPv4-compatible (::a.b.c.d,
            // deprecated, but a stack may still route it), and 6to4 (2002:aabb:ccdd::/48).
            if seg[..6] == [0, 0, 0, 0, 0, 0] && !v6.is_loopback() && !v6.is_unspecified() {
                return is_private_ip(v4_at(seg[6], seg[7]));
            }
            if seg[0] == 0x2002 && is_private_ip(v4_at(seg[1], seg[2])) {
                return true;
            }
            let first = seg[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // fc00::/7, unique local
                || (first & 0xffc0) == 0xfe80 // fe80::/10, link-local
                || seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] // 64:ff9b::/96, NAT64: an IPv4 address behind it
                || seg[..3] == [0x64, 0xff9b, 1] // 64:ff9b:1::/48, NAT64 for local use (RFC 8215)
                || seg[..2] == [0x2001, 0] // 2001::/32, Teredo: an IPv4 client hidden in it, unknowable here
                || seg[..2] == [0x2001, 0xdb8] // 2001:db8::/32, documentation: never a real host
        }
    }
}

/// Whether `host` (`name` or `name:port`, as a request's capability names it) is written as a
/// private address: `localhost` (or a name under it), or an IP [`is_private_ip`] holds private. A
/// name that only resolves to one is the network's to say, not the code's.
pub fn is_private_host(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    name == "localhost" || name.ends_with(".localhost") || name.parse::<IpAddr>().is_ok_and(is_private_ip)
}

/// What `root`'s calls say they need (docs/L4s/one-deploy-plan.md §3.1): plain HTTP to each host
/// it calls written `http://` (`PlainHttp`), and whether a host it calls is written as a private
/// address (`PrivateAddresses`). Inferred from the code, as its hosts are.
pub fn hosts_needs(root: &crate::Unit, resolver: &impl crate::Resolver) -> (std::collections::BTreeSet<String>, bool) {
    let hosts = crate::kind::hosts_of(root, resolver);
    let plain = hosts.iter().filter(|(_, plain)| **plain).map(|(h, _)| h.clone()).collect();
    (plain, hosts.keys().any(|h| is_private_host(h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_private_as_written() {
        for (host, private) in [
            ("localhost", true),
            ("localhost:8080", true),
            ("app.localhost", true),
            ("127.0.0.1:9000", true),
            ("192.168.1.20:8080", true),
            ("10.0.0.5", true),
            ("169.254.169.254", true),
            ("8.8.8.8", false),
            ("api.example.com", false),
            ("db.internal", false),
            ("localhost.example.com", false),
        ] {
            assert_eq!(is_private_host(host), private, "{host}");
        }
    }
}
