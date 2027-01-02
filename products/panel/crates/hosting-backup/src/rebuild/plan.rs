use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::types::ErrorCode;
use keel_host::api::{Host, HostExecutor};
use keel_hosting_db::api::Databases;
use keel_hosting_users::api::{HostingUsers, Hurdle, hurdles};
use keel_hosting_web::api::Sites;
use keel_system::backup::api::{Copies, CopyState, CopyView, StorageChoice, StorageState, choices};

use super::row::{Column, Entity, Late, Model};
use super::{BATCH, DONE, WAITING, brings_back, held, homeless};
use crate::STATE_ACTIVE;
use crate::away::SOURCE;
use crate::back::is_there;
use crate::backup::{self, has_left_out};
use crate::config::BackupConfig;
use crate::functions::INCOMPLETE;
use crate::run::{SITE_ROW, origin};

const PLAN: &str = "hosting.backup.rebuild.plan";
pub(super) const TAKEN: &str = "hosting.backup.rebuild.reason.taken";
const HOME: &str = "hosting.backup.rebuild.reason.home";
const SUSPENDED: &str = "hosting.backup.rebuild.reason.suspended";
const OWN_NAME: &str = "hosting.backup.rebuild.reason.own_name";
const HELD: &str = "hosting.backup.rebuild.reason.held";
pub(super) const NONE: &str = "hosting.backup.rebuild.reason.none";
pub(super) const SEALED: &str = "hosting.backup.rebuild.reason.sealed";
const STORAGE: &str = "hosting.backup.rebuild.reason.storage";
pub(super) const POSTGRES: &str = "hosting.backup.rebuild.reason.postgres";
pub(super) const PHP: &str = "hosting.backup.rebuild.reason.php";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct Unasked {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) enum Outlook {
    Ready,
    Short,
    Barred,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct Reason {
    pub(super) key: &'static str,
    params: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupShare")]
pub(crate) struct Share {
    pub(crate) databases: Vec<String>,
    pub(crate) postgres: Vec<String>,
    #[serde(default)]
    pub(crate) without: Vec<String>,
    #[serde(default)]
    pub(crate) held: Vec<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(super) struct Chosen {
    pub(super) backup: String,
    pub(super) created_at: DateTime<Utc>,
    pub(super) bytes: Option<u64>,
    pub(super) is_away: bool,
    pub(super) share: Share,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(super) struct Planned {
    pub(super) row: Option<String>,
    account: String,
    pub(super) user: String,
    pub(super) site: Option<String>,
    pub(super) name: String,
    state: String,
    pub(super) outlook: Outlook,
    pub(super) reasons: Vec<Reason>,
    pub(super) copy: Option<Chosen>,
    #[serde(skip)]
    pub(super) storage: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingBackupRebuildPlan")]
struct Plan {
    rows: Vec<Planned>,
}

struct Found {
    row: backup::Model,
    bytes: Option<u64>,
    is_away: bool,
    barred: Option<Reason>,
    storage: Option<String>,
}

struct Shelves {
    rows: BTreeMap<String, Vec<backup::Model>>,
    copies: BTreeMap<String, CopyView>,
    locked: BTreeSet<Id>,
    storages: BTreeMap<String, StorageChoice>,
    config: Arc<BackupConfig>,
}

#[derive(Default)]
struct Claimed {
    databases: BTreeSet<String>,
    postgres: BTreeSet<String>,
    held_databases: BTreeSet<String>,
    held_postgres: BTreeSet<String>,
}

impl Reason {
    fn new(key: &'static str, params: Value) -> Self {
        Self { key, params }
    }

    fn of(hurdle: Hurdle, name: &str) -> Self {
        match hurdle {
            Hurdle::Name => Self::new(TAKEN, json!({ "name": name })),
            Hurdle::Home(path) => Self::new(HOME, json!({ "path": path })),
            Hurdle::Suspended => Self::new(SUSPENDED, json!({})),
        }
    }
}

impl Reason {
    pub(super) fn params(&self) -> &Value {
        &self.params
    }
}

impl Planned {
    fn bar(&mut self, reason: Reason) {
        self.outlook = Outlook::Barred;
        self.reasons.push(reason);
    }

    fn shorten(&mut self, reason: Reason) {
        self.outlook = Outlook::Short;
        self.reasons.push(reason);
    }
}

impl Shelves {
    async fn of<P>(call: &Call<P>, sites: &[String]) -> Result<Self> {
        let db = call.db();
        let source = call.require::<dyn Copies>()?;
        let held = held(db).await?;
        let mut rows: BTreeMap<String, Vec<backup::Model>> = BTreeMap::new();
        let mut copies = BTreeMap::new();
        for batch in sites.chunks(BATCH) {
            let mut made = backup::Entity::find()
                .filter(backup::Column::SiteId.is_in(batch))
                .filter(backup::Column::State.eq(STATE_ACTIVE))
                .order_by_desc(backup::Column::CreatedAt)
                .order_by_desc(backup::Column::Id)
                .all(db)
                .await?;
            made.retain(|row| brings_back(&held, row));
            let ids: Vec<String> = made.iter().map(|row| row.id.clone()).collect();
            for copy in source.of(db, SOURCE, &ids).await? {
                if copy.state == CopyState::Stored {
                    copies.entry(copy.source_id.clone()).or_insert(copy);
                }
            }
            for row in made {
                rows.entry(row.site_id.clone()).or_default().push(row);
            }
        }
        let stored: Vec<Id> = copies.values().map(|copy| copy.id).collect();
        Ok(Self {
            rows,
            copies,
            locked: source.locked(db, &stored).await?,
            storages: choices(db)
                .await?
                .into_iter()
                .map(|storage| (storage.id.clone(), storage))
                .collect(),
            config: call.config::<BackupConfig>()?,
        })
    }

    async fn newest(&mut self, site: &str) -> Result<Found, Reason> {
        let mut sealed = None;
        for row in self.rows.remove(site).unwrap_or_default() {
            if row.local && is_there(Path::new(&self.config.archive_path(&row.file))).await {
                let bytes = row.bytes.and_then(|bytes| u64::try_from(bytes).ok());
                return Ok(Found {
                    row,
                    bytes,
                    is_away: false,
                    barred: None,
                    storage: None,
                });
            }
            let Some(copy) = self.copies.get(&row.id) else {
                continue;
            };
            if self.locked.contains(&copy.id) {
                sealed.get_or_insert(row);
                continue;
            }
            if row.digest.is_none() {
                continue;
            }
            let storage = self.storages.get(&copy.storage_id);
            let barred = storage
                .filter(|storage| storage.state == StorageState::Down)
                .map(|storage| Reason::new(STORAGE, json!({ "name": storage.name })));
            return Ok(Found {
                row,
                bytes: Some(copy.bytes),
                is_away: true,
                barred,
                storage: storage.map(|storage| storage.name.clone()),
            });
        }
        match sealed {
            Some(row) => Ok(Found {
                storage: self
                    .copies
                    .get(&row.id)
                    .and_then(|copy| self.storages.get(&copy.storage_id))
                    .map(|storage| storage.name.clone()),
                row,
                bytes: None,
                is_away: true,
                barred: Some(Reason::new(SEALED, json!({}))),
            }),
            None => Err(Reason::new(NONE, json!({}))),
        }
    }
}

impl Claimed {
    fn share(&mut self, row: &backup::Model, usable: &BTreeSet<String>, again: &Late) -> Share {
        let mut share = Share::default();
        for name in &row.databases.0 {
            if self.databases.insert(name.clone()) || again.databases.contains(name) {
                share.databases.push(name.clone());
            }
        }
        for name in &row.postgres.0 {
            if !self.postgres.insert(name.clone()) && !again.postgres.contains(name) {
                continue;
            }
            if usable.contains(name) {
                share.postgres.push(name.clone());
            } else {
                share.without.push(name.clone());
            }
        }
        share.held = self.held(row);
        share
    }

    fn hold(&mut self, row: &backup::Model) {
        for name in &row.databases.0 {
            if self.databases.insert(name.clone()) {
                self.held_databases.insert(name.clone());
            }
        }
        for name in &row.postgres.0 {
            if self.postgres.insert(name.clone()) {
                self.held_postgres.insert(name.clone());
            }
        }
    }

    fn held(&self, row: &backup::Model) -> Vec<String> {
        let among = |names: &[String], held: &BTreeSet<String>| -> Vec<String> {
            let names = names.iter().filter(|name| held.contains(*name));
            names.cloned().collect()
        };
        let mut held = among(&row.databases.0, &self.held_databases);
        held.extend(among(&row.postgres.0, &self.held_postgres));
        held
    }
}

fn brought_again(rows: &[Model]) -> BTreeMap<String, Late> {
    let mut again = BTreeMap::new();
    for row in rows.iter().filter(|row| row.live && row.state != DONE) {
        let Some(missing) = &row.missing else {
            continue;
        };
        let theirs = || rows.iter().filter(|other| other.user_id == row.user_id);
        let mut names = Late::default();
        for name in &missing.databases {
            if theirs().any(|other| other.late.databases.contains(name))
                && !theirs().any(|other| other.proven().databases.contains(name))
            {
                names.databases.push(name.clone());
            }
        }
        for name in &missing.postgres {
            if theirs().any(|other| other.late.postgres.contains(name))
                && !theirs().any(|other| other.proven().postgres.contains(name))
            {
                names.postgres.push(name.clone());
            }
        }
        again.insert(row.id.clone(), names);
    }
    again
}

pub(super) fn read(id: &str, name: &str) -> Result<Id> {
    id.parse()
        .map_err(|_| KeelError::internal(SITE_ROW).param("site", name))
}

async fn cluster_is_here(host: &Host<'_>) -> Result<bool> {
    match host.postgres().cluster().await {
        Ok(cluster) => Ok(cluster.is_some()),
        Err(error) if error.code() == ErrorCode::Unavailable => Err(error),
        Err(error) => {
            tracing::warn!(
                error = %error,
                "the host agent did not say whether PostgreSQL is on this server; the plan of a restore counts its databases as not coming back"
            );
            Ok(false)
        }
    }
}

async fn usable<P>(
    call: &Call<P>,
    planned: &[Planned],
    found: &BTreeMap<usize, Found>,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let lookup = call.require::<dyn Databases>()?;
    let mut usable: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (index, found) in found {
        let one = &planned[*index];
        if found.barred.is_some()
            || found.row.postgres.0.is_empty()
            || usable.contains_key(&one.user)
        {
            continue;
        }
        let (account, user) = (read(&one.account, &one.name)?, read(&one.user, &one.name)?);
        let names = lookup
            .postgres_of_user(call.db(), &account, &user)
            .await?
            .into_iter()
            .filter(|database| database.barred.is_none())
            .map(|database| database.name)
            .collect();
        usable.insert(one.user.clone(), names);
    }
    if usable.values().any(|names| !names.is_empty()) {
        let executor = call.require::<dyn HostExecutor>()?;
        if !cluster_is_here(&executor.on(origin(call))).await? {
            usable.clear();
        }
    }
    Ok(usable)
}

pub(super) async fn plan<P>(
    call: &Call<P>,
    queued: Option<&BTreeSet<String>>,
) -> Result<Vec<Planned>> {
    let db = call.db();
    let sites = call.require::<dyn Sites>()?;
    let rows = Entity::find()
        .order_by_asc(Column::Name)
        .order_by_asc(Column::Id)
        .all(db)
        .await?;
    let users = call.require::<dyn HostingUsers>()?;
    let absent = users.absent(db).await?;
    let absent: Vec<Id> = absent.into_iter().map(|user| user.id).collect();
    let away = homeless(users.as_ref(), db, &rows).await?;
    let known: BTreeSet<String> = rows.iter().filter_map(|row| row.site_id.clone()).collect();

    let again = brought_again(&rows);
    let mut claimed: BTreeMap<String, Claimed> = BTreeMap::new();
    let mut planned = Vec::with_capacity(rows.len());
    let mut in_part = BTreeSet::new();
    for row in rows {
        if row.is_in_part() {
            in_part.insert(row.id.clone());
        }
        if row.has_databases_back() {
            let back = claimed.entry(row.user_id.clone()).or_default();
            back.databases.extend(row.databases.0);
            back.postgres.extend(row.postgres.0);
        }
        if row.state == DONE {
            continue;
        }
        let is_gone = row.lost && !away.contains(&row.user_id);
        let mut one = Planned {
            row: Some(row.id),
            account: row.account_id,
            user: row.user_id,
            site: row.site_id,
            name: row.name,
            state: row.state,
            outlook: Outlook::Ready,
            reasons: Vec::new(),
            copy: None,
            storage: None,
        };
        if is_gone {
            one.bar(Reason::new(NONE, json!({})));
        }
        planned.push(one);
    }
    for site in sites.of_users(db, &absent).await? {
        if !known.contains(&site.id) {
            planned.push(Planned {
                row: None,
                account: site.account,
                user: site.user,
                site: Some(site.id),
                name: site.domain,
                state: WAITING.to_owned(),
                outlook: Outlook::Ready,
                reasons: Vec::new(),
                copy: None,
                storage: None,
            });
        }
    }

    let mut users = BTreeSet::new();
    for one in &planned {
        users.insert(read(&one.user, &one.name)?);
    }
    let users: Vec<Id> = users.into_iter().collect();
    let hurdles = hurdles(call, &users).await?;
    let ids: Vec<String> = planned.iter().filter_map(|one| one.site.clone()).collect();
    let own_named = sites.own_named(db, &ids).await?;
    let mut shelves = Shelves::of(call, &ids).await?;
    let mut found: BTreeMap<usize, Found> = BTreeMap::new();
    for (index, one) in planned.iter_mut().enumerate() {
        if one.outlook == Outlook::Barred {
            continue;
        }
        if let Some((name, hurdle)) = hurdles.get(&read(&one.user, &one.name)?) {
            one.bar(Reason::of(hurdle.clone(), name));
            continue;
        }
        let Some(site) = &one.site else {
            continue;
        };
        if let Some(name) = own_named.get(site) {
            one.bar(Reason::new(OWN_NAME, json!({ "domain": name })));
            continue;
        }
        match shelves.newest(site).await {
            Ok(copy) => {
                found.insert(index, copy);
            }
            Err(reason) => one.bar(reason),
        }
    }

    let usable = usable(call, &planned, &found).await?;
    let lacking = sites.php_lacking(db, origin(call), &ids).await?;
    let mut newest: Vec<(usize, Found)> = found.into_iter().collect();
    newest.sort_by_key(|(_, found)| Reverse((found.row.created_at, found.row.id.clone())));
    let nothing = BTreeSet::new();
    let none_again = Late::default();
    for (index, found) in newest {
        let Found {
            row,
            bytes,
            is_away,
            barred,
            storage,
        } = found;
        let one = &mut planned[index];
        one.storage = storage;
        let claimed = claimed.entry(one.user.clone()).or_default();
        if let Some(reason) = barred {
            claimed.hold(&row);
            one.bar(reason);
            continue;
        }
        let is_passed_over = match queued {
            Some(queued) => one.row.as_ref().is_none_or(|row| !queued.contains(row)),
            None => one.row.as_ref().is_some_and(|row| in_part.contains(row)),
        };
        if is_passed_over {
            claimed.hold(&row);
            continue;
        }
        let again = one.row.as_ref().and_then(|row| again.get(row));
        let share = claimed.share(
            &row,
            usable.get(&one.user).unwrap_or(&nothing),
            again.unwrap_or(&none_again),
        );
        if let Some(version) = lacking.get(&row.site_id) {
            one.shorten(Reason::new(PHP, json!({ "version": version })));
        }
        if !share.without.is_empty() {
            let names = share.without.join(", ");
            one.shorten(Reason::new(POSTGRES, json!({ "names": names })));
        }
        if !share.held.is_empty() {
            let names = share.held.join(", ");
            one.shorten(Reason::new(HELD, json!({ "names": names })));
        }
        if has_left_out(row.left_out) {
            one.shorten(Reason::new(INCOMPLETE, json!({ "count": row.left_out })));
        }
        one.copy = Some(Chosen {
            backup: row.id,
            created_at: row.created_at,
            bytes,
            is_away,
            share,
        });
    }
    Ok(planned)
}

pub(crate) fn planned() -> FunctionDef {
    function::<Unasked, Plan>(PLAN)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Unasked>| async move {
            Ok(Plan {
                rows: plan(&call, None).await?,
            })
        })
}
