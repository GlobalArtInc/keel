mod accounts;
mod component;
mod files;
mod info;
mod postgres;
mod setup;
mod software;
mod software_task;
mod system;

use keel_sdk::prelude::*;
use keel_sdk::serde::de::DeserializeOwned;
use keel_sdk::serde_json;
use keel_sdk::types::without_value;

use crate::frame::{ERROR_ARGS, ERROR_UNAVAILABLE, failure, undone, unread};

const INSTALLATION: &str = "keel";

pub use accounts::{
    AccountState, Created, Group, Groups, HomeCheck, HostPolicy, IdRange, NameMode, Removed, User,
    UserCheck, Users,
};
pub use component::{
    HostPrograms, ServiceUnit, component_programs, component_services, software_change_note,
};
pub use files::{Attributes, Dest, Entry, FileContent, Files, Template};
pub use info::{Capacity, Cpu, Disk, Load, SystemInfo, Ticks};
pub use postgres::{Postgres, PostgresCluster, PostgresLogin};
pub(crate) use setup::Setup;
pub use software::{
    Software, SoftwareAction, SoftwareFailure, SoftwareHolder, SoftwareList, SoftwareLog,
    SoftwareMissing, SoftwareModule, SoftwareOptions, SoftwarePackage, SoftwarePhase,
    SoftwarePresence, SoftwareProgram, SoftwareProgress, SoftwareSpace, SoftwareStage,
    SoftwareStep, SoftwareStepPhase,
};
pub use software_task::{Patience, follow_software};
pub use system::{
    Cron, CronJob, Limits, PackageChange, PackageChanges, Packages, Quota, QuotaReport,
    ServiceState, ServiceStatus, Services, Usage, UserQuota, package_fact, upstream_version,
};

#[async_trait]
pub trait HostExecutor: Send + Sync {
    async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value>;

    async fn execute_long(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
        self.execute(origin, op, args).await
    }

    async fn open(&self, origin: &Origin, _op: &str, _args: Value) -> Result<(Value, ByteStream)> {
        let error = failure(ERROR_UNAVAILABLE, "this executor opens no streams");
        Err(undone(error, origin))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub(crate) product: String,
    pub(crate) login: String,
    pub(crate) level: Level,
    pub(crate) request_id: String,
    pub(crate) node: Option<Id>,
}

impl Origin {
    pub fn new(product: &str, principal: &Principal, request_id: &str) -> Self {
        Self {
            product: product.to_owned(),
            login: principal.login.clone(),
            level: principal.level,
            request_id: request_id.to_owned(),
            node: None,
        }
    }

    pub fn installation(product: &str, request_id: &str) -> Self {
        Self {
            product: product.to_owned(),
            login: INSTALLATION.to_owned(),
            level: Level::Service,
            request_id: request_id.to_owned(),
            node: None,
        }
    }

    pub fn at(mut self, node: Id) -> Self {
        self.node = Some(node);
        self
    }

    pub fn node(&self) -> Option<&Id> {
        self.node.as_ref()
    }
}

impl<'a> dyn HostExecutor + 'a {
    pub fn on(&'a self, origin: Origin) -> Host<'a> {
        Host {
            executor: self,
            origin,
        }
    }

    pub fn node(&'a self, id: Id) -> Node<'a> {
        Node { executor: self, id }
    }
}

#[derive(Clone, Copy)]
pub struct Node<'a> {
    executor: &'a dyn HostExecutor,
    id: Id,
}

impl<'a> Node<'a> {
    pub fn on(&self, origin: Origin) -> Host<'a> {
        self.executor.on(origin.at(self.id))
    }
}

pub struct Host<'a> {
    executor: &'a dyn HostExecutor,
    origin: Origin,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Output {
    output: String,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Captured {
    bytes: u64,
}

impl Host<'_> {
    pub fn users(&self) -> Users<'_> {
        Users::new(self)
    }

