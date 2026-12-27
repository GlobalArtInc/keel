use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};

use super::{Held, free_name, missing, serialise, unused};
use crate::component::{MARIADB, turned_off};
use crate::host::{begin, commit};
use crate::server::{
    self, KIND_MARIADB, LOCAL, MARIADB_LEAVING, STATE_CONNECTED, STATE_ERROR, VIA_AGENT,
};

const NAME: &str = "This server";
const ERROR_IN_USE: &str = "hosting.database.engine.mariadb.in_use";
const ERROR_OFF: &str = "hosting.database.mariadb.error.off";

pub(crate) struct LocalRow {
    clock: Arc<dyn Clock>,
    parts: Arc<dyn Components>,
}

impl LocalRow {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            clock: call.require::<dyn Clock>()?,
            parts: call.require::<dyn Components>()?,
        })
    }

    pub(crate) async fn refuse_held(db: &Db) -> Result<()> {
        unused(db, server::Entity::find_by_id(LOCAL), ERROR_IN_USE)
            .await
            .map(|_| ())
    }

    pub(crate) async fn register(&self, db: &Db) -> Result<server::Model> {
        let tx = begin(db).await?;
        serialise(&tx).await?;
        let now = self.clock.now();
        let known = server::Entity::find_by_id(LOCAL)
            .lock_exclusive()
            .one(&tx)
            .await?;
        let row = match known {
            Some(row) => {
                let leaving = server::leaving(&row);
                let mut row: server::ActiveModel = row.into();
                if leaving {
                    row.state = Set(STATE_CONNECTED.to_owned());
                    row.error = Set(None);
                    row.detail = Set(None);
                }
                row.updated_at = Set(now);
                row.update(&tx).await?
            }
            None => inserted(&tx, now).await?,
        };
        commit(tx).await?;
        Ok(row)
    }

    pub(crate) async fn leave(&self, tx: &Db) -> Result<bool> {
        serialise(tx).await?;
        let row = unused(tx, server::Entity::find_by_id(LOCAL), ERROR_IN_USE)
            .await?
            .ok_or_else(missing)?;
        if turned_off(self.parts.as_ref(), tx, MARIADB).await? {
            return Err(KeelError::conflict(ERROR_OFF));
        }
        if server::leaving(&row) {
            return Ok(false);
        }
        let mut row: server::ActiveModel = row.into();
        row.state = Set(STATE_ERROR.to_owned());
        row.error = Set(Some(MARIADB_LEAVING.to_owned()));
        row.detail = Set(None);
        row.updated_at = Set(self.clock.now());
        row.update(tx).await?;
        Ok(true)
    }

    pub(crate) async fn release(&self, db: &Db) -> Result<()> {
        server::Entity::update_many()
            .col_expr(server::Column::State, Expr::value(STATE_CONNECTED))
            .col_expr(server::Column::Error, Expr::value(None::<String>))
            .col_expr(server::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(server::Column::Id.eq(LOCAL))
            .filter(server::Column::Error.eq(MARIADB_LEAVING))
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn drop_left(db: &Db) -> Result<()> {
        server::Entity::delete_many()
            .filter(server::Column::Id.eq(LOCAL))
            .filter(server::Column::Error.eq(MARIADB_LEAVING))
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn drop_gone(db: &Db, seen: &server::Model) -> Result<bool> {
        let tx = begin(db).await?;
        serialise(&tx).await?;
        let known = server::Entity::find_by_id(LOCAL)
            .lock_exclusive()
            .one(&tx)
            .await?;
        if known.is_none_or(|row| row.updated_at != seen.updated_at)
            || !Held::on(&tx, LOCAL).await?.is_empty()
        {
            return Ok(false);
        }
        server::Entity::delete_by_id(LOCAL).exec(&tx).await?;
        commit(tx).await?;
        Ok(true)
    }
}

pub(crate) async fn mariadb_row(db: &Db) -> Result<Option<server::Model>> {
    Ok(server::Entity::find_by_id(LOCAL).one(db).await?)
}

async fn inserted(tx: &Db, now: DateTime<Utc>) -> Result<server::Model> {
    Ok(server::ActiveModel {
        id: Set(LOCAL.to_owned()),
        name: Set(free_name(tx, NAME).await?),
        kind: Set(KIND_MARIADB.to_owned()),
        via: Set(VIA_AGENT.to_owned()),
        host: Set(None),
        port: Set(None),
        login: Set(None),
        password_enc: Set(None),
        maintenance_db: Set(None),
        tls: Set(None),
        ca_pem: Set(None),
        default_hosts: Set(Vec::new()),
        identity: Set(None),
        version: Set(None),
        superuser: Set(false),
        rights_missing: Set(Vec::new()),
        public_schema_open: Set(false),
        state: Set(STATE_CONNECTED.to_owned()),
        error: Set(None),
        detail: Set(None),
        checked_at: Set(None),
        unassigned_count: Set(None),
        cluster: Set(None),
        socket: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(tx)
    .await?)
}
