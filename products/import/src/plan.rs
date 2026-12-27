use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, Value as SqlValue};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions};
use keel::types::{EXTERNAL_MAX_LEN, EXTERNAL_PATTERN};
use regex::Regex;
use sha2::{Digest as _, Sha256};

use crate::drop::hex;
use crate::functions::Logins;
use crate::intake::{KIND_REPLICA, KIND_USER, KIND_ZONE, Part, shown};
use crate::problem::Stored;
use crate::zone::Severity;

pub(crate) const ERROR_NOT_READY: &str = "import.error.no_plan";
pub(crate) const EVENT_REFRESHED: &str = "import.plan.refreshed";
const FUNCTION_NOT_FOUND: &str = "keel.error.function_not_found";
const ACCOUNTS: &str = "keel.account.list";
const PRINCIPALS: &str = "keel.principal.list";
const ZONES: &str = "dns.zone.list";
const REPLICAS: &str = "dns.replica.list";
const NAMESERVERS: &str = "dns.zone.nameservers";
const PAGE: u64 = 200;
const BATCH: usize = 1000;
const ZONES_COUNTED: usize = 25;
pub(crate) const LOGIN_MAX: usize = 64;
const LOCALHOST: &str = "localhost";
const ADMINISTRATOR_LEVEL: i64 = 29;
pub(crate) const RESELLER_LEVEL: i64 = 17;
const ORIGIN_PREFIX: &str = "import:mgr5:";
const HASHED_PREFIX: &str = "sha256-";

pub(crate) const CREATE: &str = "create";
pub(crate) const UPDATE: &str = "update";
pub(crate) const UNCHANGED: &str = "unchanged";
pub(crate) const BLOCKED: &str = "blocked";
pub(crate) const NOT_CARRIED: &str = "not_carried";
pub(crate) const SKIPPED: &str = "skipped";
pub(crate) const GONE: &str = "gone";

pub(crate) const USER_ADMINISTRATOR: &str = "import.plan.user.administrator";
pub(crate) const USER_RESELLER: &str = "import.plan.user.reseller";
pub(crate) const USER_OWNS_NOTHING: &str = "import.plan.user.owns_nothing";
pub(crate) const USER_EARLIER: &str = "import.plan.user.earlier";
pub(crate) const USER_CHANGED: &str = "import.plan.user.changed";
pub(crate) const USER_SUSPENDED: &str = "import.plan.user.suspended";
pub(crate) const PARENT_REFUSED: &str = "import.plan.parent_refused";
pub(crate) const LOGIN_TAKEN: &str = "import.plan.login.taken";
pub(crate) const LOGIN_CHOSEN_TAKEN: &str = "import.plan.login.chosen_taken";
pub(crate) const LOGIN_INVALID: &str = "import.plan.login.invalid";
pub(crate) const PASSWORD_NEW: &str = "import.plan.password.new";
pub(crate) const PASSWORD_NONE: &str = "import.plan.password.none";
pub(crate) const PART_OFF: &str = "import.plan.part_off";
pub(crate) const NO_DNS: &str = "import.plan.no_dns";
pub(crate) const DNS_OFF: &str = "import.plan.dns_off";
pub(crate) const NO_SECONDARY: &str = "import.plan.no_secondary";
pub(crate) const ZONE_EXISTS: &str = "import.plan.zone.exists";
pub(crate) const ZONE_REPLICA_EXISTS: &str = "import.plan.zone.replica_exists";
pub(crate) const ZONE_OWNER_REFUSED: &str = "import.plan.zone.owner_refused";
pub(crate) const ZONE_ROOT_OWNER: &str = "import.plan.zone.root_owner";
pub(crate) const ZONE_NAMESERVER_UNSET: &str = "import.plan.zone.nameserver_unset";
pub(crate) const ZONE_NAMESERVERS: &str = "import.plan.zone.nameservers";
pub(crate) const ZONE_NAMESERVERS_WAS: &str = "import.plan.zone.nameservers_was";
pub(crate) const ZONE_UPDATE: &str = "import.plan.zone.update";
pub(crate) const REPLICA_EXISTS: &str = "import.plan.replica.exists";
pub(crate) const REPLICA_ZONE_EXISTS: &str = "import.plan.replica.zone_exists";
pub(crate) const REPLICA_ROOT_OWNER: &str = "import.plan.replica.root_owner";
pub(crate) const REPLICA_TRANSFER: &str = "import.plan.replica.transfer";

#[cfg(test)]
pub(crate) const KEYS: [&str; 28] = [
    USER_ADMINISTRATOR,
    USER_RESELLER,
    USER_OWNS_NOTHING,
    USER_EARLIER,
    USER_CHANGED,
    USER_SUSPENDED,
    PARENT_REFUSED,
    LOGIN_TAKEN,
    LOGIN_CHOSEN_TAKEN,
    LOGIN_INVALID,
    PASSWORD_NEW,
    PASSWORD_NONE,
    PART_OFF,
    NO_DNS,
    DNS_OFF,
    NO_SECONDARY,
    ZONE_EXISTS,
    ZONE_REPLICA_EXISTS,
    ZONE_OWNER_REFUSED,
    ZONE_ROOT_OWNER,
    ZONE_NAMESERVER_UNSET,
    ZONE_NAMESERVERS,
    ZONE_NAMESERVERS_WAS,
    ZONE_UPDATE,
    REPLICA_EXISTS,
    REPLICA_ZONE_EXISTS,
    REPLICA_ROOT_OWNER,
    REPLICA_TRANSFER,
];

