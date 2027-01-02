use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex as Cell, MutexGuard as CellGuard, OnceLock, PoisonError};
use std::time::Duration;
use std::{iter, mem};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, TimeDelta, Utc};
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, TransactionTrait,
};
use keel::sdk::serde_json;
use keel::sdk::tokio::sync::{Mutex, MutexGuard};
use keel::sdk::tokio::time::{Instant, timeout};
use keel_host::api::{Host, HostExecutor, Origin};
use keel_hosting_users::api::HostingUsers;

use crate::component::has_own_filter;
use crate::host::detail;
use crate::key::{self, STATE_NEW, STATE_RETIRED, STATE_SIGNING, Sealed};
use crate::keys::Name;
use crate::lookup_dns::{Dns, Looks, Unanswered};
use crate::ops::{
    ENTRIES_MAX, ERROR_NOT_FOUND, ERROR_POLICY, ERROR_UNSUPPORTED, KEY_MAKE, KEY_PLACE, KEY_REMOVE,
    KeyName, Made, Placed, ROWS_MAX, Removed, SIGN_SET, SIGN_STATE, SealedKey, Signer, Signers,
    State, UIDS_MAX, Written,
};
use crate::sending::{PER_HOUR, PER_HOUR_MAX};
use crate::wiring::{Doubt, KEYS, Reason};
use crate::{HOURLY_LIMIT, PRODUCT, domain, mailbox, records};

const ROOT: u32 = 0;
const DETACHED: &str = "hosting.mail.error.detached";
const MISSING: &str = "keel.error.service_missing";
const SETTING_VALUE: &str = "keel.error.setting_value";
const ONE_AT_A_TIME: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('hosting_mail:signing', 0))";
const REQUEST_MAX: usize = 900_000;
const MADE_AT_ONCE: usize = 50;
const PUBLISHED_AT_ONCE: usize = 100;
const LOOKED_AT_ONCE: usize = 16;
const LOOK_AT_ONE: Duration = Duration::from_secs(10);
const HEALS_FOR: Duration = Duration::from_secs(30);
const LONGEST: &str = "keel00000000000";
const MARK: usize = 3;
const SETTLES: TimeDelta = TimeDelta::seconds(20);
const TRIED_AGAIN: TimeDelta = TimeDelta::minutes(10);
const RESTS_FOR: TimeDelta = TimeDelta::minutes(3);
const FAILED_RUNS: u32 = 3;
const REMEMBERED: Duration = Duration::from_secs(15);
const PATIENCE: Duration = Duration::from_secs(10);
const ANOTHER_KEY: &str = "the sealed key is not the one of the published record";

struct Attached {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    users: Arc<dyn HostingUsers>,
    settings: Arc<dyn SettingsSource>,
}

#[derive(Default)]
struct Standing {
    is_empty: bool,
    hourly_limit: Option<u32>,
    is_swept: bool,
    tried: BTreeMap<String, DateTime<Utc>>,
    looked_up_to: Option<String>,
    rests_until: Option<DateTime<Utc>>,
}

struct Turn<'a> {
    standing: MutexGuard<'a, Standing>,
    held: Db,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Trouble {
    detail: String,
    runs: u32,
}

impl Trouble {
    fn after(before: Option<&Self>, error: &KeelError, what: &str) -> Self {
        let detail = detail(error);
        if before.is_none_or(|before| before.detail != detail) {
            tracing::warn!(error = %error, "{what}; it is tried again");
        }
        Self {
            runs: before.map_or(0, |before| before.runs).saturating_add(1),
            detail,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) signs: Option<bool>,
    left_out: BTreeSet<String>,
    missing: BTreeSet<String>,
    unkeyed: u64,
    doubt: Option<String>,
    making: Option<Trouble>,
    signing: Option<Trouble>,
    limited: Vec<String>,
}

impl Seen {
    pub(crate) fn limited(&self) -> &[String] {
        &self.limited
    }

    pub(crate) fn signs_for(&self, domain: &str) -> Option<bool> {
        let is_named = !self.left_out.contains(domain) && !self.missing.contains(domain);
        self.signs.map(|signs| signs && is_named)
    }

    pub(crate) fn unsigned(&self) -> u64 {
        self.unkeyed + self.left_out.len() as u64
    }

    pub(crate) fn fault(&self) -> Option<&str> {
        let lasting = [&self.signing, &self.making]
            .into_iter()
            .flatten()
            .find(|trouble| trouble.runs >= FAILED_RUNS)
            .map(|trouble| trouble.detail.as_str());
        self.doubt.as_deref().or(lasting)
    }

