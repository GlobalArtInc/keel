use std::collections::BTreeSet;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Set,
};
use keel::sdk::{AddressRecords, RecordCount};
use keel::types::Check;

use crate::functions::{DELETED, UPDATED, announce, change, publish_after_commit};
use crate::record;
use crate::value::RecordType;

pub(crate) struct Pointing;

fn pointing(address: IpAddr) -> Condition {
    let kind = match address {
        IpAddr::V4(_) => RecordType::A,
        IpAddr::V6(_) => RecordType::Aaaa,
    };
    Condition::all()
        .add(record::Column::Kind.eq(kind.as_str()))
        .add(record::Column::Value.eq(address.to_string()))
}

async fn zones(db: &Db, address: IpAddr) -> Result<Vec<String>> {
    Ok(record::Entity::find()
        .select_only()
        .column(record::Column::ZoneId)
        .filter(pointing(address))
        .into_tuple()
        .all(db)
        .await?)
}

#[async_trait]
impl AddressRecords for Pointing {
    async fn count(&self, db: &Db, address: IpAddr) -> Result<RecordCount> {
        let zones = zones(db, address).await?;
        let records = zones.len() as u64;
        let zones: BTreeSet<String> = zones.into_iter().collect();
        Ok(RecordCount {
            records,
            zones: zones.len() as u64,
        })
    }

    async fn replace(&self, call: &Call<()>, from: IpAddr, to: IpAddr) -> Result<u64> {
        if from.is_ipv4() != to.is_ipv4() {
            let check = if from.is_ipv4() {
                Check::Ipv4
            } else {
                Check::Ipv6
            };
            return Err(KeelError::validation(check.key()).param("value", to.to_string()));
        }
        let tx = call.tx()?;
        let now = call.require::<dyn Clock>()?.now();
        let touched: BTreeSet<String> = zones(tx, from).await?.into_iter().collect();
        let mut replaced = 0;
        for id in touched {
            let zone = change(call, &id, now).await?;
            let mut placed: BTreeSet<String> = record::Entity::find()
                .filter(record::Column::ZoneId.eq(id.as_str()))
                .filter(pointing(to))
                .all(tx)
                .await?
                .into_iter()
                .map(|row| row.name)
                .collect();
            let rows = record::Entity::find()
                .filter(record::Column::ZoneId.eq(id))
                .filter(pointing(from))
                .order_by_asc(record::Column::Id)
                .all(tx)
                .await?;
            for row in rows {
                replaced += 1;
                if !placed.insert(row.name.clone()) {
                    record::Entity::delete_by_id(row.id.as_str())
                        .exec(tx)
                        .await?;
                    announce(call, DELETED, &row, &zone)?;
                    continue;
                }
                let row = record::ActiveModel {
                    id: Set(row.id),
                    value: Set(to.to_string()),
                    updated_at: Set(now),
                    ..Default::default()
                }
                .update(tx)
                .await?;
                announce(call, UPDATED, &row, &zone)?;
            }
            publish_after_commit(call, zone.id)?;
        }
        Ok(replaced)
    }
}
