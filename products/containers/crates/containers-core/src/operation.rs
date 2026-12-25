use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskHandle;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, TaskRunner, TaskSpec, Texts};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::types::{ErrorCode, Scope, TaskLink};
use keel_containers_servers::api::{STATE_CONNECTED, Server, Servers, is_agent_answering};
use keel_host::api::{Host, HostExecutor, Origin};
use keel_system::tasks::api::Drain;

use crate::actions::{ERROR_ID as NO_CONTAINER, ERROR_OFFER, ERROR_SERVER};
use crate::busy::{self, FRESH};
use crate::entity::{container, operation};
use crate::jobs::BUSY;
use crate::ops;
use crate::poll::{NOT_STARTED, POLLED, PRODUCT, Poller, Voice};
use crate::read::ask;
use crate::text::say;
use crate::wire::{Outcome, Told, Underway, Work};
use crate::words::Reason;

pub(crate) const RUN: &str = "containers.container.operation.run";
pub(crate) const CLOSE: &str = "containers.container.operation.close";
const CLASS: &str = "containers";
const ERROR_ID: &str = "containers.container.error.operation";
const ERROR_NOT_CONNECTED: &str = "containers.server.error.not_connected";
const LOST: &str = "containers.container.error.lost";
const EXPIRED: &str = "containers.container.error.expired";
const CANCELLED: &str = "containers.container.error.cancelled";
const STOPPED: &str = "containers.container.error.stopped";
const STALLED: &str = "containers.container.error.stalled";
const STUCK: &str = "containers.container.error.stuck";
const UNRECORDED: &str = "containers.container.error.unrecorded";
const ROLLED_BACK: &str = "containers.container.error.rolled_back";
const NOT_REVERTED: &str = "containers.container.error.not_reverted";
const NONE_RUNS: &str = "containers.container.error.none_runs";
const LOOK: &str = "systemctl status keel-containers.service";
const PULLING: &str = "containers.container.progress.pull";
const SAME: &str = "containers.container.progress.same";
const UNDOING: &str = "containers.container.progress.undo";
const NOT_UNDONE: &str = "containers.container.progress.stuck";
const NOT_RECORDED: &str = "containers.container.progress.unrecorded";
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
    (COMMIT, 5, "containers.container.progress.check"),
];
const EVERY_STEP: u64 = 6;
const COMMIT: &str = "commit";
const UNDO: &str = "undo-";
const WHOLE: u64 = 100;
const TICK: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(5 * 60);
const PULL_PATIENCE: Duration = Duration::from_secs(35 * 60);
const CHANGE_PATIENCE: Duration = Duration::from_secs(30 * 60);
const TRIES: u32 = 3;
const TRIES_TO_REACH: u32 = 6;
const STILL_FOR: TimeDelta = TimeDelta::minutes(16);
const KEPT_FOR: TimeDelta = TimeDelta::days(30);
const SHOWN_DIGITS: usize = 12;
const PRESENT: &str = "present";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersOperationState",
    rename_all = "lowercase"
)]
pub(crate) enum State {
    Waiting,
    Sent,
    Done,
    Failed,
    Lost,
    Cancelled,
}

impl State {
    pub(crate) fn as_str(self) -> &'static str {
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
    pub(crate) objects: Vec<String>,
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
    made: Option<Made>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersMade")]
struct Made {
    id: Option<String>,
    image: Option<String>,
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
    Done(Value),
    Same,
    Refused(Told),
    Lost,
    Stalled,
    Stuck(&'static str, Box<Told>),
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
    drain: &'a Drain,
    clock: &'a dyn Clock,
    texts: &'a dyn Texts,
    lang: &'a str,
    is_sent: bool,
    is_fresh: bool,
}

#[derive(Default, PartialEq)]
struct Sight {
    step: Option<String>,
    percent: Option<u64>,
    stuck: Option<String>,
}

#[derive(Default)]
struct Shown(Option<Sight>);

struct Still {
    step: Option<String>,
    since: DateTime<Utc>,
}

fn is_open_to(order: &Order) -> Result<()> {
    let state = order.server.state.as_str();
    let is_open = if order.op == ops::ENGINE_RESTART {
        is_agent_answering(state)
    } else {
        state == STATE_CONNECTED
    };
    if is_open {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_NOT_CONNECTED))
    }
}

