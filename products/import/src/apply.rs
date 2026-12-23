use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, Value as SqlValue};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::types::{Check, ErrorCode};
use sha2::{Digest as _, Sha256};

use crate::drop::hex;

use crate::functions::Logins;
use crate::intake::{KIND_REPLICA, KIND_USER, KIND_ZONE, shown};
use crate::plan;
use crate::problem::{self, Stored};
use crate::secret;
use crate::zone::Severity;

pub(crate) const APPLY: &str = "import.apply";
pub(crate) const FAIL: &str = "import.object.fail";
pub(crate) const ERROR_PARENT_FAILED: &str = "import.error.parent_failed";
pub(crate) const ERROR_PARENT_PENDING: &str = "import.error.parent_pending";
pub(crate) const ERROR_NOT_PLANNED: &str = "import.error.not_planned";
pub(crate) const ERROR_RUN_CLOSED: &str = "import.error.run_closed";
const ERROR_RECORDS_REFUSED: &str = "import.error.records_refused";
pub(crate) const ERROR_TARGET_GONE: &str = "import.error.target_gone";
pub(crate) const ERROR_APPLIED_UNREADABLE: &str = "import.error.applied_unreadable";
pub(crate) const RECORD_REFUSED: &str = "import.record.refused";
pub(crate) const RECORD_KEPT: &str = "import.record.kept";
pub(crate) const ADDRESS_INVALID: &str = "import.user.address_invalid";
pub(crate) const SOA_KEPT: &str = "import.zone.soa_kept";
pub(crate) const OWNER_KEPT: &str = "import.zone.owner_kept";
pub(crate) const MASTERS_KEPT: &str = "import.replica.masters_kept";
pub(crate) const ZONE_MOVED: &str = "import.zone.moved";
#[cfg(test)]
pub(crate) const KEYS: [&str; 14] = [
    ZONE_MOVED,
    ERROR_PARENT_FAILED,
    ERROR_PARENT_PENDING,
    ERROR_NOT_PLANNED,
    ERROR_RUN_CLOSED,
    ERROR_RECORDS_REFUSED,
    ERROR_TARGET_GONE,
    ERROR_APPLIED_UNREADABLE,
    RECORD_REFUSED,
    RECORD_KEPT,
    ADDRESS_INVALID,
    SOA_KEPT,
    OWNER_KEPT,
    MASTERS_KEPT,
];
const EVENT_APPLIED: &str = "import.object.applied";
const EVENT_FAILED: &str = "import.object.failed";
const ACCOUNT_UPSERT: &str = "keel.account.upsert";
const ACCOUNT_GET: &str = "keel.account.get";
const ACCOUNT_SUSPEND: &str = "keel.account.suspend";
pub(crate) const ACCOUNT_DELETING: &str = "deleting";
const PRINCIPAL_UPSERT: &str = "keel.principal.upsert";
const PRINCIPAL_LIST: &str = "keel.principal.list";
const PASSWORD_SET: &str = "auth.password.set";
const ADDRESS_SET: &str = "auth.address.set";
const ZONE_ADOPT: &str = "dns.zone.adopt";
pub(crate) const ZONE_HOLD: &str = "dns.zone.hold";
const FUNCTION_NOT_FOUND: &str = "keel.error.function_not_found";
const ZONE_EDIT: &str = "dns.zone.edit";
const RECORD_CREATE: &str = "dns.record.create";
const RECORD_GET: &str = "dns.record.get";
const RECORD_DELETE: &str = "dns.record.delete";
const PRIMARY_LIST: &str = "dns.primary.list";
pub(crate) const PRIMARY_HOLD: &str = "dns.primary.hold";
const PRIMARY_CREATE: &str = "dns.primary.create";
const REPLICA_GET: &str = "dns.replica.get";
const REPLICA_CREATE: &str = "dns.replica.create";
const REPLICA_DELETE: &str = "dns.replica.delete";
const SECRET_KIND: &str = "login";
const ADDRESS_MIN: usize = 3;
const ADDRESS_MAX: usize = 254;
const PAGE: u64 = 200;
const DELETED_AT_ONCE: usize = 1000;
const ID_MAX: u32 = 64;
const KEY_MAX: u32 = 256;
const SAVEPOINT: &str = "SAVEPOINT import_record";
const RELEASE: &str = "RELEASE SAVEPOINT import_record";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT import_record";
const RUN_ROW: &str = "SELECT source_id, state, kind, options FROM import_run WHERE id = $1";
const OBJECT: &str = "SELECT id, source_id, kind, name, parent_key, planned_name, payload, action, \
     state, target_id, applied, run_id, problems FROM import_object WHERE id = $1 FOR UPDATE";
