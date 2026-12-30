use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::referenced;
use keel::sdk::sea_orm::sea_query::LockType;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, Statement,
};
use keel::sdk::system::CallerOptions;
use keel_system::cron::api::owner;

use crate::api::Nodes;
use crate::poll::Station;
use crate::storages::{Batch, announce};
use crate::{node, storage};

pub(crate) const DELETE: &str = "vm.node.storage.delete";
const FINISH: &str = "vm.node.storage.finish";
const DELETED: &str = "vm.node.storage.deleted";
const DELETING: &str = "vm.node.storage.deleting";
const KEPT: &str = "vm.node.storage.kept";
const IN_USE: &str = "vm.node.error.storage_used";
const BONDS: &str = "SELECT relation.relname::text AS name, bond.conrelid::regclass::text AS relation, \
         quote_ident(attribute.attname) AS member \
     FROM pg_constraint bond \
     JOIN pg_class relation ON relation.oid = bond.conrelid \
     JOIN pg_attribute attribute ON attribute.attrelid = bond.conrelid \
         AND attribute.attnum = bond.conkey[1] \
     WHERE bond.contype = 'f' AND bond.confrelid = 'vm_node_storage'::regclass \
         AND bond.confdeltype IN ('a', 'r') \
     ORDER BY 1";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Finish {
    id: Id,
}

struct Leaving {
    row: storage::Model,
    held_by: BTreeSet<String>,
}

impl Leaving {
    fn id(&self) -> Result<Id> {
        node::parsed(&self.row.id, "id", &self.row.id)
    }
}

