use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Duration;

use keel_host_agent::{Access, Agent, Failure, Operation, OperationCall, Policy, Template};
use keel_sdk::registrar::Contributions;
use keel_sdk::{
    AgentAccess, AgentJob, AgentJobs, AgentOp, AgentOpError, AgentScope, ConfigTemplate, JobState,
};
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::harness::Error;

pub(crate) const SECTION: &str = "host";
const POLICY_FILE: &str = "agent.yaml";
const SOCKET_FILE: &str = "agent.sock";
const TEMPLATES_DIR: &str = "templates";

pub(crate) struct Prepared {
    dir: TempDir,
    policy: Policy,
    uid: u32,
}

pub(crate) struct InProcessAgent {
    dir: TempDir,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Prepared {
    pub(crate) fn new(policy: &str) -> Result<Self, Error> {
        let dir = tempfile::tempdir().map_err(Error::AgentDirectory)?;
        let path = dir.path().join(POLICY_FILE);
        fs::write(&path, policy).map_err(Error::AgentDirectory)?;
        let policy = Policy::load(&path)?;
        let uid = fs::metadata(dir.path())
            .map_err(Error::AgentDirectory)?
            .uid();
        Ok(Self { dir, policy, uid })
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.dir.path().join(SOCKET_FILE)
    }

    pub(crate) async fn start(
        self,
        contributions: &Contributions,
    ) -> Result<InProcessAgent, Error> {
        let socket = self.socket();
        let operations = contributions
            .of::<AgentOp>()
            .cloned()
            .map(operation)
            .collect();
        let templates = contributions.of::<ConfigTemplate>().map(template).collect();
        let bound = Agent::new(self.policy, self.uid, self.dir.path().join(TEMPLATES_DIR))
            .extend(operations, templates)?
            .bind(&socket)
            .await?;
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(bound.serve(async move {
            stopped.await.ok();
        }));
        Ok(InProcessAgent {
            dir: self.dir,
            stop,
            task,
        })
    }
}

impl InProcessAgent {
    pub(crate) fn socket(&self) -> PathBuf {
        self.dir.path().join(SOCKET_FILE)
    }

    pub(crate) async fn stop(self) {
        let InProcessAgent { dir, stop, task } = self;
        if stop.send(()).is_err() {
            tracing::warn!("the in-process agent had stopped before the harness");
        }
        if let Err(error) = task.await {
            tracing::warn!(error = %error, "the in-process agent did not stop cleanly");
        }
        drop(dir);
    }
}

struct Scope<'a, 'b>(&'a OperationCall<'b>);

impl AgentScope for Scope<'_, '_> {
    fn product(&self) -> &str {
        self.0.product()
    }

    fn policy(&self) -> &Value {
        self.0.policy()
    }

    fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
        self.0.resolve(root, name).map_err(failed)
    }

    fn caller_uid(&self) -> u32 {
        self.0.caller_uid()
    }

    fn timeout(&self, tool: &str) -> Duration {
        self.0.timeout(tool)
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self
    }
}

impl AgentJobs for Scope<'_, '_> {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        self.0.jobs().start(job).map_err(failed)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().state(id).map_err(failed)
    }

    fn log(&self, id: &str, lines: usize) -> Result<String, AgentOpError> {
        self.0.jobs().log(id, lines).map_err(failed)
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.jobs().cancel(id).map_err(failed)
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        self.0.jobs().forget(id).map_err(failed)
    }
}

fn failed(failure: Failure) -> AgentOpError {
    AgentOpError::new(failure.key(), failure.detail())
}

fn operation(op: AgentOp) -> Operation {
    let name = op.name().to_owned();
    let class = op.class().to_owned();
    let limit = op.answer_limit();
    let named = op.clone();
    let operation = if op.is_stream() {
        Operation::stream(&name, &class, move |call, args| {
            op.open(&Scope(call), args)
                .map(|(data, stream)| (data, OwnedFd::from(stream)))
                .map_err(|error| Failure::new(error.key(), error.detail()))
        })
    } else {
        Operation::new(&name, &class, move |call, args| {
            op.run(&Scope(call), args)
                .map_err(|error| Failure::new(error.key(), error.detail()))
        })
    };
    let operation = operation.access(move |args| match named.access(args) {
        Ok(AgentAccess::Read) => Ok(Access::Read),
        Ok(AgentAccess::Host) => Ok(Access::Host),
        Ok(AgentAccess::Object(key)) => Ok(Access::Object(key)),
        Err(error) => Err(Failure::new(error.key(), error.detail())),
    });
    match limit {
        Some(limit) => operation.answers_within(limit),
        None => operation,
    }
}

fn template(template: &ConfigTemplate) -> Template {
    Template::new(template.id(), template.text(), template.check())
}
