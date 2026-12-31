use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;

use crate::errors::{CLONES, IO};
use crate::facts::StorageFacts;
use crate::files::top;
use crate::hypervisor::{
    Confinement, Domain, Hypervisor, HypervisorError, HypervisorVersion, Sent,
};
use crate::ops::host::keeps_vlans_apart;
use crate::policy::{BridgePolicy, NodePolicy, OLDEST_LIBVIRT};
use crate::records::Machines;
use crate::volumes::{Storage, failed, mark, vacant};
use crate::{Parts, programs};

pub const NO_KVM: &str = "/dev/kvm is not there: turn the virtualization of the processor (VT-x or AMD-V) on in the BIOS; on a virtual server ask its provider for nested virtualization";
const UNPREPARED: &str = "nobody prepared this server for machines: agent.yaml names neither a storage nor a bridge; keel vm setup prepares it";
pub const NO_STORAGE: &str = "agent.yaml names no storage, so the disks of machines have no place: mount an XFS volume of its own and run keel vm setup --storage <name>=<its directory>";
pub const NO_BRIDGE: &str = "agent.yaml names no bridge, so machines have no network: keel vm setup --bridge <name>:untagged takes one, and keel vm setup --check prints the lines that make one";
const SILENT: &str = "it did not answer in time, look whether its disk hangs";
pub const PACKAGES: &str = "dpkg-query";
pub const EVERY_PACKAGE: [&str; 2] = [
    "-W",
    "-f=${Package} ${source:Package} ${db:Status-Want} ${db:Status-Status} ${Version}\\n",
];

const PRODUCT: &str = "vm";
const LEFT_TO_ANSWER: Duration = Duration::from_millis(500);
const SLOW: Duration = Duration::from_secs(1);
const HELD_SOURCES: [&str; 2] = ["libvirt", "qemu"];
const DAEMON: &str = "libvirt-daemon";
const DRIVER: &str = "libvirt-daemon-driver-qemu";
const AGENT_OF_A_GUEST: &str = "qemu-guest-agent";
const OTHER_PROCESSORS: &str = "qemu-user";
const NAMED: usize = 5;

type Said<T> = Result<T, HypervisorError>;
type Fault = (CheckStatus, String);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub libvirt: Option<String>,
    pub loose: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Residents {
    pub own: Vec<Domain>,
    pub strangers: Vec<String>,
}

pub fn checks() -> AgentChecks {
    let parts = Parts::of_host();
    AgentChecks::new(PRODUCT, move |context| {
        answered(&parts, context, |limit| {
            let ended = programs::run(PACKAGES, &EVERY_PACKAGE, "", limit)?;
            match ended.success {
                true => Ok(Installed::of(&String::from_utf8_lossy(&ended.stdout))),
                false => Err(AgentOpError::new(IO, ended.complaint())),
            }
        })
    })
}

fn answered(
    parts: &Parts,
    context: &CheckContext<'_>,
    installed: impl FnOnce(Duration) -> Result<Installed, AgentOpError>,
) -> Vec<AgentCheck> {
    let stage = context.stage();
    let policy = match context.scope() {
        Some(scope) => NodePolicy::of(scope),
        None if stage == CheckStage::Start => return vec![softened(kvm(parts))],
        None if stage == CheckStage::Running => return vec![kvm(parts)],
        None => NodePolicy::without_section(),
    };
    let version = |policy: &NodePolicy| {
        let answer = asked(parts, policy, |libvirt| libvirt.version());
        libvirt(&heard(&answer, before(context.deadline())))
    };
    match (stage, policy) {
        (CheckStage::Empty, _) => Vec::new(),
        (CheckStage::Bare, _) => vec![kvm(parts)],
        (CheckStage::Start, Err(error)) => vec![softened(kvm(parts)), unread(&error)],
        (_, Err(error)) => vec![kvm(parts), unread(&error)],
        (CheckStage::Ready, Ok(policy)) => vec![kvm(parts), version(&policy)],
        (_, Ok(policy)) if policy.storages.is_empty() && policy.bridges.is_empty() => {
            vec![AgentCheck::warn("prepared", UNPREPARED)]
        }
        (CheckStage::Start, Ok(policy)) => {
            vec![softened(kvm(parts)), softened(version(&policy))]
        }
        (CheckStage::Running, Ok(policy)) => {
            let installed = installed(context.deadline() / 2);
            running(parts, &policy, installed, context.deadline())
        }
    }
}

