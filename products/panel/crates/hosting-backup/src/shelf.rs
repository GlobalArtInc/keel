use keel::prelude::*;
use keel::sdk::Context;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_system::backup::api::{Held, HeldCopies};

use crate::config::BackupConfig;
use crate::{STATE_ACTIVE, backup};

pub(crate) fn contribution() -> HeldCopies {
    HeldCopies::new("hosting_backup.archives", directory, |db| async move {
        here(&db).await
    })
}

fn directory(ctx: &Context) -> Result<String> {
    Ok(ctx.config::<BackupConfig>()?.archives_dir.clone())
}

async fn here(db: &Db) -> Result<Held> {
    let (copies, bytes, last_at) = backup::Entity::find()
        .select_only()
        .column_as(Expr::cust("COUNT(*)"), "copies")
        .column_as(Expr::cust("COALESCE(SUM(bytes), 0)::BIGINT"), "bytes")
        .column_as(backup::Column::CreatedAt.max(), "last_at")
        .filter(backup::Column::State.eq(STATE_ACTIVE))
        .filter(backup::Column::Local.eq(true))
        .into_tuple::<(i64, i64, Option<DateTime<Utc>>)>()
        .one(db)
        .await?
        .unwrap_or_default();
    Ok(Held {
        copies: copies.unsigned_abs(),
        bytes: bytes.unsigned_abs(),
        last_at,
    })
}
