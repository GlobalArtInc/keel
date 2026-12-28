use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::{TaskHandle, TaskStop};
use tokio::time::{Instant, sleep};

use super::{
    Host, Origin, SoftwareAction, SoftwareFailure, SoftwareHolder, SoftwarePhase, SoftwareStage,
    SoftwareStep, SoftwareStepPhase,
};
use crate::frame::{
    ERROR_BUSY, ERROR_EXEC_FAILED, ERROR_TIMEOUT, ERROR_UNREACHABLE, failure_of_job, unread,
};

const POLL: Duration = Duration::from_secs(1);
const SILENCE_PATIENCE: Duration = Duration::from_secs(60);
const LEFT_RUNNING: &str =
    "The task is cancelled, but the change of the software goes on in the host agent";
const LEFT_FOR_LATER: &str =
    "The task is interrupted, but the change of the software goes on in the host agent";

#[derive(Debug, Default)]
pub struct Patience {
    since: Option<Instant>,
}

impl Patience {
    pub fn covers(error: &KeelError) -> bool {
        [ERROR_UNREACHABLE, ERROR_TIMEOUT].contains(&error.key())
    }

    pub(super) fn covers_a_read(error: &KeelError) -> bool {
        Self::covers(error) || error.key() == ERROR_EXEC_FAILED
    }

    pub async fn wait(&mut self, error: KeelError) -> Result<()> {
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= SILENCE_PATIENCE {
            return Err(error);
        }
        sleep(POLL).await;
        Ok(())
    }
}

pub async fn follow_software(task: &TaskHandle, host: &Host<'_>, job: &str) -> Result<()> {
    let software = host.software();
    let mut from = 0;
    let mut holder = None;
    let mut reported = None;
    let mut patience = Patience::default();
    loop {
        if let Some(stop) = task.stop() {
            task.log(match stop {
                TaskStop::Cancelled => LEFT_RUNNING,
                TaskStop::Interrupted => LEFT_FOR_LATER,
            })
            .await?;
            return Err(task.stopped(stop));
        }
        let progress = match software.progress(job, from).await {
            Ok(progress) => progress,
            Err(error) if Patience::covers_a_read(&error) || is_busy_node(host, &error) => {
                patience.wait(error).await?;
                continue;
            }
            Err(error) => return Err(error),
        };
        patience = Patience::default();
        for line in &progress.log.lines {
            task.log(line).await?;
        }
        from = progress.log.next;
        if progress.waiting != holder {
            if let Some(new) = &progress.waiting {
                task.log(&waiting_for(new)).await?;
            }
            holder = progress.waiting;
        }
        let (done, current) = position(&progress.steps);
        if reported != Some((done, current)) {
            let total = progress.steps.len() as u64;
            let message = current.map(|stage| message_of(progress.action, stage));
            task.progress(done, Some(total), message).await?;
            reported = Some((done, current));
        }
        if progress.log.more {
            continue;
        }
        match progress.state {
            SoftwarePhase::Running => sleep(POLL).await,
            SoftwarePhase::Done => return Ok(()),
            SoftwarePhase::Failed | SoftwarePhase::Interrupted => {
                return Err(ended(progress.error, &host.origin));
            }
        }
    }
}

fn position(steps: &[SoftwareStep]) -> (u64, Option<SoftwareStage>) {
    let done = steps
        .iter()
        .filter(|step| step.state == SoftwareStepPhase::Done)
        .count() as u64;
    let current = steps
        .iter()
        .find(|step| {
            matches!(
                step.state,
                SoftwareStepPhase::Running | SoftwareStepPhase::Failed
            )
        })
        .map(|step| step.step);
    (done, current)
}

fn message_of(action: SoftwareAction, stage: SoftwareStage) -> &'static str {
    match stage {
        SoftwareStage::Check => "host.software.step.check",
        SoftwareStage::Packages if action == SoftwareAction::Remove => "host.software.step.remove",
        SoftwareStage::Packages => "host.software.step.packages",
        SoftwareStage::Configure => "host.software.step.configure",
        SoftwareStage::Start => "host.software.step.start",
    }
}

