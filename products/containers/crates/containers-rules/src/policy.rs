use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

use serde_json::{Map, Value};

use crate::names::{CapabilityName, Folder, LabelName, Name, Registry, is_plain_path, within};

pub const IDS_PER_CONTAINER: u32 = 65_536;
pub const SITE_USERS: &str = "site_users";
pub const RESERVED_NETWORKS: [&str; 5] = ["bridge", "default", "host", "none", "podman"];

const NEVER_TRUSTED_NETWORKS: [&str; 3] = ["default", "host", "none"];

pub(crate) const CLOSED_LABELS: [&str; 2] = ["io.containers.", "PODMAN_SYSTEMD_UNIT"];

const DEFAULT_STACKS: &str = "/srv/containers";
const GIB: u64 = 1 << 30;
const DEFAULT_MEMORY_MAX: u64 = 8 * GIB;
const DEFAULT_MIN_FREE: u64 = 10 * GIB;
const DEFAULT_IDS: IdRange = IdRange {
    from: 700_000_000,
    to: 968_435_455,
};
const SIZE_UNITS: [(&str, u64); 3] = [("MiB", 1 << 20), ("GiB", GIB), ("TiB", 1 << 40)];
const CAPABILITY_PREFIX: &str = "cap:";
const KEEL_STATE: &str = "/var/lib/keel";
const CLOSED_FOLDERS: [&str; 22] = [
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/opt/containerd",
    "/opt/keel",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/lib/containerd",
    "/var/lib/containers",
    "/var/lib/docker",
    KEEL_STATE,
    "/var/run",
];

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PolicyError {
    #[error("the class containers is not a map")]
    NotAMap,
    #[error("the class containers has an unknown field {0}")]
    UnknownField(String),
    #[error("the class containers has no field {0}; keel containers setup writes it")]
    Missing(&'static str),
    #[error("{field} is not {expected}")]
    Value {
        field: String,
        expected: &'static str,
    },
    #[error("{field} is {path}, which is inside {closed} or holds it")]
    ClosedFolder {
        field: String,
        path: String,
        closed: &'static str,
    },
    #[error("{field} is {path}, which is inside the folder of the stacks {stacks} or holds it")]
    FolderOfStacks {
        field: String,
        path: String,
        stacks: String,
    },
    #[error("folders.{inner} is {inner_path}, which is folders.{outer} {outer_path} or inside it")]
    NestedFolders {
        outer: Name,
        outer_path: String,
        inner: Name,
        inner_path: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineChoice {
    Auto,
    Docker,
    Podman,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedIds {
    Refuse,
    Accept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registries {
    Any,
    Listed(BTreeSet<Registry>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtraCapability {
    AuditWrite,
    IpcLock,
    NetRaw,
    Setfcap,
    SysNice,
}

impl ExtraCapability {
    const ALL: [Self; 5] = [
        Self::AuditWrite,
        Self::IpcLock,
        Self::NetRaw,
        Self::Setfcap,
        Self::SysNice,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuditWrite => "AUDIT_WRITE",
            Self::IpcLock => "IPC_LOCK",
            Self::NetRaw => "NET_RAW",
            Self::Setfcap => "SETFCAP",
            Self::SysNice => "SYS_NICE",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|extra| extra.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    from: u32,
    to: u32,
}

impl Span {
    pub fn new(from: u32, to: u32) -> Option<Self> {
        (from <= to).then_some(Self { from, to })
    }

    pub fn counted(from: u32, count: u32) -> Option<Self> {
        let to = from.checked_add(count.checked_sub(1)?)?;
        Some(Self { from, to })
    }

    pub fn from(self) -> u32 {
        self.from
    }

    pub fn to(self) -> u32 {
        self.to
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdRange {
    from: u32,
    to: u32,
}

impl IdRange {
    pub fn from(self) -> u32 {
        self.from
    }

    pub fn to(self) -> u32 {
        self.to
    }

    pub fn slots(self) -> u32 {
        (self.to - self.from) / IDS_PER_CONTAINER + 1
    }

    pub fn slot(self, number: u32) -> Option<ContainerIds> {
        (number < self.slots()).then(|| ContainerIds {
            first: self.from + number * IDS_PER_CONTAINER,
        })
    }

    pub fn recorded(self, first: u32) -> Option<ContainerIds> {
        let offset = first.checked_sub(self.from)?;
        if offset % IDS_PER_CONTAINER != 0 {
            return None;
        }
        self.slot(offset / IDS_PER_CONTAINER)
    }

    pub fn overlap(self, taken: &[Span]) -> Option<Span> {
        taken
            .iter()
            .copied()
            .find(|span| span.from <= self.to && self.from <= span.to)
    }

    fn holds(self) -> bool {
        self.from >= IDS_PER_CONTAINER
            && self.to > self.from
            && self.to < u32::MAX
            && (self.to - self.from + 1).is_multiple_of(IDS_PER_CONTAINER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContainerIds {
    first: u32,
}

impl ContainerIds {
    pub fn first(self) -> u32 {
        self.first
    }

    pub fn count(self) -> u32 {
        IDS_PER_CONTAINER
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    engine: EngineChoice,
    shared_ids: SharedIds,
    stacks: String,
    folders: BTreeMap<Name, String>,
    site_address: IpAddr,
    panel_addresses: BTreeSet<IpAddr>,
    memory_max: u64,
    min_free: u64,
    id_range: IdRange,
    site_users: Span,
    registries: Registries,
    labels: Vec<LabelName>,
    trusted_networks: BTreeSet<Name>,
    allow: BTreeSet<ExtraCapability>,
}

impl Policy {
    fn plain(site_users: Span) -> Self {
        Self {
            engine: EngineChoice::Auto,
            shared_ids: SharedIds::Refuse,
            stacks: DEFAULT_STACKS.to_owned(),
            folders: BTreeMap::new(),
            site_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            panel_addresses: BTreeSet::new(),
            memory_max: DEFAULT_MEMORY_MAX,
            min_free: DEFAULT_MIN_FREE,
            id_range: DEFAULT_IDS,
            site_users,
            registries: Registries::Any,
            labels: Vec::new(),
            trusted_networks: BTreeSet::new(),
            allow: BTreeSet::new(),
        }
    }

    pub fn parse(section: &Value) -> Result<Self, PolicyError> {
        let fields = section.as_object().ok_or(PolicyError::NotAMap)?;
        let users = fields
            .get(SITE_USERS)
            .ok_or(PolicyError::Missing(SITE_USERS))?;
        let mut policy = Self::plain(site_users(SITE_USERS, users)?);
        for (field, value) in fields {
            match field.as_str() {
                SITE_USERS => {}
                "engine" => policy.engine = engine(field, value)?,
                "shared_ids" => policy.shared_ids = shared_ids(field, value)?,
                "stacks" => policy.stacks = folder_path(field, value)?,
                "folders" => policy.folders = folders(field, value)?,
                "site_address" => policy.site_address = site_address(field, value)?,
                "panel_addresses" => policy.panel_addresses = each(field, value, panel_address)?,
                "memory_max" => policy.memory_max = size(field, value)?,
                "min_free" => policy.min_free = size(field, value)?,
                "id_range" => policy.id_range = id_range(field, value)?,
                "registries" => policy.registries = registries(field, value)?,
                "labels" => policy.labels = each(field, value, label)?,
                "trusted_networks" => policy.trusted_networks = each(field, value, network)?,
                "allow" => policy.allow = each(field, value, capability)?,
                _ => return Err(PolicyError::UnknownField(field.clone())),
            }
        }
        policy.keeps_folders_apart()?;
        Ok(policy)
    }

    pub fn engine(&self) -> EngineChoice {
        self.engine
    }

    pub fn shared_ids(&self) -> SharedIds {
        self.shared_ids
    }

    pub fn stacks(&self) -> &str {
        &self.stacks
    }

    pub fn folders(&self) -> &BTreeMap<Name, String> {
        &self.folders
    }

    pub fn folder(&self, folder: &Folder) -> Option<String> {
        match &folder.stack {
            Some(stack) => Some(format!("{}/{stack}/{}", self.stacks, folder.folder)),
            None => self.folders.get(&folder.folder).cloned(),
        }
    }

    pub fn site_address(&self) -> IpAddr {
        self.site_address
    }

    pub fn panel_addresses(&self) -> &BTreeSet<IpAddr> {
        &self.panel_addresses
    }

    pub fn memory_max(&self) -> u64 {
        self.memory_max
    }

    pub fn min_free(&self) -> u64 {
        self.min_free
    }

    pub fn id_range(&self) -> IdRange {
        self.id_range
    }

    pub fn site_users(&self) -> Span {
        self.site_users
    }

    pub fn registries(&self) -> &Registries {
        &self.registries
    }

    pub fn labels(&self) -> &[LabelName] {
        &self.labels
    }

    pub fn trusted_networks(&self) -> &BTreeSet<Name> {
        &self.trusted_networks
    }

    pub fn allow(&self) -> &BTreeSet<ExtraCapability> {
        &self.allow
    }

    fn keeps_folders_apart(&self) -> Result<(), PolicyError> {
        for (name, path) in &self.folders {
            if within(path, &self.stacks) || within(&self.stacks, path) {
                return Err(PolicyError::FolderOfStacks {
                    field: format!("folders.{name}"),
                    path: path.clone(),
                    stacks: self.stacks.clone(),
                });
            }
        }
        for (outer, outer_path) in &self.folders {
            for (inner, inner_path) in &self.folders {
                if inner != outer && within(inner_path, outer_path) {
                    return Err(PolicyError::NestedFolders {
                        outer: outer.clone(),
                        outer_path: outer_path.clone(),
                        inner: inner.clone(),
                        inner_path: inner_path.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

fn wrong(field: &str, expected: &'static str) -> PolicyError {
    PolicyError::Value {
        field: field.to_owned(),
        expected,
    }
}

fn text<'a>(field: &str, value: &'a Value, expected: &'static str) -> Result<&'a str, PolicyError> {
    value.as_str().ok_or_else(|| wrong(field, expected))
}

fn map<'a>(field: &str, value: &'a Value) -> Result<&'a Map<String, Value>, PolicyError> {
    value.as_object().ok_or_else(|| wrong(field, "a map"))
}

fn each<T, List: FromIterator<T>>(
    field: &str,
    value: &Value,
    read: fn(&str, &Value) -> Result<T, PolicyError>,
) -> Result<List, PolicyError> {
    value
        .as_array()
        .ok_or_else(|| wrong(field, "a list"))?
        .iter()
        .enumerate()
        .map(|(place, item)| read(&format!("{field}[{place}]"), item))
        .collect()
}

fn engine(field: &str, value: &Value) -> Result<EngineChoice, PolicyError> {
    match value.as_str() {
        Some("auto") => Ok(EngineChoice::Auto),
        Some("docker") => Ok(EngineChoice::Docker),
        Some("podman") => Ok(EngineChoice::Podman),
        _ => Err(wrong(field, "auto, docker or podman")),
    }
}

fn shared_ids(field: &str, value: &Value) -> Result<SharedIds, PolicyError> {
    match value.as_str() {
        Some("refuse") => Ok(SharedIds::Refuse),
        Some("accept") => Ok(SharedIds::Accept),
        _ => Err(wrong(field, "refuse or accept")),
    }
}

fn folder_path(field: &str, value: &Value) -> Result<String, PolicyError> {
    const EXPECTED: &str = "an absolute path without empty parts, . and ..";
    let path = text(field, value, EXPECTED)?;
    if !is_plain_path(path) {
        return Err(wrong(field, EXPECTED));
    }
    match closed_folder(path) {
        Some(closed) => Err(PolicyError::ClosedFolder {
            field: field.to_owned(),
            path: path.to_owned(),
            closed,
        }),
        None => Ok(path.to_owned()),
    }
}

fn closed_folder(path: &str) -> Option<&'static str> {
    if path
        .strip_prefix(KEEL_STATE)
        .is_some_and(|rest| rest.starts_with('-'))
    {
        return Some(KEEL_STATE);
    }
    CLOSED_FOLDERS
        .into_iter()
        .find(|closed| within(path, closed) || within(closed, path))
}

fn folders(field: &str, value: &Value) -> Result<BTreeMap<Name, String>, PolicyError> {
    map(field, value)?
        .iter()
        .map(|(name, path)| {
            let field = format!("{field}.{name}");
            let name = Name::new(name).map_err(|_| wrong(&field, "a name of a folder"))?;
            Ok((name, folder_path(&field, path)?))
        })
        .collect()
}

fn address(field: &str, value: &Value, expected: &'static str) -> Result<IpAddr, PolicyError> {
    text(field, value, expected)?
        .parse()
        .map_err(|_| wrong(field, expected))
}

fn site_address(field: &str, value: &Value) -> Result<IpAddr, PolicyError> {
    const EXPECTED: &str = "a private or a loopback address";
    let address = address(field, value, EXPECTED)?;
    if address.is_loopback() || is_private(address) {
        Ok(address)
    } else {
        Err(wrong(field, EXPECTED))
    }
}

fn panel_address(field: &str, value: &Value) -> Result<IpAddr, PolicyError> {
    const EXPECTED: &str = "a private address";
    let address = address(field, value, EXPECTED)?;
    if is_private(address) {
        Ok(address)
    } else {
        Err(wrong(field, EXPECTED))
    }
}

pub fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, ..] = address.octets();
            address.is_private() || (first == 100 && (64..=127).contains(&second))
        }
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

fn size(field: &str, value: &Value) -> Result<u64, PolicyError> {
    const EXPECTED: &str = "a size such as 512MiB, 8GiB or 1TiB";
    let text = text(field, value, EXPECTED)?;
    SIZE_UNITS
        .into_iter()
        .find_map(|(unit, bytes)| Some((text.strip_suffix(unit)?, bytes)))
        .filter(|(number, _)| {
            number.bytes().all(|byte| byte.is_ascii_digit()) && !number.starts_with('0')
        })
        .and_then(|(number, bytes)| number.parse::<u64>().ok()?.checked_mul(bytes))
        .filter(|size| i64::try_from(*size).is_ok())
        .ok_or_else(|| wrong(field, EXPECTED))
}

fn id_range(field: &str, value: &Value) -> Result<IdRange, PolicyError> {
    const EXPECTED: &str =
        "a range { from, to } above 65535 and below 4294967295 whose length divides by 65536";
    let (from, to) = ends(field, value, EXPECTED)?;
    let range = IdRange { from, to };
    if range.holds() {
        Ok(range)
    } else {
        Err(wrong(field, EXPECTED))
    }
}

fn site_users(field: &str, value: &Value) -> Result<Span, PolicyError> {
    const EXPECTED: &str = "a range { from, to } above 0 and below 4294967295";
    let (from, to) = ends(field, value, EXPECTED)?;
    Span::new(from, to)
        .filter(|_| from > 0 && to < u32::MAX)
        .ok_or_else(|| wrong(field, EXPECTED))
}

fn ends(field: &str, value: &Value, expected: &'static str) -> Result<(u32, u32), PolicyError> {
    let mut ends = [None, None];
    for (name, end) in map(field, value)? {
        let place = match name.as_str() {
            "from" => 0,
            "to" => 1,
            _ => return Err(PolicyError::UnknownField(format!("{field}.{name}"))),
        };
        ends[place] = end.as_u64().and_then(|end| u32::try_from(end).ok());
    }
    match ends {
        [Some(from), Some(to)] => Ok((from, to)),
        _ => Err(wrong(field, expected)),
    }
}

fn registries(field: &str, value: &Value) -> Result<Registries, PolicyError> {
    match value {
        Value::String(any) if any == "any" => Ok(Registries::Any),
        Value::Array(_) => each(field, value, registry).map(Registries::Listed),
        _ => Err(wrong(field, "any or a list of registries")),
    }
}

fn registry(field: &str, value: &Value) -> Result<Registry, PolicyError> {
    const EXPECTED: &str = "a registry outside this server, such as docker.io";
    Registry::new(text(field, value, EXPECTED)?)
        .ok()
        .filter(|registry| !crate::images::is_local(registry))
        .ok_or_else(|| wrong(field, EXPECTED))
}

fn label(field: &str, value: &Value) -> Result<LabelName, PolicyError> {
    const EXPECTED: &str =
        "the beginning of the name of a label, apart from io.containers. and PODMAN_SYSTEMD_UNIT";
    LabelName::new(text(field, value, EXPECTED)?)
        .ok()
        .filter(|label| {
            !CLOSED_LABELS.iter().any(|closed| {
                closed.starts_with(label.as_str()) || label.as_str().starts_with(closed)
            })
        })
        .ok_or_else(|| wrong(field, EXPECTED))
}

fn network(field: &str, value: &Value) -> Result<Name, PolicyError> {
    const EXPECTED: &str = "a name of a network";
    Name::new(text(field, value, EXPECTED)?)
        .ok()
        .filter(|network| !NEVER_TRUSTED_NETWORKS.contains(&network.as_str()))
        .ok_or_else(|| wrong(field, EXPECTED))
}

fn capability(field: &str, value: &Value) -> Result<ExtraCapability, PolicyError> {
    const EXPECTED: &str = "cap: with SETFCAP, NET_RAW, AUDIT_WRITE, IPC_LOCK or SYS_NICE";
    text(field, value, EXPECTED)?
        .strip_prefix(CAPABILITY_PREFIX)
        .and_then(ExtraCapability::named)
        .ok_or_else(|| wrong(field, EXPECTED))
}

pub(crate) fn bare_capability(name: &CapabilityName) -> &str {
    let name = name.as_str();
    name.strip_prefix("CAP_").unwrap_or(name)
}
