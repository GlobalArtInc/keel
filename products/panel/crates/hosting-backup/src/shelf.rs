use keel::prelude::*;
use keel::sdk::Context;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Select};
use keel_system::backup::api::{Held, HeldCopies};

use crate::config::BackupConfig;
use crate::{STATE_ACTIVE, backup};

pub(crate) fn contribution() -> HeldCopies {
    HeldCopies::new("hosting_backup.archives", directory, |db| async move {
        let ready = backup::Entity::find()
            .filter(backup::Column::State.eq(STATE_ACTIVE))
            .filter(backup::Column::Local.eq(true));
        counted(&db, ready, backup::Column::CreatedAt).await
    })
}

fn directory(ctx: &Context) -> Result<String> {
    Ok(ctx.config::<BackupConfig>()?.archives_dir.clone())
}

pub(crate) async fn counted<E: EntityTrait>(
    db: &Db,
    ready: Select<E>,
    created_at: E::Column,
) -> Result<Held> {
    let (copies, bytes, last_at) = ready
        .select_only()
        .column_as(Expr::cust("COUNT(*)"), "copies")
        .column_as(Expr::cust("COALESCE(SUM(bytes), 0)::BIGINT"), "bytes")
        .column_as(created_at.max(), "last_at")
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
