use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, PaginatorTrait,
    QueryFilter, Set, TransactionTrait,
};

use crate::access::Granted;
use crate::load::{self, Shares};
use crate::poll::{Failure, Reading};
use crate::{cluster, snapshot, workload};

const UNKNOWN: &str = "unknown";
const FAILED: &str = "failed";
const CONNECTED: &str = "connected";
const BATCH: usize = 500;
const MISSING: &str = "keel.error.service_missing";

pub(crate) struct Changed {
    pub cluster: bool,
    pub workloads: bool,
}

impl Changed {
    pub(crate) fn any(&self) -> bool {
        self.cluster || self.workloads
    }

    pub(crate) fn told(&self) -> Value {
        json!({ "cluster": self.cluster, "workloads": self.workloads })
    }
}

pub(crate) async fn write(
    db: &Db,
    polled: &cluster::Model,
    outcome: std::result::Result<Reading, Failure>,
    now: DateTime<Utc>,
) -> Result<Option<Changed>> {
    let tx = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?
        .begin()
        .await?;
    let Some(before) = snapshot::locked(&tx, polled).await? else {
        return Ok(None);
    };
    let removed = forget_outside(&tx, &before).await?;
    let mut after = before.clone();
    let stored = match outcome {
        Ok(reading) => {
            let stored = store_workloads(&tx, &before.id, &reading, now).await?;
            after.state = CONNECTED.to_owned();
            after.error = None;
            after.workloads_read = snapshot::workloads_read(&reading.complete);
            after.seen_at = Some(now);
            after.version = Some(reading.version);
            let nodes = reading.nodes.as_ref();
            let usage = reading.usage.as_ref().filter(|_| nodes.is_some());
            after.nodes = nodes.map(|nodes| nodes.total);
            after.nodes_ready = nodes.map(|nodes| nodes.ready);
            after.cpu_total = nodes.and_then(|nodes| nodes.cpu);
            after.memory_total = nodes.and_then(|nodes| nodes.memory);
            after.cpu_used = usage.map(|usage| usage.cpu);
            after.memory_used = usage.map(|usage| usage.memory);
            if let Some(counted) = &reading.namespaces {
                after.namespaces_total = counted.total;
                after.namespaces_read = counted.read;
            }
            if let Some(kinds) = &reading.kinds {
                after.kinds = Some(json!(kinds));
            }
            load::record(&tx, &before.id, Shares::of(&after), now).await?;
            stored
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
    if after.state != CONNECTED {
        after.cpu_used = None;
        after.memory_used = None;
    }
    load::forget_old(&tx, &before.id, now).await?;
    after.problems = problems(&tx, &after).await?;
    let changed = Changed {
        cluster: shown(&before) != shown(&after),
        workloads: removed || stored,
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
        row.kinds = Set(after.kinds);
        row.workloads_read = Set(after.workloads_read);
        row.namespaces_total = Set(after.namespaces_total);
        row.namespaces_read = Set(after.namespaces_read);
        row.seen_at = Set(after.seen_at);
        row.update(&tx).await?;
    }
    tx.commit().await?;
    Ok(Some(changed))
}

pub(crate) async fn narrowed<C: ConnectionTrait>(
    tx: &C,
    row: cluster::Model,
) -> Result<cluster::Model> {
    if !forget_outside(tx, &row).await? {
        return Ok(row);
    }
    let left = problems(tx, &row).await?;
    let mut row = row.into_active_model();
    row.problems = Set(left);
    Ok(row.update(tx).await?)
}

async fn forget_outside<C: ConnectionTrait>(tx: &C, row: &cluster::Model) -> Result<bool> {
    let Ok(granted) = Granted::stored(row) else {
        return Ok(false);
    };
    let Some(outside) = snapshot::outside(&granted.reading(), workload::Column::Namespace) else {
        return Ok(false);
    };
    let deleted = workload::Entity::delete_many()
        .filter(workload::Column::ClusterId.eq(row.id.as_str()))
        .filter(outside)
        .exec(tx)
        .await?;
    Ok(deleted.rows_affected > 0)
}

#[derive(PartialEq)]
struct Shown<'a> {
    state: &'a str,
    version: Option<&'a str>,
    nodes: Option<i32>,
    nodes_ready: Option<i32>,
    problems: i32,
    kinds: Option<&'a Value>,
    workloads_read: Option<&'a Value>,
    namespaces_total: Option<i32>,
    namespaces_read: Option<i32>,
}

fn shown(row: &cluster::Model) -> Shown<'_> {
    Shown {
        state: &row.state,
        version: row.version.as_deref(),
        nodes: row.nodes,
        nodes_ready: row.nodes_ready,
        problems: row.problems,
        kinds: row.kinds.as_ref(),
        workloads_read: row.workloads_read.as_ref(),
        namespaces_total: row.namespaces_total,
        namespaces_read: row.namespaces_read,
    }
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
        let status = match &old {
            Some(old) if found.pods_unread && old.status == FAILED => FAILED,
            _ => found.status,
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
            status: status.to_owned(),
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
