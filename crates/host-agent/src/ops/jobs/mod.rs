mod account;
mod end;
mod handed;
mod record;
mod unit;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use keel_types::{AgentAccount, AgentJob, JobPhase, JobState, JobUser};

use self::account::Account;
use self::handed::Handed;
use self::record::{Credentials, Record, Started};
use self::unit::{Placement, Shown};
use super::Call;
use crate::node;
use crate::policy::{Policy, tool};
use crate::process;
use crate::protocol::{
    ERROR_BUSY, ERROR_EXEC_FAILED, ERROR_EXISTS, ERROR_NOT_FOUND, ERROR_TIMEOUT, ERROR_UNAVAILABLE,
    Failure,
};
use crate::state;

const BOOTED: &str = "/run/systemd/system";
const UNFINISHED_LIMIT: usize = 64;
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const LOST_KEPT: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const SWEEP_LIMIT: usize = 16;
const LOG_LINES: usize = 200;
const LOG_LIMIT: usize = 64 * 1024;
const STDERR_LIMIT: usize = 2 * 1024;
const STOPS_IN_THE_WAY: &str = "is destructive";
const START_TRIES: usize = 50;
const START_PAUSE: Duration = Duration::from_millis(100);
const NOT_LOADED: i32 = 5;

type Key = (String, String);

pub(super) struct Table {
    booted: PathBuf,
    opt: PathBuf,
    admission: Mutex<()>,
    locks: Mutex<BTreeMap<Key, Weak<Mutex<()>>>>,
    handed: Mutex<BTreeMap<String, Handed>>,
}

pub struct Jobs<'a> {
    call: &'a Call<'a>,
    open: bool,
}

struct Slot<'a> {
    call: &'a Call<'a>,
    id: String,
    label: String,
    unit: String,
    record: Record,
    lock: Arc<Mutex<()>>,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            booted: PathBuf::from(BOOTED),
            opt: PathBuf::from(node::DEFAULT_OPT),
            admission: Mutex::default(),
            locks: Mutex::default(),
            handed: Mutex::default(),
        }
    }
}

impl Table {
    pub(super) fn tools_from(&mut self, opt: &Path) {
        self.opt = opt.to_owned();
    }

    fn lock(&self, product: &str, id: &str) -> Arc<Mutex<()>> {
        let key = (product.to_owned(), id.to_owned());
        let mut locks = held(&self.locks);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::default();
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }
}

pub(super) fn empty_credentials(policy: &Policy) -> Result<(), Failure> {
    record::empty_credentials(&policy.tools().credentials)
}

pub(super) fn account_of(call: &Call<'_>, name: &str) -> Result<AgentAccount, Failure> {
    let account = Account::known(call, name)?;
    Ok(AgentAccount::new(&account.name, account.uid, account.home))
}

pub(super) fn has_account(call: &Call<'_>, name: &str) -> Result<bool, Failure> {
    account::is_ours(call, name)
}

impl<'a> Jobs<'a> {
    pub(super) fn of(call: &'a Call<'a>) -> Self {
        Self { call, open: true }
    }

    pub(super) fn closed(call: &'a Call<'a>) -> Self {
        Self { call, open: false }
    }

    pub fn start(&self, job: &AgentJob) -> Result<JobState, Failure> {
        let slot = self.slot(&job.id)?;
        unit::check(job)?;
        if !job.hosts.is_empty() {
            slot.may_give_hosts()?;
        }
        let digest = unit::digest(job)?;
        let _held = held(&slot.lock);
        if let Some(started) = slot.record.started()? {
            if started.digest != digest {
                return Err(Failure::new(
                    ERROR_EXISTS,
                    format!("another job of the product is known as {}", slot.id),
                ));
            }
            return slot.state(&started);
        }
        let program = self.program(job)?;
        let sockets = &self.call.policy.tools().job_sockets;
        let handed = Handed::open(job, self.call.admitted, sockets)?;
        if slot.ask()? != Shown::Absent {
            return Err(Failure::new(
                ERROR_EXISTS,
                format!(
                    "the service {} is there, and the agent has no record of having started it",
                    slot.unit
                ),
            ));
        }
        if slot.record.exists()? {
            slot.record.remove()?;
        }
        self.sweep();
        let admitted = match &job.user {
            JobUser::Account { name } => {
                let unchanged = self.call.accounts_seen.unchanged()?;
                Some((Account::admitted(self.call, name)?, unchanged))
            }
            _ => None,
        };
        let account = admitted.as_ref().map(|(account, _)| account);
        self.admit(&slot)?;
        slot.launch(job, digest, &program, handed, account)
    }

    fn program(&self, job: &AgentJob) -> Result<PathBuf, Failure> {
        if job.tool.is_none() {
            return Ok(job.program.clone());
        }
        node::current(&self.call.jobs.opt).map_err(|detail| {
            Failure::new(
                ERROR_UNAVAILABLE,
                format!("the binary the tools of the products come from is not known: {detail}"),
            )
        })
    }

    pub fn state(&self, id: &str) -> Result<JobState, Failure> {
        let slot = self.slot(id)?;
        let _held = held(&slot.lock);
        slot.state(&slot.started()?)
    }

    pub fn log(&self, id: &str, lines: usize) -> Result<String, Failure> {
        let slot = self.slot(id)?;
        let started = slot.started()?;
        slot.booted()?;
        let journalctl = &self.call.policy.tools().journalctl;
        let mut arguments = vec![
            "--quiet".to_owned(),
            format!("--unit={}", slot.unit),
            format!("--since=@{}", started.started_at.timestamp()),
            format!("--lines={}", lines.min(LOG_LINES)),
            "--reverse".to_owned(),
            "--output=cat".to_owned(),
            "--no-pager".to_owned(),
        ];
        if let Some(journal) = &started.journal {
            arguments.push(format!("--namespace={journal}"));
        }
        let output = process::tool(
            journalctl,
            &arguments,
            &[],
            self.call.policy.timeout(tool::JOURNALCTL),
        )?;
        let output = process::checked(journalctl, output)?;
        let text = unit::turned_over(&process::stdout(&output));
        Ok(unit::last_bytes(&text, LOG_LIMIT).to_owned())
    }

    pub fn cancel(&self, id: &str) -> Result<JobState, Failure> {
        let slot = self.slot(id)?;
        let _held = held(&slot.lock);
        let started = slot.started()?;
        let state = slot.state(&started)?;
        if state.phase != JobPhase::Running {
            return Ok(state);
        }
        let marked = slot.record.mark_cancelled()?;
        if let Err(failure) = slot.systemctl(["stop", "--no-block", &slot.unit]) {
            if failure.key == ERROR_TIMEOUT {
                return Err(failure);
            }
            if marked {
                slot.record.unmark_cancelled()?;
            }
            let state = slot.state(&started)?;
            if state.phase == JobPhase::Running {
                return Err(failure);
            }
            return Ok(state);
        }
        slot.state(&started)
    }

    pub fn forget(&self, id: &str) -> Result<(), Failure> {
        let slot = self.slot(id)?;
        let _held = held(&slot.lock);
        slot.forget()
    }

