use keel_link::message::{AgentState, Beat, Hello, Refusal};
use keel_link::panel::Shown;
use keel_link::pki::Fingerprint;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::serde_json::Value;
use keel_sdk::{Db, KeelError, Result};

use super::api::{ERROR_STORED, NodeKind, NodeState};
use super::nodes::{affected, execute};
use super::sessions::{Loss, REPLACED, REVOKED, STOPPED};
use super::transaction;

const VERSION: &str = "version";
const SUPERSEDED: &str = "superseded";

const STANDING: &str = "SELECT held.node_id, node.state, node.approved_at IS NOT NULL AS approved, \
    node.removed_at IS NOT NULL AS removed, held.ended_as, held.ended_at IS NOT NULL AS ended, \
    held.not_after > $2 AND authority.state = 'current' AS valid \
    FROM cluster_certificate held \
    JOIN cluster_authority authority ON authority.id = held.authority_id \
    JOIN cluster_node node ON node.id = held.node_id \
    WHERE held.fingerprint = $1";
const UNLISTED: &str = "SELECT kind = 'local' AS local, \
    state = 'revoked' OR removed_at IS NOT NULL AS gone FROM cluster_node WHERE id = $1";
const LOCK: &str = "SELECT 1 FROM cluster_node WHERE id = $1 FOR UPDATE";
const KNOWN: &str = "INSERT INTO cluster_link (node_id) VALUES ($1) ON CONFLICT DO NOTHING";
const NUMBERS: &str =
    "SELECT session_issued, session_proven FROM cluster_link WHERE node_id = $1 FOR UPDATE";
const GREETED: &str = "UPDATE cluster_link SET session_issued = $2, run = $3, boot_id = $4, \
    revision = $5, service = $6, agent = COALESCE($7, agent), \
    facts_json = COALESCE($8, facts_json), agent_up = $9, addr = $10, clock_ms = $11 \
    WHERE node_id = $1";
const USED: &str = "UPDATE cluster_certificate SET used_at = COALESCE(used_at, $2) \
    WHERE fingerprint = $1 AND ended_as IS NULL AND ended_at IS NULL";
const LOST: &str = "UPDATE cluster_link SET lost_at = COALESCE(lost_at, $3), reason = $4, \
    agent_up = false WHERE node_id = $1 AND session_proven <= $2";
const LEFT: &str = "UPDATE cluster_link SET lost_at = COALESCE(seen_at, $1), reason = $2, \
    agent_up = false WHERE lost_at IS NULL AND session_issued > 0";

macro_rules! its_certificate {
    () => {
        "cluster_node node, cluster_certificate held, cluster_authority authority \
         WHERE link.node_id = $1 \
         AND node.id = link.node_id AND node.state = 'active' AND node.removed_at IS NULL \
         AND held.fingerprint = $3 AND held.node_id = link.node_id \
         AND held.ended_as IS NULL AND held.ended_at IS NULL AND held.not_after > $4 \
         AND authority.id = held.authority_id AND authority.state = 'current'"
    };
}

macro_rules! its_certificate_and_number {
    () => {
        concat!(its_certificate!(), " AND link.session_issued = $2")
    };
}

macro_rules! while_it_holds_its_certificate {
    ($set:literal) => {
        concat!(
            "UPDATE cluster_link link SET ",
            $set,
            " FROM ",
            its_certificate_and_number!()
        )
    };
}

macro_rules! frozen {
    () => {
        "(node.doubt IS NOT NULL OR EXISTS \
         (SELECT 1 FROM cluster_state WHERE replaced_by IS NOT NULL)) AS frozen"
    };
}

