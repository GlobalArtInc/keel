use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};
use keel::sdk::tokio::task;
use keel_hosting_users::api::{HostingTransfer, HostingUsers};
use keel_hosting_web::api::Sites;

use super::accept::{ACCEPT, PREVIEW as ACCEPT_PREVIEW};
use super::plan::{NONE, Outlook, POSTGRES, Planned, Reason, SEALED, plan, read};
use super::row::{Column as Stored, Entity, Model};
use super::task::{FETCHING, REBUILD, is_taken};
use super::window::PREVIEW;
use super::{
    AWAITED, BATCH, DONE, FAILED, PARTIAL, QUEUED, RUNNING, WAITING, homeless, still_missing,
};
use crate::databases::sized;
use crate::functions::SITE_COPIES;
use crate::listed::{IN_VOLUMES, SCOPE_SITE};
use crate::room::free_under;
use crate::run::{SITE_ROW, origin};
use crate::seat::Voice;
use crate::{COPY_SETTLED, OWN_CHANGES, SITE_ICON, STATE_ACTIVE, backup, names, rule};

pub(crate) const LIST: &str = "hosting.backup.rebuild.list";
const SITE_LIST: &str = "hosting.site.list";
const SITE_CHANGES: &str = "hosting.site.*";
const TASK: &str = "task.get";
const USER_ICON: &str = "user";
const AGAIN_ACTION: &str = "again";
const REBUILD_ACTION: &str = "rebuild";
const COMMAND: &str = "runuser -u keel -- keel backup fetch";
const STEP: &str = "hosting.backup.rebuild.step";
const PHP_CHOOSE: &str = "hosting.backup.rebuild.reason.php_choose";
const DATABASES: &str = "hosting.backup.rebuild.reason.databases";
const MAILBOXES: &str = "hosting.backup.rebuild.reason.mailboxes";
const FILES: &str = "hosting.backup.rebuild.reason.files";
const PLAN_TITLE: &str = "hosting.backup.rebuild.plan.title";
const PLAN_TEXT: &str = "hosting.backup.rebuild.plan.text";
const PLAN_TEXT_ANY: &str = "hosting.backup.rebuild.plan.text_any";
const PLAN_TEXT_UNMEASURED: &str = "hosting.backup.rebuild.plan.text_unmeasured";
const PLAN_TEXT_ANY_UNMEASURED: &str = "hosting.backup.rebuild.plan.text_any_unmeasured";
const PLAN_OPEN: &str = "hosting.backup.rebuild.action.rebuild";
const RUNNING_TITLE: &str = "hosting.backup.rebuild.running.title";
const RUNNING_MADE: &str = "hosting.backup.rebuild.running.made";
const RUNNING_TEXT: &str = "hosting.backup.rebuild.running.text";
const RUNNING_OPEN: &str = "hosting.backup.rebuild.running.open";
const FAILED_TITLE: &str = "hosting.backup.rebuild.failed.title";
const FAILED_TEXT: &str = "hosting.backup.rebuild.failed.text";
const FAILED_OPEN: &str = "hosting.backup.rebuild.failed.open";
const DONE_TITLE: &str = "hosting.backup.rebuild.done.title";
const DONE_TITLE_PARTIAL: &str = "hosting.backup.rebuild.done.title_partial";
const DONE_TEXT: &str = "hosting.backup.rebuild.done.text";
const DONE_RULE: &str = "hosting.backup.rebuild.done.rule";
const DONE_OPEN: &str = "hosting.backup.rebuild.done.open";
const SEALED_TITLE: &str = "hosting.backup.rebuild.sealed.title";
const SEALED_TEXT: &str = "hosting.backup.rebuild.sealed.text";
const TOTAL_PLAN: &str = "hosting.backup.rebuild.total.plan";
const TOTAL_RUNNING: &str = "hosting.backup.rebuild.total.running";
const TOTAL_FAILED: &str = "hosting.backup.rebuild.total.failed";
const TOTAL_DONE: &str = "hosting.backup.rebuild.total.done";
const DOMAIN: &str = "domain";
const STATE: &str = "state";
const USER: &str = "user";
const COPY_AT: &str = "copyAt";
const BYTES: &str = "bytes";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRebuildStanding",
    rename_all = "lowercase"
)]
enum Standing {
    Failed,
    Running,
    Queued,
    Partial,
    Done,
    Barred,
    Short,
    Ready,
}

