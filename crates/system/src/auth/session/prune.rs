use crate::cron::api::{CronJob, JobRunExt};
use crate::sweep;

pub const JOB_ID: &str = "auth.session.prune";
pub const SCHEDULE: &str = "30 2 * * *";
pub const DAYS: i64 = 90;

const PRUNE: &str = "WITH ended AS (\
     SELECT s.id_hash FROM auth_session s \
     WHERE LEAST(s.revoked_at, s.idle_until, s.absolute_until) < $1 \
     AND NOT EXISTS (SELECT 1 FROM auth_session c WHERE c.parent_id_hash = s.id_hash) \
     ORDER BY s.created_at, s.id_hash LIMIT $2), \
     unpointed AS (UPDATE auth_session SET su_id_hash = NULL \
     WHERE su_id_hash IN (SELECT id_hash FROM ended) \
     AND id_hash NOT IN (SELECT id_hash FROM ended)) \
     DELETE FROM auth_session WHERE id_hash IN (SELECT id_hash FROM ended)";

pub fn job() -> CronJob {
    CronJob::new(JOB_ID, SCHEDULE, |run| async move {
        let pruned = sweep::older(&run.db(), PRUNE, run.scheduled_at(), DAYS).await?;
        tracing::debug!(pruned, "the sessions that ended long ago are pruned");
        Ok(())
    })
}
