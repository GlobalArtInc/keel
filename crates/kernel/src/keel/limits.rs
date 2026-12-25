use std::collections::BTreeMap;

use keel_sdk::limit::{LimitDef, Unit};
use keel_sdk::prelude::*;
use keel_sdk::runtime::Contributions;
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, EntityTrait, QuerySelect, Statement};
use keel_sdk::system::{AccountSource, LimitSource};
use keel_sdk::types::AccountState;

use super::StoredAccounts;
use super::accounts::{self, state_name};
use super::entity::account;
use super::lifecycle::dispatcher;
use super::source::ancestry_of;

const VALUES: &str = "SELECT value FROM keel_limit WHERE key = $1 AND account_id = ANY($2)";
const STORE: &str = "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, $2, $3) \
     ON CONFLICT (account_id, key) DO UPDATE SET value = EXCLUDED.value";
const ALONG: &str = "SELECT account_id, key, value FROM keel_limit WHERE account_id = ANY($1)";
const ALONG_KEY: &str =
    "SELECT account_id, key, value FROM keel_limit WHERE account_id = ANY($1) AND key = $2";
const FORGET: &str = "DELETE FROM keel_limit WHERE account_id = $1 AND key = $2";
const HOLD_ABOVE: &str =
    "SELECT id FROM keel_account WHERE id = ANY($1) ORDER BY length(path), id FOR SHARE";
pub(super) const GET: &str = "keel.limit.get";
pub(super) const SET: &str = "keel.limit.set";
const MANAGE: &str = "keel.account.manage";
const ACCOUNT: &str = "account";
const UNITS: [Unit; 3] = [Unit::Count, Unit::Bytes, Unit::Seconds];
const OWN_ACCOUNT: &str = "keel.limit.error.own_account";
const ROOT_IMMUTABLE: &str = "keel.account.error.root_immutable";
const DELETING: &str = "keel.account.error.deleting";
const UNKNOWN: &str = "keel.limit.error.unknown";
const CHOICE: &str = "keel.limit.error.choice";
const ABOVE_MAX: &str = "keel.limit.error.above_max";
const NO_UNLIMITED: &str = "keel.limit.error.no_unlimited";
const STORED: &str = "keel.limit.error.stored";
const UNIT_UNKNOWN: &str = "keel.limit.error.unit";
const MOVED: &str = "keel.limit.error.moved";

#[derive(Clone, Copy, Debug)]
struct Declared {
    default: Option<u64>,
    unlimited: bool,
}

#[derive(Debug)]
pub struct StoredLimits {
    declared: BTreeMap<String, Declared>,
}

impl StoredLimits {
    fn declared(&self, key: &str) -> Result<Declared> {
        self.declared
            .get(key)
            .copied()
            .ok_or_else(|| KeelError::internal("keel.error.internal").param("limit", key))
    }

    pub fn new(contributions: &Contributions) -> Self {
        Self {
            declared: contributions
                .of::<LimitDef>()
                .map(|def| {
                    (
                        def.key().to_owned(),
                        Declared {
                            default: def.default_value(),
                            unlimited: def.allows_unlimited(),
                        },
                    )
                })
                .collect(),
        }
    }
}

#[async_trait]
impl LimitSource for StoredLimits {
    async fn effective(&self, key: &str, account: Id, db: &Db) -> Result<Option<u64>> {
        let declared = self.declared(key)?;
        let chain: Vec<String> = StoredAccounts
            .ancestry(account, db)
            .await?
            .iter()
            .map(ToString::to_string)
            .collect();
        let rows = db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                VALUES,
                [key.into(), chain.into()],
            ))
            .await?;
        let mut stored = Vec::with_capacity(rows.len());
        for row in rows {
            stored.push(row.try_get::<Value>("", "value")?);
        }
        Ok(resolve(declared, &stored))
    }

    async fn store(&self, key: &str, account: Id, value: Option<u64>, db: &Db) -> Result<()> {
        let declared = self.declared(key)?;
        if value.is_none() && !declared.unlimited {
            return Err(KeelError::internal("keel.error.internal")
                .param("limit", key)
                .param("reason", "the limit does not admit unlimited"));
        }
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            STORE,
            [
                account.to_string().into(),
                key.into(),
                serde_json::json!(value).into(),
            ],
        ))
        .await?;
        Ok(())
    }
}

