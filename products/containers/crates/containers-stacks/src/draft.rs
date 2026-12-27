use std::collections::BTreeSet;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, ModelTrait, QueryFilter, QuerySelect, Set,
    SqlErr,
};
use keel::sdk::serde_json;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, SecretCipher};
use keel_containers_servers::api::{Server, Servers};

use crate::check::{Checked, ERROR_READER, Looked, Text, env_files_in, look as looked};
use crate::entity::stack;
use crate::given::{Draft, Fate, Given};
use crate::opens::nowhere;
use crate::sight::{IN_PROGRESS, Sight, underway};
use crate::state::DRAFT;
use crate::stored::{Stored, write_files, write_variables};
use crate::websites;

const CHECK: &str = "containers.stack.check";
pub(crate) const SAVE: &str = "containers.stack.save";
const DELETE: &str = "containers.stack.delete";
pub(crate) const MANAGE: &str = "containers.stack.manage";
pub(crate) const ID_MAX: usize = 64;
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
    #[serde(default)]
    #[schemars(skip)]
    attached: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackPick")]
pub(crate) struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    pub(crate) id: String,
}

struct Settled {
    stored: Stored,
    server: Server,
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
            let settled = settle(&call, draft, current.as_ref()).await?;
            if let Some(current) = &current {
                tell_tried(&call, current, &settled.stored)?;
            }
            let looked = examine(&call, draft, current.as_ref(), &settled).await?;
            let attached =
                newly_attached(draft, current.as_ref(), &settled.stored, &looked.env_files).await?;
            if let Some(current) = current.as_ref().filter(|_| !attached.is_empty()) {
                tell_check(&call, current, &[], &attached)?;
            }
            Ok(looked.checked)
        })
}