pub fn running(
    parts: &Parts,
    policy: &NodePolicy,
    installed: Result<Installed, AgentOpError>,
    limit: Duration,
) -> Vec<AgentCheck> {
    let until = before(limit);
    let version = asked(parts, policy, |libvirt| libvirt.version());
    let confined = asked(parts, policy, move |libvirt| {
        libvirt.confinement(until.saturating_duration_since(Instant::now()))
    });
    let looked = looked_at(parts, policy);
    vec![
        kvm(parts),
        libvirt(&heard(&version, until)),
        isolation(parts, heard(&confined, until)),
        storages(&looked, until),
        bridges(parts, policy),
        hold(installed),
        access(parts),
    ]
}

fn softened(mut row: AgentCheck) -> AgentCheck {
    row.status = row.status.min(CheckStatus::Warn);
    row
}

fn before(limit: Duration) -> Instant {
    Instant::now() + limit.saturating_sub(LEFT_TO_ANSWER)
}

fn asked<T: Send + 'static>(
    parts: &Parts,
    policy: &NodePolicy,
    question: impl FnOnce(&dyn Hypervisor) -> Said<T> + Send + 'static,
) -> Receiver<Said<T>> {
    let (connect, policy) = (parts.hypervisor.clone(), policy.clone());
    let (sender, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(question(connect(&policy).as_ref()));
    });
    answer
}

fn heard<T>(answer: &Receiver<Said<T>>, until: Instant) -> Said<T> {
    within(answer, until).unwrap_or(Err(HypervisorError::Timeout(Sent::Unknown)))
}

fn within<T>(answer: &Receiver<T>, until: Instant) -> Option<T> {
    let left = until.saturating_duration_since(Instant::now());
    answer.recv_timeout(left).ok()
}

fn unread(error: &AgentOpError) -> AgentCheck {
    AgentCheck::fail("policy", error.detail())
}

fn kvm(parts: &Parts) -> AgentCheck {
    match parts.facts.kvm() {
        true => AgentCheck::ok("kvm", "the processor runs machines"),
        false => AgentCheck::fail("kvm", NO_KVM),
    }
}

fn libvirt(said: &Said<HypervisorVersion>) -> AgentCheck {
    let id = "libvirt";
    match said {
        Err(error) => AgentCheck::fail(
            id,
            format!("libvirt does not answer: {error}; keel vm setup installs it"),
        ),
        Ok(version) => {
            let told = format!("libvirt {} and QEMU {}", version.libvirt, version.qemu);
            let row = match is_recent(&version.libvirt) {
                true => AgentCheck::ok(id, told),
                false => AgentCheck::fail(id, format!("{told}: {}", needed())),
            };
            row.param("libvirt", version.libvirt.as_str())
                .param("qemu", version.qemu.as_str())
        }
    }
}

fn isolation(parts: &Parts, confined: Said<Option<Confinement>>) -> AgentCheck {
    let id = "isolation";
    match confined {
        Ok(Some(model)) => AgentCheck::ok(
            id,
            format!("libvirt keeps the machines apart with {}", model.model()),
        ),
        Ok(None) if parts.facts.apparmor() => AgentCheck::fail(
            id,
            "AppArmor is on in the kernel, and libvirt does not use it: look at security_driver in /etc/libvirt/qemu.conf",
        ),
        Ok(None) => AgentCheck::fail(
            id,
            "AppArmor is off in the kernel, so nothing keeps the machines apart",
        ),
        Err(error) => AgentCheck::fail(
            id,
            format!("whether libvirt keeps the machines apart is not known: {error}"),
        ),
    }
}

