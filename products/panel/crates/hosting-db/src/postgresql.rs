use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel::sdk::task::TaskHandle;
use keel_host::api::{
    Host, HostExecutor, SoftwareAction, SoftwareOptions, SoftwarePresence, follow_software,
};

use crate::engine::{
    Attempt, CLASS, PhpModule, Program, SEEN, Underway, as_seen, finish_running, origin, queued,
    refuse_off, running_task, shown_release, spoken,
};
use crate::host::{begin, commit};
use crate::server;
use crate::servers::{Keeper, address, forged, local};

pub(crate) const INSTALL: &str = "hosting.database.postgresql.install";
pub(crate) const REMOVE: &str = "hosting.database.postgresql.remove";
const DEFAULTS: &str = "hosting.database.postgresql.defaults";
const SETUP: &str = "hosting.database.postgresql.setup";
const DISMANTLE: &str = "hosting.database.postgresql.dismantle";
const TITLE: &str = "hosting.database.postgresql.install.title";
const SUBMIT: &str = "hosting.database.postgresql.submit";
const NOTE: &str = "hosting.database.postgresql.note.server";
const HELP_PHP: &str = "hosting.database.postgresql.help.php_version";
const LOG_PRESENT: &str = "hosting.database.postgresql.log.present";
const LOG_MODULE_PRESENT: &str = "hosting.database.postgresql.log.module_present";
const LOG_PORT_KEPT: &str = "hosting.database.postgresql.log.port_kept";
const LOG_MODULE_FAILED: &str = "hosting.database.postgresql.log.module_failed";
const LOG_MODULE_ABSENT: &str = "hosting.database.postgresql.log.module_absent";
const LOG_REGISTERED: &str = "hosting.database.postgresql.log.registered";
const ERROR_OFF: &str = "hosting.database.postgresql.error.off";
const ERROR_REMOVE_OFF: &str = "hosting.database.postgresql.error.remove_off";
const ERROR_UNKNOWN: &str = "hosting.database.postgresql.error.unknown";
const ERROR_NOT_ALLOWED: &str = "hosting.database.postgresql.error.not_allowed";
const ERROR_BARRED: &str = "hosting.database.postgresql.error.barred";
const ERROR_PANEL_PORT: &str = "hosting.database.postgresql.error.panel_port";
const ERROR_PORT_TAKEN: &str = "hosting.database.postgresql.error.port_taken";
const ERROR_KEPT: &str = "hosting.database.postgresql.error.kept";
const ERROR_CHANGED: &str = "hosting.database.postgresql.error.changed";
const ERROR_NO_TASK: &str = "hosting.database.postgresql.error.no_task";
pub(crate) const POSTGRESQL: &str = "postgresql";
const PROGRAM: Program = Program {
    id: POSTGRESQL,
    unknown: ERROR_UNKNOWN,
    not_allowed: ERROR_NOT_ALLOWED,
    barred: ERROR_BARRED,
    kept: ERROR_KEPT,
};
const MODULE: PhpModule = PhpModule {
    id: "pgsql",
    present: LOG_MODULE_PRESENT,
    absent: LOG_MODULE_ABSENT,
    failed: LOG_MODULE_FAILED,
};
const PANEL_PORT: u16 = 5432;
const FIRST_PORT: u16 = 5433;
const LAST_PORT: u16 = 5532;
const PORT_MIN: u16 = 1024;
const ID_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "PostgresqlDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    port: u16,
    php: bool,
    php_offered: bool,
    php_hint: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "PostgresqlInstall",
    rename_all = "camelCase"
)]
struct Install {
    #[schemars(range(min = PORT_MIN), extend("x-ui" = json!({ "help": "hosting.database.postgresql.help.port", "unlimited": false })))]
    port: u16,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.database.postgresql.caption.php", "help": "hosting.database.postgresql.help.php", "helpFrom": "phpHint" })))]
    php: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    php_offered: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "PostgresqlSetup")]
