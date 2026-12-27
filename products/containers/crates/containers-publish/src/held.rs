use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::entity::{held_port, publication};
use crate::port;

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
    held_port::Entity::insert(held_port::ActiveModel {
        server_id: Set(row.server_id.clone()),
        port: Set(i32::from(port::on_server(&row.target)?)),
        container: Set(container.to_owned()),
        domain: Set(row.domain.clone()),
        until: Set(now + HELD_FOR),
    })
    .on_conflict(
        OnConflict::columns([
            held_port::Column::ServerId,
            held_port::Column::Port,
            held_port::Column::Container,
        ])
        .update_columns([held_port::Column::Domain, held_port::Column::Until])
        .to_owned(),
    )
    .exec_without_returning(tx)
    .await?;
    Ok(())
}

pub(crate) async fn domain_on(
    tx: &Db,
    server: &str,
    container: &str,
    port: u16,
    now: DateTime<Utc>,
) -> Result<Option<String>> {
    let row = held_port::Entity::find()
        .filter(held_port::Column::ServerId.eq(server))
        .filter(held_port::Column::Port.eq(i32::from(port)))
        .filter(held_port::Column::Container.ne(container))
        .filter(held_port::Column::Until.gt(now))
        .order_by_desc(held_port::Column::Until)
        .one(tx)
        .await?;
    Ok(row.map(|row| row.domain))
}

pub(crate) async fn forget_ports(db: &Db, now: DateTime<Utc>) -> Result<()> {
    held_port::Entity::delete_many()
        .filter(held_port::Column::Until.lte(now))
        .exec(db)
        .await?;
    Ok(())
}
