use std::collections::{BTreeSet, HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, Set, Statement,
};
use keel::sdk::system::{PeerLink, PeerLinks, Texts};
use keel::sdk::{serde_json, tokio};
use keel::types::Check;

use crate::api::TYPE_HUES;
use crate::bind::BindProvider;
use crate::secondary::{FEATURE, MAX_RECORDS, PullRecords, PulledRecords};
use crate::{primary, sync};

pub(crate) const LIST: &str = "dns.replica.list";
const GET: &str = "dns.replica.get";
const CREATE: &str = "dns.replica.create";
const DELETE: &str = "dns.replica.delete";
pub(crate) const RECORDS: &str = "dns.replica.records";
const RECORDS_TITLE: &str = "dns.replica.records.title";
const SCOPE: &str = "id";
const APEX: &str = "@";
const PRIMARIES: &str = "dns.primary.options";
pub(crate) const SUBJECT: &str = "dns.replica";
pub(crate) const CREATED: &str = "dns.replica.created";
pub(crate) const UPDATED: &str = "dns.replica.updated";
pub(crate) const DELETED: &str = "dns.replica.deleted";
pub(crate) const PENDING: &str = "pending";
pub(crate) const ACTIVE: &str = "active";
pub(crate) const HELD: &str = "held";
pub(crate) const ERROR: &str = "error";
pub(crate) const ERROR_TAKEN: &str = "dns.replica.error.taken";
pub(crate) const ERROR_INSIDE: &str = "dns.replica.error.inside";
pub(crate) const ERROR_REFUSED: &str = "dns.replica.error.refused";
const ERROR_LINKED: &str = "dns.replica.error.linked";
const ERROR_EXISTS: &str = "dns.replica.error.exists";
const ERROR_NAME: &str = "dns.replica.error.name";
const ERROR_RECORDS: &str = "dns.replica.error.records";
const ERROR_PEER: &str = "dns.primary.error.peer";
const NOT_FILTERABLE: &str = "keel.error.list.not_filterable";
const RECORDS_ANSWER: usize = 4 << 20;
const TOTAL_MAX: u64 = 1_000_000;
const NAME_MAX: usize = 255;
const VALUE_MAX: usize = 4096;
const TYPE_MAX: usize = 10;
const SERIAL_MAX: i64 = u32::MAX as i64;
const FILE_PREFIX: &str = "keel-dns-";
const FILE_SUFFIX: &str = ".db";
const LOCK_NAMES: &str = "SELECT count(pg_advisory_xact_lock(k))::bigint AS locked FROM \
     (SELECT DISTINCT hashtextextended('dns_zone:name:' || (hashtextextended(n, 0) & 1023), 0) AS k \
     FROM unnest($1::text[]) AS n ORDER BY k) AS keys";
const ZONES_NAMED: &str = "SELECT name FROM dns_zone WHERE name = ANY($1)";
const SERVED_ELSEWHERE: &str = "SELECT name FROM dns_replica \
     WHERE name = ANY($1) AND primary_id <> $2 AND state <> 'held'";
const WAITING_ELSEWHERE: &str = "SELECT name, created_at, id FROM dns_replica \
     WHERE name = ANY($1) AND primary_id <> $2 AND state = 'held'";
const SERVED_NAMED: &str = "SELECT 1 FROM dns_replica WHERE name = $1 AND state <> 'held' LIMIT 1";

pub(crate) mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_replica")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub primary_id: String,
        pub name: String,
        pub serial: Option<i64>,
        pub loaded: Option<i64>,
        pub behind_since: Option<DateTimeUtc>,
        pub state: String,
        pub error: Option<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Free,
    Taken,
    Inside,
}

impl Verdict {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Free => PENDING,
            Self::Taken | Self::Inside => HELD,
        }
    }

    pub(crate) fn error(self) -> Option<String> {
        match self {
            Self::Free => None,
            Self::Taken => Some(ERROR_TAKEN.to_owned()),
            Self::Inside => Some(ERROR_INSIDE.to_owned()),
        }
    }
}

