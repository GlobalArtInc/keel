use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::{serde_json, tokio};
use keel::types::{ErrorCode, Scope};
use keel_host::api::{Dest, Host, HostExecutor, Origin};
use keel_hosting_db::api::{Databases, PostgresBar, PostgresDatabase};
use keel_hosting_mail::api::{Mailbox, Mailboxes};
use keel_hosting_web::api::Sites;

use crate::away::{Sent, send};
use crate::back::{Coming, Found, Landed};
use crate::backup::{self, Names};
use crate::count::{Moment, count};
use crate::functions::CREATE;
use crate::ops::{
    Contents, DatabaseDump, MailboxDir, PACK, PostgresDump, SiteArchive, UNFIT, UNPACK,
};
use crate::plan::Plan;
use crate::rebuild::Share;
use crate::sites::OfASite;
use crate::{CLASS, PRODUCT, STATE_ACTIVE, STATE_ERROR, STATE_PENDING, names, rebuild};

const MISSING: &str = "hosting.backup.error.id";
pub(crate) const NOT_READY: &str = "hosting.backup.error.not_ready";
pub(crate) const APPLY: &str = "hosting.backup.apply";

type RunOf = fn(&str) -> Option<Id>;

pub(crate) const SETTLE_PAUSE: Duration = Duration::from_secs(1);
const STAYS: &str = "the archive stays on this server and did not go to the storage";
const SITE_GET: &str = "hosting.site.get";
const MARIADB: &str = "mariadb.exec";
const POSTGRES_DUMP: &str = "host.postgres.dump";
const POSTGRES_IMPORT: &str = "host.postgres.import";
const DUMPS_ROOT: &str = "dumps";
const ARCHIVES_ROOT: &str = "backups";
const TRANSFER_ROOT: &str = "transfer";
pub(crate) const LEFT_BEHIND: [(&str, RunOf); 2] = [
    (DUMPS_ROOT, names::run_of_dump),
    (TRANSFER_ROOT, names::run_of_archive),
];
const SITE: &str = "hosting.backup.error.site";
pub(crate) const SITE_ROW: &str = "hosting.backup.error.site_row";
const SITE_GONE: &str = "hosting.backup.error.site_gone";
const DATABASES: &str = "hosting.database";
const DATABASES_TITLE: &str = "hosting.database.component.title";
const DATABASES_OFF: &str = "hosting.backup.error.databases_off";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const NAME_BARRED: &str = "the host copies only a name of at most 57 characters, a lowercase letter and then lowercase letters, digits, _ or -, that the server does not use itself";
const OWNER_BARRED: &str =
    "it does not belong to an owner role of its own, so a restore could not put it back";
const DATABASE_GONE: &str = "the user of the site has no database of that name now";
const DATABASE_NOT_WORKING: &str =
    "the user of the site has no working database of that name on this server now";
const HELD_BY_ANOTHER: &str =
    "a newer copy of another site of the same user has it, and it has not come back from there yet";
const ALREADY_BACK: &str = "an earlier restore already brought it back, so it is left as it is";
const MAILBOX_GONE: &str = "the mail domain of the site has no mailbox of that address now; create it first and restore again";
const DUMP_MISSING: &str = "the archive holds no dump of it";
const FOREIGN: &str = "the copy was made by another server";
const MARIADB_KIND: &str = "database";
const MAILBOX_KIND: &str = "mailbox";
const POSTGRES_KIND: &str = "PostgreSQL database";
pub(crate) const DROPPED: &str = "hosting.backup.error.dropped";
pub(crate) const INTERRUPTED: &str = "hosting.backup.error.interrupted";

#[derive(Default)]
pub(crate) struct Taking(Mutex<BTreeSet<String>>);

pub(crate) struct Turn {
    taking: Arc<Taking>,
    id: String,
}

