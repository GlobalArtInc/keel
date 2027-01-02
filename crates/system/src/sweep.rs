use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::{Db, Result};

pub(crate) const BATCH: i64 = 1_000;

pub(crate) async fn older(db: &Db, sql: &str, now: DateTime<Utc>, days: i64) -> Result<u64> {
    let before = now - Duration::days(days);
    let mut swept = 0;
    loop {
        let removed = db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [before.into(), BATCH.into()],
            ))
            .await?
            .rows_affected();
        if removed == 0 {
            return Ok(swept);
        }
        swept += removed;
    }
}
