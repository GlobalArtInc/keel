pub(crate) mod stack;

use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, SecretCipher, TaskRunner, TaskSpec, Texts};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskHandle, TaskStop};
use keel::types::{Scope, TaskLink, TaskState, TaskTitle};
use keel_containers_rules::names::{Digest, ImageRef};
use keel_containers_rules::spec::Spec;
use keel_containers_servers::api::{Server, Servers, is_agent_answering};
use keel_host::api::Host;
use keel_system::cron::api::{JobRun, JobRunExt};
use keel_system::tasks::api::Drain;

use crate::actions::{self, ERROR_ID as NO_CONTAINER, ERROR_OFFER, ERROR_SERVER};
use crate::api::{Publications, StackLedger};
use crate::busy::{self, FRESH};
use crate::clean;
use crate::create::{self, Creation, Values};
use crate::entity::{Names, container, operation};
use crate::files;
use crate::jobs::{BUSY, OTHER};
use crate::offers::takes_actions;
use crate::ops;
use crate::poll::{NOT_STARTED, POLLED, Poller, Voice};
use crate::ports;
use crate::reach::{self, Fate, Reach, fate_of};
use crate::read::ask;
use crate::registry::login::{Access, credentials};
use crate::text::say;
use crate::wire::{Outcome, Told, Underway, Work};
use crate::words::{Reason, SEVERAL};
use stack::Trail;

pub(crate) const RUN: &str = "containers.container.operation.run";
pub(crate) const CLOSE: &str = "containers.container.operation.close";
const CLASS: &str = "containers";
const ERROR_ID: &str = "containers.container.error.operation";
const ERROR_NOT_CONNECTED: &str = "containers.server.error.not_connected";
const LOST: &str = "containers.container.error.lost";
const EXPIRED: &str = "containers.container.error.expired";
const RECREATED: &str = "containers.container.error.recreated";
const CANCELLED: &str = "containers.container.error.cancelled";
const STOPPED: &str = "containers.container.error.stopped";
const STALLED: &str = "containers.container.error.stalled";
const STUCK: &str = "containers.container.error.stuck";
const UNRECORDED: &str = "containers.container.error.unrecorded";
const ROLLED_BACK: &str = "containers.container.error.rolled_back";
const NOT_REVERTED: &str = "containers.container.error.not_reverted";
const NONE_RUNS: &str = "containers.container.error.none_runs";
const LOGIN_CHANGED: &str = "containers.container.error.login_changed";
const NO_VALUES: &str = "containers.container.error.no_values";
const NO_CONTENT: &str = "containers.container.error.no_content";
const NO_STACK_VALUES: &str = "containers.container.error.stack_no_values";
const LEFT: &str = "containers.container.error.left";
const LEFT_VOLUME: &str = "containers.container.left.volume";
const LEFT_NETWORK: &str = "containers.container.left.network";
const LEFT_CONTAINER: &str = "containers.container.left.container";
const LOOK: &str = "systemctl status keel-containers.service";
const PULLING: &str = "containers.container.progress.pull";
const MAKING_VOLUMES: &str = "containers.container.progress.volumes";
const MAKING_NETWORK: &str = "containers.container.progress.network";
const MAKING: &str = "containers.container.progress.create";
const SAME: &str = "containers.container.progress.same";
const UNDOING: &str = "containers.container.progress.undo";
const NOT_UNDONE: &str = "containers.container.progress.stuck";
const NOT_RECORDED: &str = "containers.container.progress.unrecorded";
const SERVICE: &str = "containers.container.progress.service";
const UNPUBLISHING: &str = "containers.container.progress.unpublish";
const OF_CONTAINERS: &str = "containers.container.operation";
const OF_MODULE: &str = "containers.";
const OF_TASKS: &str = "containers.task.";
pub(crate) const TITLED: [&str; 27] = [
    create::CREATE,
    actions::START,
    actions::STOP,
    actions::RESTART,
    actions::UPDATE,
    actions::REVERT,
    actions::REMOVE,
    ports::ADD,
    ports::EDIT,
    ports::OPEN,
    ports::CLOSE,
    ports::REMOVE,
    files::ADD,
    files::EDIT,
    files::REMOVE,
    actions::IMAGE_PULL,
    actions::IMAGE_REMOVE,
    actions::VOLUME_CREATE,
    actions::VOLUME_REMOVE,
    actions::NETWORK_CREATE,
    actions::NETWORK_REMOVE,
    actions::ENGINE_RESTART,
    "containers.stack.apply",
    "containers.stack.start",
    "containers.stack.stop",
    "containers.stack.restart",
    "containers.stack.remove",
];
const NOT_FOUND: &str = "containers.failed.not_found";
const EXISTS: &str = "containers.failed.exists";
const ENGINE_REFUSED: &str = "containers.failed.engine_refused";
const NAME_SERVER: &str = "containers.failed.name_server";
const FAILED: &str = "containers.failed.";
const BEFORE_MADE: [&str; 8] = [
    BUSY,
    EXISTS,
    SEVERAL,
    "containers.failed.image_volume",
    "containers.failed.no_image",
    "containers.failed.no_volume",
    "containers.failed.user_numbers",
    "containers.failed.volume_not_local",
];
const NOT_A_CHANGE: &str = "containers.failed.not_a_change";
const NOT_RETURNED: &str = "containers.failed.not_returned";
const INTERRUPTED: &str = "containers.failed.interrupted";
const UNREACHABLE: &str = "host.error.unreachable";
const NO_ROOM: &str = "host.error.busy";
const MAY_COME_BACK: [&str; 3] = [NO_ROOM, "host.error.timeout", UNREACHABLE];
const PASSING: [&str; 4] = [
    BUSY,
    "containers.failed.engine_broken",
    "containers.failed.engine_off",
    "containers.failed.engine_silent",
];
const STEPS: [(&str, u64, &str); 6] = [
    ("stop", 0, "containers.container.progress.stop"),
    ("rename", 1, "containers.container.progress.stop"),
    ("create", 2, MAKING),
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
const UNPUBLISH_PATIENCE: TimeDelta = TimeDelta::minutes(10);
const TRIES: u32 = 3;
const TRIES_TO_REACH: u32 = 6;
const TIME_TO_COME_BACK: Duration = Duration::from_secs(5 * 60);
const STILL_FOR: TimeDelta = TimeDelta::minutes(16);
const KEPT_FOR: TimeDelta = TimeDelta::days(30);
const SHOWN_DIGITS: usize = 12;
const PRESENT: &str = "present";
const ASKED: &str = "asked";
pub(crate) const GIVEN: &str = "given";
const CREDENTIALS: &str = "credentials";

#[derive(Default)]
struct Silence {
    tries: u32,
    since: Option<Instant>,
}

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
pub struct Accepted {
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
    #[serde(default)]
    begun: bool,
    #[serde(default)]
    only_waiting: bool,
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
    reference: ImageRef,
    former: Option<String>,
    pull: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Pull {
    reference: ImageRef,
}

enum Ending {
    Done(Value),
    Same,
    Unsent(Told),
    Refused(Told),
    Doubtful(Told),
    Lost,
    Stalled,
    Stuck(&'static str, Box<Told>),
    Stopped,
    Left,
}

enum Hidden<'a> {
    Nothing,
    Login(&'a ImageRef, &'a OnceLock<Access>),
    Values(Option<&'a str>),
    File {
        sealed: Option<&'a str>,
        name: &'a str,
    },
    OfService {
        sealed: Option<&'a str>,
        service: &'a str,
        spec: &'a Spec,
    },
}

struct Errand<'a> {
    op: &'a str,
    number: &'a str,
    args: Value,
    patience: Duration,
    hidden: Hidden<'a>,
}

#[derive(Clone, Copy)]
struct Courier<'a> {
    call: &'a Call<Chosen>,
    host: &'a Host<'a>,
    task: Option<&'a TaskHandle>,
    drain: &'a Drain,
    clock: &'a dyn Clock,
    texts: &'a dyn Texts,
    lang: &'a str,
    is_sent: bool,
    is_fresh: bool,
    service: Option<Place>,
}

#[derive(Clone, Copy)]
struct Place {
    number: usize,
    count: usize,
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
        takes_actions(state)
    };
    if is_open {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_NOT_CONNECTED))
    }
}

