use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use keel_guard_rules::rules::Protocol;

const TABLES: [(&str, Protocol, bool); 4] = [
    ("tcp", Protocol::Tcp, true),
    ("tcp6", Protocol::Tcp, false),
    ("udp", Protocol::Udp, true),
    ("udp6", Protocol::Udp, false),
];
const ESTABLISHED: u8 = 0x01;
const UNCONNECTED: u8 = 0x07;
const LISTENING: u8 = 0x0A;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) protocol: Protocol,
    pub(crate) local: SocketAddr,
    pub(crate) peer: SocketAddr,
    pub(crate) inode: u64,
    state: u8,
}

impl Socket {
    pub(crate) fn is_listening(&self) -> bool {
        self.state
            == match self.protocol {
                Protocol::Tcp => LISTENING,
                Protocol::Udp => UNCONNECTED,
            }
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.protocol == Protocol::Tcp && self.state == ESTABLISHED
    }
}

pub(crate) fn sockets(base: &Path) -> Result<Vec<Socket>, String> {
    let mut sockets = Vec::new();
    for (name, protocol, is_always_there) in TABLES {
        let path = base.join("proc/net").join(name);
        let table = match fs::read_to_string(&path) {
            Ok(table) => table,
            Err(error) if error.kind() == ErrorKind::NotFound && !is_always_there => continue,
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        for line in table.lines().skip(1) {
            let socket = socket(line, protocol)
                .ok_or_else(|| format!("{}: a line is not understood", path.display()))?;
            sockets.push(socket);
        }
    }
    Ok(sockets)
}

fn socket(line: &str, protocol: Protocol) -> Option<Socket> {
    let parts: Vec<&str> = line.split_ascii_whitespace().collect();
    Some(Socket {
        protocol,
        local: end(parts.get(1)?)?,
        peer: end(parts.get(2)?)?,
        state: u8::from_str_radix(parts.get(3)?, 16).ok()?,
        inode: parts.get(9)?.parse().ok()?,
    })
}

fn end(written: &str) -> Option<SocketAddr> {
    let (address, port) = written.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    Some(SocketAddr::new(address_of(address)?, port))
}

pub(crate) fn address_of(digits: &str) -> Option<IpAddr> {
    let word = |place: usize| {
        let digits = digits.get(place * 8..(place + 1) * 8)?;
        u32::from_str_radix(digits, 16).ok().map(u32::to_ne_bytes)
    };
    match digits.len() {
        8 => word(0).map(IpAddr::from),
        32 => {
            let words = [word(0)?, word(1)?, word(2)?, word(3)?];
            let whole: [u8; 16] = words.concat().try_into().ok()?;
            Some(IpAddr::from(whole).to_canonical())
        }
        _ => None,
    }
}
