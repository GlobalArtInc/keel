use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, TaskRunner, TaskSpec, Texts};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::types::{ErrorCode, Scope, TaskLink};
use keel_containers_servers::api::{STATE_CONNECTED, Server, Servers};
use keel_host::api::{Host, HostExecutor, Origin};

use crate::entity::operation;
use crate::ops;
use crate::poll::{POLLED, PRODUCT, Poller, Voice};
use crate::read::ask;
use crate::wire::{Outcome, Told, Underway};
use crate::words::Reason;

pub(crate) const RUN: &str = "containers.container.operation.run";
pub(crate) const CLOSE: &str = "containers.container.operation.close";
const CLASS: &str = "containers";
const ERROR_ID: &str = "containers.container.error.operation";
const ERROR_SERVER: &str = "containers.container.error.server";
const ERROR_NOT_CONNECTED: &str = "containers.server.error.not_connected";
const LOST: &str = "containers.container.error.lost";
const EXPIRED: &str = "containers.container.error.expired";
const CANCELLED: &str = "containers.container.error.cancelled";
const NOT_FOUND: &str = "containers.failed.not_found";
const UNREACHABLE: &str = "host.error.unreachable";
const BROKEN_FRAME: &str = "host.error.frame";
const PASSING: [&str; 4] = [
    "containers.failed.busy",
    "containers.failed.engine_broken",
    "containers.failed.engine_off",
    "containers.failed.engine_silent",
];
const PAUSE: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(5 * 60);
const PULL_PATIENCE: Duration = Duration::from_secs(35 * 60);
const TRIES: u32 = 3;
const TRIES_TO_REACH: u32 = 6;
const FRESH: TimeDelta = TimeDelta::hours(1);
const KEPT_FOR: TimeDelta = TimeDelta::days(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersOperationState",
    rename_all = "lowercase"
)]
enum State {
    Waiting,
    Sent,
    Done,
    Failed,
    Lost,
    Cancelled,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Sent => "sent",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Lost => "lost",
            Self::Cancelled => "cancelled",
        }
    }
}

