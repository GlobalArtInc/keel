use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;

use crate::entity::network;
use crate::text::some_names;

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
}

struct Networks;

#[async_trait]
impl ListSource for Networks {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(network::Entity::find(), call, spec).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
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
            notes: page.notes,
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
            .empty("containers.network.empty", None)
            .invalidate_on(["containers.network.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Networks)
}
