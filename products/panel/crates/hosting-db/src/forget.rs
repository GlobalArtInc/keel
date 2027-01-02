use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use crate::databases::Deleted;
use crate::servers::{Forgotten, ForgottenRight, tell};
use crate::{database, grant, limit, login};

pub(crate) const FORGET: &str = "hosting.database.forget";
pub(crate) const USER_FORGET: &str = "hosting.database.user.forget";
const ERROR_DELETE_FIRST: &str = "hosting.database.error.delete_first";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Forget {
    id: Id,
}

pub(crate) fn forget() -> FunctionDef {
    function::<Forget, Deleted>(FORGET)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Forget>| async move {
            let tx = call.tx()?;
            let id = call.params().id.to_string();
            let found = database::Entity::find_by_id(id);
            let seen = found.clone().one(tx).await?.ok_or_else(missing)?;
            admit(database::forgettable(&seen), &seen.name)?;
            limit::hold_name(tx, limit::DATABASE_NAME, &seen.server_id, &seen.name).await?;
            let row = found.lock_exclusive().one(tx).await?.ok_or_else(missing)?;
            admit(database::forgettable(&row), &row.name)?;
            let holders: Vec<String> = grant::Entity::find()
                .select_only()
                .column(grant::Column::DatabaseUserId)
                .filter(grant::Column::DatabaseId.eq(row.id.as_str()))
                .into_tuple()
                .all(tx)
                .await?;
            let logins: Vec<String> = login::Entity::find()
                .select_only()
                .column(login::Column::Name)
                .filter(login::Column::Id.is_in(holders))
                .order_by_asc(login::Column::Name)
                .into_tuple()
                .all(tx)
                .await?;
            let deleted = database::Entity::delete_by_id(row.id.as_str())
                .exec(tx)
                .await?
                .rows_affected;
            let rights = logins
                .into_iter()
                .map(|login| ForgottenRight {
                    login,
                    database: row.name.clone(),
                })
                .collect();
            let forgotten = Forgotten {
                id: row.id,
                databases: vec![row.name.clone()],
                name: row.name,
                logins: Vec::new(),
                rights,
            };
            tell(&call, FORGET, vec![forgotten])?;
            Ok(Deleted { deleted })
        })
}

pub(crate) fn user_forget() -> FunctionDef {
    function::<Forget, Deleted>(USER_FORGET)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Forget>| async move {
            let tx = call.tx()?;
            let id = call.params().id.to_string();
            let found = login::Entity::find_by_id(id);
            let seen = found.clone().one(tx).await?.ok_or_else(missing)?;
            admit(login::forgettable(&seen), &seen.name)?;
            limit::hold_name(tx, limit::LOGIN_NAME, &seen.server_id, &seen.name).await?;
            let row = found.lock_exclusive().one(tx).await?.ok_or_else(missing)?;
            admit(login::forgettable(&row), &row.name)?;
            let reached: Vec<String> = grant::Entity::find()
                .select_only()
                .column(grant::Column::DatabaseId)
                .filter(grant::Column::DatabaseUserId.eq(row.id.as_str()))
                .into_tuple()
                .all(tx)
                .await?;
            let databases: Vec<String> = database::Entity::find()
                .select_only()
                .column(database::Column::Name)
                .filter(database::Column::Id.is_in(reached))
                .order_by_asc(database::Column::Name)
                .into_tuple()
                .all(tx)
                .await?;
            let deleted = login::Entity::delete_by_id(row.id.as_str())
                .exec(tx)
                .await?
                .rows_affected;
            let rights = databases
                .into_iter()
                .map(|database| ForgottenRight {
                    login: row.name.clone(),
                    database,
                })
                .collect();
            let forgotten = Forgotten {
                id: row.id,
                databases: Vec::new(),
                logins: vec![row.name.clone()],
                name: row.name,
                rights,
            };
            tell(&call, USER_FORGET, vec![forgotten])?;
            Ok(Deleted { deleted })
        })
}

fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn admit(forgettable: bool, name: &str) -> Result<()> {
    if forgettable {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_DELETE_FIRST).param("name", name))
    }
}
