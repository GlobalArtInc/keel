use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, TransactionTrait,
};
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::{Error, Name, Namespace, ReleaseEntry, Scope};
use keel_kube_clusters::api::{Clusters, Connected};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::release;
use crate::releases::STATUSES;

const JOB: &str = "kube.release.poll";
const POLLED: &str = "kube.release.polled";
const NOTE: &str = "kube.release.note.secrets";
const EVERY_MINUTE: &str = "* * * * *";
const NOT_STARTED: &str = "kube.release.error.detached";
const MISSING: &str = "keel.error.service_missing";
const UNKNOWN: &str = "unknown";
const AT_ONCE: usize = 8;
const BATCH: usize = 500;
const PER_CLUSTER: Duration = Duration::from_secs(45);

type Place = Option<String>;

#[derive(Default)]
pub(crate) struct Poller {
    attached: OnceLock<Attached>,
    denied: Mutex<BTreeSet<String>>,
}

struct Attached {
    clusters: Arc<dyn Clusters>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
}

struct Visit {
    changed: bool,
    denied: Option<bool>,
}

impl Poller {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            clusters: ctx.require::<dyn Clusters>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
        });
        Ok(())
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_MINUTE, move |run| {
            let poller = Arc::clone(&self);
            async move { poller.run(&run).await }
        })
    }

    async fn run(&self, run: &JobRun) -> Result<()> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        if !attached.components.shown(JOB) {
            return Ok(());
        }
        let db = run.db();
        let known = attached.clusters.connected(&db).await?;
        let ids: BTreeSet<String> = known.iter().map(|cluster| cluster.id.clone()).collect();
        let visits: Vec<_> = known
            .into_iter()
            .map(|cluster| attached.visit(&db, cluster))
            .collect();
        let visited: Vec<(String, Result<Visit>)> = stream::iter(visits)
            .buffer_unordered(AT_ONCE)
            .collect()
            .await;
        if self.remember(&ids, visited) {
            run.invoke(POLLED, json!({})).await?;
        }
        Ok(())
    }

    fn remember(&self, known: &BTreeSet<String>, visited: Vec<(String, Result<Visit>)>) -> bool {
        let mut denied = self.denied.lock().unwrap_or_else(PoisonError::into_inner);
        denied.retain(|id| known.contains(id));
        let mut changed = false;
        for (id, visit) in visited {
            match visit {
                Ok(visit) => {
                    changed |= visit.changed;
                    changed |= match visit.denied {
                        Some(true) => denied.insert(id),
                        Some(false) => denied.remove(&id),
                        None => false,
                    };
                }
                Err(error) => {
                    tracing::warn!(cluster = id, error = %error, "the releases of a cluster were not read; the former rows stay");
                }
            }
        }
        changed
    }

    fn is_denied(&self, id: &str) -> bool {
        self.denied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }
}

impl Attached {
    async fn visit(&self, db: &Db, cluster: Connected) -> (String, Result<Visit>) {
        let visit = self.read(db, &cluster).await;
        (cluster.id, visit)
    }

    async fn read(&self, db: &Db, cluster: &Connected) -> Result<Visit> {
        if !cluster.reachable {
            return Ok(Visit {
                changed: forget_statuses(db, &cluster.id).await?,
                denied: None,
            });
        }
        let Some(scope) = &cluster.secrets else {
            let deleted = release::Entity::delete_many()
                .filter(release::Column::ClusterId.eq(cluster.id.as_str()))
                .exec(db)
                .await?;
            return Ok(Visit {
                changed: deleted.rows_affected > 0,
                denied: None,
            });
        };
        let client = self.clusters.open(db, &cluster.id).await?;
        let until = Instant::now() + PER_CLUSTER;
        let places: Vec<Option<&Namespace>> = match scope {
            Scope::All => vec![None],
            Scope::Named(namespaces) => namespaces.iter().map(Some).collect(),
        };
        let mut found = Vec::new();
        let mut complete = Vec::new();
        let mut denied = false;
        for place in places {
            let asked = place.map_or(Scope::All, |namespace| {
                Scope::Named(BTreeSet::from([namespace.clone()]))
            });
            let listed = timeout_at(until, client.releases(&asked))
                .await
                .unwrap_or(Err(Error::Timeout { sent: true }));
            match listed {
                Ok(entries) => {
                    found.extend(entries);
                    complete.push(place.map(|namespace| namespace.as_str().to_owned()));
                }
                Err(error) => {
                    denied |= matches!(error, Error::Forbidden { .. });
                    tracing::warn!(cluster = cluster.id, error = %error, "a list of releases was not read");
                }
            }
        }
        Ok(Visit {
            changed: store(db, &cluster.id, &found, &complete, self.clock.now()).await?,
            denied: Some(denied),
        })
    }
}