    fn slot(&self, id: &str) -> Result<Slot<'a>, Failure> {
        if !self.open {
            return Err(Failure::new(
                ERROR_UNAVAILABLE,
                "what a product keeps on the host is asked without its jobs",
            ));
        }
        let product = self.call.product_id;
        if !unit::valid_product(product) {
            return Err(Failure::policy(format!(
                "the product {product} cannot name a service: lowercase letters, digits and _, a letter first"
            )));
        }
        if !unit::valid_id(id) {
            return Err(Failure::args(format!(
                "{id:?} is not the id of a job: at most 64 lowercase letters, digits and -, no - at either end"
            )));
        }
        let tools = self.call.policy.tools();
        for dir in [&tools.jobs, &tools.credentials, &tools.units] {
            if !dir.is_absolute() {
                return Err(Failure::policy(format!(
                    "the directory {} of the jobs is not an absolute path",
                    dir.display()
                )));
            }
        }
        if !end::nameable(&tools.jobs) {
            return Err(Failure::policy(format!(
                "the directory {:?} of the jobs carries whitespace, a quote, a backslash, %, $ or a control character, and a file of systemd names it",
                tools.jobs
            )));
        }
        let label = unit::label(product, id);
        Ok(Slot {
            call: self.call,
            id: id.to_owned(),
            unit: format!("{label}.service"),
            label,
            record: Record::of(&tools.jobs, product, id),
            lock: self.call.jobs.lock(product, id),
        })
    }

    fn ids(&self) -> Result<Vec<String>, Failure> {
        record::ids(&self.call.policy.tools().jobs, self.call.product_id)
    }

    fn admit(&self, slot: &Slot<'_>) -> Result<(), Failure> {
        let _entering = held(&self.call.jobs.admission);
        let mut open = Vec::new();
        for id in self.ids()? {
            let other = self.slot(&id)?;
            if other.record.ended()?.is_none() {
                open.push(other);
            }
        }
        if open.len() >= UNFINISHED_LIMIT && self.unfinished(slot, &open)? >= UNFINISHED_LIMIT {
            return Err(Failure::new(
                ERROR_BUSY,
                format!("the product runs {UNFINISHED_LIMIT} jobs already"),
            ));
        }
        let tools = self.call.policy.tools();
        end::ensure(&tools.jobs, &tools.units, || {
            slot.systemctl(["daemon-reload"]).map(drop)
        })?;
        if tools.jobs.parent() == Some(tools.agent_dir.as_path()) {
            state::made(&tools.agent_dir)?;
        }
        slot.record.create()
    }

    fn unfinished(&self, slot: &Slot<'_>, open: &[Slot<'_>]) -> Result<usize, Failure> {
        let (free, taken): (Vec<_>, Vec<_>) = open
            .iter()
            .partition(|other| attempt(&other.lock).is_some());
        let pattern = format!("{}.service", unit::label(self.call.product_id, "*"));
        let output = slot.systemctl([
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "--no-pager",
            &pattern,
        ])?;
        let text = process::stdout(&output);
        let listed = unit::listed(&text);
        let going = free
            .iter()
            .filter(|other| listed.contains(other.unit.as_str()))
            .count();
        Ok(taken.len() + going)
    }

    fn sweep(&self) {
        let ids = match self.ids() {
            Ok(ids) => ids,
            Err(failure) => {
                tracing::warn!(detail = %failure.detail, "could not list the records of jobs");
                return;
            }
        };
        let mut removed = 0;
        for id in ids {
            if removed == SWEEP_LIMIT {
                return;
            }
            let Ok(slot) = self.slot(&id) else {
                continue;
            };
            let Some(_held) = attempt(&slot.lock) else {
                continue;
            };
            match slot.expired() {
                Ok(true) => {}
                Ok(false) => continue,
                Err(failure) => {
                    tracing::warn!(job = %slot.label, detail = %failure.detail, "could not read the record of a job");
                    continue;
                }
            }
            removed += 1;
            if let Err(failure) = slot.forget() {
                tracing::warn!(job = %slot.label, detail = %failure.detail, "could not remove the record of an old job");
            }
        }
    }
}

