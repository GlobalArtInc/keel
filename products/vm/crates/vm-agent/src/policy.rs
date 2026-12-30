use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use ipnet::IpNet;
use keel::prelude::*;
use keel::sdk::serde_json::Map;

use crate::errors::POLICY;

pub const OLDEST_LIBVIRT: [u64; 3] = [12, 8, 0];
pub const MOST_STORAGES: usize = 64;
pub const MOST_BRIDGES: usize = 256;
pub const MOST_VLAN_RANGES: usize = 2048;

const CLASS: &str = "the policy class vm";
const HYPERVISOR: &str = "/run/libvirt/libvirt-sock";
const STATE: &str = "/var/lib/keel-agent/vm";
const VCPUS: u32 = 64;
const MEMORY_MIB: u64 = 262_144;
const DISK_MIB: u64 = 8_388_608;
const AT_ONCE: u32 = 4;
const PAUSE_SECONDS: u64 = 5;
const IMAGE_MIB: u64 = 32_768;

const STORAGE_NAME: usize = 32;
const BRIDGE_NAME: usize = 15;
const FIELD_NAME: usize = 64;
const VLANS: RangeInclusive<u16> = 1..=4094;
const MIB_IN_BYTES: RangeInclusive<u64> = 1..=u64::MAX >> 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodePolicy {
    pub hypervisor: PathBuf,
    pub state: PathBuf,
    pub storages: BTreeMap<String, PathBuf>,
    pub bridges: BTreeMap<String, BridgePolicy>,
    pub limits: NodeLimits,
    pub starts: StartPolicy,
    pub images: ImagePolicy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgePolicy {
    pub untagged: bool,
    pub vlans: Vec<VlanRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VlanRange {
    from: u16,
    to: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a VLAN from 1 to 4094 or a range of them such as 200-299 is expected")]
pub struct VlanRangeError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct NodeLimits {
    pub vcpus: u32,
    pub memory_mib: u64,
    pub disk_mib: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartPolicy {
    pub at_once: u32,
    pub pause_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImagePolicy {
    pub size_mib: u64,
    pub networks: Vec<IpNet>,
}

impl NodePolicy {
    pub fn of(scope: &dyn AgentScope) -> Result<Self, AgentOpError> {
        Self::read(scope.policy())
    }

    pub(crate) fn without_section() -> Result<Self, AgentOpError> {
        Self::read(&json!({}))
    }

    pub fn read(section: &Value) -> Result<Self, AgentOpError> {
        let known = [
            "hypervisor",
            "state",
            "storages",
            "bridges",
            "limits",
            "starts",
            "images",
        ];
        let class = Section::of(CLASS, section, &known)?;
        let policy = Self {
            hypervisor: class.path("hypervisor", HYPERVISOR)?,
            state: class.path("state", STATE)?,
            storages: class.named("storages", storage_name, path)?,
            bridges: class.named("bridges", bridge_name, bridge)?,
            limits: limits(class.inner("limits", &["vcpus", "memory_mib", "disk_mib"])?)?,
            starts: starts(class.inner("starts", &["at_once", "pause_seconds"])?)?,
            images: images(class.inner("images", &["size_mib", "networks"])?)?,
        };
        policy.counted()?;
        policy.apart()?;
        Ok(policy)
    }

    pub fn storage(&self, name: &str) -> Result<&Path, AgentOpError> {
        self.storages
            .get(name)
            .map(PathBuf::as_path)
            .ok_or_else(|| refused("storages", "the node offers no storage of this name"))
    }

    pub fn bridge(&self, name: &str, vlan: Option<u16>) -> Result<&BridgePolicy, AgentOpError> {
        let bridge = self
            .bridges
            .get(name)
            .ok_or_else(|| refused("bridges", "the node offers no bridge of this name"))?;
        match vlan {
            None if !bridge.untagged => Err(refused(
                &format!("bridges.{name}.untagged"),
                "the bridge carries no untagged traffic",
            )),
            Some(vlan) if !bridge.vlans.iter().any(|range| range.contains(vlan)) => Err(refused(
                &format!("bridges.{name}.vlans"),
                format!("the bridge does not carry the VLAN {vlan}"),
            )),
            _ => Ok(bridge),
        }
    }

    pub fn fits_machine(&self, vcpus: u32, memory_mib: u64) -> Result<(), AgentOpError> {
        within("limits.vcpus", vcpus.into(), self.limits.vcpus.into())?;
        within("limits.memory_mib", memory_mib, self.limits.memory_mib)
    }

    pub fn fits_disk(&self, mib: u64) -> Result<(), AgentOpError> {
        within("limits.disk_mib", mib, self.limits.disk_mib)
    }

    fn counted(&self) -> Result<(), AgentOpError> {
        at_most(MOST_STORAGES, self.storages.len(), "storages", "storages")?;
        at_most(MOST_BRIDGES, self.bridges.len(), "bridges", "bridges")?;
        let ranges = self.bridges.values().map(|bridge| separate(&bridge.vlans));
        at_most(
            MOST_VLAN_RANGES,
            ranges.sum(),
            "bridges",
            "separate ranges of VLANs on all bridges together",
        )
    }

    fn apart(&self) -> Result<(), AgentOpError> {
        let mut places = vec![("state".to_owned(), &self.state)];
        for (name, storage) in &self.storages {
            let field = format!("storages.{name}");
            let taken = places
                .iter()
                .find(|(_, other)| storage.starts_with(other) || other.starts_with(storage));
            if let Some((other, _)) = taken {
                return Err(refused(
                    &field,
                    format!("this directory and that of {other} are one or lie in each other"),
                ));
            }
            places.push((field, storage));
        }
        Ok(())
    }
}

impl VlanRange {
    pub fn contains(&self, vlan: u16) -> bool {
        (self.from..=self.to).contains(&vlan)
    }
}

impl FromStr for VlanRange {
    type Err = VlanRangeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (from, to) = text.split_once('-').unwrap_or((text, text));
        match (vlan(from), vlan(to)) {
            (Some(from), Some(to)) if from <= to => Ok(Self { from, to }),
            _ => Err(VlanRangeError),
        }
    }
}

impl fmt::Display for VlanRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.from == self.to {
            write!(f, "{}", self.from)
        } else {
            write!(f, "{}-{}", self.from, self.to)
        }
    }
}

struct Section<'a> {
    path: String,
    fields: Option<&'a Map<String, Value>>,
}

impl<'a> Section<'a> {
    fn of(path: &str, value: &'a Value, known: &[&str]) -> Result<Self, AgentOpError> {
        let fields = map(path, value)?;
        if let Some(unknown) = fields.keys().find(|field| !known.contains(&field.as_str())) {
            return Err(refused(path, unknown_field(unknown, known)));
        }
        Ok(Self {
            path: path.to_owned(),
            fields: Some(fields),
        })
    }

    fn get(&self, field: &str) -> Option<&'a Value> {
        self.fields.and_then(|fields| fields.get(field))
    }

    fn name(&self, field: &str) -> String {
        if self.path == CLASS {
            field.to_owned()
        } else {
            format!("{}.{field}", self.path)
        }
    }

    fn inner(&self, field: &str, known: &[&str]) -> Result<Self, AgentOpError> {
        let path = self.name(field);
        match self.get(field) {
            Some(value) => Self::of(&path, value, known),
            None => Ok(Self { path, fields: None }),
        }
    }

    fn named<T>(
        &self,
        field: &str,
        check: fn(&str) -> Result<(), &'static str>,
        read: fn(&str, &Value) -> Result<T, AgentOpError>,
    ) -> Result<BTreeMap<String, T>, AgentOpError> {
        let path = self.name(field);
        let Some(value) = self.get(field) else {
            return Ok(BTreeMap::new());
        };
        let mut entries = BTreeMap::new();
        for (name, value) in map(&path, value)? {
            check(name).map_err(|rule| refused(&path, rule))?;
            entries.insert(name.clone(), read(&format!("{path}.{name}"), value)?);
        }
        Ok(entries)
    }

    fn path(&self, field: &str, default: &str) -> Result<PathBuf, AgentOpError> {
        match self.get(field) {
            Some(value) => path(&self.name(field), value),
            None => Ok(PathBuf::from(default)),
        }
    }

    fn number<T: TryFrom<u64>>(
        &self,
        field: &str,
        default: T,
        range: RangeInclusive<u64>,
    ) -> Result<T, AgentOpError> {
        let Some(value) = self.get(field) else {
            return Ok(default);
        };
        value
            .as_u64()
            .filter(|number| range.contains(number))
            .and_then(|number| T::try_from(number).ok())
            .ok_or_else(|| {
                refused(
                    &self.name(field),
                    format!(
                        "a whole number from {} to {} is expected",
                        range.start(),
                        range.end()
                    ),
                )
            })
    }
}