const PARENT: &str = "SELECT name, action, state, target_id FROM import_object \
     WHERE source_id = $1 AND kind = 'user' AND source_key = $2";
const APPLIED: &str = "UPDATE import_object SET target_id = $2, applied = $3, \
     applied_digest = CASE WHEN kind = 'user' AND applied IS NOT NULL AND applied_digest IS NOT NULL \
        THEN applied_digest ELSE digest END, created_by_run = CASE WHEN $7::boolean THEN $4 ELSE created_by_run END, \
     run_id = $4, state = 'applied', error = NULL, error_params = NULL, run_problems = $5, \
     updated_at = $6 WHERE id = $1";
const FAILED: &str = "UPDATE import_object SET state = 'failed', run_id = $2, error = $3, \
     error_params = $4, updated_at = $5 WHERE id = $1 \
     AND (state <> 'applied' OR (action = 'update' AND run_id IS DISTINCT FROM $2))";
const FAILED_UNDO: &str = "UPDATE import_object SET state = 'failed', run_id = $2, error = $3, \
     error_params = $4, updated_at = $5 WHERE id = $1 AND applied IS NOT NULL \
     AND run_id IS DISTINCT FROM $2";
pub(crate) const KIND_UNDO: &str = "undo";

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
    pub(crate) account: String,
    pub(crate) account_created: bool,
    pub(crate) principal: Option<String>,
    pub(crate) principal_created: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct ZoneApplied {
    v: Version,
    pub(crate) zone: String,
    pub(crate) account: String,
    pub(crate) soa: AppliedSoa,
    pub(crate) records: Vec<AppliedRecord>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    pub(crate) id: String,
    source: String,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct ReplicaApplied {
    v: Version,
    pub(crate) replica: String,
    pub(crate) primary: String,
    pub(crate) primary_created: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
    pub(crate) masters: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) abandoned: Vec<Abandoned>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct Abandoned {
    pub(crate) primary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
    pub(crate) masters: Vec<String>,
}

impl ReplicaApplied {
    pub(crate) fn created(&self) -> Vec<Abandoned> {
        let mut found = Vec::with_capacity(self.abandoned.len() + 1);
        if self.primary_created {
            found.push(Abandoned {
                primary: self.primary.clone(),
                label: self.label.clone(),
                masters: self.masters.clone(),
            });
        }
        found.extend(
            self.abandoned
                .iter()
                .filter(|earlier| earlier.primary != self.primary)
                .cloned(),
        );
        found
    }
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
struct PrimaryMade {
    id: String,
    label: String,
    addresses: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
#[serde(rename_all = "camelCase")]
struct ZoneAnswer {
    id: String,
    account_id: String,
    refresh: i64,
    retry: i64,
    expire: i64,
    minimum: i64,
}

impl ZoneAnswer {
    fn soa(&self) -> AppliedSoa {
        AppliedSoa {
            refresh: self.refresh,
            retry: self.retry,
            expire: self.expire,
            minimum: self.minimum,
        }
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct ZoneHere {
    pub(crate) id: String,
    pub(crate) account_id: String,
    refresh: i64,
    retry: i64,
    expire: i64,
    minimum: i64,
    pub(crate) dnssec: String,
}

impl ZoneHere {
    pub(crate) fn soa(&self) -> AppliedSoa {
        AppliedSoa {
            refresh: self.refresh,
            retry: self.retry,
            expire: self.expire,
            minimum: self.minimum,
        }
    }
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
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct RecordHere {
    pub(crate) zone_id: String,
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

struct Placed {
    id: String,
    addresses: Vec<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct PrimaryHere {
    pub(crate) label: String,
    #[serde(rename = "keyName")]
    pub(crate) key_name: Option<String>,
    pub(crate) peer: Option<String>,
    pub(crate) addresses: Vec<String>,
    pub(crate) replicas: i64,
    pub(crate) held: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct ReplicaHere {
    pub(crate) id: String,
    pub(crate) primary: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct AccountHere {
    pub(crate) id: String,
    pub(crate) state: String,
    pub(crate) origin: Option<String>,
    pub(crate) external_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct PrincipalHere {
    id: String,
    #[serde(default)]
    origin: Option<String>,
    external_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Listed<T> {
    pub(crate) data: Vec<T>,
    pub(crate) total: u64,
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

impl SoaPayload {
    fn equals(&self, soa: &AppliedSoa) -> bool {
        i64::from(self.refresh) == soa.refresh
            && i64::from(self.retry) == soa.retry
            && i64::from(self.expire) == soa.expire
            && i64::from(self.minimum) == soa.minimum
    }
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

impl RecordPayload {
    fn source(&self) -> Result<String> {
        let typed = (
            &self.name,
            &self.kind,
            &self.value,
            self.ttl,
            self.priority,
            self.weight,
            self.port,
        );
        Ok(hex(&Sha256::digest(serde_json::to_vec(&typed)?)))
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ReplicaPayload {
    name: String,
    masters: Vec<String>,
}

pub(crate) struct RunRow {
    pub(crate) source: String,
    pub(crate) state: String,
    pub(crate) kind: String,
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
    target: Option<String>,
    applied: Option<Value>,
    run: Option<String>,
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
            target: row.try_get("", "target_id")?,
            applied: row.try_get("", "applied")?,
            run: row.try_get("", "run_id")?,
            problems: row.try_get("", "problems")?,
        })
    }

    fn previous(&self) -> Result<Option<Applied>> {
        self.applied
            .clone()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| unreadable(&self.id).source(error))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Create,
    Update,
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

pub(crate) fn unreadable(object: &str) -> KeelError {
    KeelError::internal(ERROR_APPLIED_UNREADABLE).param("object", object)
}

fn target_gone(object: &ObjectRow) -> KeelError {
    KeelError::conflict(ERROR_TARGET_GONE).param("name", shown(&object.name))
}

pub(crate) async fn run_of(db: &Db, run: &str) -> Result<RunRow> {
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

pub(crate) async fn invoke<P, T: DeserializeOwned>(
    call: &Call<P>,
    func: &str,
    params: Value,
) -> Result<T> {
    Ok(serde_json::from_value(call.invoke(func, params).await?)?)
}

pub(crate) async fn lookup<P, T: DeserializeOwned>(
    call: &Call<P>,
    func: &str,
    params: Value,
) -> Result<Option<T>> {
    match call.invoke(func, params).await {
        Ok(answer) => Ok(Some(serde_json::from_value(answer)?)),
        Err(error) if error.code() == ErrorCode::NotFound && error.key() != FUNCTION_NOT_FOUND => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn owner(target: &Target<'_>) -> Result<Id> {
    owner_of(
        target.call,
        &target.object.source,
        target.object.parent.as_deref(),
    )
    .await
}

async fn owner_of<P>(call: &Call<P>, source: &str, parent: Option<&str>) -> Result<Id> {
    let Some(parent) = parent else {
        return Ok(Id::ROOT_ACCOUNT);
    };
    let found = call
        .tx()?
        .query_one(statement(PARENT, vec![source.into(), parent.into()]))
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

struct Login {
    id: String,
    created: bool,
}

async fn login(
    target: &Target<'_>,
    payload: &UserPayload,
    level: &str,
    account: Value,
    account_created: bool,
    problems: &mut Vec<Stored>,
) -> Result<Login> {
    let call = target.call;
    let object = target.object;
    let identity = plan::identity(target.source_key, &object.name);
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
            "level": level,
            "account": account,
        }),
    )
    .await?;
    if target.options.logins == Logins::NewPassword && account_created && upserted.created {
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
                Stored::new(Severity::Warning, ADDRESS_INVALID).param("address", shown(address)),
            );
        }
    }
    Ok(Login {
        id: upserted.id,
        created: upserted.created,
    })
}

fn level_of(payload: &UserPayload) -> &'static str {
    if payload.level.unwrap_or_default() >= plan::RESELLER_LEVEL {
        "reseller"
    } else {
        "user"
    }
}

async fn user(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let object = target.object;
    let payload: UserPayload = serde_json::from_value(object.payload.clone())?;
    let identity = plan::identity(target.source_key, &object.name);
    let kind = level_of(&payload);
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
        let made = login(
            target,
            &payload,
            kind,
            account_params,
            account.created,
            &mut problems,
        )
        .await?;
        principal_created = made.created;
        principal = Some(made.id);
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

async fn principal_of(
    call: &Call<Pick>,
    account: &str,
    origin: &str,
    external: &str,
) -> Result<Option<String>> {
    let mine = |row: &PrincipalHere| {
        row.origin.as_deref() == Some(origin) && row.external_id.as_deref() == Some(external)
    };
    let here = json!([{ "key": "accountId", "value": account }]);
    if let Some(found) = principal_found(call, here, &mine).await? {
        return Ok(Some(found));
    }
    let anywhere = json!([{ "key": "origin", "value": origin }]);
    principal_found(call, anywhere, &mine).await
}

async fn principal_found(
    call: &Call<Pick>,
    filters: Value,
    mine: &impl Fn(&PrincipalHere) -> bool,
) -> Result<Option<String>> {
    let mut page = 1_u64;
    loop {
        let listed: Listed<PrincipalHere> = invoke(
            call,
            PRINCIPAL_LIST,
            json!({ "page": page, "pageSize": PAGE, "filters": filters }),
        )
        .await?;
        if let Some(row) = listed.data.iter().find(|row| mine(row)) {
            return Ok(Some(row.id.clone()));
        }
        if listed.data.is_empty() || page.saturating_mul(PAGE) >= listed.total {
            return Ok(None);
        }
        page += 1;
    }
}

async fn user_update(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let object = target.object;
    let payload: UserPayload = serde_json::from_value(object.payload.clone())?;
    let identity = plan::identity(target.source_key, &object.name);
    let previous = match object.previous()? {
        Some(Applied::User(previous)) => Some(previous),
        None => None,
        Some(_) => return Err(unreadable(&object.id)),
    };
    let known = previous
        .as_ref()
        .map(|previous| previous.account.clone())
        .or_else(|| object.target.clone());
    let (account, account_created) = match known {
        Some(id) => {
            let found: AccountHere = lookup(call, ACCOUNT_GET, json!({ "id": id }))
                .await?
                .ok_or_else(|| target_gone(object))?;
            let ours = found.origin.as_deref() == Some(identity.origin.as_str())
                && found.external_id.as_deref() == Some(identity.external_id.as_str());
            if !ours || found.state == ACCOUNT_DELETING {
                return Err(target_gone(object));
            }
            let created = previous
                .as_ref()
                .is_some_and(|previous| previous.account == found.id && previous.account_created);
            (found.id, created)
        }
        None => {
            let parent = owner(target).await?;
            let made: Upserted = invoke(
                call,
                ACCOUNT_UPSERT,
                json!({
                    "origin": identity.origin,
                    "externalId": identity.external_id,
                    "kind": level_of(&payload),
                    "parent": parent,
                }),
            )
            .await?;
            (made.id, made.created)
        }
    };
    let mut problems = Vec::new();
    let existing = principal_of(
        call,
        &account.to_string(),
        &identity.origin,
        &identity.external_id,
    )
    .await?;
    let (principal, principal_created) = match existing {
        Some(id) => {
            let created = previous.as_ref().is_some_and(|previous| {
                previous.principal.as_deref() == Some(id.as_str()) && previous.principal_created
            });
            (Some(id), created)
        }
        None if target.options.logins != Logins::NoLogin => {
            let made = login(
                target,
                &payload,
                level_of(&payload),
                json!({ "origin": identity.origin, "externalId": identity.external_id }),
                true,
                &mut problems,
            )
            .await?;
            (Some(made.id), made.created)
        }
        None => (None, false),
    };
    Ok(Outcome {
        target: account.clone(),
        applied: Applied::User(UserApplied {
            v: Version,
            account,
            account_created,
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

struct Created {
    records: Vec<AppliedRecord>,
    problems: Vec<Stored>,
    first_refusal: Option<(String, Map<String, Value>)>,
}

async fn create_records(
    call: &Call<Pick>,
    zone: &str,
    unicode: &str,
    records: &[(&RecordPayload, String)],
) -> Result<Created> {
    let tx = call.tx()?;
    let mut created = Created {
        records: Vec::with_capacity(records.len()),
        problems: Vec::new(),
        first_refusal: None,
    };
    for (record, source) in records {
        tx.execute_unprepared(SAVEPOINT).await?;
        let answer = call
            .invoke(
                RECORD_CREATE,
                json!({
                    "zone": zone,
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
        match answer {
            Ok(answer) => {
                tx.execute_unprepared(RELEASE).await?;
                let made: RecordAnswer = serde_json::from_value(answer)?;
                created.records.push(AppliedRecord {
                    id: made.id,
                    source: source.clone(),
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
                created
                    .problems
                    .push(refused_record(unicode, record, &error));
                if created.first_refusal.is_none() {
                    created.first_refusal = Some(reason_of(&error));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(created)
}

fn sources(records: &[RecordPayload]) -> Result<Vec<String>> {
    records.iter().map(RecordPayload::source).collect()
}

fn matched(left: &[&str], right: &[&str]) -> Vec<bool> {
    let mut counts: HashMap<&str, usize> = HashMap::with_capacity(right.len());
    for item in right {
        *counts.entry(item).or_default() += 1;
    }
    left.iter()
        .map(|item| match counts.get_mut(item) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        })
        .collect()
}

pub(crate) struct Losses {
    all: bool,
    named: HashSet<(String, String)>,
}

impl Losses {
    pub(crate) fn of(problems: &Value) -> Self {
        let mut losses = Self {
            all: false,
            named: HashSet::new(),
        };
        for found in problems.as_array().into_iter().flatten() {
            let key = found.get("key").and_then(Value::as_str).unwrap_or_default();
            if problem::LOSSES_ALL.contains(&key) {
                losses.all = true;
            }
            let record = found.get("record");
            let field = |name: &str| record.and_then(|record| record.get(name)?.as_str());
            if let (Some(name), Some(kind)) = (field("name"), field("type")) {
                losses
                    .named
                    .insert((name.to_lowercase(), kind.to_uppercase()));
            }
        }
        losses
    }

    fn covers(&self, zone: &str, entry: &AppliedRecord) -> bool {
        self.all
            || self.named.contains(&(
                problem::full_name(&entry.name, zone).to_lowercase(),
                entry.kind.to_uppercase(),
            ))
    }
}

pub(crate) fn record_changes(
    records: Value,
    applied: Value,
    zone: &str,
    losses: &Losses,
) -> Result<(u64, u64)> {
    let records: Vec<RecordPayload> = serde_json::from_value(records)?;
    let Applied::Zone(applied) = serde_json::from_value(applied)? else {
        return Err(KeelError::internal(ERROR_APPLIED_UNREADABLE));
    };
    let wanted = sources(&records)?;
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let held: Vec<&str> = applied
        .records
        .iter()
        .map(|entry| entry.source.as_str())
        .collect();
    let unmatched = |found: Vec<bool>| {
        u64::try_from(found.into_iter().filter(|kept| !kept).count()).unwrap_or(u64::MAX)
    };
    let removed = matched(&held, &wanted)
        .into_iter()
        .zip(&applied.records)
        .map(|(kept, entry)| kept || losses.covers(zone, entry))
        .collect();
    Ok((unmatched(matched(&wanted, &held)), unmatched(removed)))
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
    let wanted = sources(&payload.records)?;
    let records: Vec<(&RecordPayload, String)> = payload.records.iter().zip(wanted).collect();
    let created = create_records(call, &zone.id, &payload.unicode, &records).await?;
    if let Some((reason, params)) = created.first_refusal
        && created.records.is_empty()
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
            soa: zone.soa(),
            zone: zone.id,
            account: zone.account_id,
            records: created.records,
        }),
        problems: created.problems,
    })
}

pub(crate) fn same_record(entry: &AppliedRecord, here: &RecordHere) -> bool {
    entry.name == here.name
        && entry.kind == here.kind
        && entry.value == here.value
        && entry.ttl == here.ttl
        && entry.priority == here.priority
        && entry.weight == here.weight
        && entry.port == here.port
}

async fn zone_update(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let object = target.object;
    let payload: ZonePayload = serde_json::from_value(object.payload.clone())?;
    let Some(Applied::Zone(previous)) = object.previous()? else {
        return Err(unreadable(&object.id));
    };
    let zone: ZoneHere = lookup(call, ZONE_HOLD, json!({ "id": previous.zone }))
        .await?
        .ok_or_else(|| target_gone(object))?;
    if zone.account_id != previous.account {
        return Ok(Outcome {
            target: zone.id,
            applied: Applied::Zone(previous),
            problems: vec![Stored::new(Severity::Warning, ZONE_MOVED)],
        });
    }
    let wanted = sources(&payload.records)?;
    let wanted_refs: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let held: Vec<&str> = previous
        .records
        .iter()
        .map(|entry| entry.source.as_str())
        .collect();
    let still = matched(&held, &wanted_refs);
    let known = matched(&wanted_refs, &held);
    let mut problems = Vec::new();
    let mut kept = Vec::with_capacity(previous.records.len());
    let mut doomed = Vec::new();
    let losses = Losses::of(&object.problems);
    for (entry, stays) in previous.records.into_iter().zip(still) {
        if stays || losses.covers(&payload.unicode, &entry) {
            kept.push(entry);
            continue;
        }
        let here: Option<RecordHere> = lookup(call, RECORD_GET, json!({ "id": entry.id })).await?;
        match here {
            Some(here) if here.zone_id == zone.id && same_record(&entry, &here) => {
                doomed.push(entry.id);
            }
            Some(here) if here.zone_id == zone.id => {
                problems.push(Stored::new(Severity::Warning, RECORD_KEPT).with_record(
                    &payload.unicode,
                    &entry.name,
                    &entry.kind,
                    &entry.value,
                ))
            }
            _ => {}
        }
    }
    for portion in doomed.chunks(DELETED_AT_ONCE) {
        invoke::<_, Value>(call, RECORD_DELETE, json!({ "ids": portion })).await?;
    }
    let fresh: Vec<(&RecordPayload, String)> = payload
        .records
        .iter()
        .zip(wanted)
        .zip(known)
        .filter(|(_, known)| !known)
        .map(|(pair, _)| pair)
        .collect();
    let created = create_records(call, &zone.id, &payload.unicode, &fresh).await?;
    problems.extend(created.problems);
    kept.extend(created.records);
    let here_soa = zone.soa();
    let soa = if payload.soa.equals(&previous.soa) {
        previous.soa
    } else if payload.soa.equals(&here_soa) {
        here_soa
    } else if here_soa == previous.soa {
        let edited: ZoneAnswer = invoke(
            call,
            ZONE_EDIT,
            json!({
                "id": zone.id,
                "refresh": payload.soa.refresh,
                "retry": payload.soa.retry,
                "expire": payload.soa.expire,
                "minimum": payload.soa.minimum,
            }),
        )
        .await?;
        edited.soa()
    } else {
        problems.push(Stored::new(Severity::Warning, SOA_KEPT));
        previous.soa
    };
    let moved = match owner(target).await {
        Ok(account) => account.to_string() != previous.account,
        Err(error) if matches!(error.key(), ERROR_PARENT_FAILED | ERROR_PARENT_PENDING) => true,
        Err(error) => return Err(error),
    };
    if moved {
        problems.push(Stored::new(Severity::Warning, OWNER_KEPT));
    }
    Ok(Outcome {
        target: zone.id.clone(),
        applied: Applied::Zone(ZoneApplied {
            v: Version,
            zone: zone.id,
            account: previous.account,
            soa,
            records: kept,
        }),
        problems,
    })
}

pub(crate) fn addresses(texts: &[String]) -> Option<BTreeSet<IpAddr>> {
    texts
        .iter()
        .map(|text| {
            text.parse::<IpAddr>()
                .ok()
                .map(|address| address.to_canonical())
        })
        .collect()
}

async fn shared_primary(call: &Call<Pick>, wanted: &BTreeSet<IpAddr>) -> Result<Option<Placed>> {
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
            return Ok(Some(Placed {
                id: row.id.clone(),
                addresses: row.addresses.clone(),
            }));
        }
        if listed.data.is_empty() || page.saturating_mul(PAGE) >= listed.total {
            return Ok(None);
        }
        page += 1;
    }
}

fn wanted_masters(payload: &ReplicaPayload) -> Option<BTreeSet<IpAddr>> {
    addresses(&payload.masters).filter(|wanted| !wanted.is_empty())
}

async fn place_replica(call: &Call<Pick>, payload: &ReplicaPayload) -> Result<ReplicaApplied> {
    let shared = match wanted_masters(payload) {
        Some(wanted) => shared_primary(call, &wanted).await?,
        None => None,
    };
    let (primary, label, written) = match shared {
        Some(primary) => (primary.id, None, primary.addresses),
        None => {
            let made: PrimaryMade = invoke(
                call,
                PRIMARY_CREATE,
                json!({ "label": payload.masters.first(), "addresses": payload.masters }),
            )
            .await?;
            (made.id, Some(made.label), made.addresses)
        }
    };
    let made: Made = invoke(
        call,
        REPLICA_CREATE,
        json!({ "primary": primary, "name": payload.name }),
    )
    .await?;
    Ok(ReplicaApplied {
        v: Version,
        replica: made.id,
        primary,
        primary_created: label.is_some(),
        label,
        masters: written,
        abandoned: Vec::new(),
    })
}

async fn replica(target: &Target<'_>) -> Result<Outcome> {
    let payload: ReplicaPayload = serde_json::from_value(target.object.payload.clone())?;
    let placed = place_replica(target.call, &payload).await?;
    Ok(Outcome {
        target: placed.replica.clone(),
        applied: Applied::Replica(placed),
        problems: Vec::new(),
    })
}

async fn replica_update(target: &Target<'_>) -> Result<Outcome> {
    let call = target.call;
    let object = target.object;
    let payload: ReplicaPayload = serde_json::from_value(object.payload.clone())?;
    let Some(Applied::Replica(previous)) = object.previous()? else {
        return Err(unreadable(&object.id));
    };
    let primary: Option<PrimaryHere> =
        lookup(call, PRIMARY_HOLD, json!({ "id": previous.primary })).await?;
    let here: ReplicaHere = lookup(call, REPLICA_GET, json!({ "id": previous.replica }))
        .await?
        .ok_or_else(|| target_gone(object))?;
    let written = addresses(&previous.masters);
    let kept = primary.is_none_or(|primary| addresses(&primary.addresses) != written);
    if here.primary != previous.primary || written.is_none() || kept {
        return Ok(Outcome {
            target: here.id,
            applied: Applied::Replica(previous),
            problems: vec![Stored::new(Severity::Warning, MASTERS_KEPT)],
        });
    }
    if wanted_masters(&payload) == written {
        return Ok(Outcome {
            target: here.id,
            applied: Applied::Replica(previous),
            problems: Vec::new(),
        });
    }
    invoke::<_, Value>(call, REPLICA_DELETE, json!({ "ids": [here.id] })).await?;
    let mut placed = place_replica(call, &payload).await?;
    placed.abandoned = previous
        .created()
        .into_iter()
        .filter(|earlier| earlier.primary != placed.primary)
        .collect();
    Ok(Outcome {
        target: placed.replica.clone(),
        applied: Applied::Replica(placed),
        problems: Vec::new(),
    })
}

fn step_of(object: &ObjectRow, run: &str) -> Result<Step> {
    let mine = object.run.as_deref() == Some(run);
    match (object.action.as_deref(), object.state.as_str()) {
        (Some(plan::CREATE), state) if state != "applied" => Ok(Step::Create),
        (Some(plan::UPDATE), "applied") if mine => Err(not_planned(object)),
        (Some(plan::UPDATE), _) => Ok(Step::Update),
        _ => Err(not_planned(object)),
    }
}

fn not_planned(object: &ObjectRow) -> KeelError {
    KeelError::conflict(ERROR_NOT_PLANNED)
        .param("action", object.action.clone().unwrap_or_default())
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
            let step = step_of(&object, &params.run)?;
            let target = Target {
                call: &call,
                run: &params.run,
                source_key: &source_key,
                options: &run.options,
                object: &object,
            };
            let outcome = match (object.kind.as_str(), step) {
                (KIND_USER, Step::Create) => user(&target).await?,
                (KIND_USER, Step::Update) => user_update(&target).await?,
                (KIND_ZONE, Step::Create) => zone(&target).await?,
                (KIND_ZONE, Step::Update) => zone_update(&target).await?,
                (KIND_REPLICA, Step::Create) => replica(&target).await?,
                (KIND_REPLICA, Step::Update) => replica_update(&target).await?,
                (other, _) => {
                    return Err(
                        KeelError::internal("import.error.kind").param("kind", shown(other))
                    );
                }
            };
            let problems = serde_json::to_value(&outcome.problems)?;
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
                    (step == Step::Create).into(),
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
            let sql = if run.kind == KIND_UNDO {
                FAILED_UNDO
            } else {
                FAILED
            };
            let written = tx
                .execute(statement(
                    sql,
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
            json!({ "v": 1, "zone": "z", "account": "a", "soa": { "refresh": 1, "retry": 2, "expire": 3, "minimum": 4 },
                    "records": [{ "id": "r", "source": "s", "name": "@", "type": "MX", "value": "mail.example.org", "ttl": 300, "priority": 10 }] }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": false,
                    "masters": ["192.0.2.1"] }),
            json!({ "v": 1, "replica": "s", "primary": "q", "primaryCreated": true,
                    "masters": ["192.0.2.2"],
                    "abandoned": [{ "primary": "p", "masters": ["192.0.2.1"] }] }),
        ];
        for value in written {
            let read: Applied = serde_json::from_value(value.clone()).expect("it reads");
            assert_eq!(serde_json::to_value(&read).expect("it writes"), value);
        }
        for refused in [
            json!({ "v": 2, "replica": "s", "primary": "p", "primaryCreated": true, "masters": [] }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": true, "masters": [], "more": 1 }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": true }),
            json!({ "v": 1, "account": "a" }),
            json!({ "v": 1, "replica": "s", "primary": "p", "primaryCreated": false,
                    "masters": [], "abandoned": [{ "primary": "p" }] }),
        ] {
            assert!(
                serde_json::from_value::<Applied>(refused.clone()).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn equal_records_are_counted_and_not_merged_into_one() {
        let record = |value: &str| {
            json!({ "name": "@", "kind": "A", "value": value, "ttl": 300,
                    "priority": null, "weight": null, "port": null })
        };
        let payload: Vec<RecordPayload> = serde_json::from_value(json!([
            record("192.0.2.1"),
            record("192.0.2.1"),
            record("192.0.2.2")
        ]))
        .expect("records");
        let held = sources(&payload).expect("sums");
        assert_eq!(held[0], held[1]);
        assert_ne!(held[0], held[2]);
        let entry = |source: &str| json!({ "id": source, "source": source, "name": "@", "type": "A", "value": "x", "ttl": 300 });
        let applied = json!({ "v": 1, "zone": "z", "account": "a",
            "soa": { "refresh": 1, "retry": 2, "expire": 3, "minimum": 4 },
            "records": [entry(&held[0]), entry("gone")] });
        let records = json!([
            record("192.0.2.1"),
            record("192.0.2.1"),
            record("192.0.2.2")
        ]);
        let none = Losses::of(&json!([]));
        assert_eq!(
            record_changes(records.clone(), applied.clone(), "example.org", &none).expect("counts"),
            (2, 1)
        );
        let lost = Losses::of(&json!([{ "key": "import.zone.record_type_unsupported",
            "record": { "name": "example.org", "type": "a", "value": "x" } }]));
        assert_eq!(
            record_changes(records.clone(), applied.clone(), "example.org", &lost).expect("counts"),
            (2, 0)
        );
        let damaged = Losses::of(&json!([{ "key": "import.zone.records_unreadable" }]));
        assert_eq!(
            record_changes(records, applied, "example.org", &damaged).expect("counts"),
            (2, 0)
        );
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
