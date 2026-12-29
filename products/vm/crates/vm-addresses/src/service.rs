use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set,
};
use keel::sdk::system::AccountSource;
use keel::types::AccountState;
use keel_vm_networks::api::{Networks, shown_to};

use crate::address::{BOUND, RESERVED};
use crate::api::{AddressRef, Addresses, BlockedAddress, PoolOffer};
use crate::store::{self, Attempt, Mark, not_found, parsed, taken};
use crate::subnet::{Plan, Subnet};
use crate::{address, lease, pool};

const DETACHED: &str = "vm.address.error.detached";
const NO_TRANSACTION: &str = "vm.address.error.no_transaction";
const EXHAUSTED: &str = "vm.address.error.exhausted";
const LET_GO: &str = "vm.address.error.let_go";
const ACCOUNT_DELETING: &str = "keel.account.error.deleting";

struct Parts {
    accounts: Arc<dyn AccountSource>,
    networks: Arc<dyn Networks>,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
pub(crate) struct StoredAddresses {
    parts: OnceLock<Parts>,
}

impl StoredAddresses {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.parts
            .set(Parts {
                accounts: ctx.require::<dyn AccountSource>()?,
                networks: ctx.require::<dyn Networks>()?,
                clock: ctx.require::<dyn Clock>()?,
            })
            .map_err(|_| KeelError::internal(DETACHED))
    }

    fn parts(&self) -> Result<&Parts> {
        self.parts
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    async fn beside_ipv4(
        &self,
        tx: &Db,
        pool: &pool::Model,
        plan: &Plan,
        holder: &Id,
    ) -> Result<Option<i64>> {
        if !plan.subnet.is_v6() {
            return Ok(None);
        }
        let held = self.by_holder(tx, holder).await?;
        let Some(four) = held
            .iter()
            .find(|held| held.ip.is_ipv4() && held.network.to_string() == pool.network_id)
        else {
            return Ok(None);
        };
        let position = Subnet::around(four.ip, four.prefix)?.position(four.ip)?;
        if !plan.gives(position) {
            return Ok(None);
        }
        let now = self.parts()?.clock.now();
        let row = store::held_at(tx, &pool.id, position).await?;
        Ok(row.is_none_or(|row| row.vacant(now)).then_some(position))
    }
}

#[async_trait]
impl Addresses for StoredAddresses {
    async fn offer(&self, db: &Db, network: &Id, account: &Id) -> Result<Vec<PoolOffer>> {
        let parts = self.parts()?;
        if parts
            .networks
            .one_usable_by(db, network, account)
            .await?
            .is_none()
        {
            return Ok(Vec::new());
        }
        let now = parts.clock.now();
        let mut pools = pool::Entity::find()
            .filter(pool::Column::NetworkId.eq(network.to_string()))
            .filter(shown_to::<pool::Entity>(parts.accounts.as_ref(), account, db).await?)
            .all(db)
            .await?;
        store::in_lock_order(&mut pools);
        let mut offers = Vec::with_capacity(pools.len());
        for pool in pools {
            let plan = Plan::of(&pool)?;
            let next = store::lowest(db, &pool.id, &plan, now)
                .await?
                .map(|position| plan.subnet.at(position))
                .transpose()?;
            offers.push(PoolOffer {
                pool: parsed(&pool.id, "id", &pool.id)?,
                next,
                reserved: reserved_for(db, &pool.id, &plan, account).await?,
                subnet: pool.subnet,
            });
        }
        Ok(offers)
    }

