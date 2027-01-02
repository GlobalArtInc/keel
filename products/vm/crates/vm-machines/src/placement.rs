use std::cmp::Reverse;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_vm_images::api::ImageRef;
use keel_vm_nodes::api::{BridgeCard, NodeCard, NodeDirectory, Refusal, Room};

use crate::state::State;
use crate::view::{not_found, within_transaction};

const REASON: &str = "vm.machine.placement";
const REFUSAL: &str = "vm.node.refusal";
const OVERHEAD_MIB: i64 = 128;
const HOLD: &str = "SELECT pg_advisory_xact_lock(hashtextextended('vm:cluster:' || $1, 0))";
const HELD: &str = "SELECT CAST(COALESCE(SUM(memory_mib + $2), 0) AS BIGINT) AS held, \
    CAST(COALESCE(SUM(memory_mib + $2) FILTER (WHERE state = $3 \
        OR (state = $4 AND started_at IS NULL) \
        OR started_at + INTERVAL '10 seconds' >= $5), 0) AS BIGINT) AS unborn \
    FROM vm_machine WHERE node_id = $1 AND deleted_at IS NULL";

pub(crate) struct Demand<'a> {
    pub(crate) cluster: Id,
    pub(crate) vcpus: u32,
    pub(crate) memory_mib: i64,
    pub(crate) disk_mib: i64,
    pub(crate) guest: Guest<'a>,
    pub(crate) node: Option<Id>,
    pub(crate) storage: Option<Id>,
}

#[derive(Clone, Copy)]
pub(crate) enum Guest<'a> {
    New {
        bridge: &'a str,
        vlan: Option<u16>,
        image: &'a ImageRef,
    },
    Here {
        memory_mib: i64,
        disk_mib: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) node: Id,
    pub(crate) storage: Id,
    pub(crate) storage_name: String,
    pub(crate) cpu_level: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Refuses(Refusal),
    Arch,
    Bridge,
    Vcpu,
    Memory,
    Disk,
    Storage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unfit {
    pub(crate) node: Id,
    pub(crate) name: String,
    pub(crate) reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Found(Place),
    Refused { field: &'static str, reason: Reason },
    Nowhere(Vec<Unfit>),
}

#[derive(Clone, Copy, Debug, Default)]
struct Held {
    all_mib: i64,
    unborn_mib: i64,
}

pub(crate) struct Candidate {
    pub(crate) card: NodeCard,
    bridges: Vec<BridgeCard>,
    pub(crate) rooms: Vec<Room>,
    held: Held,
}

impl Reason {
    pub(crate) fn key(self) -> String {
        let word = match self {
            Reason::Refuses(Refusal::Hypervisor) => "hypervisor",
            Reason::Refuses(refusal) => return format!("{REFUSAL}.{}", refusal.as_str()),
            Reason::Arch => "arch",
            Reason::Bridge => "bridge",
            Reason::Vcpu => "vcpu",
            Reason::Memory => "memory",
            Reason::Disk => "disk",
            Reason::Storage => "storage",
        };
        format!("{REASON}.{word}")
    }
}

impl Demand<'_> {
    fn more_memory_mib(&self) -> i64 {
        match self.guest {
            Guest::New { .. } => self.memory_mib.saturating_add(OVERHEAD_MIB),
            Guest::Here { memory_mib, .. } => self.memory_mib.saturating_sub(memory_mib),
        }
    }

    fn takes_more_disk(&self) -> bool {
        match self.guest {
            Guest::New { .. } => true,
            Guest::Here { disk_mib, .. } => self.disk_mib > disk_mib,
        }
    }
}

impl Candidate {
    pub(crate) fn spare_mib(&self) -> Option<i64> {
        self.card
            .refusals
            .is_empty()
            .then(|| (self.free_mib() - OVERHEAD_MIB).max(0))
    }

    fn free_mib(&self) -> i64 {
        let memory = self.card.memory;
        let left = memory.machines_mib.saturating_sub(self.held.all_mib);
        left.min(memory.free_mib.saturating_sub(self.held.unborn_mib))
    }

