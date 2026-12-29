use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::{DbBackend, EntityTrait, FromQueryResult, QueryOrder, Statement};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::answer::{Facts, needed_libvirt};
use crate::api::{CLOSED_PERCENT, RETURN_PERCENT, used_percent};
use crate::node::{self, STATE_UNREACHABLE};

const SOURCE: &str = "vm.node.health";
const UNREACHABLE: &str = "vm.node.unreachable";
const HYPERVISOR: &str = "vm.node.hypervisor";
const ISOLATION: &str = "vm.node.isolation";
const SPACE: &str = "vm.node.storage.space";
const FULL: &str = "vm.node.storage.full";
const CLONES: &str = "vm.node.storage.clones";
const MISSING: &str = "vm.node.storage.missing";
const NO_KVM: &str = "vm.node.error.no_kvm";

const OFFERS: &str = "SELECT node.id AS node_id, storage.id AS storage_id, storage.name AS storage, \
         state.total_mib, state.free_mib, state.clones, state.low, state.filled \
     FROM vm_node node \
     JOIN vm_node_storage storage ON storage.cluster_id = node.cluster_id \
     LEFT JOIN vm_node_storage_state state ON state.storage_id = storage.id AND state.node_id = node.id \
     ORDER BY node.id, storage.id";

#[derive(FromQueryResult)]
struct Offer {
    node_id: String,
    storage_id: String,
    storage: String,
    total_mib: Option<i64>,
    free_mib: Option<i64>,
    clones: Option<bool>,
    low: Option<bool>,
    filled: Option<bool>,
}

pub(crate) fn source() -> ProblemSource {
    ProblemSource::new(SOURCE, |db| async move { found(&db).await })
}

async fn found(db: &Db) -> Result<Vec<Raise>> {
    let nodes = node::Entity::find()
        .order_by_asc(node::Column::Id)
        .all(db)
        .await?;
    let offers = Offer::find_by_statement(Statement::from_string(DbBackend::Postgres, OFFERS))
        .all(db)
        .await?;
    let mut raises = Vec::new();
    for node in &nodes {
        let of_this = offers.iter().filter(|offer| offer.node_id == node.id);
        raises.extend(of_node(node, node.facts()?.as_ref(), of_this)?);
    }
    Ok(raises)
}

fn of_node<'a>(
    node: &node::Model,
    facts: Option<&Facts>,
    offers: impl Iterator<Item = &'a Offer>,
) -> Result<Vec<Raise>> {
    let name = node.name.as_str();
    let critical = |key, params| Raise::new(key, &node.id, Severity::Critical).params(params);
    let mut raises = Vec::new();
    if node.state == STATE_UNREACHABLE {
        raises.push(critical(
            UNREACHABLE,
            json!({ "name": name, "error": node.error, "detail": node.detail() }),
        )?);
    }
    let Some(facts) = facts else {
        return Ok(raises);
    };
    let fault = facts.hypervisor_fault();
    if let Some(error) = fault.or((!facts.kvm).then_some(NO_KVM)) {
        raises.push(critical(
            HYPERVISOR,
            json!({
                "name": name,
                "error": error,
                "libvirt": facts.libvirt(),
                "needed": needed_libvirt(),
            }),
        )?);
    }
    if !facts.isolated {
        raises.push(critical(ISOLATION, json!({ "name": name }))?);
    }
    for offer in offers {
        raises.extend(of_storage(node, offer)?);
    }
    Ok(raises)
}

fn of_storage(node: &node::Model, offer: &Offer) -> Result<Vec<Raise>> {
    let subject = format!("{}/{}", offer.storage_id, node.id);
    let raise = |key, severity, params| Raise::new(key, &subject, severity).params(params);
    let named = json!({ "name": node.name, "storage": offer.storage });
    let (Some(total_mib), Some(free_mib)) = (offer.total_mib, offer.free_mib) else {
        return Ok(vec![raise(MISSING, Severity::Critical, named)?]);
    };
    let space = json!({
        "name": node.name,
        "storage": offer.storage,
        "percent": used_percent(total_mib, free_mib),
        "reopens": CLOSED_PERCENT - RETURN_PERCENT,
    });
    let mut raises = Vec::new();
    if offer.filled == Some(true) {
        raises.push(raise(FULL, Severity::Critical, space)?);
    } else if offer.low == Some(true) {
        raises.push(raise(SPACE, Severity::Warning, space)?);
    }
    if offer.clones == Some(false) {
        raises.push(raise(CLONES, Severity::Warning, named)?);
    }
    Ok(raises)
}
