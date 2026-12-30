use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel_host_agent::{
    Access, Caller, Duty, DutyCall, Failure, Hold, Leaving, Operation, OperationCall, Template,
};
use keel_kernel::loader::BootError;
use keel_sdk::serde_json::Value;
use keel_sdk::{
    AgentAccess, AgentAccount, AgentCaller, AgentChecks, AgentCommand, AgentContact, AgentDuty,
    AgentHold, AgentJob, AgentJobs, AgentLeaving, AgentOp, AgentOpError, AgentScope, AgentSelf,
    AgentTool, ConfigTemplate, JobState,
};

use crate::backup::throwaway_key;
use crate::error::Error;
use crate::runtime::Runtime;

#[derive(Default)]
pub(crate) struct Catalogue {
    pub(crate) operations: Vec<Operation>,
    pub(crate) templates: Vec<Template>,
    pub(crate) commands: Vec<AgentCommand>,
    pub(crate) duties: Vec<Duty>,
    pub(crate) holds: Vec<Hold>,
    pub(crate) leavings: Vec<Leaving>,
    pub(crate) tools: Vec<AgentTool>,
    pub(crate) checks: Vec<AgentChecks>,
}

impl Catalogue {
    pub(crate) fn scoped<T>(call: &OperationCall<'_>, act: impl FnOnce(&dyn AgentScope) -> T) -> T {
        act(&Scope(call))
    }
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
            commands: contributions.of::<AgentCommand>().cloned().collect(),
            duties: contributions.of::<AgentDuty>().cloned().map(duty).collect(),
            holds: contributions.of::<AgentHold>().cloned().map(hold).collect(),
            leavings: contributions
                .of::<AgentLeaving>()
                .cloned()
                .map(leaving)
                .collect(),
            tools: contributions.of::<AgentTool>().cloned().collect(),
            checks: contributions.of::<AgentChecks>().cloned().collect(),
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

struct Itself<'a, 'b> {
    call: &'a DutyCall<'b>,
    scope: Scope<'a, 'a>,
}

impl AgentSelf for Itself<'_, '_> {
    fn scope(&self) -> &dyn AgentScope {
        &self.scope
    }

    fn call(&self, op: &str, args: Value) -> Result<Value, AgentOpError> {
        self.call.call(op, args).map_err(failed)
    }

    fn uptime(&self) -> Duration {
        self.call.uptime()
    }

