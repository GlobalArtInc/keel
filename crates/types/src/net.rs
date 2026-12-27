use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const NAT64: [u16; 6] = [0x64, 0xff9b, 0, 0, 0, 0];
const NAT64_LOCAL: [u16; 3] = [0x64, 0xff9b, 1];
const NAT64_LAYOUTS: [[usize; 4]; 4] = [
    [6, 7, 9, 10],
    [7, 9, 10, 11],
    [9, 10, 11, 12],
    [12, 13, 14, 15],
];
const SIX_TO_FOUR: u16 = 0x2002;
const METADATA_V4: [Ipv4Addr; 3] = [
    Ipv4Addr::new(100, 100, 100, 200),
    Ipv4Addr::new(168, 63, 129, 16),
    Ipv4Addr::new(192, 0, 0, 192),
];
const METADATA_V6: [Ipv6Addr; 5] = [
    Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254),
    Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23),
    Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254),
    Ipv6Addr::new(0xfd00, 0x42, 0, 0, 0, 0, 0, 0x42),
    Ipv6Addr::new(0xfd00, 0xa9fe, 0xa9fe, 0, 0, 0, 0, 1),
];

pub fn is_local_name(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost")
}

pub fn is_closed(address: IpAddr) -> bool {
    is_metadata(address)
        || match address.to_canonical() {
            IpAddr::V4(v4) => is_closed_v4(v4),
            IpAddr::V6(v6) => is_closed_v6(v6),
        }
}

fn is_metadata(address: IpAddr) -> bool {
    falls(
        address,
        |v4| METADATA_V4.contains(&v4),
        |v6| METADATA_V6.contains(&v6),
    )
}

pub fn is_private(address: IpAddr) -> bool {
    falls(address, is_private_v4, is_private_v6)
}

pub fn is_loopback(address: IpAddr) -> bool {
    address.to_canonical().is_loopback()
}

pub fn is_inside(address: IpAddr) -> bool {
    is_loopback(address)
        || match address.to_canonical() {
            IpAddr::V4(v4) => is_private_v4(v4),
            IpAddr::V6(v6) => is_private_v6(v6),
        }
}

fn falls(address: IpAddr, v4: fn(Ipv4Addr) -> bool, v6: fn(Ipv6Addr) -> bool) -> bool {
    match address.to_canonical() {
        IpAddr::V4(place) => v4(place),
        IpAddr::V6(place) => v6(place) || carried(place).into_iter().any(v4),
    }
}

fn is_private_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    v4.is_private()
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (18..20).contains(&b))
        || [a, b, c] == [192, 0, 0]
}

fn is_private_v6(v6: Ipv6Addr) -> bool {
    v6.is_unique_local() || v6.segments()[0] & 0xffc0 == 0xfec0
}

fn carried(v6: Ipv6Addr) -> Vec<Ipv4Addr> {
    let [a, b, c, d, e, f, ..] = v6.segments();
    if [a, b, c, d, e, f] == NAT64 {
        vec![within(v6, [12, 13, 14, 15])]
    } else if a == SIX_TO_FOUR {
        vec![within(v6, [2, 3, 4, 5])]
    } else if [a, b, c] == NAT64_LOCAL {
        NAT64_LAYOUTS.map(|layout| within(v6, layout)).to_vec()
    } else {
        Vec::new()
    }
}

fn is_closed_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback()
        || v4.is_link_local()
        || is_nowhere(v4)
        || v4.is_multicast()
        || v4.is_broadcast()
}

fn is_closed_v6(v6: Ipv6Addr) -> bool {
    let [a, b, c, d, e, f, ..] = v6.segments();
    if [a, b, c, d, e, f] == NAT64 {
        return is_closed_v4(within(v6, [12, 13, 14, 15]));
    }
    if a == SIX_TO_FOUR {
        return is_closed_v4(within(v6, [2, 3, 4, 5]));
    }
    if [a, b, c] == NAT64_LOCAL {
        let read = NAT64_LAYOUTS.map(|layout| within(v6, layout));
        return read.iter().all(|v4| is_nowhere(*v4))
            || read.iter().any(|v4| !is_nowhere(*v4) && is_closed_v4(*v4));
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_unicast_link_local()
        || v6.is_multicast()
        || v6.to_ipv4().is_some()
}

fn is_nowhere(v4: Ipv4Addr) -> bool {
    v4.octets()[0] == 0
}

fn within(v6: Ipv6Addr, places: [usize; 4]) -> Ipv4Addr {
    let octets = v6.octets();
    Ipv4Addr::from(places.map(|place| octets[place]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_inside_by_itself_and_not_by_what_it_carries() {
        for (text, private, inside) in [
            ("10.0.0.7", true, true),
            ("::ffff:192.168.1.5", true, true),
            ("fd00::7", true, true),
            ("127.0.0.1", false, true),
            ("::1", false, true),
            ("198.51.100.7", false, false),
            ("2001:db8::7", false, false),
            ("64:ff9b::a00:7", true, false),
            ("2002:a00:7::1", true, false),
            ("100.63.255.255", false, false),
            ("100.64.0.0", true, true),
            ("100.127.255.255", true, true),
            ("100.128.0.0", false, false),
            ("198.17.255.255", false, false),
            ("198.18.0.0", true, true),
            ("198.19.255.255", true, true),
            ("198.20.0.0", false, false),
            ("192.0.0.0", true, true),
            ("192.0.0.255", true, true),
            ("192.0.1.0", false, false),
        ] {
            let address = text.parse().unwrap();
            assert_eq!(
                (is_private(address), is_inside(address)),
                (private, inside),
                "{text}"
            );
        }
    }
}
