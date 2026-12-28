use keel::prelude::*;
use keel::sdk::Context;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::IntoCondition;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel::sdk::system::ContextExt;
use keel_system::backup::api::HeldCopies;
use keel_system::notify::api::{Raise, Severity};

use super::row::{ActiveModel, Column, Entity, Model};
use super::{PROBLEM, SOURCE, vault};
use crate::STATE_ACTIVE;
use crate::count::{Change, Look, Shelf, Standing};
use crate::plan::Plan;
use crate::shelf::counted;

const UNKNOWN: &str = "-";

pub(crate) fn held() -> HeldCopies {
    HeldCopies::new("hosting_backup.databases", directory, |db| async move {
        let ready = Entity::find()
            .filter(Column::State.eq(STATE_ACTIVE))
            .filter(Column::Local.eq(true));
        counted(&db, ready, Column::CreatedAt).await
    })
}

fn directory(ctx: &Context) -> Result<String> {
    Ok(vault::directory_in(ctx.data_dir()).display().to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OfADatabase {
    pub(crate) server: String,
    pub(crate) database: String,
    pub(crate) database_id: Option<String>,
}

impl OfADatabase {
    pub(crate) fn of(row: &Model) -> Self {
        Self {
            server: row.server_id.clone(),
            database: row.database.clone(),
            database_id: row.database_id.clone(),
        }
    }

    pub(crate) fn subject(&self) -> String {
        let id = self.database_id.as_deref().unwrap_or(UNKNOWN);
        format!("{}/{id}/{}", self.server, self.database)
    }
}

pub(crate) fn label_of(row: &Model) -> String {
    format!("{} ({})", row.database, row.server_name)
}

pub(crate) fn standing(row: Model) -> Standing {
    Standing {
        is_made: row.state == STATE_ACTIVE,
        is_full: true,
        is_held: false,
        label: label_of(&row),
        id: row.id,
        file: row.file,
        local: row.local,
        storage_id: row.storage_id,
        keep_remote: row.keep_remote,
        created_at: row.created_at,
    }
}

pub(crate) async fn locked(db: &Db, filter: impl IntoCondition) -> Result<Vec<Standing>> {
    let rows = Entity::find()
        .filter(filter.into_condition())
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .all(db)
        .await?;
    Ok(rows.into_iter().map(standing).collect())
}

pub(crate) async fn change(tx: &Db, change: Change) -> Result<()> {
    if !change.gone.is_empty() {
        Entity::delete_many()
            .filter(Column::Id.is_in(change.gone))
            .exec(tx)
            .await?;
    }
    let moved = ActiveModel {
        local: Set(false),
        ..Default::default()
    };
    let kept_here = ActiveModel {
        storage_id: Set(None),
        unsent: Set(None),
        ..Default::default()
    };
    for (set, ids) in [(moved, change.only_there), (kept_here, change.only_here)] {
        if ids.is_empty() {
            continue;
        }
        Entity::update_many()
            .set(set)
            .filter(Column::Id.is_in(ids))
            .exec(tx)
            .await?;
    }
    Ok(())
}

#[async_trait]
impl Shelf for OfADatabase {
    fn source(&self) -> &'static str {
        SOURCE
    }

    async fn rows(&self, db: &Db, look: Look) -> Result<Vec<Standing>> {
        let itself = match self.database_id.as_deref() {
            Some(id) => Column::DatabaseId.eq(id),
            None => Column::DatabaseId.is_null(),
        };
        let ours = Column::ServerId
            .eq(self.server.as_str())
            .and(Column::Database.eq(self.database.as_str()))
            .and(itself);
        match look {
            Look::Free => {
                let rows = Entity::find().filter(ours).all(db).await?;
                Ok(rows.into_iter().map(standing).collect())
            }
            Look::Locked => locked(db, ours).await,
        }
    }

    async fn plan(&self, db: &Db) -> Result<Plan> {
        Plan::of_server(db, &self.server).await
    }

    async fn settle(&self, tx: &Db, _: DateTime<Utc>, wanted: Change) -> Result<()> {
        change(tx, wanted).await
    }

    fn problem(&self, lost: &Standing) -> Result<Raise> {
        Ok(Raise::new(PROBLEM, &self.subject(), Severity::Warning)
            .params(json!({ "database": lost.label }))?
            .source(PROBLEM))
    }
}
