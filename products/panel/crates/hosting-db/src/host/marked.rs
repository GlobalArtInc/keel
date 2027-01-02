use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::{Expr, IntoCondition};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
};

use super::{Effects, begin, commit, finish, granted};
use crate::road::HOST_POLICY;
use crate::{database, databases, limit, login};

fn database_dropping() -> Condition {
    database::Column::State
        .eq(database::STATE_PENDING)
        .and(database::Column::Error.eq(database::DROPPING))
        .into_condition()
}

fn login_dropping() -> Condition {
    login::Column::State
        .eq(login::STATE_PENDING)
        .and(login::Column::Error.eq(database::DROPPING))
        .into_condition()
}

fn never_ours(name: &str, on_host: Option<bool>, dropped: Result<()>) -> Result<()> {
    match dropped {
        Err(refused) if on_host.is_none() && refused.key() == HOST_POLICY => {
            tracing::info!(
                name,
                detail = ?refused.params().get("detail"),
                "the agent made nothing of this name and the panel never saw it made; its row goes and the server is left as it is"
            );
            Ok(())
        }
        dropped => dropped,
    }
}

impl Effects {
    pub(crate) async fn drop_marked_databases(
        &self,
        ctx: &AfterContext,
        ids: &[String],
    ) -> Result<()> {
        let mut first = None;
        for id in ids {
            if let Err(error) = self.drop_marked_database(ctx, id).await {
                tracing::warn!(
                    database = id.as_str(),
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "a database being deleted was not dropped on its server; its row stays in error"
                );
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn drop_marked_database(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        let db = ctx.db()?;
        let Some(seen) = database::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if !database::dropping(&seen) {
            return Ok(());
        }
        let road = match self.road(ctx, &seen.server_id).await {
            Ok(road) => road,
            Err(error) => {
                self.database_kept(db, id, &error, None).await?;
                return Err(error);
            }
        };
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::DATABASE_NAME, &seen.server_id, &seen.name).await?;
        let Some(row) = database::Entity::find_by_id(id).one(&tx).await? else {
            return commit(tx).await;
        };
        if !database::dropping(&row) {
            return commit(tx).await;
        }
        let grantees = if row.on_host.is_some() {
            databases::grantees(&tx, &row.id).await?
        } else {
            Vec::new()
        };
        let dropped = road
            .drop_database(&row.name, row.owner_role.as_deref(), &grantees)
            .await;
        let dropped = never_ours(&row.name, row.on_host, dropped);
        match &dropped {
            Ok(()) => {
                database::Entity::delete_many()
                    .filter(database::Column::Id.eq(id))
                    .filter(database_dropping())
                    .exec(&tx)
                    .await?;
            }
            Err(error) => {
                self.database_kept(&tx, id, error, road.detail_of(error))
                    .await?
            }
        }
        finish(tx, dropped).await
    }

    async fn database_kept<C: ConnectionTrait>(
        &self,
        db: &C,
        id: &str,
        error: &KeelError,
        detail: Option<String>,
    ) -> Result<()> {
        database::Entity::update_many()
            .col_expr(database::Column::State, Expr::value(database::STATE_ERROR))
            .col_expr(database::Column::Error, Expr::value(error.key()))
            .col_expr(database::Column::Detail, Expr::value(detail))
            .col_expr(database::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(database::Column::Id.eq(id))
            .filter(database_dropping())
            .exec(db)
            .await?;
        Ok(())
    }

    pub(crate) async fn drop_marked_logins(
        &self,
        ctx: &AfterContext,
        ids: &[String],
    ) -> Result<()> {
        let mut first = None;
        for id in ids {
            if let Err(error) = self.drop_marked_login(ctx, id).await {
                tracing::warn!(
                    login = id.as_str(),
                    error = error.key(),
                    detail = ?error.params().get("detail"),
                    "a database user being deleted was not dropped on its server; its row stays in error"
                );
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn drop_marked_login(&self, ctx: &AfterContext, id: &str) -> Result<()> {
        let db = ctx.db()?;
        let Some(seen) = login::Entity::find_by_id(id).one(db).await? else {
            return Ok(());
        };
        if !login::dropping(&seen) {
            return Ok(());
        }
        let road = match self.road(ctx, &seen.server_id).await {
            Ok(road) => road,
            Err(error) => {
                self.login_kept(db, id, &error, None).await?;
                return Err(error);
            }
        };
        let _lane = self.lanes.enter(&road, db).await?;
        let tx = begin(db).await?;
        limit::hold_name(&tx, limit::LOGIN_NAME, &seen.server_id, &seen.name).await?;
        let Some(row) = login::Entity::find_by_id(id).one(&tx).await? else {
            return commit(tx).await;
        };
        if !login::dropping(&row) {
            return commit(tx).await;
        }
        let ids = granted(&tx, &row.id).await?;
        let databases: Vec<String> = if ids.is_empty() {
            Vec::new()
        } else {
            database::Entity::find()
                .filter(database::Column::Id.is_in(ids))
                .order_by_asc(database::Column::Name)
                .all(&tx)
                .await?
                .into_iter()
                .map(|base| base.name)
                .collect()
        };
        let dropped = road.drop_login(&row.name, &databases).await;
        let dropped = never_ours(&row.name, row.on_host, dropped);
        match &dropped {
            Ok(()) => {
                login::Entity::delete_many()
                    .filter(login::Column::Id.eq(id))
                    .filter(login_dropping())
                    .exec(&tx)
                    .await?;
            }
            Err(error) => {
                self.login_kept(&tx, id, error, road.detail_of(error))
                    .await?
            }
        }
        finish(tx, dropped).await
    }

    async fn login_kept<C: ConnectionTrait>(
        &self,
        db: &C,
        id: &str,
        error: &KeelError,
        detail: Option<String>,
    ) -> Result<()> {
        login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_ERROR))
            .col_expr(login::Column::Error, Expr::value(error.key()))
            .col_expr(login::Column::Detail, Expr::value(detail))
            .col_expr(login::Column::UpdatedAt, Expr::value(self.clock.now()))
            .filter(login::Column::Id.eq(id))
            .filter(login_dropping())
            .exec(db)
            .await?;
        Ok(())
    }
}
