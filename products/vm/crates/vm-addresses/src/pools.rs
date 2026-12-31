use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Alias, Expr};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, DbErr, EntityTrait, Order, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, Set,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::system::{AccountSource, Texts};
use keel::sdk::{escape_like, referenced};
use keel_vm_networks::api::{Audience, Networks};

use crate::address::{BLOCKED, BOUND, RESERVED};
use crate::pool::Lines;
use crate::store::{self, not_found, parsed};
use crate::subnet::{Plan, Subnet};
use crate::{address, addresses, lease, pool, viewer};

const LIST: &str = "vm.address.pool.list";
const GET: &str = "vm.address.pool.get";
const CREATE: &str = "vm.address.pool.create";
const EDIT: &str = "vm.address.pool.edit";
const DELETE: &str = "vm.address.pool.delete";
pub(crate) const OPTIONS: &str = "vm.address.pool.options";
const SUBJECT: &str = "vm.address.pool";
const NETWORKS: &str = "vm.network.options";
const ACCOUNTS: &str = "keel.account.options";
const UNKNOWN_NETWORK: &str = "vm.address.error.network";
const UNKNOWN_ACCOUNT: &str = "vm.address.error.account";
const NO_ACCOUNTS: &str = "vm.address.error.no_accounts";
const OVERLAP: &str = "vm.address.error.overlap";
const FIXED: &str = "vm.address.error.subnet_fixed";
const RESOLVER: &str = "vm.address.error.resolver";
const GATEWAY_GIVEN: &str = "vm.address.error.gateway_given";
const GATEWAY_USED: &str = "vm.address.error.gateway_used";
const POOL_USED: &str = "vm.address.error.pool_used";
const NETWORK_FIXED: &str = "vm.address.error.network_fixed";
const TEXT: &str = "vm.address.pool.text";
const MAX_RANGES: usize = 100;
const MAX_RESOLVERS: usize = 8;
const MAX_ACCOUNTS: usize = 200;
const MAX_OPTIONS: u32 = 100;
const REST_HOURS: u16 = 24;
const MAX_REST_HOURS: u16 = 720;
const ACCOUNTS_SHOWN: &str = "audience == 'accounts'";
const AS_CREATED: &str = "$mode == 'edit'";
const EVERYONE: &str = Audience::Everyone.as_str();
const CHOSEN: &str = Audience::Accounts.as_str();
const ADMINS: &str = Audience::Admins.as_str();