    pub(crate) fn unfit(&self, demand: Option<&Demand<'_>>) -> Option<Reason> {
        match demand {
            Some(demand) => self.room_for(demand).err(),
            None => self.card.refusals.first().copied().map(Reason::Refuses),
        }
    }

    fn room_for(&self, demand: &Demand<'_>) -> std::result::Result<&Room, Reason> {
        if let Some(refusal) = self.card.refusals.first() {
            return Err(Reason::Refuses(*refusal));
        }
        let limits = self.card.limits;
        let (runs_it, bridged) = match demand.guest {
            Guest::New {
                bridge,
                vlan,
                image,
            } => (
                self.card.arch.as_deref() == Some(image.arch.as_str()),
                self.bridges
                    .iter()
                    .any(|one| one.name == bridge && one.faults(vlan).is_empty()),
            ),
            Guest::Here { .. } => (true, true),
        };
        let more_mib = demand.more_memory_mib();
        let remembers = demand.memory_mib <= limits.memory_mib
            && (more_mib <= 0 || more_mib <= self.free_mib());
        let rules = [
            (runs_it, Reason::Arch),
            (bridged, Reason::Bridge),
            (
                demand.vcpus <= self.card.threads.min(limits.vcpus),
                Reason::Vcpu,
            ),
            (remembers, Reason::Memory),
            (demand.disk_mib <= limits.disk_mib, Reason::Disk),
        ];
        if let Some((_, reason)) = rules.into_iter().find(|(kept, _)| !kept) {
            return Err(reason);
        }
        self.rooms
            .iter()
            .filter(|room| demand.storage.is_none_or(|named| named == room.storage))
            .filter(|room| {
                !demand.takes_more_disk() || (room.prepared && room.clones && !room.closed(0))
            })
            .min_by(|one, other| self.rank(one, demand).cmp(&self.rank(other, demand)))
            .ok_or(Reason::Storage)
    }

    fn rank<'r>(&self, room: &'r Room, demand: &Demand<'_>) -> (bool, Reverse<i64>, &'r str) {
        let is_ready = match demand.guest {
            Guest::New { image, .. } => image.ready_on(&self.card.id, &room.storage).is_some(),
            Guest::Here { .. } => true,
        };
        (!is_ready, Reverse(room.free_mib), room.name.as_str())
    }
}

pub(crate) async fn hold(tx: &Db, cluster: &Id) -> Result<()> {
    within_transaction(tx)?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD,
        [cluster.to_string().into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn choose(
    db: &Db,
    directory: &dyn NodeDirectory,
    demand: &Demand<'_>,
) -> Result<Choice> {
    let candidates = survey(db, directory, &demand.cluster, demand.node).await?;
    settle(candidates, demand)
}

pub(crate) async fn survey(
    db: &Db,
    directory: &dyn NodeDirectory,
    cluster: &Id,
    node: Option<Id>,
) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    for card in directory.nodes(db, cluster).await? {
        if node.is_none_or(|named| named == card.id) {
            candidates.push(Candidate {
                bridges: directory.bridges(db, &card.id).await?,
                rooms: directory.room(db, &card.id).await?,
                held: held(db, &card.id, card.seen_at).await?,
                card,
            });
        }
    }
    Ok(candidates)
}

pub(crate) fn settle(mut candidates: Vec<Candidate>, demand: &Demand<'_>) -> Result<Choice> {
    if let Some(node) = demand.node {
        candidates.retain(|one| one.card.id == node);
        if candidates.is_empty() {
            return Err(not_found().field("node"));
        }
    }
    if let Some(storage) = demand.storage {
        candidates.retain(|one| one.rooms.iter().any(|room| room.storage == storage));
        if candidates.is_empty() {
            return Err(not_found().field("storage"));
        }
    }
    Ok(told(among(&candidates, demand), demand))
}

fn told(choice: Choice, demand: &Demand<'_>) -> Choice {
    let Choice::Nowhere(unfit) = &choice else {
        return choice;
    };
    let Some(reason) = unfit.first().map(|one| one.reason) else {
        return choice;
    };
    let of_storage = unfit.iter().all(|one| one.reason == Reason::Storage);
    let field = match (demand.node, demand.storage) {
        (_, Some(_)) if of_storage => "storage",
        (Some(_), _) => "node",
        _ => return choice,
    };
    Choice::Refused { field, reason }
}

fn among(candidates: &[Candidate], demand: &Demand<'_>) -> Choice {
    let mut unfit = Vec::new();
    let mut fit = Vec::new();
    for one in candidates {
        match one.room_for(demand) {
            Ok(room) => fit.push((one, room)),
            Err(reason) => unfit.push(Unfit {
                node: one.card.id,
                name: one.card.name.clone(),
                reason,
            }),
        }
    }
    fit.into_iter()
        .min_by_key(|(one, _)| (Reverse(one.free_mib()), one.card.id))
        .map_or(Choice::Nowhere(unfit), |(one, room)| {
            Choice::Found(Place {
                node: one.card.id,
                storage: room.storage,
                storage_name: room.name.clone(),
                cpu_level: one.card.cpu_level.clone(),
            })
        })
}

async fn held(db: &Db, node: &Id, seen_at: Option<DateTime<Utc>>) -> Result<Held> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            HELD,
            [
                node.to_string().into(),
                OVERHEAD_MIB.into(),
                State::Creating.as_str().into(),
                State::Unknown.as_str().into(),
                seen_at.into(),
            ],
        ))
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
    Ok(Held {
        all_mib: row.try_get("", "held")?,
        unborn_mib: row.try_get("", "unborn")?,
    })
}

