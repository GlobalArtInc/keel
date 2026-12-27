use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::system::ContextExt;
use keel_sdk::types::Platform;
use semver::Version;
use tokio::time::Instant;

use super::super::tasks::api::Drain;
use super::config::UpdateConfig;
use super::{history, outcome, request};

const RESUME_AFTER: Duration = Duration::from_secs(15 * 60);
const RESTART_WITHIN: Duration = Duration::from_secs(5 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(2);
const RECORD_ATTEMPTS: u32 = 5;

pub(super) struct Follow {
    pub(super) drain: Arc<Drain>,
    pub(super) pool: Db,
    pub(super) request: PathBuf,
    pub(super) path: PathBuf,
    pub(super) run: Id,
    pub(super) to: Version,
    pub(super) asked_at: DateTime<Utc>,
}

impl Follow {
    pub(super) async fn watch(self) {
        let started = Instant::now();
        let mut deadline = started + RESUME_AFTER;
        let mut installed = false;
        let mut unreadable = false;
        while Instant::now() < deadline {
            tokio::time::sleep_until(deadline.min(Instant::now() + LOOK_EVERY)).await;
            if request::is_waiting(&self.request).await {
                continue;
            }
            match outcome::read(&self.path).await {
                Ok(Some(found)) if found.answers(&self.to, self.asked_at) => {
                    if let Some(error) = found.failure() {
                        self.failed(found.finished_at, &error).await;
                        return;
                    }
                    if !installed {
                        installed = true;
                        deadline = deadline.max(Instant::now() + RESTART_WITHIN);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    if !unreadable {
                        tracing::warn!(path = %self.path.display(), error = %error, "the outcome of the update cannot be read");
                    }
                    unreadable = true;
                }
            }
        }
        if self.drain.is_quiesced().is_ok_and(|quiesced| quiesced) {
            tracing::warn!(
                "the update request was written {}s ago and the service still runs; the task queue resumes",
                started.elapsed().as_secs()
            );
            self.resume();
        }
    }

    fn resume(&self) {
        if let Err(error) = self.drain.resume() {
            tracing::error!(error = %error, "the task queue could not resume");
        }
    }

    async fn failed(&self, at: DateTime<Utc>, error: &str) {
        tracing::warn!(version = %self.to, error, "the update failed; the task queue resumes");
        self.resume();
        let run = self.run.to_string();
        for _ in 0..RECORD_ATTEMPTS {
            match history::fail(&self.pool, &run, at, error).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(run, error = %error, "the failed update is not recorded yet");
                }
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
        tracing::error!(run, "the failed update could not be recorded");
    }
}

pub(super) async fn recall(ctx: &Context) -> Result<()> {
    let db = ctx.db();
    let Some(row) = history::last(&db).await? else {
        return Ok(());
    };
    if row.to_version == ctx.require::<Platform>()?.version {
        if history::clear_failure(&db, &row.id).await? {
            tracing::info!(version = %row.to_version, "the update recorded as failed runs after all");
        }
        return Ok(());
    }
    if request::is_waiting(&request::path_of(ctx.data_dir())).await {
        return Ok(());
    }
    let config = ctx.config::<UpdateConfig>()?;
    let path = &config.result_path;
    let found = match outcome::read(path).await {
        Ok(Some(found)) => found,
        Ok(None) => return Ok(()),
        Err(error) => {
            tracing::warn!(path = %path.display(), error = %error, "the outcome of the last update cannot be read");
            return Ok(());
        }
    };
    let Some(error) = found.failure() else {
        return Ok(());
    };
    let to = history::version_of(&row.id, &row.to_version)?;
    if !found.answers(&to, row.requested_at) {
        return Ok(());
    }
    if history::fail(&db, &row.id, found.finished_at, &error).await? {
        tracing::warn!(version = %to, error, "the update failed before this start");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_root_side_holds_the_queue_for_fifteen_minutes_and_a_success_for_five_more_at_most()
    {
        assert_eq!(RESUME_AFTER.as_secs(), 900);
        assert_eq!(RESTART_WITHIN.as_secs(), 300);
        assert_eq!(LOOK_EVERY.as_secs(), 2);
    }
}
