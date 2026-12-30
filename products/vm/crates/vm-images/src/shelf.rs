use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel_vm_nodes::api::{StorageHold, StorageHolder};

use crate::api::CopyState;
use crate::{copy, image};

const COPIES: &str = "vm_image_copy";

struct Shelf;

pub(crate) fn hold() -> StorageHold {
    StorageHold::new(COPIES, Shelf)
}

#[async_trait]
impl StorageHolder for Shelf {
    async fn let_go(&self, tx: &Db, storages: &[Id]) -> Result<()> {
        let kept = || {
            Condition::all()
                .add(copy::Column::StorageId.is_in(storages.iter().map(ToString::to_string)))
                .add(copy::Column::State.ne(CopyState::Dropping.as_str()))
        };
        let images: BTreeSet<String> = copy::Entity::find()
            .select_only()
            .column(copy::Column::ImageId)
            .filter(kept())
            .into_tuple::<String>()
            .all(tx)
            .await?
            .into_iter()
            .collect();
        if images.is_empty() {
            return Ok(());
        }
        image::Entity::find()
            .filter(image::Column::Id.is_in(images))
            .order_by_asc(image::Column::Id)
            .lock_exclusive()
            .all(tx)
            .await?;
        copy::Entity::update_many()
            .set(copy::ActiveModel {
                state: Set(CopyState::Dropping.as_str().to_owned()),
                error: Set(None),
                error_detail: Set(None),
                ..Default::default()
            })
            .col_expr(copy::Column::Numbers, Expr::cust(copy::ANEW))
            .filter(kept())
            .exec(tx)
            .await?;
        Ok(())
    }

    async fn is_letting_go(&self, db: &Db, storage: &Id) -> Result<bool> {
        let kept = copy::Entity::find()
            .filter(copy::Column::StorageId.eq(storage.to_string()))
            .filter(copy::Column::State.ne(CopyState::Dropping.as_str()))
            .one(db)
            .await?;
        Ok(kept.is_none())
    }
}
