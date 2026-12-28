use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::IntoCondition;
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::system::{Caller, CallerOptions, TaskRunner, TaskSpec};
use keel::sdk::task::CANCELLED_KEY;
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskHandle, TaskStop, serde_json};
use keel::types::Scope;
use keel_hosting_db::api::{Databases, Failed, FailedKind};
use keel_hosting_users::api::{HostingTransfer, HostingUsers};
use keel_hosting_web::api::Sites;
use keel_system::backup::api::room_for;

use super::accept::GONE;
use super::plan::{Chosen, NONE, Outlook, Planned, Unasked, plan, read};
use super::row::{ActiveModel, Column, Entity, Model};
use super::{
    AT_REST, DONE, FAILED, PARTIAL, QUEUED, RUNNING, STOPPED, failed, finished, give_back,
    homeless, let_go, note, released,
};
use crate::run::{origin, restore};
use crate::{CLASS, USER_REPAIR, names};

pub(super) const REBUILD: &str = "hosting.backup.rebuild";
const RUN: &str = "hosting.backup.rebuild.run";
const UNDERWAY: &str = "hosting.backup.rebuild.error.running";
pub(super) const NOTHING: &str = "hosting.backup.rebuild.error.none";
const USER_GET: &str = "hosting.user.get";
const USER_NOT_FAILED: &str = "hosting.user.error.not_failed";
const DATABASE_REPAIR: &str = "hosting.database.repair";
const LOGIN_REPAIR: &str = "hosting.database.user.repair";
const NEEDS: [&str; 4] = [RUN, USER_REPAIR, DATABASE_REPAIR, LOGIN_REPAIR];
const USER_ERROR: &str = "error";
const USER_HERE: [&str; 2] = ["active", "suspended"];
pub(super) const FETCHING: &str = "fetching";
pub(crate) const UNPACKING: &str = "unpacking";
pub(crate) const IMPORTING: &str = "importing";
const STEP: Duration = Duration::from_millis(250);
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupRebuilt")]
struct Rebuilt {
    done: usize,
    partial: usize,
    failed: usize,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupRebuild")]
struct Asked {
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.backup.rebuild.caption.partial", "help": "hosting.backup.rebuild.help.partial" })))]
    partial: bool,
    site: Option<Id>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct UserView {
    name: String,
    state: String,
    error: Option<String>,
}

pub(crate) fn start() -> FunctionDef {
    function::<Asked, TaskRef>(REBUILD)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Asked>| async move { asked(&call).await })
}

async fn locked(tx: &Db) -> Result<Vec<Model>> {
    Ok(Entity::find()
        .order_by_asc(Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?)
}

async fn asked(call: &Call<Asked>) -> Result<TaskRef> {
    let tx = call.tx()?;
    locked(tx).await?;
    note(call, tx).await?;
    let rows = locked(tx).await?;
    if rows
        .iter()
        .any(|row| [QUEUED, RUNNING].contains(&row.state.as_str()))
    {
        return Err(KeelError::conflict(UNDERWAY));
    }
    let users = call.require::<dyn HostingUsers>()?;
    let away = homeless(users.as_ref(), tx, &rows).await?;
    let wanted: Vec<String> = match &call.params().site {
        Some(site) => {
            let row = of_site(&rows, site)?;
            let is_wanted = is_taken(row, true, &away);
            is_wanted.then(|| row.id.clone()).into_iter().collect()
        }
        None => rows
            .into_iter()
            .filter(|row| is_taken(row, call.params().partial, &away))
            .map(|row| row.id)
            .collect(),
    };
    if wanted.is_empty() {
        return Err(KeelError::conflict(NOTHING));
    }
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(NEEDS.map(str::to_owned).into());
    let task = TaskSpec {
        function: RUN.to_owned(),
        params: json!({}),
        principal,
        class: CLASS.to_owned(),
        sequence: Vec::new(),
        resumable: true,
        request_id: Some(call.request_id().to_owned()),
    };
    let task = runner.enqueue(tx, task).await?;
    Entity::update_many()
        .set(ActiveModel {
            state: Set(QUEUED.to_owned()),
            task_id: Set(Some(task.to_string())),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..released()
        })
        .filter(Column::Id.is_in(wanted))
        .exec(tx)
        .await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(TaskRef::new(task))
}

pub(super) fn of_site<'a>(rows: &'a [Model], site: &Id) -> Result<&'a Model> {
    let site = site.to_string();
    rows.iter()
        .find(|row| row.site_id.as_deref() == Some(site.as_str()))
        .ok_or_else(|| KeelError::not_found(GONE).param("site", site))
}

