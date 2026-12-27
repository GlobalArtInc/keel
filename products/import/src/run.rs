use std::collections::{HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::TaskStop;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, Value as SqlValue};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, CallerOptions};
use keel::sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY, TaskHandle};
use keel::types::{ErrorCode, TaskState};

use crate::apply::{self, Failing, Marked, Pick};
use crate::functions::CLASS;
use crate::intake::{KIND_REPLICA, KIND_USER, KIND_ZONE, shown};
use crate::plan;
use crate::store::ERROR_INTERRUPTED;

pub(crate) const RUN: &str = "import.run";
pub(crate) const OPEN: &str = "import.run.open";
pub(crate) const CLOSE: &str = "import.run.close";
pub(crate) const ERROR_RUNNING: &str = "import.error.running";
pub(crate) const ERROR_NOTHING: &str = "import.error.nothing_to_run";
const ERROR_INLINE: &str = "import.error.inline";
const ERROR_TASK: &str = "import.error.run_task";
const ERROR_RUN_GONE: &str = "import.error.run_gone";
pub(crate) const ERROR_READ_ONLY: &str = "keel.error.token_read_only";
pub(crate) const ERROR_NOTHING_TO_UNDO: &str = "import.error.nothing_to_undo";
#[cfg(test)]
pub(crate) const KEYS: [&str; 6] = [
    ERROR_RUNNING,
    ERROR_NOTHING,
    ERROR_NOTHING_TO_UNDO,
    ERROR_INLINE,
    ERROR_TASK,
    ERROR_RUN_GONE,
];
const TASK_GET: &str = "task.get";
pub(crate) const RUNNING: &str = "running";
const APPLIED: &str = "applied";
const FAILED: &str = "failed";
const DONE: &str = "done";
const PARTIAL: &str = "partial";
const CANCELLED: &str = "cancelled";
const INTERRUPTED: &str = "interrupted";
const EVENT_OPENED: &str = "import.run.opened";
const EVENT_CLOSED: &str = "import.run.closed";
const RUNS: &str = "SELECT id, task_id FROM import_run WHERE source_id = $1 AND state = 'running' \
     ORDER BY started_at, id";
const MINE: &str = "SELECT id FROM import_run WHERE source_id = $1 AND task_id = $2 \
     AND kind = $3 AND state IN ('running', 'cancelled') ORDER BY started_at DESC, id DESC LIMIT 1";
const OWN: &str = "SELECT id, state, task_id, counts FROM import_run \
     WHERE id = $1 AND source_id = $2 AND kind = $3";
const INTERRUPT: &str = "UPDATE import_run SET state = 'interrupted', error = $2, error_params = '{}', \
     finished_at = $3 WHERE id = $1 AND state = 'running'";
const REOPEN: &str = "UPDATE import_run SET state = 'running', error = NULL, error_params = NULL, \
     finished_at = NULL WHERE id = $1 AND state = 'cancelled'";
const PLANNED: &str = "SELECT count(*) AS planned FROM import_object WHERE source_id = $1 \
     AND action IN ('create', 'update')";
const UNDOABLE: &str = "SELECT count(*) AS planned FROM import_object WHERE source_id = $1 \
     AND applied IS NOT NULL";
const INSERT: &str = "INSERT INTO import_run \
     (id, source_id, snapshot_id, task_id, started_by, kind, options, counts, state, started_at) \
     VALUES ($1, $2, $3, $4, $5, $9, $6, $7, 'running', $8)";
const ITEMS: &str = "SELECT id, kind, source_key, parent_key, name, state, action, \
     (run_id IS NOT DISTINCT FROM $2) AS mine FROM import_object \
     WHERE source_id = $1 AND (action IN ('create', 'update') OR run_id = $2) ORDER BY position, id";
const USERS: &str = "SELECT source_key, parent_key, name FROM import_object \
     WHERE source_id = $1 AND kind = 'user'";
const RUN_SOURCE: &str = "SELECT source_id, kind FROM import_run WHERE id = $1";
const COUNTS: &str = "SELECT \
     count(*) FILTER (WHERE run_id = $2 AND state = 'applied') AS applied, \
     count(*) FILTER (WHERE run_id = $2 AND state = 'failed') AS failed, \
     count(*) FILTER (WHERE action IN ('create', 'update') \
        AND NOT (run_id IS NOT DISTINCT FROM $2 AND state = 'failed')) AS remaining \
     FROM import_object WHERE source_id = $1";
