use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{EntityTrait, QueryOrder, Set};

use crate::api::{Server, Servers};

const LOCAL_NAME: &str = "local";
const STATE_NEW: &str = "new";
pub(crate) const STATE_SILENT: &str = "silent";

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "containers_server")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub node: Option<String>,
    pub address: String,
    pub engine: Option<String>,
    pub engine_version: Option<String>,
    pub shared_ids: Option<bool>,
    pub state: String,
    pub error: Option<String>,
    pub cores: Option<i32>,
    pub cpu: Option<f32>,
    pub memory_total: Option<i64>,
    pub memory_used: Option<i64>,
    pub disk_total: Option<i64>,
    pub disk_used: Option<i64>,
    pub images_size: Option<i64>,
    pub containers_total: i32,
    pub containers_running: i32,
    pub seen_at: Option<DateTimeUtc>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn ensure_local(db: &Db, now: DateTimeUtc) -> Result<()> {
    Entity::insert(ActiveModel {
        id: Set(Id::generate().to_string()),
        name: Set(LOCAL_NAME.to_owned()),
        address: Set(String::new()),
        state: Set(STATE_NEW.to_owned()),
        containers_total: Set(0),
        containers_running: Set(0),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(db)
    .await?;
    Ok(())
}

pub(crate) struct Lookup;

#[async_trait]
impl Servers for Lookup {
    async fn get(&self, db: &Db, id: &str) -> Result<Option<Server>> {
        Ok(Entity::find_by_id(id.to_owned()).one(db).await?.map(public))
    }

    async fn list(&self, db: &Db) -> Result<Vec<Server>> {
        Ok(Entity::find()
            .order_by_asc(Column::Id)
            .all(db)
            .await?
            .into_iter()
            .map(public)
            .collect())
    }
}

fn public(row: Model) -> Server {
    Server {
        id: row.id,
        local: row.node.is_none(),
        name: row.name,
        engine: row.engine,
        state: row.state,
    }
}
