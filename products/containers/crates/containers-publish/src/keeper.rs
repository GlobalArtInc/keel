use std::collections::BTreeSet;
use std::sync::OnceLock;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::sea_orm::sea_query::{Expr, IntoCondition};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json;
use keel_containers_core::api::Publications;

use crate::api::{Asking, Forgetting, Websites};
use crate::entity::{LEAVING, publication};

const NOT_STARTED: &str = "containers.publication.error.not_started";
const PUBLISHED: &str = "containers.publication.error.unpublish_first";
const PUBLISHED_OFF: &str = "containers.publication.error.unpublish_first_off";
const STILL_LEAVING: &str = "containers.publication.error.still_leaving";
const REST: TimeDelta = TimeDelta::seconds(60);

struct Attached {
    websites: Arc<dyn Websites>,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
pub(crate) struct Keeper(OnceLock<Attached>);

impl Keeper {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        self.0
            .set(Attached {
                websites: ctx.require::<dyn Websites>()?,
                clock: ctx.require::<dyn Clock>()?,
            })
            .map_err(|_| KeelError::internal(NOT_STARTED))
    }
}

#[async_trait]
impl Publications for Keeper {
    async fn free(&self, tx: &Db, server: &str, container: &str) -> Result<()> {
        let rows = publication::Entity::find()
            .filter(publication::Column::ServerId.eq(server))
            .filter(publication::Column::Container.eq(container))
            .order_by_asc(publication::Column::Domain)
            .all(tx)
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let Attached { websites, clock } = self
            .0
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))?;
        let refused = |key: &str, holding: &[&publication::Model]| {
            let domains: Vec<&str> = holding.iter().map(|row| row.domain.as_str()).collect();
            Err(KeelError::conflict(key)
                .param("name", container)
                .param("domain", domains.join(", ")))
        };
        let live: Vec<&publication::Model> = rows.iter().filter(|row| !row.is_leaving()).collect();
        if !live.is_empty() {
            let key = if websites.is_here() {
                PUBLISHED
            } else {
                PUBLISHED_OFF
            };
            return refused(key, &live);
        }
        let unconfirmed: Vec<&publication::Model> =
            rows.iter().filter(|row| row.gone_at.is_none()).collect();
        if !websites.is_here() && !unconfirmed.is_empty() {
            return refused(PUBLISHED_OFF, &unconfirmed);
        }
        let now = clock.now();
        let resting: Vec<&publication::Model> = rows
            .iter()
            .filter(|row| row.gone_at.is_none_or(|gone| now - gone < REST))
            .collect();
        if !resting.is_empty() {
            return refused(STILL_LEAVING, &resting);
        }
        publication::Entity::delete_many()
            .filter(publication::Column::Id.is_in(rows.iter().map(|row| row.id.as_str())))
            .exec(tx)
            .await?;
        Ok(())
    }
}

pub(crate) struct Rows;

#[async_trait]
impl Forgetting for Rows {
    async fn leave(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<Vec<String>> {
        let of_sites = publication::Column::SiteId.is_in(sites.iter().map(String::as_str));
        leave(tx, of_sites, now).await
    }

    async fn gone(&self, tx: &Db, sites: &[String], now: DateTime<Utc>) -> Result<()> {
        let of_sites = publication::Column::SiteId.is_in(sites.iter().map(String::as_str));
        gone(tx, of_sites, now).await
    }
}

async fn leave(db: &Db, of: impl IntoCondition, now: DateTime<Utc>) -> Result<Vec<String>> {
    let rows = publication::Entity::update_many()
        .col_expr(publication::Column::State, Expr::value(LEAVING))
        .col_expr(publication::Column::Reason, Expr::value(None::<String>))
        .col_expr(publication::Column::UpdatedAt, Expr::value(now))
        .filter(of.into_condition())
        .filter(publication::Column::GoneAt.is_null())
        .exec_with_returning(db)
        .await?;
    Ok(rows.into_iter().map(|row| row.site_id).collect())
}

async fn gone(db: &Db, of: impl IntoCondition, now: DateTime<Utc>) -> Result<()> {
    publication::Entity::update_many()
        .col_expr(publication::Column::State, Expr::value(LEAVING))
        .col_expr(publication::Column::GoneAt, Expr::value(now))
        .col_expr(publication::Column::UpdatedAt, Expr::value(now))
        .filter(of.into_condition())
        .filter(publication::Column::GoneAt.is_null())
        .exec(db)
        .await?;
    Ok(())
}

pub(crate) async fn leave_account(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let now = call.require::<dyn Clock>()?.now();
    let of_account = publication::Column::AccountId.eq(account);
    leave(call.tx()?, of_account, now).await?;
    Ok(())
}

pub(crate) async fn forget_account(call: Call<Value>) -> Result<()> {
    if call.task().is_none() {
        return Ok(());
    }
    let account: Id = serde_json::from_value(call.params()["id"].clone())?;
    let clock = call.require::<dyn Clock>()?;
    call.after_commit(move |ctx| async move {
        let of_account = publication::Column::AccountId.eq(account.to_string());
        gone(ctx.db()?, of_account, clock.now()).await
    });
    Ok(())
}

pub(crate) async fn confirmed_gone(
    websites: &dyn Websites,
    asking: &dyn Asking,
    rows: &[publication::Model],
) -> Result<BTreeSet<String>> {
    let (known, unknown): (Vec<_>, Vec<_>) = rows
        .iter()
        .filter(|row| row.is_leaving())
        .partition(|row| row.gone_at.is_some());
    let mut gone: BTreeSet<String> = known.into_iter().map(|row| row.site_id.clone()).collect();
    if !unknown.is_empty() {
        let sites: Vec<String> = unknown.into_iter().map(|row| row.site_id.clone()).collect();
        gone.extend(websites.gone(asking, &sites).await?);
    }
    Ok(gone)
}
