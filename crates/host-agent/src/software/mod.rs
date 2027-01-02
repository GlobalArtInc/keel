mod apt;
pub(crate) mod catalogue;
mod grant;
mod preview;
mod recipe;
#[cfg(test)]
mod rehearsal;
mod store;
mod worker;

use std::fs::Metadata;
use std::io;
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use keel_types::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::journal::{self, SoftwareEnd};
use crate::ops::parse;
use crate::policy::{DEFAULT_KEEL, Policy, tool};
use crate::postgres::{self, Cluster};
use crate::process;
use crate::protocol::{
    ERROR_BUSY, ERROR_EXEC_FAILED, ERROR_INTERRUPTED, ERROR_IO, ERROR_NOT_FOUND, ERROR_UNAVAILABLE,
    ERROR_UNSUPPORTED, Failure, Request,
};
use apt::Action;
use catalogue::{CONTAINERS, GUARD, Inventory, Kind, Module, Presence, Program, programs};
use grant::{Grant, Missing};
use store::{Job, Phase, State, now};

pub(crate) use store::Store;
pub(crate) use worker::mariadb_startable;
pub use worker::serve;

pub(crate) const OP_LIST: &str = "host.software.list";
pub(crate) const OP_INSTALL: &str = "host.software.install";
pub(crate) const OP_REMOVE: &str = "host.software.remove";
pub(crate) const OP_PREVIEW: &str = "host.software.preview";
pub(crate) const OP_PROGRESS: &str = "host.software.progress";

pub(crate) const SUBCOMMAND: &str = "agent-software";
const UNIT: &str = "keel-software";
const UNIT_FILE: &str = "keel-software.service";
pub(crate) const SHOW_STANDING: &str = "--property=ActiveState,UnitFileState";
const ACTIVE_STATE: &str = "ActiveState=";
const UNIT_FILE_STATE: &str = "UnitFileState=";
const ACTIVE: &str = "active";
const INACTIVE: &str = "inactive";
const DEACTIVATING: &str = "deactivating";
pub(crate) const FAILED: &str = "failed";
const LOCK_PATIENCE: Duration = Duration::from_secs(5 * 60);
const UPDATE_LIMIT: Duration = Duration::from_secs(5 * 60);
const APT_FLOOR: Duration = Duration::from_secs(30 * 60);
const REST_LIMIT: Duration = Duration::from_secs(10 * 60);
const LEAVE_ROUNDS: u32 = 10;
const LEAVE_PAUSE: Duration = Duration::from_millis(200);
const PAGE_LIMIT: u64 = 64 * 1024;
const NAMED_ROOT: &str = "named";
const NAMED_DIR: &str = "etc/bind/keel";
const GUARD_UNIT: &str = "etc/systemd/system/keel-guard.service";
const GUARD_ENABLED: &str = "etc/systemd/system/sysinit.target.wants/keel-guard.service";
const ZONES_INDEX: &str = "keel-dns-zones.conf";
const PANEL: &str = "panel";
const ACCESS: &str = "access";
const ACCESS_RULES: &str = "etc/ssh/sshd_config.d/keel-panel-access.conf";
const ACCESS_UNREAD: &str = "run/keel-setup/ssh.service.stale";
const MAIL_MARKS: &[&[&str]] = &[
    &[
        "etc/keel-mail-filter/ready",
        "etc/keel-mail-filter/own-filter",
    ],
    &[
        "etc/postfix/keel/submission-ready",
        "etc/postfix/keel/own-submission",
    ],
    #[cfg(feature = "webmail")]
    &["etc/keel-webmail/ready", "etc/keel-webmail/turned-off"],
    #[cfg(feature = "webmail")]
    &[
        "etc/keel-webmail/sends",
        "etc/keel-webmail/reads-only",
        "etc/keel-webmail/turned-off",
    ],
    #[cfg(feature = "webmail")]
    &[
        "etc/keel-webmail/keeps-entries",
        "etc/keel-webmail/turned-off",
    ],
];

#[derive(Default)]
pub(crate) struct Desk {
    turn: Mutex<()>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    program: String,
    #[serde(default)]
    modules: Vec<String>,
    #[serde(default)]
    port: Option<u16>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    job: String,
    #[serde(default)]
    from: u64,
}