impl Taking {
    pub(crate) fn ids(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn begin(self: Arc<Self>, id: &str) -> Turn {
        self.ids().insert(id.to_owned());
        Turn {
            taking: self,
            id: id.to_owned(),
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.taking.ids().remove(&self.id);
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct SiteView {
    pub(crate) id: String,
    pub(crate) account_id: String,
    pub(crate) user_id: String,
    pub(crate) domain: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Restored {
    pub(crate) id: String,
    pub(crate) files: u64,
    pub(crate) databases: Vec<String>,
    pub(crate) postgres: Vec<String>,
    pub(crate) mailboxes: Vec<String>,
}

impl Restored {
    pub(crate) const fn nothing() -> Self {
        Self {
            id: String::new(),
            files: 0,
            databases: Vec::new(),
            postgres: Vec::new(),
            mailboxes: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Dumped {
    size: u64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Imported {
    #[serde(default)]
    uses_another_database: Vec<String>,
}

struct Target {
    account: Id,
    user: Id,
    home: String,
    root: String,
    path: String,
}

pub(crate) async fn take<P>(call: &Call<P>, site: &Id, scheduled: bool) -> Result<backup::Model> {
    let view = site_of(call, site).await?;
    rebuild::refuse(call.db(), &view).await?;
    let target = target(call, &view).await?;
    let db = call.db();
    let lookup = call.require::<dyn Databases>()?;
    let databases = lookup.of_user(db, &target.account, &target.user).await?;
    let mut postgres = lookup
        .postgres_of_user(db, &target.account, &target.user)
        .await?;
    let passed = passed_over(&named(&postgres), &postgres);
    postgres.retain(|database| database.barred.is_none());
    refuse_paused(call, &on_this_host(&databases, &postgres))?;
    let elsewhere = lookup.elsewhere(db, &target.account, &target.user).await?;
    let mailboxes = mailboxes_of(call, &target.account, &view.domain).await?;
    let clock = call.require::<dyn Clock>()?;
    let now = clock.now();
    let id = Id::generate().to_string();
    let _turn = call.require::<Taking>()?.begin(&id);
    let plan = Plan::of_site(db, &view.id).await?;
    let keep_remote = plan
        .remote
        .as_ref()
        .and_then(|remote| i32::try_from(remote.keep).ok());
    let row = backup::ActiveModel {
        id: Set(id.clone()),
        account_id: Set(view.account_id.clone()),
        site_id: Set(view.id.clone()),
        domain: Set(view.domain.clone()),
        file: Set(names::archive_of(&id)),
        bytes: Set(None),
        databases: Set(Names(databases.clone())),
        postgres: Set(Names(named(&postgres))),
        mailboxes: Set(Names(
            mailboxes
                .iter()
                .map(|mailbox| mailbox.address.clone())
                .collect(),
        )),
        scheduled: Set(scheduled),
        state: Set(STATE_PENDING.to_owned()),
        error: Set(None),
        local: Set(true),
        digest: Set(None),
        tag: Set(None),
        storage_id: Set(plan.storage()),
        keep_remote: Set(keep_remote),
        unsent: Set(None),
        left_out: Set(None),
        left_out_first: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db)
    .await?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(call));
    let request = SiteArchive {
        archive: row.file.clone(),
        domain: row.domain.clone(),
        home: target.home,
        root: target.root,
        databases: dumps_of(&id, databases),
        postgres: postgres_dumps_of(&id, &postgres),
        mailboxes: maildirs(mailboxes),
        outside: None,
        inner_roots: Vec::new(),
    };
    let work = Work {
        call,
        host: &host,
        lookup: lookup.as_ref(),
        account: target.account,
        user: target.user,
    };
    let made = work.make(&row, &request, &elsewhere, &passed).await;
    let Some(settled) = settle_twice(db, &row.id, clock.as_ref(), &made).await? else {
        remove_archives(&host, std::slice::from_ref(&row.file)).await?;
        return Err(made
            .err()
            .unwrap_or_else(|| KeelError::conflict(DROPPED).param("id", row.id.as_str())));
    };
    let contents = made?;
    work.note(&format!(
        "the archive holds {} file(s), {} database(s) and {} mailbox(es) in {} bytes",
        contents.files,
        contents.databases.len() + contents.postgres.len(),
        contents.mailboxes.len(),
        contents.bytes
    ))
    .await?;
    if let Some(line) = left_out(&contents) {
        work.note(&line).await?;
    }
    work.send(&settled).await?;
    let shelf = OfASite(&settled.site_id);
    let removed = count(call, &shelf, &host, Moment::NewBackup).await?.removed;
    if removed > 0 {
        work.note(&format!("removed {removed} older archive(s) of the site"))
            .await?;
    }
    Ok(settled)
}

async fn settle_twice(
    db: &Db,
    id: &str,
    clock: &dyn Clock,
    made: &Result<Contents>,
) -> Result<Option<backup::Model>> {
    let refused = match settle(db, id, clock.now(), made).await {
        Ok(settled) => return Ok(settled),
        Err(refused) => refused,
    };
    tracing::warn!(
        backup = id,
        error = %refused,
        "the outcome of a site backup could not be written; it is written once more"
    );
    tokio::time::sleep(SETTLE_PAUSE).await;
    if let Some(settled) = settle(db, id, clock.now(), made).await? {
        return Ok(Some(settled));
    }
    let written = if made.is_ok() {
        STATE_ACTIVE
    } else {
        STATE_ERROR
    };
    Ok(backup::Entity::find_by_id(id)
        .one(db)
        .await?
        .filter(|row| row.state == written))
}

async fn settle(
    db: &Db,
    id: &str,
    now: DateTime<Utc>,
    made: &Result<Contents>,
) -> Result<Option<backup::Model>> {
    let outcome = match made {
        Ok(contents) => backup::ActiveModel {
            state: Set(STATE_ACTIVE.to_owned()),
            bytes: Set(Some(i64::try_from(contents.bytes).unwrap_or(i64::MAX))),
            databases: Set(Names(contents.databases.clone())),
            postgres: Set(Names(
                contents
                    .postgres
                    .iter()
                    .map(|copy| copy.database.clone())
                    .collect(),
            )),
            mailboxes: Set(Names(contents.mailboxes.clone())),
            left_out: Set(contents
                .left_out
                .map(|files| i64::try_from(files).unwrap_or(i64::MAX))),
            left_out_first: Set(contents.left_out_first.clone()),
            updated_at: Set(now),
            ..Default::default()
        },
        Err(error) => backup::ActiveModel {
            state: Set(STATE_ERROR.to_owned()),
            error: Set(Some(detail(error))),
            updated_at: Set(now),
            ..Default::default()
        },
    };
    Ok(backup::Entity::update_many()
        .set(outcome)
        .filter(backup::Column::Id.eq(id))
        .filter(backup::Column::State.eq(STATE_PENDING))
        .exec_with_returning(db)
        .await?
        .pop())
}

pub(crate) async fn interrupt(db: &Db, now: DateTime<Utc>, taking: &Taking) -> Result<u64> {
    let mut left: Vec<String> = backup::Entity::find()
        .select_only()
        .column(backup::Column::Id)
        .filter(backup::Column::State.eq(STATE_PENDING))
        .into_tuple()
        .all(db)
        .await?;
    left.retain(|id| !taking.ids().contains(id));
    if left.is_empty() {
        return Ok(0);
    }
    Ok(backup::Entity::update_many()
        .set(backup::ActiveModel {
            state: Set(STATE_ERROR.to_owned()),
            error: Set(Some(INTERRUPTED.to_owned())),
            updated_at: Set(now),
            ..Default::default()
        })
        .filter(backup::Column::Id.is_in(left))
        .filter(backup::Column::State.eq(STATE_PENDING))
        .exec(db)
        .await?
        .rows_affected)
}

pub(crate) async fn sweep(
    host: &Host<'_>,
    root: &str,
    run_of: RunOf,
    started: &Id,
) -> Result<usize> {
    let mut removed = 0;
    for entry in host.fs().list(root).await? {
        if run_of(&entry.name).is_none_or(|run| run >= *started) {
            continue;
        }
        host.fs()
            .remove(&Dest::new(root, &entry.name), false)
            .await?;
        removed += 1;
    }
    Ok(removed)
}

struct Source {
    row: backup::Model,
    site: Id,
    coming: Option<Coming>,
}

async fn source<P>(call: &Call<P>, id: &Id) -> Result<Source> {
    let row = finished(call.db(), id).await?;
    let coming = Found::of(call, &row).await?.coming(&row)?;
    let site = site_id_of(&row)?;
    Ok(Source { row, site, coming })
}

fn site_id_of(row: &backup::Model) -> Result<Id> {
    row.site_id
        .parse()
        .map_err(|_| KeelError::internal(SITE_ROW).param("site", row.site_id.as_str()))
}

#[derive(Default)]
pub(crate) struct Missing {
    pub(crate) databases: Vec<String>,
    pub(crate) mailboxes: Vec<String>,
}

pub(crate) async fn not_coming_back<P>(call: &Call<P>, row: &backup::Model) -> Result<Missing> {
    if row.databases.0.is_empty() && row.postgres.0.is_empty() && row.mailboxes.0.is_empty() {
        return Ok(Missing::default());
    }
    let site = site_id_of(row)?;
    let found = match site_of(call, &site).await {
        Ok(view) => target(call, &view).await.map(|target| (view, target)),
        Err(error) => Err(error),
    };
    let (view, target) = match found {
        Ok(found) => found,
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(Missing::default()),
        Err(error) => return Err(error),
    };
    let db = call.db();
    let mailboxes = mailboxes_of(call, &target.account, &view.domain).await?;
    let lookup = call.require::<dyn Databases>()?;
    let held = lookup.of_user(db, &target.account, &target.user).await?;
    let postgres = lookup
        .postgres_of_user(db, &target.account, &target.user)
        .await?;
    Ok(Missing {
        databases: unrestorable(&row.databases.0, &held, &row.postgres.0, &postgres),
        mailboxes: without_mailbox(&row.mailboxes.0, &mailboxes)
            .cloned()
            .collect(),
    })
}

async fn mailboxes_of<P>(call: &Call<P>, account: &Id, domain: &str) -> Result<Vec<Mailbox>> {
    call.require::<dyn Mailboxes>()?
        .of_domain(call.db(), account, domain)
        .await
}

pub(crate) async fn queue_restore<P>(call: &Call<P>, id: &Id) -> Result<TaskRef> {
    let Source { site, .. } = source(call, id).await?;
    site_of(call, &site).await?;
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![APPLY.to_owned()]);
    let task = runner
        .enqueue(
            call.tx()?,
            TaskSpec {
                function: APPLY.to_owned(),
                params: json!({ "id": id }),
                principal,
                class: CLASS.to_owned(),
                sequence: Vec::new(),
                resumable: false,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    call.after_commit(move |_| async move { runner.wake(task).await });
    Ok(TaskRef::new(task))
}

struct Aim {
    account: Id,
    user: Id,
    request: SiteArchive,
    passed: Vec<String>,
}

struct Wanted {
    databases: Vec<String>,
    postgres: Vec<String>,
    left: Vec<String>,
}

impl Wanted {
    fn of(row: &backup::Model, share: Option<&Share>) -> Self {
        let Some(share) = share else {
            return Self {
                databases: row.databases.0.clone(),
                postgres: row.postgres.0.clone(),
                left: Vec::new(),
            };
        };
        let mut left = Vec::new();
        let mut kept = |kind: &str, names: &[String], own: &[String]| -> Vec<String> {
            let (kept, others): (Vec<String>, Vec<String>) =
                names.iter().cloned().partition(|name| own.contains(name));
            left.extend(others.iter().map(|name| {
                let why = if share.without.contains(name) && kind == POSTGRES_KIND {
                    DATABASE_NOT_WORKING
                } else if share.held.contains(name) {
                    HELD_BY_ANOTHER
                } else {
                    ALREADY_BACK
                };
                skipped(kind, name, why)
            }));
            kept
        };
        let databases = kept(MARIADB_KIND, &row.databases.0, &share.databases);
        let postgres = kept(POSTGRES_KIND, &row.postgres.0, &share.postgres);
        Self {
            databases,
            postgres,
            left,
        }
    }
}

async fn aimed<P>(
    call: &Call<P>,
    row: &backup::Model,
    site: &Id,
    share: Option<&Share>,
) -> Result<Aim> {
    let db = call.db();
    let view = site_of(call, site).await?;
    let target = target(call, &view).await?;
    let lookup = call.require::<dyn Databases>()?;
    let held = lookup.of_user(db, &target.account, &target.user).await?;
    let wanted = Wanted::of(row, share);
    let mut passed = wanted.left;
    passed.extend(not_working(&wanted.databases, &held));
    let databases: Vec<String> = held
        .into_iter()
        .filter(|name| wanted.databases.contains(name))
        .collect();
    let mut postgres = lookup
        .postgres_of_user(db, &target.account, &target.user)
        .await?;
    passed.extend(passed_over(&wanted.postgres, &postgres));
    postgres
        .retain(|database| database.barred.is_none() && wanted.postgres.contains(&database.name));
    refuse_paused(call, &on_this_host(&databases, &postgres))?;
    let mut mailboxes = mailboxes_of(call, &target.account, &view.domain).await?;
    passed.extend(
        without_mailbox(&row.mailboxes.0, &mailboxes)
            .map(|address| skipped(MAILBOX_KIND, address, MAILBOX_GONE)),
    );
    mailboxes.retain(|mailbox| row.mailboxes.0.contains(&mailbox.address));
    let inner_roots = call
        .require::<dyn Sites>()?
        .roots_below(db, &target.path)
        .await?;
    let run = Id::generate().to_string();
    Ok(Aim {
        account: target.account,
        user: target.user,
        request: SiteArchive {
            archive: row.file.clone(),
            domain: row.domain.clone(),
            home: target.home,
            root: target.root,
            databases: dumps_of(&run, databases),
            postgres: postgres_dumps_of(&run, &postgres),
            mailboxes: maildirs(mailboxes),
            outside: None,
            inner_roots,
        },
        passed,
    })
}

pub(crate) async fn restore<P>(call: &Call<P>, id: &Id, share: Option<&Share>) -> Result<Restored> {
    let Source { row, site, coming } = source(call, id).await?;
    let aim = aimed(call, &row, &site, share).await?;
    let lacks_php = rebuild::lacks_php(call, &row.site_id).await?;
    note(call, &format!("restoring {} from {}", row.domain, row.file)).await?;
    let restored = match coming {
        None => put_back(call, &row, &site, aim, None).await?,
        Some(coming) => {
            let landed = coming.fetched(call, &row).await?;
            rebuild::reached(call, rebuild::UNPACKING).await?;
            match aimed_again(call, id, &site, share, &landed).await {
                Ok(aim) => put_back(call, &row, &site, aim, Some(landed)).await?,
                Err(refused) => {
                    landed.clear().await;
                    return Err(refused);
                }
            }
        }
    };
    let now = call.require::<dyn Clock>()?.now();
    rebuild::returned(call.db(), now, &row, &restored, share, lacks_php).await?;
    Ok(restored)
}

async fn aimed_again<P>(
    call: &Call<P>,
    id: &Id,
    site: &Id,
    share: Option<&Share>,
    landed: &Landed,
) -> Result<Aim> {
    let row = finished(call.db(), id).await?;
    let aim = aimed(call, &row, site, share).await?;
    Ok(Aim {
        request: landed.instead_of(aim.request),
        ..aim
    })
}

async fn put_back<P>(
    call: &Call<P>,
    row: &backup::Model,
    site: &Id,
    aim: Aim,
    landed: Option<Landed>,
) -> Result<Restored> {
    let lookup = call.require::<dyn Databases>()?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(call));
    let work = Work {
        call,
        host: &host,
        lookup: lookup.as_ref(),
        account: aim.account,
        user: aim.user,
    };
    for line in &aim.passed {
        work.note(line).await?;
    }
    let restored = work.unpack(site, &row.id, &aim.request, landed).await;
    work.remove_dumps(&aim.request).await?;
    let restored = restored?;
    work.note(&format!(
        "restored {} file(s), {} database(s) and {} mailbox(es)",
        restored.files,
        restored.databases.len() + restored.postgres.len(),
        restored.mailboxes.len()
    ))
    .await?;
    Ok(restored)
}

pub(crate) async fn note<P>(call: &Call<P>, line: &str) -> Result<()> {
    match call.task() {
        Some(task) => task.log(line).await,
        None => Ok(()),
    }
}

struct Work<'a, P> {
    call: &'a Call<P>,
    host: &'a Host<'a>,
    lookup: &'a dyn Databases,
    account: Id,
    user: Id,
}

impl<P> Work<'_, P> {
    async fn note(&self, line: &str) -> Result<()> {
        note(self.call, line).await
    }

    async fn send(&self, row: &backup::Model) -> Result<()> {
        let line = match send(self.call, self.host, row).await {
            Ok(Sent::Nowhere) => return Ok(()),
            Ok(Sent::Queued) => "the archive waits for its turn to the storage",
            Ok(Sent::Refused) => STAYS,
            Err(error) => {
                tracing::error!(
                    backup = %row.id,
                    error = %error,
                    "it could not be written down why a site backup is not on its way to its storage; the hourly job tries again"
                );
                STAYS
            }
        };
        self.note(line).await
    }

    async fn holds(&self, database: &str) -> Result<bool> {
        Ok(self
            .lookup
            .of_user(self.call.db(), &self.account, &self.user)
            .await?
            .iter()
            .any(|name| name == database))
    }

    async fn postgres(&self, database: &str) -> Result<Option<PostgresDatabase>> {
        Ok(self
            .lookup
            .postgres_of_user(self.call.db(), &self.account, &self.user)
            .await?
            .into_iter()
            .find(|found| found.name == database && found.barred.is_none()))
    }

    async fn make(
        &self,
        row: &backup::Model,
        request: &SiteArchive,
        elsewhere: &[String],
        passed: &[String],
    ) -> Result<Contents> {
        self.note(&format!("backing up {} into {}", row.domain, row.file))
            .await?;
        if !elsewhere.is_empty() {
            self.note(&format!(
                "skipped {} database(s) on other database servers, since a backup copies only the databases of the local server: {}",
                elsewhere.len(),
                elsewhere.join(", ")
            ))
            .await?;
        }
        for line in passed {
            self.note(line).await?;
        }
        let made = self.pack(&row.id, request).await;
        self.remove_dumps(request).await?;
        made
    }

    async fn wanted(&self, id: &str) -> Result<()> {
        let pending = backup::Entity::find_by_id(id)
            .one(self.call.db())
            .await?
            .is_some_and(|row| row.state == STATE_PENDING);
        if pending {
            Ok(())
        } else {
            Err(KeelError::conflict(DROPPED).param("id", id))
        }
    }

    async fn pack(&self, id: &str, request: &SiteArchive) -> Result<Contents> {
        let mut archive = SiteArchive {
            databases: Vec::with_capacity(request.databases.len()),
            postgres: Vec::with_capacity(request.postgres.len()),
            ..request.clone()
        };
        for dump in &request.databases {
            self.wanted(id).await?;
            if !self.holds(&dump.database).await? {
                self.note(&skipped(MARIADB_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            }
            self.note(&format!("dumping the database {}", dump.database))
                .await?;
            let dumped = self
                .host
                .op::<_, Value>(
                    MARIADB,
                    &json!({
                        "statement": "dump",
                        "database": dump.database,
                        "dest": { "root": DUMPS_ROOT, "name": dump.dump },
                    }),
                )
                .await;
            if let Err(error) = dumped {
                if self.holds(&dump.database).await? {
                    return Err(error);
                }
                self.note(&skipped(MARIADB_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            }
            archive.databases.push(dump.clone());
        }
        for dump in &request.postgres {
            self.wanted(id).await?;
            if self.postgres(&dump.database).await?.is_none() {
                self.note(&skipped(POSTGRES_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            }
            self.note(&format!(
                "dumping the PostgreSQL database {}",
                dump.database
            ))
            .await?;
            let dumped = self
                .host
                .op::<_, Dumped>(
                    POSTGRES_DUMP,
                    &json!({
                        "database": dump.database,
                        "dest": { "root": DUMPS_ROOT, "name": dump.dump },
                    }),
                )
                .await;
            match dumped {
                Ok(Dumped { size }) => archive.postgres.push(PostgresDump {
                    size: Some(size),
                    ..dump.clone()
                }),
                Err(error) => {
                    if self.postgres(&dump.database).await?.is_some() {
                        return Err(error);
                    }
                    self.note(&skipped(POSTGRES_KIND, &dump.database, DATABASE_GONE))
                        .await?;
                }
            }
        }
        self.wanted(id).await?;
        let packed: Result<Contents> = self.host.long_op(PACK, &archive).await;
        packed.map_err(|error| {
            let told = UNFIT.into_iter().find(|key| error.key() == *key);
            match told {
                Some(key) => KeelError::conflict(key),
                None => error,
            }
        })
    }

    async fn stands(&self, site: &Id) -> Result<()> {
        self.call
            .require::<dyn Sites>()?
            .document_root(self.call.db(), site)
            .await?
            .map(drop)
            .ok_or_else(|| KeelError::not_found(SITE_GONE).param("site", site.to_string()))
    }

    async fn unpack(
        &self,
        site: &Id,
        id: &str,
        request: &SiteArchive,
        landed: Option<Landed>,
    ) -> Result<Restored> {
        let unpacked: Result<Contents> = self.host.long_op(UNPACK, request).await;
        if let Some(landed) = landed {
            landed.clear().await;
        }
        let contents = unpacked?;
        self.stands(site).await?;
        if contents.foreign {
            self.note(FOREIGN).await?;
        }
        if let Some(line) = contents.set_aside.told() {
            self.note(&line).await?;
        }
        let mut restored = Restored {
            id: id.to_owned(),
            files: contents.files,
            databases: Vec::with_capacity(contents.databases.len()),
            postgres: Vec::with_capacity(contents.postgres.len()),
            mailboxes: contents.mailboxes,
        };
        if !(contents.databases.is_empty() && contents.postgres.is_empty()) {
            rebuild::reached(self.call, rebuild::IMPORTING).await?;
        }
        for dump in &request.databases {
            if !contents.databases.contains(&dump.database) {
                continue;
            }
            self.stands(site).await?;
            if !self.holds(&dump.database).await? {
                self.note(&skipped(MARIADB_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            }
            self.note(&format!("importing the database {}", dump.database))
                .await?;
            let imported = self
                .host
                .op::<_, Imported>(
                    MARIADB,
                    &json!({
                        "statement": "import",
                        "database": dump.database,
                        "source": { "root": DUMPS_ROOT, "name": dump.dump },
                    }),
                )
                .await;
            let imported = match imported {
                Ok(imported) => imported,
                Err(error) => {
                    if self.holds(&dump.database).await? {
                        return Err(error);
                    }
                    self.note(&skipped(MARIADB_KIND, &dump.database, DATABASE_GONE))
                        .await?;
                    continue;
                }
            };
            if !imported.uses_another_database.is_empty() {
                self.note(&format!(
                    "these use another database and will not run until somebody with rights on both creates them again: {}",
                    imported.uses_another_database.join(", ")
                ))
                .await?;
            }
            restored.databases.push(dump.database.clone());
        }
        for dump in &request.postgres {
            let Some(copy) = contents
                .postgres
                .iter()
                .find(|copy| copy.database == dump.database)
            else {
                self.note(&skipped(POSTGRES_KIND, &dump.database, DUMP_MISSING))
                    .await?;
                continue;
            };
            self.stands(site).await?;
            let Some(database) = self.postgres(&dump.database).await? else {
                self.note(&skipped(POSTGRES_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            };
            self.note(&format!(
                "importing the PostgreSQL database {}",
                dump.database
            ))
            .await?;
            let imported = self
                .host
                .op::<_, Value>(
                    POSTGRES_IMPORT,
                    &json!({
                        "database": dump.database,
                        "source": { "root": DUMPS_ROOT, "name": dump.dump },
                        "size": copy.size,
                        "access": database.access,
                    }),
                )
                .await;
            if let Err(error) = imported {
                if self.postgres(&dump.database).await?.is_some() {
                    return Err(error);
                }
                self.note(&skipped(POSTGRES_KIND, &dump.database, DATABASE_GONE))
                    .await?;
                continue;
            }
            restored.postgres.push(dump.database.clone());
            self.catch_up(&database).await?;
        }
        Ok(restored)
    }

    async fn catch_up(&self, database: &PostgresDatabase) -> Result<()> {
        let sent = self
            .lookup
            .catch_up_postgres(
                self.call.db(),
                &origin(self.call),
                &self.account,
                &self.user,
                database,
            )
            .await;
        if let Err(error) = sent {
            self.note(&format!(
                "the rights on the PostgreSQL database {} that changed during its restore were not all sent; the database users with an error are sent again from their screen: {}",
                database.name,
                detail(&error)
            ))
            .await?;
        }
        Ok(())
    }

    async fn remove_dumps(&self, request: &SiteArchive) -> Result<()> {
        let mut files: Vec<&str> = Vec::new();
        files.extend(request.databases.iter().map(|dump| dump.dump.as_str()));
        files.extend(request.postgres.iter().map(|dump| dump.dump.as_str()));
        for file in files {
            if let Err(error) = self
                .host
                .fs()
                .remove(&Dest::new(DUMPS_ROOT, file), false)
                .await
            {
                self.note(&format!("the dump {file} stays behind: {}", detail(&error)))
                    .await?;
            }
        }
        Ok(())
    }
}

pub(crate) fn databases_paused<P>(call: &Call<P>) -> Result<bool> {
    Ok(call.require::<dyn Components>()?.paused(DATABASES))
}

fn refuse_paused<P>(call: &Call<P>, databases: &[String]) -> Result<()> {
    if databases.is_empty() || !databases_paused(call)? {
        return Ok(());
    }
    let name = call
        .require::<dyn Texts>()?
        .text(&call.principal().lang, DATABASES_TITLE, &json!({}))
        .ok_or_else(|| KeelError::internal("keel.error.internal").param("key", DATABASES_TITLE))?;
    Err(KeelError::conflict(DATABASES_OFF)
        .param("name", name)
        .param("databases", databases.join(", ")))
}

pub(crate) async fn refuse_early(call: Call<Value>) -> Result<Before> {
    if !call.principal().scope.admits_write() {
        return Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", CREATE));
    }
    if let Some(site) = call.params()["site"].as_str()
        && rebuild::awaits(call.db(), site).await?
    {
        let site: Id = serde_json::from_value(call.params()["site"].clone())?;
        let view = site_of(&call, &site).await?;
        rebuild::refuse(call.db(), &view).await?;
    }
    if databases_paused(&call)? {
        let site: Id = serde_json::from_value(call.params()["site"].clone())?;
        refuse_paused(&call, &databases_of(&call, &site).await?)?;
    }
    Ok(Before::Proceed)
}

pub(crate) async fn databases_of<P>(call: &Call<P>, site: &Id) -> Result<Vec<String>> {
    let view = site_of(call, site).await?;
    let (_, account, user) = owner_of(&view)?;
    let lookup = call.require::<dyn Databases>()?;
    let databases = lookup.of_user(call.db(), &account, &user).await?;
    let mut postgres = lookup.postgres_of_user(call.db(), &account, &user).await?;
    postgres.retain(|database| database.barred.is_none());
    Ok(on_this_host(&databases, &postgres))
}

fn on_this_host(databases: &[String], postgres: &[PostgresDatabase]) -> Vec<String> {
    let mut held = databases.to_vec();
    held.extend(named(postgres));
    held
}

fn owner_of(view: &SiteView) -> Result<(Id, Id, Id)> {
    let read = |id: &str| -> Result<Id> {
        id.parse()
            .map_err(|_| KeelError::internal(SITE_ROW).param("site", view.id.as_str()))
    };
    Ok((
        read(&view.id)?,
        read(&view.account_id)?,
        read(&view.user_id)?,
    ))
}

pub(crate) async fn site_of<P>(call: &Call<P>, site: &Id) -> Result<SiteView> {
    let value = call
        .invoke(SITE_GET, json!({ "id": site }))
        .await
        .map_err(|error| {
            if error.code() == ErrorCode::NotFound {
                KeelError::not_found(SITE).field("site")
            } else {
                error
            }
        })?;
    serde_json::from_value(value).map_err(|error| {
        KeelError::internal(SITE_ROW)
            .param("site", site.to_string())
            .param("detail", error.to_string())
    })
}

pub(crate) async fn finished(db: &Db, id: &Id) -> Result<backup::Model> {
    let row = backup::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(MISSING).param("id", id.to_string()))?;
    if row.state == STATE_ACTIVE {
        Ok(row)
    } else {
        Err(KeelError::conflict(NOT_READY).param("id", id.to_string()))
    }
}

pub(crate) fn forget_after_commit<P>(call: &Call<P>, files: Vec<String>) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let executor = call.require::<dyn HostExecutor>()?;
    call.after_commit(move |ctx| async move {
        let host = executor.on(Origin::new(PRODUCT, ctx.principal(), ctx.request_id()));
        remove_archives(&host, &files).await
    });
    Ok(())
}

async fn target<P>(call: &Call<P>, view: &SiteView) -> Result<Target> {
    let (site, account, user) = owner_of(view)?;
    let root = call
        .require::<dyn Sites>()?
        .document_root(call.db(), &site)
        .await?
        .ok_or_else(|| KeelError::not_found(SITE_GONE).param("site", view.id.as_str()))?;
    let home = Path::new(&root.home)
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| KeelError::internal(SITE_ROW).param("site", view.id.as_str()))?
        .to_owned();
    Ok(Target {
        account,
        user,
        home,
        root: root.root,
        path: root.path,
    })
}

pub(crate) async fn remove_archives(host: &Host<'_>, files: &[String]) -> Result<()> {
    let mut outcome = Ok(());
    for file in files {
        if let Err(error) = host
            .fs()
            .remove(&Dest::new(ARCHIVES_ROOT, file), false)
            .await
        {
            outcome = outcome.and(Err(error));
        }
    }
    outcome
}

fn named(databases: &[PostgresDatabase]) -> Vec<String> {
    databases
        .iter()
        .map(|database| database.name.clone())
        .collect()
}

fn left_out(contents: &Contents) -> Option<String> {
    let files = contents.left_out.filter(|files| *files > 0)?;
    let first = contents.left_out_first.as_deref().unwrap_or_default();
    Some(format!(
        "left out {files} file(s) of another user of the system or link(s) among the letters, the first of them {first}"
    ))
}

fn skipped(kind: &str, name: &str, why: &str) -> String {
    format!("skipped the {kind} {name}: {why}")
}

fn without_mailbox<'a>(
    wanted: &'a [String],
    found: &'a [Mailbox],
) -> impl Iterator<Item = &'a String> {
    wanted
        .iter()
        .filter(|address| found.iter().all(|mailbox| mailbox.address != **address))
}

fn unworking<'a>(wanted: &'a [String], held: &'a [String]) -> impl Iterator<Item = &'a String> {
    wanted.iter().filter(|name| !held.contains(name))
}

fn left_alone<'a>(
    wanted: &'a [String],
    found: &'a [PostgresDatabase],
) -> impl Iterator<Item = (&'a String, &'static str)> {
    wanted.iter().filter_map(|name| {
        let why = match found.iter().find(|database| database.name == *name) {
            None => DATABASE_GONE,
            Some(database) => match database.barred? {
                PostgresBar::Name => NAME_BARRED,
                PostgresBar::Owner => OWNER_BARRED,
            },
        };
        Some((name, why))
    })
}

fn not_working(wanted: &[String], held: &[String]) -> Vec<String> {
    unworking(wanted, held)
        .map(|name| skipped(MARIADB_KIND, name, DATABASE_NOT_WORKING))
        .collect()
}

fn passed_over(wanted: &[String], found: &[PostgresDatabase]) -> Vec<String> {
    left_alone(wanted, found)
        .map(|(name, why)| skipped(POSTGRES_KIND, name, why))
        .collect()
}

fn unrestorable(
    databases: &[String],
    held: &[String],
    postgres: &[String],
    found: &[PostgresDatabase],
) -> Vec<String> {
    unworking(databases, held)
        .chain(left_alone(postgres, found).map(|(name, _)| name))
        .cloned()
        .collect()
}

fn dumps_of(run: &str, databases: Vec<String>) -> Vec<DatabaseDump> {
    databases
        .into_iter()
        .enumerate()
        .map(|(index, database)| DatabaseDump {
            database,
            dump: names::dump_of(run, index),
        })
        .collect()
}

fn postgres_dumps_of(run: &str, databases: &[PostgresDatabase]) -> Vec<PostgresDump> {
    databases
        .iter()
        .enumerate()
        .map(|(index, database)| PostgresDump {
            database: database.name.clone(),
            dump: names::postgres_dump_of(run, index),
            size: None,
        })
        .collect()
}

fn maildirs(mailboxes: Vec<Mailbox>) -> Vec<MailboxDir> {
    mailboxes
        .into_iter()
        .map(|mailbox| MailboxDir {
            address: mailbox.address,
            maildir: mailbox.maildir,
        })
        .collect()
}

pub(crate) fn origin<P>(call: &Call<P>) -> Origin {
    Origin::new(PRODUCT, call.principal(), call.request_id())
}

pub(crate) fn detail(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_postgres_database_left_out_is_named_with_its_own_reason() {
        let database = |name: &str, barred| PostgresDatabase {
            name: name.to_owned(),
            barred,
            access: Vec::new(),
        };
        let found = [
            database("shop", None),
            database("pg_shop", Some(PostgresBar::Name)),
            database("taken", Some(PostgresBar::Owner)),
            database("unasked", Some(PostgresBar::Owner)),
        ];
        let wanted = ["shop", "pg_shop", "taken", "gone"].map(str::to_owned);
        assert_eq!(
            passed_over(&wanted, &found),
            [
                skipped(POSTGRES_KIND, "pg_shop", NAME_BARRED),
                skipped(POSTGRES_KIND, "taken", OWNER_BARRED),
                skipped(POSTGRES_KIND, "gone", DATABASE_GONE),
            ]
        );
        let databases = ["hp_shop", "hp_gone"].map(str::to_owned);
        assert_eq!(
            unrestorable(&databases, &databases[..1], &wanted, &found),
            ["hp_gone", "pg_shop", "taken", "gone"]
        );
    }
}
