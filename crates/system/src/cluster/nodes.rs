use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use keel_link::pki::PublicKey;
use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, Set, SqlErr, Statement, Value,
};
use keel_sdk::{Clock, Db, Id, KeelError, NodeHold, Result};
use tokio::sync::watch;

use super::api::{
    ClusterNode, ClusterNodes, Doubt, ERROR_NAME, ERROR_REPLACED, ERROR_STORED, ERROR_UNKNOWN,
    NodeKind, NodeLink, NodeState,
};
use super::authority::{Authorities, Current, ERROR_AUTHORITY, broken};
use super::entity::{certificate, link, node};
use super::sessions::{Presence, REVOKED, Sessions};
use super::{ERROR_NOT_STARTED, admission, restore, transaction};

pub const ERROR_LOCAL: &str = "cluster.node.error.local";
pub const ERROR_COPIED: &str = "cluster.node.error.copied";
pub const ERROR_KEY: &str = "cluster.node.error.key";

const LOCAL: &str = "INSERT INTO cluster_node (id, name, kind, state, created_at, approved_at) \
    VALUES ($1, $2, 'local', 'active', $3, $3) ON CONFLICT DO NOTHING";
const APPROVE: &str = "UPDATE cluster_node SET state = 'active', approved_at = $2, \
    approved_by = $3, revoked_at = NULL, revoked_by = NULL, doubt = NULL, doubt_at = NULL \
    WHERE id = $1";
const REVOKE: &str = "UPDATE cluster_node SET state = 'revoked', revoked_at = $2, \
    revoked_by = $3 WHERE id = $1 AND state <> 'revoked'";
const REMOVE: &str = "UPDATE cluster_node SET removed_at = $2, removed_as = 'revoked' \
    WHERE id = $1 AND removed_at IS NULL";
const DOUBT: &str = "UPDATE cluster_node SET doubt = $2, doubt_at = $3 \
    WHERE id = $1 AND kind = 'remote' AND removed_at IS NULL \
    AND doubt IS DISTINCT FROM 'copied' AND doubt IS DISTINCT FROM $2";
const CONFIRM: &str = "UPDATE cluster_node SET doubt = NULL, doubt_at = NULL WHERE id = $1";
const RENAME: &str = "UPDATE cluster_node SET name = $2 WHERE id = $1";
const END: &str = "UPDATE cluster_certificate SET ended_as = 'revoked', \
    ended_at = COALESCE(ended_at, $2) WHERE node_id = $1 \
    AND fingerprint IS DISTINCT FROM $3 AND ended_as IS DISTINCT FROM 'revoked'";
const END_ALL: &str = "UPDATE cluster_certificate SET ended_as = 'revoked', \
    ended_at = COALESCE(ended_at, $1) WHERE ended_as IS DISTINCT FROM 'revoked'";
const UNPROVEN: &str = "UPDATE cluster_link SET session_proven = 0 WHERE node_id = $1";

struct Started {
    clock: Arc<dyn Clock>,
    at: DateTime<Utc>,
    products: BTreeSet<String>,
    holds: Vec<NodeHold>,
}

#[derive(Default)]
pub struct Registry {
    started: OnceLock<Started>,
    sessions: Arc<Sessions>,
    decisions: AtomicU64,
    changes: watch::Sender<u64>,
}

impl Registry {
    pub(super) fn attach(
        &self,
        clock: Arc<dyn Clock>,
        products: BTreeSet<String>,
        holds: Vec<NodeHold>,
    ) {
        let started = Started {
            at: clock.now(),
            clock,
            products,
            holds,
        };
        if self.started.set(started).is_err() {
            tracing::warn!("the cluster module was started twice; the first start stands");
        }
    }

    pub(super) fn products(&self) -> Result<&BTreeSet<String>> {
        Ok(&self.started()?.products)
    }

    pub(super) fn holds(&self) -> Result<&[NodeHold]> {
        Ok(&self.started()?.holds)
    }