    fn take(&mut self, written: &Written, table: &Table) {
        let is_filtered = goes_through_a_filter(written.doubt.as_ref());
        self.signs = Some(written.doubt.is_none());
        self.left_out = match is_filtered {
            true => BTreeSet::new(),
            false => table.left_out.clone(),
        };
        self.missing = table.missing(&written.skipped);
        self.doubt = written
            .doubt
            .as_ref()
            .filter(|_| !is_filtered && !table.signers.is_empty())
            .map(|doubt| doubt.detail.clone());
    }
}

#[derive(Default)]
struct Asked {
    at: Option<Instant>,
    state: Option<Arc<State>>,
}

#[derive(Default)]
pub(crate) struct Signing {
    attached: OnceLock<Attached>,
    turn: Mutex<Standing>,
    seen: Cell<Seen>,
    asked: Mutex<Asked>,
}

enum Making {
    Made,
    NotSetUp,
    Full,
}

enum Placing {
    Held,
    Lost(String),
}

struct Holder {
    domain: String,
    account: String,
    selector: String,
}

struct Looked {
    place: usize,
    is_whole: bool,
    is_there: bool,
    row: key::Model,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Table {
    signers: Vec<Signer>,
    left_out: BTreeSet<String>,
    ids: BTreeMap<String, String>,
}

impl Table {
    fn missing(&self, skipped: &[KeyName]) -> BTreeSet<String> {
        let ids = skipped.iter().filter_map(|name| self.ids.get(&name.domain));
        ids.cloned().collect()
    }
}

impl Signing {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.attached.set(Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            clock: ctx.require::<dyn Clock>()?,
            users: ctx.require::<dyn HostingUsers>()?,
            settings: ctx.require::<dyn SettingsSource>()?,
        });
        Ok(())
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    fn seen_now(&self) -> CellGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn seen(&self) -> Seen {
        self.seen_now().clone()
    }

    async fn turn(&self, db: &Db) -> Result<Turn<'_>> {
        let standing = self.turn.lock().await;
        let pool = db
            .connection()
            .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?;
        let held = Db::from_transaction(pool.begin().await?);
        held.execute_unprepared(ONE_AT_A_TIME).await?;
        Ok(Turn { standing, held })
    }

    pub(crate) async fn prepare(&self, db: &Db) -> Result<Vec<String>> {
        let now = self.attached()?.clock.now();
        let rests = self.turn.lock().await.rests_until;
        let bare = if rests.is_some_and(|until| now < until) {
            Vec::new()
        } else {
            keyless(db).await?
        };
        let (made, unkeyed) = self.make_all(db, &bare, now).await;
        {
            let mut seen = self.seen_now();
            seen.unkeyed = unkeyed;
            seen.making = made.err().map(|error| {
                let what = "a mail domain has no signing key yet";
                Trouble::after(seen.making.as_ref(), &error, what)
            });
        }
        let waiting = key::Entity::find()
            .filter(key::Column::State.eq(STATE_NEW))
            .filter(key::Column::PublishedAt.is_null())
            .order_by_asc(key::Column::Id)
            .all(db)
            .await?;
        let mut turn = self.turn.lock().await;
        turn.tried.retain(|_, at| now - *at < TRIED_AGAIN);
        let due: Vec<String> = waiting
            .into_iter()
            .map(|row| row.id)
            .filter(|id| !turn.tried.contains_key(id))
            .take(PUBLISHED_AT_ONCE)
            .collect();
        turn.tried.extend(due.iter().map(|id| (id.clone(), now)));
        Ok(due)
    }

    async fn make_all(&self, db: &Db, bare: &[String], now: DateTime<Utc>) -> (Result<()>, u64) {
        let mut first = Ok(());
        for (index, domain) in bare.iter().take(MADE_AT_ONCE).enumerate() {
            match self.give_key(db, domain).await {
                Ok(Making::Made) => {}
                Ok(Making::NotSetUp) => {
                    self.turn.lock().await.rests_until = Some(now + RESTS_FOR);
                    return (first, 0);
                }
                Ok(Making::Full) => return (first, (bare.len() - index) as u64),
                Err(error) => first = first.and(Err(error)),
            }
        }
        (first, 0)
    }

    pub(crate) async fn key_for(&self, db: &Db, domain: &str) -> Result<()> {
        self.give_key(db, domain).await.map(drop)
    }

    async fn give_key(&self, db: &Db, domain: &str) -> Result<Making> {
        let mut turn = self.turn(db).await?;
        let request = Id::generate().to_string();
        let host = self.host(&request)?;
        let made = self.make(db, &host, domain).await;
        turn.standing.is_swept &= made.is_ok();
        turn.over().await?;
        made
    }

