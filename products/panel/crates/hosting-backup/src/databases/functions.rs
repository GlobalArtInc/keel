use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_system::backup::api::Copies;

use super::fit::{PREVIEW as RESTORE_PREVIEW, Pick};
use super::listed::{Listed, Listing, attempt_of};
use super::returning::RESTORE;
use super::row::{Column as Field, Entity, Model};
use super::shelf::label_of;
use super::start::{Begun, enqueued, wake_after_commit};
use super::vault::Vault;
use super::{
    MISSING, NAME_MAX, NAMES_MAX, NOT_THERE, SCOPE_DATABASE, SCOPE_SERVER, SOURCE, TAKE, apart,
    making,
};
use crate::back::Found;
use crate::functions::{bytes, created_at, places, reason, scheduled, stage};
use crate::names;
use crate::parting::{Tally, dated, previewed};
use crate::run::NOT_READY;
use crate::seat::{Attempt, Kept, Voice};
use crate::{COPY_SETTLED, MANAGE, OWN_CHANGES, READ, STATE_ACTIVE};

pub(crate) const LIST: &str = "hosting.backup.database.list";
pub(crate) const RUN: &str = "hosting.backup.database.run";
const DELETE: &str = "hosting.backup.database.delete";
const PREVIEW: &str = "hosting.backup.database.delete.preview";
const DOWNLOAD: &str = "hosting.backup.database.download";
const NONE_STARTED: &str = "hosting.backup.database.none_started";
const NONE_NAMED: &str = "hosting.backup.database.error.none";
const CONTENT_TYPE: &str = "application/octet-stream";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Unwanted {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
    #[serde(default)]
    everywhere: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Chosen {
    server: Id,
    #[serde(default)]
    #[schemars(length(max = NAMES_MAX), inner(length(min = 1, max = NAME_MAX)))]
    databases: Vec<String>,
    #[serde(default)]
    #[schemars(length(min = 1, max = NAME_MAX))]
    database: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Wanted {
    server: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    database: String,
    #[serde(default)]
    scheduled: bool,
}

fn texts_of(ids: &[Id]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

pub(crate) fn list() -> FunctionDef {
    let screen = List::new("hosting.backup.database.list.title")
        .search(["database", "serverName"])
        .scope([SCOPE_SERVER, SCOPE_DATABASE])
        .column(
            Column::new("database", ColumnType::Text)
                .icon_from("icon")
                .sortable()
                .primary(),
        )
        .column(Column::new("serverName", ColumnType::Text).sortable())
        .column(Column::new("owner", ColumnType::Text))
        .column(created_at())
        .column(stage())
        .column(places())
        .column(reason())
        .column(bytes())
        .column(scheduled())
        .action(
            Action::new("copy", ActionRole::New)
                .function(RUN)
                .params([
                    ("server", "$screen.params.server"),
                    ("database", "$screen.params.database"),
                ])
                .icon("plus"),
        )
        .action(
            Action::new("download", ActionRole::Download)
                .function(DOWNLOAD)
                .params([("id", "$id")])
                .hidden_if("!available"),
        )
        .action(
            Action::new("restore", ActionRole::Button)
                .function(RESTORE)
                .params([("id", "$id")])
                .icon("history")
                .hidden_if("!available")
                .confirm_with(ConfirmDetails {
                    destructive: false,
                    items: Some("database".to_owned()),
                    input: None,
                    from: Some(RESTORE_PREVIEW.to_owned()),
                }),
        )
        .action(
            Action::new("delete", ActionRole::Delete)
                .function(DELETE)
                .confirm_with(ConfirmDetails {
                    destructive: true,
                    items: Some("database".to_owned()),
                    input: Some(ConfirmInput::Count),
                    from: Some(PREVIEW.to_owned()),
                }),
        )
        .action(Action::new("refresh", ActionRole::Refresh))
        .row_actions(["download", "restore", "delete"])
        .empty("hosting.backup.database.empty", None)
        .invalidate_on([OWN_CHANGES, COPY_SETTLED]);
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(screen)
        .default_sort("createdAt", SortDir::Desc)
        .source(Listing)
}

pub(crate) fn run() -> FunctionDef {
    function::<Chosen, Begun>(RUN)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Chosen>| async move { started(&call).await })
}

async fn started(call: &Call<Chosen>) -> Result<Begun> {
    let chosen = call.params();
    let tx = call.tx()?;
    let server = making::known(call, &chosen.server.to_string()).await?;
    let named: Vec<String> = chosen
        .databases
        .iter()
        .chain(&chosen.database)
        .cloned()
        .collect();
    if let Some(name) = with_a_nul(&named) {
        return Err(KeelError::validation(NOT_THERE)
            .field("databases")
            .param("database", name)
            .param("server", server.name.as_str()));
    }
    if named.is_empty() {
        return Err(KeelError::validation(NONE_NAMED).field("databases"));
    }
    let databases: BTreeSet<String> = named.into_iter().collect();
    let tasks = enqueued(call, tx, &server.id, databases, false).await?;
    let begun = Begun::of(call, &tasks, NONE_STARTED)?;
    wake_after_commit(call, tasks)?;
    Ok(begun)
}

pub(super) fn with_a_nul(names: &[String]) -> Option<String> {
    let name = names.iter().find(|name| name.contains('\0'))?;
    Some(name.replace('\0', ""))
}

pub(crate) fn take() -> FunctionDef {
    function::<Wanted, Model>(TAKE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .unowned()
        .internal()
        .class(SOURCE)
        .handler(|call: Call<Wanted>| async move {
            let Wanted {
                server,
                database,
                scheduled,
            } = call.params();
            making::take(&call, server, database, *scheduled).await
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Unwanted, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Unwanted>| async move {
            let params = call.params();
            let deleted = apart::delete(&call, &texts_of(&params.ids), params.everywhere).await?;
            Ok(Deleted { deleted })
        })
}

pub(crate) fn preview() -> FunctionDef {
    function::<Batch, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<Batch>| async move {
            let ids = texts_of(&call.params().ids);
            let db = call.db();
            let rows = Entity::find()
                .filter(Field::Id.is_in(&ids))
                .order_by_asc(Field::Database)
                .order_by_desc(Field::CreatedAt)
                .all(db)
                .await?;
            let copies = call.require::<dyn Copies>()?;
            let kept = Kept::of(db, copies.as_ref(), SOURCE, &ids).await?;
            let voice = Voice::of(&call).await?;
            let attempts: Vec<Attempt> = rows.iter().map(attempt_of).collect();
            let mut tally = Tally::default();
            for attempt in &attempts {
                tally.add(&voice, kept.seat(attempt));
            }
            let tz = call.tz();
            let items = rows
                .iter()
                .map(|row| dated(&label_of(row), row.created_at, tz))
                .collect();
            Ok(previewed(&voice, &tally, items))
        })
}

pub(crate) fn download() -> FunctionDef {
    function::<Pick, DownloadFile>(DOWNLOAD)
        .access(Level::Admin, READ)
        .unowned()
        .download(|call: Call<Pick>| async move {
            let row = finished(call.db(), &call.params().id).await?;
            let name = names::dump_download_of(&row.database, row.created_at);
            let path = call.require::<Vault>()?.path(&row.file)?;
            let path = row.local.then_some(path);
            let download = match Found::among(&call, SOURCE, &row.id, path).await? {
                Found::Here(path) => Download::file(name, CONTENT_TYPE, path),
                Found::Stored { copy, .. } => {
                    let copies = call.require::<dyn Copies>()?;
                    let opened = copies.open(call.db(), copy).await?;
                    Download::new(name, CONTENT_TYPE, opened.body).sized(opened.size)
                }
            };
            Ok(download.into())
        })
}

pub(super) async fn finished(db: &Db, id: &Id) -> Result<Model> {
    let row = Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(MISSING).param("id", id.to_string()))?;
    if row.state == STATE_ACTIVE {
        Ok(row)
    } else {
        Err(KeelError::conflict(NOT_READY).param("id", id.to_string()))
    }
}
