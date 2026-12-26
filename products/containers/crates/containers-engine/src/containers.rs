use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::decode::{image_id, or_default, tidied, tidied_list, whole_seconds};
use crate::engine::{Engine, Inspect, Kind};
use crate::error::Error;
use crate::http::{ANSWER_LIMIT, Request};
use crate::logs::{self, LogQuery, Logs, Shape};
use crate::path::{Path, printable};
use crate::wire::Timeouts;

pub(crate) const CONTAINER: &str = "the number or the name of the container";
const NEW_NAME: &str = "the name for the container";
const BODY: &str = "the body of the container";

pub struct Containers<'a> {
    engine: &'a Engine,
    within: Timeouts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Done,
    Already,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Created {
    pub id: String,
    #[serde(default, deserialize_with = "tidied_list")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ContainerSummary {
    pub id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub names: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub image: String,
    #[serde(rename = "ImageID", default, deserialize_with = "image_id")]
    pub image_id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub command: String,
    pub created: i64,
    pub state: String,
    #[serde(default, deserialize_with = "or_default")]
    pub status: String,
    #[serde(default, deserialize_with = "or_default")]
    pub ports: Vec<Port>,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    pub mounts: Vec<Mount>,
    #[serde(rename = "NetworkSettings", default, deserialize_with = "attachments")]
    pub networks: BTreeMap<String, Attachment>,
}

