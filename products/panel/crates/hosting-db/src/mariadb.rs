use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::task::{CANCELLED_KEY, TaskHandle};
use keel_host::api::{
    Host, HostExecutor, SoftwareAction, SoftwareList, SoftwarePresence, follow_software,
};

use crate::component::{MARIADB, turned_off};
use crate::engine::{
    self, Attempt, CLASS, PhpModule, Program, SEEN, Underway, as_seen, finish_running, origin,
    queued, running_task, shown_release, spoken,
};
use crate::host::{begin, commit};
use crate::server::{self, LOCAL};
use crate::servers::{LocalRow, forged, mariadb_row, missing};

pub(crate) const INSTALL: &str = "hosting.database.mariadb.install";
pub(crate) const REMOVE: &str = "hosting.database.mariadb.remove";
pub(crate) const REMOVAL: &str = "hosting.database.mariadb.removal";
pub(crate) const REMOVAL_TEXT: &str = "hosting.database.mariadb.removal.text";
const DEFAULTS: &str = "hosting.database.mariadb.defaults";
const SETUP: &str = "hosting.database.mariadb.setup";
const DISMANTLE: &str = "hosting.database.mariadb.dismantle";
const TITLE: &str = "hosting.database.mariadb.install.title";
const SUBMIT: &str = "hosting.database.mariadb.submit";
const NOTE: &str = "hosting.database.mariadb.note.server";
const HELP_PHP: &str = "hosting.database.mariadb.help.php_version";
const LOG_PRESENT: &str = "hosting.database.mariadb.log.present";
const LOG_REGISTERED: &str = "hosting.database.mariadb.log.registered";
const LOG_KEPT: &str = "hosting.database.mariadb.log.kept";
const LOG_MODULE_PRESENT: &str = "hosting.database.mariadb.log.module_present";
const LOG_MODULE_ABSENT: &str = "hosting.database.mariadb.log.module_absent";
const LOG_MODULE_FAILED: &str = "hosting.database.mariadb.log.module_failed";
const ERROR_OFF: &str = "hosting.database.mariadb.error.off";
const ERROR_UNKNOWN: &str = "hosting.database.mariadb.error.unknown";
const ERROR_NOT_ALLOWED: &str = "hosting.database.mariadb.error.not_allowed";
const ERROR_KEPT: &str = "hosting.database.mariadb.error.kept";
const ERROR_CHANGED: &str = "hosting.database.mariadb.error.changed";
const ERROR_NO_TASK: &str = "hosting.database.mariadb.error.no_task";
const ID_MAX: usize = 64;
const PROGRAM: Program = Program {
    id: MARIADB,
    unknown: ERROR_UNKNOWN,
    not_allowed: ERROR_NOT_ALLOWED,
    kept: ERROR_KEPT,
};
const MODULE: PhpModule = PhpModule {
    id: "mysql",
    present: LOG_MODULE_PRESENT,
    absent: LOG_MODULE_ABSENT,
    failed: LOG_MODULE_FAILED,
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "MariadbDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    php: bool,
    php_offered: bool,
    php_hint: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "MariadbInstall",
    rename_all = "camelCase"
)]
struct Install {
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.database.mariadb.caption.php", "helpFrom": "phpHint" })))]
    php: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    php_offered: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "MariadbSetup")]
struct Setup {
    php: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "MariadbRemoval")]
struct Removal {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "MariadbPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    seen: Option<SoftwarePresence>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "MariadbDismantle")]
struct Dismantle {
    id: String,
    seen: SoftwarePresence,
    marked: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "MariadbServer")]
struct Settled {
    server: String,
}

pub(crate) fn defaults() -> FunctionDef {
    function::<Nothing, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let executor = call.require::<dyn HostExecutor>()?;
            let software = executor.on(origin(&call)).software().list().await?;
            changeable(&software)?;
            let php = MODULE.lacking(&software);
            let php_hint = match php {
                Some(php) => Some(spoken(
                    &call,
                    HELP_PHP,
                    json!({ "version": shown_release(php) }),
                )?),
                None => None,
            };
            Ok(Defaults {
                php: php.is_some(),
                php_offered: php.is_some(),
                php_hint,
            })
        })
}

