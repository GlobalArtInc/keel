use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::slice;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::{EntityTrait, FromQueryResult, QueryOrder, QuerySelect};
use keel::types::{Filter, FilterOp, FilterValue};
use keel_hosting_db::api::RemotePostgres;
use keel_hosting_web::api::Sites;
use keel_system::backup::api::Copies;

use crate::away::SOURCE;
use crate::databases::{self, Copied};
use crate::functions::{CREATE, LIST, SITE_COPIES};
use crate::listed::{IN_VOLUMES, SCOPE_SITE};
use crate::plan::Plan;
use crate::rebuild::{self, Absence, Gone};
use crate::rules::EDIT;
use crate::seat::{Attempt, Kept, Passage, Seat, Voice};
use crate::{
    COPY_SETTLED, OWN_CHANGES, READ, SITE_ICON, STATE_ERROR, STATE_PENDING, backup, rule, schedule,
};

pub(crate) const OVERVIEW: &str = "hosting.backup.overview";
const OF_A_REMOVED_SERVER: &str = "hosting.backup.overview.database_removed";
const OF_A_FORGOTTEN_SERVER: &str = "hosting.backup.overview.database_gone";
const TOTAL: &str = "hosting.backup.overview.total";
const TOTAL_FIRST: &str = "hosting.backup.overview.total_first";
const TOTAL_OFF: &str = "hosting.backup.overview.total_unruled";
const TOTAL_ABSENT: &str = "hosting.backup.overview.total_absent";
const TOTAL_DATABASES: &str = "hosting.backup.overview.total_databases";
const TOTAL_DATABASES_FIRST: &str = "hosting.backup.overview.total_databases_first";
const TOTAL_DATABASES_OFF: &str = "hosting.backup.overview.total_databases_unruled";
const NOTICE_TITLE: &str = "hosting.backup.overview.notice.title";
const NOTICE_TITLE_UNRULED: &str = "hosting.backup.overview.notice.title_unruled";
const NOTICE_TEXT: &str = "hosting.backup.overview.notice.text";
const NOTICE_OPEN: &str = "hosting.backup.overview.notice.open";
const NO_SITES_TITLE: &str = "hosting.backup.overview.no_sites.title";
const NO_SITES_TEXT: &str = "hosting.backup.overview.no_sites.text";
const NO_SITES_OPEN: &str = "hosting.backup.overview.no_sites.open";
const ABSENT_TITLE: &str = "hosting.backup.overview.absent.title";
const ABSENT_TEXT: &str = "hosting.backup.overview.absent.text";
const ABSENT_OPEN: &str = "hosting.backup.overview.absent.open";
const PARTIAL_TITLE: &str = "hosting.backup.overview.partial.title";
const PARTIAL_TEXT: &str = "hosting.backup.overview.partial.text";
const PARTIAL_OPEN: &str = "hosting.backup.overview.partial.open";
const BY_HAND: &str = "hosting.backup.overview.by_hand";
const EVERY_STATE: &str = "hosting.backup.overview.every_state";
const NEVER: &str = "hosting.backup.overview.never";
const SITE_CREATE: &str = "hosting.site.create";
const SITE_CHANGES: &str = "hosting.site.*";
const DOMAIN: &str = "domain";
const STATE: &str = "state";
const LAST_AT: &str = "lastAt";
const COPIES: &str = "copies";
const ALL: &str = "all";
const ATTENTION: &str = "attention";
const IS_A_DATABASE: &str = "kind == 'database'";
const IS_NO_DATABASE: &str = "kind != 'database'";
const DATABASE_PARAMS: [(&str, &str); 2] = [
    (databases::SCOPE_SERVER, "$server"),
    (databases::SCOPE_DATABASE, "$database"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupStanding",
    rename_all = "lowercase"
)]
enum Standing {
    Lost,
    Absent,
    Failed,
    Unsent,
    Waiting,
    Running,
    Sending,
    Incomplete,
    First,
    Ok,
    Off,
}