impl Slot<'_> {
    fn started(&self) -> Result<Started, Failure> {
        self.record.started()?.ok_or_else(|| self.not_found())
    }

    fn not_found(&self) -> Failure {
        Failure::new(
            ERROR_NOT_FOUND,
            format!("the product has no job {}", self.id),
        )
    }

    fn booted(&self) -> Result<(), Failure> {
        if self.call.jobs.booted.is_dir() {
            Ok(())
        } else {
            Err(Failure::new(
                ERROR_UNAVAILABLE,
                "systemd does not run this host, and a job is a service of systemd",
            ))
        }
    }

    fn may_give_hosts(&self) -> Result<(), Failure> {
        let jobs = &self.call.policy.tools().jobs;
        if jobs.to_string_lossy().contains(':') {
            return Err(Failure::policy(format!(
                "the directory {} of the jobs carries a colon, so systemd cannot be told of the names of hosts of a job",
                jobs.display()
            )));
        }
        Ok(())
    }

    fn systemctl<const N: usize>(&self, args: [&str; N]) -> Result<Output, Failure> {
        let output = self.said_by_systemctl(args)?;
        process::checked(&self.call.policy.tools().systemctl, output)
    }

    fn said_by_systemctl<const N: usize>(&self, args: [&str; N]) -> Result<Output, Failure> {
        self.booted()?;
        let systemctl = &self.call.policy.tools().systemctl;
        let timeout = self.call.policy.timeout(tool::SYSTEMCTL);
        process::tool(systemctl, args, &[], timeout)
    }

    fn ask(&self) -> Result<Shown, Failure> {
        let output = self.systemctl(["show", unit::PROPERTIES, &self.unit])?;
        let shown = unit::shown(&process::stdout(&output))?;
        if shown == Shown::Over && self.record.ended()?.is_none() {
            return Ok(Shown::Running(None));
        }
        Ok(shown)
    }

    fn state(&self, started: &Started) -> Result<JobState, Failure> {
        let mut state = JobState::new(JobPhase::Lost, started.started_at);
        if let Shown::Running(status) = self.ask()? {
            state.phase = JobPhase::Running;
            state.status = status;
            return Ok(state);
        }
        self.close_handed();
        state.status = unit::reported(&self.record.report()?);
        if let Some((ended, at)) = self.record.ended()? {
            (state.phase, state.reason) = unit::judged(&ended, self.record.cancelled()?);
            state.ended_at = Some(DateTime::<Utc>::from(at));
        } else if self.record.cancelled()? {
            state.phase = JobPhase::Cancelled;
        }
        Ok(state)
    }

    fn expired(&self) -> Result<bool, Failure> {
        let Some(started) = self.record.started()? else {
            return Ok(true);
        };
        let (since, kept) = match self.record.ended()? {
            Some((_, at)) => (at, KEPT),
            None => (started.started_at.into(), LOST_KEPT),
        };
        Ok(since.elapsed().is_ok_and(|age| age > kept))
    }

    fn close_handed(&self) {
        held(&self.call.jobs.handed).remove(&self.unit);
    }

    fn keep_handed(&self, handed: Handed) {
        held(&self.call.jobs.handed).insert(self.unit.clone(), handed);
    }

    fn forget(&self) -> Result<(), Failure> {
        if !self.record.exists()? {
            return Err(self.not_found());
        }
        if let Shown::Running(_) = self.ask()? {
            return Err(Failure::new(
                ERROR_BUSY,
                format!("the job {} is running", self.id),
            ));
        }
        self.close_handed();
        self.record.remove()
    }

    fn launch(
        &self,
        job: &AgentJob,
        digest: String,
        program: &Path,
        handed: Handed,
        account: Option<&Account>,
    ) -> Result<JobState, Failure> {
        let tools = self.call.policy.tools();
        let started = Started::now(digest, self.unit.clone(), job.journal.clone());
        let prepared = self.record.begin(&started).and_then(|()| {
            let hosts = unit::hosts(job)
                .map(|text| self.record.place_hosts(&text))
                .transpose()?;
            let arguments = unit::arguments(
                job,
                &Placement {
                    product: self.call.product_id,
                    label: &self.label,
                    program,
                    credentials: &Credentials::dir(&tools.credentials, &self.label),
                    files: &handed.paths(),
                    folder: handed.folder(),
                    hosts: hosts.as_deref(),
                    account,
                },
            )?;
            let credentials = Credentials::place(&tools.credentials, &self.label, job)?;
            Ok((arguments, credentials))
        });
        let (arguments, credentials) = match prepared {
            Ok(prepared) => prepared,
            Err(failure) => return Err(self.withdrawn(failure)),
        };
        let ran = self.run(&arguments);
        drop(credentials);
        let doubtful = match &ran {
            Ok(output) => !output.status.success(),
            Err(failure) => failure.key != ERROR_UNAVAILABLE,
        };
        let may_have_run = account.is_some() && doubtful && self.end_a_doubtful_start();
        let failure = match ran {
            Ok(output) if output.status.success() => {
                return Ok(JobState::new(JobPhase::Running, started.started_at));
            }
            Ok(output) => {
                let failure = refused(&tools.systemd_run, &output);
                if output.status.code().is_none() {
                    self.keep_handed(handed);
                    return Err(failure);
                }
                if finds_a_stop_in_the_way(&output) {
                    failure.rekeyed(ERROR_BUSY)
                } else {
                    failure
                }
            }
            Err(failure) if failure.key == ERROR_TIMEOUT => {
                self.keep_handed(handed);
                return Err(failure);
            }
            Err(failure) => failure,
        };
        if may_have_run {
            return Err(failure);
        }
        if failure.key != ERROR_UNAVAILABLE {
            match self.ask() {
                Ok(Shown::Running(_)) => {
                    self.keep_handed(handed);
                    return Ok(JobState::new(JobPhase::Running, started.started_at));
                }
                Ok(Shown::Absent | Shown::Over) => {}
                Err(asked) => {
                    tracing::warn!(job = %self.label, detail = %asked.detail, "a job did not start and its service could not be asked for, so its record stays");
                    self.keep_handed(handed);
                    return Err(failure);
                }
            }
            if self
                .record
                .report()
                .is_ok_and(|report| unit::unenforced(&report))
            {
                return Err(self.withdrawn(Failure::new(ERROR_UNAVAILABLE, unit::NOT_ENFORCED)));
            }
        }
        Err(self.withdrawn(failure))
    }

    fn run(&self, arguments: &[String]) -> Result<Output, Failure> {
        let systemd_run = &self.call.policy.tools().systemd_run;
        let limit = self.call.policy.timeout(tool::SYSTEMD_RUN);
        for _ in 1..START_TRIES {
            let ran = process::tool(systemd_run, arguments, &[], limit)?;
            if !finds_a_stop_in_the_way(&ran) {
                return Ok(ran);
            }
            std::thread::sleep(START_PAUSE);
        }
        process::tool(systemd_run, arguments, &[], limit)
    }

    fn end_a_doubtful_start(&self) -> bool {
        let shown = self.ask();
        let stopped = self
            .said_by_systemctl(["stop", &self.unit])
            .and_then(|output| match output.status.code() {
                Some(NOT_LOADED) => Ok(output),
                _ => process::checked(&self.call.policy.tools().systemctl, output),
            });
        if let Err(failure) = stopped {
            tracing::warn!(job = %self.label, detail = %failure.detail, "a job of an account did not start as it should, and its service was not stopped");
        }
        match shown.and_then(|shown| Ok((shown, self.record.ended()?))) {
            Ok((shown, ended)) => shown != Shown::Absent || ended.is_some(),
            Err(failure) => {
                tracing::warn!(job = %self.label, detail = %failure.detail, "a job of an account did not start as it should, and whether it ran is not known, so its record stays");
                true
            }
        }
    }

    fn withdrawn(&self, failure: Failure) -> Failure {
        if let Err(left) = self.record.remove() {
            tracing::error!(job = %self.label, detail = %left.detail, "could not remove the record of a job that did not start");
        }
        failure
    }
}

fn finds_a_stop_in_the_way(output: &Output) -> bool {
    output.status.code().is_some_and(|code| code != 0)
        && String::from_utf8_lossy(&output.stderr).contains(STOPS_IN_THE_WAY)
}

fn refused(program: &Path, output: &Output) -> Failure {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let said = unit::first_bytes(stderr.trim(), STDERR_LIMIT);
    Failure::new(
        ERROR_EXEC_FAILED,
        if said.is_empty() {
            format!("{} exited with {}", program.display(), output.status)
        } else {
            said.to_owned()
        },
    )
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn attempt(lock: &Mutex<()>) -> Option<MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::time::SystemTime;

    use keel_types::{JobFileMode, JobLimits, JobNetwork};
    use tracing_subscriber::fmt::MakeWriter;

    use super::*;
    use crate::agent::Agent;
    use crate::attest::{self, Message};
    use crate::ops::Context;
    use crate::ops::locks::{self, Claim};
    use crate::protocol::{ERROR_ARGS, ERROR_IO, ERROR_POLICY};
    use crate::stub::write_tool;

    const SYSTEMD_RUN: &str = r#"#!/bin/sh
echo "systemd-run" >> ROOT/calls
printf '%s\n' "$@" > ROOT/argv
for argument; do
  case $argument in --unit=*) unit=${argument#--unit=};; esac
done
for file in ROOT/credentials/*/*; do
  [ -f "$file" ] && echo "$(ls -l "$file" | cut -c1-10) $(cat "$file") $file" >> ROOT/seen
done
. ROOT/run
"#;
    const SYSTEMCTL: &str = r#"#!/bin/sh
echo "systemctl $*" >> ROOT/calls
for unit; do :; done
case $1 in
  show) cat "ROOT/units/$unit" 2>/dev/null || printf 'LoadState=not-found\nActiveState=inactive\nStatusText=\n' ;;
  stop) . ROOT/stop ;;
  daemon-reload) . ROOT/reload ;;
  list-units) for file in ROOT/units/*; do echo "${file##*/} loaded active running a job"; done ;;
