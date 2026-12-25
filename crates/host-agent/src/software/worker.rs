mod cluster;

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::process::Output;
use std::thread;
use std::time::Duration;

use super::apt::{self, Action, ENVIRONMENT, Plan, Sizes};
use super::catalogue::{Held, Inventory, Kind, Program, fpm};
use super::store::{Job, Phase, Space, State, Step, StepPhase, Store, now};
use super::{
    Change, INACTIVE, LOCK_PATIENCE, Order, UPDATE_LIMIT, apt_limit, inventory, ordered, report,
    unit_state,
};
use crate::policy::{Policy, tool};
use crate::process::{self, Stream};
use crate::protocol::{
    ERROR_BUSY, ERROR_CONFLICT, ERROR_EXEC_FAILED, ERROR_NO_SPACE, ERROR_NOT_FOUND,
    ERROR_UNSUPPORTED, Failure,
};

const EXIT_DONE: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_REFUSED: u8 = 126;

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
    running: Vec<String>,
    resting: Vec<String>,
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
        let state = State::begun(job.created);
        store.save_state(id, &state)?;
        Ok(Self {
            policy,
            store,
            job,
            state,
            log,
            patience,
            pause,
            running: Vec::new(),
            resting: Vec::new(),
        })
    }

    fn work(mut self) -> u8 {
        let mut outcome = self.steps();
        if let Err(failure) = self.rest() {
            self.log.say(&failure.detail);
            outcome = outcome.and(Err(failure));
        }
        let phase = match &outcome {
            Ok(()) => Phase::Done,
            Err(failure) => {
                self.log.say(&failure.detail);
                Phase::Failed
            }
        };
        self.state.end(phase, now(), outcome.err());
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
        let order = ordered(
            self.policy,
            &before,
            self.job.action,
            &Change {
                program: self.job.program.clone(),
                modules: self.job.modules.clone(),
                port: self.job.port,
            },
        )?;
        if order.program.kind == Kind::Cluster {
            self.check_cluster()?;
        }
        self.remember_services(&order, &before)?;
        self.finish_interrupted()?;
        let found = inventory(self.policy)?;
        let packages = asked(self.job.action, &order, &found);
        let kept = order.program.kind == Kind::Cluster && self.job.action == Action::Remove;
        let needed = !kept && (!packages.is_empty() || !found.broken(order.program).is_empty());
        if needed && self.job.action == Action::Install {
            self.update()?;
        }
        if needed {
            self.plan(&order, &packages)?;
        } else if self.job.action == Action::Install {
            offered(order.program, &Plan::default(), &found)?;
        }
        if needed && self.job.action == Action::Install {
            self.room(&packages)?;
        }

        self.enter(Step::Packages)?;
        if needed {
            self.change(&order, &packages)?;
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
        let output = self.patiently(|run| run.attempt(apt_get, &apt::UPDATE, UPDATE_LIMIT))?;
        if !output.status.success() {
            self.log
                .say("the package lists could not be refreshed; the lists on the disk are used");
        }
        Ok(())
    }

    fn plan(&self, order: &Order, packages: &[String]) -> Result<(), Failure> {
        let text = self.dry(&apt::change(self.job.action, &[apt::SIMULATE], packages))?;
        let plan = apt::plan(&text).map_err(|detail| Failure::new(ERROR_EXEC_FAILED, detail))?;
        let inventory = inventory(self.policy)?;
        if let Some(detail) = foreign(self.job.action, order.program, packages, &plan, &inventory) {
            return Err(Failure::new(ERROR_CONFLICT, detail));
        }
        match self.job.action {
            Action::Install => offered(order.program, &plan, &inventory),
            Action::Remove => Ok(()),
        }
    }

    fn room(&mut self, packages: &[String]) -> Result<(), Failure> {
        let text = self.dry(&apt::change(Action::Install, &[apt::PRINT_URIS], packages))?;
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

    fn change(&mut self, order: &Order, packages: &[String]) -> Result<(), Failure> {
        let apt_get = &self.policy.tools().apt_get;
        let argv = apt::real(self.job.action, packages);
        let output = self.patiently(|run| {
            run.plan(order, packages)?;
            run.attempt(apt_get, &argv, apt_limit(run.policy))
        })?;
        let Err(mut failure) = succeeded(&output) else {
            return Ok(());
        };
        if let Err(check) = self.checks(order, &inventory(self.policy)?) {
            failure.detail = format!("{}\n{}", failure.detail, check.detail);
        }
        Err(failure)
    }

    fn configure(&mut self, order: &Order, after: &Inventory) -> Result<(), Failure> {
        match order.program.kind {
            Kind::Cluster => self.configure_cluster(),
            Kind::Packages | Kind::Php => self.checks(order, after),
        }
    }

    fn checks(&mut self, order: &Order, after: &Inventory) -> Result<(), Failure> {
        match order.program.kind {
            Kind::Packages | Kind::Cluster => Ok(()),
            Kind::Php => {
                for version in after.php_versions() {
                    self.check_php(&version)?;
                }
                Ok(())
            }
        }
    }

    fn check_php(&mut self, version: &str) -> Result<(), Failure> {
        let name = format!("{}.test", fpm(version));
        let argv = match self.policy.check(&name) {
            Some(argv) => argv.to_vec(),
            None => vec![format!("php-fpm{version}"), "-t".to_owned()],
        };
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| Failure::policy(format!("the check {name} names no program")))?;
        let program = Path::new(program);
        let output = self.attempt(program, args, self.policy.timeout(&name))?;
        process::checked(program, output).map(drop)
    }

    fn remember_services(&mut self, order: &Order, before: &Inventory) -> Result<(), Failure> {
        if order.program.kind != Kind::Php {
            return Ok(());
        }
        for service in order.program.services(before) {
            if unit_state(self.policy, &unit_file(&service))? != INACTIVE {
                self.forget_starts(&service)?;
                self.running.push(service);
            } else if before.state(&service) == Some(Held::Whole) {
                self.resting.push(service);
            }
        }
        Ok(())
    }

    fn start(&mut self, order: &Order, after: &Inventory) -> Result<(), Failure> {
        match order.program.kind {
            Kind::Packages => return Ok(()),
            Kind::Cluster if self.job.action == Action::Install => return self.start_cluster(),
            Kind::Cluster => return Ok(()),
            Kind::Php => {}
        }
        for service in order.program.services(after) {
            let runs = self.running.contains(&service)
                || (!self.resting.contains(&service)
                    && unit_state(self.policy, &unit_file(&service))? != INACTIVE);
            if runs {
                self.forget_starts(&service)?;
                self.control("restart", &service)?;
            }
        }
        Ok(())
    }

    fn rest(&mut self) -> Result<(), Failure> {
        for service in std::mem::take(&mut self.resting) {
            if unit_state(self.policy, &unit_file(&service))? != INACTIVE {
                self.log.say(&format!(
                    "{service} was stopped before the packages changed and is stopped again"
                ));
                self.control("stop", &service)?;
            }
        }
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

    fn dry(&self, argv: &[String]) -> Result<String, Failure> {
        let output = process::tool(
            &self.policy.tools().apt_get,
            argv,
            &ENVIRONMENT,
            UPDATE_LIMIT,
        )?;
        succeeded(&output)?;
        Ok(process::stdout(&output))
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

fn unit_file(service: &str) -> String {
    format!("{service}.service")
}

fn succeeded(output: &Output) -> Result<(), Failure> {
    if output.status.success() {
        Ok(())
    } else {
        Err(Failure::new(ERROR_EXEC_FAILED, apt::reason(output)))
    }
}

fn asked(action: Action, order: &Order, inventory: &Inventory) -> Vec<String> {
    let whole = |name: &str| inventory.state(name) == Some(Held::Whole);
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    match action {
        Action::Install if order.program.kind == Kind::Cluster => order
            .program
            .packages
            .iter()
            .filter(|name| !whole(name))
            .map(|name| (*name).to_owned())
            .collect(),
        Action::Remove if order.program.kind == Kind::Cluster => Vec::new(),
        Action::Install if order.modules.is_empty() => owned(order.program.packages),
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
                owned(order.program.packages)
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

fn verified(action: Action, order: &Order, after: &Inventory) -> Result<(), Failure> {
    let wrong: Vec<String> = match action {
        Action::Install if order.modules.is_empty() => order
            .program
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
        let broken = after.broken(order.program);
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
        .filter(|name| action == Action::Install || !requested.contains(name))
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
        Order {
            program,
            modules: modules
                .iter()
                .map(|id| program.module(id).unwrap())
                .collect(),
            version: "8.4".to_owned(),
        }
    }

    fn held(lines: &str) -> Inventory {
        Inventory::parse(&format!("{PHP}{lines}"))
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
