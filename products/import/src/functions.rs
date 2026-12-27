use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, Texts};
use keel::sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY};

use crate::drop::{self, DropDir};
use crate::entity::{snapshot, source};
use crate::intake::{self, Counts, Head, Next, Part, Receiver};
use crate::objects;
use crate::plan;
use crate::reader;
use crate::run;
use crate::runs;
use crate::store::{self, Opening, Target};

pub(crate) const UPLOAD: &str = "import.source.upload";
pub(crate) const FILES: &str = "import.file.options";
pub(crate) const CHECK: &str = "import.source.check";
pub(crate) const ADD: &str = "import.source.add";
pub(crate) const LIST: &str = "import.source.list";
pub(crate) const GET: &str = "import.source.get";
pub(crate) const DELETE: &str = "import.source.delete";
pub(crate) const OPEN: &str = "import.snapshot.open";
pub(crate) const FAIL: &str = "import.snapshot.fail";
pub(crate) const CLASS: &str = "import";
pub(crate) const UPLOAD_MAX: u64 = 64 * 1024 * 1024;
const ERROR_STARTED: &str = "import.error.not_started";
const ERROR_INLINE: &str = "import.error.inline";
const ERROR_UPLOAD: &str = "import.error.upload";
const ERROR_CANCELLED: &str = "import.error.cancelled";
const PROGRESS_READ: &str = "import.progress.read";
const PROGRESS_STORE: &str = "import.progress.store";
const SAVEPOINT: &str = "SAVEPOINT import_store";
const RELEASE: &str = "RELEASE SAVEPOINT import_store";
const ROLLBACK: &str = "ROLLBACK TO SAVEPOINT import_store";
const NAME_PATTERN: &str = "^[A-Za-z0-9._-]{1,100}$";
const OPTIONS_MAX: u32 = 100;
const NOTE_FILE: &str = "import.source.add.note.file";
const NOTE_FILE_DOWNLOAD: &str = "import.source.add.note.file_download";
const READER_COMMAND: &str = "ssh root@old 'python3 - --parts users,dns' < read-mgr5.py > old.tar";

pub(crate) type Shared = std::sync::Arc<OnceLock<DropDir>>;

fn dir_of(shared: &Shared) -> Result<DropDir> {
    shared
        .get()
        .cloned()
        .ok_or_else(|| KeelError::internal(ERROR_STARTED))
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found").field("id")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportLogins")]
pub(crate) enum Logins {
    #[default]
    NewPassword,
    NoPassword,
    NoLogin,
}

