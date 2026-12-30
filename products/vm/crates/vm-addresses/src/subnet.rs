use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::IpNet;
use keel::prelude::*;

use crate::pool;

const LAST_POSITION: u128 = i64::MAX as u128;
const SUBNET: &str = "vm.address.error.subnet";
const HOST_BITS: &str = "vm.address.error.host_bits";
const OUTSIDE: &str = "vm.address.error.outside";
const FAR: &str = "vm.address.error.far";
const GATEWAY: &str = "vm.address.error.gateway";
const RANGE: &str = "vm.address.error.range";
const KEPT_OUT: &str = "vm.address.error.kept_out";
const ROW: &str = "vm.address.error.pool_row";

type Range = (u128, u128);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Subnet(IpNet);

impl Subnet {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let unfit = || KeelError::validation(SUBNET).param("subnet", text);
        let net: IpNet = text.trim().parse().map_err(|_| unfit())?;
        let network = net.network();
        let mapped = matches!(network, IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some());
        if network.is_multicast() || network.is_loopback() || network.is_unspecified() || mapped {
            return Err(unfit());
        }
        if net.addr() != network {
            return Err(KeelError::validation(HOST_BITS).param("subnet", net.trunc().to_string()));
        }
        Ok(Self(net))
    }

    pub(crate) fn around(ip: IpAddr, prefix: u8) -> Result<Self> {
        IpNet::new(ip, prefix)
            .map(|net| Self(net.trunc()))
            .map_err(|_| {
                KeelError::internal(ROW)
                    .param("subnet", format!("{ip}/{prefix}"))
                    .param("member", "subnet")
            })
    }

    pub(crate) fn prefix(self) -> u8 {
        self.0.prefix_len()
    }

    pub(crate) fn is_v6(self) -> bool {
        matches!(self.0, IpNet::V6(_))
    }

    pub(crate) fn contains(self, ip: IpAddr) -> bool {
        self.0.contains(&ip)
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.0.contains(&other.0) || other.0.contains(&self.0)
    }

    pub(crate) fn position(self, ip: IpAddr) -> Result<i64> {
        i64::try_from(self.offset(ip)?)
            .map_err(|_| KeelError::validation(FAR).param("address", ip.to_string()))
    }

    pub(crate) fn at(self, position: i64) -> Result<IpAddr> {
        u128::try_from(position)
            .ok()
            .filter(|offset| *offset <= self.span())
            .and_then(|offset| self.ip(offset))
            .ok_or_else(|| {
                KeelError::internal(ROW)
                    .param("subnet", self.to_string())
                    .param("member", "position")
            })
    }

    pub(crate) fn gateway(self, ip: IpAddr) -> Result<()> {
        let linked = matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local());
        if self.is_v6() && linked {
            return Ok(());
        }
        let (first, last) = self.hosts();
        match self.offset(ip) {
            Ok(offset) if (first..=last).contains(&offset) => Ok(()),
            _ => Err(KeelError::validation(GATEWAY).param("subnet", self.to_string())),
        }
    }

    pub(crate) fn kept_out(self, lines: &[String]) -> Result<Vec<String>> {
        Ok(merged(
            lines
                .iter()
                .map(|line| self.range(line))
                .collect::<Result<_>>()?,
        )
        .into_iter()
        .filter_map(|(low, high)| {
            let first = self.ip(low)?;
            if low == high {
                return Some(first.to_string());
            }
            Some(format!("{first}-{}", self.ip(high)?))
        })
        .collect())
    }

    fn range(self, line: &str) -> Result<Range> {
        let unfit = || {
            KeelError::validation(RANGE)
                .param("range", line)
                .param("subnet", self.to_string())
        };
        let (low, high) = line.split_once('-').unwrap_or((line, line));
        let offset = |text: &str| -> Result<u128> {
            let ip = text.trim().parse().map_err(|_| unfit())?;
            self.offset(ip).map_err(|_| unfit())
        };
        let range = (offset(low)?, offset(high)?);
        if range.0 > range.1 {
            return Err(unfit());
        }
        Ok(range)
    }

    fn offset(self, ip: IpAddr) -> Result<u128> {
        if !self.0.contains(&ip) {
            return Err(KeelError::validation(OUTSIDE)
                .param("address", ip.to_string())
                .param("subnet", self.to_string()));
        }
        Ok(bits(ip) - bits(self.0.network()))
    }

    fn ip(self, offset: u128) -> Option<IpAddr> {
        let bits = bits(self.0.network()).checked_add(offset)?;
        Some(match self.0 {
            IpNet::V4(_) => Ipv4Addr::from(u32::try_from(bits).ok()?).into(),
            IpNet::V6(_) => Ipv6Addr::from(bits).into(),
        })
    }

    fn span(self) -> u128 {
        let hosts = u32::from(self.0.max_prefix_len() - self.0.prefix_len());
        1u128.checked_shl(hosts).map_or(u128::MAX, |size| size - 1)
    }

    fn hosts(self) -> Range {
        let span = self.span();
        match self.0 {
            _ if span <= 1 => (0, span),
            IpNet::V4(_) => (1, span - 1),
            IpNet::V6(_) => (1, span),
        }
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) subnet: Subnet,
    pub(crate) gateway: Option<IpAddr>,
    pub(crate) resolvers: Vec<IpAddr>,
    pub(crate) first: i64,
    pub(crate) last: i64,
    pub(crate) kept: Vec<(i64, i64)>,
}

