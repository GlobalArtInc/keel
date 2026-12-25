use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, ModelTrait, QueryFilter, QuerySelect, Set,
    SqlErr,
};
use keel::sdk::serde_json;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, SecretCipher};
use keel_containers_servers::api::Servers;

use crate::check::{Checked, ERROR_READER, Text, check as run};
use crate::entity::stack;
use crate::given::{Draft, Fate, Given};
use crate::stored::{Stored, text, write_files, write_variables};

const CHECK: &str = "containers.stack.check";
pub(crate) const SAVE: &str = "containers.stack.save";
const GET: &str = "containers.stack.get";
const DELETE: &str = "containers.stack.delete";
const READ: &str = "containers.stack.read";
const MANAGE: &str = "containers.stack.manage";
const DRAFT: &str = "draft";
const ID_MAX: usize = 64;
const ERROR_SERVER: &str = "containers.stack.error.server";
const ERROR_MOVED: &str = "containers.stack.error.moved";
const ERROR_RENAMED: &str = "containers.stack.error.renamed";
const ERROR_EXISTS: &str = "containers.stack.error.exists";
const ERROR_REVISION: &str = "containers.stack.error.revision";
const ERROR_CHANGED: &str = "containers.stack.error.changed";
const ERROR_APPLIED: &str = "containers.stack.error.applied";

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackSave",
    rename_all = "camelCase"
)]
struct StackSave {
    #[serde(flatten)]
    draft: Draft,
    revision: Option<i64>,
    #[serde(default)]
    #[schemars(skip)]
    checked: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersStackSaved",
    rename_all = "camelCase"
)]
struct Saved {
    id: String,
    revision: i64,
    #[schemars(with = "Checked")]
    checked: Value,
}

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
    name: String,
    state: String,
    error: Option<String>,
    revision: i64,
    applied: bool,
    file: String,
    variables: Vec<VariableRow>,
    files: Vec<FileRow>,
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
    rename = "ContainersStackDeleted",
    rename_all = "camelCase"
)]
struct Deleted {
    deleted: u64,
}

pub(crate) fn check() -> FunctionDef {
    function::<Draft, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::Admin, MANAGE)
        .key("stack")
        .unowned()
        .handler(|call: Call<Draft>| async move {
            if !call.principal().scope.admits_write() {
                return Err(
                    KeelError::forbidden("keel.error.token_read_only").param("function", CHECK)
                );
            }
            let draft = call.params();
            draft.admit()?;
            let current = found(call.db(), draft).await?;
            examine(&call, draft, current.as_ref()).await
        })
}

pub(crate) fn save() -> FunctionDef {
    function::<StackSave, Saved>(SAVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("stack")
        .unowned()
        .handler(|call: Call<StackSave>| async move {
            let StackSave {
                draft,
                revision,
                checked,
            } = call.params();
            let checked = checked
                .clone()
                .ok_or_else(|| KeelError::internal(ERROR_READER))?;
            let db = call.tx()?;
            let current = match &draft.stack {
                Some(id) => Some(locked(db, id).await?),
                None => None,
            };
            if let Some(current) = &current {
                refuse_revision(current, *revision)?;
            }
            let stored = settle(&call, draft, current.as_ref()).await?;
            let given = draft.given(&stored)?;
            let named = names_of(&given, &stored);
            let now = call.require::<dyn Clock>()?.now();
            let row = match current {
                Some(current) => {
                    let next = current.revision + 1;
                    let mut row: stack::ActiveModel = current.into();
                    row.name = Set(draft.name.clone());
                    row.file = Set(draft.file.clone());
                    row.revision = Set(next);
                    row.updated_at = Set(now);
                    row.update(db).await
                }
                None => {
                    stack::ActiveModel {
                        id: Set(Id::generate().to_string()),
                        server_id: Set(draft.server.clone()),
                        name: Set(draft.name.clone()),
                        file: Set(draft.file.clone()),
                        applied_sealed: Set(None),
                        state: Set(DRAFT.to_owned()),
                        error: Set(None),
                        revision: Set(1),
                        created_at: Set(now),
                        updated_at: Set(now),
                    }
                    .insert(db)
                    .await
                }
            }
            .map_err(|error| taken_or(error, &draft.name))?;
            let cipher = call.require::<dyn SecretCipher>()?;
            write_variables(db, &row.id, &given.variables, cipher.as_ref()).await?;
            write_files(db, &row.id, &given.files, cipher.as_ref()).await?;
            tell(&call, &row, named)?;
            Ok(Saved {
                id: row.id,
                revision: row.revision,
                checked,
            })
        })
}

pub(crate) async fn look(call: Call<Value>) -> Result<Before> {
    let given: StackSave = serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))?;
    let draft = &given.draft;
    draft.admit()?;
    let current = found(call.db(), draft).await?;
    if let Some(current) = &current {
        refuse_revision(current, given.revision)?;
    }
    let checked = examine(&call, draft, current.as_ref()).await?;
    checked.refuse_unsaved()?;
    Ok(Before::Enrich(json!({ "checked": checked })))
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = stack::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let cipher = call.require::<dyn SecretCipher>()?;
            let stored = Stored::load(call.db(), &row.id, cipher).await?;
            let variables = stored
                .variables
                .into_iter()
                .map(|variable| VariableRow {
                    secret: variable.sealed.is_some(),
                    set: true,
                    name: variable.name,
                    value: variable.value,
                })
                .collect();
            let files = stored
                .files
                .into_iter()
                .map(|file| {
                    Ok(FileRow {
                        name: file.name,
                        size: file.size,
                        secret: file.secret,
                        set: true,
                        content: if file.secret {
                            None
                        } else {
                            Some(text(file.content)?)
                        },
                    })
                })
                .collect::<Result<_>>()?;
            Ok(Shown {
                id: row.id,
                server: row.server_id,
                name: row.name,
                state: row.state,
                error: row.error,
                revision: row.revision,
                applied: row.applied_sealed.is_some(),
                file: row.file,
                variables,
                files,
            })
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Pick, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let db = call.tx()?;
            let row = locked(db, &call.params().id).await?;
            if !is_only_draft(&row) {
                return Err(KeelError::conflict(ERROR_APPLIED).param("name", row.name));
            }
            Ok(Deleted {
                deleted: row.delete(db).await?.rows_affected,
            })
        })
}

