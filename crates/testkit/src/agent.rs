use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel_host_agent::{
    Access, Agent, Caller, Failure, Leaving, Node, Operation, OperationCall, Policy, Template,
};
use keel_sdk::registrar::Contributions;
use keel_sdk::{
    AgentAccess, AgentAccount, AgentCaller, AgentContact, AgentJob, AgentJobs, AgentLeaving,
    AgentOp, AgentOpError, AgentScope, ConfigTemplate, JobState,
};
use keel_types::Id;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::harness::Error;

pub(crate) const SECTION: &str = "host";
const POLICY_FILE: &str = "agent.yaml";
const SOCKET_FILE: &str = "agent.sock";
const TEMPLATES_DIR: &str = "templates";
const STATE_DIR: &str = "state";
const OPT_DIR: &str = "opt";
const CURRENT_BINARY: &str = concat!("versions/", env!("CARGO_PKG_VERSION"), "/keel");

pub(crate) struct Prepared {
    dir: TempDir,
    policy: Policy,
    uid: u32,
    node: Option<Id>,
}

pub(crate) struct InProcessAgent {
    socket: PathBuf,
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
        Ok(Self {
            dir,
            policy,
            uid,
            node: None,
        })
    }

    pub(crate) fn on_node(mut self, node: Id) -> Self {
        self.node = Some(node);
        self
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.dir.path().join(SOCKET_FILE)
    }

    pub(crate) async fn start(
        self,
        contributions: &Contributions,
    ) -> Result<InProcessAgent, Error> {
        let Self {
            dir,
            policy,
            uid,
            node,
        } = self;
        let operations = contributions
            .of::<AgentOp>()
            .cloned()
            .map(operation)
            .collect();
        let templates = contributions.of::<ConfigTemplate>().map(template).collect();
        let leavings = contributions.of::<AgentLeaving>().map(leaving).collect();
        let root = dir.path();
        let socket = root.join(SOCKET_FILE);
        let opt = root.join(OPT_DIR);
        name_current(&opt).map_err(Error::AgentDirectory)?;
        let agent =
            Agent::new(policy, uid, root.join(TEMPLATES_DIR)).kept_in(opt, &root.join(STATE_DIR));
        let agent = match node {
            Some(node) => agent.on_node(enrolled(node)),
            None => agent,
        };
        let agent = agent.extend(operations, templates)?.leaving(leavings);
        let bound = agent.bind(&socket).await?;
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let stopped = async move {
                stopped.await.ok();
            };
            bound.serve(stopped).await;
            drop(dir);
        });
        Ok(InProcessAgent { socket, stop, task })
    }
}

impl InProcessAgent {
    pub(crate) fn socket(&self) -> PathBuf {
        self.socket.clone()
    }

    pub(crate) async fn stop(self) {
        let InProcessAgent { stop, task, .. } = self;
        if stop.send(()).is_err() {
            tracing::warn!("the in-process agent had stopped before the harness");
        }
        if let Err(error) = task.await {
            tracing::warn!(error = %error, "the in-process agent did not stop cleanly");
        }
    }
}

fn enrolled(node: Id) -> Node {
    Node {
        version: 1,
        panel: "panel.example.net:1501".to_owned(),
        ca: "sha256:00".to_owned(),
        instance: None,
        node: Some(node),
        release_key: None,
    }
}