fn looked_at(parts: &Parts, policy: &NodePolicy) -> Vec<(String, Receiver<Option<Fault>>)> {
    let policy = Arc::new(policy.clone());
    let look = |(name, path): (&String, &PathBuf)| {
        let (sender, answer) = mpsc::channel();
        let (facts, policy) = (parts.facts.clone(), policy.clone());
        let (storage, path) = (name.clone(), path.clone());
        thread::spawn(move || {
            let begun = Instant::now();
            let found = facts.storage(&path);
            let took = begun.elapsed();
            let opened = Storage::open(&policy, &storage).map(drop);
            let _ = sender.send(storage_fault(found, took, opened));
        });
        (name.clone(), answer)
    };
    policy.storages.iter().map(look).collect()
}

fn storages(looked: &[(String, Receiver<Option<Fault>>)], until: Instant) -> AgentCheck {
    let faults = looked.iter().filter_map(|(name, answer)| {
        let silent = || Some((CheckStatus::Fail, SILENT.to_owned()));
        let (status, fault) = within(answer, until).unwrap_or_else(silent)?;
        Some((status, format!("{name}: {fault}")))
    });
    row(
        "storages",
        looked.iter().map(|(name, _)| name),
        faults.collect(),
        NO_STORAGE,
    )
}

fn storage_fault(
    found: StorageFacts,
    took: Duration,
    opened: Result<(), AgentOpError>,
) -> Option<Fault> {
    let fault = match (found, opened) {
        (StorageFacts { present: false, .. }, _) => {
            "its directory is not there, or is a link or a file".to_owned()
        }
        (StorageFacts { private: false, .. }, _) => {
            "its directory or one above it is not root's alone to write".to_owned()
        }
        (_, Err(error)) => error.detail().to_owned(),
        (found, Ok(())) => match found.clones {
            Some(false) => "its file system does not clone files".to_owned(),
            None => {
                let told = "whether its file system clones files is not known, is there any room?";
                return Some((CheckStatus::Warn, told.to_owned()));
            }
            Some(true) if took > SLOW => {
                let told = format!("a clone of 4 KiB took {} ms", took.as_millis());
                return Some((CheckStatus::Warn, told));
            }
            Some(true) => return None,
        },
    };
    Some((CheckStatus::Fail, fault))
}

pub fn bridge_fault(parts: &Parts, name: &str, granted: &BridgePolicy) -> Option<String> {
    let found = parts.facts.bridge(name);
    if !found.present {
        return Some(
            "there is no such bridge; keel vm setup --check prints the lines that make one"
                .to_owned(),
        );
    }
    match found.default_vlan {
        _ if granted.vlans.is_empty() => None,
        _ if !found.vlan_filtering => Some(format!(
            "it does not filter VLANs, and machines are to join them: ip link set dev {name} type bridge vlan_filtering 1"
        )),
        Some(first) if !keeps_vlans_apart(first) => Some(format!(
            "its ports begin in the VLAN {first}, and a machine with a VLAN of its own would stay in that one too: ip link set {name} type bridge vlan_default_pvid 1"
        )),
        _ => None,
    }
}

fn bridges(parts: &Parts, policy: &NodePolicy) -> AgentCheck {
    let faults = policy.bridges.iter().filter_map(|(name, granted)| {
        let fault = bridge_fault(parts, name, granted)?;
        Some((CheckStatus::Fail, format!("{name}: {fault}")))
    });
    row(
        "bridges",
        policy.bridges.keys(),
        faults.collect(),
        NO_BRIDGE,
    )
}

fn row<'a>(
    id: &str,
    names: impl Iterator<Item = &'a String>,
    faults: Vec<Fault>,
    none: &str,
) -> AgentCheck {
    let names: Vec<&str> = names.map(String::as_str).collect();
    let status = faults.iter().map(|(status, _)| *status).max();
    let told: Vec<String> = faults.into_iter().map(|(_, fault)| fault).collect();
    let row = match status {
        _ if names.is_empty() => AgentCheck::fail(id, none),
        None => AgentCheck::ok(id, names.join(", ")),
        Some(status) => AgentCheck::new(id, status, told.join("; ")),
    };
    row.param("names", names)
}