pub(crate) struct Claim<'a> {
    pub(crate) name: &'a str,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) id: &'a str,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Replica",
    rename_all = "camelCase"
)]
pub(crate) struct Replica {
    id: String,
    primary: String,
    label: Option<String>,
    name: String,
    serial: Option<i64>,
    loaded: Option<i64>,
    state: String,
    error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ReplicaCreate {
    #[schemars(extend("x-keel" = json!({ "options": PRIMARIES }), "x-ui" = json!({ "control": "select" })))]
    primary: Id,
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ReplicaRecord")]
pub(crate) struct ReplicaRecord {
    host: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
    ttl: u32,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Asked<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<&'a str>,
    behind: &'a [String],
    records: &'a PullRecords,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Answered {
    #[serde(default)]
    records: Option<Value>,
}

pub(crate) struct Taken {
    serial: Option<i64>,
    page: Page<ReplicaRecord>,
}

pub(crate) enum Outcome {
    Shown(Taken),
    Manual,
    Old,
    Failed(KeelError),
}

struct Received;

#[async_trait]
impl ListSource for Received {
    type Row = ReplicaRecord;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<ReplicaRecord>> {
        let query = call.params();
        if let Some(filter) = query.filters.first() {
            return Err(KeelError::validation(NOT_FILTERABLE)
                .field("filters[0].key")
                .param("field", filter.key.clone()));
        }
        let row = scoped(call).await?;
        let source = primary::row::Entity::find_by_id(row.primary_id.as_str())
            .one(call.db())
            .await?
            .ok_or_else(|| stored(&row.id))?;
        let asked = PullRecords {
            zone: row.name.clone(),
            page: query.page,
            page_size: query.page_size.min(MAX_RECORDS),
        };
        let outcome = outcome(call, &source, &asked).await?;
        let texts = call.require::<dyn Texts>()?;
        Ok(answered(
            outcome,
            &row,
            &primary::shown_name(&source),
            texts.as_ref(),
            &call.principal().lang,
            call.tz(),
        ))
    }
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Replica;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Replica>> {
        let page = fetch_page(row::Entity::find(), call, spec).await?;
        let labels = primary::labels(call.db()).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| shown(row, &labels, texts.as_ref(), lang))
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Replica>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(List::new("dns.replica.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("label", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (PENDING, Tone::Neutral),
                        (ACTIVE, Tone::Success),
                        (HELD, Tone::Warning),
                        (ERROR, Tone::Danger),
                    ])
                    .filter_options([PENDING, ACTIVE, HELD, ERROR]),
            )
            .column(Column::new("serial", ColumnType::Text))
            .column(Column::new("loaded", ColumnType::Text))
            .column(Column::new("error", ColumnType::Text).message())
            .column(Column::new("updatedAt", ColumnType::Datetime).sortable())
            .empty("dns.replica.empty", None)
            .invalidate_on(["dns.replica.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Replica>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = row::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let labels = primary::labels(call.db()).await?;
            let texts = call.require::<dyn Texts>()?;
            Ok(shown(row, &labels, texts.as_ref(), &call.principal().lang))
        })
}

pub(crate) fn records() -> FunctionDef {
    function::<ListQuery, Page<ReplicaRecord>>(RECORDS)
        .kind(Kind::List)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(List::new(RECORDS_TITLE)
            .column(Column::new("host", ColumnType::Text).primary())
            .column(Column::new("type", ColumnType::Tag).hues(TYPE_HUES))
            .column(Column::new("value", ColumnType::Text))
            .column(Column::new("ttl", ColumnType::Number)))
        .source(Received)
}

async fn scoped(call: &Call<ListQuery>) -> Result<row::Model> {
    let id = call
        .params()
        .scope
        .get(SCOPE)
        .and_then(Value::as_str)
        .and_then(|id| id.parse::<Id>().ok())
        .ok_or_else(not_found)?;
    let row = row::Entity::find_by_id(id.to_string())
        .one(call.db())
        .await?
        .ok_or_else(not_found)?;
    if !is_name(&row.name) {
        return Err(stored(&row.id));
    }
    Ok(row)
}

async fn outcome(
    call: &Call<ListQuery>,
    source: &primary::row::Model,
    asked: &PullRecords,
) -> Result<Outcome> {
    let Some(peer) = source.peer_id.as_deref() else {
        return Ok(Outcome::Manual);
    };
    let peer: Id = peer.parse().map_err(|_| primary::stored(&source.id))?;
    let link = match call.require::<dyn PeerLinks>() {
        Ok(links) => links.link(peer, call.db()).await?,
        Err(_) => None,
    };
    let Some(link) = link else {
        return Ok(Outcome::Failed(
            KeelError::conflict(ERROR_PEER).param("peer", peer.to_string()),
        ));
    };
    let now = call.require::<dyn Clock>()?.now();
    let behind = sync::behind(call.db(), &source.id, now).await?;
    Ok(fetched(&link, source.digest.as_deref(), &behind, asked).await)
}

async fn fetched(
    link: &PeerLink,
    digest: Option<&str>,
    behind: &[String],
    asked: &PullRecords,
) -> Outcome {
    let client = match sync::client_within(link, RECORDS_ANSWER) {
        Ok(client) => client,
        Err(error) => return Outcome::Failed(error),
    };
    let params = Asked {
        digest,
        behind,
        records: asked,
    };
    let called = tokio::time::timeout(
        sync::TIMEOUT,
        client.call::<Answered>(sync::PULL, params).send(),
    )
    .await;
    match called {
        Err(_) => Outcome::Failed(sync::unreachable(client.base(), sync::TIMED_OUT)),
        Ok(Err(error)) => Outcome::Failed(sync::mapped(client.base(), error)),
        Ok(Ok(answer)) => match answer.data.records {
            None => Outcome::Old,
            Some(records) => match taken(records, asked) {
                Ok(taken) => Outcome::Shown(taken),
                Err(error) => Outcome::Failed(error),
            },
        },
    }
}

fn taken(records: Value, asked: &PullRecords) -> Result<Taken> {
    let records: PulledRecords =
        serde_json::from_value(records).map_err(|_| out_of_contract("records"))?;
    if records.zone != asked.zone {
        return Err(out_of_contract("records.zone"));
    }
    if records
        .serial
        .is_some_and(|serial| !(0..=SERIAL_MAX).contains(&serial))
    {
        return Err(out_of_contract("records.serial"));
    }
    if records.total > TOTAL_MAX {
        return Err(out_of_contract("records.total"));
    }
    let size = records.data.len();
    if size > asked.page_size as usize || size as u64 > records.total {
        return Err(out_of_contract("records.data"));
    }
    let mut data = Vec::with_capacity(size);
    for (index, record) in records.data.into_iter().enumerate() {
        let refused = |field: &str| out_of_contract(&format!("records.data[{index}].{field}"));
        if !is_text(&record.name, NAME_MAX) {
            return Err(refused("name"));
        }
        if !is_type(&record.kind) {
            return Err(refused("type"));
        }
        if !is_text(&record.value, VALUE_MAX) {
            return Err(refused("value"));
        }
        let ttl = u32::try_from(record.ttl).map_err(|_| refused("ttl"))?;
        data.push(ReplicaRecord {
            host: shown_host(&record.name, &asked.zone),
            value: shown_value(&record.kind, &record.value),
            kind: record.kind,
            ttl,
        });
    }
    Ok(Taken {
        serial: records.serial,
        page: Page::new(data, records.total),
    })
}

fn answered(
    outcome: Outcome,
    row: &row::Model,
    panel: &str,
    texts: &dyn Texts,
    lang: &str,
    tz: Tz,
) -> Page<ReplicaRecord> {
    let heading = page::heading(texts, lang, &row.name);
    let notes = page::notes(texts, lang, tz, &page::facts(row, panel, &outcome));
    let shown = match outcome {
        Outcome::Shown(taken) => taken.page,
        Outcome::Manual | Outcome::Old | Outcome::Failed(_) => Page::new(Vec::new(), 0),
    };
    shown.heading(heading).notes(notes)
}

fn shown_host(name: &str, zone: &str) -> String {
    if name == APEX {
        zone.to_owned()
    } else {
        name.to_owned()
    }
}

fn without_dot(name: &str) -> &str {
    match name.strip_suffix('.') {
        Some(stripped) if !stripped.is_empty() => stripped,
        _ => name,
    }
}

fn shown_value(kind: &str, value: &str) -> String {
    match kind {
        "NS" | "CNAME" | "MX" | "SRV" | "PTR" => match value.rsplit_once(' ') {
            Some((head, target)) => format!("{head} {}", without_dot(target)),
            None => without_dot(value).to_owned(),
        },
        "SOA" => {
            let mut parts = value.splitn(3, ' ');
            let mname = parts.next().unwrap_or_default();
            let Some(rname) = parts.next() else {
                return value.to_owned();
            };
            let numbers = parts.next().unwrap_or_default();
            format!("{} {} {numbers}", without_dot(mname), without_dot(rname))
                .trim_end()
                .to_owned()
        }
        _ => value.to_owned(),
    }
}

fn is_text(text: &str, limit: usize) -> bool {
    text.len() <= limit && text.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn is_type(kind: &str) -> bool {
    let mut bytes = kind.bytes();
    kind.len() <= TYPE_MAX
        && bytes.next().is_some_and(|first| first.is_ascii_uppercase())
        && bytes.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

fn out_of_contract(field: &str) -> KeelError {
    KeelError::peer(ERROR_RECORDS).param("field", field)
}

mod page {
    use keel::prelude::*;
    use keel::sdk::chrono::{DateTime, Utc};
    use keel::sdk::chrono_tz::Tz;
    use keel::sdk::system::Texts;

    use super::{Outcome, row};
    use crate::{primary, soa};

    const HEADING: &str = "dns.replica.records.heading";
    const FROM: &str = "dns.replica.records.from";
    const SERIAL_PRIMARY: &str = "dns.replica.records.serial_primary";
    const SERIAL_CURRENT: &str = "dns.replica.records.serial_current";
    const SERIAL_BEHIND: &str = "dns.replica.records.serial_behind";
    const SERIAL_NONE: &str = "dns.replica.records.serial_none";
    const CHANGED: &str = "dns.replica.records.changed";
    const MANUAL: &str = "dns.replica.records.manual";
    const OLD: &str = "dns.replica.records.old";
    const FAILED: &str = "dns.replica.records.failed";
    const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

    pub(super) enum Seen<'a> {
        Shown,
        Manual,
        Old,
        Failed(&'a KeelError),
    }

    pub(super) struct Facts<'a> {
        pub(super) panel: &'a str,
        pub(super) primary: Option<i64>,
        pub(super) loaded: Option<i64>,
        pub(super) changed: DateTime<Utc>,
        pub(super) seen: Seen<'a>,
    }

    pub(super) fn facts<'a>(
        row: &'a row::Model,
        panel: &'a str,
        outcome: &'a Outcome,
    ) -> Facts<'a> {
        let (seen, primary) = match outcome {
            Outcome::Shown(taken) => (Seen::Shown, taken.serial),
            Outcome::Manual => (Seen::Manual, row.serial),
            Outcome::Old => (Seen::Old, row.serial),
            Outcome::Failed(error) => (Seen::Failed(error), row.serial),
        };
        Facts {
            panel,
            primary,
            loaded: row.loaded,
            changed: row.updated_at,
            seen,
        }
    }

