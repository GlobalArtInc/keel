use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, SecondsFormat, Utc};

use crate::files::top;
use crate::ledger::{AtWork, KEPT_DAYS, Ledger};
use crate::policy::NodePolicy;
use crate::records::{Found, Machines};
use crate::volumes::{Left, Storage, failed};

const PRODUCT: &str = "vm";
const NAMES: usize = 5;
const UNKNOWN: &str = "what KeelVM keeps on this host is not known";

#[derive(Default)]
struct Kept {
    machines: BTreeSet<String>,
    damaged: BTreeSet<String>,
    unrecorded: BTreeSet<String>,
    trashed: BTreeSet<String>,
    unfinished: BTreeSet<String>,
    unfinished_until: Option<DateTime<Utc>>,
    unread_operations: BTreeSet<String>,
    unread_folders: BTreeMap<String, BTreeMap<String, String>>,
    unread: BTreeSet<String>,
}

pub fn hold() -> AgentHold {
    hold_with(NodePolicy::without_section)
}

fn hold_with(
    without_section: impl Fn() -> Result<NodePolicy, AgentOpError> + Send + Sync + 'static,
) -> AgentHold {
    AgentHold::new(PRODUCT, |scope| Ok(reasons(&NodePolicy::of(scope)?)))
        .without_section(move || Ok(reasons(&without_section()?)))
}

fn reasons(policy: &NodePolicy) -> Vec<String> {
    let mut kept = Kept::default();
    kept.read_records(policy);
    kept.read_journal(policy);
    let is_used = !matches!(top(&policy.state), Ok(None));
    for name in policy.storages.keys() {
        kept.read_storage(policy, name, is_used);
    }
    kept.told()
}

impl Kept {
    fn read_records(&mut self, policy: &NodePolicy) {
        let machines = Machines::of(policy);
        let Some(ids) = self.read(machines.ids()) else {
            return;
        };
        for id in ids {
            let named = id.id().to_string();
            match self.read(machines.read(id)) {
                Some(Found::Kept(_)) => self.machines.insert(named),
                Some(Found::Absent | Found::Damaged(_)) | None => self.damaged.insert(named),
            };
        }
    }

    fn read_journal(&mut self, policy: &NodePolicy) {
        let at_work = AtWork::default();
        let unfinished = Ledger::of(policy, &at_work).unfinished();
        let found = self.read(unfinished).unwrap_or_default();
        self.unfinished_until = found.until.values().max().copied();
        self.unfinished
            .extend(found.until.keys().map(Id::to_string));
        self.unread_operations
            .extend(found.unread.iter().map(Id::to_string));
    }

    fn read_storage(&mut self, policy: &NodePolicy, name: &str, is_used: bool) {
        let storage = match Storage::open(policy, name) {
            Ok(storage) => storage,
            Err(error) => {
                if is_used || !matches!(Storage::is_new(policy, name), Ok(true)) {
                    self.unknown(name, &error);
                }
                return;
            }
        };
        let of_machines = storage.left_of_machines();
        let in_the_trash = storage.left_in_the_trash();
        for (left, is_trash) in [(of_machines, false), (in_the_trash, true)] {
            match left {
                Ok(left) => {
                    for left in left {
                        self.note(name, left, is_trash);
                    }
                }
                Err(error) => self.unknown(name, &failed(&error)),
            }
        }
    }

    fn note(&mut self, storage: &str, left: Left, is_trash: bool) {
        match left.has_files {
            Ok(false) => {}
            Ok(true) if is_trash => {
                self.trashed.insert(left.owner);
            }
            Ok(true) => {
                self.unrecorded.insert(left.owner);
            }
            Err(error) => {
                self.unread_folders
                    .entry(storage.to_owned())
                    .or_default()
                    .entry(left.owner)
                    .or_insert_with(|| failed(&error).detail().to_owned());
            }
        }
    }

    fn read<T>(&mut self, read: Result<T, AgentOpError>) -> Option<T> {
        match read {
            Ok(found) => Some(found),
            Err(error) => {
                self.unread.insert(error.detail().to_owned());
                None
            }
        }
    }

    fn unknown(&mut self, place: &str, error: &AgentOpError) {
        self.unread.insert(format!("{place}: {}", error.detail()));
    }

