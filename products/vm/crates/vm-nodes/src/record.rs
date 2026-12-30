use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ConnectionTrait, DbBackend, EntityTrait, QuerySelect, Set, Statement,
};
use keel::sdk::serde_json;

use crate::answer::{Answer, MAX_DETAIL, UNREADABLE, clean};
use crate::api::{CLOSED_PERCENT, RETURN_PERCENT, WARNING_PERCENT};
use crate::node::{self, STATE_ONLINE, STATE_UNREACHABLE};

pub(crate) const OBSERVE: &str = "vm.node.observe";
pub(crate) const SUBJECT: &str = "vm.node";
pub(crate) const MISSES: i32 = 3;

const ONLINE: &str = "vm.node.online";
const UNREACHABLE: &str = "vm.node.unreachable";
const UNSTAMPED: &str = "vm.node.error.unstamped";
const MAX_KEY: usize = 128;

const ASK: &str = "UPDATE vm_node SET asked = asked + 1 WHERE id = $1 RETURNING asked";
const STAMP: &str = "WITH node AS ( \
         UPDATE vm_node SET answered = $2, failures = 0, error = NULL, error_detail = NULL, \
             measured = $3, seen_at = $4 \
         WHERE id = $1 AND answered < $2 AND state = 'online' \
             AND boot_id IS NOT DISTINCT FROM $5 AND probe = $6 \
         RETURNING id, cluster_id \
     ), remembered AS ( \
         INSERT INTO vm_node_storage_prepared (node_id, name) \
         SELECT node.id, room.key FROM node \
         JOIN jsonb_each($3 -> 'storages') room ON (room.value ->> 'prepared')::boolean \
         ON CONFLICT DO NOTHING \
     ), offered AS ( \
         SELECT storage.id AS storage_id, node.id AS node_id, \
             (room.value ->> 'totalMib')::bigint AS total_mib, \
             (room.value ->> 'freeMib')::bigint AS free_mib, \
             (room.value ->> 'clones')::boolean AS clones, \
             (room.value ->> 'prepared')::boolean AS prepared \
         FROM node \
         JOIN vm_node_storage storage ON storage.cluster_id = node.cluster_id \
         JOIN jsonb_each($3 -> 'storages') room ON room.key = storage.name \
         ORDER BY storage.id \
         FOR KEY SHARE OF storage \
     ), kept AS ( \
         INSERT INTO vm_node_storage_state AS known \
             (storage_id, node_id, total_mib, free_mib, clones, prepared, low, filled, seen_at) \
         SELECT storage_id, node_id, total_mib, free_mib, clones, prepared, \
             (total_mib - free_mib)::numeric * 100 >= total_mib::numeric * $7, \
             (total_mib - free_mib)::numeric * 100 >= total_mib::numeric * $8, $4 \
         FROM offered \
         ON CONFLICT (storage_id, node_id) DO UPDATE SET total_mib = excluded.total_mib, \
             free_mib = excluded.free_mib, clones = excluded.clones, prepared = excluded.prepared, \
             seen_at = excluded.seen_at, \
             error = CASE WHEN excluded.prepared THEN NULL ELSE known.error END, \
             error_detail = CASE WHEN excluded.prepared THEN NULL ELSE known.error_detail END, \
             low = excluded.low OR (known.low AND (excluded.total_mib - excluded.free_mib)::numeric * 100 \
                 >= excluded.total_mib::numeric * ($7 - $9)), \
             filled = excluded.filled OR (known.filled AND (excluded.total_mib - excluded.free_mib)::numeric * 100 \
                 >= excluded.total_mib::numeric * ($8 - $9)) \
     ) SELECT id FROM node";
const MISS: &str = "UPDATE vm_node SET answered = $2, failures = failures + 1, error = $3, error_detail = $4 \
     WHERE id = $1 AND answered < $2 AND (state = 'unreachable' OR failures + 1 < $5)";
