use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;

use crate::entity::volume;
use crate::text::some_names;

const LIST: &str = "containers.volume.list";
const READ: &str = "containers.volume.read";
const SERVERS: &str = "containers.server.options";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersVolumeRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    server_id: String,
    containers: Option<Vec<String>>,
    size: Option<i64>,
}

struct Volumes;

#[async_trait]
impl ListSource for Volumes {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(volume::Entity::find(), call, spec).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                id: row.id,
                name: row.name,
                server_id: row.server_id,
                containers: some_names(row.used_by.0),
                size: row.size,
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
        .ui(List::new("containers.volume.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("containers", ColumnType::Text))
            .column(Column::new("size", ColumnType::Bytes).sortable())
            .empty("containers.volume.empty", None)
            .invalidate_on(["containers.volume.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Volumes)
}
