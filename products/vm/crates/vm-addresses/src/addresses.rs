use std::collections::HashMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::{Alias, Expr, LikeExpr};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, Order, QueryFilter, QueryOrder};

use crate::address::{BLOCKED, BOUND, FREE, RESERVED, RESTING};
use crate::store::{self, Attempt, parsed};
use crate::subnet::Plan;
use crate::{address, api, lease, pool, pools};

pub(crate) const LIST: &str = "vm.address.list";
pub(crate) const POOL_SCOPE: &str = "pool_id";
pub(crate) const EXPIRE: &str = "vm.address.expire";
const RESERVE: &str = "vm.address.reserve";
const RELEASE: &str = "vm.address.release";
const BLOCK: &str = "vm.address.block";
const HISTORY: &str = "vm.address.history";
const ADDRESS_SCOPE: &str = "address_id";
const RESERVED_EVENT: &str = "vm.address.reserved";
const RELEASED_EVENT: &str = "vm.address.released";
const ACCOUNTS: &str = "keel.account.options";
const UNKNOWN_POOL: &str = "vm.address.error.pool";
const NOT_AN_ADDRESS: &str = "vm.address.error.address";
const IN_USE: &str = "vm.address.error.in_use";
const ALREADY: &str = "vm.address.error.blocked";
const MAX_REASON: usize = 200;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct AddressReserve {
    #[schemars(extend("x-keel" = json!({ "options": pools::OPTIONS })))]
    pool: Id,
    #[schemars(extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "help": "vm.address.hint.free" })))]
    address: String,
    #[schemars(extend("x-keel" = json!({ "options": ACCOUNTS })))]
    account: Id,
    #[serde(default)]
    #[schemars(length(max = MAX_REASON), extend("x-ui" = json!({ "help": "vm.address.hint.reason" })))]
    reason: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct AddressBlock {
    #[schemars(extend("x-keel" = json!({ "options": pools::OPTIONS })))]
    pool: Id,
    #[schemars(extend("x-keel" = json!({ "check": "ip" })))]
    address: String,
    #[schemars(length(min = 1, max = MAX_REASON), extend("x-ui" = json!({ "help": "vm.address.hint.reason" })))]
    reason: String,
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
struct Released {
    released: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Expired {
    expired: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmAddress",
    rename_all = "camelCase"
)]
struct AddressRow {
    id: String,
    ip: String,
    subnet: String,
    state: String,
    account_id: Option<String>,
    reason: Option<String>,
    rest_until: Option<DateTime<Utc>>,
}

struct Addresses;

#[async_trait]
impl ListSource for Addresses {
    type Row = AddressRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<AddressRow>> {
        let mut select = call.account_scope().apply(address::Entity::find());
        let mut heading = None;
        if let Some(pool) = scoped(call, POOL_SCOPE) {
            select = select.filter(address::Column::PoolId.eq(pool));
            if *call.account_scope() == AccountScope::All {
                heading = pool::Entity::find_by_id(pool)
                    .one(call.db())
                    .await?
                    .map(|pool| pool.subnet);
            }
        }
        if let Some(sort) = &call.params().sort
            && sort.key == "ip"
        {
            let ip = Expr::col((address::Entity, address::Column::Ip)).cast_as(Alias::new("inet"));
            select = select.order_by(
                ip,
                match sort.dir {
                    SortDir::Asc => Order::Asc,
                    SortDir::Desc => Order::Desc,
                },
            );
        }
        let page = fetch_page(select, call, spec).await?;
        let subnets: HashMap<String, String> = pool::Entity::find()
            .filter(pool::Column::Id.is_in(page.data.iter().map(|row| row.pool_id.as_str())))
            .all(call.db())
            .await?
            .into_iter()
            .map(|pool| (pool.id, pool.subnet))
            .collect();
        let rows = page
            .data
            .into_iter()
            .map(|row| shown(row, &subnets))
            .collect();
        let page = Page::new(rows, page.total);
        Ok(match heading {
            Some(heading) => page.heading(heading),
            None => page,
        })
    }
}

struct Leases;

#[async_trait]
impl ListSource for Leases {
    type Row = lease::Model;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<lease::Model>> {
        let mut select = lease::Entity::find();
        let mut heading = None;
        let prefix = call.params().search.trim().to_lowercase();
        if !prefix.is_empty() {
            let pattern = LikeExpr::new(format!("{}%", escape_like(&prefix)));
            select = select.filter(Expr::col(lease::Column::Ip).like(pattern));
        }
        let spec = ListSpec {
            search: Vec::new(),
            ..spec.clone()
        };
        if let Some(address) = scoped(call, ADDRESS_SCOPE) {
            select = select.filter(lease::Column::AddressId.eq(address));
            heading = address::Entity::find_by_id(address)
                .one(call.db())
                .await?
                .map(|address| address.ip);
        }
        let page = fetch_page(select, call, &spec).await?;
        Ok(match heading {
            Some(heading) => page.heading(heading),
            None => page,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<AddressRow>>(LIST)
        .kind(Kind::List)
        .level(Level::User)
        .owned::<address::Entity>()
        .ui(List::new("vm.address.list.title")
            .search(["ip"])
            .scope([POOL_SCOPE])
            .column(Column::new("ip", ColumnType::Text).sortable().primary())
            .column(
                Column::new("state", ColumnType::Status)
                    .beside()
                    .map([
                        (FREE, Tone::Neutral),
                        (RESERVED, Tone::Info),
                        (BOUND, Tone::Success),
                        (RESTING, Tone::Neutral),
                        (BLOCKED, Tone::Danger),
                    ])
                    .filter_options([FREE, RESERVED, BOUND, RESTING, BLOCKED]),
            )
            .column(Column::new("restUntil", ColumnType::Datetime).level(Level::Admin))
            .column(Column::new("subnet", ColumnType::Text))
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote(ACCOUNTS),
            )
            .column(Column::new("reason", ColumnType::Text).level(Level::Admin))
            .action(
                Action::new("reserve", ActionRole::New)
                    .screen(RESERVE)
                    .icon("plus"),
            )
            .action(
                Action::new("block", ActionRole::Button)
                    .screen(BLOCK)
                    .icon("ban"),
            )
            .action(
                Action::new("release", ActionRole::Group)
                    .function(RELEASE)
                    .icon("undo-2")
                    .confirm_with(ConfirmDetails {
                        destructive: false,
                        items: Some("ip".to_owned()),
                        input: None,
                        from: None,
                    }),
            )
            .action(
                Action::new("history", ActionRole::Child)
                    .screen(HISTORY)
                    .params([(ADDRESS_SCOPE, "$id")])
                    .icon("history"),
            )
            .row_actions(["history", "release"])
            .empty("vm.address.empty", None)
            .invalidate_on(["vm.address.*"]))
        .default_sort("ip", SortDir::Asc)
        .source(Addresses)
}

pub(crate) fn history() -> FunctionDef {
    function::<ListQuery, Page<lease::Model>>(HISTORY)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.address.history.title")
            .search(["ip"])
            .scope([ADDRESS_SCOPE])
            .column(Column::new("ip", ColumnType::Text).primary())
            .column(Column::new("accountId", ColumnType::Text).filter_remote(ACCOUNTS))
            .column(Column::new("since", ColumnType::Datetime).sortable())
            .column(Column::new("until", ColumnType::Datetime).sortable())
            .column(Column::new("subnet", ColumnType::Text))
            .column(Column::new("holder", ColumnType::Text))
            .empty("vm.address.history.empty", None)
            .invalidate_on(["vm.address.*"]))
        .default_sort("since", SortDir::Desc)
        .source(Leases)
}

pub(crate) fn reserve() -> FunctionDef {
    function::<AddressReserve, AddressRow>(RESERVE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.address.reserve.title")
            .page("main", ["pool", "address", "account", "reason"]))
        .handler(|call: Call<AddressReserve>| async move {
            let params = call.params();
            let ip = typed(&params.address)?;
            let account = call.resolve_account(Some(params.account)).await?;
            let tx = call.tx()?;
            let (pool, plan) = held_pool(tx, &params.pool).await?;
            let now = call.require::<dyn Clock>()?.now();
            let reason = params
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty());
            let row = store::reserve(tx, &pool.id, &plan, ip, &account, reason, now)
                .await
                .map_err(|error| error.field("address"))?;
            announce(&call, RESERVED_EVENT, &row)?;
            Ok(shown(row, &HashMap::from([(pool.id, pool.subnet)])))
        })
}

pub(crate) fn block() -> FunctionDef {
    function::<AddressBlock, AddressRow>(BLOCK)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.address.block.title").page("main", ["pool", "address", "reason"]))
        .handler(|call: Call<AddressBlock>| async move {
            let params = call.params();
            let ip = typed(&params.address)?;
            let tx = call.tx()?;
            let (pool, plan) = held_pool(tx, &params.pool).await?;
            let position = plan
                .subnet
                .position(ip)
                .map_err(|error| error.field("address"))?;
            let refused = |key: &str| {
                KeelError::conflict(key)
                    .field("address")
                    .param("address", ip.to_string())
            };
            let reason = params.reason.trim();
            let row = match store::block(tx, &pool.id, position, ip, reason).await? {
                Attempt::Held => return Err(refused(IN_USE)),
                Attempt::Already => return Err(refused(ALREADY)),
                Attempt::Done(row, blocked) => {
                    blocked.announce(&call)?;
                    *row
                }
            };
            Ok(shown(row, &HashMap::from([(pool.id, pool.subnet)])))
        })
}

pub(crate) fn release() -> FunctionDef {
    function::<Batch, Released>(RELEASE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let chosen = address::Entity::find()
                .filter(address::Column::Id.is_in(ids.iter().map(String::as_str)));
            let rows = store::lock_rows(tx, chosen).await?;
            let leased = store::leased(tx, &ids).await?;
            if let Some(row) = rows.iter().find(|row| leased.contains(&row.id)) {
                return Err(KeelError::conflict(IN_USE).param("address", row.ip.as_str()));
            }
            let mut reserved = Vec::new();
            let mut released = 0;
            for row in &rows {
                match row.state.as_str() {
                    RESERVED => reserved.push(row.id.clone()),
                    BLOCKED => store::unblock(tx, &row.id).await?,
                    _ => continue,
                }
                released += 1;
                announce(&call, RELEASED_EVENT, row)?;
            }
            store::rest(tx, reserved, call.require::<dyn Clock>()?.now()).await?;
            Ok(Released { released })
        })
}

pub(crate) fn expire() -> FunctionDef {
    function::<Nothing, Expired>(EXPIRE)
        .kind(Kind::Action)
        .level(Level::Owner)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let now = call.require::<dyn Clock>()?.now();
            let expired = store::expire(call.tx()?, now).await?;
            Ok(Expired { expired })
        })
}

