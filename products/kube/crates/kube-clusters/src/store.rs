use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait,
    QueryFilter, QuerySelect, Set, TransactionTrait,
};

use crate::poll::{Failure, Reading};
use crate::{cluster, workload};

const UNKNOWN: &str = "unknown";
const FAILED: &str = "failed";
const BATCH: usize = 500;
const MISSING: &str = "keel.error.service_missing";

#[derive(Default)]
pub(crate) struct Changed {
    pub cluster: bool,
    pub workloads: bool,
}

pub(crate) async fn write(
    db: &Db,
    polled: &cluster::Model,
    outcome: std::result::Result<Reading, Failure>,
    now: DateTime<Utc>,
) -> Result<Changed> {
    let tx = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?
        .begin()
        .await?;
    let Some(before) = cluster::Entity::find_by_id(polled.id.as_str())
        .lock_exclusive()
        .one(&tx)
        .await?
    else {
        return Ok(Changed::default());
    };
    if !same_access(polled, &before) {
        return Ok(Changed::default());
    }
    let mut after = before.clone();
    let workloads = match outcome {
        Ok(reading) => {
            let workloads = store_workloads(&tx, &before.id, &reading, now).await?;
            after.state = "connected".to_owned();
            after.error = None;
            after.seen_at = Some(now);
            after.version = Some(reading.version);
            if let Some(nodes) = reading.nodes {
                after.nodes = Some(nodes.total);
                after.nodes_ready = Some(nodes.ready);
                after.cpu_total = nodes.cpu;
                after.memory_total = nodes.memory;
            }
            after.cpu_used = reading.usage.as_ref().map(|usage| usage.cpu);
            after.memory_used = reading.usage.as_ref().map(|usage| usage.memory);
            workloads
        }
        Err(failure) => {
            let second = before.error.is_some();
            after.error = Some(failure.error);
            if second {
                after.state = failure.state.to_owned();
                forget_statuses(&tx, &before.id).await?
            } else {
                false
            }
        }
    };
    after.problems = problems(&tx, &after).await?;
    let changed = Changed {
        cluster: shown(&before) != shown(&after),
        workloads,
    };
    if after != before {
        let mut row: cluster::ActiveModel = before.into_active_model();
        row.state = Set(after.state);
        row.error = Set(after.error);
        row.version = Set(after.version);
        row.nodes = Set(after.nodes);
        row.nodes_ready = Set(after.nodes_ready);
        row.cpu_total = Set(after.cpu_total);
        row.cpu_used = Set(after.cpu_used);
        row.memory_total = Set(after.memory_total);
        row.memory_used = Set(after.memory_used);
        row.problems = Set(after.problems);
        row.seen_at = Set(after.seen_at);
        row.update(&tx).await?;
    }
    tx.commit().await?;
    Ok(changed)
}

fn same_access(polled: &cluster::Model, stored: &cluster::Model) -> bool {
    polled.server == stored.server
        && polled.authority == stored.authority
        && polled.credential_sealed == stored.credential_sealed
        && polled.access == stored.access
        && polled.namespaces == stored.namespaces
}

#[derive(PartialEq)]
struct Shown<'a> {
    state: &'a str,
    version: Option<&'a str>,
    nodes: Option<i32>,
    nodes_ready: Option<i32>,
    cpu: Option<i64>,
    memory: Option<i64>,
    problems: i32,
}

fn shown(row: &cluster::Model) -> Shown<'_> {
    Shown {
        state: &row.state,
        version: row.version.as_deref(),
        nodes: row.nodes,
        nodes_ready: row.nodes_ready,
        cpu: percent(row.cpu_used.map(f64::from), row.cpu_total.map(f64::from)),
        memory: percent(
            row.memory_used.map(|bytes| bytes as f64),
            row.memory_total.map(|bytes| bytes as f64),
        ),
        problems: row.problems,
    }
}

fn percent(used: Option<f64>, total: Option<f64>) -> Option<i64> {
    let (used, total) = (used?, total?);
    (total > 0.0).then(|| (used / total * 100.0).round() as i64)
}

async fn problems<C: ConnectionTrait>(tx: &C, row: &cluster::Model) -> Result<i32> {
    let failed = workload::Entity::find()
        .filter(workload::Column::ClusterId.eq(row.id.as_str()))
        .filter(workload::Column::Status.eq(FAILED))
        .count(tx)
        .await?;
    let unready = row
        .nodes
        .zip(row.nodes_ready)
        .map_or(0, |(total, ready)| total.saturating_sub(ready));
    Ok(i32::try_from(failed)
        .unwrap_or(i32::MAX)
        .saturating_add(unready))
}