impl Standing {
    const EVERY: [Self; 11] = [
        Self::Lost,
        Self::Absent,
        Self::Failed,
        Self::Unsent,
        Self::Waiting,
        Self::Running,
        Self::Sending,
        Self::Incomplete,
        Self::First,
        Self::Ok,
        Self::Off,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Lost => "lost",
            Self::Absent => "absent",
            Self::Failed => "failed",
            Self::Unsent => "unsent",
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Sending => "sending",
            Self::Incomplete => "incomplete",
            Self::First => "first",
            Self::Ok => "ok",
            Self::Off => "off",
        }
    }

    const fn needs_attention(self) -> bool {
        matches!(
            self,
            Self::Lost
                | Self::Absent
                | Self::Failed
                | Self::Unsent
                | Self::Waiting
                | Self::Incomplete
        )
    }

    fn is_called(self, name: &str) -> bool {
        match name {
            ALL => true,
            ATTENTION => self.needs_attention(),
            _ => self.as_str() == name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupSubject",
    rename_all = "lowercase"
)]
enum Subject {
    Site,
    Database,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupOverview",
    rename_all = "camelCase"
)]
struct Row {
    id: String,
    domain: String,
    kind: Subject,
    state: Standing,
    reason: Option<String>,
    last_at: Option<DateTime<Utc>>,
    places: Vec<String>,
    copies: usize,
    size: Option<i64>,
    icon: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    copyable: Option<bool>,
}

impl Row {
    fn forwarding(mut self, voice: &Voice, is_forwarding: bool) -> Self {
        if is_forwarding {
            if self.state == Standing::Ok {
                self.state = Standing::Incomplete;
            }
            self.reason
                .get_or_insert_with(|| voice.say(IN_VOLUMES, Value::Null));
        }
        self
    }

    fn away(mut self, absence: Option<&Absence>) -> Self {
        if let Some(absence) = absence {
            self.state = if absence.is_lost {
                Standing::Lost
            } else {
                Standing::Absent
            };
            self.reason.clone_from(&absence.reason);
        }
        self
    }

