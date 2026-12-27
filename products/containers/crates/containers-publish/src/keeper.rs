use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_containers_core::api::Publications;

use crate::api::{Forgetting, Websites};
use crate::entity::publication;

const NOT_STARTED: &str = "containers.publication.error.not_started";
const PUBLISHED: &str = "containers.publication.error.unpublish_first";
const PUBLISHED_OFF: &str = "containers.publication.error.unpublish_first_off";

#[derive(Default)]
pub(crate) struct Keeper(OnceLock<Arc<dyn Websites>>);

impl Keeper {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.0
            .set(ctx.require::<dyn Websites>()?)
            .map_err(|_| KeelError::internal(NOT_STARTED))
    }
}

#[async_trait]
impl Publications for Keeper {
    async fn free(&self, tx: &Db, server: &str, container: &str) -> Result<()> {
        let domains: Vec<String> = publication::Entity::find()
            .filter(publication::Column::ServerId.eq(server))
            .filter(publication::Column::Container.eq(container))
            .order_by_asc(publication::Column::Domain)
            .all(tx)
            .await?
            .into_iter()
            .map(|row| row.domain)
            .collect();
        if domains.is_empty() {
            return Ok(());
        }
        let websites = self
            .0
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let key = if websites.is_here() {
            PUBLISHED
        } else {
            PUBLISHED_OFF
        };
        Err(KeelError::conflict(key)
            .param("name", container)
            .param("domain", domains.join(", ")))
    }
}

pub(crate) struct Rows;

#[async_trait]
impl Forgetting for Rows {
    async fn of_sites(&self, tx: &Db, sites: &[String]) -> Result<bool> {
        let gone = publication::Entity::delete_many()
            .filter(publication::Column::SiteId.is_in(sites.iter().map(String::as_str)))
            .exec(tx)
            .await?;
        Ok(gone.rows_affected > 0)
    }
}
