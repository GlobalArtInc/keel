use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel::sdk::system::{TaskRunner, TaskSpec, Texts};
use keel::sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY, TaskHandle};
use keel::types::Scope;
use keel_host::api::{
    Host, HostExecutor, Origin, Patience, SoftwareAction, SoftwareList, SoftwareModule,
    SoftwareOptions, SoftwarePhase, SoftwarePresence, SoftwareProgram, SoftwareStage,
    SoftwareStepPhase, follow_software,
};

use crate::component::ID;
use crate::host::{begin, commit};
use crate::servers::{Keeper, address, forged, local, say};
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
const ERROR_PANEL_PORT: &str = "hosting.database.postgresql.error.panel_port";
const ERROR_PORT_TAKEN: &str = "hosting.database.postgresql.error.port_taken";
const ERROR_KEPT: &str = "hosting.database.postgresql.error.kept";
const ERROR_CHANGED: &str = "hosting.database.postgresql.error.changed";
const ERROR_NO_TASK: &str = "hosting.database.postgresql.error.no_task";
const HOST_NOT_FOUND: &str = "host.error.not_found";
const HOST_FRAME: &str = "host.error.frame";
pub(crate) const POSTGRESQL: &str = "postgresql";
const PHP: &str = "php";
const PGSQL: &str = "pgsql";
const POLICY: &str = "software.allow";
const PANEL_PORT: u16 = 5432;
const FIRST_PORT: u16 = 5433;
const LAST_PORT: u16 = 5532;
const PORT_MIN: u16 = 1024;
const ID_MAX: usize = 64;
const SEEN: &str = "seen";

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

#[derive(Default)]
pub(crate) struct Underway(Mutex<Option<SoftwareAction>>);

struct Turn(Arc<Underway>);

impl Underway {
    fn action(&self) -> MutexGuard<'_, Option<SoftwareAction>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn now(&self) -> Option<SoftwareAction> {
        *self.action()
    }

    fn begin(self: Arc<Self>, action: SoftwareAction) -> Turn {
        *self.action() = Some(action);
        Turn(self)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *self.0.action() = None;
    }
}

struct Attempt {
    marked: bool,
    begun: bool,
}

impl Attempt {
    fn left_no_trace(&self) -> bool {
        self.marked && !self.begun
    }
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
            .field("php")
            .show_if("phpOffered"))
        .handler(|call: Call<Install>| async move {
            refuse_off(&call, ERROR_OFF)?;
            let Install { port, php, .. } = call.params();
            let setup = Setup {
                port: chosen(*port)?,
                php: *php,
            };
            queued(&call, SETUP, serde_json::to_value(setup)?).await
        })
}

pub(crate) async fn admit(call: Call<Value>) -> Result<Before> {
    refuse_off(&call, ERROR_OFF)?;
    let given: Install = serde_json::from_value(call.params().clone())?;
    let port = chosen(given.port)?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(&call));
    let software = host.software().list().await?;
    allowed(&software)?;
    if presence(&software)? == SoftwarePresence::Absent && !is_free(port) {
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
            let turn = call.require::<Underway>()?.begin(SoftwareAction::Install);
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
            let module = if let Some(stop) = task.stop() {
                Err(task.stopped(stop))
            } else if *php {
                add_module(&call, task, &host).await
            } else {
                Ok(())
            };
            if *php && module.is_err() {
                task.log(&spoken(&call, LOG_MODULE_FAILED, json!({}))?)
                    .await?;
            }
            module?;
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
        refuse_off(call, ERROR_OFF)?;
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
    refuse_off(&call, ERROR_REMOVE_OFF)?;
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(origin(&call));
    let seen = of_the_panel(&host.software().list().await?)?;
    Ok(Before::Enrich(json!({ SEEN: seen })))
}

