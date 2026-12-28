use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

use crate::api::{HostingUser, HostingUsers};
use crate::user;

pub(crate) struct Lookup;

#[async_trait]
impl HostingUsers for Lookup {
    async fn get(&self, db: &Db, id: &Id) -> Result<Option<HostingUser>> {
        user::Entity::find_by_id(id.to_string())
            .one(db)
            .await?
            .map(hosting_user)
            .transpose()
    }

    async fn named(&self, db: &Db, name: &str) -> Result<Option<HostingUser>> {
        user::Entity::find()
            .filter(user::Column::Name.eq(name))
            .one(db)
            .await?
            .map(hosting_user)
            .transpose()
    }

    async fn sole(&self, db: &Db, scope: &AccountScope) -> Result<Option<HostingUser>> {
        let mut rows = scope
            .apply(user::Entity::find())
            .order_by_asc(user::Column::Id)
            .limit(2)
            .all(db)
            .await?;
        if rows.len() == 1 {
            rows.pop().map(hosting_user).transpose()
        } else {
            Ok(None)
        }
    }
}

fn hosting_user(row: user::Model) -> Result<HostingUser> {
    let usable = user::usable(&row);
    let id = row
        .id
        .parse()
        .map_err(|_| KeelError::internal("hosting.user.error.id").param("id", row.id.as_str()))?;
    let account = row.account_id.parse().map_err(|_| {
        KeelError::internal("hosting.user.error.account").param("account", row.account_id.as_str())
    })?;
    Ok(HostingUser {
        id,
        account,
        name: row.name,
        home: row.home.filter(|_| usable),
        confirmed: row.confirmed,
    })
}