const UNDONE: &str = "SELECT \
     count(*) FILTER (WHERE run_id = $2 AND state = 'undone' \
        AND NOT run_problems @> '[{\"key\": \"import.undo.account_kept\"}]') AS applied, \
     count(*) FILTER (WHERE run_id = $2 AND state = 'failed') AS failed, \
     count(*) FILTER (WHERE (applied IS NOT NULL AND NOT (run_id IS NOT DISTINCT FROM $2 \
        AND state = 'failed')) OR (run_id = $2 AND state = 'undone' \
        AND run_problems @> '[{\"key\": \"import.undo.account_kept\"}]')) AS remaining \
     FROM import_object WHERE source_id = $1";
const FINISH: &str = "UPDATE import_run SET state = $2, counts = $3, error = $4, error_params = $5, \
     finished_at = $6 WHERE id = $1 AND state = 'running'";
const STATE_OF: &str = "SELECT state, counts FROM import_run WHERE id = $1";

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct RunStart {
    source: Id,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", default)]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunCounts")]
pub(crate) struct Counts {
    planned: u64,
    applied: u64,
    failed: u64,
    left: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRan")]
pub(crate) struct Ran {
    pub(crate) run: String,
    pub(crate) state: String,
    #[serde(flatten)]
    pub(crate) counts: Counts,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Checkpoint {
    run: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunKind")]
pub(crate) enum RunKind {
    #[default]
    Import,
    Undo,
}

impl RunKind {
    fn as_str(self) -> &'static str {
        match self {
            RunKind::Import => "import",
            RunKind::Undo => apply::KIND_UNDO,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct RunOpen {
    pub(crate) source: Id,
    pub(crate) task: Id,
    pub(crate) run: Option<Id>,
    #[serde(default)]
    pub(crate) kind: RunKind,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunOpened")]
pub(crate) struct Opened {
    pub(crate) run: Option<String>,
    pub(crate) state: String,
    pub(crate) counts: Counts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunEnd")]
pub(crate) enum Ending {
    Finished,
    Cancelled,
    Interrupted,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct RunClose {
    pub(crate) run: Id,
    pub(crate) ending: Ending,
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) params: Map<String, Value>,
    #[serde(default)]
    pub(crate) deleting: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportRunClosed")]
pub(crate) struct Closed {
    pub(crate) state: String,
    pub(crate) counts: Counts,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct TaskShown {
    state: TaskState,
}

struct Going {
    id: String,
    alive: bool,
}

async fn task_alive<P>(call: &Call<P>, task: &str) -> Result<bool> {
    let id: Id = task.parse().map_err(|_| {
        KeelError::internal(ERROR_TASK)
            .param("task", shown(task))
            .field("task_id")
    })?;
    let answer = call
        .require::<dyn Caller>()?
        .call(
            call.principal().clone(),
            TASK_GET,
            json!({ "id": id }),
            CallerOptions {
                request_id: Some(call.request_id().to_owned()),
                task: None,
            },
        )
        .await;
    match answer {
        Ok(answer) => {
            let found: TaskShown = serde_json::from_value(answer)?;
            Ok(!found.state.is_final() || found.state == TaskState::Interrupted)
        }
        Err(error) if error.code() == ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

async fn running<P>(call: &Call<P>, source: &str) -> Result<Vec<Going>> {
    let rows = call
        .tx()?
        .query_all(statement(RUNS, vec![source.into()]))
        .await?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let task: Option<String> = row.try_get("", "task_id")?;
        let alive = match &task {
            Some(task) => task_alive(call, task).await?,
            None => false,
        };
        found.push(Going {
            id: row.try_get("", "id")?,
            alive,
        });
    }
    Ok(found)
}

fn going(source: &str, run: &str) -> KeelError {
    KeelError::conflict(ERROR_RUNNING)
        .param("source", source)
        .param("run", run)
}

pub(crate) async fn task_state<P>(call: &Call<P>, task: Id) -> Result<Option<Value>> {
    let answer = call
        .require::<dyn Caller>()?
        .call(
            call.principal().clone(),
            TASK_GET,
            json!({ "id": task }),
            CallerOptions {
                request_id: Some(call.request_id().to_owned()),
                task: None,
            },
        )
        .await;
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) async fn refuse_going<P>(call: &Call<P>, source: &str) -> Result<()> {
    match running(call, source)
        .await?
        .into_iter()
        .find(|run| run.alive)
    {
        Some(run) => Err(going(source, &run.id)),
        None => Ok(()),
    }
}

fn counts_of(value: Value) -> Result<Counts> {
    Ok(serde_json::from_value(value)?)
}

pub(crate) fn open() -> FunctionDef {
    function::<RunOpen, Opened>(OPEN)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<RunOpen>| async move {
            let params = call.params();
            let source = params.source.to_string();
            let task = params.task.to_string();
            let tx = call.tx()?;
            plan::hold(tx, &source).await?;
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            let runs = running(&call, &source).await?;
            let mine = match &params.run {
                Some(run) => Some(run.to_string()),
                None => tx
                    .query_one(statement(
                        MINE,
                        vec![
                            source.clone().into(),
                            task.clone().into(),
                            params.kind.as_str().into(),
                        ],
                    ))
                    .await?
                    .map(|row| row.try_get::<String>("", "id"))
                    .transpose()?,
            };
            if let Some(run) = mine {
                return resume(&call, &source, &task, &run, &runs, params.kind).await;
            }
            if let Some(run) = runs.iter().find(|run| run.alive) {
                return Err(going(&source, &run.id));
            }
            for run in &runs {
                tx.execute(statement(
                    INTERRUPT,
                    vec![run.id.clone().into(), ERROR_INTERRUPTED.into(), now.into()],
                ))
                .await?;
            }
            let (snapshot, options, parsed) = plan::current(tx, &source).await?;
            let counted = match params.kind {
                RunKind::Import => {
                    plan::refresh(&call, &source, &parsed).await?;
                    PLANNED
                }
                RunKind::Undo => UNDOABLE,
            };
            let planned = count(tx, counted, vec![source.clone().into()], "planned").await?;
            let counts = Counts {
                planned,
                left: planned,
                ..Counts::default()
            };
            if planned == 0 {
                return Ok(Opened {
                    run: None,
                    state: DONE.to_owned(),
                    counts,
                });
            }
            let run = Id::generate().to_string();
            tx.execute(statement(
                INSERT,
                vec![
                    run.clone().into(),
                    source.clone().into(),
                    snapshot.into(),
                    task.into(),
                    call.principal().login.clone().into(),
                    options.into(),
                    serde_json::to_value(&counts)?.into(),
                    now.into(),
                    params.kind.as_str().into(),
                ],
            ))
            .await?;
            call.emit(
                EVENT_OPENED,
                &json!({ "id": run, "source": source, "kind": params.kind.as_str() }),
            )?;
            Ok(Opened {
                run: Some(run),
                state: RUNNING.to_owned(),
                counts,
            })
        })
}

async fn resume(
    call: &Call<RunOpen>,
    source: &str,
    task: &str,
    run: &str,
    runs: &[Going],
    kind: RunKind,
) -> Result<Opened> {
    let tx = call.tx()?;
    let row = tx
        .query_one(statement(
            OWN,
            vec![run.into(), source.into(), kind.as_str().into()],
        ))
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_RUN_GONE).param("run", run))?;
    let state: String = row.try_get("", "state")?;
    let owner: Option<String> = row.try_get("", "task_id")?;
    let counts = counts_of(row.try_get("", "counts")?)?;
    if owner.as_deref() != Some(task) {
        return Err(KeelError::conflict(ERROR_RUN_GONE).param("run", run));
    }
    let other = runs.iter().find(|other| other.id != run && other.alive);
    let state = match (state.as_str(), other) {
        (CANCELLED, None) => {
            tx.execute(statement(REOPEN, vec![run.into()])).await?;
            call.emit(EVENT_OPENED, &json!({ "id": run, "source": source }))?;
            RUNNING.to_owned()
        }
        (RUNNING, Some(other)) => return Err(going(source, &other.id)),
        _ => state,
    };
    Ok(Opened {
        run: Some(run.to_owned()),
        state,
        counts,
    })
}

fn number(row: &QueryResult, column: &str) -> Result<u64> {
    let found: i64 = row.try_get("", column)?;
    u64::try_from(found)
        .map_err(|_| KeelError::internal("keel.error.internal").param("count", column))
}

async fn count(db: &Db, sql: &str, values: Vec<SqlValue>, column: &str) -> Result<u64> {
    let row = db
        .query_one(statement(sql, values))
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal").param("count", column))?;
    number(&row, column)
}

pub(crate) fn close() -> FunctionDef {
    function::<RunClose, Closed>(CLOSE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<RunClose>| async move {
            let params = call.params();
            let run = params.run.to_string();
            let tx = call.tx()?;
            let found = tx
                .query_one(statement(RUN_SOURCE, vec![run.clone().into()]))
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_RUN_GONE).param("run", run.as_str()))?;
            let source: String = found.try_get("", "source_id")?;
            let kind: String = found.try_get("", "kind")?;
            let tallied = if kind == apply::KIND_UNDO {
                UNDONE
            } else {
                COUNTS
            };
            plan::hold(tx, &source).await?;
            let current = tx
                .query_one(statement(STATE_OF, vec![run.clone().into()]))
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_RUN_GONE).param("run", run.as_str()))?;
            let state: String = current.try_get("", "state")?;
            let mut counts = counts_of(current.try_get("", "counts")?)?;
            if state != RUNNING {
                return Ok(Closed { state, counts });
            }
            if kind != apply::KIND_UNDO
                || matches!(params.ending, Ending::Finished)
                || !params.deleting
            {
                let options = plan::current_options(tx, &source).await?;
                plan::refresh(&call, &source, &options).await?;
            }
            let tally = tx
                .query_one(statement(
                    tallied,
                    vec![source.clone().into(), run.clone().into()],
                ))
                .await?
                .ok_or_else(|| {
                    KeelError::internal("keel.error.internal").param("run", run.as_str())
                })?;
            counts.applied = number(&tally, "applied")?;
            counts.failed = number(&tally, "failed")?;
            counts.left = number(&tally, "remaining")?;
            let state = match params.ending {
                Ending::Finished if counts.failed == 0 => DONE,
                Ending::Finished => PARTIAL,
                Ending::Cancelled => CANCELLED,
                Ending::Interrupted => INTERRUPTED,
            };
            let (error, error_params) = match (params.ending, &params.error) {
                (Ending::Interrupted, Some(error)) => (
                    Some(error.clone()),
                    Some(Value::Object(params.params.clone())),
                ),
                (Ending::Interrupted, None) => {
                    (Some(ERROR_INTERRUPTED.to_owned()), Some(json!({})))
                }
                _ => (None, None),
            };
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            tx.execute(statement(
                FINISH,
                vec![
                    run.clone().into(),
                    state.into(),
                    serde_json::to_value(&counts)?.into(),
                    error.into(),
                    error_params.into(),
                    now.into(),
                ],
            ))
            .await?;
            call.emit(
                EVENT_CLOSED,
                &json!({ "id": run, "source": source, "state": state, "kind": kind }),
            )?;
            Ok(Closed {
                state: state.to_owned(),
                counts,
            })
        })
}

struct Item {
    id: String,
    kind: String,
    key: String,
    parent: Option<String>,
    name: String,
    state: String,
    action: Option<String>,
    mine: bool,
}

impl Item {
    fn read(row: &QueryResult) -> Result<Self> {
        Ok(Self {
            id: row.try_get("", "id")?,
            kind: row.try_get("", "kind")?,
            key: row.try_get("", "source_key")?,
            parent: row.try_get("", "parent_key")?,
            name: row.try_get("", "name")?,
            state: row.try_get("", "state")?,
            action: row.try_get("", "action")?,
            mine: row.try_get("", "mine")?,
        })
    }

    fn settled(&self) -> bool {
        self.mine && (self.state == APPLIED || self.state == FAILED)
    }

    fn updates(&self) -> bool {
        self.action.as_deref() == Some(plan::UPDATE)
    }

    fn done(&self) -> &'static str {
        if self.updates() { "updated" } else { "applied" }
    }

    fn label(&self) -> &'static str {
        match self.kind.as_str() {
            KIND_USER => "user",
            KIND_ZONE => "zone",
            KIND_REPLICA => "secondary zone",
            _ => "object",
        }
    }
}

fn rank(kind: &str) -> u8 {
    match kind {
        KIND_USER => 0,
        KIND_ZONE => 1,
        _ => 2,
    }
}

pub(crate) fn depths(users: &HashMap<String, (Option<String>, String)>) -> HashMap<String, usize> {
    let mut found = HashMap::with_capacity(users.len());
    for key in users.keys() {
        let mut seen = HashSet::from([key.as_str()]);
        let mut depth = 0_usize;
        let mut at = key.as_str();
        while let Some((Some(parent), _)) = users.get(at) {
            if !users.contains_key(parent) || !seen.insert(parent.as_str()) {
                break;
            }
            depth += 1;
            at = parent.as_str();
        }
        found.insert(key.clone(), depth);
    }
    found
}

struct Runner<'a> {
    call: &'a Call<RunStart>,
    task: TaskHandle,
    caller: Arc<dyn Caller>,
    source: String,
}