pub(crate) fn title_key(function: &str) -> String {
    let about = function.strip_prefix(OF_MODULE).unwrap_or(function);
    format!("{OF_TASKS}{about}")
}

fn title_of(order: &Order) -> Result<TaskTitle> {
    debug_assert!(
        TITLED.contains(&order.function),
        "the task of {} has no words",
        order.function
    );
    let title = TaskTitle::new(title_key(order.function))?;
    Ok(title.with("name", order.name.as_str())?)
}

pub(crate) async fn start<P>(call: &Call<P>, order: Order) -> Result<Accepted> {
    start_with(call, order, None).await
}

pub(crate) async fn start_with<P>(
    call: &Call<P>,
    order: Order,
    values_sealed: Option<String>,
) -> Result<Accepted> {
    reach::admit(call, &order.server)?;
    is_open_to(&order)?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let runner = call.require::<dyn TaskRunner>()?;
    let server = order.server.id.as_str();
    if !call.require::<dyn Servers>()?.lock(tx, server).await? {
        return Err(KeelError::not_found(ERROR_SERVER));
    }
    let freed = busy::freed(tx, server, &order.objects, runner.as_ref(), now).await?;
    for (row, state) in freed.iter().filter(|(row, _)| row.op == stack::OP) {
        stack::told_of(call, row, *state).await?;
    }
    operation::Entity::delete_many()
        .filter(operation::Column::CreatedAt.lt(now - KEPT_FOR))
        .exec(tx)
        .await?;
    forget_values(tx, now).await?;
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
                sequence: Vec::new(),
                resumable: true,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    runner.title(tx, task, title_of(&order)?).await?;
    let mut args = order.args;
    args["op"] = json!(id);
    let mut objects = order.objects.into_iter();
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
        object: Set(objects.next()),
        task: Set(Some(task.to_string())),
        values_sealed: Set(values_sealed),
        also: Set(Names(objects.collect())),
    }
    .insert(tx)
    .await?;
    announce(call, order.function, order.op)?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(Accepted {
        task: TaskLink { id: task },
        operation: id,
        name: order.name,
        server: order.server.name,
    })
}

pub(crate) async fn forget_values(db: &Db, now: DateTime<Utc>) -> Result<()> {
    operation::Entity::update_many()
        .col_expr(
            operation::Column::ValuesSealed,
            Expr::value(Option::<String>::None),
        )
        .filter(operation::Column::ValuesSealed.is_not_null())
        .filter(operation::Column::UpdatedAt.lt(now - FRESH))
        .exec(db)
        .await?;
    Ok(())
}

