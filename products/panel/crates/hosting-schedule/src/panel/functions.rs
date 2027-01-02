use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::{TZ_VARIANTS, Tz};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, IntoActiveModel,
    PaginatorTrait, QueryFilter, QueryOrder, Set, Statement,
};
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{LimitSource, Texts};
use keel::types::{ErrorCode, TaskTitle};
use keel_hosting_users::api::{HostingUser, HostingUsers};

use super::entity::{run, task};
use super::input::{self, kind_name, kind_of};
use super::keeper::Keeper;
use super::lifecycle::deliver_after_commit;
use super::refusal;
use super::timing::{Every, Parts, Timing, Weekday};
use super::words;
use super::{LIMIT, MANAGE, READ, STATE_ACTIVE, STATE_ERROR, STATE_PENDING, STATE_SUSPENDED};
use crate::tasks::{Kind as TaskKind, TASKS_MAX};
use crate::when::{self, Unfit};

pub(crate) const LIST: &str = "hosting.schedule.list";
pub(crate) const RUN_LIST: &str = "hosting.schedule.run.list";
const GET: &str = "hosting.schedule.get";
const FORM: &str = "hosting.schedule.form";
const USERS: &str = "hosting.schedule.users";
const PREVIEW: &str = "hosting.schedule.preview";
const RECOMPUTE: &str = "hosting.schedule.recompute";
const TIMEZONES: &str = "hosting.schedule.timezones";
const CREATE: &str = "hosting.schedule.create";
const EDIT: &str = "hosting.schedule.edit";
const DELETE: &str = "hosting.schedule.delete";
const SWITCH: &str = "hosting.schedule.switch";
const CONFIRM: &str = "hosting.schedule.confirm";
const RUN_GET: &str = "hosting.schedule.run.get";
const USER_OPTIONS: &str = "hosting.user.options";
const CONFIRM_ALL: &str = "confirmAll";
const NOT_FOUND: &str = "keel.error.not_found";
const USER_PENDING: &str = "hosting.schedule.error.user_pending";
const TOO_MANY: &str = "hosting.schedule.error.too_many";
const WAITING: &str = "waiting";
const OUTCOME_DONE: &str = "done";
const UPCOMING: usize = 3;
const UPCOMING_TITLE: &str = "hosting.schedule.upcoming.title";
const UPCOMING_LINE: &str = "hosting.schedule.upcoming.line";
const RUN_SHOWN: &str = "%Y-%m-%d %H:%M";
const KEPT: &str = "hosting.schedule.list.kept";
const ABOUT: &str = "hosting.schedule.list.about";
const ABOUT_EMPTY: &str = "hosting.schedule.list.about_empty";
const SERIALISE_ACCOUNT: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_schedule:account:' || $1, 0))";
const OUTCOMES: [(&str, Tone); 9] = [
    (WAITING, Tone::Warning),
    ("running", Tone::Info),
    (OUTCOME_DONE, Tone::Success),
    ("failed", Tone::Danger),
    ("time", Tone::Warning),
    ("memory", Tone::Warning),
    ("stopped", Tone::Neutral),
    ("interrupted", Tone::Warning),
    ("skipped", Tone::Neutral),
];

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum Turn {
    On,
    Off,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Switching {
    id: Id,
    to: Turn,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Confirming {
    #[serde(default)]
    id: Option<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Changed {
    changed: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Asked {
    #[serde(flatten)]
    timing: Timing,
    #[serde(default)]
    timezone: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Previewed {
    schedule: String,
    when: String,
    timezone: String,
    local_time: String,
    next: Vec<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingScheduleFormChanged")]
struct FormChanged {
    values: Map<String, Value>,
    changed: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingScheduleFormAsked")]
struct Blank {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Upcoming {
    upcoming: Vec<Notice>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingScheduleFormRecounted")]
struct Recounted {
    values: Upcoming,
}

fn command_kind() -> TaskKind {
    TaskKind::Command
}

fn run_minutes() -> u32 {
    input::RUN_MINUTES
}

fn told() -> bool {
    true
}

fn told_after() -> u32 {
    1
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct TaskCreate {
    #[schemars(extend("x-keel" = json!({ "options": USERS })))]
    user: Id,
    #[schemars(length(min = 1, max = input::NAME_MAX))]
    name: String,
    #[serde(default = "command_kind")]
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    kind: TaskKind,
    #[serde(default)]
    #[schemars(with = "String", length(max = input::COMMAND_MAX), extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "hosting.schedule.hint.command" })))]
    command: Option<String>,
    #[serde(default)]
    #[schemars(with = "String", length(max = input::COMMAND_MAX), extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "hosting.schedule.hint.address" })))]
    address: Option<String>,
    #[serde(flatten)]
    timing: Timing,
    #[serde(default)]
    #[schemars(with = "String", extend("x-keel" = json!({ "options": TIMEZONES }), "x-ui" = json!({ "help": "hosting.schedule.hint.timezone" })))]
    timezone: Option<String>,
    #[serde(default = "run_minutes")]
    #[schemars(range(min = 1, max = input::RUN_MINUTES_MAX), extend("x-ui" = json!({ "help": "hosting.schedule.hint.runMinutes" })))]
    run_minutes: u32,
    #[serde(default = "told")]
    #[schemars(extend("x-ui" = json!({ "help": "hosting.schedule.hint.tell" })))]
    tell: bool,
    #[serde(default = "told_after")]
    #[schemars(range(min = 1, max = input::TELL_AFTER_MAX))]
    tell_after: u32,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct TaskEdit {
    id: Id,
    #[serde(default)]
    #[schemars(with = "String", length(min = 1, max = input::NAME_MAX))]
    name: Option<String>,
    #[serde(default)]
    #[schemars(with = "TaskKind", extend("x-ui" = json!({ "control": "switcher" })))]
    kind: Option<TaskKind>,
    #[serde(default)]
    #[schemars(with = "String", length(max = input::COMMAND_MAX), extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "hosting.schedule.hint.command" })))]
    command: Option<String>,
    #[serde(default)]
    #[schemars(with = "String", length(max = input::COMMAND_MAX), extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "hosting.schedule.hint.address" })))]
    address: Option<String>,
    #[serde(flatten)]
    timing: Timing,
    #[serde(default)]
    #[schemars(with = "String", extend("x-keel" = json!({ "options": TIMEZONES }), "x-ui" = json!({ "help": "hosting.schedule.hint.timezone" })))]
    timezone: Option<String>,
    #[serde(default)]
    #[schemars(with = "u32", range(min = 1, max = input::RUN_MINUTES_MAX), extend("x-ui" = json!({ "help": "hosting.schedule.hint.runMinutes" })))]
    run_minutes: Option<u32>,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-ui" = json!({ "help": "hosting.schedule.hint.tell" })))]
    tell: Option<bool>,
    #[serde(default)]
    #[schemars(with = "u32", range(min = 1, max = input::TELL_AFTER_MAX))]
    tell_after: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingScheduleTask",
    rename_all = "camelCase"
)]
struct TaskRow {
    id: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    account_id: String,
    user_id: String,
    user: String,
    name: String,
    kind: String,
    command: Option<String>,
    address: Option<String>,
    runs: Option<String>,
    schedule: String,
    every: Every,
    minutes: u8,
    at: String,
    weekday: Weekday,
    day: u8,
    timezone: String,
    when: String,
    run_minutes: i64,
    enabled: bool,
    confirmed: bool,
    tell: bool,
    tell_after: i32,
    failures: i32,
    state: Option<String>,
    problem: Option<String>,
    problem_words: Option<TaskTitle>,
    status: Option<String>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    exit_code: Option<i32>,
    next: Option<DateTime<Utc>>,
    succeeded_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    upcoming: Vec<Notice>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingScheduleRun",
    rename_all = "camelCase"
)]
struct RunRow {
    id: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    account_id: String,
    task_id: String,
    planned_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    seconds: Option<i64>,
    outcome: String,
    reason: Option<String>,
    exit_code: Option<i32>,
    signal: Option<i32>,
    started_by: String,
    overlapped: bool,
    output: Option<String>,
    output_cut: bool,
}

impl RunRow {
    fn of(row: run::Model, output: Option<String>) -> Self {
        let seconds = row
            .started_at
            .zip(row.finished_at)
            .map(|(started, finished)| (finished - started).num_seconds());
        Self {
            id: row.id,
            account_id: row.account_id,
            task_id: row.task_id,
            planned_at: row.planned_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            seconds,
            outcome: row.outcome,
            reason: row.reason,
            exit_code: row.exit_code,
            signal: row.signal,
            started_by: if row.manual { "manual" } else { "schedule" }.to_owned(),
            overlapped: row.overlapped,
            output,
            output_cut: row.output_cut,
        }
    }
}

impl TaskRow {
    fn hushed(mut self) -> Self {
        self.command = None;
        self.address = None;
        self.runs = None;
        self
    }
}

struct Telling {
    texts: Arc<dyn Texts>,
    lang: String,
    now: DateTime<Utc>,
    is_assistant: bool,
}

impl Telling {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
            now: call.require::<dyn Clock>()?.now(),
            is_assistant: call.principal().is_assistant(),
        })
    }

    fn row(
        &self,
        task: task::Model,
        owner: Option<&HostingUser>,
        last: Option<&run::Model>,
    ) -> TaskRow {
        let kind = kind_of(&task.kind);
        let shown = |wanted: bool| (wanted && !self.is_assistant).then(|| task.command.clone());
        let is_due = task.confirmed
            && task.enabled
            && ![STATE_SUSPENDED, STATE_ERROR].contains(&task.state.as_str());
        let next = is_due
            .then(|| when::next(&task.schedule, &task.timezone, self.now).ok())
            .flatten();
        let status = if task.confirmed {
            last.map(|run| run.outcome.clone())
        } else {
            Some(WAITING.to_owned())
        };
        let parts = Parts::of(&task.schedule);
        let (problem, problem_words) = task
            .error
            .as_deref()
            .filter(|_| task.confirmed)
            .map(refusal::told)
            .map_or((None, None), |(key, words)| (Some(key), words));
        TaskRow {
            every: parts.every,
            minutes: parts.minutes,
            at: parts.at,
            weekday: parts.weekday,
            day: parts.day,
            command: shown(kind == TaskKind::Command),
            address: shown(kind == TaskKind::Address),
            runs: shown(true),
            kind: kind_name(kind).to_owned(),
            when: words::of(self.texts.as_ref(), &self.lang, &task.schedule),
            user: owner.map(|owner| owner.name.clone()).unwrap_or_default(),
            id: task.id,
            account_id: task.account_id,
            user_id: task.user_id,
            name: task.name,
            schedule: task.schedule,
            timezone: task.timezone,
            run_minutes: task.run_seconds / 60,
            enabled: task.enabled,
            confirmed: task.confirmed,
            tell: task.tell,
            tell_after: task.tell_after,
            failures: task.failures,
            state: task.confirmed.then_some(task.state),
            problem,
            problem_words,
            status,
            started_at: last.and_then(|run| run.started_at),
            finished_at: last.and_then(|run| run.finished_at),
            exit_code: last.and_then(|run| run.exit_code),
            next,
            succeeded_at: None,
            created_at: task.created_at,
            updated_at: task.updated_at,
            upcoming: Vec::new(),
        }
    }
}

async fn owners(
    users: &dyn HostingUsers,
    db: &Db,
    rows: &[task::Model],
) -> Result<BTreeMap<String, HostingUser>> {
    let ids: BTreeSet<&str> = rows.iter().map(|row| row.user_id.as_str()).collect();
    let mut owners = BTreeMap::new();
    for id in ids {
        let parsed = id
            .parse::<Id>()
            .map_err(|_| KeelError::not_found(NOT_FOUND).field("user"))?;
        if let Some(user) = users.get(db, &parsed).await? {
            owners.insert(id.to_owned(), user);
        }
    }
    Ok(owners)
}

fn is_ready(owner: &HostingUser) -> bool {
    owner.home.is_some() && owner.confirmed
}

fn ready(owner: &HostingUser) -> Result<()> {
    if is_ready(owner) {
        return Ok(());
    }
    Err(KeelError::conflict(USER_PENDING)
        .field("user")
        .param("name", owner.name.as_str()))
}

fn names(owners: &BTreeMap<String, HostingUser>) -> BTreeSet<String> {
    owners.values().map(|owner| owner.name.clone()).collect()
}

async fn load(db: &Db, id: &Id) -> Result<task::Model> {
    task::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))
}

async fn picked(db: &Db, ids: &[Id]) -> Result<Vec<task::Model>> {
    Ok(task::Entity::find()
        .filter(task::Column::Id.is_in(ids.iter().map(ToString::to_string)))
        .all(db)
        .await?)
}

fn ids_of(rows: &[task::Model]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

struct Tasks;

#[async_trait]
impl ListSource for Tasks {
    type Row = TaskRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<TaskRow>> {
        let scope = call.account_scope();
        let page = fetch_page(scope.apply(task::Entity::find()), call, spec).await?;
        let users = call.require::<dyn HostingUsers>()?;
        let owners = owners(users.as_ref(), call.db(), &page.data).await?;
        let last: Vec<String> = page
            .data
            .iter()
            .filter_map(|row| row.last_run_id.clone())
            .collect();
        let last: BTreeMap<String, run::Model> = run::Entity::find()
            .filter(run::Column::Id.is_in(last))
            .all(call.db())
            .await?
            .into_iter()
            .map(|run| (run.id.clone(), run))
            .collect();
        let telling = Telling::of(call)?;
        let waiting = scope
            .apply(task::Entity::find())
            .filter(task::Column::Confirmed.eq(false))
            .count(call.db())
            .await?;
        let counted = match scope {
            AccountScope::Own(account) => {
                let kept = scope.apply(task::Entity::find()).count(call.db()).await?;
                let limit = call
                    .require::<dyn LimitSource>()?
                    .effective(LIMIT, *account, call.db())
                    .await?;
                Some((kept, limit))
            }
            _ => None,
        };
        let totals = counted
            .and_then(|(kept, limit)| json!({ "kept": kept, "limit": limit }).as_object().cloned());
        let say = |key: &str, params: Value| {
            telling
                .texts
                .text(&telling.lang, key, &params)
                .unwrap_or_else(|| key.to_owned())
        };
        let notice = (waiting > 0 && !telling.is_assistant).then(|| {
            Box::new(
                Notice::new(say(
                    "hosting.schedule.restored.title",
                    json!({ "count": waiting }),
                ))
                .tone(NoticeTone::Warning)
                .text(say("hosting.schedule.restored.text", Value::Null))
                .run(
                    say("hosting.schedule.restored.action", Value::Null),
                    LIST,
                    CONFIRM_ALL,
                ),
            )
        });
        let about = if page.total == 0 { ABOUT_EMPTY } else { ABOUT };
        let footer = counted
            .and_then(|(kept, limit)| Some((kept, limit?)))
            .map(|(kept, limit)| say(KEPT, json!({ "kept": kept, "limit": limit })));
        let notes = vec![say(about, Value::Null)];
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let owner = owners.get(&row.user_id);
                let run = row.last_run_id.as_ref().and_then(|id| last.get(id));
                telling.row(row, owner, run)
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals,
            heading: page.heading,
            notes,
            footer,
            notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<TaskRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<task::Entity>()
        .ui(List::new("hosting.schedule.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("runs", ColumnType::Text))
            .column(Column::new("when", ColumnType::Text))
            .column(Column::new("status", ColumnType::Status).map(OUTCOMES))
            .column(Column::new("startedAt", ColumnType::Datetime).relative())
            .column(
                Column::new("next", ColumnType::Datetime).empty_text("hosting.schedule.next.none"),
            )
            .column(Column::new("user", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (STATE_PENDING, Tone::Neutral),
                        (STATE_ACTIVE, Tone::Success),
                        (STATE_SUSPENDED, Tone::Warning),
                        (STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([STATE_PENDING, STATE_ACTIVE, STATE_SUSPENDED, STATE_ERROR]),
            )
            .column(
                Column::new("problem", ColumnType::Text)
                    .message()
                    .words_from("problemWords"),
            )
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("enable", ActionRole::Button)
                    .function(SWITCH)
                    .params([("id", "$id"), ("to", "on")])
                    .icon("power")
                    .hidden_if("enabled || !confirmed"),
            )
            .action(
                Action::new("disable", ActionRole::Button)
                    .function(SWITCH)
                    .params([("id", "$id"), ("to", "off")])
                    .icon("power-off")
                    .hidden_if("!enabled || !confirmed"),
            )
            .action(
                Action::new("confirm", ActionRole::Button)
                    .function(CONFIRM)
                    .params([("id", "$id")])
                    .icon("check")
                    .hidden_if("confirmed"),
            )
            .action(
                Action::new(CONFIRM_ALL, ActionRole::Button)
                    .function(CONFIRM)
                    .icon("play")
                    .notice_only(),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "enable", "disable", "confirm", "delete"])
            .empty("hosting.schedule.empty", Some("create"))
            .invalidate_on(["hosting.schedule.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Tasks)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, TaskRow>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<task::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = load(call.db(), &call.params().id).await?;
            let users = call.require::<dyn HostingUsers>()?;
            let owners = owners(users.as_ref(), call.db(), std::slice::from_ref(&row)).await?;
            let last = match &row.last_run_id {
                Some(id) => run::Entity::find_by_id(id.as_str()).one(call.db()).await?,
                None => None,
            };
            let succeeded = run::Entity::find()
                .filter(run::Column::TaskId.eq(row.id.as_str()))
                .filter(run::Column::Outcome.eq(OUTCOME_DONE))
                .order_by_desc(run::Column::PlannedAt)
                .one(call.db())
                .await?;
            let owner = owners.get(&row.user_id);
            let mut told = Telling::of(&call)?.row(row, owner, last.as_ref());
            told.succeeded_at = succeeded.and_then(|run| run.finished_at);
            Ok(told)
        })
}

pub(crate) fn users() -> FunctionDef {
    function::<OptionsQuery, Choices>(USERS)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = serde_json::to_value(call.params())?;
            let answer = call.invoke(USER_OPTIONS, query).await?;
            let mut choices: Choices = serde_json::from_value(answer)?;
            let users = call.require::<dyn HostingUsers>()?;
            for choice in &mut choices.data {
                let Ok(id) = choice.value.parse::<Id>() else {
                    continue;
                };
                let home = users.get(call.db(), &id).await?.and_then(|user| user.home);
                choice.group = choice.hint.take();
                choice.hint = home;
            }
            Ok(choices)
        })
}

pub(crate) fn timezones() -> FunctionDef {
    function::<OptionsQuery, Choices>(TIMEZONES)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let now = call.require::<dyn Clock>()?.now();
            let query = call.params();
            let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
            let named = !query.values.is_empty();
            let wanted = query.search.to_ascii_lowercase();
            let mut found: Vec<Tz> = TZ_VARIANTS
                .iter()
                .copied()
                .filter(|zone| {
                    if named {
                        query.values.iter().any(|value| value == zone.name())
                    } else {
                        zone.name().to_ascii_lowercase().contains(&wanted)
                    }
                })
                .collect();
            if let Some(cursor) = &query.cursor {
                let after = found
                    .iter()
                    .position(|zone| zone.name() == cursor)
                    .map_or(found.len(), |at| at + 1);
                found.drain(..after);
            }
            let more = !named && found.len() > limit;
            if more {
                found.truncate(limit);
            }
            Ok(Choices {
                data: found
                    .into_iter()
                    .map(|zone| {
                        Choice::new(zone.name(), zone.name())
                            .hint(now.with_timezone(&zone).format("%H:%M").to_string())
                    })
                    .collect(),
                more,
                total: None,
            })
        })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Asked, Previewed>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<Asked>| async move {
            let telling = Telling::of(&call)?;
            previewed(&telling, call.params(), call.tz().name())
        })
}

fn previewed(telling: &Telling, asked: &Asked, own_timezone: &str) -> Result<Previewed> {
    let timezone = asked
        .timezone
        .clone()
        .unwrap_or_else(|| own_timezone.to_owned());
    let expression = asked.timing.expression(None)?;
    let schedule = input::schedule(&expression, &timezone, telling.now)?;
    let zone: Tz = timezone
        .parse()
        .map_err(|_| input::unfit(Unfit::Timezone))?;
    let mut next = Vec::with_capacity(UPCOMING);
    let mut after = telling.now;
    for _ in 0..UPCOMING {
        after = when::next(&schedule, &timezone, after).map_err(input::unfit)?;
        next.push(after);
    }
    Ok(Previewed {
        when: words::of(telling.texts.as_ref(), &telling.lang, &schedule),
        schedule,
        local_time: telling.now.with_timezone(&zone).format("%H:%M").to_string(),
        timezone,
        next,
    })
}

fn asked_of(values: &Map<String, Value>) -> Result<Option<Asked>> {
    let said: Map<String, Value> = Timing::FIELDS
        .into_iter()
        .chain(["timezone"])
        .filter_map(|name| {
            let value = values.get(name)?;
            let is_empty = value.is_null() || value.as_str() == Some("");
            (!is_empty).then(|| (name.to_owned(), value.clone()))
        })
        .collect();
    let line_is_awaited = !said.contains_key("schedule")
        && said
            .get("every")
            .is_none_or(|every| every.as_str() == Some("own"));
    if line_is_awaited {
        return Ok(None);
    }
    serde_json::from_value(Value::Object(said))
        .map(Some)
        .map_err(|_| KeelError::new(ErrorCode::Validation))
}

fn upcoming_notice(
    telling: &Telling,
    values: &Map<String, Value>,
    own_timezone: &str,
) -> Option<Notice> {
    let previewed = asked_of(values)
        .and_then(|asked| {
            asked
                .map(|asked| previewed(telling, &asked, own_timezone))
                .transpose()
        })
        .transpose()?;
    let say = |key: &str, params: Value| {
        telling
            .texts
            .text(&telling.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    };
    let title = say(UPCOMING_TITLE, Value::Null);
    Some(match previewed {
        Ok(previewed) => {
            let zone: Tz = previewed.timezone.parse().ok()?;
            let next: Vec<String> = previewed
                .next
                .iter()
                .map(|run| run.with_timezone(&zone).format(RUN_SHOWN).to_string())
                .collect();
            let params = json!({
                "when": previewed.when,
                "schedule": previewed.schedule,
                "next": next.join(", "),
            });
            Notice::new(title)
                .tone(NoticeTone::Info)
                .text(say(UPCOMING_LINE, params))
        }
        Err(error) => Notice::new(title)
            .tone(NoticeTone::Warning)
            .text(say(error.key(), Value::Object(error.params().clone()))),
    })
}

pub(crate) fn form() -> FunctionDef {
    function::<Blank, Upcoming>(FORM)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .unowned()
        .handler(|_: Call<Blank>| async move {
            Ok(Upcoming {
                upcoming: Vec::new(),
            })
        })
}

pub(crate) fn recompute() -> FunctionDef {
    function::<FormChanged, Recounted>(RECOMPUTE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<FormChanged>| async move {
            let telling = Telling::of(&call)?;
            let notice = upcoming_notice(&telling, &call.params().values, call.tz().name());
            Ok(Recounted {
                values: Upcoming {
                    upcoming: notice.into_iter().collect(),
                },
            })
        })
}

pub(crate) fn create(keeper: Arc<Keeper>) -> FunctionDef {
    function::<TaskCreate, TaskRow>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<task::Entity>()
        .ui(Timing::shown(
            Form::new("hosting.schedule.create.title")
                .submit("hosting.schedule.create.submit")
                .read(FORM)
                .page("what", ["user", "name", "kind", "command", "address"])
                .field("command")
                .show_if("kind == 'command'")
                .required_if("kind == 'command'")
                .field("address")
                .show_if("kind == 'address'")
                .required_if("kind == 'address'")
                .page("when", Timing::FIELDS.into_iter().chain(["timezone"]))
                .notes_from("upcoming")
                .page("limits", ["runMinutes", "tell", "tellAfter"])
                .field("tellAfter")
                .show_if("tell"),
            RECOMPUTE,
        ))
        .handler(move |call: Call<TaskCreate>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let missing = || KeelError::not_found(NOT_FOUND).field("user");
                let users = call.require::<dyn HostingUsers>()?;
                let owner = users.get(tx, &params.user).await?.ok_or_else(missing)?;
                if !call.account_scope().includes(tx, owner.account).await? {
                    return Err(missing());
                }
                ready(&owner)?;
                let telling = Telling::of(&call)?;
                let name = input::name(&params.name)?;
                let given = match params.kind {
                    TaskKind::Command => &params.command,
                    TaskKind::Address => &params.address,
                };
                let command = input::command(params.kind, given.as_deref())?;
                let timezone = params
                    .timezone
                    .clone()
                    .unwrap_or_else(|| call.tz().name().to_owned());
                let expression = params.timing.expression(None)?;
                let schedule = input::schedule(&expression, &timezone, telling.now)?;
                let run_seconds = input::run_minutes(params.run_minutes)?;
                let tell_after = input::tell_after(params.tell_after)?;
                let account = call.resolve_account(Some(owner.account)).await?.to_string();
                tx.execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    SERIALISE_ACCOUNT,
                    [account.as_str().into()],
                ))
                .await?;
                let kept = task::Entity::find()
                    .filter(task::Column::AccountId.eq(account.as_str()))
                    .count(tx)
                    .await?;
                call.check_limit(LIMIT, kept).await?;
                let of_user = task::Entity::find()
                    .filter(task::Column::UserId.eq(owner.id.to_string()))
                    .count(tx)
                    .await?;
                if of_user >= TASKS_MAX as u64 {
                    return Err(KeelError::conflict(TOO_MANY).param("max", TASKS_MAX));
                }
                let row = task::ActiveModel {
                    id: Set(Id::generate().to_string()),
                    account_id: Set(account),
                    user_id: Set(owner.id.to_string()),
                    name: Set(name),
                    kind: Set(kind_name(params.kind).to_owned()),
                    command: Set(command),
                    schedule: Set(schedule),
                    timezone: Set(timezone),
                    run_seconds: Set(run_seconds),
                    enabled: Set(true),
                    tell: Set(params.tell),
                    tell_after: Set(tell_after),
                    confirmed: Set(true),
                    failures: Set(0),
                    last_run_id: Set(None),
                    state: Set(STATE_PENDING.to_owned()),
                    error: Set(None),
                    created_at: Set(telling.now),
                    updated_at: Set(telling.now),
                }
                .insert(tx)
                .await?;
                deliver_after_commit(&call, keeper, BTreeSet::from([owner.name.clone()]));
                Ok(telling.row(row, Some(&owner), None).hushed())
            }
        })
}

