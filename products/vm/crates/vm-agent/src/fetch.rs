use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use keel::prelude::*;

use crate::errors::{ARGS, IO, POLICY};
use crate::images::url::{self, PORT};
use crate::ops::seed::Hidden;
use crate::policy::ImagePolicy;

const ADDRESSES_LIMIT: usize = 16;

const NOT_PUBLIC: [Ipv4Net; 15] = [
    v4([0, 0, 0, 0], 8),
    v4([10, 0, 0, 0], 8),
    v4([100, 64, 0, 0], 10),
    v4([127, 0, 0, 0], 8),
    v4([168, 63, 129, 16], 32),
    v4([169, 254, 0, 0], 16),
    v4([172, 16, 0, 0], 12),
    v4([192, 0, 0, 0], 24),
    v4([192, 0, 2, 0], 24),
    v4([192, 88, 99, 0], 24),
    v4([192, 168, 0, 0], 16),
    v4([198, 18, 0, 0], 15),
    v4([198, 51, 100, 0], 24),
    v4([203, 0, 113, 0], 24),
    v4([224, 0, 0, 0], 3),
];
const PUBLIC_V6: Ipv6Net = v6([0x2000, 0], 3);
const NOT_PUBLIC_V6: [Ipv6Net; 4] = [
    v6([0x2001, 0], 23),
    v6([0x2001, 0xdb8], 32),
    v6([0x2002, 0], 16),
    v6([0x3fff, 0], 20),
];

pub type OwnAddresses = Arc<dyn Fn() -> io::Result<Vec<IpAddr>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    url: Hidden,
    host: String,
    addresses: Vec<IpAddr>,
}

impl Request {
    pub(crate) fn of(
        url: &str,
        addresses: &[IpAddr],
        policy: &ImagePolicy,
        own: &OwnAddresses,
    ) -> Result<Self, AgentOpError> {
        let host = url::host(url).ok_or_else(|| {
            AgentOpError::new(
                ARGS,
                "url: https, the name of a host, no port but 443, a path and at most 4096 characters are expected, without a user, a fragment, spaces and quotes",
            )
        })?;
        let distinct: BTreeSet<&IpAddr> = addresses.iter().collect();
        if !(1..=ADDRESSES_LIMIT).contains(&addresses.len()) || distinct.len() != addresses.len() {
            return Err(AgentOpError::new(
                ARGS,
                "addresses: the 1 to 16 addresses of the host are expected, each once",
            ));
        }
        let own = own().map_err(|error| {
            AgentOpError::new(
                IO,
                format!("the addresses of the node are not known: {error}"),
            )
        })?;
        for address in addresses {
            admitted(*address, policy, &own)
                .map_err(|why| AgentOpError::new(POLICY, format!("addresses: {address} {why}")))?;
        }
        Ok(Self {
            url: Hidden::from(url.to_owned()),
            host: host.to_owned(),
            addresses: addresses.to_vec(),
        })
    }

    pub(crate) fn addresses(&self) -> &[IpAddr] {
        &self.addresses
    }

    pub(crate) fn config(&self) -> String {
        let addresses: Vec<String> = self
            .addresses
            .iter()
            .map(|address| match address {
                IpAddr::V4(address) => address.to_string(),
                IpAddr::V6(address) => format!("[{address}]"),
            })
            .collect();
        format!(
            "url = \"{}\"\nresolve = \"{}{PORT}:{}\"\n",
            self.url.expose(),
            self.host,
            addresses.join(",")
        )
    }
}

pub(crate) fn of_the_host() -> io::Result<Vec<IpAddr>> {
    let found = nix::ifaddrs::getifaddrs()?;
    Ok(found
        .filter_map(|interface| interface.address)
        .filter_map(|address| {
            let v4 = address.as_sockaddr_in().map(|found| found.ip().into());
            v4.or_else(|| address.as_sockaddr_in6().map(|found| found.ip().into()))
        })
        .collect())
}

const fn v4(octets: [u8; 4], prefix: u8) -> Ipv4Net {
    let [a, b, c, d] = octets;
    Ipv4Net::new_assert(Ipv4Addr::new(a, b, c, d), prefix)
}

