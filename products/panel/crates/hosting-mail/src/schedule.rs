use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Statement,
};
use keel::sdk::serde_json;
use keel_hosting_web::api::DnsProvider;
use keel_system::cron::api::CronJob;
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::component::COMPONENT;
use crate::key::{self, STATE_NEW, STATE_RETIRED, STATE_SIGNING};
use crate::lookup_dns::Resolver;
use crate::signing::Signing;
use crate::{domain, domains, mailbox, records};

const JOB: &str = "hosting.mail.sign";
const EVERY_MINUTE: &str = "* * * * *";
const PREPARE: &str = "hosting.mail.key.prepare";
const PUBLISH: &str = "hosting.mail.key.publish";
const RECONCILE: &str = "hosting.mail.sign.reconcile";
const PROBLEMS: &str = "hosting.mail.sign";
const LOST: &str = "hosting.mail.key.lost";
const FAILED: &str = "hosting.mail.sign.failed";
const LEFT_OUT: &str = "hosting.mail.sign.left_out";
const LIMITED: &str = "hosting.mail.mailbox.limited";
const INTERNAL: &str = "keel.error.internal";
const SERVER: &str = "server";
const LOOKS_FOR: Duration = Duration::from_secs(30);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailNothing")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailKeysDue")]
struct Due {
    keys: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailKeyPick")]
struct KeyPick {
    id: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingMailKeyPublished")]
struct Published {
    published: bool,
}

pub(crate) fn job() -> CronJob {
    CronJob::new(JOB, EVERY_MINUTE, |run| async move {
        let due: Due = serde_json::from_value(run.invoke(PREPARE, json!({})).await?)?;
        let mut outcome = Ok(());
        for id in due.keys {
            if let Err(error) = run.invoke(PUBLISH, json!({ "id": id })).await {
                tracing::warn!(key = id, error = %error, "the DKIM record of a mail domain was not placed; it is tried again");
                outcome = outcome.and(Err(error));
            }
        }
        run.invoke(RECONCILE, json!({})).await?;
        outcome
    })
}

pub(crate) fn prepare(signing: Arc<Signing>) -> FunctionDef {
    function::<Nothing, Due>(PREPARE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(move |call: Call<Nothing>| {
            let signing = Arc::clone(&signing);
            async move {
                let mut keys = Vec::new();
                if !paused(&call)? {
                    for id in signing.prepare(call.db()).await? {
                        if has_its_zone_here(&call, &id).await? {
                            keys.push(id);
                        }
                    }
                }
                Ok(Due { keys })
            }
        })
}

pub(crate) fn publish() -> FunctionDef {
    function::<KeyPick, Published>(PUBLISH)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<KeyPick>| async move {
            Ok(Published {
                published: placed(&call).await?,
            })
        })
}

pub(crate) fn reconcile(signing: Arc<Signing>) -> FunctionDef {
    function::<Nothing, Nothing>(RECONCILE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(move |call: Call<Nothing>| {
            let signing = Arc::clone(&signing);
            async move {
                if paused(&call)? {
                    signing.reconcile(call.db(), None).await;
                    return Ok(Nothing {});
                }
                match Resolver::system(LOOKS_FOR) {
                    Ok(dns) => signing.reconcile(call.db(), Some(dns.looks())).await,
                    Err(error) => {
                        signing.reconcile(call.db(), None).await;
                        return Err(error);
                    }
                }
                Ok(Nothing {})
            }
        })
}

async fn has_its_zone_here(call: &Call<Nothing>, id: &str) -> Result<bool> {
    let Some(found) = key::Entity::find_by_id(id).one(call.db()).await? else {
        return Ok(false);
    };
    match domain::Entity::find_by_id(found.domain_id)
        .one(call.db())
        .await?
    {
        Some(owner) => Ok(domains::holds_zone(call, &owner).await),
        None => Ok(false),
    }
}

fn paused<P>(call: &Call<P>) -> Result<bool> {
    Ok(call.require::<dyn Components>()?.paused(COMPONENT))
}

async fn placed(call: &Call<KeyPick>) -> Result<bool> {
    let tx = call.tx()?;
    let id = call.params().id.to_string();
    let Some(found) = key::Entity::find_by_id(id.as_str()).one(tx).await? else {
        return Ok(false);
    };
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        records::SERIALISE,
        [found.domain_id.as_str().into()],
    ))
    .await?;
    let waiting = key::Entity::find_by_id(id)
        .filter(key::Column::State.eq(STATE_NEW))
        .filter(key::Column::PublishedAt.is_null())
        .one(tx)
        .await?;
    let owner = domain::Entity::find_by_id(found.domain_id.as_str())
        .one(tx)
        .await?;
    let (Some(waiting), Some(owner)) = (waiting, owner) else {
        return Ok(false);
    };
    let zone = domains::site_zone(call, &owner)?;
    let dns = call.require::<dyn DnsProvider>()?;
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let record = records::signature(records::of(&waiting));
    let placement = records::place_within_limit(tx, dns.as_ref(), &invoke, &zone, &record).await?;
    let is_there = records::is_there(placement);
    if is_there {
        let now = call.require::<dyn Clock>()?.now();
        key::published(tx, &waiting.id, now).await?;
    }
    Ok(is_there)
}

pub(crate) fn problems(signing: Arc<Signing>) -> ProblemSource {
    ProblemSource::new(PROBLEMS, move |db| {
        let signing = Arc::clone(&signing);
        async move {
            let mut raises = lost(&db).await?;
            let seen = signing.seen();
            if let Some(detail) = seen.fault() {
                raises.push(
                    Raise::new(FAILED, SERVER, Severity::Warning)
                        .params(json!({ "detail": detail }))?,
                );
            }
            raises.extend(limited(&db, &signing, seen.limited()).await?);
            let count = seen.unsigned();
            if count > 0 {
                raises.push(
                    Raise::new(LEFT_OUT, SERVER, Severity::Warning)
                        .params(json!({ "count": count }))?,
                );
            }
            Ok(raises)
        }
    })
}

async fn limited(db: &Db, signing: &Signing, mailboxes: &[String]) -> Result<Vec<Raise>> {
    if mailboxes.is_empty() {
        return Ok(Vec::new());
    }
    let limit = signing.hourly_limit(db).await?;
    let rows = mailbox::Entity::find()
        .filter(mailbox::Column::Address.is_in(mailboxes))
        .order_by_asc(mailbox::Column::Id)
        .all(db)
        .await?;
    rows.into_iter()
        .map(|row| {
            let account: Id = row
                .account_id
                .parse()
                .map_err(|_| KeelError::internal(INTERNAL))?;
            Ok(Raise::new(LIMITED, &row.id, Severity::Warning)
                .params(json!({ "mailbox": row.address, "limit": limit }))?
                .account(account))
        })
        .collect()
}

async fn lost(db: &Db) -> Result<Vec<Raise>> {
    let gone: BTreeSet<String> = key::Entity::find()
        .select_only()
        .column(key::Column::DomainId)
        .filter(key::Column::State.eq(STATE_RETIRED))
        .filter(key::Column::Error.is_not_null())
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    let signed: BTreeSet<String> = key::Entity::find()
        .select_only()
        .column(key::Column::DomainId)
        .filter(key::Column::State.eq(STATE_SIGNING))
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let rows = domain::Entity::find()
        .filter(domain::Column::Id.is_in(gone.difference(&signed)))
        .order_by_asc(domain::Column::Id)
        .all(db)
        .await?;
    rows.into_iter()
        .map(|row| {
            let account = domains::account_of(&row)?;
            Ok(Raise::new(LOST, &row.id, Severity::Warning)
                .params(json!({ "domain": row.name }))?
                .account(account))
        })
        .collect()
}