impl Plan {
    pub(crate) fn of(row: &pool::Model) -> Result<Self> {
        let unknown = |member: &str| {
            KeelError::internal(ROW)
                .param("subnet", row.subnet.as_str())
                .param("member", member)
        };
        let subnet = Subnet::parse(&row.subnet).map_err(|_| unknown("subnet"))?;
        let gateway: Option<IpAddr> = row
            .gateway
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| unknown("gateway"))?;
        let resolvers = row
            .resolvers
            .0
            .iter()
            .map(|resolver| resolver.parse().map_err(|_| unknown("resolvers")))
            .collect::<Result<_>>()?;
        let mut kept: Vec<Range> = row
            .kept_out
            .0
            .iter()
            .map(|line| subnet.range(line).map_err(|_| unknown("kept_out")))
            .collect::<Result<_>>()?;
        if let Some(gateway) = gateway.filter(|gateway| subnet.contains(*gateway)) {
            let offset = subnet.offset(gateway)?;
            kept.push((offset, offset));
        }
        let (first, last) = subnet.hosts();
        let last = last.min(LAST_POSITION);
        let position = |offset: u128| i64::try_from(offset).map_err(|_| unknown("position"));
        Ok(Self {
            subnet,
            gateway,
            resolvers,
            first: position(first)?,
            last: position(last)?,
            kept: merged(kept)
                .into_iter()
                .map(|(low, high)| (low.max(first), high.min(last)))
                .filter(|(low, high)| low <= high)
                .map(|(low, high)| Ok((position(low)?, position(high)?)))
                .collect::<Result<_>>()?,
        })
    }

    pub(crate) fn gives(&self, position: i64) -> bool {
        (self.first..=self.last).contains(&position)
            && !self
                .kept
                .iter()
                .any(|(low, high)| (*low..=*high).contains(&position))
    }

    pub(crate) fn wished(&self, ip: IpAddr) -> Result<i64> {
        let position = self.subnet.position(ip)?;
        if self.gives(position) {
            return Ok(position);
        }
        Err(KeelError::validation(KEPT_OUT).param("address", ip.to_string()))
    }

    pub(crate) fn size(&self) -> Option<i64> {
        let kept: i64 = self.kept.iter().map(|(low, high)| high - low + 1).sum();
        (!self.subnet.is_v6()).then(|| self.last - self.first + 1 - kept)
    }
}

fn bits(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => u32::from(ip).into(),
        IpAddr::V6(ip) => ip.into(),
    }
}