fn limits(section: Section<'_>) -> Result<NodeLimits, AgentOpError> {
    Ok(NodeLimits {
        vcpus: section.number("vcpus", VCPUS, 1..=u32::MAX.into())?,
        memory_mib: section.number("memory_mib", MEMORY_MIB, MIB_IN_BYTES)?,
        disk_mib: section.number("disk_mib", DISK_MIB, MIB_IN_BYTES)?,
    })
}

fn starts(section: Section<'_>) -> Result<StartPolicy, AgentOpError> {
    Ok(StartPolicy {
        at_once: section.number("at_once", AT_ONCE, 1..=64)?,
        pause_seconds: section.number("pause_seconds", PAUSE_SECONDS, 0..=60)?,
    })
}

fn images(section: Section<'_>) -> Result<ImagePolicy, AgentOpError> {
    Ok(ImagePolicy {
        size_mib: section.number("size_mib", IMAGE_MIB, MIB_IN_BYTES)?,
        networks: match section.get("networks") {
            Some(value) => networks(&section.name("networks"), value)?,
            None => Vec::new(),
        },
    })
}

fn networks(field: &str, value: &Value) -> Result<Vec<IpNet>, AgentOpError> {
    value
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .map(|entry| entry.as_str()?.parse().ok())
                .map(|network| network.filter(|network: &IpNet| network.trunc() == *network))
                .collect()
        })
        .ok_or_else(|| {
            refused(
                field,
                "a list of quoted networks such as \"10.20.0.0/16\" is expected, without bits set behind the prefix",
            )
        })
}