    pub(super) fn dismiss(&self, node: &Id) {
        if let Some(live) = self.sessions.of(&node.to_string()) {
            live.session.close(REVOKED);
        }
    }

    fn started(&self) -> Result<&Started> {
        self.started
            .get()
            .ok_or_else(|| KeelError::internal(ERROR_NOT_STARTED))
    }

    pub(super) fn started_at(&self) -> Result<DateTime<Utc>> {
        Ok(self.started()?.at)
    }

    pub(super) fn now(&self) -> Result<DateTime<Utc>> {
        Ok(self.started()?.clock.now())
    }

    pub(super) fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
    }

    pub(super) fn decisions(&self) -> u64 {
        self.decisions.load(Ordering::SeqCst)
    }

    pub fn changed(&self) {
        self.decisions.fetch_add(1, Ordering::SeqCst);
        self.linked();
    }

    pub(super) fn linked(&self) {
        self.changes.send_modify(|count| *count += 1);
    }

    fn joined(&self, row: node::Model, link: Option<link::Model>) -> Result<ClusterNode> {
        let presence = self.sessions.presence(&row.id);
        Ok(ClusterNode {
            link: link.map(|link| NodeLink {
                connected: matches!(presence, Presence::Here { .. }),
                agent_up: matches!(presence, Presence::Here { agent_up: true }),
                run: link.run,
                boot_id: link.boot_id,
                agent: link.agent,
                seen_at: link.seen_at,
                lost_at: link.lost_at,
                reason: link.reason,
            }),
            ..shown(row)?
        })
    }
}

#[async_trait]
impl ClusterNodes for Registry {
    async fn list(&self, db: &Db) -> Result<Vec<ClusterNode>> {
        let nodes = node::Entity::find()
            .order_by_asc(node::Column::CreatedAt)
            .order_by_asc(node::Column::Id)
            .all(db)
            .await?;
        let links = link::Entity::find().all(db).await?.into_iter();
        let mut links: HashMap<_, _> = links.map(|link| (link.node_id.clone(), link)).collect();
        nodes
            .into_iter()
            .map(|row| {
                let link = links.remove(&row.id);
                self.joined(row, link)
            })
            .collect()
    }

    async fn node(&self, db: &Db, id: &Id) -> Result<Option<ClusterNode>> {
        let Some(row) = node::Entity::find_by_id(id.to_string()).one(db).await? else {
            return Ok(None);
        };
        let link = link::Entity::find_by_id(&row.id).one(db).await?;
        self.joined(row, link).map(Some)
    }

    async fn usable(&self, tx: &Db, id: &Id) -> Result<ClusterNode> {
        transaction(tx)?;
        let replaced = restore::replaced_by(tx, LockType::Share).await?.is_some();
        let row = node::Entity::find_by_id(id.to_string())
            .lock_shared()
            .one(tx)
            .await?
            .ok_or_else(|| KeelError::not_found(ERROR_UNKNOWN))?;
        let link = link::Entity::find_by_id(&row.id).one(tx).await?;
        let node = self.joined(row, link)?;
        match node.refusal() {
            Some(refusal) => Err(refusal),
            None if replaced && node.kind == NodeKind::Remote => {
                Err(KeelError::conflict(ERROR_REPLACED))
            }
            None => Ok(node),
        }
    }

    async fn local(&self, tx: &Db, name: &str) -> Result<Id> {
        if let Some(id) = local(tx).await? {
            return Ok(id);
        }
        let now = self.started()?.clock.now();
        restore::begin(tx, now).await?;
        execute(
            tx,
            LOCAL,
            [Id::generate().to_string().into(), name.into(), now.into()],
        )
        .await?;
        local(tx).await?.ok_or_else(|| used(name))
    }