fn default_parts() -> Vec<Part> {
    vec![Part::Dns]
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SourceUpload {
    #[schemars(length(min = 1, max = drop::NAME_MAX), pattern(NAME_PATTERN))]
    name: String,
    #[schemars(extend(
        "contentEncoding" = "base64",
        "x-keel" = json!({ "secret": true, "file": { "maxBytes": UPLOAD_MAX, "types": ["application/x-tar", "application/octet-stream"] } }),
        "x-ui" = json!({ "control": "file" })
    ))]
    archive: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Uploaded {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SourceCheck {
    #[schemars(length(min = 1, max = drop::NAME_MAX))]
    name: String,
    #[serde(default)]
    parts: Option<Vec<Part>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Checked {
    source: String,
    label: Option<String>,
    flavour: String,
    read_at: Option<DateTime<Utc>>,
    parts: Vec<Part>,
    counts: Counts,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SourceAdd {
    #[schemars(
        length(min = 1, max = drop::NAME_MAX),
        extend("x-keel" = json!({ "options": FILES, "upload": UPLOAD }), "x-ui" = json!({ "control": "select" }))
    )]
    name: String,
    #[serde(default = "default_parts")]
    #[schemars(length(min = 1, max = 2), extend("uniqueItems" = true))]
    parts: Vec<Part>,
    #[serde(default)]
    logins: Logins,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Added {
    source: String,
    snapshot: String,
    objects: u64,
    gone: u64,
    counts: Counts,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SnapshotOpen {
    source_key: String,
    flavour: String,
    label: String,
    file: String,
    sha256: String,
    size: u64,
    read_at: Option<DateTime<Utc>>,
    parts: Vec<String>,
    options: Value,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Opened {
    source: String,
    snapshot: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SnapshotFail {
    snapshot: String,
    error: String,
    error_params: Value,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Marked {
    failed: bool,
    removed: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1, max = 100))]
    ids: Vec<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportSource",
    rename_all = "camelCase"
)]
struct SourceRow {
    id: String,
    label: String,
    flavour: String,
    source_key: String,
    created_at: DateTime<Utc>,
    read_at: Option<DateTime<Utc>>,
    objects: i64,
    blockers: i64,
    warnings: i64,
    last_run: Option<DateTime<Utc>>,
    last_run_state: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ImportSourceDetail",
    rename_all = "camelCase"
)]
struct SourceDetail {
    #[serde(flatten)]
    row: SourceRow,
    current: Option<snapshot::Model>,
    latest: Option<snapshot::Model>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dropped: Vec<DroppedLine>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportDroppedLine")]
struct DroppedLine {
    table: String,
    column: String,
    count: u64,
    text: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct DroppedEntry {
    table: String,
    column: String,
    count: u64,
    key: String,
    params: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Stored {
    #[serde(default)]
    dropped: Vec<DroppedEntry>,
}

fn dropped_lines(
    texts: &dyn Texts,
    lang: &str,
    counts: Option<&Value>,
) -> Result<Vec<DroppedLine>> {
    let Some(counts) = counts else {
        return Ok(Vec::new());
    };
    let stored: Stored = serde_json::from_value(counts.clone())?;
    Ok(stored
        .dropped
        .into_iter()
        .map(|entry| {
            let params = Value::Object(entry.params);
            DroppedLine {
                text: texts
                    .text(lang, &entry.key, &params)
                    .unwrap_or_else(|| entry.key.clone()),
                table: entry.table,
                column: entry.column,
                count: entry.count,
            }
        })
        .collect())
}

fn row_of(model: source::Model, summary: store::Summary) -> SourceRow {
    SourceRow {
        id: model.id,
        label: model.label,
        flavour: model.flavour,
        source_key: model.source_key,
        created_at: model.created_at,
        read_at: summary.read_at,
        objects: summary.objects,
        blockers: summary.blockers,
        warnings: summary.warnings,
        last_run: summary.last_run,
        last_run_state: summary.last_run_state,
    }
}

async fn started(shared: &Shared, name: &str) -> Result<Receiver> {
    intake::start(dir_of(shared)?, name.to_owned(), "name").await
}

pub(crate) fn upload(shared: Shared) -> FunctionDef {
    function::<SourceUpload, Uploaded>(UPLOAD)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("import.source.upload.title").page("main", ["name", "archive"]))
        .upload(move |call: Call<SourceUpload>| {
            let shared = shared.clone();
            async move {
                let params = call.params();
                drop::checked_name(&params.name, "name")?;
                let bytes = STANDARD
                    .decode(params.archive.as_bytes())
                    .map_err(|_| KeelError::validation(ERROR_UPLOAD).field("archive"))?;
                let dir = dir_of(&shared)?;
                let name = params.name.clone();
                let written = keel::sdk::tokio::task::spawn_blocking(move || {
                    dir.write_new(&name, "name", &bytes)
                })
                .await
                .map_err(|error| KeelError::internal(drop::ERROR_IO).source(error))??;
                Ok(Uploaded {
                    name: params.name.clone(),
                    size: written.size,
                    sha256: written.sha256,
                })
            }
        })
}

pub(crate) fn files(shared: Shared) -> FunctionDef {
    function::<OptionsQuery, Choices>(FILES)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let shared = shared.clone();
            async move {
                let query = call.params();
                let limit = query.limit.clamp(1, OPTIONS_MAX) as usize;
                let search = query.search.to_lowercase();
                let dir = dir_of(&shared)?;
                let listed = keel::sdk::tokio::task::spawn_blocking(move || dir.list())
                    .await
                    .map_err(|error| KeelError::internal(drop::ERROR_IO).source(error))??;
                let mut data: Vec<Choice> = listed
                    .into_iter()
                    .filter(|file| {
                        query
                            .cursor
                            .as_deref()
                            .is_none_or(|cursor| file.name.as_str() > cursor)
                    })
                    .filter(|file| file.name.to_lowercase().contains(&search))
                    .map(|file| {
                        let mut choice = Choice::new(file.name.clone(), file.name);
                        choice.hint = Some(drop::readable(file.size));
                        choice
                    })
                    .collect();
                let more = data.len() > limit;
                data.truncate(limit);
                Ok(Choices {
                    data,
                    more,
                    total: None,
                })
            }
        })
}

pub(crate) fn check(shared: Shared) -> FunctionDef {
    function::<SourceCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<SourceCheck>| {
            let shared = shared.clone();
            async move {
                let params = call.params();
                let mut receiver = started(&shared, &params.name).await?;
                let head = intake::head(&mut receiver).await?;
                if let Some(parts) = &params.parts {
                    head.refuse_absent(parts)?;
                }
                let counts = intake::counts(&mut receiver).await?;
                let label = source::Entity::find()
                    .filter(source::Column::SourceKey.eq(head.source_key.as_str()))
                    .one(call.db())
                    .await?
                    .map(|known| known.label);
                Ok(Checked {
                    source: head.source_key,
                    label,
                    flavour: head.flavour,
                    read_at: head.read_at,
                    parts: head.held,
                    counts,
                })
            }
        })
}

