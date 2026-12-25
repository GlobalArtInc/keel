use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskHandle;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, TaskRunner, TaskSpec, Texts};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::types::{ErrorCode, Scope, TaskLink};
use keel_containers_servers::api::{STATE_CONNECTED, Server, Servers};
use keel_host::api::{Host, HostExecutor, Origin};

use crate::entity::operation;
use crate::jobs::BUSY;
use crate::ops;
use crate::poll::{NOT_STARTED, POLLED, PRODUCT, Poller, Voice};
use crate::read::ask;
use crate::wire::{Outcome, Told, Underway, Work};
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
const STOPPED: &str = "containers.container.error.stopped";
const ROLLED_BACK: &str = "containers.container.error.rolled_back";
const PULLING: &str = "containers.container.progress.pull";
const SAME: &str = "containers.container.progress.same";
const UNDOING: &str = "containers.container.progress.undo";
const NOT_FOUND: &str = "containers.failed.not_found";
const NOT_A_CHANGE: &str = "containers.failed.not_a_change";
const NOT_RETURNED: &str = "containers.failed.not_returned";
const INTERRUPTED: &str = "containers.failed.interrupted";
const UNREACHABLE: &str = "host.error.unreachable";
const BROKEN_FRAME: &str = "host.error.frame";
const PASSING: [&str; 4] = [
    BUSY,
    "containers.failed.engine_broken",
    "containers.failed.engine_off",
    "containers.failed.engine_silent",
];
const STEPS: [(&str, u64, &str); 6] = [
    ("stop", 0, "containers.container.progress.stop"),
    ("rename", 1, "containers.container.progress.stop"),
    ("create", 2, "containers.container.progress.create"),
    ("start", 3, "containers.container.progress.start"),
    ("check", 4, "containers.container.progress.check"),
    ("commit", 5, "containers.container.progress.check"),
];
const EVERY_STEP: u64 = 6;
const UNDO: &str = "undo-";
const WHOLE: u64 = 100;
const TICK: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(5 * 60);
const PULL_PATIENCE: Duration = Duration::from_secs(35 * 60);
const CHANGE_PATIENCE: Duration = Duration::from_secs(30 * 60);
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

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Update {
    id: String,
    reference: String,
    former: Option<String>,
    pull: String,
}

enum Ending {
    Done,
    Same,
    Refused(Told),
    Lost,
    Stopped,
    Left,
}

struct Errand<'a> {
    op: &'a str,
    number: &'a str,
    args: Value,
    patience: Duration,
}

struct Courier<'a> {
    host: Host<'a>,
    task: Option<&'a TaskHandle>,
    poller: &'a Poller,
    is_sent: bool,
    is_fresh: bool,
}

