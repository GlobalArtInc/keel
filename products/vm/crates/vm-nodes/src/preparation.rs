use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::sea_query::{LockType, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbBackend, EntityTrait, FromQueryResult, PaginatorTrait,
    QueryFilter, QuerySelect, Set, Statement,
};
use keel::sdk::serde_json;
use keel::sdk::system::CallerOptions;
use keel::types::{Principal, Scope, Via};
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::names::STORAGE_PREPARE;
use keel_vm_agent::ops::disk::StorageArgs;

use crate::api::Nodes;
use crate::poll::Station;
use crate::record::Miss;
use crate::screen::Words;
use crate::storages::{NOT_OFFERED, announce};
use crate::{node, storage, storage_prepared, storage_state};

pub(crate) const PREPARE: &str = "vm.node.storage.prepare";
const TRIED: &str = "vm.node.storage.tried";
const UPDATED: &str = "vm.node.storage.updated";
const LEAVING: &str = "vm.node.error.storage_deleting";
const REFUSED: &str = "vm.node.error.storage_refused";
const NOT_FOUND: &str = "keel.error.not_found";
const READ_ONLY: &str = "keel.error.token_read_only";
const LONGEST: Duration = Duration::from_secs(45);
const UNPREPARED: &str = "SELECT node.id AS node, node.name AS node_name, storage.id AS storage, \
         storage.name AS name, coalesce(node.boot_id, '') AS boot \
     FROM vm_node_storage_state state \
     JOIN vm_node_storage storage ON storage.id = state.storage_id \
     JOIN vm_node node ON node.id = state.node_id \
     WHERE NOT state.prepared AND NOT storage.deleting";
const DUE: &str = "state.node_id = $1 \
         AND state.tried_boot IS DISTINCT FROM coalesce(node.boot_id, '') \
         AND NOT EXISTS (SELECT 1 FROM vm_node_storage_prepared known \
             WHERE known.node_id = state.node_id AND known.name = storage.name) \
     ORDER BY storage.id";
const CHOSEN: &str = "state.storage_id = $1 ORDER BY node.id";

