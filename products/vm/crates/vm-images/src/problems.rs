use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::api::CopyState;
use crate::delivery::{Links, StoredDelivery};
use crate::functions::parsed;
use crate::record::NO_STORAGE;
use crate::{copy, image};

const FAILED: &str = "vm.image.copy.failed";

struct Place {
    node: String,
    storages: HashMap<String, String>,
}

pub(crate) fn source(delivery: Arc<StoredDelivery>) -> ProblemSource {
    ProblemSource::new(FAILED, move |db| {
        let delivery = Arc::clone(&delivery);
        async move { found(&db, delivery.links()?).await }
    })
}

async fn found(db: &Db, links: &Links) -> Result<Vec<Raise>> {
    let has_failed = [CopyState::Failed, CopyState::Ready].map(CopyState::as_str);
    let copies = copy::Entity::find()
        .filter(copy::Column::State.is_in(has_failed))
        .filter(copy::Column::Error.is_not_null())
        .filter(copy::Column::Error.ne(NO_STORAGE))
        .order_by_asc(copy::Column::ImageId)
        .order_by_asc(copy::Column::NodeId)
        .order_by_asc(copy::Column::StorageId)
        .all(db)
        .await?;
    let images: HashMap<String, String> = image::Entity::find()
        .filter(image::Column::Id.is_in(copies.iter().map(|copy| copy.image_id.as_str())))
        .filter(image::Column::State.eq(image::ACTIVE))
        .all(db)
        .await?
        .into_iter()
        .map(|image| (image.id, image.name))
        .collect();
    let mut places: HashMap<String, Place> = HashMap::new();
    let mut raises = Vec::new();
    for copy in copies {
        let Some(name) = images.get(&copy.image_id) else {
            continue;
        };
        if !places.contains_key(&copy.node_id) {
            places.insert(copy.node_id.clone(), place(db, links, &copy).await?);
        }
        let Place { node, storages } = &places[&copy.node_id];
        let subject = format!("{}/{}/{}", copy.image_id, copy.node_id, copy.storage_id);
        let raise = Raise::new(FAILED, &subject, Severity::Warning).params(json!({
            "name": name,
            "node": node,
            "storage": storages.get(&copy.storage_id).unwrap_or(&copy.storage_id),
            "error": copy.error,
            "detail": copy.error_detail.unwrap_or_default(),
        }))?;
        raises.push(raise);
    }
    Ok(raises)
}

async fn place(db: &Db, links: &Links, copy: &copy::Model) -> Result<Place> {
    let node = parsed(&copy.image_id, "node", &copy.node_id)?;
    let card = links.directory.node(db, &node).await?;
    let rooms = links.directory.room(db, &node).await?;
    Ok(Place {
        node: card.map_or_else(|| copy.node_id.clone(), |card| card.name),
        storages: rooms
            .into_iter()
            .map(|room| (room.storage.to_string(), room.name))
            .collect(),
    })
}
