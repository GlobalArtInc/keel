use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Select};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions};
use keel_containers_core::api::{Subject, subject_named, subjects_named};
use keel_containers_servers::api::Servers;
use keel_system::cron::api::{CronJob, JobRun, JobRunExt, owner};

use crate::api::{Asking, Deed, Websites};
use crate::asker::Asker;
use crate::change::{NOT_FOUND, Nothing, Opening, Pick, held, is_local, lead};
use crate::entity::{LEAVING, publication};
use crate::keeper::Keeper;
use crate::{MANAGE, READ, port};

const FOLLOW: &str = "containers.publication.follow";
const BEHIND: &str = "containers.publication.behind";
const JOB: &str = "containers.publication.catch_up";
const EVERY_FIVE_MINUTES: &str = "*/5 * * * *";
const CONTAINER: &str = "container";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPublicationFollowed"
)]
struct Followed {
    target: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPublicationBehind")]
struct Behind {
    ids: Vec<String>,
}

pub(crate) fn follow() -> FunctionDef {
    function::<Pick, Followed>(FOLLOW)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .audit_result()
        .handler(|call: Call<Pick>| async move {
            let target = followed(&call).await?;
            Ok(Followed { target })
        })
}

async fn followed(call: &Call<Pick>) -> Result<Option<String>> {
    let row = match held(call, &call.params().id).await {
        Ok(row) => row,
        Err(error) if error.key() == NOT_FOUND => return Ok(None),
        Err(error) => return Err(error),
    };
    let name = row.container.as_deref().unwrap_or_default();
    let Some(found) = subject_named(call, &row.server_id, name).await? else {
        return Ok(None);
    };
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    let is_local = is_local(call, &found).await?;
    match moved(websites.as_ref(), &asker, is_local, &row, &found).await? {
        Some(to) => {
            let row = lead(call, websites.as_ref(), &asker, row, found, to).await?;
            Ok(Some(row.target))
        }
        None => Ok(None),
    }
}

pub(crate) fn behind() -> FunctionDef {
    function::<Nothing, Behind>(BEHIND)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let ids = left_behind(&call).await?;
            Ok(Behind { ids })
        })
}

async fn left_behind(call: &Call<Nothing>) -> Result<Vec<String>> {
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    if !websites.may(&asker, Deed::Retarget) {
        return Ok(Vec::new());
    }
    let Some(server) = call.require::<dyn Servers>()?.local(call.db()).await? else {
        return Ok(Vec::new());
    };
    let rows = live()
        .filter(publication::Column::ServerId.eq(server.id.as_str()))
        .order_by_asc(publication::Column::Id)
        .all(call.db())
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.container.as_deref())
        .collect();
    let found: HashMap<String, Subject> = subjects_named(call, &server.id, &names)
        .await?
        .into_iter()
        .map(|found| (found.name.clone(), found))
        .collect();
    let mut ids = Vec::new();
    for row in &rows {
        let Some(found) = row.container.as_ref().and_then(|name| found.get(name)) else {
            continue;
        };
        let to = moved(websites.as_ref(), &asker, server.local, row, found).await?;
        if to.is_some() {
            ids.push(row.id.clone());
        }
    }
    Ok(ids)
}

fn live() -> Select<publication::Entity> {
    publication::Entity::find()
        .filter(publication::Column::Container.is_not_null())
        .filter(publication::Column::State.ne(LEAVING))
}

async fn moved(
    websites: &dyn Websites,
    asking: &dyn Asking,
    is_local: bool,
    row: &publication::Model,
    found: &Subject,
) -> Result<Option<Opening>> {
    if row.is_leaving()
        || found.is_leaving
        || found.is_busy
        || !websites.may(asking, Deed::Retarget)
    {
        return Ok(None);
    }
    let port = port::number(row.port);
    let Some(target) = port::tcp(found).remove(&port).flatten() else {
        return Ok(None);
    };
    if target == row.target {
        return Ok(None);
    }
    let open = port::open(websites, asking, is_local, found).await?;
    Ok(open.contains(&port).then_some(Opening { port, target }))
}

pub(crate) async fn after_poll(call: Call<Value>) -> Result<()> {
    if call.params()[CONTAINER] == json!(true) {
        catch_up_after_commit(&call).await?;
    }
    Ok(())
}

pub(crate) async fn after_operation(call: Call<Value>) -> Result<()> {
    catch_up_after_commit(&call).await
}

async fn catch_up_after_commit(call: &Call<Value>) -> Result<()> {
    if live().one(call.db()).await?.is_none() {
        return Ok(());
    }
    let caller = call.require::<dyn Caller>()?;
    call.after_commit(move |ctx| async move { catch_up(caller.as_ref(), ctx.request_id()).await });
    Ok(())
}

pub(crate) fn job(keeper: Arc<Keeper>) -> CronJob {
    CronJob::new(JOB, EVERY_FIVE_MINUTES, move |run: JobRun| {
        let keeper = Arc::clone(&keeper);
        async move {
            keeper.forget_ports().await?;
            let caller = run.caller();
            catch_up(caller.as_ref(), &run.request_id()).await
        }
    })
}

async fn catch_up(caller: &dyn Caller, request_id: &str) -> Result<()> {
    let options = || CallerOptions {
        request_id: Some(request_id.to_owned()),
        task: None,
    };
    let answer = caller.call(owner(), BEHIND, json!({}), options()).await?;
    let Behind { ids } = serde_json::from_value(answer)?;
    let mut first = None;
    let mut failed = Vec::new();
    for id in ids {
        let params = json!({ "id": id });
        if let Err(error) = caller.call(owner(), FOLLOW, params, options()).await {
            first.get_or_insert(error);
            failed.push(id);
        }
    }
    match first {
        Some(error) => Err(error.param("publications", failed)),
        None => Ok(()),
    }
}
