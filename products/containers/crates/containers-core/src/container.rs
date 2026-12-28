use std::collections::HashMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::Texts;

use crate::actions::{
    REMOVE, REMOVE_PREVIEW, RESTART, REVERT, REVERT_PREVIEW, START, STOP, UPDATE,
};
use crate::api::Projects;
use crate::busy::Busy;
use crate::create::CREATE;
use crate::entity::{Reasons, container};
use crate::offers::{self, Offers, OpenServers};
use crate::page;
use crate::text::{notes, on_row, removing, say};

const LIST: &str = "containers.container.list";
pub(crate) const READ: &str = "containers.container.read";
const SERVERS: &str = "containers.server.options";
const FOREIGN_NOTE: &str = "containers.container.foreign";
const COUNTING: &str = "…";

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    status: String,
    server_id: String,
    project: Option<String>,
    image: String,
    cpu: Option<String>,
    memory_used: Option<i64>,
    address: Option<String>,
    update_tag: Option<String>,
    note: Option<String>,
    can_start: bool,
    can_stop: bool,
    can_restart: bool,
    can_remove: bool,
    can_update: bool,
    can_revert: bool,
}

struct Containers;

#[async_trait]
impl ListSource for Containers {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(container::Entity::find(), call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let busy = Busy::now(call).await?;
        let open = OpenServers::now(call).await?;
        let offered = |row: &container::Model| {
            if !open.has(&row.server_id) || busy.holds_container(row) {
                Offers::default()
            } else {
                offers::container(row)
            }
        };
        let data = page
            .data
            .into_iter()
            .map(|row| (offered(&row), row))
            .map(|(may, row)| Listed {
                can_start: may.start,
                can_stop: may.stop,
                can_restart: may.restart,
                can_remove: may.remove,
                can_update: may.update,
                can_revert: may.revert,
                note: note(&row, texts.as_ref(), lang),
                cpu: load(&row, texts.as_ref(), lang),
                id: row.id,
                name: row.name,
                status: row.status,
                server_id: row.server_id,
                project: row.project,
                image: row.image,
                memory_used: row.memory_used,
                address: row.address,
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

fn load(row: &container::Model, texts: &dyn Texts, lang: &str) -> Option<String> {
    let Some(cpu) = row.cpu else {
        let is_counting = row.running && row.memory_used.is_some();
        return is_counting.then(|| COUNTING.to_owned());
    };
    let value = json!({ "value": format!("{cpu:.0}") });
    Some(say(texts, lang, "containers.container.percent", value))
}

pub(crate) fn note(row: &container::Model, texts: &dyn Texts, lang: &str) -> Option<String> {
    let spoken = |reasons: &Reasons| {
        let told: Vec<String> = reasons
            .0
            .iter()
            .map(|reason| reason.spoken(texts, lang))
            .collect();
        (!told.is_empty()).then(|| told.join("; "))
    };
    if let Some(problems) = spoken(&row.problems) {
        return Some(problems);
    }
    if row.kind == offers::VIOLATOR
        && let Some(why) = spoken(&row.reasons)
    {
        return Some(capitalized(&why));
    }
    (row.kind == offers::FOREIGN).then(|| say(texts, lang, FOREIGN_NOTE, json!({})))
}

fn capitalized(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    first.chain(rest).collect()
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.container.list.title")
            .search(["name", "image", "project"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(page::GET, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("status", ColumnType::Status)
                    .map([
                        ("created", Tone::Neutral),
                        ("running", Tone::Success),
                        ("restarting", Tone::Danger),
                        ("paused", Tone::Warning),
                        ("stopped", Tone::Neutral),
                        ("failed", Tone::Danger),
                        ("violates", Tone::Warning),
                        ("unknown", Tone::Warning),
                    ])
                    .filter_options([
                        "created",
                        "running",
                        "restarting",
                        "paused",
                        "stopped",
                        "failed",
                        "violates",
                        "unknown",
                    ])
                    .beside()
                    .sortable(),
            )
            .column(Column::new("note", ColumnType::Text).message())
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("project", ColumnType::Text).sortable())
            .column(Column::new("image", ColumnType::Text).sortable())
            .column(Column::new("cpu", ColumnType::Text).sortable())
            .column(
                Column::new("memoryUsed", ColumnType::Bytes)
                    .total(Total::Sum)
                    .sortable(),
            )
            .column(
                Column::new("address", ColumnType::Text)
                    .empty_text("containers.container.not_published")
                    .sortable(),
            )
            .column(Column::new("updateTag", ColumnType::Tag).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(on_row("start", START, "play", "!canStart"))
            .action(on_row("stop", STOP, "power", "!canStop").confirm())
            .action(on_row("restart", RESTART, "rotate-cw", "!canRestart").confirm())
            .action(on_row("update", UPDATE, "download", "!canUpdate").confirm())
            .action(
                on_row("revert", REVERT, "undo-2", "!canRevert").confirm_with(ConfirmDetails {
                    from: Some(REVERT_PREVIEW.to_owned()),
                    ..ConfirmDetails::default()
                }),
            )
            .action(
                on_row("remove", REMOVE, "trash", "!canRemove").confirm_with(ConfirmDetails {
                    from: Some(REMOVE_PREVIEW.to_owned()),
                    ..removing("name", false)
                }),
            )
            .row_actions(["restart", "start", "stop", "update", "revert", "remove"])
            .empty("containers.container.empty", Some("create"))
            .invalidate_on(["containers.container.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Containers)
}

pub(crate) struct Lookup;

#[async_trait]
impl Projects for Lookup {
    async fn containers(
        &self,
        db: &Db,
        servers: &[String],
    ) -> Result<HashMap<(String, String), u64>> {
        if servers.is_empty() {
            return Ok(HashMap::new());
        }
        let counted = container::Entity::find()
            .select_only()
            .column(container::Column::ServerId)
            .column(container::Column::Project)
            .column_as(container::Column::Id.count(), "count")
            .filter(container::Column::ServerId.is_in(servers.iter().map(String::as_str)))
            .filter(container::Column::Project.is_not_null())
            .group_by(container::Column::ServerId)
            .group_by(container::Column::Project)
            .into_tuple::<(String, String, i64)>()
            .all(db)
            .await?;
        Ok(counted
            .into_iter()
            .map(|(server, project, count)| {
                ((server, project), u64::try_from(count).unwrap_or_default())
            })
            .collect())
    }
}
