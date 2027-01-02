use std::collections::{HashMap, HashSet};

use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::list::DEFAULT_MAX_PAGE_SIZE;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Expr, Query, SimpleExpr};
use keel::sdk::sea_orm::{
    ColumnTrait, Condition, EntityTrait, Order, QueryFilter, QueryOrder, QuerySelect, Select,
};
use keel::sdk::types::{Filter, FilterOp, FilterValue, Sort};

use crate::card::GET;
use crate::choices::offered;
use crate::create::CREATE;
use crate::delete::{CANNOT_DELETE, delete_action};
use crate::history::{EVENTS, MACHINE_SCOPE};
use crate::operation::{self, OperationKind, row};
use crate::power::{CANNOT_START, CANNOT_STOP, IS_NOT_UP, LeftOff};
use crate::state::State;
use crate::view::{
    Words, cards, clusters, first_address, is_admin, living, nodes, system_of, systems,
};
use crate::{disk, interface, interface_address, machine, power};

pub(crate) const LIST: &str = "vm.machine.list";
pub(crate) const NODE_OPTIONS: &str = "vm.machine.node.options";
const OPTIONS: &str = "vm.machine.options";
pub(crate) const ACCOUNT_DELETED: &str = "keel.account.deleted";
const ACCOUNTS: &str = "keel.account.options";
const CLUSTER_COLUMN: &str = "vm.machine.column.cluster";
const FOOTER: &str = "vm.machine.text.total";
const NAME: &str = "name";
const ADDRESS: &str = "address";
const STATE: &str = "state";
const VCPU: &str = "vcpu";
const MEMORY: &str = "memory";
const DISK: &str = "disk";
const NODE: &str = "nodeId";
const ACCOUNT: &str = "accountId";
const CLUSTER: &str = "cluster";
const MIB: i64 = 1024 * 1024;
pub(crate) const MAX_OPTIONS: u32 = 100;
const SHOWN: &str =
    r#"CASE WHEN "vm_machine"."hold" THEN 'suspended' ELSE "vm_machine"."state" END"#;
const DISKS: &str = r#"(SELECT COALESCE(SUM("vm_disk"."size_mib"), 0) FROM "vm_disk"
    WHERE "vm_disk"."machine_id" = "vm_machine"."id")"#;
const HAS_NO_OWNER: &str = r#"NOT EXISTS (SELECT 1 FROM "keel_account" "own"
    WHERE "own"."id" = "vm_machine"."account_id")"#;

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineRow",
    rename_all = "camelCase"
)]
struct MachineRow {
    id: String,
    name: String,
    state: State,
    address: Option<String>,
    system: Option<String>,
    vcpu: i32,
    memory: i64,
    disk: i64,
    cluster: Option<String>,
    node_id: Option<String>,
    account_id: Option<String>,
    operation: Option<Going>,
    left_off: Option<LeftOff>,
    owner_gone: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "VmMachineGoing",
    rename_all = "camelCase"
)]
struct Going {
    kind: OperationKind,
    will_stop: bool,
}

struct Totals {
    machines: i64,
    running: i64,
    vcpu: i64,
    memory_mib: i64,
    disk_mib: i64,
}

fn spec(level: Level) -> ListSpec {
    let mut filterable = vec![STATE.to_owned()];
    if level >= Level::Reseller {
        filterable.push(ACCOUNT.to_owned());
    }
    if level >= Level::Admin {
        filterable.push(NODE.to_owned());
    }
    ListSpec {
        search: vec![NAME.to_owned(), ADDRESS.to_owned()],
        sortable: [NAME, VCPU, MEMORY, DISK].map(str::to_owned).to_vec(),
        filterable,
        totals: Vec::new(),
        max_page_size: DEFAULT_MAX_PAGE_SIZE,
        default_sort: Some(Sort {
            key: NAME.to_owned(),
            dir: SortDir::Asc,
        }),
    }
}