async fn found(db: &Db, draft: &Draft) -> Result<Option<stack::Model>> {
    let Some(id) = &draft.stack else {
        return Ok(None);
    };
    let row = stack::Entity::find_by_id(id.as_str()).one(db).await?;
    row.map(Some).ok_or_else(not_found)
}

async fn examine<P>(
    call: &Call<P>,
    draft: &Draft,
    current: Option<&stack::Model>,
) -> Result<Checked> {
    let stored = settle(call, draft, current).await?;
    let given = draft.given(&stored)?;
    let applied = current
        .and_then(|current| current.applied_sealed.as_ref())
        .map(|sealed| stored.snapshot(sealed))
        .transpose()?;
    let text = Text {
        name: draft.name.clone(),
        text: draft.file.clone(),
        variables: given
            .variables
            .into_iter()
            .map(|taken| taken.item)
            .collect(),
        files: given.files.into_iter().map(|taken| taken.item).collect(),
    };
    run(text, applied).await
}

async fn settle<P>(
    call: &Call<P>,
    draft: &Draft,
    current: Option<&stack::Model>,
) -> Result<Stored> {
    let db = call.db();
    let servers = call.require::<dyn Servers>()?;
    if servers.get(db, &draft.server).await?.is_none() {
        return Err(KeelError::validation(ERROR_SERVER).field("server"));
    }
    if let Some(current) = current {
        if current.server_id != draft.server {
            return Err(KeelError::validation(ERROR_MOVED).field("server"));
        }
        if current.name != draft.name && !is_only_draft(current) {
            return Err(KeelError::validation(ERROR_RENAMED).field("name"));
        }
    }
    let taken = stack::Entity::find()
        .filter(stack::Column::ServerId.eq(draft.server.as_str()))
        .filter(stack::Column::Name.eq(draft.name.as_str()))
        .one(db)
        .await?
        .is_some_and(|other| current.is_none_or(|current| current.id != other.id));
    if taken {
        return Err(exists(&draft.name));
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    match current {
        Some(current) => Stored::load(db, &current.id, cipher).await,
        None => Ok(Stored::nothing(cipher)),
    }
}

fn names_of(given: &Given, stored: &Stored) -> Value {
    json!({
        "variables": names(
            given.variables.iter().map(|taken| (taken.item.name.as_str(), taken.fate)),
            stored.variables.iter().map(|row| row.name.as_str()),
        ),
        "files": names(
            given.files.iter().map(|taken| (taken.item.name.as_str(), taken.fate)),
            stored.files.iter().map(|row| row.name.as_str()),
        ),
    })
}

fn names<'n>(
    given: impl Iterator<Item = (&'n str, Fate)>,
    stored: impl Iterator<Item = &'n str>,
) -> Value {
    let given: Vec<(&str, Fate)> = given.collect();
    let of = |fate: Fate| -> Vec<&str> {
        let with = given.iter().filter(|(_, own)| *own == fate);
        with.map(|(name, _)| *name).collect()
    };
    let removed: Vec<&str> = stored
        .filter(|name| !given.iter().any(|(kept, _)| kept == name))
        .collect();
    json!({ "added": of(Fate::Added), "changed": of(Fate::Changed), "removed": removed })
}

fn tell(call: &Call<StackSave>, row: &stack::Model, mut named: Value) -> Result<()> {
    named["name"] = json!(row.name);
    named["server"] = json!(row.server_id);
    named["revision"] = json!(row.revision);
    let sink = match call.require::<dyn AuditSink>() {
        Ok(sink) => sink,
        Err(absent) => {
            tracing::warn!(
                error = absent.key(),
                saved = %named,
                "a stack was saved and there is no audit to name what changed"
            );
            return Ok(());
        }
    };
    let event = AuditEvent {
        request_id: call.request_id().to_owned(),
        function: SAVE.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(row.id.clone()),
        params: named,
        result: None,
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: Duration::ZERO,
    };
    call.after_commit(move |_ctx| async move {
        sink.record(event);
        Ok(())
    });
    Ok(())
}

async fn locked(db: &Db, id: &str) -> Result<stack::Model> {
    stack::Entity::find_by_id(id)
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or_else(not_found)
}

fn is_only_draft(row: &stack::Model) -> bool {
    row.state == DRAFT && row.applied_sealed.is_none()
}

fn refuse_revision(current: &stack::Model, given: Option<i64>) -> Result<()> {
    match given {
        None => Err(KeelError::validation(ERROR_REVISION).field("revision")),
        Some(given) if given != current.revision => Err(KeelError::conflict(ERROR_CHANGED)
            .param("name", current.name.as_str())
            .param("revision", current.revision)),
        Some(_) => Ok(()),
    }
}

fn taken_or(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => exists(name),
        _ => error.into(),
    }
}

fn exists(name: &str) -> KeelError {
    KeelError::conflict(ERROR_EXISTS)
        .field("name")
        .param("name", name)
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
