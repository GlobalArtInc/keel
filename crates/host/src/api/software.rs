use keel_sdk::ProgramOffer;
use keel_sdk::prelude::*;

use super::Host;
use crate::frame::{ERROR_FOREIGN, failure};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum SoftwarePresence {
    Installed,
    Partial,
    Foreign,
    Absent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum SoftwareAction {
    Install,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum SoftwarePhase {
    Running,
    Done,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum SoftwareStage {
    Check,
    Packages,
    Configure,
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum SoftwareStepPhase {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareMissing {
    pub key: String,
    pub add: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwarePackage {
    pub name: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareModule {
    pub id: String,
    pub installed: bool,
    pub version: Option<String>,
    pub installable: bool,
    pub removable: bool,
    pub allowed: bool,
    pub missing: Option<SoftwareMissing>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareProgram {
    pub id: String,
    pub title: String,
    pub release: String,
    pub state: SoftwarePresence,
    #[serde(default)]
    pub reason: Option<String>,
    pub version: Option<String>,
    pub packages: Vec<SoftwarePackage>,
    pub services: Vec<String>,
    pub installable: bool,
    pub removable: bool,
    pub allowed: bool,
    pub missing: Option<SoftwareMissing>,
    pub modules: Vec<SoftwareModule>,
}

impl SoftwareProgram {
    pub fn foreign(&self) -> Option<KeelError> {
        (self.state == SoftwarePresence::Foreign).then(|| {
            let detail = self.reason.as_deref().unwrap_or(&self.title);
            failure(ERROR_FOREIGN, detail)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareList {
    pub job: Option<String>,
    pub programs: Vec<SoftwareProgram>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareStep {
    pub step: SoftwareStage,
    pub state: SoftwareStepPhase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareHolder {
    pub pid: Option<u32>,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareSpace {
    pub needed: u64,
    pub free: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareFailure {
    pub key: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareLog {
    pub lines: Vec<String>,
    pub next: u64,
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct SoftwareProgress {
    pub job: String,
    pub action: SoftwareAction,
    pub program: String,
    pub modules: Vec<String>,
    pub state: SoftwarePhase,
    pub started: u64,
    pub elapsed: u64,
    pub steps: Vec<SoftwareStep>,
    pub waiting: Option<SoftwareHolder>,
    pub space: Option<SoftwareSpace>,
    pub error: Option<SoftwareFailure>,
    pub log: SoftwareLog,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoftwareOptions {
    pub port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(crate = "keel_sdk::serde")]
struct Started {
    job: String,
}

pub struct Software<'a> {
    host: &'a Host<'a>,
}

impl<'a> Software<'a> {
    pub(super) fn new(host: &'a Host<'a>) -> Self {
        Self { host }
    }

    pub async fn list(&self) -> Result<SoftwareList> {
        self.host.call("host.software.list", json!({})).await
    }

    pub async fn preview(&self, program: &str) -> Result<ProgramOffer> {
        self.host
            .call("host.software.preview", json!({ "program": program }))
            .await
    }

    pub async fn install(&self, program: &str, modules: &[&str]) -> Result<String> {
        self.install_with(program, modules, &SoftwareOptions::default())
            .await
    }

    pub async fn install_with(
        &self,
        program: &str,
        modules: &[&str],
        options: &SoftwareOptions,
    ) -> Result<String> {
        let mut args = json!({ "program": program, "modules": modules });
        if let Some(port) = options.port {
            args["port"] = json!(port);
        }
        self.start("host.software.install", args).await
    }

    pub async fn remove(&self, program: &str, modules: &[&str]) -> Result<String> {
        self.start(
            "host.software.remove",
            json!({ "program": program, "modules": modules }),
        )
        .await
    }

    pub async fn progress(&self, job: &str, from: u64) -> Result<SoftwareProgress> {
        self.host
            .call(
                "host.software.progress",
                json!({ "job": job, "from": from }),
            )
            .await
    }

    async fn start(&self, op: &str, args: Value) -> Result<String> {
        let started: Started = self.host.call(op, args).await?;
        Ok(started.job)
    }
}

#[cfg(test)]
mod tests {
    use super::super::HostExecutor;
    use super::super::testing::{Recorder, origin};
    use super::*;

    #[tokio::test]
    async fn the_software_calls_send_ids_only_and_read_the_job_and_its_progress() {
        let progress = json!({
            "job": "00676c0f2a1b2c3d",
            "action": "install",
            "program": "php",
            "modules": ["gd"],
            "state": "running",
            "started": 1_790_000_000,
            "elapsed": 4,
            "steps": [{ "step": "check", "state": "running" }],
            "waiting": { "pid": 9, "name": "apt-get" },
            "space": null,
            "error": null,
            "log": { "lines": ["one"], "next": 4, "more": false },
        });
        let recorder = Recorder::answering(vec![
            json!({ "job": null, "programs": [] }),
            json!({ "job": "00676c0f2a1b2c3d" }),
            progress,
            json!({ "job": "00676c0f2a1b2c3e" }),
            json!({ "job": "00676c0f2a1b2c3f" }),
        ]);
        let executor: &dyn HostExecutor = &recorder;
        let host = executor.on(origin());
        let software = host.software();
        assert_eq!(
            software.list().await.unwrap(),
            SoftwareList {
                job: None,
                programs: Vec::new()
            }
        );
        let job = software.install("php", &["gd"]).await.unwrap();
        let progress = software.progress(&job, 0).await.unwrap();
        assert_eq!(progress.state, SoftwarePhase::Running);
        assert_eq!(progress.steps[0].step, SoftwareStage::Check);
        assert_eq!(progress.waiting.unwrap().name.as_deref(), Some("apt-get"));
        assert_eq!(progress.log.next, 4);
        assert_eq!(
            software.remove("php", &["gd"]).await.unwrap(),
            "00676c0f2a1b2c3e"
        );
        let port = SoftwareOptions { port: Some(5433) };
        assert_eq!(
            software
                .install_with("postgresql", &[], &port)
                .await
                .unwrap(),
            "00676c0f2a1b2c3f"
        );
        let change = json!({ "program": "php", "modules": ["gd"] });
        assert_eq!(
            recorder.calls(),
            [
                ("host.software.list".to_owned(), json!({})),
                ("host.software.install".to_owned(), change.clone()),
                (
                    "host.software.progress".to_owned(),
                    json!({ "job": "00676c0f2a1b2c3d", "from": 0 })
                ),
                ("host.software.remove".to_owned(), change),
                (
                    "host.software.install".to_owned(),
                    json!({ "program": "postgresql", "modules": [], "port": 5433 })
                ),
            ]
        );
    }
}
