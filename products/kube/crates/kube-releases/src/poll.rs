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
use keel_kube_clusters::snapshot::{self, Snapshot};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::release;
use crate::releases::STATUSES;

const JOB: &str = "kube.release.poll";
const POLLED: &str = "kube.release.polled";
const NOTE: &str = "kube.release.note.secrets";
const EVERY_MINUTE: &str = "* * * * *";
const NOT_STARTED: &str = "kube.release.error.detached";
const UNOPENED: &str = "kube.cluster.error.timeout";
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

enum Seen {
    Off,
    Silent,
    Listed {
        found: Vec<ReleaseEntry>,
        complete: Vec<Place>,
    },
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
        let mut snapshots = snapshot::all(&db).await?;
        let known = attached.clusters.connected(&db).await?;
        self.denied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id| known.iter().any(|cluster| cluster.id == *id));
        let visits: Vec<_> = known
            .into_iter()
            .filter_map(|cluster| {
                let snapshot = snapshots.remove(&cluster.id)?;
                Some(self.visit(attached, run, cluster, snapshot))
            })
            .collect();
        stream::iter(visits)
            .buffer_unordered(AT_ONCE)
            .collect::<Vec<()>>()
            .await;
        Ok(())
    }

    async fn visit(&self, attached: &Attached, run: &JobRun, cluster: Connected, seen: Snapshot) {
        if let Err(error) = self.refresh(attached, run, &cluster, &seen).await {
            tracing::warn!(cluster = cluster.id, error = %error, "the releases of a cluster were not polled; the former rows stay");
        }
    }

    async fn refresh(
        &self,
        attached: &Attached,
        run: &JobRun,
        cluster: &Connected,
        snapshot: &Snapshot,
    ) -> Result<()> {
        let db = run.db();
        let (seen, denied) = attached.read(&db, cluster).await;
        let now = attached.clock.now();
        let Some(changed) = write(&db, &cluster.id, snapshot, seen, now).await? else {
            return Ok(());
        };
        let noted = denied.is_some_and(|denied| self.note(&cluster.id, denied));
        if changed || noted {
            run.invoke(POLLED, json!({})).await?;
        }
        Ok(())
    }

    fn note(&self, id: &str, denied: bool) -> bool {
        let mut noted = self.denied.lock().unwrap_or_else(PoisonError::into_inner);
        if denied {
            noted.insert(id.to_owned())
        } else {
            noted.remove(id)
        }
    }

    fn is_denied(&self, id: &str) -> bool {
        self.denied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }
}

impl Attached {
    async fn read(&self, db: &Db, cluster: &Connected) -> (Seen, Option<bool>) {
        let Some(scope) = &cluster.secrets else {
            return (Seen::Off, None);
        };
        if !cluster.reachable {
            return (Seen::Silent, None);
        }
        let mut found = Vec::new();
        let mut complete = Vec::new();
        let until = Instant::now() + PER_CLUSTER;
        let opened = timeout_at(until, self.clusters.open(db, &cluster.id))
            .await
            .map_err(|_| KeelError::unavailable(UNOPENED))
            .and_then(|opened| opened);
        let client = match opened {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!(cluster = cluster.id, error = %error, "a cluster was not opened");
                return (Seen::Listed { found, complete }, None);
            }
        };
        let places: Vec<Option<&Namespace>> = match scope {
            Scope::All => vec![None],
            Scope::Named(namespaces) => namespaces.iter().map(Some).collect(),
        };
        let mut answered = false;
        let mut refused = false;
        for place in places {
            let asked = place.map_or(Scope::All, |namespace| {
                Scope::Named(BTreeSet::from([namespace.clone()]))
            });
            let listed = timeout_at(until, client.releases(&asked))
                .await
                .unwrap_or(Err(Error::Timeout { sent: true }));
            let place = place.map(|namespace| namespace.as_str().to_owned());
            match listed {
                Ok(entries) => {
                    answered = true;
                    found.extend(entries);
                    complete.push(place);
                }
                Err(error) if matches!(error.cause(), Error::Forbidden { .. }) => {
                    refused = true;
                    complete.push(place);
                }
                Err(error) => {
                    tracing::warn!(cluster = cluster.id, error = %error, "a list of releases was not read");
                }
            }
        }
        let denied = (refused || answered).then_some(refused);
        (Seen::Listed { found, complete }, denied)
    }
}

async fn write(
    db: &Db,
    cluster: &str,
    snapshot: &Snapshot,
    seen: Seen,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    let tx = db
        .connection()
        .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?
        .begin()
        .await?;
    if !snapshot.holds(&tx).await? {
        return Ok(None);
    }
    let outside = match snapshot.namespaces() {
        Some(names) => {
            let deleted = release::Entity::delete_many()
                .filter(release::Column::ClusterId.eq(cluster))
                .filter(
                    release::Column::Namespace.is_not_in(names.iter().map(|name| name.as_str())),
                )
                .exec(&tx)
                .await?;
            deleted.rows_affected > 0
        }
        None => false,
    };
    let inside = match seen {
        Seen::Off => {
            let deleted = release::Entity::delete_many()
                .filter(release::Column::ClusterId.eq(cluster))
                .exec(&tx)
                .await?;
            deleted.rows_affected > 0
        }
        Seen::Silent => forget_statuses(&tx, cluster).await?,
        Seen::Listed { found, complete } => store(&tx, cluster, &found, &complete, now).await?,
    };
    tx.commit().await?;
    Ok(Some(outside || inside))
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

async fn store<C: ConnectionTrait>(
    tx: &C,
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
    let mut stored: BTreeMap<(String, String), release::Model> = release::Entity::find()
        .filter(release::Column::ClusterId.eq(cluster))
        .all(tx)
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
            .exec_without_returning(tx)
            .await?;
    }
    let gone: Vec<release::Model> = stored
        .into_values()
        .filter(|row| {
            complete.iter().any(|namespace| {
                namespace
                    .as_ref()
                    .is_none_or(|namespace| *namespace == row.namespace)
            })
        })
        .collect();
    changed |= !gone.is_empty();
    for batch in gone.chunks(BATCH) {
        release::Entity::delete_many()
            .filter(release::Column::Id.is_in(batch.iter().map(|row| row.id.as_str())))
            .exec(tx)
            .await?;
    }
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
