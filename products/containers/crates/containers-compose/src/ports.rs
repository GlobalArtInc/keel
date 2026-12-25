use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::stack::Protocol;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Numbers {
    pub first: u16,
    pub last: u16,
}

impl Numbers {
    pub fn count(&self) -> usize {
        usize::from(self.last - self.first) + 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub address: Option<IpAddr>,
    pub published: Option<Numbers>,
    pub target: Numbers,
    pub protocol: Protocol,
}

pub(crate) fn number(text: &str) -> Option<u16> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
        .filter(|port| *port > 0)
}

pub(crate) fn protocol(text: &str) -> Option<Protocol> {
    match text {
        "tcp" => Some(Protocol::Tcp),
        "udp" => Some(Protocol::Udp),
        _ => None,
    }
}

fn numbers(text: &str) -> Option<Numbers> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let (first, last) = (number(first)?, number(last)?);
    (first <= last).then_some(Numbers { first, last })
}

pub(crate) fn exposed(text: &str) -> Option<(Numbers, Protocol)> {
    match text.split_once('/') {
        Some((ports, name)) => Some((numbers(ports)?, protocol(name)?)),
        None => Some((numbers(text)?, Protocol::Tcp)),
    }
}

pub(crate) fn mapping(text: &str) -> Option<Mapping> {
    let (head, target) = match text.rsplit_once(':') {
        Some((head, target)) => (Some(head), target),
        None => (None, text),
    };
    let (target, protocol) = exposed(target)?;
    let (address, published) = match head {
        None => (None, None),
        Some(head) => {
            let (address, published) = if let Some(rest) = head.strip_prefix('[') {
                let (address, published) = rest.split_once("]:")?;
                (
                    Some(IpAddr::V6(address.parse::<Ipv6Addr>().ok()?)),
                    published,
                )
            } else if let Some((address, published)) = head.split_once(':') {
                (
                    Some(IpAddr::V4(address.parse::<Ipv4Addr>().ok()?)),
                    published,
                )
            } else {
                (None, head)
            };
            let published = match published {
                "" if address.is_some() => None,
                _ => Some(numbers(published)?),
            };
            (address, published)
        }
    };
    if published
        .as_ref()
        .is_some_and(|published| published.count() != target.count())
    {
        return None;
    }
    Some(Mapping {
        address,
        published,
        target,
        protocol,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_forms() {
        let show = |text: &str| {
            let port = mapping(text)?;
            let range = |numbers: &Numbers| format!("{}-{}", numbers.first, numbers.last);
            Some(format!(
                "{:?} {:?} {} {}",
                port.address.map(|address| address.to_string()),
                port.published.as_ref().map(range),
                range(&port.target),
                port.protocol.as_str()
            ))
        };
        for (text, expected) in [
            ("80", "None None 80-80 tcp"),
            ("8080:80/udp", "None Some(\"8080-8080\") 80-80 udp"),
            (
                "127.0.0.1:1-3:4-6",
                "Some(\"127.0.0.1\") Some(\"1-3\") 4-6 tcp",
            ),
            ("[::1]:80:81", "Some(\"::1\") Some(\"80-80\") 81-81 tcp"),
            ("127.0.0.1::80", "Some(\"127.0.0.1\") None 80-80 tcp"),
        ] {
            assert_eq!(show(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "",
            ":",
            ":80",
            "80:",
            "0:80",
            "65536:80",
            "+1:80",
            "3-1:3-1",
            "1-2:3",
            "80/sctp",
            "host:80:80",
            "::1:80:80",
            "1:2:3:4",
            "80 ",
        ] {
            assert_eq!(show(text), None, "{text}");
        }
    }
}