fn bridge(name: &str, value: &Value) -> Result<BridgePolicy, AgentOpError> {
    let section = Section::of(name, value, &["untagged", "vlans"])?;
    let untagged = match section.get("untagged") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| refused(&section.name("untagged"), "true or false is expected"))?,
        None => false,
    };
    let vlans = match section.get("vlans") {
        Some(value) => ranges(&section.name("vlans"), value)?,
        None => Vec::new(),
    };
    Ok(BridgePolicy { untagged, vlans })
}

fn ranges(field: &str, value: &Value) -> Result<Vec<VlanRange>, AgentOpError> {
    value
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .map(|entry| entry.as_str()?.parse().ok())
                .collect()
        })
        .ok_or_else(|| {
            refused(
                field,
                format!(
                    "a list of quoted numbers from {} to {} and of ranges such as \"200-299\" is expected",
                    VLANS.start(),
                    VLANS.end()
                ),
            )
        })
}

fn separate(ranges: &[VlanRange]) -> usize {
    let mut ranges = ranges.to_vec();
    ranges.sort_unstable_by_key(|range| range.from);
    let mut reached = None;
    let mut count = 0;
    for range in ranges {
        if reached.is_none_or(|reached: u16| range.from > reached.saturating_add(1)) {
            count += 1;
        }
        reached = reached.max(Some(range.to));
    }
    count
}

fn vlan(text: &str) -> Option<u16> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let number = digits.then(|| text.parse().ok()).flatten()?;
    VLANS.contains(&number).then_some(number)
}

