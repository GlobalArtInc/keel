use std::collections::BTreeSet;
use std::net::IpAddr;

use keel::prelude::*;

use crate::errors::ARGS;
use crate::policy::NodePolicy;
use crate::seen;

const NAME_LIMIT: usize = 128;
pub(crate) const DISKS_LIMIT: usize = 16;
const INTERFACES_LIMIT: usize = 16;
const ADDRESSES_LIMIT: usize = 32;
const OF_THE_HOST: u8 = 0xfe;

const V2: [&str; 9] = [
    "aes", "cx16", "lahf_lm", "pclmuldq", "pni", "popcnt", "sse4.1", "sse4.2", "ssse3",
];
const V3: [&str; 9] = [
    "abm", "avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "movbe", "xsave",
];
const V4: [&str; 5] = ["avx512bw", "avx512cd", "avx512dq", "avx512f", "avx512vl"];
pub(crate) const OPTIONAL_FEATURES: [&str; 16] = [
    "amd-ssbd",
    "amd-stibp",
    "fsgsbase",
    "ibpb",
    "invpcid",
    "md-clear",
    "pcid",
    "rdrand",
    "rdseed",
    "smap",
    "smep",
    "spec-ctrl",
    "ssbd",
    "stibp",
    "umip",
    "virt-ssbd",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineSpec {
    #[schemars(length(min = 1, max = NAME_LIMIT))]
    pub name: String,
    pub vcpus: u32,
    pub memory_mib: u64,
    pub cpu_level: CpuLevel,
    pub firmware: Firmware,
    #[schemars(length(max = DISKS_LIMIT))]
    pub disks: Vec<DiskSpec>,
    #[schemars(length(max = INTERFACES_LIMIT))]
    pub interfaces: Vec<InterfaceSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub enum CpuLevel {
    #[serde(rename = "x86-64-v2")]
    V2,
    #[serde(rename = "x86-64-v3")]
    V3,
    #[serde(rename = "x86-64-v4")]
    V4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum Firmware {
    Bios,
    Uefi,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct DiskSpec {
    pub id: Id,
    pub storage: String,
    pub size_mib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct InterfaceSpec {
    pub mac: String,
    pub bridge: String,
    pub vlan: Option<u16>,
    #[schemars(length(max = ADDRESSES_LIMIT))]
    pub addresses: Vec<IpAddr>,
}

impl CpuLevel {
    pub(crate) fn features(self) -> Vec<&'static str> {
        let added: &[&[&'static str]] = match self {
            CpuLevel::V2 => &[&V2],
            CpuLevel::V3 => &[&V2, &V3],
            CpuLevel::V4 => &[&V2, &V3, &V4],
        };
        added.concat()
    }
}

impl MachineSpec {
    pub fn fits(&self, policy: &NodePolicy) -> Result<(), AgentOpError> {
        policy.fits_machine(self.vcpus, self.memory_mib)?;
        for disk in &self.disks {
            policy.fits_disk(disk.size_mib)?;
            policy.storage(&disk.storage)?;
        }
        for interface in &self.interfaces {
            policy.bridge(&interface.bridge, interface.vlan)?;
        }
        Ok(())
    }

    pub(crate) fn valid(&self) -> Result<(), AgentOpError> {
        let named = (1..=NAME_LIMIT).contains(&self.name.chars().count())
            && !self.name.contains(unfit_for_a_name);
        rule(
            named,
            "name: 1 to 128 characters are expected, without a slash, a control character or one XML does not have",
        )?;
        rule(
            self.disks.len() <= DISKS_LIMIT,
            "disks: at most 16 are expected",
        )?;
        rule(
            distinct(self.disks.iter().map(|disk| disk.id)),
            "disks: every disk has an id of its own",
        )?;
        rule(
            self.interfaces.len() <= INTERFACES_LIMIT,
            "interfaces: at most 16 are expected",
        )?;
        rule(
            self.interfaces
                .iter()
                .all(|interface| of_one_card(&interface.mac)),
            "interfaces: the MAC of a single card is expected, in lowercase as 52:54:00:12:34:56",
        )?;
        rule(
            distinct(self.interfaces.iter().map(|interface| &interface.mac)),
            "interfaces: every interface has a MAC of its own",
        )?;
        rule(
            self.interfaces
                .iter()
                .all(|interface| interface.addresses.len() <= ADDRESSES_LIMIT),
            "interfaces: at most 32 addresses of an interface are expected",
        )?;
        let addresses = || self.interfaces.iter().flat_map(|one| &one.addresses);
        rule(
            addresses().all(of_one_host),
            "interfaces: the addresses of a single host are expected, no loopback, link-local, multicast or broadcast one and no IPv4 address written as IPv6",
        )?;
        rule(
            distinct(addresses()),
            "interfaces: an address belongs to one interface and is named once",
        )
    }
}

fn rule(kept: bool, broken: &str) -> Result<(), AgentOpError> {
    if kept {
        Ok(())
    } else {
        Err(AgentOpError::new(ARGS, format!("spec.{broken}")))
    }
}

fn distinct<T: Ord>(mut values: impl Iterator<Item = T>) -> bool {
    let mut known = BTreeSet::new();
    values.all(|value| known.insert(value))
}

fn of_one_card(mac: &str) -> bool {
    let first = mac
        .get(..2)
        .and_then(|two| u8::from_str_radix(two, 16).ok());
    seen::mac(mac).as_deref() == Some(mac)
        && first.is_some_and(|first| first & 1 == 0 && first != OF_THE_HOST)
        && mac != "00:00:00:00:00:00"
}

fn of_one_host(address: &IpAddr) -> bool {
    let special = match address {
        IpAddr::V4(address) => address.is_link_local() || address.is_broadcast(),
        IpAddr::V6(address) => address.is_unicast_link_local() || address.to_ipv4().is_some(),
    };
    !(special || address.is_unspecified() || address.is_loopback() || address.is_multicast())
}

fn unfit_for_a_name(character: char) -> bool {
    character.is_control() || matches!(character, '/' | '\u{fffe}' | '\u{ffff}')
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use keel::sdk::serde_json;

    use super::*;
    use crate::scope::spec;

    fn refused(change: impl FnOnce(&mut MachineSpec)) -> Option<String> {
        let mut spec: MachineSpec = serde_json::from_value(spec()).unwrap();
        change(&mut spec);
        spec.valid().err().map(|error| {
            assert_eq!(error.key(), "host.error.args");
            error.detail().to_owned()
        })
    }

    #[test]
    fn an_interface_has_the_addresses_of_one_host_and_no_address_is_named_twice() {
        let addresses = |given: [&[&str]; 2]| {
            refused(|spec| {
                let mut second = spec.interfaces[0].clone();
                second.mac = "52:54:00:aa:00:02".to_owned();
                spec.interfaces.push(second);
                for (interface, given) in spec.interfaces.iter_mut().zip(given) {
                    interface.addresses = given
                        .iter()
                        .map(|address| address.parse().unwrap())
                        .collect();
                }
            })
        };
        assert_eq!(
            addresses([&["10.0.0.4", "fd00::4"], &["2001:db8::4"]]),
            None
        );
        for address in [
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "::1",
            "224.0.0.1",
            "ff02::1",
            "255.255.255.255",
            "169.254.1.1",
            "fe80::1",
            "::ffff:192.0.2.1",
            "::192.0.2.1",
        ] {
            let detail = addresses([&["10.0.0.4"], &[address]]).expect(address);
            assert!(detail.contains("a single host"), "{address}: {detail}");
            assert!(!detail.contains(address) || address == "::", "{detail}");
        }
        for twice in [
            [&["10.0.0.4", "10.0.0.4"][..], &[]],
            [&["fd00::4"], &["fd00:0::4"]],
        ] {
            let detail = addresses(twice).unwrap();
            assert!(detail.contains("named once"), "{detail}");
        }
    }

    #[test]
    fn a_name_fits_a_file_and_xml_and_a_mac_is_not_one_the_host_keeps_for_itself() {
        let name = |name: &str| refused(|spec| spec.name = name.to_owned());
        assert_eq!(name("web 1 \u{e9} \u{1f600} <&>"), None);
        for unfit in [
            "a/b",
            "/",
            "a\u{fffe}",
            "a\u{ffff}",
            "a\tb",
            "a\u{0}",
            "a\u{85}",
        ] {
            assert!(name(unfit).is_some(), "{unfit:?}");
        }
        let mac = |mac: &str| refused(|spec| spec.interfaces[0].mac = mac.to_owned());
        assert_eq!(mac("fc:54:00:aa:00:01"), None);
        assert!(mac("fe:54:00:aa:00:01").is_some());
    }
}
