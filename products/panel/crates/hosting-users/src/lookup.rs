use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};

use crate::api::{HostingUser, HostingUsers};
use crate::confirm::{MISSING, TAKEN};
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

    async fn unconfirmed(&self, db: &Db) -> Result<Vec<HostingUser>> {
        all(db, user::not_compared()).await
    }

    async fn absent(&self, db: &Db) -> Result<Vec<HostingUser>> {
        let absent = Condition::all()
            .add(user::Column::State.eq(user::STATE_ERROR))
            .add(user::Column::Error.is_in([MISSING, TAKEN]));
        all(db, absent).await
    }
}

async fn all(db: &Db, filter: Condition) -> Result<Vec<HostingUser>> {
    user::Entity::find()
        .filter(filter)
        .order_by_asc(user::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(hosting_user)
        .collect()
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
