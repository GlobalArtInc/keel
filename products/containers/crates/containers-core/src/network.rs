use keel::prelude::*;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel_containers_servers::api::Servers;

use crate::actions::{FIELD_SERVER, NETWORK_CREATE, NETWORK_REMOVE, SERVERS};
use crate::busy::{Busy, of_network};
use crate::entity::network;
use crate::offers::{self, OpenServers};
use crate::text::{notes, on_row, removing, some_names};

pub(crate) const OPTIONS: &str = "containers.network.options";
const LIST: &str = "containers.network.list";
const READ: &str = "containers.network.read";
const MAX_OPTIONS: u32 = 100;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersNetworkRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    server_id: String,
    driver: String,
    subnet: Option<String>,
    containers: Option<Vec<String>>,
    can_remove: bool,
}

struct Networks;

#[async_trait]
impl ListSource for Networks {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(network::Entity::find(), call, spec).await?;
        let busy = Busy::now(call).await?;
        let open = OpenServers::now(call).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                can_remove: offers::network(&row)
                    && open.has(&row.server_id)
                    && !busy.holds(&row.server_id, &of_network(&row.name)),
                id: row.id,
                name: row.name,
                server_id: row.server_id,
                driver: row.driver,
                subnet: row.subnet,
                containers: some_names(row.used_by.0),
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: notes(call, page.notes).await?,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.network.list.title")
            .search(["name", "subnet"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("driver", ColumnType::Text).sortable())
            .column(Column::new("subnet", ColumnType::Text).sortable())
            .column(Column::new("containers", ColumnType::Text))
            .action(
                Action::new("create", ActionRole::New)
                    .screen(NETWORK_CREATE)
                    .icon("plus"),
            )
            .action(
                on_row("remove", NETWORK_REMOVE, "trash", "!canRemove")
                    .confirm_with(removing("name", false)),
            )
            .row_actions(["remove"])
            .empty("containers.network.empty", Some("create"))
            .invalidate_on(["containers.network.*", "containers.server.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Networks)
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let asked = query.scope.get(FIELD_SERVER).and_then(Value::as_str);
            let server = match asked.filter(|id| !id.is_empty()) {
                Some(id) => Some(id.to_owned()),
                None => {
                    let local = call.require::<dyn Servers>()?.local(call.db()).await?;
                    local.map(|server| server.id)
                }
            };
            let Some(server) = server else {
                return Ok(Choices {
                    data: Vec::new(),
                    more: false,
                    total: None,
                });
            };
            let mut select = network::Entity::find()
                .filter(network::Column::ServerId.eq(server))
                .filter(network::Column::Own.eq(true));
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select =
                        select.filter(Expr::col(network::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(network::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                let values = query.values.iter().map(String::as_str);
                select = select.filter(network::Column::Id.is_in(values));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(network::Column::Id)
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
