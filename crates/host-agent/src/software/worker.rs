mod cluster;
mod mariadb;
mod setup;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::process::{ExitStatus, Output};
use std::thread;
use std::time::Duration;

use super::apt::{self, Action, ENVIRONMENT, Plan, Request, Sizes};
use super::catalogue::{Held, Inventory, Kind, Program, fpm, fpm_version};
use super::store::{Job, Phase, Services, Space, State, Step, StepPhase, Store, now};
use super::{
    ACTIVE, Change, DEACTIVATING, INACTIVE, LOCK_PATIENCE, Order, Standing, UPDATE_LIMIT,
    apt_limit, heard, inventory, ordered, report, standing,
};
use crate::policy::{Policy, tool};
use crate::process::{self, Stream};
use crate::protocol::{
    ERROR_BUSY, ERROR_CONFIG_BROKEN, ERROR_CONFLICT, ERROR_DOWNLOAD, ERROR_EXEC_FAILED,
    ERROR_NO_SPACE, ERROR_NOT_FOUND, ERROR_TIMEOUT, ERROR_UNSUPPORTED, Failure,
};

pub(crate) use mariadb::startable as mariadb_startable;
pub(super) use mariadb::unfinished as mariadb_unfinished;

const EXIT_DONE: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_REFUSED: u8 = 126;
const NOT_EXECUTABLE: i32 = 126;
const NOT_LOADED: i32 = 127;

const LOCK_PAUSE: Duration = Duration::from_secs(2);
const ARCHIVES: &str = "/var/cache/apt/archives";
const SYSTEM: &str = "/usr";
const SPACE_RESERVE: u64 = 100 * 1000 * 1000;
const MEGABYTE: u64 = 1000 * 1000;
const LINE_LIMIT: usize = 400;
const PARTIAL_LIMIT: usize = 16 * 1024;
const LOG_LIMIT: usize = 4 * 1024 * 1024;
const PROGRESS_LINE: &str = "(Reading database ...";
const LOG_CUT: &str = "the log is cut here";

pub fn serve(policy: &Policy, id: &str) -> u8 {
    match Run::begin(policy, id, LOCK_PATIENCE, LOCK_PAUSE) {
        Ok(run) => run.work(),
        Err(failure) => {
            tracing::error!(
                job = ?id,
                key = %failure.key,
                detail = ?failure.detail,
                "the software job did not start"
            );
            EXIT_REFUSED
        }
    }
}

struct Run<'p> {
    policy: &'p Policy,
    store: Store,
    job: Job,
    state: State,
    log: Log,
    patience: Duration,
    pause: Duration,
    inherited: Services,
    services: Services,
    found: BTreeMap<String, Standing>,
    touched: bool,
    lists_are_old: bool,
    mariadb_at_risk: bool,
}

enum Checked {
    Passed,
    Refused(String),
    NotRun(String),
}

impl<'p> Run<'p> {
    fn begin(
        policy: &'p Policy,
        id: &str,
        patience: Duration,
        pause: Duration,
    ) -> Result<Self, Failure> {
        let unknown = || {
            Failure::new(
                ERROR_NOT_FOUND,
                format!("the agent keeps no software job {id}"),
            )
        };
        let store = Store::open(&policy.tools().software_dir)?.ok_or_else(unknown)?;
        let job = store.job(id)?.ok_or_else(unknown)?;
        if job.id != id {
            return Err(Failure::policy(format!(
                "the record of the job {id} names another job"
            )));
        }
        if store.state(id)?.is_some() {
            return Err(Failure::new(
                ERROR_CONFLICT,
                format!("the job {id} has started before"),
            ));
        }
        let log = Log::new(store.start_log(id)?);
        let inherited = left_over(&store, &job)?;
        let mut state = State::begun(job.created);
        state.services = Some(inherited.clone());
        store.save_state(id, &state)?;
        Ok(Self {
            policy,
            store,
            job,
            state,
            log,
            patience,
            pause,
            services: inherited.clone(),
            inherited,
            found: BTreeMap::new(),
            touched: false,
            lists_are_old: false,
            mariadb_at_risk: false,
        })
    }

    fn work(mut self) -> u8 {
        let mut failures: Vec<Failure> = self.steps().err().into_iter().collect();
        if self.mariadb_at_risk && !failures.is_empty() {
            failures.extend(self.abandon_mariadb().err());
        }
        if self.touched {
            failures.extend(self.raise());
            failures.extend(self.rest());
        }
        let error = joined(failures);
        let phase = match &error {
            None => Phase::Done,
            Some(failure) => {
                self.log.say(&failure.detail);
                Phase::Failed
            }
        };
        self.state.services = Some(match (phase, self.touched) {
            (Phase::Done, _) => Services::default(),
            (_, true) => self.services.clone(),
            (_, false) => self.inherited.clone(),
        });
        self.state.end(phase, now(), error);
        report(&self.job, &self.state);
        if let Err(failure) = self.save() {
            tracing::error!(
                job = %self.job.id,
                detail = ?failure.detail,
                "the end of the software job could not be written"
            );
            return EXIT_FAILED;
        }
        if phase == Phase::Done {
            EXIT_DONE
        } else {
            EXIT_FAILED
        }
    }

