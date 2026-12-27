use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::types::Scope;
use keel_system::backup::api::Copies;
use keel_system::tasks::api::waiting;

use super::listed::{Listed, Listing, attempt_of};
use super::row::{Column as Field, Entity, Model, RUNNING};
use super::shelf::label_of;
use super::vault::Vault;
use super::{MISSING, NOT_THERE, SOURCE, TAKE, apart, class_of, making};
use crate::back::Found;
use crate::functions::{bytes, created_at, places, reason, scheduled, stage};
use crate::names;
use crate::parting::{Tally, dated, previewed};
use crate::run::NOT_READY;
use crate::seat::{Attempt, Kept, Voice};
use crate::{COPY_SETTLED, MANAGE, OWN_CHANGES, READ, STATE_ACTIVE};

const LIST: &str = "hosting.backup.database.list";
const RUN: &str = "hosting.backup.database.run";
const DELETE: &str = "hosting.backup.database.delete";
const PREVIEW: &str = "hosting.backup.database.delete.preview";
const DOWNLOAD: &str = "hosting.backup.database.download";
const NONE_STARTED: &str = "hosting.backup.database.none_started";
const CONTENT_TYPE: &str = "application/octet-stream";
const NAME_MAX: usize = 63;
const NAMES_MAX: usize = 1000;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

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
    #[schemars(
        length(min = 1, max = NAMES_MAX),
        inner(length(min = 1, max = NAME_MAX))
    )]
    databases: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Wanted {
    server: Id,
    #[schemars(length(min = 1, max = NAME_MAX))]
    database: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Begun {
    started: u64,
    #[schemars(extend("x-ui" = json!({ "notice": true })))]
    notices: Vec<String>,
}

fn texts_of(ids: &[Id]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

pub(crate) fn list() -> FunctionDef {
    let screen = List::new("hosting.backup.database.list.title")
        .search(["database", "serverName"])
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
            Action::new("download", ActionRole::Download)
                .function(DOWNLOAD)
                .params([("id", "$id")])
                .hidden_if("!available"),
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
        .row_actions(["download", "delete"])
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
    if let Some(name) = chosen.databases.iter().find(|name| name.contains('\0')) {
        return Err(KeelError::validation(NOT_THERE)
            .field("databases")
            .param("database", name.replace('\0', ""))
            .param("server", server.name.as_str()));
    }
    let mut databases: BTreeSet<&String> = chosen.databases.iter().collect();
    let underway = underway(tx, &server.id).await?;
    databases.retain(|database| !underway.contains(*database));
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![TAKE.to_owned()]);
    let mut tasks = Vec::with_capacity(databases.len());
    for database in databases {
        let task = TaskSpec {
            function: TAKE.to_owned(),
            params: json!({ "server": chosen.server, "database": database }),
            principal: principal.clone(),
            class: class_of(&server.id),
            sequence: Vec::new(),
            resumable: false,
            request_id: Some(call.request_id().to_owned()),
        };
        tasks.push(runner.enqueue(tx, task).await?);
    }
    let started = u64::try_from(tasks.len()).unwrap_or(u64::MAX);
    call.after_commit(move |_| async move {
        for task in tasks {
            runner.wake(task).await?;
        }
        Ok(())
    });
    let notices = if started == 0 {
        let texts = call.require::<dyn Texts>()?;
        let notice = texts.text(&call.principal().lang, NONE_STARTED, &Value::Null);
        vec![notice.unwrap_or_else(|| NONE_STARTED.to_owned())]
    } else {
        Vec::new()
    };
    Ok(Begun { started, notices })
}

async fn underway(tx: &Db, server: &str) -> Result<BTreeSet<String>> {
    let mut databases: BTreeSet<String> = waiting(tx, &class_of(server), TAKE)
        .await?
        .iter()
        .filter_map(|params| params["database"].as_str())
        .map(str::to_owned)
        .collect();
    let being_made: Vec<String> = Entity::find()
        .select_only()
        .column(Field::Database)
        .distinct()
        .filter(Field::ServerId.eq(server))
        .filter(Field::State.eq(RUNNING))
        .into_tuple()
        .all(tx)
        .await?;
    databases.extend(being_made);
    Ok(databases)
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
            let Wanted { server, database } = call.params();
            making::take(&call, server, database).await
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

async fn finished(db: &Db, id: &Id) -> Result<Model> {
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
