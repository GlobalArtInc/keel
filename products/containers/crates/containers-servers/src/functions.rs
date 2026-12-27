use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, QueryOrder};
use keel::sdk::system::Texts;

use crate::api::{Reader, is_agent_answering};
use crate::server::{self, STATE_SILENT, STATES};
use crate::words::{moment, note, problem, say, shown_name};

const LIST: &str = "containers.server.list";
const OPTIONS: &str = "containers.server.options";
const CREATE: &str = "containers.server.create";
const DELETE: &str = "containers.server.delete";
const ENGINE_RESTART: &str = "containers.server.engine_restart";
const READ: &str = "containers.server.read";
const MANAGE: &str = "containers.server.manage";
const ONLY_LOCAL: &str = "containers.server.error.only_local";
const MAX_OPTIONS: u32 = 100;
const GIB: f64 = 1_073_741_824.0;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    icon: String,
    state: String,
    state_text: Option<String>,
    address: String,
    engine: Option<String>,
    containers_total: i32,
    cpu: Option<String>,
    memory_used: Option<String>,
    disk_used: Option<String>,
    problem: Option<String>,
    can_restart: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerCreate",
    rename_all = "camelCase"
)]
struct Asked {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerDelete",
    rename_all = "camelCase"
)]
struct Chosen {
    id: String,
}

struct Servers;

#[async_trait]
impl ListSource for Servers {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(server::Entity::find(), call, spec).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let reader = Reader {
            texts: texts.as_ref(),
            lang,
            tz: call.tz(),
            now: call.require::<dyn Clock>()?.now(),
        };
        let mut notes = page.notes;
        for row in &page.data {
            notes.extend(note(row, reader)?);
        }
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let silent = row.state == STATE_SILENT;
                let state_text = row.seen_at.filter(|_| silent).map(|seen| {
                    say(
                        texts.as_ref(),
                        lang,
                        "containers.server.silent_since",
                        json!({ "at": moment(seen, reader) }),
                    )
                });
                let cpu = row.cpu.filter(|_| !silent).map(|cpu| {
                    say(
                        texts.as_ref(),
                        lang,
                        "containers.server.percent",
                        json!({ "value": format!("{cpu:.0}") }),
                    )
                });
                let usage = |used: Option<i64>, total: Option<i64>| {
                    let (used, total) = used.zip(total).filter(|_| !silent)?;
                    Some(say(
                        texts.as_ref(),
                        lang,
                        "containers.server.usage",
                        json!({ "used": gib(used), "total": gib(total) }),
                    ))
                };
                let memory_used = usage(row.memory_used, row.memory_total);
                let disk_used = usage(row.disk_used, row.disk_total);
                Listed {
                    problem: problem(&row, reader),
                    name: shown_name(texts.as_ref(), lang, &row),
                    icon: "server".to_owned(),
                    state_text,
                    engine: engine_of(row.engine.as_deref(), row.engine_version.as_deref()),
                    cpu,
                    memory_used,
                    disk_used,
                    can_restart: is_agent_answering(&row.state),
                    id: row.id,
                    state: row.state,
                    address: row.address,
                    containers_total: row.containers_total,
                }
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes,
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
        .ui(List::new("containers.server.list.title")
            .search(["name", "address"])
            .column(
                Column::new("name", ColumnType::Text)
                    .icon_from("icon")
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        ("new", Tone::Neutral),
                        ("connected", Tone::Success),
                        ("silent", Tone::Danger),
                        ("no_engine", Tone::Warning),
                        ("no_policy", Tone::Warning),
                        ("error", Tone::Danger),
                    ])
                    .filter_options(STATES)
                    .text_from("stateText")
                    .beside()
                    .sortable(),
            )
            .column(Column::new("problem", ColumnType::Text).message())
            .column(Column::new("address", ColumnType::Text).sortable())
            .column(Column::new("engine", ColumnType::Text).sortable())
            .column(
                Column::new("containersTotal", ColumnType::Number)
                    .total(Total::Sum)
                    .sortable(),
            )
            .column(Column::new("cpu", ColumnType::Text).sortable())
            .column(Column::new("memoryUsed", ColumnType::Text).sortable())
            .column(Column::new("diskUsed", ColumnType::Text).sortable())
            .action(
                Action::new("engine_restart", ActionRole::Button)
                    .function(ENGINE_RESTART)
                    .params([("id", "$id")])
                    .icon("rotate-cw")
                    .hidden_if("!canRestart")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["engine_restart"])
            .empty("containers.server.empty", None)
            .invalidate_on(["containers.server.*"]))
        .source(Servers)
}

pub(crate) fn create() -> FunctionDef {
    function::<Asked, Asked>(CREATE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|_: Call<Asked>| async move { Err(KeelError::conflict(ONLY_LOCAL)) })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Chosen, Chosen>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|_: Call<Chosen>| async move { Err(KeelError::conflict(ONLY_LOCAL)) })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let by_values = !query.values.is_empty();
            let limit = if by_values {
                MAX_OPTIONS
            } else {
                query.limit.clamp(1, MAX_OPTIONS)
            } as usize;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let search = query.search.to_lowercase();
            let mut data: Vec<Choice> = server::Entity::find()
                .order_by_asc(server::Column::Id)
                .all(call.db())
                .await?
                .into_iter()
                .filter(|row| {
                    if by_values {
                        query.values.contains(&row.id)
                    } else {
                        query.cursor.as_ref().is_none_or(|cursor| row.id > *cursor)
                    }
                })
                .map(|row| {
                    let name = shown_name(texts.as_ref(), lang, &row);
                    Choice::new(row.id, name)
                })
                .filter(|choice| by_values || choice.label.to_lowercase().contains(&search))
                .collect();
            let more = data.len() > limit;
            data.truncate(limit);
            Ok(Choices {
                data,
                more,
                total: None,
            })
        })
}

fn engine_of(engine: Option<&str>, version: Option<&str>) -> Option<String> {
    let name = match engine? {
        "docker" => "Docker",
        "podman" => "Podman",
        other => other,
    };
    Some(match version {
        Some(version) => format!("{name} {version}"),
        None => name.to_owned(),
    })
}

fn gib(bytes: i64) -> String {
    let value = bytes as f64 / GIB;
    if value >= 100.0 {
        return format!("{value:.0}");
    }
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gib_keeps_one_decimal_below_a_hundred_and_only_when_it_says_something() {
        let bytes = |value: f64| (value * GIB) as i64;
        assert_eq!(gib(bytes(6.1)), "6.1");
        assert_eq!(gib(bytes(16.0)), "16");
        assert_eq!(gib(bytes(148.4)), "148");
    }
}