const LOCK: &str = "SELECT source_key FROM import_source WHERE id = $1 FOR UPDATE";
const OPTIONS: &str = "SELECT id, options FROM import_snapshot WHERE source_id = $1 AND state = 'ready' \
     ORDER BY created_at DESC, id DESC LIMIT 1";
const OBJECTS: &str = "SELECT id, kind, source_key, parent_key, name, choice, target_name, action, \
     planned_name, plan, target_id, state, (digest = applied_digest) AS same_digest, \
     (applied IS NOT NULL) AS has_applied, \
     EXISTS (SELECT 1 FROM jsonb_array_elements(problems) p WHERE p->>'severity' = 'blocker') AS blocked, \
     CASE WHEN kind = 'user' THEN (payload->>'level')::bigint END AS level, \
     CASE WHEN kind = 'user' THEN (payload->>'active')::boolean END AS active, \
     CASE WHEN kind <> 'user' THEN payload->>'name' END AS ascii, \
     CASE WHEN kind = 'zone' THEN payload->'nameservers' END AS nameservers, \
     (kind = 'zone' AND problems @> '[{\"key\": \"import.zone.owner_unreadable\"}]') AS owner_unreadable \
     FROM import_object WHERE source_id = $1 AND (kind, source_key) > ($2, $3) \
     ORDER BY kind, source_key LIMIT 1000";
const WRITE: &str = "UPDATE import_object o SET action = u.action, planned_name = NULLIF(u.planned, ''), \
     plan = u.plan::jsonb, \
     target_id = CASE WHEN u.target = 'keep' THEN o.target_id ELSE NULLIF(u.recognised, '') END, \
     state = CASE WHEN u.target = 'reset' AND o.state = 'applied' THEN 'planned' ELSE o.state END, \
     applied = CASE WHEN u.target = 'reset' THEN NULL ELSE o.applied END, \
     applied_digest = CASE WHEN u.target = 'reset' THEN NULL ELSE o.applied_digest END, \
     created_by_run = CASE WHEN u.target = 'reset' THEN NULL ELSE o.created_by_run END, \
     run_problems = CASE WHEN u.target = 'reset' THEN '[]'::jsonb ELSE o.run_problems END, \
     error = CASE WHEN u.target = 'reset' AND o.state = 'applied' THEN NULL ELSE o.error END, \
     error_params = CASE WHEN u.target = 'reset' AND o.state = 'applied' THEN NULL \
        ELSE o.error_params END \
     FROM unnest($2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[]) \
     AS u(id, action, planned, plan, target, recognised) WHERE o.id = u.id AND o.source_id = $1";
const TARGET_KEEP: &str = "keep";
const TARGET_SET: &str = "set";
const TARGET_RESET: &str = "reset";
const STATE_APPLIED: &str = "applied";
const STATE_FAILED: &str = "failed";
const RECORDS: &str = "SELECT id, payload->'records' AS records, payload->>'unicode' AS unicode, \
     applied, problems FROM import_object WHERE source_id = $1 AND id = ANY($2)";

#[derive(Clone, Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Options {
    pub(crate) parts: Vec<Part>,
    #[serde(default)]
    pub(crate) logins: Logins,
}

