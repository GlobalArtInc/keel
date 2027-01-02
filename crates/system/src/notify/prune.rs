use crate::cron::api::{CronJob, JobRunExt};
use crate::sweep;

pub const JOB_ID: &str = "notify.delivery.prune";
pub const SCHEDULE: &str = "20 2 * * *";
pub const DAYS: i64 = 30;

const PRUNE: &str = "DELETE FROM notify_delivery WHERE id IN (\
     SELECT id FROM notify_delivery WHERE created_at < $1 ORDER BY created_at LIMIT $2)";

pub(super) fn job() -> CronJob {
    CronJob::new(JOB_ID, SCHEDULE, |run| async move {
        let pruned = sweep::older(&run.db(), PRUNE, run.scheduled_at(), DAYS).await?;
        tracing::debug!(pruned, "the old deliveries of notifications are pruned");
        Ok(())
    })
}
