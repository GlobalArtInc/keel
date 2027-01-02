use std::collections::BTreeSet;
use std::io;
use std::mem;
use std::path::Path;
use std::sync::{Mutex as StdMutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
};
use keel::sdk::system::{Components, account_itself_in_service};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::Mutex;
use keel::sdk::tokio::task::JoinHandle;
use keel::sdk::tokio::time::{Instant, sleep_until};
use keel::types::ErrorCode;
use keel_host::api::{Attributes, Dest, Host, HostExecutor, Origin};

use crate::component::{COMPONENT, PACKAGES};
use crate::config::MailConfig;
use crate::ops::{QUEUE_RETRY, Retried};
use crate::signing::is_not_set_up;
use crate::{PRODUCT, STATE_ACTIVE, STATE_ERROR, domain, mailbox};

pub(crate) const MAP_TEMPLATE: &str = "panel/postfix-map.j2";
pub(crate) const PASSWD_TEMPLATE: &str = "panel/dovecot-passwd.j2";
pub(crate) const POSTFIX_CHECK: &str = "postfix.check";
pub(crate) const DOVECOT_CHECK: &str = "dovecot.check";

pub(crate) const POSTFIX: &str = "postfix";
pub(crate) const DOVECOT: &str = "dovecot";
const POSTMAP: &str = "postmap";
const ARCHIVE: &str = "mail.archive";
const MAPS_ROOT: &str = "mail";
const PASSWD_ROOT: &str = "dovecot";
const MAILDIRS_ROOT: &str = "maildirs";
const DUMPS_ROOT: &str = "dumps";
const BUILT: [&str; 3] = [DOMAINS_FILE, MAILBOXES_FILE, ALIASES_FILE];
const MAPS: [&str; 4] = [DOMAINS_FILE, MAILBOXES_FILE, ALIASES_FILE, SENDERS_FILE];
const PENDING_FILE: &str = "keel-panel-maps.pending";
const DROP_IN_PREFIX: &str = "keel-panel-";
const DOMAINS_FILE: &str = "keel-panel-domains";
const MAILBOXES_FILE: &str = "keel-panel-mailboxes";
const ALIASES_FILE: &str = "keel-panel-aliases";
const SENDERS_FILE: &str = "keel-panel-senders";
const PASSWD_FILE: &str = "keel-panel-passwd";
const ARCHIVE_FILE: &str = "keel-panel-maildirs.tar";
const ARCHIVE_ENTRY: &str = "maildirs.tar";
const MAP_MODE: &str = "0644";
const PASSWD_MODE: &str = "0640";
const PASSWD_OWNER: &str = "dovecot";
const DELIVERED: &str = "OK";
const MAILDIR: &str = "Maildir/";
const HOST_POLICY: &str = "host.error.policy";
const DETACHED: &str = "hosting.mail.error.detached";
const BACKUP_FAILED: &str = "hosting.mail.error.backup";
const ACCOUNT_OF_MAILBOX: &str = "hosting_mailbox.account_id";
const RELOADS_IN: Duration = Duration::from_secs(1);
const BETWEEN_RETRIES: Duration = Duration::from_mins(1);
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MAX: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(crate) struct Changed {
    pub(crate) domains: Vec<String>,
    pub(crate) mailboxes: Vec<String>,
    pub(crate) gone: Vec<String>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Entry {
    key: String,
    value: String,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Account {
    user: String,
    password: String,
    home: String,
    extra: String,
}

struct Unsettled {
    id: String,
    updated_at: DateTime<Utc>,
}

struct Rendered {
    domains: Vec<Unsettled>,
    mailboxes: Vec<Unsettled>,
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    config: Arc<MailConfig>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Maps {
    #[default]
    Unknown,
    Stale,
    Built,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rebuild {
    UnlessBuilt,
    IfStale,
}

impl Rebuild {
    fn is_due(self, maps: Maps) -> bool {
        match self {
            Self::UnlessBuilt => maps != Maps::Built,
            Self::IfStale => maps == Maps::Stale,
        }
    }
}

#[derive(Default)]
struct Standing {
    maps: Maps,
    marked: bool,
    reloaded: bool,
    texts: Option<[String; 4]>,
}

impl Standing {
    async fn mark(&mut self, host: &Host<'_>) -> Result<()> {
        host.fs()
            .write(
                &Dest::new(MAPS_ROOT, PENDING_FILE),
                "",
                &Attributes::default().mode(MAP_MODE),
            )
            .await?;
        self.marked = true;
        self.maps = Maps::Stale;
        Ok(())
    }

    async fn unmark(&mut self, host: &Host<'_>) {
        if !mem::take(&mut self.marked) {
            return;
        }
        if let Err(error) = host
            .fs()
            .remove(&Dest::new(MAPS_ROOT, PENDING_FILE), false)
            .await
        {
            tracing::warn!(
                error = %error,
                "the mark of unbuilt mail maps could not be removed; the maps are built once more at the next start"
            );
        }
    }
}

#[derive(Default)]
struct Asked {
    last: Option<Instant>,
    tried: Option<Instant>,
    task: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Retries(StdMutex<Asked>);

impl Retries {
    fn asked(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask<Attempt, Done>(self: &Arc<Self>, attempt: Attempt)
    where
        Attempt: Fn() -> Done + Send + Sync + 'static,
        Done: Future<Output = ()> + Send,
    {
        let mut asked = self.asked();
        asked.last = Some(Instant::now());
        if asked.task.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let retries = Arc::clone(self);
        asked.task = Some(tokio::spawn(async move {
            while let Some(at) = retries.next_try() {
                sleep_until(at).await;
                retries.begin();
                attempt().await;
                retries.asked().tried = Some(Instant::now());
            }
        }));
    }

    fn next_try(&self) -> Option<Instant> {
        let mut asked = self.asked();
        if asked.last.is_none() {
            asked.task = None;
            return None;
        }
        let soonest = Instant::now() + RELOADS_IN;
        let after_the_last = asked.tried.map(|tried| tried + BETWEEN_RETRIES);
        Some(after_the_last.map_or(soonest, |at| at.max(soonest)))
    }

    fn begin(&self) {
        let mut asked = self.asked();
        asked.last = asked.last.filter(|last| last.elapsed() < RELOADS_IN);
    }
}

#[derive(Default)]
pub(crate) struct Mail {
    turn: Mutex<Standing>,
    retries: Arc<Retries>,
    attached: OnceLock<Attached>,
}

impl Mail {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            clock: ctx.require::<dyn Clock>()?,
            config: ctx.config::<MailConfig>()?,
        });
        Ok(())
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    pub(crate) async fn apply(&self, ctx: &AfterContext, changed: Changed) -> Result<()> {
        let attached = self.attached()?;
        let mut standing = self.turn.lock().await;
        let db = ctx.db()?;
        let origin = Origin::new(PRODUCT, ctx.principal(), ctx.request_id());
        let host = attached.host.on(origin);
        let outcome = render(
            &host,
            db,
            &attached.config,
            &mut standing,
            Rebuild::UnlessBuilt,
        )
        .await;
        self.after_a_reload(attached, &mut standing);
        match &outcome {
            Ok(rendered) => activate(db, attached.clock.now(), rendered).await?,
            Err(error) => refuse(db, attached.clock.now(), &changed, &detail(error)).await?,
        }
        let mut removed = Ok(());
        for id in &changed.gone {
            if let Err(error) = host
                .fs()
                .remove(&Dest::new(MAILDIRS_ROOT, &maildir_of(id)), true)
                .await
            {
                removed = removed.and(Err(error));
            }
        }
        outcome.map(drop).and(removed)
    }

    pub(crate) async fn follow(self: Arc<Self>, components: Arc<dyn Components>, db: Db) {
        let mut pause = AGAIN;
        let mut told = None;
        loop {
            match self.catch_up(components.as_ref(), &db).await {
                Ok(true) => return,
                Ok(false) => told = None,
                Err(error) => {
                    let seen = Some(detail(&error));
                    if told != seen {
                        tracing::warn!(
                            error = %error,
                            "the files of the mail domains and mailboxes could not be brought up to date; they are tried again"
                        );
                        told = seen;
                    }
                }
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(AGAIN_MAX);
        }
    }

    async fn catch_up(&self, components: &dyn Components, db: &Db) -> Result<bool> {
        let attached = self.attached()?;
        let mut standing = self.turn.lock().await;
        if components.paused(COMPONENT) {
            return Ok(false);
        }
        let request = Id::generate().to_string();
        let host = attached.host.on(Origin::installation(PRODUCT, &request));
        let placed = files(&host, MAPS_ROOT).await?;
        if domain::Entity::find().count(db).await? == 0
            && !MAPS.iter().any(|map| placed.contains(*map))
            && !files(&host, PASSWD_ROOT).await?.contains(PASSWD_FILE)
        {
            return Ok(true);
        }
        for package in PACKAGES {
            if host.pkg().get(package).await?.is_none() {
                return Ok(false);
            }
        }
        standing.marked = placed.contains(PENDING_FILE);
        if standing.marked
            || BUILT
                .iter()
                .any(|map| !placed.contains(&format!("{map}.db")))
        {
            standing.maps = Maps::Stale;
        }
        let rebuild = if unsettled(db).await? {
            Rebuild::UnlessBuilt
        } else {
            Rebuild::IfStale
        };
        let rendered = render(&host, db, &attached.config, &mut standing, rebuild).await;
        self.after_a_reload(attached, &mut standing);
        activate(db, attached.clock.now(), &rendered?).await?;
        Ok(true)
    }

    fn after_a_reload(&self, attached: &Attached, standing: &mut Standing) {
        if !mem::take(&mut standing.reloaded) {
            return;
        }
        let executor = Arc::clone(&attached.host);
        self.retries.ask(move || retry(Arc::clone(&executor)));
    }

    pub(crate) async fn archive(&self, dir: &BackupDir) -> Result<()> {
        let attached = self.attached()?;
        if mailbox::Entity::find().count(dir.db()).await? == 0 {
            return Ok(());
        }
        let request = Id::generate().to_string();
        let host = attached.host.on(Origin::installation(PRODUCT, &request));
        let dest = Dest::new(DUMPS_ROOT, ARCHIVE_FILE);
        host.exec_into(ARCHIVE, &dest).await?;
        let source = attached.config.dump_path(ARCHIVE_FILE);
        let copied = copy(Path::new(&source), &dir.path().join(ARCHIVE_ENTRY)).await;
        host.fs().remove(&dest, false).await?;
        copied.map_err(|error| {
            KeelError::internal(BACKUP_FAILED)
                .param("file", source.as_str())
                .source(error)
        })
    }
}

async fn files(host: &Host<'_>, root: &str) -> Result<BTreeSet<String>> {
    match host.fs().list(root).await {
        Ok(entries) => Ok(entries.into_iter().map(|entry| entry.name).collect()),
        Err(error) if error.key() == HOST_POLICY => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

async fn unsettled(db: &Db) -> Result<bool> {
    let domains = domain::Entity::find()
        .filter(domain::Column::State.ne(STATE_ACTIVE))
        .count(db)
        .await?;
    if domains > 0 {
        return Ok(true);
    }
    Ok(mailbox::Entity::find()
        .filter(mailbox::Column::State.ne(STATE_ACTIVE))
        .count(db)
        .await?
        > 0)
}

async fn activate(db: &Db, now: DateTime<Utc>, rendered: &Rendered) -> Result<()> {
    for row in &rendered.domains {
        domain::Entity::update_many()
            .col_expr(domain::Column::State, Expr::value(STATE_ACTIVE))
            .col_expr(domain::Column::Error, Expr::value(None::<String>))
            .col_expr(domain::Column::UpdatedAt, Expr::value(now))
            .filter(domain::Column::Id.eq(row.id.as_str()))
            .filter(domain::Column::UpdatedAt.eq(row.updated_at))
            .exec(db)
            .await?;
    }
    for row in &rendered.mailboxes {
        mailbox::Entity::update_many()
            .col_expr(mailbox::Column::State, Expr::value(STATE_ACTIVE))
            .col_expr(mailbox::Column::Error, Expr::value(None::<String>))
            .col_expr(mailbox::Column::UpdatedAt, Expr::value(now))
            .filter(mailbox::Column::Id.eq(row.id.as_str()))
            .filter(mailbox::Column::UpdatedAt.eq(row.updated_at))
            .exec(db)
            .await?;
    }
    Ok(())
}

async fn refuse(db: &Db, now: DateTime<Utc>, changed: &Changed, error: &str) -> Result<()> {
    domain::Entity::update_many()
        .col_expr(domain::Column::State, Expr::value(STATE_ERROR))
        .col_expr(domain::Column::Error, Expr::value(error))
        .col_expr(domain::Column::UpdatedAt, Expr::value(now))
        .filter(domain::Column::Id.is_in(changed.domains.clone()))
        .exec(db)
        .await?;
    mailbox::Entity::update_many()
        .col_expr(mailbox::Column::State, Expr::value(STATE_ERROR))
        .col_expr(mailbox::Column::Error, Expr::value(error))
        .col_expr(mailbox::Column::UpdatedAt, Expr::value(now))
        .filter(mailbox::Column::Id.is_in(changed.mailboxes.clone()))
        .exec(db)
        .await?;
    Ok(())
}

async fn render(
    host: &Host<'_>,
    db: &Db,
    config: &MailConfig,
    standing: &mut Standing,
    rebuild: Rebuild,
) -> Result<Rendered> {
    let domains = domain::Entity::find()
        .order_by_asc(domain::Column::Name)
        .all(db)
        .await?;
    let mut mailboxes = mailbox::Entity::find()
        .order_by_asc(mailbox::Column::Address)
        .all(db)
        .await?;
    let held = held(db).await?;
    for row in &mut mailboxes {
        row.suspended |= held.contains(&row.id);
    }
    let entries = [
        domain_entries(&domains),
        mailbox_entries(&mailboxes),
        alias_entries(&mailboxes),
        sender_entries(&mailboxes),
    ];
    let mapped = map(host, standing, rebuild, &entries).await;
    let passwords = host
        .template(PASSWD_TEMPLATE)
        .vars(&json!({ "mailboxes": accounts(&mailboxes, config) }))
        .dest(PASSWD_ROOT, PASSWD_FILE)
        .mode(PASSWD_MODE)
        .owner(PASSWD_OWNER)
        .group(PASSWD_OWNER)
        .validate(DOVECOT_CHECK)
        .reload(DOVECOT)
        .apply()
        .await;
    standing.reloaded |= matches!(passwords, Ok(true));
    if let (Err(_), Err(error)) = (&mapped, &passwords) {
        tracing::warn!(
            error = %error,
            "the passwords of the mailboxes could not be written either, after the maps of the mail failed"
        );
    }
    mapped?;
    passwords?;
    Ok(Rendered {
        domains: domains
            .into_iter()
            .filter(|row| row.state != STATE_ACTIVE)
            .map(|row| Unsettled {
                id: row.id,
                updated_at: row.updated_at,
            })
            .collect(),
        mailboxes: mailboxes
            .into_iter()
            .filter(|row| row.state != STATE_ACTIVE)
            .map(|row| Unsettled {
                id: row.id,
                updated_at: row.updated_at,
            })
            .collect(),
    })
}

async fn held(db: &Db) -> Result<BTreeSet<String>> {
    let is_open = account_itself_in_service(ACCOUNT_OF_MAILBOX);
    let held = mailbox::Entity::find()
        .select_only()
        .column(mailbox::Column::Id)
        .filter(Expr::cust(format!("NOT {is_open}")))
        .into_tuple::<String>()
        .all(db)
        .await?;
    Ok(held.into_iter().collect())
}

async fn map(
    host: &Host<'_>,
    standing: &mut Standing,
    rebuild: Rebuild,
    entries: &[Vec<Entry>; 4],
) -> Result<()> {
    let texts = entries.each_ref().map(|entries| text_of(entries));
    let known = standing.maps;
    let expected = !standing.marked
        && match &standing.texts {
            Some(drawn) => *drawn != texts,
            None => differ(host, &texts).await?,
        };
    if expected {
        standing.mark(host).await?;
    }
    let mut changed = false;
    for (file, entries) in MAPS.into_iter().zip(entries) {
        if host
            .template(MAP_TEMPLATE)
            .vars(&json!({ "entries": entries }))
            .dest(MAPS_ROOT, file)
            .mode(MAP_MODE)
            .validate(POSTFIX_CHECK)
            .apply()
            .await?
        {
            changed = true;
            standing.maps = Maps::Stale;
            if !standing.marked {
                standing.mark(host).await?;
            }
        }
    }
    standing.texts = Some(texts);
    if expected && !changed {
        standing.maps = known;
        if known != Maps::Stale {
            standing.unmark(host).await;
        }
    }
    if rebuild.is_due(standing.maps) {
        host.exec(POSTMAP).await?;
        host.services()
            .refresh(POSTFIX, Some(POSTFIX_CHECK))
            .await?;
        standing.unmark(host).await;
        standing.maps = Maps::Built;
    }
    Ok(())
}

async fn differ(host: &Host<'_>, texts: &[String; 4]) -> Result<bool> {
    for (file, text) in MAPS.into_iter().zip(texts) {
        match host.fs().read(&Dest::new(MAPS_ROOT, file)).await {
            Ok(placed) if placed.content == *text => {}
            Ok(_) => return Ok(true),
            Err(error) if error.code() == ErrorCode::NotFound => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn text_of(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|entry| format!("{} {}\n", entry.key, entry.value))
        .collect()
}

fn domain_entries(domains: &[domain::Model]) -> Vec<Entry> {
    domains
        .iter()
        .map(|row| Entry {
            key: row.name.clone(),
            value: DELIVERED.to_owned(),
        })
        .collect()
}

fn mailbox_entries(mailboxes: &[mailbox::Model]) -> Vec<Entry> {
    mailboxes
        .iter()
        .map(|row| Entry {
            key: row.address.clone(),
            value: format!("{}/{MAILDIR}", maildir_of(&row.id)),
        })
        .collect()
}

fn aliases_of(row: &mailbox::Model) -> impl Iterator<Item = Entry> + '_ {
    let domain = row.address.split_once('@').map_or("", |(_, domain)| domain);
    row.aliases.0.iter().map(move |alias| Entry {
        key: format!("{alias}@{domain}"),
        value: row.address.clone(),
    })
}

fn sender_entries(mailboxes: &[mailbox::Model]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for row in mailboxes.iter().filter(|row| !row.suspended) {
        entries.push(Entry {
            key: row.address.clone(),
            value: row.address.clone(),
        });
        entries.extend(aliases_of(row));
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

fn alias_entries(mailboxes: &[mailbox::Model]) -> Vec<Entry> {
    let mut entries = Vec::new();
    for row in mailboxes {
        entries.extend(aliases_of(row));
        if !row.forwards.0.is_empty() {
            let targets: Vec<&str> = std::iter::once(row.address.as_str())
                .chain(row.forwards.0.iter().map(String::as_str))
                .collect();
            entries.push(Entry {
                key: row.address.clone(),
                value: targets.join(", "),
            });
        }
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    entries
}

fn accounts(mailboxes: &[mailbox::Model], config: &MailConfig) -> Vec<Account> {
    mailboxes
        .iter()
        .map(|row| {
            let mut extra = Vec::new();
            if row.quota > 0 {
                extra.push(format!("userdb_quota_storage_size={}M", row.quota));
            }
            if row.suspended {
                extra.push("nologin=y".to_owned());
            }
            Account {
                user: row.address.clone(),
                password: row.password_hash.clone(),
                home: config.home(&maildir_of(&row.id)),
                extra: extra.join(" "),
            }
        })
        .collect()
}

pub(crate) fn maildir_of(id: &str) -> String {
    format!("{DROP_IN_PREFIX}{id}")
}

async fn copy(source: &Path, target: &Path) -> io::Result<()> {
    let meta = tokio::fs::symlink_metadata(source).await?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    tokio::fs::copy(source, target).await.map(drop)
}

pub(crate) fn detail(error: &KeelError) -> String {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| error.key().to_owned(), str::to_owned)
}

async fn retry(executor: Arc<dyn HostExecutor>) {
    let request = Id::generate().to_string();
    let host = executor.on(Origin::installation(PRODUCT, &request));
    let why = match host.op::<_, Retried>(QUEUE_RETRY, &json!({})).await {
        Ok(Retried { retried: true }) => return,
        Ok(Retried { retried: false }) => "dovecot takes no letters".to_owned(),
        Err(error) if is_not_set_up(&error) => return,
        Err(error) => detail(&error),
    };
    tracing::warn!(
        why,
        "a letter that came while dovecot was reloaded waits some minutes for the next try of postfix"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::Names;

    fn mailbox(id: &str, address: &str, aliases: &[&str], forwards: &[&str]) -> mailbox::Model {
        let now = Utc::now();
        mailbox::Model {
            id: id.to_owned(),
            account_id: "a".to_owned(),
            domain_id: "d".to_owned(),
            local: address.split('@').next().unwrap_or_default().to_owned(),
            address: address.to_owned(),
            password_hash: "{ARGON2ID}$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".to_owned(),
            quota: 0,
            aliases: Names(aliases.iter().map(|name| (*name).to_owned()).collect()),
            forwards: Names(forwards.iter().map(|name| (*name).to_owned()).collect()),
            suspended: false,
            state: crate::STATE_PENDING.to_owned(),
            error: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn aliases_point_at_their_mailbox_and_forwards_keep_a_copy() {
        let rows = [
            mailbox("m1", "box@example.org", &["info", "sales"], &[]),
            mailbox(
                "m2",
                "desk@example.net",
                &[],
                &["me@example.com", "you@example.com"],
            ),
        ];
        let entries: Vec<(String, String)> = alias_entries(&rows)
            .into_iter()
            .map(|entry| (entry.key, entry.value))
            .collect();
        assert_eq!(
            entries,
            [
                (
                    "desk@example.net".to_owned(),
                    "desk@example.net, me@example.com, you@example.com".to_owned()
                ),
                ("info@example.org".to_owned(), "box@example.org".to_owned()),
                ("sales@example.org".to_owned(), "box@example.org".to_owned()),
            ]
        );
    }

    #[test]
    fn a_mailbox_sends_from_its_own_addresses_and_a_suspended_one_from_none() {
        let mut suspended = mailbox("m3", "held@example.org", &["paused"], &[]);
        suspended.suspended = true;
        let rows = [
            mailbox("m1", "box@example.org", &["info"], &["me@example.com"]),
            mailbox("m2", "desk@example.net", &[], &[]),
            suspended,
        ];
        assert_eq!(
            text_of(&sender_entries(&rows)),
            "box@example.org box@example.org\ndesk@example.net desk@example.net\ninfo@example.org box@example.org\n"
        );
    }

    #[test]
    fn a_passwd_line_carries_the_home_by_row_id_the_quota_and_the_suspension() {
        let config = MailConfig::default();
        let mut row = mailbox("01J9", "box@example.org", &[], &[]);
        row.quota = 512;
        row.suspended = true;
        let account = &accounts(&[row], &config)[0];
        assert_eq!(account.user, "box@example.org");
        assert!(account.password.starts_with("{ARGON2ID}$argon2id$"));
        assert_eq!(account.home, "/var/lib/keel-panel-mail/keel-panel-01J9");
        assert_eq!(account.extra, "userdb_quota_storage_size=512M nologin=y");
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn the_queue_is_tried_once_a_minute_and_no_reload_goes_without_a_try() {
        let start = Instant::now();
        let (retries, tries) = (Arc::new(Retries::default()), Arc::new(StdMutex::default()));
        for at in [0, 500, 3_000, 30_000, 62_500, 300_000] {
            sleep_until(start + Duration::from_millis(at)).await;
            let tries: Arc<StdMutex<Vec<u128>>> = Arc::clone(&tries);
            retries.ask(move || {
                let tries = Arc::clone(&tries);
                async move {
                    tries.lock().unwrap().push(start.elapsed().as_millis());
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        }
        tokio::time::sleep(Duration::from_hours(1)).await;
        assert_eq!(*tries.lock().unwrap(), [1_000, 62_000, 123_000, 301_000]);
    }
}