    fn told(self) -> Vec<String> {
        let is_recorded =
            |machine: &String| self.machines.contains(machine) || self.damaged.contains(machine);
        let unrecorded = self.unrecorded.iter().filter(|name| !is_recorded(name));
        let trashed = self.trashed.iter().filter(|name| !is_recorded(name));
        let unfinished = self.unfinished_until.and_then(|until| {
            let until = until.to_rfc3339_opts(SecondsFormat::Secs, true);
            listed(
                &format!(
                    "operations of KeelVM that are not finished and hold this host for {KEPT_DAYS} days from their start, the last until {until}"
                ),
                self.unfinished.iter(),
            )
        });
        let unread_folders = self.unread_folders.iter().filter_map(|(storage, folders)| {
            let of_storage = format!("{UNKNOWN}: files of machines in the storage {storage}");
            let error = folders.values().next()?;
            listed(&of_storage, folders.keys())
                .map(|folders| format!("{folders}, the first error: {error}"))
        });
        [
            listed("machines of KeelVM", self.machines.iter()),
            listed(
                "machines of KeelVM whose records cannot be read",
                self.damaged.iter(),
            ),
            listed(
                "machines of KeelVM without a record whose files lie in its storages",
                unrecorded,
            ),
            listed(
                "machines of KeelVM without a record whose files lie in the trash of its storages",
                trashed,
            ),
            unfinished,
            listed(
                "operations of KeelVM whose entries cannot be read",
                self.unread_operations.iter(),
            ),
        ]
        .into_iter()
        .flatten()
        .chain(unread_folders)
        .chain(self.unread.iter().map(|why| format!("{UNKNOWN}: {why}")))
        .collect()
    }
}