pub(crate) fn install() -> FunctionDef {
    function::<Install, TaskRef>(INSTALL)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new(TITLE)
            .read(DEFAULTS)
            .submit(SUBMIT)
            .submit_icon("download")
            .page("main", ["php"])
            .note(NOTE)
            .field("php")
            .show_if("phpOffered"))
        .handler(|call: Call<Install>| async move {
            refuse_off(&call, call.tx()?).await?;
            let setup = Setup {
                php: call.params().php,
            };
            queued(&call, SETUP, serde_json::to_value(setup)?).await
        })
}

pub(crate) async fn admit(call: Call<Value>) -> Result<Before> {
    refuse_off(&call, call.db()).await?;
    let executor = call.require::<dyn HostExecutor>()?;
    changeable(&executor.on(origin(&call)).software().list().await?)?;
    Ok(Before::Proceed)
}

pub(crate) fn setup() -> FunctionDef {
    function::<Setup, Settled>(SETUP)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Setup>| async move {
            let task = running_task(&call, ERROR_NO_TASK)?;
            let turn = call
                .require::<Underway>()?
                .begin(MARIADB, SoftwareAction::Install);
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            finish_running(task, &host).await?;
            make_ready(&call, task, &host).await?;
            let row = LocalRow::of(&call)?.register(call.db()).await?;
            drop(turn);
            task.log(&spoken(&call, LOG_REGISTERED, json!({}))?).await?;
            MODULE.finish(&call, task, &host, call.params().php).await?;
            Ok(Settled { server: row.id })
        })
}

async fn make_ready(call: &Call<Setup>, task: &TaskHandle, host: &Host<'_>) -> Result<()> {
    let before = PROGRAM.presence(&host.software().list().await?)?;
    let present = before == SoftwarePresence::Installed;
    if !present {
        refuse_off(call, call.db()).await?;
    }
    let job = host.software().install(MARIADB, &[]).await?;
    follow_software(task, host, &job).await?;
    if present {
        task.log(&spoken(call, LOG_PRESENT, json!({}))?).await?;
    }
    Ok(())
}

pub(crate) fn removal() -> FunctionDef {
    function::<Removal, ConfirmPreview>(REMOVAL)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Removal>| async move {
            refuse_off(&call, call.db()).await?;
            if has_row(&call.params().id)? {
                LocalRow::refuse_held(call.db()).await?;
            }
            Ok(ConfirmPreview {
                text: Some(spoken(&call, REMOVAL_TEXT, json!({}))?),
                ..ConfirmPreview::default()
            })
        })
}

pub(crate) async fn look(call: Call<Value>) -> Result<Before> {
    if call.params().get(SEEN).is_some() {
        return Err(forged());
    }
    refuse_off(&call, call.db()).await?;
    let executor = call.require::<dyn HostExecutor>()?;
    let software = executor.on(origin(&call)).software().list().await?;
    changeable(&software)?;
    let seen = PROGRAM.of_the_panel(&software)?;
    Ok(Before::Enrich(json!({ SEEN: seen })))
}

pub(crate) fn remove() -> FunctionDef {
    function::<Pick, TaskRef>(REMOVE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let tx = call.tx()?;
            refuse_off(&call, tx).await?;
            let Pick { id, seen } = call.params();
            let seen = seen.ok_or_else(forged)?;
            let marked = if has_row(id)? {
                LocalRow::of(&call)?.leave(tx).await?
            } else if mariadb_row(tx).await?.is_some() {
                return Err(KeelError::conflict(ERROR_CHANGED));
            } else {
                false
            };
            let id = id.clone();
            let dismantle = serde_json::to_value(Dismantle { id, seen, marked })?;
            queued(&call, DISMANTLE, dismantle).await
        })
}