impl Options {
    fn has(&self, part: Part) -> bool {
        self.parts.contains(&part)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Planned {
    pub(crate) objects: u64,
    pub(crate) written: u64,
    pub(crate) blocked: u64,
}

pub(crate) struct Identity {
    pub(crate) origin: String,
    pub(crate) external_id: String,
}

pub(crate) fn identity(source_key: &str, name: &str) -> Identity {
    let external_id = if fits_external(name) && !name.starts_with(HASHED_PREFIX) {
        name.to_owned()
    } else {
        format!("{HASHED_PREFIX}{}", hex(&Sha256::digest(name.as_bytes())))
    };
    Identity {
        origin: format!("{ORIGIN_PREFIX}{source_key}"),
        external_id,
    }
}

static EXTERNAL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(EXTERNAL_PATTERN).ok());

fn fits_external(name: &str) -> bool {
    name.len() <= EXTERNAL_MAX_LEN
        && EXTERNAL
            .as_ref()
            .is_some_and(|pattern| pattern.is_match(name))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Zone,
    Replica,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Import,
    Skip,
    Rename,
}

struct Shown {
    action: Option<String>,
    planned: Option<String>,
    plan: Value,
}

struct Row {
    id: String,
    kind: Kind,
    key: String,
    parent: Option<String>,
    name: String,
    ascii: String,
    choice: Choice,
    target_name: Option<String>,
    blocked: bool,
    target: Option<String>,
    applied_state: bool,
    owns: bool,
    same_digest: bool,
    gone: bool,
    level: Option<i64>,
    active: Option<bool>,
    nameservers: Vec<String>,
    owner_unreadable: bool,
    shown: Shown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Keep,
    Set(String),
    Reset(Option<String>),
}

impl Target {
    fn written(&self) -> (&'static str, String) {
        match self {
            Target::Keep => (TARGET_KEEP, String::new()),
            Target::Set(id) => (TARGET_SET, id.clone()),
            Target::Reset(id) => (TARGET_RESET, id.clone().unwrap_or_default()),
        }
    }
}

struct Verdict {
    action: &'static str,
    planned: Option<String>,
    problems: Vec<Stored>,
    target: Target,
}

impl Verdict {
    fn of(action: &'static str, problems: Vec<Stored>) -> Self {
        Self {
            action,
            planned: None,
            problems,
            target: Target::Keep,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    Carried,
    Refused,
    Elsewhere,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listed<T> {
    data: Vec<T>,
    total: u64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct PrincipalRow {
    id: String,
    login: String,
    origin: Option<String>,
    external_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct AccountRow {
    id: String,
    external_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct NamedRow {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Nameservers {
    nameservers: Vec<String>,
}

#[derive(Default)]
struct Earlier {
    principal: Option<String>,
    account: Option<String>,
}

#[derive(Default)]
struct State {
    principals: HashMap<String, Vec<String>>,
    logins: HashMap<String, String>,
    principal_ids: HashSet<String>,
    account_ids: HashSet<String>,
    earlier: HashMap<(String, String), Earlier>,
    zones: Option<HashMap<String, String>>,
    zone_ids: HashSet<String>,
    replicas: Option<HashMap<String, String>>,
    replica_ids: HashSet<String>,
    nameservers: Option<Vec<String>>,
    users_listed: bool,
    dns_off: bool,
}

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn absent(error: &KeelError) -> bool {
    error.key() == FUNCTION_NOT_FOUND
}

pub(crate) async fn hold(db: &Db, source: &str) -> Result<String> {
    hold_present(db, source)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("source"))
}

pub(crate) async fn hold_present(db: &Db, source: &str) -> Result<Option<String>> {
    match db.query_one(statement(LOCK, vec![source.into()])).await? {
        Some(row) => Ok(Some(row.try_get("", "source_key")?)),
        None => Ok(None),
    }
}

pub(crate) async fn lock<P>(call: &Call<P>, source: &str) -> Result<String> {
    let source_key = hold(call.tx()?, source).await?;
    crate::run::refuse_going(call, source).await?;
    Ok(source_key)
}

pub(crate) async fn lock_present<P>(call: &Call<P>, source: &str) -> Result<bool> {
    if hold_present(call.tx()?, source).await?.is_none() {
        return Ok(false);
    }
    crate::run::refuse_going(call, source).await?;
    Ok(true)
}

pub(crate) async fn current(db: &Db, source: &str) -> Result<(String, Value, Options)> {
    let row = db
        .query_one(statement(OPTIONS, vec![source.into()]))
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_NOT_READY).param("source", source))?;
    let options: Value = row.try_get("", "options")?;
    let parsed = serde_json::from_value(options.clone())?;
    Ok((row.try_get("", "id")?, options, parsed))
}

pub(crate) async fn current_options(db: &Db, source: &str) -> Result<Options> {
    Ok(current(db, source).await?.2)
}

async fn each<P, T: DeserializeOwned>(
    call: &Call<P>,
    func: &str,
    filters: &Value,
    mut take: impl FnMut(T),
) -> Result<bool> {
    let mut page = 1_u64;
    loop {
        let params = json!({ "page": page, "pageSize": PAGE, "filters": filters });
        let answer = match call.invoke(func, params).await {
            Ok(answer) => answer,
            Err(error) if absent(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let listed: Listed<T> = serde_json::from_value(answer)?;
        let got = u64::try_from(listed.data.len()).unwrap_or(u64::MAX);
        for row in listed.data {
            take(row);
        }
        if got == 0 || page.saturating_mul(PAGE) >= listed.total {
            return Ok(true);
        }
        page += 1;
    }
}

async fn read_nameservers<P>(call: &Call<P>) -> Result<Option<Vec<String>>> {
    let caller = call.require::<dyn Caller>()?;
    let answer = caller
        .call(
            call.principal().clone(),
            NAMESERVERS,
            json!({}),
            CallerOptions {
                request_id: Some(call.request_id().to_owned()),
                task: None,
            },
        )
        .await;
    match answer {
        Ok(answer) => {
            let found: Nameservers = serde_json::from_value(answer)?;
            Ok(Some(found.nameservers))
        }
        Err(error) if absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn lowered(name: &str) -> String {
    name.trim_end_matches('.').to_lowercase()
}

impl State {
    async fn read<P>(
        call: &Call<P>,
        source_key: &str,
        rows: &[Row],
        options: &Options,
    ) -> Result<Self> {
        let mut state = State::default();
        let wanted: HashSet<&str> = rows
            .iter()
            .filter_map(|row| row.target.as_deref())
            .collect();
        let origin = format!("{ORIGIN_PREFIX}{source_key}");
        let mut principals = Vec::new();
        let principals_listed = each(call, PRINCIPALS, &json!([]), |row: PrincipalRow| {
            principals.push(row);
        })
        .await?;
        for row in principals {
            if wanted.contains(row.id.as_str()) {
                state.principal_ids.insert(row.id.clone());
            }
            let earlier = row.origin.as_deref() == Some(origin.as_str());
            if earlier && let Some(external) = row.external_id.clone() {
                state
                    .earlier
                    .entry((origin.clone(), external))
                    .or_default()
                    .principal = Some(row.id.clone());
            }
            if wanted.contains(row.id.as_str()) || earlier {
                state.logins.insert(row.id.clone(), row.login.clone());
            }
            state
                .principals
                .entry(row.login.to_lowercase())
                .or_default()
                .push(row.id);
        }
        let filter = json!([{ "key": "origin", "value": origin }]);
        let mut accounts = Vec::new();
        let accounts_listed = each(call, ACCOUNTS, &filter, |row: AccountRow| {
            accounts.push(row)
        })
        .await?;
        state.users_listed = principals_listed && accounts_listed;
        for row in accounts {
            if wanted.contains(row.id.as_str()) {
                state.account_ids.insert(row.id.clone());
            }
            if let Some(external) = row.external_id {
                state
                    .earlier
                    .entry((origin.clone(), external))
                    .or_default()
                    .account = Some(row.id);
            }
        }
        state.dns_off = !call.require::<dyn Components>()?.shown("dns");
        if options.has(Part::Dns) && !state.dns_off {
            state.read_dns(call, &wanted).await?;
        }
        Ok(state)
    }

    async fn read_dns<P>(&mut self, call: &Call<P>, wanted: &HashSet<&str>) -> Result<()> {
        let mut zones = HashMap::new();
        let mut zone_ids = HashSet::new();
        let listed = each(call, ZONES, &json!([]), |row: NamedRow| {
            if wanted.contains(row.id.as_str()) {
                zone_ids.insert(row.id.clone());
            }
            zones.insert(row.name.to_lowercase(), row.id);
        })
        .await?;
        self.nameservers = if listed {
            read_nameservers(call).await?
        } else {
            None
        };
        if self.nameservers.is_some() {
            self.zones = Some(zones);
            self.zone_ids = zone_ids;
        }
        let mut replicas = HashMap::new();
        let mut replica_ids = HashSet::new();
        let listed = each(call, REPLICAS, &json!([]), |row: NamedRow| {
            if wanted.contains(row.id.as_str()) {
                replica_ids.insert(row.id.clone());
            }
            replicas.insert(row.name.to_lowercase(), row.id);
        })
        .await?;
        if listed {
            self.replicas = Some(replicas);
            self.replica_ids = replica_ids;
        }
        Ok(())
    }
}

async fn load(db: &Db, source: &str) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    let mut after = (String::new(), String::new());
    loop {
        let page = db
            .query_all(statement(
                OBJECTS,
                vec![
                    source.into(),
                    after.0.clone().into(),
                    after.1.clone().into(),
                ],
            ))
            .await?;
        let Some(last) = page.last() else {
            return Ok(rows);
        };
        after = (last.try_get("", "kind")?, last.try_get("", "source_key")?);
        for row in &page {
            rows.push(read_row(row)?);
        }
    }
}

fn read_row(row: &keel::sdk::sea_orm::QueryResult) -> Result<Row> {
    let kind: String = row.try_get("", "kind")?;
    let kind = match kind.as_str() {
        KIND_USER => Kind::User,
        KIND_ZONE => Kind::Zone,
        KIND_REPLICA => Kind::Replica,
        _ => return Err(KeelError::internal("import.error.kind").param("kind", kind)),
    };
    let choice: String = row.try_get("", "choice")?;
    let action: Option<String> = row.try_get("", "action")?;
    let state: String = row.try_get("", "state")?;
    let has_applied: bool = row.try_get("", "has_applied")?;
    let ascii: Option<String> = row.try_get("", "ascii")?;
    let nameservers: Option<Value> = row.try_get("", "nameservers")?;
    let nameservers = nameservers
        .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
        .unwrap_or_default();
    Ok(Row {
        id: row.try_get("", "id")?,
        kind,
        key: row.try_get("", "source_key")?,
        parent: row.try_get("", "parent_key")?,
        name: row.try_get("", "name")?,
        ascii: ascii.unwrap_or_default().to_lowercase(),
        choice: match choice.as_str() {
            "skip" => Choice::Skip,
            "rename" => Choice::Rename,
            _ => Choice::Import,
        },
        target_name: row.try_get("", "target_name")?,
        blocked: row.try_get("", "blocked")?,
        target: row.try_get("", "target_id")?,
        applied_state: state == STATE_APPLIED || (state == STATE_FAILED && has_applied),
        owns: state == STATE_APPLIED,
        same_digest: row
            .try_get::<Option<bool>>("", "same_digest")?
            .unwrap_or(false),
        gone: action.as_deref() == Some(GONE),
        level: row.try_get("", "level")?,
        active: row.try_get("", "active")?,
        nameservers,
        owner_unreadable: row.try_get("", "owner_unreadable")?,
        shown: Shown {
            action,
            planned: row.try_get("", "planned_name")?,
            plan: row.try_get("", "plan")?,
        },
    })
}

struct Planner<'a> {
    rows: &'a [Row],
    options: &'a Options,
    state: &'a State,
    by_key: HashMap<&'a str, usize>,
    taken: HashSet<String>,
    verdicts: Vec<Option<Verdict>>,
    standing: Vec<Standing>,
    needed: Vec<bool>,
    cut: Vec<bool>,
    source_key: &'a str,
}

impl<'a> Planner<'a> {
    fn new(rows: &'a [Row], options: &'a Options, state: &'a State, source_key: &'a str) -> Self {
        let by_key = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.kind == Kind::User)
            .map(|(at, row)| (row.key.as_str(), at))
            .collect();
        let mut planner = Self {
            rows,
            options,
            state,
            by_key,
            taken: HashSet::new(),
            verdicts: (0..rows.len()).map(|_| None).collect(),
            standing: vec![Standing::Elsewhere; rows.len()],
            needed: vec![false; rows.len()],
            cut: vec![false; rows.len()],
            source_key,
        };
        planner.mark_needed();
        planner
    }

    fn parent(&self, at: usize) -> Option<usize> {
        if self.cut.get(at).copied().unwrap_or(false) {
            return None;
        }
        let key = self.rows.get(at)?.parent.as_deref()?;
        self.by_key.get(key).copied().filter(|parent| *parent != at)
    }

    fn mark_needed(&mut self) {
        if self.options.has(Part::Users) {
            for (at, row) in self.rows.iter().enumerate() {
                if row.kind == Kind::User {
                    self.needed[at] = true;
                }
            }
            return;
        }
        if !self.options.has(Part::Dns)
            || self.state.zones.is_none()
            || self.state.nameservers.is_none()
        {
            return;
        }
        for row in self.rows {
            if row.kind != Kind::Zone || row.gone || row.choice == Choice::Skip {
                continue;
            }
            let mut at = row
                .parent
                .as_deref()
                .and_then(|key| self.by_key.get(key).copied());
            while let Some(current) = at {
                if self.needed[current]
                    || self.rows[current].level.unwrap_or(0) >= ADMINISTRATOR_LEVEL
                {
                    break;
                }
                self.needed[current] = true;
                at = self.parent(current);
            }
        }
    }

    fn applied(&self, row: &Row) -> bool {
        row.target.as_deref().is_some_and(|target| match row.kind {
            Kind::User => {
                self.state.principal_ids.contains(target) || self.state.account_ids.contains(target)
            }
            Kind::Zone => self.state.zone_ids.contains(target),
            Kind::Replica => self.state.replica_ids.contains(target),
        })
    }

    fn run(mut self) -> Vec<Verdict> {
        self.users();
        for at in 0..self.rows.len() {
            let Some(row) = self.rows.get(at) else {
                continue;
            };
            let verdict = match row.kind {
                Kind::User => continue,
                Kind::Zone => self.zone(row),
                Kind::Replica => self.replica(row),
            };
            self.verdicts[at] = Some(verdict);
        }
        self.verdicts
            .into_iter()
            .map(|verdict| verdict.unwrap_or_else(|| Verdict::of(NOT_CARRIED, Vec::new())))
            .collect()
    }

    fn users(&mut self) {
        let applied: Vec<bool> = self.rows.iter().map(|row| self.applied(row)).collect();
        let rows = self.rows;
        let mut order: Vec<usize> = (0..rows.len())
            .filter(|at| rows.get(*at).is_some_and(|row| row.kind == Kind::User))
            .collect();
        order.sort_by(|a, b| (!applied[*a], &rows[*a].key).cmp(&(!applied[*b], &rows[*b].key)));
        let mut state = vec![0_u8; self.rows.len()];
        for start in order {
            if state[start] == 2 {
                continue;
            }
            let mut chain = vec![start];
            state[start] = 1;
            let mut at = start;
            while let Some(parent) = self.parent(at) {
                match state[parent] {
                    0 => {
                        state[parent] = 1;
                        chain.push(parent);
                        at = parent;
                    }
                    1 => {
                        self.cut[at] = true;
                        break;
                    }
                    _ => break,
                }
            }
            while let Some(next) = chain.pop() {
                let verdict = self.user(next);
                let owns = rows[next].owns && rows[next].target.is_some() && applied[next];
                self.standing[next] = match verdict.action {
                    CREATE | UPDATE | UNCHANGED => Standing::Carried,
                    _ if owns => Standing::Carried,
                    SKIPPED | BLOCKED => Standing::Refused,
                    _ => Standing::Elsewhere,
                };
                self.verdicts[next] = Some(verdict);
                state[next] = 2;
            }
        }
    }

    fn user(&mut self, at: usize) -> Verdict {
        let (rows, state) = (self.rows, self.state);
        let row = &rows[at];
        if row.gone {
            return Verdict::of(GONE, Vec::new());
        }
        let level = row.level.unwrap_or(0);
        if level >= ADMINISTRATOR_LEVEL {
            return Verdict::of(
                NOT_CARRIED,
                vec![Stored::new(Severity::Info, USER_ADMINISTRATOR)],
            );
        }
        if !self.needed[at] {
            return Verdict::of(
                NOT_CARRIED,
                vec![Stored::new(Severity::Info, USER_OWNS_NOTHING)],
            );
        }
        if row.choice == Choice::Skip {
            return Verdict::of(SKIPPED, Vec::new());
        }
        let mut problems = Vec::new();
        let mut blocked = row.blocked;
        if let Some(parent) = self.parent(at)
            && self.standing[parent] == Standing::Refused
        {
            blocked = true;
            problems.push(
                Stored::new(Severity::Blocker, PARENT_REFUSED)
                    .param("parent", shown(&rows[parent].name)),
            );
        }
        if level >= RESELLER_LEVEL {
            problems.push(Stored::new(Severity::Info, USER_RESELLER));
        }
        if row.active == Some(false) {
            problems.push(Stored::new(Severity::Warning, USER_SUSPENDED));
        }
        let identity = identity(self.source_key, &row.name);
        let earlier = state
            .earlier
            .get(&(identity.origin.clone(), identity.external_id.clone()));
        let own_principal = earlier.and_then(|found| found.principal.as_deref()).or(row
            .target
            .as_deref()
            .filter(|target| state.principal_ids.contains(*target)));
        let present = own_principal.and_then(|id| state.logins.get(id).map(String::as_str));
        let mut planned = None;
        if !blocked {
            if self.options.logins == Logins::NoLogin {
                planned = Some(row.name.clone());
            } else {
                match self.login(row, own_principal, present) {
                    Login::Free(login) => planned = Some(login),
                    Login::Renamed(login) => {
                        problems.push(
                            Stored::new(Severity::Warning, LOGIN_TAKEN)
                                .param("name", shown(&row.name))
                                .param("login", shown(&login)),
                        );
                        planned = Some(login);
                    }
                    Login::Refused(problem) => {
                        blocked = true;
                        problems.push(problem);
                    }
                }
            }
        }
        if blocked {
            return Verdict::of(BLOCKED, problems);
        }
        if let Some(login) = &planned
            && self.options.logins != Logins::NoLogin
        {
            self.taken.insert(login.to_lowercase());
        }
        let login_wanted = self.options.logins != Logins::NoLogin && present.is_none();
        let here = self.applied(row);
        let stale = row.applied_state && !here && state.users_listed;
        let recognised = earlier.and_then(|found| found.account.clone());
        let (action, target) = if here && row.applied_state {
            if !row.same_digest {
                problems.push(Stored::new(Severity::Info, USER_CHANGED));
            }
            if login_wanted {
                (UPDATE, Target::Keep)
            } else {
                (UNCHANGED, Target::Keep)
            }
        } else if earlier.is_some() {
            problems.push(Stored::new(Severity::Info, USER_EARLIER));
            let target = match recognised {
                _ if stale => Target::Reset(recognised),
                Some(id) if row.target.as_deref() != Some(id.as_str()) => Target::Set(id),
                _ => Target::Keep,
            };
            (UPDATE, target)
        } else if state.users_listed && (row.applied_state || row.target.is_some()) {
            (CREATE, Target::Reset(None))
        } else {
            (CREATE, Target::Keep)
        };
        if action == CREATE || (action == UPDATE && login_wanted) {
            match self.options.logins {
                Logins::NewPassword => problems.push(Stored::new(Severity::Info, PASSWORD_NEW)),
                Logins::NoPassword => problems.push(Stored::new(Severity::Info, PASSWORD_NONE)),
                Logins::NoLogin => {}
            }
        }
        Verdict {
            action,
            planned,
            problems,
            target,
        }
    }

    fn login(&self, row: &Row, own: Option<&str>, present: Option<&str>) -> Login {
        if let Some(present) = present {
            return Login::Free(present.to_owned());
        }
        let chosen = row.choice == Choice::Rename;
        let wanted = if chosen {
            row.target_name.clone().unwrap_or_default()
        } else {
            row.name.clone()
        };
        if !valid_login(&wanted) {
            return Login::Refused(
                Stored::new(Severity::Blocker, LOGIN_INVALID).param("limit", LOGIN_MAX),
            );
        }
        let taken = |candidate: &str| {
            let lowered = candidate.to_lowercase();
            self.taken.contains(&lowered)
                || self
                    .state
                    .principals
                    .get(&lowered)
                    .is_some_and(|ids| ids.iter().any(|id| Some(id.as_str()) != own))
        };
        if !taken(&wanted) {
            return Login::Free(wanted);
        }
        if chosen {
            return Login::Refused(
                Stored::new(Severity::Blocker, LOGIN_CHOSEN_TAKEN).param("login", shown(&wanted)),
            );
        }
        let mut number = 1_u64;
        loop {
            let suffix = format!("-{number}");
            let room = LOGIN_MAX.saturating_sub(suffix.chars().count());
            let candidate: String = wanted.chars().take(room).chain(suffix.chars()).collect();
            if !taken(&candidate) {
                return Login::Renamed(candidate);
            }
            number += 1;
        }
    }

    fn owner(&self, row: &Row, problems: &mut Vec<Stored>, root_key: &'static str) -> bool {
        let owner = row
            .parent
            .as_deref()
            .and_then(|key| self.by_key.get(key).copied());
        match owner {
            Some(at) if self.standing[at] == Standing::Refused => {
                problems.push(
                    Stored::new(Severity::Blocker, ZONE_OWNER_REFUSED)
                        .param("owner", shown(&self.rows[at].name)),
                );
                true
            }
            Some(at) if self.standing[at] == Standing::Carried => false,
            _ if row.owner_unreadable => false,
            _ => {
                problems.push(Stored::new(Severity::Info, root_key));
                false
            }
        }
    }

    fn settle(&self, row: &Row, blocked: bool, problems: Vec<Stored>) -> Verdict {
        if blocked {
            return Verdict::of(BLOCKED, problems);
        }
        let (action, target) = if self.applied(row) {
            let action = if row.same_digest { UNCHANGED } else { UPDATE };
            (action, Target::Keep)
        } else if row.applied_state || row.target.is_some() {
            (CREATE, Target::Reset(None))
        } else {
            (CREATE, Target::Keep)
        };
        Verdict {
            action,
            planned: Some(row.ascii.clone()),
            problems,
            target,
        }
    }

    fn unfit(
        &self,
        row: &Row,
        part: Part,
        listed: bool,
        absent_key: &'static str,
    ) -> Option<Verdict> {
        if row.gone {
            return Some(Verdict::of(GONE, Vec::new()));
        }
        if !self.options.has(part) {
            return Some(Verdict::of(
                NOT_CARRIED,
                vec![Stored::new(Severity::Info, PART_OFF).param("part", part.as_str())],
            ));
        }
        if self.state.dns_off {
            return Some(Verdict::of(
                NOT_CARRIED,
                vec![Stored::new(Severity::Info, DNS_OFF)],
            ));
        }
        if !listed {
            return Some(Verdict::of(
                NOT_CARRIED,
                vec![Stored::new(Severity::Info, absent_key)],
            ));
        }
        if row.choice == Choice::Skip {
            return Some(Verdict::of(SKIPPED, Vec::new()));
        }
        None
    }

    fn zone(&self, row: &Row) -> Verdict {
        let listed = self.state.zones.is_some() && self.state.nameservers.is_some();
        if let Some(verdict) = self.unfit(row, Part::Dns, listed, NO_DNS) {
            return verdict;
        }
        let mut problems = Vec::new();
        let mut blocked = row.blocked;
        let servers = self.state.nameservers.as_deref().unwrap_or_default();
        if servers
            .first()
            .is_none_or(|first| first.is_empty() || first.eq_ignore_ascii_case(LOCALHOST))
        {
            blocked = true;
            problems.push(Stored::new(Severity::Blocker, ZONE_NAMESERVER_UNSET));
        }
        blocked |= self.owner(row, &mut problems, ZONE_ROOT_OWNER);
        let target = row.target.as_deref();
        if let Some(zones) = &self.state.zones
            && zones
                .get(&row.ascii)
                .is_some_and(|found| Some(found.as_str()) != target)
        {
            blocked = true;
            problems.push(Stored::new(Severity::Blocker, ZONE_EXISTS));
        }
        if let Some(replicas) = &self.state.replicas
            && replicas
                .get(&row.ascii)
                .is_some_and(|found| Some(found.as_str()) != target)
        {
            blocked = true;
            problems.push(Stored::new(Severity::Blocker, ZONE_REPLICA_EXISTS));
        }
        if !servers.is_empty() {
            let mut source: Vec<String> =
                row.nameservers.iter().map(|name| lowered(name)).collect();
            let mut here: Vec<String> = servers.iter().map(|name| lowered(name)).collect();
            source.sort();
            source.dedup();
            here.sort();
            here.dedup();
            if source != here {
                let mut old: Vec<String> = row.nameservers.iter().map(|name| shown(name)).collect();
                old.sort();
                old.dedup();
                problems.push(
                    Stored::new(Severity::Warning, ZONE_NAMESERVERS)
                        .param("old", old.join(", "))
                        .param("new", servers.join(", ")),
                );
            }
        }
        self.settle(row, blocked, problems)
    }

    fn replica(&self, row: &Row) -> Verdict {
        let listed = self.state.replicas.is_some();
        if let Some(verdict) = self.unfit(row, Part::Dns, listed, NO_SECONDARY) {
            return verdict;
        }
        let mut problems = vec![Stored::new(Severity::Info, REPLICA_ROOT_OWNER)];
        let mut blocked = row.blocked;
        let target = row.target.as_deref();
        if let Some(replicas) = &self.state.replicas
            && replicas
                .get(&row.ascii)
                .is_some_and(|found| Some(found.as_str()) != target)
        {
            blocked = true;
            problems.push(Stored::new(Severity::Blocker, REPLICA_EXISTS));
        }
        if let Some(zones) = &self.state.zones
            && zones.contains_key(&row.ascii)
        {
            blocked = true;
            problems.push(Stored::new(Severity::Blocker, REPLICA_ZONE_EXISTS));
        }
        problems.push(Stored::new(Severity::Warning, REPLICA_TRANSFER));
        self.settle(row, blocked, problems)
    }
}

pub(crate) fn valid_login(login: &str) -> bool {
    let length = login.chars().count();
    (1..=LOGIN_MAX).contains(&length) && !login.trim().is_empty()
}

enum Login {
    Free(String),
    Renamed(String),
    Refused(Stored),
}

struct Change<'a> {
    id: &'a str,
    action: &'static str,
    planned: String,
    plan: String,
    target: &'static str,
    recognised: String,
}

async fn record_changes(
    db: &Db,
    source: &str,
    ids: &[String],
) -> Result<HashMap<String, Option<(u64, u64)>>> {
    let mut found = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(ZONES_COUNTED) {
        let rows = db
            .query_all(statement(
                RECORDS,
                vec![source.into(), chunk.to_vec().into()],
            ))
            .await?;
        for row in rows {
            let records: Option<Value> = row.try_get("", "records")?;
            let applied: Option<Value> = row.try_get("", "applied")?;
            let unicode: Option<String> = row.try_get("", "unicode")?;
            let problems: Value = row.try_get("", "problems")?;
            let losses = crate::apply::Losses::of(&problems);
            let counted = match (records, applied, unicode) {
                (Some(records), Some(applied), Some(unicode)) => {
                    crate::apply::record_changes(records, applied, &unicode, &losses).ok()
                }
                _ => None,
            };
            found.insert(row.try_get("", "id")?, counted);
        }
    }
    Ok(found)
}

pub(crate) async fn refresh<P>(call: &Call<P>, source: &str, options: &Options) -> Result<Planned> {
    let tx = call.tx()?;
    let source_key = hold(tx, source).await?;
    let rows = load(tx, source).await?;
    let state = State::read(call, &source_key, &rows, options).await?;
    let mut verdicts = Planner::new(&rows, options, &state, &source_key).run();
    let updating: Vec<String> = rows
        .iter()
        .zip(&verdicts)
        .filter(|(row, verdict)| row.kind == Kind::Zone && verdict.action == UPDATE)
        .map(|(row, _)| row.id.clone())
        .collect();
    let counted = record_changes(tx, source, &updating).await?;
    for (row, verdict) in rows.iter().zip(verdicts.iter_mut()) {
        match counted.get(&row.id) {
            Some(Some((added, removed))) => verdict.problems.push(
                Stored::new(Severity::Info, ZONE_UPDATE)
                    .param("added", added)
                    .param("removed", removed),
            ),
            Some(None) => verdict.problems.push(Stored::new(
                Severity::Warning,
                crate::apply::ERROR_APPLIED_UNREADABLE,
            )),
            None => {}
        }
    }
    let mut changed: Vec<Change> = Vec::new();
    let mut planned = Planned {
        objects: u64::try_from(rows.len()).unwrap_or(u64::MAX),
        ..Planned::default()
    };
    for (row, verdict) in rows.iter().zip(&verdicts) {
        if verdict.action == BLOCKED {
            planned.blocked += 1;
        }
        let plan = serde_json::to_value(&verdict.problems)?;
        let same = row.shown.action.as_deref() == Some(verdict.action)
            && row.shown.planned == verdict.planned
            && row.shown.plan == plan
            && verdict.target == Target::Keep;
        if !same {
            let (target, recognised) = verdict.target.written();
            changed.push(Change {
                id: row.id.as_str(),
                action: verdict.action,
                planned: verdict.planned.clone().unwrap_or_default(),
                plan: plan.to_string(),
                target,
                recognised,
            });
        }
    }
    planned.written = u64::try_from(changed.len()).unwrap_or(u64::MAX);
    for chunk in changed.chunks(BATCH) {
        let ids: Vec<String> = chunk.iter().map(|item| item.id.to_owned()).collect();
        let actions: Vec<String> = chunk.iter().map(|item| item.action.to_owned()).collect();
        let names: Vec<String> = chunk.iter().map(|item| item.planned.clone()).collect();
        let plans: Vec<String> = chunk.iter().map(|item| item.plan.clone()).collect();
        let targets: Vec<String> = chunk.iter().map(|item| item.target.to_owned()).collect();
        let recognised: Vec<String> = chunk.iter().map(|item| item.recognised.clone()).collect();
        tx.execute(statement(
            WRITE,
            vec![
                source.into(),
                ids.into(),
                actions.into(),
                names.into(),
                plans.into(),
                targets.into(),
                recognised.into(),
            ],
        ))
        .await?;
    }
    call.emit(EVENT_REFRESHED, &json!({ "id": source }))?;
    Ok(planned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_external_id_is_the_name_when_it_fits_and_a_hash_when_it_does_not() {
        assert_eq!(identity("0123456789abcdef", "alice").external_id, "alice");
        assert_eq!(
            identity("0123456789abcdef", "alice").origin,
            "import:mgr5:0123456789abcdef"
        );
        for name in ["with space", "semi;colon", "caf\u{e9}", "a,b", ""] {
            let found = identity("0123456789abcdef", name).external_id;
            assert!(found.starts_with("sha256-") && found.len() == 71, "{name}");
        }
        let long = "a".repeat(257);
        assert!(
            identity("0123456789abcdef", &long)
                .external_id
                .starts_with("sha256-")
        );
        assert_eq!(
            identity("0123456789abcdef", &"a".repeat(256))
                .external_id
                .len(),
            256
        );
    }

    #[test]
    fn a_zone_and_a_secondary_zone_are_not_carried_while_dns_is_off() {
        let row = |kind| Row {
            id: "01J".to_owned(),
            kind,
            key: "example.net".to_owned(),
            parent: None,
            name: "example.net".to_owned(),
            ascii: "example.net".to_owned(),
            choice: Choice::Import,
            target_name: None,
            blocked: false,
            target: None,
            applied_state: false,
            owns: false,
            same_digest: false,
            gone: false,
            level: None,
            active: None,
            nameservers: Vec::new(),
            owner_unreadable: false,
            shown: Shown {
                action: None,
                planned: None,
                plan: Value::Null,
            },
        };
        let rows = [row(Kind::Zone), row(Kind::Replica)];
        let options = Options {
            parts: vec![Part::Dns],
            logins: Logins::default(),
        };
        let state = State {
            dns_off: true,
            ..State::default()
        };
        for verdict in Planner::new(&rows, &options, &state, "0123456789abcdef").run() {
            assert_eq!(verdict.action, NOT_CARRIED);
            let problems = serde_json::to_value(&verdict.problems).unwrap();
            assert_eq!(problems[0]["key"], json!(DNS_OFF));
        }
    }

    #[test]
    fn a_name_that_looks_like_a_hash_is_hashed_too_so_no_two_names_share_an_external_id() {
        let odd = identity("0123456789abcdef", "a b").external_id;
        let twin = identity("0123456789abcdef", &odd).external_id;
        assert!(twin.starts_with(HASHED_PREFIX) && twin.len() == 71);
        assert_ne!(twin, odd);
        assert_eq!(
            identity("0123456789abcdef", "sha256-x").external_id,
            format!("{HASHED_PREFIX}{}", hex(&Sha256::digest(b"sha256-x")))
        );
        assert_eq!(identity("0123456789abcdef", "sha256").external_id, "sha256");
    }
}