#[cfg(test)]
mod tests {
    use keel_vm_images::api::{Arch, CopyState, Family, Firmware, ImageCopy};
    use keel_vm_nodes::api::{LimitsCard, MemoryCard};

    use super::*;

    fn id(number: u8) -> Id {
        format!("{number:026}").parse().unwrap()
    }

    fn room(number: u8, name: &str, free_mib: i64) -> Room {
        Room {
            storage: id(number),
            name: name.to_owned(),
            total_mib: 100_000,
            free_mib,
            clones: true,
            prepared: true,
            filled: false,
        }
    }

    fn candidate(number: u8) -> Candidate {
        Candidate {
            card: NodeCard {
                id: id(number),
                cluster: id(1),
                name: format!("node-{number}"),
                boot_id: None,
                seen_at: None,
                cpu_level: "x86-64-v2".to_owned(),
                arch: Some("x86_64".to_owned()),
                threads: 8,
                memory: MemoryCard {
                    total_mib: 9000,
                    free_mib: 8000,
                    machines_mib: 8000,
                },
                limits: LimitsCard {
                    vcpus: 16,
                    memory_mib: 6000,
                    disk_mib: 50_000,
                },
                refusals: Vec::new(),
            },
            bridges: vec![BridgeCard {
                name: "br0".to_owned(),
                present: true,
                vlan_filtering: true,
                default_vlan: Some(1),
                untagged: false,
                vlans: vec!["120".parse().unwrap()],
            }],
            rooms: vec![room(1, "local", 50_000)],
            held: Held::default(),
        }
    }

    fn image(ready: &[(u8, u8)]) -> ImageRef {
        let copy = |(node, storage): &(u8, u8)| ImageCopy {
            node: id(*node),
            storage: id(*storage),
            state: CopyState::Ready,
            digest: None,
        };
        ImageRef {
            id: id(9),
            name: "base".to_owned(),
            family: Family::Debian,
            version: None,
            arch: Arch::X86_64,
            min_disk_mib: 1,
            login: "debian".to_owned(),
            firmware: Firmware::Uefi,
            copies: ready.iter().map(copy).collect(),
        }
    }

