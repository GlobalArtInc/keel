use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, Select, Set, Statement,
};

use crate::address::{BLOCKED, FREE, RESERVED};
use crate::api::BlockedAddress;
use crate::subnet::Plan;
use crate::{address, lease, pool};

const TAKEN: &str = "vm.address.error.taken";
const ROW: &str = "vm.address.error.row";
const SERIALISE_POOL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('vm_address:pool:' || $1, 0))";
const SERIALISE_NETWORK: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('vm_address:network:' || $1, 0))";
const LOWEST: &str = "WITH busy(low, high) AS ( \
         SELECT $3::bigint - 1, $3::bigint - 1 \
         UNION ALL \
         SELECT position, position FROM vm_address \
         WHERE pool_id = $1 AND position BETWEEN $3 AND $4 \
         AND state <> 'free' AND (state <> 'resting' OR rest_until > $2) \
         UNION ALL \
         SELECT low, high FROM unnest($5::bigint[], $6::bigint[]) AS kept(low, high) \
     ), walked AS ( \
         SELECT low, high, max(high) OVER ( \
             ORDER BY low, high ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING \
         ) AS reached FROM busy \
     ) \
     SELECT coalesce( \
         min(reached) FILTER (WHERE low - 1 > reached), \
         CASE WHEN max(high) < $4 THEN max(high) END \
     ) + 1 AS position FROM walked";
const REST: &str = "UPDATE vm_address SET state = 'resting', account_id = NULL, reason = NULL, \
     rest_until = $2::timestamptz + make_interval(hours => pool.rest_hours) \
     FROM vm_address_pool AS pool WHERE pool.id = vm_address.pool_id AND vm_address.id = ANY($1)";
const EXPIRE: &str = "UPDATE vm_address SET state = 'free', rest_until = NULL, ptr = NULL \
     WHERE id IN (SELECT id FROM vm_address WHERE state = 'resting' AND rest_until <= $1 \
     FOR UPDATE SKIP LOCKED)";

pub(crate) struct Mark<'a> {
    pub(crate) state: &'a str,
    pub(crate) account: Option<&'a Id>,
    pub(crate) reason: Option<&'a str>,
}

impl Mark<'_> {
    pub(crate) fn reserved<'a>(account: &'a Id, reason: Option<&'a str>) -> Mark<'a> {
        Mark {
            state: RESERVED,
            account: Some(account),
            reason,
        }
    }

    fn blocked(reason: &str) -> Mark<'_> {
        Mark {
            state: BLOCKED,
            account: None,
            reason: Some(reason),
        }
    }
}

pub(crate) enum Attempt {
    Held,
    Already,
    Done(Box<address::Model>, BlockedAddress),
}

pub(crate) async fn lock_pool(db: &Db, pool: &str) -> Result<()> {
    lock(db, SERIALISE_POOL, pool).await
}

pub(crate) async fn lock_pools(db: &Db, ids: Vec<String>) -> Result<Vec<pool::Model>> {
    let mut pools = pools(db, &ids).await?;
    in_lock_order(&mut pools);
    for pool in &pools {
        lock_pool(db, &pool.id).await?;
    }
    let mut pools = self::pools(db, &ids).await?;
    in_lock_order(&mut pools);
    Ok(pools)
}

async fn pools(db: &Db, ids: &[String]) -> Result<Vec<pool::Model>> {
    Ok(pool::Entity::find()
        .filter(pool::Column::Id.is_in(ids))
        .all(db)
        .await?)
}

pub(crate) async fn lock_network(db: &Db, network: &str) -> Result<()> {
    lock(db, SERIALISE_NETWORK, network).await
}

async fn lock(db: &Db, sql: &str, id: &str) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [id.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) fn in_lock_order(pools: &mut [pool::Model]) {
    pools.sort_by(|a, b| {
        let family = |pool: &pool::Model| pool.subnet.contains(':');
        (family(a), &a.id).cmp(&(family(b), &b.id))
    });
}

pub(crate) async fn lowest(
    db: &Db,
    pool: &str,
    plan: &Plan,
    now: DateTime<Utc>,
) -> Result<Option<i64>> {
    let (lows, highs): (Vec<i64>, Vec<i64>) = plan.kept.iter().copied().unzip();
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            LOWEST,
            [
                pool.into(),
                now.into(),
                plan.first.into(),
                plan.last.into(),
                lows.into(),
                highs.into(),
            ],
        ))
        .await?;
    Ok(row
        .map(|row| row.try_get::<Option<i64>>("", "position"))
        .transpose()?
        .flatten())
}

pub(crate) async fn held_at(db: &Db, pool: &str, position: i64) -> Result<Option<address::Model>> {
    Ok(address::Entity::find()
        .filter(address::Column::PoolId.eq(pool))
        .filter(address::Column::Position.eq(position))
        .lock_exclusive()
        .one(db)
        .await?)
}

pub(crate) async fn open_lease(db: &Db, address: &str) -> Result<Option<lease::Model>> {
    Ok(lease::Entity::find()
        .filter(lease::Column::AddressId.eq(address))
        .filter(lease::Column::Until.is_null())
        .one(db)
        .await?)
}