    fn of(voice: &Voice, id: String, domain: String, kind: Subject, judged: &Judged<'_>) -> Self {
        let newest = judged.newest;
        Self {
            id,
            domain,
            kind,
            state: judged.state,
            reason: if judged.is_by_hand() {
                Some(voice.say(BY_HAND, Value::Null))
            } else {
                judged.troubled.and_then(|seat| voice.reason(seat))
            },
            last_at: newest.map(|seat| seat.attempt.created_at),
            places: newest.map(|seat| voice.places(seat)).unwrap_or_default(),
            copies: judged.copies,
            size: newest.and_then(|seat| seat.attempt.bytes),
            icon: match kind {
                Subject::Site => SITE_ICON,
                Subject::Database => databases::ICON,
            },
            server: None,
            database: None,
            copyable: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Cover {
    is_copied: bool,
    is_sent: bool,
}

impl Cover {
    fn of(rule: Option<&rule::Model>, exception: Option<&schedule::Model>) -> Self {
        Self {
            is_copied: match exception {
                Some(own) => !own.is_off(),
                None => rule.is_some_and(|rule| rule.enabled),
            },
            is_sent: Plan::of(rule, exception).remote.is_some(),
        }
    }

    fn of_database(rule: Option<&rule::Model>, database: &str) -> Self {
        Self {
            is_copied: rule.is_some_and(|rule| {
                rule.enabled
                    && (rule.takes_all() || rule.chosen().iter().any(|name| name == database))
            }),
            is_sent: Plan::of(rule, None).remote.is_some(),
        }
    }
}

struct Judged<'a> {
    state: Standing,
    newest: Option<Seat<'a>>,
    troubled: Option<Seat<'a>>,
    copies: usize,
}

impl Judged<'_> {
    fn is_by_hand(&self) -> bool {
        self.state == Standing::Off && self.newest.is_some()
    }
}

fn judged<'a>(newest_first: &'a [Attempt], kept: &'a Kept, cover: Cover) -> Judged<'a> {
    let latest = newest_first.first();
    let is_latest = |state: &str| latest.is_some_and(|latest| latest.state == state);
    let newest = newest_first
        .iter()
        .map(|one| kept.seat(one).when_meant(cover.is_sent))
        .find(|seat| seat.is_ready());
    let passage = newest.and_then(Seat::passage);
    let state = if is_latest(STATE_ERROR) {
        Standing::Failed
    } else if passage == Some(Passage::Failed) {
        Standing::Unsent
    } else if passage == Some(Passage::Waiting) {
        Standing::Waiting
    } else if is_latest(STATE_PENDING) {
        Standing::Running
    } else if matches!(passage, Some(Passage::Queued | Passage::Sending)) {
        Standing::Sending
    } else if newest.is_some_and(Seat::is_incomplete) {
        Standing::Incomplete
    } else if !cover.is_copied {
        Standing::Off
    } else if newest.is_none() {
        Standing::First
    } else {
        Standing::Ok
    };
    Judged {
        state,
        newest,
        troubled: match state {
            Standing::Failed => latest.map(|latest| kept.seat(latest)),
            Standing::Unsent | Standing::Waiting | Standing::Incomplete => newest,
            _ => None,
        },
        copies: newest_first
            .iter()
            .filter(|one| kept.seat(one).is_ready())
            .count(),
    }
}

fn known_by_copies(newest_first: &[Attempt]) -> Vec<String> {
    let mut is_newest_here_met = false;
    let mut ids = Vec::new();
    for one in newest_first.iter().filter(|one| one.is_made()) {
        if !one.local || !is_newest_here_met {
            ids.push(one.id.clone());
        }
        is_newest_here_met |= one.local;
    }
    ids
}

fn wanted(filters: &[Filter]) -> Result<Vec<Standing>> {
    let mut wanted = Standing::EVERY.to_vec();
    for (index, filter) in filters.iter().enumerate() {
        if filter.key != STATE || filter.op != FilterOp::Eq {
            return Err(KeelError::validation("keel.error.list.not_filterable")
                .field(format!("filters[{index}].key"))
                .param("field", filter.key.as_str()));
        }
        let names = match &filter.value {
            FilterValue::One(name) => slice::from_ref(name),
            FilterValue::Many(names) => names.as_slice(),
        };
        let is_named = |state: &Standing| names.iter().any(|name| state.is_called(name));
        if let Some(unknown) = names
            .iter()
            .find(|name| !Standing::EVERY.iter().any(|state| state.is_called(name)))
        {
            return Err(KeelError::validation("keel.error.list.filter_value")
                .field(format!("filters[{index}].value"))
                .param("value", unknown.as_str()));
        }
        wanted.retain(is_named);
    }
    Ok(wanted)
}

fn order(one: &Row, other: &Row, key: &str) -> Ordering {
    match key {
        DOMAIN => one.domain.cmp(&other.domain),
        LAST_AT => one.last_at.cmp(&other.last_at),
        COPIES => one.copies.cmp(&other.copies),
        _ => one.state.cmp(&other.state),
    }
}

fn told(voice: &Voice, rows: &[Row]) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let that_are = |are: fn(Standing) -> bool| rows.iter().filter(|row| are(row.state)).count();
    let off = that_are(|state| state == Standing::Off);
    let first = that_are(|state| state == Standing::First);
    let databases = rows
        .iter()
        .filter(|row| row.kind == Subject::Database)
        .count();
    let sites = rows.len() - databases;
    let absent = that_are(|state| state == Standing::Absent);
    let lost = that_are(|state| state == Standing::Lost);
    if absent + lost > 0 {
        let numbers = json!({ "all": sites, "absent": absent, "lost": lost });
        return Some(voice.say(TOTAL_ABSENT, numbers));
    }
    if off == rows.len() {
        let key = if databases > 0 {
            TOTAL_DATABASES_OFF
        } else {
            TOTAL_OFF
        };
        let numbers = json!({ "all": off, "sites": sites, "databases": databases });
        return Some(voice.say(key, numbers));
    }
    let attention = that_are(Standing::needs_attention);
    let numbers = json!({
        "all": rows.len(),
        "sites": sites,
        "databases": databases,
        "well": rows.len() - off - first - attention,
        "attention": attention,
        "first": first,
        "off": off,
    });
    let key = match (databases > 0, first > 0) {
        (false, false) => TOTAL,
        (false, true) => TOTAL_FIRST,
        (true, false) => TOTAL_DATABASES,
        (true, true) => TOTAL_DATABASES_FIRST,
    };
    Some(voice.say(key, numbers))
}