impl Standing {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Running => "running",
            Self::Queued => "queued",
            Self::Partial => "partial",
            Self::Done => "done",
            Self::Barred => "barred",
            Self::Short => "short",
            Self::Ready => "ready",
        }
    }

    const fn outlook(outlook: Outlook) -> Self {
        match outlook {
            Outlook::Ready => Self::Ready,
            Outlook::Short => Self::Short,
            Outlook::Barred => Self::Barred,
        }
    }

    fn of(row: &Model, planned: Option<&Planned>) -> Result<Self> {
        Ok(match row.state.as_str() {
            WAITING => planned.map_or(Self::Ready, |one| Self::outlook(one.outlook)),
            QUEUED => Self::Queued,
            RUNNING => Self::Running,
            DONE => Self::Done,
            PARTIAL => Self::Partial,
            FAILED => Self::Failed,
            _ => return Err(KeelError::internal(SITE_ROW).param("site", row.name.as_str())),
        })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRebuildRow",
    rename_all = "camelCase"
)]
struct Row {
    id: String,
    site: Option<String>,
    domain: String,
    state: Standing,
    reason: Option<String>,
    user: String,
    copy_at: Option<DateTime<Utc>>,
    bytes: Option<i64>,
    partial: bool,
    icon: &'static str,
}

struct Item {
    id: String,
    site: Option<String>,
    name: String,
    user: String,
    standing: Standing,
    row: Option<Model>,
    planned: Option<Planned>,
}

impl Item {
    fn is_returnable(&self, away: &BTreeSet<String>) -> bool {
        let is_barred = self
            .planned
            .as_ref()
            .is_some_and(|one| one.outlook == Outlook::Barred);
        let is_wanted = self
            .row
            .as_ref()
            .is_none_or(|row| is_taken(row, false, away));
        is_wanted && !is_barred
    }

    fn is_sealed(&self) -> bool {
        self.standing == Standing::Barred
            && self
                .planned
                .as_ref()
                .is_some_and(|one| one.reasons.iter().any(|why| why.key == SEALED))
    }
}

fn items(records: Vec<Model>, planned: Vec<Planned>) -> Result<Vec<Item>> {
    let mut of_rows = BTreeMap::new();
    let mut unrecorded = Vec::new();
    for one in planned {
        match one.row.clone() {
            Some(row) => {
                of_rows.insert(row, one);
            }
            None => unrecorded.push(one),
        }
    }
    let mut items = Vec::with_capacity(records.len() + unrecorded.len());
    for row in records {
        let planned = of_rows.remove(&row.id);
        items.push(Item {
            id: row.id.clone(),
            site: row.site_id.clone(),
            name: row.name.clone(),
            user: row.user_id.clone(),
            standing: Standing::of(&row, planned.as_ref())?,
            row: Some(row),
            planned,
        });
    }
    items.extend(unrecorded.into_iter().map(|one| Item {
        id: one.site.clone().unwrap_or_else(|| one.user.clone()),
        site: one.site.clone(),
        name: one.name.clone(),
        user: one.user.clone(),
        standing: Standing::outlook(one.outlook),
        row: None,
        planned: Some(one),
    }));
    items.sort_by(|one, other| one.name.cmp(&other.name).then(one.id.cmp(&other.id)));
    Ok(items)
}

pub(super) fn said(voice: &Voice, reasons: &[Reason]) -> Option<String> {
    let told: Vec<String> = reasons
        .iter()
        .map(|why| voice.say(why.key, why.params().clone()))
        .collect();
    (!told.is_empty()).then(|| told.join("; "))
}

pub(crate) struct Absence {
    pub(crate) is_lost: bool,
    pub(crate) reason: Option<String>,
}

#[derive(Default)]
pub(crate) struct Gone {
    pub(crate) sites: BTreeMap<String, Absence>,
    pub(crate) users: usize,
    pub(crate) is_offered: bool,
    pub(crate) in_part: u64,
}

