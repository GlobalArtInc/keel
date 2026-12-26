use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Select, Set,
};
use keel::sdk::system::TaskRunner;
use keel::types::{ErrorCode, TaskState};

use crate::actions::whole;
use crate::entity::{container, image, operation};
use crate::operation::State;

pub(crate) const IN_PROGRESS: &str = "containers.failed.in_progress";
pub(crate) const ENGINE: &str = "engine";
pub(crate) const FRESH: TimeDelta = TimeDelta::hours(1);
const CONTAINER: &str = "container:";
const UNFINISHED: [State; 2] = [State::Waiting, State::Sent];

pub(crate) struct Busy(BTreeSet<(String, String)>);

pub(crate) fn of_container(row: &container::Model) -> String {
    format!("{CONTAINER}{}", row.id)
}

pub(crate) fn container_in(row: &operation::Model) -> Option<&str> {
    row.object.as_deref()?.strip_prefix(CONTAINER)
}

pub(crate) fn of_new(name: &str) -> String {
    format!("new-container:{name}")
}

pub(crate) fn of_image(id: &str) -> String {
    format!("image:{id}")
}

pub(crate) fn of_volume(name: &str) -> String {
    format!("volume:{name}")
}

pub(crate) fn of_network(name: &str) -> String {
    format!("network:{name}")
}

pub(crate) fn names_of(row: &image::Model) -> Vec<String> {
    let tagged = row.tag.as_ref();
    let tagged = tagged.map(|tag| of_image(&whole(&format!("{}:{tag}", row.repository))));
    [of_image(&row.engine_id)]
        .into_iter()
        .chain(tagged)
        .collect()
}

impl Busy {
    pub(crate) async fn now<P>(call: &Call<P>) -> Result<Self> {
        let runner = call.require::<dyn TaskRunner>()?;
        let now = call.require::<dyn Clock>()?.now();
        let mut busy = BTreeSet::new();
        for row in unfinished().all(call.db()).await? {
            if is_alive(&row, runner.as_ref(), now).await?
                && let Some(object) = row.object
            {
                busy.insert((row.server_id, object));
            }
        }
        Ok(Self(busy))
    }

    pub(crate) fn holds(&self, server: &str, object: &str) -> bool {
        self.0.contains(&(server.to_owned(), object.to_owned()))
    }

    pub(crate) fn holds_any(&self, server: &str, objects: &[String]) -> bool {
        objects.iter().any(|object| self.holds(server, object))
    }
}

pub(crate) async fn freed(
    tx: &Db,
    server: &str,
    objects: &[String],
    runner: &dyn TaskRunner,
    now: DateTime<Utc>,
) -> Result<()> {
    let left = unfinished()
        .filter(operation::Column::ServerId.eq(server))
        .filter(operation::Column::Object.is_in(objects.iter().map(String::as_str)))
        .all(tx)
        .await?;
    for row in left {
        if is_alive(&row, runner, now).await? {
            return Err(KeelError::conflict(IN_PROGRESS).param("operation", row.id));
        }
        let state = if row.state == State::Waiting.as_str() {
            State::Cancelled
        } else {
            State::Lost
        };
        operation::ActiveModel {
            id: Set(row.id),
            state: Set(state.as_str().to_owned()),
            updated_at: Set(now),
            values_sealed: Set(None),
            ..Default::default()
        }
        .update(tx)
        .await?;
    }
    Ok(())
}

fn unfinished() -> Select<operation::Entity> {
    operation::Entity::find()
        .filter(operation::Column::State.is_in(UNFINISHED.map(State::as_str)))
        .order_by_asc(operation::Column::Id)
}

async fn is_alive(
    row: &operation::Model,
    runner: &dyn TaskRunner,
    now: DateTime<Utc>,
) -> Result<bool> {
    let Some(task) = row.task.as_deref().and_then(|task| task.parse::<Id>().ok()) else {
        return Ok(false);
    };
    match runner.state(task).await {
        Ok(TaskState::Queued | TaskState::Running) => Ok(true),
        Ok(TaskState::Interrupted) => Ok(now - row.created_at < FRESH),
        Ok(TaskState::Done | TaskState::Failed | TaskState::Cancelled) => Ok(false),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