fn merged(mut ranges: Vec<Range>) -> Vec<Range> {
    ranges.sort_unstable();
    let mut merged: Vec<Range> = Vec::with_capacity(ranges.len());
    for (low, high) in ranges {
        match merged.last_mut() {
            Some(last) if low <= last.1.saturating_add(1) => last.1 = last.1.max(high),
            _ => merged.push((low, high)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;
    use crate::pool::Lines;

    fn plan(subnet: &str, gateway: Option<&str>, kept: &[&str]) -> Plan {
        Plan::of(&pool::Model {
            id: String::new(),
            network_id: String::new(),
            subnet: subnet.to_owned(),
            gateway: gateway.map(str::to_owned),
            kept_out: Lines(kept.iter().map(ToString::to_string).collect()),
            resolvers: Lines::default(),
            audience: String::new(),
            rest_hours: 24,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        })
        .expect("a plan")
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn key<T: std::fmt::Debug>(answer: Result<T>) -> String {
        answer.expect_err("a refusal").key().to_owned()
    }

    #[test]
    fn the_ends_of_a_subnet_are_given_out_only_where_it_has_no_network_address() {
        for (subnet, first, last) in [
            ("192.0.2.0/28", 1, 14),
            ("192.0.2.0/30", 1, 2),
            ("192.0.2.0/31", 0, 1),
            ("192.0.2.7/32", 0, 0),
            ("2001:db8::/126", 1, 3),
            ("2001:db8::/127", 0, 1),
            ("2001:db8::7/128", 0, 0),
            ("2001:db8::/65", 1, i64::MAX),
            ("2001:db8::/64", 1, i64::MAX),
            ("2001:db8::/32", 1, i64::MAX),
        ] {
            let plan = plan(subnet, None, &[]);
            assert_eq!((plan.first, plan.last), (first, last), "{subnet}");
        }
    }

    #[test]
    fn an_address_past_the_last_position_is_far_and_one_of_another_subnet_is_outside() {
        let wide = Subnet::parse("2001:db8::/64").expect("a subnet");
        assert_eq!(
            wide.position(ip("2001:db8::7fff:ffff:ffff:ffff"))
                .expect("the last position"),
            i64::MAX
        );
        assert_eq!(
            wide.at(i64::MAX).expect("an address"),
            ip("2001:db8::7fff:ffff:ffff:ffff")
        );
        let refused = |address: &str| key(wide.position(ip(address)));
        assert_eq!(refused("2001:db8::8000:0:0:0"), FAR);
        assert_eq!(refused("2001:db8:1::1"), OUTSIDE);
        assert_eq!(refused("192.0.2.1"), OUTSIDE);
    }

    #[test]
    fn a_subnet_is_written_from_its_network_address_and_is_of_use_to_a_machine() {
        assert_eq!(key(Subnet::parse("192.0.2.5/24")), HOST_BITS);
        for subnet in [
            "0.0.0.0/0",
            "127.0.0.0/8",
            "224.0.0.0/24",
            "::/64",
            "::ffff:192.0.2.0/120",
            "ff02::/64",
            "192.0.2.0/33",
        ] {
            assert_eq!(key(Subnet::parse(subnet)), SUBNET, "{subnet}");
        }
    }

    #[test]
    fn a_gateway_is_a_host_of_the_subnet_or_a_link_local_address_of_ipv6() {
        let four = Subnet::parse("192.0.2.0/28").expect("a subnet");
        let six = Subnet::parse("2001:db8::/64").expect("a subnet");
        for (subnet, address, fits) in [
            (four, "192.0.2.1", true),
            (four, "192.0.2.0", false),
            (four, "192.0.2.15", false),
            (four, "192.0.2.16", false),
            (four, "fe80::1", false),
            (six, "2001:db8::ffff:ffff:ffff:ffff", true),
            (six, "2001:db8::", false),
            (six, "fe80::1", true),
            (six, "192.0.2.1", false),
        ] {
            assert_eq!(subnet.gateway(ip(address)).is_ok(), fits, "{address}");
        }
    }

    #[test]
    fn what_is_kept_out_is_merged_and_cut_to_what_the_subnet_gives() {
        let subnet = Subnet::parse("192.0.2.0/28").expect("a subnet");
        let lines = [
            "192.0.2.12 - 192.0.2.15",
            "192.0.2.2",
            "192.0.2.3-192.0.2.4",
        ];
        assert_eq!(
            subnet
                .kept_out(&lines.map(str::to_owned))
                .expect("canonical ranges"),
            ["192.0.2.2-192.0.2.4", "192.0.2.12-192.0.2.15"]
        );
        let plan = plan("192.0.2.0/28", Some("192.0.2.1"), &lines);
        assert_eq!(plan.kept, [(1, 4), (12, 14)]);
        assert_eq!(plan.size(), Some(7));
        assert!(plan.gives(5) && plan.gives(11));
        for position in [-1, 0, 1, 4, 12, 15, 16] {
            assert!(!plan.gives(position), "{position}");
        }
        for line in ["192.0.2.4-192.0.2.3", "192.0.2.16", "192.0.2.2-", "x"] {
            assert_eq!(key(subnet.kept_out(&[line.to_owned()])), RANGE, "{line}");
        }
    }
}
