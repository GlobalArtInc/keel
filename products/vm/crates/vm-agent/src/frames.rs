use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::mac::{Mac, asked_group};
use crate::neighbours::Answer;

const SHORTEST: usize = 60;
const ARP: [u8; 2] = [0x08, 0x06];
const ARP_OF_ETHERNET: [u8; 6] = [0, 1, 0x08, 0, 6, 4];
const IPV6: [u8; 2] = [0x86, 0xdd];
const ICMPV6: u8 = 58;
const ONE_LINK: u8 = 255;
const SOLICITATION: u8 = 135;
const ADVERTISEMENT: u8 = 136;
const SOLICITATION_LENGTH: u8 = 24;

pub(crate) fn probe(from: Mac, address: IpAddr) -> Vec<u8> {
    let (to, kind, body) = match address {
        IpAddr::V4(address) => (Mac::BROADCAST, ARP, request(from, address)),
        IpAddr::V6(address) => {
            let group = asked_group(address);
            (Mac::of_group(group), IPV6, solicitation(group, address))
        }
    };
    let mut frame = [to.bytes(), from.bytes()].concat();
    frame.extend(kind);
    frame.extend(body);
    frame.resize(frame.len().max(SHORTEST), 0);
    frame
}

pub(crate) fn answer(to: Mac, frame: &[u8]) -> Option<Answer> {
    let (receiver, rest) = frame.split_first_chunk::<6>()?;
    let (sender, rest) = rest.split_first_chunk::<6>()?;
    let (kind, body) = rest.split_first_chunk::<2>()?;
    let address = match *kind {
        ARP if *receiver == to.bytes() => IpAddr::V4(replied(body)?),
        IPV6 => IpAddr::V6(advertised(body)?),
        _ => return None,
    };
    let mac = Mac::new(*sender);
    Some(Answer { address, mac })
}

fn request(from: Mac, address: Ipv4Addr) -> Vec<u8> {
    let mut body = ARP_OF_ETHERNET.to_vec();
    body.extend([0, 1]);
    body.extend(from.bytes());
    body.extend([0; 4]);
    body.extend([0; 6]);
    body.extend(address.octets());
    body
}

fn replied(body: &[u8]) -> Option<Ipv4Addr> {
    let body = body.strip_prefix(&ARP_OF_ETHERNET)?;
    let body = body.strip_prefix(&[0, 2])?;
    let address: [u8; 4] = body.get(6..10)?.try_into().ok()?;
    Some(Ipv4Addr::from(address))
}

fn solicitation(group: Ipv6Addr, address: Ipv6Addr) -> Vec<u8> {
    let mut message = vec![SOLICITATION, 0, 0, 0, 0, 0, 0, 0];
    message.extend(address.octets());
    let pseudo = [
        &Ipv6Addr::UNSPECIFIED.octets()[..],
        &group.octets(),
        &[0, 0, 0, SOLICITATION_LENGTH, 0, 0, 0, ICMPV6],
        &message,
    ];
    let sum = checksum(&pseudo.concat());
    message[2..4].copy_from_slice(&sum.to_be_bytes());
    let mut body = vec![0x60, 0, 0, 0, 0, SOLICITATION_LENGTH, ICMPV6, ONE_LINK];
    body.extend(Ipv6Addr::UNSPECIFIED.octets());
    body.extend(group.octets());
    body.extend(message);
    body
}

fn advertised(body: &[u8]) -> Option<Ipv6Addr> {
    let (header, message) = body.split_first_chunk::<40>()?;
    let direct = header[0] >> 4 == 6 && header[6] == ICMPV6 && header[7] == ONE_LINK;
    let message = message.strip_prefix(&[ADVERTISEMENT, 0])?;
    let address: [u8; 16] = message.get(6..22)?.try_into().ok()?;
    direct.then(|| Ipv6Addr::from(address))
}

fn checksum(bytes: &[u8]) -> u16 {
    let words = bytes.chunks(2).map(|pair| {
        let low = pair.get(1).copied().unwrap_or_default();
        u32::from(u16::from_be_bytes([pair[0], low]))
    });
    let mut sum: u32 = words.sum();
    while let carried @ 1.. = sum >> 16 {
        sum = (sum & 0xffff) + carried;
    }
    !u16::try_from(sum).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "02:00:00:00:00:01";
    const OTHER: &str = "52:54:00:aa:00:02";

    fn mac(text: &str) -> Mac {
        Mac::of_card(text).unwrap()
    }

    fn bytes(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        let pairs = digits
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap());
        pairs
            .map(|pair| u8::from_str_radix(pair, 16).unwrap())
            .collect()
    }

    fn reply(address: &str) -> Vec<u8> {
        bytes(&format!(
            "020000000001 525400aa0002 0806 0001 0800 06 04 0002 525400aa0002 {address} 020000000001 00000000"
        ))
    }

    fn advertisement() -> Vec<u8> {
        bytes(
            "333300000001 525400aa0002 86dd 60000000 0020 3a ff \
             20010db8000000000000000000000010 ff020000000000000000000000000001 \
             88 00 0000 20000000 20010db8000000000000000000000010 0201 525400aa0002",
        )
    }

    #[test]
    fn a_question_names_no_sender_so_that_nobody_learns_a_wrong_neighbour_from_it() {
        let asked = probe(mac(NODE), "192.0.2.10".parse().unwrap());
        let mut expected = bytes(
            "ffffffffffff 020000000001 0806 0001 0800 06 04 0001 \
             020000000001 00000000 000000000000 c000020a",
        );
        expected.resize(60, 0);
        assert_eq!(asked, expected);
        let asked = probe(mac(NODE), "2001:db8::10".parse().unwrap());
        let expected = bytes(
            "3333ff000010 020000000001 86dd 60000000 0018 3a ff \
             00000000000000000000000000000000 ff0200000000000000000001ff000010 \
             87 00 4ccf 00000000 20010db8000000000000000000000010",
        );
        assert_eq!(asked, expected);
    }

    #[test]
    fn only_a_whole_answer_to_the_node_counts() {
        let node = mac(NODE);
        let answered = |address: &str| {
            Some(Answer {
                address: address.parse().unwrap(),
                mac: mac(OTHER),
            })
        };
        let arp = reply("c000020a");
        let nd = advertisement();
        assert_eq!(answer(node, &arp), answered("192.0.2.10"));
        assert_eq!(answer(node, &nd), answered("2001:db8::10"));
        assert_eq!(answer(mac("02:00:00:00:00:09"), &arp), None);
        assert_eq!(
            answer(node, &probe(node, "192.0.2.10".parse().unwrap())),
            None
        );
        for (at, value) in [(12, 0x88), (17, 0x06), (21, 1)] {
            let mut other = arp.clone();
            other[at] = value;
            assert_eq!(answer(node, &other), None, "arp {at}");
        }
        for (at, value) in [(14, 0x45), (20, 17), (21, 64), (54, 135)] {
            let mut other = nd.clone();
            other[at] = value;
            assert_eq!(answer(node, &other), None, "nd {at}");
        }
        for cut in 0..32 {
            assert_eq!(answer(node, &arp[..cut]), None, "{cut}");
        }
        for cut in 0..78 {
            assert_eq!(answer(node, &nd[..cut]), None, "{cut}");
        }
    }
}