    fn demand(image: &ImageRef) -> Demand<'_> {
        Demand {
            cluster: id(1),
            vcpus: 8,
            memory_mib: 4000,
            disk_mib: 50_000,
            guest: Guest::New {
                bridge: "br0",
                vlan: Some(120),
                image,
            },
            node: None,
            storage: None,
        }
    }

    #[test]
    fn a_node_takes_what_fits_to_the_last_unit_and_names_the_first_rule_it_breaks() {
        type Change = fn(&mut Candidate, &mut Demand<'_>);
        let table: [(Option<Reason>, Change); 20] = [
            (None, |_, _| {}),
            (None, |one, _| one.held.all_mib = 8000 - 4128),
            (Some(Reason::Memory), |one, _| {
                one.held.all_mib = 8000 - 4127
            }),
            (None, |one, _| one.held.unborn_mib = 8000 - 4128),
            (Some(Reason::Memory), |one, _| {
                one.held.unborn_mib = 8000 - 4127;
            }),
            (None, |one, _| {
                one.card.memory.free_mib = 4228;
                one.held.unborn_mib = 100;
            }),
            (None, |one, _| one.card.memory.free_mib = 4128),
            (Some(Reason::Memory), |one, _| {
                one.card.memory.free_mib = 4127;
            }),
            (None, |_, asked| asked.memory_mib = 6000),
            (Some(Reason::Memory), |_, asked| asked.memory_mib = 6001),
            (Some(Reason::Memory), |_, asked| asked.memory_mib = i64::MAX),
            (Some(Reason::Vcpu), |_, asked| asked.vcpus = 9),
            (Some(Reason::Vcpu), |one, _| one.card.limits.vcpus = 7),
            (Some(Reason::Disk), |_, asked| asked.disk_mib = 50_001),
            (Some(Reason::Arch), |one, _| {
                one.card.arch = Some("aarch64".to_owned());
            }),
            (Some(Reason::Arch), |one, _| one.card.arch = None),
            (Some(Reason::Bridge), |one, _| {
                one.bridges[0].vlans = vec!["121".parse().unwrap()];
            }),
            (Some(Reason::Bridge), |one, _| {
                one.bridges[0].name = "br1".to_owned();
            }),
            (Some(Reason::Refuses(Refusal::Maintenance)), |one, _| {
                one.card.refusals = vec![Refusal::Maintenance];
            }),
            (Some(Reason::Storage), |one, _| {
                let shut: [fn(&mut Room); 3] = [
                    |room| room.prepared = false,
                    |room| room.clones = false,
                    |room| room.free_mib = 10_000,
                ];
                one.rooms = shut
                    .iter()
                    .map(|shut| {
                        let mut room = room(1, "local", 50_000);
                        shut(&mut room);
                        room
                    })
                    .collect();
            }),
        ];
        let image = image(&[]);
        for (row, (reason, change)) in table.into_iter().enumerate() {
            let mut one = candidate(1);
            let mut asked = demand(&image);
            change(&mut one, &mut asked);
            assert_eq!(one.room_for(&asked).err(), reason, "row {row}");
        }
    }

    #[test]
    fn a_machine_that_is_there_asks_only_for_what_it_gets_more_of() {
        type Change = fn(&mut Candidate, &mut Demand<'_>);
        let shut: Change = |one, asked| {
            one.rooms[0].prepared = false;
            asked.vcpus = 2;
        };
        let full: Change = |one, _| one.held.all_mib = 9000;
        let table: [(Option<Reason>, Change); 11] = [
            (None, |one, _| one.held.all_mib = 7000),
            (Some(Reason::Memory), |one, _| one.held.all_mib = 7001),
            (Some(Reason::Memory), full),
            (None, |one, asked| {
                one.held.all_mib = 9000;
                asked.memory_mib = 3000;
            }),
            (Some(Reason::Memory), |one, _| {
                one.card.limits.memory_mib = 3999
            }),
            (Some(Reason::Vcpu), |one, _| one.card.limits.vcpus = 7),
            (None, shut),
            (Some(Reason::Storage), |one, asked| {
                one.rooms[0].prepared = false;
                asked.disk_mib = 40_001;
            }),
            (Some(Reason::Disk), |_, asked| asked.disk_mib = 50_001),
            (Some(Reason::Storage), |one, _| one.rooms.clear()),
            (Some(Reason::Refuses(Refusal::Maintenance)), |one, _| {
                one.card.refusals = vec![Refusal::Maintenance];
            }),
        ];
        let image = image(&[]);
        for (row, (reason, change)) in table.into_iter().enumerate() {
            let mut one = candidate(1);
            let mut asked = Demand {
                disk_mib: 40_000,
                guest: Guest::Here {
                    memory_mib: 3000,
                    disk_mib: 40_000,
                },
                ..demand(&image)
            };
            change(&mut one, &mut asked);
            assert_eq!(one.room_for(&asked).err(), reason, "row {row}");
        }
    }

    #[test]
    fn the_node_with_more_free_memory_is_taken_and_of_equals_the_one_that_came_first() {
        let image = image(&[]);
        let chosen = |held: [i64; 3]| {
            let candidates: Vec<Candidate> = [3, 1, 2]
                .into_iter()
                .zip(held)
                .map(|(number, all_mib)| Candidate {
                    held: Held {
                        all_mib,
                        ..Held::default()
                    },
                    ..candidate(number)
                })
                .collect();
            among(&candidates, &demand(&image))
        };
        let on = |number| {
            Choice::Found(Place {
                node: id(number),
                storage: id(1),
                storage_name: "local".to_owned(),
                cpu_level: "x86-64-v2".to_owned(),
            })
        };
        assert_eq!(chosen([0, 0, 0]), on(1));
        assert_eq!(chosen([0, 1, 1]), on(3));
        assert_eq!(chosen([8000, 8000, 10]), on(2));
        let Choice::Nowhere(unfit) = chosen([8000, 8000, 8000]) else {
            panic!("no node has the memory");
        };
        let told: Vec<_> = unfit.iter().map(|one| (one.node, one.reason)).collect();
        let full = |number| (id(number), Reason::Memory);
        assert_eq!(told, [full(3), full(1), full(2)]);
    }

    #[test]
    fn a_storage_with_the_image_goes_first_then_the_freest_then_the_first_by_name() {
        let mut one = candidate(1);
        one.rooms = vec![
            room(3, "b", 60_000),
            room(2, "a", 60_000),
            room(4, "c", 50_000),
        ];
        let chosen = |image: &ImageRef, named: Option<Id>| {
            let asked = Demand {
                storage: named,
                ..demand(image)
            };
            one.room_for(&asked).map(|room| room.storage)
        };
        assert_eq!(chosen(&image(&[(1, 4)]), None), Ok(id(4)));
        assert_eq!(chosen(&image(&[(2, 4)]), None), Ok(id(2)));
        assert_eq!(chosen(&image(&[(1, 4)]), Some(id(3))), Ok(id(3)));
        assert_eq!(chosen(&image(&[]), Some(id(5))), Err(Reason::Storage));
    }

    #[test]
    fn a_storage_is_blamed_only_when_nothing_else_stands_in_the_way() {
        let image = image(&[]);
        let nowhere = |reasons: &[Reason]| {
            let unfit = reasons.iter().map(|reason| Unfit {
                node: id(1),
                name: "node-1".to_owned(),
                reason: *reason,
            });
            Choice::Nowhere(unfit.collect())
        };
        let named = |node: Option<Id>, storage: Option<Id>, reasons: &[Reason]| {
            let asked = Demand {
                node,
                storage,
                ..demand(&image)
            };
            match told(nowhere(reasons), &asked) {
                Choice::Refused { field, reason } => Some((field, reason)),
                choice => {
                    assert_eq!(choice, nowhere(reasons));
                    None
                }
            }
        };
        let (some, shut, full) = (Some(id(1)), Reason::Storage, Reason::Memory);
        assert_eq!(named(None, None, &[shut]), None);
        assert_eq!(named(None, some, &[shut, shut]), Some(("storage", shut)));
        assert_eq!(named(None, some, &[shut, full]), None);
        assert_eq!(named(some, None, &[shut]), Some(("node", shut)));
        assert_eq!(named(some, some, &[full]), Some(("node", full)));
        assert_eq!(named(some, some, &[shut]), Some(("storage", shut)));
    }
}