pub(super) fn is_taken(row: &Model, partial: bool, away: &BTreeSet<String>) -> bool {
    AT_REST.contains(&row.state.as_str())
        && (partial || !row.is_in_part())
        && (!row.lost || away.contains(&row.user_id))
}

pub(crate) fn run() -> FunctionDef {
    function::<Unasked, Rebuilt>(RUN)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Unasked>| async move { Work::of(&call)?.ended().await })
}

pub(crate) async fn reached<P>(call: &Call<P>, step: &str) -> Result<()> {
    let Some(task) = call.task() else {
        return Ok(());
    };
    Entity::update_many()
        .set(ActiveModel {
            step: Set(Some(step.to_owned())),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..Default::default()
        })
        .filter(Column::TaskId.eq(task.id().to_string()))
        .filter(Column::State.eq(RUNNING))
        .exec(call.db())
        .await?;
    Ok(())
}

struct Work<'a> {
    call: &'a Call<Unasked>,
    task: &'a TaskHandle,
    id: String,
    clock: Arc<dyn Clock>,
    databases: Arc<dyn Databases>,
    sites: Arc<dyn Sites>,
}

impl<'a> Work<'a> {
    fn of(call: &'a Call<Unasked>) -> Result<Self> {
        let task = call
            .task()
            .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
        Ok(Self {
            call,
            task,
            id: task.id().to_string(),
            clock: call.require::<dyn Clock>()?,
            databases: call.require::<dyn Databases>()?,
            sites: call.require::<dyn Sites>()?,
        })
    }

    async fn ended(&self) -> Result<Rebuilt> {
        let users = self.users().await;
        let ended = self.brought_back().await;
        if let Err(error) = &ended {
            if self.task.stop() == Some(TaskStop::Interrupted) {
                tracing::info!(
                    task = %self.id,
                    error = %error,
                    "the panel stops in the middle of a restore of all sites; the next start goes on with it"
                );
                return Err(self.task.stopped(TaskStop::Interrupted));
            }
            self.freed(error).await;
        }
        self.redrawn(&users).await;
        ended?;
        self.counted().await
    }

    async fn brought_back(&self) -> Result<()> {
        self.begun_again().await?;
        let planned = self.planned().await?;
        let planned = self
            .without(planned, |one| {
                one.outlook == Outlook::Barred && !one.reasons.iter().any(|why| why.key == NONE)
            })
            .await?;
        let mut users = Vec::new();
        for one in planned {
            if self.fits(&one).await? && !users.contains(&one.user) {
                users.push(one.user);
            }
        }
        let mut here = Vec::with_capacity(users.len());
        for user in users {
            self.go_on()?;
            if self.user_is_back(&user).await? {
                here.push(read(&user, &user)?);
            }
        }
        self.databases_are_back(&here).await?;
        while let Some((row, one, chosen)) = self.next().await? {
            self.site_is_back(&row, &one, &chosen).await?;
            self.told().await?;
        }
        self.given_back(Condition::all()).await
    }

    fn go_on(&self) -> Result<()> {
        match self.task.stop() {
            Some(stop) => Err(self.task.stopped(stop)),
            None => Ok(()),
        }
    }

    async fn wait(&self) -> Result<()> {
        self.go_on()?;
        sleep(STEP).await;
        self.go_on()
    }