    pub(super) fn heading(texts: &dyn Texts, lang: &str, zone: &str) -> String {
        texts
            .text(lang, HEADING, &json!({ "zone": zone }))
            .unwrap_or_else(|| HEADING.to_owned())
    }

    pub(super) fn notes(texts: &dyn Texts, lang: &str, tz: Tz, facts: &Facts<'_>) -> Vec<String> {
        let text = |key: &str, params: Value| {
            texts
                .text(lang, key, &params)
                .unwrap_or_else(|| key.to_owned())
        };
        let panel = facts.panel;
        let mut notes = vec![text(FROM, json!({ "panel": panel }))];
        match facts.seen {
            Seen::Shown => {}
            Seen::Manual => notes.push(text(MANUAL, json!({ "panel": panel }))),
            Seen::Old => notes.push(text(OLD, json!({ "panel": panel }))),
            Seen::Failed(error) => {
                let reason = primary::error_text(
                    texts,
                    lang,
                    error.key().to_owned(),
                    Value::Object(error.params().clone()),
                );
                notes.push(text(FAILED, json!({ "panel": panel, "reason": reason })));
            }
        }
        if let Some(serial) = facts.primary {
            notes.push(text(SERIAL_PRIMARY, json!({ "serial": serial })));
        }
        notes.push(match facts.loaded {
            None => text(SERIAL_NONE, json!({})),
            Some(loaded) => {
                let behind = soa::behind(
                    u32::try_from(loaded).ok(),
                    facts.primary.and_then(|serial| u32::try_from(serial).ok()),
                );
                let key = if behind {
                    SERIAL_BEHIND
                } else {
                    SERIAL_CURRENT
                };
                text(key, json!({ "serial": loaded }))
            }
        });
        let changed = facts.changed.with_timezone(&tz).format(TIME_FORMAT);
        notes.push(text(CHANGED, json!({ "time": changed.to_string() })));
        notes
    }
}

