use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::Texts;
use keel_kube_client::{Kind as WorkloadKind, Namespace, Object};

use crate::namespace_list::state;
use crate::object_facts::{FactView, status_of, text};
use crate::object_place::{Gate, ObjectAddress};
use crate::workload_page::covers;
use crate::{snapshot, workload};

pub(crate) const NAMESPACE: &str = "namespace";
const WORKLOADS: &str = "kube.namespace.fact.workloads";
const UNKNOWN: &str = "—";

pub(crate) async fn facts(
    db: &Db,
    gate: &Gate,
    address: &ObjectAddress,
    object: &Object,
    texts: &dyn Texts,
    lang: &str,
) -> Result<Vec<FactView>> {
    let phase = text(status_of(object), "/phase").and_then(state);
    let mut facts: Vec<FactView> = phase
        .map(|state| {
            let key = format!("kube.namespace.status.{state}");
            let state = texts.text(lang, &key, &json!({})).unwrap_or(key);
            FactView::new("kube.namespace.fact.status", state)
        })
        .into_iter()
        .collect();
    let row = gate.row();
    let counted = snapshot::counted(row, gate.reading()?);
    let is_counted = counted
        .zip(Namespace::parse(address.name.as_str()).ok())
        .is_some_and(|(scope, own)| covers(&scope, &own));
    if !is_counted {
        facts.push(FactView::new(WORKLOADS, UNKNOWN.to_owned()));
        return Ok(facts);
    }
    let counted: Vec<(String, i64)> = workload::Entity::find()
        .select_only()
        .column(workload::Column::Kind)
        .column_as(workload::Column::Id.count(), "count")
        .filter(workload::Column::ClusterId.eq(row.id.as_str()))
        .filter(workload::Column::Namespace.eq(address.name.as_str()))
        .group_by(workload::Column::Kind)
        .into_tuple()
        .all(db)
        .await?;
    let total: i64 = counted.iter().map(|(_, count)| count).sum();
    facts.push(FactView::new(WORKLOADS, total.to_string()));
    let kinds = WorkloadKind::ALL.into_iter().filter_map(|kind| {
        let (_, count) = counted.iter().find(|(own, _)| own == kind.as_str())?;
        Some(FactView::new(fact(kind), count.to_string()))
    });
    facts.extend(kinds);
    Ok(facts)
}

fn fact(kind: WorkloadKind) -> &'static str {
    match kind {
        WorkloadKind::Deployment => "kube.namespace.fact.deployments",
        WorkloadKind::StatefulSet => "kube.namespace.fact.stateful_sets",
        WorkloadKind::DaemonSet => "kube.namespace.fact.daemon_sets",
        WorkloadKind::Job => "kube.namespace.fact.jobs",
        WorkloadKind::CronJob => "kube.namespace.fact.cron_jobs",
    }
}
