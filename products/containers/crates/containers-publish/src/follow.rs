use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Select};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions};
use keel::sdk::tokio::sync::Mutex;
use keel_containers_core::api::{Subject, subject_named, subjects_named};
use keel_containers_servers::api::{Server, Servers};
use keel_system::cron::api::{CronJob, JobRun, JobRunExt, owner};

use crate::api::{Asking, DELETED, Deed, Forgetting, Websites};
use crate::asker::Asker;
use crate::change::{NOT_FOUND, Nothing, Opening, Pick, held, lead, server_of};
use crate::entity::{LEAVING, publication};
use crate::keeper::{Keeper, Rows};
use crate::port::Spot;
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

pub(crate) fn follow(keeper: Arc<Keeper>) -> FunctionDef {
    function::<Pick, Followed>(FOLLOW)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .internal()
        .audit_result()
        .handler(move |call: Call<Pick>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let target = followed(&call, &keeper).await?;
                Ok(Followed { target })
            }
        })
}

async fn followed(call: &Call<Pick>, keeper: &Keeper) -> Result<Option<String>> {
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
    let caller = call.require::<dyn Caller>()?;
    let server = server_of(call, &row.server_id).await?;
    let to = moved(
        websites.as_ref(),
        &asker,
        caller.as_ref(),
        &server,
        &row,
        &found,
    );
    let Some(to) = to.await? else {
        return Ok(None);
    };
    let tx = call.tx()?;
    let spot = Spot::Number(port::on_server(&to.target)?);
    if keeper
        .occupied(tx, &row.server_id, name, spot)
        .await?
        .is_some()
    {
        return Ok(None);
    }
    let site = row.site_id.clone();
    match lead(call, websites.as_ref(), &asker, row, found, to).await {
        Ok(row) => Ok(Some(row.target)),
        Err(error) if error.key() == NOT_FOUND => {
            let now = call.require::<dyn Clock>()?.now();
            Rows.gone(tx, &[site], now).await?;
            call.emit(DELETED, &json!({}))?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn behind(keeper: Arc<Keeper>) -> FunctionDef {
    function::<Nothing, Behind>(BEHIND)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .internal()
        .handler(move |call: Call<Nothing>| {
            let keeper = Arc::clone(&keeper);
            async move {
                let ids = left_behind(&call, &keeper).await?;
                Ok(Behind { ids })
            }
        })
}

async fn left_behind(call: &Call<Nothing>, keeper: &Keeper) -> Result<Vec<String>> {
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    if !websites.may(&asker, Deed::Retarget) {
        return Ok(Vec::new());
    }
    let caller = call.require::<dyn Caller>()?;
    let mut servers = call.require::<dyn Servers>()?.list(call.db()).await?;
    servers.sort_by_key(|server| !server.local);
    let mut ids = Vec::new();
    for server in &servers {
        let look = left_on(
            call,
            keeper,
            websites.as_ref(),
            &asker,
            caller.as_ref(),
            server,
            &mut ids,
        );
        if let Err(error) = look.await {
            tracing::warn!(
                server = server.name,
                %error,
                "the websites of a server were not checked; the next check comes within five minutes"
            );
        }
    }
    Ok(ids)
}

async fn left_on(
    call: &Call<Nothing>,
    keeper: &Keeper,
    websites: &dyn Websites,
    asking: &dyn Asking,
    caller: &dyn Caller,
    server: &Server,
    ids: &mut Vec<String>,
) -> Result<()> {
    for (row, found) in published_on(call, &server.id).await? {
        let to = moved(websites, asking, caller, server, &row, &found);
        let Some(to) = to.await? else {
            continue;
        };
        match is_open(call.db(), keeper, &found, &to).await {
            Ok(false) => {}
            Ok(true) | Err(_) => ids.push(row.id),
        }
    }
    Ok(())
}

async fn published_on(
    call: &Call<Nothing>,
    server: &str,
) -> Result<Vec<(publication::Model, Subject)>> {
    let rows = live()
        .filter(publication::Column::ServerId.eq(server))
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
    let found: HashMap<String, Subject> = subjects_named(call, server, &names)
        .await?
        .into_iter()
        .map(|found| (found.name.clone(), found))
        .collect();
    let mut published = Vec::with_capacity(rows.len());
    for row in rows {
        let found = row.container.as_ref().and_then(|name| found.get(name));
        if let Some(found) = found.cloned() {
            published.push((row, found));
        }
    }
    Ok(published)
}

async fn is_open(db: &Db, keeper: &Keeper, found: &Subject, to: &Opening) -> Result<bool> {
    let spot = Spot::Number(port::on_server(&to.target)?);
    keeper
        .confirm_on(db, &found.server, &found.name, spot)
        .await?;
    let occupied = keeper.occupied(db, &found.server, &found.name, spot);
    Ok(occupied.await?.is_none())
}

fn live() -> Select<publication::Entity> {
    publication::Entity::find()
        .filter(publication::Column::Container.is_not_null())
        .filter(publication::Column::State.ne(LEAVING))
}

async fn moved(
    websites: &dyn Websites,
    asking: &dyn Asking,
    caller: &dyn Caller,
    server: &Server,
    row: &publication::Model,
    found: &Subject,
) -> Result<Option<Opening>> {
    if row.is_leaving()
        || found.is_leaving
        || found.is_busy
        || !found.is_running
        || !websites.may(asking, Deed::Retarget)
    {
        return Ok(None);
    }
    let port = port::number(row.port);
    if port::leads(&found.ports, port, &row.target) {
        return Ok(None);
    }
    if port::targets(&found.ports, port, server).is_empty() {
        return Ok(None);
    }
    let mut fit = port::fit(websites, caller, server, found).await?;
    Ok(fit.remove(&port).map(|target| Opening { port, target }))
}

#[derive(Default)]
pub(crate) struct Passes {
    turn: Mutex<()>,
    is_asked: AtomicBool,
}

impl Passes {
    async fn ask(&self, caller: &dyn Caller, request_id: &str) -> Result<()> {
        self.is_asked.store(true, Ordering::SeqCst);
        together(self.go(caller, request_id).await)
    }

    async fn insist(&self, caller: &dyn Caller, request_id: &str) -> Result<()> {
        let own = {
            let _turn = self.turn.lock().await;
            self.is_asked.store(false, Ordering::SeqCst);
            catch_up(caller, request_id).await
        };
        let asked = self.go(caller, request_id).await;
        together([own].into_iter().chain(asked))
    }

    async fn go(&self, caller: &dyn Caller, request_id: &str) -> Vec<Result<()>> {
        let mut outcomes = Vec::new();
        while self.is_asked.load(Ordering::SeqCst) {
            let Ok(_turn) = self.turn.try_lock() else {
                break;
            };
            if self.is_asked.swap(false, Ordering::SeqCst) {
                outcomes.push(catch_up(caller, request_id).await);
            }
        }
        outcomes
    }
}

pub(crate) async fn after_poll(call: Call<Value>, passes: Arc<Passes>) -> Result<()> {
    if call.params()[CONTAINER] == json!(true) {
        catch_up_after_commit(&call, passes).await?;
    }
    Ok(())
}

pub(crate) async fn after_operation(call: Call<Value>, passes: Arc<Passes>) -> Result<()> {
    catch_up_after_commit(&call, passes).await
}

async fn catch_up_after_commit(call: &Call<Value>, passes: Arc<Passes>) -> Result<()> {
    if live().one(call.db()).await?.is_none() {
        return Ok(());
    }
    let caller = call.require::<dyn Caller>()?;
    call.after_commit(
        move |ctx| async move { passes.ask(caller.as_ref(), ctx.request_id()).await },
    );
    Ok(())
}

pub(crate) fn job(keeper: Arc<Keeper>, passes: Arc<Passes>) -> CronJob {
    CronJob::new(JOB, EVERY_FIVE_MINUTES, move |run: JobRun| {
        let (keeper, passes) = (Arc::clone(&keeper), Arc::clone(&passes));
        async move {
            let ports = keeper.sweep_ports().await;
            let rows = keeper.sweep_rows().await;
            let caller = run.caller();
            let caught = passes.insist(caller.as_ref(), &run.request_id()).await;
            together([ports, rows, caught])
        }
    })
}

fn together(outcomes: impl IntoIterator<Item = Result<()>>) -> Result<()> {
    let mut errors = outcomes.into_iter().filter_map(Result::err);
    let Some(first) = errors.next() else {
        return Ok(());
    };
    let others: Vec<String> = errors.map(|error| error.to_string()).collect();
    if others.is_empty() {
        Err(first)
    } else {
        Err(first.param("other", others.join("; ")))
    }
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use keel::sdk::futures::future::join_all;
    use keel::sdk::tokio::{self, task::yield_now};

    use super::*;

    #[derive(Default)]
    struct Panel {
        underway: AtomicUsize,
        looks: AtomicUsize,
        moves: AtomicUsize,
    }

    #[async_trait]
    impl Caller for Panel {
        async fn call(
            &self,
            _: Principal,
            func: &str,
            _: Value,
            _: CallerOptions,
        ) -> Result<Value> {
            assert_eq!(self.underway.fetch_add(1, Ordering::SeqCst), 0, "{func}");
            yield_now().await;
            self.underway.fetch_sub(1, Ordering::SeqCst);
            if func == FOLLOW {
                self.moves.fetch_add(1, Ordering::SeqCst);
                return Ok(json!({ "target": null }));
            }
            self.looks.fetch_add(1, Ordering::SeqCst);
            let is_moved = self.moves.load(Ordering::SeqCst) > 0;
            let ids = if is_moved { json!([]) } else { json!(["p1"]) };
            Ok(json!({ "ids": ids }))
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn servers_read_together_share_a_pass_and_a_website_moves_once() {
        let (panel, passes) = (Panel::default(), Passes::default());
        let asked = (0..5).map(|_| passes.ask(&panel, "req-1"));
        let (outcomes, job) = tokio::join!(join_all(asked), passes.insist(&panel, "req-2"));
        assert!(outcomes.iter().chain([&job]).all(Result::is_ok));
        assert_eq!(panel.moves.load(Ordering::SeqCst), 1);
        assert_eq!(panel.looks.load(Ordering::SeqCst), 2);
    }
}