fn hold(installed: Result<Installed, AgentOpError>) -> AgentCheck {
    let id = "hold";
    match installed {
        Err(error) => AgentCheck::warn(
            id,
            format!(
                "whether the packages of libvirt and QEMU are held is not known: {}",
                error.detail()
            ),
        ),
        Ok(found) if found.libvirt.is_none() => {
            AgentCheck::warn(id, "libvirt is not installed from the packages of Debian")
        }
        Ok(found) if found.loose.is_empty() => {
            AgentCheck::ok(id, "the packages of libvirt and QEMU are held")
        }
        Ok(found) => AgentCheck::warn(
            id,
            format!(
                "an upgrade of the system would take these packages along: {}; keel vm setup holds them",
                found.loose.join(" ")
            ),
        ),
    }
}

fn access(parts: &Parts) -> AgentCheck {
    let id = "access";
    let Some(insiders) = parts.facts.insiders() else {
        return AgentCheck::warn(
            id,
            "who is in the group libvirt is not known: /etc/group and /etc/passwd are not read",
        );
    };
    let ways = [
        (
            &insiders.members,
            "its members",
            "gpasswd --delete <name> libvirt takes one out",
        ),
        (
            &insiders.at_home,
            "accounts with it as their first group",
            "usermod --gid <another group> <name> gives one another",
        ),
    ];
    let told: Vec<String> = ways
        .into_iter()
        .filter(|(names, _, _)| !names.is_empty())
        .map(|(names, who, way_out)| {
            let named: Vec<&str> = names.iter().take(NAMED).map(String::as_str).collect();
            let named = named.join(", ");
            format!("{who}, {} in all, such as {named}: {way_out}", names.len())
        })
        .collect();
    if told.is_empty() {
        return AgentCheck::ok(id, "nobody but root is in the group libvirt");
    }
    AgentCheck::warn(
        id,
        format!(
            "whoever is in the group libvirt has the rights of root over this server and its machines; {}",
            told.join("; ")
        ),
    )
}

impl Installed {
    pub fn of(listing: &str) -> Self {
        let mut found = Self::default();
        for line in listing.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            let [package, source, wanted, "installed", version] = fields[..] else {
                continue;
            };
            if package == DAEMON || package == DRIVER && found.libvirt.is_none() {
                found.libvirt = Some(version.to_owned());
            }
            let runs_no_machine =
                package == AGENT_OF_A_GUEST || package.starts_with(OTHER_PROCESSORS);
            if HELD_SOURCES.contains(&source) && !runs_no_machine && wanted != "hold" {
                found.loose.push(package.to_owned());
            }
        }
        found.loose.sort_unstable();
        found.loose.dedup();
        found
    }
}

pub fn needed() -> String {
    let oldest = OLDEST_LIBVIRT.map(|part| part.to_string()).join(".");
    format!("KeelVM needs libvirt {oldest} or a newer one")
}

pub fn is_recent(libvirt: &str) -> bool {
    let is_of_upstream = |one: char| one.is_ascii_digit() || one == '.';
    let end = libvirt
        .find(|one| !is_of_upstream(one))
        .unwrap_or(libvirt.len());
    let numbers: Option<Vec<u64>> = libvirt[..end]
        .split('.')
        .map(|part| part.parse().ok())
        .collect();
    numbers.is_some_and(|numbers| numbers >= OLDEST_LIBVIRT.to_vec())
}

pub fn residents(parts: &Parts, policy: &NodePolicy) -> Result<Residents, AgentOpError> {
    let kept = Machines::of(policy).ids()?;
    let (own, strangers): (Vec<Domain>, Vec<Domain>) = (parts.hypervisor)(policy)
        .domains()?
        .into_iter()
        .partition(|domain| kept.contains(&domain.id));
    Ok(Residents {
        own,
        strangers: strangers.into_iter().map(|domain| domain.name).collect(),
    })
}

pub fn is_prepared(policy: &NodePolicy, storage: &str) -> bool {
    Storage::open(policy, storage).is_ok()
}