fn waiting_for(holder: &SoftwareHolder) -> String {
    let name = holder.name.as_deref().unwrap_or("another program");
    match holder.pid {
        Some(pid) => format!("Waiting for {name} (process {pid})"),
        None => format!("Waiting for {name}"),
    }
}

fn is_busy_node(host: &Host<'_>, error: &KeelError) -> bool {
    host.origin.node().is_some() && error.key() == ERROR_BUSY
}

fn ended(error: Option<SoftwareFailure>, origin: &Origin) -> KeelError {
    match error {
        Some(SoftwareFailure { key, detail }) => failure_of_job(key, detail, origin),
        None => unread("the software job failed without an error", origin),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use keel_sdk::system::TaskSink;
    use keel_sdk::types::DownloadFile;

    use super::super::HostExecutor;
    use super::super::testing::{Recorder, origin};
    use super::*;
    use crate::frame::{failure, undone};

    struct Busy {
        recorder: Recorder,
        refusals: Mutex<usize>,
    }

    #[async_trait]
    impl HostExecutor for Busy {
        async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
            let refused = {
                let mut left = self.refusals.lock().unwrap();
                let refused = *left > 0;
                *left = left.saturating_sub(1);
                refused
            };
            if refused {
                return Err(undone(failure(ERROR_BUSY, "the package system"), origin));
            }
            self.recorder.execute(origin, op, args).await
        }
    }

    #[derive(Default)]
    struct Sink {
        stop: Option<TaskStop>,
        seen: Mutex<Vec<String>>,
    }

    impl Sink {
        fn note(&self, line: String) {
            self.seen.lock().unwrap().push(line);
        }
    }

    #[async_trait]
    impl TaskSink for Sink {
        fn id(&self) -> Id {
            Id::ROOT_ACCOUNT
        }

        async fn progress(
            &self,
            done: u64,
            total: Option<u64>,
            message: Option<&str>,
        ) -> Result<()> {
            self.note(format!(
                "{done}/{} {}",
                total.unwrap_or_default(),
                message.unwrap_or("-")
            ));
            Ok(())
        }

        async fn log(&self, line: &str) -> Result<()> {
            self.note(line.to_owned());
            Ok(())
        }

        async fn checkpoint(&self, _: Value) -> Result<()> {
            Ok(())
        }

        fn resume_from(&self) -> Option<Value> {
            None
        }

        fn stop(&self) -> Option<TaskStop> {
            self.stop
        }

        fn output_path(&self) -> PathBuf {
            PathBuf::new()
        }

        fn stored(&self, _: DownloadFile) {}
    }

    fn progress(state: &str, check: &str, packages: &str, line: &str, more: bool) -> Value {
        let waiting = (packages == "running").then(|| json!({ "pid": 1234, "name": "apt-get" }));
        let error = (state == "failed")
            .then(|| json!({ "key": "host.error.no_space", "detail": "5 MB are free" }));
        json!({
            "job": "00676c0f2a1b2c3d",
            "action": "install",
            "program": "php",
            "modules": [],
            "state": state,
            "started": 1_790_000_000,
            "elapsed": 4,
            "steps": [{ "step": "check", "state": check }, { "step": "packages", "state": packages }],
            "waiting": waiting,
            "space": null,
            "error": error,
            "log": { "lines": [line], "next": 4, "more": more },
        })
    }

    #[tokio::test]
    async fn a_task_gets_the_log_the_steps_and_the_wait_and_ends_as_the_job_did() {
        let recorder = Recorder::answering(vec![
            progress("running", "running", "pending", "one", true),
            progress("running", "done", "running", "two", false),
            progress("failed", "done", "failed", "three", false),
        ]);
        let executor: &dyn HostExecutor = &recorder;
        let sink = Arc::new(Sink::default());
        let task = TaskHandle::new(sink.clone());
        let failed = follow_software(&task, &executor.on(origin()), "00676c0f2a1b2c3d")
            .await
            .unwrap_err();
        assert_eq!(failed.key(), "host.error.no_space");
        assert_eq!(failed.params()["detail"], "5 MB are free");
        assert_eq!(
            *sink.seen.lock().unwrap(),
            [
                "one",
                "0/2 host.software.step.check",
                "two",
                "Waiting for apt-get (process 1234)",
                "1/2 host.software.step.packages",
                "three",
            ]
        );
    }

    #[tokio::test]
    async fn the_failure_of_a_job_names_its_node_and_is_held_to_the_limits_of_a_refusal() {
        let node = Id::ROOT_ACCOUNT;
        let long = "x".repeat(5000);
        let cases = [
            ("host.error.no_space", "5 MB", "host.error.no_space", None),
            ("host.error.io", long.as_str(), "host.error.io", None),
            ("Not a key", "no", "host.error.frame", Some("unknown")),
        ];
        for (key, detail, told, outcome) in cases {
            let mut failed = progress("failed", "done", "failed", "one", false);
            failed["error"] = json!({ "key": key, "detail": detail });
            let recorder = Recorder::answering(vec![failed.clone(), failed]);
            let executor: &dyn HostExecutor = &recorder;
            let task = TaskHandle::new(Arc::new(Sink::default()));
            let there = executor.node(node).on(origin());
            let error = follow_software(&task, &there, "job").await.unwrap_err();
            assert_eq!(error.key(), told);
            assert_eq!(error.params()["node"], node.to_string());
            let said = error.params().get("outcome").and_then(Value::as_str);
            assert_eq!(said, outcome, "{key}");
            assert!(error.params()["detail"].as_str().unwrap().len() <= 4096);
            let here = follow_software(&task, &executor.on(origin()), "job").await;
            let plain = here.unwrap_err();
            assert_eq!(plain.key(), key);
            assert_eq!(plain.params().len(), 1, "{plain}");
            assert_eq!(plain.params()["detail"], detail);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_that_is_busy_is_asked_again_and_the_agent_of_this_host_is_not() {
        let busy = |refusals: usize| Busy {
            recorder: Recorder::answering(vec![progress("done", "done", "done", "one", false)]),
            refusals: Mutex::new(refusals),
        };
        let task = TaskHandle::new(Arc::new(Sink::default()));
        let executor: &dyn HostExecutor = &busy(3);
        let there = executor.node(Id::ROOT_ACCOUNT).on(origin());
        follow_software(&task, &there, "job").await.unwrap();
        for (executor, on_node, left) in [(busy(3), false, 2), (busy(1000), true, 939)] {
            let host: &dyn HostExecutor = &executor;
            let host = if on_node {
                host.node(Id::ROOT_ACCOUNT).on(origin())
            } else {
                host.on(origin())
            };
            let error = follow_software(&task, &host, "job").await.unwrap_err();
            assert_eq!(error.key(), ERROR_BUSY);
            assert_eq!(*executor.refusals.lock().unwrap(), left);
        }
    }

    #[tokio::test]
    async fn a_removal_says_that_it_removes_the_packages() {
        let mut removal = progress("done", "done", "running", "one", false);
        removal["action"] = json!("remove");
        let recorder = Recorder::answering(vec![removal]);
        let executor: &dyn HostExecutor = &recorder;
        let sink = Arc::new(Sink::default());
        let task = TaskHandle::new(sink.clone());
        follow_software(&task, &executor.on(origin()), "00676c0f2a1b2c3d")
            .await
            .unwrap();
        assert_eq!(
            sink.seen.lock().unwrap().last().map(String::as_str),
            Some("1/2 host.software.step.remove")
        );
    }

    #[tokio::test]
    async fn a_cancelled_or_drained_task_stops_looking_and_says_the_change_goes_on() {
        for (stop, key, line) in [
            (TaskStop::Cancelled, "task.error.cancelled", LEFT_RUNNING),
            (
                TaskStop::Interrupted,
                "task.error.interrupted",
                LEFT_FOR_LATER,
            ),
        ] {
            let recorder = Recorder::answering(Vec::new());
            let executor: &dyn HostExecutor = &recorder;
            let sink = Arc::new(Sink {
                stop: Some(stop),
                ..Sink::default()
            });
            let task = TaskHandle::new(sink.clone());
            let stopped = follow_software(&task, &executor.on(origin()), "00676c0f2a1b2c3d")
                .await
                .unwrap_err();
            assert_eq!(stopped.key(), key);
            assert_eq!(*sink.seen.lock().unwrap(), [line]);
            assert!(recorder.calls().is_empty());
        }
    }
}
