use std::collections::BTreeMap;

use serde::Serialize;

use crate::image::Image;
use crate::refusal::Place;
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stack {
    pub name: String,
    pub name_at: Option<Place>,
    pub services: Vec<Service>,
    pub order: Vec<String>,
    pub volumes: Vec<Volume>,
    pub networks: Vec<Network>,
    pub contents: Vec<Content>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Configs,
    Secrets,
}

impl Section {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Configs => "configs",
            Self::Secrets => "secrets",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Content {
    pub section: Section,
    pub key: String,
    pub value: Value,
    pub line: usize,
}

pub(crate) const VERSION_IGNORED: &str = "containers.compose.version_ignored";
pub(crate) const ATTEMPTS_IGNORED: &str = "containers.compose.restart_attempts_ignored";
pub const NOTE_KEYS: &[&str] = &[VERSION_IGNORED, ATTEMPTS_IGNORED];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub key: &'static str,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Volume {
    pub key: String,
    pub name: String,
    pub external: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Network {
    pub key: String,
    pub name: String,
    pub external: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Service {
    pub name: String,
    pub container: String,
    pub line: usize,
    pub lines: BTreeMap<&'static str, usize>,
    pub image: Image,
    pub command: Option<Vec<Value>>,
    pub entrypoint: Option<Vec<Value>>,
    pub variables: Vec<EnvironmentVariable>,
    pub env_files: Vec<EnvFile>,
    pub ports: Vec<Port>,
    pub expose: Vec<Exposed>,
    pub mounts: Vec<Mount>,
    pub tmpfs: Vec<Tmpfs>,
    pub network_mode: Option<NetworkMode>,
    pub networks: Vec<Attachment>,
    pub depends_on: Vec<Dependency>,
    pub restart: Restart,
    pub health: Option<Health>,
    pub memory: Option<u64>,
    pub cpu_millis: Option<u32>,
    pub processes: Option<u32>,
    pub shm_size: Option<u64>,
    pub user: Option<String>,
    pub working_dir: Option<String>,
    pub hostname: Option<String>,
    pub platform: Option<String>,
    pub init: bool,
    pub read_only: bool,
    pub stop_grace_period: Option<u32>,
    pub labels: Vec<Label>,
    pub capabilities: Vec<String>,
    pub cap_drop: Vec<String>,
    pub no_new_privileges: bool,
    pub ulimits: Vec<Ulimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvironmentVariable {
    pub name: String,
    pub value: Value,
    pub file: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvFile {
    pub name: String,
    pub missing: bool,
    #[serde(skip)]
    pub secret: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Label {
    pub name: String,
    pub value: Value,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Port {
    pub address: Option<std::net::IpAddr>,
    pub published: Option<u16>,
    pub target: u16,
    pub protocol: Protocol,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exposed {
    pub port: u16,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Volume {
        key: String,
        name: String,
    },
    File {
        name: String,
        secret: bool,
        sha256: Value,
    },
    Content {
        section: Section,
        key: String,
    },
    Folder {
        name: String,
    },
    ServerFolder {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mount {
    pub source: Source,
    pub target: String,
    pub read_only: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tmpfs {
    pub target: String,
    pub size: Option<u64>,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    Bridge,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attachment {
    pub network: String,
    pub name: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    ServiceStarted,
    ServiceHealthy,
    ServiceCompletedSuccessfully,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dependency {
    pub service: String,
    pub condition: Condition,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    No,
    Always,
    OnFailure,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Health {
    pub test: Vec<Value>,
    pub interval: Option<u32>,
    pub timeout: Option<u32>,
    pub start_period: Option<u32>,
    pub start_interval: Option<u32>,
    pub retries: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ulimit {
    pub name: String,
    pub soft: u64,
    pub hard: u64,
}