async fn back_in_part(db: &Db) -> Result<u64> {
    Ok(Entity::find()
        .filter(Stored::State.is_in(AWAITED))
        .filter(Stored::Live.eq(true))
        .filter(Stored::SiteId.is_not_null())
        .count(db)
        .await?)
}

pub(crate) async fn gone<P>(call: &Call<P>, voice: &Voice) -> Result<Gone> {
    let rows = Entity::find()
        .filter(Stored::State.is_in([WAITING, QUEUED, RUNNING, FAILED]))
        .filter(Stored::Live.eq(false))
        .all(call.db())
        .await?;
    let is_admin = voice.is_of_an_administrator();
    let mut gone = Gone {
        in_part: if is_admin {
            back_in_part(call.db()).await?
        } else {
            0
        },
        ..Gone::default()
    };
    if rows.is_empty() {
        return Ok(gone);
    }
    let planned = if is_admin {
        plan(call, None).await.unwrap_or_else(|error| {
            tracing::warn!(
                error = %error,
                "what comes back could not be found out, so the list of backups shows the sites that are not here without their reasons"
            );
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let planned: BTreeMap<String, Planned> = planned
        .into_iter()
        .filter_map(|one| one.row.clone().map(|row| (row, one)))
        .collect();
    let mut users = BTreeSet::new();
    for row in rows {
        let planned = planned.get(&row.id);
        let barred = planned.filter(|one| one.outlook == Outlook::Barred);
        let is_working = [QUEUED, RUNNING].contains(&row.state.as_str());
        let is_returnable = planned.map_or(!row.lost, |one| one.outlook != Outlook::Barred);
        gone.is_offered |= is_admin && (is_working || is_returnable);
        users.insert(row.user_id);
        let Some(site) = row.site_id else {
            continue;
        };
        let reason = barred
            .and_then(|one| said(voice, &one.reasons))
            .or_else(|| row.lost.then(|| voice.say(NONE, Value::Null)));
        gone.sites.insert(
            site,
            Absence {
                is_lost: row.lost,
                reason,
            },
        );
    }
    gone.users = users.len();
    Ok(gone)
}

type Made = (DateTime<Utc>, Option<i64>);

async fn copies(db: &Db, items: &[Item]) -> Result<BTreeMap<String, Made>> {
    let mut found = BTreeMap::new();
    let mut taken = BTreeMap::new();
    let mut unmet = BTreeMap::new();
    for item in items {
        let began = matches!(
            item.standing,
            Standing::Running | Standing::Partial | Standing::Done | Standing::Failed
        );
        let of_row = item.row.as_ref().and_then(|row| row.backup_id.clone());
        let chosen = item.planned.as_ref().and_then(|one| one.copy.as_ref());
        if let Some(backup) = of_row.filter(|_| began) {
            taken.insert(backup, item.id.clone());
        } else if let Some(copy) = chosen {
            let bytes = copy.bytes.and_then(|bytes| i64::try_from(bytes).ok());
            found.insert(item.id.clone(), (copy.created_at, bytes));
        } else if let Some(site) = &item.site {
            unmet.insert(site.clone(), item.id.clone());
        }
    }
    let ids: Vec<&String> = taken.keys().collect();
    for batch in ids.chunks(BATCH) {
        let rows = backup::Entity::find()
            .filter(backup::Column::Id.is_in(batch.iter().map(|id| id.as_str())))
            .all(db)
            .await?;
        for row in rows {
            if let Some(item) = taken.get(&row.id) {
                found.insert(item.clone(), (row.created_at, row.bytes));
            }
        }
    }
    let sites: Vec<&String> = unmet.keys().collect();
    for batch in sites.chunks(BATCH) {
        let newest = Condition::all()
            .add(backup::Column::SiteId.is_in(batch.iter().map(|id| id.as_str())))
            .add(backup::Column::State.eq(STATE_ACTIVE));
        let rows = backup::Entity::find()
            .filter(newest)
            .order_by_desc(backup::Column::CreatedAt)
            .order_by_desc(backup::Column::Id)
            .all(db)
            .await?;
        for row in rows {
            if let Some(item) = unmet.get(&row.site_id) {
                found
                    .entry(item.clone())
                    .or_insert((row.created_at, row.bytes));
            }
        }
    }
    Ok(found)
}

async fn lacking<P>(
    call: &Call<P>,
    voice: &Voice,
    row: &Model,
    php: Option<&String>,
) -> Result<Option<String>> {
    let missing = still_missing(call.db(), row).await?;
    let mut told = Vec::new();
    for (key, names) in [
        (POSTGRES, &missing.postgres),
        (DATABASES, &missing.databases),
        (MAILBOXES, &missing.mailboxes),
    ] {
        if !names.is_empty() {
            told.push(voice.say(key, json!({ "names": names.join(", ") })));
        }
    }
    if missing.files > 0 {
        told.push(voice.say(FILES, json!({ "count": missing.files })));
    }
    if let Some(version) = php {
        told.push(voice.say(PHP_CHOOSE, json!({ "version": version })));
    }
    Ok((!told.is_empty()).then(|| told.join("; ")))
}

async fn reason<P>(
    call: &Call<P>,
    voice: &Voice,
    item: &Item,
    bytes: Option<i64>,
    php: &BTreeMap<String, String>,
    forwarding: &BTreeSet<String>,
) -> Result<Option<String>> {
    let row = item.row.as_ref();
    Ok(match item.standing {
        Standing::Ready | Standing::Short | Standing::Barred => item
            .planned
            .as_ref()
            .and_then(|one| said(voice, &one.reasons)),
        Standing::Queued => None,
        Standing::Done => item
            .site
            .as_ref()
            .filter(|site| forwarding.contains(*site))
            .map(|_| voice.say(IN_VOLUMES, Value::Null)),
        Standing::Running => row.and_then(|row| row.step.as_deref()).and_then(|step| {
            let size = bytes.and_then(|bytes| u64::try_from(bytes).ok());
            if step == FETCHING && size.is_none() {
                return None;
            }
            let size = size.map(|size| sized(voice, size));
            Some(voice.say(&format!("{STEP}.{step}"), json!({ "size": size })))
        }),
        Standing::Failed => row.and_then(|row| {
            let params = row.error_params.clone().unwrap_or_default();
            row.error.as_deref().map(|key| voice.say(key, params))
        }),
        Standing::Partial => match row {
            Some(row) => {
                let version = item.site.as_ref().and_then(|site| php.get(site));
                lacking(call, voice, row, version).await?
            }
            None => None,
        },
    })
}

async fn user_names<P>(call: &Call<P>, items: &[Item]) -> Result<BTreeMap<String, String>> {
    let users = call.require::<dyn HostingUsers>()?;
    let ids: BTreeSet<&str> = items.iter().map(|item| item.user.as_str()).collect();
    let mut found = BTreeMap::new();
    for id in ids {
        if let Some(user) = users.get(call.db(), &read(id, id)?).await? {
            found.insert(id.to_owned(), user.name);
        }
    }
    Ok(found)
}

async fn free_room<P>(call: &Call<P>) -> Result<Option<u64>> {
    let file = names::archive_of(&Id::generate().to_string());
    let path = call.require::<dyn HostingTransfer>()?.path(&file)?;
    let free = task::spawn_blocking(move || free_under(&path))
        .await
        .unwrap_or_else(|error| Err(error.into()));
    Ok(free
        .inspect_err(|error| {
            tracing::warn!(
                error = %error,
                "the free space on the disk for copies could not be read, so the plan of a restore is shown without it"
            );
        })
        .ok())
}

#[derive(Default)]
struct Tally {
    all: usize,
    ready: usize,
    short: usize,
    barred: usize,
    queued: usize,
    running: usize,
    back: usize,
    partial: usize,
    failed: usize,
    returnable: usize,
}

impl Tally {
    fn of(items: &[Item], away: &BTreeSet<String>) -> Self {
        let mut tally = Self::default();
        for item in items {
            tally.all += 1;
            match item.standing {
                Standing::Ready => tally.ready += 1,
                Standing::Short => tally.short += 1,
                Standing::Barred => tally.barred += 1,
                Standing::Queued => tally.queued += 1,
                Standing::Running => tally.running += 1,
                Standing::Done => tally.back += 1,
                Standing::Partial => {
                    tally.back += 1;
                    tally.partial += 1;
                }
                Standing::Failed => tally.failed += 1,
            }
            tally.returnable += usize::from(item.is_returnable(away));
        }
        tally
    }

    fn footer(&self, voice: &Voice) -> Option<String> {
        if self.all == 0 {
            return None;
        }
        let (key, waiting) = if self.queued + self.running > 0 {
            (TOTAL_RUNNING, self.queued)
        } else if self.failed > 0 {
            (TOTAL_FAILED, 0)
        } else if self.back == 0 {
            (TOTAL_PLAN, 0)
        } else if self.returnable > 0 {
            (TOTAL_RUNNING, self.returnable)
        } else {
            (TOTAL_DONE, 0)
        };
        let numbers = json!({
            "all": self.all,
            "ready": self.ready,
            "short": self.short,
            "barred": self.barred,
            "queued": waiting,
            "running": self.running,
            "done": self.back,
            "failed": self.failed,
        });
        Some(voice.say(key, numbers))
    }
}

fn under_way(voice: &Voice, items: &[Item], tally: &Tally) -> Notice {
    let working = items
        .iter()
        .filter(|item| matches!(item.standing, Standing::Queued | Standing::Running))
        .find_map(|item| item.row.as_ref()?.task_id.clone());
    let has_begun = items
        .iter()
        .filter_map(|item| item.row.as_ref())
        .any(|row| row.task_id == working && row.started_at.is_some());
    let made = has_begun.then(|| voice.say(RUNNING_MADE, Value::Null));
    let text: Vec<String> = made
        .into_iter()
        .chain([voice.say(RUNNING_TEXT, Value::Null)])
        .collect();
    let numbers = json!({ "done": tally.back, "ready": tally.all - tally.barred });
    let notice = Notice::new(voice.say(RUNNING_TITLE, numbers))
        .tone(NoticeTone::Info)
        .text(text.join(" "));
    match working {
        Some(task) => notice.open(
            voice.say(RUNNING_OPEN, Value::Null),
            TASK,
            [("id".to_owned(), Value::String(task))],
        ),
        None => notice,
    }
}

fn partly_failed(voice: &Voice, tally: &Tally) -> Notice {
    let numbers = json!({
        "done": tally.back,
        "ready": tally.all - tally.barred,
        "failed": tally.failed,
    });
    let notice = Notice::new(voice.say(FAILED_TITLE, numbers))
        .tone(NoticeTone::Warning)
        .text(voice.say(FAILED_TEXT, Value::Null));
    if tally.returnable > 0 {
        notice.run(voice.say(FAILED_OPEN, Value::Null), LIST, REBUILD_ACTION)
    } else {
        notice
    }
}

async fn offered<P>(
    call: &Call<P>,
    voice: &Voice,
    items: &[Item],
    away: &BTreeSet<String>,
    tally: &Tally,
) -> Result<Notice> {
    let mut bytes = 0_u64;
    let mut storages = BTreeSet::new();
    let mut is_only_away = true;
    for item in items.iter().filter(|item| item.is_returnable(away)) {
        let Some(planned) = &item.planned else {
            continue;
        };
        let Some(copy) = &planned.copy else {
            continue;
        };
        bytes = bytes.saturating_add(copy.bytes.unwrap_or_default());
        is_only_away &= copy.is_away;
        storages.extend(planned.storage.clone().filter(|_| copy.is_away));
    }
    let storage = storages
        .first()
        .filter(|_| is_only_away && storages.len() == 1);
    let free = free_room(call).await?;
    let params = json!({
        "storage": storage,
        "size": sized(voice, bytes),
        "free": free.map(|free| sized(voice, free)),
    });
    let key = match (storage.is_some(), free.is_some()) {
        (true, true) => PLAN_TEXT,
        (true, false) => PLAN_TEXT_UNMEASURED,
        (false, true) => PLAN_TEXT_ANY,
        (false, false) => PLAN_TEXT_ANY_UNMEASURED,
    };
    let numbers = json!({ "ready": tally.returnable, "all": tally.all - tally.back });
    Ok(Notice::new(voice.say(PLAN_TITLE, numbers))
        .tone(NoticeTone::Info)
        .text(voice.say(key, params))
        .run(voice.say(PLAN_OPEN, Value::Null), LIST, REBUILD_ACTION))
}

fn sealed(voice: &Voice, items: &[Item]) -> Option<Notice> {
    let storage = items
        .iter()
        .filter(|item| item.is_sealed())
        .find_map(|item| item.planned.as_ref()?.storage.clone())?;
    Some(
        Notice::new(voice.say(SEALED_TITLE, json!({ "storage": storage })))
            .tone(NoticeTone::Danger)
            .text(voice.say(SEALED_TEXT, Value::Null))
            .command(COMMAND),
    )
}

async fn finished<P>(
    call: &Call<P>,
    voice: &Voice,
    tally: &Tally,
    has_forwarding: bool,
) -> Result<Notice> {
    let mut text = vec![voice.say(DONE_TEXT, Value::Null)];
    let rule = rule::of_sites().one(call.db()).await?;
    if rule.is_some_and(|rule| rule.enabled) {
        text.push(voice.say(DONE_RULE, Value::Null));
    }
    if has_forwarding {
        text.push(voice.say(IN_VOLUMES, Value::Null));
    }
    let numbers = json!({
        "done": tally.back - tally.partial,
        "ready": tally.all - tally.barred,
        "partial": tally.partial,
    });
    let title = if tally.partial > 0 {
        DONE_TITLE_PARTIAL
    } else {
        DONE_TITLE
    };
    Ok(Notice::new(voice.say(title, numbers))
        .tone(NoticeTone::Info)
        .text(text.join(" "))
        .open(voice.say(DONE_OPEN, Value::Null), SITE_LIST, []))
}

async fn notice<P>(
    call: &Call<P>,
    voice: &Voice,
    items: &[Item],
    away: &BTreeSet<String>,
    tally: &Tally,
    has_forwarding: bool,
) -> Result<Option<Notice>> {
    Ok(if tally.queued + tally.running > 0 {
        Some(under_way(voice, items, tally))
    } else if tally.failed > 0 {
        Some(partly_failed(voice, tally))
    } else if tally.returnable > 0 {
        Some(offered(call, voice, items, away, tally).await?)
    } else if let Some(sealed) = sealed(voice, items) {
        Some(sealed)
    } else if tally.back > 0 {
        Some(finished(call, voice, tally, has_forwarding).await?)
    } else {
        None
    })
}

fn order(one: &Row, other: &Row, key: &str) -> Ordering {
    match key {
        DOMAIN => one.domain.cmp(&other.domain),
        USER => one.user.cmp(&other.user),
        COPY_AT => one.copy_at.cmp(&other.copy_at),
        BYTES => one.bytes.cmp(&other.bytes),
        _ => one.state.cmp(&other.state),
    }
}

struct Rebuild;

#[async_trait]
impl ListSource for Rebuild {
    type Row = Row;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Row>> {
        let db = call.db();
        let voice = Voice::of(call).await?;
        let records = Entity::find()
            .order_by_asc(Stored::Name)
            .order_by_asc(Stored::Id)
            .all(db)
            .await?;
        let users = call.require::<dyn HostingUsers>()?;
        let away = homeless(users.as_ref(), db, &records).await?;
        let items = items(records, plan(call, None).await?)?;
        let tally = Tally::of(&items, &away);
        let is_working = tally.queued + tally.running > 0;
        let copies = copies(db, &items).await?;
        let sites_that_are = |standing: Standing| -> Vec<String> {
            items
                .iter()
                .filter(|item| item.standing == standing)
                .filter_map(|item| item.site.clone())
                .collect()
        };
        let web = call.require::<dyn Sites>()?;
        let partial = sites_that_are(Standing::Partial);
        let php = web.php_lacking(db, origin(call), &partial).await?;
        let done = sites_that_are(Standing::Done);
        let forwarding = web.forwarding(db, &done).await?;
        let names = user_names(call, &items).await?;
        let mut rows = Vec::with_capacity(items.len());
        for item in &items {
            let copy = copies.get(&item.id).copied();
            let bytes = copy.and_then(|(_, bytes)| bytes);
            let in_part = item.row.as_ref().is_some_and(Model::is_in_part);
            rows.push(Row {
                id: item.id.clone(),
                site: item.site.clone(),
                domain: item.name.clone(),
                state: item.standing,
                reason: reason(call, &voice, item, bytes, &php, &forwarding).await?,
                user: names.get(&item.user).cloned().unwrap_or_default(),
                copy_at: copy.map(|(at, _)| at),
                bytes,
                partial: in_part && item.site.is_some() && !is_working,
                icon: if item.site.is_some() {
                    SITE_ICON
                } else {
                    USER_ICON
                },
            });
        }
        let has_forwarding = !forwarding.is_empty();
        let notice = notice(call, &voice, &items, &away, &tally, has_forwarding).await?;
        let query = call.params();
        let looked_for = query.search.to_lowercase();
        rows.retain(|row| row.domain.to_lowercase().contains(&looked_for));
        if let Some(sort) = &query.sort {
            rows.sort_by(|one, other| {
                let order = order(one, other, &sort.key);
                match sort.dir {
                    SortDir::Asc => order,
                    SortDir::Desc => order.reverse(),
                }
            });
        }
        let total = rows.len() as u64;
        let size = query.page_size as usize;
        let before = size.saturating_mul(query.page.saturating_sub(1) as usize);
        let mut page = Page::new(rows.into_iter().skip(before).take(size).collect(), total);
        page.footer = tally.footer(&voice);
        Ok(match notice {
            Some(notice) => page.notice(notice),
            None => page,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Row>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(screen())
        .default_sort(STATE, SortDir::Asc)
        .source(Rebuild)
}

fn window() -> ConfirmDetails {
    ConfirmDetails {
        from: Some(PREVIEW.to_owned()),
        ..ConfirmDetails::default()
    }
}

fn screen() -> List {
    List::new("hosting.backup.rebuild.list.title")
        .search([DOMAIN])
        .column(
            Column::new(DOMAIN, ColumnType::Text)
                .icon_from("icon")
                .sortable()
                .primary(),
        )
        .column(Column::new(STATE, ColumnType::Status).sortable().map([
            (Standing::Failed.as_str(), Tone::Danger),
            (Standing::Running.as_str(), Tone::Info),
            (Standing::Queued.as_str(), Tone::Neutral),
            (Standing::Partial.as_str(), Tone::Warning),
            (Standing::Done.as_str(), Tone::Success),
            (Standing::Barred.as_str(), Tone::Danger),
            (Standing::Short.as_str(), Tone::Warning),
            (Standing::Ready.as_str(), Tone::Info),
        ]))
        .column(Column::new("reason", ColumnType::Text).message())
        .column(Column::new(USER, ColumnType::Text).sortable())
        .column(Column::new(COPY_AT, ColumnType::Datetime).sortable())
        .column(Column::new(BYTES, ColumnType::Bytes).sortable())
        .action(Action::new("refresh", ActionRole::Refresh))
        .action(
            Action::new(REBUILD_ACTION, ActionRole::Button)
                .function(REBUILD)
                .notice_only()
                .confirm_with(window()),
        )
        .action(
            Action::new("copies", ActionRole::Button)
                .screen(SITE_COPIES)
                .params([(SCOPE_SITE, "$site")])
                .icon("archive")
                .row_only()
                .hidden_if("!site"),
        )
        .action(
            Action::new(AGAIN_ACTION, ActionRole::Button)
                .function(REBUILD)
                .params([("site", "$site")])
                .icon("history")
                .row_only()
                .hidden_if("!partial")
                .confirm_with(window()),
        )
        .action(
            Action::new("accept", ActionRole::Button)
                .function(ACCEPT)
                .params([("site", "$site")])
                .icon("check")
                .row_only()
                .hidden_if("!partial")
                .confirm_with(ConfirmDetails {
                    from: Some(ACCEPT_PREVIEW.to_owned()),
                    ..ConfirmDetails::default()
                }),
        )
        .row_actions(["copies", AGAIN_ACTION, "accept"])
        .empty("hosting.backup.rebuild.empty", None)
        .invalidate_on([OWN_CHANGES, SITE_CHANGES, COPY_SETTLED])
}
