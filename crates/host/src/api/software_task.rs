use std::time::Duration;

use keel_sdk::TaskHandle;
use keel_sdk::prelude::*;
use tokio::time::{Instant, sleep};

use super::{
    Host, SoftwareAction, SoftwareFailure, SoftwareHolder, SoftwarePhase, SoftwareStage,
    SoftwareStep, SoftwareStepPhase,
};
use crate::frame::{ERROR_FRAME, ERROR_TIMEOUT, ERROR_UNREACHABLE, failure};

const POLL: Duration = Duration::from_secs(1);
const SILENCE_PATIENCE: Duration = Duration::from_secs(60);
const LEFT_RUNNING: &str =
    "The task is cancelled, but the change of the software goes on in the host agent";

#[derive(Debug, Default)]
pub struct Patience {
    since: Option<Instant>,
}

impl Patience {
    pub fn covers(error: &KeelError) -> bool {
        [ERROR_UNREACHABLE, ERROR_TIMEOUT].contains(&error.key())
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
        if task.is_cancelled() {
            task.log(LEFT_RUNNING).await?;
            return Err(task.cancelled());
        }
        let progress = match software.progress(job, from).await {
            Ok(progress) => progress,
            Err(error) if Patience::covers(&error) => {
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
                return Err(ended(progress.error));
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

fn ended(error: Option<SoftwareFailure>) -> KeelError {
    match error {
        Some(error) => failure(&error.key, error.detail),
        None => failure(ERROR_FRAME, "the software job failed without an error"),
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

    #[derive(Default)]
    struct Sink {
        cancelled: bool,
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

        fn is_cancelled(&self) -> bool {
            self.cancelled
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
    async fn a_cancelled_task_stops_looking_and_says_the_change_goes_on() {
        let recorder = Recorder::answering(Vec::new());
        let executor: &dyn HostExecutor = &recorder;
        let sink = Arc::new(Sink {
            cancelled: true,
            ..Sink::default()
        });
        let task = TaskHandle::new(sink.clone());
        let cancelled = follow_software(&task, &executor.on(origin()), "00676c0f2a1b2c3d")
            .await
            .unwrap_err();
        assert_eq!(cancelled.key(), "task.error.cancelled");
        assert_eq!(*sink.seen.lock().unwrap(), [LEFT_RUNNING]);
        assert!(recorder.calls().is_empty());
    }
}