pub(crate) struct Order {
    pub(crate) server: Server,
    pub(crate) function: &'static str,
    pub(crate) name: String,
    pub(crate) op: &'static str,
    pub(crate) args: Value,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAccepted")]
pub(crate) struct Accepted {
    task: TaskLink,
    operation: String,
    name: String,
    server: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOperationRun")]
struct Chosen {
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOperationDone")]
struct Done {
    id: String,
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOperationClose")]
struct Closing {
    id: String,
    outcome: State,
    reason: Option<Reason>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOperationClosed")]
struct Closed {
    id: String,
    function: String,
    name: String,
    server: String,
    outcome: State,
    reason: Option<Reason>,
}

enum Ending {
    Done,
    Refused(Told),
    Lost,
}

pub(crate) fn connected(server: &Server) -> Result<()> {
    if server.state == STATE_CONNECTED {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_NOT_CONNECTED))
    }
}

pub(crate) async fn start<P>(call: &Call<P>, order: Order) -> Result<Accepted> {
    connected(&order.server)?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let id = Id::generate().to_string();
    let mut args = order.args;
    args["op"] = json!(id);
    operation::ActiveModel {
        id: Set(id.clone()),
        server_id: Set(order.server.id.clone()),
        function: Set(order.function.to_owned()),
        name: Set(order.name.clone()),
        op: Set(order.op.to_owned()),
        args: Set(args),
        state: Set(State::Waiting.as_str().to_owned()),
        error: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(tx)
    .await?;
    operation::Entity::delete_many()
        .filter(operation::Column::CreatedAt.lt(now - KEPT_FOR))
        .exec(tx)
        .await?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions([RUN, CLOSE, POLLED].map(str::to_owned).into());
    let runner = call.require::<dyn TaskRunner>()?;
    let task = runner
        .enqueue(
            tx,
            TaskSpec {
                function: RUN.to_owned(),
                params: serde_json::to_value(Chosen { id: id.clone() })?,
                principal,
                class: CLASS.to_owned(),
                resumable: true,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(Accepted {
        task: TaskLink { id: task },
        operation: id,
        name: order.name,
        server: order.server.name,
    })
}

pub(crate) fn run(poller: &Arc<Poller>) -> FunctionDef {
    let poller = Arc::clone(poller);
    function::<Chosen, Done>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(move |call: Call<Chosen>| {
            let poller = Arc::clone(&poller);
            async move { perform(&call, &poller).await }
        })
}

async fn perform(call: &Call<Chosen>, poller: &Poller) -> Result<Done> {
    let db = call.db();
    let row = load(db, &call.params().id).await?;
    if row.state == State::Done.as_str() {
        return Ok(Done {
            id: row.id,
            name: row.name,
        });
    }
    if row.state != State::Waiting.as_str() && row.state != State::Sent.as_str() {
        return Err(former(&row)?.error());
    }
    let server = call
        .require::<dyn Servers>()?
        .get(db, &row.server_id)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_SERVER))?;
    let voice = Voice {
        principal: call.principal().clone(),
        request_id: call.request_id().to_owned(),
        caller: call.require::<dyn Caller>()?,
        task: call.task().cloned(),
    };
    let clock = call.require::<dyn Clock>()?;
    let is_sent = row.state == State::Sent.as_str();
    let is_fresh = clock.now() - row.created_at < FRESH;
    if !is_sent {
        if let Some(task) = call.task().filter(|task| task.is_cancelled()) {
            close(
                &voice,
                &row,
                State::Cancelled,
                Some(Reason::plain(CANCELLED)),
            )
            .await?;
            return Err(task.cancelled());
        }
        if !is_fresh {
            let reason = Reason::plain(EXPIRED);
            close(&voice, &row, State::Cancelled, Some(reason.clone())).await?;
            return Err(reason.error());
        }
        sent(db, &row, clock.now()).await?;
    }
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let ending = if row.op == ops::IMAGE_PULL {
        let _held = poller.hold().await;
        deliver(&host, &row, is_sent, is_fresh, PULL_PATIENCE).await
    } else {
        deliver(&host, &row, is_sent, is_fresh, PATIENCE).await
    };
    let (state, reason) = match ending {
        Ending::Done => (State::Done, None),
        Ending::Refused(told) => {
            let texts = call.require::<dyn Texts>()?;
            let reason = Reason::of(told, texts.as_ref(), &call.principal().lang);
            (State::Failed, Some(reason))
        }
        Ending::Lost => (
            State::Lost,
            Some(Reason {
                key: LOST.to_owned(),
                params: Map::from_iter([("name".to_owned(), json!(row.name))]),
            }),
        ),
    };
    close(&voice, &row, state, reason.clone()).await?;
    if let Err(error) = poller.refresh(db, &server, &voice).await {
        tracing::warn!(
            server = server.name,
            error = %error,
            "the containers were not read again after an operation"
        );
    }
    match reason {
        None => Ok(Done {
            id: row.id,
            name: row.name,
        }),
        Some(reason) => Err(reason.error()),
    }
}

async fn deliver(
    host: &Host<'_>,
    row: &operation::Model,
    is_sent: bool,
    is_fresh: bool,
    patience: Duration,
) -> Ending {
    let until = Instant::now() + patience;
    let mut is_lost = is_sent;
    let mut refused = 0;
    let mut unreached = 0;
    loop {
        if is_lost {
            match ask::<Underway>(host, ops::OP_STATE, json!({ "op": row.id })).await {
                Ok(Underway {
                    outcome: Some(Outcome::Done(_)),
                }) => return Ending::Done,
                Ok(Underway {
                    outcome: Some(Outcome::Failed(told)),
                }) => return Ending::Refused(told),
                Ok(Underway { outcome: None }) if !is_fresh => return Ending::Lost,
                Ok(Underway { outcome: None }) => {}
                Err(error) => {
                    let told = Told::by_the_agent(&error);
                    let is_new = told.is_some_and(|told| told.key == NOT_FOUND);
                    if is_new && !is_fresh {
                        return Ending::Lost;
                    }
                    if !is_new {
                        tracing::warn!(operation = row.id, error = %error, "the state of an operation is not known yet");
                        unreached = counted(&error, unreached);
                        if unreached >= TRIES_TO_REACH || Instant::now() >= until {
                            return Ending::Lost;
                        }
                        sleep(PAUSE).await;
                        continue;
                    }
                }
            }
        }
        if Instant::now() >= until {
            return Ending::Lost;
        }
        let error = match ask::<Value>(host, &row.op, row.args.clone()).await {
            Ok(_) => return Ending::Done,
            Err(error) => error,
        };
        match Told::by_the_agent(&error) {
            Some(told) if PASSING.contains(&told.key.as_str()) => {
                refused += 1;
                if refused >= TRIES {
                    return Ending::Refused(told);
                }
                sleep(PAUSE).await;
            }
            Some(told) => return Ending::Refused(told),
            None if is_answer_lost(&error) => {
                tracing::warn!(operation = row.id, error = %error, "the answer to an operation is lost");
                unreached = counted(&error, unreached);
            }
            None => {
                return Ending::Refused(Told {
                    key: error.key().to_owned(),
                    params: error.params().clone(),
                    refusals: Vec::new(),
                });
            }
        }
        is_lost = true;
    }
}

fn is_answer_lost(error: &KeelError) -> bool {
    error.code() == ErrorCode::Unavailable || error.key() == BROKEN_FRAME
}

fn counted(error: &KeelError, unreached: u32) -> u32 {
    if error.key() == UNREACHABLE {
        unreached + 1
    } else {
        0
    }
}

async fn load(db: &Db, id: &str) -> Result<operation::Model> {
    operation::Entity::find_by_id(id.to_owned())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_ID).param("id", id))
}

fn former(row: &operation::Model) -> Result<Reason> {
    match &row.error {
        Some(text) => Ok(serde_json::from_str(text)?),
        None => Ok(Reason::plain(LOST)),
    }
}

async fn sent(db: &Db, row: &operation::Model, now: DateTime<Utc>) -> Result<()> {
    operation::ActiveModel {
        id: Set(row.id.clone()),
        state: Set(State::Sent.as_str().to_owned()),
        updated_at: Set(now),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(())
}

async fn close(
    voice: &Voice,
    row: &operation::Model,
    outcome: State,
    reason: Option<Reason>,
) -> Result<()> {
    let closing = Closing {
        id: row.id.clone(),
        outcome,
        reason,
    };
    voice
        .tell(CLOSE, serde_json::to_value(closing)?)
        .await
        .map(drop)
}

pub(crate) fn closed() -> FunctionDef {
    function::<Closing, Closed>(CLOSE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .audit_result()
        .handler(|call: Call<Closing>| async move {
            let tx = call.tx()?;
            let params = call.params();
            let row = load(tx, &params.id).await?;
            let server = call
                .require::<dyn Servers>()?
                .get(tx, &row.server_id)
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_SERVER))?;
            let reason = params
                .reason
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            operation::ActiveModel {
                id: Set(row.id.clone()),
                state: Set(params.outcome.as_str().to_owned()),
                error: Set(reason),
                updated_at: Set(call.require::<dyn Clock>()?.now()),
                ..Default::default()
            }
            .update(tx)
            .await?;
            Ok(Closed {
                id: row.id,
                function: row.function,
                name: row.name,
                server: server.name,
                outcome: params.outcome,
                reason: params.reason.clone(),
            })
        })
}