pub(crate) fn execute(
    policy: &Policy,
    desk: &Desk,
    node: Option<Id>,
    request: &Request,
) -> Option<Result<Value, Failure>> {
    let args = &request.args;
    match request.op.as_str() {
        OP_LIST => Some(parse::<Empty>(args).and_then(|Empty {}| list(policy, desk))),
        OP_INSTALL => Some(
            parse(args).and_then(|args| change(policy, desk, node, request, Action::Install, args)),
        ),
        OP_REMOVE => Some(
            parse(args).and_then(|args| change(policy, desk, node, request, Action::Remove, args)),
        ),
        OP_PREVIEW => {
            Some(parse::<preview::Args>(args).and_then(|args| preview::preview(policy, &args)))
        }
        OP_PROGRESS => Some(parse(args).and_then(|args| progress(policy, desk, args))),
        _ => None,
    }
}

pub(crate) fn idle(policy: &Policy, desk: &Desk) -> Result<(), Failure> {
    match running(policy, desk)? {
        Some(running) => Err(busy(&running)),
        None => Ok(()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Subject {
    pub(crate) program: &'static str,
    pub(crate) modules: String,
}

pub(crate) fn subject(request: &Request) -> Option<Subject> {
    if ![OP_INSTALL, OP_REMOVE, OP_PREVIEW].contains(&request.op.as_str()) {
        return None;
    }
    let (program, modules) = parse::<Change>(&request.args)
        .and_then(|args| chosen(&args))
        .ok()?;
    Some(Subject {
        program: program.id,
        modules: ids(&modules).join(","),
    })
}

pub(crate) fn permitted(policy: &Policy, id: &str) -> Result<(), Failure> {
    let program = known(id)?;
    granted(policy, program, &[], program.release)
}

fn known(id: &str) -> Result<&'static Program, Failure> {
    catalogue::program(id)
        .ok_or_else(|| Failure::args("program is not an id of the software catalogue"))
}

pub(crate) fn planned_removals(text: &str) -> Result<Vec<String>, Failure> {
    apt::plan(text)
        .map(|plan| plan.removed)
        .map_err(|detail| Failure::new(ERROR_EXEC_FAILED, detail))
}

fn list(policy: &Policy, desk: &Desk) -> Result<Value, Failure> {
    let (cluster, reason) = clients_server(policy)?;
    let inventory = inventory(policy)?
        .with_cluster(cluster)
        .with_mariadb_unfinished(mariadb_unfinished(policy)?)
        .with_containers(names_containers(policy))
        .with_guard(has_guard(policy))
        .with_dns_unprepared(dns_unprepared(policy))
        .with_mail_unfinished(mail_unfinished(policy))
        .with_access(access(policy));
    let grant = Grant::of(policy);
    let programs: Vec<Value> = programs()
        .map(|program| described(policy, program, &inventory, &grant, reason.as_deref()))
        .collect();
    let job = running(policy, desk)?.map(|running| running.id);
    Ok(json!({ "job": job, "programs": programs }))
}

fn clients_server(policy: &Policy) -> Result<(Presence, Option<String>), Failure> {
    Ok(match Cluster::new(policy).state()? {
        postgres::State::Ours => (Presence::Installed, None),
        postgres::State::Unfinished | postgres::State::Loose => (Presence::Partial, None),
        postgres::State::Absent => (Presence::Absent, None),
        postgres::State::Foreign(reason) => {
            (Presence::Foreign, Some(postgres::foreign(&reason).detail))
        }
    })
}

fn mariadb_unfinished(policy: &Policy) -> Result<bool, Failure> {
    match Store::open(&policy.tools().software_dir)? {
        Some(store) => worker::mariadb_unfinished(&store),
        None => Ok(false),
    }
}

fn names_containers(policy: &Policy) -> bool {
    policy.class(CONTAINERS, CONTAINERS).is_some()
}

fn has_guard(policy: &Policy) -> bool {
    policy.class(GUARD, GUARD).is_some() && starts_guard(&policy.tools().system_root)
}

fn starts_guard(system_root: &Path) -> bool {
    let is = |name: &str, expected: fn(&Metadata) -> bool| {
        let path = system_root.join(name);
        match path.symlink_metadata() {
            Ok(found) => expected(&found),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "it is not known whether the firewall loads when the server starts, so its setup is taken as unfinished"
                );
                false
            }
        }
    };
    is(GUARD_UNIT, Metadata::is_file) && is(GUARD_ENABLED, Metadata::is_symlink)
}