const fn v6(head: [u16; 2], prefix: u8) -> Ipv6Net {
    let [a, b] = head;
    Ipv6Net::new_assert(Ipv6Addr::new(a, b, 0, 0, 0, 0, 0, 0), prefix)
}

fn admitted(address: IpAddr, policy: &ImagePolicy, own: &[IpAddr]) -> Result<(), &'static str> {
    if own.contains(&address) && of_one_host(address) && !named(address, &policy.networks) {
        return Err("belongs to the node itself, and images.networks does not name it");
    }
    allowed(address, &policy.networks)
}

pub fn allowed(address: IpAddr, networks: &[IpNet]) -> Result<(), &'static str> {
    if !of_one_host(address) {
        return Err("is no address another host is reached at");
    }
    if !named(address, networks) && !public(address) {
        return Err("is not public, and images.networks does not name it");
    }
    Ok(())
}

fn named(address: IpAddr, networks: &[IpNet]) -> bool {
    networks.iter().any(|network| network.contains(&address))
}

fn of_one_host(address: IpAddr) -> bool {
    let special = match address {
        IpAddr::V4(address) => address.is_broadcast(),
        IpAddr::V6(address) => address.to_ipv4().is_some(),
    };
    !(special || address.is_unspecified() || address.is_loopback() || address.is_multicast())
}

