use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::api::Databases;
use crate::database::{self, STATE_ACTIVE};
use crate::server::LOCAL;

pub(crate) struct Lookup;

impl Lookup {
    async fn named(db: &Db, account: &Id, user: &Id, local: bool) -> Result<Vec<String>> {
        let select = database::Entity::find()
            .filter(database::Column::AccountId.eq(account.to_string()))
            .filter(database::Column::UserId.eq(user.to_string()))
            .filter(database::Column::State.eq(STATE_ACTIVE));
        let select = if local {
            select.filter(database::Column::ServerId.eq(LOCAL))
        } else {
            select.filter(database::Column::ServerId.ne(LOCAL))
        };
        Ok(select
            .order_by_asc(database::Column::Name)
            .all(db)
            .await?
            .into_iter()
            .map(|row| row.name)
            .collect())
    }
}

#[async_trait]
impl Databases for Lookup {
    async fn of_user(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>> {
        Self::named(db, account, user, true).await
    }

    async fn elsewhere(&self, db: &Db, account: &Id, user: &Id) -> Result<Vec<String>> {
        Self::named(db, account, user, false).await
    }
}
