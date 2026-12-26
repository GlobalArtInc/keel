use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, EntityTrait, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
};
use keel::sdk::system::{AdvisoryLock, Caller, CallerOptions, ContextExt, SecretCipher};
use keel::sdk::tokio::sync::Notify;
use keel::sdk::tokio::task::spawn_blocking;
use keel_kube_charts::index::{self, Index, LeftOut};
use keel_registry::{Fetched, Login, Repository};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt, owner};

use crate::address::{Address, RepositoryKind};
use crate::api::{ChartFiles, Network};
use crate::entity::{chart, repository};
use crate::keep::login_of;
use crate::reason;

pub(crate) const REFRESHED: &str = "kube.chart.refreshed";
const JOB: &str = "kube.chart.refresh";
const EVERY_HOUR: &str = "0 * * * *";
const LONGEST_PAUSE: TimeDelta = TimeDelta::hours(6);
const PAUSES: [(i32, TimeDelta); 3] = [
    (1, TimeDelta::hours(1)),
    (2, TimeDelta::hours(2)),
    (3, TimeDelta::hours(4)),
];
const SLACK: TimeDelta = TimeDelta::minutes(30);
const LOCK_KEY: i64 = i64::from_be_bytes(*b"keelchrt");
const READY: &str = "ready";
const FAILED: &str = "error";
const MISSING: &str = "keel.error.service_missing";
const BATCH: usize = 200;

#[derive(Default)]
pub(crate) struct Reader {
    attached: OnceLock<Attached>,
    called: Notify,
}

struct Attached {
    db: Db,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
    cipher: Arc<dyn SecretCipher>,
    lock: Arc<dyn AdvisoryLock>,
    caller: Arc<dyn Caller>,
    files: Arc<dyn ChartFiles>,
}

enum Outcome {
    Same,
    Read { etag: Option<String>, index: Index },
    Failed(&'static str),
}

impl Reader {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let files = ctx
            .require::<dyn ChartFiles>()
            .unwrap_or_else(|_| Arc::new(Network));
        let _ = self.attached.set(Attached {
            db: ctx.db(),
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
            cipher: ctx.require::<dyn SecretCipher>()?,
            lock: ctx.require::<dyn AdvisoryLock>()?,
            caller: ctx.require::<dyn Caller>()?,
            files,
        });
        self.wake();
        Ok(())
    }

    pub(crate) fn wake(&self) {
        self.called.notify_one();
    }

    pub(crate) async fn run(self: Arc<Self>) {
        let Some(attached) = self.attached.get() else {
            tracing::error!(
                "the reader of the chart repositories was started before it was attached"
            );
            return;
        };
        loop {
            self.called.notified().await;
            if let Err(error) = attached.drain().await {
                tracing::warn!(error = %error, "the queue of the chart repositories was left; the next hour takes it up");
            }
        }
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_HOUR, move |run| {
            let reader = Arc::clone(&self);
            async move { reader.queue(run).await }
        })
    }

    async fn queue(&self, run: JobRun) -> Result<()> {
        let now = run.scheduled_at();
        repository::Entity::update_many()
            .col_expr(repository::Column::QueuedAt, Expr::value(now))
            .filter(repository::Column::QueuedAt.is_null())
            .filter(is_due(now))
            .exec(&run.db())
            .await?;
        self.wake();
        Ok(())
    }
}

impl Attached {
    async fn drain(&self) -> Result<()> {
        if self.next().await?.is_none() {
            return Ok(());
        }
        let _held = self.lock.take(LOCK_KEY).await?;
        while let Some(row) = self.next().await? {
            let outcome = self.read(&row).await;
            let stored = match self.store(&row, outcome).await {
                Ok(stored) => stored,
                Err(error) => {
                    tracing::error!(repository = row.id, error = %error, "what was read of a chart repository was not saved");
                    self.store(&row, Outcome::Failed(reason::UNSAVED)).await?
                }
            };
            if stored {
                self.announce().await;
            }
        }
        Ok(())
    }