struct Setup {
    port: u16,
    php: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "PostgresqlPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    seen: Option<SoftwarePresence>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "PostgresqlDismantle")]
struct Dismantle {
    id: String,
    seen: SoftwarePresence,
    marked: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "PostgresqlServer")]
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
            let host = executor.on(origin(&call));
            let software = host.software().list().await?;
            PROGRAM.allowed(&software)?;
            let port = match host.postgres().cluster().await? {
                Some(cluster) => cluster.port,
                None => (FIRST_PORT..=LAST_PORT)
                    .find(|port| is_free(*port))
                    .unwrap_or(FIRST_PORT),
            };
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
                port,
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
            .page("main", ["port", "php"])
            .note(NOTE)
            .field("php")
            .show_if("phpOffered"))
        .handler(|call: Call<Install>| async move {
            refuse_off(&call, call.tx()?, POSTGRESQL, ERROR_OFF).await?;
            let Install { port, php, .. } = call.params();
            let setup = Setup {
                port: chosen(*port)?,
                php: *php,
            };
            queued(&call, SETUP, serde_json::to_value(setup)?).await
        })
}

pub(crate) async fn admit(call: Call<Value>) -> Result<Before> {
    refuse_off(&call, call.db(), POSTGRESQL, ERROR_OFF).await?;
    let given: Install = serde_json::from_value(call.params().clone())?;
    let port = chosen(given.port)?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(&call));
    let software = host.software().list().await?;
    PROGRAM.allowed(&software)?;
    if PROGRAM.presence(&software)? == SoftwarePresence::Absent && !is_free(port) {
        return Err(KeelError::conflict(ERROR_PORT_TAKEN)
            .field("port")
            .param("port", port));
    }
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
            let Setup { port, php } = call.params();
            let task = running_task(&call, ERROR_NO_TASK)?;
            let turn = call
                .require::<Underway>()?
                .begin(POSTGRESQL, SoftwareAction::Install);
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            finish_running(task, &host).await?;
            make_ready(&call, task, &host, *port).await?;
            let row = Keeper::of(&call)?
                .register(call.db(), origin(&call))
                .await?;
            drop(turn);
            let place = json!({ "address": address(&row) });
            task.log(&spoken(&call, LOG_REGISTERED, place)?).await?;
            MODULE.finish(&call, task, &host, *php).await?;
            Ok(Settled { server: row.id })
        })
}

async fn make_ready(
    call: &Call<Setup>,
    task: &TaskHandle,
    host: &Host<'_>,
    port: u16,
) -> Result<()> {
    let found = host.postgres().cluster().await?;
    let running = found.as_ref().is_some_and(|cluster| cluster.running);
    if !running {
        refuse_off(call, call.db(), POSTGRESQL, ERROR_OFF).await?;
    }
    let options = SoftwareOptions {
        port: Some(found.map_or(port, |cluster| cluster.port)),
    };
    let job = host
        .software()
        .install_with(POSTGRESQL, &[], &options)
        .await?;
    follow_software(task, host, &job).await?;
    let line = match host.postgres().cluster().await? {
        Some(cluster) if cluster.port != port => spoken(
            call,
            LOG_PORT_KEPT,
            json!({ "port": cluster.port, "asked": port }),
        )?,
        Some(cluster) if running => spoken(call, LOG_PRESENT, json!({ "port": cluster.port }))?,
        _ => return Ok(()),
    };
    task.log(&line).await
}

