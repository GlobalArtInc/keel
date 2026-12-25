use std::collections::BTreeMap;
use std::fmt;
use std::ops::ControlFlow;
use std::path::{Path as FilePath, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::containers::Containers;
use crate::decode::Ending;
use crate::decode::or_default;
use crate::error::{Error, plain};
use crate::events::{self, EngineEvent};
use crate::exec::Exec;
use crate::http::{ANSWER_LIMIT, Answer, INSPECT_LIMIT, Request, exchange};
use crate::images::Images;
use crate::networks::Networks;
use crate::path::Path;
use crate::volumes::Volumes;
use crate::wire::{Patience, Timeouts};

const OLDEST_API: ApiVersion = ApiVersion::new(1, 41);
const NEWEST_API: ApiVersion = ApiVersion::new(1, 51);
const OLDEST_PODMAN: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Docker,
    Podman,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiVersion {
    major: u16,
    minor: u16,
}

impl ApiVersion {
    pub(crate) const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }

    fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        Some(Self::new(major.parse().ok()?, minor.parse().ok()?))
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[derive(Clone, Debug)]
pub struct Engine {
    socket: PathBuf,
    kind: Kind,
    version: String,
    api: ApiVersion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: Kind,
    pub version: String,
    pub api: ApiVersion,
    pub storage_driver: String,
    pub containerd_images: bool,
    pub root_dir: String,
    pub security_options: Vec<String>,
    pub userns_remap: bool,
    pub rootless: bool,
    pub cgroup_version: String,
    pub cgroup_driver: String,
    pub memory_total: i64,
    pub insecure_registries: Option<Vec<String>>,
}

#[derive(Clone)]
pub struct Inspect<T> {
    pub typed: T,
    pub raw: Value,
}

impl<T: fmt::Debug> fmt::Debug for Inspect<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inspect")
            .field("typed", &self.typed)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SaidVersion {
    version: String,
    api_version: String,
    #[serde(rename = "MinAPIVersion")]
    min_api_version: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    components: Vec<Component>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Component {
    name: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SaidInfo {
    #[serde(default, deserialize_with = "or_default")]
    driver: String,
    #[serde(default, deserialize_with = "or_default")]
    driver_status: Vec<(String, String)>,
    docker_root_dir: String,
    #[serde(default, deserialize_with = "or_default")]
    security_options: Vec<String>,
    #[serde(default, deserialize_with = "or_default")]
    cgroup_version: String,
    #[serde(default, deserialize_with = "or_default")]
    cgroup_driver: String,
    mem_total: i64,
    registry_config: Option<DockerRegistries>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerRegistries {
    index_configs: Option<BTreeMap<String, DockerRegistry>>,
    #[serde(rename = "InsecureRegistryCIDRs")]
    insecure_ranges: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerRegistry {
    secure: Option<bool>,
}

impl DockerRegistries {
    fn insecure(self) -> Option<Vec<String>> {
        let mut found = Vec::new();
        for (name, registry) in self.index_configs? {
            if !registry.secure? {
                found.push(plain(&name));
            }
        }
        found.extend(self.insecure_ranges?.iter().map(|range| plain(range)));
        Some(found)
    }
}

#[derive(Deserialize)]
struct SaidPodmanInfo {
    store: PodmanStore,
    registries: Option<BTreeMap<String, PodmanRegistry>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PodmanRegistry {
    Search(Vec<String>),
    #[serde(rename_all = "PascalCase")]
    Configured {
        insecure: Option<bool>,
        mirrors: Option<Vec<PodmanMirror>>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PodmanMirror {
    insecure: Option<bool>,
}

fn insecure_in_podman(registries: BTreeMap<String, PodmanRegistry>) -> Option<Vec<String>> {
    let mut found = Vec::new();
    for (name, registry) in registries {
        let PodmanRegistry::Configured { insecure, mirrors } = registry else {
            continue;
        };
        let mut without_tls = insecure?;
        for mirror in mirrors.unwrap_or_default() {
            without_tls |= mirror.insecure?;
        }
        if without_tls {
            found.push(plain(&name));
        }
    }
    Some(found)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PodmanStore {
    graph_root: String,
}

impl Engine {
    pub fn connect(socket: impl AsRef<FilePath>, within: Timeouts) -> Result<Self, Error> {
        let socket = socket.as_ref();
        let ping = Request::get(Path::unversioned().fixed("_ping"));
        exchange(socket, &ping, Patience::WholeAnswer, within)?;
        let version = Request::get(Path::unversioned().fixed("version"));
        let said: SaidVersion = exchange(socket, &version, Patience::WholeAnswer, within)?
            .body
            .json(ANSWER_LIMIT)?;

        let named = |name: &str| said.components.iter().find(|part| part.name == name);
        let kind = match (named("Podman Engine"), named("Engine")) {
            (Some(podman), _) => {
                let major = podman.version.split('.').next();
                let major: u32 =
                    major
                        .and_then(|major| major.parse().ok())
                        .ok_or(Error::unread(
                            "the engine does not name its version in a known form",
                        ))?;
                if major < OLDEST_PODMAN {
                    return Err(too_old(&podman.version));
                }
                Kind::Podman
            }
            (None, Some(_)) => Kind::Docker,
            (None, None) => {
                return Err(Error::unread("the engine is neither Docker nor Podman"));
            }
        };

        const UNKNOWN: Error = Error::Broken {
            sent: true,
            reason: "the engine names no version of its API",
        };
        let newest = ApiVersion::parse(&said.api_version).ok_or(UNKNOWN)?;
        if newest < OLDEST_API {
            return Err(too_old(&said.version));
        }
        if let Some(oldest) = &said.min_api_version
            && ApiVersion::parse(oldest).ok_or(UNKNOWN)? > NEWEST_API
        {
            return Err(Error::unread("the engine no longer speaks API 1.51"));
        }
        Ok(Self {
            socket: socket.to_owned(),
            kind,
            version: plain(&said.version),
            api: newest.min(NEWEST_API),
        })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn api(&self) -> ApiVersion {
        self.api
    }

    pub fn containers(&self, within: Timeouts) -> Containers<'_> {
        Containers::new(self, within)
    }

    pub fn exec(&self, within: Timeouts) -> Exec<'_> {
        Exec::new(self, within)
    }

    pub fn images(&self, within: Timeouts) -> Images<'_> {
        Images::new(self, within)
    }

    pub fn volumes(&self, within: Timeouts) -> Volumes<'_> {
        Volumes::new(self, within)
    }

    pub fn networks(&self, within: Timeouts) -> Networks<'_> {
        Networks::new(self, within)
    }

    pub fn info(&self, within: Timeouts) -> Result<Info, Error> {
        let said: SaidInfo = self.read(self.path().fixed("info"), within)?;
        let (root_dir, insecure_registries) = match self.kind {
            Kind::Podman => {
                let podman: SaidPodmanInfo = self.read(Path::libpod().fixed("info"), within)?;
                let insecure = podman.registries.and_then(insecure_in_podman);
                (podman.store.graph_root, insecure)
            }
            Kind::Docker => {
                let insecure = said.registry_config.and_then(DockerRegistries::insecure);
                (said.docker_root_dir, insecure)
            }
        };
        let has = |option: &str| {
            said.security_options
                .iter()
                .any(|said| said.split(',').any(|part| part == option))
        };
        Ok(Info {
            kind: self.kind,
            version: self.version.clone(),
            api: self.api,
            containerd_images: said
                .driver_status
                .iter()
                .any(|(_, value)| value.starts_with("io.containerd.snapshotter.")),
            userns_remap: has("name=userns"),
            rootless: has("name=rootless"),
            storage_driver: said.driver,
            root_dir,
            security_options: said.security_options,
            cgroup_version: said.cgroup_version,
            cgroup_driver: said.cgroup_driver,
            memory_total: said.mem_total,
            insecure_registries,
        })
    }

    pub fn events(
        &self,
        within: Timeouts,
        since: Option<SystemTime>,
        on_event: &mut dyn FnMut(EngineEvent) -> ControlFlow<()>,
    ) -> Result<Ending, Error> {
        events::follow(self, within, since, on_event)
    }

    pub(crate) fn path(&self) -> Path {
        Path::compat(self.api)
    }

    pub(crate) fn ask(&self, request: &Request<'_>, within: Timeouts) -> Result<Answer, Error> {
        exchange(&self.socket, request, Patience::WholeAnswer, within)
    }

    pub(crate) fn listen(
        &self,
        request: &Request<'_>,
        patience: Patience,
        within: Timeouts,
    ) -> Result<Answer, Error> {
        exchange(&self.socket, request, patience, within)
    }

    pub(crate) fn read<T: DeserializeOwned>(
        &self,
        path: Path,
        within: Timeouts,
    ) -> Result<T, Error> {
        self.ask(&Request::get(path), within)?
            .body
            .json(ANSWER_LIMIT)
    }

    pub(crate) fn inspect<T: DeserializeOwned>(
        &self,
        path: Path,
        within: Timeouts,
    ) -> Result<Inspect<T>, Error> {
        let raw: Value = self
            .ask(&Request::get(path), within)?
            .body
            .json(INSPECT_LIMIT)?;
        let typed = T::deserialize(&raw)
            .map_err(|_| Error::unread("the answer is not the JSON the call returns"))?;
        Ok(Inspect { typed, raw })
    }
}

fn too_old(version: &str) -> Error {
    Error::TooOld {
        version: plain(version),
    }
}
