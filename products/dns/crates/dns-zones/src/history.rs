use std::collections::VecDeque;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::FunctionBuilder;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::futures::stream;
use keel::sdk::sea_orm::sea_query::{Alias, Cond, Expr, JoinType, Query};
use keel::sdk::sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, Order, QueryResult, QuerySelect,
    QueryTrait, Statement,
};

use crate::functions::not_found;
use crate::zone;

pub(crate) const LOG: &str = "dns.zone.log";
const READ: &str = "dns.zone.read";
const BACKLOG: u64 = 200;
const KEEP: i64 = 500;
const POLL: Duration = Duration::from_secs(1);
const UNREADABLE: &str = "dns.zone.error.log";
const INFO: &str = "info";
const ERROR: &str = "error";

const INSERT: &str = "INSERT INTO dns_zone_log (zone_id, at, level, text) \
     VALUES ($1, clock_timestamp(), $2, $3)";
const PRUNE: &str = "DELETE FROM dns_zone_log WHERE zone_id = $1 AND id <= \
     (SELECT id FROM dns_zone_log WHERE zone_id = $1 ORDER BY id DESC OFFSET $2 LIMIT 1)";
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Watched {
    id: Id,
}

pub(crate) fn log() -> FunctionBuilder<Watched, LogLine> {
    function::<Watched, LogLine>(LOG)
        .access(Level::User, READ)
        .owned::<zone::Entity>()
        .ui(ObjectScreen::new("dns.zone.log.title"))
}

pub(crate) async fn tail(call: Call<Watched>) -> Result<Lines> {
    let db = call
        .db()
        .connection()
        .cloned()
        .ok_or_else(|| KeelError::unavailable(UNREADABLE))?;
    let zone = call.params().id.to_string();
    let scope = *call.account_scope();
    let backlog = read(&db, &scope, &zone, None)
        .await?
        .ok_or_else(not_found)?;
    let cursor = backlog.last().map_or(0, |(id, _)| *id);
    let follow = Follow {
        db,
        scope,
        zone,
        cursor,
        pending: backlog.into_iter().map(|(_, line)| line).collect(),
        failed: false,
    };
    Ok(Lines::new(stream::unfold(follow, Follow::next)))
}

pub(crate) async fn applied<C: ConnectionTrait>(db: &C, zone: &zone::Model) -> Result<()> {
    let text = format!("serial {} applied", zone.serial);
    record(db, &zone.id, INFO, &text).await
}

pub(crate) async fn failed<C: ConnectionTrait>(
    db: &C,
    zone: &zone::Model,
    detail: &str,
) -> Result<()> {
    let text = format!("serial {} failed: {detail}", zone.serial);
    record(db, &zone.id, ERROR, &text).await
}

async fn record<C: ConnectionTrait>(db: &C, zone: &str, level: &str, text: &str) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        INSERT,
        [zone.into(), level.into(), text.into()],
    ))
    .await?;
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        PRUNE,
        [zone.into(), KEEP.into()],
    ))
    .await?;
    Ok(())
}

struct Follow {
    db: DatabaseConnection,
    scope: AccountScope,
    zone: String,
    cursor: i64,
    pending: VecDeque<LogLine>,
    failed: bool,
}

impl Follow {
    async fn next(mut self) -> Option<(LogLine, Self)> {
        loop {
            if let Some(line) = self.pending.pop_front() {
                return Some((line, self));
            }
            if self.failed {
                return None;
            }
            keel::sdk::tokio::time::sleep(POLL).await;
            match read(&self.db, &self.scope, &self.zone, Some(self.cursor)).await {
                Ok(None) => return None,
                Ok(Some(fresh)) => {
                    if let Some((id, _)) = fresh.last() {
                        self.cursor = *id;
                    }
                    self.pending.extend(fresh.into_iter().map(|(_, line)| line));
                }
                Err(error) => {
                    self.failed = true;
                    self.pending.push_back(LogLine::new(
                        LogLevel::Error,
                        format!("the zone history could not be read: {error}"),
                    ));
                }
            }
        }
    }
}

async fn read(
    db: &DatabaseConnection,
    scope: &AccountScope,
    zone: &str,
    after: Option<i64>,
) -> Result<Option<Vec<(i64, LogLine)>>> {
    let held = scope
        .apply(zone::Entity::find_by_id(zone))
        .select_only()
        .column(zone::Column::Id)
        .into_query();
    let (log, holder) = (Alias::new("dns_zone_log"), Alias::new("held"));
    let of_log = |column: &str| (log.clone(), Alias::new(column));
    let order = if after.is_some() {
        Order::Asc
    } else {
        Order::Desc
    };
    let select = Query::select()
        .columns(["id", "at", "level", "text"].map(of_log))
        .from_subquery(held, holder.clone())
        .join(
            JoinType::LeftJoin,
            log.clone(),
            Cond::all()
                .add(Expr::col(of_log("zone_id")).equals((holder, Alias::new("id"))))
                .add_option(after.map(|cursor| Expr::col(of_log("id")).gt(cursor))),
        )
        .order_by(of_log("id"), order)
        .limit(BACKLOG)
        .to_owned();
    let rows = db.query_all(DbBackend::Postgres.build(&select)).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut lines = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.try_get::<Option<i64>>("", "id")?.is_some() {
            lines.push(line_of(row)?);
        }
    }
    if after.is_none() {
        lines.reverse();
    }
    Ok(Some(lines))
}

fn line_of(row: &QueryResult) -> Result<(i64, LogLine)> {
    let id: i64 = row.try_get("", "id")?;
    let at: DateTime<Utc> = row.try_get("", "at")?;
    let level: String = row.try_get("", "level")?;
    let text: String = row.try_get("", "text")?;
    let level = match level.as_str() {
        ERROR => LogLevel::Error,
        "warn" => LogLevel::Warn,
        _ => LogLevel::Info,
    };
    Ok((id, LogLine::new(level, text).at(at)))
}