#[derive(FromQueryResult)]
struct Pair {
    node: String,
    node_name: String,
    storage: String,
    name: String,
    boot: String,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Chosen {
    id: Id,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Prepared {
    prepared: u64,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Try {
    node: Id,
    storage: String,
    boot: String,
    refusal: Option<Miss>,
}

pub(crate) async fn prepare(station: &Station, node: &Id) -> Result<bool> {
    let mut is_prepared = false;
    for pair in unprepared(&station.links()?.db, DUE, node).await? {
        let request = Id::generate().to_string();
        let refusal = ask(station, &pair, owner(), request).await?;
        is_prepared |= refusal.is_none();
    }
    Ok(is_prepared)
}

pub(crate) fn by_hand(station: &Arc<Station>) -> FunctionDef {
    let station = Arc::clone(station);
    function::<Chosen, Prepared>(PREPARE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .timeout(LONGEST)
        .handler(move |call: Call<Chosen>| {
            let station = Arc::clone(&station);
            async move { prepared(&call, &station).await }
        })
}

async fn prepared(call: &Call<Chosen>, station: &Station) -> Result<Prepared> {
    let mut principal = call.principal().clone();
    if !principal.scope.admits_write() {
        return Err(KeelError::forbidden(READ_ONLY).param("function", PREPARE));
    }
    principal.via = Via::Internal;
    principal.scope = Scope::Functions([TRIED.to_owned()].into());
    let id = &call.params().id;
    let storage = storage::Entity::find_by_id(id.to_string())
        .one(call.db())
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))?;
    if storage.deleting {
        return Err(KeelError::conflict(LEAVING));
    }
    let offers = storage_state::Entity::find()
        .filter(storage_state::Column::StorageId.eq(storage.id.as_str()))
        .count(call.db())
        .await?;
    if offers == 0 {
        return Err(KeelError::conflict(NOT_OFFERED).param("name", storage.name));
    }
    let words = Words::of(call)?;
    let mut prepared = 0;
    let mut refusals = Vec::new();
    for pair in unprepared(call.db(), CHOSEN, id).await? {
        let request = call.request_id().to_owned();
        match ask(station, &pair, principal.clone(), request).await? {
            None => prepared += 1,
            Some(Miss { error, detail }) => {
                let detail = detail.as_deref().unwrap_or(&error);
                refusals.push(words.refusal(&pair.node_name, &error, detail));
            }
        }
        station.poke(&pair.node()?);
    }
    if refusals.is_empty() {
        Ok(Prepared { prepared })
    } else {
        Err(KeelError::unavailable(REFUSED).param("detail", refusals.join("; ")))
    }
}

impl Pair {
    fn node(&self) -> Result<Id> {
        node::parsed(&self.node, "id", &self.node)
    }
}

async fn unprepared(db: &Db, which: &str, id: &Id) -> Result<Vec<Pair>> {
    let sql = format!("{UNPREPARED} AND {which}");
    let pairs = Statement::from_sql_and_values(DbBackend::Postgres, sql, [id.to_string().into()]);
    Ok(Pair::find_by_statement(pairs).all(db).await?)
}

async fn ask(
    station: &Station,
    pair: &Pair,
    principal: Principal,
    request: String,
) -> Result<Option<Miss>> {
    let node = pair.node()?;
    let args = StorageArgs {
        storage: pair.name.clone(),
    };
    let told: Result<()> = station
        .host(&node, &request)?
        .op(STORAGE_PREPARE, &args)
        .await;
    let refusal = told.as_ref().err().map(Miss::of);
    if let Some(Miss { error, detail }) = &refusal {
        let storage = &pair.name;
        tracing::warn!(%node, storage, error, detail, "a node did not prepare a storage");
        if passing(error) {
            return Ok(refusal);
        }
    }
    let tried = serde_json::to_value(Try {
        node,
        storage: pair.storage.clone(),
        boot: pair.boot.clone(),
        refusal: refusal.clone(),
    })?;
    let options = CallerOptions {
        request_id: Some(request),
        task: None,
    };
    let caller = &station.links()?.caller;
    caller.call(principal, TRIED, tried, options).await?;
    Ok(refusal)
}

pub(crate) fn tried() -> FunctionDef {
    function::<Try, ()>(TRIED)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("storage")
        .handler(|call: Call<Try>| async move { kept(&call).await })
}

async fn kept(call: &Call<Try>) -> Result<()> {
    let Try {
        node,
        storage,
        boot,
        refusal,
    } = call.params();
    let tx = call.tx()?;
    let node = node::Entity::find_by_id(node.to_string())
        .lock(LockType::NoKeyUpdate)
        .one(tx)
        .await?;
    let storage = storage::Entity::find_by_id(storage.as_str())
        .lock(LockType::KeyShare)
        .one(tx)
        .await?;
    let (Some(node), Some(storage)) = (node, storage) else {
        return Ok(());
    };
    if refusal.is_none() {
        let known = storage_prepared::ActiveModel {
            node_id: Set(node.id.clone()),
            name: Set(storage.name.clone()),
        };
        storage_prepared::Entity::insert(known)
            .on_conflict(OnConflict::new().do_nothing().to_owned())
            .exec_without_returning(tx)
            .await?;
    }
    let state = storage_state::Entity::find_by_id((storage.id.clone(), node.id))
        .lock_exclusive()
        .one(tx)
        .await?;
    let Some(state) = state else {
        return Ok(());
    };
    storage_state::ActiveModel {
        storage_id: Set(state.storage_id),
        node_id: Set(state.node_id),
        tried_boot: Set(Some(boot.clone())),
        error: Set(refusal.as_ref().map(|refusal| refusal.error.clone())),
        error_detail: Set(refusal.as_ref().and_then(|refusal| refusal.detail.clone())),
        ..Default::default()
    }
    .update(tx)
    .await?;
    announce(call, UPDATED, &storage)
}