    async fn next(&self) -> Result<Option<repository::Model>> {
        if !self.components.shown(JOB) {
            return Ok(None);
        }
        Ok(repository::Entity::find()
            .filter(repository::Column::QueuedAt.is_not_null())
            .order_by_asc(repository::Column::QueuedAt)
            .order_by_asc(repository::Column::Id)
            .limit(1)
            .one(&self.db)
            .await?)
    }

    async fn read(&self, row: &repository::Model) -> Outcome {
        let kind = RepositoryKind::of(&row.kind);
        let Some(address) = Address::parse(&row.url)
            .ok()
            .filter(|address| Some(address.kind()) == kind)
        else {
            return Outcome::Failed(reason::ADDRESS);
        };
        let Some(login) = login_of(self.cipher.as_ref(), row) else {
            return Outcome::Failed(reason::SEALED);
        };
        match &address {
            Address::Index(_) => self.listed(row, &address.door(), login.as_ref()).await,
            Address::Oci(repository) => self.tagged(row, repository, login.as_ref()).await,
        }
    }

    async fn tagged(
        &self,
        row: &repository::Model,
        repository: &Repository,
        login: Option<&Login>,
    ) -> Outcome {
        let tags = match self.files.tags(repository, login).await {
            Ok(tags) => tags,
            Err(fault) => return Outcome::Failed(reason::of_registry(fault)),
        };
        let Some(newest) = index::newest(&tags) else {
            return Outcome::Failed(reason::NO_VERSIONS);
        };
        let config = match self.files.config(repository, newest, login).await {
            Ok(Some(config)) => config,
            Ok(None) => return Outcome::Failed(reason::NOT_CHART),
            Err(fault) => return Outcome::Failed(reason::of_registry(fault)),
        };
        match index::of_tags(&tags, &config) {
            Ok(index) => Outcome::Read { etag: None, index },
            Err(error) => {
                tracing::warn!(repository = row.id, error = %error, "a chart in a registry was not understood");
                Outcome::Failed(reason::of_index(error))
            }
        }
    }

    async fn listed(&self, row: &repository::Model, url: &str, login: Option<&Login>) -> Outcome {
        let fetched = self.files.file(url, row.etag.as_deref(), login).await;
        let (etag, body) = match fetched {
            Ok(Fetched::NotModified) => return Outcome::Same,
            Ok(Fetched::File { etag, body }) => (etag, body),
            Err(fault) => return Outcome::Failed(reason::of_file(fault)),
        };
        let parsed = spawn_blocking(move || index::unpack(body).and_then(index::read)).await;
        match parsed {
            Ok(Ok(index)) => {
                if index.unusable != LeftOut::default() {
                    tracing::info!(
                        repository = row.id,
                        charts = index.unusable.charts,
                        versions = index.unusable.versions,
                        "a chart repository names charts and versions that cannot be used"
                    );
                }
                Outcome::Read { etag, index }
            }
            Ok(Err(error)) => {
                tracing::warn!(repository = row.id, error = %error, "the index of a chart repository was not understood");
                Outcome::Failed(reason::of_index(error))
            }
            Err(_) => {
                tracing::error!(repository = row.id, "the reading of an index broke off");
                Outcome::Failed(reason::NOT_INDEX)
            }
        }
    }

