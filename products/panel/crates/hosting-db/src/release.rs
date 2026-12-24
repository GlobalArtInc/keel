use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use crate::unassigned::correct;
use crate::{FEATURE, database, login};

pub(crate) const RELEASE: &str = "hosting.database.release";
pub(crate) const USER_RELEASE: &str = "hosting.database.user.release";
const ERROR_MADE: &str = "hosting.database.error.made";
const ERROR_USER_MADE: &str = "hosting.database.error.user_made";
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
            let released = login::Entity::delete_many()
                .filter(login::Column::Id.is_in(rows.into_iter().map(|row| row.id)))
                .exec(tx)
                .await?
                .rows_affected;
            Ok(Released { released })
        })
}