esac
"#;
    const GETENT: &str = "#!/bin/sh\ncat \"ROOT/$1\"\n";
    const JOURNALCTL: &str = "#!/bin/sh\necho \"journalctl $*\" >> ROOT/calls\ncat ROOT/journal\n";
    const STARTS: &str = "printf 'LoadState=loaded\\nActiveState=active\\nStatusText=copying 40%%\\n' > \"ROOT/units/$unit\"\n";

    struct Site {
        dir: tempfile::TempDir,
        context: Context,
    }

    impl Site {
        fn new() -> Self {
            Self::patient(30)
        }

        fn patient(seconds: u64) -> Self {
            let dir = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap();
            let site = Self {
                context: Self::context(dir.path(), seconds),
                dir,
            };
            for name in ["units", "booted", "homes", "homes/alice"] {
                fs::create_dir(site.root().join(name)).unwrap();
                fs::set_permissions(site.root().join(name), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            let uid = Self::uid(site.root());
            site.write(
                "passwd",
                &format!("alice:x:{uid}:{uid}::ROOT/homes/alice:/usr/sbin/nologin\n"),
            );
            site.write("shadow", "alice:!:20000:0:99999:7:::\n");
            for (name, body) in [
                ("systemd-run", SYSTEMD_RUN),
                ("systemctl", SYSTEMCTL),
                ("journalctl", JOURNALCTL),
                ("getent", GETENT),
            ] {
                write_tool(&site.root().join(name), &site.rooted(body));
            }
            site.write("run", STARTS);
            site.write("stop", "");
            site.write("reload", "");
            site
        }

        fn policy(root: &Path, seconds: u64) -> Policy {
            Policy::parse(&format!(
                "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ homes: {root}/homes }}\n  tools: {{ systemd_run: {root}/systemd-run, systemctl: {root}/systemctl, journalctl: {root}/journalctl, getent: {root}/getent, agent_dir: {root}/state, jobs: {root}/state/jobs, credentials: {root}/credentials, units: {root}/system }}\n  timeouts: {{ tools: {{ systemd_run: {seconds} }} }}\n  products:\n    vm: {{}}\n    demo: {{}}\n    odd-name: {{}}\n    panel: {{ names: bare, home_roots: [homes] }}\n",
                root = root.display()
            ))
            .unwrap()
            .allotting(Self::uid(root), Self::uid(root))
        }

        fn uid(root: &Path) -> u32 {
            fs::metadata(root).unwrap().uid()
        }

        fn context(root: &Path, seconds: u64) -> Context {
            let mut context = Context::new(Self::policy(root, seconds), 0, PathBuf::new());
            context.jobs.booted = root.join("booted");
            context
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn rooted(&self, body: &str) -> String {
            body.replace("ROOT", &self.root().display().to_string())
        }

        fn write(&self, name: &str, body: &str) {
            fs::write(self.root().join(name), self.rooted(body)).unwrap();
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.root().join(name)).unwrap_or_default()
        }

        fn calls(&self, tool: &str) -> usize {
            self.read("calls")
                .lines()
                .filter(|line| line.starts_with(tool))
                .count()
        }

        fn with<T>(&self, product: &str, act: impl FnOnce(&Jobs<'_>) -> T) -> T {
            act(&Jobs::of(&self.context.call(product).unwrap()))
        }

        fn start(&self, job: &AgentJob) -> Result<JobState, Failure> {
            self.with("vm", |jobs| jobs.start(job))
        }

        fn start_as_alice(&self, id: &str) -> Result<JobState, Failure> {
            self.with("panel", |jobs| jobs.start(&as_alice(id)))
        }

        fn deletion(&self) -> Claim {
            let locks = &self.context.locks;
            locks.host().then(locks.accounts_alone())
        }

        fn state(&self, id: &str) -> JobState {
            self.with("vm", |jobs| jobs.state(id)).unwrap()
        }

        fn record(&self, id: &str) -> PathBuf {
            self.root().join("state/jobs/vm").join(id)
        }

        fn unit(&self, id: &str) -> PathBuf {
            self.root().join(format!("units/keel-job-vm-{id}.service"))
        }

        fn end(&self, id: &str, words: &str) {
            fs::write(self.record(id).join("report"), "StatusText=done\n").unwrap();
            fs::write(self.record(id).join("ended"), words).unwrap();
            let _ = fs::remove_file(self.unit(id));
        }

        fn age(&self, id: &str, days: u64) {
            fs::File::options()
                .write(true)
                .open(self.record(id).join("ended"))
                .unwrap()
                .set_modified(Self::ago(days))
                .unwrap();
        }

        fn lose(&self, id: &str, days: u64) {
            self.start(&job(id)).unwrap();
            fs::remove_file(self.unit(id)).unwrap();
            let path = self.record(id).join("job.json");
            let mut started: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            started["started_at"] = serde_json::json!(DateTime::<Utc>::from(Self::ago(days)));
            fs::write(&path, started.to_string()).unwrap();
        }

        fn ago(days: u64) -> SystemTime {
            SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60)
        }

        fn records(&self) -> usize {
            fs::read_dir(self.root().join("state/jobs/vm")).map_or(0, Iterator::count)
        }

        fn handed(&self) -> usize {
            held(&self.context.jobs.handed).len()
        }

        fn credentials(&self) -> usize {
            fs::read_dir(self.root().join("credentials")).map_or(0, Iterator::count)
        }
    }

    fn private(dir: &Path) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .unwrap();
    }

    fn job(id: &str) -> AgentJob {
        AgentJob::new(
            id,
            "/usr/bin/cp",
            JobLimits::new(1 << 30, Duration::from_secs(60)),
        )
    }

    fn as_alice(id: &str) -> AgentJob {
        let mut job = job(id)
            .user(JobUser::Account {
                name: "alice".to_owned(),
            })
            .network(JobNetwork::Full);
        job.limits = job.limits.tasks(16);
        job
    }

    #[test]
    fn a_job_started_twice_runs_once_whichever_agent_is_asked_and_its_id_admits_no_other_job() {
        let site = Site::new();
        let started: Vec<JobState> = std::thread::scope(|scope| {
            let calls: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| site.start(&job("a")).unwrap()))
                .collect();
            calls.into_iter().map(|call| call.join().unwrap()).collect()
        });
        for state in &started {
            assert_eq!(state.phase, JobPhase::Running);
            assert_eq!(state.started_at, started[0].started_at);
        }
        assert_eq!(site.calls("systemd-run"), 1);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&site.root().join("state")), 0o700);
        assert_eq!(mode(&site.record("a")), 0o700);
        assert_eq!(mode(&site.record("a").join("job.json")), 0o600);

        let context = Site::context(site.root(), 30);
        let call = context.call("vm").unwrap();
        let again = Jobs::of(&call).start(&job("a")).unwrap();
        assert_eq!(again.started_at, started[0].started_at);
        assert_eq!(again.status.as_deref(), Some("copying 40%"));
        let other = Jobs::of(&call).start(&job("a").args(["b"])).unwrap_err();
        assert_eq!(other.key, ERROR_EXISTS);

        fs::copy(site.unit("a"), site.unit("foreign")).unwrap();
        let foreign = site.start(&job("foreign")).unwrap_err();
        assert_eq!(foreign.key, ERROR_EXISTS);
        assert!(!site.record("foreign").exists());
        assert_eq!(site.calls("systemd-run"), 1);
    }

    #[test]
    fn a_job_starts_only_after_systemd_took_the_step_that_records_its_end() {
        let site = Site::new();
        site.write("reload", "echo 'no reload' >&2\nexit 1\n");
        assert_eq!(site.start(&job("a")).unwrap_err().detail, "no reload");
        assert!(!site.record("a").exists());
        assert_eq!(site.calls("systemd-run"), 0);
        site.write("reload", "");
        site.start(&job("a")).unwrap();
        site.start(&job("b")).unwrap();
        assert_eq!(site.calls("systemctl daemon-reload"), 2);
        assert_eq!(site.calls("systemd-run"), 2);
    }

    #[test]
    fn a_job_runs_while_its_service_does_and_is_lost_when_neither_the_service_nor_an_end_is_there()
    {
        let site = Site::new();
        site.start(&job("a")).unwrap();
        for active in ["activating", "active", "deactivating"] {
            site.write(
                "units/keel-job-vm-a.service",
                &format!("LoadState=loaded\nActiveState={active}\nStatusText=\n"),
            );
            fs::write(site.record("a").join("ended"), "success exited 0\n").unwrap();
            let state = site.state("a");
            assert_eq!(state.phase, JobPhase::Running, "{active}");
            assert_eq!((state.status, state.ended_at), (None, None));
        }
        site.write(
            "units/keel-job-vm-a.service",
            "LoadState=loaded\nActiveState=failed\nStatusText=\n",
        );
        assert_eq!(site.state("a").phase, JobPhase::Succeeded);
        fs::remove_file(site.record("a").join("ended")).unwrap();
        assert_eq!(site.state("a").phase, JobPhase::Running);
        let going = site.with("vm", |jobs| jobs.forget("a")).unwrap_err();
        assert_eq!(going.key, ERROR_BUSY);
        site.end("a", "exit-code exited 7\n");
        let state = site.state("a");
        assert_eq!(state.phase, JobPhase::Failed);
        assert_eq!(state.reason.as_deref(), Some("exit 7"));
        assert_eq!(state.status.as_deref(), Some("done"));
        assert!(state.ended_at.unwrap() >= state.started_at);
        fs::remove_file(site.record("a").join("ended")).unwrap();
        assert_eq!(site.state("a").phase, JobPhase::Lost);
        fs::write(site.record("a").join("cancelled"), "").unwrap();
        let state = site.state("a");
        assert_eq!((state.phase, state.ended_at), (JobPhase::Cancelled, None));
        site.write("units/keel-job-vm-a.service", "nonsense\n");
        let unread = site.with("vm", |jobs| jobs.state("a")).unwrap_err();
        assert_eq!(unread.key, ERROR_EXEC_FAILED);
        let absent = site.with("vm", |jobs| jobs.state("b")).unwrap_err();
        assert_eq!(absent.key, ERROR_NOT_FOUND);
    }

    #[test]
    fn a_job_that_did_not_start_leaves_no_record() {
        let site = Site::new();
        let secret = || job("a").credential("token", "hunter2");
        site.write("run", "head -c 5000 /dev/zero | tr '\\0' x >&2\nexit 1\n");
        let failed = site.start(&secret()).unwrap_err();
        assert_eq!(failed.key, ERROR_EXEC_FAILED);
        assert_eq!(failed.detail, "x".repeat(STDERR_LIMIT));
        assert!(!site.record("a").exists());
        assert_eq!(site.credentials(), 0);

        site.write(
            "run",
            "printf 'StatusText=\\nExecStartPre={ path=/bin/bash ; code=exited ; status=77 }\\n' > ROOT/state/jobs/vm/a/report\necho 'the control process exited' >&2\nexit 1\n",
        );
        let unenforced = site.start(&secret()).unwrap_err();
        assert_eq!(unenforced.key, ERROR_UNAVAILABLE);
        assert_eq!(unenforced.detail, unit::NOT_ENFORCED);
        assert!(!site.record("a").exists());

        site.write("run", &format!("{STARTS}exit 1\n"));
        assert_eq!(site.start(&secret()).unwrap().phase, JobPhase::Running);
        site.end("a", "success exited 0\n");
        site.with("vm", |jobs| jobs.forget("a")).unwrap();
    }

    #[test]
    fn a_start_systemd_refuses_for_a_stop_in_the_way_is_tried_again() {
        let site = Site::new();
        let closing = "echo 'Transaction for a.service/start is destructive (sync@keel-tasks.service has a stop job queued).' >&2\nexit 1\n";
        site.write(
            "run",
            &format!("if [ $(grep -c systemd-run ROOT/calls) -lt 3 ]; then\n{closing}fi\n{STARTS}"),
        );
        site.start(&job("a").journal("keel-tasks")).unwrap();
        assert_eq!(site.calls("systemd-run"), 3);
        site.write("run", closing);
        let refused = site.start(&job("b").journal("keel-tasks")).unwrap_err();
        assert_eq!(refused.key, ERROR_BUSY);
        assert!(!site.record("b").exists());
    }

    #[test]
    fn a_start_cut_short_keeps_the_record_and_the_open_files_until_the_job_is_known_to_be_over() {
        let site = Site::patient(2);
        let disk = site.root().join("disk");
        fs::write(&disk, "a disk").unwrap();
        for (id, run, key) in [
            ("timeout", "exec sleep 30\n", ERROR_TIMEOUT),
            ("signal", "kill -KILL $$\n", ERROR_EXEC_FAILED),
        ] {
            let job =
                job(id)
                    .credential("token", "hunter2")
                    .file("disk", &disk, JobFileMode::ReadOnly);
            site.write("run", run);
            assert_eq!(site.start(&job).unwrap_err().key, key, "{id}");
            assert_eq!(site.credentials(), 0, "{id}");
            fs::write(
                site.unit(id),
                "LoadState=loaded\nActiveState=inactive\nStatusText=\n",
            )
            .unwrap();
            assert_eq!(site.start(&job).unwrap().phase, JobPhase::Running, "{id}");
            assert_eq!(site.handed(), 1, "{id}");
            fs::remove_file(site.unit(id)).unwrap();
            assert_eq!(site.state(id).phase, JobPhase::Lost, "{id}");
            assert_eq!(site.handed(), 0, "{id}");
        }
        assert_eq!(site.calls("systemd-run"), 2);
    }

    #[test]
    fn a_job_of_an_account_starts_while_the_account_is_open_and_leaves_nothing_when_refused() {
        let site = Site::new();
        site.write("shadow", "alice:!:20000:0:99999:7::1:\n");
        assert_eq!(site.start_as_alice("a").unwrap_err().key, ERROR_POLICY);
        for made in ["state", "system", "credentials"] {
            assert!(!site.root().join(made).exists(), "{made}");
        }
        assert_eq!(site.calls("systemd-run"), 0);
        site.write("shadow", "alice:!:20000:0:99999:7:::\n");
        site.write(
            "run",
            &format!("ls -d ROOT/credentials/* >> ROOT/seen\n{STARTS}"),
        );
        site.start_as_alice("a").unwrap();
        let uid = Site::uid(site.root());
        let argv = site.read("argv");
        for argument in [
            "--property=User=alice".to_owned(),
            format!("--property=Slice=keel-panel-{uid}.slice"),
        ] {
            assert!(argv.lines().any(|line| line == argument), "{argv}");
        }
        assert!(
            site.read("seen")
                .ends_with("credentials/keel-job-panel-a\n")
        );
        assert_eq!(site.credentials(), 0);
        site.write("shadow", "alice:!:20000:0:99999:7::1:\n");
        assert_eq!(site.start_as_alice("a").unwrap().phase, JobPhase::Running);
        assert_eq!(site.calls("systemd-run"), 1);
    }

    #[test]
    fn nothing_starts_as_an_account_during_a_deletion_nor_by_an_operation_that_began_before_its_end()
     {
        let site = Site::new();
        let patience = Duration::from_secs(30);
        let before = site.context.call("panel").unwrap();
        let deletion = locks::held(&site.deletion(), patience).unwrap();
        let during = site.context.call("panel").unwrap();
        assert_eq!(site.start_as_alice("a").unwrap_err().key, ERROR_BUSY);
        site.start(&job("a")).unwrap();
        drop(deletion);
        for call in [&before, &during] {
            let refused = Jobs::of(call).start(&as_alice("a")).unwrap_err();
            assert_eq!(refused.key, ERROR_BUSY);
        }
        assert_eq!(site.calls("systemd-run"), 1);
        assert!(!site.root().join("state/jobs/panel").exists());
        site.start_as_alice("a").unwrap();
        let _deletion = locks::held(&site.deletion(), patience).unwrap();
        assert_eq!(site.start_as_alice("a").unwrap().phase, JobPhase::Running);
        assert_eq!(site.calls("systemd-run"), 2);
    }

    #[test]
    fn a_deletion_waits_until_a_job_of_an_account_started_and_not_until_it_ended() {
        let site = Site::new();
        site.write(
            "run",
            &format!("while [ ! -e ROOT/go ]; do sleep 0.01; done\n{STARTS}"),
        );
        std::thread::scope(|scope| {
            let starting = scope.spawn(|| site.start_as_alice("a"));
            while site.calls("systemd-run") == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            let early = locks::held(&site.deletion(), Duration::from_millis(200));
            assert_eq!(early.err().unwrap().key, ERROR_BUSY);
            site.write("go", "");
            starting.join().unwrap().unwrap();
        });
        locks::held(&site.deletion(), Duration::from_secs(30)).unwrap();
        let state = site.with("panel", |jobs| jobs.state("a")).unwrap();
        assert_eq!(state.phase, JobPhase::Running);
    }

    #[test]
    fn a_start_as_an_account_that_did_not_end_well_is_stopped_and_never_runs_its_program_twice() {
        let site = Site::patient(2);
        site.write(
            "stop",
            "[ -z \"$(ls ROOT/credentials)\" ] || exit 1\nrm -f \"ROOT/units/$unit\"\necho \"stopped $unit\" >> ROOT/seen\n",
        );
        let there = format!("{STARTS}exit 1\n");
        for (id, run, key, kept) in [
            ("timeout", "exec sleep 30\n", ERROR_TIMEOUT, true),
            ("signal", "kill -KILL $$\n", ERROR_EXEC_FAILED, true),
            ("exit", "exit 1\n", ERROR_EXEC_FAILED, false),
            ("there", there.as_str(), ERROR_EXEC_FAILED, true),
            (
                "over",
                "echo 'exit-code exited 3' > ROOT/state/jobs/panel/over/ended\nexit 1\n",
                ERROR_EXEC_FAILED,
                true,
            ),
        ] {
            site.write("run", run);
            assert_eq!(site.start_as_alice(id).unwrap_err().key, key, "{id}");
            let stop = format!("stopped keel-job-panel-{id}.service\n");
            assert!(site.read("seen").ends_with(&stop), "{id}");
            assert_eq!(site.credentials(), 0, "{id}");
            let record = site.root().join("state/jobs/panel").join(id);
            assert_eq!(record.exists(), kept, "{id}");
            if kept {
                let runs = site.calls("systemd-run");
                let again = site.start_as_alice(id).unwrap();
                assert_ne!(again.phase, JobPhase::Running, "{id}");
                assert_eq!(site.calls("systemd-run"), runs, "{id}");
            }
        }
        assert_eq!(site.calls("systemctl stop --no-block"), 0);
        site.start(&job("temporary")).unwrap_err();
        assert_eq!(site.calls("systemctl stop"), 5);
    }

    #[test]
    fn a_start_as_an_account_warns_of_a_service_that_did_not_stop_and_not_of_one_never_there() {
        let site = Site::new();
        site.write("run", "exit 1\n");
        for (id, code, warned) in [("absent", NOT_LOADED, false), ("stays", 1, true)] {
            site.write("stop", &format!("echo 'a reason' >&2\nexit {code}\n"));
            let journal = Journal::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(journal.clone())
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                site.start_as_alice(id).unwrap_err();
            });
            let logged = String::from_utf8(held(&journal.0).clone()).unwrap();
            assert_eq!(logged.contains("was not stopped"), warned, "{id}: {logged}");
        }
    }

    #[test]
    fn a_file_that_is_a_link_a_socket_a_directory_or_absent_is_not_handed_to_a_job() {
        let site = Site::new();
        fs::write(site.root().join("disk"), "a disk").unwrap();
        symlink(site.root().join("disk"), site.root().join("link")).unwrap();
        fs::create_dir(site.root().join("directory")).unwrap();
        let _listener = UnixListener::bind(site.root().join("socket")).unwrap();
        for name in ["link", "socket", "directory", "absent"] {
            let path = site.root().join(name);
            let failure = site
                .start(&job("a").file("disk", &path, JobFileMode::ReadOnly))
                .unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{name}");
            assert!(failure.detail.contains(&path.display().to_string()));
        }
        assert!(!site.record("a").exists());
        assert_eq!(site.calls("systemd-run"), 0);
        let disk = site.root().join("disk");
        site.start(&job("a").file("disk", &disk, JobFileMode::ReadOnly))
            .unwrap();
        let handed = format!("--property=OpenFile=/proc/{}/fd/", std::process::id());
        assert!(site.read("argv").lines().any(|argument| {
            argument.starts_with(&handed) && argument.ends_with(":disk:read-only")
        }));
        assert_eq!(site.handed(), 0);
    }

    #[test]
    fn a_folder_that_is_a_link_a_file_absent_or_open_to_everybody_starts_nothing() {
        let site = Site::new();
        let root = site.root().canonicalize().unwrap();
        fs::create_dir(root.join("open")).unwrap();
        fs::set_permissions(root.join("open"), fs::Permissions::from_mode(0o777)).unwrap();
        symlink(root.join("open"), root.join("link")).unwrap();
        fs::write(root.join("file"), "").unwrap();
        for (name, why) in [
            ("open", "everybody can write there"),
            ("link", "reached through a link"),
            ("absent", "not there"),
            ("file", "not a directory"),
            ("open/../open", "without .."),
        ] {
            let failure = site.start(&job("a").folder(root.join(name))).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{name}");
            assert!(failure.detail.contains(why), "{name}: {}", failure.detail);
        }
        assert!(!site.record("a").exists());
        assert_eq!(site.calls("systemd-run"), 0);
    }

    #[test]
    fn the_hosts_of_a_job_are_a_file_of_its_record_that_everybody_reads_and_go_with_it() {
        let mut site = Site::new();
        let near = std::net::IpAddr::from([192, 0, 2, 1]);
        let named = |id: &str| {
            job(id)
                .network(JobNetwork::Only(vec![near]))
                .hosts(vec![("s3.example.org".to_owned(), near)])
        };
        site.start(&named("a")).unwrap();
        let hosts = site.record("a").join("hosts");
        assert_eq!(
            fs::read_to_string(&hosts).unwrap(),
            "127.0.0.1 localhost\n::1 localhost\n192.0.2.1 s3.example.org\n"
        );
        let mode = fs::metadata(&hosts).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        let bound = format!(
            "--property=BindReadOnlyPaths={}:/etc/hosts\n",
            hosts.display()
        );
        assert!(site.read("argv").contains(&bound), "{}", site.read("argv"));
        site.end("a", "success exited 0\n");
        site.with("vm", |jobs| jobs.forget("a")).unwrap();
        assert!(!site.record("a").exists());
        site.write("run", "echo 'refused' >&2\nexit 1\n");
        assert_eq!(site.start(&named("a")).unwrap_err().detail, "refused");
        assert!(!site.record("a").exists());
        site.context.policy =
            Policy::parse("policy:\n  tools: { jobs: '/a:b' }\n  products:\n    vm: {}\n").unwrap();
        assert_eq!(site.start(&named("a")).unwrap_err().key, ERROR_POLICY);
    }

    #[test]
    fn a_tool_runs_from_the_version_current_at_its_start_and_an_update_does_not_make_it_another_job()
     {
        let mut site = Site::new();
        let opt = site.root().join("opt");
        site.context.jobs.tools_from(&opt);
        let tool = |id: &str| AgentJob::tool(id, "vm.carry", job(id).limits).args(["send"]);
        let failure = site.start(&tool("a")).unwrap_err();
        assert_eq!(failure.key, ERROR_UNAVAILABLE);
        assert!(!site.record("a").exists());
        fs::create_dir_all(opt.join("bin")).unwrap();
        let link = opt.join("bin/current");
        let current = |version: &str| {
            let _ = fs::remove_file(&link);
            let binary = opt.join("versions").join(version).join("keel");
            symlink(&binary, &link).unwrap();
            format!("--\n{}\nagent-tool\nvm.carry\nsend\n", binary.display())
        };
        let first = current("0.9.0");
        site.start(&tool("a")).unwrap();
        assert!(site.read("argv").ends_with(&first), "{}", site.read("argv"));
        let second = current("0.9.1");
        assert_eq!(site.start(&tool("a")).unwrap().phase, JobPhase::Running);
        assert_eq!(site.calls("systemd-run"), 1);
        site.start(&tool("b")).unwrap();
        assert!(
            site.read("argv").ends_with(&second),
            "{}",
            site.read("argv")
        );
    }

    #[derive(Clone, Default)]
    struct Journal(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Journal {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            held(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Journal {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn a_credential_is_a_private_file_only_while_the_job_starts_and_its_value_is_told_to_nobody() {
        let site = Site::new();
        let journal = Journal::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(journal.clone())
            .finish();
        let secret = job("a").args(["--quiet"]).credential("token", "hunter2");
        let told = tracing::subscriber::with_default(subscriber, || {
            site.start(&secret).unwrap();
            assert_eq!(
                site.read("seen"),
                format!(
                    "-rw------- hunter2 {}/credentials/keel-job-vm-a/token\n",
                    site.root().display()
                )
            );
            assert_eq!(site.credentials(), 0);
            site.end("a", "success exited 0\n");
            site.with("vm", |jobs| jobs.forget("a")).unwrap();
            site.write("run", "rm -r ROOT/credentials/*/token\nmkdir ROOT/credentials/keel-job-vm-a/token\nexit 1\n");
            site.start(&secret).unwrap_err().detail
        });
        let logged = String::from_utf8(held(&journal.0).clone()).unwrap();
        assert!(
            logged.contains("could not delete the credentials"),
            "{logged}"
        );
        for text in [
            told,
            logged,
            site.read("argv"),
            site.read("calls"),
            format!("{secret:?}"),
        ] {
            assert!(!text.contains("hunter2"), "{text}");
        }
    }

    #[test]
    fn a_new_agent_deletes_the_credentials_a_killed_one_left_and_nothing_else() {
        let site = Site::new();
        let root = site.root().join("credentials");
        let left = root.join("keel-job-vm-a");
        private(&left);
        fs::write(left.join("token"), "hunter2").unwrap();
        fs::create_dir(root.join("other")).unwrap();
        fs::write(root.join("other/token"), "x").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let agent = Agent::new(Site::policy(site.root(), 30), 0, PathBuf::new());
        let _bound = runtime
            .block_on(agent.bind(&site.root().join("agent.sock")))
            .unwrap();
        assert!(!left.exists());
        assert!(root.join("other/token").exists());
        symlink(root.join("other"), root.join("keel-job-vm-b")).unwrap();
        let failure = site.context.empty_credentials().unwrap_err();
        assert_eq!(failure.key, ERROR_IO);
        assert!(root.join("other/token").exists());
    }

    #[test]
    fn a_cancelled_job_ends_cancelled_and_cancelling_a_finished_one_changes_nothing() {
        let site = Site::new();
        let cancel = |id: &str| site.with("vm", |jobs| jobs.cancel(id));
        site.start(&job("a")).unwrap();
        assert_eq!(cancel("a").unwrap().phase, JobPhase::Running);
        assert!(
            site.read("calls")
                .contains("systemctl stop --no-block keel-job-vm-a.service")
        );
        site.end("a", "success killed TERM\n");
        assert_eq!(site.state("a").phase, JobPhase::Cancelled);
        assert_eq!(cancel("a").unwrap().phase, JobPhase::Cancelled);

        site.start(&job("b")).unwrap();
        site.end("b", "success exited 0\n");
        assert_eq!(cancel("b").unwrap().phase, JobPhase::Succeeded);
        assert!(!site.record("b").join("cancelled").exists());

        site.start(&job("c")).unwrap();
        site.write(
            "stop",
            "rm \"ROOT/units/$unit\"\necho 'success exited 0' > ROOT/state/jobs/vm/c/ended\necho 'not loaded' >&2\nexit 5\n",
        );
        assert_eq!(cancel("c").unwrap().phase, JobPhase::Succeeded);
        assert!(!site.record("c").join("cancelled").exists());

        site.start(&job("d")).unwrap();
        site.write("stop", "echo 'refused' >&2\nexit 1\n");
        assert_eq!(cancel("d").unwrap_err().detail, "refused");
        assert!(!site.record("d").join("cancelled").exists());
    }

    #[test]
    fn a_record_is_forgotten_once_the_job_ended_and_swept_a_week_later() {
        let site = Site::new();
        let forget = |id: &str| site.with("vm", |jobs| jobs.forget(id));
        site.start(&job("a")).unwrap();
        assert_eq!(forget("a").unwrap_err().key, ERROR_BUSY);
        site.end("a", "success exited 0\n");
        forget("a").unwrap();
        assert!(!site.record("a").exists());
        assert_eq!(forget("a").unwrap_err().key, ERROR_NOT_FOUND);

        for number in 0..SWEEP_LIMIT + 1 {
            let id = format!("old-{number}");
            site.start(&job(&id)).unwrap();
            site.end(&id, "success exited 0\n");
        }
        for number in 0..SWEEP_LIMIT + 1 {
            site.age(&format!("old-{number}"), 8);
        }
        site.start(&job("recent")).unwrap();
        assert_eq!(site.records(), 2);
        site.end("recent", "success exited 0\n");
        site.age("recent", 6);
        site.start(&job("next")).unwrap();
        assert_eq!(site.records(), 2);
        fs::write(site.record("recent").join("stray"), "").unwrap();
        site.age("recent", 8);
        site.start(&job("last")).unwrap();
        assert!(site.record("recent").join("stray").exists());
    }

    #[test]
    fn the_key_of_the_agent_shares_its_directory_with_the_jobs_whichever_comes_first() {
        let message = Message {
            product: "vm",
            class: "disk",
            purpose: "keel archive v1",
            bytes: b"digest",
        };
        for key_first in [true, false] {
            let site = Site::new();
            let dir = site.context.policy.tools().agent_dir.as_path();
            assert!(!dir.exists());
            let sign = || attest::authenticate(dir, &message).unwrap();
            let signed = key_first.then(sign);
            site.start(&job("old")).unwrap();
            let tag = signed.unwrap_or_else(sign);
            let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{key_first}");

            let key = fs::read(dir.join("archive.key")).unwrap();
            site.end("old", "success exited 0\n");
            site.age("old", 8);
            site.start(&job("new")).unwrap();
            assert!(!site.record("old").exists(), "{key_first}");
            assert_eq!(fs::read(dir.join("archive.key")).unwrap(), key);
            assert!(attest::is_authentic(dir, &message, &tag).unwrap());

            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
            site.start(&job("later")).unwrap();
            let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{key_first}");
        }
    }

    #[test]
    fn a_lost_record_is_swept_two_weeks_after_its_start_and_a_half_made_one_once_nobody_holds_it() {
        let site = Site::new();
        site.lose("lost", 15);
        site.lose("lately", 13);
        for id in ["half", "making"] {
            private(&site.record(id));
        }
        let making = site.context.jobs.lock("vm", "making");
        let entered = held(&making);
        site.start(&job("a")).unwrap();
        assert!(!site.record("lost").exists());
        assert!(site.record("lately").exists());
        assert!(!site.record("half").exists());
        assert!(site.record("making").exists());
        drop(entered);
        site.start(&job("b")).unwrap();
        assert!(!site.record("making").exists());
    }

    #[test]
    fn a_removal_cut_short_leaves_no_job_rather_than_a_lost_one() {
        let site = Site::new();
        site.start(&job("a")).unwrap();
        site.end("a", "success exited 0\n");
        let report = site.record("a").join("report");
        fs::remove_file(&report).unwrap();
        fs::create_dir(&report).unwrap();
        let forget = || site.with("vm", |jobs| jobs.forget("a"));
        assert_eq!(forget().unwrap_err().key, ERROR_IO);
        let state = site.with("vm", |jobs| jobs.state("a")).unwrap_err();
        assert_eq!(state.key, ERROR_NOT_FOUND);
        assert!(site.record("a").join("ended").exists());
        fs::remove_dir(&report).unwrap();
        forget().unwrap();
        assert!(!site.record("a").exists());
    }

    #[test]
    fn a_product_has_at_most_64_unfinished_jobs_and_a_lost_one_is_not_counted() {
        let site = Site::new();
        for number in 0..UNFINISHED_LIMIT {
            site.start(&job(&format!("j-{number}"))).unwrap();
        }
        assert_eq!(site.calls("systemctl list-units"), 0);
        let refused = || {
            let failure = site.start(&job("one-more")).unwrap_err();
            assert_eq!(failure.key, ERROR_BUSY);
            assert!(!site.record("one-more").exists());
        };
        refused();
        assert!(site.read("calls").ends_with(
            "systemctl list-units --all --plain --no-legend --no-pager keel-job-vm-*.service\n"
        ));
        assert_eq!(site.calls("systemctl list-units"), 1);
        fs::remove_file(site.unit("j-0")).unwrap();
        let starting = site.context.jobs.lock("vm", "j-0");
        let entered = held(&starting);
        refused();
        drop(entered);
        site.start(&job("one-more")).unwrap();
    }

    #[test]
    fn a_product_reaches_no_job_of_another_and_a_name_that_is_no_id_reaches_nothing() {
        let site = Site::new();
        site.start(&job("a")).unwrap();
        for act in [
            |jobs: &Jobs<'_>| jobs.state("a").map(drop),
            |jobs: &Jobs<'_>| jobs.log("a", 10).map(drop),
            |jobs: &Jobs<'_>| jobs.cancel("a").map(drop),
            |jobs: &Jobs<'_>| jobs.forget("a"),
        ] {
            assert_eq!(site.with("demo", act).unwrap_err().key, ERROR_NOT_FOUND);
        }
        for id in ["", "../vm/a", "A"] {
            let failure = site.with("demo", |jobs| jobs.forget(id)).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{id}");
        }
        let failure = site.with("odd-name", |jobs| jobs.state("a")).unwrap_err();
        assert_eq!(failure.key, ERROR_POLICY);
        assert_eq!(site.state("a").phase, JobPhase::Running);
        let mut context = Site::context(site.root(), 30);
        for jobs in [
            "/a b", "/a\"", "/it's", "/a\\b", "/%n", "/$a", "/a\u{7}", "a",
        ] {
            context.policy = Policy::parse(&format!(
                "policy:\n  tools: {{ jobs: {} }}\n  products:\n    vm: {{}}\n",
                serde_json::json!(jobs)
            ))
            .unwrap();
            let call = context.call("vm").unwrap();
            let failure = Jobs::of(&call).start(&job("b")).unwrap_err();
            assert_eq!(failure.key, ERROR_POLICY, "{jobs}");
        }
    }

    #[test]
    fn a_log_is_read_since_the_start_and_cut_to_200_lines_and_64_kib() {
        let site = Site::new();
        let started = site.start(&job("a")).unwrap().started_at.timestamp();
        fs::write(
            site.root().join("journal"),
            [&b"\xff last\n"[..], &vec![b'x'; LOG_LIMIT], b"\n"].concat(),
        )
        .unwrap();
        let log = site.with("vm", |jobs| jobs.log("a", 5000)).unwrap();
        assert!(log.len() <= LOG_LIMIT && log.ends_with("x\n\u{fffd} last\n"));
        assert!(site.read("calls").ends_with(&format!(
            "journalctl --quiet --unit=keel-job-vm-a.service --since=@{started} --lines=200 --reverse --output=cat --no-pager\n"
        )));
    }

    #[test]
    fn the_journal_of_a_job_is_kept_in_its_record_and_a_job_without_one_leaves_the_record_of_old() {
        let site = Site::new();
        site.write("journal", "a step\n");
        site.start(&job("a").journal("keel-tasks")).unwrap();
        site.start(&job("b")).unwrap();
        for (id, command) in [
            ("a", " --no-pager --namespace=keel-tasks\n"),
            ("b", " --no-pager\n"),
        ] {
            site.with("vm", |jobs| jobs.log(id, 10)).unwrap();
            let calls = site.read("calls");
            assert!(calls.ends_with(command), "{id}: {calls}");
        }
        let record = fs::read(site.record("b").join("job.json")).unwrap();
        let record: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&record).unwrap();
        let fields: Vec<&str> = record.keys().map(String::as_str).collect();
        assert_eq!(fields, ["digest", "started_at", "unit", "version"]);
    }

    #[test]
    fn a_host_without_systemd_or_one_of_its_programs_starts_no_job() {
        let site = Site::new();
        fs::remove_file(site.root().join("systemd-run")).unwrap();
        let failure = site.start(&job("a")).unwrap_err();
        assert_eq!(failure.key, ERROR_UNAVAILABLE);
        assert!(!site.record("a").exists());
        fs::remove_dir(site.root().join("booted")).unwrap();
        let failure = site.start(&job("a")).unwrap_err();
        assert_eq!(failure.key, ERROR_UNAVAILABLE);
        assert!(!site.root().join("state/jobs/vm/a").exists());
        assert_eq!(site.calls("systemd-run"), 0);
    }

    #[test]
    fn a_link_in_place_of_a_directory_of_the_agent_is_refused() {
        for level in [
            "state",
            "state/jobs",
            "state/jobs/vm",
            "state/jobs/vm/a",
            "credentials",
        ] {
            let site = Site::new();
            let elsewhere = site.root().join("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            let link = site.root().join(level);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(&elsewhere, &link).unwrap();
            let failure = site
                .start(&job("a").credential("token", "hunter2"))
                .unwrap_err();
            assert_eq!(failure.key, ERROR_IO, "{level}");
            assert_eq!(site.calls("systemd-run"), 0, "{level}");
            assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "{level}");
        }
        let site = Site::new();
        fs::create_dir(site.root().join("state")).unwrap();
        fs::set_permissions(site.root().join("state"), fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(site.start(&job("a")).unwrap_err().key, ERROR_IO);
    }
}