pub(crate) fn remove() -> FunctionDef {
    function::<Pick, TaskRef>(REMOVE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            refuse_off(&call, ERROR_REMOVE_OFF)?;
            let Pick { id, seen } = call.params();
            let seen = seen.ok_or_else(forged)?;
            let tx = call.tx()?;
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
            let task = running_task(&call)?;
            let db = call.db();
            let row = (id != POSTGRESQL).then_some(id);
            if row.is_some() && server::Entity::find_by_id(id).one(db).await?.is_none() {
                return Ok(settled);
            }
            let _turn = call.require::<Underway>()?.begin(SoftwareAction::Remove);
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
                    Err(refused) if is_stop(refused) && !attempt.left_no_trace() => {}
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
    let now = of_the_panel(&host.software().list().await?)?;
    as_asked(call, now, attempt.begun).await?;
    let gone = now == SoftwarePresence::Absent;
    if !gone {
        refuse_off(call, ERROR_REMOVE_OFF)?;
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
    task.checkpoint(&json!({ "asked": POSTGRESQL })).await?;
    let resumed = std::mem::replace(&mut attempt.begun, true);
    let job = match host.software().remove(POSTGRESQL, &[]).await {
        Ok(job) => job,
        Err(refused) => {
            attempt.begun = resumed || Patience::covers(&refused) || refused.key() == HOST_FRAME;
            return Err(refused);
        }
    };
    if let Err(failed) = follow_software(task, host, &job).await {
        attempt.begun = resumed || !stopped_at_the_check(host, &job).await;
        return Err(failed);
    }
    match presence(&host.software().list().await?)? {
        SoftwarePresence::Absent => Ok(()),
        SoftwarePresence::Installed | SoftwarePresence::Partial | SoftwarePresence::Foreign => {
            Err(KeelError::conflict(ERROR_KEPT))
        }
    }
}

async fn stopped_at_the_check(host: &Host<'_>, job: &str) -> bool {
    match host.software().progress(job, 0).await {
        Ok(progress) => {
            [SoftwarePhase::Failed, SoftwarePhase::Interrupted].contains(&progress.state)
                && progress.steps.iter().any(|step| {
                    step.step == SoftwareStage::Check && step.state != SoftwareStepPhase::Done
                })
        }
        Err(unknown) => {
            tracing::warn!(
                job,
                error = %unknown,
                "the steps of the removal are not known, so it is taken as begun"
            );
            false
        }
    }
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

fn as_seen(seen: SoftwarePresence, now: SoftwarePresence, begun: bool) -> bool {
    now == seen || now == SoftwarePresence::Absent || (begun && now == SoftwarePresence::Partial)
}

async fn stays(
    keeper: &Keeper,
    call: &Call<Dismantle>,
    host: &Host<'_>,
    id: &str,
    attempt: &Attempt,
) {
    let found = host.software().list().await;
    let on = refuse_off(call, ERROR_REMOVE_OFF).is_ok();
    let kept = match found.and_then(|software| presence(&software)) {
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

fn is_stop(error: &KeelError) -> bool {
    matches!(error.key(), CANCELLED_KEY | INTERRUPTED_KEY)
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
        Err(stopped) if is_stop(&stopped) => Err(stopped),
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
                sequence: Vec::new(),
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

fn refuse_off<P>(call: &Call<P>, error: &str) -> Result<()> {
    let components = call.require::<dyn Components>()?;
    if components.shown(ID) && !components.paused(ID) {
        Ok(())
    } else {
        Err(KeelError::conflict(error))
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

fn program<'a>(software: &'a SoftwareList, id: &str) -> Option<&'a SoftwareProgram> {
    software.programs.iter().find(|program| program.id == id)
}

fn postgresql(software: &SoftwareList) -> Result<&SoftwareProgram> {
    program(software, POSTGRESQL).ok_or_else(|| KeelError::unavailable(ERROR_UNKNOWN))
}

fn presence(software: &SoftwareList) -> Result<SoftwarePresence> {
    Ok(postgresql(software)?.state)
}

fn of_the_panel(software: &SoftwareList) -> Result<SoftwarePresence> {
    let program = postgresql(software)?;
    match program.foreign() {
        Some(refused) => Err(refused),
        None => Ok(program.state),
    }
}

fn allowed(software: &SoftwareList) -> Result<()> {
    let program = postgresql(software)?;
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
    fn a_removal_goes_on_only_from_the_state_it_was_asked_in_or_from_what_it_began() {
        use SoftwarePresence::{Absent, Installed, Partial};
        for (seen, now, begun, goes_on) in [
            (Installed, Installed, false, true),
            (Partial, Partial, false, true),
            (Installed, Absent, false, true),
            (Partial, Installed, false, false),
            (Absent, Installed, false, false),
            (Absent, Partial, false, false),
            (Installed, Partial, false, false),
            (Installed, Partial, true, true),
            (Partial, Installed, true, false),
        ] {
            assert_eq!(
                as_seen(seen, now, begun),
                goes_on,
                "{seen:?} {now:?} {begun}"
            );
        }
    }

    #[test]
    fn the_port_of_the_database_of_the_panel_is_refused() {
        assert!(chosen(PANEL_PORT).is_err());
        assert_eq!(chosen(FIRST_PORT).expect("a port"), FIRST_PORT);
    }
}
