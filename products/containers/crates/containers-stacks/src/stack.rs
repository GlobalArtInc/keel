use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel_containers_core::api::Projects;

use crate::entity::stack;

const LIST: &str = "containers.stack.list";
const READ: &str = "containers.stack.read";
const SERVERS: &str = "containers.server.options";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    state: String,
    server_id: String,
    containers: u64,
}

struct Stacks;

#[async_trait]
impl ListSource for Stacks {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(stack::Entity::find(), call, spec).await?;
        let servers: Vec<String> = page
            .data
            .iter()
            .map(|row| row.server_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let counted = call
            .require::<dyn Projects>()?
            .containers(call.db(), &servers)
            .await?;
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let key = (row.server_id, row.name);
                let containers = counted.get(&key).copied().unwrap_or_default();
                let (server_id, name) = key;
                Listed {
                    id: row.id,
                    name,
                    state: row.state,
                    server_id,
                    containers,
                }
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
        .ui(List::new("containers.stack.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        ("draft", Tone::Neutral),
                        ("running", Tone::Success),
                        ("partial", Tone::Warning),
                        ("stopped", Tone::Neutral),
                        ("error", Tone::Danger),
                    ])
                    .filter_options(["draft", "running", "partial", "stopped", "error"])
                    .beside()
                    .sortable(),
            )
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("containers", ColumnType::Number))
            .empty("containers.stack.empty", None)
            .invalidate_on(["containers.stack.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Stacks)
}
