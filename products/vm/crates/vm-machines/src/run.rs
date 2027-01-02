use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::{CallerOptions, TaskRunner, TaskSpec};
use keel::types::{ErrorCode, TaskState, TaskTitle};
use keel_system::cron::api::owner;

use crate::close::cancelled;
use crate::drive::{Carried, Operations};
use crate::falls::fell;
use crate::machine;
use crate::operation::{self, OperationKind};

const RUN: &str = "vm.machine.run";
const TEND: &str = "vm.machine.tend";
pub(crate) const CLASS: &str = "vm";
const CREATING: &str = "vm.machine.task.create";
const STARTING: &str = "vm.machine.task.start";
const SHUTTING_DOWN: &str = "vm.machine.task.shutdown";
const RESTARTING: &str = "vm.machine.task.restart";
const STOPPING: &str = "vm.machine.task.stop";
const EDITING: &str = "vm.machine.task.edit";
const GROWING: &str = "vm.machine.task.grow";
const DELETING: &str = "vm.machine.task.delete";
const CARRIED: [OperationKind; 8] = [
    OperationKind::Create,
    OperationKind::Start,
    OperationKind::Shutdown,
    OperationKind::Restart,
    OperationKind::Stop,
    OperationKind::Edit,
    OperationKind::Grow,
    OperationKind::Delete,
];
const UNTOLD: &str = "keel.error.internal";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Run {
    operation: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Tend {
    operation: Id,
}

pub(crate) struct Job<'a> {
    pub(crate) operation: &'a str,
    pub(crate) kind: OperationKind,
    pub(crate) machine: &'a str,
    pub(crate) name: &'a str,
    pub(crate) node: &'a Id,
}

pub(crate) struct Work<'a> {
    pub(crate) function: &'static str,
    pub(crate) params: Value,
    pub(crate) title: &'static str,
    pub(crate) machine: &'a str,
    pub(crate) name: &'a str,
    pub(crate) node: &'a Id,
}

pub(crate) fn run(operations: Arc<Operations>) -> FunctionDef {
    function::<Run, ()>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(move |call: Call<Run>| {
            let operations = Arc::clone(&operations);
            async move { ran(&call, &operations).await }
        })
}

async fn ran(call: &Call<Run>, operations: &Operations) -> Result<()> {
    let task = call.task();
    match (operations.carry(call.params().operation, task).await?, task) {
        (Carried::Stopped(stop), Some(task)) => Err(task.stopped(stop)),
        (Carried::Refused { error, detail }, _) => {
            Err(KeelError::unavailable(error).param("detail", detail.unwrap_or_default()))
        }
        (Carried::Ended | Carried::Stopped(_), _) => Ok(()),
    }
}

pub(crate) async fn enqueue<P: Send + Sync + 'static>(call: &Call<P>, job: Job<'_>) -> Result<()> {
    let Job {
        operation,
        kind,
        machine,
        name,
        node,
    } = job;
    let work = Work {
        function: RUN,
        params: json!({ "operation": operation }),
        title: match kind {
            OperationKind::Start => STARTING,
            OperationKind::Shutdown => SHUTTING_DOWN,
            OperationKind::Restart => RESTARTING,
            OperationKind::Stop => STOPPING,
            OperationKind::Edit => EDITING,
            OperationKind::Grow => GROWING,
            OperationKind::Delete => DELETING,
            _ => CREATING,
        },
        machine,
        name,
        node,
    };
    let task = queue(call, work).await?;
    operation::give(call.tx()?, operation, &task).await
}

pub(crate) async fn queue<P: Send + Sync + 'static>(call: &Call<P>, work: Work<'_>) -> Result<Id> {
    let Work {
        function,
        params,
        title,
        machine,
        name,
        node,
    } = work;
    let tx = call.tx()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let spec = TaskSpec {
        function: function.to_owned(),
        params,
        principal: owner(),
        class: format!("{CLASS}:{node}"),
        sequence: vec![format!("machine:{machine}")],
        resumable: true,
        request_id: Some(call.request_id().to_owned()),
    };
    let task = runner.enqueue(tx, spec).await?;
    let title = TaskTitle::new(title)?.with("name", name)?;
    runner.title(tx, task, title).await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(task)
}

pub(crate) async fn look(operations: &Operations, node: Id) -> Result<()> {
    let links = operations.links()?;
    let now = links.clock.now();
    for open in operation::begun_on(&links.db, &node, &CARRIED).await? {
        let runner = links.runner.as_ref();
        let task = open.task_id.as_deref();
        if open.falls().hold(now) || end_of(runner, task).await?.is_none() {
            continue;
        }
        let params = json!({ "operation": open.id });
        let options = CallerOptions::default();
        if let Err(error) = links.caller.call(owner(), TEND, params, options).await {
            tracing::error!(operation = %open.id, error = %error, "an operation gets no other task, the next look at the node tries again");
        }
    }
    Ok(())
}

pub(crate) fn tend() -> FunctionDef {
    function::<Tend, ()>(TEND)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("operation")
        .handler(|call: Call<Tend>| async move { tended(&call).await })
}

async fn tended(call: &Call<Tend>) -> Result<()> {
    let tx = call.tx()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let now = call.require::<dyn Clock>()?.now();
    let id = call.params().operation.to_string();
    let Some(open) = operation::hold(tx, &id).await? else {
        return Ok(());
    };
    let Some(end) = end_of(runner.as_ref(), open.task_id.as_deref()).await? else {
        return Ok(());
    };
    let open = match end {
        TaskState::Failed => {
            let open = fell(open, UNTOLD, None, now)?;
            operation::keep(tx, open.clone()).await?;
            open
        }
        TaskState::Cancelled if open.can_be_cancelled() => {
            let Some(open) = cancelled(call, open).await? else {
                return Ok(());
            };
            open
        }
        _ => open,
    };
    if open.falls().hold(now) {
        return Ok(());
    }
    let machine = machine::Entity::find_by_id(open.machine_id.as_str())
        .one(tx)
        .await?
        .ok_or_else(|| open.unreadable("machine_id"))?;
    let job = Job {
        operation: &open.id,
        kind: open.kind()?,
        machine: &machine.id,
        name: &machine.name,
        node: &open.number("node_id", &machine.node_id)?,
    };
    enqueue(call, job).await
}

pub(crate) async fn end_of(
    runner: &dyn TaskRunner,
    task: Option<&str>,
) -> Result<Option<TaskState>> {
    let Some(task) = task.and_then(|id| id.parse().ok()) else {
        return Ok(Some(TaskState::Done));
    };
    match runner.state(task).await {
        Ok(TaskState::Queued | TaskState::Running | TaskState::Interrupted) => Ok(None),
        Ok(end) => Ok(Some(end)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(Some(TaskState::Done)),
        Err(error) => Err(error),
    }
}
