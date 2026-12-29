use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::Condition;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_sdk::serde_json::{self, Value};
use keel_sdk::types::{Principal, TaskState};
use keel_sdk::{Db, Id, KeelError, Result};

use super::entity::job;
use super::runner::Runner;
use super::worker::{ERROR_PRINCIPAL, STOP_GRACE, final_state, idle, quiesce};

pub const WAIT_STEP: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quiesced {
    pub still_running: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub task: String,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub is_open: bool,
}

type Queued = (String, Value, String, DateTime<Utc>, Option<DateTime<Utc>>);

pub async fn attempts_of_assistants(
    db: &Db,
    function: &str,
    since: DateTime<Utc>,
) -> Result<Vec<Attempt>> {
    let open = [TaskState::Queued, TaskState::Running].map(TaskState::as_str);
    let rows: Vec<Queued> = job::Entity::find()
        .select_only()
        .column(job::Column::Id)
        .column(job::Column::PrincipalJson)
        .column(job::Column::State)
        .column(job::Column::CreatedAt)
        .column(job::Column::StartedAt)
        .filter(job::Column::Function.eq(function))
        .filter(
            Condition::any()
                .add(job::Column::State.is_in(open))
                .add(job::Column::CreatedAt.gte(since))
                .add(job::Column::StartedAt.gte(since)),
        )
        .into_tuple()
        .all(db)
        .await?;
    let mut attempts = Vec::new();
    for (task, principal, state, queued_at, started_at) in rows {
        let principal: Principal = serde_json::from_value(principal).map_err(|error| {
            KeelError::internal(ERROR_PRINCIPAL)
                .param("id", task.as_str())
                .source(error)
        })?;
        if principal.is_assistant() {
            attempts.push(Attempt {
                task,
                queued_at,
                started_at,
                is_open: open.contains(&state.as_str()),
            });
        }
    }
    Ok(attempts)
}

pub async fn waiting(db: &Db, class: &str, function: &str) -> Result<Vec<Value>> {
    params_in(db, class, function, &[TaskState::Queued]).await
}

pub async fn unfinished(db: &Db, class: &str, function: &str) -> Result<Vec<Value>> {
    let states = [TaskState::Queued, TaskState::Running];
    params_in(db, class, function, &states).await
}

async fn params_in(
    db: &Db,
    class: &str,
    function: &str,
    states: &[TaskState],
) -> Result<Vec<Value>> {
    let states = states.iter().map(|state| state.as_str());
    let tasks = job::Entity::find()
        .filter(job::Column::State.is_in(states))
        .filter(job::Column::Class.eq(class))
        .filter(job::Column::Function.eq(function))
        .all(db)
        .await?;
    Ok(tasks.into_iter().map(|task| task.params_json).collect())
}

pub struct Drain {
    runner: Arc<Runner>,
}

impl Drain {
    pub(super) fn new(runner: Arc<Runner>) -> Self {
        Self { runner }
    }

    pub fn data_dir(&self) -> Result<PathBuf> {
        Ok(self.runner.shared()?.data_dir.clone())
    }

    pub async fn drain(&self) -> Result<()> {
        let shared = self.runner.shared()?;
        loop {
            let settled = shared.settled.notified();
            if idle(shared).await? {
                return Ok(());
            }
            let _ = tokio::time::timeout(WAIT_STEP, settled).await;
        }
    }

    pub async fn quiesce(&self, except: Id) -> Result<Quiesced> {
        let shared = self.runner.shared()?;
        let still_running = quiesce(shared, except, STOP_GRACE).await;
        Ok(Quiesced { still_running })
    }

    pub fn resume(&self) -> Result<()> {
        self.runner.shared()?.resume();
        Ok(())
    }

    pub fn is_quiesced(&self) -> Result<bool> {
        Ok(self.runner.shared()?.is_draining())
    }

    pub async fn wait(&self, id: Id) -> Result<TaskState> {
        let shared = self.runner.shared()?;
        loop {
            let settled = shared.settled.notified();
            if let Some(state) = final_state(shared, id).await? {
                return Ok(state);
            }
            let _ = tokio::time::timeout(WAIT_STEP, settled).await;
        }
    }
}