fn name_current(opt: &Path) -> io::Result<()> {
    let bin = opt.join("bin");
    fs::create_dir_all(&bin)?;
    symlink(opt.join(CURRENT_BINARY), bin.join("current"))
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

    fn system_root(&self) -> &Path {
        self.0.system_root()
    }

    fn account(&self, name: &str) -> Result<AgentAccount, AgentOpError> {
        self.0.account(name).map_err(failed)
    }

    fn has_account(&self, name: &str) -> Result<bool, AgentOpError> {
        self.0.has_account(name).map_err(failed)
    }

    fn timeout(&self, tool: &str) -> Duration {
        self.0.timeout(tool)
    }

    fn caller(&self) -> AgentCaller {
        match self.0.caller() {
            Caller::Kernel => AgentCaller::Kernel,
            Caller::Link => AgentCaller::Link,
            Caller::Console => AgentCaller::Console,
            Caller::Agent => AgentCaller::Agent,
        }
    }

    fn contact(&self) -> Option<AgentContact> {
        self.0.contact().map(|contact| {
            let known = AgentContact::new(contact.recorded_at, contact.age, contact.revoked_at);
            if contact.this_boot {
                known.of_this_boot()
            } else {
                known
            }
        })
    }

    fn jobs(&self) -> &dyn AgentJobs {
        self
    }

    fn authenticate(&self, purpose: &str, bytes: &[u8]) -> Result<[u8; 32], AgentOpError> {
        self.0.authenticate(purpose, bytes).map_err(failed)
    }

    fn is_authentic(&self, purpose: &str, bytes: &[u8], tag: &[u8]) -> Result<bool, AgentOpError> {
        self.0.is_authentic(purpose, bytes, tag).map_err(failed)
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
    let at_console = op.is_at_console();
    let named = op.clone();
    let operation = if op.is_stream() {
        Operation::stream(&name, &class, move |call, args| {
            op.open(&Scope(call), args)
                .map(|(data, stream)| (data, OwnedFd::from(stream)))
                .map_err(refused)
        })
    } else {
        Operation::new(&name, &class, move |call, args| {
            op.run(&Scope(call), args).map_err(refused)
        })
    };
    let operation = operation.access(move |args| named.access(args).map(access).map_err(refused));
    let operation = if at_console {
        operation.at_console()
    } else {
        operation
    };
    match limit {
        Some(limit) => operation.answers_within(limit),
        None => operation,
    }
}

fn access(access: AgentAccess) -> Access {
    match access {
        AgentAccess::Read => Access::Read,
        AgentAccess::Host => Access::Host,
        AgentAccess::Object(key) => Access::Object(key),
        AgentAccess::Home(home) => Access::Home {
            root: home.root().to_owned(),
            name: home.name().to_owned(),
            beside: home.beside().to_vec(),
        },
    }
}

fn refused(error: AgentOpError) -> Failure {
    Failure::new(error.key(), error.detail())
}

fn leaving(leaving: &AgentLeaving) -> Leaving {
    let asked = leaving.clone();
    let called = Leaving::new(leaving.product(), leaving.class(), move |call, account| {
        asked.leave(&Scope(call), account).map_err(refused)
    });
    match leaving.left_without_section() {
        Some(bare) => called.without_section(move |account| bare(account).map_err(refused)),
        None => called,
    }
}

fn template(template: &ConfigTemplate) -> Template {
    Template::new(template.id(), template.text(), template.check())
}

#[cfg(test)]
mod tests {
    use keel_sdk::JobLimits;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    use super::*;

    async fn asked(stream: &mut BufReader<UnixStream>, op: &str, args: Value) -> Value {
        let request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "r",
            "product": "demo",
            "args": args,
        });
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_line(&mut answer).await.unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    #[tokio::test]
    async fn an_operation_kept_for_the_console_is_closed_to_the_harness_as_to_a_panel() {
        let given = |_: &dyn AgentScope, args: Value| Ok(args);
        let mut contributions = Contributions::default();
        contributions.add(AgentOp::new::<Value, Value>("probe.tune", given));
        contributions.add(AgentOp::new::<Value, Value>("probe.purge", given).at_console());
        let agent = Prepared::new("policy:\n  products:\n    demo: { classes: { probe: {} } }\n")
            .unwrap()
            .start(&contributions)
            .await
            .unwrap();
        for (op, key) in [
            ("probe.tune", Value::Null),
            ("probe.purge", json!("host.error.policy")),
        ] {
            let mut stream = BufReader::new(UnixStream::connect(agent.socket()).await.unwrap());
            let answer = asked(&mut stream, op, json!({})).await;
            assert_eq!(answer["error"]["key"], key, "{op}: {answer}");
        }
        agent.stop().await;
    }

    #[tokio::test]
    async fn a_job_of_a_tool_goes_as_far_in_the_harness_as_a_job_of_a_program() {
        let mut contributions = Contributions::default();
        contributions.add(AgentOp::new::<Value, Value>("probe.start", |scope, _| {
            let limits = JobLimits::new(16 << 20, Duration::from_secs(60));
            let [program, tool] = [
                AgentJob::new("a", "/bin/true", limits),
                AgentJob::tool("a", "probe.carry", limits),
            ]
            .map(|job| scope.jobs().start(&job).unwrap_err().to_string());
            Ok(json!([program, tool]))
        }));
        let agent = Prepared::new(
            "policy:\n  tools: { systemctl: /nonexistent/systemctl }\n  products:\n    demo: { classes: { probe: {} } }\n",
        )
        .unwrap()
        .start(&contributions)
        .await
        .unwrap();
        let mut stream = BufReader::new(UnixStream::connect(agent.socket()).await.unwrap());
        let answer = asked(&mut stream, "probe.start", json!({})).await;
        let [program, tool] = [0, 1].map(|job| answer["data"][job].as_str().unwrap());
        assert_eq!(tool, program);
        agent.stop().await;
    }

    #[tokio::test]
    async fn a_contact_told_to_the_harness_is_known_to_its_operations_and_kept_in_its_directory() {
        let mut contributions = Contributions::default();
        contributions.add(AgentOp::read::<Value, Option<bool>>(
            "probe.contact",
            |scope, _| Ok(scope.contact().map(|contact| contact.connected())),
        ));
        let agent = Prepared::new("policy:\n  products:\n    demo: { classes: { probe: {} } }\n")
            .unwrap()
            .start(&contributions)
            .await
            .unwrap();
        let mut stream = BufReader::new(UnixStream::connect(agent.socket()).await.unwrap());
        for (op, args, data) in [
            ("probe.contact", json!({}), Value::Null),
            (
                "host.panel.seen",
                json!({ "recordedAt": 1_800_000_000_000_i64, "term": 1 }),
                json!({}),
            ),
            ("probe.contact", json!({}), json!(cfg!(target_os = "linux"))),
        ] {
            let answer = asked(&mut stream, op, args).await;
            assert_eq!(answer["data"], data, "{op}: {answer}");
        }
        let contact = agent.socket().with_file_name("state/contact.json");
        assert!(contact.exists());
        agent.stop().await;
    }
}