    fn steps(&mut self) -> Result<(), Failure> {
        self.enter(Step::Check)?;
        let before = inventory(self.policy)?;
        let mut order = ordered(
            self.policy,
            &before,
            self.job.action,
            &Change {
                program: self.job.program.clone(),
                modules: self.job.modules.clone(),
                port: self.job.port,
            },
        )?;
        match order.program.kind {
            Kind::Cluster => self.check_cluster()?,
            Kind::Mariadb => self.check_mariadb(&before)?,
            Kind::Setup(recipe) => {
                order.packages = self.check_setup(order.program, recipe)?;
            }
            Kind::Packages | Kind::Php => {}
        }
        self.remember_services(&order, &before)?;
        self.refuse_a_broken_configuration(&order, &before)?;
        self.state.services = Some(self.services.clone());
        self.save()?;
        self.touched = true;
        self.finish_interrupted()?;
        let found = inventory(self.policy)?;
        if self.job.action == Action::Install
            && unfinished(&order, &request(self.job.action, &order, &found), &found)
        {
            self.update()?;
            if let Kind::Setup(recipe) = order.program.kind {
                for package in self.check_setup(order.program, recipe)? {
                    if !order.packages.contains(&package) {
                        order.packages.push(package);
                    }
                }
            }
        }
        let request = request(self.job.action, &order, &found);
        let kept = order.program.kind == Kind::Cluster && self.job.action == Action::Remove;
        let needed = !kept && unfinished(&order, &request, &found);
        if needed {
            self.plan(&order, &request)
                .map_err(|failure| self.blamed_on_the_lists(failure))?;
        } else if self.job.action == Action::Install {
            offered(order.program, &Plan::default(), &found)?;
        }
        if needed && self.job.action == Action::Install {
            self.room(&request)?;
        }

        self.enter(Step::Packages)?;
        if order.program.kind == Kind::Mariadb {
            self.open_mariadb(&found)?;
        }
        if needed {
            if let Kind::Setup(recipe) = order.program.kind {
                self.before_packages(recipe, &order.packages)?;
            }
            self.change(&order)?;
        } else if kept {
            self.log.say(&format!(
                "the packages of {} are never removed",
                order.program.title
            ));
        } else {
            self.log.say("the packages are already as asked");
        }
        let after = inventory(self.policy)?;
        if !kept {
            verified(self.job.action, &order, &after)?;
        }

        self.enter(Step::Configure)?;
        self.configure(&order, &after)?;

        self.enter(Step::Start)?;
        self.start(&order, &after)?;
        self.leave(Step::Start)
    }

    fn enter(&mut self, step: Step) -> Result<(), Failure> {
        for entry in &mut self.state.steps {
            if entry.state == StepPhase::Running {
                entry.state = StepPhase::Done;
            }
        }
        self.state.mark(step, StepPhase::Running);
        self.save()
    }

    fn leave(&mut self, step: Step) -> Result<(), Failure> {
        self.state.mark(step, StepPhase::Done);
        self.save()
    }

    fn save(&self) -> Result<(), Failure> {
        self.store.save_state(&self.job.id, &self.state)
    }

    fn finish_interrupted(&mut self) -> Result<(), Failure> {
        let dpkg = &self.policy.tools().dpkg;
        let output =
            self.patiently(|run| run.attempt(dpkg, &apt::CONFIGURE, apt_limit(run.policy)))?;
        if !output.status.success() {
            self.log
                .say("dpkg could not finish what was interrupted before; apt-get repairs the rest");
        }
        Ok(())
    }

    fn update(&mut self) -> Result<(), Failure> {
        let apt_get = &self.policy.tools().apt_get;
        let refreshed = match self.patiently(|run| run.attempt(apt_get, &apt::UPDATE, UPDATE_LIMIT))
        {
            Ok(output) => {
                self.lists_are_old = apt::not_fetched(&output);
                output.status.success() && !self.lists_are_old
            }
            Err(failure) if failure.key == ERROR_TIMEOUT => {
                self.lists_are_old = true;
                false
            }
            Err(failure) => return Err(failure),
        };
        if !refreshed {
            self.log
                .say("the package lists could not be refreshed; the lists on the disk are used");
        }
        Ok(())
    }

    fn blamed_on_the_lists(&self, failure: Failure) -> Failure {
        if self.lists_are_old && failure.key == ERROR_EXEC_FAILED {
            Failure::new(
                ERROR_DOWNLOAD,
                format!(
                    "the package lists could not be refreshed, and with the lists on the disk apt-get says: {}",
                    failure.detail
                ),
            )
        } else {
            failure
        }
    }

    fn plan(&self, order: &Order, request: &Request) -> Result<(), Failure> {
        let argv = apt::change(self.job.action, &[apt::SIMULATE], request);
        let text = dry(self.policy, &argv, UPDATE_LIMIT)?;
        let plan = apt::plan(&text).map_err(|detail| Failure::new(ERROR_EXEC_FAILED, detail))?;
        let inventory = inventory(self.policy)?;
        let asked = &request.packages;
        if let Some(detail) = foreign(self.job.action, order.program, asked, &plan, &inventory) {
            return Err(Failure::new(ERROR_CONFLICT, detail));
        }
        match self.job.action {
            Action::Install => {
                offered(order.program, &plan, &inventory)?;
                if order.program.kind == Kind::Mariadb {
                    self.keep_mariadb_data(&plan)?;
                }
                Ok(())
            }
            Action::Remove => Ok(()),
        }
    }

