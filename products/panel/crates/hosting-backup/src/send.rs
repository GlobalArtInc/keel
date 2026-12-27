use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use keel::sdk::system::{TaskRunner, TaskSpec};
use keel_system::backup::api::{Copies, held};
use keel_system::cron::api::owner;

use crate::away::{SOURCE, parcel};
use crate::config::BackupConfig;
use crate::count::{Surplus, surplus};
use crate::ops::Vouched;
use crate::plan::storages_of;
use crate::run::SITE_ROW;
use crate::seat::{Attempt, Kept, Remedy};
use crate::sites::OfASite;
use crate::tend::TEND;
use crate::{MANAGE, backup};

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

async fn standing(
    tx: &Db,
    copies: &dyn Copies,
    ids: &[String],
    planned: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>> {
    let known = copies.of(tx, SOURCE, ids).await?;
    let storages: BTreeSet<String> = known
        .into_iter()
        .map(|copy| copy.storage_id)
        .chain(planned.values().cloned())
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

type Fresh<'a> = (&'a backup::Model, &'a String, Remedy);

async fn refuse_surplus(
    tx: &Db,
    copies: &dyn Copies,
    fresh: &[Fresh<'_>],
    chosen: &BTreeSet<String>,
) -> Result<()> {
    let sites: BTreeSet<&str> = fresh
        .iter()
        .map(|(row, _, _)| row.site_id.as_str())
        .collect();
    for site in sites {
        let Some(Surplus {
            copies: extra,
            keep,
        }) = surplus(tx, copies, &OfASite(site), chosen).await?
        else {
            continue;
        };
        if let Some((row, _, _)) = fresh.iter().find(|(row, _, _)| extra.contains(&row.id)) {
            return Err(KeelError::conflict(SURPLUS)
                .param("site", row.domain.as_str())
                .param("count", keep));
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
    let sites: BTreeSet<&str> = rows.iter().map(|row| row.site_id.as_str()).collect();
    let planned = storages_of(tx, &sites).await?;
    let standing = standing(tx, copies.as_ref(), &ids, &planned).await?;
    let kept = Kept::of(tx, copies.as_ref(), SOURCE, &ids).await?;
    let mut chosen = BTreeSet::new();
    let mut fresh = Vec::new();
    let mut tended = 0;
    for row in &rows {
        let attempt = Attempt::of(row);
        let Some(remedy) = kept.seat(&attempt).remedy() else {
            continue;
        };
        chosen.insert(row.id.clone());
        if remedy == Remedy::Hurry {
            continue;
        }
        tended += usize::from(remedy == Remedy::Tend);
        let storage = planned
            .get(&row.site_id)
            .filter(|storage| standing.contains(*storage))
            .ok_or_else(|| KeelError::conflict(NO_STORAGE).param("site", row.domain.as_str()))?;
        fresh.push((row, storage, remedy));
    }
    if chosen.is_empty() {
        return Err(KeelError::conflict(NOTHING));
    }
    refuse_surplus(tx, copies.as_ref(), &fresh, &chosen).await?;
    for (row, storage, remedy) in fresh {
        if remedy == Remedy::Queue {
            let vouched = vouched(row)
                .ok_or_else(|| KeelError::internal(SITE_ROW).param("site", row.site_id.as_str()))?;
            let path = PathBuf::from(config.archive_path(&row.file));
            copies
                .queue(tx, storage, parcel(row, &vouched, path)?)
                .await?;
        }
        backup::Entity::update_many()
            .set(backup::ActiveModel {
                storage_id: Set(Some(storage.clone())),
                unsent: Set(None),
                updated_at: Set(now),
                ..Default::default()
            })
            .filter(backup::Column::Id.eq(row.id.as_str()))
            .exec(tx)
            .await?;
    }
    let chosen: Vec<String> = chosen.into_iter().collect();
    let hurried = copies.hurry(tx, SOURCE, &chosen).await?;
    if tended > 0 {
        tend_soon(call).await?;
    }
    Ok(Asked {
        sent: hurried + tended,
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