fn searched(search: &str) -> Condition {
    let pattern = format!("%{}%", escape_like(search));
    let holders = Query::select()
        .column((interface::Entity, interface::Column::MachineId))
        .from(interface::Entity)
        .inner_join(
            interface_address::Entity,
            Expr::col((
                interface_address::Entity,
                interface_address::Column::InterfaceId,
            ))
            .equals((interface::Entity, interface::Column::Id)),
        )
        .and_where(
            Expr::col((interface_address::Entity, interface_address::Column::Ip))
                .ilike(pattern.as_str()),
        )
        .to_owned();
    Condition::any()
        .add(Expr::col((machine::Entity, machine::Column::Name)).ilike(pattern.as_str()))
        .add(machine::Column::Id.in_subquery(holders))
}

fn filtered(filter: &Filter, index: usize) -> Result<SimpleExpr> {
    let values = match &filter.value {
        FilterValue::One(value) => std::slice::from_ref(value),
        FilterValue::Many(values) => values.as_slice(),
    };
    let column = match filter.key.as_str() {
        STATE => {
            if let Some(unknown) = values
                .iter()
                .find(|value| State::from_name(value).is_none())
            {
                return Err(KeelError::validation("keel.error.list.filter_value")
                    .field(format!("filters[{index}].value"))
                    .param("value", unknown.as_str()));
            }
            Expr::expr(Expr::cust(SHOWN))
        }
        NODE => Expr::col((machine::Entity, machine::Column::NodeId)),
        ACCOUNT => Expr::col((machine::Entity, machine::Column::AccountId)),
        other => {
            return Err(KeelError::validation("keel.error.list.not_filterable")
                .field(format!("filters[{index}].key"))
                .param("field", other));
        }
    };
    let values = values.iter().map(String::as_str);
    match filter.op {
        FilterOp::Eq => Ok(column.is_in(values)),
        FilterOp::Ne => Ok(column.is_not_in(values)),
        _ => Err(KeelError::validation("keel.error.list.list_value_op")
            .field(format!("filters[{index}].op"))
            .param("field", filter.key.as_str())),
    }
}

fn sorted(select: Select<machine::Entity>, sort: Option<&Sort>) -> Select<machine::Entity> {
    let Some(sort) = sort else {
        return select;
    };
    let order = match sort.dir {
        SortDir::Asc => Order::Asc,
        SortDir::Desc => Order::Desc,
    };
    match sort.key.as_str() {
        VCPU => select.order_by(machine::Column::Vcpu, order),
        MEMORY => select.order_by(machine::Column::MemoryMib, order),
        DISK => select.order_by(Expr::cust(DISKS), order),
        _ => select.order_by(machine::Column::Name, order),
    }
}