    async fn take(
        &self,
        tx: &Db,
        network: &Id,
        pool: &Id,
        wish: Option<IpAddr>,
        account: &Id,
        holder: &Id,
    ) -> Result<AddressRef> {
        in_transaction(tx)?;
        let parts = self.parts()?;
        refuse_deleting(parts, tx, account).await?;
        parts
            .networks
            .one_usable_by(tx, network, account)
            .await?
            .ok_or_else(not_found)?;
        let id = pool.to_string();
        store::lock_pool(tx, &id).await?;
        let pool = pool::Entity::find_by_id(id.as_str())
            .filter(pool::Column::NetworkId.eq(network.to_string()))
            .filter(shown_to::<pool::Entity>(parts.accounts.as_ref(), account, tx).await?)
            .one(tx)
            .await?
            .ok_or_else(not_found)?;
        let plan = Plan::of(&pool)?;
        let now = parts.clock.now();
        let position = match wish {
            Some(ip) => plan.wished(ip)?,
            None => match self.beside_ipv4(tx, &pool, &plan, holder).await? {
                Some(position) => position,
                None => store::lowest(tx, &id, &plan, now).await?.ok_or_else(|| {
                    KeelError::conflict(EXHAUSTED).param("subnet", pool.subnet.as_str())
                })?,
            },
        };
        let ip = plan.subnet.at(position)?;
        let before = store::held_at(tx, &id, position).await?;
        if let Some(row) = &before
            && !row.vacant(now)
            && !(wish.is_some() && kept_for(tx, row, account).await?)
        {
            return Err(taken(ip));
        }
        let reason = before
            .as_ref()
            .filter(|row| row.state == RESERVED)
            .and_then(|row| row.reason.as_deref());
        let row = store::mark(
            tx,
            &id,
            (position, ip),
            before.as_ref(),
            Mark::reserved(account, reason),
        )
        .await?;
        let lease = lease::ActiveModel {
            id: Set(Id::generate().to_string()),
            address_id: Set(Some(row.id.clone())),
            ip: Set(row.ip.clone()),
            subnet: Set(pool.subnet.clone()),
            holder: Set(holder.to_string()),
            account_id: Set(account.to_string()),
            since: Set(now),
            until: Set(None),
        }
        .insert(tx)
        .await?;
        reference(&pool, &plan, &row, &lease)
    }

    async fn bind(&self, tx: &Db, address: &AddressRef) -> Result<()> {
        in_transaction(tx)?;
        let Some((row, _)) = held(tx, address).await? else {
            return Err(KeelError::conflict(LET_GO).param("address", address.ip.to_string()));
        };
        if row.state == BOUND {
            return Ok(());
        }
        address::ActiveModel {
            id: Set(row.id),
            state: Set(BOUND.to_owned()),
            ..Default::default()
        }
        .update(tx)
        .await?;
        Ok(())
    }

    async fn release(
        &self,
        tx: &Db,
        address: &AddressRef,
        confirmed_at: DateTime<Utc>,
    ) -> Result<()> {
        in_transaction(tx)?;
        let now = self.parts()?.clock.now();
        let Some((row, lease)) = held(tx, address).await? else {
            return Ok(());
        };
        let from = confirmed_at.min(now).max(lease.since);
        lease::ActiveModel {
            id: Set(lease.id),
            until: Set(Some(from)),
            ..Default::default()
        }
        .update(tx)
        .await?;
        store::rest(tx, vec![row.id], from).await
    }

    async fn block(
        &self,
        tx: &Db,
        network: Option<&Id>,
        ip: IpAddr,
        reason: &str,
    ) -> Result<Vec<BlockedAddress>> {
        in_transaction(tx)?;
        let mut select = pool::Entity::find();
        if let Some(network) = network {
            select = select.filter(pool::Column::NetworkId.eq(network.to_string()));
        }
        let mut around = Vec::new();
        for pool in select.all(tx).await? {
            if Plan::of(&pool)?.subnet.position(ip).is_ok() {
                around.push(pool.id);
            }
        }
        let mut blocked = Vec::new();
        for pool in store::lock_pools(tx, around).await? {
            let position = Plan::of(&pool)?.subnet.position(ip)?;
            if let Attempt::Done(_, address) =
                store::block(tx, &pool.id, position, ip, reason).await?
            {
                blocked.push(address);
            }
        }
        Ok(blocked)
    }

