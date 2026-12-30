use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex as Plain, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::AccountSource;
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{Mutex, Notify};
use keel::sdk::tokio::time::Instant;
use keel::types::{AccountState, ErrorCode};
use keel_host::api::{Host, HostExecutor, Origin};
use keel_hosting_users::api::HostingUsers;

use super::entity::task;
use super::input::task_of;
use super::{COMPONENT, STATE_ACTIVE, STATE_ERROR, STATE_PENDING, STATE_SUSPENDED};
use crate::PRODUCT;
use crate::ops::{ERROR_ARGS, ERROR_CONFLICT, ERROR_NOT_FOUND};
use crate::tasks::{Kind as TaskKind, List, Task};

const LOOK: &str = "hosting.schedule.look";
const PUT: &str = "hosting.schedule.put";
const BUSY: &str = "host.error.busy";
const DETACHED: &str = "hosting.schedule.error.detached";
const UNLISTABLE: &str = "hosting.schedule.error.list";
const TRIES: usize = 3;
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MAX: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_secs(60);
const SWEEP: Duration = Duration::from_secs(3600);

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Asked<'a> {
    after: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listing {
    accounts: Vec<Seen>,
    next: Option<String>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Seen {
    account: String,
    fingerprint: Option<String>,
    #[serde(default)]
    tasks: Vec<SeenTask>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct SeenTask {
    id: Id,
    fingerprint: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Wanted<'a> {
    account: &'a str,
    over: Option<&'a str>,
    closed: bool,
    tasks: Vec<Sent<'a>>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Sent<'a> {
    id: Id,
    enabled: bool,
    kind: TaskKind,
    command: &'a str,
    schedule: &'a str,
    timezone: &'a str,
    run_seconds: u64,
}

impl<'a> Sent<'a> {
    fn of(task: &'a Task) -> Self {
        Self {
            id: task.id,
            enabled: task.enabled,
            kind: task.kind,
            command: task.command.expose(),
            schedule: &task.schedule,
            timezone: &task.timezone,
            run_seconds: task.run_seconds,
        }
    }
}

struct Attached {
    users: Arc<dyn HostingUsers>,
    accounts: Arc<dyn AccountSource>,
    components: Arc<dyn Components>,
}

#[doc(hidden)]
#[derive(Default)]
pub struct Keeper {
    turn: Mutex<()>,
    attached: OnceLock<Attached>,
    agent: RwLock<Option<Arc<dyn HostExecutor>>>,
    owed: Plain<BTreeSet<String>>,
    stale: AtomicBool,
    woken: Notify,
}

#[doc(hidden)]
pub fn stamped(closed: bool, tasks: Value) -> Result<(String, Vec<(Id, String)>), String> {
    let tasks: Vec<Task> =
        keel::sdk::serde_json::from_value(tasks).map_err(|error| error.to_string())?;
    let list = List::of(closed, tasks)?;
    let each = list
        .tasks()
        .iter()
        .map(|task| (task.id, task.fingerprint()))
        .collect();
    Ok((list.fingerprint(), each))
}

impl Keeper {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            users: ctx.require::<dyn HostingUsers>()?,
            accounts: ctx.require::<dyn AccountSource>()?,
            components: ctx.require::<dyn Components>()?,
        });
        self.reach(ctx.require::<dyn HostExecutor>()?);
        Ok(())
    }

    #[doc(hidden)]
    pub fn reach(&self, agent: Arc<dyn HostExecutor>) {
        *self.agent.write().unwrap_or_else(PoisonError::into_inner) = Some(agent);
    }

    pub(crate) fn sweep_soon(&self) {
        self.stale.store(true, Ordering::SeqCst);
        self.woken.notify_one();
    }

    pub(crate) async fn deliver(
        &self,
        db: &Db,
        origin: &Origin,
        names: impl IntoIterator<Item = String>,
    ) {
        let mut owes = false;
        for name in names {
            owes |= !self.bring(db, origin, &name, None).await;
        }
        if owes {
            self.woken.notify_one();
        }
    }

    pub(crate) async fn follow(self: Arc<Self>, db: Db) {
        let mut pause = AGAIN;
        let mut swept: Option<(Instant, bool)> = None;
        let mut told = None;
        loop {
            let paused = self.is_paused();
            let is_due = self.stale.swap(false, Ordering::SeqCst)
                || swept.is_none_or(|(at, was)| was != paused || at.elapsed() >= SWEEP);
            let round = self.round(&db, is_due).await;
            if is_due {
                match round {
                    Ok(_) => swept = Some((Instant::now(), paused)),
                    Err(_) => self.stale.store(true, Ordering::SeqCst),
                }
            }
            let failed = round.as_ref().err().map(|error| error.key().to_owned());
            if failed != told {
                if let Err(error) = &round {
                    tracing::warn!(
                        error = %error,
                        "the schedule lists could not be compared with this host; it is tried again"
                    );
                }
                told = failed;
            }
            let wait = if matches!(round, Ok(true)) {
                pause = AGAIN;
                TICK
            } else {
                let wait = pause;
                pause = (pause * 2).min(AGAIN_MAX);
                wait
            };
            if tokio::time::timeout(wait, self.woken.notified())
                .await
                .is_ok()
            {
                pause = AGAIN;
            }
        }
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    fn agent(&self) -> Result<Arc<dyn HostExecutor>> {
        let agent = self.agent.read().unwrap_or_else(PoisonError::into_inner);
        agent
            .clone()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    fn owed(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.owed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_paused(&self) -> bool {
        self.attached()
            .is_ok_and(|attached| attached.components.paused(COMPONENT))
    }

    async fn round(&self, db: &Db, is_sweep: bool) -> Result<bool> {
        let request = Id::generate().to_string();
        let origin = Origin::installation(PRODUCT, &request);
        if is_sweep {
            self.sweep(db, &origin).await?;
        } else {
            let mut names = self.owed().clone();
            let pending = task::Entity::find()
                .filter(task::Column::Confirmed.eq(true))
                .filter(task::Column::State.eq(STATE_PENDING));
            names.extend(self.names_of(db, pending).await?);
            for name in names {
                self.bring(db, &origin, &name, None).await;
            }
        }
        Ok(self.owed().is_empty())
    }

    async fn sweep(&self, db: &Db, origin: &Origin) -> Result<()> {
        let agent = self.agent()?;
        let host = agent.on(origin.clone());
        let mut names: BTreeMap<String, Option<Seen>> = BTreeMap::new();
        let mut after = None;
        loop {
            let asked = Asked {
                after: after.as_deref(),
            };
            let page: Listing = host.op(LOOK, &asked).await?;
            for seen in page.accounts {
                if seen.fingerprint.is_some() {
                    names.insert(seen.account.clone(), Some(seen));
                }
            }
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        for name in self.names_of(db, task::Entity::find()).await? {
            names.entry(name).or_default();
        }
        for (name, seen) in names {
            self.bring(db, origin, &name, Some(seen)).await;
        }
        Ok(())
    }

    pub(crate) async fn names_of(
        &self,
        db: &Db,
        tasks: keel::sdk::sea_orm::Select<task::Entity>,
    ) -> Result<BTreeSet<String>> {
        let users: Vec<String> = tasks
            .select_only()
            .column(task::Column::UserId)
            .distinct()
            .into_tuple()
            .all(db)
            .await?;
        let attached = self.attached()?;
        let mut names = BTreeSet::new();
        for user in users {
            let id = user
                .parse::<Id>()
                .map_err(|_| KeelError::internal(UNLISTABLE).param("detail", "a user id"))?;
            if let Some(user) = attached.users.get(db, &id).await? {
                names.insert(user.name);
            }
        }
        Ok(names)
    }

    async fn bring(
        &self,
        db: &Db,
        origin: &Origin,
        name: &str,
        seen: Option<Option<Seen>>,
    ) -> bool {
        match self.compare(db, origin, name, seen).await {
            Ok(true) => {
                self.owed().remove(name);
                return true;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    account = name,
                    error = %error,
                    "the schedule list of an account could not be brought up to date; it is tried again"
                );
                if let Err(unwritten) = self.record(db, name, &error).await {
                    tracing::warn!(
                        account = name,
                        error = %unwritten,
                        "the failure could not be written on the tasks"
                    );
                }
            }
        }
        self.owed().insert(name.to_owned());
        false
    }

    async fn compare(
        &self,
        db: &Db,
        origin: &Origin,
        name: &str,
        mut seen: Option<Option<Seen>>,
    ) -> Result<bool> {
        let attached = self.attached()?;
        let agent = self.agent()?;
        let host = agent.on(origin.clone());
        let _turn = self.turn.lock().await;
        let mut moved = None;
        for _ in 0..TRIES {
            let seen = match seen.take() {
                Some(seen) => seen,
                None => look_for(&host, name).await?,
            };
            let owner = attached.users.named(db, name).await?;
            let mut rows = match &owner {
                Some(owner) => {
                    task::Entity::find()
                        .filter(task::Column::UserId.eq(owner.id.to_string()))
                        .order_by_asc(task::Column::Id)
                        .all(db)
                        .await?
                }
                None => Vec::new(),
            };
            confirm_standing(db, &mut rows, seen.as_ref()).await?;
            if owner.as_ref().is_some_and(|owner| !owner.confirmed) {
                return Ok(false);
            }
            let is_closed = match &owner {
                Some(owner) => {
                    attached.components.paused(COMPONENT)
                        || attached
                            .accounts
                            .by_id(owner.account, db)
                            .await?
                            .is_none_or(|account| account.state != AccountState::Active)
                }
                None => true,
            };
            let list = listed(is_closed, &rows)?;
            let refused = match hand_over(&host, name, &list, seen.as_ref()).await {
                Ok(refused) => refused,
                Err(error) if error.key() == ERROR_CONFLICT => {
                    moved = Some(error);
                    continue;
                }
                Err(error) if error.key() == ERROR_NOT_FOUND && owner.is_none() => BTreeMap::new(),
                Err(error) => return Err(error),
            };
            delivered(db, &rows, is_closed, &refused).await?;
            return Ok(true);
        }
        Err(moved.unwrap_or_else(|| KeelError::conflict(ERROR_CONFLICT)))
    }

    async fn record(&self, db: &Db, name: &str, error: &KeelError) -> Result<()> {
        let Some(owner) = self.attached()?.users.named(db, name).await? else {
            return Ok(());
        };
        let is_passing =
            error.code() == ErrorCode::Unavailable || [BUSY, ERROR_CONFLICT].contains(&error.key());
        let state = if is_passing {
            STATE_PENDING
        } else {
            STATE_ERROR
        };
        task::Entity::update_many()
            .col_expr(task::Column::State, Expr::value(state))
            .col_expr(task::Column::Error, Expr::value(error.key()))
            .filter(task::Column::UserId.eq(owner.id.to_string()))
            .filter(task::Column::Confirmed.eq(true))
            .filter(task::Column::State.is_in([STATE_PENDING, STATE_ERROR]))
            .exec(db)
            .await?;
        Ok(())
    }
}

async fn look_for(host: &Host<'_>, name: &str) -> Result<Option<Seen>> {
    let mut after = name
        .char_indices()
        .next_back()
        .map(|(end, _)| name[..end].to_owned());
    loop {
        let asked = Asked {
            after: after.as_deref(),
        };
        let page: Listing = host.op(LOOK, &asked).await?;
        if let Some(seen) = page.accounts.into_iter().find(|seen| seen.account == name) {
            return Ok(Some(seen));
        }
        match page.next {
            Some(next) if next.as_str() < name => after = Some(next),
            _ => return Ok(None),
        }
    }
}

async fn confirm_standing(db: &Db, rows: &mut [task::Model], seen: Option<&Seen>) -> Result<()> {
    let Some(seen) = seen else {
        return Ok(());
    };
    for row in rows.iter_mut().filter(|row| !row.confirmed) {
        let print = task_of(row)?.fingerprint();
        let is_standing = seen
            .tasks
            .iter()
            .any(|task| task.id.to_string() == row.id && task.fingerprint == print);
        if is_standing {
            let confirmed = task::Entity::update_many()
                .col_expr(task::Column::Confirmed, Expr::value(true))
                .filter(task::Column::Id.eq(row.id.as_str()))
                .filter(task::Column::Confirmed.eq(false))
                .filter(task::Column::UpdatedAt.eq(row.updated_at))
                .exec(db)
                .await?;
            row.confirmed = confirmed.rows_affected == 1;
        }
    }
    Ok(())
}

async fn hand_over(
    host: &Host<'_>,
    name: &str,
    list: &List,
    seen: Option<&Seen>,
) -> Result<BTreeMap<String, String>> {
    let have = seen.and_then(|seen| seen.fingerprint.as_deref());
    if print_of(list).as_deref() == have {
        return Ok(BTreeMap::new());
    }
    match put(host, name, have, list).await {
        Ok(()) => Ok(BTreeMap::new()),
        Err(error) if error.key() == ERROR_ARGS => one_by_one(host, name, list, seen).await,
        Err(error) => Err(error),
    }
}

async fn one_by_one(
    host: &Host<'_>,
    name: &str,
    list: &List,
    seen: Option<&Seen>,
) -> Result<BTreeMap<String, String>> {
    let standing: BTreeSet<&str> = seen
        .into_iter()
        .flat_map(|seen| &seen.tasks)
        .map(|task| task.fingerprint.as_str())
        .collect();
    let (mut taken, asked): (Vec<Task>, Vec<Task>) = list
        .tasks()
        .iter()
        .cloned()
        .partition(|task| !task.enabled || standing.contains(task.fingerprint().as_str()));
    let mut over = seen.and_then(|seen| seen.fingerprint.clone());
    let base = list_of(list.is_closed(), taken.clone())?;
    if print_of(&base) != over {
        put(host, name, over.as_deref(), &base).await?;
        over = print_of(&base);
    }
    let mut refused = BTreeMap::new();
    for task in asked {
        let id = task.id;
        taken.push(task);
        let next = list_of(list.is_closed(), taken.clone())?;
        match put(host, name, over.as_deref(), &next).await {
            Ok(()) => over = print_of(&next),
            Err(error) if error.key() == ERROR_ARGS => {
                tracing::warn!(
                    account = name,
                    task = %id,
                    error = %error,
                    "the host agent did not take a task"
                );
                taken.pop();
                refused.insert(id.to_string(), reason(id, &error));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(refused)
}

async fn put(host: &Host<'_>, name: &str, over: Option<&str>, list: &List) -> Result<()> {
    let wanted = Wanted {
        account: name,
        over,
        closed: list.is_closed(),
        tasks: list.tasks().iter().map(Sent::of).collect(),
    };
    host.op::<_, Value>(PUT, &wanted).await?;
    Ok(())
}

fn print_of(list: &List) -> Option<String> {
    (!list.tasks().is_empty()).then(|| list.fingerprint())
}

fn reason(id: Id, error: &KeelError) -> String {
    let lead = format!("the task {id} is refused: ");
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .and_then(|detail| detail.strip_prefix(&lead))
        .unwrap_or(error.key())
        .to_owned()
}

fn listed(is_closed: bool, rows: &[task::Model]) -> Result<List> {
    let tasks = rows
        .iter()
        .filter(|row| row.confirmed)
        .map(task_of)
        .collect::<Result<Vec<_>>>()?;
    list_of(is_closed, tasks)
}

fn list_of(is_closed: bool, tasks: Vec<Task>) -> Result<List> {
    List::of(is_closed, tasks).map_err(|why| KeelError::internal(UNLISTABLE).param("detail", why))
}

async fn delivered(
    db: &Db,
    rows: &[task::Model],
    is_closed: bool,
    refused: &BTreeMap<String, String>,
) -> Result<()> {
    let usual = if is_closed {
        STATE_SUSPENDED
    } else {
        STATE_ACTIVE
    };
    for row in rows.iter().filter(|row| row.confirmed) {
        let why = refused.get(&row.id);
        let state = if why.is_some() { STATE_ERROR } else { usual };
        if row.state == state && row.error.as_ref() == why {
            continue;
        }
        task::Entity::update_many()
            .col_expr(task::Column::State, Expr::value(state))
            .col_expr(task::Column::Error, Expr::value(why.cloned()))
            .filter(task::Column::Id.eq(row.id.as_str()))
            .filter(task::Column::UpdatedAt.eq(row.updated_at))
            .exec(db)
            .await?;
    }
    Ok(())
}
