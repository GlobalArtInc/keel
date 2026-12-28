use keel::prelude::*;
use keel::sdk::system::{SecretCipher, Texts};
use keel_containers_core::api::{Present, Underway};
use keel_containers_servers::api::Server;

use crate::check::{Checked, applied_of, look};
use crate::deeds::is_startable;
use crate::draft::{Pick, find, is_only_draft, server_of};
use crate::entity::{file, variable};
use crate::opens::nowhere;
use crate::sight::Sight;
use crate::state::{UNKNOWN, state_of, words};
use crate::stored::{Stored, text};
use crate::websites;

const GET: &str = "containers.stack.get";
const PLAN: &str = "containers.stack.plan";
pub(crate) const READ: &str = "containers.stack.read";
const LOCAL_NAME: &str = "containers.server.local_name";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStack",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    server: String,
    server_name: String,
    name: String,
    state: &'static str,
    error: Option<String>,
    revision: i64,
    applied: bool,
    file: String,
    applied_file: Option<String>,
    variables: Vec<VariableRow>,
    files: Vec<FileRow>,
    containers: Vec<MemberRow>,
    volumes: Vec<String>,
    operation: Option<OperationRow>,
    can_start: bool,
    can_stop: bool,
    can_restart: bool,
    can_remove: bool,
    can_delete: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackVariable",
    rename_all = "camelCase"
)]
struct VariableRow {
    name: String,
    value: Option<String>,
    secret: bool,
    set: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackFile",
    rename_all = "camelCase"
)]
struct FileRow {
    name: String,
    content: Option<String>,
    size: i64,
    secret: bool,
    set: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackMember",
    rename_all = "camelCase"
)]
struct MemberRow {
    id: String,
    name: String,
    service: Option<String>,
    status: String,
    health: Option<String>,
    cpu: Option<f32>,
    memory_used: Option<i64>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackOperation")]
struct OperationRow {
    task: String,
    function: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackPlan")]
struct Planned {
    revision: i64,
    plan: Option<String>,
    checked: Checked,
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = find(call.db(), &call.params().id).await?;
            let server = server_of(&call, &row).await?;
            let sight = Sight::of(&call, &server, Some(&row.id)).await?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let stored = Stored::load(call.db(), &row.id, cipher).await?;
            let applied = applied_of(&call, &row).await?;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let members = sight.members(&row.name);
            let is_free = !sight.is_busy(&row.name);
            let may_act = is_free && sight.is_connected;
            let is_running = members
                .iter()
                .any(|one| one.is_running && one.status != UNKNOWN);
            let is_down = members
                .iter()
                .any(|one| is_startable(one, applied.restart(one.service.as_deref())));
            let is_draft = is_only_draft(&row) && members.is_empty();
            let underway = sight.underway.is_some();
            let error = row.error.as_deref();
            let files = stored.files.into_iter().map(file_row);
            Ok(Shown {
                server_name: name_of(&server, texts.as_ref(), lang),
                state: state_of(&row.state, row.expected, &members, underway),
                error: error.map(|error| words(&row.id, error, texts.as_ref(), lang)),
                volumes: applied.volumes(),
                containers: members.into_iter().map(member).collect(),
                applied: row.applied_sealed.is_some(),
                applied_file: applied.file,
                variables: stored.variables.into_iter().map(variable_row).collect(),
                files: files.collect::<Result<_>>()?,
                operation: sight.underway.map(operation),
                can_start: may_act && is_down,
                can_stop: may_act && is_running,
                can_restart: may_act && is_running,
                can_remove: may_act && !is_draft,
                can_delete: is_free && is_draft,
                id: row.id,
                server: row.server_id,
                name: row.name,
                revision: row.revision,
                file: row.file,
            })
        })
}

pub(crate) fn plan() -> FunctionDef {
    function::<Pick, Planned>(PLAN)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = find(call.db(), &call.params().id).await?;
            let server = server_of(&call, &row).await?;
            let sight = Sight::of(&call, &server, Some(&row.id)).await?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let stored = Stored::load(call.db(), &row.id, cipher).await?;
            let applied = stored.applied(&row)?;
            let looked = look(stored.text(&row)?, applied, row.expected, sight).await?;
            let nowhere = nowhere(&call, &server, &looked).await?;
            let looked = websites::asked(&call, call.db(), &server, looked).await?;
            let looked = looked.blocked_by(nowhere);
            Ok(Planned {
                revision: row.revision,
                plan: looked.plan(&row.id, row.revision)?,
                checked: looked.checked,
            })
        })
}

fn name_of(server: &Server, texts: &dyn Texts, lang: &str) -> String {
    let local = server
        .local
        .then(|| texts.text(lang, LOCAL_NAME, &json!({})));
    local.flatten().unwrap_or_else(|| server.name.clone())
}

fn variable_row(row: variable::Model) -> VariableRow {
    VariableRow {
        secret: row.sealed.is_some(),
        set: true,
        name: row.name,
        value: row.value,
    }
}

fn file_row(row: file::Model) -> Result<FileRow> {
    Ok(FileRow {
        name: row.name,
        size: row.size,
        secret: row.secret,
        set: true,
        content: if row.secret {
            None
        } else {
            Some(text(row.content)?)
        },
    })
}

fn member(one: &Present) -> MemberRow {
    MemberRow {
        id: one.id.clone(),
        name: one.name.clone(),
        service: one.service.clone(),
        status: one.status.clone(),
        health: one.health.clone(),
        cpu: one.cpu,
        memory_used: one.memory_used,
    }
}

fn operation(underway: Underway) -> OperationRow {
    OperationRow {
        task: underway.task,
        function: underway.function,
    }
}
