use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter, TransactionTrait,
};
use keel::sdk::system::Texts;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_kube_client::{Client, Error, Name, Namespace, ReleaseEntry, Scope};
use keel_kube_clusters::api::{Clusters, Connected, Lanes, Snapshot, outside, snapshots};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::charts::{self, Charts, Key, Known, Latest, Misses};
use crate::release;
use crate::releases::STATUSES;

const JOB: &str = "kube.release.poll";
const POLLED: &str = "kube.release.polled";
const NOTE: &str = "kube.release.note.secrets";
const UNREAD_NOTE: &str = "kube.release.note.unread";
const EVERY_MINUTE: &str = "* * * * *";
const NOT_STARTED: &str = "kube.release.error.detached";
const UNOPENED: &str = "kube.cluster.error.timeout";
const MISSING: &str = "keel.error.service_missing";
const UNKNOWN: &str = "unknown";
const BATCH: usize = 500;
const PER_CLUSTER: Duration = Duration::from_secs(45);
const FLUX_WAIT: Duration = Duration::from_secs(10);
const FLUX_MOST: usize = 5000;
pub(crate) const FLUX: &str = "flux";

type Place = Option<String>;

#[derive(Default)]
pub(crate) struct Poller {
    attached: OnceLock<Arc<Attached>>,
    lanes: Lanes,
    troubles: Troubles,
}

struct Attached {
    clusters: Arc<dyn Clusters>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
    troubles: Troubles,
}

type Troubles = Arc<Mutex<BTreeMap<String, Trouble>>>;

#[derive(Clone, Default)]
pub(crate) struct Trouble {
    pub denied: bool,
    failed: BTreeSet<Place>,
    pub stale: bool,
    read: Option<Scope>,
    missed: Misses,
}

impl Trouble {
    pub(crate) fn has_read(&self, wanted: &Scope) -> bool {
        match (wanted, &self.read) {
            (Scope::Named(names), Some(read)) => names.iter().all(|name| read.covers(name)),
            (Scope::Named(names), None) => names.is_empty(),
            (Scope::All | Scope::Except(_), read) => read.is_some(),
        }
    }
}

enum Seen {
    Off,
    Silent,
    Listed(Box<Listing>),
}

#[derive(Default)]
struct Listing {
    found: Vec<ReleaseEntry>,
    complete: Vec<Place>,
    read: BTreeSet<Place>,
    failed: BTreeSet<Place>,
    stale: BTreeSet<Place>,
    answered: bool,
    refused: bool,
    charts: Charts,
    flux: Flux,
}

#[derive(Default)]
struct Flux {
    names: BTreeSet<Key>,
    is_complete: bool,
}

impl Flux {
    fn manager(&self, key: &Key, old: Option<&release::Model>) -> Option<String> {
        if self.names.contains(key) {
            Some(FLUX.to_owned())
        } else if self.is_complete {
            None
        } else {
            old.and_then(|old| old.managed_by.clone())
        }
    }
}

impl Listing {
    fn reach(&self, reading: Option<Scope>, before: Option<Scope>) -> Option<Scope> {
        if self.read.contains(&None) {
            return reading;
        }
        let is_forgiven =
            |place: &Place| self.failed.contains(place) && !self.stale.contains(place);
        if self.failed.contains(&None) {
            return before.filter(|_| is_forgiven(&None));
        }
        let named = |place: &Place| Namespace::parse(place.as_deref()?).ok();
        let kept = self.failed.iter().filter(|place| is_forgiven(place));
        let kept = kept
            .filter_map(named)
            .filter(|name| before.as_ref().is_some_and(|before| before.covers(name)));
        Some(Scope::Named(
            self.read.iter().filter_map(named).chain(kept).collect(),
        ))
    }
}

impl Poller {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Arc::new(Attached {
            clusters: ctx.require::<dyn Clusters>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
            troubles: Arc::clone(&self.troubles),
        }));
        Ok(())
    }

    pub(crate) async fn stop(&self) {
        self.lanes.stop().await;
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_MINUTE, move |run| {
            let poller = Arc::clone(&self);
            async move { poller.start(run).await }
        })
    }

    fn attached(&self) -> Result<&Arc<Attached>> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }

    async fn start(&self, run: JobRun) -> Result<()> {
        let attached = self.attached()?;
        if !attached.components.shown(JOB) {
            return Ok(());
        }
        let db = run.db();
        let mut taken = snapshots(&db).await?;
        let known = attached.clusters.connected(&db).await?;
        self.troubles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, _| known.iter().any(|cluster| cluster.id == *id));
        for cluster in known {
            let Some(snapshot) = taken.remove(&cluster.id) else {
                continue;
            };
            let (attached, run, id) = (Arc::clone(attached), run.clone(), cluster.id.clone());
            self.lanes.start(&id, async move {
                if let Err(error) = attached.refresh(&run, &cluster, &snapshot).await {
                    tracing::warn!(cluster = cluster.id, error = %error, "the releases of a cluster were not polled; the former rows stay");
                }
            });
        }
        Ok(())
    }

    pub(crate) fn trouble(&self, id: &str) -> Trouble {
        trouble(&self.troubles, id)
    }

    pub(crate) async fn notes(
        &self,
        db: &Db,
        chosen: Option<&str>,
        wanted: impl Fn(&Connected) -> Option<Scope> + Send,
        texts: &dyn Texts,
        lang: &str,
    ) -> Result<Vec<String>> {
        let mut denied = Vec::new();
        let mut unread = Vec::new();
        for cluster in self.attached()?.clusters.connected(db).await? {
            if chosen.is_some_and(|chosen| chosen != cluster.id) {
                continue;
            }
            let trouble = self.trouble(&cluster.id);
            if cluster.secrets.is_none() || trouble.denied {
                denied.push(cluster.name);
            } else if trouble.stale
                || wanted(&cluster).is_some_and(|wanted| !trouble.has_read(&wanted))
            {
                unread.push(cluster.name);
            }
        }
        Ok([(NOTE, denied), (UNREAD_NOTE, unread)]
            .into_iter()
            .filter(|(_, names)| !names.is_empty())
            .map(|(key, names)| {
                texts
                    .text(lang, key, &json!({ "clusters": names.join(", ") }))
                    .unwrap_or_else(|| key.to_owned())
            })
            .collect())
    }
}