pub(crate) async fn look(call: Call<Value>) -> Result<Before> {
    if call.params().get(SEEN).is_some() {
        return Err(forged());
    }
    refuse_off(&call, call.db(), POSTGRESQL, ERROR_REMOVE_OFF).await?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(&call));
    let seen = PROGRAM.of_the_panel(&host.software().list().await?)?;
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
            refuse_off(&call, tx, POSTGRESQL, ERROR_REMOVE_OFF).await?;
            let Pick { id, seen } = call.params();
            let seen = seen.ok_or_else(forged)?;
            let marked = if id != POSTGRESQL {
                Keeper::of(&call)?.leave(tx, id).await?
            } else if local(tx).await?.is_some() {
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
            let row = (id != POSTGRESQL).then_some(id);
            if row.is_some() && server::Entity::find_by_id(id).one(db).await?.is_none() {
                return Ok(settled);
            }
            let _turn = call
                .require::<Underway>()?
                .begin(POSTGRESQL, SoftwareAction::Remove);
            let keeper = Keeper::of(&call)?;
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            let mut attempt = Attempt {
                marked: call.params().marked,
                begun: task.resume_from::<Value>()?.is_some(),
            };
            let removed = removed(&keeper, &call, task, &host, row, &mut attempt).await;
            if let Some(row) = row {
                match &removed {
                    Ok(()) => keeper.drop_row(db, row).await?,
                    Err(refused) if attempt.keeps_the_mark(refused) => {}
                    Err(_) => stays(&keeper, &call, &host, row, &attempt).await,
                }
            }
            removed.map(|()| settled)
        })
}

async fn removed(
    keeper: &Keeper,
    call: &Call<Dismantle>,
    task: &TaskHandle,
    host: &Host<'_>,
    row: Option<&str>,
    attempt: &mut Attempt,
) -> Result<()> {
    finish_running(task, host).await?;
    let now = PROGRAM.of_the_panel(&host.software().list().await?)?;
    as_asked(call, now, attempt.begun).await?;
    let gone = now == SoftwarePresence::Absent;
    if !gone {
        refuse_off(call, call.db(), POSTGRESQL, ERROR_REMOVE_OFF).await?;
    }
    if let Some(row) = row {
        let tx = begin(call.db()).await?;
        let marked = keeper.leave(&tx, row).await?;
        commit(tx).await?;
        attempt.marked |= marked;
    }
    if gone {
        return Ok(());
    }
    PROGRAM.take_away(task, host, attempt).await
}

async fn as_asked(call: &Call<Dismantle>, now: SoftwarePresence, begun: bool) -> Result<()> {
    let Dismantle { id, seen, .. } = call.params();
    let row = local(call.db()).await?;
    let same_row = if id == POSTGRESQL {
        row.is_none()
    } else {
        row.is_some_and(|row| row.id == *id && server::leaving(&row))
    };
    if same_row && as_seen(*seen, now, begun) {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_CHANGED))
    }
}

async fn stays(
    keeper: &Keeper,
    call: &Call<Dismantle>,
    host: &Host<'_>,
    id: &str,
    attempt: &Attempt,
) {
    let found = host.software().list().await;
    let on = refuse_off(call, call.db(), POSTGRESQL, ERROR_REMOVE_OFF)
        .await
        .is_ok();
    let kept = match found.and_then(|software| PROGRAM.presence(&software)) {
        Ok(SoftwarePresence::Absent) => return,
        Ok(SoftwarePresence::Partial | SoftwarePresence::Foreign) if !attempt.left_no_trace() => {
            return;
        }
        Err(unknown) if !attempt.left_no_trace() => Err(unknown),
        Ok(_) if on => keeper.stay(call.db(), origin(call), id).await,
        Ok(_) | Err(_) => keeper.release(call.db(), id).await,
    };
    if let Err(unsettled) = kept {
        tracing::error!(
            server = id,
            error = %unsettled,
            "the PostgreSQL of this host was not removed and its row could not be checked again"
        );
    }
}

fn chosen(port: u16) -> Result<u16> {
    if port == PANEL_PORT {
        Err(KeelError::validation(ERROR_PANEL_PORT)
            .field("port")
            .param("port", port))
    } else {
        Ok(port)
    }
}

fn is_free(port: u16) -> bool {
    let taken = |error: std::io::Error| error.kind() == std::io::ErrorKind::AddrInUse;
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        && !TcpListener::bind((Ipv6Addr::LOCALHOST, port)).is_err_and(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_of_the_database_of_the_panel_is_refused() {
        assert!(chosen(PANEL_PORT).is_err());
        assert_eq!(chosen(FIRST_PORT).expect("a port"), FIRST_PORT);
    }
}