pub(crate) fn create(bind: Arc<BindProvider>) -> FunctionDef {
    function::<ReplicaCreate, Replica>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.replica.create.title").page("main", ["primary", "name"]))
        .handler(move |call: Call<ReplicaCreate>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let source = primary::locked(tx, &params.primary.to_string())
                    .await?
                    .ok_or_else(|| {
                        KeelError::validation("keel.error.not_found")
                            .field("primary")
                            .param("primary", params.primary.to_string())
                    })?;
                if source.peer_id.is_some() {
                    return Err(KeelError::conflict(ERROR_LINKED).param("primary", source.id));
                }
                let name = params.name.to_ascii_lowercase();
                if !is_name(&name) {
                    return Err(KeelError::validation(ERROR_NAME)
                        .field("name")
                        .param("name", name));
                }
                lock_names(tx, std::slice::from_ref(&name)).await?;
                let mine = row::Entity::find()
                    .filter(row::Column::PrimaryId.eq(source.id.as_str()))
                    .filter(row::Column::Name.eq(name.as_str()))
                    .one(tx)
                    .await?;
                if mine.is_some() {
                    return Err(KeelError::conflict(ERROR_EXISTS)
                        .field("name")
                        .param("name", name));
                }
                let now = call.require::<dyn Clock>()?.now();
                let id = Id::generate().to_string();
                let claim = Claim {
                    name: &name,
                    created_at: now,
                    id: &id,
                };
                let verdict = judge(tx, &source.id, &[claim]).await?[0];
                if verdict != Verdict::Free {
                    let key = verdict.error().unwrap_or_default();
                    return Err(KeelError::conflict(key).field("name").param("name", name));
                }
                let row = row::ActiveModel {
                    id: Set(id),
                    primary_id: Set(source.id.clone()),
                    name: Set(name),
                    serial: Set(None),
                    loaded: Set(None),
                    behind_since: Set(None),
                    state: Set(PENDING.to_owned()),
                    error: Set(None),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(tx)
                .await?;
                announce(&call, CREATED, &row)?;
                call.after_commit(move |ctx| async move {
                    bind.settle_replicas_after(&ctx, now, &[]).await
                });
                let name = primary::shown_name(&source);
                let labels = HashMap::from([(source.id, name)]);
                let texts = call.require::<dyn Texts>()?;
                Ok(shown(row, &labels, texts.as_ref(), &call.principal().lang))
            }
        })
}

