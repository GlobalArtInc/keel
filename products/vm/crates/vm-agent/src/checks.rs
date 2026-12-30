use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;

use crate::errors::IO;
use crate::facts::StorageFacts;
use crate::hypervisor::{Confinement, HypervisorError, HypervisorVersion, Sent};
use crate::ops::host::keeps_vlans_apart;
use crate::policy::{BridgePolicy, NodePolicy, OLDEST_LIBVIRT};
use crate::volumes::Storage;
use crate::{Parts, programs};

const NO_KVM: &str = "/dev/kvm is not there: turn the virtualization of the processor (VT-x or AMD-V) on in the BIOS; on a virtual server ask its provider for nested virtualization";
const NO_STORAGE: &str = "agent.yaml names no storage, so the disks of machines have no place";
const NO_BRIDGE: &str = "agent.yaml names no bridge, so machines have no network";
const PACKAGES: &str = "dpkg-query";
const EVERY_PACKAGE: [&str; 2] = [
    "-W",
    "-f=${Package} ${source:Package} ${db:Status-Want} ${db:Status-Status} ${Version}\\n",
];
const PRODUCT: &str = "vm";
const LEFT_TO_ANSWER: Duration = Duration::from_millis(500);
const SLOW: Duration = Duration::from_secs(1);
const HELD_SOURCES: [&str; 2] = ["libvirt", "qemu"];
const DAEMON: &str = "libvirt-daemon";

type Said = (
    HypervisorVersion,
    Result<Option<Confinement>, HypervisorError>,
);

#[derive(Debug, Default, PartialEq, Eq)]
struct Installed {
    libvirt: Option<String>,
    loose: Vec<String>,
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
    let policy = context
        .scope()
        .map_or_else(NodePolicy::without_section, NodePolicy::of);
    match (context.stage(), policy) {
        (CheckStage::Empty, _) => Vec::new(),
        (CheckStage::Bare, _) => vec![kvm(parts)],
        (_, Err(error)) => vec![kvm(parts), AgentCheck::fail("policy", error.detail())],
        (CheckStage::Ready | CheckStage::Start, Ok(policy)) => {
            let said = asked(parts, &policy, context.deadline());
            vec![kvm(parts), libvirt(&said)]
        }
        (CheckStage::Running, Ok(policy)) => {
            let installed = installed(context.deadline() / 2);
            running(parts, &policy, installed, context.deadline())
        }
    }
}

fn running(
    parts: &Parts,
    policy: &NodePolicy,
    installed: Result<Installed, AgentOpError>,
    limit: Duration,
) -> Vec<AgentCheck> {
    let said = asked(parts, policy, limit);
    vec![
        kvm(parts),
        libvirt(&said),
        isolation(parts, said),
        storages(parts, policy),
        bridges(parts, policy),
        hold(installed),
    ]
}

fn asked(parts: &Parts, policy: &NodePolicy, limit: Duration) -> Result<Said, HypervisorError> {
    let limit = limit.saturating_sub(LEFT_TO_ANSWER);
    let (connect, policy) = (parts.hypervisor.clone(), policy.clone());
    let (sender, answer) = mpsc::channel();
    let begun = Instant::now();
    thread::spawn(move || {
        let hypervisor = connect(&policy);
        let said = hypervisor.version().map(|version| {
            let left = limit.saturating_sub(begun.elapsed());
            (version, hypervisor.confinement(left))
        });
        let _ = sender.send(said);
    });
    answer
        .recv_timeout(limit)
        .unwrap_or(Err(HypervisorError::Timeout(Sent::Unknown)))
}

fn kvm(parts: &Parts) -> AgentCheck {
    match parts.facts.kvm() {
        true => AgentCheck::ok("kvm", "the processor runs machines"),
        false => AgentCheck::fail("kvm", NO_KVM),
    }
}