fn path(field: &str, value: &Value) -> Result<PathBuf, AgentOpError> {
    value
        .as_str()
        .filter(|text| text.starts_with('/') && !text.contains('\0'))
        .filter(|text| text.split('/').all(|part| part != "." && part != ".."))
        .map(|text| Path::new(text).components().collect::<PathBuf>())
        .filter(|path| path.parent().is_some())
        .ok_or_else(|| {
            refused(
                field,
                "an absolute path other than / and without . or .. is expected",
            )
        })
}

fn storage_name(name: &str) -> Result<(), &'static str> {
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    let valid = bytes.len() <= STORAGE_NAME
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|byte| edge(byte) || *byte == b'-');
    valid.then_some(()).ok_or(
        "the name of a storage is 1 to 32 lowercase letters, digits and -, no - at either end",
    )
}

fn bridge_name(name: &str) -> Result<(), &'static str> {
    let bytes = name.as_bytes();
    let valid = bytes.len() <= BRIDGE_NAME
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(byte)
        });
    valid.then_some(()).ok_or(
        "the name of a bridge is 1 to 15 lowercase letters, digits, _, . and -, a letter first",
    )
}

fn within(field: &str, asked: u64, limit: u64) -> Result<(), AgentOpError> {
    if (1..=limit).contains(&asked) {
        Ok(())
    } else {
        Err(refused(
            field,
            format!("the node takes 1 to {limit}, not {asked}"),
        ))
    }
}

fn at_most(most: usize, found: usize, field: &str, what: &str) -> Result<(), AgentOpError> {
    if found <= most {
        Ok(())
    } else {
        Err(refused(
            field,
            format!("the node takes at most {most} {what}, not {found}"),
        ))
    }
}

fn map<'a>(field: &str, value: &'a Value) -> Result<&'a Map<String, Value>, AgentOpError> {
    value
        .as_object()
        .ok_or_else(|| refused(field, "a map is expected"))
}

fn unknown_field(name: &str, known: &[&str]) -> String {
    let word = name.len() <= FIELD_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte));
    let known = known.join(", ");
    if word {
        format!("the field {name} is unknown, the known ones are {known}")
    } else {
        format!("a field is unknown, the known ones are {known}")
    }
}

