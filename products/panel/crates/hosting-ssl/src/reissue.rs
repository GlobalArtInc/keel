use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, TransactionTrait,
};
use keel::sdk::system::{ContextExt, TaskRunner};
use keel::types::ErrorCode;
use keel_hosting_web::api::Sites;
use keel_system::cron::api::CronJob;

use crate::certificate::{self, KIND_ACME, KIND_UPLOADED, STATE_ERROR, STATE_PENDING};
use crate::confirm::AWAITED;
use crate::functions::{Nothing, Renewing, ordered, paused};
use crate::install::{Store, origin, parse_id};

const REISSUE: &str = "hosting.certificate.reissue";
const SCHEDULE: &str = "*/10 * * * *";
const AT_ONCE: u64 = 10;
const PAUSE_MAX_HOURS: i64 = 24;
const INTERRUPTED: &str = "hosting.certificate.error.interrupted";
const NO_DATABASE: &str = "keel.error.service_missing";
const UPLOAD_INTERRUPTED: &str = "hosting.certificate.error.upload_interrupted";

pub(crate) fn job() -> CronJob {
    CronJob::new(REISSUE, SCHEDULE, |run| async move {
        run.invoke(REISSUE, json!({})).await.map(drop)
    })
}

pub(crate) async fn interrupted(ctx: &Context, store: &Store) -> Result<()> {
    let now = store.now()?;
    for (kind, reason, reissue_at) in [
        (KIND_ACME, INTERRUPTED, Some(now)),
        (KIND_UPLOADED, UPLOAD_INTERRUPTED, None),
    ] {
        let moved = certificate::Entity::update_many()
            .col_expr(certificate::Column::State, Expr::value(STATE_ERROR))
            .col_expr(certificate::Column::Error, Expr::value(reason))
            .col_expr(certificate::Column::ReissueAt, Expr::value(reissue_at))
            .col_expr(certificate::Column::UpdatedAt, Expr::value(now))
            .filter(certificate::Column::Kind.eq(kind))
            .filter(certificate::Column::State.eq(STATE_PENDING))
            .filter(certificate::Column::Installed.is_null())
            .filter(certificate::Column::Error.is_null())
            .filter(certificate::Column::ReissueAt.is_null())
            .exec(&ctx.db())
            .await?
            .rows_affected;
        if moved > 0 {
            tracing::warn!(
                rows = moved,
                kind,
                "certificates were still pending when the panel started; the process that made them is gone"
            );
        }
    }
    Ok(())
}

pub(crate) fn pause(tries: i32) -> Duration {
    Duration::hours((1_i64 << tries.clamp(0, 5)).min(PAUSE_MAX_HOURS))
}

pub(crate) fn reissue(store: Arc<Store>) -> FunctionDef {
    function::<Nothing, Renewing>(REISSUE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(move |call: Call<Nothing>| {
            let store = Arc::clone(&store);
            async move {
                Ok(Renewing {
                    renewing: order_due(&call, &store).await?,
                })
            }
        })
}

async fn order_due(call: &Call<Nothing>, store: &Store) -> Result<u64> {
    if paused(call)? {
        return Ok(0);
    }
    let db = call.db();
    let now = store.now()?;
    let due = certificate::Entity::find()
        .filter(certificate::Column::Installed.is_null())
        .filter(certificate::Column::ReissueAt.lte(now))
        .order_by_asc(certificate::Column::ReissueAt)
        .all(db)
        .await?;
    let sites = call.require::<dyn Sites>()?;
    let runner = call.require::<dyn TaskRunner>()?;
    let mut spawned = 0;
    for row in due {
        if spawned == AT_ONCE {
            break;
        }
        let by = origin(call.principal(), call.request_id());
        match sites.served(db, by, &parse_id(&row.site_id)?).await {
            Ok(Some(_)) => {}
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    domain = row.domain,
                    error = %error,
                    "the host agent did not say whether the site of a certificate is served, so nothing is ordered for it yet"
                );
                if error.code() == ErrorCode::Unavailable {
                    break;
                }
                continue;
            }
        }
        if !take_standing(db, &*sites, &row, now).await? {
            continue;
        }
        runner
            .spawn(ordered(&row.id, true, call.principal(), call.request_id()))
            .await?;
        spawned += 1;
    }
    Ok(spawned)
}

async fn take_standing(
    db: &Db,
    sites: &dyn Sites,
    row: &certificate::Model,
    now: DateTime<Utc>,
) -> Result<bool> {
    let missing = || KeelError::internal(NO_DATABASE).param("service", "database");
    let tx = Db::from_transaction(db.connection().ok_or_else(missing)?.begin().await?);
    let taken = match sites.claim(&tx, &parse_id(&row.site_id)?).await {
        Ok(()) => take(&tx, row, now).await?,
        Err(error) if matches!(error.code(), ErrorCode::Conflict | ErrorCode::NotFound) => {
            tracing::debug!(
                domain = row.domain,
                error = error.key(),
                "the site of a certificate is being deleted, so nothing is ordered for it"
            );
            false
        }
        Err(error) => return Err(error),
    };
    tx.into_transaction()
        .ok()
        .flatten()
        .ok_or_else(missing)?
        .commit()
        .await?;
    Ok(taken)
}

pub(crate) async fn take<C: ConnectionTrait>(
    db: &C,
    row: &certificate::Model,
    now: DateTime<Utc>,
) -> Result<bool> {
    Ok(certificate::Entity::update_many()
        .col_expr(
            certificate::Column::ReissueAt,
            Expr::value(Some(now + pause(row.reissue_tries))),
        )
        .col_expr(
            certificate::Column::ReissueTries,
            Expr::value(row.reissue_tries.saturating_add(1)),
        )
        .col_expr(certificate::Column::State, Expr::value(STATE_PENDING))
        .col_expr(certificate::Column::Error, Expr::value(AWAITED))
        .col_expr(certificate::Column::UpdatedAt, Expr::value(now))
        .filter(certificate::Column::Id.eq(row.id.as_str()))
        .filter(certificate::Column::Installed.is_null())
        .filter(certificate::Column::ReissueAt.eq(row.reissue_at))
        .filter(certificate::Column::UpdatedAt.eq(row.updated_at))
        .exec(db)
        .await?
        .rows_affected
        > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_between_orders_doubles_from_an_hour_to_a_day() {
        let hours: Vec<i64> = [0, 1, 2, 3, 4, 5, 6, i32::MAX]
            .into_iter()
            .map(|tries| pause(tries).num_hours())
            .collect();
        assert_eq!(hours, [1, 2, 4, 8, 16, 24, 24, 24]);
    }
}
