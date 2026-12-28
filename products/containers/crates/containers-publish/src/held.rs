use keel::prelude::*;
use keel::sdk::NodeHold;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Set};
use keel_containers_servers::api::blocking_hold;

use crate::entity::{held_port, publication};
use crate::port;

const HOLD: &str = "containers.websites";
const HELD: &str = "containers.server.held.websites";
const HELD_FOR: TimeDelta = TimeDelta::minutes(10);

pub(crate) async fn keep_port(
    tx: &Db,
    row: &publication::Model,
    container: &str,
    next: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    if row.target == next {
        return Ok(());
    }
    held_port::Entity::delete_many()
        .filter(held_port::Column::ServerId.eq(row.server_id.as_str()))
        .filter(held_port::Column::Port.eq(i32::from(port::on_server(next)?)))
        .filter(held_port::Column::SiteId.eq(row.site_id.as_str()))
        .exec(tx)
        .await?;
    held_port::Entity::insert(held_port::ActiveModel {
        server_id: Set(row.server_id.clone()),
        port: Set(i32::from(port::on_server(&row.target)?)),
        site_id: Set(row.site_id.clone()),
        container: Set(container.to_owned()),
        domain: Set(row.domain.clone()),
        until: Set(now + HELD_FOR),
    })
    .on_conflict(
        OnConflict::columns([
            held_port::Column::ServerId,
            held_port::Column::Port,
            held_port::Column::SiteId,
        ])
        .update_columns([
            held_port::Column::Container,
            held_port::Column::Domain,
            held_port::Column::Until,
        ])
        .to_owned(),
    )
    .exec_without_returning(tx)
    .await?;
    Ok(())
}

pub(crate) async fn all(db: &Db) -> Result<Vec<held_port::Model>> {
    Ok(held_port::Entity::find()
        .order_by_asc(held_port::Column::Port)
        .all(db)
        .await?)
}

pub(crate) async fn of_others(
    db: &Db,
    server: &str,
    container: &str,
    port: u16,
) -> Result<Vec<held_port::Model>> {
    Ok(held_port::Entity::find()
        .filter(held_port::Column::ServerId.eq(server))
        .filter(held_port::Column::Port.eq(i32::from(port)))
        .filter(held_port::Column::Container.ne(container))
        .order_by_desc(held_port::Column::Until)
        .all(db)
        .await?)
}

pub(crate) async fn prolong(db: &Db, row: &held_port::Model, now: DateTime<Utc>) -> Result<()> {
    held_port::Entity::update_many()
        .col_expr(held_port::Column::Until, Expr::value(now + HELD_FOR))
        .filter(held_port::Column::ServerId.eq(row.server_id.as_str()))
        .filter(held_port::Column::Port.eq(row.port))
        .filter(held_port::Column::SiteId.eq(row.site_id.as_str()))
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn forget(db: &Db, now: DateTime<Utc>) -> Result<()> {
    held_port::Entity::delete_many()
        .filter(held_port::Column::Until.lte(now))
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) fn hold() -> NodeHold {
    blocking_hold(HOLD, HELD, |db, server| async move {
        let websites = publication::Entity::find().filter(publication::Column::ServerId.eq(server));
        Ok(websites.count(&db).await?)
    })
}
