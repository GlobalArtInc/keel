use std::collections::HashMap;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, Value as SqlValue};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, CallerOptions};
use keel::sdk::task::{CANCELLED_KEY, TaskHandle};
use keel::sdk::tokio;
use keel::types::{ErrorCode, TaskState};

use crate::apply::{
    self, ACCOUNT_DELETING, AccountHere, Applied, Failing, Listed, Marked, PRIMARY_HOLD,
    PrimaryHere, RecordHere, ReplicaApplied, ReplicaHere, UserApplied, ZONE_HOLD, ZoneApplied,
    ZoneHere, lookup,
};
use crate::functions::CLASS;
use crate::intake::{KIND_REPLICA, KIND_USER, KIND_ZONE, shown};
use crate::plan;
use crate::problem::Stored;
use crate::run::{self, Closed, Ending, Opened, Ran, RunClose, RunKind, RunOpen};
use crate::zone::Severity;

pub(crate) const UNDO: &str = "import.run.undo";
pub(crate) const STEP: &str = "import.undo.apply";
const ZONE_CHANGED: &str = "import.undo.zone_changed";
const REPLICA_CHANGED: &str = "import.undo.replica_changed";
const ACCOUNT_IN_USE: &str = "import.undo.account_in_use";
const ACCOUNT_KEPT: &str = "import.undo.account_kept";
const WHAT_ACCOUNT: &str = "import.undo.what.account";
const WHAT_LOGIN: &str = "import.undo.what.login";
const WHAT_ZONE: &str = "import.undo.what.zone";
const WHAT_TEMPLATE: &str = "import.undo.what.template";
const WHAT_HOSTING_USER: &str = "import.undo.what.hosting_user";
const WHAT_MAIL_DOMAIN: &str = "import.undo.what.mail_domain";
const ERROR_ACCOUNT_LEFT: &str = "import.error.account_left";
const ERROR_INLINE: &str = "import.error.inline";
const ERROR_RUN_GONE: &str = "import.error.run_gone";
#[cfg(test)]
const KEYS: [&str; 11] = [
    ZONE_CHANGED,
    REPLICA_CHANGED,
    ACCOUNT_IN_USE,
    ACCOUNT_KEPT,
    WHAT_ACCOUNT,
    WHAT_LOGIN,
    WHAT_ZONE,
    WHAT_TEMPLATE,
    WHAT_HOSTING_USER,
    WHAT_MAIL_DOMAIN,
    ERROR_ACCOUNT_LEFT,
];
const FUNCTION_NOT_FOUND: &str = "keel.error.function_not_found";
const UNSIGNED: &str = "unsigned";
const ACCOUNT_GET: &str = "keel.account.get";
const ACCOUNT_LIST: &str = "keel.account.list";
const ACCOUNT_DELETE: &str = "keel.account.delete";
const PRINCIPAL_LIST: &str = "keel.principal.list";
const ZONE_LIST: &str = "dns.zone.list";
const ZONE_DELETE: &str = "dns.zone.delete";
const RECORD_LIST: &str = "dns.record.list";
const RECORD_PARENT: &str = "zone_id";
const TEMPLATE_LIST: &str = "dns.template.list";
const REPLICA_GET: &str = "dns.replica.get";
const REPLICA_DELETE: &str = "dns.replica.delete";
const PRIMARY_DELETE: &str = "dns.primary.delete";
const HOSTING_USER_LIST: &str = "hosting.user.list";
const MAIL_DOMAIN_LIST: &str = "hosting.mail.domain.list";
const ACCOUNT_FILTER: &str = "accountId";
const PARENT_FILTER: &str = "parentId";
const PAGE: u64 = 200;
const ID_MAX: u32 = 64;
const LOOK: Duration = Duration::from_secs(1);
const OBJECT: &str = "SELECT id, source_id, kind, name, applied, run_id, run_problems \
     FROM import_object WHERE id = $1 FOR UPDATE";
const UNDONE: &str = "UPDATE import_object SET state = 'undone', target_id = NULL, applied = NULL, \
     applied_digest = NULL, created_by_run = NULL, run_id = $2, run_problems = $3, error = NULL, \
     error_params = NULL, updated_at = $4 WHERE id = $1";
