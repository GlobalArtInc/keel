use std::collections::{HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::api::{BridgeCard, LimitsCard, MemoryCard, NodeCard, NodeDirectory, Refusal, Room};
use crate::node::{STATE_ONLINE, STATE_UNREACHABLE, parsed};
use crate::{cluster, node, storage, storage_state};

pub(crate) struct StoredNodes;

#[async_trait]
impl NodeDirectory for StoredNodes {
    async fn node(&self, db: &Db, node: &Id) -> Result<Option<NodeCard>> {
        let Some(node) = node::Entity::find_by_id(node.to_string()).one(db).await? else {
            return Ok(None);
        };
        cluster::Entity::find_by_id(node.cluster_id.as_str())
            .one(db)
            .await?
            .map(|cluster| card(&node, &cluster))
            .transpose()
    }

    async fn nodes(&self, db: &Db, cluster: &Id) -> Result<Vec<NodeCard>> {
        let Some(cluster) = cluster::Entity::find_by_id(cluster.to_string())
            .one(db)
            .await?
        else {
            return Ok(Vec::new());
        };
        node::Entity::find()
            .filter(node::Column::ClusterId.eq(cluster.id.as_str()))
            .order_by_asc(node::Column::Id)
            .all(db)
            .await?
            .iter()
            .map(|node| card(node, &cluster))
            .collect()
    }

    async fn room(&self, db: &Db, node: &Id) -> Result<Vec<Room>> {
        let node = found(db, node).await?;
        let named: HashSet<String> = node
            .facts()?
            .into_iter()
            .flat_map(|facts| facts.storages)
            .map(|storage| storage.name)
            .collect();
        let mut storages: HashMap<String, storage::Model> = storage::Entity::find()
            .filter(storage::Column::ClusterId.eq(node.cluster_id))
            .all(db)
            .await?
            .into_iter()
            .map(|storage| (storage.id.clone(), storage))
            .collect();
        let mut rooms = storage_state::Entity::find()
            .filter(storage_state::Column::NodeId.eq(node.id))
            .all(db)
            .await?
            .into_iter()
            .filter_map(|state| Some((storages.remove(&state.storage_id)?, state)))
            .map(|(storage, state)| {
                Ok(Room {
                    storage: parsed(&storage.id, "id", &storage.id)?,
                    name: storage.name,
                    total_mib: state.total_mib,
                    free_mib: state.free_mib,
                    clones: state.clones,
                    prepared: state.prepared,
                    filled: state.filled || storage.deleting,
                })
            })
            .collect::<Result<Vec<Room>>>()?;
        for storage in storages.into_values() {
            if named.contains(&storage.name) {
                rooms.push(away(storage)?);
            }
        }
        rooms.sort_by(|one, other| one.name.cmp(&other.name));
        Ok(rooms)
    }

    async fn bridges(&self, db: &Db, node: &Id) -> Result<Vec<BridgeCard>> {
        let node = found(db, node).await?;
        let Some(facts) = node.facts()? else {
            return Ok(Vec::new());
        };
        facts
            .bridges
            .into_iter()
            .map(|bridge| {
                let vlans = bridge
                    .vlans
                    .iter()
                    .map(|range| range.parse())
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|error| node::unreadable(&node.id, "vlans").source(error))?;
                Ok(BridgeCard {
                    name: bridge.name,
                    present: bridge.present,
                    vlan_filtering: bridge.vlan_filtering,
                    default_vlan: bridge.default_vlan,
                    untagged: bridge.untagged,
                    vlans,
                })
            })
            .collect()
    }

    async fn is_being_deleted(&self, db: &Db, storage: &Id) -> Result<bool> {
        let storage = storage::Entity::find_by_id(storage.to_string())
            .one(db)
            .await?;
        Ok(storage.is_some_and(|storage| storage.deleting))
    }
}

fn away(storage: storage::Model) -> Result<Room> {
    Ok(Room {
        storage: parsed(&storage.id, "id", &storage.id)?,
        name: storage.name,
        total_mib: 0,
        free_mib: 0,
        clones: false,
        prepared: false,
        filled: false,
    })
}

