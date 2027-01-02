use std::collections::BTreeSet;
use std::str::FromStr;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, Order, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Set,
};
use keel::sdk::system::Texts;
use keel_dns_zones::api::{TYPE_HUES, ZoneHeads, ZoneRef, Zones};

use crate::value::{Entry, RecordType, VALUE_MAX, alone};
use crate::{LIMIT, record};

const READ: &str = "dns.zone.read";
const MANAGE: &str = "dns.zone.manage";
const SUBJECT: &str = "dns.record";
pub(crate) const UPDATED: &str = "dns.record.updated";
pub(crate) const DELETED: &str = "dns.record.deleted";
const PARENT: &str = "zone_id";
const ZONES: &str = "dns.zone.options";
const ADDRESSES: &str = "host.address.options";
const ADDRESSES6: &str = "host.address.options6";
const ZONE_PARAM: &str = "zone";
const ZONE_CONTEXT: &str = "$screen.params.zone";
const ZONE_FROM_LIST: &str = "$screen.params.zone_id";
const DEFAULT_TTL: u32 = 3_600;
const NAMESERVERS_SCOPE: &str = "nameservers";
const NAMESERVERS_ON: &str = "1";
const HEADING: &str = "dns.record.list.heading";
const ORIGIN_SETTINGS: &str = "dns.record.origin_settings";
const DETAILS_PRIORITY: &str = "dns.record.details.priority";
const DETAILS_SERVICE: &str = "dns.record.details.service";
const APEX: &str = "@";
const OWNER: &str = r"^(@|\*|(\*\.)?[A-Za-z0-9_]([A-Za-z0-9_-]{0,61}[A-Za-z0-9_])?(\.[A-Za-z0-9_]([A-Za-z0-9_-]{0,61}[A-Za-z0-9_])?)*)$";

fn ttl() -> u32 {
    DEFAULT_TTL
}

fn value_attrs() -> Value {
    let cases: keel::sdk::serde_json::Map<String, Value> = RecordType::ALL
        .iter()
        .filter_map(|kind| Some((kind.as_str().to_owned(), json!(kind.form_check()?.as_str()))))
        .collect();
    json!({
        "checkBy": { "field": "type", "cases": cases },
        "optionsBy": { "field": "type", "cases": {
            (RecordType::A.as_str()): ADDRESSES,
            (RecordType::Aaaa.as_str()): ADDRESSES6
        } }
    })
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
struct RecordCreate {
    #[schemars(extend("x-keel" = json!({ "options": ZONES }), "x-ui" = json!({ "control": "select" })))]
    zone: Id,
    #[serde(rename = "type")]
    kind: RecordType,
    #[schemars(length(min = 1, max = 253), pattern(OWNER))]
    name: String,
    #[schemars(
        length(min = 1, max = VALUE_MAX),
        extend("x-keel" = value_attrs())
    )]
    value: String,
    #[serde(default = "ttl")]
    #[schemars(range(min = 60, max = 604_800))]
    ttl: u32,
    #[schemars(extend("x-ui" = json!({ "unlimited": false }), "default" = json!(10)))]
    priority: Option<u16>,
    #[schemars(extend("x-ui" = json!({ "unlimited": false }), "default" = json!(0)))]
    weight: Option<u16>,
    #[schemars(extend("x-ui" = json!({ "unlimited": false })))]
    port: Option<u16>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct RecordEdit {
    id: Id,
    #[serde(rename = "type")]
    kind: RecordType,
    #[schemars(length(min = 1, max = 253), pattern(OWNER))]
    name: String,
    #[schemars(
        length(min = 1, max = VALUE_MAX),
        extend("x-keel" = value_attrs())
    )]
    value: String,
    #[schemars(range(min = 60, max = 604_800))]
    ttl: u32,
    #[schemars(extend("x-ui" = json!({ "unlimited": false })))]
    priority: Option<u16>,
    #[schemars(extend("x-ui" = json!({ "unlimited": false })))]
    weight: Option<u16>,
    #[schemars(extend("x-ui" = json!({ "unlimited": false })))]
    port: Option<u16>,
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

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "RecordEntry",
    rename_all = "camelCase"
)]
struct RecordEntry {
    #[serde(flatten)]
    record: record::Model,
    fixed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<String>,
}