    async fn restored_at(&self, db: &Db) -> Result<Option<DateTime<Utc>>> {
        restore::restored_at(db).await
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

pub async fn create(tx: &Db, name: &str, by: &Id, now: DateTime<Utc>) -> Result<Id> {
    transaction(tx)?;
    let id = Id::generate();
    node::ActiveModel {
        id: Set(id.to_string()),
        name: Set(name.to_owned()),
        kind: Set(NodeKind::Remote.as_str().to_owned()),
        state: Set(NodeState::Invited.as_str().to_owned()),
        created_at: Set(now),
        created_by: Set(Some(by.to_string())),
        ..Default::default()
    }
    .insert(tx)
    .await
    .map_err(|error| taken(error, used(name)))?;
    Ok(id)
}

pub async fn rename(tx: &Db, id: &Id, name: &str) -> Result<()> {
    living(tx, id).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        RENAME,
        [id.to_string().into(), name.into()],
    ))
    .await
    .map_err(|error| taken(error, used(name)))?;
    Ok(())
}

pub async fn approve(
    tx: &Db,
    authorities: &Authorities,
    id: &Id,
    key: &PublicKey,
    by: &Id,
    now: DateTime<Utc>,
) -> Result<certificate::Model> {
    let current = authorities
        .current(tx, now)
        .await?
        .ok_or_else(|| KeelError::conflict(ERROR_AUTHORITY))?;
    held(tx, id).await?;
    let issued = issue(tx, &current, id, key, now).await?;
    end(tx, id, Some(&issued.fingerprint), now).await?;
    execute(tx, UNPROVEN, [id.to_string().into()]).await?;
    execute(
        tx,
        APPROVE,
        [id.to_string().into(), now.into(), by.to_string().into()],
    )
    .await?;
    Ok(issued)
}

pub(super) async fn is_spent(tx: &Db, id: &Id, fingerprint: &str) -> Result<bool> {
    let known = certificate::Entity::find_by_id(fingerprint).one(tx).await?;
    Ok(known.is_some_and(|known| {
        known.node_id != id.to_string()
            || known.used_at.is_some()
            || known.ended_as.is_some()
            || known.ended_at.is_some()
    }))
}

pub async fn issue(
    tx: &Db,
    current: &Current,
    id: &Id,
    key: &PublicKey,
    now: DateTime<Utc>,
) -> Result<certificate::Model> {
    transaction(tx)?;
    let fingerprint = key.fingerprint().to_string();
    if let Some(known) = certificate::Entity::find_by_id(&fingerprint)
        .one(tx)
        .await?
    {
        let holds = known.node_id == id.to_string()
            && known.authority_id == current.id
            && known.used_at.is_none()
            && known.ended_as.is_none()
            && known.ended_at.is_none()
            && known.not_after > now;
        return if holds {
            Ok(known)
        } else {
            Err(KeelError::conflict(ERROR_KEY))
        };
    }
    let issued = current
        .authority
        .node(&id.to_string(), key, now.into())
        .map_err(broken)?;
    certificate::ActiveModel {
        fingerprint: Set(fingerprint),
        node_id: Set(id.to_string()),
        authority_id: Set(current.id.clone()),
        certificate: Set(issued.certificate),
        not_after: Set(issued.not_after.into()),
        issued_at: Set(now),
        ..Default::default()
    }
    .insert(tx)
    .await
    .map_err(|error| taken(error, KeelError::conflict(ERROR_KEY)))
}

pub async fn revoke(tx: &Db, id: &Id, by: &Id, now: DateTime<Utc>) -> Result<()> {
    held(tx, id).await?;
    admission::close(tx, id, by, now).await?;
    execute(
        tx,
        REVOKE,
        [id.to_string().into(), now.into(), by.to_string().into()],
    )
    .await?;
    end(tx, id, None, now).await
}

pub async fn remove(tx: &Db, id: &Id, by: &Id, now: DateTime<Utc>) -> Result<()> {
    revoke(tx, id, by, now).await?;
    execute(tx, REMOVE, [id.to_string().into(), now.into()]).await
}