fn label_of(name: &str, source_key: &str) -> String {
    match name.split('.').next() {
        Some(stem) if !stem.is_empty() => stem.to_owned(),
        _ => source_key.to_owned(),
    }
}

struct Run<'a> {
    call: &'a Call<SourceAdd>,
    caller: std::sync::Arc<dyn Caller>,
}

impl Run<'_> {
    async fn invoke<T: keel::sdk::serde::de::DeserializeOwned>(
        &self,
        func: &str,
        params: &impl Serialize,
    ) -> Result<T> {
        let answer = self
            .caller
            .call(
                self.call.principal().clone(),
                func,
                serde_json::to_value(params)?,
                CallerOptions {
                    request_id: Some(self.call.request_id().to_owned()),
                    task: None,
                },
            )
            .await?;
        Ok(serde_json::from_value(answer)?)
    }
}

pub(crate) fn add(shared: Shared) -> FunctionDef {
    function::<SourceAdd, Added>(ADD)
        .kind(Kind::Wizard)
        .level(Level::Admin)
        .unowned()
        .class(CLASS)
        .ui(Form::new("import.source.add.title")
            .page("file", ["name"])
            .note(NOTE_FILE)
            .note_command(READER_COMMAND)
            .note_download(reader::READER, NOTE_FILE_DOWNLOAD)
            .validate(CHECK)
            .page("options", ["parts", "logins"])
            .validate(CHECK)
            .result(ScreenResult::Task))
        .handler(move |call: Call<SourceAdd>| {
            let shared = shared.clone();
            async move {
                let task = call
                    .task()
                    .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
                let params = call.params();
                task.progress(0, Some(2), Some(PROGRESS_READ)).await?;
                let mut receiver = started(&shared, &params.name).await?;
                let head = intake::head(&mut receiver).await?;
                head.refuse_absent(&params.parts)?;
                if let Some(stop) = task.stop() {
                    return Err(task.stopped(stop));
                }
                let run = Run {
                    call: &call,
                    caller: call.require::<dyn Caller>()?,
                };
                let opened: Opened = run
                    .invoke(
                        OPEN,
                        &SnapshotOpen {
                            source_key: head.source_key.clone(),
                            flavour: head.flavour.clone(),
                            label: label_of(&params.name, &head.source_key),
                            file: params.name.clone(),
                            sha256: head.sha256.clone(),
                            size: head.size,
                            read_at: head.read_at,
                            parts: head.parts(),
                            options: json!({ "parts": params.parts, "logins": params.logins }),
                        },
                    )
                    .await?;
                match guarded(&call, &mut receiver, &head, &opened).await {
                    Ok(added) => Ok(added),
                    Err(error) => {
                        drop(receiver);
                        let (key, params) = match error.key() {
                            CANCELLED_KEY => (ERROR_CANCELLED.to_owned(), json!({})),
                            INTERRUPTED_KEY => (store::ERROR_INTERRUPTED.to_owned(), json!({})),
                            key => (key.to_owned(), Value::Object(error.params().clone())),
                        };
                        let marked = run
                            .invoke::<Marked>(
                                FAIL,
                                &SnapshotFail {
                                    snapshot: opened.snapshot.clone(),
                                    error: key,
                                    error_params: params,
                                },
                            )
                            .await;
                        match marked {
                            Ok(_) => Err(error),
                            Err(marking) => Err(error.source(marking)),
                        }
                    }
                }
            }
        })
}