pub(crate) fn save() -> FunctionDef {
    function::<StackSave, Saved>(SAVE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(Form::new("containers.stack.save.title"))
        .handler(|call: Call<StackSave>| async move {
            let StackSave {
                draft,
                revision,
                checked,
                attached,
            } = call.params();
            let (Some(checked), Some(attached)) = (checked.clone(), attached) else {
                return Err(KeelError::internal(ERROR_READER));
            };
            let db = call.tx()?;
            let current = match &draft.stack {
                Some(id) => Some(locked(db, id).await?),
                None => None,
            };
            if let Some(current) = &current {
                refuse_revision(current, *revision)?;
            }
            let Settled { stored, .. } = settle(&call, draft, current.as_ref()).await?;
            let given = draft.given(&stored)?;
            let mut named = names_of(&given, &stored);
            named["attached"] = json!(attached);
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
                        applying_sealed: Set(None),
                        expected: Set(0),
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
    let settled = settle(&call, draft, current.as_ref()).await?;
    let looked = examine(&call, draft, current.as_ref(), &settled).await?;
    looked.checked.refuse_unsaved()?;
    let attached =
        newly_attached(draft, current.as_ref(), &settled.stored, &looked.env_files).await?;
    Ok(Before::Enrich(
        json!({ "checked": looked.checked, "attached": attached }),
    ))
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
            if underway(&call, &row.id).await?.is_some() {
                return Err(KeelError::conflict(IN_PROGRESS));
            }
            if !is_only_draft(&row) || has_containers(&call, &row).await? {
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
    find(db, id).await.map(Some)
}

pub(crate) async fn find(db: &Db, id: &str) -> Result<stack::Model> {
    let row = stack::Entity::find_by_id(id).one(db).await?;
    row.ok_or_else(not_found)
}

pub(crate) async fn server_of<P>(call: &Call<P>, row: &stack::Model) -> Result<Server> {
    let servers = call.require::<dyn Servers>()?;
    let server = servers.get(call.db(), &row.server_id).await?;
    server.ok_or_else(|| KeelError::not_found(ERROR_SERVER))
}

async fn has_containers<P>(call: &Call<P>, row: &stack::Model) -> Result<bool> {
    let server = server_of(call, row).await?;
    let sight = Sight::of(call, &server, None).await?;
    Ok(!sight.members(&row.name).is_empty())
}

async fn examine<P>(
    call: &Call<P>,
    draft: &Draft,
    current: Option<&stack::Model>,
    Settled { stored, server }: &Settled,
) -> Result<Looked> {
    let given = draft.given(stored)?;
    let applied = current.map(|current| stored.applied(current));
    let applied = applied.transpose()?.flatten();
    let expected = current.map_or(0, |current| current.expected);
    let sight = Sight::of(call, server, draft.stack.as_deref()).await?;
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
    let looked = looked(text, applied, expected, sight).await?;
    let nowhere = nowhere(call, server, &looked).await?;
    let looked = websites::asked(call, call.db(), &server.id, looked).await?;
    Ok(looked.blocked_by(nowhere))
}

async fn settle<P>(
    call: &Call<P>,
    draft: &Draft,
    current: Option<&stack::Model>,
) -> Result<Settled> {
    let db = call.db();
    let servers = call.require::<dyn Servers>()?;
    let server = servers.get(db, &draft.server).await?;
    let server = server.ok_or_else(|| KeelError::validation(ERROR_SERVER).field("server"))?;
    if let Some(current) = current {
        if current.server_id != draft.server {
            return Err(KeelError::validation(ERROR_MOVED).field("server"));
        }
        if current.name != draft.name && !may_be_renamed(call, current).await? {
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
    let stored = match current {
        Some(current) => Stored::load(db, &current.id, cipher).await?,
        None => Stored::nothing(cipher),
    };
    Ok(Settled { stored, server })
}

async fn may_be_renamed<P>(call: &Call<P>, row: &stack::Model) -> Result<bool> {
    Ok(is_only_draft(row)
        && underway(call, &row.id).await?.is_none()
        && !has_containers(call, row).await?)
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
    if let Some((sink, event)) = event(call, SAVE, row, named)? {
        call.after_commit(move |_ctx| async move {
            sink.record(event);
            Ok(())
        });
    }
    Ok(())
}

fn tell_tried(call: &Call<Draft>, row: &stack::Model, stored: &Stored) -> Result<()> {
    let (variables, files) = call.params().secrets_given(stored);
    if variables.is_empty() && files.is_empty() {
        return Ok(());
    }
    tell_check(call, row, &variables, &files)
}

async fn newly_attached<'d>(
    draft: &'d Draft,
    current: Option<&stack::Model>,
    stored: &Stored,
    env_files: &BTreeSet<String>,
) -> Result<Vec<&'d str>> {
    let mut files = draft.secret_files_kept(stored);
    files.retain(|name| env_files.contains(*name));
    let Some(current) = current.filter(|_| !files.is_empty()) else {
        return Ok(files);
    };
    let before = env_files_in(stored.text(current)?).await?;
    files.retain(|name| !before.contains(*name));
    Ok(files)
}

fn tell_check(
    call: &Call<Draft>,
    row: &stack::Model,
    variables: &[&str],
    files: &[&str],
) -> Result<()> {
    let named = json!({
        "name": row.name,
        "server": row.server_id,
        "variables": variables,
        "files": files,
    });
    if let Some((sink, event)) = event(call, CHECK, row, named)? {
        sink.record(event);
    }
    Ok(())
}

fn event<P>(
    call: &Call<P>,
    function: &str,
    row: &stack::Model,
    named: Value,
) -> Result<Option<(Arc<dyn AuditSink>, AuditEvent)>> {
    let sink = match call.require::<dyn AuditSink>() {
        Ok(sink) => sink,
        Err(absent) => {
            tracing::warn!(
                error = absent.key(),
                function,
                %named,
                "there is no audit to name what was given for a stack"
            );
            return Ok(None);
        }
    };
    let event = AuditEvent {
        request_id: call.request_id().to_owned(),
        function: function.to_owned(),
        module: crate::MODULE.id.to_owned(),
        mode: call.mode(),
        principal: call.principal().clone(),
        client: call.client().cloned(),
        subject: Some(row.id.clone()),
        params: named,
        result: None,
        nodes: Vec::new(),
        outcome: AuditOutcome::Committed,
        at: call.require::<dyn Clock>()?.now(),
        elapsed: Duration::ZERO,
    };
    Ok(Some((sink, event)))
}

pub(crate) async fn locked(db: &Db, id: &str) -> Result<stack::Model> {
    stack::Entity::find_by_id(id)
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or_else(not_found)
}

pub(crate) fn is_only_draft(row: &stack::Model) -> bool {
    row.state == DRAFT && row.applied_sealed.is_none()
}

fn refuse_revision(current: &stack::Model, given: Option<i64>) -> Result<()> {
    match given {
        None => Err(KeelError::validation(ERROR_REVISION).field("revision")),
        Some(given) if given != current.revision => Err(changed(current)),
        Some(_) => Ok(()),
    }
}

pub(crate) fn changed(row: &stack::Model) -> KeelError {
    KeelError::conflict(ERROR_CHANGED)
        .param("name", row.name.as_str())
        .param("revision", row.revision)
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

pub(crate) fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