    fn room(&mut self, request: &Request) -> Result<(), Failure> {
        let argv = apt::change(Action::Install, &[apt::PRINT_URIS], request);
        let text = dry(self.policy, &argv, UPDATE_LIMIT)?;
        let sizes = apt::sizes(&text).map_err(|detail| Failure::new(ERROR_EXEC_FAILED, detail))?;
        let space = tightest(sizes, measured(ARCHIVES)?, measured(SYSTEM)?);
        self.state.space = Some(space);
        self.save()?;
        if space.free < space.needed {
            return Err(Failure::new(
                ERROR_NO_SPACE,
                format!(
                    "the packages need {} MB and {} MB are free",
                    space.needed.div_ceil(MEGABYTE),
                    space.free / MEGABYTE
                ),
            ));
        }
        Ok(())
    }

    fn change(&mut self, order: &Order) -> Result<(), Failure> {
        let apt_get = &self.policy.tools().apt_get;
        let output = self.patiently(|run| {
            let found = inventory(run.policy)?;
            let request = request(run.job.action, order, &found);
            if !unfinished(order, &request, &found) {
                run.log.say("another program has finished the packages");
                return Ok(Output {
                    status: ExitStatus::default(),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            run.plan(order, &request)?;
            if order.program.kind == Kind::Mariadb {
                run.begin_mariadb()?;
            }
            let argv = apt::real(run.job.action, &request);
            run.attempt(apt_get, &argv, apt_limit(run.policy))
        })?;
        succeeded(&output)
    }

    fn configure(&mut self, order: &Order, after: &Inventory) -> Result<(), Failure> {
        match order.program.kind {
            Kind::Packages | Kind::Mariadb => return Ok(()),
            Kind::Cluster => return self.configure_cluster(),
            Kind::Setup(recipe) => return self.run_setup(recipe),
            Kind::Php => {}
        }
        let watched = self.watched(order, after);
        let mut failures = Vec::new();
        for version in after.php_versions() {
            let (Checked::Refused(detail) | Checked::NotRun(detail)) = self.check_php(&version)
            else {
                continue;
            };
            let text = format!(
                "the configuration of {} does not pass its check: {detail}",
                fpm(&version)
            );
            if watched.contains(&version) {
                failures.push(Failure::new(ERROR_CONFIG_BROKEN, text));
            } else {
                self.log.say(&text);
            }
        }
        joined(failures).map_or(Ok(()), Err)
    }

    fn refuse_a_broken_configuration(
        &mut self,
        order: &Order,
        before: &Inventory,
    ) -> Result<(), Failure> {
        if order.program.kind != Kind::Php {
            return Ok(());
        }
        let unfinished = !before.broken(order.program).is_empty();
        for version in self.watched(order, before) {
            let service = fpm(&version);
            let (detail, repairable) = match self.check_php(&version) {
                Checked::Passed => continue,
                Checked::Refused(detail) => (detail, !self.services.running.contains(&service)),
                Checked::NotRun(detail) => (detail, true),
            };
            if !(unfinished && repairable) {
                return Err(Failure::new(
                    ERROR_CONFIG_BROKEN,
                    format!(
                        "the configuration of {service} does not pass its check, so the packages are not touched: {detail}"
                    ),
                ));
            }
            self.log.say(&format!(
                "the packages of {service} are not finished, so its check waits for them: {detail}"
            ));
        }
        Ok(())
    }

    fn watched(&self, order: &Order, inventory: &Inventory) -> Vec<String> {
        inventory
            .php_versions()
            .into_iter()
            .filter(|version| {
                *version == order.version || self.services.running.contains(&fpm(version))
            })
            .collect()
    }

    fn check_php(&mut self, version: &str) -> Checked {
        let name = format!("{}.test", fpm(version));
        let argv = match self.policy.check(&name) {
            Some(argv) => argv.to_vec(),
            None => vec![format!("php-fpm{version}"), "-t".to_owned()],
        };
        let Some((program, args)) = argv.split_first() else {
            return Checked::NotRun(format!("the check {name} names no program"));
        };
        let program = Path::new(program);
        match self.attempt(program, args, self.policy.timeout(&name)) {
            Ok(output) if output.status.success() => Checked::Passed,
            Ok(output) => {
                let detail = process::detail(program, &output);
                match output.status.code() {
                    None | Some(NOT_EXECUTABLE | NOT_LOADED) => Checked::NotRun(detail),
                    Some(_) => Checked::Refused(detail),
                }
            }
            Err(failure) => Checked::NotRun(failure.detail),
        }
    }

    fn remember_services(&mut self, order: &Order, before: &Inventory) -> Result<(), Failure> {
        if order.program.kind != Kind::Php {
            return Ok(());
        }
        for service in order.program.services(before) {
            let now = standing(self.policy, &unit_file(&service))?;
            if now.state == ACTIVE && self.policy.allows_service(&service) {
                self.forget_starts(&service)?;
            }
            self.found.insert(service, now);
        }
        let still = |service: &String, holds: fn(&Standing) -> bool| {
            self.found.get(service).is_some_and(holds)
        };
        self.inherited
            .running
            .retain(|service| still(service, |now| !now.rests()));
        self.inherited
            .resting
            .retain(|service| still(service, |now| now.state == INACTIVE));
        self.services = self.inherited.clone();
        for (service, now) in &self.found {
            if self.services.running.contains(service) || self.services.resting.contains(service) {
                continue;
            }
            if now.state != INACTIVE {
                self.services.running.push(service.clone());
            } else if before.state(service) == Some(Held::Whole) {
                self.services.resting.push(service.clone());
            }
        }
        Ok(())
    }

    fn start(&mut self, order: &Order, after: &Inventory) -> Result<(), Failure> {
        match order.program.kind {
            Kind::Packages => return Ok(()),
            Kind::Cluster if self.job.action == Action::Install => return self.start_cluster(),
            Kind::Cluster => return Ok(()),
            Kind::Mariadb => return self.finish_mariadb(),
            Kind::Setup(recipe) => return self.prove_setup(recipe),
            Kind::Php => {}
        }
        let mut failures = Vec::new();
        for service in order.program.services(after) {
            if !self.services.resting.contains(&service)
                && let Err(failure) = self.restart(&service)
            {
                failures.push(failure);
            }
        }
        joined(failures).map_or(Ok(()), Err)
    }

    fn restart(&mut self, service: &str) -> Result<(), Failure> {
        let now = standing(self.policy, &unit_file(service))?;
        if self.stays_stopped(service, &now) {
            if self.wanted(service) {
                self.log.say(&format!(
                    "{service} was stopped while the job ran and is not started"
                ));
            }
        } else if self.policy.allows_service(service) {
            self.forget_starts(service)?;
            let verb = if now.state == ACTIVE {
                "try-restart"
            } else {
                "restart"
            };
            self.control(verb, service)?;
        } else {
            let text = format!(
                "{service} is {} and is not restarted, the policy does not allow the service",
                now.state
            );
            if now.state != ACTIVE {
                self.release(service);
                return Err(Failure::policy(text));
            }
            self.log.say(&text);
        }
        self.release(service);
        Ok(())
    }

    fn stays_stopped(&self, service: &str, now: &Standing) -> bool {
        let found = self.found.get(service);
        let turned_off =
            now.starts == Some(false) && found.is_some_and(|before| before.starts != Some(false));
        let awaited = self.wanted(service) && found.is_some_and(|before| before.state == INACTIVE);
        if stopped(&now.state) {
            turned_off || !awaited
        } else {
            turned_off && now.state != ACTIVE
        }
    }

    fn wanted(&self, service: &str) -> bool {
        self.services.running.iter().any(|name| name == service)
    }

    fn release(&mut self, service: &str) {
        self.services.running.retain(|name| name != service);
    }

    fn raise(&mut self) -> Vec<Failure> {
        self.services
            .running
            .clone()
            .into_iter()
            .filter_map(|service| self.raise_one(&service).err())
            .collect()
    }

    fn raise_one(&mut self, service: &str) -> Result<(), Failure> {
        let now = standing(self.policy, &unit_file(service))?;
        if now.state == ACTIVE {
            self.release(service);
            return Ok(());
        }
        if !self.stays_stopped(service, &now)
            && self.policy.allows_service(service)
            && let Some(version) = fpm_version(service)
            && let Checked::Refused(detail) | Checked::NotRun(detail) = self.check_php(version)
        {
            return Err(Failure::new(
                ERROR_CONFIG_BROKEN,
                format!(
                    "{service} is {} and is not started, its configuration does not pass its check: {detail}",
                    now.state
                ),
            ));
        }
        self.restart(service)
    }

    fn rest(&mut self) -> Vec<Failure> {
        self.services
            .resting
            .clone()
            .into_iter()
            .filter_map(|service| self.rest_one(&service).err())
            .collect()
    }

    fn rest_one(&mut self, service: &str) -> Result<(), Failure> {
        let now = standing(self.policy, &unit_file(service))?;
        let turned_on = now.starts == Some(true)
            && self
                .found
                .get(service)
                .is_some_and(|before| before.starts != Some(true));
        if !stopped(&now.state) {
            if turned_on {
                self.log.say(&format!(
                    "{service} was turned on while the job ran and is not stopped"
                ));
            } else if self.policy.allows_service(service) {
                self.log.say(&format!(
                    "{service} was stopped before the packages changed and is stopped again"
                ));
                self.control("stop", service)?;
                self.forget_starts(service)?;
            } else {
                self.log.say(&format!(
                    "{service} was stopped before the packages changed and is {}, but the policy does not allow the service",
                    now.state
                ));
            }
        }
        self.services.resting.retain(|name| name != service);
        Ok(())
    }

    fn forget_starts(&mut self, service: &str) -> Result<(), Failure> {
        let systemctl = &self.policy.tools().systemctl;
        self.attempt(
            systemctl,
            &["reset-failed".to_owned(), unit_file(service)],
            self.policy.timeout(tool::SYSTEMCTL),
        )
        .map(drop)
    }

    fn control(&mut self, verb: &str, service: &str) -> Result<(), Failure> {
        let systemctl = &self.policy.tools().systemctl;
        self.log.say(&format!("{verb} {service}"));
        let output = self.attempt(
            systemctl,
            &[verb.to_owned(), unit_file(service)],
            self.policy.timeout(tool::SYSTEMCTL),
        )?;
        process::checked(systemctl, output).map(drop)
    }

    fn attempt<S: AsRef<std::ffi::OsStr>>(
        &mut self,
        program: &Path,
        argv: &[S],
        limit: Duration,
    ) -> Result<Output, Failure> {
        let log = &mut self.log;
        let output = process::watched(program, argv, &ENVIRONMENT, limit, &mut |stream, bytes| {
            log.feed(stream, bytes);
        });
        self.log.close_lines();
        output
    }

    fn patiently(
        &mut self,
        mut attempt: impl FnMut(&mut Self) -> Result<Output, Failure>,
    ) -> Result<Output, Failure> {
        loop {
            let output = attempt(self)?;
            let Some(holder) = apt::locked(&output) else {
                if self.state.waiting.take().is_some() {
                    self.save()?;
                }
                return Ok(output);
            };
            if self.patience.is_zero() {
                return Err(Failure::new(
                    ERROR_BUSY,
                    format!("the package system stayed busy too long: {holder}"),
                ));
            }
            if self.state.waiting.as_ref() != Some(&holder) {
                self.log
                    .say(&format!("waiting for the package system: {holder}"));
                self.state.waiting = Some(holder);
                self.save()?;
            }
            let pause = self.pause.min(self.patience);
            thread::sleep(pause);
            self.patience -= pause;
        }
    }
}

fn left_over(store: &Store, job: &Job) -> Result<Services, Failure> {
    for id in store.ids()?.into_iter().rev().filter(|id| *id < job.id) {
        let same = heard(&id, store.job(&id)).is_some_and(|past| past.program == job.program);
        if same
            && let Some(services) =
                heard(&id, store.state(&id)).and_then(|state: State| state.services)
        {
            return Ok(services);
        }
    }
    Ok(Services::default())
}

fn joined(failures: Vec<Failure>) -> Option<Failure> {
    let mut failures = failures.into_iter();
    let mut first = failures.next()?;
    for failure in failures {
        if !first.detail.contains(&failure.detail) {
            first.detail = format!("{}\n{}", first.detail, failure.detail);
        }
    }
    Some(first)
}

fn stopped(state: &str) -> bool {
    [INACTIVE, DEACTIVATING].contains(&state)
}

fn unit_file(service: &str) -> String {
    format!("{service}.service")
}

pub(super) fn dry(policy: &Policy, argv: &[String], limit: Duration) -> Result<String, Failure> {
    let output = process::tool(&policy.tools().apt_get, argv, &ENVIRONMENT, limit)?;
    succeeded(&output)?;
    Ok(process::stdout(&output))
}

fn succeeded(output: &Output) -> Result<(), Failure> {
    if output.status.success() {
        return Ok(());
    }
    let key = if apt::not_fetched(output) {
        ERROR_DOWNLOAD
    } else {
        ERROR_EXEC_FAILED
    };
    Err(Failure::new(key, apt::reason(output)))
}

fn asked(action: Action, order: &Order, inventory: &Inventory) -> Vec<String> {
    let whole = |name: &str| inventory.state(name) == Some(Held::Whole);
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    match action {
        Action::Install
            if matches!(
                order.program.kind,
                Kind::Cluster | Kind::Mariadb | Kind::Setup(_)
            ) =>
        {
            order
                .packages
                .iter()
                .filter(|name| !whole(name))
                .map(|name| (*name).to_owned())
                .collect()
        }
        Action::Remove if order.program.kind == Kind::Cluster => Vec::new(),
        Action::Remove if order.program.kind == Kind::Mariadb => {
            let server = order.program.versioned_by;
            let held = inventory.state(server).is_some();
            held.then(|| server.to_owned()).into_iter().collect()
        }
        Action::Install if order.modules.is_empty() => owned(&order.packages),
        Action::Install => order
            .modules
            .iter()
            .filter(|module| {
                !whole(&module.held_by(&order.version)) || !whole(&module.asked(&order.version))
            })
            .map(|module| module.asked(&order.version))
            .collect(),
        Action::Remove => {
            let names: Vec<String> = if order.modules.is_empty() {
                owned(&order.packages)
            } else {
                order
                    .modules
                    .iter()
                    .flat_map(|module| module.packages(&order.version))
                    .collect()
            };
            names
                .into_iter()
                .filter(|name| inventory.state(name).is_some())
                .collect()
        }
    }
}

pub(super) fn request(action: Action, order: &Order, inventory: &Inventory) -> Request {
    let mut packages = asked(action, order, inventory);
    let needed: Vec<String> = match action {
        Action::Install if matches!(order.program.kind, Kind::Setup(_)) => order
            .packages
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        Action::Install if order.modules.is_empty() => order
            .packages
            .iter()
            .chain([&order.program.versioned_by])
            .map(|name| (*name).to_owned())
            .collect(),
        Action::Install => order
            .modules
            .iter()
            .flat_map(|module| module.packages(&order.version))
            .collect(),
        Action::Remove => Vec::new(),
    };
    let anew = needed.iter().any(|name| inventory.torn(name));
    if anew {
        packages.retain(|name| inventory.state(name).is_none());
        for name in needed {
            if inventory.torn(&name) && !packages.contains(&name) {
                packages.push(name);
            }
        }
    }
    Request { packages, anew }
}

pub(super) fn unfinished(order: &Order, request: &Request, found: &Inventory) -> bool {
    !request.packages.is_empty() || !broken(order, found).is_empty()
}

fn broken<'i>(order: &Order, inventory: &'i Inventory) -> Vec<&'i str> {
    let mut broken = inventory.broken(order.program);
    if matches!(order.program.kind, Kind::Setup(_)) {
        broken.retain(|name| order.packages.contains(name));
    }
    broken
}

fn verified(action: Action, order: &Order, after: &Inventory) -> Result<(), Failure> {
    let wrong: Vec<String> = match action {
        Action::Install if order.modules.is_empty() => order
            .packages
            .iter()
            .filter(|name| after.state(name) != Some(Held::Whole))
            .map(|name| (*name).to_owned())
            .collect(),
        Action::Install => order
            .modules
            .iter()
            .map(|module| module.held_by(&order.version))
            .filter(|name| after.state(name) != Some(Held::Whole))
            .collect(),
        Action::Remove => asked(action, order, after),
    };
    if wrong.is_empty() {
        let broken = broken(order, after);
        if broken.is_empty() {
            return Ok(());
        }
        return Err(Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "these packages are not finished, and a repeat of the job tries again: {}",
                broken.join(", ")
            ),
        ));
    }
    let what = match action {
        Action::Install => "are not installed",
        Action::Remove => "are still installed",
    };
    Err(Failure::new(
        ERROR_EXEC_FAILED,
        format!(
            "apt-get ended well, but these packages {what}: {}",
            wrong.join(", ")
        ),
    ))
}