async fn forget_statuses<C: ConnectionTrait>(tx: &C, cluster: &str) -> Result<bool> {
    let updated = workload::Entity::update_many()
        .col_expr(workload::Column::Status, Expr::value(UNKNOWN))
        .filter(workload::Column::ClusterId.eq(cluster))
        .filter(workload::Column::Status.ne(UNKNOWN))
        .exec(tx)
        .await?;
    Ok(updated.rows_affected > 0)
}

async fn store_workloads<C: ConnectionTrait>(
    tx: &C,
    cluster: &str,
    reading: &Reading,
    now: DateTime<Utc>,
) -> Result<bool> {
    let mut stored: BTreeMap<(String, String, String), workload::Model> = workload::Entity::find()
        .filter(workload::Column::ClusterId.eq(cluster))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| {
            (
                (row.namespace.clone(), row.kind.clone(), row.name.clone()),
                row,
            )
        })
        .collect();
    let found: BTreeMap<_, _> = reading
        .workloads
        .iter()
        .map(|found| {
            (
                (
                    found.namespace.clone(),
                    found.kind.to_owned(),
                    found.name.clone(),
                ),
                found,
            )
        })
        .collect();
    let mut changed = false;
    let mut rows: Vec<workload::ActiveModel> = Vec::with_capacity(found.len());
    for (key, found) in found {
        let old = stored.remove(&key);
        let unmarked = found.manager.is_none() && !reading.applications_read;
        let (manager, manager_name) = match &old {
            Some(old) if unmarked => (old.manager.clone(), old.manager_name.clone()),
            _ => (found.manager.map(str::to_owned), found.manager_name.clone()),
        };
        let row = workload::Model {
            id: old
                .as_ref()
                .map_or_else(|| Id::generate().to_string(), |old| old.id.clone()),
            cluster_id: cluster.to_owned(),
            namespace: key.0,
            kind: key.1,
            name: key.2,
            uid: found.uid.clone(),
            ready: found.ready,
            wanted: found.wanted,
            status: found.status.to_owned(),
            image: found.images.first().cloned().unwrap_or_default(),
            images: json!(found.images),
            manager,
            manager_name,
            image_updater: found.image_updater,
            system: found.system,
            changed_at: found.changed_at,
            seen_at: now,
        };
        changed |= old.is_none_or(|old| {
            let seen_at = old.seen_at;
            old != workload::Model {
                seen_at,
                ..row.clone()
            }
        });
        rows.push(row.into_active_model());
    }
    let mut rows = rows.into_iter();
    loop {
        let batch: Vec<workload::ActiveModel> = rows.by_ref().take(BATCH).collect();
        if batch.is_empty() {
            break;
        }
        workload::Entity::insert_many(batch)
            .on_conflict(
                OnConflict::columns([
                    workload::Column::ClusterId,
                    workload::Column::Namespace,
                    workload::Column::Kind,
                    workload::Column::Name,
                ])
                .update_columns([
                    workload::Column::Uid,
                    workload::Column::Ready,
                    workload::Column::Wanted,
                    workload::Column::Status,
                    workload::Column::Image,
                    workload::Column::Images,
                    workload::Column::Manager,
                    workload::Column::ManagerName,
                    workload::Column::ImageUpdater,
                    workload::Column::System,
                    workload::Column::ChangedAt,
                    workload::Column::SeenAt,
                ])
                .to_owned(),
            )
            .exec_without_returning(tx)
            .await?;
    }
    let (gone, unread): (Vec<_>, Vec<_>) = stored.into_values().partition(|row| {
        reading.complete.iter().any(|(kind, namespace)| {
            *kind == row.kind
                && namespace
                    .as_ref()
                    .is_none_or(|namespace| *namespace == row.namespace)
        })
    });
    let unread: Vec<String> = unread
        .into_iter()
        .filter(|row| row.status != UNKNOWN)
        .map(|row| row.id)
        .collect();
    changed |= !gone.is_empty() || !unread.is_empty();
    for batch in gone.chunks(BATCH) {
        workload::Entity::delete_many()
            .filter(workload::Column::Id.is_in(batch.iter().map(|row| row.id.as_str())))
            .exec(tx)
            .await?;
    }
    for batch in unread.chunks(BATCH) {
        workload::Entity::update_many()
            .col_expr(workload::Column::Status, Expr::value(UNKNOWN))
            .filter(workload::Column::Id.is_in(batch.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    Ok(changed)
}