fn resolve(declared: Declared, stored: &[Value]) -> Option<u64> {
    let tightest = stored.iter().filter_map(Value::as_u64).min();
    let unlimited = declared.unlimited && stored.iter().any(Value::is_null);
    match tightest {
        Some(max) => Some(max),
        None if unlimited => None,
        None => declared.default,
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct LimitAccount {
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    pub account: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct LimitSet {
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    pub account: Id,
    #[schemars(length(min = 1, max = 128))]
    pub key: String,
    pub value: Option<u64>,
    pub unlimited: Option<bool>,
    pub inherit: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
#[schemars(rename = "AccountLimits")]
struct Limits {
    account: Id,
    limits: Vec<LimitRow>,
}

#[derive(Serialize, JsonSchema)]
#[schemars(rename = "AccountLimit")]
struct LimitRow {
    key: String,
    unit: &'static str,
    own: Own,
    effective: Option<u64>,
    max: Option<u64>,
    unlimited: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(rename = "AccountLimitOwn")]
enum Own {
    Inherit,
    Value { value: u64 },
    Unlimited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Value(u64),
    Unlimited,
    Inherit,
}

struct Defined {
    key: String,
    unit: &'static str,
    declared: Declared,
}

struct Along {
    own: Option<Value>,
    above: Vec<Value>,
}

pub fn get() -> FunctionDef {
    function::<LimitAccount, Limits>(GET)
        .kind(Kind::Get)
        .access(Level::Reseller, MANAGE)
        .key(ACCOUNT)
        .owned::<account::Entity>()
        .handler(|call: Call<LimitAccount>| async move { read(&call).await })
}

pub fn set() -> FunctionDef {
    function::<LimitSet, LimitRow>(SET)
        .kind(Kind::Action)
        .access(Level::Reseller, MANAGE)
        .key(ACCOUNT)
        .owned::<account::Entity>()
        .handler(|call: Call<LimitSet>| async move { write(&call).await })
}

async fn read(call: &Call<LimitAccount>) -> Result<Limits> {
    let db = call.db();
    let target = below_caller(call, call.params().account).await?;
    let chain = chain_of(&target)?;
    let mut stored = stored_along(db, &chain, None).await?;
    let components = call.require::<dyn Components>()?;
    let mut limits = Vec::new();
    for defined in defined(call, GET)?
        .into_iter()
        .filter(|defined| components.shown(&defined.key))
    {
        let along = stored
            .remove(&defined.key)
            .unwrap_or_default()
            .split(&target.id);
        limits.push(row_of(call, &defined, &along)?);
    }
    Ok(Limits {
        account: call.params().account,
        limits,
    })
}

async fn write(call: &Call<LimitSet>) -> Result<LimitRow> {
    let params = call.params();
    let choice = choice_of(params)?;
    let defined = defined(call, SET)?
        .into_iter()
        .find(|defined| defined.key == params.key)
        .ok_or_else(|| {
            KeelError::validation(UNKNOWN)
                .field("key")
                .param("limit", params.key.as_str())
        })?;
    let tx = call.tx()?;
    let target = below_caller(call, params.account).await?;
    let target = hold(tx, &target).await?;
    if target.state == state_name(AccountState::Deleting) {
        return Err(KeelError::conflict(DELETING).param("id", target.id.as_str()));
    }
    let chain = chain_of(&target)?;
    let along = stored_along(tx, &chain, Some(&defined.key))
        .await?
        .remove(&defined.key)
        .unwrap_or_default()
        .split(&target.id);
    let ceiling = ceiling_of(call, &defined, &along)?;
    let refused = |field: &str, max: u64| {
        KeelError::validation(ABOVE_MAX)
            .field(field)
            .param("limit", defined.key.as_str())
            .param("max", max)
    };
    let stored = match choice {
        Choice::Value(value) => {
            if let Some(max) = ceiling.filter(|max| value > *max) {
                return Err(refused("value", max));
            }
            Some(json!(value))
        }
        Choice::Unlimited => {
            if !defined.declared.unlimited {
                return Err(KeelError::validation(NO_UNLIMITED)
                    .field("unlimited")
                    .param("limit", defined.key.as_str())
                    .param("max", json!(ceiling)));
            }
            if let Some(max) = ceiling {
                return Err(refused("unlimited", max));
            }
            Some(Value::Null)
        }
        Choice::Inherit => None,
    };
    let sql = match &stored {
        Some(value) => Statement::from_sql_and_values(
            DbBackend::Postgres,
            STORE,
            [
                target.id.as_str().into(),
                defined.key.as_str().into(),
                value.clone().into(),
            ],
        ),
        None => Statement::from_sql_and_values(
            DbBackend::Postgres,
            FORGET,
            [target.id.as_str().into(), defined.key.as_str().into()],
        ),
    };
    tx.execute(sql).await?;
    row_of(
        call,
        &defined,
        &Along {
            own: stored,
            above: along.above,
        },
    )
}

fn choice_of(params: &LimitSet) -> Result<Choice> {
    match (params.value, params.unlimited, params.inherit) {
        (Some(value), None, None) => Ok(Choice::Value(value)),
        (None, Some(true), None) => Ok(Choice::Unlimited),
        (None, None, Some(true)) => Ok(Choice::Inherit),
        _ => Err(KeelError::validation(CHOICE).field("value")),
    }
}

async fn below_caller<P>(call: &Call<P>, id: Id) -> Result<account::Model> {
    let target = accounts::load(call.db(), &id.to_string()).await?;
    if target.parent_id.is_none() {
        return Err(KeelError::conflict(ROOT_IMMUTABLE));
    }
    if target.id == call.principal().account_id.to_string() {
        return Err(KeelError::conflict(OWN_ACCOUNT).param("id", target.id.as_str()));
    }
    Ok(target)
}

async fn hold(tx: &Db, seen: &account::Model) -> Result<account::Model> {
    let above: Vec<String> = chain_of(seen)?.into_iter().skip(1).collect();
    tx.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        HOLD_ABOVE,
        [above.into()],
    ))
    .await?;
    let held = account::Entity::find_by_id(seen.id.as_str())
        .lock(LockType::NoKeyUpdate)
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.account_not_found"))?;
    if held.path != seen.path {
        return Err(KeelError::conflict(MOVED).param("id", held.id.as_str()));
    }
    Ok(held)
}

fn chain_of(target: &account::Model) -> Result<Vec<String>> {
    Ok(ancestry_of(&target.path)?
        .iter()
        .map(ToString::to_string)
        .collect())
}

#[derive(Default)]
struct Stored(Vec<(String, Value)>);

impl Stored {
    fn split(self, own: &str) -> Along {
        let mut along = Along {
            own: None,
            above: Vec::new(),
        };
        for (account, value) in self.0 {
            if account == own {
                along.own = Some(value);
            } else {
                along.above.push(value);
            }
        }
        along
    }
}

async fn stored_along(
    db: &Db,
    chain: &[String],
    key: Option<&str>,
) -> Result<BTreeMap<String, Stored>> {
    let statement = match key {
        Some(key) => Statement::from_sql_and_values(
            DbBackend::Postgres,
            ALONG_KEY,
            [chain.to_vec().into(), key.into()],
        ),
        None => Statement::from_sql_and_values(DbBackend::Postgres, ALONG, [chain.to_vec().into()]),
    };
    let mut stored: BTreeMap<String, Stored> = BTreeMap::new();
    for row in db.query_all(statement).await? {
        let account: String = row.try_get("", "account_id")?;
        let key: String = row.try_get("", "key")?;
        let value: Value = row.try_get("", "value")?;
        if !value.is_null() && value.as_u64().is_none() {
            return Err(KeelError::internal(STORED)
                .param("limit", key)
                .param("account", account));
        }
        stored.entry(key).or_default().0.push((account, value));
    }
    Ok(stored)
}

fn defined<P>(call: &Call<P>, function: &str) -> Result<Vec<Defined>> {
    let dispatcher = dispatcher(call, function)?;
    let mut defined = dispatcher
        .registry()
        .contributions()
        .of::<LimitDef>()
        .map(|def| {
            Ok(Defined {
                key: def.key().to_owned(),
                unit: unit_of(def)?,
                declared: Declared {
                    default: def.default_value(),
                    unlimited: def.allows_unlimited(),
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    defined.sort_by(|left, right| left.key.cmp(&right.key));
    Ok(defined)
}

fn unit_of(def: &LimitDef) -> Result<&'static str> {
    UNITS
        .into_iter()
        .find(|unit| {
            let mut probe = LimitDef::new(def.key(), *unit).unlimited(def.allows_unlimited());
            if let Some(value) = def.default_value() {
                probe = probe.default(value);
            }
            probe == *def
        })
        .map(Unit::as_str)
        .ok_or_else(|| KeelError::internal(UNIT_UNKNOWN).param("limit", def.key()))
}

fn ceiling_of<P>(call: &Call<P>, defined: &Defined, along: &Along) -> Result<Option<u64>> {
    Ok(if call.principal().level >= Level::Admin {
        along.above.iter().filter_map(Value::as_u64).min()
    } else {
        resolve(defined.declared, &along.above)
    })
}

fn row_of<P>(call: &Call<P>, defined: &Defined, along: &Along) -> Result<LimitRow> {
    let own = match &along.own {
        None => Own::Inherit,
        Some(Value::Null) => Own::Unlimited,
        Some(value) => Own::Value {
            value: value
                .as_u64()
                .ok_or_else(|| KeelError::internal(STORED).param("limit", defined.key.as_str()))?,
        },
    };
    let mut all = along.above.clone();
    all.extend(along.own.clone());
    let max = ceiling_of(call, defined, along)?;
    Ok(LimitRow {
        key: defined.key.clone(),
        unit: defined.unit,
        own,
        effective: resolve(defined.declared, &all),
        max,
        unlimited: defined.declared.unlimited && max.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const OPEN: Declared = Declared {
        default: Some(50),
        unlimited: true,
    };
    const CLOSED: Declared = Declared {
        default: Some(50),
        unlimited: false,
    };

    #[test]
    fn the_tightest_value_along_the_path_wins_and_the_default_stands_for_none() {
        assert_eq!(resolve(OPEN, &[]), Some(50));
        assert_eq!(resolve(OPEN, &[json!(100), json!(10)]), Some(10));
        assert_eq!(resolve(OPEN, &[json!(null), json!(7)]), Some(7));
        assert_eq!(resolve(OPEN, &[json!(null)]), None);
        assert_eq!(resolve(CLOSED, &[json!(null)]), Some(50));
        assert_eq!(resolve(CLOSED, &[json!("many")]), Some(50));
        let unlimited = Declared {
            default: None,
            unlimited: true,
        };
        assert_eq!(resolve(unlimited, &[]), None);
    }
}
