use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use keel::prelude::*;

use super::CLASS;
use crate::errors::ARGS;
use crate::files::number;
use crate::hypervisor::{
    Domain, DomainReason, DomainState, Hypervisor, HypervisorError, HypervisorVersion, Sent,
};
use crate::names::{HOST_INVENTORY, HOST_PROBE};
use crate::policy::{NodeLimits, NodePolicy, VlanRange};
use crate::records::{Found, Machines, Ownership};
use crate::volumes::Storage;
use crate::{MachineId, Parts, seen};

pub(crate) const ANSWER: Duration = Duration::from_secs(5);
pub(crate) const CONFINEMENT: Duration = Duration::from_millis(900);
const PAGE_LIMIT: u16 = 200;
const PAGE_TIME: Duration = Duration::from_secs(3);
const TOLD_AFTER: Duration = Duration::from_millis(4700);
const NAME_LIMIT: usize = 256;
const ADDRESSES_LIMIT: usize = 32;
const STRANGE_LIMIT: usize = 16;
const UNREADABLE: &str = ".";

type Neighbours = BTreeMap<String, Vec<IpAddr>>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ProbeArgs {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct HostProbe {
    pub boot_id: Option<String>,
    pub kernel: Option<String>,
    pub arch: String,
    pub threads: u32,
    pub memory_mib: u64,
    pub memory_free_mib: u64,
    pub kvm: bool,
    pub apparmor: bool,
    pub confined: Option<bool>,
    pub hypervisor: Option<HypervisorVersion>,
    pub hypervisor_error: Option<String>,
    pub storages: Vec<StorageProbe>,
    pub bridges: Vec<BridgeProbe>,
    pub limits: NodeLimits,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct StorageProbe {
    pub name: String,
    pub present: bool,
    pub private: bool,
    pub clones: Option<bool>,
    #[serde(default)]
    pub prepared: bool,
    pub total_mib: u64,
    pub free_mib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct BridgeProbe {
    pub name: String,
    pub present: bool,
    pub vlan_filtering: bool,
    pub default_vlan: Option<u16>,
    pub untagged: bool,
    pub vlans: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct InventoryArgs {
    pub after: Option<Id>,
    #[schemars(range(min = 1, max = 200))]
    pub limit: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct HostInventory {
    pub boot_id: Option<String>,
    #[serde(default)]
    pub stopping: bool,
    pub machines: Vec<MachineSeen>,
    pub next: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct MachineSeen {
    pub id: Id,
    pub uuid: String,
    pub name: String,
    pub state: DomainState,
    pub reason: DomainReason,
    pub autostart: bool,
    pub defined: bool,
    pub described: bool,
    pub macs: Vec<String>,
    pub addresses: Vec<IpAddr>,
    pub ownership: Option<OwnershipSeen>,
    pub epoch: Option<i64>,
    pub spec_rev: Option<i64>,
    pub set: Option<Id>,
    pub making: Option<Id>,
    #[serde(default)]
    pub strange: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum OwnershipSeen {
    Owned,
    Quarantined,
    Damaged,
}

pub fn keeps_vlans_apart(default_vlan: u16) -> bool {
    matches!(default_vlan, 0 | 1)
}

pub(crate) fn operations(parts: &Parts) -> Vec<AgentOp> {
    let probing = parts.clone();
    let listing = parts.clone();
    vec![
        AgentOp::read::<ProbeArgs, HostProbe>(HOST_PROBE, move |scope, _| probe(&probing, scope))
            .policy(CLASS)
            .answers_within(ANSWER),
        AgentOp::read::<InventoryArgs, HostInventory>(HOST_INVENTORY, move |scope, args| {
            inventory(&listing, scope, args, PAGE_TIME)
        })
        .policy(CLASS)
        .answers_within(ANSWER),
    ]
}

fn probe(parts: &Parts, scope: &dyn AgentScope) -> Result<HostProbe, AgentOpError> {
    let policy = NodePolicy::of(scope)?;
    let facts = &parts.facts;
    let memory = facts.memory();
    let connected = (parts.hypervisor)(&policy);
    let (hypervisor, hypervisor_error, confined) = match connected.version() {
        Ok(version) => (Some(version), None, confined(connected.as_ref())),
        Err(error) => (None, Some(error.key().to_owned()), None),
    };
    let storages = policy.storages.iter().map(|(name, path)| {
        let found = facts.storage(path);
        StorageProbe {
            name: name.clone(),
            present: found.present,
            private: found.private,
            clones: found.clones,
            prepared: Storage::open(&policy, name).is_ok(),
            total_mib: found.total_mib,
            free_mib: found.free_mib,
        }
    });
    let bridges = policy.bridges.iter().map(|(name, granted)| {
        let found = facts.bridge(name);
        BridgeProbe {
            name: name.clone(),
            present: found.present,
            vlan_filtering: found.vlan_filtering,
            default_vlan: found.default_vlan,
            untagged: granted.untagged,
            vlans: granted.vlans.iter().map(VlanRange::to_string).collect(),
        }
    });
    Ok(HostProbe {
        boot_id: facts.boot_id(),
        kernel: facts.kernel(),
        arch: facts.arch(),
        threads: facts.threads(),
        memory_mib: memory.total_mib,
        memory_free_mib: memory.free_mib,
        kvm: facts.kvm(),
        apparmor: facts.apparmor(),
        confined,
        hypervisor,
        hypervisor_error,
        storages: storages.collect(),
        bridges: bridges.collect(),
        limits: policy.limits,
    })
}

fn confined(hypervisor: &dyn Hypervisor) -> Option<bool> {
    match hypervisor.confinement(CONFINEMENT) {
        Ok(confinement) => Some(confinement.is_some()),
        Err(error) => {
            tracing::warn!(%error, "whether libvirt keeps the machines apart is not known");
            None
        }
    }
}

fn inventory(
    parts: &Parts,
    scope: &dyn AgentScope,
    args: InventoryArgs,
    time: Duration,
) -> Result<HostInventory, AgentOpError> {
    let begun = Instant::now();
    if !(1..=PAGE_LIMIT).contains(&args.limit) {
        return Err(AgentOpError::new(
            ARGS,
            format!("limit: 1 to {PAGE_LIMIT} machines at once"),
        ));
    }
    let policy = NodePolicy::of(scope)?;
    let hypervisor = (parts.hypervisor)(&policy);
    let mut known: BTreeMap<MachineId, Option<Domain>> = hypervisor
        .domains()?
        .into_iter()
        .map(|domain| (domain.id, Some(domain)))
        .collect();
    let records = Machines::of(&policy);
    for id in records.ids()? {
        known.entry(id).or_default();
    }
    let storages = opened(&policy);
    for id in storages.iter().flat_map(machines_of) {
        known.entry(MachineId::from(id)).or_default();
    }
    known.retain(|id, _| args.after.is_none_or(|after| id.id() > after));
    let look = Look {
        hypervisor: hypervisor.as_ref(),
        records,
        storages,
        neighbours: parts.facts.neighbours(),
    };
    let mut machines = Vec::new();
    let mut next = None;
    let mut known = known.into_iter().peekable();
    while let Some((id, domain)) = known.next() {
        machines.extend(look.at(id, domain)?);
        let full = machines.len() >= args.limit.into();
        let late = !machines.is_empty() && begun.elapsed() >= time;
        if (full || late) && known.peek().is_some() {
            next = Some(id.id());
            break;
        }
    }
    let left = TOLD_AFTER.saturating_sub(begun.elapsed());
    Ok(HostInventory {
        boot_id: parts.facts.boot_id(),
        stopping: parts.facts.stopping(left),
        machines,
        next,
    })
}

struct Look<'a> {
    hypervisor: &'a dyn Hypervisor,
    records: Machines,
    storages: Vec<Storage>,
    neighbours: Neighbours,
}

fn opened(policy: &NodePolicy) -> Vec<Storage> {
    let open = |name: &String| match Storage::open(policy, name) {
        Ok(storage) => Some(storage),
        Err(error) => {
            tracing::debug!(storage = name, %error, "an inventory passes over a storage that does not open");
            None
        }
    };
    policy.storages.keys().filter_map(open).collect()
}

fn machines_of(storage: &Storage) -> Vec<Id> {
    storage.machines().unwrap_or_else(|error| {
        tracing::warn!(storage = storage.name(), %error, "whose files lie in a storage is not known");
        Vec::new()
    })
}

impl Look<'_> {
    fn at(
        &self,
        id: MachineId,
        listed: Option<Domain>,
    ) -> Result<Option<MachineSeen>, AgentOpError> {
        let lying = self.lying(id);
        let found = self.records.read(id)?;
        let strange = self.strange(id, lying, &found);
        let domain = match listed {
            Some(domain) => Some(domain),
            None => there(self.hypervisor.domain(id))?,
        };
        let defined = match domain {
            Some(domain) => self.defined(domain)?,
            None => None,
        };
        let mut machine = match defined {
            Some(machine) => machine,
            None if found == Found::Absent && strange.is_empty() => return Ok(None),
            None => undefined(id),
        };
        machine.strange = strange;
        let mut own = Vec::new();
        match found {
            Found::Absent => {}
            Found::Damaged(_) => machine.ownership = Some(OwnershipSeen::Damaged),
            Found::Kept(record) => {
                machine.ownership = Some(record.ownership.into());
                machine.epoch = Some(record.epoch);
                machine.spec_rev = Some(record.spec_rev);
                machine.set = Some(record.set);
                machine.making = record.making;
                if !machine.defined {
                    machine.name = record.spec.name;
                }
                let interfaces = record.spec.interfaces.into_iter();
                own.extend(interfaces.flat_map(|interface| interface.addresses));
            }
        }
        let macs = machine.macs.iter();
        let met = macs.filter_map(|mac| self.neighbours.get(mac)).flatten();
        machine.addresses = addresses(own.iter().chain(met));
        Ok(Some(machine))
    }

    fn lying(&self, id: MachineId) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for storage in &self.storages {
            match storage.machine(id.id()).contents() {
                Ok(found) => names.extend(found),
                Err(error) => {
                    tracing::warn!(machine = %id.id(), storage = storage.name(), %error, "what lies in the folder of a machine is not known");
                    names.insert(UNREADABLE.to_owned());
                }
            }
        }
        names
    }

    fn strange(&self, id: MachineId, mut names: BTreeSet<String>, found: &Found) -> Vec<String> {
        if let Found::Kept(record) = found {
            names.retain(|name| number(name).is_none_or(|set| !record.names(set)));
        }
        if !names.is_empty() {
            let still = self.lying(id);
            names.retain(|name| still.contains(name));
        }
        let names = names.into_iter().take(STRANGE_LIMIT);
        names
            .map(|name| name.chars().take(NAME_LIMIT).collect())
            .collect()
    }

    fn defined(&self, domain: Domain) -> Result<Option<MachineSeen>, HypervisorError> {
        let live = domain.state.active();
        let macs = match self.hypervisor.description(domain.id, live) {
            Ok(description) => seen::macs(&description),
            Err(
                HypervisorError::Refused(_)
                | HypervisorError::WrongState
                | HypervisorError::Timeout(Sent::Unknown),
            ) => None,
            Err(HypervisorError::Missing) => return Ok(None),
            Err(
                error @ (HypervisorError::Timeout(Sent::No) | HypervisorError::Disconnected { .. }),
            ) => return Err(error),
        };
        Ok(Some(MachineSeen {
            name: domain.name.chars().take(NAME_LIMIT).collect(),
            state: domain.state,
            reason: domain.reason,
            autostart: domain.autostart,
            defined: true,
            described: macs.is_some(),
            macs: macs.unwrap_or_default(),
            ..undefined(domain.id)
        }))
    }
}

impl From<Ownership> for OwnershipSeen {
    fn from(ownership: Ownership) -> Self {
        match ownership {
            Ownership::Owned => OwnershipSeen::Owned,
            Ownership::Quarantined => OwnershipSeen::Quarantined,
        }
    }
}

fn there(domain: Result<Domain, HypervisorError>) -> Result<Option<Domain>, HypervisorError> {
    match domain {
        Ok(domain) => Ok(Some(domain)),
        Err(HypervisorError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

fn undefined(id: MachineId) -> MachineSeen {
    MachineSeen {
        id: id.id(),
        uuid: id.uuid(),
        name: String::new(),
        state: DomainState::Stopped,
        reason: DomainReason::Unknown,
        autostart: false,
        defined: false,
        described: false,
        macs: Vec::new(),
        addresses: Vec::new(),
        ownership: None,
        epoch: None,
        spec_rev: None,
        set: None,
        making: None,
        strange: Vec::new(),
    }
}

fn addresses<'a>(known: impl Iterator<Item = &'a IpAddr>) -> Vec<IpAddr> {
    let mut addresses = BTreeSet::new();
    for address in known {
        if addresses.len() < ADDRESSES_LIMIT {
            addresses.insert(*address);
        }
    }
    addresses.into_iter().collect()
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use keel::sdk::serde::de::DeserializeOwned;
    use keel::sdk::serde_json;

    use super::*;
    use crate::facts::LinuxFacts;
    use crate::hypervisor::Sent;
    use crate::names::{MACHINE_PUT, MACHINE_QUARANTINE};
    use crate::ops::machine;
    use crate::scope::{Scope, spec};
    use crate::testing::{
        Break, FakeFacts, FakeHypervisor, FakeVolumes, HypervisorCall, new_directory,
    };

    const ARP: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.0.2.10       0x1         0x2         52:54:00:aa:00:01     *        br0
192.0.2.11       0x1         0x0         00:00:00:00:00:00     *        br0
192.0.2.10       0x1         0x2         52:54:00:AA:00:01     *        br0.120
192.0.2.9        0x1         0x6         52:54:00:aa:00:01     *        br0
192.0.2.12       0x1         0x0         52:54:00:aa:00:01     *        br0
";

    struct Host {
        dir: tempfile::TempDir,
        hypervisor: FakeHypervisor,
    }

    impl Host {
        fn new() -> Self {
            let mode = fs::Permissions::from_mode(0o700);
            Self {
                dir: tempfile::Builder::new()
                    .permissions(mode)
                    .tempdir()
                    .unwrap(),
                hypervisor: FakeHypervisor::default(),
            }
        }

        fn prepared() -> Self {
            let host = Self::new();
            new_directory(&host.dir.path().join("local"));
            let policy = NodePolicy::of(&host.scope()).unwrap();
            Storage::prepare(&FakeVolumes::default(), &policy, "local").unwrap();
            host
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn machine(&self, id: &str, macs: &[&str]) -> Id {
            self.named(&format!("<{id}>"), id, macs)
        }

        fn named(&self, name: &str, id: &str, macs: &[&str]) -> Id {
            let id: Id = id.parse().unwrap();
            let domain = Domain {
                id: MachineId::from(id),
                name: name.to_owned(),
                state: DomainState::Running,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            self.hypervisor.insert(domain, macs);
            id
        }

        fn parts(&self) -> Parts {
            let hypervisor = self.hypervisor.clone();
            Parts::new(
                Arc::new(move |_| Box::new(hypervisor.clone())),
                Arc::new(LinuxFacts::new(self.dir.path())),
            )
        }

        fn scope(&self) -> Scope {
            Scope(json!({
                "state": self.dir.path().canonicalize().unwrap().join("state"),
                "storages": { "local": self.dir.path().join("local") },
                "bridges": { "br0": { "untagged": true, "vlans": ["120", "200-299"] } },
            }))
        }

        fn ask<R: DeserializeOwned>(&self, op: &str, args: Value) -> Result<R, AgentOpError> {
            let operations = operations(&self.parts());
            let op = operations.iter().find(|known| known.name() == op).unwrap();
            let answer = op.run(&self.scope(), args)?;
            Ok(serde_json::from_value(answer).unwrap())
        }

        fn inventory(&self, after: Option<Id>, limit: u16) -> Result<HostInventory, AgentOpError> {
            let args = InventoryArgs { after, limit };
            self.ask(HOST_INVENTORY, serde_json::to_value(args).unwrap())
        }
    }

    #[test]
    fn a_probe_reads_the_host_and_answers_with_gaps_where_there_is_nothing_to_read() {
        let host = Host::new();
        host.write("proc/sys/kernel/random/boot_id", "1c6e\n");
        host.write("proc/sys/kernel/osrelease", "6.12.0\n");
        host.write("sys/devices/system/cpu/online", "0-1\n");
        host.write("sys/module/apparmor/parameters/enabled", "Y\n");
        host.write(
            "proc/meminfo",
            "MemTotal:        8388608 kB\nMemFree:  1 kB\nMemAvailable:    4194304 kB\n",
        );
        host.write("dev/kvm", "");
        host.write("sys/class/net/br0/bridge/vlan_filtering", "1\n");
        host.write("sys/class/net/br0/bridge/default_pvid", "10\n");
        fs::create_dir(host.dir.path().join("local")).unwrap();
        let probe: HostProbe = host.ask(HOST_PROBE, json!({})).unwrap();
        assert_eq!(probe.boot_id.as_deref(), Some("1c6e"));
        assert_eq!(probe.kernel.as_deref(), Some("6.12.0"));
        assert_eq!(probe.threads, 2);
        assert_eq!((probe.memory_mib, probe.memory_free_mib), (8192, 4096));
        assert!(probe.kvm && probe.apparmor);
        assert!(probe.hypervisor.is_some());
        assert_eq!(probe.confined, Some(true));
        assert!(probe.storages[0].present);
        assert_eq!(probe.storages[0].name, "local");
        assert_eq!(
            probe.bridges,
            [BridgeProbe {
                name: "br0".to_owned(),
                present: true,
                vlan_filtering: true,
                default_vlan: Some(10),
                untagged: true,
                vlans: vec!["120".to_owned(), "200-299".to_owned()],
            }]
        );
        assert_eq!(probe.limits.vcpus, 64);

        let empty: HostProbe = Host::new().ask(HOST_PROBE, json!({})).unwrap();
        assert_eq!(empty.boot_id, None);
        assert_eq!((empty.threads, empty.memory_mib), (0, 0));
        assert!(!empty.kvm && !empty.apparmor);
        assert!(!empty.storages[0].present);
        assert!(!empty.bridges[0].present);
        assert!(!empty.bridges[0].vlan_filtering);
        assert_eq!(empty.bridges[0].default_vlan, None);
    }

    #[test]
    fn without_a_hypervisor_a_probe_says_so_and_an_inventory_is_refused() {
        let host = Host::new();
        host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA1", &[]);
        host.hypervisor.disconnect();
        let probe: HostProbe = host.ask(HOST_PROBE, json!({})).unwrap();
        assert_eq!((probe.hypervisor, probe.confined), (None, None));
        assert_eq!(
            probe.hypervisor_error.as_deref(),
            Some("host.error.unreachable")
        );
        let refused = host.inventory(None, 200).unwrap_err();
        assert_eq!(refused.key(), "host.error.unreachable");
        host.hypervisor.reconnect();
        assert_eq!(host.inventory(None, 200).unwrap().machines.len(), 1);
    }

    #[test]
    fn a_probe_says_that_nothing_confines_the_machines_and_leaves_a_gap_when_it_is_not_known() {
        let host = Host::new();
        let confined = || {
            let probe: HostProbe = host.ask(HOST_PROBE, json!({})).unwrap();
            assert!(probe.hypervisor.is_some());
            probe.confined
        };
        host.hypervisor.confine(None);
        assert_eq!(confined(), Some(false));
        let silent = HypervisorError::Timeout(Sent::Unknown);
        host.hypervisor
            .fail_next(HypervisorCall::Confinement, silent, Break::Before);
        assert_eq!(confined(), None);
    }

    #[test]
    fn an_inventory_goes_page_by_page_without_a_gap() {
        let host = Host::new();
        let mut known: Vec<Id> = ["5", "1", "4", "2", "3"]
            .map(|end| host.machine(&format!("01ARZ3NDEKTSV4RRFFQ69G5FA{end}"), &[]))
            .into();
        known.sort();
        let mut pages = Vec::new();
        let mut listed = Vec::new();
        let mut after = None;
        loop {
            let page = host.inventory(after, 2).unwrap();
            pages.push(page.machines.len());
            listed.extend(page.machines.iter().map(|machine| machine.id));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(pages, [2, 2, 1]);
        assert_eq!(listed, known);
        assert_eq!(host.inventory(None, 5).unwrap().next, None);
        for limit in [0, 201] {
            let refused = host.inventory(None, limit).unwrap_err();
            assert_eq!(refused.key(), "host.error.args", "{limit}");
            assert!(refused.detail().contains("limit"), "{refused}");
        }
    }

    #[test]
    fn an_inventory_says_that_the_node_goes_down_and_one_of_an_older_agent_says_nothing_of_it() {
        let host = Host::new();
        let facts = FakeFacts::default();
        let parts = Parts {
            facts: Arc::new(facts.clone()),
            ..host.parts()
        };
        let told = || {
            let args = InventoryArgs {
                after: None,
                limit: 1,
            };
            inventory(&parts, &host.scope(), args, PAGE_TIME).unwrap()
        };
        assert!(!told().stopping);
        facts.change(|facts| facts.stopping = true);
        assert!(told().stopping);
        let mut older = serde_json::to_value(told()).unwrap();
        assert_eq!(
            older.as_object_mut().unwrap().remove("stopping"),
            Some(json!(true))
        );
        let older: HostInventory = serde_json::from_value(older).unwrap();
        assert!(!older.stopping);
    }

    #[test]
    fn an_inventory_that_takes_too_long_ends_after_a_machine_and_says_where_to_go_on() {
        let host = Host::new();
        let [first, second] =
            ["1", "2"].map(|end| host.machine(&format!("01ARZ3NDEKTSV4RRFFQ69G5FA{end}"), &[]));
        let page = |after| {
            let args = InventoryArgs { after, limit: 200 };
            let page = inventory(&host.parts(), &host.scope(), args, Duration::ZERO).unwrap();
            let ids: Vec<Id> = page.machines.iter().map(|machine| machine.id).collect();
            (ids, page.next)
        };
        assert_eq!(page(None), (vec![first], Some(first)));
        assert_eq!(page(Some(first)), (vec![second], None));
    }

    #[test]
    fn an_inventory_names_the_macs_of_a_machine_and_the_addresses_the_node_has_met_them_with() {
        let host = Host::new();
        host.write("proc/net/arp", ARP);
        host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA1", &["52:54:00:AA:00:01"]);
        host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA2", &["52:54:00:aa:00:02"]);
        let page = host.inventory(None, 10).unwrap();
        assert_eq!(page.machines[0].name, "<01ARZ3NDEKTSV4RRFFQ69G5FA1>");
        assert!(page.machines.iter().all(|machine| machine.described));
        assert_eq!(page.machines[0].macs, ["52:54:00:aa:00:01"]);
        assert_eq!(
            page.machines[0].addresses,
            ["192.0.2.9", "192.0.2.10"].map(|text| text.parse::<IpAddr>().unwrap())
        );
        assert_eq!(page.machines[1].macs, ["52:54:00:aa:00:02"]);
        assert!(page.machines[1].addresses.is_empty());
    }

    #[test]
    fn an_inventory_tells_our_machines_from_foreign_ones_and_a_damaged_record_from_none() {
        let host = Host::prepared();
        host.write("proc/net/arp", ARP);
        let ids = ["1", "2", "3", "4", "5"].map(|end| format!("01ARZ3NDEKTSV4RRFFQ69G5FA{end}"));
        let [running, absent, damaged, foreign, held_back] = ids.each_ref();
        let machines = machine::operations(&host.parts());
        let change = |op: &str, id: &str, epoch: i64| {
            let mut args = json!({ "operation": Id::generate(), "machine": id, "epoch": epoch });
            if op == MACHINE_PUT {
                args["specRev"] = json!(3);
                args["spec"] = spec();
            }
            let op = machines.iter().find(|known| known.name() == op).unwrap();
            op.run(&host.scope(), args).unwrap();
        };
        for id in [running, absent, damaged, held_back] {
            change(MACHINE_PUT, id, 10);
        }
        change(MACHINE_QUARANTINE, held_back, 11);
        host.write(&format!("state/machines/{damaged}.json"), "{");
        host.write("state/machines/.other.json.tmp", "{");
        for id in [running, foreign] {
            host.machine(id, &["52:54:00:aa:00:01"]);
        }
        let mut listed = host.inventory(None, 2).unwrap();
        while let Some(after) = listed.next {
            let page = host.inventory(Some(after), 2).unwrap();
            listed.machines.extend(page.machines);
            listed.next = page.next;
        }
        let seen: Vec<_> = listed
            .machines
            .iter()
            .map(|seen| (seen.ownership, seen.epoch, seen.spec_rev, seen.defined))
            .collect();
        let owned = Some(OwnershipSeen::Owned);
        assert_eq!(
            seen,
            [
                (owned, Some(10), Some(3), true),
                (owned, Some(10), Some(3), false),
                (Some(OwnershipSeen::Damaged), None, None, false),
                (None, None, None, true),
                (Some(OwnershipSeen::Quarantined), Some(11), Some(3), false),
            ]
        );
        assert_eq!(listed.machines[1].name, "web");
        assert_eq!(listed.machines[1].state, DomainState::Stopped);
        let addresses = [
            &["192.0.2.9", "192.0.2.10", "2001:db8::10"][..],
            &["192.0.2.9", "192.0.2.10"],
        ];
        for (at, expected) in [(0, addresses[0]), (3, addresses[1])] {
            let shown = listed.machines[at].addresses.iter().map(IpAddr::to_string);
            assert_eq!(shown.collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn a_machine_that_started_while_an_inventory_was_made_is_not_shown_as_off() {
        let host = Host::prepared();
        let args = json!({
            "operation": Id::generate(),
            "machine": "01ARZ3NDEKTSV4RRFFQ69G5FA1",
            "epoch": 1,
            "specRev": 1,
            "spec": spec(),
        });
        let machines = machine::operations(&host.parts());
        machines[0].run(&host.scope(), args).unwrap();
        host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA1", &[]);
        let policy = NodePolicy::of(&host.scope()).unwrap();
        let look = Look {
            hypervisor: &host.hypervisor,
            records: Machines::of(&policy),
            storages: Vec::new(),
            neighbours: Neighbours::new(),
        };
        let id = MachineId::from("01ARZ3NDEKTSV4RRFFQ69G5FA1".parse::<Id>().unwrap());
        let seen = look.at(id, None).unwrap().unwrap();
        assert_eq!((seen.defined, seen.state), (true, DomainState::Running));
    }

    #[test]
    fn a_machine_nobody_can_describe_is_listed_so_and_only_a_libvirt_that_is_gone_ends_a_page() {
        let host = Host::new();
        let known = [
            host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA1", &["52:54:00:aa:00:01"]),
            host.named(
                "\u{1}",
                "01ARZ3NDEKTSV4RRFFQ69G5FA2",
                &["52:54:00:aa:00:02"],
            ),
        ];
        let after = |error: HypervisorError| {
            let call = HypervisorCall::Description;
            host.hypervisor.fail_next(call, error, Break::Before);
            let listed = host.inventory(None, 200)?.machines.into_iter();
            Ok::<_, AgentOpError>(
                listed
                    .map(|machine| (machine.id, machine.described, machine.macs.len()))
                    .collect::<Vec<_>>(),
            )
        };
        for error in [
            HypervisorError::Refused("no".to_owned()),
            HypervisorError::WrongState,
            HypervisorError::Timeout(Sent::Unknown),
        ] {
            let listed = after(error).unwrap();
            assert_eq!(listed, [(known[0], false, 0), (known[1], false, 0)]);
        }
        let listed = after(HypervisorError::Missing).unwrap();
        assert_eq!(listed, [(known[1], false, 0)]);
        let gone = |sent| HypervisorError::Disconnected {
            sent,
            detail: "gone".to_owned(),
        };
        for (error, key) in [
            (HypervisorError::Timeout(Sent::No), "host.error.timeout"),
            (gone(Sent::No), "host.error.unreachable"),
            (gone(Sent::Unknown), "host.error.unreachable"),
        ] {
            assert_eq!(after(error).unwrap_err().key(), key);
        }
    }

    #[test]
    fn no_answer_and_no_refusal_carries_a_path_of_the_node() {
        let host = Host::new();
        host.machine("01ARZ3NDEKTSV4RRFFQ69G5FA1", &[]);
        let secret = host.dir.path().to_str().unwrap();
        let shown = [
            serde_json::to_string(&host.ask::<HostProbe>(HOST_PROBE, json!({})).unwrap()).unwrap(),
            serde_json::to_string(&host.inventory(None, 1).unwrap()).unwrap(),
            host.inventory(None, 0).unwrap_err().to_string(),
        ];
        for text in shown {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