pub(crate) fn delete(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("ids")
        .unowned()
        .handler(move |call: Call<Batch>| {
            let bind = Arc::clone(&bind);
            async move {
                let tx = call.tx()?;
                let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
                let rows = row::Entity::find()
                    .filter(row::Column::Id.is_in(ids.clone()))
                    .order_by_asc(row::Column::Name)
                    .all(tx)
                    .await?;
                let owners: Vec<String> = rows.iter().map(|row| row.primary_id.clone()).collect();
                let linked = primary::linked_among(tx, &owners).await?;
                if let Some(row) = rows.iter().find(|row| linked.contains(&row.primary_id)) {
                    return Err(KeelError::conflict(ERROR_LINKED)
                        .param("primary", row.primary_id.as_str())
                        .param("name", row.name.as_str()));
                }
                let deleted = row::Entity::delete_many()
                    .filter(row::Column::Id.is_in(ids))
                    .exec(tx)
                    .await?
                    .rows_affected;
                for row in &rows {
                    announce(&call, DELETED, row)?;
                }
                if deleted > 0 {
                    let now = call.require::<dyn Clock>()?.now();
                    call.after_commit(move |ctx| async move {
                        bind.settle_replicas_after(&ctx, now, &[]).await
                    });
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) async fn lock_names<C: ConnectionTrait>(tx: &C, names: &[String]) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let mut locked: BTreeSet<String> = names.iter().cloned().collect();
    for name in names {
        locked.extend(parents(name));
    }
    let locked: Vec<String> = locked.into_iter().collect();
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        LOCK_NAMES,
        [locked.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn judge<C: ConnectionTrait>(
    db: &C,
    primary: &str,
    claims: &[Claim<'_>],
) -> Result<Vec<Verdict>> {
    if claims.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = claims.iter().map(|claim| claim.name.to_owned()).collect();
    let mut asked: BTreeSet<String> = names.iter().cloned().collect();
    for name in &names {
        asked.extend(parents(name));
    }
    let asked: Vec<String> = asked.into_iter().collect();
    let zones = column(db, ZONES_NAMED, vec![asked.clone().into()]).await?;
    let served = column(
        db,
        SERVED_ELSEWHERE,
        vec![asked.into(), primary.to_owned().into()],
    )
    .await?;
    let mut waiting: HashMap<String, Vec<(DateTime<Utc>, String)>> = HashMap::new();
    for found in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            WAITING_ELSEWHERE,
            [names.into(), primary.to_owned().into()],
        ))
        .await?
    {
        let name: String = found.try_get("", "name")?;
        let created_at: DateTime<Utc> = found.try_get("", "created_at")?;
        let id: String = found.try_get("", "id")?;
        waiting.entry(name).or_default().push((created_at, id));
    }
    Ok(claims
        .iter()
        .map(|claim| {
            let earlier = waiting.get(claim.name).is_some_and(|others| {
                others
                    .iter()
                    .any(|(at, id)| (*at, id.as_str()) < (claim.created_at, claim.id))
            });
            if zones.contains(claim.name) || served.contains(claim.name) || earlier {
                Verdict::Taken
            } else if parents(claim.name)
                .iter()
                .any(|parent| zones.contains(parent) || served.contains(parent))
            {
                Verdict::Inside
            } else {
                Verdict::Free
            }
        })
        .collect())
}

pub(crate) async fn serves<C: ConnectionTrait>(db: &C, name: &str) -> Result<bool> {
    Ok(db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            SERVED_NAMED,
            [name.into()],
        ))
        .await?
        .is_some())
}

pub(crate) fn announce<P>(call: &Call<P>, kind: &str, row: &row::Model) -> Result<()> {
    let id: Id = row.id.parse().map_err(|_| stored(&row.id))?;
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id,
            account_id: None,
        },
        &json!({
            "id": row.id,
            "primary": row.primary_id,
            "name": row.name,
            "state": row.state,
            "serial": row.serial,
        }),
    )
}

