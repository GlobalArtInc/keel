use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv6Addr};
use std::path::Path;

use ipnet::IpNet;

use crate::sockets::address_of;

const UP: u32 = 0x0001;
const REJECT: u32 = 0x0200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) network: IpNet,
    pub(crate) interface: String,
    is_alive: bool,
}

pub(crate) fn hops(base: &Path) -> Result<Vec<Hop>, String> {
    let mut hops = Vec::new();
    for (name, is_always_there, heading, hop) in [
        ("route", true, 1, hop_v4 as fn(&str) -> Option<Hop>),
        ("ipv6_route", false, 0, hop_v6 as fn(&str) -> Option<Hop>),
    ] {
        let path = base.join("proc/net").join(name);
        let table = match fs::read_to_string(&path) {
            Ok(table) => table,
            Err(error) if error.kind() == ErrorKind::NotFound && !is_always_there => continue,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        for line in table.lines().skip(heading) {
            let hop =
                hop(line).ok_or_else(|| format!("{}: a line is not understood", path.display()))?;
            if hop.is_alive {
                hops.push(hop);
            }
        }
    }
    Ok(hops)
}

fn hop_v4(line: &str) -> Option<Hop> {
    let parts: Vec<&str> = line.split_ascii_whitespace().collect();
    let [interface, address, _, flags, _, _, _, mask, ..] = parts[..] else {
        return None;
    };
    let prefix = ipnet::ip_mask_to_prefix(address_of(mask)?).ok()?;
    let network = IpNet::new(address_of(address)?, prefix).ok()?;
    hop(network, interface, flags)
}

fn hop_v6(line: &str) -> Option<Hop> {
    let parts: Vec<&str> = line.split_ascii_whitespace().collect();
    let [address, prefix, _, _, _, _, _, _, flags, interface] = parts[..] else {
        return None;
    };
    let address: IpAddr = Ipv6Addr::from(u128::from_str_radix(address, 16).ok()?).into();
    let network = IpNet::new(address, u8::from_str_radix(prefix, 16).ok()?).ok()?;
    hop(network, interface, flags)
}

fn hop(network: IpNet, interface: &str, flags: &str) -> Option<Hop> {
    let flags = u32::from_str_radix(flags, 16).ok()?;
    Some(Hop {
        network,
        interface: interface.to_owned(),
        is_alive: flags & UP != 0 && flags & REJECT == 0,
    })
}
