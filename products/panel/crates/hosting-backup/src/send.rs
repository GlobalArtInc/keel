use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel::sdk::system::{TaskRunner, TaskSpec};
use keel_system::backup::api::{Copies, held};
use keel_system::cron::api::owner;

use crate::away::{SOURCE, parcel};
use crate::config::BackupConfig;
use crate::count::surplus;
use crate::ops::Vouched;
use crate::plan::{Plan, Remote};
use crate::run::SITE_ROW;
use crate::seat::{Attempt, Kept, Remedy};
use crate::tend::TEND;
use crate::{MANAGE, backup, rule, schedule};

const SEND: &str = "hosting.backup.send";
const NOTHING: &str = "hosting.backup.error.nothing_to_send";
const SURPLUS: &str = "hosting.backup.error.surplus";
const NO_STORAGE: &str = "hosting.backup.error.plan_without_storage";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Asked {
    sent: usize,
}

async fn planned(tx: &Db, rows: &[backup::Model]) -> Result<BTreeMap<String, Remote>> {
    let sites: BTreeSet<&str> = rows.iter().map(|row| row.site_id.as_str()).collect();
    let rule = rule::of_sites().one(tx).await?;
    let exceptions = schedule::Entity::find()
        .filter(schedule::Column::SiteId.is_in(sites.iter().copied()))
        .all(tx)
        .await?;
    Ok(sites
        .into_iter()
        .filter_map(|site| {
            let own = exceptions.iter().find(|own| own.site_id == site);
            let remote = Plan::of(rule.as_ref(), own).remote?;
            Some((site.to_owned(), remote))
        })
        .collect())
}

async fn standing(
    tx: &Db,
    copies: &dyn Copies,
    ids: &[String],
    planned: &BTreeMap<String, Remote>,
) -> Result<BTreeSet<String>> {
    let known = copies.of(tx, SOURCE, ids).await?;
    let storages: BTreeSet<String> = known
        .into_iter()
        .map(|copy| copy.storage_id)
        .chain(planned.values().map(|remote| remote.storage.clone()))
        .collect();
    let storages: Vec<String> = storages.into_iter().collect();
    let standing = held(tx, &storages).await?;
    Ok(standing.into_iter().map(|storage| storage.id).collect())
}

fn vouched(row: &backup::Model) -> Option<Vouched> {
    Some(Vouched {
        digest: row.digest.clone()?,
        bytes: u64::try_from(row.bytes?).ok()?,
        tag: row.tag.clone()?,
    })
}

async fn tend_soon<P>(call: &Call<P>) -> Result<()> {
    let runner = call.require::<dyn TaskRunner>()?;
    let task = runner
        .enqueue(
            call.tx()?,
            TaskSpec {
                function: TEND.to_owned(),
                params: json!({}),
                principal: owner(),
                class: TEND.to_owned(),
                sequence: Vec::new(),
                resumable: false,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(())
}

type Fresh<'a> = (&'a backup::Model, &'a Remote, Remedy);

async fn refuse_surplus(
    tx: &Db,
    copies: &dyn Copies,
    fresh: &[Fresh<'_>],
    arriving: &BTreeSet<String>,
) -> Result<()> {
    let sites: BTreeSet<&str> = fresh
        .iter()
        .map(|(row, _, _)| row.site_id.as_str())
        .collect();
    for site in sites {
        let extra = surplus(tx, copies, site, arriving).await?;
        if let Some((row, remote, _)) = fresh.iter().find(|(row, _, _)| extra.contains(&row.id)) {
            return Err(KeelError::conflict(SURPLUS)
                .param("site", row.domain.as_str())
                .param("count", remote.keep));
        }
    }
    Ok(())
}

async fn sent(call: &Call<Batch>) -> Result<Asked> {
    let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
    let config = call.config::<BackupConfig>()?;
    let copies = call.require::<dyn Copies>()?;
    let now = call.require::<dyn Clock>()?.now();
    let tx = call.tx()?;
    let rows = backup::Entity::find()
        .filter(backup::Column::Id.is_in(&ids))
        .order_by_asc(backup::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    let planned = planned(tx, &rows).await?;
    let standing = standing(tx, copies.as_ref(), &ids, &planned).await?;
    let kept = Kept::of(tx, copies.as_ref(), &ids).await?;
    let mut arriving = BTreeSet::new();
    let mut on_the_way = Vec::new();
    let mut fresh = Vec::new();
    let mut is_tended = false;
    for row in &rows {
        let attempt = Attempt::of(row);
        let Some(remedy) = kept.seat(&attempt).remedy() else {
            continue;
        };
        arriving.insert(row.id.clone());
        if remedy == Remedy::Hurry {
            on_the_way.push(row.id.clone());
            continue;
        }
        is_tended |= remedy == Remedy::Tend;
        let remote = planned
            .get(&row.site_id)
            .filter(|remote| standing.contains(&remote.storage))
            .ok_or_else(|| KeelError::conflict(NO_STORAGE).param("site", row.domain.as_str()))?;
        fresh.push((row, remote, remedy));
    }
    if arriving.is_empty() {
        return Err(KeelError::conflict(NOTHING));
    }
    refuse_surplus(tx, copies.as_ref(), &fresh, &arriving).await?;
    copies.hurry(tx, SOURCE, &on_the_way).await?;
    for (row, remote, remedy) in fresh {
        if remedy == Remedy::Queue {
            let vouched = vouched(row)
                .ok_or_else(|| KeelError::internal(SITE_ROW).param("site", row.site_id.as_str()))?;
            let path = PathBuf::from(config.archive_path(&row.file));
            copies
                .queue(tx, &remote.storage, parcel(row, &vouched, path)?)
                .await?;
        }
        backup::Entity::update_many()
            .set(backup::ActiveModel {
                storage_id: Set(Some(remote.storage.clone())),
                unsent: Set(None),
                updated_at: Set(now),
                ..Default::default()
            })
            .filter(backup::Column::Id.eq(row.id.as_str()))
            .exec(tx)
            .await?;
    }
    if is_tended {
        tend_soon(call).await?;
    }
    Ok(Asked {
        sent: arriving.len(),
    })
}

pub(crate) fn send() -> FunctionDef {
    function::<Batch, Asked>(SEND)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .owned::<backup::Entity>()
        .handler(|call: Call<Batch>| async move { sent(&call).await })
}
