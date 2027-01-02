use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use super::consumer::STATE_DELIVERED;
use super::entity::delivery;
use super::sender::{MAX_ATTEMPTS, PROBLEM_KEY, PROBLEM_SOURCE};
use crate::cron::api::{CronJob, JobRun, JobRunExt};
use crate::notify::api::Problems;
use crate::sweep;

pub const JOB_ID: &str = "webhook.delivery.prune";
pub const SCHEDULE: &str = "10 2 * * *";
pub const DAYS: i64 = 30;

const PRUNE: &str = "DELETE FROM webhook_delivery WHERE id IN (\
     SELECT id FROM webhook_delivery WHERE created_at < $1 ORDER BY created_at LIMIT $2)";

pub(super) fn job() -> CronJob {
    CronJob::new(JOB_ID, SCHEDULE, |run| async move { prune(&run).await })
}

async fn prune(run: &JobRun) -> Result<()> {
    let db = run.db();
    let pruned = sweep::older(&db, PRUNE, run.scheduled_at(), DAYS).await?;
    tracing::debug!(pruned, "the old deliveries of webhooks are pruned");
    for problem in Problems::open(&db, PROBLEM_SOURCE).await? {
        if problem.key == PROBLEM_KEY && !given_up(&db, &problem.subject).await? {
            Problems::clear(run.caller().as_ref(), &problem.key, &problem.subject).await?;
        }
    }
    Ok(())
}

async fn given_up(db: &Db, subscription: &str) -> Result<bool> {
    let held = delivery::Entity::find()
        .filter(delivery::Column::SubscriptionId.eq(subscription))
        .filter(delivery::Column::Attempt.gte(MAX_ATTEMPTS))
        .filter(delivery::Column::State.ne(STATE_DELIVERED))
        .count(db)
        .await?;
    Ok(held > 0)
}