fn foreign(
    action: Action,
    program: &Program,
    requested: &[String],
    plan: &Plan,
    inventory: &Inventory,
) -> Option<String> {
    let removed: Vec<&str> = plan
        .removed
        .iter()
        .filter(|name| {
            action == Action::Install || !(requested.contains(name) || program.leaves_with(name))
        })
        .map(String::as_str)
        .collect();
    let changed: Vec<&str> = plan
        .unpacked
        .iter()
        .filter(|package| {
            let repaired = package.from.as_ref() == Some(&package.to)
                || inventory.state(&package.name) == Some(Held::Broken);
            let new = action == Action::Install && package.from.is_none();
            !(new || repaired || program.covers(&package.name))
        })
        .map(|package| package.name.as_str())
        .collect();
    let part = |words: &str, names: &[&str]| {
        (!names.is_empty()).then(|| format!("{words} {}", names.join(", ")))
    };
    let parts: Vec<String> = [
        part("remove", &removed),
        part("install or upgrade", &changed),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "apt-get would also {}, and the agent changes only {}",
            parts.join(" and "),
            program.title
        )
    })
}

fn offered(program: &Program, plan: &Plan, inventory: &Inventory) -> Result<(), Failure> {
    let server = program.versioned_by;
    if program.kind != Kind::Cluster
        || inventory.state(server).is_some()
        || plan.unpacked.iter().any(|package| package.name == server)
    {
        return Ok(());
    }
    Err(Failure::new(
        ERROR_UNSUPPORTED,
        format!(
            "{} needs the package {server}, which is not installed, and apt-get does not install it with {} on this release of the system",
            program.title,
            program.packages.join(", ")
        ),
    ))
}