pub async fn replace(
    tx: &Db,
    authorities: &Authorities,
    by: &Id,
    now: DateTime<Utc>,
) -> Result<Current> {
    transaction(tx)?;
    let current = authorities.replace(tx, now).await?;
    node::Entity::find()
        .filter(node::Column::RemovedAt.is_null())
        .order_by_asc(node::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    admission::close_all(tx, by, now).await?;
    execute(tx, END_ALL, [now.into()]).await?;
    Ok(current)
}

pub(super) async fn doubt(tx: &Db, id: &str, doubt: Doubt, now: DateTime<Utc>) -> Result<bool> {
    transaction(tx)?;
    let values = [id.into(), doubt.as_str().into(), now.into()];
    let doubted = affected(tx, DOUBT, values).await? > 0;
    if doubted {
        tracing::warn!(
            node = id,
            doubt = doubt.as_str(),
            "a node is in doubt; it answers reads alone until an administrator decides"
        );
    }
    Ok(doubted)
}

pub async fn confirm(tx: &Db, id: &Id) -> Result<()> {
    match held(tx, id).await?.doubt {
        Some(Doubt::Copied) => Err(KeelError::conflict(ERROR_COPIED)),
        Some(Doubt::Restored) => execute(tx, CONFIRM, [id.to_string().into()]).await,
        None => Ok(()),
    }
}

pub async fn held(tx: &Db, id: &Id) -> Result<ClusterNode> {
    let node = living(tx, id).await?;
    match node.kind {
        NodeKind::Remote => Ok(node),
        NodeKind::Local => Err(KeelError::conflict(ERROR_LOCAL)),
    }
}

async fn living(tx: &Db, id: &Id) -> Result<ClusterNode> {
    transaction(tx)?;
    node::Entity::find_by_id(id.to_string())
        .filter(node::Column::RemovedAt.is_null())
        .lock_exclusive()
        .one(tx)
        .await?
        .map(shown)
        .transpose()?
        .ok_or_else(|| KeelError::not_found(ERROR_UNKNOWN))
}

async fn end(tx: &Db, id: &Id, except: Option<&str>, now: DateTime<Utc>) -> Result<()> {
    execute(
        tx,
        END,
        [
            id.to_string().into(),
            now.into(),
            except.map(str::to_owned).into(),
        ],
    )
    .await
}

pub(super) async fn execute<const N: usize>(db: &Db, sql: &str, values: [Value; N]) -> Result<()> {
    affected(db, sql, values).await?;
    Ok(())
}

pub(super) async fn affected<const N: usize>(
    db: &Db,
    sql: &str,
    values: [Value; N],
) -> Result<u64> {
    Ok(db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?
        .rows_affected())
}

async fn local(db: &Db) -> Result<Option<Id>> {
    node::Entity::find()
        .filter(node::Column::Kind.eq(NodeKind::Local.as_str()))
        .filter(node::Column::RemovedAt.is_null())
        .one(db)
        .await?
        .map(|row| parsed(&row.id))
        .transpose()
}

fn shown(row: node::Model) -> Result<ClusterNode> {
    Ok(ClusterNode {
        id: parsed(&row.id)?,
        kind: row.kind.parse()?,
        state: row.state.parse()?,
        mode: row.mode.parse()?,
        doubt: row.doubt.as_deref().map(str::parse).transpose()?,
        removed: row.removed_at.is_some(),
        link: None,
        name: row.name,
    })
}

pub(super) fn parsed(id: &str) -> Result<Id> {
    id.parse()
        .map_err(|_| KeelError::internal(ERROR_STORED).param("value", id))
}

fn used(name: &str) -> KeelError {
    KeelError::conflict(ERROR_NAME).param("name", name)
}

fn taken(error: DbErr, refusal: KeelError) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => refusal.source(error),
        _ => error.into(),
    }
}
