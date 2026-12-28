use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::{SecretCipher, Texts};
use keel::sdk::tokio;
use keel::types::ErrorCode;
use keel_containers_agent::{FILE_LIMIT, FILES_PER_OWNER};
use keel_containers_rules::names::{ContainerPath, FileName};
use keel_containers_rules::ports::Port;
use keel_containers_rules::spec::FileMount;
use keel_containers_servers::api::Server;

use crate::actions::{MANAGE, NAME_MAX, stored};
use crate::beside::RECORDED;
use crate::busy::{Busy, of_container};
use crate::container::READ;
use crate::create::{ERROR_TARGET, PATH_MAX, TARGET_TWICE};
use crate::entity::container;
use crate::offers::{self, OWN, takes_actions};
use crate::operation::{self, Accepted, GIVEN, Order};
use crate::ops;
use crate::page::server_of;
use crate::ports::{
    ID_MAX, SCOPE_CONTAINER, alone, asked_container, changeable, changed, changed_meanwhile,
    detail, heard, is_changeable, locked, may_make_again, one_page, scoped, told,
};
use crate::text::{on_row, removing, say};
use crate::wire::{ContainerDetail, FileContent};

const LIST: &str = "containers.container.file.list";
const GET: &str = "containers.container.file.get";
pub(crate) const ADD: &str = "containers.container.file.add";
pub(crate) const EDIT: &str = "containers.container.file.edit";
pub(crate) const REMOVE: &str = "containers.container.file.remove";
const ERROR_IN_STACK: &str = "containers.container.file.error.in_stack";
pub(crate) const ERROR_NAME: &str = "containers.container.file.error.name";
const ERROR_REPEATED: &str = "containers.container.file.error.repeated";
const ERROR_MANY: &str = "containers.container.file.error.many";
const ERROR_LARGE: &str = "containers.container.file.error.large";
const ERROR_NOT_TEXT: &str = "containers.container.file.error.not_text";
pub(crate) const ERROR_TOTAL: &str = "containers.container.file.error.total";
const ERROR_SAME: &str = "containers.container.file.error.same";
const TITLE_ADD: &str = "containers.container.file.action.add";
const TITLE_EDIT: &str = "containers.container.file.action.edit";
const SUBMIT: &str = "containers.container.file.submit";
const NOTE_REMADE: &str = "containers.container.file.note.remade";
const HINT_NAME: &str = "containers.container.file.hint.name";
const HINT_CONTENT: &str = "containers.container.file.hint.content";
const HINT_KEPT: &str = "containers.container.file.hint.kept";
const FIELD_ID: &str = "id";
const FIELD_NAME: &str = "name";
const FIELD_TARGET: &str = "target";
const FIELD_SECRET: &str = "secret";
const FIELD_CONTENT: &str = "content";
const FIELD_SIZE: &str = "size";
const PAGE: &str = "main";
const SHOWN_VERSION: usize = 12;
const SEALED_MAX: usize = 768 << 10;

#[derive(Clone, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Attached {
    name: FileName,
    target: ContainerPath,
    secret: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Recorded {
    engine_id: String,
    files: Vec<Attached>,
    targets: Vec<ContainerPath>,
    ports: Vec<Port>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersFilePick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersFile",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    name: String,
    target: String,
    secret: bool,
    content: String,
    content_help: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersFileAdd")]
struct NewFile {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": HINT_NAME })))]
    name: String,
    #[schemars(length(min = 1, max = PATH_MAX))]
    target: String,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "containers.container.file.caption.secret" })))]
    secret: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "code", "help": HINT_CONTENT })))]
    content: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersFileEdit")]
struct OtherFile {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = PATH_MAX))]
    target: String,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "code", "helpFrom": "contentHelp" })))]
    content: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersFileChosen")]
struct Chosen {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersFileRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    container: String,
    name: String,
    target: String,
    size: Option<u64>,
    secret: bool,
    can_change: bool,
}

struct Place<'a> {
    container: &'a str,
    version: &'a str,
    name: &'a str,
}

struct Held<'a> {
    row: container::Model,
    server: Server,
    recorded: &'a Recorded,
}

struct Files;

impl<'a> Place<'a> {
    fn of(id: &'a str) -> Result<Self> {
        let mut parts = id.splitn(3, '/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(container), Some(version), Some(name)) => Ok(Self {
                container,
                version,
                name,
            }),
            _ => Err(changed_meanwhile(id)),
        }
    }
}