#[derive(Clone, Copy)]
struct Measured {
    device: rustix::fs::Dev,
    free: u64,
}

fn measured(path: &str) -> Result<Measured, Failure> {
    let failed = |errno: rustix::io::Errno| Failure::io(path, &io::Error::from(errno));
    let existing = Path::new(path)
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .unwrap_or(Path::new("/"));
    let stat = rustix::fs::stat(existing).map_err(failed)?;
    let vfs = rustix::fs::statvfs(existing).map_err(failed)?;
    Ok(Measured {
        device: stat.st_dev,
        free: vfs.f_bavail.saturating_mul(vfs.f_frsize),
    })
}

fn tightest(sizes: Sizes, archives: Measured, system: Measured) -> Space {
    let space = |bytes: u64, measured: Measured| Space {
        needed: bytes.saturating_add(SPACE_RESERVE),
        free: measured.free,
    };
    if archives.device == system.device {
        return space(sizes.download.saturating_add(sizes.unpacked), system);
    }
    let spare = |space: &Space| i128::from(space.free) - i128::from(space.needed);
    let (download, unpacked) = (
        space(sizes.download, archives),
        space(sizes.unpacked, system),
    );
    if spare(&download) < spare(&unpacked) {
        download
    } else {
        unpacked
    }
}