fn trouble(troubles: &Troubles, id: &str) -> Trouble {
    troubles
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .cloned()
        .unwrap_or_default()
}

impl Attached {
    async fn refresh(&self, run: &JobRun, cluster: &Connected, snapshot: &Snapshot) -> Result<()> {
        let db = run.db();
        let before = trouble(&self.troubles, &cluster.id);
        let mut seen = self.read(&db, cluster, &before.missed).await?;
        let mut after = Trouble {
            denied: before.denied,
            missed: before.missed.clone(),
            ..Trouble::default()
        };
        if let Seen::Listed(listing) = &mut seen {
            let reading = snapshot.reading();
            listing.found.retain(|entry| {
                Namespace::parse(&entry.namespace)
                    .ok()
                    .zip(reading.as_ref())
                    .is_some_and(|(home, reading)| reading.covers(&home))
            });
            listing.stale = listing
                .failed
                .intersection(&before.failed)
                .cloned()
                .collect();
            after.failed = listing.failed.clone();
            after.stale = !listing.stale.is_empty();
            after.missed = mem::take(&mut listing.charts.missed);
            after.read = listing.reach(reading, before.read.clone());
            if listing.answered || listing.refused {
                after.denied = listing.refused;
            }
        }
        let now = self.clock.now();
        let Some(changed) = write(&db, &cluster.id, snapshot, seen, now).await? else {
            return Ok(());
        };
        let noted =
            (before.denied, before.stale, &before.read) != (after.denied, after.stale, &after.read);
        self.troubles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster.id.clone(), after);
        if changed || noted {
            run.invoke(POLLED, json!({})).await?;
        }
        Ok(())
    }

    async fn read(&self, db: &Db, cluster: &Connected, missed: &Misses) -> Result<Seen> {
        let Some(scope) = &cluster.secrets else {
            return Ok(Seen::Off);
        };
        if !cluster.reachable {
            return Ok(Seen::Silent);
        }
        let known = Known {
            rows: rows(db, &cluster.id).await?,
            missed: missed.clone(),
            now: self.clock.now(),
        };
        let listing = self.list(db, cluster, scope, &known).await;
        Ok(Seen::Listed(Box::new(listing)))
    }

    async fn list(&self, db: &Db, connected: &Connected, wanted: &Scope, known: &Known) -> Listing {
        let cluster = connected.id.as_str();
        let scope = if connected.at_once {
            &Scope::All
        } else {
            wanted
        };
        let places: Vec<Option<&Namespace>> = match scope {
            Scope::All | Scope::Except(_) => vec![None],
            Scope::Named(namespaces) => namespaces.iter().map(Some).collect(),
        };
        let named =
            |place: Option<&Namespace>| place.map(|namespace| namespace.as_str().to_owned());
        let mut listing = Listing::default();
        let until = Instant::now() + PER_CLUSTER;
        let opened = timeout_at(until, self.clusters.open(db, cluster))
            .await
            .map_err(|_| KeelError::unavailable(UNOPENED))
            .and_then(|opened| opened);
        let client = match opened {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!(cluster, error = %error, "a cluster was not opened");
                listing.failed = places.into_iter().map(named).collect();
                return listing;
            }
        };
        for place in places {
            let asked = place.map_or_else(
                || scope.clone(),
                |namespace| Scope::Named(BTreeSet::from([namespace.clone()])),
            );
            let listed = timeout_at(until, client.releases(&asked))
                .await
                .unwrap_or(Err(Error::Timeout { sent: true }));
            match listed {
                Ok(entries) => {
                    listing.answered = true;
                    listing.found.extend(entries);
                    listing.read.insert(named(place));
                    listing.complete.push(named(place));
                }
                Err(error) if matches!(error.cause(), Error::Forbidden { .. }) => {
                    listing.refused = true;
                    listing.complete.push(named(place));
                }
                Err(error) => {
                    tracing::warn!(cluster, error = %error, "a list of releases was not read");
                    listing.failed.insert(named(place));
                }
            }
        }
        listing.found.retain(|entry| {
            Namespace::parse(&entry.namespace).is_ok_and(|home| wanted.covers(&home))
        });
        if !listing.found.is_empty() {
            listing.flux = flux(&client, connected, until).await;
        }
        let (wanted, missed) = known.wanted(&latest(&listing.found));
        listing.charts = charts::read(&client, cluster, wanted, missed, until).await;
        listing
    }
}