fn libvirt(said: &Result<Said, HypervisorError>) -> AgentCheck {
    let id = "libvirt";
    match said {
        Err(error) => AgentCheck::fail(id, format!("libvirt does not answer: {error}")),
        Ok((version, _)) => {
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

fn isolation(parts: &Parts, said: Result<Said, HypervisorError>) -> AgentCheck {
    let id = "isolation";
    match said.and_then(|(_, confined)| confined) {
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

fn storages(parts: &Parts, policy: &NodePolicy) -> AgentCheck {
    let faults = policy.storages.iter().filter_map(|(name, path)| {
        let begun = Instant::now();
        let found = parts.facts.storage(path);
        let took = begun.elapsed();
        let opened = Storage::open(policy, name).map(drop);
        let (status, fault) = storage_fault(found, took, opened)?;
        Some((status, format!("{name}: {fault}")))
    });
    row(
        "storages",
        policy.storages.keys(),
        faults.collect(),
        NO_STORAGE,
    )
}

fn storage_fault(
    found: StorageFacts,
    took: Duration,
    opened: Result<(), AgentOpError>,
) -> Option<(CheckStatus, String)> {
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

fn bridge_fault(parts: &Parts, name: &str, granted: &BridgePolicy) -> Option<String> {
    let found = parts.facts.bridge(name);
    if !found.present {
        return Some("there is no such bridge".to_owned());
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
    faults: Vec<(CheckStatus, String)>,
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
            AgentCheck::warn(id, "the package libvirt-daemon is not installed")
        }
        Ok(found) if found.loose.is_empty() => {
            AgentCheck::ok(id, "the packages of libvirt and QEMU are held")
        }
        Ok(found) => AgentCheck::warn(
            id,
            format!(
                "an upgrade of the system would take these packages along: {}; apt-mark hold keeps them",
                found.loose.join(" ")
            ),
        ),
    }
}

impl Installed {
    fn of(listing: &str) -> Self {
        let mut found = Self::default();
        for line in listing.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            let [package, source, wanted, "installed", version] = fields[..] else {
                continue;
            };
            if package == DAEMON {
                found.libvirt = Some(version.to_owned());
            }
            if HELD_SOURCES.contains(&source) && wanted != "hold" {
                found.loose.push(package.to_owned());
            }
        }
        found.loose.sort_unstable();
        found.loose.dedup();
        found
    }
}

fn needed() -> String {
    let oldest = OLDEST_LIBVIRT.map(|part| part.to_string()).join(".");
    format!("KeelVM needs libvirt {oldest} or a newer one")
}

fn is_recent(libvirt: &str) -> bool {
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

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use super::*;
    use crate::scope::{Scope, Site};
    use crate::testing::{FakeFacts, FakeHypervisor, HypervisorCall};

    const LIMIT: Duration = Duration::from_secs(20);
    const HELD: &str = "libvirt-daemon libvirt hold installed 12.9.0-1~bpo13+1\nqemu-utils qemu hold installed 1:11.1.4+ds-1~bpo13+2\n";

    struct Node {
        parts: Parts,
        hypervisor: FakeHypervisor,
        facts: FakeFacts,
    }

    impl Node {
        fn new() -> Self {
            let hypervisor = FakeHypervisor::default();
            let facts = FakeFacts::default();
            let connected = hypervisor.clone();
            let parts = Parts::new(
                Arc::new(move |_| Box::new(connected.clone())),
                Arc::new(facts.clone()),
            );
            Self {
                parts,
                hypervisor,
                facts,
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
                vec!["kvm", "libvirt", "isolation", "storages", "bridges", "hold"],
            ),
        ] {
            let fine: Vec<_> = ids
                .iter()
                .map(|id| ((*id).to_owned(), CheckStatus::Ok))
                .collect();
            assert_eq!(node.rows(stage, Some(&scope)), fine, "{stage:?}");
        }
        assert_eq!(node.rows(CheckStage::Ready, None).len(), 2);
        let broken = Scope(json!({ "storages": { "local": "srv" } }));
        assert_eq!(node.failing(&broken), ["policy"]);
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
        let empty = Scope(json!({}));
        assert_eq!(node.failing(&empty), ["storages", "bridges"]);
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
        let node = Node::new();
        let policy = NodePolicy::without_section().unwrap();
        let begun = Instant::now();
        node.hypervisor
            .before_call(HypervisorCall::Version, 1, |_| {
                thread::sleep(Duration::from_secs(5));
            });
        let late = asked(&node.parts, &policy, Duration::from_millis(600));
        assert_eq!(late, Err(HypervisorError::Timeout(Sent::Unknown)));
        assert!(begun.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_storage_that_is_not_mounted_or_not_prepared_fails_and_a_slow_one_is_a_warning() {
        let (node, site) = (Node::new(), Site::new());
        let scope = site.scope();
        fs::remove_file(site.path("local").join(".keel-storage")).unwrap();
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
    fn packages_an_upgrade_would_take_along_are_named() {
        let listing = format!(
            "{HELD}libvirt0 libvirt install installed 12.9.0-1~bpo13+1\nqemu-guest-agent qemu install config-files 1:10.0.13\nbash bash install installed 5.2.37-2\n"
        );
        let installed = Installed::of(&listing);
        assert_eq!(installed.libvirt.as_deref(), Some("12.9.0-1~bpo13+1"));
        assert_eq!(installed.loose, ["libvirt0"]);
        for listing in [listing.as_str(), ""] {
            let site = Site::new();
            let rows = Node::new().told(CheckStage::Running, Some(&site.scope()), listing);
            assert_eq!(rows[5].status, CheckStatus::Warn, "{listing:?}");
        }
    }
}
