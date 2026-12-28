use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::NodeHold;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use keel::sdk::system::Texts;
use keel_containers_core::api::{Known, Present, Projects, known, notes, stacks_underway};
use keel_containers_servers::api::blocking_hold;

use crate::draft::SAVE;
use crate::entity::listing;
use crate::page::READ;
use crate::sight::is_member;
use crate::state::{state_of, words};

const LIST: &str = "containers.stack.list";
const SERVERS: &str = "containers.server.options";
const HOLD: &str = "containers.stacks";
const HELD: &str = "containers.server.held.stacks";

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
    state: &'static str,
    note: Option<String>,
    server_id: String,
    containers: u64,
}

struct Stacks;

#[async_trait]
impl ListSource for Stacks {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(listing::Entity::find(), call, spec).await?;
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
        let mut views: BTreeMap<&str, Known> = BTreeMap::new();
        for server in &servers {
            views.insert(server, known(call, server).await?);
        }
        let ids: Vec<String> = page.data.iter().map(|row| row.id.clone()).collect();
        let underway = stacks_underway(call, &ids).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let view = views.get(row.server_id.as_str());
                let present = view.into_iter().flat_map(|view| &view.containers);
                let members: Vec<&Present> =
                    present.filter(|one| is_member(one, &row.name)).collect();
                let is_underway = underway.contains_key(&row.id);
                let state = state_of(&row.state, row.expected, &members, is_underway);
                let error = row.error.as_deref();
                let note = error.map(|error| words(&row.id, error, texts.as_ref(), lang));
                let key = (row.server_id, row.name);
                let containers = counted.get(&key).copied().unwrap_or_default();
                let (server_id, name) = key;
                Listed {
                    id: row.id,
                    name,
                    state,
                    note,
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
        .ui(List::new("containers.stack.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        ("draft", Tone::Neutral),
                        ("working", Tone::Info),
                        ("running", Tone::Success),
                        ("partial", Tone::Warning),
                        ("stopped", Tone::Neutral),
                        ("error", Tone::Danger),
                        ("unknown", Tone::Warning),
                    ])
                    .beside(),
            )
            .column(Column::new("note", ColumnType::Text).message())
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("containers", ColumnType::Number))
            .action(
                Action::new("create", ActionRole::New)
                    .screen(SAVE)
                    .icon("plus"),
            )
            .empty("containers.stack.empty", Some("create"))
            .invalidate_on([
                "containers.stack.*",
                "containers.container.*",
                "containers.server.*",
            ]))
        .default_sort("name", SortDir::Asc)
        .source(Stacks)
}

pub(crate) fn hold() -> NodeHold {
    blocking_hold(HOLD, HELD, |db, server| async move {
        let stacks = listing::Entity::find().filter(listing::Column::ServerId.eq(server));
        Ok(stacks.count(&db).await?)
    })
}
