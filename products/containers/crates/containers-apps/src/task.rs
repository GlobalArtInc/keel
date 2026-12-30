use keel::prelude::*;
use keel::sdk::system::{TaskRunner, TaskSpec};
use keel::types::TaskTitle;

use crate::access::{Rights, narrowed};
use crate::entity::app;
use crate::run::{CLASS, RUN};
use crate::sweep::is_alive;

const UNDERWAY: &str = "containers.app.error.underway";

pub(crate) async fn enqueue<P>(
    call: &Call<P>,
    id: &str,
    name: &str,
    title: &str,
    rights: &[&Rights],
) -> Result<Id> {
    let runner = call.require::<dyn TaskRunner>()?;
    let tx = call.tx()?;
    let spec = TaskSpec {
        function: RUN.to_owned(),
        params: json!({ "id": id }),
        principal: narrowed(call.principal(), rights),
        class: CLASS.to_owned(),
        sequence: Vec::new(),
        resumable: true,
        request_id: Some(call.request_id().to_owned()),
    };
    let task = runner.enqueue(tx, spec).await?;
    let title = TaskTitle::new(title)?.with("name", name)?;
    runner.title(tx, task, title).await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(task)
}

pub(crate) async fn alive<P>(call: &Call<P>, errand: Option<Id>) -> Result<Option<Id>> {
    let runner = call.require::<dyn TaskRunner>()?;
    match errand {
        Some(task) if is_alive(runner.as_ref(), task).await? => Ok(Some(task)),
        _ => Ok(None),
    }
}

pub(crate) fn underway(row: &app::Model) -> KeelError {
    KeelError::conflict(UNDERWAY).param("name", row.name.as_str())
}