async fn forget_statuses<C: ConnectionTrait>(db: &C, cluster: &str) -> Result<bool> {
    let updated = release::Entity::update_many()
        .col_expr(release::Column::Status, Expr::value(UNKNOWN))
        .filter(release::Column::ClusterId.eq(cluster))
        .filter(release::Column::Status.ne(UNKNOWN))
        .exec(db)
        .await?;
    Ok(updated.rows_affected > 0)
}

async fn store(
    db: &Db,
    cluster: &str,
    found: &[ReleaseEntry],
    complete: &[Place],
    now: DateTime<Utc>,
) -> Result<bool> {
    let mut latest: BTreeMap<(&str, &str), &ReleaseEntry> = BTreeMap::new();
    for entry in found.iter().filter(|entry| {
        Namespace::parse(&entry.namespace).is_ok() && Name::parse(&entry.name).is_ok()
    }) {
        let kept = latest
            .entry((entry.namespace.as_str(), entry.name.as_str()))
            .or_insert(entry);
        if entry.revision > kept.revision {
            *kept = entry;
        }
    }
    let tx = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?
        .begin()
        .await?;
    let mut stored: BTreeMap<(String, String), release::Model> = release::Entity::find()
        .filter(release::Column::ClusterId.eq(cluster))
        .all(&tx)
        .await?
        .into_iter()
        .map(|row| ((row.namespace.clone(), row.name.clone()), row))
        .collect();
    let mut changed = false;
    let mut rows: Vec<release::ActiveModel> = Vec::with_capacity(latest.len());
    for ((namespace, name), entry) in latest {
        let old = stored.remove(&(namespace.to_owned(), name.to_owned()));
        let status = STATUSES
            .iter()
            .map(|(status, _)| *status)
            .find(|status| *status == entry.status)
            .unwrap_or(UNKNOWN);
        let row = release::Model {
            id: old
                .as_ref()
                .map_or_else(|| Id::generate().to_string(), |old| old.id.clone()),
            cluster_id: cluster.to_owned(),
            namespace: namespace.to_owned(),
            name: name.to_owned(),
            chart: old
                .as_ref()
                .map(|old| old.chart.clone())
                .unwrap_or_default(),
            chart_version: old
                .as_ref()
                .map(|old| old.chart_version.clone())
                .unwrap_or_default(),
            app_version: old.as_ref().and_then(|old| old.app_version.clone()),
            revision: entry.revision,
            status: status.to_owned(),
            changed_at: entry.created_at,
            seen_at: now,
        };
        changed |= old.is_none_or(|old| {
            let seen_at = old.seen_at;
            old != release::Model {
                seen_at,
                ..row.clone()
            }
        });
        rows.push(row.into_active_model());
    }
    let mut rows = rows.into_iter();
    loop {
        let batch: Vec<release::ActiveModel> = rows.by_ref().take(BATCH).collect();
        if batch.is_empty() {
            break;
        }
        release::Entity::insert_many(batch)
            .on_conflict(
                OnConflict::columns([
                    release::Column::ClusterId,
                    release::Column::Namespace,
                    release::Column::Name,
                ])
                .update_columns([
                    release::Column::Revision,
                    release::Column::Status,
                    release::Column::ChangedAt,
                    release::Column::SeenAt,
                ])
                .to_owned(),
            )
            .exec_without_returning(&tx)
            .await?;
    }
    let (gone, unread): (Vec<_>, Vec<_>) = stored.into_values().partition(|row| {
        complete.iter().any(|namespace| {
            namespace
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
        release::Entity::delete_many()
            .filter(release::Column::Id.is_in(batch.iter().map(|row| row.id.as_str())))
            .exec(&tx)
            .await?;
    }
    for batch in unread.chunks(BATCH) {
        release::Entity::update_many()
            .col_expr(release::Column::Status, Expr::value(UNKNOWN))
            .filter(release::Column::Id.is_in(batch.iter().map(String::as_str)))
            .exec(&tx)
            .await?;
    }
    tx.commit().await?;
    Ok(changed)
}

pub(crate) async fn unread_note(call: &Call<ListQuery>) -> Result<Option<String>> {
    let clusters = call.require::<dyn Clusters>()?;
    let poller = call.require::<Poller>()?;
    let names: Vec<String> = clusters
        .connected(call.db())
        .await?
        .into_iter()
        .filter(|cluster| cluster.secrets.is_none() || poller.is_denied(&cluster.id))
        .map(|cluster| cluster.name)
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    let texts = call.require::<dyn Texts>()?;
    Ok(Some(
        texts
            .text(
                call.principal().lang.as_str(),
                NOTE,
                &json!({ "clusters": names.join(", ") }),
            )
            .unwrap_or_else(|| NOTE.to_owned()),
    ))
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ReleasePolled")]
struct Polled {}

pub(crate) fn polled() -> FunctionDef {
    function::<Polled, Polled>(POLLED)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Polled>| async move {
            call.emit(POLLED, &json!({}))?;
            Ok(Polled {})
        })
}