    fn host<'a>(&'a self, request: &str) -> Result<Host<'a>> {
        Ok(self
            .attached()?
            .host
            .on(Origin::installation(PRODUCT, request)))
    }

    async fn make(&self, db: &Db, host: &Host<'_>, domain: &str) -> Result<Making> {
        let Some(domain) = domain::Entity::find_by_id(domain).one(db).await? else {
            return Ok(Making::Made);
        };
        let rows = key::Entity::find()
            .filter(key::Column::DomainId.eq(domain.id.as_str()))
            .all(db)
            .await?;
        if rows.iter().any(|row| row.state != STATE_RETIRED) {
            return Ok(Making::Made);
        }
        let now = self.attached()?.clock.now();
        let taken: BTreeSet<&str> = rows.iter().map(|row| row.selector.as_str()).collect();
        let selector = selector(now, &taken, mark);
        if Name::of(&domain.name, &selector).is_err() {
            return Ok(Making::Made);
        }
        let name = KeyName {
            domain: domain.name,
            selector: selector.clone(),
        };
        let made = match host.op::<_, Made>(KEY_MAKE, &name).await {
            Ok(made) => made,
            Err(error) if is_not_set_up(&error) => return Ok(Making::NotSetUp),
            Err(error) if error.key() == ERROR_UNSUPPORTED => return Ok(Making::Full),
            Err(error) => return Err(error),
        };
        key::Entity::insert(key::ActiveModel {
            id: Set(Id::generate().to_string()),
            account_id: Set(domain.account_id),
            domain_id: Set(domain.id),
            selector: Set(selector),
            public_key: Set(made.public_key),
            sealed: Set(Sealed(made.sealed)),
            state: Set(STATE_NEW.to_owned()),
            created_at: Set(now),
            published_at: Set(None),
            seen_at: Set(None),
            signing_at: Set(None),
            retired_at: Set(None),
            error: Set(None),
        })
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
        Ok(Making::Made)
    }

    pub(crate) async fn reconcile(&self, db: &Db, looks: Option<Looks<'_>>) {
        let outcome = match self.reconciled(db, looks).await {
            Err(error) if is_not_set_up(&error) && self.is_beside_a_filter().await => {
                self.seen_now().take(&beside_a_filter(), &Table::default());
                Ok(())
            }
            outcome => outcome,
        };
        let limited = self.limited(db).await;
        let mut seen = self.seen_now();
        let outcome = match limited {
            Ok(limited) => {
                seen.limited = limited;
                outcome
            }
            Err(error) => outcome.and(Err(error)),
        };
        seen.signing = outcome.err().map(|error| {
            let what = "the signing of the mail is not up to date";
            Trouble::after(seen.signing.as_ref(), &error, what)
        });
    }

    async fn limited(&self, db: &Db) -> Result<Vec<String>> {
        if mailbox::Entity::find().count(db).await? == 0 {
            return Ok(Vec::new());
        }
        match self.ask().await {
            Ok(state) => Ok(state.limited.into_iter().map(|one| one.mailbox).collect()),
            Err(error) if is_not_set_up(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn hourly_limit(&self, db: &Db) -> Result<u32> {
        let settings = &self.attached()?.settings;
        let value = settings
            .resolve(HOURLY_LIMIT, Id::ROOT_ACCOUNT, db)
            .await?
            .unwrap_or_else(|| json!(PER_HOUR));
        value
            .as_u64()
            .and_then(|limit| u32::try_from(limit).ok())
            .filter(|limit| (1..=PER_HOUR_MAX).contains(limit))
            .ok_or_else(|| KeelError::internal(SETTING_VALUE).param("key", HOURLY_LIMIT))
    }

    async fn reconciled(&self, db: &Db, looks: Option<Looks<'_>>) -> Result<()> {
        let now = self.attached()?.clock.now();
        let last = self.turn.lock().await.looked_up_to.clone();
        let (visible, last) = match looks {
            Some(looks) => visible(db, looks, now, last).await?,
            None => (Vec::new(), last),
        };
        let mut turn = self.turn(db).await?;
        turn.standing.looked_up_to = last;
        let request = Id::generate().to_string();
        let host = self.host(&request)?;
        let mut outcome = Ok(());
        for row in visible {
            outcome = outcome.and(self.start(db, &host, &row).await);
        }
        let written = self.write(db, &host, &mut turn.standing).await?;
        let is_filtered = goes_through_a_filter(written.doubt.as_ref());
        if !is_filtered && self.heal(db, &host, &written.skipped).await? {
            self.write(db, &host, &mut turn.standing).await?;
        }
        if !turn.standing.is_swept {
            self.sweep(db, &host).await?;
            turn.standing.is_swept = true;
        }
        outcome.and(turn.over().await)
    }

    pub(crate) async fn refresh(&self, db: &Db) -> Result<()> {
        let mut turn = self.turn(db).await?;
        let request = Id::generate().to_string();
        let written = self
            .write(db, &self.host(&request)?, &mut turn.standing)
            .await;
        turn.over().await?;
        match written {
            Ok(_) => Ok(()),
            Err(error) if error.key() == ERROR_NOT_FOUND => Ok(()),
            Err(error) if error.key() == ERROR_POLICY && has_no_table() => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn forget(&self, db: &Db, names: &[KeyName]) -> Result<()> {
        let mut turn = self.turn(db).await?;
        let was_swept = mem::take(&mut turn.standing.is_swept);
        let request = Id::generate().to_string();
        let host = self.host(&request)?;
        let mut outcome = self.write(db, &host, &mut turn.standing).await.map(drop);
        for name in names {
            let is_back = known(db, name).await?;
            if is_back.is_none()
                && let Err(error) = host.op::<_, Removed>(KEY_REMOVE, name).await
            {
                outcome = outcome.and(Err(error));
            }
        }
        turn.standing.is_swept = was_swept && outcome.is_ok();
        turn.over().await?;
        match outcome {
            Err(error) if is_not_set_up(&error) => Ok(()),
            outcome => outcome,
        }
    }

    async fn write(&self, db: &Db, host: &Host<'_>, standing: &mut Standing) -> Result<Written> {
        let table = self.table(db).await?;
        let hourly_limit = self.hourly_limit(db).await?;
        let nothing = Written {
            skipped: Vec::new(),
            doubt: None,
        };
        let is_empty = table.signers.is_empty();
        if is_empty && standing.is_empty && standing.hourly_limit == Some(hourly_limit) {
            self.seen_now().take(&nothing, &table);
            return Ok(nothing);
        }
        standing.is_empty = false;
        let signers = Signers {
            signers: table.signers.clone(),
            hourly_limit,
        };
        match host.op::<_, Written>(SIGN_SET, &signers).await {
            Ok(written) => {
                standing.is_empty = is_empty;
                standing.hourly_limit = Some(hourly_limit);
                self.seen_now().take(&written, &table);
                Ok(written)
            }
            Err(error) if is_empty && is_not_set_up(&error) => {
                standing.is_empty = true;
                standing.hourly_limit = (hourly_limit == PER_HOUR).then_some(hourly_limit);
                self.seen_now().take(&nothing, &table);
                Ok(nothing)
            }
            Err(error) => {
                self.seen_now().signs = None;
                Err(error)
            }
        }
    }

    async fn table(&self, db: &Db) -> Result<Table> {
        let holders: Vec<Holder> = key::Entity::find()
            .select_only()
            .column(key::Column::DomainId)
            .column(key::Column::AccountId)
            .column(key::Column::Selector)
            .filter(key::Column::State.eq(STATE_SIGNING))
            .order_by_asc(key::Column::SigningAt)
            .order_by_asc(key::Column::Id)
            .into_tuple::<(String, String, String)>()
            .all(db)
            .await?
            .into_iter()
            .map(|(domain, account, selector)| Holder {
                domain,
                account,
                selector,
            })
            .collect();
        if holders.is_empty() {
            return Ok(Table::default());
        }
        let domains: BTreeMap<String, domain::Model> = domain::Entity::find()
            .all(db)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let uids = self.attached()?.users.uids(db).await?;
        Ok(drawn(&holders, &domains, &uids))
    }

    async fn heal(&self, db: &Db, host: &Host<'_>, skipped: &[KeyName]) -> Result<bool> {
        let until = Instant::now() + HEALS_FOR;
        let mut is_any_settled = false;
        let mut outcome = Ok(());
        for name in skipped {
            if Instant::now() > until {
                break;
            }
            let Some(row) = known(db, name).await? else {
                continue;
            };
            match self.settle(db, host, name, &row).await {
                Ok(_) => is_any_settled = true,
                Err(error) => outcome = outcome.and(Err(error)),
            }
        }
        if is_any_settled {
            return Ok(true);
        }
        outcome.map(|()| false)
    }

    async fn settle(
        &self,
        db: &Db,
        host: &Host<'_>,
        name: &KeyName,
        row: &key::Model,
    ) -> Result<bool> {
        match self.place(host, name, row).await? {
            Placing::Held => Ok(true),
            Placing::Lost(why) => self.replace(db, host, row, &why).await.map(|()| false),
        }
    }

    async fn place(&self, host: &Host<'_>, name: &KeyName, row: &key::Model) -> Result<Placing> {
        let sealed = SealedKey {
            domain: name.domain.clone(),
            selector: name.selector.clone(),
            sealed: row.sealed.0.clone(),
        };
        match host.op::<_, Placed>(KEY_PLACE, &sealed).await {
            Ok(placed) if placed.public_key == row.public_key => Ok(Placing::Held),
            Ok(_) => Ok(Placing::Lost(ANOTHER_KEY.to_owned())),
            Err(error) if error.key() == ERROR_POLICY => {
                host.op::<_, State>(SIGN_STATE, &json!({})).await?;
                Ok(Placing::Lost(detail(&error)))
            }
            Err(error) => Err(error),
        }
    }

    async fn replace(&self, db: &Db, host: &Host<'_>, row: &key::Model, why: &str) -> Result<()> {
        tracing::error!(
            key = row.id,
            selector = row.selector,
            why,
            "a signing key is not on the server and its sealed copy does not bring it back; a new key takes its place"
        );
        let now = self.attached()?.clock.now();
        key::Entity::update_many()
            .col_expr(key::Column::State, Expr::value(STATE_RETIRED))
            .col_expr(key::Column::RetiredAt, Expr::value(now))
            .col_expr(key::Column::Error, Expr::value(why))
            .filter(key::Column::Id.eq(row.id.as_str()))
            .filter(key::Column::State.eq(row.state.as_str()))
            .exec(db)
            .await?;
        self.make(db, host, &row.domain_id).await.map(drop)
    }

    async fn start(&self, db: &Db, host: &Host<'_>, row: &key::Model) -> Result<()> {
        let Some(domain) = domain::Entity::find_by_id(row.domain_id.as_str())
            .one(db)
            .await?
        else {
            return Ok(());
        };
        let name = KeyName {
            domain: domain.name,
            selector: row.selector.clone(),
        };
        if !self.settle(db, host, &name, row).await? {
            return Ok(());
        }
        let now = self.attached()?.clock.now();
        let pool = db
            .connection()
            .ok_or_else(|| KeelError::internal(MISSING).param("service", "database"))?;
        let tx = pool.begin().await?;
        key::Entity::update_many()
            .col_expr(key::Column::State, Expr::value(STATE_RETIRED))
            .col_expr(key::Column::RetiredAt, Expr::value(now))
            .filter(key::Column::DomainId.eq(row.domain_id.as_str()))
            .filter(key::Column::State.eq(STATE_SIGNING))
            .exec(&tx)
            .await?;
        let started = key::Entity::update_many()
            .col_expr(key::Column::State, Expr::value(STATE_SIGNING))
            .col_expr(key::Column::SeenAt, Expr::value(now))
            .col_expr(key::Column::SigningAt, Expr::value(now))
            .filter(key::Column::Id.eq(row.id.as_str()))
            .filter(key::Column::State.eq(STATE_NEW))
            .exec(&tx)
            .await?
            .rows_affected;
        if started == 1 {
            tx.commit().await?;
            tracing::info!(
                key = row.id,
                domain = name.domain,
                selector = name.selector,
                "the mail of the domain is signed from now on"
            );
        } else {
            tx.rollback().await?;
        }
        Ok(())
    }

    async fn sweep(&self, db: &Db, host: &Host<'_>) -> Result<()> {
        let state: State = match host.op(SIGN_STATE, &json!({})).await {
            Ok(state) => state,
            Err(error) if is_not_set_up(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut outcome = Ok(());
        for held in state.keys {
            let name = KeyName {
                domain: held.domain,
                selector: held.selector,
            };
            let Some(public) = held.public_key else {
                tracing::warn!(
                    domain = name.domain,
                    selector = name.selector,
                    "a key on the server cannot be read, so it is left as it is"
                );
                continue;
            };
            let settled = match known(db, &name).await? {
                None => host.op::<_, Removed>(KEY_REMOVE, &name).await.map(drop),
                Some(row) if row.state != STATE_RETIRED && row.public_key != public => {
                    self.settle(db, host, &name, &row).await.map(drop)
                }
                Some(_) => Ok(()),
            };
            outcome = outcome.and(settled);
        }
        outcome
    }

    async fn ask(&self) -> Result<State> {
        let request = Id::generate().to_string();
        self.host(&request)?.op(SIGN_STATE, &json!({})).await
    }

    async fn is_beside_a_filter(&self) -> bool {
        match self.ask().await {
            Ok(state) => goes_through_a_filter(state.doubt.as_ref()),
            Err(error) => is_told_by_the_mark(&error, has_own_filter),
        }
    }

    pub(crate) async fn state(&self) -> Option<Arc<State>> {
        let mut asked = self.asked.lock().await;
        if asked.at.is_some_and(|at| at.elapsed() < REMEMBERED) {
            return asked.state.clone();
        }
        let state = match timeout(PATIENCE, self.ask()).await {
            Ok(Ok(state)) => Some(Arc::new(state)),
            Ok(Err(error)) if is_told_by_the_mark(&error, has_own_filter) => {
                Some(Arc::new(State {
                    running: false,
                    listening: false,
                    hostname: None,
                    keys: Vec::new(),
                    limited: Vec::new(),
                    doubt: beside_a_filter().doubt,
                }))
            }
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "the server did not tell how it signs mail");
                None
            }
            Err(_) => {
                tracing::warn!("the server did not tell in time how it signs mail");
                None
            }
        };
        *asked = Asked {
            at: Some(Instant::now()),
            state: state.clone(),
        };
        state
    }
}

impl Turn<'_> {
    async fn over(self) -> Result<()> {
        match self.held.into_transaction() {
            Ok(Some(transaction)) => Ok(transaction.commit().await?),
            Ok(None) | Err(_) => {
                Err(KeelError::internal(MISSING).param("service", "database transaction"))
            }
        }
    }
}

fn has_no_table() -> bool {
    matches!(Path::new(KEYS).try_exists(), Ok(false))
}

fn goes_through_a_filter(doubt: Option<&Doubt>) -> bool {
    doubt.is_some_and(|doubt| doubt.reason == Reason::OwnFilter)
}

fn is_told_by_the_mark(error: &KeelError, is_marked: impl FnOnce() -> bool) -> bool {
    error.key() == ERROR_POLICY && is_marked()
}

fn beside_a_filter() -> Written {
    Written {
        skipped: Vec::new(),
        doubt: Some(Doubt::marked()),
    }
}

pub(crate) fn is_not_set_up(error: &KeelError) -> bool {
    error.key() == ERROR_NOT_FOUND || error.key() == ERROR_POLICY
}

async fn known(db: &Db, name: &KeyName) -> Result<Option<key::Model>> {
    let Some(domain) = domain::Entity::find()
        .filter(domain::Column::Name.eq(name.domain.as_str()))
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    Ok(key::Entity::find()
        .filter(key::Column::DomainId.eq(domain.id))
        .filter(key::Column::Selector.eq(name.selector.as_str()))
        .one(db)
        .await?)
}

async fn keyless(db: &Db) -> Result<Vec<String>> {
    let keyed: BTreeSet<String> = key::Entity::find()
        .select_only()
        .column(key::Column::DomainId)
        .filter(key::Column::State.ne(STATE_RETIRED))
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let domains = domain::Entity::find()
        .order_by_asc(domain::Column::Id)
        .all(db)
        .await?;
    Ok(domains
        .into_iter()
        .filter(|row| !keyed.contains(&row.id) && Name::of(&row.name, LONGEST).is_ok())
        .map(|row| row.id)
        .collect())
}

async fn visible(
    db: &Db,
    looks: Looks<'_>,
    now: DateTime<Utc>,
    last: Option<String>,
) -> Result<(Vec<key::Model>, Option<String>)> {
    let is_settled = Condition::any()
        .add(key::Column::PublishedAt.is_null())
        .add(key::Column::PublishedAt.lte(now - SETTLES));
    let mut rows = key::Entity::find()
        .filter(key::Column::State.eq(STATE_NEW))
        .filter(is_settled)
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok((rows, last));
    }
    rows.sort_by(|one, other| one.id.cmp(&other.id));
    let order: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    rows.rotate_left(after(&order, last.as_deref()));
    let ids: Vec<&str> = rows.iter().map(|row| row.domain_id.as_str()).collect();
    let names: BTreeMap<String, String> = domain::Entity::find()
        .filter(domain::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
    let (there, asked) = look_at(looks, rows, &names).await;
    Ok((there, asked.or(last)))
}

async fn look_at(
    looks: Looks<'_>,
    rows: Vec<key::Model>,
    names: &BTreeMap<String, String>,
) -> (Vec<key::Model>, Option<String>) {
    let Looks { dns, until } = looks;
    let mut looked: Vec<Looked> = stream::iter(rows)
        .enumerate()
        .map(|(place, row)| {
            let name = names.get(&row.domain_id);
            async move {
                let is_whole = Instant::now() + LOOK_AT_ONE <= until;
                let is_there = match name {
                    Some(name) => timeout(LOOK_AT_ONE, is_published(dns, name, &row)).await,
                    None => Ok(false),
                };
                Looked {
                    place,
                    is_whole,
                    is_there: is_there.unwrap_or(false),
                    row,
                }
            }
        })
        .buffer_unordered(LOOKED_AT_ONCE)
        .collect()
        .await;
    looked.sort_by_key(|look| look.place);
    let whole = looked.iter().take_while(|look| look.is_whole);
    let asked = whole.last().map(|look| look.row.id.clone());
    let there = looked.into_iter().filter(|look| look.is_there);
    (there.map(|look| look.row).collect(), asked)
}

fn after(order: &[String], last: Option<&str>) -> usize {
    let next = last.map_or(0, |last| order.partition_point(|id| id.as_str() <= last));
    if next < order.len() { next } else { 0 }
}

async fn is_published(dns: &dyn Dns, domain: &str, row: &key::Model) -> bool {
    let host = records::key_host(domain, &row.selector);
    match dns.txt(&host, |_| true).await {
        Ok(found) => records::holds(&found, &row.public_key),
        Err(Unanswered) => false,
    }
}

fn selector(
    now: DateTime<Utc>,
    taken: &BTreeSet<&str>,
    mut mark: impl FnMut() -> String,
) -> String {
    let day = now.format("%Y%m%d");
    loop {
        let selector = format!("keel{day}{}", mark());
        if !taken.contains(selector.as_str()) {
            return selector;
        }
    }
}

fn mark() -> String {
    let mut random = Id::generate().to_string().to_lowercase();
    random.split_off(random.len() - MARK)
}

fn drawn(
    holders: &[Holder],
    domains: &BTreeMap<String, domain::Model>,
    uids: &BTreeMap<Id, BTreeSet<u32>>,
) -> Table {
    let mut table = Table::default();
    let (mut rows, mut size) = (0, 0);
    for holder in holders {
        let Some((signer, is_whole)) = signer(holder, domains, uids) else {
            tracing::warn!(
                domain = holder.domain,
                "a signing key fits no mail domain of its account, so nobody signs with it"
            );
            table.left_out.insert(holder.domain.clone());
            continue;
        };
        let length = serde_json::to_vec(&signer).map_or(REQUEST_MAX, |json| json.len() + 1);
        let fits = table.signers.len() < ENTRIES_MAX
            && rows + signer.uids.len() <= ROWS_MAX
            && size + length <= REQUEST_MAX;
        if !fits || !is_whole {
            table.left_out.insert(holder.domain.clone());
        }
        if fits {
            rows += signer.uids.len();
            size += length;
            let named = (signer.domain.clone(), holder.domain.clone());
            table.ids.extend([named]);
            table.signers.push(signer);
        }
    }
    table
}

fn signer(
    holder: &Holder,
    domains: &BTreeMap<String, domain::Model>,
    uids: &BTreeMap<Id, BTreeSet<u32>>,
) -> Option<(Signer, bool)> {
    let domain = domains
        .get(&holder.domain)
        .filter(|domain| domain.account_id == holder.account)?;
    let account: Id = domain.account_id.parse().ok()?;
    Name::of(&domain.name, &holder.selector).ok()?;
    let people = uids.get(&account);
    let named = people.into_iter().flatten().copied();
    let signer = Signer {
        domain: domain.name.clone(),
        selector: holder.selector.clone(),
        uids: iter::once(ROOT).chain(named).take(UIDS_MAX).collect(),
    };
    Some((signer, people.map_or(0, BTreeSet::len) < UIDS_MAX))
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::net::IpAddr;

    use keel::sdk::tokio::time::{sleep, timeout_at};
    use keel::types::ErrorCode;

    use super::*;
    use crate::lookup_dns::{Answer, Family, Wanted};

    const NAMES: [&str; 3] = ["alpha.test", "beta.test", "gamma.test"];

    fn domains(accounts: [Id; 3]) -> BTreeMap<String, domain::Model> {
        let now = Utc::now();
        NAMES
            .into_iter()
            .zip(accounts)
            .map(|(name, account)| {
                let row = domain::Model {
                    id: format!("id of {name}"),
                    account_id: account.to_string(),
                    name: name.to_owned(),
                    state: crate::STATE_ACTIVE.to_owned(),
                    error: None,
                    created_at: now,
                    updated_at: now,
                };
                (row.id.clone(), row)
            })
            .collect()
    }

    fn holder(name: &str, account: Id) -> Holder {
        Holder {
            domain: format!("id of {name}"),
            account: account.to_string(),
            selector: "keel20261230".to_owned(),
        }
    }

    #[test]
    fn a_domain_is_signed_for_root_and_the_users_of_its_own_account_alone() {
        let [one, other] = [Id::generate(), Id::generate()];
        let domains = domains([one, one, other]);
        let uids = BTreeMap::from([
            (one, BTreeSet::from([1000, 1001])),
            (Id::generate(), BTreeSet::from([1002])),
        ]);
        let holders = [
            holder("alpha.test", one),
            holder("beta.test", other),
            holder("gamma.test", other),
            holder("gone.test", one),
        ];
        let table = drawn(&holders, &domains, &uids);
        let rows: Vec<(&str, &[u32])> = table
            .signers
            .iter()
            .map(|signer| (signer.domain.as_str(), signer.uids.as_slice()))
            .collect();
        assert_eq!(
            rows,
            [
                ("alpha.test", &[0, 1000, 1001][..]),
                ("gamma.test", &[0][..])
            ]
        );
        let left_out = ["id of beta.test", "id of gone.test"].map(str::to_owned);
        assert_eq!(table.left_out, BTreeSet::from(left_out));
    }

    #[test]
    fn a_domain_with_more_users_than_the_table_takes_is_signed_for_the_first_and_told() {
        let account = Id::generate();
        let domains = domains([account; 3]);
        for (people, is_told) in [(UIDS_MAX - 1, false), (UIDS_MAX, true)] {
            let uids = BTreeMap::from([(account, (1000..).take(people).collect())]);
            let table = drawn(&[holder("alpha.test", account)], &domains, &uids);
            assert_eq!(table.signers[0].uids.len(), UIDS_MAX, "{people}");
            assert_eq!(!table.left_out.is_empty(), is_told, "{people}");
        }
    }

    #[test]
    fn the_last_domains_are_left_out_of_a_full_table_and_counted() {
        let account = Id::generate();
        let row = domains([account; 3])
            .remove("id of alpha.test")
            .expect("a row");
        let label = "a".repeat(63);
        let longest = |index: usize| format!("d{index}.{label}.{label}.{label}.test");
        let count = ENTRIES_MAX;
        let domains: BTreeMap<String, domain::Model> = (0..count)
            .map(|index| {
                let row = domain::Model {
                    id: index.to_string(),
                    name: longest(index),
                    ..row.clone()
                };
                (row.id.clone(), row)
            })
            .collect();
        let holders: Vec<Holder> = (0..count)
            .map(|index| Holder {
                domain: index.to_string(),
                account: account.to_string(),
                selector: "keel20261230".to_owned(),
            })
            .collect();
        let table = drawn(&holders, &domains, &BTreeMap::new());
        let sent = Signers {
            signers: table.signers.clone(),
            hourly_limit: PER_HOUR_MAX,
        };
        let bytes = serde_json::to_vec(&sent).expect("the request").len();
        assert!(bytes <= REQUEST_MAX + 100, "{bytes}");
        assert!(!table.left_out.is_empty());
        assert_eq!(table.signers.len() + table.left_out.len(), count);
        assert_eq!(table.signers[0].domain, longest(0));
    }

    #[test]
    fn a_selector_is_the_day_and_a_random_mark_that_the_domain_has_not_had() {
        let now = DateTime::parse_from_rfc3339("2026-12-30T23:59:59Z")
            .expect("a time")
            .with_timezone(&Utc);
        for (taken, expected) in [
            (vec!["keel20261230", "keel20261230-2"], "keel202612307k0"),
            (vec!["keel202612307k0"], "keel20261230zzz"),
        ] {
            let mut marks = ["7k0", "7k0", "zzz"].map(str::to_owned).into_iter();
            let made = selector(now, &taken.into_iter().collect(), || {
                marks.next().expect("a mark")
            });
            assert_eq!(made, expected);
        }
        let made: BTreeSet<String> = (0..50)
            .map(|_| selector(now, &BTreeSet::new(), mark))
            .collect();
        assert!(made.len() > 40, "{made:?}");
        for selector in &made {
            assert_eq!(selector.len(), LONGEST.len());
            assert!(Name::of("alpha.test", selector).is_ok(), "{selector}");
        }
    }

    #[test]
    fn a_fault_that_lasts_is_told_and_a_passing_one_is_not() {
        let error = KeelError::unavailable("host.error.unavailable");
        let mut seen = Seen::default();
        for run in 1..=FAILED_RUNS {
            assert_eq!(seen.fault(), None, "{run}");
            seen.signing = Some(Trouble::after(seen.signing.as_ref(), &error, "a test"));
        }
        assert_eq!(seen.fault(), Some("host.error.unavailable"));
        seen.doubt = Some("another way".to_owned());
        assert_eq!(seen.fault(), Some("another way"));
    }

    #[test]
    fn a_domain_is_shown_as_signed_only_while_the_table_with_it_is_in_force() {
        let mut seen = Seen::default();
        assert_eq!(seen.signs_for("d1"), None);
        seen.signs = Some(true);
        seen.left_out.insert("d2".to_owned());
        assert_eq!(seen.signs_for("d1"), Some(true));
        assert_eq!(seen.signs_for("d2"), Some(false));
        seen.signs = Some(false);
        assert_eq!(seen.signs_for("d1"), Some(false));
    }

    fn written(skipped: &[&str], reason: Option<Reason>) -> Written {
        Written {
            skipped: skipped
                .iter()
                .map(|domain| KeyName {
                    domain: (*domain).to_owned(),
                    selector: "keel20261230".to_owned(),
                })
                .collect(),
            doubt: reason.map(|reason| Doubt {
                reason,
                detail: "why".to_owned(),
            }),
        }
    }

    #[test]
    fn a_domain_whose_key_the_server_misses_is_not_shown_as_signed() {
        let account = Id::generate();
        let holders = ["alpha.test", "beta.test"].map(|name| holder(name, account));
        let table = drawn(&holders, &domains([account; 3]), &BTreeMap::new());
        let mut seen = Seen::default();
        seen.take(&written(&["beta.test"], None), &table);
        assert_eq!(seen.signs_for("id of alpha.test"), Some(true));
        assert_eq!(seen.signs_for("id of beta.test"), Some(false));
        seen.take(&written(&[], None), &table);
        assert_eq!(seen.signs_for("id of beta.test"), Some(true));
    }

    #[test]
    fn beside_a_filter_of_the_server_nobody_signs_and_nothing_is_told_as_a_fault() {
        let account = Id::generate();
        let holders = ["alpha.test", "gone.test"].map(|name| holder(name, account));
        let table = drawn(&holders, &domains([account; 3]), &BTreeMap::new());
        for (reason, fault, unsigned) in [
            (Reason::OwnFilter, None, 0),
            (Reason::RulesSkipped, Some("why"), 1),
        ] {
            let mut seen = Seen::default();
            seen.take(&written(&["alpha.test"], Some(reason)), &table);
            assert_eq!(seen.signs_for("id of alpha.test"), Some(false));
            assert_eq!((seen.fault(), seen.unsigned()), (fault, unsigned));
        }
    }

    #[test]
    fn a_refused_class_means_a_filter_only_with_the_mark_of_the_setup() {
        let refused = KeelError::with_key(ErrorCode::Forbidden, ERROR_POLICY);
        let missing = KeelError::with_key(ErrorCode::NotFound, ERROR_NOT_FOUND);
        assert!(is_told_by_the_mark(&refused, || true));
        assert!(!is_told_by_the_mark(&refused, || false));
        assert!(!is_told_by_the_mark(&missing, || true));
    }

    #[test]
    fn a_look_goes_on_after_the_last_row_looked_at() {
        let order = ["a", "c", "e"].map(str::to_owned);
        for (last, place) in [
            (None, 0),
            (Some("a"), 1),
            (Some("b"), 1),
            (Some("c"), 2),
            (Some("e"), 0),
        ] {
            assert_eq!(after(&order, last), place, "{last:?}");
        }
        assert_eq!(after(&[], Some("a")), 0);
    }

    struct Slow {
        answers: String,
        until: Instant,
    }

    #[async_trait]
    impl Dns for Slow {
        async fn mx(&self, _: &str) -> Answer<(u16, String)> {
            Err(Unanswered)
        }

        async fn txt(&self, name: &str, _: Wanted) -> Answer<String> {
            let answer = async {
                if name != self.answers {
                    pending::<()>().await;
                }
                sleep(Duration::from_secs(1)).await;
                vec!["v=DKIM1; k=rsa; p=QUJD".to_owned()]
            };
            timeout_at(self.until, answer).await.map_err(|_| Unanswered)
        }

        async fn addresses(&self, _: &str, _: Family) -> Answer<IpAddr> {
            Err(Unanswered)
        }

        async fn names(&self, _: IpAddr) -> Answer<String> {
            Err(Unanswered)
        }
    }

    fn unseen(id: String) -> key::Model {
        key::Model {
            account_id: Id::generate().to_string(),
            domain_id: format!("id of {id}"),
            id,
            selector: "keel20261230".to_owned(),
            public_key: "QUJD".to_owned(),
            sealed: Sealed(String::new()),
            state: STATE_NEW.to_owned(),
            created_at: Utc::now(),
            published_at: None,
            seen_at: None,
            signing_at: None,
            retired_at: None,
            error: None,
        }
    }

    #[keel::sdk::tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn a_look_the_resolver_had_no_time_for_is_not_counted_so_every_key_gets_its_turn() {
        let rows: Vec<key::Model> = (0..60).map(|row| unseen(format!("k{row:02}"))).collect();
        let order: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let names: BTreeMap<String, String> = rows
            .iter()
            .map(|row| (row.domain_id.clone(), format!("{}.test", row.id)))
            .collect();
        let mut last: Option<String> = None;
        for (left, asked, there) in [
            (12, "k15", None),
            (5, "k15", None),
            (12, "k31", None),
            (12, "k47", Some("k59")),
        ] {
            let until = Instant::now() + Duration::from_secs(left);
            let dns = Slow {
                answers: records::key_host("k59.test", "keel20261230"),
                until,
            };
            let mut turn = rows.clone();
            turn.rotate_left(after(&order, last.as_deref()));
            let (found, whole) = look_at(Looks { dns: &dns, until }, turn, &names).await;
            last = whole.or(last);
            assert_eq!(last.as_deref(), Some(asked));
            let found: Vec<&str> = found.iter().map(|row| row.id.as_str()).collect();
            assert_eq!(found.first().copied(), there, "{asked}");
        }
    }
}