    async fn say(&self, line: &str) {
        if let Err(error) = self.task.log(line).await {
            tracing::warn!(
                task = %self.id,
                error = %error,
                line,
                "a line of the journal of a restore of all sites could not be written"
            );
        }
    }

    fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    fn own(&self) -> Condition {
        Condition::all().add(Column::TaskId.eq(self.id.as_str()))
    }

    async fn moved(&self, from: &str, only: impl IntoCondition, to: ActiveModel) -> Result<u64> {
        Ok(Entity::update_many()
            .set(ActiveModel {
                updated_at: Set(self.now()),
                ..to
            })
            .filter(self.own())
            .filter(Column::State.eq(from))
            .filter(only.into_condition())
            .exec(self.call.db())
            .await?
            .rows_affected)
    }

    async fn given_back(&self, only: impl IntoCondition) -> Result<()> {
        let queued = self
            .own()
            .add(Column::State.eq(QUEUED))
            .add(only.into_condition());
        give_back(self.call.db(), self.now(), queued).await
    }

    async fn begun_again(&self) -> Result<()> {
        let again = ActiveModel {
            state: Set(QUEUED.to_owned()),
            step: Set(None),
            started_at: Set(None),
            ..Default::default()
        };
        let rows = self.moved(RUNNING, Condition::all(), again).await?;
        if rows > 0 {
            self.say("the panel was restarted in the middle of a site, so this site is restored from its beginning; what is back stays as it is")
                .await;
        }
        Ok(())
    }

    async fn planned(&self) -> Result<Vec<Planned>> {
        let queued: BTreeSet<String> = Entity::find()
            .select_only()
            .column(Column::Id)
            .filter(self.own())
            .filter(Column::State.eq(QUEUED))
            .into_tuple::<String>()
            .all(self.call.db())
            .await?
            .into_iter()
            .collect();
        if queued.is_empty() {
            return Ok(Vec::new());
        }
        let mut planned = plan(self.call, Some(&queued)).await?;
        planned.retain(|one| one.row.as_ref().is_some_and(|row| queued.contains(row)));
        Ok(planned)
    }

    async fn without(
        &self,
        planned: Vec<Planned>,
        is_left: impl Fn(&Planned) -> bool,
    ) -> Result<Vec<Planned>> {
        let (left, kept): (Vec<Planned>, Vec<Planned>) = planned.into_iter().partition(is_left);
        for one in left {
            let why: Vec<&str> = one.reasons.iter().map(|why| why.key).collect();
            self.say(&format!(
                "{} does not come back now: {}",
                one.name,
                why.join(", ")
            ))
            .await;
            self.given_back(Column::Id.eq(one.row)).await?;
        }
        Ok(kept)
    }

    async fn failed(&self, from: &str, only: impl IntoCondition, error: &KeelError) -> Result<()> {
        self.moved(from, only, failed(error, self.now())).await?;
        Ok(())
    }

    async fn fits(&self, one: &Planned) -> Result<bool> {
        let Some(chosen) = &one.copy else {
            return Ok(true);
        };
        let Err(error) = self.room(chosen).await else {
            return Ok(true);
        };
        self.say(&format!("{} does not come back: {error}", one.name))
            .await;
        let row = Column::Id.eq(one.row.as_deref());
        self.failed(QUEUED, row, &error).await?;
        Ok(false)
    }

    async fn room(&self, chosen: &Chosen) -> Result<()> {
        let Some(bytes) = chosen.bytes.filter(|_| chosen.is_away) else {
            return Ok(());
        };
        let file = names::archive_of(&Id::generate().to_string());
        let path = self.call.require::<dyn HostingTransfer>()?.path(&file)?;
        room_for(&path, bytes).await
    }

    async fn change(&self, function: &str, id: &str) -> Result<()> {
        let options = CallerOptions {
            request_id: Some(self.call.request_id().to_owned()),
            ..CallerOptions::default()
        };
        self.call
            .require::<dyn Caller>()?
            .call(
                self.call.principal().clone(),
                function,
                json!({ "id": id }),
                options,
            )
            .await
            .map(drop)
    }

