use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use futures::FutureExt;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::Expr;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_sdk::serde_json;
use keel_sdk::system::{AdvisoryLock, Caller, CallerOptions, account_in_service};
use keel_sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY};
use keel_sdk::types::{ErrorCode, TaskState};
use keel_sdk::{Context, TaskHandle};
use tokio::time::Instant;

use super::entity::job;
use super::leader;
use super::order::{Slot, startable};
use super::runner::{Outcome, Running, Shared, interrupted, state_of};
use super::sink::JobSink;

pub const POLL: Duration = Duration::from_secs(1);
pub const STOP_GRACE: Duration = Duration::from_secs(20);
pub const CALLER_UNAVAILABLE: &str = "keel.error.caller_unavailable";
pub(super) const ERROR_PRINCIPAL: &str = "task.error.principal";
pub(super) const ACTING: &str = concat!(
    "(CASE WHEN (\"task_job\".\"principal_json\" -> 'actor' ->> 'via') IN ('su', 'socket') ",
    "THEN (\"task_job\".\"principal_json\" -> 'actor' ->> 'accountId') ELSE \"task_job\".\"account_id\" END)"
);

pub(super) fn in_service() -> String {
    format!(
        "(\"task_job\".\"started_at\" IS NOT NULL OR {})",
        account_in_service(ACTING)
    )
}

pub(super) struct Worker {
    shared: Arc<Shared>,
    ctx: Context,
    caller: Arc<dyn Caller>,
    lock: Arc<dyn AdvisoryLock>,
}

impl Worker {
    pub fn new(
        shared: Arc<Shared>,
        ctx: Context,
        caller: Arc<dyn Caller>,
        lock: Arc<dyn AdvisoryLock>,
    ) -> Self {
        Self {
            shared,
            ctx,
            caller,
            lock,
        }
    }

    pub async fn run(self) {
        let _guard = match leader::hold(self.lock.as_ref()).await {
            Ok(guard) => guard,
            Err(error) => {
                tracing::error!(error = %error, "the task worker could not take its lock");
                return;
            }
        };
        tracing::info!("the task worker holds the lock");
        if let Err(error) = recover(&self.shared).await {
            tracing::error!(error = %error, "the task worker could not recover the queue");
        }
        loop {
            if !self.shared.is_draining()
                && let Err(error) = self.pass().await
            {
                tracing::error!(error = %error, "the task worker could not read the queue");
            }
            tokio::select! {
                _ = self.shared.wake.notified() => {}
                _ = tokio::time::sleep(POLL) => {}
            }
        }
    }

    async fn pass(&self) -> Result<()> {
        let (running, requeue) = self.shared.take_requeue();
        if requeue && let Err(error) = requeue_interrupted(&self.shared, &running).await {
            self.shared.requeue();
            return Err(error);
        }
        self.schedule(&running).await
    }

    async fn schedule(&self, running: &Running) -> Result<()> {
        let queued = job::Entity::find()
            .filter(job::Column::State.eq(TaskState::Queued.as_str()))
            .filter(Expr::cust(in_service()))
            .order_by_asc(job::Column::CreatedAt)
            .order_by_asc(job::Column::Id)
            .all(&self.shared.db)
            .await?;
        let queued: Vec<(Id, job::Model)> = queued
            .into_iter()
            .filter_map(|row| Some((row.id.parse().ok()?, row)))
            .collect();
        let held: Vec<Slot<'_>> = running
            .iter()
            .map(|(_, sink)| Slot::of(sink.row()))
            .collect();
        let waiting: Vec<Slot<'_>> = queued.iter().map(|(_, row)| Slot::of(row)).collect();
        let starts = startable(&held, &waiting, self.shared.max_running);
        for ((id, row), start) in queued.into_iter().zip(starts) {
            if !start {
                continue;
            }
            let last_seq = self.shared.last_seq(id).await?;
            let sink = Arc::new(JobSink::new(self.shared.clone(), row, id, last_seq));
            self.shared.start_running(id, sink.clone());
            if self.shared.is_draining() {
                self.shared.leave_unclaimed(id);
                return Ok(());
            }
            match self.shared.claim(id).await {
                Ok(Some(row)) => sink.claimed(&row),
                unclaimed => {
                    self.shared.leave_unclaimed(id);
                    unclaimed?;
                    continue;
                }
            }
            let job = Job {
                shared: self.shared.clone(),
                caller: self.caller.clone(),
                sink,
                id,
            };
            self.ctx.spawn(job.run());
        }
        Ok(())
    }
}

struct Job {
    shared: Arc<Shared>,
    caller: Arc<dyn Caller>,
    sink: Arc<JobSink>,
    id: Id,
}

impl Job {
    async fn run(self) {
        let outcome = AssertUnwindSafe(self.perform())
            .catch_unwind()
            .await
            .unwrap_or_else(|payload| {
                let text = panic_text(payload.as_ref());
                tracing::error!(task = %self.id, panic = text, "the handler of the job panicked");
                Err(KeelError::internal("keel.error.internal"))
            });
        let requeue = self.finish(outcome).await.unwrap_or_else(|error| {
            tracing::error!(task = %self.id, error = %error, "the job outcome could not be stored");
            false
        });
        self.shared.stop_running(self.id, requeue);
    }

    async fn perform(&self) -> Result<Value> {
        let principal: Principal = serde_json::from_value(self.sink.row().principal_json.clone())
            .map_err(|error| {
            KeelError::internal(ERROR_PRINCIPAL)
                .param("id", self.id.to_string())
                .source(error)
        })?;
        self.caller
            .call(
                principal,
                self.sink.function(),
                self.sink.row().params_json.clone(),
                CallerOptions {
                    request_id: Some(format!("task-{}", self.id.to_string().to_lowercase())),
                    task: Some(TaskHandle::new(self.sink.clone())),
                },
            )
            .await
    }

