use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::protocol::Failure;

pub(super) const LOCALHOST: &str = "localhost";
pub(super) const ANY: &str = "%";
pub(super) const ADDRESS_LIMIT: usize = 32;
const NAME_LIMIT: usize = 253;
const LABEL_LIMIT: usize = 63;
const MASK_BITS: u32 = 32;

pub(super) fn valid(value: &str) -> bool {
    value == LOCALHOST
        || value == ANY
        || ipv4(value)
        || ipv6(value)
        || subnet(value)
        || host_name(value)
}

pub(super) fn addresses(values: &[String]) -> Result<Vec<String>, Failure> {
    if values.is_empty() || values.len() > ADDRESS_LIMIT {
        return Err(Failure::args(format!(
            "a login has 1 to {ADDRESS_LIMIT} addresses"
        )));
    }
    let mut seen = BTreeSet::new();
    for value in values {
        if !valid(value) {
            return Err(Failure::args(format!(
                "the address {value} is not localhost, %, an IPv4 or IPv6 address in its canonical form, an IPv4 network as address/netmask or a lowercase host name"
            )));
        }
        if !seen.insert(value.as_str()) {
            return Err(Failure::args(format!("the address {value} is named twice")));
        }
    }
    Ok(values.to_vec())
}

fn ipv4(value: &str) -> bool {
    value
        .parse::<Ipv4Addr>()
        .is_ok_and(|address| address.to_string() == value)
}

fn ipv6(value: &str) -> bool {
    value
        .parse::<Ipv6Addr>()
        .is_ok_and(|address| address.to_string() == value)
}

fn subnet(value: &str) -> bool {
    let Some((base, mask)) = value.split_once('/') else {
        return false;
    };
    let (Ok(base), Ok(mask)) = (base.parse::<Ipv4Addr>(), mask.parse::<Ipv4Addr>()) else {
        return false;
    };
    let canonical = format!("{base}/{mask}") == value;
    let (base, mask) = (u32::from(base), u32::from(mask));
    canonical && mask.leading_ones() + mask.trailing_zeros() == MASK_BITS && base & !mask == 0
}

fn host_name(value: &str) -> bool {
    value.len() <= NAME_LIMIT
        && value.split('.').all(label)
        && value
            .rsplit('.')
            .next()
            .is_some_and(|last| !last.bytes().all(|b| b.is_ascii_digit()))
}

fn label(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= LABEL_LIMIT
        && !part.starts_with('-')
        && !part.ends_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_a_literal_mariadb_reads_as_one_host_one_network_or_any() {
        for value in [
            "localhost",
            "%",
            "10.0.0.7",
            "0.0.0.0",
            "::1",
            "fd00::7",
            "::ffff:10.0.0.7",
            "10.0.0.0/255.255.255.0",
            "10.1.0.0/255.255.0.0",
            "10.0.0.7/255.255.255.255",
            "db",
            "web-1.example.org",
            &format!("{}.org", "a".repeat(63)),
        ] {
            assert!(valid(value), "{value}");
        }
        for value in [
            "",
            "Localhost",
            "WEB.example.org",
            "%.example.org",
            "10.0.0.%",
            "10.0.0._",
            "web_1.example.org",
            "010.0.0.7",
            "10.0.0",
            "10.0.0.256",
            "1.2.3.4.5",
            "fd00:0::7",
            "FD00::7",
            "0:0:0:0:0:0:0:1",
            "10.0.0.0/24",
            "fd00::/32",
            "fd00::/ffff:ffff::",
            "10.0.0.1/255.255.255.0",
            "10.0.0.0/255.0.255.0",
            "10.0.0.0/255.255.255.0/1",
            "-web.example.org",
            "web-.example.org",
            "web..example.org",
            "web.example.org.",
            "123",
            "a b",
            "a'b",
            "a\\b",
            "a`b",
            "a\nb",
            &format!("{}.org", "a".repeat(64)),
            &format!("{}a", "a.".repeat(127)),
        ] {
            assert!(!valid(value), "{value}");
        }
    }

    #[test]
    fn a_list_of_addresses_is_bounded_and_names_each_once() {
        let list = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            addresses(&list(&["localhost", "10.0.0.7"])).unwrap(),
            ["localhost", "10.0.0.7"]
        );
        assert!(addresses(&[]).is_err());
        assert!(addresses(&list(&["localhost", "localhost"])).is_err());
        assert!(addresses(&list(&["localhost", "10.0.0.%"])).is_err());
        let many = (0..=ADDRESS_LIMIT)
            .map(|n| format!("10.0.0.{n}"))
            .collect::<Vec<_>>();
        assert!(addresses(&many).is_err());
        assert!(addresses(&many[..ADDRESS_LIMIT]).is_ok());
    }
}