impl Recorded {
    fn of(detail: ContainerDetail, row: &container::Model) -> Result<Self> {
        let ContainerDetail {
            view, spec, files, ..
        } = detail;
        let spec = spec.ok_or_else(|| changed(row))?;
        let attached = |mount: FileMount, is_listed_secret: bool| Attached {
            secret: is_listed_secret
                || files
                    .iter()
                    .any(|file| file.secret && file.name == mount.name.as_str()),
            name: mount.name,
            target: mount.target,
        };
        let open = spec.files.into_iter().map(|mount| attached(mount, false));
        let secret = spec.secrets.into_iter().map(|mount| attached(mount, true));
        let volumes = spec.volumes.into_iter().map(|one| one.target);
        let folders = spec.folders.into_iter().map(|one| one.target);
        let in_memory = spec.tmpfs.into_iter().map(|one| one.target);
        Ok(Self {
            engine_id: view.id,
            files: open.chain(secret).collect(),
            targets: volumes.chain(folders).chain(in_memory).collect(),
            ports: spec.ports,
        })
    }

    fn placed(&self, at: &Place<'_>, row: &container::Model) -> Result<usize> {
        let mut files = self.files.iter();
        files
            .position(|file| file.name.as_str() == at.name)
            .filter(|_| version_of(&self.engine_id) == at.version)
            .ok_or_else(|| changed(row))
    }

    fn is_free(&self, target: &ContainerPath, except: Option<usize>) -> Result<()> {
        let files = self.files.iter().enumerate();
        let mut others = files.filter(|(place, _)| Some(*place) != except);
        if self.targets.contains(target) || others.any(|(_, file)| file.target == *target) {
            return Err(KeelError::validation(TARGET_TWICE)
                .field(FIELD_TARGET)
                .param("target", target.as_str()));
        }
        Ok(())
    }
}

fn version_of(engine_id: &str) -> &str {
    engine_id.get(..SHOWN_VERSION).unwrap_or(engine_id)
}

pub(crate) fn is_small(content: &str) -> bool {
    content.len() as u64 <= FILE_LIMIT
}

pub(crate) fn too_large(field: impl Into<String>) -> KeelError {
    KeelError::validation(ERROR_LARGE).field(field)
}

pub(crate) fn sealable(values: &impl Serialize, too_long: KeelError) -> Result<Vec<u8>> {
    let text = serde_json::to_vec(values)?;
    if text.len() > SEALED_MAX {
        return Err(too_long);
    }
    Ok(text)
}

fn content_of(asked: &str) -> Result<Vec<u8>> {
    if !is_small(asked) {
        return Err(too_large(FIELD_CONTENT));
    }
    let not_text = KeelError::validation(ERROR_NOT_TEXT).field(FIELD_CONTENT);
    sealable(&asked, not_text)
}

fn target_of(asked: &str) -> Result<ContainerPath> {
    ContainerPath::new(asked.trim())
        .map_err(|_| KeelError::validation(ERROR_TARGET).field(FIELD_TARGET))
}

fn given<'a>(call: &'a Call<Value>, field: &str) -> &'a str {
    let value = call.params().get(field).and_then(Value::as_str);
    value.unwrap_or_default()
}

fn same() -> KeelError {
    KeelError::conflict(ERROR_SAME).field(FIELD_CONTENT)
}

async fn read<P>(call: &Call<P>, row: &container::Model) -> Result<Recorded> {
    Recorded::of(detail(call, row).await?, row)
}

async fn content_told<P>(
    call: &Call<P>,
    row: &container::Model,
    engine_id: &str,
    file: &Attached,
) -> Result<String> {
    let asked = json!({ "id": engine_id, "name": file.name });
    let found: FileContent = told(call, row, ops::FILE_READ, asked).await?;
    Ok(found.content)
}

async fn content_if_told<P>(call: &Call<P>, row: &container::Model, name: &str) -> Option<String> {
    let asked = json!({ "id": row.engine_id, "name": name });
    match heard::<_, FileContent>(call, row, ops::FILE_READ, asked).await {
        Ok(Ok(found)) => Some(found.content),
        Ok(Err(error)) | Err(error) => {
            tracing::debug!(
                container = row.name,
                key = error.key(),
                "the new content of a file is not compared with the present one"
            );
            None
        }
    }
}