fn dns_unprepared(policy: &Policy) -> bool {
    let shipped = policy.tools().system_root.join(NAMED_DIR);
    iter::once(shipped.as_path())
        .chain(policy.root(NAMED_ROOT))
        .all(|folder| {
            let index = folder.join(ZONES_INDEX);
            match index.try_exists() {
                Ok(is_there) => !is_there,
                Err(error) => {
                    tracing::warn!(
                        path = %index.display(),
                        %error,
                        "it is not known whether BIND is prepared for the panel, so it is taken as prepared"
                    );
                    false
                }
            }
        })
}

fn mail_unfinished(policy: &Policy) -> bool {
    let is_missing = |mark: &str| {
        let mark = policy.tools().system_root.join(mark);
        match mark.try_exists() {
            Ok(is_there) => !is_there,
            Err(error) => {
                tracing::warn!(
                    path = %mark.display(),
                    %error,
                    "it is not known whether the setup of the mail has ended, so it is taken as ended"
                );
                false
            }
        }
    };
    MAIL_MARKS
        .iter()
        .any(|marks| marks.iter().all(|mark| is_missing(mark)))
}

fn access(policy: &Policy) -> Presence {
    let is_there = |name: &str, otherwise: bool| {
        let path = policy.tools().system_root.join(name);
        path.try_exists().unwrap_or_else(|error| {
            tracing::warn!(
                path = %path.display(),
                %error,
                "it is not known whether the setup of the access over SSH has ended, so it is taken as unfinished"
            );
            otherwise
        })
    };
    let is_named = policy.class(PANEL, ACCESS).is_some();
    match (
        is_named,
        is_there(ACCESS_RULES, !is_named),
        is_there(ACCESS_UNREAD, true),
    ) {
        (true, true, false) => Presence::Installed,
        (false, false, false) => Presence::Absent,
        _ => Presence::Partial,
    }
}

fn missing(policy: &Policy, grant: &Grant<'_>, program: &Program) -> Option<Missing> {
    grant
        .program(program)
        .or_else(|| grant::unserved(policy, program))
}

fn described(
    policy: &Policy,
    program: &Program,
    inventory: &Inventory,
    grant: &Grant<'_>,
    reason: Option<&str>,
) -> Value {
    let version = inventory
        .php_version()
        .unwrap_or_else(|| program.release.to_owned());
    let missing = missing(policy, grant, program);
    let presence = program.presence(inventory);
    let packages: Vec<Value> = program
        .listed_packages(inventory)
        .iter()
        .map(|name| json!({ "name": name, "version": inventory.version(name) }))
        .collect();
    let modules: Vec<Value> = program
        .modules
        .iter()
        .map(|module| {
            let missing = grant.module(program, module, &version);
            let held = module.held_by(&version);
            json!({
                "id": module.id,
                "installed": inventory.version(&held).is_some(),
                "version": inventory.version(&held),
                "installable": presence != Presence::Absent,
                "removable": module.removable,
                "allowed": missing.is_none(),
                "missing": missing,
            })
        })
        .collect();
    json!({
        "id": program.id,
        "title": program.title,
        "release": program.release,
        "state": presence,
        "reason": reason.filter(|_| presence == Presence::Foreign),
        "version": program.version(inventory),
        "packages": packages,
        "services": program.services(inventory),
        "installable": program.installable,
        "removable": program.removable,
        "allowed": missing.is_none(),
        "missing": missing,
        "modules": modules,
    })
}