pub fn fits(parts: &Parts, policy: &NodePolicy, storage: &str) -> Result<(), AgentOpError> {
    let path = policy.storage(storage)?;
    let volumes = parts.disk.volumes.as_ref();
    let unknown = |error: io::Error| failed(&error);
    let Some(top) = top(path).map_err(unknown)? else {
        return Err(AgentOpError::new(
            IO,
            "the directory is not there, mount an XFS volume of its own at it",
        ));
    };
    if volumes.is_of_the_system(&top).map_err(unknown)? {
        return Err(AgentOpError::new(
            IO,
            "it lies on the volume of the system, which the disks of machines would fill: mount an XFS volume of its own there",
        ));
    }
    let clones = parts.facts.storage(path).clones;
    if !volumes.is_xfs(&top).map_err(unknown)? || clones == Some(false) {
        return Err(AgentOpError::new(
            CLONES,
            "it is not an XFS volume that clones files (mkfs.xfs -m reflink=1), and nothing else is taken",
        ));
    }
    if let Some(told) = volumes.impassable(path).map_err(unknown)? {
        return Err(AgentOpError::new(IO, told));
    }
    let Err(unprepared) = Storage::open(policy, storage) else {
        return Ok(());
    };
    match mark(&top)? {
        Some(_) => Err(unprepared),
        None => vacant(&top),
    }
}