fn public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => !NOT_PUBLIC.iter().any(|network| network.contains(&address)),
        IpAddr::V6(address) => {
            PUBLIC_V6.contains(&address)
                && !NOT_PUBLIC_V6
                    .iter()
                    .any(|network| network.contains(&address))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://images.example.net/debian/13.qcow2?signature=hunter2";

    fn asked(
        url: &str,
        addresses: &[&str],
        networks: &[&str],
        own: &[&str],
    ) -> Result<Request, AgentOpError> {
        let parsed = |texts: &[&str]| -> Vec<IpAddr> {
            texts.iter().map(|text| text.parse().unwrap()).collect()
        };
        let policy = ImagePolicy {
            size_mib: 1,
            networks: networks.iter().map(|text| text.parse().unwrap()).collect(),
        };
        let own = parsed(own);
        let own: OwnAddresses = Arc::new(move || Ok(own.clone()));
        Request::of(url, &parsed(addresses), &policy, &own)
    }

    #[test]
    fn a_request_names_its_url_and_the_checked_addresses_of_its_host_and_nothing_looks_a_name_up() {
        let request = asked(URL, &["151.101.2.132", "2a04:4e42::644"], &[], &[]).unwrap();
        assert_eq!(
            request.config(),
            format!(
                "url = \"{URL}\"\nresolve = \"images.example.net:443:151.101.2.132,[2a04:4e42::644]\"\n"
            )
        );
        let ported = asked("https://a.example:443/", &["151.101.2.132"], &[], &[]).unwrap();
        assert!(ported.config().contains("\"a.example:443:151"));
    }

    #[test]
    fn a_url_that_is_not_plain_https_to_a_named_host_is_refused_without_being_repeated() {
        for url in [
            "http://images.example.net/a",
            "HTTPS://images.example.net/a",
            "https:/images.example.net/a",
            "https://images.example.net",
            "https://images.example.net?a/b",
            "https://images.example.net:444/a",
            "https://images.example.net:0443/a",
            "https://hunter2@images.example.net/a",
            "https://images.example.net\\@evil.example/a",
            "https://images.example.net/a#b",
            "https://images.example.net/a b",
            "https://images.example.net/a\"\nproxy = \"evil.example",
            "https://images.example.net/\u{e9}",
            "https://\u{e9}.example/a",
            "https://images..example.net/a",
            "https://images.example.net./a",
            "https://-images.example.net/a",
            "https:///a",
            "https://151.101.2.132/a",
            "https://2130706433/a",
            "https://images.0x7f/a",
            "https://[2a04:4e42::644]/a",
            &format!("https://images.example.net/{}", "a".repeat(4096)),
            &format!("https://{}.net/a", "a".repeat(64)),
        ] {
            let refused = asked(url, &["151.101.2.132"], &[], &[]).expect_err(url);
            assert_eq!(refused.key(), "host.error.args", "{url}");
            assert!(!refused.detail().contains("example"), "{refused}");
            assert!(!refused.detail().contains("hunter2"), "{refused}");
        }
    }

    #[test]
    fn an_address_that_is_not_public_needs_a_network_of_the_policy() {
        for (address, network) in [
            ("0.1.2.3", "0.0.0.0/8"),
            ("10.0.0.1", "10.0.0.0/8"),
            ("100.100.100.200", "100.64.0.0/10"),
            ("168.63.129.16", "168.63.129.16/32"),
            ("169.254.169.254", "169.254.0.0/16"),
            ("172.31.255.1", "172.16.0.0/12"),
            ("192.0.0.192", "192.0.0.0/24"),
            ("192.0.2.1", "192.0.2.0/24"),
            ("192.88.99.1", "192.88.99.0/24"),
            ("192.168.1.1", "192.168.0.0/16"),
            ("198.19.0.1", "198.18.0.0/15"),
            ("198.51.100.1", "198.51.100.0/24"),
            ("203.0.113.1", "203.0.113.0/24"),
            ("240.0.0.1", "240.0.0.0/4"),
            ("fc00::1", "fc00::/7"),
            ("fd00:ec2::254", "fd00:ec2::/32"),
            ("fe80::1", "fe80::/10"),
            ("fec0::1", "fec0::/10"),
            ("64:ff9b::a00:1", "64:ff9b::/96"),
            ("64:ff9b:1::a00:1", "64:ff9b:1::/48"),
            ("100::1", "100::/64"),
            ("2001::a00:1", "2001::/32"),
            ("2001:db8::1", "2001:db8::/32"),
            ("2002:a00:1::1", "2002::/16"),
            ("3fff::1", "3fff::/20"),
        ] {
            let refused = asked(URL, &["151.101.2.132", address], &[], &[]).expect_err(address);
            assert_eq!(refused.key(), "host.error.policy", "{address}");
            assert!(refused.detail().contains(address), "{refused}");
            asked(URL, &[address], &[network], &[]).expect(address);
            assert!(asked(URL, &[address], &["192.175.48.0/24"], &[]).is_err());
        }
    }

    #[test]
    fn an_address_of_the_node_needs_a_network_of_the_policy_and_one_of_no_host_is_never_taken() {
        let own = ["2a04:4e42::644", "151.101.2.132"];
        for address in own {
            let refused = asked(URL, &[address], &[], &own).expect_err(address);
            assert_eq!(refused.key(), "host.error.policy");
            asked(URL, &[address], &[], &[]).unwrap();
        }
        asked(URL, &own[1..], &["151.101.2.132/32"], &own).unwrap();
        for address in [
            "0.0.0.0",
            "127.0.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "ff02::1",
            "::ffff:151.101.2.132",
            "::151.101.2.132",
        ] {
            let refused = asked(URL, &[address], &["0.0.0.0/0", "::/0"], &[]).expect_err(address);
            assert_eq!(refused.key(), "host.error.policy", "{address}");
        }
        for addresses in [&[][..], &["151.101.2.132"; 2]] {
            let refused = asked(URL, addresses, &[], &[]).unwrap_err();
            assert_eq!(refused.key(), "host.error.args");
        }
        let unknown: OwnAddresses = Arc::new(|| Err(io::Error::other("no answer")));
        let policy = ImagePolicy {
            size_mib: 1,
            networks: Vec::new(),
        };
        let refused = Request::of(URL, &["151.101.2.132".parse().unwrap()], &policy, &unknown);
        assert_eq!(refused.unwrap_err().key(), "host.error.io");
    }

    #[test]
    fn the_addresses_of_the_host_are_read_from_its_interfaces() {
        assert!(of_the_host().unwrap().contains(&Ipv4Addr::LOCALHOST.into()));
    }
}