fn chosen(args: &Change) -> Result<(&'static Program, Vec<&'static Module>), Failure> {
    let program = known(&args.program)?;
    if args.modules.len() > program.modules.len() {
        return Err(Failure::args(format!(
            "{} has {} module(s) in the catalogue",
            program.id,
            program.modules.len()
        )));
    }
    for id in &args.modules {
        if program.module(id).is_none() {
            return Err(Failure::args(format!(
                "modules names something the catalogue does not list for {}",
                program.id
            )));
        }
    }
    let modules = program
        .modules
        .iter()
        .filter(|module| args.modules.iter().any(|id| id == module.id))
        .collect();
    Ok((program, modules))
}

fn ids(modules: &[&Module]) -> Vec<&'static str> {
    modules.iter().map(|module| module.id).collect()
}

fn supported(action: Action, program: &Program, modules: &[&Module]) -> Result<(), Failure> {
    let unsupported = |detail: String| Err(Failure::new(ERROR_UNSUPPORTED, detail));
    if modules.is_empty() {
        let whole = match action {
            Action::Install => program.installable,
            Action::Remove => program.removable,
        };
        if whole {
            return Ok(());
        }
        return unsupported(if program.modules.is_empty() {
            format!(
                "the agent does not {} {} yet",
                action.as_str(),
                program.title
            )
        } else {
            format!(
                "the agent does not {} {} itself yet, only its modules",
                action.as_str(),
                program.title
            )
        });
    }
    match modules
        .iter()
        .find(|module| action == Action::Remove && !module.removable)
    {
        Some(module) => unsupported(format!(
            "{} is a part of {} and cannot be removed alone",
            module.id, program.title
        )),
        None => Ok(()),
    }
}

fn granted(
    policy: &Policy,
    program: &Program,
    modules: &[&Module],
    version: &str,
) -> Result<(), Failure> {
    let grant = Grant::of(policy);
    let missing = if modules.is_empty() {
        missing(policy, &grant, program)
    } else {
        modules
            .iter()
            .find_map(|module| grant.module(program, module, version))
    };
    match missing {
        Some(missing) => Err(Failure::policy(format!(
            "the policy does not allow {}: {missing}",
            program.title
        ))),
        None => Ok(()),
    }
}

struct Order {
    program: &'static Program,
    modules: Vec<&'static Module>,
    packages: Vec<&'static str>,
    version: String,
}

impl Order {
    fn of(program: &'static Program, modules: Vec<&'static Module>, version: String) -> Self {
        Self {
            program,
            modules,
            packages: program.packages.to_vec(),
            version,
        }
    }
}

fn ordered(
    policy: &Policy,
    inventory: &Inventory,
    action: Action,
    args: &Change,
) -> Result<Order, Failure> {
    let (program, modules) = chosen(args)?;
    if args.port.is_some() && (action != Action::Install || program.kind != Kind::Cluster) {
        return Err(Failure::args(format!(
            "a port is not an argument of the {} of {}",
            action.as_str(),
            program.title
        )));
    }
    supported(action, program, &modules)?;
    let version = inventory
        .php_version()
        .unwrap_or_else(|| program.release.to_owned());
    granted(policy, program, &modules, &version)?;
    if !modules.is_empty() && program.presence(inventory) == Presence::Absent {
        return Err(Failure::new(
            ERROR_NOT_FOUND,
            format!("{} is not installed on this host", program.title),
        ));
    }
    Ok(Order::of(program, modules, version))
}

fn change(
    policy: &Policy,
    desk: &Desk,
    node: Option<Id>,
    request: &Request,
    action: Action,
    args: Change,
) -> Result<Value, Failure> {
    let order = ordered(policy, &inventory(policy)?, action, &args)?;
    let keel = keel(policy)?;
    let _turn = desk.turn();
    let store = Store::create(&policy.tools().software_dir)?;
    if let Some(running) = settled(policy, &store)? {
        return Err(busy(&running));
    }
    left(policy)?;
    store.prune()?;
    let port = match (action, order.program.kind) {
        (Action::Install, Kind::Cluster) => Some(Cluster::new(policy).port_for(args.port)?),
        _ => None,
    };
    let job = Job {
        id: store.new_id()?,
        action,
        program: order.program.id.to_owned(),
        modules: ids(&order.modules).into_iter().map(str::to_owned).collect(),
        port,
        created: now(),
        actor: request.actor.login.clone(),
        level: request.actor.level.clone(),
        request_id: request.request_id.clone(),
        product: request.product.clone(),
        node,
    };
    store.save_job(&job)?;
    if let Err(failure) = launch(policy, &keel, &job) {
        let mut state = State::begun(job.created);
        state.end(Phase::Failed, now(), Some(failure.clone()));
        store.save_state(&job.id, &state)?;
        return Err(failure);
    }
    Ok(json!({ "job": job.id }))
}

