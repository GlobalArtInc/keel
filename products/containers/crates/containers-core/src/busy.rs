use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::NodeHold;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Select,
    Set,
};
use keel::sdk::system::TaskRunner;
use keel::types::{ErrorCode, TaskState};
use keel_containers_servers::api::blocking_hold;

use crate::actions::whole;
use crate::entity::{container, image, operation};
use crate::operation::State;

pub(crate) const IN_PROGRESS: &str = "containers.failed.in_progress";
pub(crate) const ENGINE: &str = "engine";
pub(crate) const FRESH: TimeDelta = TimeDelta::hours(1);
const CONTAINER: &str = "container:";
const VOLUME: &str = "volume:";
const NETWORK: &str = "network:";
const HOLD: &str = "containers.operations";
const HELD: &str = "containers.server.held.operations";
const UNFINISHED: [State; 2] = [State::Waiting, State::Sent];

pub(crate) struct Busy(BTreeSet<(String, String)>);

pub(crate) fn hold() -> NodeHold {
    blocking_hold(HOLD, HELD, |db, server| async move {
        let open = operation::Entity::find()
            .filter(operation::Column::ServerId.eq(server))
            .filter(operation::Column::State.is_in(UNFINISHED.map(State::as_str)));
        Ok(open.count(&db).await?)
    })
}

pub(crate) fn of_container(row: &container::Model) -> Vec<String> {
    vec![of_row(&row.id), of_new(&row.name)]
}

pub(crate) fn of_row(id: &str) -> String {
    format!("{CONTAINER}{id}")
}

pub(crate) fn of_stack(id: &str) -> String {
    format!("stack:{id}")
}

pub(crate) fn container_in(row: &operation::Model) -> Option<&str> {
    row.object.as_deref()?.strip_prefix(CONTAINER)
}

pub(crate) fn is_about(one: &operation::Model, row: &container::Model) -> bool {
    let own = of_container(row);
    one.server_id == row.server_id
        && objects_of(one).any(|object| own.iter().any(|mine| mine == object))
}

pub(crate) fn of_new(name: &str) -> String {
    format!("new-container:{name}")
}

pub(crate) fn of_image(id: &str) -> String {
    format!("image:{id}")
}

pub(crate) fn of_volume(name: &str) -> String {
    format!("{VOLUME}{name}")
}

pub(crate) fn of_network(name: &str) -> String {
    format!("{NETWORK}{name}")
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
        let underway = underway(call).await?;
        let busy = underway.iter().flat_map(|row| {
            objects_of(row).map(move |object| (row.server_id.clone(), object.to_owned()))
        });
        Ok(Self(busy.collect()))
    }

    pub(crate) fn holds(&self, server: &str, object: &str) -> bool {
        self.0.contains(&(server.to_owned(), object.to_owned()))
    }

    pub(crate) fn holds_any(&self, server: &str, objects: &[String]) -> bool {
        objects.iter().any(|object| self.holds(server, object))
    }

    pub(crate) fn holds_container(&self, row: &container::Model) -> bool {
        self.holds_any(&row.server_id, &of_container(row))
    }

    pub(crate) fn volumes_and_networks(&self, server: &str) -> Vec<String> {
        let names: BTreeSet<&str> = self
            .0
            .iter()
            .filter(|(on, _)| on == server)
            .filter_map(|(_, object)| {
                object
                    .strip_prefix(VOLUME)
                    .or_else(|| object.strip_prefix(NETWORK))
            })
            .collect();
        names.into_iter().map(str::to_owned).collect()
    }
}

pub(crate) async fn underway<P>(call: &Call<P>) -> Result<Vec<operation::Model>> {
    let runner = call.require::<dyn TaskRunner>()?;
    let now = call.require::<dyn Clock>()?.now();
    let mut alive = Vec::new();
    for row in unfinished().all(call.db()).await? {
        if is_alive(&row, runner.as_ref(), now).await? {
            alive.push(row);
        }
    }
    Ok(alive)
}

pub(crate) async fn orphaned(
    db: &Db,
    runner: &dyn TaskRunner,
) -> Result<Vec<(operation::Model, TaskState)>> {
    let waiting = unfinished().filter(operation::Column::State.eq(State::Waiting.as_str()));
    let mut orphaned = Vec::new();
    for row in waiting.all(db).await? {
        if let Some(state @ (TaskState::Done | TaskState::Failed | TaskState::Cancelled)) =
            task_state(&row, runner).await?
        {
            orphaned.push((row, state));
        }
    }
    Ok(orphaned)
}

fn objects_of(row: &operation::Model) -> impl Iterator<Item = &str> {
    let first = row.object.as_deref();
    first
        .into_iter()
        .chain(row.also.0.iter().map(String::as_str))
}

pub(crate) async fn freed(
    tx: &Db,
    server: &str,
    objects: &[String],
    runner: &dyn TaskRunner,
    now: DateTime<Utc>,
) -> Result<Vec<(operation::Model, State)>> {
    let left = unfinished()
        .filter(operation::Column::ServerId.eq(server))
        .all(tx)
        .await?;
    let holds_one = |row: &operation::Model| {
        objects_of(row).any(|object| objects.iter().any(|wanted| wanted == object))
    };
    let mut ended = Vec::new();
    for row in left.into_iter().filter(holds_one) {
        if is_alive(&row, runner, now).await? {
            return Err(KeelError::conflict(IN_PROGRESS).param("operation", row.id));
        }
        let state = if row.state == State::Waiting.as_str() {
            State::Cancelled
        } else {
            State::Lost
        };
        operation::ActiveModel {
            id: Set(row.id.clone()),
            state: Set(state.as_str().to_owned()),
            updated_at: Set(now),
            values_sealed: Set(None),
            ..Default::default()
        }
        .update(tx)
        .await?;
        ended.push((row, state));
    }
    Ok(ended)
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
    Ok(match task_state(row, runner).await? {
        Some(TaskState::Queued | TaskState::Running) => true,
        Some(TaskState::Interrupted) => now - row.updated_at < FRESH,
        Some(TaskState::Done | TaskState::Failed | TaskState::Cancelled) | None => false,
    })
}

async fn task_state(row: &operation::Model, runner: &dyn TaskRunner) -> Result<Option<TaskState>> {
    let Some(task) = row.task.as_deref().and_then(|task| task.parse::<Id>().ok()) else {
        return Ok(None);
    };
    match runner.state(task).await {
        Ok(state) => Ok(Some(state)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