async fn flux(client: &Client, cluster: &Connected, until: Instant) -> Flux {
    let Some(scope) = &cluster.flux else {
        return Flux {
            names: BTreeSet::new(),
            is_complete: true,
        };
    };
    let until = until.min(Instant::now() + FLUX_WAIT);
    let read = timeout_at(until, client.flux_releases(scope, FLUX_MOST))
        .await
        .unwrap_or(Err(Error::Timeout { sent: true }));
    match read {
        Ok(found) => Flux {
            names: found
                .releases
                .into_iter()
                .map(|release| (release.namespace, release.name))
                .collect(),
            is_complete: *scope == Scope::All && !found.cut,
        },
        Err(error) => {
            if !matches!(error.cause(), Error::Forbidden { .. }) {
                tracing::warn!(cluster = cluster.id, error = %error, "it was not read which releases Flux manages");
            }
            Flux::default()
        }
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
    let hidden = snapshot
        .reading()
        .and_then(|scope| outside(&scope, release::Column::Namespace));
    let outside = match hidden {
        Some(hidden) => {
            let deleted = release::Entity::delete_many()
                .filter(release::Column::ClusterId.eq(cluster))
                .filter(hidden)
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
        Seen::Listed(listing) => store(&tx, cluster, &listing, now).await?,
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

fn covers<'a>(mut places: impl Iterator<Item = &'a Place>, row: &release::Model) -> bool {
    places.any(|namespace| {
        namespace
            .as_ref()
            .is_none_or(|namespace| *namespace == row.namespace)
    })
}

async fn rows<C: ConnectionTrait>(db: &C, cluster: &str) -> Result<BTreeMap<Key, release::Model>> {
    Ok(release::Entity::find()
        .filter(release::Column::ClusterId.eq(cluster))
        .all(db)
        .await?
        .into_iter()
        .map(|row| ((row.namespace.clone(), row.name.clone()), row))
        .collect())
}

fn latest(found: &[ReleaseEntry]) -> Latest<'_> {
    let mut latest = Latest::new();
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
    latest
}

async fn store<C: ConnectionTrait>(
    tx: &C,
    cluster: &str,
    listing: &Listing,
    now: DateTime<Utc>,
) -> Result<bool> {
    let latest = latest(&listing.found);
    let mut stored = rows(tx, cluster).await?;
    let mut changed = false;
    let mut rows: Vec<release::ActiveModel> = Vec::with_capacity(latest.len());
    for ((namespace, name), entry) in latest {
        let key = (namespace.to_owned(), name.to_owned());
        let old = stored.remove(&key);
        let (chart, chart_version, app_version) = match listing.charts.read.get(&key) {
            Some(read) => (
                read.name.clone(),
                read.version.clone(),
                read.app_version.clone(),
            ),
            None => old
                .as_ref()
                .filter(|old| charts::is_of(old, entry))
                .map(|old| {
                    (
                        old.chart.clone(),
                        old.chart_version.clone(),
                        old.app_version.clone(),
                    )
                })
                .unwrap_or_default(),
        };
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
            chart,
            chart_version,
            app_version,
            revision: entry.revision,
            status: status.to_owned(),
            managed_by: listing.flux.manager(&key, old.as_ref()),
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
                    release::Column::Chart,
                    release::Column::ChartVersion,
                    release::Column::AppVersion,
                    release::Column::Revision,
                    release::Column::Status,
                    release::Column::ManagedBy,
                    release::Column::ChangedAt,
                    release::Column::SeenAt,
                ])
                .to_owned(),
            )
            .exec_without_returning(tx)
            .await?;
    }
    let (gone, kept): (Vec<_>, Vec<_>) = stored
        .into_values()
        .partition(|row| covers(listing.complete.iter(), row));
    let stale: Vec<String> = kept
        .into_iter()
        .filter(|row| row.status != UNKNOWN && covers(listing.stale.iter(), row))
        .map(|row| row.id)
        .collect();
    changed |= !gone.is_empty() || !stale.is_empty();
    for batch in gone.chunks(BATCH) {
        release::Entity::delete_many()
            .filter(release::Column::Id.is_in(batch.iter().map(|row| row.id.as_str())))
            .exec(tx)
            .await?;
    }
    for batch in stale.chunks(BATCH) {
        release::Entity::update_many()
            .col_expr(release::Column::Status, Expr::value(UNKNOWN))
            .filter(release::Column::Id.is_in(batch.iter().map(String::as_str)))
            .exec(tx)
            .await?;
    }
    Ok(changed)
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