struct Log {
    file: Option<File>,
    written: usize,
    last: String,
    out: Vec<u8>,
    err: Vec<u8>,
}

impl Log {
    fn new(file: File) -> Self {
        Self {
            file: Some(file),
            written: 0,
            last: String::new(),
            out: Vec::new(),
            err: Vec::new(),
        }
    }

    fn feed(&mut self, stream: Stream, bytes: &[u8]) {
        let mut partial = std::mem::take(self.partial(stream));
        for byte in bytes {
            let ends = matches!(byte, b'\n' | b'\r');
            if ends || partial.len() >= PARTIAL_LIMIT {
                self.line(&partial);
                partial.clear();
            }
            if !ends {
                partial.push(*byte);
            }
        }
        *self.partial(stream) = partial;
    }

    fn partial(&mut self, stream: Stream) -> &mut Vec<u8> {
        match stream {
            Stream::Out => &mut self.out,
            Stream::Err => &mut self.err,
        }
    }

    fn close_lines(&mut self) {
        for stream in [Stream::Out, Stream::Err] {
            let partial = std::mem::take(self.partial(stream));
            self.line(&partial);
        }
    }

    fn line(&mut self, bytes: &[u8]) {
        let line = String::from_utf8_lossy(bytes);
        if !line.starts_with(PROGRESS_LINE) && !apt::about_lock(&line) {
            self.write(&line);
        }
    }

    fn say(&mut self, text: &str) {
        for line in text.lines() {
            self.write(line);
        }
    }

