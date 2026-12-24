use std::collections::HashMap;
use std::str::FromStr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, Order, PaginatorTrait, QueryFilter, QueryOrder,
    Select,
};
use keel::sdk::system::Texts;

use crate::{primary, replica};

pub(crate) const BROWSE: &str = "dns.zone.browse";
const READ: &str = "dns.zone.read";
const FEATURE: &str = "dns.zones";
const SOURCE_LOCAL: &str = "dns.zone.source_local";
const KIND_ZONE: &str = "zone";
const KIND_REPLICA: &str = "replica";
const RECORDS: &str = "dns.record.list";
const DNSSEC_GET: &str = "dns.zone.dnssec.get";

pub(crate) mod view {
    use keel::sdk::Owned;
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_zone_listing")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub kind: String,
        pub name: String,
        pub state: String,
        pub account_id: Option<String>,
        pub primary_id: Option<String>,
        pub serial: Option<i64>,
        pub error: Option<String>,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ZoneEntry",
    rename_all = "camelCase"
)]
pub(crate) struct ZoneEntry {
    id: String,
    name: String,
    received: bool,
    state: String,
    source: String,
    account_id: Option<String>,
    serial: Option<i64>,
    error: Option<String>,
    updated_at: DateTime<Utc>,
}

pub(crate) async fn received<C: ConnectionTrait>(db: &C) -> Result<u64> {
    Ok(view::Entity::find()
        .filter(view::Column::Kind.eq(KIND_REPLICA))
        .count(db)
        .await?)
}

fn primary_name(labels: &HashMap<String, String>, primary: &str) -> String {
    labels
        .get(primary)
        .cloned()
        .unwrap_or_else(|| primary.to_owned())
}

fn stable(select: Select<view::Entity>, query: &ListQuery) -> Result<Select<view::Entity>> {
    let Some(sort) = &query.sort else {
        return Ok(select.order_by_asc(view::Column::Id));
    };
    let column = view::Column::from_str(&sort.key).map_err(|_| {
        KeelError::validation("keel.error.list.unknown_field")
            .field("sort.key")
            .param("field", sort.key.clone())
    })?;
    let order = match sort.dir {
        SortDir::Asc => Order::Asc,
        SortDir::Desc => Order::Desc,
    };
    Ok(select
        .order_by(column, order)
        .order_by_asc(view::Column::Id))
}

fn entry(
    row: view::Model,
    labels: &HashMap<String, String>,
    local: &str,
    texts: &dyn Texts,
    lang: &str,
) -> ZoneEntry {
    let received = row.kind == KIND_REPLICA;
    let source = match (&row.primary_id, received) {
        (Some(primary), true) => primary_name(labels, primary),
        _ => local.to_owned(),
    };
    let error = match (row.error, received) {
        (Some(error), true) => Some(primary::error_text(texts, lang, error, json!({}))),
        (error, _) => error,
    };
    ZoneEntry {
        id: row.id,
        name: row.name,
        received,
        state: row.state,
        source,
        account_id: row.account_id,
        serial: row.serial,
        error,
        updated_at: row.updated_at,
    }
}

struct Browse;

#[async_trait]
impl ListSource for Browse {
    type Row = ZoneEntry;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<ZoneEntry>> {
        let scope = *call.account_scope();
        let mut select = scope.apply(view::Entity::find());
        if !matches!(scope, AccountScope::All) {
            select = select.filter(view::Column::Kind.eq(KIND_ZONE));
        }
        let page = fetch_page(stable(select, call.params())?, call, spec).await?;
        let labels = if page.data.iter().any(|row| row.kind == KIND_REPLICA) {
            primary::labels(call.db()).await?
        } else {
            HashMap::new()
        };
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let local = texts
            .text(lang, SOURCE_LOCAL, &json!({}))
            .unwrap_or_else(|| SOURCE_LOCAL.to_owned());
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| entry(row, &labels, &local, texts.as_ref(), lang))
                .collect(),
            total: page.total,
            totals: page.totals,
        })
    }
}

pub(crate) fn browse() -> FunctionDef {
    function::<ListQuery, Page<ZoneEntry>>(BROWSE)
        .kind(Kind::List)
        .access(Level::User, READ)
        .feature(FEATURE)
        .unowned()
        .ui(List::new("dns.zone.browse.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (replica::PENDING, Tone::Neutral),
                        (replica::ACTIVE, Tone::Success),
                        (replica::HELD, Tone::Warning),
                        (replica::ERROR, Tone::Danger),
                    ])
                    .filter_options([
                        replica::PENDING,
                        replica::ACTIVE,
                        replica::HELD,
                        replica::ERROR,
                    ]),
            )
            .column(Column::new("source", ColumnType::Text))
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .column(Column::new("serial", ColumnType::Text))
            .column(Column::new("updatedAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen("dns.zone.create")
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen("dns.zone.edit")
                    .default(),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function("dns.zone.delete")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                    }),
            )
            .action(
                Action::new("records", ActionRole::Child)
                    .screen(RECORDS)
                    .params([("zone_id", "$id")])
                    .icon("list"),
            )
            .action(
                Action::new("dnssec", ActionRole::Child)
                    .screen(DNSSEC_GET)
                    .params([("id", "$id")])
                    .icon("shield-check"),
            )
            .action(
                Action::new("log", ActionRole::Child)
                    .screen(crate::history::LOG)
                    .params([("id", "$id")])
                    .icon("history"),
            )
            .row_actions(["edit", "records", "dnssec", "log", "delete"])
            .empty("dns.zone.empty", Some("create"))
            .invalidate_on(["dns.zone.*", "dns.record.*", "dns.replica.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Browse)
}