fn event_of(function: &str) -> String {
    let about = function
        .rsplit_once('.')
        .map_or(function, |(about, _)| about);
    format!("{about}.operation")
}

fn announce<P>(call: &Call<P>, function: &str, op: &str) -> Result<()> {
    call.emit(&event_of(function), &json!({}))?;
    if op == stack::OP {
        call.emit(OF_CONTAINERS, &json!({}))?;
    }
    Ok(())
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
    let is_fresh = clock.now() - row.updated_at < FRESH;
    let mut server = server_in(call, &row).await?;
    let mut reach = Reach::of(call, &server);
    for _ in 1..TRIES_TO_REACH {
        if !is_sent || reach.is_ok() {
            break;
        }
        if is_left(&drain) {
            return Err(left_for_later(call));
        }
        sleep(PAUSE).await;
        server = server_in(call, &row).await?;
        reach = Reach::of(call, &server);
    }
    let reach = match reach {
        Ok(reach) => reach,
        Err(error) => return Err(cut_off(call, &voice, &row, error).await?),
    };
    if !is_sent {
        halted(call, &voice, &row).await?;
        if !is_fresh {
            let reason = Reason::plain(EXPIRED);
            let closing = Closing::of(&row, State::Cancelled, Some(reason.clone()));
            close(&voice, closing).await?;
            return Err(reason.error());
        }
        let awaited = match row.op.as_str() {
            ops::REMOVE => vec![row.name.clone()],
            stack::OP => stack::awaits(&row)?,
            _ => Vec::new(),
        };
        wait_for_ports(call, &voice, clock.as_ref(), &row, &awaited).await?;
        row.args = match addressed(db, &row).await? {
            Ok(args) => args,
            Err(reason) => {
                let closing = Closing::of(&row, State::Failed, Some(reason.clone()));
                close(&voice, closing).await?;
                return Err(reason.error());
            }
        };
        sent(db, &row, clock.now()).await?;
    } else if is_fresh {
        gone_on(db, &row, clock.now()).await?;
    }
    let host = reach.host();
    let courier = Courier {
        call,
        host: &host,
        task: call.task(),
        drain: &drain,
        clock: clock.as_ref(),
        texts: texts.as_ref(),
        lang,
        is_sent,
        is_fresh,
        service: None,
    };
    let mut left = Vec::new();
    let mut trail = None;
    let ending = if row.op == stack::OP {
        let (ending, passed) = courier.go_through(&row, &mut left).await?;
        trail = Some(passed);
        ending
    } else {
        courier.fulfil(&row, &mut left).await
    };
    let subject = trail.as_ref().map_or(row.name.as_str(), Trail::name);
    let named = |key: &str, more: &[(&str, &str)]| {
        let params = [("name", subject)].into_iter();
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
        Ending::Left => return Err(left_for_later(call)),
        Ending::Stopped => (State::Cancelled, Some(Reason::plain(STOPPED))),
        Ending::Unsent(told) | Ending::Refused(told) | Ending::Doubtful(told) => {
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
    let reason = reason.map(|reason| {
        let reason = match &trail {
            Some(trail) => trail.told(&reason, texts.as_ref(), lang),
            None => reason,
        };
        if left.is_empty() {
            return reason;
        }
        let cause = reason.spoken(texts.as_ref(), lang);
        let left: Vec<String> = left
            .iter()
            .map(|one| one.spoken(texts.as_ref(), lang))
            .collect();
        Reason {
            key: LEFT.to_owned(),
            params: Map::from_iter([
                ("cause".to_owned(), json!(cause)),
                (
                    "left".to_owned(),
                    json!(stack::some_of(&left, texts.as_ref(), lang)),
                ),
            ]),
        }
    });
    let has_other_ports = [ops::CHANGE, ops::UPDATE_REVERT].contains(&row.op.as_str());
    if trail.is_some() || has_other_ports {
        read_again(poller, db, &server, &voice).await;
    }
    let closing = Closing {
        made,
        begun: trail.as_ref().is_some_and(Trail::is_begun),
        ..Closing::of(&row, state, reason.clone())
    };
    close(&voice, closing).await?;
    if state == State::Cancelled {
        return Err(cut_short(call));
    }
    if trail.is_none() {
        read_again(poller, db, &server, &voice).await;
    }
    match reason {
        None => Ok(Done {
            id: row.id,
            name: row.name,
        }),
        Some(reason) => Err(reason.error()),
    }
}

async fn server_in(call: &Call<Chosen>, row: &operation::Model) -> Result<Server> {
    call.require::<dyn Servers>()?
        .get(call.db(), &row.server_id)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_SERVER))
}

async fn cut_off(
    call: &Call<Chosen>,
    voice: &Voice,
    row: &operation::Model,
    error: KeelError,
) -> Result<KeelError> {
    tracing::warn!(operation = row.id, %error, "there is no way to the server of an operation");
    if row.state == State::Sent.as_str() {
        let reason = kept(LOST, &row.name);
        let closing = Closing {
            begun: row.op == stack::OP && stack::may_have_begun(row)?,
            ..Closing::of(row, State::Lost, Some(reason.clone()))
        };
        close(voice, closing).await?;
        return Ok(reason.error());
    }
    halted(call, voice, row).await?;
    let reason = Reason {
        key: error.key().to_owned(),
        params: error.params().clone(),
    };
    close(voice, Closing::of(row, State::Failed, Some(reason))).await?;
    Ok(error)
}