const BEAT: &str = concat!(
    while_it_holds_its_certificate!(
        "seen_at = $4, lost_at = NULL, reason = NULL, agent_up = $5, clock_ms = $6"
    ),
    " RETURNING ",
    frozen!()
);
const PROVEN: &str = concat!(
    while_it_holds_its_certificate!(
        "seen_at = $4, lost_at = NULL, reason = NULL, agent_up = $5, clock_ms = $6, \
         session_proven = $2, connected_at = $4"
    ),
    " RETURNING ",
    frozen!()
);
const ROUTE: &str = concat!(
    "SELECT node.kind, node.state, node.removed_at IS NOT NULL AS removed, ",
    frozen!(),
    ", (SELECT link.session_issued = $2 FROM cluster_link link, ",
    its_certificate!(),
    ") AS latest FROM cluster_node node WHERE node.id = $1"
);
const FACTS: &str = concat!(
    "WITH present AS (SELECT link.node_id, link.agent IS DISTINCT FROM $5 \
     OR (link.facts_json - 'uptimeMs') IS DISTINCT FROM ($6 - 'uptimeMs') AS differs \
     FROM cluster_link link, ",
    its_certificate_and_number!(),
    " FOR UPDATE OF link), told AS (UPDATE cluster_link link SET agent = $5, facts_json = $6 \
     FROM present WHERE link.node_id = present.node_id) SELECT differs FROM present"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Holds,
    Unlisted,
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Local,
    Link { is_frozen: bool },
    Over { reason: &'static str },
    Closed,
}

pub(super) struct Numbers {
    pub(super) issued: i64,
    pub(super) proven: i64,
}

pub(super) struct Carried<'a> {
    pub(super) node: &'a str,
    pub(super) number: i64,
    pub(super) fingerprint: Fingerprint,
}

pub(super) async fn standing(
    db: &Db,
    node: &str,
    fingerprint: Fingerprint,
    now: DateTime<Utc>,
) -> Result<Standing> {
    let asked = Statement::from_sql_and_values(
        DbBackend::Postgres,
        STANDING,
        [fingerprint.to_string().into(), now.into()],
    );
    let Some(found) = db.query_one(asked).await? else {
        return unlisted(db, node).await;
    };
    if found.try_get::<String>("", "node_id")? != node {
        return Ok(Standing::Refused(Refusal::Unknown));
    }
    let state: NodeState = found.try_get::<String>("", "state")?.parse()?;
    let is_returning = state == NodeState::Pending && found.try_get("", "approved")?;
    let ended_as: Option<String> = found.try_get("", "ended_as")?;
    let ended = ended_as.is_some() || found.try_get("", "ended")?;
    Ok(
        if state == NodeState::Revoked || found.try_get("", "removed")? {
            Standing::Refused(Refusal::Revoked)
        } else if ended_as.as_deref() == Some(SUPERSEDED) {
            Standing::Refused(Refusal::Superseded)
        } else if ended {
            Standing::Refused(Refusal::Revoked)
        } else if !found.try_get::<bool>("", "valid")? {
            Standing::Refused(Refusal::Unknown)
        } else if state == NodeState::Active || is_returning {
            Standing::Holds
        } else {
            Standing::Refused(Refusal::Waiting)
        },
    )
}

async fn unlisted(db: &Db, node: &str) -> Result<Standing> {
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, UNLISTED, [node.into()]);
    let Some(found) = db.query_one(asked).await? else {
        return Ok(Standing::Unlisted);
    };
    Ok(if found.try_get("", "local")? {
        Standing::Refused(Refusal::Unknown)
    } else if found.try_get("", "gone")? {
        Standing::Refused(Refusal::Revoked)
    } else {
        Standing::Unlisted
    })
}

pub(super) async fn lock(tx: &Db, node: &str) -> Result<()> {
    transaction(tx)?;
    execute(tx, LOCK, [node.into()]).await
}

pub(super) async fn numbers(tx: &Db, node: &str) -> Result<Numbers> {
    transaction(tx)?;
    execute(tx, KNOWN, [node.into()]).await?;
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, NUMBERS, [node.into()]);
    let row = tx
        .query_one(asked)
        .await?
        .ok_or_else(|| KeelError::internal(ERROR_STORED).param("value", node))?;
    Ok(Numbers {
        issued: row.try_get("", "session_issued")?,
        proven: row.try_get("", "session_proven")?,
    })
}