fn warning(voice: &Voice, has_copies: bool) -> Notice {
    let title = if has_copies {
        NOTICE_TITLE_UNRULED
    } else {
        NOTICE_TITLE
    };
    Notice::new(voice.say(title, Value::Null))
        .tone(NoticeTone::Warning)
        .text(voice.say(NOTICE_TEXT, Value::Null))
        .open(voice.say(NOTICE_OPEN, Value::Null), EDIT, [])
}

fn invitation(voice: &Voice) -> Notice {
    Notice::new(voice.say(NO_SITES_TITLE, Value::Null))
        .tone(NoticeTone::Info)
        .text(voice.say(NO_SITES_TEXT, Value::Null))
        .open(voice.say(NO_SITES_OPEN, Value::Null), SITE_CREATE, [])
}

fn absent(voice: &Voice, gone: &Gone) -> Notice {
    let numbers = json!({ "sites": gone.sites.len(), "users": gone.users });
    Notice::new(voice.say(ABSENT_TITLE, numbers))
        .tone(NoticeTone::Warning)
        .text(voice.say(ABSENT_TEXT, Value::Null))
        .open(voice.say(ABSENT_OPEN, Value::Null), rebuild::LIST, [])
}

fn in_part(voice: &Voice, gone: &Gone) -> Notice {
    let numbers = json!({ "count": gone.in_part });
    Notice::new(voice.say(PARTIAL_TITLE, numbers))
        .tone(NoticeTone::Warning)
        .text(voice.say(PARTIAL_TEXT, Value::Null))
        .open(voice.say(PARTIAL_OPEN, Value::Null), rebuild::LIST, [])
}

struct Overview;

#[derive(FromQueryResult)]
struct OfASite {
    site_id: String,
    #[sea_orm(nested)]
    attempt: Attempt,
}

impl Overview {
    async fn attempts(call: &Call<ListQuery>) -> Result<BTreeMap<String, Vec<Attempt>>> {
        let newest_first = call
            .account_scope()
            .apply(backup::Entity::find())
            .select_only()
            .column(backup::Column::SiteId)
            .columns(Attempt::COLUMNS)
            .order_by_desc(backup::Column::CreatedAt)
            .order_by_desc(backup::Column::Id)
            .into_model::<OfASite>()
            .all(call.db())
            .await?;
        let mut of_sites: BTreeMap<String, Vec<Attempt>> = BTreeMap::new();
        for OfASite { site_id, attempt } in newest_first {
            of_sites.entry(site_id).or_default().push(attempt);
        }
        Ok(of_sites)
    }