#[derive(Default)]
struct Shown(Option<(Option<String>, Option<u64>)>);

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
                class: format!("{CLASS}:{}:{}", order.server.id, order.name),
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
            if poller.is_stopping() {
                return Err(task.cancelled());
            }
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
    let courier = Courier {
        host: executor.on(Origin::new(PRODUCT, call.principal(), call.request_id())),
        task: call.task(),
        poller,
        is_sent,
        is_fresh,
    };
    let ending = courier.fulfil(&row).await;
    let (state, reason) = match ending {
        Ending::Done => (State::Done, None),
        Ending::Same => {
            courier.report(WHOLE, Some(WHOLE), SAME).await;
            (State::Done, None)
        }
        Ending::Left => return Err(cut_short(call)),
        Ending::Stopped => (State::Cancelled, Some(Reason::plain(STOPPED))),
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
    if state == State::Cancelled {
        return Err(cut_short(call));
    }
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

fn cut_short(call: &Call<Chosen>) -> KeelError {
    call.task().map_or_else(
        || KeelError::unavailable(NOT_STARTED),
        TaskHandle::cancelled,
    )
}

impl Courier<'_> {
    async fn fulfil(&self, row: &operation::Model) -> Ending {
        if row.op == ops::UPDATE_START {
            return self.update(row).await;
        }
        let errand = Errand {
            op: &row.op,
            number: &row.id,
            args: row.args.clone(),
            patience: if row.op == ops::IMAGE_PULL {
                PULL_PATIENCE
            } else {
                PATIENCE
            },
        };
        if row.op == ops::UPDATE_REVERT {
            return self.change(&errand).await;
        }
        match self.carry(&errand).await {
            Ok(_) => Ending::Done,
            Err(ending) => ending,
        }
    }

    async fn update(&self, row: &operation::Model) -> Ending {
        let asked: Update = match serde_json::from_value(row.args.clone()) {
            Ok(asked) => asked,
            Err(error) => {
                tracing::error!(operation = row.id, %error, "an update is not written as it should be");
                return Ending::Refused(Told::plain(ops::BAD_ANSWER));
            }
        };
        let pull = Errand {
            op: ops::IMAGE_PULL,
            number: &asked.pull,
            args: json!({ "op": asked.pull, "reference": asked.reference, "credentials": null }),
            patience: PULL_PATIENCE,
        };
        let pulled = match self.carry(&pull).await {
            Ok(pulled) => pulled,
            Err(ending) => return ending,
        };
        let Some(digest) = pulled.get("image").and_then(Value::as_str) else {
            tracing::error!(operation = row.id, "an image is pulled without a digest");
            return Ending::Refused(Told::plain(ops::BAD_ANSWER));
        };
        if asked.former.as_deref() == Some(digest) {
            return Ending::Same;
        }
        self.change(&Errand {
            op: ops::UPDATE_START,
            number: &row.id,
            args: json!({
                "op": row.id,
                "id": asked.id,
                "reference": asked.reference,
                "digest": digest,
            }),
            patience: PATIENCE,
        })
        .await
    }

    async fn change(&self, errand: &Errand<'_>) -> Ending {
        match self.carry(errand).await {
            Ok(_) | Err(Ending::Lost) => self.settle(errand.number).await,
            Err(Ending::Refused(told)) => match self.settle(errand.number).await {
                Ending::Lost => Ending::Refused(told),
                ending => ending,
            },
            Err(ending) => ending,
        }
    }

    async fn settle(&self, number: &str) -> Ending {
        let until = Instant::now() + CHANGE_PATIENCE;
        let mut shown = Shown::default();
        let mut unreached = 0;
        loop {
            if self.is_left() {
                return Ending::Left;
            }
            let asked = json!({ "op": number });
            let pause = match ask::<Underway>(&self.host, ops::UPDATE_STATE, asked).await {
                Ok(Underway {
                    outcome: Some(outcome),
                    ..
                }) => return settled(outcome),
                Ok(Underway { step, .. }) => {
                    unreached = 0;
                    self.show(ops::UPDATE_STATE, step, None, &mut shown).await;
                    TICK
                }
                Err(error) => {
                    let told = Told::by_the_agent(&error);
                    if told.is_some_and(|told| told.key == NOT_A_CHANGE) {
                        return Ending::Lost;
                    }
                    tracing::warn!(operation = number, %error, "the state of an update is not known yet");
                    unreached = counted(&error, unreached);
                    PAUSE
                }
            };
            if unreached >= TRIES_TO_REACH || Instant::now() >= until {
                return Ending::Lost;
            }
            sleep(pause).await;
        }
    }

    async fn carry(&self, errand: &Errand<'_>) -> Result<Value, Ending> {
        let until = Instant::now() + errand.patience;
        let in_the_background = ops::is_in_the_background(errand.op);
        let mut is_sent = self.is_sent;
        let mut is_told_to_stop = false;
        let mut shown = Shown::default();
        let mut refused = 0;
        let mut unreached = 0;
        loop {
            if self.is_left() {
                return Err(Ending::Left);
            }
            let is_cancelled = self.is_cancelled();
            if is_cancelled && !is_sent {
                return Err(Ending::Stopped);
            }
            if is_cancelled && !is_told_to_stop && errand.op == ops::IMAGE_PULL {
                is_told_to_stop = self.tell_to_stop(errand.number).await;
            }
            let answer = if is_sent {
                ask::<Work>(&self.host, ops::OP_WAIT, json!({ "op": errand.number })).await
            } else {
                self.send(errand).await
            };
            let is_over = Instant::now() >= until;
            match answer {
                Ok(Work::Done { answer }) => return Ok(answer),
                Ok(Work::Lost) => return Err(Ending::Lost),
                Ok(Work::Running { step, percent }) => {
                    self.show(errand.op, step, percent, &mut shown).await;
                    if is_over {
                        return Err(Ending::Lost);
                    }
                    is_sent = true;
                    unreached = 0;
                    sleep(TICK).await;
                }
                Ok(Work::Refused { failure }) => {
                    if is_told_to_stop && failure.key == INTERRUPTED {
                        return Err(Ending::Stopped);
                    }
                    refused += 1;
                    if !is_passing(&failure) || refused >= TRIES || is_over {
                        return Err(Ending::Refused(failure));
                    }
                    is_sent = false;
                    sleep(PAUSE).await;
                }
                Err(error) => match Told::by_the_agent(&error) {
                    Some(told) if is_sent && told.key == NOT_FOUND => {
                        if !self.is_fresh || is_over {
                            return Err(Ending::Lost);
                        }
                        is_sent = false;
                        sleep(TICK).await;
                    }
                    Some(told) if !is_sent => {
                        let may_wait = in_the_background && told.key == BUSY;
                        if !may_wait {
                            refused += 1;
                        }
                        if !is_passing(&told) || refused >= TRIES || is_over {
                            return Err(Ending::Refused(told));
                        }
                        sleep(PAUSE).await;
                    }
                    None if !is_sent && !is_answer_lost(&error) => {
                        return Err(Ending::Refused(Told {
                            key: error.key().to_owned(),
                            params: error.params().clone(),
                            refusals: Vec::new(),
                        }));
                    }
                    _ => {
                        tracing::warn!(operation = errand.number, %error, "how an operation goes is not known yet");
                        unreached = counted(&error, unreached);
                        if unreached >= TRIES_TO_REACH || is_over {
                            return Err(Ending::Lost);
                        }
                        if is_sent {
                            sleep(PAUSE).await;
                        }
                        is_sent = true;
                    }
                },
            }
        }
    }

    async fn send(&self, errand: &Errand<'_>) -> Result<Work> {
        let args = errand.args.clone();
        if ops::is_in_the_background(errand.op) {
            ask::<Work>(&self.host, errand.op, args).await
        } else {
            let answer = ask::<Value>(&self.host, errand.op, args).await?;
            Ok(Work::Done { answer })
        }
    }

    async fn tell_to_stop(&self, number: &str) -> bool {
        match ask::<Work>(&self.host, ops::OP_CANCEL, json!({ "op": number })).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(operation = number, %error, "an operation is not told to stop");
                false
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        self.task.is_some_and(TaskHandle::is_cancelled)
    }

    fn is_left(&self) -> bool {
        self.poller.is_stopping() && self.is_cancelled()
    }

    async fn show(&self, op: &str, step: Option<String>, percent: Option<u64>, shown: &mut Shown) {
        let now = Some((step, percent));
        if shown.0 == now {
            return;
        }
        shown.0 = now;
        let step = shown.0.as_ref().and_then(|(step, _)| step.as_deref());
        if op == ops::IMAGE_PULL {
            let done = percent.unwrap_or_default().min(WHOLE);
            self.report(done, Some(WHOLE), PULLING).await;
        } else if let Some((_, done, words)) =
            STEPS.into_iter().find(|(name, ..)| Some(*name) == step)
        {
            self.report(done, Some(EVERY_STEP), words).await;
        } else if step.is_some_and(|step| step.starts_with(UNDO)) {
            self.report(0, None, UNDOING).await;
        }
    }

    async fn report(&self, done: u64, total: Option<u64>, words: &str) {
        let Some(task) = self.task else {
            return;
        };
        if let Err(error) = task.progress(done, total, Some(words)).await {
            tracing::warn!(%error, "the progress of an operation is not shown");
        }
    }
}

fn settled(outcome: Outcome) -> Ending {
    match outcome {
        Outcome {
            failed: Some(told), ..
        } if told.key == NOT_RETURNED => Ending::Refused(told),
        Outcome {
            failed: Some(told), ..
        } => {
            let mut params = told.params;
            params.insert("cause".to_owned(), json!(told.key));
            Ending::Refused(Told {
                key: ROLLED_BACK.to_owned(),
                params,
                refusals: Vec::new(),
            })
        }
        Outcome { done: Some(_), .. } => Ending::Done,
        Outcome {
            done: None,
            failed: None,
        } => Ending::Refused(Told::plain(ops::BAD_ANSWER)),
    }
}

fn is_passing(told: &Told) -> bool {
    PASSING.contains(&told.key.as_str())
}

fn is_answer_lost(error: &KeelError) -> bool {
    error.code() == ErrorCode::Unavailable || error.key() == BROKEN_FRAME
}

fn counted(error: &KeelError, unreached: u32) -> u32 {
    if error.key() == UNREACHABLE || !is_answer_lost(error) {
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
