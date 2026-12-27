use keel_sdk::prelude::{Db, Result};
use keel_sdk::sea_orm;
use keel_sdk::sea_orm::QueryOrder;
use keel_sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_storage_key")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub key_id: String,
    pub storage_id: String,
    pub identity_sealed: String,
    pub file: Vec<u8>,
    pub created_at: DateTimeUtc,
    pub retired_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(super) async fn found(db: &Db, key_id: &str) -> Result<Option<Model>> {
    Ok(Entity::find_by_id(key_id).one(db).await?)
}

pub(super) async fn relock(db: &Db, storage_id: &str, key_id: &str, file: Vec<u8>) -> Result<bool> {
    let relocked = Entity::update_many()
        .col_expr(Column::File, Expr::value(file))
        .filter(Column::StorageId.eq(storage_id))
        .filter(Column::KeyId.eq(key_id))
        .exec(db)
        .await?;
    Ok(relocked.rows_affected == 1)
}

pub(super) async fn all_of(db: &Db, storage_id: &str) -> Result<Vec<Model>> {
    Ok(Entity::find()
        .filter(Column::StorageId.eq(storage_id))
        .order_by_asc(Column::KeyId)
        .all(db)
        .await?)
}
