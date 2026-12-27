use keel_sdk::futures::future::BoxFuture;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select};

use super::entity::{Column, Entity};
use super::{DOWN, FULL, WORKS};

type Find = Arc<dyn Fn(Db, String) -> BoxFuture<'static, Result<Vec<StorageUser>>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageUser {
    Named(String),
    Worded(&'static str),
}

#[derive(Clone)]
pub struct StorageUse {
    find: Find,
}

impl StorageUse {
    pub fn new<F, Fut>(find: F) -> Self
    where
        F: Fn(Db, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Vec<StorageUser>>> + Send + 'static,
    {
        Self {
            find: Arc::new(move |db, storage| Box::pin(find(db, storage))),
        }
    }

    pub(super) async fn users(&self, db: &Db, storage: &str) -> Result<Vec<StorageUser>> {
        (self.find)(db.clone(), storage.to_owned()).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageState {
    Works,
    Down,
    Full,
}

impl StorageState {
    fn of(state: &str) -> Result<Self> {
        match state {
            WORKS => Ok(Self::Works),
            DOWN => Ok(Self::Down),
            FULL => Ok(Self::Full),
            _ => Err(KeelError::internal("keel.error.internal").param("state", state)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageChoice {
    pub id: String,
    pub name: String,
    pub state: StorageState,
    pub sealed: bool,
}

pub async fn choices(db: &Db) -> Result<Vec<StorageChoice>> {
    let rows = named().order_by_asc(Column::Name);
    chosen(rows.into_tuple().all(db).await?)
}

pub(in crate::backup) struct Health {
    pub name: String,
    pub is_working: bool,
    pub error: Option<String>,
}

pub(in crate::backup) async fn health(db: &Db, id: &str) -> Result<Option<Health>> {
    let row = Entity::find_by_id(id).one(db).await?;
    Ok(row.map(|row| Health {
        name: row.name,
        is_working: row.state == WORKS,
        error: row.error,
    }))
}

pub async fn held(tx: &Db, ids: &[String]) -> Result<Vec<StorageChoice>> {
    locked(tx, ids, LockType::KeyShare).await
}

pub async fn leaving(tx: &Db, ids: &[String]) -> Result<Vec<StorageChoice>> {
    locked(tx, ids, LockType::Update).await
}

async fn locked(tx: &Db, ids: &[String], lock: LockType) -> Result<Vec<StorageChoice>> {
    let rows = named()
        .filter(Column::Id.is_in(ids))
        .order_by_asc(Column::Id)
        .lock(lock);
    chosen(rows.into_tuple().all(tx).await?)
}

fn named() -> Select<Entity> {
    Entity::find()
        .select_only()
        .column(Column::Id)
        .column(Column::Name)
        .column(Column::State)
        .column(Column::Encrypt)
}

fn chosen(rows: Vec<(String, String, String, bool)>) -> Result<Vec<StorageChoice>> {
    rows.into_iter()
        .map(|(id, name, state, sealed)| {
            Ok(StorageChoice {
                id,
                name,
                state: StorageState::of(&state)?,
                sealed,
            })
        })
        .collect()
}