async fn found(db: &Db, node: &Id) -> Result<node::Model> {
    node::Entity::find_by_id(node.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

pub(crate) fn card(node: &node::Model, cluster: &cluster::Model) -> Result<NodeCard> {
    let facts = node.facts()?;
    let total_mib = facts.as_ref().map_or(0, |facts| facts.memory_mib);
    let mut refusals = Vec::new();
    match (node.state.as_str(), &facts) {
        (STATE_ONLINE, Some(_)) => {}
        (STATE_UNREACHABLE, _) => refusals.push(Refusal::Unreachable),
        _ => refusals.push(Refusal::Unknown),
    }
    if node.maintenance {
        refusals.push(Refusal::Maintenance);
    }
    if let Some(facts) = &facts {
        let broken = [
            (facts.hypervisor_fault().is_some(), Refusal::Hypervisor),
            (!facts.kvm, Refusal::Virtualization),
            (!facts.isolated, Refusal::Isolation),
        ];
        refusals.extend(
            broken
                .into_iter()
                .filter_map(|(broken, refusal)| broken.then_some(refusal)),
        );
    }
    Ok(NodeCard {
        id: parsed(&node.id, "id", &node.id)?,
        cluster: parsed(&node.id, "cluster", &node.cluster_id)?,
        name: node.name.clone(),
        boot_id: node.boot_id.clone(),
        seen_at: node.seen_at,
        cpu_level: cluster.cpu_level.clone(),
        arch: facts.as_ref().map(|facts| facts.arch.clone()),
        threads: facts.as_ref().map_or(0, |facts| facts.threads),
        memory: MemoryCard {
            total_mib,
            free_mib: node.measured()?.memory_free_mib,
            machines_mib: total_mib.saturating_sub(cluster.reserve_memory_mib).max(0),
        },
        limits: facts.map_or_else(LimitsCard::default, |facts| LimitsCard {
            vcpus: facts.limits.vcpus,
            memory_mib: facts.limits.memory_mib,
            disk_mib: facts.limits.disk_mib,
        }),
        refusals,
    })
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::DateTime;

    use super::*;
    use crate::node::STATE_UNKNOWN;

    const MAIN: &str = "00000000000000000000000001";

    fn node(state: &str, probe: Value) -> node::Model {
        node::Model {
            id: MAIN.to_owned(),
            cluster_id: MAIN.to_owned(),
            name: "node-1".to_owned(),
            state: state.to_owned(),
            maintenance: false,
            boot_id: None,
            probe: (!probe.is_null()).then_some(probe),
            measured: Some(json!({ "memoryFreeMib": 900, "storages": {} })),
            answered: 1,
            failures: 0,
            error: None,
            error_detail: None,
            seen_at: None,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    fn cluster() -> cluster::Model {
        cluster::Model {
            id: MAIN.to_owned(),
            name: "main".to_owned(),
            cpu_level: "x86-64-v2".to_owned(),
            reserve_memory_mib: 1024,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    fn facts(changes: Value) -> Value {
        let mut facts = json!({
            "kernel": "6.12.0", "arch": "x86_64", "threads": 16, "memoryMib": 1000,
            "kvm": true, "isolated": true,
            "hypervisor": { "libvirt": "12.9.0", "qemu": "11.1.4" }, "hypervisorError": null,
            "storages": [], "bridges": [],
            "limits": { "vcpus": 64, "memoryMib": 1, "diskMib": 1 },
        });
        for (field, value) in changes.as_object().unwrap() {
            facts[field] = value.clone();
        }
        facts
    }

    #[test]
    fn a_node_takes_machines_only_while_nothing_speaks_against_it() {
        let refusals = |state: &str, probe: Value| {
            let card = card(&node(state, probe), &cluster()).unwrap();
            assert_eq!(card.takes_machines(), card.refusals.is_empty());
            card.refusals
        };
        assert_eq!(refusals(STATE_ONLINE, facts(json!({}))), []);
        assert_eq!(refusals(STATE_UNKNOWN, Value::Null), [Refusal::Unknown]);
        let old = json!({ "hypervisor": { "libvirt": "11.3.0", "qemu": "10.0.8" } });
        assert_eq!(refusals(STATE_ONLINE, facts(old)), [Refusal::Hypervisor]);
        let broken = json!({ "kvm": false, "isolated": false, "hypervisor": null });
        assert_eq!(
            refusals(STATE_UNREACHABLE, facts(broken)),
            [
                Refusal::Unreachable,
                Refusal::Hypervisor,
                Refusal::Virtualization,
                Refusal::Isolation
            ]
        );
    }

    #[test]
    fn the_memory_kept_for_the_node_never_leaves_machines_less_than_nothing() {
        let card = card(&node(STATE_ONLINE, facts(json!({}))), &cluster()).unwrap();
        assert_eq!(card.memory.total_mib, 1000);
        assert_eq!(card.memory.free_mib, 900);
        assert_eq!(card.memory.machines_mib, 0);
    }
}