const fn rest_hours() -> u16 {
    REST_HOURS
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct PoolCreate {
    #[schemars(extend("x-keel" = json!({ "options": NETWORKS })))]
    network: Id,
    #[schemars(extend("x-keel" = json!({ "check": "cidr" }), "x-ui" = json!({ "help": "vm.address.pool.hint.subnet" })))]
    subnet: String,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "help": "vm.address.pool.hint.gateway" })))]
    gateway: Option<String>,
    #[serde(default)]
    #[schemars(length(max = MAX_RANGES), extend("x-ui" = json!({ "control": "tags", "help": "vm.address.pool.hint.keptOut" })))]
    kept_out: Vec<String>,
    #[serde(default)]
    #[schemars(length(max = MAX_RESOLVERS), extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags", "help": "vm.address.pool.hint.resolvers" })))]
    resolvers: Vec<String>,
    #[serde(default = "rest_hours")]
    #[schemars(range(min = 1, max = MAX_REST_HOURS), extend("x-ui" = json!({ "help": "vm.address.pool.hint.restHours" })))]
    rest_hours: u16,
    audience: Audience,
    #[serde(default)]
    #[schemars(length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNTS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct PoolEdit {
    id: Id,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": NETWORKS })))]
    network: Option<Id>,
    #[serde(default)]
    subnet: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", extend("x-ui" = json!({ "help": "vm.address.pool.hint.gateway" })))]
    gateway: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>", length(max = MAX_RANGES), extend("x-ui" = json!({ "control": "tags", "help": "vm.address.pool.hint.keptOut" })))]
    kept_out: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>", length(max = MAX_RESOLVERS), extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags", "help": "vm.address.pool.hint.resolvers" })))]
    resolvers: Option<Vec<String>>,
    #[schemars(range(min = 1, max = MAX_REST_HOURS), extend("x-ui" = json!({ "help": "vm.address.pool.hint.restHoursChange" })))]
    rest_hours: u16,
    audience: Audience,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Id>", length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNTS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Option<Vec<Id>>,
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
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct PoolRow {
    #[serde(flatten)]
    pool: pool::Model,
    network_name: String,
    gateway_shown: String,
    given: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct PoolView {
    #[serde(flatten)]
    pool: pool::Model,
    network: String,
    accounts: Vec<Id>,
}

struct Pools;

#[async_trait]
impl ListSource for Pools {
    type Row = PoolRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<PoolRow>> {
        let mut select = pool::Entity::find();
        if let Some(sort) = &call.params().sort
            && sort.key == "subnet"
        {
            let subnet =
                Expr::col((pool::Entity, pool::Column::Subnet)).cast_as(Alias::new("cidr"));
            select = select.order_by(
                subnet,
                match sort.dir {
                    SortDir::Asc => Order::Asc,
                    SortDir::Desc => Order::Desc,
                },
            );
        }
        let page = fetch_page(select, call, spec).await?;
        let given = given(call.db(), &page.data).await?;
        let names = network_names(call, &page.data).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let say = |name: &str, params: Value| {
            let key = format!("{TEXT}.{name}");
            texts.text(lang, &key, &params).unwrap_or(key)
        };
        let rows = page
            .data
            .into_iter()
            .map(|pool| {
                let given = given.get(&pool.id).copied().unwrap_or_default();
                let given = match Plan::of(&pool)?.size() {
                    Some(size) => say("given", json!({ "given": given, "size": size })),
                    None => say("givenOnly", json!({ "given": given })),
                };
                Ok(PoolRow {
                    network_name: names.get(&pool.network_id).cloned().unwrap_or_default(),
                    gateway_shown: pool
                        .gateway
                        .clone()
                        .unwrap_or_else(|| say("none", json!({}))),
                    given,
                    pool,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Page::new(rows, page.total))
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<PoolRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.address.pool.list.title")
            .search(["subnet", "gateway"])
            .column(
                Column::new("subnet", ColumnType::Link)
                    .to(addresses::LIST, [(addresses::POOL_SCOPE, "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("networkName", ColumnType::Text))
            .column(Column::new("gatewayShown", ColumnType::Text))
            .column(Column::new("given", ColumnType::Text))
            .column(
                Column::new("audience", ColumnType::Status)
                    .map([
                        (EVERYONE, Tone::Info),
                        (CHOSEN, Tone::Neutral),
                        (ADMINS, Tone::Neutral),
                    ])
                    .filter_options([EVERYONE, CHOSEN, ADMINS]),
            )
            .column(Column::new("restHours", ColumnType::Number))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("subnet".to_owned()),
                        input: Some(ConfirmInput::Count),
                        from: None,
                    }),
            )
            .row_actions(["edit", "delete"])
            .empty("vm.address.pool.empty", Some("create"))
            .invalidate_on(["vm.address.*", "vm.network.*"]))
        .default_sort("subnet", SortDir::Asc)
        .source(Pools)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, PoolView>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let pool = pool::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let accounts = seen_by(call.db(), &pool.id)
                .await?
                .iter()
                .map(|account| parsed(&pool.id, "account", account))
                .collect::<Result<_>>()?;
            Ok(PoolView {
                network: pool.network_id.clone(),
                pool,
                accounts,
            })
        })
}

pub(crate) fn create() -> FunctionDef {
    function::<PoolCreate, pool::Model>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.address.pool.create.title")
            .page(
                "main",
                [
                    "network",
                    "subnet",
                    "gateway",
                    "keptOut",
                    "resolvers",
                    "restHours",
                    "audience",
                    "accounts",
                ],
            )
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(|call: Call<PoolCreate>| async move {
            let params = call.params();
            let viewers = viewers(params.audience, &params.accounts)?;
            let subnet = Subnet::parse(&params.subnet).map_err(|error| error.field("subnet"))?;
            let gateway = gateway(subnet, params.gateway.as_deref())?;
            let kept_out = kept_out(subnet, &params.kept_out)?;
            let resolvers = resolvers(&params.resolvers)?;
            let tx = call.tx()?;
            hold_accounts(&call, &params.accounts).await?;
            call.require::<dyn Networks>()?
                .by_id(tx, &params.network)
                .await?
                .ok_or_else(unknown_network)?;
            let network = params.network.to_string();
            store::lock_network(tx, &network).await?;
            refuse_overlap(tx, &network, subnet).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = pool::ActiveModel {
                id: Set(Id::generate().to_string()),
                network_id: Set(network),
                subnet: Set(subnet.to_string()),
                gateway: Set(gateway),
                kept_out: Set(kept_out),
                resolvers: Set(resolvers),
                audience: Set(params.audience.as_str().to_owned()),
                rest_hours: Set(params.rest_hours.into()),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| foreign(error, unknown_network))?;
            show_to(tx, &row.id, viewers).await?;
            announce(&call, "vm.address.pool.created", &row)?;
            Ok(row)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<PoolEdit, pool::Model>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("vm.address.pool.edit.title")
            .read(GET)
            .page(
                "main",
                [
                    "network",
                    "subnet",
                    "gateway",
                    "keptOut",
                    "resolvers",
                    "restHours",
                    "audience",
                    "accounts",
                ],
            )
            .field("network")
            .readonly_if(AS_CREATED)
            .field("subnet")
            .readonly_if(AS_CREATED)
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(|call: Call<PoolEdit>| async move {
            let params = call.params();
            let tx = call.tx()?;
            hold_accounts(&call, params.accounts.as_deref().unwrap_or_default()).await?;
            let id = params.id.to_string();
            store::lock_pool(tx, &id).await?;
            let before = pool::Entity::find_by_id(id.as_str())
                .one(tx)
                .await?
                .ok_or_else(not_found)?;
            if params
                .subnet
                .as_ref()
                .is_some_and(|subnet| *subnet != before.subnet)
            {
                return Err(KeelError::validation(FIXED).field("subnet"));
            }
            if params
                .network
                .is_some_and(|network| network.to_string() != before.network_id)
            {
                return Err(KeelError::validation(NETWORK_FIXED).field("network"));
            }
            let subnet = Plan::of(&before)?.subnet;
            let gateway = match &params.gateway {
                Some(text) => gateway(subnet, text.as_deref())?,
                None => before.gateway.clone(),
            };
            let kept_out = match &params.kept_out {
                Some(lines) => kept_out(subnet, lines)?,
                None => before.kept_out.clone(),
            };
            let resolvers = match &params.resolvers {
                Some(lines) => resolvers(lines)?,
                None => before.resolvers.clone(),
            };
            let held = seen_by(tx, &id).await?;
            let viewers = match &params.accounts {
                None if params.audience == Audience::Accounts && !held.is_empty() => held.clone(),
                accounts => viewers(params.audience, accounts.as_deref().unwrap_or_default())?,
            };
            let now = call.require::<dyn Clock>()?.now();
            if gateway != before.gateway {
                keep_gateway(tx, &before).await?;
                if let Some(gateway) = &gateway {
                    refuse_given(tx, &id, gateway, now).await?;
                }
            }
            let row = pool::ActiveModel {
                id: Set(id.clone()),
                gateway: Set(gateway),
                kept_out: Set(kept_out),
                resolvers: Set(resolvers),
                audience: Set(params.audience.as_str().to_owned()),
                rest_hours: Set(params.rest_hours.into()),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await?;
            hide_from(tx, &id, held.difference(&viewers).cloned().collect()).await?;
            show_to(tx, &id, viewers.difference(&held).cloned().collect()).await?;
            announce(&call, "vm.address.pool.updated", &row)?;
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let now = call.require::<dyn Clock>()?.now();
            let pools = store::lock_pools(tx, ids).await?;
            let mut deleted = 0;
            for pool in &pools {
                let used = || KeelError::conflict(POOL_USED).param("subnet", pool.subnet.as_str());
                let rows = address::Entity::find()
                    .filter(address::Column::PoolId.eq(pool.id.as_str()))
                    .order_by_asc(address::Column::Id)
                    .lock_exclusive()
                    .all(tx)
                    .await?;
                if rows.iter().any(|row| !row.vacant(now)) {
                    return Err(used());
                }
                address::Entity::delete_many()
                    .filter(address::Column::PoolId.eq(pool.id.as_str()))
                    .exec(tx)
                    .await
                    .map_err(|error| foreign(error, used))?;
                let gone = pool::Entity::delete_by_id(pool.id.as_str())
                    .exec(tx)
                    .await
                    .map_err(|error| foreign(error, used))?
                    .rows_affected;
                if gone > 0 {
                    announce(&call, "vm.address.pool.deleted", pool)?;
                }
                deleted += gone;
            }
            Ok(Deleted { deleted })
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS);
            let mut select = pool::Entity::find();
            if !query.search.is_empty() {
                let pattern = format!("%{}%", escape_like(&query.search));
                select = select.filter(
                    Condition::any()
                        .add(Expr::col(pool::Column::Subnet).ilike(pattern.as_str()))
                        .add(pool::Column::Id.eq(query.search.as_str())),
                );
            }
            if !query.values.is_empty() {
                select = select.filter(pool::Column::Id.is_in(query.values.iter()));
            }
            if let Some(cursor) = &query.cursor {
                select = select.filter(pool::Column::Id.gt(cursor.as_str()));
            }
            let mut rows = select
                .order_by_asc(pool::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let names = network_names(&call, &rows).await?;
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| {
                        let network = names.get(&row.network_id).cloned().unwrap_or_default();
                        Choice::new(row.id, row.subnet).hint(network)
                    })
                    .collect(),
                more,
                total: None,
            })
        })
}

async fn network_names<P>(
    call: &Call<P>,
    pools: &[pool::Model],
) -> Result<HashMap<String, String>> {
    let networks = call.require::<dyn Networks>()?;
    let mut names = HashMap::new();
    for pool in pools {
        if names.contains_key(&pool.network_id) {
            continue;
        }
        let id = parsed(&pool.id, "network", &pool.network_id)?;
        if let Some(network) = networks.by_id(call.db(), &id).await? {
            names.insert(pool.network_id.clone(), network.name);
        }
    }
    Ok(names)
}

async fn given(db: &Db, pools: &[pool::Model]) -> Result<HashMap<String, i64>> {
    Ok(address::Entity::find()
        .select_only()
        .column(address::Column::PoolId)
        .column_as(address::Column::Id.count(), "given")
        .filter(address::Column::PoolId.is_in(pools.iter().map(|pool| pool.id.as_str())))
        .filter(address::Column::State.is_in([RESERVED, BOUND]))
        .group_by(address::Column::PoolId)
        .into_tuple::<(String, i64)>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn gateway(subnet: Subnet, text: Option<&str>) -> Result<Option<String>> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let ip: IpAddr = text.parse().map_err(|_| {
        KeelError::validation("vm.address.error.gateway")
            .param("subnet", subnet.to_string())
            .field("gateway")
    })?;
    subnet.gateway(ip).map_err(|error| error.field("gateway"))?;
    Ok(Some(ip.to_string()))
}

fn kept_out(subnet: Subnet, lines: &[String]) -> Result<Lines> {
    subnet
        .kept_out(lines)
        .map(Lines)
        .map_err(|error| error.field("keptOut"))
}

fn resolvers(lines: &[String]) -> Result<Lines> {
    lines
        .iter()
        .map(|line| {
            line.trim()
                .parse::<IpAddr>()
                .map(|ip| ip.to_string())
                .map_err(|_| {
                    KeelError::validation(RESOLVER)
                        .param("address", line.as_str())
                        .field("resolvers")
                })
        })
        .collect::<Result<_>>()
        .map(Lines)
}

async fn refuse_overlap(db: &Db, network: &str, subnet: Subnet) -> Result<()> {
    let pools = pool::Entity::find()
        .filter(pool::Column::NetworkId.eq(network))
        .all(db)
        .await?;
    for pool in pools {
        let other = Plan::of(&pool)?.subnet;
        if other.overlaps(subnet) {
            return Err(KeelError::conflict(OVERLAP)
                .field("subnet")
                .param("subnet", subnet.to_string())
                .param("other", other.to_string()));
        }
    }
    Ok(())
}

async fn keep_gateway(db: &Db, pool: &pool::Model) -> Result<()> {
    let Some(gateway) = &pool.gateway else {
        return Ok(());
    };
    let of_pool = address::Entity::find()
        .select_only()
        .column(address::Column::Id)
        .filter(address::Column::PoolId.eq(pool.id.as_str()))
        .into_query();
    let leased = lease::Entity::find()
        .filter(lease::Column::Until.is_null())
        .filter(lease::Column::AddressId.in_subquery(of_pool))
        .one(db)
        .await?;
    match leased {
        Some(_) => Err(KeelError::conflict(GATEWAY_USED)
            .field("gateway")
            .param("gateway", gateway.as_str())),
        None => Ok(()),
    }
}

async fn refuse_given(
    db: &Db,
    pool: &str,
    gateway: &str,
    now: keel::sdk::chrono::DateTime<keel::sdk::chrono::Utc>,
) -> Result<()> {
    let given = address::Entity::find()
        .filter(address::Column::PoolId.eq(pool))
        .filter(address::Column::Ip.eq(gateway))
        .one(db)
        .await?
        .is_some_and(|row| !row.vacant(now) && row.state != BLOCKED);
    if given {
        return Err(KeelError::conflict(GATEWAY_GIVEN)
            .field("gateway")
            .param("gateway", gateway));
    }
    Ok(())
}

fn viewers(audience: Audience, accounts: &[Id]) -> Result<BTreeSet<String>> {
    if audience != Audience::Accounts {
        return Ok(BTreeSet::new());
    }
    if accounts.is_empty() {
        return Err(KeelError::validation(NO_ACCOUNTS).field("accounts"));
    }
    Ok(accounts.iter().map(ToString::to_string).collect())
}

async fn hold_accounts<P>(call: &Call<P>, accounts: &[Id]) -> Result<()> {
    let source = call.require::<dyn AccountSource>()?;
    for account in accounts.iter().collect::<BTreeSet<_>>() {
        source
            .held_by_id(*account, call.tx()?)
            .await?
            .ok_or_else(|| KeelError::validation(UNKNOWN_ACCOUNT).field("accounts"))?;
    }
    Ok(())
}

async fn seen_by(db: &Db, pool: &str) -> Result<BTreeSet<String>> {
    Ok(viewer::Entity::find()
        .filter(viewer::Column::PoolId.eq(pool))
        .all(db)
        .await?
        .into_iter()
        .map(|viewer| viewer.account_id)
        .collect())
}

async fn hide_from(db: &Db, pool: &str, accounts: BTreeSet<String>) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::delete_many()
        .filter(viewer::Column::PoolId.eq(pool))
        .filter(viewer::Column::AccountId.is_in(accounts))
        .exec(db)
        .await?;
    Ok(())
}

async fn show_to(db: &Db, pool: &str, accounts: BTreeSet<String>) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::insert_many(accounts.into_iter().map(|account| viewer::ActiveModel {
        pool_id: Set(pool.to_owned()),
        account_id: Set(account),
    }))
    .exec_without_returning(db)
    .await?;
    Ok(())
}

fn announce<P>(call: &Call<P>, kind: &str, row: &pool::Model) -> Result<()> {
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id: parsed(&row.id, "id", &row.id)?,
            account_id: None,
        },
        &json!({ "id": row.id, "subnet": row.subnet }),
    )
}

fn foreign(error: DbErr, refusal: impl FnOnce() -> KeelError) -> KeelError {
    if referenced(&error).is_some() {
        refusal().source(error)
    } else {
        error.into()
    }
}

fn unknown_network() -> KeelError {
    KeelError::validation(UNKNOWN_NETWORK).field("network")
}
