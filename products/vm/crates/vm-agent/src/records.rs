use std::collections::BTreeSet;
use std::{fmt, iter};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;

use crate::MachineId;
use crate::errors::{ARGS, DAMAGED, EPOCH, IO, NOT_FOUND, REVISION};
use crate::files::{Content, Folder, file};
use crate::policy::NodePolicy;
use crate::spec::MachineSpec;

const MACHINES: &str = "machines";
const FORGOTTEN: &str = "forgotten";
const VERSION: u32 = 1;
const RETIRED_LIMIT: usize = 8;

pub struct Machines {
    kept: Folder,
    forgotten: Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Absent,
    Kept(Box<MachineRecord>),
    Damaged(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub struct MachineRecord {
    version: u32,
    pub id: Id,
    pub epoch: i64,
    pub spec_rev: i64,
    pub ownership: Ownership,
    pub spec: MachineSpec,
    pub boot_id: Option<String>,
    pub machine_type: Option<String>,
    pub set: Id,
    pub making: Option<Id>,
    pub retired: Vec<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSet(Id);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum Ownership {
    Owned,
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct Forgotten {
    version: u32,
    id: Id,
    epoch: i64,
    spec_rev: i64,
    at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub(crate) struct Wanted<'a> {
    pub(crate) epoch: i64,
    pub(crate) spec_rev: i64,
    pub(crate) spec: &'a MachineSpec,
    pub(crate) boot_id: Option<String>,
}

impl Machines {
    pub fn of(policy: &NodePolicy) -> Self {
        Self {
            kept: Folder::of(policy, MACHINES),
            forgotten: Folder::of(policy, FORGOTTEN),
        }
    }

    pub fn read(&self, id: MachineId) -> Result<Found, AgentOpError> {
        Ok(match self.kept.read(&file(id.id()))? {
            Content::Absent => Found::Absent,
            Content::Whole(bytes) => match decoded(&bytes, id, MachineRecord::head)
                .and_then(|record| record.told_apart().map(|()| record))
            {
                Ok(record) => Found::Kept(Box::new(record)),
                Err(reason) => Found::Damaged(reason),
            },
            Content::Damaged(reason) => Found::Damaged(reason),
        })
    }

    pub fn current(&self, id: MachineId, epoch: i64) -> Result<MachineRecord, AgentOpError> {
        let record = self.known(id)?.ok_or_else(|| missing(id))?;
        let burnt = self.burnt(id)?.map_or(i64::MIN, |last| last.epoch);
        if epoch == record.epoch && epoch > burnt {
            Ok(record)
        } else {
            Err(stale(epoch, record.epoch))
        }
    }

    pub(crate) fn ids(&self) -> Result<Vec<MachineId>, AgentOpError> {
        Ok(self.kept.ids()?.into_iter().map(MachineId::from).collect())
    }

    pub(crate) fn has_set(&self, set: Id) -> Result<bool, AgentOpError> {
        for id in self.ids()? {
            if self.known(id)?.is_some_and(|record| record.names(set)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn known(&self, id: MachineId) -> Result<Option<MachineRecord>, AgentOpError> {
        match self.read(id)? {
            Found::Absent => Ok(None),
            Found::Kept(record) => Ok(Some(*record)),
            Found::Damaged(reason) => Err(damaged(id, &reason)),
        }
    }

    pub(crate) fn put(
        &self,
        id: MachineId,
        wanted: Wanted<'_>,
        first: impl FnOnce() -> Result<Id, AgentOpError>,
        agreed: impl FnOnce(&MachineRecord) -> Result<(), AgentOpError>,
    ) -> Result<MachineRecord, AgentOpError> {
        counted(wanted.epoch, "epoch")?;
        counted(wanted.spec_rev, "specRev")?;
        let known = self.known(id)?;
        if let Some(last) = self.burnt(id)? {
            beyond(wanted.epoch, last.epoch)?;
            not_before(wanted.spec_rev, last.spec_rev)?;
        }
        let (set, making, retired) = match &known {
            Some(known) => (known.set, known.making, known.retired.clone()),
            None => (first()?, None, Vec::new()),
        };
        let record = MachineRecord {
            version: VERSION,
            id: id.id(),
            epoch: wanted.epoch,
            spec_rev: wanted.spec_rev,
            ownership: Ownership::Owned,
            spec: wanted.spec.clone(),
            boot_id: wanted.boot_id,
            machine_type: known.as_ref().and_then(|known| known.machine_type.clone()),
            set,
            making,
            retired,
        };
        if let Some(known) = known {
            match known.ownership {
                Ownership::Owned => known.admits(record.epoch)?,
                Ownership::Quarantined => beyond(record.epoch, known.epoch)?,
            }
            known.revised(record.spec_rev, &record.spec)?;
            agreed(&known)?;
        }
        self.keep(&record)?;
        Ok(record)
    }

    pub(crate) fn typed(
        &self,
        record: MachineRecord,
        machine_type: &str,
    ) -> Result<(), AgentOpError> {
        self.keep(&MachineRecord {
            machine_type: Some(machine_type.to_owned()),
            ..record
        })
    }

    pub(crate) fn let_go(&self, id: MachineId, set: FileSet) -> Result<(), AgentOpError> {
        let mut record = self.known(id)?.ok_or_else(|| missing(id))?;
        record.retired.retain(|retired| *retired != set.0);
        self.keep(&record)
    }

    pub(crate) fn quarantine(
        &self,
        id: MachineId,
        epoch: i64,
    ) -> Result<MachineRecord, AgentOpError> {
        let Some(mut record) = self.known(id)? else {
            self.burn(id, epoch)?;
            return Err(missing(id));
        };
        record.admits(epoch)?;
        record.ownership = Ownership::Quarantined;
        record.epoch = epoch;
        self.keep(&record)?;
        Ok(record)
    }

    pub(crate) fn leaving(
        &self,
        id: MachineId,
        epoch: i64,
    ) -> Result<Option<MachineRecord>, AgentOpError> {
        counted(epoch, "epoch")?;
        self.burnt(id)?;
        let known = self.known(id)?;
        if let Some(record) = &known {
            record.admits(epoch)?;
        }
        Ok(known)
    }

    pub(crate) fn burn(&self, id: MachineId, epoch: i64) -> Result<(), AgentOpError> {
        counted(epoch, "epoch")?;
        let known = self.known(id)?;
        let burnt = self.burnt(id)?;
        let last = Forgotten {
            version: VERSION,
            id: id.id(),
            epoch: burnt.map_or(epoch, |last| last.epoch.max(epoch)),
            spec_rev: known
                .map(|record| record.spec_rev)
                .max(burnt.map(|last| last.spec_rev))
                .unwrap_or_default(),
            at: match burnt {
                Some(last) if last.epoch >= epoch => last.at,
                _ => Utc::now(),
            },
        };
        self.forgotten.write(&file(id.id()), &encoded(&last)?)
    }

    pub(crate) fn remove(&self, id: MachineId) -> Result<(), AgentOpError> {
        self.kept.remove(&file(id.id()))
    }

    #[cfg(all(test, feature = "testing"))]
    pub(crate) fn switched(&self, id: MachineId, set: Id) -> MachineRecord {
        self.amended(id, |record| record.set = set)
    }

    #[cfg(all(test, feature = "testing"))]
    pub(crate) fn amended(
        &self,
        id: MachineId,
        change: impl FnOnce(&mut MachineRecord),
    ) -> MachineRecord {
        let mut record = self.known(id).unwrap().unwrap();
        change(&mut record);
        self.keep(&record).unwrap();
        record
    }

    pub(crate) fn keep(&self, record: &MachineRecord) -> Result<(), AgentOpError> {
        record.whole()?;
        self.kept.write(&file(record.id), &encoded(record)?)
    }

    fn burnt(&self, id: MachineId) -> Result<Option<Forgotten>, AgentOpError> {
        match self.forgotten.read(&file(id.id()))? {
            Content::Absent => Ok(None),
            Content::Whole(bytes) => decoded(&bytes, id, Forgotten::head).map(Some),
            Content::Damaged(reason) => Err(reason),
        }
        .map_err(|reason| damaged(id, &reason))
    }
}

impl MachineRecord {
    pub fn files(&self) -> FileSet {
        FileSet(self.set)
    }

    pub(crate) fn every(&self) -> Vec<FileSet> {
        self.sets().map(FileSet).collect()
    }

    pub(crate) fn outgoing(&self) -> Vec<FileSet> {
        match (self.ownership, self.making) {
            (Ownership::Owned, None) => self.retired.iter().copied().map(FileSet).collect(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn unfinished(&self) -> Option<FileSet> {
        self.making.map(FileSet)
    }

    pub(crate) fn has_room(&self) -> bool {
        self.retired.len() < RETIRED_LIMIT
    }

    pub(crate) fn switched_to(
        &self,
        set: FileSet,
        wanted: Wanted<'_>,
    ) -> Result<Self, AgentOpError> {
        self.revised(wanted.spec_rev, wanted.spec)?;
        let mut record = Self {
            epoch: wanted.epoch,
            spec_rev: wanted.spec_rev,
            spec: wanted.spec.clone(),
            boot_id: wanted.boot_id,
            set: set.0,
            making: None,
            ..self.clone()
        };
        record.retired.push(self.set);
        record.whole()?;
        Ok(record)
    }

    pub(crate) fn names(&self, set: Id) -> bool {
        self.sets().any(|known| known == set)
    }

    pub(crate) fn ran_with(&self, set: Id) -> bool {
        self.set == set || self.retired.contains(&set)
    }

    fn sets(&self) -> impl Iterator<Item = Id> {
        iter::once(self.set)
            .chain(self.making)
            .chain(self.retired.iter().copied())
    }

    fn told_apart(&self) -> Result<(), String> {
        let mut known = BTreeSet::new();
        if self.sets().all(|set| known.insert(set)) && self.retired.len() <= RETIRED_LIMIT {
            Ok(())
        } else {
            Err(format!(
                "the record names a set of files twice, or over {RETIRED_LIMIT} retired ones"
            ))
        }
    }

    fn whole(&self) -> Result<(), AgentOpError> {
        self.told_apart()
            .map_err(|reason| AgentOpError::new(IO, reason))
    }

    fn revised(&self, spec_rev: i64, spec: &MachineSpec) -> Result<(), AgentOpError> {
        not_before(spec_rev, self.spec_rev)?;
        if spec_rev == self.spec_rev && *spec != self.spec {
            return Err(AgentOpError::new(
                REVISION,
                format!(
                    "the node has another description of the machine under the revision {}",
                    self.spec_rev
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn has_applied(
        &self,
        spec_rev: i64,
        spec: &MachineSpec,
    ) -> Result<(), AgentOpError> {
        if spec_rev < self.spec_rev {
            return Ok(());
        }
        if spec_rev > self.spec_rev {
            return Err(AgentOpError::new(
                REVISION,
                format!(
                    "the machine runs with this set already under the revision {}, and {spec_rev} is newer and is put first",
                    self.spec_rev
                ),
            ));
        }
        self.revised(spec_rev, spec)
    }

    pub(crate) fn admits(&self, epoch: i64) -> Result<(), AgentOpError> {
        if epoch < self.epoch {
            return Err(stale(epoch, self.epoch));
        }
        Ok(())
    }

    fn head(&self) -> (u32, Id, i64, i64) {
        (self.version, self.id, self.epoch, self.spec_rev)
    }
}

impl FileSet {
    pub(crate) fn id(self) -> Id {
        self.0
    }
}

impl fmt::Display for FileSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Forgotten {
    fn head(&self) -> (u32, Id, i64, i64) {
        (self.version, self.id, self.epoch, self.spec_rev)
    }
}

fn decoded<T: DeserializeOwned>(
    bytes: &[u8],
    id: MachineId,
    head: fn(&T) -> (u32, Id, i64, i64),
) -> Result<T, String> {
    let record = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let (version, owner, epoch, spec_rev) = head(&record);
    if (version, owner) != (VERSION, id.id()) {
        return Err("it is of another version or of another machine".to_owned());
    }
    if epoch < 0 || spec_rev < 0 {
        return Err("its epoch or its revision is below 0".to_owned());
    }
    Ok(record)
}

fn encoded(record: &impl Serialize) -> Result<Vec<u8>, AgentOpError> {
    serde_json::to_vec(record).map_err(|error| AgentOpError::new(IO, error.to_string()))
}

fn counted(number: i64, field: &str) -> Result<(), AgentOpError> {
    if number < 0 {
        return Err(AgentOpError::new(
            ARGS,
            format!("{field}: a number from 0 is expected"),
        ));
    }
    Ok(())
}

fn beyond(epoch: i64, burnt: i64) -> Result<(), AgentOpError> {
    if epoch <= burnt {
        return Err(AgentOpError::new(
            EPOCH,
            format!("the machine was given up under the epoch {burnt}, and {epoch} is not newer"),
        ));
    }
    Ok(())
}

fn not_before(spec_rev: i64, known: i64) -> Result<(), AgentOpError> {
    if spec_rev < known {
        return Err(AgentOpError::new(
            REVISION,
            format!("the node knows the revision {known} of the description, {spec_rev} is older"),
        ));
    }
    Ok(())
}

fn stale(epoch: i64, known: i64) -> AgentOpError {
    AgentOpError::new(
        EPOCH,
        format!("the node knows the epoch {known} of the machine, the call came with {epoch}"),
    )
}

fn missing(id: MachineId) -> AgentOpError {
    AgentOpError::new(
        NOT_FOUND,
        format!("the node has no record of the machine {}", id.id()),
    )
}

fn damaged(id: MachineId, reason: &str) -> AgentOpError {
    AgentOpError::new(
        DAMAGED,
        format!(
            "what the node knows of the machine {} cannot be read: {reason}",
            id.id()
        ),
    )
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::fs;

    use super::*;
    use crate::scope::{Site, spec};

    fn machine() -> MachineId {
        MachineId::from("01ARZ3NDEKTSV4RRFFQ69G5FA1".parse::<Id>().unwrap())
    }

    struct Node(Site);

    impl Node {
        fn machines(&self) -> Machines {
            Machines::of(&self.0.policy())
        }

        fn put(&self, epoch: i64, spec_rev: i64, name: &str) -> Result<(i64, i64), String> {
            let mut spec: MachineSpec = serde_json::from_value(spec()).unwrap();
            spec.name = name.to_owned();
            let wanted = Wanted {
                epoch,
                spec_rev,
                spec: &spec,
                boot_id: None,
            };
            self.machines()
                .put(machine(), wanted, || Ok(machine().id()), |_| Ok(()))
                .map(|record| (record.epoch, record.spec_rev))
                .map_err(|error| error.key().to_owned())
        }
    }

    #[test]
    fn neither_the_epoch_nor_the_revision_of_a_machine_ever_goes_back() {
        const EPOCH: &str = "vm.machine.error.epoch";
        const REVISION: &str = "vm.machine.error.revision";
        fn refused<T>(key: &str) -> Result<T, String> {
            Err(key.to_owned())
        }
        let node = Node(Site::new());
        let machines = node.machines();
        let current = |epoch| {
            let current = machines.current(machine(), epoch);
            current.map_err(|error| error.key().to_owned()).map(drop)
        };
        assert_eq!(current(0), refused("host.error.not_found"));
        assert_eq!(node.put(-1, 1, "a"), refused("host.error.args"));
        assert_eq!(node.put(1, -1, "a"), refused("host.error.args"));
        assert_eq!(node.put(10, 5, "a"), Ok((10, 5)));
        assert_eq!(node.put(9, 6, "a"), refused(EPOCH));
        assert_eq!(node.put(11, 4, "a"), refused(REVISION));
        assert_eq!(node.put(11, 5, "b"), refused(REVISION));
        assert_eq!(node.put(10, 6, "b"), Ok((10, 6)));
        assert_eq!(node.put(11, 6, "b"), Ok((11, 6)));
        assert_eq!(
            [10, 11, 12].map(current),
            [refused(EPOCH), Ok(()), refused(EPOCH)]
        );

        assert_eq!(machines.quarantine(machine(), 10).unwrap_err().key(), EPOCH);
        let record = machines.quarantine(machine(), 12).unwrap();
        assert_eq!(record.ownership, Ownership::Quarantined);
        assert_eq!(node.put(11, 7, "b"), refused(EPOCH));
        assert_eq!(node.put(12, 7, "b"), refused(EPOCH));
        assert_eq!(node.put(13, 7, "b"), Ok((13, 7)));
        assert_eq!(
            machines.current(machine(), 13).unwrap().ownership,
            Ownership::Owned
        );

        assert_eq!(machines.leaving(machine(), 12).unwrap_err().key(), EPOCH);
        machines.burn(machine(), 14).unwrap();
        assert_eq!([13, 14].map(current), [refused(EPOCH), refused(EPOCH)]);
        assert_eq!(node.put(14, 8, "b"), refused(EPOCH));
        machines.remove(machine()).unwrap();
        machines.burn(machine(), 2).unwrap();
        assert_eq!(machines.read(machine()).unwrap(), Found::Absent);
        assert!(machines.ids().unwrap().is_empty());
        assert_eq!(node.put(13, 8, "b"), refused(EPOCH));
        assert_eq!(node.put(14, 8, "b"), refused(EPOCH));
        assert_eq!(node.put(15, 6, "b"), refused(REVISION));
        assert_eq!(node.put(15, 7, "c"), Ok((15, 7)));
        assert_eq!(current(15), Ok(()));
    }

    #[test]
    fn a_change_of_the_owner_leaves_the_sets_as_they_are_and_a_machine_that_is_new_has_its_first() {
        let node = Node(Site::new());
        let machines = node.machines();
        let sets = || {
            let record = machines.known(machine()).unwrap().unwrap();
            (record.set, record.making, record.retired)
        };
        let first = (machine().id(), None, Vec::new());
        node.put(1, 1, "a").unwrap();
        assert_eq!(sets(), first);
        let [set, making, one, other] = std::array::from_fn(|_| Id::generate());
        let kept = (set, Some(making), vec![one, other]);
        let record = MachineRecord {
            making: kept.1,
            retired: kept.2.clone(),
            ..machines.switched(machine(), set)
        };
        assert_eq!(record.files(), FileSet(set));
        machines.typed(record, "pc-q35-11.1").unwrap();
        assert_eq!(sets(), kept);
        node.put(2, 2, "b").unwrap();
        assert_eq!(sets(), kept);
        machines.quarantine(machine(), 3).unwrap();
        assert_eq!(sets(), kept);
        node.put(4, 2, "b").unwrap();
        assert_eq!(sets(), kept);

        let at = || machines.burnt(machine()).unwrap().unwrap().at;
        machines.burn(machine(), 5).unwrap();
        let given_up = at();
        machines.burn(machine(), 5).unwrap();
        assert_eq!(at(), given_up);
        machines.remove(machine()).unwrap();
        node.put(6, 2, "b").unwrap();
        assert_eq!(sets(), first);
        machines.burn(machine(), 6).unwrap();
        assert!(at() > given_up);
    }

    #[test]
    fn a_record_that_is_not_whole_is_damaged_and_never_an_absent_machine() {
        let node = Node(Site::new());
        node.put(1, 1, "a").unwrap();
        let path = node.0.path("agent/vm/machines").join(file(machine().id()));
        let whole = fs::read(&path).unwrap();
        let text = String::from_utf8(whole.clone()).unwrap();
        let mut broken: Vec<Vec<u8>> = (0..whole.len()).map(|end| whole[..end].into()).collect();
        let nine: Vec<Id> = (0..=RETIRED_LIMIT).map(|_| Id::generate()).collect();
        let retired = |sets: &[Id]| format!("\"retired\":{}", json!(sets));
        let making = format!("\"making\":{}", json!(machine().id()));
        let set = format!("\"set\":{},", json!(machine().id()));
        for (from, to) in [
            ("\"version\":1", "\"version\":2"),
            ("\"epoch\":1", "\"epoch\":-1"),
            ("\"epoch\":1", "\"epoch\":1,\"later\":true"),
            ("5FA1", "5FA2"),
            ("owned", "lent"),
            ("\"set\":", "\"files\":"),
            (&set, ""),
            ("\"making\":null", &making),
            ("\"retired\":[]", &retired(&[machine().id()])),
            ("\"retired\":[]", &retired(&[nine[0], nine[0]])),
            ("\"retired\":[]", &retired(&nine)),
        ] {
            assert!(text.contains(from), "{from}");
            broken.push(text.replacen(from, to, 1).into());
        }
        broken.push(vec![0; whole.len()]);
        for bytes in broken {
            fs::write(&path, &bytes).unwrap();
            let read = node.machines().read(machine()).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(matches!(read, Found::Damaged(_)), "{text}: {read:?}");
            assert_eq!(node.machines().ids().unwrap(), [machine()]);
        }
        fs::write(&path, &whole).unwrap();
        let record = node.machines().current(machine(), 1).unwrap();
        for retired in [vec![record.set], nine] {
            let spoilt = MachineRecord {
                retired,
                ..record.clone()
            };
            let refused = node.machines().keep(&spoilt).unwrap_err();
            assert_eq!(refused.key(), "host.error.io");
        }
        assert_eq!(fs::read(&path).unwrap(), whole);
    }
}
