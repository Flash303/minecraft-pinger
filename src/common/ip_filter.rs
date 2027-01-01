use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Decides whether an IP may be pinged.
pub type IpFilter = dyn Fn(IpAddr) -> bool + Send + Sync;

/// `(network, prefix length)`
const NON_PUBLIC_IPV4: [(Ipv4Addr, u32); 13] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),       // this network
    (Ipv4Addr::new(10, 0, 0, 0), 8),      // private
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // carrier-grade NAT
    (Ipv4Addr::new(127, 0, 0, 0), 8),     // loopback
    (Ipv4Addr::new(169, 254, 0, 0), 16),  // link-local, cloud metadata
    (Ipv4Addr::new(172, 16, 0, 0), 12),   // private
    (Ipv4Addr::new(192, 0, 0, 0), 24),    // IETF protocols
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // documentation
    (Ipv4Addr::new(192, 168, 0, 0), 16),  // private
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // benchmarking
    (Ipv4Addr::new(198, 51, 100, 0), 24), // documentation
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // documentation
    (Ipv4Addr::new(224, 0, 0, 0), 3),     // multicast, reserved, broadcast
];

/// `(network, prefix length)`
const NON_PUBLIC_IPV6: [(Ipv6Addr, u32); 8] = [
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 8), // loopback, local NAT64, reserved
    (Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, 0, 0), 8), // discard-only, reserved
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 24), // Teredo, benchmarking, ORCHID
    (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32), // documentation
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7), // unique local
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10), // link-local
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10), // site-local
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8), // multicast
];

/// Whether the IP belongs to the public internet: not private, loopback,
/// link-local, multicast nor reserved.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_ipv4(ip),
        IpAddr::V6(ip) => match embedded_ipv4(ip) {
            Some(ip) => is_public_ipv4(ip),
            None => is_public_ipv6(ip),
        },
    }
}

/// The IPv4 that is really reached: IPv4-mapped, NAT64 or 6to4 address.
fn embedded_ipv4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    match ip.segments() {
        [0, 0, 0, 0, 0, 0xffff, high, low]
        | [0x0064, 0xff9b, 0, 0, 0, 0, high, low]
        | [0x2002, high, low, ..] => {
            let [a, b] = high.to_be_bytes();
            let [c, d] = low.to_be_bytes();
            Some(Ipv4Addr::new(a, b, c, d))
        }
        _ => None,
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    !NON_PUBLIC_IPV4.iter().any(|(network, prefix_len)| {
        let host_bits = Ipv4Addr::BITS - prefix_len;
        ip.to_bits() >> host_bits == network.to_bits() >> host_bits
    })
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    !NON_PUBLIC_IPV6.iter().any(|(network, prefix_len)| {
        let host_bits = Ipv6Addr::BITS - prefix_len;
        ip.to_bits() >> host_bits == network.to_bits() >> host_bits
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn allowed(s: &str) -> bool {
        is_public_ip(s.parse::<IpAddr>().unwrap())
    }

    #[test]
    fn rejects_private_and_reserved_ipv4() {
        assert!(!allowed("127.0.0.1"));
        assert!(!allowed("10.0.0.1"));
        assert!(!allowed("172.16.0.1"));
        assert!(!allowed("172.31.255.255"));
        assert!(!allowed("192.168.1.1"));
        assert!(!allowed("169.254.169.254"));
        assert!(!allowed("0.0.0.0"));
        assert!(!allowed("255.255.255.255"));
        assert!(!allowed("100.64.0.1"));
        assert!(!allowed("192.0.2.1"));
        assert!(!allowed("198.51.100.7"));
        assert!(!allowed("203.0.113.9"));
        assert!(!allowed("198.18.0.1"));
        assert!(!allowed("224.0.0.1"));
        assert!(!allowed("240.0.0.1"));
        assert!(!allowed("192.0.0.8"));
    }

    #[test]
    fn accepts_public_ipv4() {
        assert!(allowed("8.8.8.8"));
        assert!(allowed("1.1.1.1"));
        assert!(allowed("51.75.20.104"));
        assert!(allowed("172.32.0.1"));
        assert!(allowed("100.128.0.1"));
        assert!(allowed("9.9.9.9"));
    }

    #[test]
    fn rejects_private_and_reserved_ipv6() {
        assert!(!allowed("::1"));
        assert!(!allowed("::"));
        assert!(!allowed("fe80::1"));
        assert!(!allowed("fc00::1"));
        assert!(!allowed("fd12:3456:789a::1"));
        assert!(!allowed("ff02::1"));
        assert!(!allowed("2001:db8::1"));
        assert!(!allowed("2001::1"));
        assert!(!allowed("::ffff:127.0.0.1"));
        assert!(!allowed("::ffff:10.0.0.1"));
        assert!(!allowed("::ffff:169.254.169.254"));
    }

    #[test]
    fn accepts_public_ipv6() {
        assert!(allowed("2606:4700:4700::1111"));
        assert!(allowed("2001:4860:4860::8888"));
        assert!(allowed("::ffff:8.8.8.8"));
    }

    #[test]
    fn checks_the_ipv4_embedded_in_ipv6() {
        for prefix in ["::ffff:", "64:ff9b::"] {
            assert!(!allowed(&format!("{prefix}10.0.0.1")));
            assert!(!allowed(&format!("{prefix}127.0.0.1")));
            assert!(!allowed(&format!("{prefix}169.254.169.254")));
            assert!(allowed(&format!("{prefix}8.8.8.8")));
        }
        assert!(!allowed("2002:a00:1::1"));
        assert!(!allowed("2002:7f00:1::1"));
        assert!(allowed("2002:808:808::1"));
    }

    #[test]
    fn rejects_local_nat64_and_site_local() {
        assert!(!allowed("64:ff9b:1::8.8.8.8"));
        assert!(!allowed("fec0::1"));
        assert!(!allowed("feff::1"));
    }

    #[test]
    fn test_ipv4_edge_cases() {
        assert!(!allowed("10.255.255.255"));
        assert!(allowed("172.15.255.255"));
        assert!(!allowed("172.16.0.0"));
        assert!(!allowed("172.31.255.255"));
        assert!(allowed("172.32.0.0"));
        assert!(allowed("192.167.255.255"));
        assert!(allowed("192.169.0.0"));
        assert!(allowed("169.253.255.255"));
        assert!(allowed("169.255.0.0"));
        assert!(allowed("100.63.255.255"));
        assert!(!allowed("100.127.255.255"));
        assert!(allowed("100.128.0.0"));
    }

    #[test]
    fn test_ipv6_edge_cases() {
        assert!(!allowed("::ffff:192.168.1.1"));
        assert!(!allowed("2001:0:0:1::1"));
        assert!(allowed("2001:200::1"));
        assert!(!allowed("2001:db8:1::1"));
    }
}
