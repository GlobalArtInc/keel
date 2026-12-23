use std::collections::BTreeSet;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, Value as SqlValue};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::types::{Check, ErrorCode};

use crate::functions::Logins;
use crate::intake::{KIND_REPLICA, KIND_USER, KIND_ZONE, shown};
use crate::plan;
use crate::problem::Stored;
use crate::secret;
use crate::zone::Severity;

pub(crate) const APPLY: &str = "import.apply";
pub(crate) const FAIL: &str = "import.object.fail";
pub(crate) const ERROR_PARENT_FAILED: &str = "import.error.parent_failed";
pub(crate) const ERROR_PARENT_PENDING: &str = "import.error.parent_pending";
pub(crate) const ERROR_NOT_PLANNED: &str = "import.error.not_planned";
pub(crate) const ERROR_RUN_CLOSED: &str = "import.error.run_closed";
const ERROR_RECORDS_REFUSED: &str = "import.error.records_refused";
pub(crate) const RECORD_REFUSED: &str = "import.record.refused";
pub(crate) const ADDRESS_INVALID: &str = "import.user.address_invalid";
const RUN_PROBLEMS: [&str; 2] = [RECORD_REFUSED, ADDRESS_INVALID];
#[cfg(test)]
pub(crate) const KEYS: [&str; 7] = [
    ERROR_PARENT_FAILED,
    ERROR_PARENT_PENDING,
    ERROR_NOT_PLANNED,
    ERROR_RUN_CLOSED,
    ERROR_RECORDS_REFUSED,
    RECORD_REFUSED,
    ADDRESS_INVALID,
];
const EVENT_APPLIED: &str = "import.object.applied";
const EVENT_FAILED: &str = "import.object.failed";
const ACCOUNT_UPSERT: &str = "keel.account.upsert";
const ACCOUNT_SUSPEND: &str = "keel.account.suspend";
const PRINCIPAL_UPSERT: &str = "keel.principal.upsert";
const PASSWORD_SET: &str = "auth.password.set";
const ADDRESS_SET: &str = "auth.address.set";
const ZONE_ADOPT: &str = "dns.zone.adopt";
const RECORD_CREATE: &str = "dns.record.create";
const PRIMARY_LIST: &str = "dns.primary.list";
const PRIMARY_CREATE: &str = "dns.primary.create";
const REPLICA_CREATE: &str = "dns.replica.create";
const SECRET_KIND: &str = "login";
const ADDRESS_MIN: usize = 3;
const ADDRESS_MAX: usize = 254;
const PAGE: u64 = 200;
const ID_MAX: u32 = 64;
const KEY_MAX: u32 = 256;
const SAVEPOINT: &str = "SAVEPOINT import_record";
const RELEASE: &str = "RELEASE SAVEPOINT import_record";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT import_record";
const RUN_ROW: &str = "SELECT source_id, state, kind, options FROM import_run WHERE id = $1";
const OBJECT: &str = "SELECT id, source_id, kind, name, parent_key, planned_name, payload, action, \
     state, problems FROM import_object WHERE id = $1 FOR UPDATE";
const PARENT: &str = "SELECT name, action, state, target_id FROM import_object \
     WHERE source_id = $1 AND kind = 'user' AND source_key = $2";
const APPLIED: &str = "UPDATE import_object SET target_id = $2, applied = $3, \
     applied_digest = digest, created_by_run = $4, run_id = $4, state = 'applied', error = NULL, \
     error_params = NULL, problems = $5, updated_at = $6 WHERE id = $1";
const FAILED: &str = "UPDATE import_object SET state = 'failed', run_id = $2, error = $3, \
     error_params = $4, updated_at = $5 WHERE id = $1 AND state <> 'applied'";

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) run: String,
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) object: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Failing {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) run: String,
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) object: String,
    #[schemars(length(min = 1, max = KEY_MAX))]
    pub(crate) error: String,
    #[serde(default)]
    pub(crate) params: Map<String, Value>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportObjectMarked")]