fn progress(policy: &Policy, desk: &Desk, args: Progress) -> Result<Value, Failure> {
    if !store::valid_id(&args.job) {
        return Err(Failure::args("the job is not an id the agent gives"));
    }
    let unknown = || {
        Failure::new(
            ERROR_NOT_FOUND,
            format!("the agent keeps no software job {}", args.job),
        )
    };
    let store = Store::open(&policy.tools().software_dir)?.ok_or_else(unknown)?;
    let job = match store.job(&args.job) {
        Ok(job) => job.ok_or_else(unknown)?,
        Err(failure) => {
            return Err(if unit_active(policy)? {
                failure
            } else {
                Failure::new(
                    ERROR_INTERRUPTED,
                    format!(
                        "the record of the job {} cannot be read: {}",
                        args.job, failure.detail
                    ),
                )
            });
        }
    };
    let state = {
        let _turn = desk.turn();
        current(policy, &store, &job)?
    };
    let page = store.page(&job.id, args.from, PAGE_LIMIT)?;
    let elapsed = state
        .finished
        .unwrap_or_else(now)
        .saturating_sub(state.started);
    Ok(json!({
        "job": job.id,
        "action": job.action,
        "program": job.program,
        "modules": job.modules,
        "state": state.state,
        "started": state.started,
        "elapsed": elapsed,
        "steps": state.steps,
        "waiting": state.waiting,
        "space": state.space,
        "error": state.error,
        "log": { "lines": page.lines, "next": page.next, "more": page.more },
    }))
}

struct Running {
    id: String,
    job: Option<Job>,
}

fn running(policy: &Policy, desk: &Desk) -> Result<Option<Running>, Failure> {
    let Some(store) = Store::open(&policy.tools().software_dir)? else {
        return Ok(None);
    };
    let _turn = desk.turn();
    settled(policy, &store)
}

fn settled(policy: &Policy, store: &Store) -> Result<Option<Running>, Failure> {
    let Some(id) = store.ids()?.pop() else {
        return Ok(None);
    };
    let Some(job) = heard(&id, store.job(&id)) else {
        return Ok(unit_active(policy)?.then_some(Running { id, job: None }));
    };
    let state = current(policy, store, &job)?;
    Ok((state.state == Phase::Running).then_some(Running { id, job: Some(job) }))
}

fn heard<T>(id: &str, record: Result<Option<T>, Failure>) -> Option<T> {
    record.unwrap_or_else(|failure| {
        tracing::warn!(
            job = %id,
            key = %failure.key,
            detail = ?failure.detail,
            "a record of a software job cannot be read and is taken as missing"
        );
        None
    })
}

fn current(policy: &Policy, store: &Store, job: &Job) -> Result<State, Failure> {
    let ended = |state: &State| state.state != Phase::Running;
    if let Some(state) = heard(&job.id, store.state(&job.id)).filter(ended) {
        return Ok(state);
    }
    let active = unit_active(policy)?;
    let mut state =
        heard(&job.id, store.state(&job.id)).unwrap_or_else(|| State::begun(job.created));
    if active || ended(&state) {
        return Ok(state);
    }
    let failure = Failure::new(
        ERROR_INTERRUPTED,
        format!(
            "the unit {UNIT_FILE} ended without a result: the server restarted, or the unit was stopped or ran out of time"
        ),
    );
    let finished = heard(&job.id, store.last_sign(&job.id)).unwrap_or(state.started);
    state.end(
        Phase::Interrupted,
        finished.max(state.started),
        Some(failure),
    );
    match store.save_state(&job.id, &state) {
        Ok(()) => report(job, &state),
        Err(failure) => tracing::error!(
            job = %job.id,
            detail = ?failure.detail,
            "the end of an interrupted software job could not be written"
        ),
    }
    Ok(state)
}