    fn write(&mut self, line: &str) {
        let shown: String = line
            .trim_end()
            .chars()
            .take(LINE_LIMIT)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if shown.trim().is_empty() || shown == self.last {
            return;
        }
        let Some(file) = &mut self.file else {
            return;
        };
        let cut = self.written + shown.len() >= LOG_LIMIT;
        let text = if cut { LOG_CUT } else { shown.as_str() };
        let written = file.write_all(format!("{text}\n").as_bytes());
        self.written += text.len() + 1;
        if let Err(error) = &written {
            tracing::error!(%error, "the log of the software job could not be written; the job goes on without it");
        }
        if cut || written.is_err() {
            self.file = None;
        }
        self.last = shown;
    }
}

#[cfg(test)]
mod tests {
    use super::super::catalogue::program;
    use super::*;

    const PHP: &str = "php-fpm\tii \t2:8.4+96\nphp8.4-fpm\tii \t8.4.29\n";

    fn order(modules: &[&str]) -> Order {
        let program = program("php").unwrap();
        let modules = modules
            .iter()
            .map(|id| program.module(id).unwrap())
            .collect();
        Order::of(program, modules, "8.4".to_owned())
    }

    fn held(lines: &str) -> Inventory {
        Inventory::parse(&format!("{PHP}{lines}"))
    }

    fn job(number: u64, program: &str) -> Job {
        Job {
            id: format!("{number:016x}"),
            action: Action::Install,
            program: program.to_owned(),
            modules: vec!["gd".to_owned()],
            port: None,
            created: number,
            actor: "alice".to_owned(),
            level: "admin".to_owned(),
            request_id: "req-1".to_owned(),
            product: "panel".to_owned(),
            node: None,
        }
    }