fn listed<'a>(what: &str, names: impl Iterator<Item = &'a String>) -> Option<String> {
    let names: Vec<&str> = names.map(String::as_str).collect();
    let shown = names[..names.len().min(NAMES)].join(", ");
    match names.len() {
        0 => None,
        count @ 1..=NAMES => Some(format!("{what}: {count} ({shown})")),
        count => Some(format!(
            "{what}: {count} ({shown} and {} more)",
            count - NAMES
        )),
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use keel::sdk::chrono::TimeDelta;
    use keel::sdk::serde_json;

    use super::*;
    use crate::MachineId;
    use crate::errors::BUSY;
    use crate::records::Wanted;
    use crate::scope::{Scope, Site, spec};
    use crate::testing::new_directory;

    const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
    const NUMBER: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB1";

    fn told(site: &Site) -> Vec<String> {
        reasons(&site.policy())
    }

    fn recorded(policy: &NodePolicy, machine: &str) {
        let spec = serde_json::from_value(spec()).unwrap();
        let wanted = Wanted {
            epoch: 1,
            spec_rev: 1,
            spec: &spec,
            boot_id: None,
        };
        let id = machine.parse::<Id>().unwrap();
        Machines::of(policy)
            .put(MachineId::from(id), wanted, || Ok(id), |_| Ok(()))
            .unwrap();
    }

    fn folders(path: &Path) {
        if !path.exists() {
            folders(path.parent().unwrap());
            new_directory(path);
        }
    }

    fn file(site: &Site, path: &str) {
        let path = site.path(path);
        folders(path.parent().unwrap());
        fs::write(path, "a disk").unwrap();
    }

    #[test]
    fn a_node_without_machines_is_held_by_nothing_and_stays_as_it_is() {
        let site = Site::new();
        assert!(told(&site).is_empty());
        folders(&site.path("fresh"));
        let policy = NodePolicy::of(&site.scope_of(&["local", "fresh", "absent"])).unwrap();
        assert!(reasons(&policy).is_empty());
        assert!(!site.path("agent").exists());
        assert!(!site.path("absent").exists());
        assert_eq!(fs::read_dir(site.path("fresh")).unwrap().count(), 0);
    }

    #[test]
    fn a_storage_that_does_not_open_holds_a_node_that_was_used_and_one_with_files_holds_any() {
        let unready = |name: &str| {
            format!(
                "what KeelVM keeps on this host is not known: {name}: the storage is not mounted or not prepared"
            )
        };
        let site = Site::new();
        let policy = NodePolicy::of(&site.scope_of(&["local", "other"])).unwrap();
        file(&site, "other/machines/disk.qcow2");
        assert_eq!(reasons(&policy), [unready("other")]);
        fs::remove_dir_all(site.path("other")).unwrap();
        assert!(reasons(&policy).is_empty());
        folders(&site.path("agent/vm"));
        assert_eq!(reasons(&policy), [unready("other")]);
    }

    #[test]
    fn every_record_holds_and_five_of_the_machines_are_named() {
        let site = Site::new();
        let ids: Vec<String> = (1..=7)
            .map(|at| format!("{}{at}", &MACHINE[..25]))
            .collect();
        for id in &ids {
            recorded(&site.policy(), id);
        }
        file(&site, &format!("local/machines/{MACHINE}/{NUMBER}/a.qcow2"));
        let shown = ids[..5].join(", ");
        assert_eq!(
            told(&site),
            [format!("machines of KeelVM: 7 ({shown} and 2 more)")]
        );
    }

    #[test]
    fn a_record_that_cannot_be_read_holds_like_one_that_can() {
        let site = Site::new();
        file(&site, &format!("agent/vm/machines/{MACHINE}.json"));
        assert_eq!(
            told(&site),
            [format!(
                "machines of KeelVM whose records cannot be read: 1 ({MACHINE})"
            )]
        );
    }

    #[test]
    fn a_disk_without_a_record_holds_and_so_does_one_in_the_trash_but_no_empty_folder() {
        let site = Site::new();
        let machine = format!("local/machines/{MACHINE}");
        folders(&site.path(&format!("{machine}/{NUMBER}")));
        file(&site, &format!("{machine}/set.json"));
        folders(&site.path(&format!("local/trash/{MACHINE}-{NUMBER}/{NUMBER}")));
        assert!(told(&site).is_empty());
        file(&site, &format!("{machine}/{NUMBER}/a.qcow2"));
        let trashed = format!("local/trash/.going-{NUMBER}-nested-{MACHINE}/a.qcow2");
        file(&site, &trashed);
        file(&site, "local/trash/by-hand/a.qcow2");
        assert_eq!(
            told(&site),
            [
                format!(
                    "machines of KeelVM without a record whose files lie in its storages: 1 ({MACHINE})"
                ),
                format!(
                    "machines of KeelVM without a record whose files lie in the trash of its storages: 2 (\"by-hand\", {NUMBER})"
                ),
            ]
        );
    }

    #[test]
    fn images_alone_hold_nothing() {
        let site = Site::new();
        file(&site, &format!("local/images/{}.qcow2", "a".repeat(64)));
        folders(&site.path("agent/vm/works"));
        assert!(told(&site).is_empty());
    }

    #[test]
    fn an_operation_holds_until_it_is_done_and_an_entry_that_cannot_be_read_counts_as_begun() {
        let site = Site::new();
        let policy = site.policy();
        let at_work = AtWork::default();
        let number: Id = NUMBER.parse().unwrap();
        let once = |answer: Result<(), AgentOpError>| {
            Ledger::of(&policy, &at_work).once(number, "vm.test.do", &json!({}), || answer)
        };
        once(Err(AgentOpError::new(BUSY, "no"))).unwrap_err();
        let entry = &site.files("operations")[&format!("{NUMBER}.json")];
        let entry: Value = serde_json::from_slice(entry).unwrap();
        let begun: DateTime<Utc> = entry["at"].as_str().unwrap().parse().unwrap();
        let until = (begun + TimeDelta::days(7)).format("%Y-%m-%dT%H:%M:%SZ");
        assert_eq!(
            told(&site),
            [format!(
                "operations of KeelVM that are not finished and hold this host for 7 days from their start, the last until {until}: 1 ({NUMBER})"
            )]
        );
        once(Ok(())).unwrap();
        assert!(told(&site).is_empty());
        file(&site, &format!("agent/vm/operations/{NUMBER}.json"));
        assert_eq!(
            told(&site),
            [format!(
                "operations of KeelVM whose entries cannot be read: 1 ({NUMBER})"
            )]
        );
    }

    #[test]
    fn folders_that_cannot_be_read_are_one_reason_for_a_storage_and_name_five_machines() {
        let site = Site::new();
        let ids: Vec<String> = (1..=7)
            .map(|at| format!("{}{at}", &MACHINE[..25]))
            .collect();
        for id in &ids {
            let folder = site.path(&format!("local/machines/{id}"));
            folders(&folder);
            fs::set_permissions(&folder, Permissions::from_mode(0o777)).unwrap();
        }
        let expected = format!(
            "what KeelVM keeps on this host is not known: files of machines in the storage local: 7 ({} and 2 more), the first error: the storage",
            ids[..5].join(", ")
        );
        let told = told(&site);
        assert!(
            told.len() == 1 && told[0].starts_with(&expected),
            "{told:?}"
        );
    }

    #[test]
    fn a_state_or_a_storage_others_may_write_holds_because_nobody_knows_what_is_there() {
        let site = Site::new();
        folders(&site.path("agent/vm/machines"));
        for (place, why) in [
            ("agent/vm/machines", "the state of the node, machines"),
            ("local/trash", "local: the storage"),
        ] {
            let path = site.path(place);
            fs::set_permissions(&path, Permissions::from_mode(0o777)).unwrap();
            let expected = format!("what KeelVM keeps on this host is not known: {why}: ");
            let told = told(&site);
            assert!(
                told.len() == 1 && told[0].starts_with(&expected),
                "{told:?}"
            );
            fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn without_a_section_the_state_is_looked_for_where_it_lies_by_default() {
        let default = NodePolicy::without_section().unwrap();
        assert_eq!(default.state, Path::new("/var/lib/keel-agent/vm"));
        let site = Site::new();
        let policy = NodePolicy {
            state: site.path("agent/vm"),
            ..default
        };
        let asked = policy.clone();
        let hold = hold_with(move || Ok(asked.clone()));
        assert_eq!((hold.product(), hold.class()), ("vm", "vm"));
        let answer = hold.held_without_section().unwrap();
        assert_eq!(answer(), Ok(Vec::new()));
        recorded(&policy, MACHINE);
        assert_eq!(
            answer(),
            Ok(vec![format!("machines of KeelVM: 1 ({MACHINE})")])
        );
    }

    #[test]
    fn a_section_that_is_not_valid_is_an_error_and_not_an_empty_node() {
        let refused = hold().held(&Scope(json!({ "storages": "local" })));
        assert_eq!(refused.unwrap_err().key(), "host.error.policy");
    }
}