async fn read_again(poller: &Poller, db: &Db, server: &Server, voice: &Voice) {
    if let Err(error) = poller.refresh(db, server, voice).await {
        tracing::warn!(
            server = server.name,
            error = %error,
            "the containers were not read again after an operation"
        );
    }
}

fn is_left(drain: &Drain) -> bool {
    drain.is_quiesced().unwrap_or_else(|error| {
        tracing::warn!(%error, "it is not known whether the tasks are being stopped");
        false
    })
}

fn left_for_later(call: &Call<Chosen>) -> KeelError {
    call.task().map_or_else(
        || KeelError::unavailable(NOT_STARTED),
        |task| task.stopped(TaskStop::Interrupted),
    )
}

fn cut_short(call: &Call<Chosen>) -> KeelError {
    call.task().map_or_else(
        || KeelError::unavailable(NOT_STARTED),
        TaskHandle::cancelled,
    )
}

async fn halted(call: &Call<Chosen>, voice: &Voice, row: &operation::Model) -> Result<()> {
    let Some(task) = call.task() else {
        return Ok(());
    };
    let Some(stop) = task.stop() else {
        return Ok(());
    };
    if stop == TaskStop::Cancelled {
        let reason = Reason::plain(CANCELLED);
        close(voice, Closing::of(row, State::Cancelled, Some(reason))).await?;
    }
    Err(task.stopped(stop))
}

async fn wait_for_ports(
    call: &Call<Chosen>,
    voice: &Voice,
    clock: &dyn Clock,
    row: &operation::Model,
    containers: &[String],
) -> Result<()> {
    let publications = call.require::<dyn Publications>()?;
    let since = clock.now();
    let mut told: Option<String> = None;
    loop {
        let freed = all_free(publications.as_ref(), call.db(), &row.server_id, containers).await;
        if freed.is_err() || told.is_some() {
            halted(call, voice, row).await?;
        }
        let Err(error) = freed else {
            return Ok(());
        };
        if clock.now() - since >= UNPUBLISH_PATIENCE {
            let reason = Reason {
                key: error.key().to_owned(),
                params: error.params().clone(),
            };
            close(voice, Closing::of(row, State::Failed, Some(reason))).await?;
            return Err(error);
        }
        if told.is_none()
            && let Some(task) = call.task()
        {
            progress(task, 0, None, UNPUBLISHING).await;
        }
        if told.as_deref() != Some(error.key()) {
            tracing::info!(operation = row.id, %error, "an operation waits for the ports to be let go");
            told = Some(error.key().to_owned());
        }
        sleep(TICK).await;
    }
}

