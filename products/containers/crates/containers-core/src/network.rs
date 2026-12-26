use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;

use crate::actions::{NETWORK_CREATE, NETWORK_REMOVE};
use crate::busy::{Busy, of_network};
use crate::entity::network;
use crate::offers;
use crate::text::{notes, on_row, removing, some_names};

const LIST: &str = "containers.network.list";
const READ: &str = "containers.network.read";
const SERVERS: &str = "containers.server.options";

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
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                can_remove: offers::network(&row)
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
            .invalidate_on(["containers.network.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Networks)
}