    async fn databases(call: &Call<ListQuery>, voice: &Voice) -> Result<Vec<Row>> {
        let db = call.db();
        let mut copied = databases::copied(db).await?;
        let rules: BTreeMap<String, rule::Model> = rule::of_servers()
            .all(db)
            .await?
            .into_iter()
            .filter_map(|rule| Some((rule.server_id.clone()?, rule)))
            .collect();
        let servers: BTreeMap<String, String> = call
            .require::<dyn RemotePostgres>()?
            .servers(db)
            .await?
            .into_iter()
            .map(|server| (server.id, server.name))
            .collect();
        for (server, rule) in &rules {
            if !rule.takes_all() && servers.contains_key(server) {
                for database in rule.chosen() {
                    copied.entry((server.clone(), database)).or_default();
                }
            }
        }
        let doubtful: Vec<String> = copied
            .values()
            .flat_map(|of_database| known_by_copies(&of_database.newest_first))
            .collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(db, copies.as_ref(), databases::SOURCE, &doubtful).await?;
        let mut named: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, database) in copied.keys() {
            *named.entry(database).or_default() += 1;
        }
        Ok(copied
            .iter()
            .map(|(key, of_database)| {
                let (server, database) = key;
                let Copied {
                    server_name,
                    newest_first,
                } = of_database;
                let current = servers.get(server);
                let label = match current {
                    Some(name) if named.get(database.as_str()) > Some(&1) => {
                        format!("{database} ({name})")
                    }
                    Some(_) => database.clone(),
                    None if server_name.is_empty() => {
                        voice.say(OF_A_FORGOTTEN_SERVER, json!({ "database": database }))
                    }
                    None => voice.say(
                        OF_A_REMOVED_SERVER,
                        json!({ "database": database, "server": server_name }),
                    ),
                };
                let cover = Cover::of_database(current.and(rules.get(server)), database);
                let judged = judged(newest_first, &kept, cover);
                let id = format!("{server}/{database}");
                Row {
                    server: Some(server.clone()),
                    database: Some(database.clone()),
                    copyable: current.map(|_| true),
                    ..Row::of(voice, id, label, Subject::Database, &judged)
                }
            })
            .collect())
    }
}

#[async_trait]
impl ListSource for Overview {
    type Row = Row;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Row>> {
        let query = call.params();
        let wanted = wanted(&query.filters)?;
        let db = call.db();
        let scope = call.account_scope();
        let web = call.require::<dyn Sites>()?;
        let sites = web.standing_in(db, scope).await?;
        let ids: Vec<String> = sites.iter().map(|site| site.id.clone()).collect();
        let forwarding = web.forwarding(db, &ids).await?;
        let voice = Voice::of(call).await?;
        let rule = rule::of_sites().one(db).await?;
        let exceptions: BTreeMap<String, schedule::Model> = scope
            .apply(schedule::Entity::find())
            .all(db)
            .await?
            .into_iter()
            .map(|own| (own.site_id.clone(), own))
            .collect();
        let attempts = Self::attempts(call).await?;
        let doubtful: Vec<String> = attempts
            .values()
            .flat_map(|of_site| known_by_copies(of_site))
            .collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(db, copies.as_ref(), SOURCE, &doubtful).await?;
        let gone = rebuild::gone(call, &voice).await?;
        let mut rows: Vec<Row> = sites
            .into_iter()
            .map(|site| {
                let of_site = attempts.get(&site.id).map(Vec::as_slice);
                let cover = Cover::of(rule.as_ref(), exceptions.get(&site.id));
                let judged = judged(of_site.unwrap_or_default(), &kept, cover);
                let absence = gone.sites.get(&site.id);
                let is_forwarding = forwarding.contains(&site.id);
                Row::of(&voice, site.id, site.domain, Subject::Site, &judged)
                    .forwarding(&voice, is_forwarding)
                    .away(absence)
            })
            .collect();
        if voice.is_of_an_administrator() {
            rows.extend(Self::databases(call, &voice).await?);
        }
        let has_nothing = rows.is_empty();
        let footer = told(&voice, &rows);
        let is_asleep = voice.is_of_an_administrator()
            && rule.is_none_or(|rule| !rule.enabled)
            && rows.iter().any(|row| {
                row.kind == Subject::Site
                    && row.state == Standing::Off
                    && !exceptions.contains_key(&row.id)
            });
        let has_copies = rows
            .iter()
            .any(|row| row.kind == Subject::Site && row.copies > 0);
        let looked_for = query.search.to_lowercase();
        rows.retain(|row| {
            wanted.contains(&row.state) && row.domain.to_lowercase().contains(&looked_for)
        });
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
        page.footer = footer;
        Ok(if gone.is_offered {
            page.notice(absent(&voice, &gone))
        } else if gone.in_part > 0 {
            page.notice(in_part(&voice, &gone))
        } else if has_nothing {
            page.notice(invitation(&voice))
        } else if is_asleep {
            page.notice(warning(&voice, has_copies))
        } else {
            page
        })
    }
}