pub(crate) fn edit(keeper: Arc<Keeper>) -> FunctionDef {
    function::<TaskEdit, TaskRow>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<task::Entity>()
        .ui(Timing::shown(
            Form::new("hosting.schedule.edit.title")
                .read(GET)
                .page("what", ["name", "kind", "command", "address"])
                .field("command")
                .show_if("kind == 'command'")
                .field("address")
                .show_if("kind == 'address'")
                .page("when", Timing::FIELDS.into_iter().chain(["timezone"]))
                .notes_from("upcoming")
                .page("limits", ["runMinutes", "tell", "tellAfter"])
                .field("tellAfter")
                .show_if("tell"),
            RECOMPUTE,
        ))
        .handler(move |call: Call<TaskEdit>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let row = load(tx, &params.id).await?;
                let users = call.require::<dyn HostingUsers>()?;
                let owners = owners(users.as_ref(), tx, std::slice::from_ref(&row)).await?;
                let owner = owners
                    .get(&row.user_id)
                    .ok_or_else(|| KeelError::not_found(NOT_FOUND).field("user"))?;
                ready(owner)?;
                let telling = Telling::of(&call)?;
                let current = kind_of(&row.kind);
                let kind = params.kind.unwrap_or(current);
                let given = match kind {
                    TaskKind::Command => params.command.as_deref(),
                    TaskKind::Address => params.address.as_deref(),
                };
                let command = match given {
                    None if kind == current => row.command.clone(),
                    given => input::command(kind, given)?,
                };
                let timezone = params
                    .timezone
                    .clone()
                    .unwrap_or_else(|| row.timezone.clone());
                let expression = params.timing.expression(Some(&row.schedule))?;
                let schedule = input::schedule(&expression, &timezone, telling.now)?;
                let name = match &params.name {
                    Some(name) => input::name(name)?,
                    None => row.name.clone(),
                };
                let run_seconds = match params.run_minutes {
                    Some(minutes) => input::run_minutes(minutes)?,
                    None => row.run_seconds,
                };
                let tell_after = match params.tell_after {
                    Some(after) => input::tell_after(after)?,
                    None => row.tell_after,
                };
                let tell = params.tell.unwrap_or(row.tell);
                let mut changed = row.into_active_model();
                changed.name = Set(name);
                changed.kind = Set(kind_name(kind).to_owned());
                changed.command = Set(command);
                changed.schedule = Set(schedule);
                changed.timezone = Set(timezone);
                changed.run_seconds = Set(run_seconds);
                changed.tell = Set(tell);
                changed.tell_after = Set(tell_after);
                changed.state = Set(STATE_PENDING.to_owned());
                changed.error = Set(None);
                changed.updated_at = Set(telling.now);
                let row = changed.update(tx).await?;
                deliver_after_commit(&call, keeper, BTreeSet::from([owner.name.clone()]));
                Ok(telling.row(row, Some(owner), None).hushed())
            }
        })
}

