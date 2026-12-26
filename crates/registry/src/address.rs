use std::io;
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

pub(crate) async fn look_up(name: String, port: u16) -> io::Result<Vec<IpAddr>> {
    let found = tokio::net::lookup_host((name, port)).await?;
    Ok(found.map(|place| place.ip()).collect())
}

pub(crate) fn is_local_name(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost")
}

pub(crate) fn is_closed(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => is_closed_v4(v4),
        IpAddr::V6(v6) => is_closed_v6(v6),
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
