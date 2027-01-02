use keel::prelude::{Db, Result};
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::entity::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};

const KEPT_FOR: TimeDelta = TimeDelta::days(1);
const PUT: &str = "\
    INSERT INTO vm_trash (id, machine_id, account_id, node_id, storage_id, written_mib, until) \
    SELECT disk.id, machine.id, machine.account_id, machine.node_id, disk.storage_id, disk.size_mib, $2 \
    FROM vm_disk disk JOIN vm_machine machine ON machine.id = disk.machine_id \
    WHERE machine.id = $1 \
    ON CONFLICT (id) DO NOTHING";
const SWEEP: &str = "\
    DELETE FROM vm_trash WHERE id IN ( \
        SELECT trash.id FROM vm_trash trash \
        WHERE trash.until <= $1 AND NOT EXISTS (SELECT 1 FROM vm_disk disk WHERE disk.id = trash.id) \
        FOR UPDATE OF trash SKIP LOCKED)";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "vm_trash")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub machine_id: String,
    pub account_id: String,
    pub node_id: String,
    pub storage_id: String,
    pub written_mib: i64,
    pub until: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn put(tx: &Db, machine: &str, now: DateTime<Utc>) -> Result<()> {
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        SWEEP,
        [now.into()],
    ))
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        PUT,
        [machine.into(), (now + KEPT_FOR).into()],
    ))
    .await?;
    Ok(())
}