const KEPT: &str = "UPDATE import_object SET run_id = $2, run_problems = $3, updated_at = $4 \
     WHERE id = $1";
const SECRETS: &str = "DELETE FROM import_secret WHERE object_id = $1";
const ITEMS: &str = "SELECT id, kind, source_key, parent_key, name, \
     (run_id IS NOT DISTINCT FROM $2) AS mine, \
     coalesce(kind = 'replica' AND (applied->>'primaryCreated' = 'true' \
        OR applied->'abandoned' IS NOT NULL), false) AS answers \
     FROM import_object WHERE source_id = $1 AND (applied IS NOT NULL OR run_id = $2) \
     ORDER BY position, id";
const USERS: &str = "SELECT source_key, parent_key, name FROM import_object \
     WHERE source_id = $1 AND kind = 'user'";
const UNDO_PREFIX: &str = "import.undo.";

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn absent(error: &KeelError) -> bool {
    error.key() == FUNCTION_NOT_FOUND || error.code() == ErrorCode::License
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportUndoStart")]
struct UndoStart {
    source: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportUndoStep")]
struct Step {
    #[schemars(length(min = 1, max = ID_MAX))]
    run: String,
    #[schemars(length(min = 1, max = ID_MAX))]
    object: String,
    #[serde(default)]
    settle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportUndoOutcome")]
enum Outcome {
    Deleted,
    Gone,
    Kept,
    Forgotten,
    Deleting,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportUndoStepped")]
struct Stepped {
    outcome: Outcome,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    task: Option<Id>,
    #[serde(default)]
    primaries: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Pending {
    object: String,
    task: Id,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Checkpoint {
    run: String,
    #[serde(default)]
    deleting: Option<Pending>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Queued {
    task: QueuedTask,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct QueuedTask {
    id: Id,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct RecordRow {
    id: String,
    #[serde(flatten)]
    here: RecordHere,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Row {
    id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct TaskSeen {
    state: TaskState,
    #[serde(default)]
    error: Option<Value>,
}

enum Verdict {
    Deleted,
    Gone,
    Kept(&'static str, Option<&'static str>),
    Forgotten,
    Deleting(Id),
}

struct ObjectRow {
    id: String,
    source: String,
    kind: String,
    name: String,
    applied: Option<Value>,
    run: Option<String>,
    run_problems: Value,
}

impl ObjectRow {
    fn read(row: &QueryResult) -> Result<Self> {
        Ok(Self {
            id: row.try_get("", "id")?,
            source: row.try_get("", "source_id")?,
            kind: row.try_get("", "kind")?,
            name: row.try_get("", "name")?,
            applied: row.try_get("", "applied")?,
            run: row.try_get("", "run_id")?,
            run_problems: row.try_get("", "run_problems")?,
        })
    }
}

fn not_planned() -> KeelError {
    KeelError::conflict(apply::ERROR_NOT_PLANNED).param("action", "undo")
}

async fn invoke<P, T: DeserializeOwned>(call: &Call<P>, func: &str, params: Value) -> Result<T> {
    apply::invoke(call, func, params).await
}

async fn listed<P>(
    call: &Call<P>,
    func: &str,
    filters: Value,
    scope: Value,
    page: u64,
) -> Result<Option<Listed<Value>>> {
    let params = json!({ "page": page, "pageSize": PAGE, "filters": filters, "scope": scope });
    match call.invoke(func, params).await {
        Ok(answer) => Ok(Some(serde_json::from_value(answer)?)),
        Err(error) if absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn every<P, T: DeserializeOwned>(
    call: &Call<P>,
    func: &str,
    filters: Value,
    scope: Value,
) -> Result<Option<Vec<T>>> {
    let mut found = Vec::new();
    let mut page = 1_u64;
    loop {
        let Some(listed) = listed(call, func, filters.clone(), scope.clone(), page).await? else {
            return Ok(None);
        };
        let empty = listed.data.is_empty();
        for row in listed.data {
            found.push(serde_json::from_value(row)?);
        }
        if empty || page.saturating_mul(PAGE) >= listed.total {
            return Ok(Some(found));
        }
        page += 1;
    }
}

async fn any_of<P>(call: &Call<P>, func: &str, key: &str, account: &str) -> Result<bool> {
    let filters = json!([{ "key": key, "value": account }]);
    Ok(listed(call, func, filters, json!({}), 1)
        .await?
        .is_some_and(|found| found.total > 0 || !found.data.is_empty()))
}

async fn records_of(call: &Call<Step>, zone: &str) -> Result<Vec<RecordRow>> {
    every(call, RECORD_LIST, json!([]), json!({ RECORD_PARENT: zone }))
        .await?
        .ok_or_else(|| KeelError::not_found(FUNCTION_NOT_FOUND).param("function", RECORD_LIST))
}

async fn same_zone(call: &Call<Step>, applied: &ZoneApplied, here: &ZoneHere) -> Result<bool> {
    if here.soa() != applied.soa || here.account_id != applied.account || here.dnssec != UNSIGNED {
        return Ok(false);
    }
    let records = records_of(call, &here.id).await?;
    if records.len() != applied.records.len() {
        return Ok(false);
    }
    let found: HashMap<&str, &RecordHere> = records
        .iter()
        .map(|record| (record.id.as_str(), &record.here))
        .collect();
    Ok(applied.records.iter().all(|entry| {
        found
            .get(entry.id.as_str())
            .is_some_and(|record| record.zone_id == here.id && apply::same_record(entry, record))
    }))
}

async fn zone_undo(call: &Call<Step>, applied: &ZoneApplied) -> Result<Verdict> {
    let Some(here) = lookup::<_, ZoneHere>(call, ZONE_HOLD, json!({ "id": applied.zone })).await?
    else {
        return Ok(Verdict::Gone);
    };
    if !same_zone(call, applied, &here).await? {
        return Ok(Verdict::Kept(ZONE_CHANGED, None));
    }
    invoke::<_, Value>(call, ZONE_DELETE, json!({ "ids": [here.id] })).await?;
    Ok(Verdict::Deleted)
}

async fn primaries_undo(call: &Call<Step>, applied: &ReplicaApplied) -> Result<Vec<String>> {
    let mut kept = Vec::new();
    for created in applied.created() {
        let found: Option<PrimaryHere> =
            lookup(call, PRIMARY_HOLD, json!({ "id": created.primary })).await?;
        let Some(found) = found else {
            continue;
        };
        let written = apply::addresses(&created.masters);
        let unused = found.replicas == 0 && found.held == 0 && found.peer.is_none();
        if unused && written.is_some() && apply::addresses(&found.addresses) == written {
            invoke::<_, Value>(call, PRIMARY_DELETE, json!({ "ids": [created.primary] })).await?;
        } else {
            kept.push(created.primary);
        }
    }
    Ok(kept)
}

async fn replica_undo(
    call: &Call<Step>,
    applied: &ReplicaApplied,
) -> Result<(Verdict, Vec<String>)> {
    let held: Option<PrimaryHere> =
        lookup(call, PRIMARY_HOLD, json!({ "id": applied.primary })).await?;
    let here: Option<ReplicaHere> =
        lookup(call, REPLICA_GET, json!({ "id": applied.replica })).await?;
    let verdict = match (held, here) {
        (_, None) => Verdict::Gone,
        (None, Some(_)) => Verdict::Kept(REPLICA_CHANGED, None),
        (Some(_), Some(here)) if here.primary != applied.primary => {
            Verdict::Kept(REPLICA_CHANGED, None)
        }
        (Some(_), Some(here)) => {
            invoke::<_, Value>(call, REPLICA_DELETE, json!({ "ids": [here.id] })).await?;
            Verdict::Deleted
        }
    };
    let kept = primaries_undo(call, applied).await?;
    Ok((verdict, kept))
}

async fn in_use(
    call: &Call<Step>,
    applied: &UserApplied,
    account: &str,
) -> Result<Option<&'static str>> {
    if any_of(call, ACCOUNT_LIST, PARENT_FILTER, account).await? {
        return Ok(Some(WHAT_ACCOUNT));
    }
    let filters = json!([{ "key": ACCOUNT_FILTER, "value": account }]);
    let principals: Vec<Row> = every(call, PRINCIPAL_LIST, filters, json!({}))
        .await?
        .unwrap_or_default();
    let own = applied
        .principal
        .as_deref()
        .filter(|_| applied.principal_created);
    if principals
        .iter()
        .any(|principal| Some(principal.id.as_str()) != own)
    {
        return Ok(Some(WHAT_LOGIN));
    }
    for (func, what) in [
        (ZONE_LIST, WHAT_ZONE),
        (TEMPLATE_LIST, WHAT_TEMPLATE),
        (HOSTING_USER_LIST, WHAT_HOSTING_USER),
        (MAIL_DOMAIN_LIST, WHAT_MAIL_DOMAIN),
    ] {
        if any_of(call, func, ACCOUNT_FILTER, account).await? {
            return Ok(Some(what));
        }
    }
    Ok(None)
}

async fn delete_account(call: &Call<Step>, account: &str) -> Result<Verdict> {
    let queued: Queued = invoke(call, ACCOUNT_DELETE, json!({ "id": account })).await?;
    Ok(Verdict::Deleting(queued.task.id))
}

async fn user_undo(
    call: &Call<Step>,
    object: &ObjectRow,
    applied: &UserApplied,
    source_key: &str,
    settle: bool,
) -> Result<Verdict> {
    let found: Option<AccountHere> =
        lookup(call, ACCOUNT_GET, json!({ "id": applied.account })).await?;
    let Some(found) = found else {
        return Ok(Verdict::Gone);
    };
    if settle {
        return Err(KeelError::conflict(ERROR_ACCOUNT_LEFT).param("name", shown(&object.name)));
    }
    let identity = plan::identity(source_key, &object.name);
    let ours = found.origin.as_deref() == Some(identity.origin.as_str())
        && found.external_id.as_deref() == Some(identity.external_id.as_str());
    if !ours || !applied.account_created {
        return Ok(Verdict::Forgotten);
    }
    if found.state == ACCOUNT_DELETING {
        return delete_account(call, &found.id).await;
    }
    if let Some(what) = in_use(call, applied, &found.id).await? {
        return Ok(Verdict::Kept(ACCOUNT_IN_USE, Some(what)));
    }
    delete_account(call, &found.id).await
}

fn reason_of(key: &str, what: Option<&str>) -> Stored {
    let stored = Stored::new(Severity::Warning, key);
    match what {
        Some(what) => stored.param("reason", what),
        None => stored,
    }
}

fn reported(kept: &Value, reason: &Stored) -> Result<Value> {
    let mut problems: Vec<Value> = kept
        .as_array()
        .map(|all| {
            all.iter()
                .filter(|problem| {
                    !problem
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| key.starts_with(UNDO_PREFIX))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    problems.push(serde_json::to_value(reason)?);
    Ok(Value::Array(problems))
}

async fn written(
    call: &Call<Step>,
    object: &ObjectRow,
    run: &str,
    verdict: &Verdict,
) -> Result<Outcome> {
    let tx = call.tx()?;
    let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
    let (outcome, sql, problems) = match verdict {
        Verdict::Deleting(_) => return Ok(Outcome::Deleting),
        Verdict::Deleted => (Outcome::Deleted, UNDONE, json!([])),
        Verdict::Gone => (Outcome::Gone, UNDONE, json!([])),
        Verdict::Forgotten => (
            Outcome::Forgotten,
            UNDONE,
            serde_json::to_value([reason_of(ACCOUNT_KEPT, None)])?,
        ),
        Verdict::Kept(key, what) => (
            Outcome::Kept,
            KEPT,
            reported(&object.run_problems, &reason_of(key, *what))?,
        ),
    };
    tx.execute(statement(
        sql,
        vec![
            object.id.clone().into(),
            run.into(),
            problems.into(),
            now.into(),
        ],
    ))
    .await?;
    if matches!(outcome, Outcome::Deleted | Outcome::Gone) {
        tx.execute(statement(SECRETS, vec![object.id.clone().into()]))
            .await?;
    }
    call.emit(
        "import.object.undone",
        &json!({ "id": object.id, "source": object.source, "run": run, "outcome": outcome }),
    )?;
    Ok(outcome)
}

pub(crate) fn step() -> FunctionDef {
    function::<Step, Stepped>(STEP)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Step>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let early = apply::run_of(tx, &params.run).await?;
            let source_key = plan::hold(tx, &early.source).await?;
            let run = apply::run_of(tx, &params.run).await?;
            if run.state != run::RUNNING || run.kind != apply::KIND_UNDO {
                return Err(KeelError::conflict(apply::ERROR_RUN_CLOSED)
                    .param("run", params.run.as_str())
                    .param("state", run.state));
            }
            let object = tx
                .query_one(statement(OBJECT, vec![params.object.clone().into()]))
                .await?
                .map(|row| ObjectRow::read(&row))
                .transpose()?
                .filter(|object| object.source == run.source)
                .ok_or_else(|| {
                    KeelError::not_found("keel.error.not_found")
                        .field("object")
                        .param("object", params.object.as_str())
                })?;
            if object.run.as_deref() == Some(params.run.as_str()) {
                return Err(not_planned());
            }
            let applied: Applied = object
                .applied
                .clone()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| apply::unreadable(&object.id).source(error))?
                .ok_or_else(not_planned)?;
            let mut primaries = Vec::new();
            let verdict = match (object.kind.as_str(), &applied) {
                (KIND_ZONE, Applied::Zone(zone)) => zone_undo(&call, zone).await?,
                (KIND_REPLICA, Applied::Replica(replica)) => {
                    let (verdict, kept) = replica_undo(&call, replica).await?;
                    primaries = kept;
                    verdict
                }
                (KIND_USER, Applied::User(user)) => {
                    user_undo(&call, &object, user, &source_key, params.settle).await?
                }
                _ => return Err(apply::unreadable(&object.id)),
            };
            let outcome = written(&call, &object, &params.run, &verdict).await?;
            let (reason, task) = match verdict {
                Verdict::Kept(key, _) => (Some(key.to_owned()), None),
                Verdict::Forgotten => (Some(ACCOUNT_KEPT.to_owned()), None),
                Verdict::Deleting(task) => (None, Some(task)),
                Verdict::Deleted | Verdict::Gone => (None, None),
            };
            Ok(Stepped {
                outcome,
                reason,
                task,
                primaries,
            })
        })
}

struct Item {
    id: String,
    kind: String,
    key: String,
    name: String,
    mine: bool,
    answers: bool,
}

impl Item {
    fn read(row: &QueryResult) -> Result<Self> {
        Ok(Self {
            id: row.try_get("", "id")?,
            kind: row.try_get("", "kind")?,
            key: row.try_get("", "source_key")?,
            name: row.try_get("", "name")?,
            mine: row.try_get("", "mine")?,
            answers: row.try_get("", "answers")?,
        })
    }

    fn rank(&self) -> u8 {
        match self.kind.as_str() {
            KIND_ZONE => 0,
            KIND_REPLICA if !self.answers => 1,
            KIND_REPLICA => 2,
            _ => 3,
        }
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

fn reason_of_task(error: Option<&Value>) -> (String, Map<String, Value>) {
    let Some(error) = error else {
        return (crate::store::ERROR_INTERRUPTED.to_owned(), Map::new());
    };
    let field = error
        .get("fields")
        .and_then(Value::as_array)
        .and_then(|fields| {
            fields.iter().find_map(|field| {
                let key = field.get("key")?.as_str()?.to_owned();
                let params = field
                    .get("params")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                Some((key, params))
            })
        });
    field.unwrap_or_else(|| {
        let key = error
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or(crate::store::ERROR_INTERRUPTED)
            .to_owned();
        let params = error
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        (key, params)
    })
}

struct Undoer<'a> {
    call: &'a Call<UndoStart>,
    task: TaskHandle,
    caller: Arc<dyn Caller>,
    source: String,
}

enum Settled {
    Done(Outcome, Option<String>, Vec<String>),
    Failed(String, Map<String, Value>, KeelError),
}

impl Undoer<'_> {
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
        let run = match &resumed {
            Some(checkpoint) => Some(checkpoint.run.parse::<Id>().map_err(|_| {
                KeelError::internal(ERROR_RUN_GONE).param("run", shown(&checkpoint.run))
            })?),
            None => None,
        };
        let opened: Opened = self
            .invoke(
                run::OPEN,
                &RunOpen {
                    source: self.call.params().source,
                    task: self.task.id(),
                    run,
                    kind: RunKind::Undo,
                },
            )
            .await?;
        let Some(run) = opened.run else {
            return Err(KeelError::conflict(run::ERROR_NOTHING_TO_UNDO)
                .param("source", self.source.as_str()));
        };
        if opened.state != run::RUNNING {
            return Ok(Ran {
                run,
                state: opened.state,
                counts: opened.counts,
            });
        }
        let pending = resumed.and_then(|checkpoint| checkpoint.deleting);
        self.task
            .checkpoint(&Checkpoint {
                run: run.clone(),
                deleting: pending.clone(),
            })
            .await?;
        match self.work(&run, pending).await {
            Ok(ran) => Ok(ran),
            Err(error) if error.key() == CANCELLED_KEY => Err(error),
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
            run::CLOSE,
            &RunClose {
                run,
                ending,
                error,
                params,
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

    async fn cancelled(&self, run: &str) -> KeelError {
        let cancelled = self.task.cancelled();
        match self.close(run, Ending::Cancelled, None).await {
            Ok(_) => cancelled,
            Err(closing) => cancelled.source(closing),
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
        let users = db
            .query_all(statement(USERS, vec![self.source.clone().into()]))
            .await?;
        let mut parents = HashMap::with_capacity(users.len());
        for row in users {
            parents.insert(
                row.try_get::<String>("", "source_key")?,
                (
                    row.try_get::<Option<String>>("", "parent_key")?,
                    row.try_get::<String>("", "name")?,
                ),
            );
        }
        let depth = run::depths(&parents);
        items.sort_by_key(|item| {
            let deep = if item.kind == KIND_USER {
                depth.get(&item.key).copied().unwrap_or_default()
            } else {
                0
            };
            (item.rank(), std::cmp::Reverse(deep))
        });
        Ok(items)
    }

    async fn step(&self, run: &str, object: &str, settle: bool) -> Result<Stepped> {
        self.invoke(
            STEP,
            &Step {
                run: run.to_owned(),
                object: object.to_owned(),
                settle,
            },
        )
        .await
    }

    async fn waited(&self, run: &str, task: Id) -> Result<TaskSeen> {
        loop {
            if self.task.is_cancelled() {
                return Err(self.cancelled(run).await);
            }
            let Some(seen) = run::task_state(self.call, task).await? else {
                return Ok(TaskSeen {
                    state: TaskState::Done,
                    error: None,
                });
            };
            let seen: TaskSeen = serde_json::from_value(seen)?;
            if matches!(
                seen.state,
                TaskState::Done | TaskState::Failed | TaskState::Cancelled
            ) {
                return Ok(seen);
            }
            tokio::time::sleep(LOOK).await;
        }
    }

    async fn deleted(&self, run: &str, object: &str, task: Id) -> Result<Settled> {
        self.task
            .checkpoint(&Checkpoint {
                run: run.to_owned(),
                deleting: Some(Pending {
                    object: object.to_owned(),
                    task,
                }),
            })
            .await?;
        let seen = self.waited(run, task).await?;
        let settled = match self.step(run, object, true).await {
            Ok(stepped) => Settled::Done(stepped.outcome, stepped.reason, stepped.primaries),
            Err(error) if error.key() == ERROR_ACCOUNT_LEFT => {
                let (key, params) = if seen.state == TaskState::Done {
                    apply::reason_of(&error)
                } else {
                    reason_of_task(seen.error.as_ref())
                };
                Settled::Failed(key, params, error)
            }
            Err(error) => {
                let (key, params) = apply::reason_of(&error);
                Settled::Failed(key, params, error)
            }
        };
        self.task
            .checkpoint(&Checkpoint {
                run: run.to_owned(),
                deleting: None,
            })
            .await?;
        Ok(settled)
    }

    async fn settle(&self, run: &str, item: &Item, pending: Option<&Pending>) -> Result<Settled> {
        if let Some(pending) = pending.filter(|pending| pending.object == item.id) {
            return self.deleted(run, &item.id, pending.task).await;
        }
        match self.step(run, &item.id, false).await {
            Ok(Stepped {
                outcome: Outcome::Deleting,
                task: Some(task),
                ..
            }) => self.deleted(run, &item.id, task).await,
            Ok(stepped) => Ok(Settled::Done(
                stepped.outcome,
                stepped.reason,
                stepped.primaries,
            )),
            Err(error) => {
                let (key, params) = apply::reason_of(&error);
                Ok(Settled::Failed(key, params, error))
            }
        }
    }

    async fn work(&self, run: &str, pending: Option<Pending>) -> Result<Ran> {
        let items = self.items(run).await?;
        let total = u64::try_from(items.len()).unwrap_or(u64::MAX);
        let mut done = 0_u64;
        self.task.progress(done, Some(total), None).await?;
        for item in &items {
            if item.mine {
                done += 1;
                continue;
            }
            if self.task.is_cancelled() {
                return Err(self.cancelled(run).await);
            }
            let settled = self.settle(run, item, pending.as_ref()).await?;
            done += 1;
            match settled {
                Settled::Done(outcome, reason, primaries) => {
                    let verb = match outcome {
                        Outcome::Deleted | Outcome::Gone => "deleted",
                        Outcome::Forgotten => "forgot",
                        Outcome::Kept | Outcome::Deleting => "kept",
                    };
                    let why = reason.map(|key| format!(": {key}")).unwrap_or_default();
                    self.task
                        .log(&format!(
                            "{verb} {} {}{why}",
                            item.label(),
                            shown(&item.name)
                        ))
                        .await?;
                    for primary in primaries {
                        self.task
                            .log(&format!("kept primary server {}", shown(&primary)))
                            .await?;
                    }
                }
                Settled::Failed(key, params, error) => {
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

pub(crate) fn undo() -> FunctionDef {
    function::<UndoStart, Ran>(UNDO)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .key("source")
        .unowned()
        .class(CLASS)
        .resumable()
        .ui(ActionScreen::new("import.run.undo.title").result(ScreenResult::Task))
        .handler(|call: Call<UndoStart>| async move {
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(run::ERROR_READ_ONLY).param("function", UNDO));
            }
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let undoer = Undoer {
                call: &call,
                task: task.clone(),
                caller: call.require::<dyn Caller>()?,
                source: call.params().source.to_string(),
            };
            undoer.go().await
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text<'a>(catalogue: &'a Value, key: &str) -> Option<&'a str> {
        key.split('.')
            .try_fold(catalogue, |node, segment| node.get(segment))
            .and_then(Value::as_str)
    }

    #[test]
    fn every_reason_of_an_undo_has_a_text_in_en_and_ru() {
        for raw in [
            include_str!("../i18n/en.json"),
            include_str!("../i18n/ru.json"),
        ] {
            let catalogue: Value = serde_json::from_str(raw).expect("a catalogue");
            let missing: Vec<&str> = KEYS
                .iter()
                .copied()
                .filter(|key| text(&catalogue, key).is_none_or(str::is_empty))
                .collect();
            assert!(missing.is_empty(), "{missing:?}");
        }
    }

    #[test]
    fn a_failed_deletion_answers_with_the_reason_of_its_task() {
        let error = json!({ "key": "keel.account.error.rows_remain", "params": { "detail": "x" } });
        assert_eq!(
            reason_of_task(Some(&error)).0,
            "keel.account.error.rows_remain"
        );
        let field = json!({ "key": "outer", "fields": [{ "key": "inner", "params": {} }] });
        assert_eq!(reason_of_task(Some(&field)).0, "inner");
        assert_eq!(reason_of_task(None).0, crate::store::ERROR_INTERRUPTED);
    }

    #[test]
    fn a_kept_row_gets_one_reason_of_the_undo_and_keeps_the_report_of_the_import() {
        let before = json!([
            { "severity": "warning", "key": "import.record.refused", "params": {} },
            { "severity": "warning", "key": ZONE_CHANGED, "params": {} },
        ]);
        let after = reported(&before, &reason_of(ZONE_CHANGED, None)).expect("json");
        let keys: Vec<&str> = after
            .as_array()
            .expect("a list")
            .iter()
            .filter_map(|problem| problem["key"].as_str())
            .collect();
        assert_eq!(keys, ["import.record.refused", ZONE_CHANGED]);
    }
}
