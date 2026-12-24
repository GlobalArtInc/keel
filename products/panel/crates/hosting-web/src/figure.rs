use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_hosting_users::api::{FIGURE_SITES, FigureSource, HostingUserFigure};

use crate::site;

struct Sites;

#[async_trait]
impl FigureSource for Sites {
    async fn counted(&self, db: &Db, users: &[Id]) -> Result<BTreeMap<Id, u64>> {
        let ids: Vec<String> = users.iter().map(ToString::to_string).collect();
        let rows = site::Entity::find()
            .select_only()
            .column(site::Column::UserId)
            .column_as(site::Column::Id.count(), "sites")
            .filter(site::Column::UserId.is_in(ids))
            .group_by(site::Column::UserId)
            .into_tuple::<(String, i64)>()
            .all(db)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(user, count)| Some((user.parse().ok()?, u64::try_from(count).ok()?)))
            .collect())
    }
}

pub(crate) fn sites() -> HostingUserFigure {
    HostingUserFigure::new(FIGURE_SITES, Arc::new(Sites))
}