pub(crate) fn overview() -> FunctionDef {
    function::<ListQuery, Page<Row>>(OVERVIEW)
        .kind(Kind::List)
        .access(Level::User, READ)
        .unowned()
        .ui(screen())
        .default_sort(STATE, SortDir::Asc)
        .source(Overview)
}

fn screen() -> List {
    List::new("hosting.backup.overview.title")
        .search([DOMAIN])
        .column(
            Column::new(DOMAIN, ColumnType::Link)
                .to(SITE_COPIES, [(SCOPE_SITE, "$id")])
                .to_if(IS_A_DATABASE, databases::LIST, DATABASE_PARAMS)
                .icon_from("icon")
                .sortable()
                .primary(),
        )
        .column(
            Column::new(STATE, ColumnType::Status)
                .sortable()
                .map([
                    (Standing::Lost.as_str(), Tone::Danger),
                    (Standing::Absent.as_str(), Tone::Warning),
                    (Standing::Failed.as_str(), Tone::Danger),
                    (Standing::Unsent.as_str(), Tone::Warning),
                    (Standing::Waiting.as_str(), Tone::Warning),
                    (Standing::Running.as_str(), Tone::Info),
                    (Standing::Sending.as_str(), Tone::Info),
                    (Standing::Incomplete.as_str(), Tone::Warning),
                    (Standing::First.as_str(), Tone::Neutral),
                    (Standing::Ok.as_str(), Tone::Success),
                    (Standing::Off.as_str(), Tone::Neutral),
                ])
                .filter_options([ATTENTION, Standing::Off.as_str()])
                .pinned(EVERY_STATE),
        )
        .column(Column::new("reason", ColumnType::Text).message())
        .column(
            Column::new(LAST_AT, ColumnType::Datetime)
                .sortable()
                .relative()
                .empty_text(NEVER),
        )
        .column(Column::new("places", ColumnType::Tags))
        .column(Column::new(COPIES, ColumnType::Number).sortable())
        .column(Column::new("size", ColumnType::Bytes))
        .action(
            Action::new("create", ActionRole::New)
                .screen(CREATE)
                .icon("plus"),
        )
        .action(
            Action::new("dates", ActionRole::Button)
                .screen(LIST)
                .icon("calendar"),
        )
        .action(Action::new("refresh", ActionRole::Refresh))
        .action(
            Action::new("copies", ActionRole::Button)
                .screen(SITE_COPIES)
                .params([(SCOPE_SITE, "$id")])
                .icon("archive")
                .row_only()
                .hidden_if(IS_A_DATABASE),
        )
        .action(
            Action::new("copy", ActionRole::Button)
                .screen(CREATE)
                .params([("site", "$id")])
                .icon("plus")
                .row_only()
                .hidden_if(IS_A_DATABASE),
        )
        .action(
            Action::new("databaseCopies", ActionRole::Button)
                .screen(databases::LIST)
                .params(DATABASE_PARAMS)
                .icon("archive")
                .row_only()
                .hidden_if(IS_NO_DATABASE),
        )
        .action(
            Action::new("databaseCopy", ActionRole::Button)
                .function(databases::RUN)
                .params(DATABASE_PARAMS)
                .icon("plus")
                .row_only()
                .hidden_if("!copyable"),
        )
        .row_actions(["copies", "copy", "databaseCopies", "databaseCopy"])
        .invalidate_on([OWN_CHANGES, SITE_CHANGES, COPY_SETTLED])
}

#[cfg(test)]
mod tests {
    use keel_system::backup::api::{CopyFault, CopyState, CopyView, StorageChoice, StorageState};

    use super::*;
    use crate::STATE_ACTIVE;