struct Records;

fn says(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

fn details(texts: &dyn Texts, lang: &str, record: &record::Model) -> Option<String> {
    let (key, params) = if record.kind == RecordType::Mx.as_str() {
        (DETAILS_PRIORITY, json!({ "priority": record.priority? }))
    } else if record.kind == RecordType::Srv.as_str() {
        (
            DETAILS_SERVICE,
            json!({
                "priority": record.priority?,
                "weight": record.weight?,
                "port": record.port?,
            }),
        )
    } else {
        return None;
    };
    Some(says(texts, lang, key, params))
}

#[async_trait]
impl ListSource for Records {
    type Row = RecordEntry;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<RecordEntry>> {
        let params = call.params();
        let mut select = call.account_scope().apply(record::Entity::find());
        let mut zone = None;
        if let Some(value) = params.scope.get(PARENT) {
            let id = value.as_str().ok_or_else(|| {
                KeelError::validation("dns.record.error.parent").field(format!("scope.{PARENT}"))
            })?;
            select = select.filter(record::Column::ZoneId.eq(id));
            zone = call
                .require::<dyn ZoneHeads>()?
                .head(call.db(), call.account_scope(), id)
                .await?
                .map(|head| (id.to_owned(), head));
        }
        if let Some(sort) = &params.sort {
            let column = record::Column::from_str(&sort.key).map_err(|_| {
                KeelError::validation("keel.error.list.unknown_field")
                    .field("sort.key")
                    .param("field", sort.key.clone())
            })?;
            let order = match sort.dir {
                SortDir::Asc => Order::Asc,
                SortDir::Desc => Order::Desc,
            };
            select = select.order_by(column, order);
        }
        select = select.order_by_asc(record::Column::Id);
        let wanted =
            params.scope.get(NAMESERVERS_SCOPE).and_then(Value::as_str) == Some(NAMESERVERS_ON);
        let plain = params.search.is_empty() && params.filters.is_empty();
        let mut names = Vec::new();
        if zone.is_some() && wanted && plain {
            names = call.require::<dyn Zones>()?.nameservers(call.db()).await?;
        }
        let (records, records_total, totals, first) = if names.is_empty() {
            let page = fetch_page(select, call, spec).await?;
            (page.data, page.total, page.totals, 0)
        } else {
            let fixed = names.len() as u64;
            let size = u64::from(params.page_size);
            let start = u64::from(params.page).saturating_sub(1) * size;
            let end = start + size;
            let offset = start.saturating_sub(fixed);
            let limit = end.saturating_sub(fixed).saturating_sub(offset);
            let counted = select.clone().count(call.db()).await?;
            let data = if limit == 0 {
                Vec::new()
            } else {
                select.offset(offset).limit(limit).all(call.db()).await?
            };
            (data, counted, None, start)
        };
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let mut rows: Vec<RecordEntry> = records
            .into_iter()
            .map(|record| RecordEntry {
                details: details(texts.as_ref(), lang, &record),
                record,
                fixed: false,
            })
            .collect();
        let mut total = records_total;
        let mut heading = None;
        if let Some((id, head)) = zone {
            heading = Some(says(
                texts.as_ref(),
                lang,
                HEADING,
                json!({ "zone": head.name }),
            ));
            if wanted {
                for row in &mut rows {
                    if row.record.name == APEX {
                        row.record.name.clone_from(&head.name);
                    }
                }
            }
            if !names.is_empty() {
                let from_settings = says(texts.as_ref(), lang, ORIGIN_SETTINGS, json!({}));
                let fixed = names.len() as u64;
                total += fixed;
                let size = u64::from(params.page_size);
                let in_page = first.min(fixed)..(first + size).min(fixed);
                let mut shown: Vec<RecordEntry> = names
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| in_page.contains(&(*index as u64)))
                    .map(|(index, value)| RecordEntry {
                        record: record::Model {
                            id: format!("ns:{index}"),
                            zone_id: id.clone(),
                            account_id: head.account.to_string(),
                            kind: RecordType::Ns.as_str().to_owned(),
                            name: head.name.clone(),
                            value,
                            ttl: i32::try_from(head.minimum).unwrap_or(i32::MAX),
                            priority: None,
                            weight: None,
                            port: None,
                            created_at: head.updated_at,
                            updated_at: head.updated_at,
                        },
                        fixed: true,
                        details: Some(from_settings.clone()),
                    })
                    .collect();
                shown.append(&mut rows);
                rows = shown;
            }
        }
        Ok(Page {
            data: rows,
            total,
            totals,
            heading,
            notes: Vec::new(),
            footer: None,
            notice: None,
            columns: None,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<RecordEntry>>("dns.record.list")
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<record::Entity>()
        .ui(List::new("dns.record.list.title")
            .search(["name", "value"])
            .scope([PARENT, NAMESERVERS_SCOPE])
            .column(
                Column::new("name", ColumnType::Link)
                    .to("dns.record.edit", [("id", "$id")])
                    .plain_if("fixed")
                    .sortable()
                    .primary(),
            )
            .column(Column::new("ttl", ColumnType::Number).sortable())
            .column(
                Column::new("type", ColumnType::Tag)
                    .hues(TYPE_HUES)
                    .sortable()
                    .beside()
                    .filter_options(RecordType::ALL.map(RecordType::as_str)),
            )
            .column(Column::new("value", ColumnType::Text).under())
            .column(Column::new("details", ColumnType::Text))
            .action(
                Action::new("create", ActionRole::New)
                    .screen("dns.record.create")
                    .params([(ZONE_PARAM, ZONE_FROM_LIST)])
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen("dns.record.edit")
                    .default(),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function("dns.record.delete")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "delete"])
            .fixed_if("fixed")
            .empty("dns.record.empty", Some("create"))
            .invalidate_on(["dns.record.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Records)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, record::Model>("dns.record.get")
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<record::Entity>()
        .handler(|call: Call<Pick>| async move { load(call.db(), &call.params().id).await })
}

pub(crate) fn create() -> FunctionDef {
    function::<RecordCreate, record::Model>("dns.record.create")
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<record::Entity>()
        .ui(conditions(
            Form::new("dns.record.create.title")
                .page(
                    "main",
                    [
                        "zone", "name", "type", "priority", "weight", "port", "value", "ttl",
                    ],
                )
                .field("zone")
                .readonly_if(ZONE_CONTEXT),
        ))
        .handler(|call: Call<RecordCreate>| async move {
            let params = call.params();
            let entry = Entry::checked(
                params.kind,
                &params.name,
                &params.value,
                params.priority,
                params.weight,
                params.port,
            )?;
            let tx = call.tx()?;
            let now = call.require::<dyn Clock>()?.now();
            let zones = call.require::<dyn Zones>()?;
            let zone = zones
                .change(tx, call.account_scope(), &params.zone, now)
                .await?;
            call.resolve_account(Some(zone.account)).await?;
            stands_alone(tx, &zone.id.to_string(), &entry, None).await?;
            let kept = record::Entity::find()
                .filter(record::Column::ZoneId.eq(zone.id.to_string()))
                .count(tx)
                .await?;
            call.check_limit(LIMIT, kept).await?;
            let row = record::ActiveModel {
                id: Set(Id::generate().to_string()),
                zone_id: Set(zone.id.to_string()),
                account_id: Set(zone.account.to_string()),
                kind: Set(entry.kind.as_str().to_owned()),
                name: Set(entry.name),
                value: Set(entry.value),
                ttl: Set(seconds(params.ttl)),
                priority: Set(entry.priority),
                weight: Set(entry.weight),
                port: Set(entry.port),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await?;
            announce(&call, "dns.record.created", &row, &zone)?;
            publish_after_commit(&call, zone.id)?;
            Ok(row)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<RecordEdit, record::Model>("dns.record.edit")
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<record::Entity>()
        .ui(conditions(
            Form::new("dns.record.edit.title")
                .read("dns.record.get")
                .page(
                    "main",
                    ["name", "type", "priority", "weight", "port", "value", "ttl"],
                ),
        )
        .multi(["ttl"]))
        .handler(|call: Call<RecordEdit>| async move {
            let params = call.params();
            let entry = Entry::checked(
                params.kind,
                &params.name,
                &params.value,
                params.priority,
                params.weight,
                params.port,
            )?;
            let tx = call.tx()?;
            let now = call.require::<dyn Clock>()?.now();
            let current = load(tx, &params.id).await?;
            let zone = change(&call, &current.zone_id, now).await?;
            stands_alone(tx, &current.zone_id, &entry, Some(&current.id)).await?;
            let row = record::ActiveModel {
                id: Set(current.id),
                kind: Set(entry.kind.as_str().to_owned()),
                name: Set(entry.name),
                value: Set(entry.value),
                ttl: Set(seconds(params.ttl)),
                priority: Set(entry.priority),
                weight: Set(entry.weight),
                port: Set(entry.port),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await?;
            announce(&call, UPDATED, &row, &zone)?;
            publish_after_commit(&call, zone.id)?;
            Ok(row)
        })
}

async fn stands_alone(db: &Db, zone: &str, entry: &Entry, own: Option<&str>) -> Result<()> {
    let mut beside = record::Entity::find()
        .select_only()
        .column(record::Column::Kind)
        .filter(record::Column::ZoneId.eq(zone))
        .filter(record::Column::Name.eq(entry.name.as_str()));
    if let Some(own) = own {
        beside = beside.filter(record::Column::Id.ne(own));
    }
    let beside: Vec<String> = beside.into_tuple().all(db).await?;
    alone(entry.kind, &entry.name, beside.iter().map(String::as_str))
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>("dns.record.delete")
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<record::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let now = call.require::<dyn Clock>()?.now();
            let rows = record::Entity::find()
                .filter(record::Column::Id.is_in(ids.clone()))
                .all(tx)
                .await?;
            let touched: BTreeSet<&str> = rows.iter().map(|row| row.zone_id.as_str()).collect();
            let mut zones = Vec::new();
            for zone in touched {
                zones.push(change(&call, zone, now).await?);
            }
            let deleted = record::Entity::delete_many()
                .filter(record::Column::Id.is_in(ids))
                .exec(tx)
                .await?
                .rows_affected;
            for row in &rows {
                if let Some(zone) = zones.iter().find(|zone| zone.id.to_string() == row.zone_id) {
                    announce(&call, DELETED, row, zone)?;
                }
            }
            for zone in zones {
                publish_after_commit(&call, zone.id)?;
            }
            Ok(Deleted { deleted })
        })
}

fn conditions(form: Form) -> Form {
    form.field("priority")
        .show_if("type in ['MX', 'SRV']")
        .required_if("type in ['MX', 'SRV']")
        .field("weight")
        .show_if("type == 'SRV'")
        .required_if("type == 'SRV'")
        .field("port")
        .show_if("type == 'SRV'")
        .required_if("type == 'SRV'")
}

pub(crate) async fn change<P>(
    call: &Call<P>,
    zone: &str,
    now: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
) -> Result<ZoneRef> {
    let zone: Id = zone
        .parse()
        .map_err(|_| KeelError::internal("dns.record.error.zone").param("zone", zone))?;
    call.require::<dyn Zones>()?
        .change(call.tx()?, call.account_scope(), &zone, now)
        .await
}

pub(crate) fn publish_after_commit<P>(call: &Call<P>, zone: Id) -> Result<()> {
    let zones = call.require::<dyn Zones>()?;
    call.after_commit(move |ctx| async move { zones.publish(&ctx, &zone).await });
    Ok(())
}

pub(crate) fn announce<P>(
    call: &Call<P>,
    kind: &str,
    row: &record::Model,
    zone: &ZoneRef,
) -> Result<()> {
    let id: Id = row
        .id
        .parse()
        .map_err(|_| KeelError::internal("dns.record.error.id").param("id", row.id.as_str()))?;
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id,
            account_id: Some(zone.account),
        },
        &json!({
            "id": row.id,
            "zone": row.zone_id,
            "name": row.name,
            "type": row.kind,
            "serial": zone.serial,
        }),
    )
}

fn seconds(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

async fn load<C: ConnectionTrait>(db: &C, id: &Id) -> Result<record::Model> {
    record::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}
