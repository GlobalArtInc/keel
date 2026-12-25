use std::net::{Ipv4Addr, TcpListener};

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::task::{CANCELLED_KEY, TaskHandle};
use keel::types::Scope;
use keel_host::api::{
    Host, HostExecutor, Origin, SoftwareList, SoftwareModule, SoftwareOptions, SoftwarePhase,
    SoftwarePresence, SoftwareProgram, follow_software,
};

use crate::component::ID;
use crate::host::{begin, commit};
use crate::servers::{Keeper, say};
use crate::{PRODUCT, server};

pub(crate) const INSTALL: &str = "hosting.database.postgresql.install";
pub(crate) const REMOVE: &str = "hosting.database.postgresql.remove";
const DEFAULTS: &str = "hosting.database.postgresql.defaults";
const SETUP: &str = "hosting.database.postgresql.setup";
const DISMANTLE: &str = "hosting.database.postgresql.dismantle";
const CLASS: &str = "hosting_database.postgresql";
const TITLE: &str = "hosting.database.postgresql.install.title";
const SUBMIT: &str = "hosting.database.postgresql.submit";
const NOTE: &str = "hosting.database.postgresql.note.server";
const NOTE_BACKUPS: &str = "hosting.database.postgresql.note.backups";
const HELP_PHP: &str = "hosting.database.postgresql.help.php_version";
const LOG_PRESENT: &str = "hosting.database.postgresql.log.present";
const LOG_MODULE_PRESENT: &str = "hosting.database.postgresql.log.module_present";
const LOG_MODULE_ABSENT: &str = "hosting.database.postgresql.log.module_absent";
const LOG_REGISTERED: &str = "hosting.database.postgresql.log.registered";
const ERROR_OFF: &str = "hosting.database.postgresql.error.off";
const ERROR_UNKNOWN: &str = "hosting.database.postgresql.error.unknown";
const ERROR_NOT_ALLOWED: &str = "hosting.database.postgresql.error.not_allowed";
const ERROR_PANEL_PORT: &str = "hosting.database.postgresql.error.panel_port";
const ERROR_PORT_TAKEN: &str = "hosting.database.postgresql.error.port_taken";
const ERROR_KEPT: &str = "hosting.database.postgresql.error.kept";
const ERROR_NO_TASK: &str = "hosting.database.postgresql.error.no_task";
const HOST_NOT_FOUND: &str = "host.error.not_found";
const POSTGRESQL: &str = "postgresql";
const PHP: &str = "php";
const PGSQL: &str = "pgsql";
const POLICY: &str = "software.allow";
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
            allowed(&software)?;
            let port = match host.postgres().cluster().await? {
                Some(cluster) => cluster.port,
                None => (FIRST_PORT..=LAST_PORT)
                    .find(|port| is_free(*port))
                    .unwrap_or(FIRST_PORT),
            };
            let php = lacking_module(&software);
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
            .note_after(NOTE_BACKUPS)
            .note_tone(NoteTone::Warning)
            .field("php")
            .show_if("phpOffered"))
        .handler(|call: Call<Install>| async move {
            refuse_off(&call)?;
            let Install { port, php, .. } = call.params();
            let setup = Setup {
                port: chosen(*port)?,
                php: *php,
            };
            queued(&call, SETUP, serde_json::to_value(setup)?).await
        })
}

pub(crate) async fn admit(call: Call<Value>) -> Result<Before> {
    refuse_off(&call)?;
    let given: Install = serde_json::from_value(call.params().clone())?;
    let port = chosen(given.port)?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(&call));
    allowed(&host.software().list().await?)?;
    if host.postgres().cluster().await?.is_none() && !is_free(port) {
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
            let task = running_task(&call)?;
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            finish_running(task, &host).await?;
            match host.postgres().cluster().await? {
                Some(cluster) if cluster.running => {
                    let present = json!({ "port": cluster.port });
                    task.log(&spoken(&call, LOG_PRESENT, present)?).await?;
                }
                stopped => {
                    refuse_off(&call)?;
                    let options = SoftwareOptions {
                        port: Some(stopped.map_or(*port, |cluster| cluster.port)),
                    };
                    let job = host
                        .software()
                        .install_with(POSTGRESQL, &[], &options)
                        .await?;
                    follow_software(task, &host, &job).await?;
                }
            }
            if *php {
                add_module(&call, task, &host).await?;
            }
            if task.is_cancelled() {
                return Err(task.cancelled());
            }
            let row = Keeper::of(&call)?
                .register(call.db(), origin(&call))
                .await?;
            let address = json!({
                "address": format!("{}:{}", row.host.unwrap_or_default(), row.port.unwrap_or_default()),
            });
            task.log(&spoken(&call, LOG_REGISTERED, address)?).await?;
            Ok(Settled { server: row.id })
        })
}

