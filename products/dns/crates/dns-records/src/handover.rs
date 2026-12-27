use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel_dns_zones::api::ZoneHandover;

use crate::record;

pub(crate) struct Handover;

#[async_trait]
impl ZoneHandover for Handover {
    async fn hand_over(&self, db: &Db, zones: &[Id], account: &Id) -> Result<()> {
        record::Entity::update_many()
            .col_expr(record::Column::AccountId, Expr::value(account.to_string()))
            .filter(record::Column::ZoneId.is_in(zones.iter().map(ToString::to_string)))
            .exec(db)
            .await?;
        Ok(())
    }
}
