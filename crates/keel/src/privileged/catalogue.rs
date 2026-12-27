use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

use keel_host_agent::{Access, Failure, Operation, OperationCall, Template};
use keel_kernel::loader::BootError;
use keel_sdk::serde_json::Value;
use keel_sdk::{
    AgentAccess, AgentJob, AgentJobs, AgentOp, AgentOpError, AgentScope, ConfigTemplate, JobState,
};

use crate::backup::throwaway_key;
use crate::error::Error;
use crate::runtime::Runtime;

pub(crate) struct Catalogue {
    pub(crate) operations: Vec<Operation>,
    pub(crate) templates: Vec<Template>,
}

impl Runtime {
    pub(crate) fn host_catalogue(&self) -> Result<Catalogue, Error> {
        let key = throwaway_key().map_err(|error| Error::Boot(BootError::Restore(error)))?;
        let frozen = self
            .composition(&self.known_ids())?
            .key(key)
            .resolve()?
            .init()
            .map_err(BootError::from)?
            .freeze()
            .map_err(BootError::from)?;
        let contributions = frozen.registry().contributions();
        Ok(Catalogue {
            operations: contributions
                .of::<AgentOp>()
                .cloned()
                .map(operation)
                .collect(),
            templates: contributions.of::<ConfigTemplate>().map(template).collect(),
        })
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::sync::{Mutex, mpsc};

    use keel_host_agent::{Agent, Policy};
    use keel_sdk::serde_json::{self, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::sync::oneshot;

    use super::*;

    async fn call(socket: &Path, op: &str) -> Value {
        let mut stream = UnixStream::connect(socket).await.unwrap();
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "r",
            "product": "demo",
        });
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        tokio::time::timeout(
            Duration::from_secs(60),
            BufReader::new(stream).read_line(&mut answer),
        )
        .await
        .expect("the agent answers")
        .unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_operation_of_a_product_keeps_its_access_its_limit_and_its_jobs_in_the_agent() {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = dir.path();
        fs::write(
            root.join("agent.yaml"),
            format!(
                "policy:\n  tools: {{ jobs: {root}/jobs, credentials: {root}/credentials }}\n  timeouts: {{ answer_seconds: 600 }}\n  products:\n    demo: {{ classes: {{ probe: {{}} }} }}\n",
                root = root.display()
            ),
        )
        .unwrap();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let change = AgentOp::new::<Value, Value>("probe.change", move |_, args| {
            let _ = released.lock().unwrap().recv();
            Ok(args)
        })
        .answers_within(Duration::from_secs(1));
        let look = AgentOp::read::<Value, String>("probe.look", |scope, _| {
            match scope.jobs().state("absent") {
                Ok(state) => Ok(format!("{state:?}")),
                Err(error) => Ok(error.key().to_owned()),
            }
        });
        let socket = root.join("agent.sock");
        let bound = Agent::new(
            Policy::load(&root.join("agent.yaml")).unwrap(),
            fs::metadata(root).unwrap().uid(),
            root.join("templates"),
        )
        .extend([change, look].map(operation).into(), Vec::new())
        .unwrap()
        .bind(&socket)
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = tokio::spawn(bound.serve(async {
            stopped.await.ok();
        }));

        let late = call(&socket, "probe.change").await;
        assert_eq!(late["error"]["key"], "host.error.timeout", "{late}");
        let read = call(&socket, "probe.look").await;
        assert_eq!(read["data"], "host.error.not_found", "{read}");
        let waiting = call(&socket, "probe.change").await;
        assert_eq!(waiting["error"]["key"], "host.error.busy", "{waiting}");

        drop(release);
        stop.send(()).unwrap();
        agent.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_operation_of_a_product_answers_with_its_own_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("agent.yaml"),
            "policy:\n  products:\n    demo: { classes: { probe: {} } }\n",
        )
        .unwrap();
        let console = AgentOp::stream::<Value, String>("probe.console", |scope, _| {
            let (kernel, _) = std::os::unix::net::UnixStream::pair()
                .map_err(|error| AgentOpError::new("host.error.io", error.to_string()))?;
            Ok((scope.product().to_owned(), kernel.into()))
        });
        let socket = root.join("agent.sock");
        let bound = Agent::new(
            Policy::load(&root.join("agent.yaml")).unwrap(),
            fs::metadata(root).unwrap().uid(),
            root.join("templates"),
        )
        .extend(vec![operation(console)], Vec::new())
        .unwrap()
        .bind(&socket)
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = tokio::spawn(bound.serve(async {
            stopped.await.ok();
        }));

        let answer = call(&socket, "probe.console").await;
        assert_eq!(answer, json!({ "id": 1, "ok": true, "data": "demo" }));

        stop.send(()).unwrap();
        agent.await.unwrap();
    }
}