async fn counted(db: &Db, select: Select<machine::Entity>) -> Result<Totals> {
    let running = State::Running.as_str();
    let whole = |sum: &str| Expr::cust(format!("CAST(COALESCE(SUM({sum}), 0) AS BIGINT)"));
    let (machines, running, vcpu, memory_mib, disk_mib) = select
        .select_only()
        .expr_as(Expr::cust("COUNT(*)"), "machines")
        .expr_as(
            Expr::cust(format!("COUNT(*) FILTER (WHERE {SHOWN} = '{running}')")),
            "running",
        )
        .expr_as(whole(r#""vm_machine"."vcpu""#), "vcpu")
        .expr_as(whole(r#""vm_machine"."memory_mib""#), "memory_mib")
        .expr_as(whole(DISKS), "disk_mib")
        .into_tuple::<(i64, i64, i64, i64, i64)>()
        .one(db)
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
    Ok(Totals {
        machines,
        running,
        vcpu,
        memory_mib,
        disk_mib,
    })
}

async fn disks(db: &Db, machines: &[&str]) -> Result<HashMap<String, i64>> {
    Ok(disk::Entity::find()
        .select_only()
        .column(disk::Column::MachineId)
        .expr_as(
            Expr::cust(r#"CAST(SUM("vm_disk"."size_mib") AS BIGINT)"#),
            "size_mib",
        )
        .filter(disk::Column::MachineId.is_in(machines.iter().copied()))
        .group_by(disk::Column::MachineId)
        .into_tuple::<(String, i64)>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

async fn without_an_owner(db: &Db, machines: &[&str]) -> Result<HashSet<String>> {
    Ok(machine::Entity::find()
        .select_only()
        .column(machine::Column::Id)
        .filter(machine::Column::Id.is_in(machines.iter().copied()))
        .filter(Expr::cust(HAS_NO_OWNER))
        .into_tuple::<String>()
        .all(db)
        .await?
        .into_iter()
        .collect())
}

fn told(open: &row::Model) -> Result<Going> {
    Ok(Going {
        kind: open.kind()?,
        will_stop: open.will_stop(),
    })
}

async fn page(call: &Call<ListQuery>) -> Result<Page<MachineRow>> {
    let level = call.principal().level;
    let query = spec(level).check(call.params().clone())?;
    let db = call.db();
    let mut select = living(call);
    let search = query.search.trim();
    if !search.is_empty() {
        select = select.filter(searched(search));
    }
    for (index, filter) in query.filters.iter().enumerate() {
        select = select.filter(filtered(filter, index)?);
    }
    let totals = counted(db, select.clone()).await?;
    let machines = sorted(select, query.sort.as_ref())
        .order_by_asc(machine::Column::Id)
        .limit(u64::from(query.page_size))
        .offset(u64::from(query.page - 1) * u64::from(query.page_size))
        .all(db)
        .await?;
    let ids: Vec<&str> = machines.iter().map(|machine| machine.id.as_str()).collect();
    let disks = disks(db, &ids).await?;
    let cards = cards(db, &ids).await?;
    let going = operation::open_of(db, &ids).await?;
    let ownerless = without_an_owner(db, &ids).await?;
    let systems = systems(call, &machines).await?;
    let clusters: HashMap<String, String> = if is_admin(call) || machines.is_empty() {
        HashMap::new()
    } else {
        clusters(call)
            .await?
            .into_iter()
            .map(|cluster| (cluster.value, cluster.label))
            .collect()
    };
    let several = clusters.len() > 1;
    let rows = machines
        .iter()
        .map(|machine| {
            let open = going.get(&machine.id);
            Ok(MachineRow {
                id: machine.id.clone(),
                name: machine.name.clone(),
                state: machine.shown()?,
                address: cards
                    .get(&machine.id)
                    .and_then(|cards| first_address(cards)),
                system: system_of(machine, &systems),
                vcpu: machine.vcpu,
                memory: machine.memory_mib.saturating_mul(MIB),
                disk: disks
                    .get(&machine.id)
                    .copied()
                    .unwrap_or_default()
                    .saturating_mul(MIB),
                cluster: several
                    .then(|| clusters.get(&machine.cluster_id).cloned())
                    .flatten(),
                node_id: (level >= Level::Admin).then(|| machine.node_id.clone()),
                account_id: (level >= Level::Reseller).then(|| machine.account_id.clone()),
                operation: open.map(told).transpose()?,
                left_off: LeftOff::of(machine, open),
                owner_gone: ownerless.contains(&machine.id),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let words = Words::of(call)?;
    let total = u64::try_from(totals.machines)
        .map_err(|error| KeelError::internal("keel.error.internal").source(error))?;
    let mut page = Page::new(rows, total).footer(words.say(
        FOOTER,
        &json!({ "machines": totals.machines, "running": totals.running }),
    ));
    page.totals = Some(
        [
            (VCPU, totals.vcpu),
            (MEMORY, totals.memory_mib.saturating_mul(MIB)),
            (DISK, totals.disk_mib.saturating_mul(MIB)),
        ]
        .into_iter()
        .map(|(key, total)| (key.to_owned(), json!(total)))
        .collect(),
    );
    Ok(if several {
        page.columns(PageColumns {
            before: None,
            items: vec![PageColumn {
                key: CLUSTER.to_owned(),
                label: words.say(CLUSTER_COLUMN, &json!({})),
                kind: PageColumnType::Text,
                hidden: false,
            }],
        })
    } else {
        page
    })
}

fn for_an_owner(condition: &str) -> String {
    format!("ownerGone || {condition}")
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<MachineRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, crate::READ)
        .owned::<machine::Entity>()
        .ui(List::new("vm.machine.list.title")
            .search([NAME, ADDRESS])
            .column(
                Column::new(NAME, ColumnType::Link)
                    .to(GET, [("id", "$id")])
                    .plain_if("ownerGone")
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new(STATE, ColumnType::Status)
                    .beside()
                    .map(State::ALL.map(|state| (state.as_str(), state.tone())))
                    .filter_options(State::ALL.map(State::as_str)),
            )
            .column(Column::new(ADDRESS, ColumnType::Text))
            .column(Column::new("system", ColumnType::Text))
            .column(
                Column::new(VCPU, ColumnType::Number)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(
                Column::new(MEMORY, ColumnType::Bytes)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(
                Column::new(DISK, ColumnType::Bytes)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(
                Column::new(NODE, ColumnType::Text)
                    .level(Level::Admin)
                    .filter_remote(NODE_OPTIONS),
            )
            .column(
                Column::new(ACCOUNT, ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote(ACCOUNTS),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .label("vm.machine.create.title")
                    .icon("plus"),
            )
            .action(
                Action::new("history", ActionRole::Child)
                    .screen(EVENTS)
                    .params([(MACHINE_SCOPE, "$id")])
                    .icon("history"),
            )
            .action(
                power::start_action()
                    .params([("id", "$id")])
                    .hidden_if(&for_an_owner(CANNOT_START)),
            )
            .action(
                power::shutdown_action()
                    .params([("id", "$id")])
                    .hidden_if(&for_an_owner(IS_NOT_UP)),
            )
            .action(
                power::restart_action()
                    .params([("id", "$id")])
                    .hidden_if(&for_an_owner(IS_NOT_UP)),
            )
            .action(
                power::stop_action()
                    .params([("id", "$id")])
                    .hidden_if(&for_an_owner(CANNOT_STOP)),
            )
            .action(
                delete_action()
                    .params([("id", "$id")])
                    .hidden_if(&for_an_owner(CANNOT_DELETE)),
            )
            .row_actions(["start", "restart", "shutdown", "stop", "history", "delete"])
            .empty("vm.machine.empty", Some("create"))
            .invalidate_on(["vm.machine.*", ACCOUNT_DELETED]))
        .default_sort(NAME, SortDir::Asc)
        .handler(|call: Call<ListQuery>| async move { page(&call).await })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, crate::READ)
        .owned::<machine::Entity>()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS);
            let mut select = living(&call);
            let search = query.search.trim();
            if !search.is_empty() {
                let pattern = format!("%{}%", escape_like(search));
                select = select.filter(
                    Condition::any()
                        .add(Expr::col(machine::Column::Name).ilike(pattern.as_str()))
                        .add(machine::Column::Id.eq(search)),
                );
            }
            if !query.values.is_empty() {
                select = select
                    .filter(machine::Column::Id.is_in(query.values.iter().map(String::as_str)));
            }
            if let Some(cursor) = &query.cursor {
                select = select.filter(machine::Column::Id.gt(cursor.as_str()));
            }
            let mut rows = select
                .order_by_asc(machine::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| Choice::new(row.id, row.name))
                    .collect(),
                more,
                total: None,
            })
        })
}

pub(crate) fn node_options() -> FunctionDef {
    function::<OptionsQuery, Choices>(NODE_OPTIONS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let nodes = nodes(&call).await?.into_iter();
            let nodes = nodes.map(|node| Choice::new(node.id.to_string(), node.name));
            Ok(offered(call.params(), nodes.collect()))
        })
}
