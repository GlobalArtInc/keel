use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::system::Components;
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{Mutex, Notify};
use keel::types::ErrorCode;
use keel_host::api::{Dest, Host, HostExecutor, Origin};
use keel_hosting_web::api::Sites;

use crate::component::{COMPONENT, SERVICE};
use crate::{PRODUCT, STATE_ACTIVE, STATE_ERROR, account, names};

pub(crate) const PASSWD_TEMPLATE: &str = "panel/vsftpd-passwd.j2";
pub(crate) const USER_TEMPLATE: &str = "panel/vsftpd-user.conf.j2";
pub(crate) const VSFTPD_CHECK: &str = "vsftpd.check";

const PASSWD_ROOT: &str = "ftp";
const USERS_ROOT: &str = "ftp-users";
const PASSWD_FILE: &str = "keel-panel-passwd";
const MODE: &str = "0600";
const FILE: &str = "file";
const HOST_POLICY: &str = "host.error.policy";
const DETACHED: &str = "hosting.ftp.error.detached";
const SITE_GONE: &str = "hosting.ftp.error.site_gone";
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MAX: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(crate) struct Changed {
    pub(crate) accounts: Vec<String>,
    pub(crate) gone: Vec<String>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Login {
    login: String,
    hash: String,
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    sites: Arc<dyn Sites>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
}

#[derive(Default)]
enum Due {
    #[default]
    All,
    Rows(BTreeSet<String>),
}

impl Due {
    fn covers(&self, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Rows(ids) => ids.contains(id),
        }
    }
}

#[derive(Default)]
struct Standing {
    due: Due,
    gone: BTreeSet<String>,
}

#[derive(Default)]
struct Round {
    present: BTreeSet<String>,
    tried: BTreeSet<String>,
    failed: BTreeMap<String, KeelError>,
}

enum Caught {
    Absent,
    Skipped(BTreeMap<String, String>),
}

#[derive(Default)]
pub(crate) struct Ftp {
    turn: Mutex<Standing>,
    attached: OnceLock<Attached>,
    woken: Notify,
}

