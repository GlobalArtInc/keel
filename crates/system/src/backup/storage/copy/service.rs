use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::{Expr, LockType, PgFunc, SimpleExpr};
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Set,
};
use keel_sdk::system::{Installation, SecretCipher, TaskRunner, TaskSpec};

use super::entity::{ActiveModel, Column, Entity, Model};
use super::fetch::{Fetched, fetched};
use super::open::Opened;
use super::pass::due_now;
use super::read::{Held, locked};
use super::room::Plan;
use super::{CLEAN, DELETING, ERROR, QUEUED, SEND, SENDING, STORED};
use crate::backup::storage::reason::parted;
use crate::backup::storage::shelf::{HeldCopies, Shelf};
use crate::backup::storage::uses::StorageUse;
use crate::backup::storage::{WORKS, entity as storage, missing};
use crate::cron::api::owner;
use crate::tasks::api::waiting;

const DIGEST: usize = 64;
const ERROR_PARCEL: &str = "backup.copy.error.parcel";
pub(super) const ERROR_ROW: &str = "backup.copy.error.row";
const ERROR_EXISTS: &str = "backup.copy.error.exists";
const AGAIN: &str = "again";
const SWEEP: &str = "sweep";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CopyKind {
    Site,
    Database,
    Panel,
}

impl CopyKind {
    pub const ALL: [Self; 3] = [Self::Site, Self::Database, Self::Panel];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Site => "site",
            Self::Database => "database",
            Self::Panel => "panel",
        }
    }

    pub(super) fn of(row: &Model) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == row.kind)
            .ok_or_else(|| unread(row, "kind"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CopyState {
    Queued,
    Sending,
    Stored,
    Error,
    Deleting,
}

impl CopyState {
    pub const ALL: [Self; 5] = [
        Self::Queued,
        Self::Sending,
        Self::Stored,
        Self::Error,
        Self::Deleting,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => QUEUED,
            Self::Sending => SENDING,
            Self::Stored => STORED,
            Self::Error => ERROR,
            Self::Deleting => DELETING,
        }
    }

    fn of(row: &Model) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == row.state)
            .ok_or_else(|| unread(row, "state"))
    }
}

