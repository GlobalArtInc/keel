use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use keel::sdk::serde_json::Map;
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::bind::BindProvider;
use crate::secondary::{self, MAX_BEHIND};
use crate::{FAILED, primary, zone};

pub(crate) const BEHIND_FOR: Duration = Duration::minutes(15);
pub(crate) const REPLICA_BEHIND: &str = "dns.replica.behind";
pub(crate) const REPLICA_CONFLICT: &str = "dns.replica.conflict";
pub(crate) const PRIMARY_FAILED: &str = "dns.primary.failed";
pub(crate) const SECONDARY_UNSEEN: &str = "dns.secondary.unseen";
pub(crate) const SECONDARY_BEHIND: &str = "dns.secondary.behind";
pub(crate) const SECONDARY_UNADDRESSED: &str = "dns.secondary.unaddressed";

const FAILING_FOR: Duration = Duration::minutes(10);
const UNSEEN_FOR: Duration = Duration::minutes(10);
const SHOWN: u8 = 5;
const LANGUAGE: &str = "en";
const UNKNOWN: &str = "dns.secondary.error.unknown";
const BEHIND: &str = "SELECT p.id, coalesce(p.panel, p.label) AS label, count(*) AS count, \
     (array_agg(r.name ORDER BY r.name))[1:$1] AS names \
     FROM dns_replica r JOIN dns_primary p ON p.id = r.primary_id \
     WHERE r.state = 'active' AND r.behind_since <= $2 \
     GROUP BY p.id, p.label, p.panel ORDER BY p.id";
const HELD: &str = "SELECT p.id, coalesce(p.panel, p.label) AS label, count(*) AS count, \
     (array_agg(r.name ORDER BY r.name))[1:$1] AS names \
     FROM dns_replica r JOIN dns_primary p ON p.id = r.primary_id \
     WHERE r.state = 'held' GROUP BY p.id, p.label, p.panel ORDER BY p.id";