impl Ftp {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            sites: ctx.require::<dyn Sites>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
        });
        Ok(())
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    pub(crate) fn wake(&self) {
        self.woken.notify_one();
    }

    pub(crate) async fn apply(&self, ctx: &AfterContext, changed: Changed) -> Result<()> {
        let attached = self.attached()?;
        let mut standing = self.turn.lock().await;
        standing.gone.extend(changed.gone);
        let db = ctx.db()?;
        let host = attached
            .host
            .on(Origin::new(PRODUCT, ctx.principal(), ctx.request_id()));
        let rows = accounts(db).await.inspect_err(|_| self.wake())?;
        let marked: Vec<&account::Model> = rows
            .iter()
            .filter(|row| row.state != STATE_ACTIVE || changed.accounts.contains(&row.id))
            .collect();
        let chosen: BTreeSet<&str> = marked.iter().map(|row| row.id.as_str()).collect();
        let mut round = Round::default();
        let written = attached
            .write(&host, db, &rows, &chosen, &mut standing, &mut round)
            .await;
        let removed = match &written {
            Ok(()) => remove(&host, &rows, &round.present, &mut standing).await,
            Err(_) => Ok(()),
        };
        if written.is_err() || removed.is_err() || !round.failed.is_empty() {
            self.wake();
        }
        for row in &marked {
            let error = round.failed.get(&row.id).or(written.as_ref().err());
            settle(db, attached.clock.now(), row, error.map(detail)).await?;
        }
        let first = marked
            .iter()
            .find_map(|row| round.failed.remove(&row.id))
            .map_or(Ok(()), Err);
        written.and(removed).and(first)
    }

    pub(crate) async fn follow(self: Arc<Self>, db: Db) {
        let mut pause = AGAIN;
        let mut told = None;
        loop {
            let caught = self.catch_up(&db).await;
            let settled = matches!(&caught, Ok(Caught::Skipped(skipped)) if skipped.is_empty());
            let seen = match &caught {
                Ok(Caught::Absent) => None,
                Ok(Caught::Skipped(skipped)) => Some(Ok(skipped.clone())),
                Err(error) => Some(Err(error.key().to_owned())),
            };
            if told != seen {
                let before = match told.take() {
                    Some(Ok(skipped)) => skipped,
                    _ => BTreeMap::new(),
                };
                tell(&caught, &before);
                told = seen;
            }
            let woken = self.woken.notified();
            if settled {
                woken.await;
                pause = AGAIN;
            } else if tokio::time::timeout(pause, woken).await.is_ok() {
                pause = AGAIN;
            } else {
                pause = (pause * 2).min(AGAIN_MAX);
            }
        }
    }

    async fn catch_up(&self, db: &Db) -> Result<Caught> {
        let attached = self.attached()?;
        let mut standing = self.turn.lock().await;
        let rows = accounts(db).await?;
        let first = matches!(standing.due, Due::All);
        let none = rows.is_empty() && standing.gone.is_empty();
        if none && !first {
            return Ok(Caught::Skipped(BTreeMap::new()));
        }
        if attached.components.paused(COMPONENT) {
            return Ok(Caught::Absent);
        }
        let request = Id::generate().to_string();
        let host = attached.host.on(Origin::installation(PRODUCT, &request));
        if none && !has_list(&host).await? {
            return Ok(Caught::Skipped(BTreeMap::new()));
        }
        if host.pkg().get(SERVICE).await?.is_none() {
            return Ok(Caught::Absent);
        }
        let unsettled: BTreeSet<&str> = rows
            .iter()
            .filter(|row| row.state != STATE_ACTIVE && !row.suspended)
            .map(|row| row.id.as_str())
            .collect();
        let mut round = Round::default();
        attached
            .write(&host, db, &rows, &unsettled, &mut standing, &mut round)
            .await?;
        let suspended = rows.iter().filter(|row| row.suspended).count();
        if first && suspended > 0 {
            tracing::info!(
                logins = suspended,
                "the suspended FTP logins stay out of the password list"
            );
        }
        for row in &rows {
            let error = round.failed.get(&row.id).map(detail);
            let outdated = match &error {
                Some(_) => !round.present.contains(&row.login) && row.error != error,
                None => unsettled.contains(row.id.as_str()),
            };
            if outdated {
                settle(db, attached.clock.now(), row, error).await?;
            }
        }
        remove(&host, &rows, &round.present, &mut standing).await?;
        Ok(Caught::Skipped(
            rows.iter()
                .filter_map(|row| {
                    let error = round.failed.get(&row.id)?;
                    Some((row.login.clone(), detail(error)))
                })
                .collect(),
        ))
    }
}

impl Attached {
    async fn write(
        &self,
        host: &Host<'_>,
        db: &Db,
        rows: &[account::Model],
        chosen: &BTreeSet<&str>,
        standing: &mut Standing,
        round: &mut Round,
    ) -> Result<()> {
        let written = self
            .place_all(host, db, rows, chosen, &standing.due, round)
            .await;
        match (&written, &mut standing.due) {
            (Ok(()), due) => *due = Due::Rows(round.failed.keys().cloned().collect()),
            (Err(_), Due::Rows(ids)) => ids.extend(mem::take(&mut round.tried)),
            (Err(_), Due::All) => {}
        }
        written
    }

    async fn place_all(
        &self,
        host: &Host<'_>,
        db: &Db,
        rows: &[account::Model],
        chosen: &BTreeSet<&str>,
        due: &Due,
        round: &mut Round,
    ) -> Result<()> {
        round.present = host
            .fs()
            .list(USERS_ROOT)
            .await?
            .into_iter()
            .filter(|entry| entry.kind == FILE)
            .map(|entry| entry.name)
            .collect();
        for row in rows {
            let wanted = chosen.contains(row.id.as_str())
                || (!row.suspended && (due.covers(&row.id) || !round.present.contains(&row.login)));
            if !wanted {
                continue;
            }
            round.tried.insert(row.id.clone());
            if let Err(error) = place(host, db, self.sites.as_ref(), row).await {
                round.failed.insert(row.id.clone(), error);
            }
        }
        let kept = |row: &account::Model| {
            !chosen.contains(row.id.as_str()) && round.present.contains(&row.login)
        };
        let left = rows
            .iter()
            .any(|row| round.failed.contains_key(&row.id) && kept(row));
        let lines = if left {
            served(host).await?
        } else {
            BTreeSet::new()
        };
        let logins: Vec<Login> = rows
            .iter()
            .filter(|row| {
                !row.suspended
                    && (!round.failed.contains_key(&row.id)
                        || (kept(row) && lines.contains(&line_of(row))))
            })
            .map(|row| Login {
                login: row.login.clone(),
                hash: row.password_hash.clone(),
            })
            .collect();
        host.template(PASSWD_TEMPLATE)
            .vars(&json!({ "accounts": logins }))
            .dest(PASSWD_ROOT, PASSWD_FILE)
            .mode(MODE)
            .validate(VSFTPD_CHECK)
            .apply()
            .await
            .map(drop)
    }
}