    async fn finish(&self, outcome: Result<Value>) -> Result<bool> {
        let cancelled = self.sink.cancel_requested();
        let draining = self.shared.is_draining();
        let (state, stored) = match outcome {
            Ok(value) if cancelled => (TaskState::Cancelled, self.result(value)),
            Ok(value) => (TaskState::Done, self.result(value)),
            Err(error) if error.key() == CALLER_UNAVAILABLE => {
                tracing::warn!(task = %self.id, "the caller is not filled yet; the job is queued again");
                (TaskState::Queued, Outcome::Requeued)
            }
            Err(error) if error.key() == INTERRUPTED_KEY => {
                (TaskState::Interrupted, Outcome::Error(interrupted()))
            }
            Err(error) if error.key() == CANCELLED_KEY && cancelled => {
                (TaskState::Cancelled, Outcome::Ended)
            }
            Err(error) if error.key() == CANCELLED_KEY && draining => {
                (TaskState::Interrupted, Outcome::Error(interrupted()))
            }
            Err(error) if error.key() == CANCELLED_KEY => (TaskState::Cancelled, Outcome::Ended),
            Err(error) => {
                if error.code() == ErrorCode::Internal {
                    tracing::error!(task = %self.id, error = %error, "the job failed");
                }
                (TaskState::Failed, Outcome::Error(error.to_call_error()))
            }
        };
        self.shared
            .transition(self.id, &[TaskState::Running], state, stored)
            .await?;
        Ok(state == TaskState::Interrupted
            && self.sink.row().resumable
            && (draining || self.sink.saw_interruption()))
    }
}

impl Job {
    fn result(&self, value: Value) -> Outcome {
        let file = self.sink.stored_file();
        let value = match file {
            Some(_) => with_download(value, self.id),
            None => value,
        };
        Outcome::Result { value, file }
    }
}

fn panic_text(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("no text")
}

fn with_download(value: Value, id: Id) -> Value {
    let reference = match serde_json::to_value(DownloadRef::of_task(id)) {
        Ok(Value::Object(reference)) => reference,
        _ => return value,
    };
    match value {
        Value::Object(mut object) => {
            object.extend(reference);
            Value::Object(object)
        }
        Value::Null => Value::Object(reference),
        other => other,
    }
}

pub(super) async fn recover(shared: &Shared) -> Result<()> {
    let left_behind = job::Entity::find()
        .filter(
            job::Column::State
                .is_in([TaskState::Running.as_str(), TaskState::Interrupted.as_str()]),
        )
        .all(&shared.db)
        .await?;
    for row in left_behind {
        let Ok(id) = row.id.parse::<Id>() else {
            continue;
        };
        let (to, outcome) = if row.resumable {
            (TaskState::Queued, Outcome::Resumed)
        } else if row.state == TaskState::Running.as_str() {
            (TaskState::Interrupted, Outcome::Error(interrupted()))
        } else {
            continue;
        };
        shared
            .transition(
                id,
                &[TaskState::Running, TaskState::Interrupted],
                to,
                outcome,
            )
            .await?;
    }
    Ok(())
}

async fn requeue_interrupted(shared: &Shared, running: &Running) -> Result<()> {
    let stopped = job::Entity::find()
        .filter(job::Column::State.eq(TaskState::Interrupted.as_str()))
        .filter(job::Column::Resumable.eq(true))
        .all(&shared.db)
        .await?;
    for row in stopped {
        let Ok(id) = row.id.parse::<Id>() else {
            continue;
        };
        if running.iter().any(|(held, _)| *held == id) {
            continue;
        }
        shared
            .transition(
                id,
                &[TaskState::Interrupted],
                TaskState::Queued,
                Outcome::Resumed,
            )
            .await?;
    }
    Ok(())
}

pub(super) async fn drain(shared: &Shared, grace: Duration) -> Result<()> {
    shared.stop();
    let deadline = Instant::now() + grace;
    loop {
        let settled = shared.settled.notified();
        if shared.running().is_empty() {
            break;
        }
        if tokio::time::timeout_at(deadline, settled).await.is_err() {
            break;
        }
    }
    for (id, _) in shared.running() {
        shared
            .transition(
                id,
                &[TaskState::Running],
                TaskState::Interrupted,
                Outcome::Error(interrupted()),
            )
            .await?;
    }
    Ok(())
}

pub(super) async fn quiesce(shared: &Shared, except: Id, grace: Duration) -> Vec<Id> {
    shared.drain();
    let deadline = Instant::now() + grace;
    loop {
        let settled = shared.settled.notified();
        let others = others_running(shared, except);
        if others.is_empty() {
            return others;
        }
        if tokio::time::timeout_at(deadline, settled).await.is_err() {
            return others_running(shared, except);
        }
    }
}

fn others_running(shared: &Shared, except: Id) -> Vec<Id> {
    shared
        .running()
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| *id != except)
        .collect()
}

pub(super) async fn idle(shared: &Shared) -> Result<bool> {
    if !shared.running().is_empty() {
        return Ok(false);
    }
    let open = job::Entity::find()
        .filter(job::Column::State.is_in([TaskState::Queued.as_str(), TaskState::Running.as_str()]))
        .all(&shared.db)
        .await?;
    Ok(open.is_empty())
}

pub(super) async fn final_state(shared: &Shared, id: Id) -> Result<Option<TaskState>> {
    let row = shared.load(id).await?;
    let state = state_of(&row)?;
    Ok(state.is_final().then_some(state))
}