fn report(job: &Job, state: &State) {
    journal::software_ended(&SoftwareEnd {
        op: match job.action {
            Action::Install => OP_INSTALL,
            Action::Remove => OP_REMOVE,
        },
        actor: &job.actor,
        level: &job.level,
        request_id: &job.request_id,
        product: &job.product,
        node: job.node,
        program: &job.program,
        modules: &job.modules.join(","),
        job: &job.id,
        error: state.error.as_ref(),
        elapsed: Duration::from_secs(
            state
                .finished
                .unwrap_or(state.started)
                .saturating_sub(state.started),
        ),
    });
}

fn launch(policy: &Policy, keel: &Path, job: &Job) -> Result<(), Failure> {
    let systemd_run = &policy.tools().systemd_run;
    let limit = runtime_limit(policy).as_secs();
    let mut argv = vec![
        format!("--unit={UNIT}"),
        format!(
            "--description=keel software job {}: {} {}",
            job.id,
            job.action.as_str(),
            job.program
        ),
        "--collect".to_owned(),
        "--quiet".to_owned(),
        "--property=Type=exec".to_owned(),
        format!("--property=RuntimeMaxSec={limit}"),
        "--".to_owned(),
        text(keel)?,
        SUBCOMMAND.to_owned(),
    ];
    if let Some(source) = policy.source() {
        let source = source
            .canonicalize()
            .map_err(|error| Failure::io(source.display(), &error))?;
        argv.extend(["--policy".to_owned(), text(&source)?]);
    }
    argv.extend(["--job".to_owned(), job.id.clone()]);
    process::checked(
        systemd_run,
        process::tool(systemd_run, argv, &[], policy.timeout(tool::SYSTEMD_RUN))?,
    )
    .map(drop)
}

fn runtime_limit(policy: &Policy) -> Duration {
    LOCK_PATIENCE + UPDATE_LIMIT + apt_limit(policy) * 2 + REST_LIMIT
}

fn apt_limit(policy: &Policy) -> Duration {
    policy.timeout(tool::APT_GET).max(APT_FLOOR)
}

fn left(policy: &Policy) -> Result<(), Failure> {
    for round in 0..LEAVE_ROUNDS {
        if round > 0 {
            thread::sleep(LEAVE_PAUSE);
        }
        if !unit_active(policy)? {
            return Ok(());
        }
    }
    Err(Failure::new(
        ERROR_BUSY,
        format!("the unit {UNIT_FILE} runs without a job the agent knows"),
    ))
}

fn keel(policy: &Policy) -> Result<PathBuf, Failure> {
    let named = &policy.tools().keel;
    if named != Path::new(DEFAULT_KEEL) {
        return Ok(named.clone());
    }
    let own = std::env::current_exe().map_err(|error| Failure::io(DEFAULT_KEEL, &error))?;
    if own.is_file() {
        Ok(own)
    } else {
        Err(Failure::new(
            ERROR_UNAVAILABLE,
            format!(
                "the program of the running agent is gone from {}; restart the privileged unit",
                own.display()
            ),
        ))
    }
}

fn text(path: &Path) -> Result<String, Failure> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Failure::new(ERROR_IO, format!("{} is not UTF-8", path.display())))
}

fn unit_active(policy: &Policy) -> Result<bool, Failure> {
    Ok(![INACTIVE, FAILED].contains(&standing(policy, UNIT_FILE)?.state.as_str()))
}

pub(crate) struct Standing {
    pub(crate) state: String,
    starts: Option<bool>,
}

impl Standing {
    pub(crate) fn read(shown: &str) -> Option<Self> {
        let property = |name: &str| {
            shown
                .lines()
                .find_map(|line| line.trim().strip_prefix(name))
                .filter(|value| !value.is_empty())
        };
        Some(Self {
            state: property(ACTIVE_STATE)?.to_owned(),
            starts: starts_with_the_host(property(UNIT_FILE_STATE)),
        })
    }