    const WORKING: &str = "main";
    const SILENT: &str = "second";

    type Sent = (CopyState, bool, &'static str);
    type Shown = (&'static str, bool, Option<&'static str>, Option<Sent>);
    type Case<'a> = (&'a [Shown], Cover, Standing, Option<usize>, usize);

    const fn sent(state: CopyState, has_a_fault: bool, storage: &'static str) -> Shown {
        (
            STATE_ACTIVE,
            true,
            None,
            Some((state, has_a_fault, storage)),
        )
    }

    const LOST: Shown = (STATE_ERROR, true, None, None);
    const MAKING: Shown = (STATE_PENDING, true, None, None);
    const HERE: Shown = (STATE_ACTIVE, true, None, None);
    const REFUSED: Shown = (STATE_ACTIVE, true, Some("refused"), None);
    const QUEUED: Shown = sent(CopyState::Queued, false, WORKING);
    const HELD: Shown = sent(CopyState::Queued, false, SILENT);
    const DELAYED: Shown = sent(CopyState::Queued, true, WORKING);
    const GOING: Shown = sent(CopyState::Sending, true, WORKING);
    const STUCK: Shown = sent(CopyState::Error, true, WORKING);
    const STORED: Shown = sent(CopyState::Stored, true, WORKING);
    const AWAY: Shown = (
        STATE_ACTIVE,
        false,
        None,
        Some((CopyState::Stored, false, WORKING)),
    );
    const NOWHERE: Shown = (STATE_ACTIVE, false, None, None);

    const SENT: Cover = Cover {
        is_copied: true,
        is_sent: true,
    };
    const COPIED: Cover = Cover {
        is_copied: true,
        is_sent: false,
    };
    const NOT_COPIED: Cover = Cover {
        is_copied: false,
        is_sent: false,
    };

    fn storages() -> Vec<StorageChoice> {
        [(WORKING, StorageState::Works), (SILENT, StorageState::Down)]
            .map(|(id, state)| StorageChoice {
                id: id.to_owned(),
                name: id.to_owned(),
                state,
                sealed: true,
            })
            .into()
    }

    fn copy_of(source: &str, (state, has_a_fault, storage): Sent) -> CopyView {
        CopyView {
            id: Id::generate(),
            source_id: source.to_owned(),
            storage_id: storage.to_owned(),
            state,
            error: has_a_fault.then(|| CopyFault {
                key: "refused".to_owned(),
                params: Value::Null,
            }),
            bytes: 1,
            next_at: DateTime::<Utc>::UNIX_EPOCH,
            stored_at: None,
            expires_at: None,
        }
    }

    fn attempts_of(shown: &[(Shown, Option<i64>)]) -> (Vec<Attempt>, Kept) {
        let mut attempts = Vec::new();
        let mut copies = Vec::new();
        for (at, ((state, local, unsent, copy), left_out)) in shown.iter().enumerate() {
            let id = at.to_string();
            if let Some(copy) = copy {
                copies.push(copy_of(&id, *copy));
            }
            attempts.push(Attempt {
                id,
                state: (*state).to_owned(),
                error: None,
                local: *local,
                storage_id: None,
                unsent: unsent.map(str::to_owned),
                bytes: None,
                left_out: *left_out,
                left_out_first: None,
                created_at: DateTime::<Utc>::UNIX_EPOCH,
            });
        }
        let known = known_by_copies(&attempts);
        copies.retain(|copy| known.contains(&copy.source_id));
        (attempts, Kept::among(copies, storages()))
    }