pub(crate) fn delete(keeper: Arc<Keeper>) -> FunctionDef {
    function::<Batch, Changed>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<task::Entity>()
        .key("ids")
        .handler(move |call: Call<Batch>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let tx = call.tx()?;
                let rows = picked(tx, &call.params().ids).await?;
                let users = call.require::<dyn HostingUsers>()?;
                let owners = owners(users.as_ref(), tx, &rows).await?;
                let changed = task::Entity::delete_many()
                    .filter(task::Column::Id.is_in(ids_of(&rows)))
                    .exec(tx)
                    .await?
                    .rows_affected;
                deliver_after_commit(&call, keeper, names(&owners));
                Ok(Changed { changed })
            }
        })
}

pub(crate) fn switch(keeper: Arc<Keeper>) -> FunctionDef {
    function::<Switching, TaskRow>(SWITCH)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<task::Entity>()
        .handler(move |call: Call<Switching>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let tx = call.tx()?;
                let params = call.params();
                let row = load(tx, &params.id).await?;
                let users = call.require::<dyn HostingUsers>()?;
                let owners = owners(users.as_ref(), tx, std::slice::from_ref(&row)).await?;
                let enabled = params.to == Turn::On;
                if enabled {
                    for owner in owners.values() {
                        ready(owner)?;
                    }
                }
                let telling = Telling::of(&call)?;
                let mut changed = row.into_active_model();
                changed.enabled = Set(enabled);
                changed.state = Set(STATE_PENDING.to_owned());
                changed.error = Set(None);
                changed.updated_at = Set(telling.now);
                let row = changed.update(tx).await?;
                deliver_after_commit(&call, keeper, names(&owners));
                let owner = owners.get(&row.user_id);
                Ok(telling.row(row, owner, None).hushed())
            }
        })
}