    async fn user_is_back(&self, user: &str) -> Result<bool> {
        let theirs = Condition::all().add(Column::UserId.eq(user));
        let made = self.made(user).await;
        self.go_on()?;
        if let Err(error) = made {
            self.say(&format!(
                "a hosting user is not on this server, so none of its sites come back: {error}"
            ))
            .await;
            self.failed(QUEUED, theirs, &error).await?;
            return Ok(false);
        }
        let alone = theirs.add(Column::SiteId.is_null());
        self.moved(QUEUED, alone, finished(DONE, self.now()))
            .await?;
        Ok(true)
    }

    async fn made(&self, user: &str) -> Result<()> {
        let mut is_asked = false;
        loop {
            let found = self
                .call
                .invoke(USER_GET, json!({ "id": user }))
                .await
                .and_then(|found| Ok(serde_json::from_value::<UserView>(found)?))?;
            if USER_HERE.contains(&found.state.as_str()) {
                return Ok(());
            }
            if found.state != USER_ERROR {
                self.wait().await?;
                continue;
            }
            if is_asked {
                let key = found.error.unwrap_or_else(|| USER_ERROR.to_owned());
                return Err(KeelError::conflict(key).param("name", found.name));
            }
            is_asked = true;
            match self.change(USER_REPAIR, user).await {
                Err(error) if error.key() != USER_NOT_FAILED => return Err(error),
                Ok(()) | Err(_) => {}
            }
        }
    }

    async fn databases_are_back(&self, users: &[Id]) -> Result<()> {
        if users.is_empty() {
            return Ok(());
        }
        self.go_on()?;
        let db = self.call.db();
        if let Err(error) = self.databases.compare(db, &origin(self.call)).await {
            self.say(&format!(
                "the databases could not be compared with MariaDB of this server, so the restore of a site with a database that it does not have ends with an error: {error}"
            ))
            .await;
        }
        for user in users {
            for failed in self.databases.failed(db, user).await? {
                self.go_on()?;
                self.made_again(user, &failed).await?;
            }
        }
        Ok(())
    }

    async fn made_again(&self, user: &Id, failed: &Failed) -> Result<()> {
        let name = &failed.name;
        let (function, what) = match failed.kind {
            FailedKind::Database => (DATABASE_REPAIR, "database"),
            FailedKind::Login => (LOGIN_REPAIR, "database user"),
            FailedKind::LoginWithoutPassword => {
                self.say(&format!(
                    "the database user {name} is not on this server and the panel does not have its password, so it needs a new one"
                ))
                .await;
                return Ok(());
            }
        };
        if let Err(error) = self.change(function, &failed.id).await {
            self.say(&format!("the {what} {name} was not made again: {error}"))
                .await;
            return Ok(());
        }
        let patience = Instant::now() + PATIENCE;
        loop {
            let left = self.databases.failed(self.call.db(), user).await?;
            let Some(still) = left.into_iter().find(|one| one.id == failed.id) else {
                return Ok(());
            };
            if still.changed_at != failed.changed_at || Instant::now() >= patience {
                self.say(&format!(
                    "the {what} {name} was not made again; its screen says why"
                ))
                .await;
                return Ok(());
            }
            self.wait().await?;
        }
    }

    async fn next(&self) -> Result<Option<(String, Planned, Chosen)>> {
        self.go_on()?;
        let planned = self.planned().await?;
        let planned = self
            .without(planned, |one| one.outlook == Outlook::Barred)
            .await?;
        Ok(planned
            .into_iter()
            .filter_map(|mut one| Some((one.row.take()?, one.copy.take()?, one)))
            .max_by_key(|(_, chosen, _)| chosen.created_at)
            .map(|(row, chosen, one)| (row, one, chosen)))
    }