    async fn by_holder(&self, db: &Db, holder: &Id) -> Result<Vec<AddressRef>> {
        let leases = lease::Entity::find()
            .filter(lease::Column::Holder.eq(holder.to_string()))
            .filter(lease::Column::Until.is_null())
            .order_by_asc(lease::Column::Id)
            .all(db)
            .await?;
        let ids = leases
            .iter()
            .filter_map(|lease| lease.address_id.as_deref());
        let rows: HashMap<String, address::Model> = address::Entity::find()
            .filter(address::Column::Id.is_in(ids))
            .all(db)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let pools: HashMap<String, pool::Model> = pool::Entity::find()
            .filter(pool::Column::Id.is_in(rows.values().map(|row| row.pool_id.as_str())))
            .all(db)
            .await?
            .into_iter()
            .map(|pool| (pool.id.clone(), pool))
            .collect();
        let mut held: Vec<AddressRef> = leases
            .iter()
            .filter_map(|lease| {
                let row = rows.get(lease.address_id.as_deref()?)?;
                Some((lease, row, pools.get(&row.pool_id)?))
            })
            .map(|(lease, row, pool)| reference(pool, &Plan::of(pool)?, row, lease))
            .collect::<Result<_>>()?;
        held.sort_by_key(|address| (address.ip.is_ipv6(), address.pool, address.id));
        Ok(held)
    }
}

fn in_transaction(db: &Db) -> Result<()> {
    if db.is_transaction() {
        return Ok(());
    }
    Err(KeelError::internal(NO_TRANSACTION))
}

async fn refuse_deleting(parts: &Parts, tx: &Db, account: &Id) -> Result<()> {
    let held = parts
        .accounts
        .held_by_id(*account, tx)
        .await?
        .ok_or_else(not_found)?;
    if held.state == AccountState::Deleting {
        return Err(KeelError::conflict(ACCOUNT_DELETING).param("id", account.to_string()));
    }
    Ok(())
}

async fn held(tx: &Db, address: &AddressRef) -> Result<Option<(address::Model, lease::Model)>> {
    let id = address.id.to_string();
    let rows = store::lock_rows(tx, address::Entity::find_by_id(id.as_str())).await?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let lease = store::open_lease(tx, &id).await?;
    Ok(lease
        .filter(|lease| lease.id == address.lease.to_string())
        .map(|lease| (row, lease)))
}

async fn kept_for(tx: &Db, row: &address::Model, account: &Id) -> Result<bool> {
    Ok(row.state == RESERVED
        && row.account_id.as_deref() == Some(account.to_string().as_str())
        && store::open_lease(tx, &row.id).await?.is_none())
}

async fn reserved_for(db: &Db, pool: &str, plan: &Plan, account: &Id) -> Result<Vec<IpAddr>> {
    let rows = address::Entity::find()
        .filter(address::Column::PoolId.eq(pool))
        .filter(address::Column::AccountId.eq(account.to_string()))
        .filter(address::Column::State.eq(RESERVED))
        .order_by_asc(address::Column::Position)
        .all(db)
        .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let held = store::leased(db, &ids).await?;
    rows.iter()
        .filter(|row| !held.contains(&row.id) && plan.gives(row.position))
        .map(|row| plan.subnet.at(row.position))
        .collect()
}

fn reference(
    pool: &pool::Model,
    plan: &Plan,
    row: &address::Model,
    lease: &lease::Model,
) -> Result<AddressRef> {
    Ok(AddressRef {
        id: parsed(&row.id, "id", &row.id)?,
        lease: parsed(&row.id, "lease", &lease.id)?,
        pool: parsed(&row.id, "pool", &pool.id)?,
        network: parsed(&row.id, "network", &pool.network_id)?,
        ip: parsed(&row.id, "ip", &row.ip)?,
        prefix: plan.subnet.prefix(),
        gateway: plan.gateway,
        resolvers: plan.resolvers.clone(),
        account: parsed(&row.id, "account", &lease.account_id)?,
        holder: parsed(&row.id, "holder", &lease.holder)?,
        bound: row.state == BOUND,
    })
}