pub(crate) fn confirm(keeper: Arc<Keeper>) -> FunctionDef {
    function::<Confirming, Changed>(CONFIRM)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<task::Entity>()
        .handler(move |call: Call<Confirming>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let tx = call.tx()?;
                let mut waiting = call
                    .account_scope()
                    .apply(task::Entity::find())
                    .filter(task::Column::Confirmed.eq(false));
                if let Some(id) = call.params().id {
                    waiting = waiting.filter(task::Column::Id.eq(id.to_string()));
                }
                let mut rows = waiting.all(tx).await?;
                let users = call.require::<dyn HostingUsers>()?;
                let mut owners = owners(users.as_ref(), tx, &rows).await?;
                if !owners.values().any(is_ready) {
                    for owner in owners.values() {
                        ready(owner)?;
                    }
                }
                owners.retain(|_, owner| is_ready(owner));
                rows.retain(|row| owners.contains_key(&row.user_id));
                let now = call.require::<dyn Clock>()?.now();
                let changed = task::Entity::update_many()
                    .col_expr(task::Column::Confirmed, Expr::value(true))
                    .col_expr(task::Column::State, Expr::value(STATE_PENDING))
                    .col_expr(task::Column::Error, Expr::value(Option::<String>::None))
                    .col_expr(task::Column::UpdatedAt, Expr::value(now))
                    .filter(task::Column::Id.is_in(ids_of(&rows)))
                    .exec(tx)
                    .await?
                    .rows_affected;
                deliver_after_commit(&call, keeper, names(&owners));
                Ok(Changed { changed })
            }
        })
}