#[derive(Clone, Debug)]
pub struct Parcel {
    pub kind: CopyKind,
    pub source: String,
    pub source_id: String,
    pub account_id: Option<Id>,
    pub label: String,
    pub path: PathBuf,
    pub size: u64,
    pub digest: String,
    pub details: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyFault {
    pub key: String,
    pub params: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyView {
    pub id: Id,
    pub source_id: String,
    pub storage_id: String,
    pub state: CopyState,
    pub error: Option<CopyFault>,
    pub bytes: u64,
    pub next_at: DateTime<Utc>,
    pub stored_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait Copies: Send + Sync {
    async fn queue(&self, tx: &Db, storage: &str, parcel: Parcel) -> Result<Id>;

    async fn of(&self, db: &Db, source: &str, ids: &[String]) -> Result<Vec<CopyView>>;

    async fn locked(&self, db: &Db, ids: &[Id]) -> Result<BTreeSet<Id>>;

    async fn hurry(&self, tx: &Db, source: &str, ids: &[String]) -> Result<usize>;

    async fn forget(&self, tx: &Db, source: &str, ids: &[String]) -> Result<()>;

    async fn release(
        &self,
        tx: &Db,
        source: &str,
        ids: &[String],
        until: DateTime<Utc>,
    ) -> Result<()>;

    async fn fetch(
        &self,
        db: &Db,
        id: Id,
        into: &Path,
        stopped: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Fetched>;

    async fn open(&self, db: &Db, id: Id) -> Result<Opened>;
}

pub(super) struct Parts {
    runner: Arc<dyn TaskRunner>,
    pub clock: Arc<dyn Clock>,
    pub cipher: Arc<dyn SecretCipher>,
    pub instance: Option<Id>,
    pub uses: Vec<StorageUse>,
    pub shelves: Vec<Shelf>,
}

#[derive(Default)]
pub(super) struct Ledger {
    parts: OnceLock<Parts>,
    live: Mutex<BTreeMap<String, String>>,
}

pub(super) struct Turn<'a> {
    ledger: &'a Ledger,
    copy: String,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.ledger.live().remove(&self.copy);
    }
}

pub(super) fn filled(ctx: &Context) -> Result<()> {
    let mut shelves = ctx
        .contributions::<HeldCopies>()
        .map(|held| held.shelf(ctx))
        .collect::<Result<Vec<_>>>()?;
    shelves.sort_by(|left, right| left.name.cmp(&right.name));
    let parts = Parts {
        runner: ctx.require::<dyn TaskRunner>()?,
        clock: ctx.require::<dyn Clock>()?,
        cipher: ctx.require::<dyn SecretCipher>()?,
        instance: ctx.require::<Installation>()?.instance,
        uses: ctx.contributions::<StorageUse>().cloned().collect(),
        shelves,
    };
    ctx.require::<Ledger>()?
        .parts
        .set(parts)
        .map_err(|_| KeelError::internal("keel.error.internal"))
}

impl Ledger {
    pub(super) fn parts(&self) -> Result<&Parts> {
        self.parts
            .get()
            .ok_or_else(|| KeelError::unavailable("keel.error.unavailable"))
    }

    fn live(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn begin(&self, copy: &str, storage: &str) -> Turn<'_> {
        self.live().insert(copy.to_owned(), storage.to_owned());
        Turn {
            ledger: self,
            copy: copy.to_owned(),
        }
    }

    pub(super) fn is_live(&self, copy: &str) -> bool {
        self.live().contains_key(copy)
    }

    pub(super) fn is_busy(&self, storage: &str) -> bool {
        self.live().values().any(|busy| busy == storage)
    }

    pub(super) async fn send(&self, tx: &Db, storage: &str, again: bool) -> Result<()> {
        self.ask(tx, SEND, storage, (AGAIN, again)).await
    }

    pub(super) async fn clean(&self, tx: &Db, storage: &str, sweep: bool) -> Result<()> {
        self.ask(tx, CLEAN, storage, (SWEEP, sweep)).await
    }

    async fn ask(
        &self,
        tx: &Db,
        function: &str,
        storage: &str,
        (more, is_more): (&str, bool),
    ) -> Result<()> {
        let class = match function {
            SEND => format!("backup.copy.{storage}"),
            _ => format!("{function}.{storage}"),
        };
        let is_asked = waiting(tx, &class, function)
            .await?
            .iter()
            .any(|params| !is_more || params[more] == json!(true));
        if is_asked {
            return Ok(());
        }
        let spec = TaskSpec {
            function: function.to_owned(),
            params: json!({ "storage": storage, more: is_more }),
            principal: owner(),
            class,
            sequence: Vec::new(),
            resumable: false,
            request_id: None,
        };
        self.parts()?.runner.enqueue(tx, spec).await.map(drop)
    }
}

#[async_trait]
impl Copies for Ledger {
    async fn queue(&self, tx: &Db, storage: &str, parcel: Parcel) -> Result<Id> {
        let parts = self.parts()?;
        let size = fits(&parcel)?;
        let storage = storage::Entity::find_by_id(storage)
            .lock(LockType::KeyShare)
            .one(tx)
            .await?
            .ok_or_else(missing)?;
        let now = parts.clock.now();
        let earlier = Entity::find()
            .filter(Column::Source.eq(parcel.source.as_str()))
            .filter(Column::SourceId.eq(parcel.source_id.as_str()))
            .filter(Column::StorageId.eq(storage.id.as_str()))
            .lock_exclusive()
            .one(tx)
            .await?;
        let id = match &earlier {
            Some(row) if row.state == ERROR => {
                row.id.parse::<Id>().map_err(|_| unread(row, "id"))?
            }
            Some(row) => {
                return Err(KeelError::conflict(ERROR_EXISTS).param("state", row.state.as_str()));
            }
            None => Id::generate(),
        };
        let plan = Plan::of(&storage, parts.instance, parcel.kind, &id.to_string(), size)?;
        let path = parcel.path.to_str().ok_or_else(|| unfit("path"))?;
        let row = ActiveModel {
            kind: Set(parcel.kind.as_str().to_owned()),
            account_id: Set(parcel.account_id.map(|account| account.to_string())),
            label: Set(parcel.label),
            path: Set(path.to_owned()),
            digest: Set(parcel.digest),
            size: Set(size),
            key_id: Set(plan.key_id),
            bytes: Set(plan.bytes),
            details: Set(parcel.details),
            state: Set(QUEUED.to_owned()),
            error: Set(None),
            next_at: Set(now),
            expires_at: Set(None),
            updated_at: Set(now),
            ..Default::default()
        };
        match earlier {
            Some(earlier) => {
                let row = ActiveModel {
                    id: Set(earlier.id),
                    ..row
                };
                row.update(tx).await?;
            }
            None => {
                let row = ActiveModel {
                    id: Set(id.to_string()),
                    storage_id: Set(storage.id.clone()),
                    source: Set(parcel.source),
                    source_id: Set(parcel.source_id),
                    object: Set(plan.object),
                    attempts: Set(0),
                    upload: Set(None),
                    created_at: Set(now),
                    stored_at: Set(None),
                    ..row
                };
                row.insert(tx).await?;
            }
        }
        if storage.state == WORKS {
            self.send(tx, &storage.id, false).await?;
        }
        Ok(id)
    }

    async fn of(&self, db: &Db, source: &str, ids: &[String]) -> Result<Vec<CopyView>> {
        copies_of(db, source, ids).await
    }

    async fn locked(&self, db: &Db, ids: &[Id]) -> Result<BTreeSet<Id>> {
        locked(db, self.parts()?.cipher.as_ref(), ids).await
    }

    async fn hurry(&self, tx: &Db, source: &str, ids: &[String]) -> Result<usize> {
        let now = self.parts()?.clock.now();
        let storages = holding(tx, source, ids).await?;
        let held = storages.iter().map(|storage| storage.id.as_str());
        let waiting: Vec<(String, String)> = Entity::find()
            .select_only()
            .column(Column::Id)
            .column(Column::StorageId)
            .filter(Column::StorageId.is_in(held))
            .filter(Column::Source.eq(source))
            .filter(of_sources(ids))
            .filter(Column::State.eq(QUEUED))
            .order_by_asc(Column::Id)
            .lock_exclusive()
            .into_tuple()
            .all(tx)
            .await?;
        let (copies, theirs): (Vec<String>, BTreeSet<String>) = waiting.into_iter().unzip();
        let hurried = copies.len();
        due_now(tx, copies, now).await?;
        for storage in storages {
            if theirs.contains(&storage.id) {
                self.send(tx, &storage.id, storage.state != WORKS).await?;
            }
        }
        Ok(hurried)
    }

    async fn forget(&self, tx: &Db, source: &str, ids: &[String]) -> Result<()> {
        let now = self.parts()?.clock.now();
        for storage in holding(tx, source, ids).await? {
            let unwanted = Condition::all()
                .add(Column::StorageId.eq(storage.id.as_str()))
                .add(Column::Source.eq(source))
                .add(of_sources(ids))
                .add(Column::State.ne(DELETING));
            Entity::delete_many()
                .filter(unwanted.clone())
                .filter(Column::Attempts.eq(0))
                .exec(tx)
                .await?;
            let marked = Entity::update_many()
                .col_expr(Column::State, Expr::value(DELETING))
                .col_expr(Column::UpdatedAt, Expr::value(now))
                .filter(unwanted)
                .exec(tx)
                .await?;
            if marked.rows_affected > 0 {
                self.clean(tx, &storage.id, false).await?;
            }
        }
        Ok(())
    }

    async fn release(
        &self,
        tx: &Db,
        source: &str,
        ids: &[String],
        until: DateTime<Utc>,
    ) -> Result<()> {
        let now = self.parts()?.clock.now();
        for storage in holding(tx, source, ids).await? {
            Entity::update_many()
                .col_expr(Column::ExpiresAt, Expr::value(until))
                .col_expr(Column::AccountId, Expr::value(Option::<String>::None))
                .col_expr(Column::UpdatedAt, Expr::value(now))
                .filter(Column::StorageId.eq(storage.id.as_str()))
                .filter(Column::Source.eq(source))
                .filter(of_sources(ids))
                .filter(Column::State.ne(DELETING))
                .exec(tx)
                .await?;
        }
        Ok(())
    }

    async fn fetch(
        &self,
        db: &Db,
        id: Id,
        into: &Path,
        stopped: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Fetched> {
        let held = Held::of(db, self.parts()?, id).await?;
        fetched(held, into, stopped).await
    }

    async fn open(&self, db: &Db, id: Id) -> Result<Opened> {
        Opened::of(Held::of(db, self.parts()?, id).await?).await
    }
}

pub(in crate::backup) async fn copies_of(
    db: &Db,
    source: &str,
    ids: &[String],
) -> Result<Vec<CopyView>> {
    Entity::find()
        .filter(Column::Source.eq(source))
        .filter(of_sources(ids))
        .order_by_asc(Column::Id)
        .all(db)
        .await?
        .iter()
        .map(view)
        .collect()
}

async fn holding(tx: &Db, source: &str, ids: &[String]) -> Result<Vec<storage::Model>> {
    let storages: Vec<String> = Entity::find()
        .select_only()
        .column(Column::StorageId)
        .distinct()
        .filter(Column::Source.eq(source))
        .filter(of_sources(ids))
        .filter(Column::State.ne(DELETING))
        .into_tuple()
        .all(tx)
        .await?;
    Ok(storage::Entity::find()
        .filter(storage::Column::Id.is_in(storages))
        .order_by_asc(storage::Column::Id)
        .lock(LockType::KeyShare)
        .all(tx)
        .await?)
}

fn of_sources(ids: &[String]) -> SimpleExpr {
    Column::SourceId.into_expr().eq(PgFunc::any(ids.to_vec()))
}

fn fits(parcel: &Parcel) -> Result<i64> {
    if parcel.source.is_empty() || parcel.source_id.is_empty() {
        return Err(unfit("source"));
    }
    if !parcel.path.is_absolute() {
        return Err(unfit("path"));
    }
    let is_digest = parcel.digest.len() == DIGEST
        && parcel
            .digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !is_digest {
        return Err(unfit("digest"));
    }
    i64::try_from(parcel.size).map_err(|_| unfit("size"))
}

fn view(row: &Model) -> Result<CopyView> {
    Ok(CopyView {
        id: row.id.parse().map_err(|_| unread(row, "id"))?,
        source_id: row.source_id.clone(),
        storage_id: row.storage_id.clone(),
        state: CopyState::of(row)?,
        error: row.error.as_deref().map(|error| {
            let (key, params) = parted(error);
            CopyFault {
                key: key.to_owned(),
                params,
            }
        }),
        bytes: u64::try_from(row.bytes).map_err(|_| unread(row, "bytes"))?,
        next_at: row.next_at,
        stored_at: row.stored_at,
        expires_at: row.expires_at,
    })
}

fn unfit(field: &str) -> KeelError {
    KeelError::internal(ERROR_PARCEL).param("field", field)
}

pub(super) fn unread(row: &Model, field: &str) -> KeelError {
    unread_of(&row.id, field)
}

pub(super) fn unread_of(id: &str, field: &str) -> KeelError {
    KeelError::internal(ERROR_ROW)
        .param("id", id)
        .param("field", field)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_row_that_cannot_be_read_names_the_copy_and_the_field() {
        let error = unread_of("not-an-id", "id");
        assert_eq!(error.params()["field"], "id");
        assert_eq!(
            keel_sdk::types::unfilled(
                include_str!("../../../../i18n/backup/en.json"),
                error.key(),
                error.params()
            ),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
