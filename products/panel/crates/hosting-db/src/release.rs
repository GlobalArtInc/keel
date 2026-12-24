use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use crate::host::Effects;
use crate::unassigned::correct;
use crate::{FEATURE, database, grant, limit, login};

pub(crate) const RELEASE: &str = "hosting.database.release";
pub(crate) const USER_RELEASE: &str = "hosting.database.user.release";
const ERROR_MADE: &str = "hosting.database.error.made";
const ERROR_USER_MADE: &str = "hosting.database.error.user_made";
const ERROR_RIGHTS: &str = "hosting.database.error.release_rights";
const ERROR_USER_RIGHTS: &str = "hosting.database.error.user_release_rights";
const ERROR_LOCKED: &str = "hosting.database.error.release_locked";
const MAX_BATCH: usize = 200;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Release {
    #[schemars(length(min = 1, max = MAX_BATCH))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingDatabaseReleased")]
struct Released {
    released: u64,
}

pub(crate) fn release() -> FunctionDef {
    function::<Release, Released>(RELEASE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Release>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let named: Vec<(String, String)> = database::Entity::find()
                .select_only()
                .column(database::Column::ServerId)
                .column(database::Column::Name)
                .filter(database::Column::Id.is_in(ids.iter().cloned()))
                .order_by_asc(database::Column::Name)
                .order_by_asc(database::Column::ServerId)
                .into_tuple()
                .all(tx)
                .await?;
            for (server, name) in &named {
                limit::hold_name(tx, limit::DATABASE_NAME, server, name).await?;
            }
            let rows = database::Entity::find()
                .filter(database::Column::Id.is_in(ids))
                .order_by_asc(database::Column::Name)
                .lock_exclusive()
                .all(tx)
                .await?;
            if let Some(made) = rows
                .iter()
                .find(|row| row.origin != database::ORIGIN_ADOPTED)
            {
                return Err(KeelError::conflict(ERROR_MADE)
                    .field("ids")
                    .param("name", made.name.as_str()));
            }
            refuse_other_rights(tx, &rows).await?;
            let mut freed: BTreeMap<String, i32> = BTreeMap::new();
            for row in &rows {
                *freed.entry(row.server_id.clone()).or_default() += 1;
            }
            let released = database::Entity::delete_many()
                .filter(database::Column::Id.is_in(rows.into_iter().map(|row| row.id)))
                .exec(tx)
                .await?
                .rows_affected;
            call.after_commit(move |ctx| async move {
                for (server, released) in &freed {
                    correct(ctx.db()?, server, *released).await?;
                }
                Ok(())
            });
            Ok(Released { released })
        })
}

pub(crate) fn user_release() -> FunctionDef {
    function::<Release, Released>(USER_RELEASE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Release>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let named: Vec<(String, String)> = login::Entity::find()
                .select_only()
                .column(login::Column::ServerId)
                .column(login::Column::Name)
                .filter(login::Column::Id.is_in(ids.iter().cloned()))
                .order_by_asc(login::Column::Name)
                .order_by_asc(login::Column::ServerId)
                .into_tuple()
                .all(tx)
                .await?;
            for (server, name) in &named {
                limit::hold_name(tx, limit::LOGIN_NAME, server, name).await?;
            }
            let rows = login::Entity::find()
                .filter(login::Column::Id.is_in(ids))
                .order_by_asc(login::Column::Name)
                .lock_exclusive()
                .all(tx)
                .await?;
            if let Some(made) = rows.iter().find(|row| row.origin != login::ORIGIN_ADOPTED) {
                return Err(KeelError::conflict(ERROR_USER_MADE)
                    .field("ids")
                    .param("name", made.name.as_str()));
            }
            let effects = Effects::of(&call)?;
            let accounts: BTreeSet<&str> = rows.iter().map(|row| row.account_id.as_str()).collect();
            let mut serving = BTreeSet::new();
            for account in accounts {
                if effects.in_service(tx, account).await? {
                    serving.insert(account);
                }
            }
            if let Some(locked) = rows.iter().find(|row| {
                row.state == login::STATE_SUSPENDED
                    || row.behind
                    || !serving.contains(row.account_id.as_str())
            }) {
                return Err(KeelError::validation(ERROR_LOCKED)
                    .field("ids")
                    .param("name", locked.name.as_str()));
            }
            refuse_rights_elsewhere(tx, &rows).await?;
            let released = login::Entity::delete_many()
                .filter(login::Column::Id.is_in(rows.into_iter().map(|row| row.id)))
                .exec(tx)
                .await?
                .rows_affected;
            Ok(Released { released })
        })
}

async fn refuse_other_rights(tx: &Db, rows: &[database::Model]) -> Result<()> {
    let grants = grant::Entity::find()
        .filter(grant::Column::DatabaseId.is_in(rows.iter().map(|row| row.id.as_str())))
        .all(tx)
        .await?;
    let names: BTreeMap<String, String> = login::Entity::find()
        .filter(login::Column::Id.is_in(grants.iter().map(|grant| grant.database_user_id.as_str())))
        .all(tx)
        .await?
        .into_iter()
        .map(|login| (login.id, login.name))
        .collect();
    for row in rows {
        let holders: BTreeSet<&str> = grants
            .iter()
            .filter(|grant| grant.database_id == row.id)
            .filter_map(|grant| names.get(&grant.database_user_id))
            .map(String::as_str)
            .filter(|name| row.owner_role.as_deref() != Some(*name))
            .collect();
        if !holders.is_empty() {
            return Err(KeelError::validation(ERROR_RIGHTS)
                .field("ids")
                .param("name", row.name.as_str())
                .param("logins", holders.into_iter().collect::<Vec<_>>().join(", ")));
        }
    }
    Ok(())
}

async fn refuse_rights_elsewhere(tx: &Db, rows: &[login::Model]) -> Result<()> {
    let grants = grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.is_in(rows.iter().map(|row| row.id.as_str())))
        .all(tx)
        .await?;
    let bases: BTreeMap<String, database::Model> = database::Entity::find()
        .filter(database::Column::Id.is_in(grants.iter().map(|grant| grant.database_id.as_str())))
        .all(tx)
        .await?
        .into_iter()
        .map(|base| (base.id.clone(), base))
        .collect();
    for row in rows {
        let reached: BTreeSet<&str> = grants
            .iter()
            .filter(|grant| grant.database_user_id == row.id)
            .filter_map(|grant| bases.get(&grant.database_id))
            .filter(|base| base.owner_role.as_deref() != Some(row.name.as_str()))
            .map(|base| base.name.as_str())
            .collect();
        if !reached.is_empty() {
            return Err(KeelError::validation(ERROR_USER_RIGHTS)
                .field("ids")
                .param("name", row.name.as_str())
                .param(
                    "databases",
                    reached.into_iter().collect::<Vec<_>>().join(", "),
                ));
        }
    }
    Ok(())
}