fn refused(field: &str, detail: impl fmt::Display) -> AgentOpError {
    AgentOpError::new(POLICY, format!("{field}: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::Scope;

    fn read(policy: Value) -> Result<NodePolicy, AgentOpError> {
        NodePolicy::of(&Scope(policy))
    }

    #[test]
    fn an_empty_section_offers_nothing_and_keeps_the_limits_of_the_product() {
        let policy = read(json!({ "storages": {}, "bridges": {} })).unwrap();
        assert_eq!(policy, read(json!({})).unwrap());
        assert_eq!(policy.hypervisor, Path::new("/run/libvirt/libvirt-sock"));
        assert_eq!(policy.state, Path::new("/var/lib/keel-agent/vm"));
        assert!(policy.storages.is_empty());
        assert!(policy.bridges.is_empty());
        assert_eq!(policy.starts.at_once, 4);
        assert_eq!(policy.starts.pause_seconds, 5);
        assert_eq!(policy.images.size_mib, 32_768);
        assert!(policy.images.networks.is_empty());
    }

    #[test]
    fn a_policy_that_breaks_a_rule_is_refused_by_the_name_of_the_field_and_without_a_path() {
        for (policy, field) in [
            (json!({ "secret": 1 }), "secret"),
            (json!({ "limits": { "gpus": 1 } }), "gpus"),
            (json!({ "bridges": { "br0": { "mtu": 9000 } } }), "mtu"),
            (json!({ "/var/lib/secret": 1 }), "the policy class vm"),
            (json!([]), "the policy class vm"),
            (json!({ "hypervisor": "secret.sock" }), "hypervisor"),
            (json!({ "state": "/var/../etc/secret" }), "state"),
            (
                json!({ "storages": { "local": "/var/./secret" } }),
                "storages.local",
            ),
            (json!({ "storages": { "local": "//" } }), "storages.local"),
            (
                json!({ "storages": { "local": ["/var/lib/secret"] } }),
                "storages.local",
            ),
            (json!({ "storages": "/var/lib/secret" }), "storages"),
            (
                json!({ "storages": { "/var/lib/secret": "/srv" } }),
                "storages",
            ),
            (json!({ "storages": { "local-": "/srv" } }), "storages"),
            (
                json!({ "storages": { "a": "/srv/secret", "b": "/srv/secret/b" } }),
                "storages.b",
            ),
            (
                json!({ "storages": { "a": "/srv/secret/a", "b": "/srv/secret/" } }),
                "storages.b",
            ),
            (
                json!({ "storages": { "a": "/srv/secret", "b": "/srv//secret" } }),
                "storages.b",
            ),
            (
                json!({ "state": "/srv/secret", "storages": { "a": "/srv/secret/a" } }),
                "storages.a",
            ),
            (
                json!({ "state": "/srv/secret/a", "storages": { "a": "/srv/secret" } }),
                "storages.a",
            ),
            (json!({ "bridges": { "br0123456789abcd": {} } }), "bridges"),
            (json!({ "bridges": { "../br0": {} } }), "bridges"),
            (
                json!({ "bridges": { "br0": { "untagged": "yes" } } }),
                "bridges.br0.untagged",
            ),
            (
                json!({ "bridges": { "br0": { "vlans": ["0"] } } }),
                "bridges.br0.vlans",
            ),
            (
                json!({ "bridges": { "br0": { "vlans": ["4095"] } } }),
                "bridges.br0.vlans",
            ),
            (
                json!({ "bridges": { "br0": { "vlans": ["300-200"] } } }),
                "bridges.br0.vlans",
            ),
            (
                json!({ "bridges": { "br0": { "vlans": ["120", "+121"] } } }),
                "bridges.br0.vlans",
            ),
            (json!({ "limits": { "vcpus": 0 } }), "limits.vcpus"),
            (
                json!({ "limits": { "vcpus": 4_294_967_296_u64 } }),
                "limits.vcpus",
            ),
            (
                json!({ "limits": { "memory_mib": -1 } }),
                "limits.memory_mib",
            ),
            (json!({ "limits": { "disk_mib": 1.5 } }), "limits.disk_mib"),
            (json!({ "starts": { "at_once": 0 } }), "starts.at_once"),
            (json!({ "starts": { "at_once": 65 } }), "starts.at_once"),
            (
                json!({ "starts": { "pause_seconds": 61 } }),
                "starts.pause_seconds",
            ),
            (json!({ "images": { "size_mib": 0 } }), "images.size_mib"),
            (
                json!({ "images": { "networks": "10.0.0.0/8" } }),
                "images.networks",
            ),
            (
                json!({ "images": { "networks": ["10.0.0.0/8", "10.0.0.1/8"] } }),
                "images.networks",
            ),
            (
                json!({ "images": { "networks": ["10.0.0.1"] } }),
                "images.networks",
            ),
            (json!({ "images": { "mirrors": [] } }), "mirrors"),
        ] {
            let error = read(policy.clone()).expect_err("a refusal");
            assert_eq!(error.key(), "host.error.policy", "{policy}");
            assert!(error.detail().contains(field), "{policy}: {error}");
            assert!(!error.detail().contains("/srv"), "{policy}: {error}");
            assert!(!error.detail().contains("/var"), "{policy}: {error}");
        }
    }

    #[test]
    fn a_bridge_carries_the_named_vlans_and_no_other() {
        let policy = read(json!({
            "bridges": { "br0": { "vlans": ["120", "200-299"], "untagged": false } }
        }))
        .unwrap();
        let carried: Vec<String> = policy.bridges["br0"]
            .vlans
            .iter()
            .map(VlanRange::to_string)
            .collect();
        assert_eq!(carried, ["120", "200-299"]);
        let read: Vec<VlanRange> = carried.iter().map(|text| text.parse().unwrap()).collect();
        assert_eq!(read, policy.bridges["br0"].vlans);
        for vlan in [120, 200, 250, 299] {
            assert!(policy.bridge("br0", Some(vlan)).is_ok(), "{vlan}");
        }
        for (name, vlan) in [
            ("br0", Some(121)),
            ("br0", Some(300)),
            ("br0", Some(0)),
            ("br0", None),
            ("br9", Some(120)),
        ] {
            let error = policy.bridge(name, vlan).expect_err("a refusal");
            assert_eq!(error.key(), "host.error.policy", "{name} {vlan:?}");
        }
    }

    #[test]
    fn a_policy_names_no_more_than_the_panel_takes_and_neighbouring_vlans_count_as_one_range() {
        let storages = |count: usize| {
            let named = (0..count).map(|at| (format!("s{at}"), json!(format!("/srv/s{at}"))));
            json!({ "storages": named.collect::<Map<_, _>>() })
        };
        let bridges = |count: usize, vlans: &[String]| {
            let named = (0..count).map(|at| (format!("br{at}"), json!({ "vlans": vlans })));
            json!({ "bridges": named.collect::<Map<_, _>>() })
        };
        let odd: Vec<String> = (0..1024).map(|at| (at * 2 + 1).to_string()).collect();
        let every: Vec<String> = (1..=4094).rev().map(|vlan| vlan.to_string()).collect();
        let nested = ["1-100", "5", "20-30", "99-101", "103"].map(str::to_owned);
        assert_eq!(
            separate(&read(bridges(1, &nested)).unwrap().bridges["br0"].vlans),
            2
        );
        for allowed in [
            storages(MOST_STORAGES),
            bridges(MOST_BRIDGES, &every),
            bridges(2, &odd),
        ] {
            assert!(read(allowed).is_ok());
        }
        let mut over = bridges(2, &odd);
        over["bridges"]["br2"] = json!({ "vlans": ["7"] });
        for (policy, field) in [
            (storages(MOST_STORAGES + 1), "storages: "),
            (bridges(MOST_BRIDGES + 1, &[]), "bridges: "),
            (over, "bridges: "),
        ] {
            let error = read(policy).expect_err("a refusal");
            assert_eq!(error.key(), "host.error.policy");
            assert!(error.detail().starts_with(field), "{error}");
        }
    }

    #[test]
    fn a_storage_is_reached_by_its_name() {
        let policy = read(json!({ "storages": { "local": "/srv//vm/" } })).unwrap();
        assert_eq!(policy.storage("local").unwrap(), Path::new("/srv/vm"));
        let error = policy.storage("/srv/vm").expect_err("a refusal");
        assert_eq!(error.key(), "host.error.policy");
        assert!(!error.detail().contains("/srv"), "{error}");
    }

    #[test]
    fn a_machine_and_a_disk_fit_into_the_limits_of_the_node() {
        let policy = read(json!({})).unwrap();
        assert_eq!(policy.fits_machine(64, 262_144), Ok(()));
        assert_eq!(policy.fits_disk(8_388_608), Ok(()));
        for (refusal, field, limit) in [
            (policy.fits_machine(65, 1024), "limits.vcpus", "64"),
            (
                policy.fits_machine(1, 262_145),
                "limits.memory_mib",
                "262144",
            ),
            (policy.fits_machine(0, 1024), "limits.vcpus", "64"),
            (policy.fits_machine(1, 0), "limits.memory_mib", "262144"),
            (policy.fits_disk(8_388_609), "limits.disk_mib", "8388608"),
            (policy.fits_disk(0), "limits.disk_mib", "8388608"),
        ] {
            let error = refusal.expect_err("a refusal");
            assert_eq!(error.key(), "host.error.policy");
            assert!(error.detail().contains(field), "{error}");
            assert!(error.detail().contains(limit), "{error}");
        }
    }
}