fn attachments<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Attachment>, D::Error> {
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Said {
        #[serde(default, deserialize_with = "or_default")]
        networks: BTreeMap<String, Attachment>,
    }
    or_default(deserializer).map(|said: Said| said.networks)
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Attachment {
    #[serde(rename = "NetworkID", default, deserialize_with = "or_default")]
    pub network_id: String,
    #[serde(rename = "IPAddress", default, deserialize_with = "or_default")]
    pub ip_address: String,
    #[serde(rename = "Aliases", default, deserialize_with = "or_default")]
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Port {
    #[serde(rename = "IP", default, deserialize_with = "or_default")]
    pub ip: String,
    pub private_port: u16,
    pub public_port: Option<u16>,
    #[serde(rename = "Type")]
    pub protocol: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Mount {
    #[serde(rename = "Type", default, deserialize_with = "or_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "or_default")]
    pub name: String,
    #[serde(default, deserialize_with = "or_default")]
    pub source: String,
    #[serde(default, deserialize_with = "or_default")]
    pub destination: String,
    #[serde(rename = "RW")]
    pub writable: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Container {
    pub id: String,
    pub name: String,
    #[serde(rename = "Image", deserialize_with = "image_id")]
    pub image_id: String,
    pub created: String,
    #[serde(default, deserialize_with = "or_default")]
    pub restart_count: i64,
    pub state: ContainerState,
    pub config: ContainerConfig,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ContainerState {
    pub status: String,
    pub running: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub paused: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub restarting: bool,
    #[serde(rename = "OOMKilled", default, deserialize_with = "or_default")]
    pub oom_killed: bool,
    pub pid: i64,
    pub exit_code: i64,
    #[serde(default, deserialize_with = "tidied")]
    pub error: String,
    pub started_at: String,
    pub finished_at: String,
    pub health: Option<Health>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Health {
    #[serde(default, deserialize_with = "or_default")]
    pub status: String,
    #[serde(default, deserialize_with = "or_default")]
    pub failing_streak: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ContainerConfig {
    pub image: String,
    #[serde(default, deserialize_with = "or_default")]
    pub tty: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: i64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub read: String,
    pub cpu_total: u64,
    pub cpu_system: u64,
    pub online_cpus: u64,
    pub memory_usage: u64,
    pub memory_inactive_file: u64,
    pub memory_limit: u64,
    pub pids: u64,
    pub network_received: u64,
    pub network_sent: u64,
    pub block_read: u64,
    pub block_written: u64,
}

impl<'a> Containers<'a> {
    pub(crate) fn new(engine: &'a Engine, within: Timeouts) -> Self {
        Self { engine, within }
    }

    pub fn list(&self, all: bool) -> Result<Vec<ContainerSummary>, Error> {
        let path = self.path().fixed("json").flag("all", all)?;
        let mut listed: Vec<ContainerSummary> = self.engine.read(path, self.within)?;
        for name in listed.iter_mut().flat_map(|container| &mut container.names) {
            bare(name);
        }
        Ok(listed)
    }

    pub fn inspect(&self, id: &str) -> Result<Inspect<Container>, Error> {
        let path = match self.engine.kind() {
            Kind::Docker => self.path(),
            Kind::Podman => Path::libpod().fixed("containers"),
        };
        let path = path.name(CONTAINER, id)?.fixed("json");
        let mut inspect: Inspect<Container> = self.engine.inspect(path, self.within)?;
        bare(&mut inspect.typed.name);
        if !has_health_check(&inspect.raw) {
            inspect.typed.state.health = None;
        }
        Ok(inspect)
    }

    pub fn create(&self, name: &str, body: &Value) -> Result<Created, Error> {
        let Value::Object(fields) = body else {
            return Err(Error::Invalid(BODY));
        };
        if name.is_empty() {
            return Err(Error::Invalid(NEW_NAME));
        }
        let answer = match self.engine.kind() {
            Kind::Docker => {
                let path = self.path().fixed("create").query("name", name)?;
                self.engine
                    .ask(&Request::post(path).with(body), self.within)?
            }
            Kind::Podman => {
                printable(NEW_NAME, name)?;
                if fields.get("name").is_some_and(|said| said != name) {
                    return Err(Error::Invalid(BODY));
                }
                let mut fields = fields.clone();
                fields.insert("name".to_owned(), name.into());
                let path = Path::libpod().fixed("containers").fixed("create");
                let body = Value::Object(fields);
                self.engine
                    .ask(&Request::post(path).with(&body), self.within)?
            }
        };
        answer.body.json(ANSWER_LIMIT)
    }

    pub fn init(&self, id: &str) -> Result<Change, Error> {
        if self.engine.kind() != Kind::Podman {
            return Err(Error::Unsupported("preparing a container without a start"));
        }
        let path = Path::libpod().fixed("containers").name(CONTAINER, id)?;
        self.change(path.fixed("init"))
    }

    pub fn start(&self, id: &str) -> Result<Change, Error> {
        self.change(self.of(id)?.fixed("start"))
    }

    pub fn stop(&self, id: &str, grace: Duration) -> Result<Change, Error> {
        let path = self.of(id)?.fixed("stop");
        self.change(path.query("t", &whole_seconds(grace))?)
    }

    pub fn restart(&self, id: &str, grace: Duration) -> Result<(), Error> {
        let path = self.of(id)?.fixed("restart");
        self.change(path.query("t", &whole_seconds(grace))?)
            .map(drop)
    }

    pub fn unpause(&self, id: &str) -> Result<(), Error> {
        self.change(self.of(id)?.fixed("unpause")).map(drop)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<(), Error> {
        if name.is_empty() {
            return Err(Error::Invalid(NEW_NAME));
        }
        self.change(self.of(id)?.fixed("rename").query("name", name)?)
            .map(drop)
    }

    pub fn remove(&self, id: &str, volumes: bool) -> Result<(), Error> {
        let path = self.of(id)?.flag("v", volumes)?.flag("force", false)?;
        self.engine
            .ask(&Request::delete(path), self.within)
            .map(drop)
    }

    pub fn wait(&self, id: &str) -> Result<Exit, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Said {
            status_code: i64,
            error: Option<Failure>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Failure {
            #[serde(default, deserialize_with = "tidied")]
            message: String,
        }
        let path = self
            .of(id)?
            .fixed("wait")
            .query("condition", "not-running")?;
        let answer = self.engine.ask(&Request::post(path), self.within)?;
        let said: Said = answer.body.json(ANSWER_LIMIT)?;
        Ok(Exit {
            code: said.status_code,
            error: said
                .error
                .map(|failure| failure.message)
                .filter(|message| !message.is_empty()),
        })
    }

    pub fn stats_once(&self, id: &str) -> Result<Stats, Error> {
        let path = self
            .of(id)?
            .fixed("stats")
            .flag("stream", false)?
            .flag("one-shot", true)?;
        let said: SaidStats = self.engine.read(path, self.within)?;
        Ok(said.into())
    }

    pub fn logs(&self, id: &str, query: &LogQuery) -> Result<Logs, Error> {
        let podman = self.engine.kind() == Kind::Podman;
        let path = if podman {
            Path::libpod().fixed("containers").name(CONTAINER, id)?
        } else {
            self.of(id)?
        };
        let path = logs::path(path.fixed("logs"), query)?;
        let tty = self.inspect(id)?.typed.config.tty;
        let answer = self.engine.ask(&Request::get(path), self.within)?;
        let shape = Shape {
            framed: podman || !tty,
            tty,
            stamped: query.timestamps,
        };
        Ok(Logs::new(answer.body, shape, self.within.read))
    }

    fn path(&self) -> Path {
        self.engine.path().fixed("containers")
    }

    fn of(&self, id: &str) -> Result<Path, Error> {
        self.path().name(CONTAINER, id)
    }

    fn change(&self, path: Path) -> Result<Change, Error> {
        let answer = self.engine.ask(&Request::post(path), self.within)?;
        Ok(if answer.status == 304 {
            Change::Already
        } else {
            Change::Done
        })
    }
}

fn bare(name: &mut String) {
    if name.starts_with('/') {
        name.remove(0);
    }
}

fn has_health_check(inspected: &Value) -> bool {
    inspected
        .pointer("/Config/Healthcheck/Test/0")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "NONE")
}

#[derive(Deserialize)]
struct SaidStats {
    #[serde(default, deserialize_with = "or_default")]
    read: String,
    #[serde(default, deserialize_with = "or_default")]
    cpu_stats: SaidCpu,
    #[serde(default, deserialize_with = "or_default")]
    memory_stats: SaidMemory,
    #[serde(default, deserialize_with = "or_default")]
    pids_stats: SaidPids,
    #[serde(default, deserialize_with = "or_default")]
    networks: BTreeMap<String, SaidTraffic>,
    #[serde(default, deserialize_with = "or_default")]
    blkio_stats: SaidBlocks,
}

#[derive(Default, Deserialize)]
struct SaidCpu {
    #[serde(default, deserialize_with = "or_default")]
    cpu_usage: SaidCpuUsage,
    #[serde(default, deserialize_with = "or_default")]
    system_cpu_usage: u64,
    #[serde(default, deserialize_with = "or_default")]
    online_cpus: u64,
}

#[derive(Default, Deserialize)]
struct SaidCpuUsage {
    #[serde(default, deserialize_with = "or_default")]
    total_usage: u64,
}

#[derive(Default, Deserialize)]
struct SaidMemory {
    #[serde(default, deserialize_with = "or_default")]
    usage: u64,
    #[serde(default, deserialize_with = "or_default")]
    limit: u64,
    #[serde(default, deserialize_with = "or_default")]
    stats: SaidMemoryDetail,
}

#[derive(Default, Deserialize)]
struct SaidMemoryDetail {
    #[serde(default, deserialize_with = "or_default")]
    inactive_file: u64,
}

#[derive(Default, Deserialize)]
struct SaidPids {
    #[serde(default, deserialize_with = "or_default")]
    current: u64,
}

#[derive(Deserialize)]
struct SaidTraffic {
    rx_bytes: u64,
    tx_bytes: u64,
}

#[derive(Default, Deserialize)]
struct SaidBlocks {
    #[serde(default, deserialize_with = "or_default")]
    io_service_bytes_recursive: Vec<SaidBlock>,
}

#[derive(Deserialize)]
struct SaidBlock {
    op: String,
    value: u64,
}

impl From<SaidStats> for Stats {
    fn from(said: SaidStats) -> Self {
        let traffic = |of: fn(&SaidTraffic) -> u64| {
            said.networks.values().map(of).fold(0, u64::saturating_add)
        };
        let blocks = |op: &str| {
            said.blkio_stats
                .io_service_bytes_recursive
                .iter()
                .filter(|block| block.op.eq_ignore_ascii_case(op))
                .map(|block| block.value)
                .fold(0, u64::saturating_add)
        };
        Self {
            cpu_total: said.cpu_stats.cpu_usage.total_usage,
            cpu_system: said.cpu_stats.system_cpu_usage,
            online_cpus: said.cpu_stats.online_cpus,
            memory_usage: said.memory_stats.usage,
            memory_inactive_file: said.memory_stats.stats.inactive_file,
            memory_limit: said.memory_stats.limit,
            pids: said.pids_stats.current,
            network_received: traffic(|network| network.rx_bytes),
            network_sent: traffic(|network| network.tx_bytes),
            block_read: blocks("read"),
            block_written: blocks("write"),
            read: said.read,
        }
    }
}
