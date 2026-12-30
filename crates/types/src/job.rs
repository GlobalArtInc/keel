use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct AgentJob {
    pub id: String,
    pub program: PathBuf,
    pub tool: Option<String>,
    pub limits: JobLimits,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub user: JobUser,
    pub network: JobNetwork,
    pub credentials: Vec<JobCredential>,
    pub files: Vec<JobFile>,
    pub folder: Option<PathBuf>,
    pub hosts: Vec<(String, IpAddr)>,
    pub journal: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct JobLimits {
    pub memory: u64,
    pub run_time: Duration,
    pub cpu_percent: Option<u32>,
    pub tasks: Option<u32>,
    pub file_size: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobUser {
    #[default]
    Temporary,
    Root {
        writable: Vec<PathBuf>,
    },
    Account {
        name: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobNetwork {
    #[default]
    None,
    Only(Vec<IpAddr>),
    Full,
}

#[derive(Clone)]
#[non_exhaustive]
pub struct JobCredential {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct JobFile {
    pub name: String,
    pub path: PathBuf,
    pub mode: JobFileMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobFileMode {
    ReadOnly,
    ReadWrite,
    Socket,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum JobPhase {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Lost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct JobState {
    pub phase: JobPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

impl AgentJob {
    pub fn new(id: impl Into<String>, program: impl Into<PathBuf>, limits: JobLimits) -> Self {
        Self {
            id: id.into(),
            program: program.into(),
            tool: None,
            limits,
            args: Vec::new(),
            env: BTreeMap::new(),
            user: JobUser::default(),
            network: JobNetwork::default(),
            credentials: Vec::new(),
            files: Vec::new(),
            folder: None,
            hosts: Vec::new(),
            journal: None,
        }
    }

    pub fn tool(id: impl Into<String>, tool: impl Into<String>, limits: JobLimits) -> Self {
        Self {
            tool: Some(tool.into()),
            ..Self::new(id, PathBuf::new(), limits)
        }
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    pub fn user(mut self, user: JobUser) -> Self {
        self.user = user;
        self
    }

    pub fn network(mut self, network: JobNetwork) -> Self {
        self.network = network;
        self
    }

    pub fn credential(mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.credentials.push(JobCredential {
            name: name.into(),
            bytes: bytes.into(),
        });
        self
    }

    pub fn file(
        mut self,
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        mode: JobFileMode,
    ) -> Self {
        self.files.push(JobFile {
            name: name.into(),
            path: path.into(),
            mode,
        });
        self
    }

    pub fn socket(self, name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        self.file(name, path, JobFileMode::Socket)
    }

    pub fn folder(mut self, path: impl Into<PathBuf>) -> Self {
        self.folder = Some(path.into());
        self
    }

    pub fn hosts(mut self, hosts: Vec<(String, IpAddr)>) -> Self {
        self.hosts = hosts;
        self
    }

    pub fn journal(mut self, name: impl Into<String>) -> Self {
        self.journal = Some(name.into());
        self
    }
}

impl JobLimits {
    pub fn new(memory_bytes: u64, run_time: Duration) -> Self {
        Self {
            memory: memory_bytes,
            run_time,
            cpu_percent: None,
            tasks: None,
            file_size: None,
        }
    }

    pub fn cpu_percent(mut self, percent: u32) -> Self {
        self.cpu_percent = Some(percent);
        self
    }

    pub fn tasks(mut self, tasks: u32) -> Self {
        self.tasks = Some(tasks);
        self
    }

    pub fn file_size(mut self, bytes: u64) -> Self {
        self.file_size = Some(bytes);
        self
    }
}

impl fmt::Debug for JobCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobCredential")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl JobState {
    pub fn new(phase: JobPhase, started_at: DateTime<Utc>) -> Self {
        Self {
            phase,
            status: None,
            reason: None,
            started_at,
            ended_at: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_job_runs_as_a_temporary_user_without_a_network_unless_told_otherwise() {
        let job = AgentJob::new(
            "copy-1",
            "/usr/bin/cp",
            JobLimits::new(1 << 30, Duration::from_secs(60)),
        )
        .args(["a"])
        .args(["b"])
        .env("STEP", "1")
        .env("STEP", "2");
        assert_eq!(job.user, JobUser::Temporary);
        assert_eq!(job.network, JobNetwork::None);
        assert_eq!(job.args, ["a", "b"]);
        assert_eq!(job.env["STEP"], "2");
        assert_eq!((job.tool, job.folder, job.hosts), (None, None, Vec::new()));
        assert_eq!(job.journal, None);
    }

    #[test]
    fn the_debug_text_of_a_job_names_a_credential_and_never_prints_its_value() {
        let job = AgentJob::new(
            "copy-1",
            "/usr/bin/cp",
            JobLimits::new(1 << 30, Duration::from_secs(60)),
        )
        .credential("token", "hunter2");
        let text = format!("{job:?}");
        assert!(text.contains("token"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!text.contains(&format!("{:?}", b"hunter2")), "{text}");
    }

    #[test]
    fn a_state_leaves_out_what_it_does_not_know_and_parses_back() {
        let started = Utc
            .with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
            .single()
            .unwrap();
        let mut state = JobState::new(JobPhase::Running, started);
        assert_eq!(
            serde_json::to_value(&state).unwrap(),
            json!({ "phase": "running", "startedAt": "2026-12-24T12:00:00Z" })
        );
        state.phase = JobPhase::Failed;
        state.status = Some("copying".to_owned());
        state.reason = Some("exit 7".to_owned());
        state.ended_at = Some(started);
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(
            value,
            json!({
                "phase": "failed", "status": "copying", "reason": "exit 7",
                "startedAt": "2026-12-24T12:00:00Z", "endedAt": "2026-12-24T12:00:00Z"
            })
        );
        assert_eq!(serde_json::from_value::<JobState>(value).unwrap(), state);
    }
}