async fn all_free(
    publications: &dyn Publications,
    db: &Db,
    server: &str,
    containers: &[String],
) -> Result<()> {
    let mut first = None;
    for container in containers {
        if let Err(error) = publications.free(db, server, container).await {
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}

async fn progress(task: &TaskHandle, done: u64, total: Option<u64>, words: &str) {
    if let Err(error) = task.progress(done, total, Some(words)).await {
        tracing::warn!(%error, "the progress of an operation is not shown");
    }
}

pub(crate) fn asked_for(row: &container::Model) -> Value {
    json!({ ASKED: { "id": row.engine_id, "number": row.number } })
}

fn is_still(asked: &Value, found: &container::Model) -> bool {
    match (asked["id"].as_str(), &found.engine_id) {
        (Some(asked), Some(found)) => asked == found,
        _ => asked["number"].as_i64() == found.number,
    }
}

async fn addressed(db: &Db, row: &operation::Model) -> Result<std::result::Result<Value, Reason>> {
    let mut args = row.args.clone();
    let Some(id) = busy::container_in(row) else {
        return Ok(Ok(args));
    };
    let Some(found) = container::Entity::find_by_id(id).one(db).await? else {
        return Ok(Err(Reason::plain(NO_CONTAINER)));
    };
    let refused = |key: &str| Reason {
        key: key.to_owned(),
        params: Map::from_iter([("name".to_owned(), json!(row.name))]),
    };
    let asked = args.as_object_mut().and_then(|args| args.remove(ASKED));
    if asked.is_some_and(|asked| !is_still(&asked, &found)) {
        let key = if row.op == ops::REMOVE {
            RECREATED
        } else {
            ports::CHANGED
        };
        return Ok(Err(refused(key)));
    }
    let which = match (&found.engine_id, found.number) {
        (Some(id), _) => Some(("id", json!(id))),
        (None, Some(number)) if row.op == ops::REMOVE => Some(("number", json!(number))),
        (None, _) => None,
    };
    let Some((kind, value)) = which else {
        return Ok(Err(refused(ERROR_OFFER)));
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
    match serde_json::from_value::<Made>(answer) {
        Ok(mut made) => {
            for text in [&mut made.id, &mut made.image].into_iter().flatten() {
                clean::plain(text);
            }
            Some(made)
        }
        Err(error) => {
            tracing::warn!(operation = row.id, %error, "it is not told which container was made");
            None
        }
    }
}

fn written<T: DeserializeOwned>(row: &operation::Model) -> Result<T, Ending> {
    serde_json::from_value(row.args.clone()).map_err(|error| {
        tracing::error!(operation = row.id, %error, "an operation is not written as it should be");
        Ending::Refused(Told::plain(ops::BAD_ANSWER))
    })
}

fn errand_of(row: &operation::Model, args: Value) -> Errand<'_> {
    Errand {
        op: &row.op,
        number: &row.id,
        args,
        patience: PATIENCE,
        hidden: Hidden::Nothing,
    }
}

fn kept(key: &str, name: &str) -> Reason {
    Reason {
        key: key.to_owned(),
        params: Map::from_iter([("name".to_owned(), json!(name))]),
    }
}

impl Courier<'_> {
    async fn fulfil(&self, row: &operation::Model, left: &mut Vec<Reason>) -> Ending {
        let ending = match row.op.as_str() {
            ops::IMAGE_PULL => self.pull_alone(row).await,
            ops::UPDATE_START => self.update(row).await,
            ops::CREATE => self.create(row, left).await,
            ops::UPDATE_REVERT => {
                let args = json!({ "op": row.id, "id": row.args["id"] });
                Ok(self.change(&errand_of(row, args)).await)
            }
            ops::CHANGE => {
                let args = json!({
                    "op": row.id,
                    "id": row.args["id"],
                    "ports": row.args["ports"],
                    "files": row.args["files"],
                });
                let hidden = match row.args.get(GIVEN) {
                    Some(name) => Hidden::File {
                        sealed: row.values_sealed.as_deref(),
                        name: name.as_str().unwrap_or_default(),
                    },
                    None => Hidden::Nothing,
                };
                let errand = Errand {
                    hidden,
                    ..errand_of(row, args)
                };
                Ok(self.change(&errand).await)
            }
            _ => {
                let errand = errand_of(row, row.args.clone());
                self.carry(&errand).await.map(Ending::Done)
            }
        };
        ending.unwrap_or_else(|ending| ending)
    }

    async fn pull_alone(&self, row: &operation::Model) -> Result<Ending, Ending> {
        let asked: Pull = written(row)?;
        self.pull(&row.id, &asked.reference).await.map(Ending::Done)
    }

    async fn update(&self, row: &operation::Model) -> Result<Ending, Ending> {
        let asked: Update = written(row)?;
        let digest = self.pulled(row, &asked.pull, &asked.reference).await?;
        if asked.former.as_deref() == Some(digest.as_str()) {
            return Ok(Ending::Same);
        }
        let args = json!({
            "op": row.id,
            "id": asked.id,
            "reference": asked.reference,
            "digest": digest,
        });
        Ok(self.change(&errand_of(row, args)).await)
    }

    async fn create(
        &self,
        row: &operation::Model,
        left: &mut Vec<Reason>,
    ) -> Result<Ending, Ending> {
        let mut asked: Creation = written(row)?;
        let reference = &asked.spec.image.reference;
        let digest = self.pulled(row, &asked.pull, reference).await?;
        asked.spec.image.digest = Some(digest);
        for volume in &asked.volumes {
            self.report(0, None, MAKING_VOLUMES).await;
            let args = json!({ "op": volume.op, "name": volume.name });
            match self.make(ops::VOLUME_CREATE, &volume.op, args).await {
                Ok(_) => left.push(kept(LEFT_VOLUME, volume.name.as_str())),
                Err(Ending::Refused(told)) if told.key == EXISTS => {}
                Err(ending) => return Err(ending),
            }
        }
        if let Some(network) = &asked.network {
            self.report(0, None, MAKING_NETWORK).await;
            let args = json!({ "op": network.op, "name": network.name, "internal": false });
            self.make(ops::NETWORK_CREATE, &network.op, args).await?;
            left.push(kept(LEFT_NETWORK, network.name.as_str()));
        }
        self.report(0, None, MAKING).await;
        let args = json!({
            "op": row.id,
            "stack": null,
            "service": null,
            "spec": asked.spec,
            "files": [],
            "start": true,
        });
        let made = self
            .carry(&Errand {
                hidden: Hidden::Values(row.values_sealed.as_deref()),
                ..errand_of(row, args)
            })
            .await;
        if made.as_ref().is_err_and(may_leave_a_container) {
            left.push(kept(LEFT_CONTAINER, asked.spec.name.as_str()));
        }
        made.map(Ending::Done)
    }

    async fn make(&self, op: &str, number: &str, args: Value) -> Result<Value, Ending> {
        self.carry(&Errand {
            op,
            number,
            args,
            patience: PATIENCE,
            hidden: Hidden::Nothing,
        })
        .await
    }

    async fn pulled(
        &self,
        row: &operation::Model,
        number: &str,
        reference: &ImageRef,
    ) -> Result<Digest, Ending> {
        let answer = self.pull(number, reference).await?;
        let digest = answer.get("image").and_then(Value::as_str);
        digest
            .and_then(|digest| Digest::new(digest).ok())
            .ok_or_else(|| {
                tracing::error!(operation = row.id, "an image is pulled without a digest");
                Ending::Refused(Told::plain(ops::BAD_ANSWER))
            })
    }

    async fn pull(&self, number: &str, reference: &ImageRef) -> Result<Value, Ending> {
        let access = OnceLock::new();
        let errand = Errand {
            op: ops::IMAGE_PULL,
            number,
            args: json!({ "op": number, "reference": reference, CREDENTIALS: null }),
            patience: PULL_PATIENCE,
            hidden: Hidden::Login(reference, &access),
        };
        self.carry(&errand).await.map_err(|ending| match ending {
            Ending::Refused(told) if told.key == OTHER => Ending::Refused(Told {
                key: LOGIN_CHANGED.to_owned(),
                params: Map::from_iter([("registry".to_owned(), json!(reference.registry()))]),
                refusals: Vec::new(),
            }),
            Ending::Refused(told)
                if [ENGINE_REFUSED, NAME_SERVER, NOT_FOUND].contains(&told.key.as_str()) =>
            {
                let doubt = access.get().and_then(|access| access.doubt);
                Ending::Refused(doubt.map_or(told, Told::plain))
            }
            ending => ending,
        })
    }

    async fn change(&self, errand: &Errand<'_>) -> Ending {
        let mut silence = Silence::default();
        let refused = match self.carry_on(errand, &mut silence).await {
            Ok(_) | Err(Ending::Lost) => None,
            Err(Ending::Refused(told)) => Some(told),
            Err(ending) => return ending,
        };
        silence.tries = 0;
        match (self.settle(errand.number, silence).await, refused) {
            (None, Some(told)) => Ending::Refused(told),
            (Some(Ending::Lost), Some(told)) => Ending::Doubtful(told),
            (settled, _) => settled.unwrap_or(Ending::Lost),
        }
    }

    async fn settle(&self, number: &str, mut silence: Silence) -> Option<Ending> {
        let until = Instant::now() + CHANGE_PATIENCE;
        let mut shown = Shown::default();
        let mut still = Still {
            step: None,
            since: self.clock.now(),
        };
        loop {
            if self.is_left() {
                return Some(Ending::Left);
            }
            let asked = json!({ "op": number });
            let answer = ask::<Underway>(self.host, ops::UPDATE_STATE, asked).await;
            silence.heard(&answer);
            let mut is_silent = false;
            let pause = match answer {
                Ok(Underway {
                    outcome: Some(outcome),
                    ..
                }) => return Some(settled(outcome, self.texts)),
                Ok(Underway { step, stuck, .. }) => {
                    silence.tries = 0;
                    if still.is_over(step.as_ref(), self.clock.now()) {
                        let key = if step.as_deref() == Some(COMMIT) {
                            UNRECORDED
                        } else {
                            STUCK
                        };
                        return Some(
                            stuck
                                .map_or(Ending::Stalled, |told| Ending::Stuck(key, Box::new(told))),
                        );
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
                        return None;
                    }
                    tracing::warn!(operation = number, %error, "the state of an update is not known yet");
                    is_silent = silence.is_too_long(&error, true, Instant::now());
                    PAUSE
                }
            };
            if is_silent || Instant::now() >= until {
                return Some(Ending::Lost);
            }
            sleep(pause).await;
        }
    }

    async fn carry(&self, errand: &Errand<'_>) -> Result<Value, Ending> {
        self.carry_on(errand, &mut Silence::default()).await
    }

    async fn carry_on(&self, errand: &Errand<'_>, silence: &mut Silence) -> Result<Value, Ending> {
        let until = Instant::now() + errand.patience;
        let in_the_background = ops::is_in_the_background(errand.op);
        let mut is_sent = self.is_sent;
        let mut is_begun = false;
        let mut last = None;
        let mut is_told_to_stop = false;
        let mut shown = Shown::default();
        let mut refused = 0;
        loop {
            let is_cancelled = self.is_cancelled();
            if self.is_left() {
                return Err(Ending::Left);
            }
            if is_cancelled && !is_sent {
                if !is_begun {
                    return Err(Ending::Stopped);
                }
                is_sent = true;
            }
            if is_cancelled && !is_told_to_stop && errand.op == ops::IMAGE_PULL {
                is_told_to_stop = self.tell_to_stop(errand.number).await;
            }
            let answer = if is_sent {
                ask::<Work>(self.host, ops::OP_WAIT, json!({ "op": errand.number })).await
            } else {
                let args = self.filled(errand).await.map_err(Ending::Refused)?;
                self.send(errand.op, args).await
            };
            silence.heard(&answer);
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
                    silence.tries = 0;
                    sleep(TICK).await;
                }
                Ok(Work::Refused { failure }) => {
                    if is_told_to_stop && failure.key == INTERRUPTED {
                        return Err(Ending::Stopped);
                    }
                    is_begun |= errand.op != ops::IMAGE_PULL && failure.key != BUSY;
                    refused += 1;
                    let is_enough = refused >= TRIES || is_over || (is_cancelled && is_begun);
                    if is_enough || !is_passing(&failure) {
                        return Err(Ending::Refused(failure));
                    }
                    last = Some(failure);
                    is_sent = false;
                    sleep(PAUSE).await;
                }
                Err(error) => match (Told::by_the_agent(&error), fate_of(&error)) {
                    (Some(told), _) if is_sent && told.key == NOT_FOUND => {
                        if !self.is_fresh || is_over || (is_cancelled && is_begun) {
                            return Err(Ending::Lost);
                        }
                        is_sent = false;
                        sleep(TICK).await;
                    }
                    (Some(told), _) if !is_sent => {
                        let may_wait = in_the_background && told.key == BUSY;
                        if !may_wait {
                            refused += 1;
                        }
                        if !is_passing(&told) || refused >= TRIES || is_over {
                            return Err(Ending::Refused(told));
                        }
                        last = Some(told);
                        sleep(PAUSE).await;
                    }
                    (None, Fate::Unsent) if !is_sent => {
                        let may_have_left = last.is_none() && (is_begun || self.is_sent);
                        let is_silent = silence.is_too_long(&error, may_have_left, Instant::now());
                        let may_come_back = MAY_COME_BACK.contains(&error.key());
                        if !may_come_back || is_silent || is_over {
                            return Err(match last {
                                Some(told) => Ending::Refused(told),
                                None if may_have_left => Ending::Lost,
                                None => Ending::Unsent(by_the_host(&error)),
                            });
                        }
                        tracing::warn!(operation = errand.number, %error, "an operation has not left for its server yet");
                        sleep(PAUSE).await;
                    }
                    (None, Fate::Answered) if !is_sent => {
                        return Err(Ending::Refused(by_the_host(&error)));
                    }
                    (_, fate) => {
                        tracing::warn!(operation = errand.number, %error, "how an operation goes is not known yet");
                        if silence.is_too_long(&error, true, Instant::now()) || is_over {
                            return Err(Ending::Lost);
                        }
                        if is_sent {
                            sleep(PAUSE).await;
                        } else {
                            is_begun |= fate == Fate::Unknown;
                            last = None;
                        }
                        is_sent = true;
                    }
                },
            }
        }
    }

    async fn filled(&self, errand: &Errand<'_>) -> Result<Value, Told> {
        let mut args = errand.args.clone();
        match errand.hidden {
            Hidden::Nothing => {}
            Hidden::Login(reference, access) => {
                let access = match access.get() {
                    Some(access) => access,
                    None => {
                        let found = credentials(self.call, reference).await?;
                        access.get_or_init(|| found)
                    }
                };
                args[CREDENTIALS] = access.credentials.clone();
            }
            Hidden::Values(sealed) => {
                let values: Option<Values> = self.opened(errand.number, sealed);
                let values = values.ok_or_else(|| Told::plain(NO_VALUES))?;
                args["spec"]["variables"] = json!(values.variables);
                args["files"] = json!(values.files);
            }
            Hidden::File { sealed, name } => {
                let content: Option<String> = self.opened(errand.number, sealed);
                let files = args["files"].as_array_mut();
                let file = files
                    .into_iter()
                    .flatten()
                    .find(|file| file["name"] == name);
                let (Some(content), Some(file)) = (content, file) else {
                    return Err(Told::plain(NO_CONTENT));
                };
                file["content"] = json!(content);
            }
            Hidden::OfService {
                sealed,
                service,
                spec,
            } => {
                let given = self
                    .opened(errand.number, sealed)
                    .and_then(|values| stack::given(values, service, spec));
                let given = given.ok_or_else(|| Told::plain(NO_STACK_VALUES))?;
                args["spec"]["variables"] = given.variables;
                args["files"] = given.files;
            }
        }
        Ok(args)
    }

    fn opened<T: DeserializeOwned>(&self, number: &str, sealed: Option<&str>) -> Option<T> {
        let cipher = self.call.require::<dyn SecretCipher>().ok();
        let values = cipher
            .zip(sealed)
            .and_then(|(cipher, sealed)| cipher.open(sealed).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok());
        if values.is_none() {
            tracing::warn!(operation = number, "the kept values are not opened");
        }
        values
    }

    async fn send(&self, op: &str, args: Value) -> Result<Work> {
        if ops::is_in_the_background(op) {
            ask::<Work>(self.host, op, args).await
        } else {
            let answer = ask::<Value>(self.host, op, args).await?;
            Ok(Work::Done { answer })
        }
    }

    async fn tell_to_stop(&self, number: &str) -> bool {
        match ask::<Work>(self.host, ops::OP_CANCEL, json!({ "op": number })).await {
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
        is_left(self.drain)
    }

    fn halted(&self) -> Option<Ending> {
        let is_cancelled = self.is_cancelled();
        if self.is_left() {
            return Some(Ending::Left);
        }
        is_cancelled.then_some(Ending::Stopped)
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
        let of_service = self.service.map(|Place { number, count }| {
            let step = say(self.texts, self.lang, words, json!({}));
            let told = json!({ "place": number, "count": count, "step": step });
            say(self.texts, self.lang, SERVICE, told)
        });
        progress(task, done, total, of_service.as_deref().unwrap_or(words)).await;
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

fn settled(outcome: Outcome, texts: &dyn Texts) -> Ending {
    match outcome {
        Outcome {
            failed: Some(told), ..
        } if told.key == NOT_RETURNED => Ending::Refused(told),
        Outcome {
            failed: Some(mut told),
            ..
        } => {
            clean::weighed(&mut told.key, &mut told.params, texts);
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

fn may_leave_a_container(ending: &Ending) -> bool {
    match ending {
        Ending::Refused(told) => {
            told.key.starts_with(FAILED) && !BEFORE_MADE.contains(&told.key.as_str())
        }
        Ending::Lost => true,
        _ => false,
    }
}

fn is_passing(told: &Told) -> bool {
    PASSING.contains(&told.key.as_str())
}

fn by_the_host(error: &KeelError) -> Told {
    Told {
        params: error.params().clone(),
        ..Told::plain(error.key())
    }
}

impl Silence {
    fn heard<T>(&mut self, answer: &Result<T>) {
        if answer
            .as_ref()
            .err()
            .is_none_or(|error| fate_of(error) == Fate::Answered)
        {
            self.since = None;
        }
    }

    fn is_too_long(&mut self, error: &KeelError, may_have_left: bool, now: Instant) -> bool {
        match fate_of(error) {
            Fate::Unsent if error.key() == NO_ROOM => {
                self.since = None;
                false
            }
            Fate::Unknown | Fate::Silent if error.key() != UNREACHABLE => {
                *self = Self::default();
                false
            }
            Fate::Unsent | Fate::Unknown if may_have_left => {
                now - *self.since.get_or_insert(now) >= TIME_TO_COME_BACK
            }
            _ => {
                self.tries += 1;
                self.tries >= TRIES_TO_REACH
            }
        }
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

async fn gone_on(db: &Db, row: &operation::Model, now: DateTime<Utc>) -> Result<()> {
    operation::ActiveModel {
        id: Set(row.id.clone()),
        updated_at: Set(now),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(())
}

impl Closing {
    fn of(row: &operation::Model, outcome: State, reason: Option<Reason>) -> Self {
        Self {
            id: row.id.clone(),
            outcome,
            reason,
            made: None,
            begun: false,
            only_waiting: false,
        }
    }
}

async fn close(voice: &Voice, closing: Closing) -> Result<()> {
    let id = closing.id.clone();
    let told = voice.tell(CLOSE, serde_json::to_value(closing)?).await;
    if let Err(error) = &told {
        tracing::error!(
            operation = id,
            %error,
            source = ?std::error::Error::source(error),
            "the end of an operation is not recorded"
        );
    }
    told.map(drop)
}

pub(crate) async fn close_orphaned(run: &JobRun, runner: &dyn TaskRunner) -> Result<()> {
    let db = run.db();
    for (row, task) in busy::orphaned(&db, runner).await? {
        let reason = if task == TaskState::Cancelled {
            CANCELLED
        } else {
            EXPIRED
        };
        let closing = Closing {
            only_waiting: true,
            ..Closing::of(&row, State::Cancelled, Some(Reason::plain(reason)))
        };
        if let Err(error) = run.invoke(CLOSE, serde_json::to_value(closing)?).await {
            tracing::warn!(
                operation = row.id,
                %error,
                "an operation whose task is over is not closed"
            );
        }
    }
    Ok(())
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
            let servers = call.require::<dyn Servers>()?;
            let mut row = load(tx, &params.id).await?;
            if params.only_waiting {
                if !servers.lock(tx, &row.server_id).await? {
                    return Err(KeelError::not_found(ERROR_SERVER));
                }
                row = load(tx, &params.id).await?;
            }
            let server = servers
                .get(tx, &row.server_id)
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_SERVER))?;
            if params.only_waiting && row.state != State::Waiting.as_str() {
                return Ok(Closed {
                    outcome: serde_json::from_value(json!(row.state))?,
                    id: row.id,
                    function: row.function,
                    name: row.name,
                    server: server.name,
                    reason: None,
                });
            }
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
                values_sealed: Set(None),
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
            if row.op == stack::OP {
                let ledger = call.require::<dyn StackLedger>()?;
                ledger.closed(tx, &stack::end_of(&row, params)?).await?;
            }
            announce(&call, &row.function, &row.op)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn there(key: &str, outcome: &str) -> KeelError {
        let error = KeelError::unavailable(key).param("node", "n");
        error.param("outcome", outcome)
    }

    #[test]
    fn another_server_that_may_have_the_change_is_waited_for_by_the_clock() {
        let by_tries = Some(TRIES_TO_REACH - 1);
        let by_clock = Some(60);
        for (error, may_have_left, given_up) in [
            (KeelError::unavailable(UNREACHABLE), true, by_tries),
            (KeelError::unavailable(UNREACHABLE), false, by_tries),
            (KeelError::unavailable("host.error.timeout"), true, None),
            (KeelError::internal("host.error.frame"), true, None),
            (KeelError::conflict(NO_ROOM), true, by_tries),
            (KeelError::conflict(NOT_FOUND), true, by_tries),
            (there(UNREACHABLE, "none"), false, by_tries),
            (there("host.error.timeout", "none"), false, by_tries),
            (there(NO_ROOM, "none"), false, None),
            (there(UNREACHABLE, "none"), true, by_clock),
            (there(UNREACHABLE, "unknown"), true, by_clock),
            (there("host.error.timeout", "none"), true, by_clock),
            (there("host.error.outdated", "none"), true, by_clock),
            (there("host.error.timeout", "unknown"), true, None),
            (there(NO_ROOM, "none"), true, None),
            (KeelError::conflict(BUSY).param("node", "n"), true, by_tries),
        ] {
            let (start, mut silence) = (Instant::now(), Silence::default());
            let at = |turn: &u32| start + PAUSE * *turn;
            let ended = (0..100).find(|turn| silence.is_too_long(&error, may_have_left, at(turn)));
            assert_eq!(ended, given_up, "{error:?} {may_have_left}");
        }
    }

    #[test]
    fn any_answer_of_the_other_server_begins_the_wait_anew() {
        let lost = || there(UNREACHABLE, "unknown");
        let not_known = KeelError::not_found(NOT_FOUND).param("node", "n");
        for (answer, is_heard) in [
            (Ok(()), true),
            (Err(not_known), true),
            (Err(there(UNREACHABLE, "none")), false),
        ] {
            let (start, mut silence) = (Instant::now(), Silence::default());
            assert!(!silence.is_too_long(&lost(), true, start));
            silence.heard(&answer);
            let end = start + TIME_TO_COME_BACK;
            assert_eq!(silence.is_too_long(&lost(), true, end), !is_heard);
            assert!(silence.is_too_long(&lost(), true, end + TIME_TO_COME_BACK));
        }
    }
}
