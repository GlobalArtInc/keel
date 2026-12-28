use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_host::api::{Origin, SoftwarePresence};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::component::{MARIADB, engine_off};
use crate::host::{Effects, Errand, begin, commit};
use crate::server::{self, STATE_CONNECTED, VIA_AGENT};
use crate::servers::{Keeper, LocalRow};
use crate::survey::{self, bounded};
use crate::{PRODUCT, database, lifecycle, login, servers, unassigned, undumped};

pub(crate) const JOB: &str = "hosting_database.sizes";
const EVERY: &str = "0 * * * *";
pub(crate) const SIZES_WAIT: Duration = Duration::from_secs(15);
const NOT_STARTED: &str = "hosting.database.error.detached";

#[derive(Default)]
pub(crate) struct Sizes {
    attached: OnceLock<Attached>,
}

struct Attached {
    effects: Effects,
    keeper: Keeper,
    clock: Arc<dyn Clock>,
    parts: Arc<dyn Components>,
}

impl Sizes {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let effects = Effects::at_start(ctx)?;
        let _ = self.attached.set(Attached {
            keeper: Keeper::at_start(ctx, Arc::clone(&effects.ways))?,
            effects,
            clock: ctx.require::<dyn Clock>()?,
            parts: ctx.require::<dyn Components>()?,
        });
        Ok(())
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY, move |run| {
            let sizes = Arc::clone(&self);
            async move { sizes.run(&run).await }
        })
    }

    async fn run(&self, run: &JobRun) -> Result<()> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let db = run.db();
        if let Err(unread) = lifecycle::catch_up(&attached.effects, &db, attached.clock.now()).await
        {
            tracing::error!(
                error = %unread,
                "the accounts of the database users could not be compared with their states"
            );
        }
        let ids: Vec<String> = server::Entity::find()
            .order_by_asc(server::Column::Id)
            .all(&db)
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        for id in ids {
            if let Err(failure) = attached.visit(run, &id).await {
                tracing::warn!(server = id, error = %failure, "the hourly job did not finish a database server; the former figures stay");
            }
        }
        Ok(())
    }
}

impl Attached {
    async fn visit(&self, run: &JobRun, id: &str) -> Result<()> {
        let db = run.db();
        let Some(row) = server::Entity::find_by_id(id).one(&db).await? else {
            return Ok(());
        };
        let paused = self.effects.paused();
        let errand = Errand::installation(run.db(), &run.request_id());
        if paused && server::on_this_host(&row) {
            return self.effects.lock_owed(&errand, id).await;
        }
        if engine_off(self.parts.as_ref(), &db, &row).await?.is_some() {
            if row.via == VIA_AGENT {
                self.send_again(&errand, id).await;
            }
            return Ok(());
        }
        if paused && !login::owed(&db, id).await? {
            return Ok(());
        }
        if row.via == VIA_AGENT {
            self.send_again(&errand, id).await;
            if self.gone(run, &row).await? || server::leaving(&row) {
                return Ok(());
            }
            return self.measure_local(run, &row).await;
        }
        if server::leaving(&row) {
            return Ok(());
        }
        let ways = &self.effects.ways;
        let origin = Origin::installation(PRODUCT, &run.request_id());
        let (row, probed) = self.keeper.probe(&db, origin, row).await?;
        if servers::answers_as_itself(&db, &row, &probed).await? {
            self.send_again(&errand, id).await;
        }
        let tx = begin(&db).await?;
        let checked = servers::settle(&tx, self.clock.now(), id, &probed).await?;
        commit(tx).await?;
        if paused || checked.state != STATE_CONNECTED {
            return Ok(());
        }
        let target = servers::target(&checked, ways.cipher.as_ref())?;
        let counted = async {
            let found = bounded(SIZES_WAIT, ways.client.databases(&target)).await?;
            unassigned::recount(&db, &checked, found).await
        }
        .await;
        let sizes = bounded(SIZES_WAIT, ways.client.sizes(&target)).await?;
        let measured = sizes.into_iter().map(|size| (size.database, size.bytes));
        store(&db, &checked.id, measured, self.clock.now()).await?;
        counted
    }

    async fn send_again(&self, errand: &Errand, server: &str) {
        if let Err(unread) = self.effects.send_again(errand, server).await {
            tracing::error!(
                server,
                error = %unread,
                "the database users of a server could not be read, so no lock or unlock was sent again"
            );
        }
    }

    async fn gone(&self, run: &JobRun, row: &server::Model) -> Result<bool> {
        let db = run.db();
        if !servers::empty(&db, &row.id).await? {
            return Ok(false);
        }
        let origin = Origin::installation(PRODUCT, &run.request_id());
        let host = self.effects.ways.host.on(origin);
        let software = match bounded(SIZES_WAIT, host.software().list()).await {
            Ok(software) => software,
            Err(unknown) => {
                tracing::warn!(
                    error = %unknown,
                    "the host agent did not say whether MariaDB is on this server, so its row stays"
                );
                return Ok(false);
            }
        };
        let absent = software
            .programs
            .iter()
            .any(|program| program.id == MARIADB && program.state == SoftwarePresence::Absent);
        if !absent || software.job.is_some() {
            return Ok(false);
        }
        let dropped = LocalRow::drop_gone(&db, row).await?;
        if dropped {
            tracing::info!(
                "MariaDB is no longer on this server and held nothing of the panel, so it left the database servers"
            );
        }
        Ok(dropped)
    }

    async fn measure_local(&self, run: &JobRun, row: &server::Model) -> Result<()> {
        let db = run.db();
        let origin = Origin::installation(PRODUCT, &run.request_id());
        let host = self.effects.ways.host.as_ref();
        let mut listed = bounded(SIZES_WAIT, survey::agent_list(host, origin)).await?;
        undumped::settle(&db, &listed, self.clock.now()).await?;
        let errand = Errand::installation(run.db(), &run.request_id());
        if let Err(unread) = self.effects.check_uncompared(&errand).await {
            tracing::warn!(
                error = %unread,
                "the database users of a restored panel were not looked up; the next hour looks them up"
            );
        }
        let measured = std::mem::take(&mut listed.databases)
            .into_iter()
            .filter(|found| found.present != Some(false))
            .map(|found| (found.name, found.bytes));
        store(&db, &row.id, measured, self.clock.now()).await?;
        unassigned::recount(&db, row, listed.outside()).await
    }
}

async fn store(
    db: &Db,
    server: &str,
    measured: impl Iterator<Item = (String, u64)>,
    now: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
) -> Result<()> {
    for (name, bytes) in measured {
        let Ok(bytes) = i64::try_from(bytes) else {
            continue;
        };
        database::Entity::update_many()
            .col_expr(database::Column::SizeBytes, Expr::value(bytes))
            .col_expr(database::Column::SizeAt, Expr::value(now))
            .filter(database::Column::ServerId.eq(server))
            .filter(database::Column::Name.eq(name))
            .exec(db)
            .await?;
    }
    Ok(())
}