async fn guarded(
    call: &Call<SourceAdd>,
    receiver: &mut Receiver,
    head: &Head,
    opened: &Opened,
) -> Result<Added> {
    let tx = call.tx()?;
    tx.execute_unprepared(SAVEPOINT).await?;
    let stored = match store_objects(call, receiver, head, opened).await {
        Ok(added) => tx
            .execute_unprepared(RELEASE)
            .await
            .map(|_| added)
            .map_err(KeelError::from),
        Err(error) => Err(error),
    };
    match stored {
        Ok(added) => Ok(added),
        Err(error) => match tx.execute_unprepared(ROLLBACK).await {
            Ok(_) => Err(error),
            Err(rollback) => Err(error.source(rollback)),
        },
    }
}

async fn store_objects(
    call: &Call<SourceAdd>,
    receiver: &mut Receiver,
    head: &Head,
    opened: &Opened,
) -> Result<Added> {
    let task = call
        .task()
        .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
    plan::lock(call, &opened.source).await?;
    let tx = call.tx()?;
    task.progress(1, Some(2), Some(PROGRESS_STORE)).await?;
    let target = Target {
        source: &opened.source,
        snapshot: &opened.snapshot,
        parents_read: head.parents_read,
        now: call.require::<dyn Clock>()?.now(),
    };
    let mut objects: u64 = 0;
    let counts = loop {
        if let Some(stop) = task.stop() {
            return Err(task.stopped(stop));
        }
        match intake::next(receiver).await? {
            Next::Batch(batch) => {
                objects += u64::try_from(batch.len()).unwrap_or(u64::MAX);
                store::upsert(tx, &target, batch).await?;
            }
            Next::Done(counts) => break counts,
        }
    };
    if let Some(stop) = task.stop() {
        return Err(task.stopped(stop));
    }
    let gone = store::mark_gone(tx, &target, &head.complete).await?;
    store::analyse(tx).await?;
    store::flavour(tx, &opened.source, &head.flavour).await?;
    task.log(&format!(
        "stored {objects} object(s): {} user(s), {} zone(s), {} replica(s), {} record(s); {gone} gone",
        counts.users, counts.zones, counts.replicas, counts.records
    ))
    .await?;
    for dropped in &counts.dropped {
        task.log(&dropped.line()).await?;
    }
    let params = call.params();
    let planned = plan::refresh(
        call,
        &opened.source,
        &plan::Options {
            parts: params.parts.clone(),
            logins: params.logins,
        },
    )
    .await?;
    task.log(&format!(
        "planned {} object(s): {} written, {} blocked",
        planned.objects, planned.written, planned.blocked
    ))
    .await?;
    task.progress(2, Some(2), Some(PROGRESS_STORE)).await?;
    call.emit("import.source.added", &json!({ "id": opened.source }))?;
    store::ready(tx, &opened.snapshot, serde_json::to_value(&counts)?).await?;
    Ok(Added {
        source: opened.source.clone(),
        snapshot: opened.snapshot.clone(),
        objects,
        gone,
        counts,
    })
}

pub(crate) fn open() -> FunctionDef {
    function::<SnapshotOpen, Opened>(OPEN)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<SnapshotOpen>| async move {
            let params = call.params();
            let now = call.require::<dyn Clock>()?.now();
            let (source, snapshot) = store::open(
                call.tx()?,
                Opening {
                    source_key: &params.source_key,
                    flavour: &params.flavour,
                    label: &params.label,
                    file: &params.file,
                    sha256: &params.sha256,
                    size: params.size,
                    read_at: params.read_at,
                    parts: &params.parts,
                    options: params.options.clone(),
                    now,
                },
            )
            .await?;
            Ok(Opened { source, snapshot })
        })
}

pub(crate) fn fail() -> FunctionDef {
    function::<SnapshotFail, Marked>(FAIL)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<SnapshotFail>| async move {
            let params = call.params();
            let failed = store::fail(
                call.tx()?,
                &params.snapshot,
                &params.error,
                params.error_params.clone(),
            )
            .await?;
            if let Some(source) = &failed.source {
                call.emit("import.source.failed", &json!({ "id": source }))?;
            }
            Ok(Marked {
                failed: failed.source.is_some(),
                removed: failed.removed,
            })
        })
}

struct Sources;

