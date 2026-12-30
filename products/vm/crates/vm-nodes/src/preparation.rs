use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::{
    ActiveModelTrait, DbBackend, EntityTrait, FromQueryResult, QuerySelect, Set, Statement,
};
use keel::sdk::serde_json;
use keel::sdk::system::CallerOptions;
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::names::STORAGE_PREPARE;
use keel_vm_agent::ops::disk::StorageArgs;

use crate::api::Nodes;
use crate::poll::Station;
use crate::record::Miss;
use crate::storages::announce;
use crate::{storage, storage_state};

const TRIED: &str = "vm.node.storage.tried";
const UPDATED: &str = "vm.node.storage.updated";
const DUE: &str = "SELECT storage.id, storage.name, coalesce(node.boot_id, '') AS boot \
     FROM vm_node_storage_state state \
     JOIN vm_node_storage storage ON storage.id = state.storage_id \
     JOIN vm_node node ON node.id = state.node_id \
     WHERE state.node_id = $1 AND NOT state.prepared AND NOT storage.deleting \
         AND state.tried_boot IS DISTINCT FROM coalesce(node.boot_id, '') \
     ORDER BY storage.id";

#[derive(FromQueryResult)]
struct Due {
    id: String,
    name: String,
    boot: String,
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
    let links = station.links()?;
    let due = Statement::from_sql_and_values(DbBackend::Postgres, DUE, [node.to_string().into()]);
    let mut is_prepared = false;
    for Due { id, name, boot } in Due::find_by_statement(due).all(&links.db).await? {
        let request = Id::generate().to_string();
        let args = StorageArgs {
            storage: name.clone(),
        };
        let told: Result<()> = station
            .host(node, &request)?
            .op(STORAGE_PREPARE, &args)
            .await;
        let refusal = told.as_ref().err().map(Miss::of);
        if let Some(Miss { error, detail }) = &refusal {
            tracing::warn!(%node, storage = name, error, detail, "a node did not prepare a storage");
            if passing(error) {
                continue;
            }
        }
        is_prepared |= refusal.is_none();
        let tried = serde_json::to_value(Try {
            node: *node,
            storage: id,
            boot,
            refusal,
        })?;
        let options = CallerOptions {
            request_id: Some(request),
            task: None,
        };
        links.caller.call(owner(), TRIED, tried, options).await?;
    }
    Ok(is_prepared)
}

pub(crate) fn tried() -> FunctionDef {
    function::<Try, ()>(TRIED)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("storage")
        .handler(|call: Call<Try>| async move {
            let Try {
                node,
                storage,
                boot,
                refusal,
            } = call.params();
            let tx = call.tx()?;
            let key = (storage.clone(), node.to_string());
            let state = storage_state::Entity::find_by_id(key)
                .lock_exclusive()
                .one(tx)
                .await?;
            let storage = storage::Entity::find_by_id(storage.as_str())
                .one(tx)
                .await?;
            let (Some(state), Some(storage)) = (state, storage) else {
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
            announce(&call, UPDATED, &storage)
        })
}
