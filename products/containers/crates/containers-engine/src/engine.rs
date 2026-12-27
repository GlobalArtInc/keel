use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::ops::ControlFlow;
use std::path::{Path as FilePath, PathBuf};
use std::time::SystemTime;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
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
const DOCKER_HUB: &str = "docker.io";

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

#[derive(Debug)]
pub struct Greeted {
    socket: PathBuf,
    listener: Result<Option<u32>, Error>,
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
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SaidRegistries {
    registry_config: Option<DockerRegistries>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerRegistries {
    index_configs: Option<BTreeMap<String, DockerRegistry>>,
    #[serde(rename = "InsecureRegistryCIDRs")]
    insecure_ranges: Option<Vec<String>>,
    #[serde(default, deserialize_with = "none_when_null")]
    mirrors: Option<Vec<String>>,
}

fn none_when_null<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    or_default(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DockerRegistry {
    secure: Option<bool>,
}

impl DockerRegistries {
    fn insecure(self) -> Option<Vec<String>> {
        let mirrors = self.mirrors?;
        let ranges = self.insecure_ranges?;
        let mut found = Vec::new();
        for (name, registry) in self.index_configs? {
            if !registry.secure? {
                found.push(name);
            }
        }
        let verified = mirrors
            .iter()
            .all(|mirror| is_verified(mirror, &found, &ranges));
        if !verified && !found.iter().any(|name| name == DOCKER_HUB) {
            found.push(DOCKER_HUB.to_owned());
        }
        found.extend(ranges);
        Some(found.iter().map(|name| plain(name)).collect())
    }
}

fn is_verified(mirror: &str, insecure: &[String], ranges: &[String]) -> bool {
    let Some((address, host)) = tls_address(mirror) else {
        return false;
    };
    let in_reach = |range: &String| match (Range::parse(range), host) {
        (None, _) => true,
        (Some(range), Host::Ip(ip)) => range.contains(ip),
        (Some(range), Host::Name) => !range.is_loopback(),
    };
    !insecure.iter().any(|name| name == address) && !ranges.iter().any(in_reach)
}

#[derive(Clone, Copy)]
enum Host {
    Name,
    Ip(IpAddr),
}

fn tls_address(mirror: &str) -> Option<(&str, Host)> {
    let (scheme, rest) = mirror.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let address = rest.split('/').next()?;
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
        _ => (address, None),
    };
    if port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return None;
    }
    if let Some(ip) = host.strip_prefix('[') {
        let ip: Ipv6Addr = ip.strip_suffix(']')?.parse().ok()?;
        return Some((address, Host::Ip(ip.to_canonical())));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some((address, Host::Ip(ip)));
    }
    let is_name = !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte));
    is_name.then_some((address, Host::Name))
}

struct Range {
    base: IpAddr,
    length: u32,
}

impl Range {
    fn parse(text: &str) -> Option<Self> {
        let (base, length) = text.split_once('/')?;
        let base: IpAddr = base.parse().ok()?;
        let length: u32 = length.parse().ok()?;
        let longest = if base.is_ipv4() { 32 } else { 128 };
        (base == base.to_canonical() && length <= longest).then_some(Self { base, length })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.base, ip) {
            (IpAddr::V4(base), IpAddr::V4(ip)) => {
                (u32::from(base) ^ u32::from(ip)).leading_zeros() >= self.length
            }
            (IpAddr::V6(base), IpAddr::V6(ip)) => {
                (u128::from(base) ^ u128::from(ip)).leading_zeros() >= self.length
            }
            _ => false,
        }
    }

    fn is_loopback(&self) -> bool {
        let shortest = if self.base.is_ipv4() { 8 } else { 128 };
        self.base.is_loopback() && self.length >= shortest
    }
}

#[derive(Deserialize)]
struct SaidPodmanInfo {
    store: PodmanStore,
}

#[derive(Deserialize)]
struct SaidPodmanRegistries {
    registries: Option<BTreeMap<String, PodmanRegistry>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PodmanRegistry {
    #[serde(deserialize_with = "a_list_of_names")]
    Search(()),
    #[serde(rename_all = "PascalCase")]
    Configured {
        insecure: Option<bool>,
        mirrors: Option<Vec<PodmanMirror>>,
    },
}

fn a_list_of_names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    Vec::<String>::deserialize(deserializer).map(drop)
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

impl Greeted {
    pub fn socket(&self) -> &FilePath {
        &self.socket
    }

    pub fn listener(&self) -> Result<Option<u32>, Error> {
        self.listener.clone()
    }

    pub fn agree(self, within: Timeouts) -> Result<Engine, Error> {
        let version = Request::get(Path::unversioned().fixed("version"));
        let said: SaidVersion = exchange(&self.socket, &version, Patience::WholeAnswer, within)?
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
        Ok(Engine {
            socket: self.socket,
            kind,
            version: plain(&said.version),
            api: newest.min(NEWEST_API),
        })
    }
}

impl Engine {
    pub fn connect(socket: impl AsRef<FilePath>, within: Timeouts) -> Result<Self, Error> {
        Self::greet(socket, within)?.agree(within)
    }

    pub fn greet(socket: impl AsRef<FilePath>, within: Timeouts) -> Result<Greeted, Error> {
        let socket = socket.as_ref();
        let ping = Request::get(Path::unversioned().fixed("_ping"));
        let answer = exchange(socket, &ping, Patience::WholeAnswer, within)?;
        Ok(Greeted {
            socket: socket.to_owned(),
            listener: answer.body.listener(),
        })
    }

    pub fn socket(&self) -> &FilePath {
        &self.socket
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
        let root_dir = match self.kind {
            Kind::Podman => {
                let podman: SaidPodmanInfo = self.read(Path::libpod().fixed("info"), within)?;
                podman.store.graph_root
            }
            Kind::Docker => said.docker_root_dir,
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
        })
    }

    pub fn insecure_registries(&self, within: Timeouts) -> Result<Option<Vec<String>>, Error> {
        Ok(match self.kind {
            Kind::Podman => {
                let said: SaidPodmanRegistries = self.read(Path::libpod().fixed("info"), within)?;
                said.registries.and_then(insecure_in_podman)
            }
            Kind::Docker => {
                let said: SaidRegistries = self.read(self.path().fixed("info"), within)?;
                said.registry_config.and_then(DockerRegistries::insecure)
            }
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
