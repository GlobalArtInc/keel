use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::Texts;

use crate::actions::{IMAGE_PULL, IMAGE_REMOVE};
use crate::busy::{self, Busy};
use crate::entity::image;
use crate::offers::{self, OpenServers};
use crate::text::{notes, on_row, removing, say, some_names};

const LIST: &str = "containers.image.list";
const READ: &str = "containers.image.read";
const SERVERS: &str = "containers.server.options";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersImageRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    repository: String,
    server_id: String,
    state: String,
    containers: Option<Vec<String>>,
    size: i64,
    update_tag: Option<String>,
    can_remove: bool,
}

struct Images;

#[async_trait]
impl ListSource for Images {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(image::Entity::find(), call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let busy = Busy::now(call).await?;
        let open = OpenServers::now(call).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                can_remove: offers::image(&row)
                    && open.has(&row.server_id)
                    && !busy.holds_any(&row.server_id, &busy::names_of(&row)),
                repository: match (row.repository.as_str(), row.tag) {
                    ("", _) => say(texts.as_ref(), lang, "containers.image.unnamed", json!({})),
                    (repository, Some(tag)) => format!("{repository}:{tag}"),
                    (repository, None) => repository.to_owned(),
                },
                id: row.id,
                server_id: row.server_id,
                state: row.state,
                containers: some_names(row.used_by.0),
                size: row.size,
                update_tag: row.update_tag,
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
        .ui(List::new("containers.image.list.title")
            .search(["repository", "tag"])
            .column(
                Column::new("repository", ColumnType::Text)
                    .sortable()
                    .primary(),
            )
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        ("used", Tone::Success),
                        ("unused", Tone::Neutral),
                        ("ready", Tone::Info),
                        ("kept", Tone::Info),
                    ])
                    .filter_options(["used", "unused", "ready", "kept"])
                    .sortable(),
            )
            .column(Column::new("containers", ColumnType::Text))
            .column(
                Column::new("size", ColumnType::Bytes)
                    .total(Total::Sum)
                    .sortable(),
            )
            .column(Column::new("updateTag", ColumnType::Tag).sortable())
            .action(
                Action::new("pull", ActionRole::Button)
                    .screen(IMAGE_PULL)
                    .icon("download"),
            )
            .action(
                on_row("remove", IMAGE_REMOVE, "trash", "!canRemove")
                    .confirm_with(removing("repository", false)),
            )
            .row_actions(["remove"])
            .empty("containers.image.empty", Some("pull"))
            .invalidate_on(["containers.image.*", "containers.server.*"]))
        .default_sort("repository", SortDir::Asc)
        .source(Images)
}