const WITHDRAW: &str = "DELETE FROM vm_node_storage_state state USING vm_node_storage storage \
     WHERE state.node_id = $1 AND storage.id = state.storage_id AND $2 -> 'storages' -> storage.name IS NULL";

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Observation {
    pub node: Id,
    pub ticket: i64,
    pub at: DateTime<Utc>,
    pub answer: Option<Answer>,
    pub miss: Option<Miss>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Miss {
    pub error: String,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) enum Verdict {
    Kept,
    Late,
    Gone,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Observed {
    pub verdict: Verdict,
}

impl Miss {
    pub fn of(error: &KeelError) -> Self {
        let key = error.key();
        let named = key.len() <= MAX_KEY
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
        Self {
            error: if named { key } else { UNREADABLE }.to_owned(),
            detail: error
                .params()
                .get("detail")
                .and_then(Value::as_str)
                .map(|detail| clean(detail, MAX_DETAIL)),
        }
    }
}

pub(crate) async fn ask(db: &Db, node: &Id) -> Result<Option<i64>> {
    let asked = db
        .query_one(statement(ASK, vec![node.to_string().into()]))
        .await?;
    Ok(asked.map(|row| row.try_get("", "asked")).transpose()?)
}

pub(crate) async fn stamp(
    db: &Db,
    node: &Id,
    ticket: i64,
    at: DateTime<Utc>,
    answer: &Answer,
) -> Result<bool> {
    let stamped = db
        .query_one(statement(
            STAMP,
            vec![
                node.to_string().into(),
                ticket.into(),
                serde_json::to_value(&answer.measured)?.into(),
                at.into(),
                answer.boot_id.clone().into(),
                serde_json::to_value(&answer.facts)?.into(),
                WARNING_PERCENT.into(),
                CLOSED_PERCENT.into(),
                RETURN_PERCENT.into(),
            ],
        ))
        .await?;
    Ok(stamped.is_some())
}

pub(crate) async fn miss(db: &Db, node: &Id, ticket: i64, miss: &Miss) -> Result<bool> {
    let missed = db
        .execute(statement(
            MISS,
            vec![
                node.to_string().into(),
                ticket.into(),
                miss.error.clone().into(),
                miss.detail.clone().into(),
                MISSES.into(),
            ],
        ))
        .await?;
    Ok(missed.rows_affected() > 0)
}

pub(crate) fn observe() -> FunctionDef {
    function::<Observation, Observed>(OBSERVE)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("node")
        .handler(|call: Call<Observation>| async move {
            let verdict = observed(&call).await?;
            Ok(Observed { verdict })
        })
}

async fn observed(call: &Call<Observation>) -> Result<Verdict> {
    let seen = call.params();
    let tx = call.tx()?;
    let Some(known) = node::Entity::find_by_id(seen.node.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
    else {
        return Ok(Verdict::Gone);
    };
    if known.answered >= seen.ticket {
        return Ok(Verdict::Late);
    }
    match (&seen.answer, &seen.miss) {
        (Some(answer), None) => heard(call, tx, &known, answer).await,
        (None, Some(miss)) => missed(call, tx, &known, miss).await,
        _ => Err(KeelError::internal(UNREADABLE).param("detail", "neither an answer nor a miss")),
    }
}

async fn heard(
    call: &Call<Observation>,
    tx: &Db,
    known: &node::Model,
    answer: &Answer,
) -> Result<Verdict> {
    let seen = call.params();
    node::ActiveModel {
        id: Set(known.id.clone()),
        state: Set(STATE_ONLINE.to_owned()),
        boot_id: Set(answer.boot_id.clone()),
        probe: Set(Some(serde_json::to_value(&answer.facts)?)),
        updated_at: Set(seen.at),
        ..Default::default()
    }
    .update(tx)
    .await?;
    if !stamp(tx, &seen.node, seen.ticket, seen.at, answer).await? {
        return Err(KeelError::internal(UNSTAMPED).param("id", known.id.as_str()));
    }
    let measured = serde_json::to_value(&answer.measured)?;
    tx.execute(statement(
        WITHDRAW,
        vec![known.id.clone().into(), measured.into()],
    ))
    .await?;
    if known.state != STATE_ONLINE {
        announce(call, ONLINE, known, None)?;
    }
    Ok(Verdict::Kept)
}

async fn missed(
    call: &Call<Observation>,
    tx: &Db,
    known: &node::Model,
    miss: &Miss,
) -> Result<Verdict> {
    let seen = call.params();
    let failures = known.failures.saturating_add(1);
    let state = if failures >= MISSES {
        STATE_UNREACHABLE
    } else {
        known.state.as_str()
    };
    node::ActiveModel {
        id: Set(known.id.clone()),
        state: Set(state.to_owned()),
        answered: Set(seen.ticket),
        failures: Set(failures),
        error: Set(Some(miss.error.clone())),
        error_detail: Set(miss.detail.clone()),
        updated_at: Set(seen.at),
        ..Default::default()
    }
    .update(tx)
    .await?;
    if state != known.state {
        announce(call, UNREACHABLE, known, Some(&miss.error))?;
    }
    Ok(Verdict::Kept)
}

fn announce(
    call: &Call<Observation>,
    kind: &str,
    node: &node::Model,
    error: Option<&str>,
) -> Result<()> {
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id: call.params().node,
            account_id: None,
        },
        &json!({ "id": node.id, "name": node.name, "error": error }),
    )
}

fn statement(sql: &str, values: Vec<keel::sdk::sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}