    fn stopping(&self) -> bool {
        self.call.stopping()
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

fn duty(duty: AgentDuty) -> Duty {
    let (product, class, name) = (duty.product(), duty.class(), duty.name());
    let work = duty.clone();
    let called = Duty::new(product, class, name, duty.period(), move |call| {
        work.run(&Itself {
            call,
            scope: Scope(call.scope()),
        });
    });
    if duty.is_apart() {
        called.apart()
    } else {
        called
    }
}

fn hold(hold: AgentHold) -> Hold {
    let asked = hold.clone();
    let called = Hold::new(hold.product(), hold.class(), move |call| {
        asked.held(&Scope(call)).map_err(refused)
    });
    match hold.held_without_section() {
        Some(bare) => called.without_section(move || bare().map_err(refused)),
        None => called,
    }
}

fn leaving(leaving: AgentLeaving) -> Leaving {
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
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::sync::{Mutex, mpsc};

    use keel_host_agent::{Agent, Policy};
    use keel_sdk::chrono::{TimeDelta, Utc};
    use keel_sdk::serde_json::{self, json};
    use keel_sdk::{AgentHome, JobLimits};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::sync::oneshot;

    use super::*;
    use crate::privileged::{HostPolicy, agent_of};

    async fn call(socket: &Path, op: &str) -> Value {
        called(socket, op, None, Value::Null).await
    }

    async fn called(socket: &Path, op: &str, node: Option<&str>, args: Value) -> Value {
        let mut stream = UnixStream::connect(socket).await.unwrap();
        let mut request = json!({
            "id": 1,
            "op": op,
            "actor": { "login": "alice", "level": "user" },
            "request_id": "r",
            "product": "demo",
            "args": args,
        });
        if let Some(node) = node {
            request["node"] = json!(node);
        }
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
    async fn an_operation_of_a_product_keeps_its_access_its_limit_its_jobs_its_caller_and_the_contact_in_the_agent()
     {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = dir.path();
        let getent = root.join("getent");
        let uid = fs::metadata(root).unwrap().uid();
        fs::write(
            &getent,
            format!("#!/bin/sh\necho keel:x:{uid}:{uid}::/nonexistent:/bin/sh\n"),
        )
        .unwrap();
        fs::set_permissions(&getent, fs::Permissions::from_mode(0o755)).unwrap();
        let node = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
        fs::write(
            root.join("node.yaml"),
            format!("version: 1\npanel: panel.example.net:1501\nca: c\nnode: {node}\n"),
        )
        .unwrap();
        fs::write(
            root.join("agent.yaml"),
            format!(
                "policy:\n  tools: {{ getent: {root}/getent, jobs: {root}/jobs, credentials: {root}/credentials }}\n  timeouts: {{ answer_seconds: 600 }}\n  products:\n    demo: {{ classes: {{ probe: {{}} }} }}\n",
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
        let caller = AgentOp::read::<Value, String>("probe.caller", |scope, _| {
            Ok(format!("{:?}", scope.caller()))
        });
        let contact = AgentOp::read::<Value, Value>("probe.contact", |scope, _| {
            Ok(scope.contact().map_or(Value::Null, |contact| {
                json!({
                    "recorded": contact.recorded_at.map(|at| at.timestamp_millis()),
                    "age": contact.age.map(|age| age.as_secs()),
                    "revoked": contact.revoked_at.map(|at| at.timestamp_millis()),
                    "connected": contact.connected(),
                    "thisBoot": contact.is_of_this_boot(),
                })
            }))
        });
        let purge = AgentOp::read::<Value, Value>("probe.purge", |_, args| Ok(args)).at_console();
        let socket = root.join("agent.sock");
        let bound = agent_of(HostPolicy {
            socket: &socket,
            policy: &root.join("agent.yaml"),
            node: &root.join("node.yaml"),
            user: "keel",
            templates: &root.join("templates"),
            catalogue: Catalogue {
                operations: [change, look, caller, contact, purge].map(operation).into(),
                ..Catalogue::default()
            },
        })
        .unwrap()
        .kept_in(root.join("opt"), &root.join("state"))
        .bind(&socket)
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = tokio::spawn(bound.serve(async {
            stopped.await.ok();
        }));

        let call =
            async |socket: &Path, op: &str| called(socket, op, Some(node), Value::Null).await;
        let facts = called(&socket, "host.node.facts", Some(node), json!({})).await;
        let ops = facts["data"]["ops"].as_array().unwrap();
        for op in ["change", "look", "caller", "contact", "purge"] {
            assert!(ops.contains(&json!(format!("probe.{op}"))), "{facts}");
        }
        let late = call(&socket, "probe.change").await;
        assert_eq!(late["error"]["key"], "host.error.timeout", "{late}");
        let read = call(&socket, "probe.look").await;
        assert_eq!(read["data"], "host.error.not_found", "{read}");
        let caller = call(&socket, "probe.caller").await;
        assert_eq!(caller["data"], "Link", "{caller}");
        let unknown = call(&socket, "probe.contact").await;
        assert_eq!(
            unknown["data"],
            json!({ "recorded": null, "age": null, "revoked": null, "connected": false, "thisBoot": false })
        );
        let knows_its_boot = cfg!(target_os = "linux");
        let recorded = (Utc::now() - TimeDelta::hours(1)).timestamp_millis();
        for (args, revoked) in [
            (json!({ "recordedAt": recorded, "term": 1 }), false),
            (json!({ "revoked": true }), true),
        ] {
            let seen = called(&socket, "host.panel.seen", Some(node), args).await;
            assert_eq!(seen["ok"], true, "{seen}");
            let contact = call(&socket, "probe.contact").await["data"].take();
            assert_eq!(contact["recorded"], recorded, "{contact}");
            assert_eq!(
                contact["age"].as_u64().unwrap() < 3600,
                knows_its_boot,
                "{contact}"
            );
            assert_eq!(
                contact["revoked"].as_i64().is_some_and(|at| at > recorded),
                revoked,
                "{contact}"
            );
            assert_eq!(contact["thisBoot"], knows_its_boot, "{contact}");
            assert_eq!(
                contact["connected"],
                knows_its_boot && !revoked,
                "{contact}"
            );
        }
        let kept = call(&socket, "probe.purge").await;
        assert_eq!(kept["error"]["key"], "host.error.policy", "{kept}");
        let waiting = call(&socket, "probe.change").await;
        assert_eq!(waiting["error"]["key"], "host.error.busy", "{waiting}");

        drop(release);
        stop.send(()).unwrap();
        agent.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_duty_and_a_hold_of_a_product_are_asked_by_the_agent_with_the_policy_of_their_class()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("agent.yaml"),
            "policy:\n  products:\n    demo: { classes: { demo: { root: notes }, probe: { root: probes } } }\n",
        )
        .unwrap();
        let (told, heard) = mpsc::channel::<Value>();
        let work = AgentDuty::every(
            "demo",
            "demo.tend",
            Duration::from_secs(3600),
            move |agent| {
                let scope = agent.scope();
                let limits = JobLimits::new(1 << 30, Duration::from_secs(60));
                let started = scope.jobs().start(&AgentJob::new("a", "/bin/true", limits));
                let _ = told.send(json!({
                    "caller": format!("{:?}", scope.caller()),
                    "policy": scope.policy(),
                    "job": started.unwrap_err().key(),
                    "answer": agent.call("probe.look", json!({ "a": 1 })).unwrap(),
                    "refused": agent.call("probe.purge", json!({})).unwrap_err().key(),
                    "up": agent.uptime() > Duration::ZERO,
                    "stopping": agent.stopping(),
                    "thread": std::thread::current().name(),
                }));
            },
        )
        .apart();
        let kept = AgentHold::new("demo", |scope| Ok(vec![scope.policy()["root"].to_string()]));
        let broken = AgentHold::new("demo", |scope| {
            let root = &scope.policy()["root"];
            Err(AgentOpError::new("vm.error.records", root.to_string()))
        })
        .policy("probe");
        let bare = AgentHold::new("absent", |_| Ok(vec!["the section".to_owned()]))
            .without_section(|| Err(AgentOpError::new("vm.error.records", "no section")));
        let look = AgentOp::read::<Value, String>("probe.look", |scope, args| {
            Ok(format!("{:?} {args}", scope.caller()))
        });
        let purge = AgentOp::new::<Value, Value>("probe.purge", |_, args| Ok(args)).at_console();
        let socket = root.join("agent.sock");
        let agent = || {
            Agent::new(
                Policy::load(&root.join("agent.yaml")).unwrap(),
                fs::metadata(root).unwrap().uid(),
                root.join("templates"),
            )
        };
        assert_eq!(
            agent()
                .held_by([kept, broken, bare].map(hold).into())
                .holds(Duration::from_secs(60)),
            [
                r#""notes""#,
                r#"the product demo could not tell what it keeps on this host: vm.error.records: "probes""#,
                "the product absent could not tell what it keeps on this host: vm.error.records: no section",
            ]
        );
        let bound = agent()
            .extend([look, purge].map(operation).into(), Vec::new())
            .unwrap()
            .duties(vec![duty(work)])
            .unwrap()
            .bind(&socket)
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = tokio::spawn(bound.serve(async {
            stopped.await.ok();
        }));
        let heard = tokio::task::spawn_blocking(move || {
            heard.recv_timeout(Duration::from_secs(60)).unwrap()
        });
        assert_eq!(
            heard.await.unwrap(),
            json!({
                "caller": "Agent",
                "policy": { "root": "notes" },
                "job": "host.error.unavailable",
                "answer": r#"Agent {"a":1}"#,
                "refused": "host.error.policy",
                "up": true,
                "stopping": false,
                "thread": "keel-duty-demo.tend",
            })
        );
        stop.send(()).unwrap();
        agent.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_leaving_of_a_product_hears_the_account_with_the_policy_of_its_class_or_without_one()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let getent = root.join("getent");
        fs::write(&getent, "#!/bin/sh\nexit 2\n").unwrap();
        fs::set_permissions(&getent, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            root.join("agent.yaml"),
            format!(
                "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  products:\n    demo: {{ user_prefix: kd_, classes: {{ probe: {{ root: keys }} }} }}\n  tools: {{ getent: {}, cron_spool: {}/spool }}\n",
                getent.display(),
                root.display()
            ),
        )
        .unwrap();
        let policy = Policy::load(&root.join("agent.yaml")).unwrap();
        let (told, heard) = mpsc::channel();
        let keys = AgentLeaving::new("demo", move |scope, account| {
            let _ = told.send((scope.policy().clone(), account.clone()));
            Ok(())
        })
        .policy("probe");
        let bare = AgentLeaving::new("demo", |_, _| Ok(()))
            .without_section(|account| Err(AgentOpError::new("probe.error.keys", account.name())));
        let socket = root.join("agent.sock");
        let uid = fs::metadata(root).unwrap().uid();
        let bound = Agent::new(policy, uid, root.join("templates"))
            .leaving([keys, bare].map(leaving).into())
            .bind(&socket)
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = tokio::spawn(bound.serve(async {
            stopped.await.ok();
        }));

        let args = json!({ "name": "kd_alice" });
        let answer = called(&socket, "host.user.delete", None, args).await;
        assert_eq!(
            answer["error"]["detail"],
            "what the product demo keeps of the account kd_alice was not removed: demo: probe.error.keys: kd_alice"
        );
        assert_eq!(
            heard.try_iter().collect::<Vec<_>>(),
            [(json!({ "root": "keys" }), AgentAccount::absent("kd_alice"))]
        );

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

    #[test]
    fn an_operation_in_a_home_names_its_directories_to_the_agent() {
        let home = |args: &BTreeMap<String, String>| {
            AgentHome::new("homes", &args["home"]).and("maildirs", &args["maildir"])
        };
        let op = AgentOp::in_home::<BTreeMap<String, String>, ()>("note.copy", home, |_, _| Ok(()));
        let named = operation(op).access_of(&json!({ "home": "a", "maildir": "m1" }));
        assert_eq!(
            named,
            Ok(Access::Home {
                root: "homes".to_owned(),
                name: "a".to_owned(),
                beside: vec![("maildirs".to_owned(), "m1".to_owned())],
            })
        );
    }
}