pub(super) async fn greeted(
    tx: &Db,
    shown: &Shown,
    hello: &Hello,
    number: i64,
    now: DateTime<Utc>,
) -> Result<()> {
    transaction(tx)?;
    execute(
        tx,
        GREETED,
        [
            shown.node.as_str().into(),
            number.into(),
            hello.run.as_str().into(),
            hello.boot.as_str().into(),
            i32::try_from(hello.revision).unwrap_or(i32::MAX).into(),
            hello.service.as_str().into(),
            hello.agent.as_ref().and_then(version).into(),
            hello.agent.clone().into(),
            hello.agent.is_some().into(),
            shown.address.to_canonical().to_string().into(),
            apart(hello.time, now).into(),
        ],
    )
    .await
}

pub(super) async fn proven(
    tx: &Db,
    carried: &Carried<'_>,
    beat: &Beat,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    transaction(tx)?;
    let used = [carried.fingerprint.to_string().into(), now.into()];
    if affected(tx, USED, used).await? == 0 {
        return Ok(None);
    }
    beats(tx, PROVEN, carried, beat, now).await
}

pub(super) async fn beaten(
    db: &Db,
    carried: &Carried<'_>,
    beat: &Beat,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    beats(db, BEAT, carried, beat, now).await
}

async fn beats(
    db: &Db,
    sql: &str,
    carried: &Carried<'_>,
    beat: &Beat,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    let values = [
        carried.node.into(),
        carried.number.into(),
        carried.fingerprint.to_string().into(),
        now.into(),
        is_up(beat).into(),
        apart(beat.time, now).into(),
    ];
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, sql, values);
    let recorded = db.query_one(asked).await?;
    Ok(recorded.map(|row| row.try_get("", "frozen")).transpose()?)
}

pub(super) async fn way(
    db: &Db,
    node: &str,
    session: Option<&Carried<'_>>,
    now: DateTime<Utc>,
) -> Result<Option<Way>> {
    let values = [
        node.into(),
        session.map(|carried| carried.number).into(),
        session
            .map(|carried| carried.fingerprint.to_string())
            .into(),
        now.into(),
    ];
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, ROUTE, values);
    let Some(row) = db.query_one(asked).await? else {
        return Ok(None);
    };
    let state: NodeState = row.try_get::<String>("", "state")?.parse()?;
    if row.try_get("", "removed")? || state != NodeState::Active {
        return Ok(Some(Way::Closed));
    }
    Ok(Some(match row.try_get::<String>("", "kind")?.parse()? {
        NodeKind::Local => Way::Local,
        NodeKind::Remote => match row.try_get::<Option<bool>>("", "latest")? {
            Some(true) => Way::Link {
                is_frozen: row.try_get("", "frozen")?,
            },
            Some(false) => Way::Over { reason: REPLACED },
            None => Way::Over { reason: REVOKED },
        },
    }))
}

pub(super) async fn told(
    db: &Db,
    carried: &Carried<'_>,
    facts: Value,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    let values = [
        carried.node.into(),
        carried.number.into(),
        carried.fingerprint.to_string().into(),
        now.into(),
        version(&facts).into(),
        facts.into(),
    ];
    let asked = Statement::from_sql_and_values(DbBackend::Postgres, FACTS, values);
    let present = db.query_one(asked).await?;
    Ok(present.map(|row| row.try_get("", "differs")).transpose()?)
}

pub(super) async fn lost(db: &Db, loss: &Loss) -> Result<()> {
    execute(
        db,
        LOST,
        [
            loss.node.as_str().into(),
            loss.number.into(),
            loss.at.into(),
            loss.reason.as_str().into(),
        ],
    )
    .await
}

pub(super) async fn left(db: &Db, now: DateTime<Utc>) -> Result<()> {
    execute(db, LEFT, [now.into(), STOPPED.into()]).await
}

pub(super) fn is_up(beat: &Beat) -> bool {
    beat.agent == AgentState::Up
}

fn version(facts: &Value) -> Option<String> {
    facts.get(VERSION)?.as_str().map(str::to_owned)
}

fn apart(time: i64, now: DateTime<Utc>) -> i64 {
    time.saturating_sub(now.timestamp_millis())
}
