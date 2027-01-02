use keel::prelude::Db;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::QueryOrder;
use keel::sdk::sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_disk")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub machine_id: String,
    pub storage_id: String,
    pub position: i32,
    pub size_mib: i64,
    pub written_mib: Option<i64>,
    pub measured_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn first_of(db: &Db, machine: &str) -> keel::sdk::Result<Option<Model>> {
    Ok(Entity::find()
        .filter(Column::MachineId.eq(machine))
        .order_by_asc(Column::Position)
        .one(db)
        .await?)
}