    pub(crate) fn rests(&self) -> bool {
        self.state == INACTIVE && self.starts == Some(false)
    }
}

pub(crate) fn starts_with_the_host(unit_file_state: Option<&str>) -> Option<bool> {
    match unit_file_state {
        Some("enabled" | "enabled-runtime") => Some(true),
        Some("disabled" | "masked" | "masked-runtime") => Some(false),
        _ => None,
    }
}

pub(crate) fn standing(policy: &Policy, unit: &str) -> Result<Standing, Failure> {
    let systemctl = &policy.tools().systemctl;
    let output = process::checked(
        systemctl,
        process::tool(
            systemctl,
            ["show", SHOW_STANDING, unit],
            &[],
            policy.timeout(tool::SYSTEMCTL),
        )?,
    )?;
    Standing::read(&process::stdout(&output)).ok_or_else(|| {
        Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "{} did not say the state of {unit}: {}",
                systemctl.display(),
                process::detail(systemctl, &output)
            ),
        )
    })
}

fn inventory(policy: &Policy) -> Result<Inventory, Failure> {
    inventory_within(policy, policy.timeout(tool::DPKG_QUERY))
}

fn inventory_within(policy: &Policy, limit: Duration) -> Result<Inventory, Failure> {
    let dpkg_query = &policy.tools().dpkg_query;
    let output = process::checked(
        dpkg_query,
        process::tool(dpkg_query, apt::SHOW, &[], limit)?,
    )?;
    Ok(Inventory::parse(&process::stdout(&output)))
}

fn busy(running: &Running) -> Failure {
    let about = running.job.as_ref().map_or_else(String::new, |job| {
        format!(
            ": {} {} {}",
            job.action.as_str(),
            job.program,
            job.modules.join(",")
        )
    });
    Failure::new(
        ERROR_BUSY,
        format!("the job {} is not finished{about}", running.id)
            .trim_end()
            .to_owned(),
    )
}

impl Desk {
    fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn access_is_finished_with_its_class_its_rules_and_an_sshd_that_has_read_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let tools = format!("  tools: {{ system_root: {} }}\n", root.display());
        let section =
            "  products:\n    panel: { user_prefix: hp_, classes: { access: { shell: allow } } }\n";
        let without = Policy::parse(&format!("policy:\n{tools}")).unwrap();
        let named = Policy::parse(&format!("policy:\n{section}{tools}")).unwrap();
        let put = |name: &str| {
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), "").unwrap();
        };
        assert_eq!(access(&without), Presence::Absent);
        assert_eq!(access(&named), Presence::Partial);
        put(ACCESS_RULES);
        assert_eq!(access(&without), Presence::Partial);
        assert_eq!(access(&named), Presence::Installed);
        put(ACCESS_UNREAD);
        assert_eq!(access(&named), Presence::Partial);
    }

    #[test]
    fn the_firewall_is_set_up_with_its_section_and_a_unit_that_starts_with_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let tools = format!("  tools: {{ system_root: {} }}\n", dir.path().display());
        let section = "  products:\n    guard: { drop_in_prefix: keel-guard-, classes: { guard: { firewall: manage, always_from: [] } } }\n";
        let without = Policy::parse(&format!("policy:\n{tools}")).unwrap();
        let named = Policy::parse(&format!("policy:\n{section}{tools}")).unwrap();
        assert!(!has_guard(&named));
        let enabled = dir.path().join(GUARD_ENABLED);
        fs::create_dir_all(enabled.parent().unwrap()).unwrap();
        fs::write(dir.path().join(GUARD_UNIT), "[Unit]\n").unwrap();
        assert!(!has_guard(&named), "the unit is there and not enabled");
        symlink("/etc/systemd/system/keel-guard.service", &enabled).unwrap();
        assert!(has_guard(&named));
        assert!(!has_guard(&without));
        fs::remove_file(dir.path().join(GUARD_UNIT)).unwrap();
        assert!(!has_guard(&named), "a link without its unit starts nothing");
        symlink("/dev/null", dir.path().join(GUARD_UNIT)).unwrap();
        assert!(!has_guard(&named), "a masked unit starts nothing");
    }
}