pub fn prepare(parts: &Parts, policy: &NodePolicy, storage: &str) -> Result<(), AgentOpError> {
    Storage::prepare(parts.disk.volumes.as_ref(), policy, storage)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    use super::*;
    use crate::MachineId;
    use crate::errors::EXISTS;
    use crate::facts::Insiders;
    use crate::files::temporary;
    use crate::hypervisor::{DomainReason, DomainState};
    use crate::ops::disk;
    use crate::scope::{Scope, Site};
    use crate::testing::{Break, FakeFacts, FakeHypervisor, FakeVolumes, HypervisorCall};
    use crate::volumes::{MARK, PROBES, WORK};

    const LIMIT: Duration = Duration::from_secs(20);
    const HELD: &str = "libvirt-daemon libvirt hold installed 12.9.0-1~bpo13+1\nqemu-utils qemu hold installed 1:11.1.4+ds-1~bpo13+2\n";

    struct Node {
        parts: Parts,
        hypervisor: FakeHypervisor,
        facts: FakeFacts,
        volumes: FakeVolumes,
    }

    impl Node {
        fn new() -> Self {
            let hypervisor = FakeHypervisor::default();
            let facts = FakeFacts::default();
            let volumes = FakeVolumes::default();
            let connected = hypervisor.clone();
            let mut parts = Parts::new(
                Arc::new(move |_| Box::new(connected.clone())),
                Arc::new(facts.clone()),
            );
            parts.disk = disk::Ports {
                volumes: Arc::new(volumes.clone()),
                ..disk::Ports::default()
            };
            Self {
                parts,
                hypervisor,
                facts,
                volumes,
            }
        }

        fn rows(&self, stage: CheckStage, scope: Option<&Scope>) -> Vec<(String, CheckStatus)> {
            self.told(stage, scope, HELD)
                .into_iter()
                .map(|row| (row.id, row.status))
                .collect()
        }

        fn told(&self, stage: CheckStage, scope: Option<&Scope>, listing: &str) -> Vec<AgentCheck> {
            let context = CheckContext::new(stage, LIMIT);
            let context = match scope {
                Some(scope) => context.scoped(scope),
                None => context,
            };
            answered(&self.parts, &context, |_| Ok(Installed::of(listing)))
        }

        fn failing(&self, scope: &Scope) -> Vec<String> {
            let rows = self.rows(CheckStage::Running, Some(scope));
            let failing = rows
                .into_iter()
                .filter(|(_, status)| *status == CheckStatus::Fail);
            failing.map(|(id, _)| id).collect()
        }
    }

    #[test]
    fn every_stage_asks_what_has_to_be_there_by_then() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        for (stage, ids) in [
            (CheckStage::Bare, vec!["kvm"]),
            (CheckStage::Ready, vec!["kvm", "libvirt"]),
            (CheckStage::Start, vec!["kvm", "libvirt"]),
            (CheckStage::Empty, vec![]),
            (
                CheckStage::Running,
                vec![
                    "kvm",
                    "libvirt",
                    "isolation",
                    "storages",
                    "bridges",
                    "hold",
                    "access",
                ],
            ),
        ] {
            let fine: Vec<_> = ids
                .iter()
                .map(|id| ((*id).to_owned(), CheckStatus::Ok))
                .collect();
            assert_eq!(node.rows(stage, Some(&scope)), fine, "{stage:?}");
        }
        assert_eq!(node.rows(CheckStage::Ready, None).len(), 2);
        for stage in [CheckStage::Start, CheckStage::Running] {
            let rows = node.rows(stage, None);
            assert_eq!(rows, [("kvm".to_owned(), CheckStatus::Ok)], "{stage:?}");
        }
        let broken = Scope(json!({ "storages": { "local": "srv" } }));
        assert_eq!(node.failing(&broken), ["policy"]);
    }

    #[test]
    fn a_new_version_starts_on_a_node_that_lost_its_virtualization_or_its_libvirt() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        node.facts.change(|facts| facts.kvm = false);
        node.hypervisor.disconnect();
        for (stage, status) in [
            (CheckStage::Ready, CheckStatus::Fail),
            (CheckStage::Start, CheckStatus::Warn),
        ] {
            let rows = node.rows(stage, Some(&scope));
            let ids = ["kvm", "libvirt"].map(|id| (id.to_owned(), status));
            assert_eq!(rows, ids, "{stage:?}");
        }
    }

    #[test]
    fn a_server_nobody_prepared_for_machines_is_one_warning_and_libvirt_is_not_asked() {
        let (node, site) = (Node::new(), Site::new());
        let gone = HypervisorError::Timeout(Sent::No);
        node.facts.change(|facts| facts.kvm = false);
        node.hypervisor
            .fail_next(HypervisorCall::Version, gone, Break::Before);
        let shipped = Scope(json!({ "storages": {}, "bridges": {} }));
        for stage in [CheckStage::Start, CheckStage::Running] {
            let rows = node.rows(stage, Some(&shipped));
            assert_eq!(rows, [("prepared".to_owned(), CheckStatus::Warn)]);
        }
        node.facts.change(|facts| facts.kvm = true);
        assert_eq!(node.failing(&site.scope()), ["libvirt"]);
    }

    #[test]
    fn what_is_missing_fails_in_its_own_row() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        node.facts.change(|facts| facts.kvm = false);
        assert_eq!(node.failing(&scope), ["kvm"]);
        node.facts.change(|facts| facts.kvm = true);
        node.hypervisor.confine(None);
        assert_eq!(node.failing(&scope), ["isolation"]);
        node.hypervisor.disconnect();
        assert_eq!(node.failing(&scope), ["libvirt", "isolation"]);
        node.hypervisor.reconnect();
        node.hypervisor.confine(Some(Confinement::AppArmor));
        node.facts.change(|facts| {
            facts.bridges.get_mut("br0").unwrap().vlan_filtering = false;
        });
        assert_eq!(node.failing(&scope), ["bridges"]);
        node.facts.change(|facts| {
            let bridge = facts.bridges.get_mut("br0").unwrap();
            (bridge.vlan_filtering, bridge.default_vlan) = (true, Some(10));
        });
        assert_eq!(node.failing(&scope), ["bridges"]);
        node.facts.change(|facts| facts.bridges.clear());
        assert_eq!(node.failing(&scope), ["bridges"]);
        let mut half = site.scope();
        half.0["bridges"] = json!({});
        assert_eq!(node.failing(&half), ["bridges"]);
        half.0["storages"] = json!({});
        half.0["bridges"] = json!({ "lan": { "untagged": true } });
        assert_eq!(node.failing(&half), ["storages", "bridges"]);
    }

    #[test]
    fn libvirt_has_to_be_new_enough_and_to_answer_before_the_deadline() {
        for (version, is_fine) in [
            ("12.8.0", true),
            ("12.9.0-1~bpo13+1", true),
            ("13.0.0", true),
            ("12.7.9", false),
            ("11.3.0-3+deb13u3", false),
            ("", false),
        ] {
            assert_eq!(is_recent(version), is_fine, "{version:?}");
        }
        for (slow, failing) in [
            (HypervisorCall::Version, "libvirt"),
            (HypervisorCall::Confinement, "isolation"),
        ] {
            let (node, site) = (Node::new(), Site::new());
            let begun = Instant::now();
            node.hypervisor
                .before_call(slow, 1, |_| thread::sleep(Duration::from_secs(10)));
            let installed = Ok(Installed::of(HELD));
            let limit = LEFT_TO_ANSWER + Duration::from_secs(2);
            let rows = running(&node.parts, &site.policy(), installed, limit);
            let failed = rows.iter().filter(|row| row.status != CheckStatus::Ok);
            let failed: Vec<&str> = failed.map(|row| row.id.as_str()).collect();
            assert_eq!(failed, [failing]);
            assert!(begun.elapsed() < Duration::from_secs(8));
        }
    }

    #[test]
    fn a_storage_whose_disk_hangs_is_named_and_does_not_hold_the_others_up() {
        let (fine, answer) = mpsc::channel();
        fine.send(None).unwrap();
        let (_hangs, silence) = mpsc::channel();
        let looked = [("fast".to_owned(), answer), ("slow".to_owned(), silence)];
        let row = storages(&looked, Instant::now());
        assert_eq!(row.status, CheckStatus::Fail);
        assert_eq!(row.detail, format!("slow: {SILENT}"));
        assert_eq!(row.params["names"], json!(["fast", "slow"]));
    }

    #[test]
    fn a_storage_that_is_not_mounted_or_not_prepared_fails_and_a_slow_one_is_a_warning() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        fs::remove_file(site.path("local").join(MARK)).unwrap();
        assert_eq!(node.failing(&scope), ["storages"]);
        fs::remove_dir_all(site.path("local")).unwrap();
        crate::testing::new_directory(&site.path("local"));
        assert_eq!(node.failing(&scope), ["storages"]);

        let good = StorageFacts {
            present: true,
            private: true,
            clones: Some(true),
            ..StorageFacts::default()
        };
        let status = |found: StorageFacts, took: Duration| {
            storage_fault(found, took, Ok(())).map(|(status, _)| status)
        };
        let quick = Duration::ZERO;
        assert_eq!(status(good, quick), None);
        assert_eq!(status(good, SLOW * 2), Some(CheckStatus::Warn));
        let clones = |clones| StorageFacts { clones, ..good };
        assert_eq!(status(clones(None), quick), Some(CheckStatus::Warn));
        assert_eq!(status(clones(Some(false)), quick), Some(CheckStatus::Fail));
        let open = StorageFacts {
            private: false,
            ..good
        };
        assert_eq!(status(open, quick), Some(CheckStatus::Fail));
        assert_eq!(
            status(StorageFacts::default(), quick),
            Some(CheckStatus::Fail)
        );
    }

    #[test]
    fn whoever_libvirt_lets_in_besides_root_is_a_warning_and_so_is_not_knowing_it() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        let access = || {
            let rows = node.told(CheckStage::Running, Some(&scope), HELD);
            rows.into_iter().find(|row| row.id == "access").unwrap()
        };
        assert_eq!(access().status, CheckStatus::Ok);
        let (joins, starts) = ("such as ann: gpasswd", "such as bob: usermod --gid");
        for (members, at_home) in [(true, false), (false, true), (true, true)] {
            let named = |is_there: bool, name: &str| is_there.then(|| name.to_owned());
            let found = Insiders {
                members: named(members, "ann").into_iter().collect(),
                at_home: named(at_home, "bob").into_iter().collect(),
            };
            node.facts.change(|facts| facts.insiders = Some(found));
            let row = access();
            assert_eq!(row.status, CheckStatus::Warn);
            assert_eq!(row.detail.contains(joins), members, "{}", row.detail);
            assert_eq!(row.detail.contains(starts), at_home, "{}", row.detail);
        }
        node.facts.change(|facts| facts.insiders = None);
        assert_eq!(access().status, CheckStatus::Warn);
    }

    #[test]
    fn packages_an_upgrade_would_take_along_are_named() {
        let listing = format!(
            "{HELD}libvirt0 libvirt install installed 12.9.0-1~bpo13+1\nqemu-block-extra qemu install config-files 1:10.0.13\nqemu-guest-agent qemu install installed 1:10.0.13\nqemu-user-static qemu install installed 1:10.0.13\nbash bash install installed 5.2.37-2\n"
        );
        let installed = Installed::of(&listing);
        assert_eq!(installed.libvirt.as_deref(), Some("12.9.0-1~bpo13+1"));
        assert_eq!(installed.loose, ["libvirt0"]);
        let driver = "libvirt-daemon-driver-qemu libvirt hold installed 11.3.0-3+deb13u3\n";
        let without_the_daemon = Installed::of(driver).libvirt;
        assert_eq!(without_the_daemon.as_deref(), Some("11.3.0-3+deb13u3"));
        let both = Installed::of(&format!("{driver}{HELD}")).libvirt;
        assert_eq!(both, installed.libvirt);
        for listing in [listing.as_str(), ""] {
            let site = Site::new();
            let rows = Node::new().told(CheckStage::Running, Some(&site.scope()), listing);
            assert_eq!(rows[5].status, CheckStatus::Warn, "{listing:?}");
        }
    }

    #[test]
    fn a_volume_fits_when_it_is_its_own_clones_files_and_holds_nothing_of_others() {
        let (node, site) = (Node::new(), Site::new());
        let policy = site.policy();
        let fitting = || fits(&node.parts, &policy, "local");
        let path = site.path("local");
        assert_eq!(fitting(), Ok(()));
        fs::write(path.join(MARK), "other").unwrap();
        assert_eq!(fitting().unwrap_err().key(), IO);
        fs::remove_file(path.join(MARK)).unwrap();
        fs::create_dir(path.join("lost+found")).unwrap();
        fs::write(path.join(temporary(MARK)), "").unwrap();
        assert_eq!(fitting(), Ok(()));
        fs::write(path.join(WORK).join(PROBES[0]), "").unwrap();
        assert_eq!(fitting(), Ok(()));
        for foreign in ["notes", "images/photo.jpg"] {
            fs::write(path.join(foreign), "").unwrap();
            assert_eq!(fitting().unwrap_err().key(), EXISTS, "{foreign}");
            fs::remove_file(path.join(foreign)).unwrap();
        }
        let rights = |mode| fs::set_permissions(path.join("images"), Permissions::from_mode(mode));
        rights(0o777).unwrap();
        assert_eq!(fitting().unwrap_err().key(), IO);
        rights(0o711).unwrap();
        assert_eq!(fitting(), Ok(()));
        node.volumes.are_of_the_system(true);
        assert_eq!(fitting().unwrap_err().key(), IO);
        node.volumes.are_of_the_system(false);
        node.facts
            .change(|facts| facts.storage.clones = Some(false));
        assert_eq!(fitting().unwrap_err().key(), CLONES);
        node.facts.change(|facts| facts.storage.clones = Some(true));
        node.volumes.are_not_xfs();
        assert_eq!(fitting().unwrap_err().key(), CLONES);
        fs::remove_dir_all(&path).unwrap();
        assert_eq!(fitting().unwrap_err().key(), IO);
    }

    #[test]
    fn a_machine_without_a_record_is_a_stranger_and_a_silent_libvirt_is_not_an_empty_one() {
        let (node, site) = (Node::new(), Site::new());
        let id = MachineId::from("01ARZ3NDEKTSV4RRFFQ69G5FAV".parse::<Id>().unwrap());
        let domain = Domain {
            id,
            name: "somebody".to_owned(),
            state: DomainState::Running,
            reason: DomainReason::Unknown,
            autostart: true,
        };
        node.hypervisor.insert(domain, &[]);
        let found = residents(&node.parts, &site.policy()).unwrap();
        assert_eq!(found.strangers, ["somebody"]);
        assert!(found.own.is_empty());
        let silent = HypervisorError::Timeout(Sent::No);
        node.hypervisor
            .fail_next(HypervisorCall::Domains, silent, Break::Before);
        assert!(residents(&node.parts, &site.policy()).is_err());
    }
}
