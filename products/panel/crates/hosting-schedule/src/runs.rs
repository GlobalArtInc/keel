use std::fs;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

use crate::book::{Asked, Book, Dropped, Run, Stop, job_of};
use crate::folder::failed;
use crate::limits::Limits;
use crate::ops::{
    ERROR_ARGS, ERROR_BUSY, ERROR_CONFLICT, ERROR_NOT_FOUND, ERROR_POLICY, ERROR_RUNNING, Server,
};
use crate::results::{Ended, Outcome};
use crate::store::Kept;
use crate::tasks::{Kind, Task};

const SHELL: &str = "/bin/sh";
const JOURNAL: &str = "keel-tasks";
const COMMAND: &str = "command";
const ADDRESS: &str = "address";
const RUN_COMMAND: &str = r#"exec /bin/sh "$CREDENTIALS_DIRECTORY/command""#;
const OPEN_ADDRESS: &str = r#"exec /usr/bin/curl --disable --globoff --silent --show-error --fail-with-body --location --max-redirs 5 --proto =http,https --proto-redir =http,https --config "$CREDENTIALS_DIRECTORY/address""#;
const BOOT: &str = "proc/sys/kernel/random/boot_id";
const MIB: u64 = 1024 * 1024;
const OUTPUT_LINES: usize = 200;
const OUTPUT_MAX: usize = 16 * 1024;
const START: &str = "start";
const ACCOUNT: &str = "account";
const LIMITS: &str = "limits";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Claim {
    pub(crate) account: String,
    pub(crate) task: Id,
    pub(crate) planned_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Named {
    pub(crate) account: String,
    pub(crate) task: Id,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Going {
    account: String,
    pub(crate) task: Id,
    run: Id,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Begun {
    pub(crate) run: Option<Id>,
}

struct Unfit {
    reason: &'static str,
    detail: String,
}

pub(crate) struct Verdict {
    pub(crate) outcome: Outcome,
    reason: Option<String>,
    exit_code: Option<i32>,
    signal: Option<String>,
}

impl Server {
    pub(crate) fn run(&self, scope: &dyn AgentScope, named: &Named) -> Result<Begun, AgentOpError> {
        let limits = Limits::of(scope.policy())?;
        let account = self.alone(&named.account)?;
        let _alone = account.held();
        let (kept, now) = (self.store().read(&named.account)?, self.now());
        let list = kept.as_ref().map(|kept| &kept.list);
        let task = list.and_then(|list| list.task(named.task));
        let (Some(list), Some(task)) = (list, task) else {
            return Err(unknown("there is no such task"));
        };
        if list.is_closed() {
            return Err(AgentOpError::new(
                ERROR_POLICY,
                "the tasks of the account are suspended",
            ));
        }
        task.fits(&limits, now)
            .map_err(|why| AgentOpError::new(ERROR_ARGS, why))?;
        let mut book = self.store().book(&named.account)?;
        let dropped = book.follow(Some(list), now);
        let entry = book
            .entry_mut(named.task)
            .ok_or_else(|| unknown("there is no such task"))?;
        if entry.run.is_some() || entry.asked.is_some() {
            return Err(AgentOpError::new(
                ERROR_RUNNING,
                "the task runs or waits for its turn already",
            ));
        }
        let run = Id::generate();
        entry.asked = Some(Asked { run, at: now });
        self.store().keep(&named.account, &book)?;
        self.tell_dropped(&named.account, &dropped, now)?;
        Ok(Begun { run: Some(run) })
    }

    pub(crate) fn stop(
        &self,
        scope: &dyn AgentScope,
        going: &Going,
    ) -> Result<Begun, AgentOpError> {
        let account = self.alone(&going.account)?;
        let _alone = account.held();
        let mut book = self.store().book(&going.account)?;
        let entry = book
            .entry_mut(going.task)
            .ok_or_else(|| unknown("there is no such run"))?;
        if let Some(asked) = entry.asked.take_if(|asked| asked.run == going.run) {
            self.store().keep(&going.account, &book)?;
            let mut ended = Ended::skipped(&going.account, going.task, asked.at, self.now());
            (ended.run, ended.manual) = (asked.run, true);
            ended.outcome = Outcome::Stopped;
            self.results().add(&ended)?;
            return Ok(Begun { run: None });
        }
        let run = entry.run.as_mut().filter(|run| run.id == going.run);
        let run = run.ok_or_else(|| unknown("there is no such run"))?;
        run.stop.get_or_insert(Stop::Asked);
        let job = run.job();
        self.store().keep(&going.account, &book)?;
        cancel(scope, &job);
        Ok(Begun {
            run: Some(going.run),
        })
    }

    pub(crate) fn start(
        &self,
        scope: &dyn AgentScope,
        claim: &Claim,
    ) -> Result<Begun, AgentOpError> {
        by_the_agent(scope)?;
        let limits = Limits::of(scope.policy())?;
        let name = claim.account.as_str();
        let account = self.alone(name)?;
        let _alone = account.held();
        let mut book = self.store().book(name)?;
        let (kept, now) = (self.store().read(name)?, self.now());
        let open = kept.as_ref().filter(|kept| !kept.list.is_closed());
        let task = open.and_then(|kept| kept.list.task(claim.task));
        let (Some(kept), Some(task), Some(entry)) = (open, task, book.entry_mut(claim.task)) else {
            return Err(not_due());
        };
        let asked = entry.asked.filter(|asked| asked.at == claim.planned_at);
        let is_due = task.enabled
            && entry.by.is_some()
            && claim.planned_at > entry.handled_at
            && claim.planned_at <= now;
        if entry.run.is_some() || !(asked.is_some() || is_due) {
            return Err(not_due());
        }
        let unfit = unfit(scope, name, kept, task, &limits, now)?;
        if unfit.is_none() {
            let systemd = self.systemd();
            systemd.prepared(&limits, &self.shared.is_prepared)?;
        }
        let boot = self.boot()?;
        let before = book.clone();
        let run = Run {
            id: asked.map_or_else(Id::generate, |asked| asked.run),
            planned_at: claim.planned_at,
            started_at: now,
            manual: asked.is_some(),
            overlapped: 0,
            boot,
            stop: None,
            refused: false,
        };
        let entry = book.entry_mut(claim.task).ok_or_else(not_due)?;
        match asked {
            Some(_) => entry.asked = None,
            None => entry.handled_at = claim.planned_at,
        }
        if let Some(Unfit { reason, detail }) = unfit {
            self.store().keep(name, &book)?;
            tracing::warn!(account = name, task = %claim.task, reason, detail, "a task was not started");
            let mut ended = Ended::skipped(name, claim.task, claim.planned_at, now);
            (ended.run, ended.manual) = (run.id, run.manual);
            (ended.outcome, ended.reason) = (Outcome::Failed, Some(reason.to_owned()));
            self.results().add(&ended)?;
            return Ok(Begun { run: None });
        }
        let (id, job) = (run.id, job(name, task, &limits, run.id)?);
        entry.run = Some(run);
        self.store().keep(name, &book)?;
        let Err(failure) = scope.jobs().start(&job) else {
            return Ok(Begun { run: Some(id) });
        };
        let left = known(scope.jobs().state(&job.id));
        if failure.key() == ERROR_BUSY && matches!(left, Ok(None)) {
            self.store().keep(name, &before)?;
            return Err(failure);
        }
        tracing::warn!(account = name, task = %claim.task, run = %id, key = failure.key(), detail = failure.detail(), "a run of a task did not start and is not repeated");
        if let Some(run) = book
            .entry_mut(claim.task)
            .and_then(|entry| entry.run.as_mut())
        {
            run.refused = true;
        }
        self.store().keep(name, &book)?;
        if !matches!(left, Ok(None)) {
            cancel(scope, &job.id);
        }
        Ok(Begun { run: Some(id) })
    }

    pub(crate) fn settle(
        &self,
        scope: &dyn AgentScope,
        named: &Named,
    ) -> Result<Begun, AgentOpError> {
        by_the_agent(scope)?;
        let name = named.account.as_str();
        let account = self.alone(name)?;
        let _alone = account.held();
        let mut book = self.store().book(name)?;
        let entry = book.entry_mut(named.task);
        let run = entry.and_then(|entry| entry.run.take());
        let run = run.ok_or_else(|| unknown("there is no such run"))?;
        let job = run.job();
        let state = known(scope.jobs().state(&job))?;
        if state
            .as_ref()
            .is_some_and(|state| state.phase == JobPhase::Running)
        {
            return Err(AgentOpError::new(ERROR_BUSY, "the run is not over"));
        }
        let (output, output_cut) = match &state {
            Some(_) => output(scope, &job),
            None => (None, false),
        };
        let verdict = Verdict::of(&run, state.as_ref(), run.boot == self.boot()?);
        let ended_at = state.and_then(|state| state.ended_at);
        self.results().add(&Ended {
            run: run.id,
            task: named.task,
            account: name.to_owned(),
            outcome: verdict.outcome,
            reason: verdict.reason,
            exit_code: verdict.exit_code,
            signal: verdict.signal,
            planned_at: run.planned_at,
            started_at: Some(run.started_at),
            finished_at: ended_at.unwrap_or_else(|| self.now()),
            manual: run.manual,
            times: 1,
            overlapped: run.overlapped,
            output,
            output_cut,
        })?;
        self.store().keep(name, &book)?;
        if let Err(error) = forget(scope, &job) {
            tracing::warn!(
                job,
                key = error.key(),
                detail = error.detail(),
                "the record of a run of a task stays until it is old"
            );
        }
        Ok(Begun { run: None })
    }

    pub(crate) fn tell_dropped(
        &self,
        account: &str,
        dropped: &[Dropped],
        now: DateTime<Utc>,
    ) -> Result<(), AgentOpError> {
        for Dropped { task, asked, stop } in dropped {
            let mut ended = Ended::skipped(account, *task, asked.at, now);
            (ended.run, ended.manual) = (asked.run, true);
            ended.reason = why(*stop);
            self.results().add(&ended)?;
        }
        Ok(())
    }

    fn boot(&self) -> Result<String, AgentOpError> {
        let path = self.base.join(BOOT);
        let boot = fs::read_to_string(&path).map_err(|error| failed(&path, &error))?;
        Ok(boot.trim().to_owned())
    }
}

impl Ended {
    pub(crate) fn skipped(
        account: &str,
        task: Id,
        planned_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            run: Id::generate(),
            task,
            account: account.to_owned(),
            outcome: Outcome::Skipped,
            reason: None,
            exit_code: None,
            signal: None,
            planned_at,
            started_at: None,
            finished_at: now,
            manual: false,
            times: 1,
            overlapped: 0,
            output: None,
            output_cut: false,
        }
    }
}

impl Verdict {
    fn new(outcome: Outcome, reason: Option<String>) -> Self {
        Self {
            outcome,
            reason,
            exit_code: None,
            signal: None,
        }
    }

    pub(crate) fn of(run: &Run, state: Option<&JobState>, is_same_boot: bool) -> Self {
        if run.refused {
            return Self::new(Outcome::Failed, Some(START.to_owned()));
        }
        let stopped = run.stop.map(|stop| Self::new(Outcome::Stopped, why(stop)));
        let interrupted = Self::new(Outcome::Interrupted, None);
        let Some(state) = state else {
            return stopped.unwrap_or(interrupted);
        };
        match (state.phase, state.reason.as_deref()) {
            (JobPhase::Succeeded, _) => Self::new(Outcome::Done, None),
            (JobPhase::Cancelled, _) => {
                stopped.unwrap_or_else(|| Self::new(Outcome::Stopped, None))
            }
            (JobPhase::Failed, Some("memory")) => Self::new(Outcome::Memory, None),
            (JobPhase::Failed, Some("run_time")) => Self::new(Outcome::Time, None),
            (JobPhase::Failed, Some(reason)) => {
                let signal = reason.strip_prefix("signal ");
                match (signal, stopped) {
                    (Some(_), Some(stopped)) => stopped,
                    (Some(_), None) if !is_same_boot => interrupted,
                    _ => {
                        let exit = reason
                            .strip_prefix("exit ")
                            .and_then(|code| code.parse().ok());
                        let is_told = signal.is_some() || exit.is_some();
                        Self {
                            outcome: Outcome::Failed,
                            reason: (!is_told).then(|| reason.to_owned()),
                            exit_code: exit,
                            signal: signal.map(str::to_owned),
                        }
                    }
                }
            }
            _ => stopped.unwrap_or(interrupted),
        }
    }
}

fn unfit(
    scope: &dyn AgentScope,
    name: &str,
    kept: &Kept,
    task: &Task,
    limits: &Limits,
    now: DateTime<Utc>,
) -> Result<Option<Unfit>, AgentOpError> {
    let of_the_account = |detail: &str| {
        Some(Unfit {
            reason: ACCOUNT,
            detail: detail.to_owned(),
        })
    };
    match scope.account(name) {
        Ok(account)
            if account.uid() != Some(kept.uid) || account.home() != Some(kept.home.as_path()) =>
        {
            Ok(of_the_account(
                "the account has another uid or another home than its tasks were written for",
            ))
        }
        Ok(_) => Ok(task.fits(limits, now).err().map(|detail| Unfit {
            reason: LIMITS,
            detail,
        })),
        Err(error) if [ERROR_NOT_FOUND, ERROR_POLICY].contains(&error.key()) => {
            Ok(of_the_account(error.detail()))
        }
        Err(error) => Err(error),
    }
}

fn job(name: &str, task: &Task, limits: &Limits, run: Id) -> Result<AgentJob, AgentOpError> {
    let memory = task.memory_mb.unwrap_or(limits.memory_mb) * MIB;
    let tasks = u32::try_from(limits.tasks)
        .map_err(|_| AgentOpError::new(ERROR_POLICY, "tasks of the class schedule is too high"))?;
    let limits = JobLimits::new(memory, Duration::from_secs(task.run_seconds)).tasks(tasks);
    let (script, credential, text) = match task.kind {
        Kind::Command => (RUN_COMMAND, COMMAND, task.command.expose().to_owned()),
        Kind::Address => {
            let config = format!("url = \"{}\"\n", task.command.expose());
            (OPEN_ADDRESS, ADDRESS, config)
        }
    };
    Ok(AgentJob::new(job_of(run), SHELL, limits)
        .args(["-c", script])
        .user(JobUser::Account {
            name: name.to_owned(),
        })
        .network(JobNetwork::Full)
        .credential(credential, text)
        .journal(JOURNAL))
}

fn output(scope: &dyn AgentScope, job: &str) -> (Option<String>, bool) {
    match scope.jobs().log(job, OUTPUT_LINES) {
        Ok(text) => {
            let (output, is_cut) = shown(&text);
            (Some(output), is_cut)
        }
        Err(error) => {
            tracing::warn!(
                job,
                key = error.key(),
                detail = error.detail(),
                "the output of a run of a task is not known"
            );
            (None, false)
        }
    }
}

fn shown(text: &str) -> (String, bool) {
    let is_told = |sign: char| !sign.is_control() || matches!(sign, '\n' | '\t');
    let clean: String = text
        .chars()
        .map(|sign| {
            if is_told(sign) {
                sign
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect();
    let mut from = clean.len().saturating_sub(OUTPUT_MAX);
    while !clean.is_char_boundary(from) {
        from += 1;
    }
    let is_cut = from > 0 || clean.lines().count() >= OUTPUT_LINES;
    (clean[from..].to_owned(), is_cut)
}

pub(crate) fn known(
    state: Result<JobState, AgentOpError>,
) -> Result<Option<JobState>, AgentOpError> {
    match state {
        Ok(state) => Ok(Some(state)),
        Err(error) if error.key() == ERROR_NOT_FOUND => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn cancel(scope: &dyn AgentScope, job: &str) {
    match scope.jobs().cancel(job) {
        Ok(_) => {}
        Err(error) if error.key() == ERROR_NOT_FOUND => {}
        Err(error) => {
            tracing::warn!(
                job,
                key = error.key(),
                detail = error.detail(),
                "a run of a task is not stopped yet, the next round tries again"
            );
        }
    }
}

pub(crate) fn forget(scope: &dyn AgentScope, job: &str) -> Result<(), AgentOpError> {
    match scope.jobs().forget(job) {
        Err(error) if error.key() != ERROR_NOT_FOUND => Err(error),
        _ => Ok(()),
    }
}

pub(crate) fn jobs_of(book: &Book) -> Vec<String> {
    book.runs().map(Run::job).collect()
}

fn why(stop: Stop) -> Option<String> {
    match stop {
        Stop::Asked => None,
        Stop::Suspended => Some("suspended".to_owned()),
        Stop::Removed => Some("removed".to_owned()),
    }
}

fn by_the_agent(scope: &dyn AgentScope) -> Result<(), AgentOpError> {
    if scope.caller() == AgentCaller::Agent {
        return Ok(());
    }
    Err(AgentOpError::new(
        ERROR_POLICY,
        "the agent alone starts the tasks and writes down how they ended",
    ))
}

fn unknown(why: &str) -> AgentOpError {
    AgentOpError::new(ERROR_NOT_FOUND, why)
}

fn not_due() -> AgentOpError {
    AgentOpError::new(ERROR_CONFLICT, "the task is not due any more")
}