pub(crate) fn file_of(id: &str) -> String {
    format!("{FILE_PREFIX}{}{FILE_SUFFIX}", id.to_ascii_lowercase())
}

pub(crate) fn is_name(name: &str) -> bool {
    Check::Domain.matches(name)
        && !name.ends_with('.')
        && !name.bytes().any(|byte| byte.is_ascii_uppercase())
}

pub(crate) fn parents(name: &str) -> Vec<String> {
    name.match_indices('.')
        .map(|(at, _)| name[at + 1..].to_owned())
        .collect()
}

pub(crate) fn stored(id: &str) -> KeelError {
    KeelError::internal("dns.replica.error.stored").param("id", id)
}

async fn column<C: ConnectionTrait>(
    db: &C,
    sql: &str,
    values: Vec<keel::sdk::sea_orm::Value>,
) -> Result<HashSet<String>> {
    let mut found = HashSet::new();
    for row in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?
    {
        found.insert(row.try_get::<String>("", "name")?);
    }
    Ok(found)
}

fn shown(
    row: row::Model,
    labels: &HashMap<String, String>,
    texts: &dyn Texts,
    lang: &str,
) -> Replica {
    Replica {
        label: labels.get(&row.primary_id).cloned(),
        id: row.id,
        primary: row.primary_id,
        name: row.name,
        serial: row.serial,
        loaded: row.loaded,
        state: row.state,
        error: row
            .error
            .map(|error| primary::error_text(texts, lang, error, json!({}))),
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use keel::sdk::chrono::TimeZone;
    use keel::sdk::chrono_tz::Tz;

    use super::page::{facts, heading, notes};
    use super::*;

    struct Dictionary(Value);

    impl Texts for Dictionary {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            let mut node = &self.0;
            for part in key.split('.') {
                node = node.get(part)?;
            }
            let mut text = node.as_str()?.to_owned();
            for (name, value) in params.as_object().into_iter().flatten() {
                let value = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                text = text.replace(&format!("{{{name}}}"), &value);
            }
            Some(text)
        }
    }

    fn english() -> Dictionary {
        Dictionary(serde_json::from_str(include_str!("../i18n/en.json")).expect("the dictionary"))
    }

    fn asked() -> PullRecords {
        PullRecords {
            zone: "a.org".to_owned(),
            page: 2,
            page_size: 2,
        }
    }

    fn answer(data: Value) -> Value {
        json!({ "zone": "a.org", "serial": 2_026_122_401, "total": 4, "data": data })
    }

    fn record(name: &str, kind: &str, value: &str, ttl: Value) -> Value {
        json!({ "name": name, "type": kind, "value": value, "ttl": ttl })
    }

    #[test]
    fn records_out_of_contract_refuse_the_page() {
        let widest = record(
            &"n".repeat(NAME_MAX),
            "ABCDEFGHIJ",
            &"v".repeat(VALUE_MAX),
            json!(u32::MAX),
        );
        let fits = answer(json!([widest, record("www", "A", "192.0.2.1", json!(300))]));
        let taken = taken(fits, &asked()).expect("a page at every limit");
        assert_eq!(taken.serial, Some(2_026_122_401));
        assert_eq!(taken.page.total, 4);
        assert_eq!(taken.page.data.len(), 2);
        assert_eq!(taken.page.data[1].ttl, 300);
        let mut edge = answer(json!([]));
        edge["serial"] = json!(u32::MAX);
        edge["total"] = json!(TOTAL_MAX);
        assert!(super::taken(edge, &asked()).is_ok());
        let mut pending = answer(json!([]));
        pending["serial"] = Value::Null;
        let pending = super::taken(pending, &asked()).expect("a page of a pending zone");
        assert_eq!(pending.serial, None);

        let one = |name: &str, kind: &str, value: &str, ttl: Value| {
            answer(json!([record(name, kind, value, ttl)]))
        };
        let with = |field: &str, value: Value| {
            let mut changed = answer(json!([]));
            changed[field] = value;
            changed
        };
        let mut missing = answer(json!([]));
        missing.as_object_mut().map(|object| object.remove("data"));
        for (records, field) in [
            (json!("a page"), "records"),
            (missing, "records"),
            (one("www", "A", "192.0.2.1", json!("300")), "records"),
            (one("www", "A", "192.0.2.1", json!(1.5)), "records"),
            (with("zone", json!("b.org")), "records.zone"),
            (with("serial", json!(-1)), "records.serial"),
            (
                with("serial", json!(u64::from(u32::MAX) + 1)),
                "records.serial",
            ),
            (with("total", json!(TOTAL_MAX + 1)), "records.total"),
            (
                answer(json!([
                    record("a", "A", "192.0.2.1", json!(1)),
                    record("b", "A", "192.0.2.1", json!(1)),
                    record("c", "A", "192.0.2.1", json!(1)),
                ])),
                "records.data",
            ),
            (
                {
                    let mut over = answer(json!([record("a", "A", "192.0.2.1", json!(1))]));
                    over["total"] = json!(0);
                    over
                },
                "records.data",
            ),
            (
                one(&"n".repeat(NAME_MAX + 1), "A", "192.0.2.1", json!(1)),
                "records.data[0].name",
            ),
            (
                one("w\u{7}w", "A", "192.0.2.1", json!(1)),
                "records.data[0].name",
            ),
            (
                one("w\u{202e}w", "A", "192.0.2.1", json!(1)),
                "records.data[0].name",
            ),
            (
                one("w\u{2028}w", "A", "192.0.2.1", json!(1)),
                "records.data[0].name",
            ),
            (
                one("\u{feff}www", "A", "192.0.2.1", json!(1)),
                "records.data[0].name",
            ),
            (
                one("www", "TXT", "\"a\u{202e}b\"", json!(1)),
                "records.data[0].value",
            ),
            (
                one("www", "TXT", "\"a\u{2028}b\"", json!(1)),
                "records.data[0].value",
            ),
            (
                one("www", "TXT", "\u{feff}\"ab\"", json!(1)),
                "records.data[0].value",
            ),
            (
                one("www", "a", "192.0.2.1", json!(1)),
                "records.data[0].type",
            ),
            (
                one("www", "", "192.0.2.1", json!(1)),
                "records.data[0].type",
            ),
            (
                one("www", "1A", "192.0.2.1", json!(1)),
                "records.data[0].type",
            ),
            (
                one("www", "A-B", "192.0.2.1", json!(1)),
                "records.data[0].type",
            ),
            (
                one("www", "ABCDEFGHIJK", "192.0.2.1", json!(1)),
                "records.data[0].type",
            ),
            (
                one("www", "TXT", &"v".repeat(VALUE_MAX + 1), json!(1)),
                "records.data[0].value",
            ),
            (
                one("www", "TXT", "\"a\"\n\"b\"", json!(1)),
                "records.data[0].value",
            ),
            (
                one("www", "A", "192.0.2.1", json!(-1)),
                "records.data[0].ttl",
            ),
            (
                one("www", "A", "192.0.2.1", json!(u64::from(u32::MAX) + 1)),
                "records.data[0].ttl",
            ),
        ] {
            let error = match super::taken(records, &asked()) {
                Ok(_) => panic!("{field}: the page was taken"),
                Err(error) => error,
            };
            assert_eq!(error.key(), ERROR_RECORDS, "{field}");
            assert_eq!(error.params()["field"], json!(field));
        }
    }

    #[test]
    fn the_notes_say_where_the_zone_comes_from_its_serials_and_why_no_record_shows() {
        let texts = english();
        let tz: Tz = "Europe/Moscow".parse().expect("a zone");
        let row = |serial: Option<i64>, loaded: Option<i64>| row::Model {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9R1".to_owned(),
            primary_id: "01J9Q3W6B1R8N5X2K4T7M0V9P1".to_owned(),
            name: "webhooks.live".to_owned(),
            serial,
            loaded,
            behind_since: None,
            state: ACTIVE.to_owned(),
            error: None,
            created_at: Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap(),
            updated_at: Utc.with_ymd_and_hms(2026, 12, 24, 0, 16, 0).unwrap(),
        };
        let panel = "keel-panel.globalart.hu";
        let from = format!(
            "This zone comes from {panel}. Change its records there: they arrive here by themselves."
        );
        let changed = "Last change: 2026-12-24 03:16".to_owned();
        let shown = |serial: Option<i64>| {
            Outcome::Shown(Taken {
                serial,
                page: Page::new(Vec::new(), 0),
            })
        };
        let said = |row: &row::Model, outcome: &Outcome| {
            notes(&texts, "en", tz, &facts(row, panel, outcome))
        };

        let current = row(Some(2_026_122_400), Some(2_026_122_401));
        assert_eq!(
            said(&current, &shown(Some(2_026_122_401))),
            [
                from.clone(),
                "Serial on the primary: 2026122401".to_owned(),
                "Serial here: 2026122401, up to date".to_owned(),
                changed.clone(),
            ]
        );
        assert_eq!(
            said(&current, &shown(None)),
            [
                from.clone(),
                "Serial here: 2026122401, up to date".to_owned(),
                changed.clone(),
            ]
        );
        let behind = row(Some(2_026_122_402), Some(2_026_122_401));
        assert_eq!(
            said(&behind, &shown(Some(2_026_122_402)))[2],
            "Serial here: 2026122401, behind"
        );
        assert_eq!(
            said(&row(Some(7), None), &shown(Some(7)))[2],
            "Serial here: not loaded"
        );
        assert_eq!(
            said(&row(None, Some(9)), &Outcome::Manual),
            [
                from.clone(),
                format!("{panel} is not a Keel server, so its records are not shown here."),
                "Serial here: 9, up to date".to_owned(),
                changed.clone(),
            ]
        );
        assert_eq!(
            said(&behind, &Outcome::Old)[1..3],
            [
                format!("{panel} runs an older Keel; update it to see the records here."),
                "Serial on the primary: 2026122402".to_owned(),
            ]
        );
        let failed = Outcome::Failed(sync::unreachable(
            "https://keel-panel.globalart.hu",
            "connection refused",
        ));
        assert_eq!(
            said(&behind, &failed)[1..3],
            [
                format!(
                    "{panel} did not answer: The primary server https://keel-panel.globalart.hu could not be reached: connection refused"
                ),
                "Serial on the primary: 2026122402".to_owned(),
            ]
        );
        assert_eq!(
            heading(&texts, "en", "webhooks.live"),
            "DNS records: webhooks.live"
        );
    }

    #[test]
    fn the_rows_of_a_received_zone_show_the_zone_for_the_apex_and_names_without_the_final_dot() {
        assert_eq!(shown_host("@", "webhooks.live"), "webhooks.live");
        assert_eq!(shown_host("www", "webhooks.live"), "www");
        for (kind, value, shown) in [
            ("NS", "ns1.example.net.", "ns1.example.net"),
            ("CNAME", "docs.example.org.", "docs.example.org"),
            ("MX", "10 mail.example.org.", "10 mail.example.org"),
            (
                "SRV",
                "10 5 5060 sip.example.org.",
                "10 5 5060 sip.example.org",
            ),
            ("PTR", "host.example.org.", "host.example.org"),
            ("SRV", "0 0 0 .", "0 0 0 ."),
            ("CNAME", ".", "."),
            ("A", "192.0.2.1", "192.0.2.1"),
            ("TXT", "\"v=spf1 -all.\"", "\"v=spf1 -all.\""),
            (
                "SOA",
                "ns1.example.net. tech.example.net. 2026122401 7200 3600 604800 3600",
                "ns1.example.net tech.example.net 2026122401 7200 3600 604800 3600",
            ),
            ("SOA", ". . 1 2 3 4 5", ". . 1 2 3 4 5"),
        ] {
            assert_eq!(shown_value(kind, value), shown, "{kind} {value}");
        }
    }

    #[test]
    fn a_replica_name_is_a_lower_case_domain_and_its_file_is_named_after_its_id() {
        assert!(is_name("a.example.org"));
        for refused in [
            "A.example.org",
            "a.example.org.",
            "a..org",
            "a org",
            "a\"b.org",
            "",
        ] {
            assert!(!is_name(refused), "{refused:?}");
        }
        assert_eq!(parents("x.a.org"), ["a.org", "org"]);
        assert_eq!(
            file_of("01J9Q3W6B1R8N5X2K4T7M0V9Z3"),
            "keel-dns-01j9q3w6b1r8n5x2k4t7m0v9z3.db"
        );
    }
}
