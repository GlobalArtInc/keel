use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;

pub(crate) const SITES: &str = "sites";
const DATABASES: &str = "databases";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_backup_rule")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub scope: String,
    pub server_id: Option<String>,
    pub enabled: bool,
    pub schedule: String,
    pub keep_local: i32,
    pub keep_remote: i32,
    pub storage_id: Option<String>,
    pub next_at: DateTimeUtc,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) fn of_sites() -> Select<Entity> {
    Entity::find()
        .filter(Column::Scope.eq(SITES))
        .filter(Column::ServerId.is_null())
}

pub(crate) fn of_server(server: &str) -> Select<Entity> {
    Entity::find()
        .filter(Column::Scope.eq(DATABASES))
        .filter(Column::ServerId.eq(server))
}