impl Runner<'_> {
    async fn invoke<T: DeserializeOwned>(&self, func: &str, params: &impl Serialize) -> Result<T> {
        let answer = self
            .caller
            .call(
                self.call.principal().clone(),
                func,
                serde_json::to_value(params)?,
                CallerOptions {
                    request_id: Some(self.call.request_id().to_owned()),
                    task: None,
                },
            )
            .await?;
        Ok(serde_json::from_value(answer)?)
    }

    async fn go(&self) -> Result<Ran> {
        let resumed = self.task.resume_from::<Checkpoint>()?;
        let run = match resumed {
            Some(checkpoint) => Some(checkpoint.run.parse::<Id>().map_err(|_| {
                KeelError::internal(ERROR_RUN_GONE).param("run", shown(&checkpoint.run))
            })?),
            None => None,
        };
        let opened: Opened = self
            .invoke(
                OPEN,
                &RunOpen {
                    source: self.call.params().source,
                    task: self.task.id(),
                    run,
                    kind: RunKind::Import,
                },
            )
            .await?;
        let Some(run) = opened.run else {
            return Err(KeelError::conflict(ERROR_NOTHING).param("source", self.source.as_str()));
        };
        if opened.state != RUNNING {
            return Ok(Ran {
                run,
                state: opened.state,
                counts: opened.counts,
            });
        }
        self.task
            .checkpoint(&Checkpoint { run: run.clone() })
            .await?;
        match self.work(&run).await {
            Ok(ran) => Ok(ran),
            Err(error) if matches!(error.key(), CANCELLED_KEY | INTERRUPTED_KEY) => Err(error),
            Err(error) => Err(self.interrupted(&run, error).await),
        }
    }

    async fn close(&self, run: &str, ending: Ending, error: Option<&KeelError>) -> Result<Closed> {
        let (error, params) = match error {
            Some(error) => {
                let (key, params) = apply::reason_of(error);
                (Some(key), params)
            }
            None => (None, Map::new()),
        };
        let run: Id = run
            .parse()
            .map_err(|_| KeelError::internal(ERROR_RUN_GONE).param("run", shown(run)))?;
        self.invoke(
            CLOSE,
            &RunClose {
                run,
                ending,
                error,
                params,
                deleting: false,
            },
        )
        .await
    }

    async fn interrupted(&self, run: &str, error: KeelError) -> KeelError {
        match self.close(run, Ending::Interrupted, Some(&error)).await {
            Ok(_) => error,
            Err(closing) => error.source(closing),
        }
    }

    async fn stopped(&self, run: &str, stop: TaskStop) -> KeelError {
        let error = self.task.stopped(stop);
        if stop == TaskStop::Interrupted {
            return error;
        }
        match self.close(run, Ending::Cancelled, None).await {
            Ok(_) => error,
            Err(closing) => error.source(closing),
        }
    }

    async fn items(&self, run: &str) -> Result<Vec<Item>> {
        let db = self.call.db();
        let rows = db
            .query_all(statement(
                ITEMS,
                vec![self.source.clone().into(), run.into()],
            ))
            .await?;
        let mut items = rows.iter().map(Item::read).collect::<Result<Vec<_>>>()?;
        let users = self.users().await?;
        let depth = depths(&users);
        items.sort_by_key(|item| {
            let deep = if item.kind == KIND_USER {
                depth.get(&item.key).copied().unwrap_or_default()
            } else {
                0
            };
            (rank(&item.kind), deep)
        });
        Ok(items)
    }

    async fn users(&self) -> Result<HashMap<String, (Option<String>, String)>> {
        let rows = self
            .call
            .db()
            .query_all(statement(USERS, vec![self.source.clone().into()]))
            .await?;
        let mut users = HashMap::with_capacity(rows.len());
        for row in rows {
            users.insert(
                row.try_get("", "source_key")?,
                (row.try_get("", "parent_key")?, row.try_get("", "name")?),
            );
        }
        Ok(users)
    }

    async fn work(&self, run: &str) -> Result<Ran> {
        let items = self.items(run).await?;
        let users = self.users().await?;
        let total = u64::try_from(items.len()).unwrap_or(u64::MAX);
        let mut failed: HashSet<String> = items
            .iter()
            .filter(|item| item.kind == KIND_USER && item.mine && item.state == FAILED)
            .map(|item| item.key.clone())
            .collect();
        let mut done = 0_u64;
        self.task.progress(done, Some(total), None).await?;
        for item in &items {
            if item.settled() {
                done += 1;
                continue;
            }
            if let Some(stop) = self.task.stop() {
                return Err(self.stopped(run, stop).await);
            }
            let failed_parent = match item.kind.as_str() {
                KIND_USER | KIND_ZONE if !item.updates() => item
                    .parent
                    .as_deref()
                    .filter(|parent| failed.contains(*parent)),
                _ => None,
            };
            let outcome = match failed_parent {
                Some(parent) => {
                    let name = users.get(parent).map_or(parent, |found| found.1.as_str());
                    Err(KeelError::conflict(apply::ERROR_PARENT_FAILED)
                        .param("parent", shown(name)))
                }
                None => {
                    self.invoke::<Value>(
                        apply::APPLY,
                        &Pick {
                            run: run.to_owned(),
                            object: item.id.clone(),
                        },
                    )
                    .await
                }
            };
            done += 1;
            match outcome {
                Ok(_) => {
                    self.task
                        .log(&format!(
                            "{} {} {}",
                            item.done(),
                            item.label(),
                            shown(&item.name)
                        ))
                        .await?;
                }
                Err(error) => {
                    let (key, params) = apply::reason_of(&error);
                    let marked = self
                        .invoke::<Marked>(
                            apply::FAIL,
                            &Failing {
                                run: run.to_owned(),
                                object: item.id.clone(),
                                error: key.clone(),
                                params,
                            },
                        )
                        .await;
                    if let Err(marking) = marked {
                        return Err(marking.source(error));
                    }
                    if item.kind == KIND_USER {
                        failed.insert(item.key.clone());
                    }
                    self.task
                        .log(&format!(
                            "failed {} {}: {}",
                            item.label(),
                            shown(&item.name),
                            shown(&key)
                        ))
                        .await?;
                }
            }
            let message = format!("{} {} ({done} of {total})", item.label(), shown(&item.name));
            self.task
                .progress(done, Some(total), Some(&message))
                .await?;
        }
        let closed = self.close(run, Ending::Finished, None).await?;
        Ok(Ran {
            run: run.to_owned(),
            state: closed.state,
            counts: closed.counts,
        })
    }
}