pub(crate) struct Marked {
    pub(crate) failed: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportObjectApplied")]
struct Done {
    target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", try_from = "u8", into = "u8")]
pub(crate) struct Version;

impl TryFrom<u8> for Version {
    type Error = String;

    fn try_from(found: u8) -> std::result::Result<Self, Self::Error> {
        if found == 1 {
            Ok(Version)
        } else {
            Err(format!("the applied version {found} is unknown"))
        }
    }
}

impl From<Version> for u8 {
    fn from(_: Version) -> Self {
        1
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", untagged)]
pub(crate) enum Applied {
    User(UserApplied),
    Zone(ZoneApplied),
    Replica(ReplicaApplied),
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct UserApplied {
    v: Version,
    account: String,
    account_created: bool,
    principal: Option<String>,
    principal_created: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct ZoneApplied {
    v: Version,
    zone: String,
    soa: AppliedSoa,
    records: Vec<AppliedRecord>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct AppliedSoa {
    refresh: i64,
    retry: i64,
    expire: i64,
    minimum: i64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct AppliedRecord {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
    ttl: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    priority: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weight: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<i64>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct ReplicaApplied {
    v: Version,
    replica: String,
    primary: String,
    primary_created: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Upserted {
    id: String,
    created: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Made {
    id: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ZoneAnswer {
    id: String,
    refresh: i64,
    retry: i64,
    expire: i64,
    minimum: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct RecordAnswer {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
    ttl: i64,
    priority: Option<i64>,
    weight: Option<i64>,
    port: Option<i64>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct PrimaryRow {
    id: String,
    peer: Option<String>,
    addresses: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listed<T> {
    data: Vec<T>,
    total: u64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct UserPayload {
    #[serde(default)]
    level: Option<i64>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ZonePayload {
    name: String,
    unicode: String,
    soa: SoaPayload,
    records: Vec<RecordPayload>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct SoaPayload {
    refresh: u32,
    retry: u32,
    expire: u32,
    minimum: u32,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct RecordPayload {
    name: String,
    kind: String,
    value: String,
    ttl: u32,
    priority: Option<u16>,
    weight: Option<u16>,
    port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ReplicaPayload {
    name: String,
    masters: Vec<String>,
}

struct RunRow {
    source: String,
    state: String,
    kind: String,
    options: plan::Options,
}

struct ObjectRow {
    id: String,
    source: String,
    kind: String,
    name: String,
    parent: Option<String>,
    planned_name: Option<String>,
    payload: Value,
    action: Option<String>,
    state: String,
    problems: Value,
}

impl ObjectRow {
    fn read(row: &QueryResult) -> Result<Self> {
        Ok(Self {
            id: row.try_get("", "id")?,
            source: row.try_get("", "source_id")?,
            kind: row.try_get("", "kind")?,
            name: row.try_get("", "name")?,
            parent: row.try_get("", "parent_key")?,
            planned_name: row.try_get("", "planned_name")?,
            payload: row.try_get("", "payload")?,
            action: row.try_get("", "action")?,
            state: row.try_get("", "state")?,
            problems: row.try_get("", "problems")?,
        })
    }
}

struct Target<'a> {
    call: &'a Call<Pick>,
    run: &'a str,
    source_key: &'a str,
    options: &'a plan::Options,
    object: &'a ObjectRow,
}

struct Outcome {
    target: String,
    applied: Applied,
    problems: Vec<Stored>,
}

pub(crate) fn reason_of(error: &KeelError) -> (String, Map<String, Value>) {
    error
        .to_call_error()
        .fields
        .into_iter()
        .find_map(|field| field.key.map(|key| (key, field.params)))
        .unwrap_or_else(|| (error.key().to_owned(), error.params().clone()))
}

fn refusal(error: &KeelError) -> bool {
    matches!(
        error.code(),
        ErrorCode::Validation
            | ErrorCode::Conflict
            | ErrorCode::Forbidden
            | ErrorCode::ForbiddenField
            | ErrorCode::NotFound
    )
}

fn object_gone(object: &str) -> KeelError {
    KeelError::not_found("keel.error.not_found")
        .field("object")
        .param("object", object)
}

async fn run_of(db: &Db, run: &str) -> Result<RunRow> {
    let row = db
        .query_one(statement(RUN_ROW, vec![run.into()]))
        .await?
        .ok_or_else(|| {
            KeelError::not_found("keel.error.not_found")
                .field("run")
                .param("run", run)
        })?;
    let options: Value = row.try_get("", "options")?;
    Ok(RunRow {
        source: row.try_get("", "source_id")?,
        state: row.try_get("", "state")?,
        kind: row.try_get("", "kind")?,
        options: serde_json::from_value(options)?,
    })
}

async fn object_of(db: &Db, object: &str, source: &str) -> Result<ObjectRow> {
    let row = db
        .query_one(statement(OBJECT, vec![object.into()]))
        .await?
        .ok_or_else(|| object_gone(object))?;
    let found = ObjectRow::read(&row)?;
    if found.source != source {
        return Err(object_gone(object));
    }
    Ok(found)
}

async fn invoke<P, T: DeserializeOwned>(call: &Call<P>, func: &str, params: Value) -> Result<T> {
    Ok(serde_json::from_value(call.invoke(func, params).await?)?)
}

async fn owner(target: &Target<'_>) -> Result<Id> {
    let Some(parent) = target.object.parent.as_deref() else {
        return Ok(Id::ROOT_ACCOUNT);
    };
    let found = target
        .call
        .tx()?
        .query_one(statement(
            PARENT,
            vec![target.object.source.clone().into(), parent.into()],
        ))
        .await?;
    let Some(row) = found else {
        return Ok(Id::ROOT_ACCOUNT);
    };
    let name: String = row.try_get("", "name")?;
    let action: Option<String> = row.try_get("", "action")?;
    let state: String = row.try_get("", "state")?;
    let account: Option<String> = row.try_get("", "target_id")?;
    let present = matches!(action.as_deref(), Some(plan::UPDATE | plan::UNCHANGED));
    if let Some(account) = account
        && (state == "applied" || present)
    {
        return account.parse().map_err(|_| {
            KeelError::internal("keel.error.internal").param("account", shown(&account))
        });
    }
    let carried = present || action.as_deref() == Some(plan::CREATE);
    match (carried, state.as_str()) {
        (false, _) => Ok(Id::ROOT_ACCOUNT),
        (true, "failed") => {
            Err(KeelError::conflict(ERROR_PARENT_FAILED).param("parent", shown(&name)))
        }
        (true, _) => Err(KeelError::conflict(ERROR_PARENT_PENDING).param("parent", shown(&name))),
    }
}

fn valid_address(address: &str) -> bool {
    (ADDRESS_MIN..=ADDRESS_MAX).contains(&address.chars().count()) && Check::Email.matches(address)
}

async fn user(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let object = target.object;
    let payload: UserPayload = serde_json::from_value(object.payload.clone())?;
    let identity = plan::identity(target.source_key, &object.name);
    let reseller = payload.level.unwrap_or_default() >= plan::RESELLER_LEVEL;
    let kind = if reseller { "reseller" } else { "user" };
    let parent = owner(target).await?;
    let account_params = json!({
        "origin": identity.origin,
        "externalId": identity.external_id,
        "kind": kind,
        "parent": parent,
    });
    let account: Upserted = invoke(call, ACCOUNT_UPSERT, account_params.clone()).await?;
    let mut problems = Vec::new();
    let mut principal = None;
    let mut principal_created = false;
    if target.options.logins != Logins::NoLogin {
        let login = object
            .planned_name
            .clone()
            .ok_or_else(|| KeelError::conflict(ERROR_NOT_PLANNED).param("action", "login"))?;
        let upserted: Upserted = invoke(
            call,
            PRINCIPAL_UPSERT,
            json!({
                "origin": identity.origin,
                "externalId": identity.external_id,
                "login": login,
                "level": kind,
                "account": account_params,
            }),
        )
        .await?;
        if target.options.logins == Logins::NewPassword && account.created && upserted.created {
            let password =
                secret::issue(call, target.run, &object.id, SECRET_KIND, &object.name).await?;
            invoke::<_, Value>(
                call,
                PASSWORD_SET,
                json!({ "principal": upserted.id, "password": password.expose() }),
            )
            .await?;
        }
        let address = payload
            .email
            .as_deref()
            .map(str::trim)
            .filter(|address| !address.is_empty());
        if let Some(address) = address {
            if valid_address(address) {
                invoke::<_, Value>(
                    call,
                    ADDRESS_SET,
                    json!({ "principal": upserted.id, "value": address }),
                )
                .await?;
            } else {
                problems.push(
                    Stored::new(Severity::Warning, ADDRESS_INVALID)
                        .param("address", shown(address)),
                );
            }
        }
        principal_created = upserted.created;
        principal = Some(upserted.id);
    }
    if payload.active == Some(false) {
        invoke::<_, Value>(call, ACCOUNT_SUSPEND, json!({ "id": account.id })).await?;
    }
    Ok(Outcome {
        target: account.id.clone(),
        applied: Applied::User(UserApplied {
            v: Version,
            account: account.id,
            account_created: account.created,
            principal,
            principal_created,
        }),
        problems,
    })
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => shown(text),
        other => shown(&other.to_string()),
    }
}

fn refused_record(zone: &str, record: &RecordPayload, error: &KeelError) -> Stored {
    let (key, params) = reason_of(error);
    let mut stored = Stored::new(Severity::Warning, RECORD_REFUSED);
    for (name, value) in &params {
        stored = stored.param(name, text_of(value));
    }
    stored
        .param("reason", key)
        .with_record(zone, &record.name, &record.kind, &record.value)
}

async fn zone(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let payload: ZonePayload = serde_json::from_value(target.object.payload.clone())?;
    let account = owner(target).await?;
    let zone: ZoneAnswer = invoke(
        call,
        ZONE_ADOPT,
        json!({
            "name": payload.name,
            "refresh": payload.soa.refresh,
            "retry": payload.soa.retry,
            "expire": payload.soa.expire,
            "minimum": payload.soa.minimum,
            "account": account,
        }),
    )
    .await?;
    let tx = call.tx()?;
    let mut records = Vec::with_capacity(payload.records.len());
    let mut problems = Vec::new();
    let mut first_refusal = None;
    for record in &payload.records {
        tx.execute_unprepared(SAVEPOINT).await?;
        let created = call
            .invoke(
                RECORD_CREATE,
                json!({
                    "zone": zone.id,
                    "type": record.kind,
                    "name": record.name,
                    "value": record.value,
                    "ttl": record.ttl,
                    "priority": record.priority,
                    "weight": record.weight,
                    "port": record.port,
                }),
            )
            .await;
        match created {
            Ok(answer) => {
                tx.execute_unprepared(RELEASE).await?;
                let made: RecordAnswer = serde_json::from_value(answer)?;
                records.push(AppliedRecord {
                    id: made.id,
                    name: made.name,
                    kind: made.kind,
                    value: made.value,
                    ttl: made.ttl,
                    priority: made.priority,
                    weight: made.weight,
                    port: made.port,
                });
            }
            Err(error) if refusal(&error) => {
                tx.execute_unprepared(ROLLBACK).await?;
                tx.execute_unprepared(RELEASE).await?;
                problems.push(refused_record(&payload.unicode, record, &error));
                if first_refusal.is_none() {
                    first_refusal = Some(reason_of(&error));
                }
            }
            Err(error) => return Err(error),
        }
    }
    if let Some((reason, params)) = first_refusal
        && records.is_empty()
    {
        let mut error = KeelError::conflict(ERROR_RECORDS_REFUSED);
        for (name, value) in &params {
            error = error.param(name.as_str(), text_of(value));
        }
        return Err(error
            .param("reason", reason)
            .param("count", payload.records.len()));
    }
    Ok(Outcome {
        target: zone.id.clone(),
        applied: Applied::Zone(ZoneApplied {
            v: Version,
            zone: zone.id,
            soa: AppliedSoa {
                refresh: zone.refresh,
                retry: zone.retry,
                expire: zone.expire,
                minimum: zone.minimum,
            },
            records,
        }),
        problems,
    })
}

fn addresses(texts: &[String]) -> Option<BTreeSet<IpAddr>> {
    texts
        .iter()
        .map(|text| {
            text.parse::<IpAddr>()
                .ok()
                .map(|address| address.to_canonical())
        })
        .collect()
}

async fn shared_primary(call: &Call<Pick>, wanted: &BTreeSet<IpAddr>) -> Result<Option<String>> {
    let mut page = 1_u64;
    loop {
        let listed: Listed<PrimaryRow> = invoke(
            call,
            PRIMARY_LIST,
            json!({ "page": page, "pageSize": PAGE, "filters": [] }),
        )
        .await?;
        let found = listed
            .data
            .iter()
            .find(|row| row.peer.is_none() && addresses(&row.addresses).as_ref() == Some(wanted));
        if let Some(row) = found {
            return Ok(Some(row.id.clone()));
        }
        if listed.data.is_empty() || page.saturating_mul(PAGE) >= listed.total {
            return Ok(None);
        }
        page += 1;
    }
}

async fn replica(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let payload: ReplicaPayload = serde_json::from_value(target.object.payload.clone())?;
    let wanted = addresses(&payload.masters).filter(|wanted| !wanted.is_empty());
    let shared = match &wanted {
        Some(wanted) => shared_primary(call, wanted).await?,
        None => None,
    };
    let (primary, primary_created) = match shared {
        Some(primary) => (primary, false),
        None => {
            let made: Made = invoke(
                call,
                PRIMARY_CREATE,
                json!({ "label": payload.masters.first(), "addresses": payload.masters }),
            )
            .await?;
            (made.id, true)
        }
    };
    let made: Made = invoke(
        call,
        REPLICA_CREATE,
        json!({ "primary": primary, "name": payload.name }),
    )
    .await?;
    Ok(Outcome {
        target: made.id.clone(),
        applied: Applied::Replica(ReplicaApplied {
            v: Version,
            replica: made.id,
            primary,
            primary_created,
        }),
        problems: Vec::new(),
    })
}

fn merged(existing: &Value, added: Vec<Stored>) -> Result<Value> {
    let mut kept: Vec<Value> = existing
        .as_array()
        .into_iter()
        .flatten()
        .filter(|problem| {
            !problem
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| RUN_PROBLEMS.contains(&key))
        })
        .cloned()
        .collect();
    for problem in added {
        kept.push(serde_json::to_value(problem)?);
    }
    Ok(Value::Array(kept))
}

pub(crate) fn apply() -> FunctionDef {
    function::<Pick, Done>(APPLY)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Pick>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let early = run_of(tx, &params.run).await?;
            let source_key = plan::hold(tx, &early.source).await?;
            let run = run_of(tx, &params.run).await?;
            if run.state != "running" || run.kind != "import" {
                return Err(KeelError::conflict(ERROR_RUN_CLOSED)
                    .param("run", params.run.as_str())
                    .param("state", run.state));
            }
            let object = object_of(tx, &params.object, &run.source).await?;
            if object.action.as_deref() != Some(plan::CREATE) || object.state == "applied" {
                return Err(KeelError::conflict(ERROR_NOT_PLANNED)
                    .param("action", object.action.clone().unwrap_or_default()));
            }
            let target = Target {
                call: &call,
                run: &params.run,
                source_key: &source_key,
                options: &run.options,
                object: &object,
            };
            let outcome = match object.kind.as_str() {
                KIND_USER => user(&target).await?,
                KIND_ZONE => zone(&target).await?,
                KIND_REPLICA => replica(&target).await?,
                other => {
                    return Err(
                        KeelError::internal("import.error.kind").param("kind", shown(other))
                    );
                }
            };
            let problems = merged(&object.problems, outcome.problems)?;
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            tx.execute(statement(
                APPLIED,
                vec![
                    object.id.clone().into(),
                    outcome.target.clone().into(),
                    serde_json::to_value(&outcome.applied)?.into(),
                    params.run.clone().into(),
                    problems.into(),
                    now.into(),
                ],
            ))
            .await?;
            call.emit(
                EVENT_APPLIED,
                &json!({ "id": object.id, "source": run.source, "run": params.run }),
            )?;
            Ok(Done {
                target: outcome.target,
            })
        })
}

pub(crate) fn fail() -> FunctionDef {
    function::<Failing, Marked>(FAIL)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Failing>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let run = run_of(tx, &params.run).await?;
            plan::hold(tx, &run.source).await?;
            let object = object_of(tx, &params.object, &run.source).await?;
            let now: DateTime<Utc> = call.require::<dyn Clock>()?.now();
            let written = tx
                .execute(statement(
                    FAILED,
                    vec![
                        object.id.clone().into(),
                        params.run.clone().into(),
                        params.error.clone().into(),
                        Value::Object(params.params.clone()).into(),
                        now.into(),
                    ],
                ))
                .await?
                .rows_affected();
            if written > 0 {
                call.emit(
                    EVENT_FAILED,
                    &json!({ "id": object.id, "source": run.source, "run": params.run }),
                )?;
            }
            Ok(Marked {
                failed: written > 0,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_run_applied_reads_back_as_it_was_written_and_nothing_else() {
        let written = [
            json!({ "v": 1, "account": "a", "accountCreated": true, "principal": null, "principalCreated": false }),
            json!({ "v": 1, "zone": "z", "soa": { "refresh": 1, "retry": 2, "expire": 3, "minimum": 4 },
                    "records": [{ "id": "r", "name": "@", "type": "MX", "value": "mail.example.org", "ttl": 300, "priority": 10 }] }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": true }),
        ];
        for value in written {
            let read: Applied = serde_json::from_value(value.clone()).expect("it reads");
            assert_eq!(serde_json::to_value(&read).expect("it writes"), value);
        }
        for refused in [
            json!({ "v": 2, "replica": "s", "primary": "p", "primaryCreated": true }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": true, "more": 1 }),
            json!({ "v": 1, "account": "a" }),
        ] {
            assert!(
                serde_json::from_value::<Applied>(refused.clone()).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_record_refusal_is_a_conflict_or_a_validation_and_nothing_else() {
        assert!(refusal(&KeelError::validation("k")));
        assert!(refusal(&KeelError::conflict("k")));
        assert!(refusal(&KeelError::not_found("k")));
        assert!(!refusal(&KeelError::internal("k")));
        assert!(!refusal(&KeelError::unavailable("k")));
        assert!(!refusal(&KeelError::limit_exceeded("k")));
    }

    #[test]
    fn the_reason_of_a_refusal_is_its_first_field_key() {
        let error = KeelError::validation("keel.check.ipv4")
            .field("value")
            .param("value", "x");
        assert_eq!(
            reason_of(&error),
            ("keel.check.ipv4".to_owned(), {
                let mut params = Map::new();
                params.insert("value".to_owned(), json!("x"));
                params
            })
        );
        let plain = KeelError::conflict("dns.zone.error.exists").param("name", "example.org");
        assert_eq!(reason_of(&plain).0, "dns.zone.error.exists");
    }
}