pub(crate) fn dismantle() -> FunctionDef {
    function::<Dismantle, Settled>(DISMANTLE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Dismantle>| async move {
            let id = call.params().id.as_str();
            let settled = Settled {
                server: id.to_owned(),
            };
            let task = running_task(&call, ERROR_NO_TASK)?;
            let db = call.db();
            let row = has_row(id)?;
            if row && mariadb_row(db).await?.is_none() {
                return Ok(settled);
            }
            let _turn = call
                .require::<Underway>()?
                .begin(MARIADB, SoftwareAction::Remove);
            let local = LocalRow::of(&call)?;
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            let mut attempt = Attempt {
                marked: call.params().marked,
                begun: task.resume_from::<Value>()?.is_some(),
            };
            let removed = removed(&local, &call, task, &host, row, &mut attempt).await;
            if row {
                match &removed {
                    Ok(()) => LocalRow::drop_left(db).await?,
                    Err(refused) if refused.key() == CANCELLED_KEY && !attempt.left_no_trace() => {}
                    Err(_) => stays(&local, db, &host, &attempt).await,
                }
            }
            removed?;
            task.log(&spoken(&call, LOG_KEPT, json!({}))?).await?;
            Ok(settled)
        })
}

async fn removed(
    local: &LocalRow,
    call: &Call<Dismantle>,
    task: &TaskHandle,
    host: &Host<'_>,
    row: bool,
    attempt: &mut Attempt,
) -> Result<()> {
    finish_running(task, host).await?;
    let now = PROGRAM.of_the_panel(&host.software().list().await?)?;
    as_asked(call, row, now, attempt.begun).await?;
    let gone = now == SoftwarePresence::Absent;
    if !gone {
        refuse_off(call, call.db()).await?;
    }
    if row {
        let tx = begin(call.db()).await?;
        let marked = local.leave(&tx).await?;
        commit(tx).await?;
        attempt.marked |= marked;
    }
    if gone {
        return Ok(());
    }
    PROGRAM.take_away(task, host, attempt).await
}

async fn as_asked(
    call: &Call<Dismantle>,
    row: bool,
    now: SoftwarePresence,
    begun: bool,
) -> Result<()> {
    let known = mariadb_row(call.db()).await?;
    let same_row = if row {
        known.is_some_and(|known| server::leaving(&known))
    } else {
        known.is_none()
    };
    if same_row && as_seen(call.params().seen, now, begun) {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_CHANGED))
    }
}

async fn stays(local: &LocalRow, db: &Db, host: &Host<'_>, attempt: &Attempt) {
    let found = host.software().list().await;
    let kept = match found.and_then(|software| PROGRAM.presence(&software)) {
        Ok(SoftwarePresence::Absent) => return,
        Ok(SoftwarePresence::Partial | SoftwarePresence::Foreign) if !attempt.left_no_trace() => {
            return;
        }
        Err(unknown) if !attempt.left_no_trace() => Err(unknown),
        Ok(_) | Err(_) => local.release(db).await,
    };
    if let Err(unsettled) = kept {
        tracing::error!(
            error = %unsettled,
            "the MariaDB of this host was not removed and the mark of its row could not be settled"
        );
    }
}

fn has_row(id: &str) -> Result<bool> {
    match id {
        LOCAL => Ok(true),
        MARIADB => Ok(false),
        _ => Err(missing()),
    }
}

fn changeable(software: &SoftwareList) -> Result<()> {
    let program = PROGRAM.of(software)?;
    if program.installable && program.removable {
        PROGRAM.allowed(software)
    } else {
        Err(KeelError::unavailable(ERROR_UNKNOWN))
    }
}

async fn refuse_off<P>(call: &Call<P>, db: &Db) -> Result<()> {
    engine::refuse_off(call, ERROR_OFF)?;
    let parts = call.require::<dyn Components>()?;
    if turned_off(parts.as_ref(), db, MARIADB).await? {
        Err(KeelError::conflict(ERROR_OFF))
    } else {
        Ok(())
    }
}