pub(crate) async fn look_at_the_container(call: Call<Value>) -> Result<Before> {
    let row = changeable(&call, asked_container(&call)?, ERROR_IN_STACK).await?;
    let recorded = read(&call, &row).await?;
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

pub(crate) async fn look_at_the_file(call: Call<Value>) -> Result<Before> {
    let at = Place::of(asked_container(&call)?)?;
    let row = changeable(&call, at.container, ERROR_IN_STACK).await?;
    let recorded = read(&call, &row).await?;
    recorded.placed(&at, &row)?;
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

pub(crate) async fn look_at_the_content(call: Call<Value>) -> Result<Before> {
    let at = Place::of(asked_container(&call)?)?;
    let row = changeable(&call, at.container, ERROR_IN_STACK).await?;
    let (recorded, present) = tokio::try_join!(read(&call, &row), async {
        Ok::<_, KeelError>(content_if_told(&call, &row, at.name).await)
    })?;
    let file = &recorded.files[recorded.placed(&at, &row)?];
    if !file.secret
        && given(&call, FIELD_TARGET).trim() == file.target.as_str()
        && present.as_deref() == Some(given(&call, FIELD_CONTENT))
    {
        return Err(same());
    }
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

async fn held<'a, P>(call: &Call<P>, id: &str, recorded: Option<&'a Recorded>) -> Result<Held<'a>> {
    let recorded = recorded.ok_or_else(|| KeelError::new(ErrorCode::Internal))?;
    let (row, server) = locked(call, id, &recorded.engine_id, ERROR_IN_STACK).await?;
    Ok(Held {
        row,
        server,
        recorded,
    })
}

async fn altered<P>(
    call: &Call<P>,
    function: &'static str,
    held: Held<'_>,
    files: Vec<Attached>,
    given: Option<(FileName, Vec<u8>)>,
) -> Result<Accepted> {
    let Held {
        row,
        server,
        recorded,
    } = held;
    may_make_again(call, &server, &row, &recorded.ports).await?;
    let files = files.into_iter().map(|file| {
        json!({
            "name": file.name,
            "target": file.target,
            "content": null,
            "secret": file.secret,
        })
    });
    let mut args = operation::asked_for(&row);
    args["ports"] = Value::Null;
    args["files"] = files.collect();
    args[RECORDED] = serde_json::to_value(&recorded.ports)?;
    let mut sealed = None;
    if let Some((name, content)) = given {
        args[GIVEN] = json!(name);
        sealed = Some(call.require::<dyn SecretCipher>()?.seal(&content)?);
    }
    operation::start_with(
        call,
        Order {
            server,
            function,
            objects: of_container(&row),
            name: row.name,
            op: ops::CHANGE,
            args,
        },
        sealed,
    )
    .await
}

#[async_trait]
impl ListSource for Files {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Listed>> {
        let row = scoped(call).await?;
        Ok(one_page(call.params(), listed(call, &row).await?))
    }
}

async fn listed<P>(call: &Call<P>, row: &container::Model) -> Result<Vec<Listed>> {
    if row.kind != OWN || row.engine_id.is_none() {
        return Ok(Vec::new());
    }
    let detail = detail(call, row).await?;
    let sizes = detail.files.iter();
    let sizes: BTreeMap<String, u64> = sizes.map(|file| (file.name.clone(), file.size)).collect();
    let Recorded {
        engine_id, files, ..
    } = Recorded::of(detail, row)?;
    let can_change = takes_actions(&server_of(call, row).await?.state)
        && is_changeable(row, &offers::container(row))
        && !Busy::now(call).await?.holds_container(row);
    let version = version_of(&engine_id);
    let listed = files.into_iter().map(|file| Listed {
        id: format!("{}/{version}/{}", row.id, file.name),
        container: row.id.clone(),
        size: sizes.get(file.name.as_str()).copied(),
        name: file.name.to_string(),
        target: file.target.to_string(),
        secret: file.secret,
        can_change,
    });
    Ok(listed.collect())
}

pub(crate) fn all() -> Vec<FunctionDef> {
    vec![list(), get(), add(), edit(), remove()]
}

fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.container.file.list.title")
            .scope([SCOPE_CONTAINER])
            .column(Column::new(FIELD_TARGET, ColumnType::Text).primary())
            .column(Column::new(FIELD_NAME, ColumnType::Text))
            .column(Column::new(FIELD_SIZE, ColumnType::Bytes))
            .action(
                Action::new("add", ActionRole::Button)
                    .screen(ADD)
                    .params([(FIELD_ID, "$screen.params.container")])
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([(FIELD_ID, "$id")])
                    .icon("pencil")
                    .hidden_if("!canChange"),
            )
            .action(
                on_row("remove", REMOVE, "trash-2", "!canChange")
                    .confirm_with(removing(FIELD_TARGET, false)),
            )
            .row_actions(["edit", "remove"])
            .invalidate_on(["containers.container.*"]))
        .source(Files)
}

fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let id = &call.params().id;
            let at = Place::of(id)?;
            let row = alone(stored(call.db(), at.container).await?, ERROR_IN_STACK)?;
            let recorded = read(&call, &row).await?;
            let file = &recorded.files[recorded.placed(&at, &row)?];
            let (content, help) = if file.secret {
                (String::new(), HINT_KEPT)
            } else {
                let content = content_told(&call, &row, &recorded.engine_id, file).await?;
                (content, HINT_CONTENT)
            };
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            Ok(Shown {
                id: id.clone(),
                name: file.name.to_string(),
                target: file.target.to_string(),
                secret: file.secret,
                content,
                content_help: say(texts.as_ref(), lang, help, json!({})),
            })
        })
}

fn add() -> FunctionDef {
    function::<NewFile, Accepted>(ADD)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .ui(Form::new(TITLE_ADD)
            .submit(SUBMIT)
            .page(
                PAGE,
                [FIELD_NAME, FIELD_TARGET, FIELD_SECRET, FIELD_CONTENT],
            )
            .note(NOTE_REMADE))
        .audit_result()
        .handler(|call: Call<NewFile>| async move {
            let asked = call.params();
            let name = FileName::new(asked.name.trim())
                .map_err(|_| KeelError::validation(ERROR_NAME).field(FIELD_NAME))?;
            let target = target_of(&asked.target)?;
            let content = content_of(&asked.content)?;
            let held = held(&call, &asked.id, asked.recorded.as_ref()).await?;
            let mut files = held.recorded.files.clone();
            if files.iter().any(|file| file.name == name) {
                return Err(KeelError::conflict(ERROR_REPEATED)
                    .field(FIELD_NAME)
                    .param("name", name.as_str()));
            }
            if files.len() >= FILES_PER_OWNER {
                return Err(KeelError::conflict(ERROR_MANY)
                    .field(FIELD_NAME)
                    .param("most", FILES_PER_OWNER));
            }
            held.recorded.is_free(&target, None)?;
            files.push(Attached {
                name: name.clone(),
                target,
                secret: asked.secret,
            });
            altered(&call, ADD, held, files, Some((name, content))).await
        })
}

fn edit() -> FunctionDef {
    function::<OtherFile, Accepted>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .ui(Form::new(TITLE_EDIT)
            .read(GET)
            .submit(SUBMIT)
            .page(PAGE, [FIELD_TARGET, FIELD_CONTENT])
            .note(NOTE_REMADE))
        .audit_result()
        .handler(|call: Call<OtherFile>| async move {
            let asked = call.params();
            let at = Place::of(&asked.id)?;
            let target = target_of(&asked.target)?;
            let content = content_of(&asked.content)?;
            let held = held(&call, at.container, asked.recorded.as_ref()).await?;
            let place = held.recorded.placed(&at, &held.row)?;
            let mut files = held.recorded.files.clone();
            let file = &mut files[place];
            let stays = file.secret && asked.content.is_empty();
            if stays && file.target == target {
                return Err(same());
            }
            held.recorded.is_free(&target, Some(place))?;
            file.target = target;
            let given = (!stays).then(|| (file.name.clone(), content));
            altered(&call, EDIT, held, files, given).await
        })
}

fn remove() -> FunctionDef {
    function::<Chosen, Accepted>(REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .audit_result()
        .handler(|call: Call<Chosen>| async move {
            let asked = call.params();
            let at = Place::of(&asked.id)?;
            let held = held(&call, at.container, asked.recorded.as_ref()).await?;
            let place = held.recorded.placed(&at, &held.row)?;
            let mut files = held.recorded.files.clone();
            files.remove(place);
            altered(&call, REMOVE, held, files, None).await
        })
}