    pub fn groups(&self) -> Groups<'_> {
        Groups::new(self)
    }

    pub fn fs(&self) -> Files<'_> {
        Files::new(self)
    }

    pub fn services(&self) -> Services<'_> {
        Services::new(self)
    }

    pub fn pkg(&self) -> Packages<'_> {
        Packages::new(self)
    }

    pub fn software(&self) -> Software<'_> {
        Software::new(self)
    }

    pub fn postgres(&self) -> Postgres<'_> {
        Postgres::new(self)
    }

    pub fn cron(&self) -> Cron<'_> {
        Cron::new(self)
    }

    pub fn quota(&self) -> Quota<'_> {
        Quota::new(self)
    }

    pub fn template(&self, id: &str) -> Template<'_> {
        Template::new(self, id)
    }

    pub async fn system_info(&self) -> Result<SystemInfo> {
        self.call("host.system.info", json!({})).await
    }

    pub async fn policy(&self) -> Result<HostPolicy> {
        self.call("host.policy.get", json!({})).await
    }

    pub async fn exec(&self, name: &str) -> Result<String> {
        let answer: Output = self.call("host.exec", json!({ "name": name })).await?;
        Ok(answer.output)
    }

    pub async fn exec_into(&self, name: &str, dest: &Dest) -> Result<u64> {
        let answer: Captured = self
            .call("host.exec", json!({ "name": name, "dest": dest }))
            .await?;
        Ok(answer.bytes)
    }

    pub async fn op<A, R>(&self, name: &str, args: &A) -> Result<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let args = self.given(args)?;
        self.call(name, args).await
    }

    pub async fn long_op<A, R>(&self, name: &str, args: &A) -> Result<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let args = self.given(args)?;
        self.answered(
            name,
            self.executor.execute_long(&self.origin, name, args).await?,
        )
    }

    pub async fn stream<A, R>(&self, name: &str, args: &A) -> Result<(R, ByteStream)>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let args = self.given(args)?;
        let (data, stream) = self.executor.open(&self.origin, name, args).await?;
        Ok((self.answered(name, data)?, stream))
    }

    async fn call<R: DeserializeOwned>(&self, op: &str, args: Value) -> Result<R> {
        self.answered(op, self.executor.execute(&self.origin, op, args).await?)
    }

    fn given(&self, args: &impl Serialize) -> Result<Value> {
        serde_json::to_value(args).map_err(|error| self.misused(error))
    }

    fn misused(&self, detail: impl ToString) -> KeelError {
        undone(failure(ERROR_ARGS, detail), &self.origin)
    }

    fn answered<R: DeserializeOwned>(&self, op: &str, data: Value) -> Result<R> {
        serde_json::from_value(data).map_err(|error| {
            let detail = format!("{op}: {}", without_value(&error));
            unread(detail, &self.origin)
        })
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Mutex;

    use super::*;

    pub(crate) struct Recorder {
        answers: Mutex<Vec<Value>>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl Recorder {
        pub(crate) fn answering(answers: Vec<Value>) -> Self {
            Self {
                answers: Mutex::new(answers.into_iter().rev().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl HostExecutor for Recorder {
        async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
            assert_eq!(origin.product, "demo");
            self.calls.lock().unwrap().push((op.to_owned(), args));
            Ok(self.answers.lock().unwrap().pop().unwrap_or(Value::Null))
        }
    }

    pub(crate) fn origin() -> Origin {
        Origin {
            product: "demo".to_owned(),
            login: "alice".to_owned(),
            level: Level::User,
            request_id: "req-1".to_owned(),
            node: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Recorder, origin};
    use super::*;

    #[derive(Serialize)]
    #[serde(crate = "keel_sdk::serde")]
    struct Stat {
        name: String,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(crate = "keel_sdk::serde")]
    struct Lines {
        lines: usize,
    }

    #[tokio::test]
    async fn exec_and_a_product_operation_send_their_name_and_arguments_and_read_the_answer() {
        let recorder = Recorder::answering(vec![
            json!({ "output": "done\n" }),
            json!({ "bytes": 5 }),
            json!({ "lines": 3 }),
            json!({ "lines": "hunter2" }),
        ]);
        let executor: &dyn HostExecutor = &recorder;
        let host = executor.on(origin());
        assert_eq!(host.exec("stamp").await.unwrap(), "done\n");
        assert_eq!(
            host.exec_into("stamp", &Dest::new("dumps", "keel-demo-stamp.txt"))
                .await
                .unwrap(),
            5
        );
        let stat: Lines = host
            .op(
                "note.digest.stat",
                &Stat {
                    name: "keel-demo-digest.txt".to_owned(),
                },
            )
            .await
            .unwrap();
        assert_eq!(stat, Lines { lines: 3 });
        let error = host
            .op::<Stat, Lines>(
                "note.digest.stat",
                &Stat {
                    name: "x".to_owned(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.key(), "host.error.frame");
        assert_eq!(
            error.params()["detail"],
            "note.digest.stat: invalid type, expected usize"
        );
        assert_eq!(
            recorder.calls(),
            [
                ("host.exec".to_owned(), json!({ "name": "stamp" })),
                (
                    "host.exec".to_owned(),
                    json!({ "name": "stamp", "dest": { "root": "dumps", "name": "keel-demo-stamp.txt" } })
                ),
                (
                    "note.digest.stat".to_owned(),
                    json!({ "name": "keel-demo-digest.txt" })
                ),
                ("note.digest.stat".to_owned(), json!({ "name": "x" })),
            ]
        );
    }

    #[tokio::test]
    async fn an_executor_that_opens_no_streams_answers_unavailable() {
        let recorder = Recorder::answering(vec![]);
        let executor: &dyn HostExecutor = &recorder;
        let error = executor
            .on(origin())
            .stream::<Value, Value>("note.digest.follow", &json!({}))
            .await
            .unwrap_err();
        assert_eq!(error.key(), "host.error.unavailable");
        assert!(recorder.calls().is_empty());
    }
}
