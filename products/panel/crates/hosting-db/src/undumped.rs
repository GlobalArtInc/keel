use std::error::Error;
use std::io;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::{serde_json, tokio};
use keel_host::api::{HostExecutor, Origin};

use crate::database;
use crate::server::LOCAL;
use crate::sizes::SIZES_WAIT;
use crate::survey::{self, AgentList, bounded};

pub(crate) const SOURCE: &str = "hosting_database.undumped";
const FILE: &str = "databases.json";
const TURNED_OFF: &str = "turned_off";
const OMITTED: &str = "omitted";
const NOT_LOADED: &str = "the restore does not load the dumps of the archive";
const NO_DUMP: &str = "hosting.database.error.no_dump";
const LIST: &str = "hosting.database.error.undumped_list";

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Undumped {
    #[serde(default)]
    reason: String,
    databases: Vec<Value>,
}

pub(crate) async fn write(dir: &BackupDir) -> Result<()> {
    if dir.customer_data() {
        return Ok(());
    }
    let left = database::Entity::find()
        .filter(database::Column::ServerId.eq(LOCAL))
        .filter(database::Column::State.eq(database::STATE_ACTIVE))
        .order_by_asc(database::Column::Name)
        .all(dir.db())
        .await?;
    if left.is_empty() {
        return Ok(());
    }
    listed(&dir.path().join(FILE), OMITTED, &left).await
}

pub(crate) async fn record(dumps: &Path, left: &[database::Model]) -> Result<()> {
    let file = dumps.with_file_name(SOURCE).join(FILE);
    listed(&file, TURNED_OFF, left).await
}

async fn listed(file: &Path, reason: &str, left: &[database::Model]) -> Result<()> {
    let databases: Vec<Value> = left
        .iter()
        .map(|row| json!({ "id": row.id, "name": row.name }))
        .collect();
    let list = serde_json::to_vec_pretty(&json!({ "reason": reason, "databases": databases }))?;
    tokio::fs::write(file, list)
        .await
        .map_err(|error| unusable(file, error))
}

pub(crate) async fn mark(dir: &BackupDir) -> Result<()> {
    let marked = database::Entity::update_many()
        .col_expr(database::Column::Undumped, Expr::value(true))
        .filter(database::Column::ServerId.eq(LOCAL))
        .filter(database::Column::State.eq(database::STATE_ACTIVE))
        .exec(dir.db())
        .await?
        .rows_affected;
    let mut listed = 0;
    if let Some(left) = list_of(&dir.path().join(FILE)).await? {
        let reason = match left.reason.as_str() {
            OMITTED => "it was asked for without the data of customers",
            TURNED_OFF => "MariaDB was turned off when it was taken",
            _ => "this version does not know the reason",
        };
        listed = left.databases.len() as u64;
        tracing::warn!(
            databases = listed,
            reason,
            "the backup carries no dumps of these databases; those that MariaDB of this server does not have get an error once it runs"
        );
    }
    let unlisted = marked.saturating_sub(listed);
    if unlisted > 0 {
        tracing::warn!(
            databases = unlisted,
            reason = NOT_LOADED,
            "the content of these databases does not come back; those that MariaDB of this server does not have get an error once it runs"
        );
    }
    Ok(())
}

async fn list_of(file: &Path) -> Result<Option<Undumped>> {
    let text = match tokio::fs::read(file).await {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unusable(file, error)),
    };
    serde_json::from_slice(&text)
        .map(Some)
        .map_err(|error| unusable(file, error))
}

pub(crate) async fn check(
    host: &dyn HostExecutor,
    db: &Db,
    origin: Origin,
    now: DateTime<Utc>,
) -> Result<()> {
    if marked(db).await?.is_empty() {
        return Ok(());
    }
    let listed = bounded(SIZES_WAIT, survey::agent_list(host, origin)).await?;
    settle(db, &listed, now).await
}

pub(crate) async fn settle(db: &Db, listed: &AgentList, now: DateTime<Utc>) -> Result<()> {
    for row in marked(db).await? {
        let settled = database::Entity::update_many()
            .col_expr(database::Column::Undumped, Expr::value(false))
            .filter(database::Column::Id.eq(row.id.as_str()))
            .filter(database::Column::State.eq(row.state.as_str()));
        if row.state != database::STATE_ACTIVE || listed.holds(&row.name) {
            settled.exec(db).await?;
            continue;
        }
        let lost = settled
            .col_expr(database::Column::State, Expr::value(database::STATE_ERROR))
            .col_expr(database::Column::Error, Expr::value(NO_DUMP))
            .col_expr(
                database::Column::Detail,
                Expr::value(Option::<String>::None),
            )
            .col_expr(database::Column::OnHost, Expr::value(Some(false)))
            .col_expr(database::Column::UpdatedAt, Expr::value(now))
            .exec(db)
            .await?
            .rows_affected;
        if lost > 0 {
            tracing::warn!(
                database = row.name.as_str(),
                "the restore did not bring back a database and MariaDB does not have it"
            );
        }
    }
    Ok(())
}

async fn marked(db: &Db) -> Result<Vec<database::Model>> {
    Ok(database::Entity::find()
        .filter(database::Column::ServerId.eq(LOCAL))
        .filter(database::Column::Undumped.eq(true))
        .order_by_asc(database::Column::Name)
        .all(db)
        .await?)
}

fn unusable(file: &Path, error: impl Error + Send + Sync + 'static) -> KeelError {
    KeelError::internal(LIST)
        .param("file", file.display().to_string())
        .source(error)
}
