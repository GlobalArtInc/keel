use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel::sdk::system::TaskRunner;
use keel::types::{ErrorCode, TaskState};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};

use crate::entity::{FAILED, INSTALLING, app, hold};
use crate::password::SHOWN_FOR;
use crate::words::reason_of;

const JOB: &str = "containers.app.sweep";
const EVERY: &str = "*/5 * * * *";
const AHEAD: TimeDelta = TimeDelta::minutes(5);
const NOT_STARTED: &str = "containers.app.error.not_started";
const BROKEN_OFF: &str = "containers.app.error.broken_off";

struct Attached {
    clock: Arc<dyn Clock>,
    runner: Arc<dyn TaskRunner>,
}

#[derive(Default)]
pub(crate) struct Sweeper {
    attached: OnceLock<Attached>,
}

impl Sweeper {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let attached = Attached {
            clock: ctx.require::<dyn Clock>()?,
            runner: ctx.require::<dyn TaskRunner>()?,
        };
        self.attached
            .set(attached)
            .map_err(|_| KeelError::internal(NOT_STARTED))
    }

    pub(crate) fn job(self: &Arc<Self>) -> CronJob {
        let sweeper = Arc::clone(self);
        CronJob::new(JOB, EVERY, move |run: JobRun| {
            let sweeper = Arc::clone(&sweeper);
            async move { sweeper.sweep(&run.db()).await }
        })
    }

    async fn sweep(&self, db: &Db) -> Result<()> {
        let attached = self
            .attached
            .get()
            .ok_or_else(|| KeelError::internal(NOT_STARTED))?;
        let now = attached.clock.now();
        forget_passwords(db, now).await?;
        end_the_broken_off(db, attached.runner.as_ref(), now).await
    }
}

async fn forget_passwords(db: &Db, now: DateTime<Utc>) -> Result<()> {
    app::Entity::update_many()
        .col_expr(app::Column::AdminSealed, Expr::value(None::<String>))
        .col_expr(app::Column::UpdatedAt, Expr::value(now))
        .filter(app::Column::AdminSealed.is_not_null())
        .filter(app::Column::InstalledAt.lte(now - SHOWN_FOR + AHEAD))
        .exec(db)
        .await?;
    Ok(())
}

async fn end_the_broken_off(db: &Db, runner: &dyn TaskRunner, now: DateTime<Utc>) -> Result<()> {
    let installing = hold::Entity::find()
        .filter(hold::Column::State.eq(INSTALLING))
        .all(db)
        .await?;
    for row in installing {
        if is_alive(runner, row.task.as_deref()).await? {
            continue;
        }
        let reason = reason_of(&KeelError::conflict(BROKEN_OFF));
        app::Entity::update_many()
            .col_expr(app::Column::State, Expr::value(FAILED))
            .col_expr(
                app::Column::Error,
                Expr::value(serde_json::to_value(reason)?),
            )
            .col_expr(app::Column::UpdatedAt, Expr::value(now))
            .filter(app::Column::Id.eq(row.id))
            .filter(app::Column::State.eq(INSTALLING))
            .filter(app::Column::Task.eq(row.task))
            .exec(db)
            .await?;
    }
    Ok(())
}

async fn is_alive(runner: &dyn TaskRunner, task: Option<&str>) -> Result<bool> {
    let Some(task) = task else {
        return Ok(false);
    };
    let Ok(task) = task.parse::<Id>() else {
        return Ok(false);
    };
    match runner.state(task).await {
        Ok(state) => {
            Ok(![TaskState::Done, TaskState::Failed, TaskState::Cancelled].contains(&state))
        }
        Err(error) if error.code() == ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