pub(crate) async fn forget_account(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let tx = call.tx()?;
    let rows = store::reservations(tx, &account).await?;
    for row in &rows {
        announce(&call, RELEASED_EVENT, row)?;
    }
    let count = rows.len();
    let ids = rows.into_iter().map(|row| row.id).collect();
    store::rest(tx, ids, call.require::<dyn Clock>()?.now()).await?;
    if let Some(task) = call.task().filter(|_| count > 0) {
        task.log(&format!(
            "released {count} reserved address(es) of account {account}"
        ))
        .await?;
    }
    Ok(())
}

async fn held_pool(tx: &Db, id: &Id) -> Result<(pool::Model, Plan)> {
    let id = id.to_string();
    store::lock_pool(tx, &id).await?;
    let pool = pool::Entity::find_by_id(id)
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::validation(UNKNOWN_POOL).field("pool"))?;
    let plan = Plan::of(&pool)?;
    Ok((pool, plan))
}

fn typed(text: &str) -> Result<IpAddr> {
    text.trim()
        .parse()
        .map_err(|_| KeelError::validation(NOT_AN_ADDRESS).field("address"))
}

fn scoped<'a>(call: &'a Call<ListQuery>, name: &str) -> Option<&'a str> {
    call.params().scope.get(name).and_then(Value::as_str)
}

fn shown(row: address::Model, subnets: &HashMap<String, String>) -> AddressRow {
    AddressRow {
        subnet: subnets.get(&row.pool_id).cloned().unwrap_or_default(),
        id: row.id,
        ip: row.ip,
        state: row.state,
        account_id: row.account_id,
        reason: row.reason,
        rest_until: row.rest_until,
    }
}

fn announce<P>(call: &Call<P>, kind: &str, row: &address::Model) -> Result<()> {
    let id = parsed(&row.id, "id", &row.id)?;
    let ip = parsed(&row.id, "ip", &row.ip)?;
    api::announce(call, kind, id, ip, store::owner(row)?)
}