    async fn site_is_back(&self, row: &str, one: &Planned, chosen: &Chosen) -> Result<()> {
        let step = if chosen.is_away { FETCHING } else { UNPACKING };
        let begun = ActiveModel {
            state: Set(RUNNING.to_owned()),
            step: Set(Some(step.to_owned())),
            backup_id: Set(Some(chosen.backup.clone())),
            broken: Set(true),
            started_at: Set(Some(self.now())),
            ..Default::default()
        };
        if self.moved(QUEUED, Column::Id.eq(row), begun).await? == 0 {
            return Ok(());
        }
        let Err(error) = self.restored(one, chosen).await else {
            return Ok(());
        };
        if self.task.stop() == Some(TaskStop::Interrupted) {
            return Err(self.task.stopped(TaskStop::Interrupted));
        }
        self.say(&format!("{} did not come back: {error}", one.name))
            .await;
        self.failed(RUNNING, Column::Id.eq(row), &outward(error))
            .await
    }

    async fn restored(&self, one: &Planned, chosen: &Chosen) -> Result<()> {
        self.room(chosen).await?;
        let backup = read(&chosen.backup, &one.name)?;
        restore(self.call, &backup, Some(&chosen.share)).await?;
        if let Some(site) = &one.site {
            self.sites.refresh(&read(site, &one.name)?);
        }
        Ok(())
    }

    async fn freed(&self, error: &KeelError) {
        let stopped = KeelError::conflict(STOPPED);
        let why = if error.key() == CANCELLED_KEY {
            &stopped
        } else {
            error
        };
        let freed = let_go(self.call.db(), self.now(), Some(&self.id), why).await;
        if let Err(unfreed) = freed {
            tracing::error!(
                task = %self.id,
                error = %unfreed,
                "the sites a restore did not reach could not be marked as waiting again; the hourly job does it"
            );
        }
    }

    async fn users(&self) -> Vec<String> {
        let users = Entity::find()
            .select_only()
            .column(Column::UserId)
            .distinct()
            .filter(self.own())
            .into_tuple()
            .all(self.call.db())
            .await;
        users.unwrap_or_else(|error| {
            tracing::warn!(
                task = %self.id,
                error = %error,
                "the hosting users of a restore of all sites could not be read; the hourly job draws the server blocks of their sites"
            );
            Vec::new()
        })
    }

    async fn draw(&self, users: &[String]) -> Result<()> {
        let db = self.call.db();
        let lookup = self.call.require::<dyn HostingUsers>()?;
        let mut here = Vec::with_capacity(users.len());
        for user in users {
            let id = read(user, user)?;
            let found = lookup.get(db, &id).await?;
            if found.is_some_and(|found| found.home.is_some()) {
                here.push(id);
            }
        }
        for site in self.sites.of_users(db, &here).await? {
            self.sites.refresh(&read(&site.id, &site.domain)?);
        }
        Ok(())
    }

    async fn redrawn(&self, users: &[String]) {
        if let Err(error) = self.draw(users).await {
            tracing::warn!(
                task = %self.id,
                error = %error,
                "the server blocks of the sites that came back are drawn by the hourly job"
            );
        }
    }

    async fn states(&self) -> Result<Vec<String>> {
        Ok(Entity::find()
            .select_only()
            .column(Column::State)
            .filter(self.own())
            .into_tuple()
            .all(self.call.db())
            .await?)
    }

    async fn counted(&self) -> Result<Rebuilt> {
        let states = self.states().await?;
        let count = |state: &str| states.iter().filter(|one| *one == state).count();
        Ok(Rebuilt {
            done: count(DONE),
            partial: count(PARTIAL),
            failed: count(FAILED),
        })
    }

    async fn told(&self) -> Result<()> {
        let states = self.states().await?;
        let is_settled = |state: &&String| ![QUEUED, RUNNING].contains(&state.as_str());
        let settled = states.iter().filter(is_settled).count() as u64;
        self.task
            .progress(settled, Some(states.len() as u64), None)
            .await
    }
}

fn outward(error: KeelError) -> KeelError {
    if error.key() == CANCELLED_KEY {
        KeelError::conflict(STOPPED)
    } else {
        error
    }
}
