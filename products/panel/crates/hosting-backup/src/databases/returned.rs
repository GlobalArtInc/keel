use std::collections::BTreeSet;

use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::{Condition, QueryOrder, QuerySelect};
use keel::sdk::{Db, Result};

use super::row::RUNNING;
use crate::STATE_ERROR;

pub(super) const WAITING: &str = "waiting";
pub(super) const DONE: &str = "done";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_backup_return")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub backup_id: String,
    pub server_id: String,
    pub server_name: String,
    pub database: String,
    pub owner: Option<String>,
    pub restored: String,
    pub state: String,
    pub error: Option<String>,
    pub commands: Option<String>,
    pub left_out: Option<String>,
    pub login_left: Option<String>,
    pub remains: Option<String>,
    pub whole: bool,
    pub cleared: bool,
    pub created_at: DateTimeUtc,
    pub finished_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    pub(super) fn claim(&self) -> String {
        self.id.to_ascii_lowercase()
    }

    fn is_over(&self) -> bool {
        self.state == DONE || (self.state == STATE_ERROR && self.cleared)
    }
}

pub(super) fn uncleared() -> Condition {
    Condition::all()
        .add(Column::State.eq(STATE_ERROR))
        .add(Column::Cleared.eq(false))
}

pub(super) async fn in_work(db: &Db, server: &str) -> Result<BTreeSet<String>> {
    let names: Vec<String> = Entity::find()
        .select_only()
        .column(Column::Restored)
        .filter(Column::ServerId.eq(server))
        .filter(
            Condition::any()
                .add(Column::State.is_in([RUNNING, WAITING]))
                .add(uncleared()),
        )
        .into_tuple()
        .all(db)
        .await?;
    Ok(names.into_iter().collect())
}

pub(super) async fn waiting(db: &Db, backup: &str) -> Result<Option<Model>> {
    Ok(Entity::find()
        .filter(Column::BackupId.eq(backup))
        .filter(Column::State.eq(WAITING))
        .order_by_desc(Column::CreatedAt)
        .one(db)
        .await?)
}

pub(super) async fn latest(
    db: &Db,
    server: Option<&str>,
    database: Option<&str>,
) -> Result<Option<Model>> {
    let is_waiting = Column::State.eq(WAITING);
    let mut select = match server {
        Some(server) => Entity::find().filter(Column::ServerId.eq(server)),
        None => Entity::find().filter(is_waiting.clone()),
    };
    if let Some(database) = database {
        select = select.filter(Column::Database.eq(database));
    }
    Ok(select
        .order_by_desc(is_waiting)
        .order_by_desc(Column::CreatedAt)
        .order_by_desc(Column::Id)
        .one(db)
        .await?)
}

pub(super) async fn moved(
    db: &Db,
    id: &str,
    from: &str,
    change: ActiveModel,
) -> Result<Option<Model>> {
    Ok(Entity::update_many()
        .set(change)
        .filter(Column::Id.eq(id))
        .filter(Column::State.eq(from))
        .exec_with_returning(db)
        .await?
        .pop())
}

pub(super) async fn forget(tx: &Db, servers: &[String]) -> Result<()> {
    let gone = Entity::delete_many()
        .filter(Column::ServerId.is_in(servers))
        .exec_with_returning(tx)
        .await?;
    for row in gone.iter().filter(|row| !row.is_over()) {
        if row.whole {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                remains = row.remains.as_deref().unwrap_or_default(),
                "the panel forgets a return together with its server; the database is whole and stays, remove only the temporary login by hand"
            );
        } else {
            tracing::warn!(
                server = %row.server_name,
                database = %row.restored,
                state = %row.state,
                "the panel forgets a return that is not over together with its server; what it left there is removed by hand"
            );
        }
    }
    Ok(())
}