    #[test]
    fn a_job_starts_once_and_inherits_the_services_the_last_unfinished_one_did_not_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = dir.path().join("jobs");
        let policy = Policy::parse(&format!(
            "policy:\n  tools: {{ software_dir: {} }}\n",
            jobs.display()
        ))
        .unwrap();
        let store = Store::create(&jobs).unwrap();
        let running = |name: &str| Services {
            running: vec![name.to_owned()],
            resting: Vec::new(),
        };
        let past = |number: u64, program: &str, services: Option<Services>| {
            let job = job(number, program);
            store.save_job(&job).unwrap();
            let mut state = State::begun(number);
            state.services = services;
            state.end(Phase::Interrupted, number, None);
            store.save_state(&job.id, &state).unwrap();
        };
        let begin = |id: &str| Run::begin(&policy, id, Duration::ZERO, Duration::ZERO);
        let inherited = |number: u64| {
            let job = job(number, "php");
            store.save_job(&job).unwrap();
            begin(&job.id).ok().unwrap().services
        };
        past(1, "php", Some(running("php8.3-fpm")));
        past(2, "php", Some(running("php8.4-fpm")));
        past(3, "php", None);
        past(4, "nginx", Some(running("nginx")));
        assert_eq!(inherited(5), running("php8.4-fpm"));
        assert_eq!(
            begin(&job(5, "php").id).err().unwrap().key,
            "host.error.conflict"
        );
        past(6, "php", Some(Services::default()));
        assert_eq!(inherited(7), Services::default());
    }

    #[test]
    fn only_what_is_missing_is_installed_and_only_what_is_there_is_removed() {
        let order = order(&["curl", "gd", "opcache", "xml"]);
        let inventory = held(
            "php8.4-curl\tii \t1\nphp-curl\tii \t1\nphp8.4-gd\tiHR\t1\nphp-gd\tiU \t1\nphp8.4-xml\tii \t1\n",
        );
        assert_eq!(
            asked(Action::Install, &order, &inventory),
            ["php-gd", "php8.4-opcache", "php-xml"]
        );
        assert_eq!(
            asked(Action::Remove, &order, &inventory),
            [
                "php8.4-curl",
                "php-curl",
                "php8.4-gd",
                "php-gd",
                "php8.4-xml"
            ]
        );
        assert_eq!(
            verified(Action::Install, &order, &inventory)
                .unwrap_err()
                .detail,
            "apt-get ended well, but these packages are not installed: php8.4-gd, php8.4-opcache"
        );
        assert!(verified(Action::Remove, &order, &held("php8.4-curl\trc \t1\n")).is_ok());
        assert!(verified(Action::Remove, &order, &inventory).is_err());
        let unfinished = Inventory::parse("php8.4-fpm\tiF \t1\nshop\tiF \t1\n");
        assert_eq!(
            verified(Action::Remove, &order, &unfinished)
                .unwrap_err()
                .detail,
            "these packages are not finished, and a repeat of the job tries again: php8.4-fpm"
        );
    }

    #[test]
    fn a_package_dpkg_left_torn_is_unpacked_anew_and_a_whole_one_is_not() {
        let gd = order(&["gd"]);
        let whole = |id: &str| {
            let program = program(id).unwrap();
            Order::of(program, Vec::new(), program.release.to_owned())
        };
        let (mariadb, cluster) = (whole("mariadb"), whole("postgresql"));
        let client = "mariadb-client\tii \t1\nmariadb-server";
        for (order, lines, packages, anew) in [
            (
                &gd,
                "php-gd\tii \t1\nphp8.4-gd\tiHR\t1\n".to_owned(),
                "php8.4-gd",
                true,
            ),
            (
                &gd,
                "php8.4-gd\trH \t1\n".to_owned(),
                "php-gd php8.4-gd",
                true,
            ),
            (
                &gd,
                "php-gd\tii \t1\nphp8.4-gd\tiF \t1\n".to_owned(),
                "php-gd",
                false,
            ),
            (
                &gd,
                "php-gd\tiU \t1\nphp8.4-gd\tiHR\t1\n".to_owned(),
                "php8.4-gd",
                true,
            ),
            (&gd, "php8.4-xml\trH \t1\n".to_owned(), "php-gd", false),
            (
                &mariadb,
                format!("{client}\trH \t1\n"),
                "mariadb-server",
                true,
            ),
            (
                &mariadb,
                format!("{client}\trF \t1\n"),
                "mariadb-server",
                false,
            ),
            (&mariadb, format!("{client}\tii \t1\n"), "", false),
            (
                &cluster,
                "postgresql\tii \t1\npostgresql-17\trH \t1\n".to_owned(),
                "postgresql-17",
                true,
            ),
        ] {
            let found = request(Action::Install, order, &held(&lines));
            assert_eq!(
                (found.packages.join(" ").as_str(), found.anew),
                (packages, anew),
                "{lines}"
            );
        }
        let removal = request(Action::Remove, &gd, &held("php8.4-gd\trH \t1\n"));
        assert_eq!(removal.packages, ["php8.4-gd"]);
        assert!(!removal.anew);
    }

    #[test]
    fn a_setup_asks_for_what_its_check_named_and_leaves_the_other_packages_of_the_program_alone() {
        let mut order = Order::of(program("containers").unwrap(), Vec::new(), String::new());
        order.packages = vec!["nftables"];
        let found = Inventory::parse("podman\tiF \t5.4.2\n");
        let asked = request(Action::Install, &order, &found);
        assert_eq!(
            (asked.packages, asked.anew),
            (vec!["nftables".to_owned()], false)
        );
        let found = Inventory::parse("podman\tiF \t5.4.2\nnftables\tii \t1.1.3\n");
        assert!(!unfinished(
            &order,
            &request(Action::Install, &order, &found),
            &found
        ));
        assert!(verified(Action::Install, &order, &found).is_ok());
    }

    #[test]
    fn a_plan_that_touches_anything_foreign_is_refused_by_name() {
        let php = program("php").unwrap();
        let check = |action, requested: &[&str], text: &str| {
            let requested: Vec<String> = requested.iter().map(|name| (*name).to_owned()).collect();
            foreign(
                action,
                php,
                &requested,
                &apt::plan(text).unwrap(),
                &held("half\tiU \t1\n"),
            )
        };
        let family = "Inst php8.4-common [8.4.27] (8.4.29 Debian:13 [arm64])\nInst libgd3 (2.3 Debian:13 [arm64])\nInst same [1] (1 Debian:13 [arm64])\nInst half [1] (2 Debian:13 [arm64])\n";
        assert_eq!(check(Action::Install, &["php-gd"], family), None);
        assert_eq!(
            check(
                Action::Install,
                &["php-gd"],
                "Inst libc6 [2.40] (2.41 Debian:13 [arm64])\nRemv php8.4-xml [1]\nRemv shop [1]\n"
            )
            .unwrap(),
            "apt-get would also remove php8.4-xml, shop and install or upgrade libc6, and the agent changes only PHP"
        );
        let remove = |text| check(Action::Remove, &["php-gd", "php8.4-gd"], text);
        assert_eq!(remove("Remv php-gd [1]\nRemv php8.4-gd [1]\n"), None);
        assert!(
            remove("Remv php-gd [1]\nRemv shop [1]\n")
                .unwrap()
                .contains("shop")
        );
        assert!(
            remove("Inst other (1 Debian:13 [arm64])\n")
                .unwrap()
                .contains("other")
        );
    }

    #[test]
    fn the_space_is_counted_together_on_one_disk_and_by_the_tighter_of_two() {
        let sizes = Sizes {
            download: 10,
            unpacked: 50,
        };
        let on = |device, free| Measured { device, free };
        let needed = |bytes: u64| bytes + SPACE_RESERVE;
        assert_eq!(
            tightest(sizes, on(1, 7), on(1, 7)),
            Space {
                needed: needed(60),
                free: 7
            }
        );
        assert_eq!(
            tightest(sizes, on(1, 5), on(2, 900)),
            Space {
                needed: needed(10),
                free: 5
            }
        );
        assert_eq!(
            tightest(sizes, on(1, 900), on(2, 5)),
            Space {
                needed: needed(50),
                free: 5
            }
        );
    }

    #[test]
    fn the_log_keeps_whole_clean_lines_without_progress_and_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut log = Log::new(File::create(&path).unwrap());
        log.feed(
            Stream::Out,
            b"(Reading database ... 5%\r(Reading database ... 100%\rSetting ",
        );
        log.feed(Stream::Err, b"W: \x1b[31modd\x00\xff\n");
        log.feed(Stream::Out, b"up php\nSetting up php\n\n");
        log.feed(
            Stream::Err,
            b"E: Could not get lock /x. It is held by process 9 (apt)\nNote: removing the lock file is always wrong, can damage\nand the entire system. See <https://x>\n",
        );
        log.feed(Stream::Out, &[b'x'; LINE_LIMIT + 5]);
        log.close_lines();
        log.say("one\ntwo");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!(
                "W:  [31modd \u{fffd}\nSetting up php\n{}\none\ntwo\n",
                "x".repeat(LINE_LIMIT)
            )
        );
        log.written = LOG_LIMIT;
        log.say("three\nfour");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .ends_with("two\nthe log is cut here\n")
        );
    }
}
