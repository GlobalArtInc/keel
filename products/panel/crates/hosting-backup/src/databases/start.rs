use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::types::Scope;
use keel_system::tasks::api::waiting;

use super::row::{Column, Entity, RUNNING};
use super::{TAKE, class_of, returned};
use crate::rule;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct Begun {
    started: u64,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

impl Begun {
    pub(super) fn of<P>(call: &Call<P>, tasks: &[Id], none_started: &str) -> Result<Self> {
        let notices = if tasks.is_empty() {
            let texts = call.require::<dyn Texts>()?;
            let notice = texts.text(&call.principal().lang, none_started, &Value::Null);
            vec![notice.unwrap_or_else(|| none_started.to_owned())]
        } else {
            Vec::new()
        };
        Ok(Self {
            started: u64::try_from(tasks.len()).unwrap_or(u64::MAX),
            notices,
        })
    }
}

pub(super) async fn enqueued<P>(
    call: &Call<P>,
    tx: &Db,
    server: &str,
    mut databases: BTreeSet<String>,
    scheduled: bool,
) -> Result<Vec<Id>> {
    rule::of_server(server).lock_exclusive().one(tx).await?;
    let underway = underway(tx, server).await?;
    let in_work = returned::in_work(tx, server).await?;
    databases.retain(|database| !underway.contains(database) && !in_work.contains(database));
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![TAKE.to_owned()]);
    let mut tasks = Vec::with_capacity(databases.len());
    for database in databases {
        let task = TaskSpec {
            function: TAKE.to_owned(),
            params: json!({ "server": server, "database": database, "scheduled": scheduled }),
            principal: principal.clone(),
            class: class_of(server),
            sequence: Vec::new(),
            resumable: false,
            request_id: Some(call.request_id().to_owned()),
        };
        tasks.push(runner.enqueue(tx, task).await?);
    }
    Ok(tasks)
}

pub(super) async fn wake(runner: &dyn TaskRunner, tasks: Vec<Id>) {
    for task in tasks {
        if let Err(error) = runner.wake(task).await {
            tracing::warn!(
                task = %task,
                error = %error,
                "the queue was not told of the copy of a database; it finds the task by itself"
            );
        }
    }
}

pub(super) fn wake_after_commit<P>(call: &Call<P>, tasks: Vec<Id>) -> Result<()> {
    let runner = call.require::<dyn TaskRunner>()?;
    call.after_commit(move |_| async move {
        wake(runner.as_ref(), tasks).await;
        Ok(())
    });
    Ok(())
}

async fn underway(tx: &Db, server: &str) -> Result<BTreeSet<String>> {
    let mut databases: BTreeSet<String> = waiting(tx, &class_of(server), TAKE)
        .await?
        .iter()
        .filter_map(|params| params["database"].as_str())
        .map(str::to_owned)
        .collect();
    let being_made: Vec<String> = Entity::find()
        .select_only()
        .column(Column::Database)
        .distinct()
        .filter(Column::ServerId.eq(server))
        .filter(Column::State.eq(RUNNING))
        .into_tuple()
        .all(tx)
        .await?;
    databases.extend(being_made);
    Ok(databases)
}