    async fn store(&self, asked: &repository::Model, outcome: Outcome) -> Result<bool> {
        let tx = self
            .db
            .connection()
            .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?
            .begin()
            .await?;
        let current = repository::Entity::find_by_id(asked.id.as_str())
            .lock_exclusive()
            .one(&tx)
            .await?;
        let Some(current) = current.filter(|current| is_as_asked(current, asked)) else {
            return Ok(false);
        };
        let now = self.clock.now();
        let is_asked_again = current.queued_at != asked.queued_at;
        let failures = match outcome {
            Outcome::Failed(_) => current.failures.saturating_add(1),
            Outcome::Same | Outcome::Read { .. } => 0,
        };
        let mut row = current.into_active_model();
        if !is_asked_again {
            row.queued_at = Set(None);
        }
        row.tried_at = Set(Some(now));
        row.failures = Set(failures);
        match outcome {
            Outcome::Failed(code) => {
                tracing::warn!(
                    repository = asked.id,
                    code,
                    "a chart repository was not read; its former charts stay"
                );
                row.state = Set(FAILED.to_owned());
                row.error = Set(Some(code.to_owned()));
            }
            Outcome::Same => {
                row.state = Set(READY.to_owned());
                row.error = Set(None);
                row.read_at = Set(Some(now));
            }
            Outcome::Read { etag, index } => {
                row.state = Set(READY.to_owned());
                row.error = Set(None);
                row.read_at = Set(Some(now));
                row.etag = Set(etag);
                row.is_cut = Set(index.over_limit != LeftOut::default());
                row.charts = Set(i32::try_from(index.charts.len()).unwrap_or(i32::MAX));
                replace(&tx, &asked.id, index).await?;
            }
        }
        row.update(&tx).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn announce(&self) {
        let told = self
            .caller
            .call(owner(), REFRESHED, json!({}), CallerOptions::default())
            .await;
        if let Err(error) = told {
            tracing::warn!(error = %error, "the open lists were not told of the new charts");
        }
    }
}

fn is_due(now: DateTime<Utc>) -> Condition {
    let tried_before = |pause: TimeDelta| repository::Column::TriedAt.lte(now - pause + SLACK);
    PAUSES.into_iter().fold(
        Condition::any()
            .add(repository::Column::TriedAt.is_null())
            .add(tried_before(LONGEST_PAUSE)),
        |due, (failures, pause)| {
            due.add(
                Condition::all()
                    .add(repository::Column::Failures.eq(failures))
                    .add(tried_before(pause)),
            )
        },
    )
}

fn is_as_asked(current: &repository::Model, asked: &repository::Model) -> bool {
    current.url == asked.url
        && current.login == asked.login
        && current.password_sealed == asked.password_sealed
        && current.etag == asked.etag
}

async fn replace<C: ConnectionTrait>(tx: &C, repository: &str, index: Index) -> Result<()> {
    let names: Vec<&str> = index
        .charts
        .iter()
        .map(|chart| chart.name.as_str())
        .collect();
    chart::Entity::delete_many()
        .filter(chart::Column::RepositoryId.eq(repository))
        .filter(chart::Column::Name.is_not_in(names))
        .exec(tx)
        .await?;
    let mut rows = index
        .charts
        .into_iter()
        .map(|chart| row_of(repository, chart));
    loop {
        let batch: Vec<chart::ActiveModel> = rows.by_ref().take(BATCH).collect();
        if batch.is_empty() {
            return Ok(());
        }
        chart::Entity::insert_many(batch)
            .on_conflict(
                OnConflict::columns([chart::Column::RepositoryId, chart::Column::Name])
                    .update_columns([
                        chart::Column::Version,
                        chart::Column::AppVersion,
                        chart::Column::Description,
                        chart::Column::Home,
                        chart::Column::KubeVersion,
                        chart::Column::Deprecated,
                        chart::Column::Versions,
                        chart::Column::VersionsCut,
                        chart::Column::ChangedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(tx)
            .await?;
    }
}

fn row_of(repository: &str, chart: index::Chart) -> chart::ActiveModel {
    let changed_at: Option<DateTime<Utc>> = chart
        .versions
        .iter()
        .find(|kept| kept.version == chart.version)
        .and_then(|kept| kept.created_at);
    let versions = chart
        .versions
        .into_iter()
        .map(|kept| {
            json!({
                "version": kept.version,
                "appVersion": kept.app_version,
                "createdAt": kept.created_at,
            })
        })
        .collect();
    chart::Model {
        id: Id::generate().to_string(),
        repository_id: repository.to_owned(),
        name: chart.name,
        version: chart.version,
        app_version: chart.app_version,
        description: chart.description,
        home: chart.home,
        kube_version: chart.kube_version,
        deprecated: chart.deprecated,
        versions,
        versions_cut: chart.versions_cut,
        changed_at,
    }
    .into_active_model()
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ChartsRefreshed")]
struct Refreshed {}

pub(crate) fn refreshed() -> FunctionDef {
    function::<Refreshed, Refreshed>(REFRESHED)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Refreshed>| async move {
            call.emit(REFRESHED, &json!({}))?;
            Ok(Refreshed {})
        })
}
