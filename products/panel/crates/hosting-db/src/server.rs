use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::{Condition, QuerySelect};

pub(crate) const LOCAL: &str = "local";
pub(crate) const KIND_MARIADB: &str = "mariadb";
pub(crate) const KIND_POSTGRESQL: &str = "postgresql";
pub(crate) const VIA_AGENT: &str = "agent";
pub(crate) const VIA_NETWORK: &str = "network";
pub(crate) const TLS_VERIFY: &str = "verify";
pub(crate) const TLS_OFF: &str = "off";
pub(crate) const STATE_CONNECTED: &str = "connected";
pub(crate) const STATE_ERROR: &str = "error";
pub(crate) const UNREACHED: &str = "hosting.database.error.lock_unreached";
pub(crate) const LEAVING: &str = "hosting.database.postgresql.error.leaving";
pub(crate) const MARIADB_LEAVING: &str = "hosting.database.mariadb.error.leaving";
const LEAVINGS: [&str; 2] = [LEAVING, MARIADB_LEAVING];

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "hosting_database_server")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub name: String,
    pub kind: String,
    pub via: String,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub login: Option<String>,
    pub password_enc: Option<String>,
    pub maintenance_db: Option<String>,
    pub tls: Option<String>,
    pub ca_pem: Option<String>,
    pub default_hosts: Vec<String>,
    pub identity: Option<String>,
    pub version: Option<String>,
    pub superuser: bool,
    pub rights_missing: Vec<String>,
    pub public_schema_open: bool,
    pub state: String,
    pub error: Option<String>,
    pub detail: Option<String>,
    pub checked_at: Option<DateTimeUtc>,
    pub unassigned_count: Option<i32>,
    pub cluster: Option<String>,
    pub socket: Option<String>,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) fn on_this_host(row: &Model) -> bool {
    row.via == VIA_AGENT || row.cluster.is_some()
}

pub(crate) async fn ids_on_this_host<C: ConnectionTrait>(db: &C) -> Result<Vec<String>, DbErr> {
    Entity::find()
        .select_only()
        .column(Column::Id)
        .filter(
            Condition::any()
                .add(Column::Via.eq(VIA_AGENT))
                .add(Column::Cluster.is_not_null()),
        )
        .into_tuple()
        .all(db)
        .await
}

pub(crate) fn unreached(row: &Model) -> bool {
    row.state == STATE_ERROR && row.error.as_deref() == Some(UNREACHED)
}

fn left(row: &Model) -> Option<&'static str> {
    LEAVINGS
        .into_iter()
        .find(|key| row.error.as_deref() == Some(*key))
}

pub(crate) fn leaving(row: &Model) -> bool {
    left(row).is_some()
}

pub(crate) fn staying() -> Condition {
    Condition::any()
        .add(Column::Error.is_null())
        .add(Column::Error.is_not_in(LEAVINGS))
}

pub(crate) fn refuse_leaving(row: &Model) -> keel::prelude::Result<()> {
    match left(row) {
        Some(key) => Err(keel::prelude::KeelError::conflict(key)),
        None => Ok(()),
    }
}