    #[test]
    fn a_site_stands_by_its_last_attempt_then_by_its_newest_backup_then_by_its_rule() {
        let table: [Case<'_>; 24] = [
            (&[], COPIED, Standing::First, None, 0),
            (&[], NOT_COPIED, Standing::Off, None, 0),
            (&[LOST], NOT_COPIED, Standing::Failed, None, 0),
            (&[LOST, STUCK], SENT, Standing::Failed, Some(1), 1),
            (&[HERE, LOST], COPIED, Standing::Ok, Some(0), 1),
            (&[MAKING], COPIED, Standing::Running, None, 0),
            (&[MAKING, LOST, HERE], COPIED, Standing::Running, Some(2), 1),
            (&[MAKING, STUCK], SENT, Standing::Unsent, Some(1), 1),
            (&[MAKING, DELAYED], SENT, Standing::Waiting, Some(1), 1),
            (&[MAKING, QUEUED], SENT, Standing::Running, Some(1), 1),
            (&[REFUSED, STORED], SENT, Standing::Unsent, Some(0), 2),
            (&[REFUSED], COPIED, Standing::Ok, Some(0), 1),
            (&[DELAYED], SENT, Standing::Waiting, Some(0), 1),
            (&[HELD], SENT, Standing::Waiting, Some(0), 1),
            (&[HELD], COPIED, Standing::Ok, Some(0), 1),
            (&[QUEUED], SENT, Standing::Sending, Some(0), 1),
            (&[GOING], SENT, Standing::Sending, Some(0), 1),
            (&[STORED, STUCK], SENT, Standing::Ok, Some(0), 2),
            (&[AWAY, NOWHERE, AWAY], SENT, Standing::Ok, Some(0), 2),
            (&[NOWHERE], SENT, Standing::First, None, 0),
            (&[NOWHERE, HERE], SENT, Standing::Ok, Some(1), 1),
            (&[HERE], SENT, Standing::Ok, Some(0), 1),
            (&[HERE], NOT_COPIED, Standing::Off, Some(0), 1),
            (&[STUCK], NOT_COPIED, Standing::Off, Some(0), 1),
        ];
        for (index, (shown, cover, state, newest, count)) in table.into_iter().enumerate() {
            let shown: Vec<(Shown, Option<i64>)> = shown.iter().map(|one| (*one, None)).collect();
            let (attempts, kept) = attempts_of(&shown);
            let judged = judged(&attempts, &kept, cover);
            let found = judged.newest.map(|seat| seat.attempt.id.clone());
            assert_eq!(
                (judged.state, found, judged.copies),
                (state, newest.map(|at| at.to_string()), count),
                "case {index}"
            );
            let has_a_reason = judged.troubled.is_some();
            assert_eq!(has_a_reason, state.needs_attention(), "case {index}");
            let is_by_hand = state == Standing::Off && count > 0;
            assert_eq!(judged.is_by_hand(), is_by_hand, "case {index}");
        }
    }

    #[test]
    fn an_incomplete_newest_backup_is_told_after_the_errors_and_the_sending() {
        type Lacking<'a> = (&'a [(Shown, Option<i64>)], Cover, Standing);
        let table: [Lacking<'_>; 10] = [
            (&[(HERE, Some(3))], COPIED, Standing::Incomplete),
            (&[(HERE, Some(3))], NOT_COPIED, Standing::Incomplete),
            (&[(STORED, Some(3))], SENT, Standing::Incomplete),
            (&[(HERE, Some(0))], COPIED, Standing::Ok),
            (&[(HERE, None), (HERE, Some(3))], COPIED, Standing::Ok),
            (&[(LOST, None), (HERE, Some(3))], COPIED, Standing::Failed),
            (&[(STUCK, Some(3))], SENT, Standing::Unsent),
            (&[(HELD, Some(3))], SENT, Standing::Waiting),
            (
                &[(MAKING, None), (HERE, Some(3))],
                COPIED,
                Standing::Running,
            ),
            (&[(QUEUED, Some(3))], SENT, Standing::Sending),
        ];
        for (index, (shown, cover, state)) in table.into_iter().enumerate() {
            let (attempts, kept) = attempts_of(shown);
            let judged = judged(&attempts, &kept, cover);
            assert_eq!(judged.state, state, "case {index}");
            let has_a_reason = judged.troubled.is_some();
            assert_eq!(has_a_reason, state.needs_attention(), "case {index}");
        }
    }
}