pub(crate) fn delete(station: &Arc<Station>) -> FunctionDef {
    let station = Arc::clone(station);
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(move |call: Call<Batch>| {
            let station = Arc::clone(&station);
            async move {
                let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
                let leaving = locked(call.tx()?, ids).await?;
                let deleted = leaving.len() as u64;
                if leaving.iter().any(|one| is_in_use(&station, one)) {
                    return Err(KeelError::conflict(IN_USE));
                }
                let clusters: BTreeSet<String> = leaving
                    .iter()
                    .map(|one| one.row.cluster_id.clone())
                    .collect();
                if let_go(&call, &station, leaving).await? {
                    poke(&call, &station, clusters).await?;
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) fn finish(station: &Arc<Station>) -> FunctionDef {
    let station = Arc::clone(station);
    function::<Finish, ()>(FINISH)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("id")
        .handler(move |call: Call<Finish>| {
            let station = Arc::clone(&station);
            async move {
                let tx = call.tx()?;
                let mut leaving = locked(tx, vec![call.params().id.to_string()]).await?;
                leaving.retain(|one| one.row.deleting);
                let (used, leaving): (Vec<_>, Vec<_>) = leaving
                    .into_iter()
                    .partition(|one| is_in_use(&station, one));
                for Leaving { row, held_by } in &used {
                    tracing::warn!(
                        storage = row.id,
                        name = row.name,
                        ?held_by,
                        "a storage that was being deleted got a disk meanwhile, so it stays"
                    );
                    mark(tx, row, false).await?;
                    announce(&call, KEPT, row)?;
                }
                let_go(&call, &station, leaving).await?;
                Ok(())
            }
        })
}

pub(crate) async fn go_on(station: &Station, node: &Id) -> Result<()> {
    let links = station.links()?;
    let Some(node) = node::Entity::find_by_id(node.to_string())
        .one(&links.db)
        .await?
    else {
        return Ok(());
    };
    let leaving = storage::Entity::find()
        .filter(storage::Column::ClusterId.eq(node.cluster_id))
        .filter(storage::Column::Deleting.eq(true))
        .order_by_asc(storage::Column::Id)
        .all(&links.db)
        .await?;
    for row in leaving {
        let held_by = holders(&links.db, &row.id).await?;
        let one = Leaving { row, held_by };
        if waits(station, &links.db, &one).await? {
            continue;
        }
        let params = json!({ "id": one.row.id });
        let options = CallerOptions::default();
        links.caller.call(owner(), FINISH, params, options).await?;
    }
    Ok(())
}

async fn waits(station: &Station, db: &Db, leaving: &Leaving) -> Result<bool> {
    if leaving.held_by.is_empty() || is_in_use(station, leaving) {
        return Ok(false);
    }
    let id = leaving.id()?;
    for hold in station.holds() {
        if !hold.is_letting_go(db, &id).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn locked(tx: &Db, ids: Vec<String>) -> Result<Vec<Leaving>> {
    let rows = storage::Entity::find()
        .filter(storage::Column::Id.is_in(ids))
        .order_by_asc(storage::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(tx)
        .await?;
    let mut leaving = Vec::with_capacity(rows.len());
    for row in rows {
        let held_by = holders(tx, &row.id).await?;
        leaving.push(Leaving { row, held_by });
    }
    Ok(leaving)
}

async fn holders(tx: &Db, storage: &str) -> Result<BTreeSet<String>> {
    let bonds = tx
        .query_all(Statement::from_string(DbBackend::Postgres, BONDS))
        .await?;
    let mut holders = BTreeSet::new();
    for bond in bonds {
        let [name, relation, member]: [String; 3] = [
            bond.try_get("", "name")?,
            bond.try_get("", "relation")?,
            bond.try_get("", "member")?,
        ];
        let held = format!("SELECT 1 AS held FROM {relation} WHERE {member} = $1 LIMIT 1");
        let held = Statement::from_sql_and_values(DbBackend::Postgres, held, [storage.into()]);
        if tx.query_one(held).await?.is_some() {
            holders.insert(name);
        }
    }
    Ok(holders)
}

fn is_in_use(station: &Station, leaving: &Leaving) -> bool {
    let lets_go = |table: &String| station.holds().iter().any(|hold| hold.table() == table);
    !leaving.held_by.iter().all(lets_go)
}

async fn let_go<P: Send + Sync>(
    call: &Call<P>,
    station: &Station,
    leaving: Vec<Leaving>,
) -> Result<bool> {
    let tx = call.tx()?;
    let (free, held): (Vec<_>, Vec<_>) =
        leaving.into_iter().partition(|one| one.held_by.is_empty());
    let mut ids = Vec::with_capacity(held.len());
    for one in &held {
        ids.push(one.id()?);
        if !one.row.deleting {
            mark(tx, &one.row, true).await?;
            announce(call, DELETING, &one.row)?;
        }
    }
    if !ids.is_empty() {
        for hold in station.holds() {
            hold.let_go(tx, &ids).await?;
        }
    }
    let of_the_free = || storage::Column::Id.is_in(free.iter().map(|one| one.row.id.as_str()));
    storage::Entity::find()
        .filter(of_the_free())
        .order_by_asc(storage::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    storage::Entity::delete_many()
        .filter(of_the_free())
        .exec(tx)
        .await
        .map_err(refused)?;
    for one in &free {
        announce(call, DELETED, &one.row)?;
    }
    Ok(!held.is_empty())
}

async fn mark(tx: &Db, row: &storage::Model, deleting: bool) -> Result<()> {
    storage::Entity::update_many()
        .set(storage::ActiveModel {
            deleting: Set(deleting),
            ..Default::default()
        })
        .filter(storage::Column::Id.eq(row.id.as_str()))
        .exec(tx)
        .await?;
    Ok(())
}

async fn poke<P: Send + Sync>(
    call: &Call<P>,
    station: &Arc<Station>,
    clusters: BTreeSet<String>,
) -> Result<()> {
    let nodes: Vec<Id> = node::Entity::find()
        .select_only()
        .column(node::Column::Id)
        .filter(node::Column::ClusterId.is_in(clusters))
        .into_tuple::<String>()
        .all(call.tx()?)
        .await?
        .iter()
        .map(|id| node::parsed(id, "id", id))
        .collect::<Result<_>>()?;
    let station = Arc::clone(station);
    call.after_commit(move |_| async move {
        for node in &nodes {
            station.poke(node);
        }
        Ok(())
    });
    Ok(())
}

fn refused(error: DbErr) -> KeelError {
    if referenced(&error).is_some() {
        KeelError::conflict(IN_USE).source(error)
    } else {
        error.into()
    }
}