pub(crate) async fn leased(db: &Db, addresses: &[String]) -> Result<Vec<String>> {
    Ok(lease::Entity::find()
        .filter(lease::Column::AddressId.is_in(addresses))
        .filter(lease::Column::Until.is_null())
        .all(db)
        .await?
        .into_iter()
        .filter_map(|lease| lease.address_id)
        .collect())
}

pub(crate) async fn mark(
    db: &Db,
    pool: &str,
    (position, ip): (i64, IpAddr),
    before: Option<&address::Model>,
    mark: Mark<'_>,
) -> Result<address::Model> {
    let row = address::ActiveModel {
        state: Set(mark.state.to_owned()),
        account_id: Set(mark.account.map(ToString::to_string)),
        ptr: Set(None),
        rest_until: Set(None),
        reason: Set(mark.reason.map(str::to_owned)),
        ..Default::default()
    };
    Ok(match before {
        Some(before) => {
            address::ActiveModel {
                id: Set(before.id.clone()),
                ..row
            }
            .update(db)
            .await?
        }
        None => {
            address::ActiveModel {
                id: Set(Id::generate().to_string()),
                pool_id: Set(pool.to_owned()),
                ip: Set(ip.to_string()),
                position: Set(position),
                ..row
            }
            .insert(db)
            .await?
        }
    })
}

pub(crate) async fn reserve(
    db: &Db,
    pool: &str,
    plan: &Plan,
    ip: IpAddr,
    account: &Id,
    reason: Option<&str>,
    now: DateTime<Utc>,
) -> Result<address::Model> {
    let position = plan.wished(ip)?;
    let before = held_at(db, pool, position).await?;
    if before.as_ref().is_some_and(|row| !row.vacant(now)) {
        return Err(taken(ip));
    }
    let reserved = Mark::reserved(account, reason);
    mark(db, pool, (position, ip), before.as_ref(), reserved).await
}

pub(crate) async fn block(
    db: &Db,
    pool: &str,
    position: i64,
    ip: IpAddr,
    reason: &str,
) -> Result<Attempt> {
    let before = held_at(db, pool, position).await?;
    if let Some(row) = &before {
        if row.state == BLOCKED {
            return Ok(Attempt::Already);
        }
        if open_lease(db, &row.id).await?.is_some() {
            return Ok(Attempt::Held);
        }
    }
    let blocked = Mark::blocked(reason);
    let row = mark(db, pool, (position, ip), before.as_ref(), blocked).await?;
    let blocked = BlockedAddress {
        id: parsed(&row.id, "id", &row.id)?,
        pool: parsed(&row.id, "pool", pool)?,
        ip,
        reserved_for: before.as_ref().map(owner).transpose()?.flatten(),
    };
    Ok(Attempt::Done(Box::new(row), blocked))
}

pub(crate) async fn unblock(db: &Db, id: &str) -> Result<()> {
    address::ActiveModel {
        id: Set(id.to_owned()),
        state: Set(FREE.to_owned()),
        reason: Set(None),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(())
}

pub(crate) async fn rest(db: &Db, addresses: Vec<String>, from: DateTime<Utc>) -> Result<()> {
    if addresses.is_empty() {
        return Ok(());
    }
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        REST,
        [addresses.into(), from.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn expire(db: &Db, now: DateTime<Utc>) -> Result<u64> {
    Ok(db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            EXPIRE,
            [now.into()],
        ))
        .await?
        .rows_affected())
}

pub(crate) async fn lock_rows(
    db: &Db,
    select: Select<address::Entity>,
) -> Result<Vec<address::Model>> {
    let rows = select.clone().all(db).await?;
    lock_pools(db, rows.into_iter().map(|row| row.pool_id).collect()).await?;
    Ok(select
        .order_by_asc(address::Column::Id)
        .lock_exclusive()
        .all(db)
        .await?)
}

pub(crate) async fn reservations(db: &Db, account: &str) -> Result<Vec<address::Model>> {
    let of_account = address::Entity::find()
        .filter(address::Column::AccountId.eq(account))
        .filter(address::Column::State.eq(RESERVED));
    let rows = lock_rows(db, of_account).await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let held = leased(db, &ids).await?;
    Ok(rows
        .into_iter()
        .filter(|row| !held.contains(&row.id))
        .collect())
}

pub(crate) fn owner(row: &address::Model) -> Result<Option<Id>> {
    row.account_id
        .as_deref()
        .map(|account| parsed(&row.id, "account", account))
        .transpose()
}

pub(crate) fn taken(ip: IpAddr) -> KeelError {
    KeelError::conflict(TAKEN).param("address", ip.to_string())
}

pub(crate) fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

pub(crate) fn parsed<T: std::str::FromStr>(row: &str, member: &str, text: &str) -> Result<T> {
    text.parse().map_err(|_| {
        KeelError::internal(ROW)
            .param("id", row)
            .param("member", member)
    })
}