struct Runs;

#[async_trait]
impl ListSource for Runs {
    type Row = RunRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<RunRow>> {
        let mut runs = call.account_scope().apply(run::Entity::find());
        if let Some(task) = call.params().scope.get("task").and_then(Value::as_str) {
            runs = runs.filter(run::Column::TaskId.eq(task));
        }
        let page = fetch_page(runs, call, spec).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| RunRow::of(row, None))
            .collect();
        Ok(Page::new(data, page.total))
    }
}

pub(crate) fn run_list() -> FunctionDef {
    function::<ListQuery, Page<RunRow>>(RUN_LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<run::Entity>()
        .ui(List::new("hosting.schedule.run.list.title")
            .scope(["task"])
            .column(
                Column::new("plannedAt", ColumnType::Datetime)
                    .sortable()
                    .primary(),
            )
            .column(Column::new("outcome", ColumnType::Status).map(OUTCOMES))
            .column(Column::new("seconds", ColumnType::Number))
            .column(
                Column::new("startedBy", ColumnType::Status)
                    .map([("schedule", Tone::Neutral), ("manual", Tone::Info)]),
            )
            .empty("hosting.schedule.run.empty", None)
            .invalidate_on(["hosting.schedule.*"]))
        .default_sort("plannedAt", SortDir::Desc)
        .source(Runs)
}

pub(crate) fn run_get() -> FunctionDef {
    function::<Pick, RunRow>(RUN_GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<run::Entity>()
        .handler(|call: Call<Pick>| async move {
            let row = run::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found(NOT_FOUND))?;
            let output = row
                .output
                .clone()
                .filter(|_| !call.principal().is_assistant());
            Ok(RunRow::of(row, output))
        })
}
