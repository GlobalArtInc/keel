use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{EntityTrait, Set};
use keel::sdk::system::SecretCipher;

const UNREADABLE: &str = "vm.machine.error.secret";

mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "vm_machine_secret")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub machine_id: String,
        pub sealed: String,
        pub created_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub async fn keep(
    tx: &Db,
    cipher: &dyn SecretCipher,
    machine: &Id,
    secret: &Secret,
    at: DateTime<Utc>,
) -> Result<()> {
    let row = row::ActiveModel {
        machine_id: Set(machine.to_string()),
        sealed: Set(cipher.seal(secret.expose().as_bytes())?),
        created_at: Set(at),
    };
    row::Entity::insert(row)
        .on_conflict(
            OnConflict::column(row::Column::MachineId)
                .update_columns([row::Column::Sealed, row::Column::CreatedAt])
                .to_owned(),
        )
        .exec_without_returning(tx)
        .await?;
    Ok(())
}

pub async fn read(db: &Db, cipher: &dyn SecretCipher, machine: &Id) -> Result<Option<Secret>> {
    let Some(row) = row::Entity::find_by_id(machine.to_string()).one(db).await? else {
        return Ok(None);
    };
    let unreadable = || KeelError::internal(UNREADABLE).param("id", row.machine_id.as_str());
    let bytes = cipher
        .open(&row.sealed)
        .map_err(|error| unreadable().source(error))?;
    String::from_utf8(bytes)
        .map(|text| Some(Secret::new(text)))
        .map_err(|_| unreadable())
}

pub async fn forget(tx: &Db, machine: &Id) -> Result<()> {
    row::Entity::delete_by_id(machine.to_string())
        .exec(tx)
        .await?;
    Ok(())
}