#[async_trait]
impl ListSource for Sources {
    type Row = SourceRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<SourceRow>> {
        let page = fetch_page(source::Entity::find(), call, spec).await?;
        let ids = page.data.iter().map(|row| row.id.clone()).collect();
        let mut summaries = store::summaries(call.db(), ids).await?;
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| {
                    let summary = summaries.remove(&row.id).unwrap_or_default();
                    row_of(row, summary)
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<SourceRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(List::new("import.source.list.title")
            .search(["label", "sourceKey"])
            .column(
                Column::new("label", ColumnType::Link)
                    .to(objects::LIST, [(objects::PARENT, "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("flavour", ColumnType::Text).filter_options(["hosting", "dns"]))
            .column(Column::new("readAt", ColumnType::Datetime))
            .column(Column::new("objects", ColumnType::Number))
            .column(Column::new("blockers", ColumnType::Number))
            .column(Column::new("warnings", ColumnType::Number))
            .column(Column::new("lastRun", ColumnType::Datetime))
            .column(Column::new("lastRunState", ColumnType::Status).map([
                ("running", Tone::Info),
                ("done", Tone::Success),
                ("partial", Tone::Warning),
                ("cancelled", Tone::Neutral),
                ("interrupted", Tone::Danger),
            ]))
            .action(Action::new("add", ActionRole::New).screen(ADD).icon("plus"))
            .action(
                Action::new("run", ActionRole::Button)
                    .function(run::RUN)
                    .params([("source", "$id")])
                    .icon("play")
                    .confirm_with(ConfirmDetails {
                        destructive: false,
                        items: Some("label".to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("runs", ActionRole::Child)
                    .screen(runs::LIST)
                    .params([(objects::PARENT, "$id")])
                    .icon("history"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .icon("trash")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("label".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("plan", ActionRole::Child)
                    .screen(objects::LIST)
                    .params([(objects::PARENT, "$id")])
                    .icon("list"),
            )
            .row_actions(["plan", "runs", "run", "delete"])
            .empty("import.source.empty", Some("add"))
            .invalidate_on(["import.source.*"]))
        .default_sort("label", SortDir::Asc)
        .source(Sources)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, SourceDetail>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id.to_string();
            let model = source::Entity::find_by_id(id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let summary = store::summaries(call.db(), vec![id.clone()])
                .await?
                .remove(&id)
                .unwrap_or_default();
            let newest = |ready: bool| {
                let mut select = snapshot::Entity::find()
                    .filter(snapshot::Column::SourceId.eq(id.as_str()))
                    .order_by_desc(snapshot::Column::CreatedAt)
                    .order_by_desc(snapshot::Column::Id);
                if ready {
                    select = select.filter(snapshot::Column::State.eq(snapshot::READY));
                }
                select.one(call.db())
            };
            let current = newest(true).await?;
            let latest = newest(false).await?;
            let texts = call.require::<dyn Texts>()?;
            let dropped = dropped_lines(
                texts.as_ref(),
                call.principal().lang.as_str(),
                current.as_ref().map(|found| &found.counts),
            )?;
            Ok(SourceDetail {
                row: row_of(model, summary),
                current,
                latest,
                dropped,
            })
        })
}

pub(crate) fn delete(shared: Shared) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("ids")
        .unowned()
        .handler(move |call: Call<Batch>| {
            let shared = shared.clone();
            async move {
                let mut ids: Vec<String> =
                    call.params().ids.iter().map(ToString::to_string).collect();
                ids.sort();
                ids.dedup();
                let mut present = Vec::with_capacity(ids.len());
                for id in ids {
                    if plan::lock_present(&call, &id).await? {
                        present.push(id);
                    }
                }
                let tx = call.tx()?;
                let mut files = Vec::new();
                let mut deleted = 0_u64;
                for id in present {
                    let kept = store::own_files(tx, &id).await?;
                    if store::delete(tx, &id).await? {
                        deleted += 1;
                        files.extend(kept);
                        call.emit("import.source.deleted", &json!({ "id": id }))?;
                    }
                }
                if deleted == 0 {
                    return Err(KeelError::not_found("keel.error.not_found").field("ids"));
                }
                let dir = dir_of(&shared)?;
                call.after_commit(move |_| async move {
                    keel::sdk::tokio::task::spawn_blocking(move || {
                        for kept in files {
                            dir.remove_if(&kept.file, kept.size, &kept.digests)?;
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|error| KeelError::internal(drop::ERROR_IO).source(error))?
                });
                Ok(Deleted { deleted })
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_source_is_labelled_by_the_stem_of_its_file() {
        assert_eq!(label_of("old-panel.tar", "0123456789abcdef"), "old-panel");
        assert_eq!(label_of(".tar", "0123456789abcdef"), "0123456789abcdef");
    }
}
