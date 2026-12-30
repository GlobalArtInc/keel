use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions};
use keel::types::{Scope, Via};

use crate::api::CopyState;
use crate::delivery::StoredDelivery;
use crate::functions::{BEING_DELETED, Batch, Pick, announce, not_found, parsed, poke};
use crate::listing::Words;
use crate::record::CHANGED;
use crate::{copy, image};

pub(crate) const REFRESH: &str = "vm.image.refresh";
pub(crate) const RETRY: &str = "vm.image.retry";
pub(crate) const LEARN: &str = "vm.image.sum.learn";
const UPDATED: &str = "vm.image.updated";
const NO_CATALOG: &str = "vm.image.error.no_catalog";
const READ_ONLY: &str = "keel.error.token_read_only";
const LONGEST: Duration = Duration::from_secs(45);

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Sum {
    image: Id,
    digest: String,
    refresh: bool,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Learnt {
    refreshed: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Refreshed {
    refreshed: u64,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Retried {
    retried: u64,
}

pub(crate) fn refresh(delivery: Arc<StoredDelivery>) -> FunctionDef {
    function::<Pick, Refreshed>(REFRESH)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .timeout(LONGEST)
        .handler(move |call: Call<Pick>| {
            let delivery = Arc::clone(&delivery);
            async move { refreshed(&call, &delivery).await }
        })
}

async fn refreshed(call: &Call<Pick>, delivery: &StoredDelivery) -> Result<Refreshed> {
    let mut principal = call.principal().clone();
    if !principal.scope.admits_write() {
        return Err(KeelError::forbidden(READ_ONLY).param("function", REFRESH));
    }
    let image = image::Entity::find_by_id(call.params().id.to_string())
        .one(call.db())
        .await?
        .ok_or_else(not_found)?;
    refuse(&image)?;
    let digest = delivery
        .links()?
        .latest(&image)
        .await
        .map_err(|astray| KeelError::unavailable(astray.key).param("detail", astray.detail))?;
    principal.via = Via::Internal;
    principal.scope = Scope::Functions([LEARN.to_owned()].into());
    let sum = serde_json::to_value(Sum {
        image: call.params().id,
        digest,
        refresh: true,
    })?;
    let options = CallerOptions {
        request_id: Some(call.request_id().to_owned()),
        task: None,
    };
    let caller = call.require::<dyn Caller>()?;
    let learnt = caller.call(principal, LEARN, sum, options).await?;
    let Learnt { refreshed } = serde_json::from_value(learnt)?;
    Ok(Refreshed {
        refreshed,
        notices: vec![Words::of(call)?.refreshed(refreshed)],
    })
}

fn refuse(image: &image::Model) -> Result<()> {
    if image.state != image::ACTIVE {
        return Err(KeelError::conflict(BEING_DELETED));
    }
    if image.catalog.is_none() {
        return Err(KeelError::conflict(NO_CATALOG));
    }
    Ok(())
}

pub(crate) fn learn() -> FunctionDef {
    function::<Sum, Learnt>(LEARN)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Admin)
        .unowned()
        .internal()
        .key("image")
        .audit_result()
        .handler(|call: Call<Sum>| async move {
            Ok(Learnt {
                refreshed: learnt(&call).await?,
            })
        })
}

async fn learnt(call: &Call<Sum>) -> Result<u64> {
    let Sum {
        image,
        digest,
        refresh,
    } = call.params();
    let tx = call.tx()?;
    let image = image::Entity::find_by_id(image.to_string())
        .lock_exclusive()
        .one(tx)
        .await?;
    let is_active = image
        .as_ref()
        .is_some_and(|image| image.state == image::ACTIVE);
    if !is_active && !refresh {
        return Ok(0);
    }
    let image = image.ok_or_else(not_found)?;
    refuse(&image)?;
    if image.digest.as_ref() != Some(digest) {
        let now = call.require::<dyn Clock>()?.now();
        let image = image::ActiveModel {
            id: Set(image.id.clone()),
            digest: Set(Some(digest.clone())),
            version: Set(Some(now.date_naive().to_string())),
            updated_at: Set(now),
            ..Default::default()
        }
        .update(tx)
        .await?;
        announce(call, UPDATED, &image)?;
    }
    if !refresh {
        return Ok(0);
    }
    let copies = copy::Entity::find()
        .filter(copy::Column::ImageId.eq(image.id.as_str()))
        .filter(copy::Column::State.eq(CopyState::Ready.as_str()))
        .order_by_asc(copy::Column::NodeId)
        .order_by_asc(copy::Column::StorageId)
        .lock_exclusive()
        .all(tx)
        .await?;
    let is_behind = |copy: &copy::Model| copy.digest.as_ref() != Some(digest);
    let refreshed = copies
        .iter()
        .filter(|copy| copy.is_refreshed() || is_behind(copy))
        .count();
    let due = copies
        .into_iter()
        .filter(|copy| !copy.is_refreshed() && (is_behind(copy) || copy.has_failed()))
        .map(|copy| copy.tried_again(Some(digest.clone())))
        .collect();
    begun(call, &image, due).await?;
    Ok(refreshed as u64)
}

pub(crate) fn retry() -> FunctionDef {
    function::<Batch, Retried>(RETRY)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let images = image::Entity::find()
                .filter(image::Column::Id.is_in(ids))
                .filter(image::Column::State.eq(image::ACTIVE))
                .order_by_asc(image::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            let mut retried = 0;
            for image in &images {
                let copies = copy::Entity::find()
                    .filter(copy::Column::ImageId.eq(image.id.as_str()))
                    .order_by_asc(copy::Column::NodeId)
                    .order_by_asc(copy::Column::StorageId)
                    .lock_exclusive()
                    .all(tx)
                    .await?;
                let failed: Vec<copy::Model> = copies
                    .into_iter()
                    .filter(copy::Model::has_failed)
                    .map(|copy| copy.tried_again(image.digest.clone()))
                    .collect();
                retried += failed.len() as u64;
                begun(&call, image, failed).await?;
            }
            Ok(Retried { retried })
        })
}

async fn begun<P: Send + Sync>(
    call: &Call<P>,
    image: &image::Model,
    copies: Vec<copy::Model>,
) -> Result<()> {
    let tx = call.tx()?;
    let mut nodes = BTreeSet::new();
    for copy in copies {
        nodes.insert(parsed(&copy.image_id, "node", &copy.node_id)?);
        copy::Entity::update(copy::ActiveModel::from(copy).reset_all())
            .exec(tx)
            .await?;
    }
    if nodes.is_empty() {
        return Ok(());
    }
    announce(call, CHANGED, image)?;
    poke(call, nodes)
}