const FAILING: &str = "SELECT id, coalesce(panel, label) AS label, error, error_params FROM dns_primary \
     WHERE error IS NOT NULL \
     AND (failed_at IS NULL OR error = $2 OR coalesce(synced_at, created_at) <= $1) ORDER BY id";

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Failed {
    name: String,
    error: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Replicas {
    label: String,
    count: i64,
    names: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Unseen {
    nameserver: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Unaddressed {
    panel: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Reported {
    nameserver: String,
    count: String,
    names: String,
}

pub(crate) fn source() -> ProblemSource {
    ProblemSource::new(FAILED, |db| async move { failed(&db).await })
}

pub(crate) fn health(bind: &Arc<BindProvider>) -> [ProblemSource; 6] {
    let unseen_by = Arc::clone(bind);
    let reported_by = Arc::clone(bind);
    let invited_by = Arc::clone(bind);
    let refused_by = Arc::clone(bind);
    [
        watched(bind, REPLICA_BEHIND, |db, now| async move {
            replicas(&db, REPLICA_BEHIND, BEHIND, Some(now - BEHIND_FOR)).await
        }),
        watched(bind, REPLICA_CONFLICT, |db, _| async move {
            replicas(&db, REPLICA_CONFLICT, HELD, None).await
        }),
        watched(bind, PRIMARY_FAILED, move |db, now| {
            let bind = Arc::clone(&refused_by);
            async move { primaries(&db, &bind, now).await }
        }),
        watched(bind, SECONDARY_UNSEEN, move |db, now| {
            let bind = Arc::clone(&unseen_by);
            async move { unseen(&db, &bind, now).await }
        }),
        watched(bind, SECONDARY_BEHIND, move |db, _| {
            let bind = Arc::clone(&reported_by);
            async move { reported(&db, &bind).await }
        }),
        watched(bind, SECONDARY_UNADDRESSED, move |db, _| {
            let bind = Arc::clone(&invited_by);
            async move { unaddressed(&db, &bind).await }
        }),
    ]
}

fn watched<F, Fut>(bind: &Arc<BindProvider>, id: &str, poll: F) -> ProblemSource
where
    F: Fn(Db, DateTime<Utc>) -> Fut + Send + Sync + Clone + 'static,
    Fut: Future<Output = Result<Vec<Raise>>> + Send + 'static,
{
    let bind = Arc::clone(bind);
    ProblemSource::new(id, move |db| {
        let bind = Arc::clone(&bind);
        let poll = poll.clone();
        async move { poll(db, bind.now()?).await }
    })
}

async fn failed(db: &Db) -> Result<Vec<Raise>> {
    let rows = zone::Entity::find()
        .filter(zone::Column::State.eq(zone::STATE_ERROR))
        .order_by_asc(zone::Column::Name)
        .all(db)
        .await?;
    let mut raises = Vec::with_capacity(rows.len());
    for row in rows {
        let account: Id = row.account_id.parse().map_err(|_| {
            KeelError::internal("dns.zone.error.account").param("account", row.account_id.as_str())
        })?;
        raises.push(
            Raise::new(FAILED, &row.id, Severity::Critical)
                .params(Failed {
                    name: row.name,
                    error: row.error.unwrap_or_default(),
                })?
                .account(account),
        );
    }
    Ok(raises)
}

async fn replicas(
    db: &Db,
    key: &str,
    sql: &str,
    since: Option<DateTime<Utc>>,
) -> Result<Vec<Raise>> {
    let mut values: Vec<keel::sdk::sea_orm::Value> = vec![i32::from(SHOWN).into()];
    values.extend(since.map(Into::into));
    let mut raises = Vec::new();
    for found in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?
    {
        let id: String = found.try_get("", "id")?;
        let names: Vec<String> = found.try_get("", "names")?;
        raises.push(Raise::new(key, &id, Severity::Warning).params(Replicas {
            label: found.try_get("", "label")?,
            count: found.try_get("", "count")?,
            names: names.join(", "),
        })?);
    }
    Ok(raises)
}

async fn primaries(db: &Db, bind: &BindProvider, now: DateTime<Utc>) -> Result<Vec<Raise>> {
    let mut raises = Vec::new();
    for found in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            FAILING,
            [(now - FAILING_FOR).into(), UNKNOWN.into()],
        ))
        .await?
    {
        let id: String = found.try_get("", "id")?;
        let mut params = match found.try_get::<Option<Value>>("", "error_params")? {
            Some(Value::Object(params)) => params,
            _ => Map::new(),
        };
        let label: String = found.try_get("", "label")?;
        let error: String = found.try_get("", "error")?;
        let error = primary::relayed(bind.texts()?, LANGUAGE, &error, &params)
            .map(|(key, _)| key.to_owned())
            .unwrap_or(error);
        params.insert("label".to_owned(), label.into());
        params.insert("error".to_owned(), error.into());
        raises.push(
            Raise::new(PRIMARY_FAILED, &id, Severity::Critical).params(Value::Object(params))?,
        );
    }
    Ok(raises)
}

async fn unseen(db: &Db, bind: &BindProvider, now: DateTime<Utc>) -> Result<Vec<Raise>> {
    let since = now - UNSEEN_FOR;
    let links = secondary::listed_links(bind.links()?, db).await?;
    let mut raises = Vec::new();
    for row in secondary::active(db).await? {
        if row.seen_at.unwrap_or(row.created_at) <= since {
            raises.push(
                Raise::new(SECONDARY_UNSEEN, &row.id, Severity::Warning).params(Unseen {
                    nameserver: secondary::panel_of(&row, links.get(&row.peer_id)),
                })?,
            );
        }
    }
    Ok(raises)
}

async fn reported(db: &Db, bind: &BindProvider) -> Result<Vec<Raise>> {
    let links = secondary::listed_links(bind.links()?, db).await?;
    let mut raises = Vec::new();
    for row in secondary::active(db).await? {
        if row.behind.is_empty() {
            continue;
        }
        let count = if row.behind.len() >= MAX_BEHIND {
            format!("{MAX_BEHIND}+")
        } else {
            row.behind.len().to_string()
        };
        let panel = secondary::panel_of(&row, links.get(&row.peer_id));
        let mut names = row.behind;
        names.sort();
        names.truncate(usize::from(SHOWN));
        raises.push(
            Raise::new(SECONDARY_BEHIND, &row.id, Severity::Warning).params(Reported {
                nameserver: panel,
                count,
                names: names.join(", "),
            })?,
        );
    }
    Ok(raises)
}

async fn unaddressed(db: &Db, bind: &BindProvider) -> Result<Vec<Raise>> {
    let invites: Vec<_> = secondary::invites(db)
        .await?
        .into_iter()
        .filter(|invite| invite.error.as_deref() == Some(secondary::ERROR_UNRESOLVED))
        .collect();
    if invites.is_empty() {
        return Ok(Vec::new());
    }
    let links = secondary::listed_links(bind.links()?, db).await?;
    let mut raises = Vec::new();
    for invite in invites {
        let Some(link) = invite.used_by.as_ref().and_then(|link| links.get(link)) else {
            continue;
        };
        raises.push(
            Raise::new(SECONDARY_UNADDRESSED, &invite.id, Severity::Warning).params(
                Unaddressed {
                    panel: secondary::link_panel(link),
                },
            )?,
        );
    }
    Ok(raises)
}