pub(crate) async fn start<P>(call: &Call<P>, order: Order) -> Result<Accepted> {
    is_open_to(&order)?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let runner = call.require::<dyn TaskRunner>()?;
    let server = order.server.id.as_str();
    if !call.require::<dyn Servers>()?.lock(tx, server).await? {
        return Err(KeelError::not_found(ERROR_SERVER));
    }
    busy::freed(tx, server, &order.objects, runner.as_ref(), now).await?;
    operation::Entity::delete_many()
        .filter(operation::Column::CreatedAt.lt(now - KEPT_FOR))
        .exec(tx)
        .await?;
    let id = Id::generate().to_string();
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions([RUN, CLOSE, POLLED].map(str::to_owned).into());
    let task = runner
        .enqueue(
            tx,
            TaskSpec {
                function: RUN.to_owned(),
                params: serde_json::to_value(Chosen { id: id.clone() })?,
                principal,
                class: format!("{CLASS}:{server}:{}", order.name),
                resumable: true,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    let mut args = order.args;
    args["op"] = json!(id);
    operation::ActiveModel {
        id: Set(id.clone()),
        server_id: Set(server.to_owned()),
        function: Set(order.function.to_owned()),
        name: Set(order.name.clone()),
        op: Set(order.op.to_owned()),
        args: Set(args),
        state: Set(State::Waiting.as_str().to_owned()),
        error: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        object: Set(order.objects.into_iter().next()),
        task: Set(Some(task.to_string())),
    }
    .insert(tx)
    .await?;
    call.emit(&event_of(order.function), &json!({}))?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(Accepted {
        task: TaskLink { id: task },
        operation: id,
        name: order.name,
        server: order.server.name,
    })
}

fn event_of(function: &str) -> String {
    let about = function
        .rsplit_once('.')
        .map_or(function, |(about, _)| about);
    format!("{about}.operation")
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
    let mut row = load(db, &call.params().id).await?;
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
    let drain = call.require::<Drain>()?;
    let texts = call.require::<dyn Texts>()?;
    let lang = &call.principal().lang;
    let is_sent = row.state == State::Sent.as_str();
    let is_fresh = clock.now() - row.created_at < FRESH;
    if !is_sent {
        if let Some(task) = call.task().filter(|task| task.is_cancelled()) {
            if drain.is_quiesced()? {
                return Err(task.cancelled());
            }
            let reason = Reason::plain(CANCELLED);
            close(&voice, &row, State::Cancelled, Some(reason), None).await?;
            return Err(task.cancelled());
        }
        if !is_fresh {
            let reason = Reason::plain(EXPIRED);
            close(&voice, &row, State::Cancelled, Some(reason.clone()), None).await?;
            return Err(reason.error());
        }
        row.args = match addressed(db, &row).await? {
            Ok(args) => args,
            Err(reason) => {
                close(&voice, &row, State::Failed, Some(reason.clone()), None).await?;
                return Err(reason.error());
            }
        };
        sent(db, &row, clock.now()).await?;
    }
    let executor = call.require::<dyn HostExecutor>()?;
    let courier = Courier {
        host: executor.on(Origin::new(PRODUCT, call.principal(), call.request_id())),
        task: call.task(),
        drain: &drain,
        clock: clock.as_ref(),
        texts: texts.as_ref(),
        lang,
        is_sent,
        is_fresh,
    };
    let ending = courier.fulfil(&row).await;
    let named = |key: &str, more: &[(&str, &str)]| {
        let params = [("name", row.name.as_str())].into_iter();
        let params = params.chain(more.iter().copied());
        Some(Reason {
            key: key.to_owned(),
            params: params
                .map(|(name, value)| (name.to_owned(), json!(value)))
                .collect(),
        })
    };
    let mut made = None;
    let (state, reason) = match ending {
        Ending::Done(answer) => {
            made = made_by(&row, answer);
            (State::Done, None)
        }
        Ending::Same => {
            courier.report(WHOLE, Some(WHOLE), SAME).await;
            (State::Done, None)
        }
        Ending::Left => return Err(cut_short(call)),
        Ending::Stopped => (State::Cancelled, Some(Reason::plain(STOPPED))),
        Ending::Refused(told) => {
            let told = if row.op == ops::UPDATE_REVERT {
                of_revert(told, &row)
            } else {
                told
            };
            let reason = Reason::of(told, texts.as_ref(), lang);
            (State::Failed, Some(reason))
        }
        Ending::Lost => (State::Lost, named(LOST, &[])),
        Ending::Stalled => (State::Lost, named(STALLED, &[("command", LOOK)])),
        Ending::Stuck(key, told) => {
            let cause = courier.words_of(*told);
            let more = [("cause", cause.as_str()), ("command", LOOK)];
            (State::Lost, named(key, &more))
        }
    };
    close(&voice, &row, state, reason.clone(), made).await?;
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

async fn addressed(db: &Db, row: &operation::Model) -> Result<std::result::Result<Value, Reason>> {
    let mut args = row.args.clone();
    let Some(id) = busy::container_in(row) else {
        return Ok(Ok(args));
    };
    let Some(found) = container::Entity::find_by_id(id).one(db).await? else {
        return Ok(Err(Reason::plain(NO_CONTAINER)));
    };
    let which = match (&found.engine_id, found.number) {
        (Some(id), _) => Some(("id", json!(id))),
        (None, Some(number)) if row.op == ops::REMOVE => Some(("number", json!(number))),
        (None, _) => None,
    };
    let Some((kind, value)) = which else {
        return Ok(Err(Reason {
            key: ERROR_OFFER.to_owned(),
            params: Map::from_iter([("name".to_owned(), json!(row.name))]),
        }));
    };
    if row.op == ops::REMOVE {
        args["container"] = json!({ kind: value });
    } else {
        args[kind] = value;
    }
    if row.op == ops::UPDATE_START {
        args["former"] = json!(found.digest);
    }
    if row.op == ops::UPDATE_REVERT {
        args[PRESENT] = json!(version_of(&found));
    }
    Ok(Ok(args))
}

fn version_of(row: &container::Model) -> String {
    let digest = row.digest.as_deref();
    let digits = digest.and_then(|digest| digest.split_once(':')?.1.get(..SHOWN_DIGITS));
    match digits {
        Some(digits) => format!("{} ({digits})", row.image),
        None => row.image.clone(),
    }
}

fn of_revert(mut told: Told, row: &operation::Model) -> Told {
    let key = match told.key.as_str() {
        ROLLED_BACK => NOT_REVERTED,
        NOT_RETURNED => NONE_RUNS,
        _ => return told,
    };
    key.clone_into(&mut told.key);
    let present = row.args[PRESENT].as_str().unwrap_or(&row.name);
    told.params.insert(PRESENT.to_owned(), json!(present));
    told
}

fn made_by(row: &operation::Model, answer: Value) -> Option<Made> {
    busy::container_in(row)?;
    match serde_json::from_value(answer) {
        Ok(made) => Some(made),
        Err(error) => {
            tracing::warn!(operation = row.id, %error, "it is not told which container was made");
            None
        }
    }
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
            return self
                .change(&Errand {
                    args: json!({ "op": row.id, "id": row.args["id"] }),
                    ..errand
                })
                .await;
        }
        match self.carry(&errand).await {
            Ok(answer) => Ending::Done(answer),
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
        let mut still = Still {
            step: None,
            since: self.clock.now(),
        };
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
                Ok(Underway { step, stuck, .. }) => {
                    unreached = 0;
                    if still.is_over(step.as_ref(), self.clock.now()) {
                        let key = if step.as_deref() == Some(COMMIT) {
                            UNRECORDED
                        } else {
                            STUCK
                        };
                        return stuck
                            .map_or(Ending::Stalled, |told| Ending::Stuck(key, Box::new(told)));
                    }
                    let sight = Sight {
                        step,
                        percent: None,
                        stuck: stuck.map(|told| self.words_of(told)),
                    };
                    self.show(ops::UPDATE_STATE, sight, &mut shown).await;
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
            let is_cancelled = self.is_cancelled();
            if self.is_left() {
                return Err(Ending::Left);
            }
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
                    let sight = Sight {
                        step,
                        percent,
                        stuck: None,
                    };
                    self.show(errand.op, sight, &mut shown).await;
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
        self.drain.is_quiesced().unwrap_or_else(|error| {
            tracing::warn!(%error, "it is not known whether the tasks are being stopped");
            false
        })
    }

    fn words_of(&self, told: Told) -> String {
        Reason::of(told, self.texts, self.lang).spoken(self.texts, self.lang)
    }

    async fn show(&self, op: &str, sight: Sight, shown: &mut Shown) {
        if shown.0.as_ref() == Some(&sight) {
            return;
        }
        let step = sight.step.as_deref();
        if op == ops::IMAGE_PULL {
            let done = sight.percent.unwrap_or_default().min(WHOLE);
            self.report(done, Some(WHOLE), PULLING).await;
        } else if let Some(cause) = &sight.stuck {
            let told = json!({ "cause": cause });
            let (done, total, key) = if step == Some(COMMIT) {
                (EVERY_STEP - 1, Some(EVERY_STEP), NOT_RECORDED)
            } else {
                (0, None, NOT_UNDONE)
            };
            let words = say(self.texts, self.lang, key, told);
            self.report(done, total, &words).await;
        } else if let Some((_, done, words)) =
            STEPS.into_iter().find(|(name, ..)| Some(*name) == step)
        {
            self.report(done, Some(EVERY_STEP), words).await;
        } else if step.is_some_and(|step| step.starts_with(UNDO)) {
            self.report(0, None, UNDOING).await;
        }
        shown.0 = Some(sight);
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

impl Still {
    fn is_over(&mut self, step: Option<&String>, now: DateTime<Utc>) -> bool {
        if self.step.as_ref() != step {
            self.step = step.cloned();
            self.since = now;
        }
        now - self.since >= STILL_FOR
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
        Outcome {
            done: Some(done), ..
        } => Ending::Done(done),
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
        args: Set(row.args.clone()),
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
    made: Option<Made>,
) -> Result<()> {
    let closing = Closing {
        id: row.id.clone(),
        outcome,
        reason,
        made,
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
            if params.outcome == State::Done
                && let Some(id) = busy::container_in(&row)
                && let Some(made) = &params.made
            {
                renumber(tx, id, made).await?;
            }
            call.emit(&event_of(&row.function), &json!({}))?;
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

async fn renumber(tx: &Db, container: &str, made: &Made) -> Result<()> {
    let Some(engine_id) = &made.id else {
        return Ok(());
    };
    let mut row = container::Entity::update_many()
        .col_expr(container::Column::EngineId, Expr::value(engine_id.as_str()));
    if let Some(image) = &made.image {
        row = row.col_expr(container::Column::Digest, Expr::value(image.as_str()));
    }
    row.filter(container::Column::Id.eq(container))
        .exec(tx)
        .await?;
    Ok(())
}