async fn accounts(db: &Db) -> Result<Vec<account::Model>> {
    Ok(account::Entity::find()
        .order_by_asc(account::Column::Login)
        .all(db)
        .await?)
}

async fn has_list(host: &Host<'_>) -> Result<bool> {
    match host.fs().list(PASSWD_ROOT).await {
        Ok(entries) => Ok(entries.iter().any(|entry| entry.name == PASSWD_FILE)),
        Err(error) if error.key() == HOST_POLICY => Ok(false),
        Err(error) => Err(error),
    }
}

async fn served(host: &Host<'_>) -> Result<BTreeSet<String>> {
    match host.fs().read(&Dest::new(PASSWD_ROOT, PASSWD_FILE)).await {
        Ok(file) => Ok(file.content.lines().map(str::to_owned).collect()),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

fn line_of(row: &account::Model) -> String {
    format!("{}:{}", row.login, row.password_hash)
}

async fn remove(
    host: &Host<'_>,
    rows: &[account::Model],
    present: &BTreeSet<String>,
    standing: &mut Standing,
) -> Result<()> {
    let mut removed = Ok(());
    for login in mem::take(&mut standing.gone) {
        if !present.contains(&login) || rows.iter().any(|row| row.login == login) {
            continue;
        }
        let dest = Dest::new(USERS_ROOT, &login);
        match host.fs().remove(&dest, false).await {
            Ok(_) => {}
            Err(error) if error.key() == HOST_POLICY => tracing::warn!(
                login,
                error = %error,
                "the policy of the host does not let the panel remove the file of a deleted FTP login; the file stays and the login is not listed"
            ),
            Err(error) => {
                standing.gone.insert(login);
                removed = removed.and(Err(error));
            }
        }
    }
    removed
}

fn tell(caught: &Result<Caught>, before: &BTreeMap<String, String>) {
    match caught {
        Ok(Caught::Absent) => {}
        Ok(Caught::Skipped(skipped)) => {
            for (login, error) in skipped
                .iter()
                .filter(|(login, error)| before.get(*login) != Some(*error))
            {
                tracing::warn!(
                    login,
                    error,
                    "the file of an FTP login could not be written, so the login is skipped and tried again"
                );
            }
        }
        Err(error) => tracing::warn!(
            error = %error,
            "the files of the FTP logins could not be compared with this host; they stay as they are and are tried again"
        ),
    }
}

async fn place(host: &Host<'_>, db: &Db, sites: &dyn Sites, row: &account::Model) -> Result<()> {
    let gone = || KeelError::internal(SITE_GONE).param("site", row.site_id.as_str());
    let site: Id = row.site_id.parse().map_err(|_| gone())?;
    let root = sites.document_root(db, &site).await?.ok_or_else(gone)?;
    let directory = names::directory(&row.directory)?;
    host.template(USER_TEMPLATE)
        .vars(&json!({
            "user": root.user,
            "root": names::chroot(&root.path, directory),
        }))
        .dest(USERS_ROOT, &row.login)
        .mode(MODE)
        .validate(VSFTPD_CHECK)
        .apply()
        .await
        .map(drop)
}

async fn settle(
    db: &Db,
    now: DateTime<Utc>,
    row: &account::Model,
    error: Option<String>,
) -> Result<()> {
    let state = if error.is_some() {
        STATE_ERROR
    } else {
        STATE_ACTIVE
    };
    account::Entity::update_many()
        .col_expr(account::Column::State, Expr::value(state))
        .col_expr(account::Column::Error, Expr::value(error))
        .col_expr(account::Column::UpdatedAt, Expr::value(now))
        .filter(account::Column::Id.eq(row.id.as_str()))
        .filter(account::Column::UpdatedAt.eq(row.updated_at))
        .exec(db)
        .await?;
    Ok(())
}

fn detail(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
}