pub(crate) fn remove() -> FunctionDef {
    function::<Pick, TaskRef>(REMOVE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id.as_str();
            Keeper::of(&call)?.leave(call.tx()?, id).await?;
            queued(&call, DISMANTLE, json!({ "id": id })).await
        })
}

pub(crate) fn dismantle() -> FunctionDef {
    function::<Pick, Settled>(DISMANTLE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Pick>| async move {
            let id = call.params().id.as_str();
            let settled = Settled {
                server: id.to_owned(),
            };
            let task = running_task(&call)?;
            let db = call.db();
            if server::Entity::find_by_id(id).one(db).await?.is_none() {
                return Ok(settled);
            }
            let keeper = Keeper::of(&call)?;
            let tx = begin(db).await?;
            keeper.leave(&tx, id).await?;
            commit(tx).await?;
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(origin(&call));
            match removed(task, &host).await {
                Ok(()) => {
                    keeper.drop_row(db, id).await?;
                    Ok(settled)
                }
                Err(refused) => {
                    if refused.key() != CANCELLED_KEY {
                        stays(&keeper, &call, &host, id).await;
                    }
                    Err(refused)
                }
            }
        })
}

async fn removed(task: &TaskHandle, host: &Host<'_>) -> Result<()> {
    finish_running(task, host).await?;
    if host.postgres().cluster().await?.is_none() {
        return Ok(());
    }
    let job = host.software().remove(POSTGRESQL, &[]).await?;
    follow_software(task, host, &job).await?;
    match host.postgres().cluster().await? {
        None => Ok(()),
        Some(_) => Err(KeelError::conflict(ERROR_KEPT)),
    }
}

async fn stays(keeper: &Keeper, call: &Call<Pick>, host: &Host<'_>, id: &str) {
    let kept = match host.postgres().cluster().await {
        Ok(None) => return,
        Ok(Some(_)) => keeper.stay(call.db(), origin(call), id).await,
        Err(unknown) => Err(unknown),
    };
    if let Err(unsettled) = kept {
        tracing::error!(
            server = id,
            error = %unsettled,
            "the PostgreSQL of this host was not removed and its row could not be checked again"
        );
    }
}

async fn finish_running(task: &TaskHandle, host: &Host<'_>) -> Result<()> {
    let Some(job) = host.software().list().await?.job else {
        return Ok(());
    };
    let ours = match host.software().progress(&job, 0).await {
        Ok(progress) => {
            progress.state == SoftwarePhase::Running
                && [POSTGRESQL, PHP].contains(&progress.program.as_str())
        }
        Err(gone) if gone.key() == HOST_NOT_FOUND => false,
        Err(refused) => return Err(refused),
    };
    if !ours {
        return Ok(());
    }
    match follow_software(task, host, &job).await {
        Err(stopped) if stopped.key() == CANCELLED_KEY => Err(stopped),
        Err(failed) => {
            tracing::warn!(
                job,
                error = failed.key(),
                "the change of the software begun before this task failed; the task goes on from what is there"
            );
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

async fn add_module(call: &Call<Setup>, task: &TaskHandle, host: &Host<'_>) -> Result<()> {
    let software = host.software().list().await?;
    let Some((_, module)) = php_module(&software) else {
        return task.log(&spoken(call, LOG_MODULE_ABSENT, json!({}))?).await;
    };
    if module.installed {
        return task
            .log(&spoken(call, LOG_MODULE_PRESENT, json!({}))?)
            .await;
    }
    let job = host
        .software()
        .install_with(PHP, &[PGSQL], &SoftwareOptions::default())
        .await?;
    follow_software(task, host, &job).await
}

async fn queued<P>(call: &Call<P>, function: &str, params: Value) -> Result<TaskRef> {
    let runner = call.require::<dyn TaskRunner>()?;
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![function.to_owned()]);
    let id = runner
        .enqueue(
            call.tx()?,
            TaskSpec {
                function: function.to_owned(),
                params,
                principal,
                class: CLASS.to_owned(),
                resumable: true,
                request_id: Some(call.request_id().to_owned()),
            },
        )
        .await?;
    call.after_commit(move |_| async move { runner.wake(id).await });
    Ok(TaskRef::new(id))
}

fn running_task<P>(call: &Call<P>) -> Result<&TaskHandle> {
    call.task()
        .ok_or_else(|| KeelError::internal(ERROR_NO_TASK))
}

fn origin<P>(call: &Call<P>) -> Origin {
    Origin::new(PRODUCT, call.principal(), call.request_id())
}

fn spoken<P>(call: &Call<P>, key: &str, params: Value) -> Result<String> {
    let texts = call.require::<dyn Texts>()?;
    Ok(say(texts.as_ref(), &call.principal().lang, key, params))
}

fn refuse_off<P>(call: &Call<P>) -> Result<()> {
    let components = call.require::<dyn Components>()?;
    if components.shown(ID) && !components.paused(ID) {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_OFF))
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
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn program<'a>(software: &'a SoftwareList, id: &str) -> Option<&'a SoftwareProgram> {
    software.programs.iter().find(|program| program.id == id)
}

