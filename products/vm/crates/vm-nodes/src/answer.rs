use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::serde_json;
use keel_vm_agent::hypervisor::HypervisorVersion;
use keel_vm_agent::ops::host::{BridgeProbe, StorageProbe};
use keel_vm_agent::policy::{
    MOST_BRIDGES, MOST_STORAGES, MOST_VLAN_RANGES, NodeLimits, OLDEST_LIBVIRT, VlanRange,
};

pub(crate) const UNREADABLE: &str = "vm.node.error.answer";
pub(crate) const LIBVIRT_SILENT: &str = "vm.node.error.libvirt_unreachable";
pub(crate) const LIBVIRT_LATE: &str = "vm.node.error.libvirt_timeout";
pub(crate) const LIBVIRT_REFUSED: &str = "vm.node.error.libvirt_refused";
pub(crate) const LIBVIRT_OLD: &str = "vm.node.error.libvirt_old";
pub(crate) const MAX_DETAIL: usize = 512;

const UNREACHABLE: &str = "host.error.unreachable";
const TIMEOUT: &str = "host.error.timeout";
const MAX_TEXT: usize = 128;
const MAX_STORAGE_NAME: usize = 32;
const MAX_BRIDGE_NAME: usize = 15;
const MAX_VLAN: u16 = 4094;

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Wire {
    boot_id: Option<String>,
    kernel: Option<String>,
    arch: String,
    threads: u32,
    memory_mib: u64,
    memory_free_mib: u64,
    kvm: bool,
    apparmor: Option<bool>,
    confined: Option<bool>,
    hypervisor: Option<HypervisorVersion>,
    hypervisor_error: Option<String>,
    storages: Vec<StorageProbe>,
    bridges: Vec<BridgeProbe>,
    limits: NodeLimits,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Answer {
    pub boot_id: Option<String>,
    pub facts: Facts,
    pub measured: Measured,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Facts {
    pub kernel: Option<String>,
    pub arch: String,
    pub threads: u32,
    pub memory_mib: i64,
    pub kvm: bool,
    pub isolated: bool,
    pub hypervisor: Option<HypervisorVersion>,
    pub hypervisor_error: Option<String>,
    pub storages: Vec<StorageFacts>,
    pub bridges: Vec<BridgeProbe>,
    pub limits: Limits,
}

impl Facts {
    pub fn libvirt(&self) -> Option<&str> {
        self.hypervisor
            .as_ref()
            .map(|version| version.libvirt.as_str())
    }

    pub fn hypervisor_fault(&self) -> Option<&str> {
        match self.libvirt() {
            Some(version) => (!starts_machines(version)).then_some(LIBVIRT_OLD),
            None => Some(self.hypervisor_error.as_deref().unwrap_or(LIBVIRT_REFUSED)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct StorageFacts {
    pub name: String,
    pub present: bool,
    pub private: bool,
    pub clones: Option<bool>,
}

impl StorageFacts {
    pub fn usable(&self) -> bool {
        self.present && self.private
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Limits {
    pub vcpus: u32,
    pub memory_mib: i64,
    pub disk_mib: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Measured {
    pub memory_free_mib: i64,
    pub storages: BTreeMap<String, Measure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Measure {
    pub total_mib: i64,
    pub free_mib: i64,
    pub clones: bool,
    pub prepared: bool,
}

impl Answer {
    pub fn read(told: Value) -> Result<Self> {
        let wire: Wire =
            serde_json::from_value(told).map_err(|error| unreadable(&error.to_string()))?;
        let boot_id = wire.boot_id.map(boot_id).transpose()?;
        let mut measured = Measured {
            memory_free_mib: mib(wire.memory_free_mib.min(wire.memory_mib))?,
            storages: BTreeMap::new(),
        };
        let mut storages = Vec::new();
        for told in distinct(wire.storages, MOST_STORAGES, |storage| &storage.name)? {
            if !storage_name(&told.name) {
                return Err(unreadable("the name of a storage"));
            }
            let storage = StorageFacts {
                name: told.name,
                present: told.present,
                private: told.private,
                clones: told.clones,
            };
            if storage.usable() {
                let room = Measure {
                    total_mib: mib(told.total_mib)?,
                    free_mib: mib(told.free_mib.min(told.total_mib))?,
                    clones: told.clones == Some(true),
                    prepared: told.prepared,
                };
                measured.storages.insert(storage.name.clone(), room);
            }
            storages.push(storage);
        }
        let mut bridges = distinct(wire.bridges, MOST_BRIDGES, |bridge| &bridge.name)?;
        let mut ranges = 0;
        for bridge in &mut bridges {
            if !bridge_name(&bridge.name) {
                return Err(unreadable("the name of a bridge"));
            }
            if bridge.default_vlan.is_some_and(|vlan| vlan > MAX_VLAN) {
                return Err(unreadable("the VLAN the ports of a bridge begin in"));
            }
            bridge.vlans = merged(&bridge.vlans)?;
            ranges += bridge.vlans.len();
        }
        if ranges > MOST_VLAN_RANGES {
            return Err(unreadable("too many ranges of VLANs"));
        }
        let (hypervisor, hypervisor_error) = match (wire.hypervisor, wire.hypervisor_error) {
            (Some(version), None) => (Some(versions(version)), None),
            (_, Some(error)) => (None, Some(silence(&error).to_owned())),
            (None, None) => (None, Some(LIBVIRT_REFUSED.to_owned())),
        };
        Ok(Self {
            boot_id,
            facts: Facts {
                kernel: wire.kernel.map(|kernel| clean(&kernel, MAX_TEXT)),
                arch: clean(&wire.arch, MAX_TEXT),
                threads: wire.threads,
                memory_mib: mib(wire.memory_mib)?,
                kvm: wire.kvm,
                isolated: wire.confined.or(wire.apparmor).unwrap_or(false),
                hypervisor,
                hypervisor_error,
                storages,
                bridges,
                limits: Limits {
                    vcpus: wire.limits.vcpus,
                    memory_mib: mib(wire.limits.memory_mib)?,
                    disk_mib: mib(wire.limits.disk_mib)?,
                },
            },
            measured,
        })
    }
}

pub(crate) fn clean(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|letter| !letter.is_control())
        .take(limit)
        .collect()
}

pub(crate) fn needed_libvirt() -> String {
    OLDEST_LIBVIRT.map(|part| part.to_string()).join(".")
}

fn starts_machines(libvirt: &str) -> bool {
    let parts: Option<Vec<u64>> = libvirt.split('.').map(|part| part.parse().ok()).collect();
    parts
        .and_then(|parts| <[u64; 3]>::try_from(parts).ok())
        .is_some_and(|version| version >= OLDEST_LIBVIRT)
}

fn unreadable(detail: &str) -> KeelError {
    KeelError::unavailable(UNREADABLE).param("detail", clean(detail, MAX_DETAIL))
}

fn boot_id(told: String) -> Result<String> {
    let known = (1..=MAX_TEXT).contains(&told.len())
        && told
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    known
        .then_some(told)
        .ok_or_else(|| unreadable("the boot id"))
}

fn mib(told: u64) -> Result<i64> {
    i64::try_from(told).map_err(|_| unreadable("a size"))
}

fn versions(told: HypervisorVersion) -> HypervisorVersion {
    HypervisorVersion {
        libvirt: clean(&told.libvirt, MAX_TEXT),
        qemu: clean(&told.qemu, MAX_TEXT),
    }
}

fn silence(key: &str) -> &'static str {
    match key {
        UNREACHABLE => LIBVIRT_SILENT,
        TIMEOUT => LIBVIRT_LATE,
        _ => LIBVIRT_REFUSED,
    }
}

fn distinct<T>(mut told: Vec<T>, limit: usize, name: fn(&T) -> &String) -> Result<Vec<T>> {
    let names: BTreeSet<&String> = told.iter().map(name).collect();
    if told.len() > limit || names.len() != told.len() {
        return Err(unreadable("too many names or one of them twice"));
    }
    told.sort_by(|one, other| name(one).cmp(name(other)));
    Ok(told)
}

fn storage_name(name: &str) -> bool {
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    bytes.len() <= MAX_STORAGE_NAME
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|byte| edge(byte) || *byte == b'-')
}

fn bridge_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= MAX_BRIDGE_NAME
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(byte))
}

fn merged(told: &[String]) -> Result<Vec<String>> {
    let mut spans = told
        .iter()
        .map(|text| span(text).ok_or_else(|| unreadable("a range of VLANs")))
        .collect::<Result<Vec<(u16, u16)>>>()?;
    spans.sort_unstable();
    let mut merged: Vec<(u16, u16)> = Vec::new();
    for (from, to) in spans {
        match merged.last_mut() {
            Some((_, end)) if from <= end.saturating_add(1) => *end = to.max(*end),
            _ => merged.push((from, to)),
        }
    }
    Ok(merged
        .into_iter()
        .map(|(from, to)| match from == to {
            true => from.to_string(),
            false => format!("{from}-{to}"),
        })
        .collect())
}

fn span(text: &str) -> Option<(u16, u16)> {
    text.parse::<VlanRange>().ok()?;
    let (from, to) = text.split_once('-').unwrap_or((text, text));
    Some((from.parse().ok()?, to.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(changes: Value) -> Value {
        let mut answer = json!({
            "bootId": "2f1f9b1e-6c3a-4d57-9a55-0d5c1f0a7e01",
            "kernel": "6.12.0",
            "arch": "x86_64",
            "threads": 16,
            "memoryMib": 65_536,
            "memoryFreeMib": 60_000,
            "kvm": true,
            "apparmor": true,
            "hypervisor": { "libvirt": "12.9.0", "qemu": "11.1.4" },
            "hypervisorError": null,
            "storages": [storage("local")],
            "bridges": [bridge("br0", &["120"])],
            "limits": { "vcpus": 64, "memoryMib": 1024, "diskMib": 1024 },
        });
        for (field, value) in changes.as_object().unwrap() {
            answer[field] = value.clone();
        }
        answer
    }

    fn storage(name: &str) -> Value {
        json!({ "name": name, "present": true, "private": true, "clones": true,
            "totalMib": 100, "freeMib": 60 })
    }

    fn bridge(name: &str, vlans: &[&str]) -> Value {
        json!({ "name": name, "present": true, "vlanFiltering": true, "untagged": false, "vlans": vlans })
    }

    fn begins(vlan: Value) -> Value {
        let mut bridge = bridge("br0", &["120"]);
        bridge["defaultVlan"] = vlan;
        bridge
    }

    #[test]
    fn the_vlan_the_ports_of_a_bridge_begin_in_is_kept_and_an_older_agent_does_not_tell_it() {
        for (told_bridge, kept) in [
            (begins(json!(0)), Some(0)),
            (begins(json!(4094)), Some(4094)),
            (begins(json!(null)), None),
            (bridge("br0", &["120"]), None),
        ] {
            let answer = Answer::read(told(json!({ "bridges": [told_bridge] }))).unwrap();
            assert_eq!(answer.facts.bridges[0].default_vlan, kept);
        }
    }

    #[test]
    fn an_answer_is_split_into_what_a_node_is_and_what_changes_by_itself() {
        let one = Answer::read(told(json!({}))).unwrap();
        let mut later = told(json!({ "memoryFreeMib": 1 }));
        later["storages"][0]["freeMib"] = json!(2);
        later["storages"][0]["totalMib"] = json!(99);
        let later = Answer::read(later).unwrap();
        assert_eq!(one.facts, later.facts);
        assert_eq!(later.measured.memory_free_mib, 1);
        let room = later.measured.storages["local"];
        assert_eq!((room.total_mib, room.free_mib), (99, 2));
    }

    #[test]
    fn an_answer_with_a_name_a_number_or_a_count_nobody_would_grant_is_refused_whole() {
        let many: Vec<Value> = (0..=MOST_STORAGES)
            .map(|number| storage(&format!("s{number}")))
            .collect();
        let odd: Vec<String> = (0..1500)
            .map(|number| (number * 2 + 1).to_string())
            .collect();
        let odd: Vec<&str> = odd.iter().map(String::as_str).collect();
        for changes in [
            json!({ "storages": [storage("../etc")] }),
            json!({ "storages": [storage("")] }),
            json!({ "storages": [storage("local"), storage("local")] }),
            json!({ "storages": many }),
            json!({ "bridges": [bridge("br0; reboot", &[])] }),
            json!({ "bridges": [bridge("a-name-too-long-for-linux", &[])] }),
            json!({ "bridges": [bridge("br0", &["1-9999"])] }),
            json!({ "bridges": [begins(json!(4095))] }),
            json!({ "bridges": [bridge("br0", &odd), bridge("br1", &odd)] }),
            json!({ "bootId": "\u{0}" }),
            json!({ "memoryMib": u64::MAX, "memoryFreeMib": 0 }),
            json!({ "threads": -1 }),
            json!({ "threads": "z".repeat(MAX_DETAIL) }),
            json!({ "arch": null }),
        ] {
            let refused = Answer::read(told(changes.clone())).unwrap_err();
            assert_eq!(refused.key(), UNREADABLE, "{changes}");
            let detail = refused.params()["detail"].as_str().unwrap();
            assert!(detail.len() <= MAX_DETAIL, "{detail}");
        }
    }

    #[test]
    fn the_vlans_of_a_bridge_are_merged_and_the_words_of_a_node_carry_no_control_characters() {
        let answer = Answer::read(told(json!({
            "bridges": [bridge("br0", &["300", "120", "121-130", "125-140", "120"])],
            "kernel": "6.12\u{0}\n<b>",
        })))
        .unwrap();
        assert_eq!(answer.facts.bridges[0].vlans, ["120-140", "300"]);
        assert_eq!(answer.facts.kernel.as_deref(), Some("6.12<b>"));
    }

    #[test]
    fn a_node_is_isolated_only_when_it_says_so() {
        for (apparmor, confined, isolated) in [
            (json!(true), json!(null), true),
            (json!(false), json!(null), false),
            (json!(null), json!(null), false),
            (json!(true), json!(false), false),
            (json!(false), json!(true), true),
        ] {
            let changes = json!({ "apparmor": apparmor, "confined": confined });
            let answer = Answer::read(told(changes.clone())).unwrap();
            assert_eq!(answer.facts.isolated, isolated, "{changes}");
        }
    }

    #[test]
    fn only_a_libvirt_as_new_as_the_agent_asks_for_starts_machines() {
        for (libvirt, fault) in [
            ("12.8.0", None),
            ("12.10.0", None),
            ("13.0.0", None),
            ("12.7.9", Some(LIBVIRT_OLD)),
            ("11.10.0", Some(LIBVIRT_OLD)),
            ("12.8", Some(LIBVIRT_OLD)),
            ("the newest", Some(LIBVIRT_OLD)),
        ] {
            let changes = json!({ "hypervisor": { "libvirt": libvirt, "qemu": "11.1.4" } });
            let facts = Answer::read(told(changes)).unwrap().facts;
            assert_eq!(facts.hypervisor_fault(), fault, "{libvirt}");
        }
    }

    #[test]
    fn a_libvirt_that_does_not_answer_is_a_fact_about_the_node_in_words_of_our_own() {
        for (error, key) in [
            (json!("host.error.unreachable"), LIBVIRT_SILENT),
            (json!("host.error.timeout"), LIBVIRT_LATE),
            (json!("whatever {the} node says"), LIBVIRT_REFUSED),
            (json!(null), LIBVIRT_REFUSED),
        ] {
            let changes = json!({ "hypervisor": null, "hypervisorError": error });
            let facts = Answer::read(told(changes)).unwrap().facts;
            assert_eq!(facts.hypervisor_error.as_deref(), Some(key));
            assert_eq!(facts.hypervisor_fault(), Some(key));
            assert_eq!(facts.hypervisor, None);
        }
    }
}
