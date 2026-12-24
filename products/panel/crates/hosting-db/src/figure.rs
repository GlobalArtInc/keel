use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_hosting_users::api::{FIGURE_DATABASES, FigureSource, HostingUserFigure};

use crate::database;

struct Databases;

#[async_trait]
impl FigureSource for Databases {
    async fn counted(&self, db: &Db, users: &[Id]) -> Result<BTreeMap<Id, u64>> {
        let ids: Vec<String> = users.iter().map(ToString::to_string).collect();
        let rows = database::Entity::find()
            .select_only()
            .column(database::Column::UserId)
            .column_as(database::Column::Id.count(), "databases")
            .filter(database::Column::UserId.is_in(ids))
            .group_by(database::Column::UserId)
            .into_tuple::<(String, i64)>()
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(user, count)| Some((user.parse().ok()?, u64::try_from(count).ok()?)))
            .collect())
    }
}

pub(crate) fn databases() -> HostingUserFigure {
    HostingUserFigure::new(FIGURE_DATABASES, Arc::new(Databases))
}
