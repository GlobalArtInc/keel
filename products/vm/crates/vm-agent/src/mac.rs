use std::fmt;
use std::net::Ipv6Addr;

use crate::seen;

const GROUP: u8 = 0x01;
const LOCAL: u8 = 0x02;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mac([u8; 6]);

impl Mac {
    pub const BROADCAST: Self = Self([0xff; 6]);

    pub fn new(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }

    pub fn of_card(text: &str) -> Option<Self> {
        let text = seen::mac(text)?;
        let mut bytes = [0; 6];
        for (byte, digits) in bytes.iter_mut().zip(text.split(':')) {
            *byte = u8::from_str_radix(digits, 16).ok()?;
        }
        (bytes[0] & GROUP == 0 && bytes != [0; 6]).then_some(Self(bytes))
    }

    pub fn bytes(self) -> [u8; 6] {
        self.0
    }

    pub(crate) fn link_local(self) -> Ipv6Addr {
        let [a, b, c, d, e, f] = self.0;
        Ipv6Addr::from([
            0xfe,
            0x80,
            0,
            0,
            0,
            0,
            0,
            0,
            a ^ LOCAL,
            b,
            c,
            0xff,
            0xfe,
            d,
            e,
            f,
        ])
    }

    pub(crate) fn of_group(group: Ipv6Addr) -> Self {
        let [.., a, b, c, d] = group.octets();
        Self([0x33, 0x33, a, b, c, d])
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

pub(crate) fn asked_group(address: Ipv6Addr) -> Ipv6Addr {
    let [.., a, b, c] = address.octets();
    Ipv6Addr::from([0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, a, b, c])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_has_one_link_local_address_and_an_address_one_group_it_is_asked_through() {
        let card = Mac::of_card("52:54:00:AA:00:01").unwrap();
        assert_eq!(card.to_string(), "52:54:00:aa:00:01");
        assert_eq!(card.link_local().to_string(), "fe80::5054:ff:feaa:1");
        let group = asked_group("2001:db8::12:3456".parse().unwrap());
        assert_eq!(group.to_string(), "ff02::1:ff12:3456");
        assert_eq!(Mac::of_group(group).to_string(), "33:33:ff:12:34:56");
        for refused in [
            "",
            "00:00:00:00:00:00",
            "01:00:5e:00:00:01",
            "ff:ff:ff:ff:ff:ff",
            "52:54:00:aa:00:01; flush ruleset",
        ] {
            assert_eq!(Mac::of_card(refused), None, "{refused}");
        }
    }
}