pub(crate) fn run() -> FunctionDef {
    function::<RunStart, Ran>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .key("source")
        .unowned()
        .class(CLASS)
        .resumable()
        .ui(ActionScreen::new("import.run.title").result(ScreenResult::Task))
        .handler(|call: Call<RunStart>| async move {
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(ERROR_READ_ONLY).param("function", RUN));
            }
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let runner = Runner {
                call: &call,
                task: task.clone(),
                caller: call.require::<dyn Caller>()?,
                source: call.params().source.to_string(),
            };
            runner.go().await
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_come_before_children_and_a_cycle_ends_the_walk() {
        let users: HashMap<String, (Option<String>, String)> = [
            ("a", None),
            ("b", Some("a")),
            ("c", Some("b")),
            ("x", Some("y")),
            ("y", Some("x")),
            ("lost", Some("nobody")),
        ]
        .into_iter()
        .map(|(key, parent)| (key.to_owned(), (parent.map(str::to_owned), key.to_owned())))
        .collect();
        let found = depths(&users);
        assert_eq!(found["a"], 0);
        assert_eq!(found["b"], 1);
        assert_eq!(found["c"], 2);
        assert_eq!(found["lost"], 0);
        assert!(found["x"] <= 1 && found["y"] <= 1);
    }
}