fn allowed(software: &SoftwareList) -> Result<()> {
    let program =
        program(software, POSTGRESQL).ok_or_else(|| KeelError::unavailable(ERROR_UNKNOWN))?;
    if program.allowed {
        return Ok(());
    }
    let (setting, add) = match &program.missing {
        Some(missing) => (missing.key.as_str(), missing.add.join(", ")),
        None => (POLICY, POSTGRESQL.to_owned()),
    };
    Err(KeelError::forbidden(ERROR_NOT_ALLOWED)
        .param("setting", setting)
        .param("add", add))
}

fn php_module(software: &SoftwareList) -> Option<(&SoftwareProgram, &SoftwareModule)> {
    let php = program(software, PHP).filter(|php| php.state == SoftwarePresence::Installed)?;
    let module = php.modules.iter().find(|module| module.id == PGSQL)?;
    Some((php, module))
}

fn lacking_module(software: &SoftwareList) -> Option<&SoftwareProgram> {
    php_module(software)
        .filter(|(_, module)| !module.installed && module.installable && module.allowed)
        .map(|(php, _)| php)
}

fn shown_release(php: &SoftwareProgram) -> String {
    let version = php.version.as_deref().unwrap_or(php.release.as_str());
    let bare = version
        .split_once(':')
        .map_or(version, |(_, version)| version);
    bare.split(['.', '+', '-'])
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn software(postgresql: Value, php: Value) -> SoftwareList {
        let program = |id: &str, given: Value| {
            let mut program = json!({
                "id": id, "title": id, "release": "8.4", "state": "installed", "version": null,
                "packages": [], "services": [], "installable": true, "removable": true,
                "allowed": true, "missing": null, "modules": [],
            });
            for (key, value) in given.as_object().expect("an object") {
                program[key] = value.clone();
            }
            program
        };
        serde_json::from_value(json!({
            "job": null,
            "programs": [program(POSTGRESQL, postgresql), program(PHP, php)],
        }))
        .expect("the software of a host")
    }

    fn module(installed: bool, allowed: bool) -> Value {
        json!({
            "version": "8.4.29-1~deb13u1",
            "modules": [{
                "id": PGSQL, "installed": installed, "version": null, "installable": true,
                "removable": true, "allowed": allowed, "missing": null,
            }],
        })
    }

    #[test]
    fn a_program_the_policy_lacks_is_refused_with_the_line_root_has_to_add() {
        let missing = json!({
            "allowed": false,
            "missing": { "key": "software.allow", "add": ["postgresql"] },
        });
        let refused = allowed(&software(missing, json!({}))).expect_err("a refusal");
        assert_eq!(refused.key(), ERROR_NOT_ALLOWED);
        assert_eq!(refused.params()["setting"], "software.allow");
        assert_eq!(refused.params()["add"], "postgresql");
        allowed(&software(json!({}), json!({}))).expect("an allowed program");
    }

    #[test]
    fn the_php_module_is_offered_only_where_php_is_installed_without_it_and_the_policy_allows_it() {
        let offered = software(json!({}), module(false, true));
        assert_eq!(
            lacking_module(&offered).map(shown_release).as_deref(),
            Some("8.4")
        );
        let mut absent = module(false, true);
        absent["state"] = json!("absent");
        for php in [module(true, true), module(false, false), absent, json!({})] {
            assert!(lacking_module(&software(json!({}), php)).is_none());
        }
    }

    #[test]
    fn the_port_of_the_database_of_the_panel_is_refused() {
        assert!(chosen(PANEL_PORT).is_err());
        assert_eq!(chosen(FIRST_PORT).expect("a port"), FIRST_PORT);
    }
}
