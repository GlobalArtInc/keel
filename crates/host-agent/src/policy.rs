use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::software::catalogue;

const DEFAULT_SYSTEMCTL: &str = "systemctl";
const DEFAULT_GETENT: &str = "getent";
const DEFAULT_USERADD: &str = "useradd";
const DEFAULT_USERDEL: &str = "userdel";
const DEFAULT_GROUPADD: &str = "groupadd";
const DEFAULT_GROUPDEL: &str = "groupdel";
const DEFAULT_USERMOD: &str = "usermod";
const DEFAULT_SHELLS: &str = "/etc/shells";
const DEFAULT_APT_GET: &str = "apt-get";
const DEFAULT_DPKG_QUERY: &str = "dpkg-query";
const DEFAULT_APT_CACHE: &str = "apt-cache";
const DEFAULT_DPKG: &str = "dpkg";
const DEFAULT_SYSTEMD_RUN: &str = "systemd-run";
const DEFAULT_SOFTWARE_DIR: &str = "/var/lib/keel-software";
const DEFAULT_AGENT_DIR: &str = "/var/lib/keel-agent";
const DEFAULT_RUNUSER: &str = "runuser";
const DEFAULT_PG_CREATECLUSTER: &str = "pg_createcluster";
const DEFAULT_PG_LSCLUSTERS: &str = "pg_lsclusters";
const DEFAULT_SYSTEMD_TMPFILES: &str = "systemd-tmpfiles";
const DEFAULT_SYSTEM_ROOT: &str = "/";
const DEFAULT_SETPRIV: &str = "setpriv";
const DEFAULT_POSTGRESQL_BIN: &str = "/usr/lib/postgresql/17/bin";
const DEFAULT_POSTGRESQL_SOCKET: &str = "/run/keel-panel-pg";
const DEFAULT_SETQUOTA: &str = "setquota";
const DEFAULT_REPQUOTA: &str = "repquota";
const DEFAULT_CRON_DIR: &str = "/etc/cron.d";
const DEFAULT_CRON_SPOOL: &str = "/var/spool/cron/crontabs";
const BARE_FROM: u32 = 1000;
const ACCOUNT_NAME_LIMIT: usize = 32;
const OVERFLOW_IDS: [u32; 2] = [65534, 65535];
const DEFAULT_KILL: &str = "kill";
pub(crate) const DEFAULT_KEEL: &str = "/proc/self/exe";
const DEFAULT_JOURNALCTL: &str = "journalctl";
const DEFAULT_JOBS: &str = "/var/lib/keel-agent/jobs";
const DEFAULT_CREDENTIALS: &str = "/run/keel-agent/credentials";
const DEFAULT_UNITS: &str = "/run/systemd/system";
const DEFAULT_JOB_SOCKETS: [&str; 1] = ["/run/keel-link"];
const VERSION_WILDCARD: char = '*';
const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
const MAX_TIMEOUT_SECONDS: u64 = 24 * 60 * 60;
const ANSWER_MARGIN_SECONDS: u64 = 60;
const MEBIBYTE: u64 = 1024 * 1024;
const DEFAULT_DOWNLOAD_MB: u64 = 10 * 1024;
const MAX_DOWNLOAD_MB: u64 = 1024 * 1024;
const PACKAGE_NAME_LIMIT: usize = 128;

pub(crate) mod tool {
    pub(crate) const SYSTEMCTL: &str = "systemctl";
    pub(crate) const GETENT: &str = "getent";
    pub(crate) const USERADD: &str = "useradd";
    pub(crate) const USERDEL: &str = "userdel";
    pub(crate) const GROUPADD: &str = "groupadd";
    pub(crate) const GROUPDEL: &str = "groupdel";
    pub(crate) const USERMOD: &str = "usermod";
    pub(crate) const APT_GET: &str = "apt_get";
    pub(crate) const DPKG_QUERY: &str = "dpkg_query";
    pub(crate) const APT_CACHE: &str = "apt_cache";
    pub(crate) const SETQUOTA: &str = "setquota";
    pub(crate) const REPQUOTA: &str = "repquota";
    pub(crate) const KILL: &str = "kill";
    pub(crate) const KEEL: &str = "keel";
    pub(crate) const SYSTEMD_RUN: &str = "systemd_run";
    pub(crate) const JOURNALCTL: &str = "journalctl";
    pub(crate) const RUNUSER: &str = "runuser";
    pub(crate) const PG_CREATECLUSTER: &str = "pg_createcluster";
    pub(crate) const PG_LSCLUSTERS: &str = "pg_lsclusters";
    pub(crate) const SYSTEMD_TMPFILES: &str = "systemd_tmpfiles";

    pub(super) const RUN: [&str; 20] = [
        SYSTEMCTL,
        GETENT,
        USERADD,
        USERDEL,
        GROUPADD,
        GROUPDEL,
        USERMOD,
        APT_GET,
        DPKG_QUERY,
        APT_CACHE,
        SETQUOTA,
        REPQUOTA,
        KILL,
        KEEL,
        SYSTEMD_RUN,
        JOURNALCTL,
        RUNUSER,
        PG_CREATECLUSTER,
        PG_LSCLUSTERS,
        SYSTEMD_TMPFILES,
    ];
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error("could not read the policy {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the policy is not valid: {0}")]
    Parse(#[source] serde_yaml_ng::Error),
    #[error("the file root {root} is not an absolute path: {path}")]
    RelativeRoot { root: String, path: PathBuf },
    #[error("the service {0} is not a unit name")]
    ServiceName(String),
    #[error("the check {check} has no command")]
    EmptyCheck { check: String },
    #[error("exec_allow carries an empty entry")]
    EmptyExecAllow,
    #[error("the product {product} names an empty {prefix}")]
    EmptyPrefix { product: String, prefix: String },
    #[error("the user_prefix {prefix} of the product {product} is not a prefix of an account name")]
    UserPrefix { product: String, prefix: String },
    #[error("the account root {root} of the product {product} is not a file root")]
    AccountRoot { product: String, root: String },
    #[error(
        "the product {product} names account_roots but no user_prefix, and the files of an account root are named after the accounts that the user_prefix names"
    )]
    AccountRootsWithoutPrefix { product: String },
    #[error("uid_range {from}..{to} is not a range above 0 that stays below {max}", max = u32::MAX)]
    UidRange { from: u32, to: u32 },
    #[error("the tool {tool} has an empty path")]
    EmptyTool { tool: &'static str },
    #[error("tools.job_sockets carries {0:?}, which is not an absolute path without . and ..")]
    JobSockets(PathBuf),
    #[error("the plugins root is not an absolute path: {0}")]
    PluginsRoot(PathBuf),
    #[error("the user_prefix {0} of the plugins is not a prefix of an account name")]
    PluginsPrefix(String),
    #[error(
        "the user_prefix {prefix} of the plugins overlaps the user_prefix of the product {product}"
    )]
    PluginsPrefixOverlap { product: String, prefix: String },
    #[error(
        "the timeout {name} is not between 1 and {max} seconds",
        max = MAX_TIMEOUT_SECONDS
    )]
    Timeout { name: String },
    #[error("timeouts names {0}, which is not a check, an entry of exec_allow or a tool")]
    TimeoutTool(String),
    #[error("downloads.file_mb is not between 1 and {max}", max = MAX_DOWNLOAD_MB)]
    DownloadSize,
    #[error("packages.allow carries {0}, which is not a package name")]
    PackageName(String),
    #[error("the product {product} names its accounts bare, which needs a uid_range")]
    BareWithoutRange { product: String },
    #[error(
        "the products {first} and {second} both name their accounts bare, and one uid_range cannot tell their accounts apart"
    )]
    BareTwice { first: String, second: String },
    #[error("the product {product} names home_roots, which only names: bare admits")]
    HomeRootsStrict { product: String },
    #[error(
        "the home root {root} of the product {product} is not a file root, or is one of its account roots"
    )]
    HomeRoot { product: String, root: String },
    #[error("the product {product} names a home_group, which only home_roots admit")]
    HomeGroupWithoutRoots { product: String },
    #[error(
        "the product {product} names its accounts bare, which needs a uid_range from {BARE_FROM} that leaves out 65534 and 65535, not {from}..{to}"
    )]
    BareRange { product: String, from: u32, to: u32 },
    #[error(
        "the home group {group:?} of the product {product} is not the name of a group other than root"
    )]
    HomeGroup { product: String, group: String },
    #[error("reserved carries {0:?}, which is not a user or group name")]
    ReservedName(String),
    #[error("software.allow carries {0:?}, which is not a program of the catalogue")]
    SoftwareName(String),
    #[error("software.deny carries {0:?}, which is not a program of the catalogue")]
    SoftwareDenied(String),
    #[error("the software directory is not an absolute path: {0}")]
    SoftwareDir(PathBuf),
    #[error("the directory of the agent is not an absolute path: {0}")]
    AgentDir(PathBuf),
    #[error("the system root is not an absolute path: {0}")]
    SystemRoot(PathBuf),
    #[error("the socket directory of PostgreSQL for clients is not an absolute path: {0}")]
    PostgresqlSocket(PathBuf),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    policy: Policy,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    uid_range: Option<UidRange>,
    #[serde(default)]
    file_roots: BTreeMap<String, PathBuf>,
    #[serde(default)]
    services: Vec<String>,
    #[serde(default)]
    checks: BTreeMap<String, Vec<String>>,
    #[serde(default, deserialize_with = "exec_entries")]
    exec_allow: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    products: BTreeMap<String, Section>,
    #[serde(default)]
    plugins: Option<Plugins>,
    #[serde(default)]
    tools: Tools,
    #[serde(default)]
    timeouts: Timeouts,
    #[serde(default)]
    downloads: Downloads,
    #[serde(default)]
    packages: Packages,
    #[serde(default, deserialize_with = "stated_software")]
    software: Option<Software>,
    #[serde(default)]
    reserved: Vec<String>,
    #[serde(skip)]
    source: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Timeouts {
    #[serde(default = "default_timeout_seconds")]
    default_seconds: u64,
    #[serde(default, deserialize_with = "timeout_tools")]
    tools: BTreeMap<String, u64>,
    #[serde(default)]
    answer_seconds: Option<u64>,
}

fn timeout_tools<'de, D>(deserializer: D) -> Result<BTreeMap<String, u64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct Seconds;

    impl<'de> Visitor<'de> for Seconds {
        type Value = BTreeMap<String, u64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map from a tool to its seconds")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut tools = BTreeMap::new();
            while let Some((name, seconds)) = map.next_entry::<String, u64>()? {
                if tools.insert(name.clone(), seconds).is_some() {
                    return Err(de::Error::custom(format!("timeouts names {name} twice")));
                }
            }
            Ok(tools)
        }
    }

    deserializer.deserialize_map(Seconds)
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            default_seconds: DEFAULT_TIMEOUT_SECONDS,
            tools: BTreeMap::new(),
            answer_seconds: None,
        }
    }
}

fn default_timeout_seconds() -> u64 {
    DEFAULT_TIMEOUT_SECONDS
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Downloads {
    #[serde(default = "default_download_mb")]
    file_mb: u64,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            file_mb: DEFAULT_DOWNLOAD_MB,
        }
    }
}

fn default_download_mb() -> u64 {
    DEFAULT_DOWNLOAD_MB
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Packages {
    #[serde(default)]
    allow: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Software {
    #[serde(default, deserialize_with = "stated_names")]
    allow: Option<Vec<String>>,
    #[serde(default, deserialize_with = "stated_names")]
    deny: Option<Vec<String>>,
}

fn stated_software<'de, D>(deserializer: D) -> Result<Option<Software>, D::Error>
where
    D: Deserializer<'de>,
{
    let software = Software::deserialize(deserializer)?;
    if software.allow.is_none() && software.deny.is_none() {
        return Err(de::Error::custom("software names neither allow nor deny"));
    }
    Ok(Some(software))
}

fn stated_names<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Vec::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct UidRange {
    pub(crate) from: u32,
    pub(crate) to: u32,
}

impl UidRange {
    pub(crate) fn contains(&self, id: u32) -> bool {
        (self.from..=self.to).contains(&id)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Product {
    #[serde(default)]
    pub(crate) user_prefix: Option<String>,
    #[serde(default)]
    pub(crate) drop_in_prefix: Option<String>,
    #[serde(default)]
    pub(crate) account_roots: Vec<String>,
    #[serde(default)]
    pub(crate) classes: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Names {
    #[default]
    Strict,
    Bare,
}

impl Names {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Bare => "bare",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Naming {
    pub(crate) names: Names,
    pub(crate) home_roots: Vec<String>,
    pub(crate) home_group: Option<String>,
}

impl Naming {
    pub(crate) fn bare(&self) -> bool {
        self.names == Names::Bare
    }

    pub(crate) fn is_home_root(&self, root: &str) -> bool {
        self.home_roots.iter().any(|home| home == root)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(from = "RawSection")]
struct Section {
    product: Product,
    naming: Naming,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSection {
    #[serde(default)]
    user_prefix: Option<String>,
    #[serde(default)]
    drop_in_prefix: Option<String>,
    #[serde(default)]
    account_roots: Vec<String>,
    #[serde(default)]
    classes: BTreeMap<String, Value>,
    #[serde(default)]
    names: Names,
    #[serde(default)]
    home_roots: Vec<String>,
    #[serde(default)]
    home_group: Option<String>,
}

impl From<RawSection> for Section {
    fn from(raw: RawSection) -> Self {
        Self {
            product: Product {
                user_prefix: raw.user_prefix,
                drop_in_prefix: raw.drop_in_prefix,
                account_roots: raw.account_roots,
                classes: raw.classes,
            },
            naming: Naming {
                names: raw.names,
                home_roots: raw.home_roots,
                home_group: raw.home_group,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plugins {
    pub(crate) root: PathBuf,
    pub(crate) user_prefix: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExecEntry {
    Binary(String),
    Commands(BTreeMap<String, Vec<String>>),
}

fn exec_entries<'de, D>(deserializer: D) -> Result<BTreeMap<String, Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let mut allowed = BTreeMap::new();
    for entry in Vec::<ExecEntry>::deserialize(deserializer)? {
        let commands = match entry {
            ExecEntry::Binary(binary) => vec![(binary.clone(), vec![binary])],
            ExecEntry::Commands(commands) => commands.into_iter().collect(),
        };
        for (name, argv) in commands {
            if allowed.insert(name.clone(), argv).is_some() {
                return Err(serde::de::Error::custom(format!(
                    "exec_allow names {name} twice"
                )));
            }
        }
    }
    Ok(allowed)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tools {
    #[serde(default = "default_systemctl")]
    pub(crate) systemctl: PathBuf,
    #[serde(default = "default_getent")]
    pub(crate) getent: PathBuf,
    #[serde(default = "default_useradd")]
    pub(crate) useradd: PathBuf,
    #[serde(default = "default_userdel")]
    pub(crate) userdel: PathBuf,
    #[serde(default = "default_groupadd")]
    pub(crate) groupadd: PathBuf,
    #[serde(default = "default_groupdel")]
    pub(crate) groupdel: PathBuf,
    #[serde(default = "default_usermod")]
    pub(crate) usermod: PathBuf,
    #[serde(default = "default_shells")]
    pub(crate) shells: PathBuf,
    #[serde(default = "default_apt_get")]
    pub(crate) apt_get: PathBuf,
    #[serde(default = "default_dpkg_query")]
    pub(crate) dpkg_query: PathBuf,
    #[serde(default = "default_apt_cache")]
    pub(crate) apt_cache: PathBuf,
    #[serde(default = "default_setquota")]
    pub(crate) setquota: PathBuf,
    #[serde(default = "default_repquota")]
    pub(crate) repquota: PathBuf,
    #[serde(default = "default_cron_dir")]
    pub(crate) cron_dir: PathBuf,
    #[serde(default = "default_cron_spool")]
    pub(crate) cron_spool: PathBuf,
    #[serde(default = "default_kill")]
    pub(crate) kill: PathBuf,
    #[serde(default = "default_keel")]
    pub(crate) keel: PathBuf,
    #[serde(default = "default_dpkg")]
    pub(crate) dpkg: PathBuf,
    #[serde(default = "default_systemd_run")]
    pub(crate) systemd_run: PathBuf,
    #[serde(default = "default_journalctl")]
    pub(crate) journalctl: PathBuf,
    #[serde(default = "default_jobs")]
    pub(crate) jobs: PathBuf,
    #[serde(default = "default_credentials")]
    pub(crate) credentials: PathBuf,
    #[serde(default = "default_units")]
    pub(crate) units: PathBuf,
    #[serde(default = "default_software_dir")]
    pub(crate) software_dir: PathBuf,
    #[serde(default = "default_agent_dir")]
    pub(crate) agent_dir: PathBuf,
    #[serde(default = "default_runuser")]
    pub(crate) runuser: PathBuf,
    #[serde(default = "default_pg_createcluster")]
    pub(crate) pg_createcluster: PathBuf,
    #[serde(default = "default_pg_lsclusters")]
    pub(crate) pg_lsclusters: PathBuf,
    #[serde(default = "default_systemd_tmpfiles")]
    pub(crate) systemd_tmpfiles: PathBuf,
    #[serde(default = "default_system_root")]
    pub(crate) system_root: PathBuf,
    #[serde(default = "default_setpriv")]
    pub(crate) setpriv: PathBuf,
    #[serde(default = "default_postgresql_bin")]
    pub(crate) postgresql_bin: PathBuf,
    #[serde(default = "default_postgresql_socket")]
    pub(crate) postgresql_socket: PathBuf,
    #[serde(default = "default_job_sockets")]
    pub(crate) job_sockets: Vec<PathBuf>,
}

fn default_systemctl() -> PathBuf {
    PathBuf::from(DEFAULT_SYSTEMCTL)
}

fn default_getent() -> PathBuf {
    PathBuf::from(DEFAULT_GETENT)
}

fn default_useradd() -> PathBuf {
    PathBuf::from(DEFAULT_USERADD)
}

fn default_userdel() -> PathBuf {
    PathBuf::from(DEFAULT_USERDEL)
}

fn default_groupadd() -> PathBuf {
    PathBuf::from(DEFAULT_GROUPADD)
}

fn default_groupdel() -> PathBuf {
    PathBuf::from(DEFAULT_GROUPDEL)
}

fn default_usermod() -> PathBuf {
    PathBuf::from(DEFAULT_USERMOD)
}

fn default_shells() -> PathBuf {
    PathBuf::from(DEFAULT_SHELLS)
}

fn default_apt_get() -> PathBuf {
    PathBuf::from(DEFAULT_APT_GET)
}

fn default_dpkg_query() -> PathBuf {
    PathBuf::from(DEFAULT_DPKG_QUERY)
}

fn default_apt_cache() -> PathBuf {
    PathBuf::from(DEFAULT_APT_CACHE)
}

fn default_setquota() -> PathBuf {
    PathBuf::from(DEFAULT_SETQUOTA)
}

fn default_repquota() -> PathBuf {
    PathBuf::from(DEFAULT_REPQUOTA)
}

fn default_cron_spool() -> PathBuf {
    PathBuf::from(DEFAULT_CRON_SPOOL)
}

fn default_cron_dir() -> PathBuf {
    PathBuf::from(DEFAULT_CRON_DIR)
}

fn default_kill() -> PathBuf {
    PathBuf::from(DEFAULT_KILL)
}

fn default_keel() -> PathBuf {
    PathBuf::from(DEFAULT_KEEL)
}

fn default_dpkg() -> PathBuf {
    PathBuf::from(DEFAULT_DPKG)
}

fn default_systemd_run() -> PathBuf {
    PathBuf::from(DEFAULT_SYSTEMD_RUN)
}

fn default_journalctl() -> PathBuf {
    PathBuf::from(DEFAULT_JOURNALCTL)
}

fn default_jobs() -> PathBuf {
    PathBuf::from(DEFAULT_JOBS)
}

fn default_credentials() -> PathBuf {
    PathBuf::from(DEFAULT_CREDENTIALS)
}

fn default_units() -> PathBuf {
    PathBuf::from(DEFAULT_UNITS)
}

fn default_software_dir() -> PathBuf {
    PathBuf::from(DEFAULT_SOFTWARE_DIR)
}

fn default_agent_dir() -> PathBuf {
    PathBuf::from(DEFAULT_AGENT_DIR)
}

fn default_runuser() -> PathBuf {
    PathBuf::from(DEFAULT_RUNUSER)
}

fn default_pg_createcluster() -> PathBuf {
    PathBuf::from(DEFAULT_PG_CREATECLUSTER)
}

fn default_pg_lsclusters() -> PathBuf {
    PathBuf::from(DEFAULT_PG_LSCLUSTERS)
}

fn default_systemd_tmpfiles() -> PathBuf {
    PathBuf::from(DEFAULT_SYSTEMD_TMPFILES)
}

fn default_system_root() -> PathBuf {
    PathBuf::from(DEFAULT_SYSTEM_ROOT)
}

fn default_setpriv() -> PathBuf {
    PathBuf::from(DEFAULT_SETPRIV)
}

fn default_postgresql_bin() -> PathBuf {
    PathBuf::from(DEFAULT_POSTGRESQL_BIN)
}

fn default_postgresql_socket() -> PathBuf {
    PathBuf::from(DEFAULT_POSTGRESQL_SOCKET)
}

fn default_job_sockets() -> Vec<PathBuf> {
    DEFAULT_JOB_SOCKETS.map(PathBuf::from).into()
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            systemctl: default_systemctl(),
            getent: default_getent(),
            useradd: default_useradd(),
            userdel: default_userdel(),
            groupadd: default_groupadd(),
            groupdel: default_groupdel(),
            usermod: default_usermod(),
            shells: default_shells(),
            apt_get: default_apt_get(),
            dpkg_query: default_dpkg_query(),
            apt_cache: default_apt_cache(),
            setquota: default_setquota(),
            repquota: default_repquota(),
            cron_dir: default_cron_dir(),
            cron_spool: default_cron_spool(),
            kill: default_kill(),
            keel: default_keel(),
            dpkg: default_dpkg(),
            systemd_run: default_systemd_run(),
            journalctl: default_journalctl(),
            jobs: default_jobs(),
            credentials: default_credentials(),
            units: default_units(),
            software_dir: default_software_dir(),
            agent_dir: default_agent_dir(),
            runuser: default_runuser(),
            pg_createcluster: default_pg_createcluster(),
            pg_lsclusters: default_pg_lsclusters(),
            systemd_tmpfiles: default_systemd_tmpfiles(),
            system_root: default_system_root(),
            setpriv: default_setpriv(),
            postgresql_bin: default_postgresql_bin(),
            postgresql_socket: default_postgresql_socket(),
            job_sockets: default_job_sockets(),
        }
    }
}

impl Policy {
    pub fn load(path: &Path) -> Result<Self, PolicyError> {
        let text = fs::read_to_string(path).map_err(|source| PolicyError::Read {
            path: path.to_owned(),
            source,
        })?;
        let mut policy = Self::parse(&text)?;
        policy.source = Some(path.to_owned());
        Ok(policy)
    }

    pub(crate) fn parse(text: &str) -> Result<Self, PolicyError> {
        let file: File = serde_yaml_ng::from_str(text).map_err(PolicyError::Parse)?;
        let policy = file.policy;
        if let Some(range) = policy.uid_range
            && (range.from == 0 || range.from > range.to || range.to == u32::MAX)
        {
            return Err(PolicyError::UidRange {
                from: range.from,
                to: range.to,
            });
        }
        for (root, path) in &policy.file_roots {
            if !path.is_absolute() {
                return Err(PolicyError::RelativeRoot {
                    root: root.clone(),
                    path: path.clone(),
                });
            }
        }
        for service in &policy.services {
            if !valid_service_entry(service) {
                return Err(PolicyError::ServiceName(service.clone()));
            }
        }
        for (check, argv) in &policy.checks {
            if argv.first().is_none_or(String::is_empty) {
                return Err(PolicyError::EmptyCheck {
                    check: check.clone(),
                });
            }
        }
        if policy
            .exec_allow
            .iter()
            .any(|(name, argv)| name.is_empty() || argv.first().is_none_or(String::is_empty))
        {
            return Err(PolicyError::EmptyExecAllow);
        }
        for (
            product,
            Section {
                product: section,
                naming,
            },
        ) in &policy.products
        {
            for (prefix, value) in [
                ("user_prefix", &section.user_prefix),
                ("drop_in_prefix", &section.drop_in_prefix),
            ] {
                if value.as_deref() == Some("") {
                    return Err(PolicyError::EmptyPrefix {
                        product: product.clone(),
                        prefix: prefix.to_owned(),
                    });
                }
            }
            if let Some(prefix) = &section.user_prefix
                && !valid_user_prefix(prefix)
            {
                return Err(PolicyError::UserPrefix {
                    product: product.clone(),
                    prefix: prefix.clone(),
                });
            }
            if !section.account_roots.is_empty() && section.user_prefix.is_none() {
                return Err(PolicyError::AccountRootsWithoutPrefix {
                    product: product.clone(),
                });
            }
            if let Some(root) = section
                .account_roots
                .iter()
                .find(|root| !policy.file_roots.contains_key(root.as_str()))
            {
                return Err(PolicyError::AccountRoot {
                    product: product.clone(),
                    root: root.clone(),
                });
            }
            if naming.bare() {
                let Some(range) = policy.uid_range else {
                    return Err(PolicyError::BareWithoutRange {
                        product: product.clone(),
                    });
                };
                if range.from < BARE_FROM || OVERFLOW_IDS.iter().any(|id| range.contains(*id)) {
                    return Err(PolicyError::BareRange {
                        product: product.clone(),
                        from: range.from,
                        to: range.to,
                    });
                }
            }
            if !naming.home_roots.is_empty() && !naming.bare() {
                return Err(PolicyError::HomeRootsStrict {
                    product: product.clone(),
                });
            }
            if naming.home_group.is_some() && naming.home_roots.is_empty() {
                return Err(PolicyError::HomeGroupWithoutRoots {
                    product: product.clone(),
                });
            }
            if let Some(group) = &naming.home_group
                && (!valid_account_name(group) || group == "root")
            {
                return Err(PolicyError::HomeGroup {
                    product: product.clone(),
                    group: group.clone(),
                });
            }
            if let Some(root) = naming.home_roots.iter().find(|root| {
                !policy.file_roots.contains_key(root.as_str())
                    || section.account_roots.contains(root)
            }) {
                return Err(PolicyError::HomeRoot {
                    product: product.clone(),
                    root: root.clone(),
                });
            }
        }
        if let Some(name) = policy
            .reserved
            .iter()
            .find(|name| !valid_account_name(name))
        {
            return Err(PolicyError::ReservedName(name.clone()));
        }
        let mut bare = policy
            .products
            .iter()
            .filter(|(_, section)| section.naming.bare())
            .map(|(product, _)| product);
        if let (Some(first), Some(second)) = (bare.next(), bare.next()) {
            return Err(PolicyError::BareTwice {
                first: first.clone(),
                second: second.clone(),
            });
        }
        if let Some(plugins) = &policy.plugins {
            if !plugins.root.is_absolute() {
                return Err(PolicyError::PluginsRoot(plugins.root.clone()));
            }
            if !valid_user_prefix(&plugins.user_prefix) {
                return Err(PolicyError::PluginsPrefix(plugins.user_prefix.clone()));
            }
            let own = plugins.user_prefix.as_str();
            if let Some(product) = policy.products.iter().find_map(|(product, section)| {
                section
                    .product
                    .user_prefix
                    .as_deref()
                    .is_some_and(|prefix| prefix.starts_with(own) || own.starts_with(prefix))
                    .then_some(product)
            }) {
                return Err(PolicyError::PluginsPrefixOverlap {
                    product: product.clone(),
                    prefix: own.to_owned(),
                });
            }
        }
        for (name, seconds) in
            std::iter::once(("default_seconds", &policy.timeouts.default_seconds))
                .chain(
                    policy
                        .timeouts
                        .answer_seconds
                        .iter()
                        .map(|seconds| ("answer_seconds", seconds)),
                )
                .chain(
                    policy
                        .timeouts
                        .tools
                        .iter()
                        .map(|(name, seconds)| (name.as_str(), seconds)),
                )
        {
            if !(1..=MAX_TIMEOUT_SECONDS).contains(seconds) {
                return Err(PolicyError::Timeout {
                    name: name.to_owned(),
                });
            }
        }
        if let Some(name) = policy.timeouts.tools.keys().find(|name| {
            !policy.checks.contains_key(name.as_str())
                && !policy.exec_allow.contains_key(name.as_str())
                && !tool::RUN.contains(&name.as_str())
        }) {
            return Err(PolicyError::TimeoutTool(name.clone()));
        }
        if !(1..=MAX_DOWNLOAD_MB).contains(&policy.downloads.file_mb) {
            return Err(PolicyError::DownloadSize);
        }
        if let Some(name) = policy
            .packages
            .allow
            .iter()
            .find(|name| !valid_package(name))
        {
            return Err(PolicyError::PackageName(name.clone()));
        }
        let unknown = |names: &[String]| {
            names
                .iter()
                .find(|name| catalogue::program(name).is_none())
                .cloned()
        };
        if let Some(name) = policy.allowed_software().and_then(unknown) {
            return Err(PolicyError::SoftwareName(name));
        }
        if let Some(name) = policy.denied_software().and_then(unknown) {
            return Err(PolicyError::SoftwareDenied(name));
        }
        for (tool, path) in [
            ("systemctl", &policy.tools.systemctl),
            ("getent", &policy.tools.getent),
            ("useradd", &policy.tools.useradd),
            ("userdel", &policy.tools.userdel),
            ("groupadd", &policy.tools.groupadd),
            ("groupdel", &policy.tools.groupdel),
            ("usermod", &policy.tools.usermod),
            ("shells", &policy.tools.shells),
            ("apt_get", &policy.tools.apt_get),
            ("dpkg_query", &policy.tools.dpkg_query),
            ("apt_cache", &policy.tools.apt_cache),
            ("setquota", &policy.tools.setquota),
            ("repquota", &policy.tools.repquota),
            ("cron_dir", &policy.tools.cron_dir),
            ("cron_spool", &policy.tools.cron_spool),
            ("kill", &policy.tools.kill),
            ("keel", &policy.tools.keel),
            ("dpkg", &policy.tools.dpkg),
            ("systemd_run", &policy.tools.systemd_run),
            ("journalctl", &policy.tools.journalctl),
            ("jobs", &policy.tools.jobs),
            ("credentials", &policy.tools.credentials),
            ("units", &policy.tools.units),
            ("software_dir", &policy.tools.software_dir),
            ("agent_dir", &policy.tools.agent_dir),
            ("runuser", &policy.tools.runuser),
            ("pg_createcluster", &policy.tools.pg_createcluster),
            ("pg_lsclusters", &policy.tools.pg_lsclusters),
            ("systemd_tmpfiles", &policy.tools.systemd_tmpfiles),
            ("system_root", &policy.tools.system_root),
            ("setpriv", &policy.tools.setpriv),
            ("postgresql_bin", &policy.tools.postgresql_bin),
            ("postgresql_socket", &policy.tools.postgresql_socket),
        ] {
            if path.as_os_str().is_empty() {
                return Err(PolicyError::EmptyTool { tool });
            }
        }
        if !policy.tools.software_dir.is_absolute() {
            return Err(PolicyError::SoftwareDir(policy.tools.software_dir.clone()));
        }
        if !policy.tools.agent_dir.is_absolute() {
            return Err(PolicyError::AgentDir(policy.tools.agent_dir.clone()));
        }
        if !policy.tools.system_root.is_absolute() {
            return Err(PolicyError::SystemRoot(policy.tools.system_root.clone()));
        }
        if !policy.tools.postgresql_socket.is_absolute() {
            return Err(PolicyError::PostgresqlSocket(
                policy.tools.postgresql_socket.clone(),
            ));
        }
        if let Some(dir) = policy
            .tools
            .job_sockets
            .iter()
            .find(|dir| !valid_directory(dir))
        {
            return Err(PolicyError::JobSockets(dir.clone()));
        }
        Ok(policy)
    }

    pub fn uids(&self) -> Option<(u32, u32)> {
        self.uid_range.map(|range| (range.from, range.to))
    }

    pub fn class(&self, product: &str, class: &str) -> Option<&Value> {
        self.product(product)?.classes.get(class)
    }

    pub fn is_home(&self, product: &str, account: &str, home: &Path) -> bool {
        let Some(Section { product, naming }) = self.products.get(product) else {
            return false;
        };
        let name = home.file_name().and_then(|name| name.to_str());
        let (Some(name), Some(folder)) = (name, home.parent()) else {
            return false;
        };
        if naming.bare() {
            let mut roots = naming.home_roots.iter().filter_map(|root| self.root(root));
            return name == account && roots.any(|root| root == folder);
        }
        let without = |text, prefix: &Option<String>| str::strip_prefix(text, prefix.as_deref()?);
        let (name, own) = (
            without(name, &product.drop_in_prefix),
            without(account, &product.user_prefix),
        );
        name.is_some() && name == own && self.roots().any(|root| root == folder)
    }

    pub(crate) fn uid_range(&self) -> Option<UidRange> {
        self.uid_range
    }

    #[cfg(test)]
    pub(crate) fn allotting(mut self, from: u32, to: u32) -> Self {
        self.uid_range = Some(UidRange { from, to });
        self
    }

    pub(crate) fn product(&self, id: &str) -> Option<&Product> {
        self.products.get(id).map(|section| &section.product)
    }

    pub(crate) fn naming(&self, id: &str) -> Option<&Naming> {
        self.products.get(id).map(|section| &section.naming)
    }

    pub(crate) fn user_prefixes(&self) -> impl Iterator<Item = (&str, &str)> {
        self.products.iter().filter_map(|(id, section)| {
            section
                .product
                .user_prefix
                .as_deref()
                .map(|prefix| (id.as_str(), prefix))
        })
    }

    pub(crate) fn drop_in_prefixes(&self) -> impl Iterator<Item = &str> {
        self.products
            .values()
            .filter_map(|section| section.product.drop_in_prefix.as_deref())
    }

    pub(crate) fn plugins(&self) -> Option<&Plugins> {
        self.plugins.as_ref()
    }

    pub(crate) fn root(&self, name: &str) -> Option<&Path> {
        self.file_roots.get(name).map(PathBuf::as_path)
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = &Path> {
        self.file_roots.values().map(PathBuf::as_path)
    }

    pub(crate) fn check(&self, name: &str) -> Option<&[String]> {
        self.checks.get(name).map(Vec::as_slice)
    }

    pub(crate) fn exec(&self, name: &str) -> Option<&[String]> {
        self.exec_allow.get(name).map(Vec::as_slice)
    }

    pub(crate) fn services(&self) -> &[String] {
        &self.services
    }

    pub(crate) fn allows_service(&self, name: &str) -> bool {
        self.services
            .iter()
            .any(|service| service_matches(service, name))
    }

    pub(crate) fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub(crate) fn tools(&self) -> &Tools {
        &self.tools
    }

    pub(crate) fn timeout(&self, tool: &str) -> Duration {
        Duration::from_secs(
            self.timeouts
                .tools
                .get(tool)
                .copied()
                .unwrap_or(self.timeouts.default_seconds),
        )
    }

    pub(crate) fn answer_limit(&self) -> Duration {
        let timeouts = &self.timeouts;
        Duration::from_secs(timeouts.answer_seconds.unwrap_or_else(|| {
            timeouts
                .tools
                .values()
                .copied()
                .fold(timeouts.default_seconds, u64::max)
                + ANSWER_MARGIN_SECONDS
        }))
    }

    pub(crate) fn download_bytes(&self) -> u64 {
        self.downloads.file_mb * MEBIBYTE
    }

    pub(crate) fn allows_package(&self, name: &str) -> bool {
        self.packages.allow.iter().any(|allowed| allowed == name)
    }

    pub(crate) fn reserved(&self) -> &[String] {
        &self.reserved
    }

    pub(crate) fn allowed_packages(&self) -> &[String] {
        &self.packages.allow
    }

    pub(crate) fn allowed_software(&self) -> Option<&[String]> {
        self.software.as_ref()?.allow.as_deref()
    }

    pub(crate) fn denied_software(&self) -> Option<&[String]> {
        self.software.as_ref()?.deny.as_deref()
    }
}

pub(crate) fn valid_package(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() >= 2
        && name.len() <= PACKAGE_NAME_LIMIT
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
}

fn valid_directory(dir: &Path) -> bool {
    dir.is_absolute()
        && !dir
            .to_string_lossy()
            .split('/')
            .any(|part| matches!(part, "." | ".."))
}

fn valid_unit_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | ':' | '\\'))
}

fn valid_service_entry(entry: &str) -> bool {
    match entry.split_once(VERSION_WILDCARD) {
        None => valid_unit_name(entry),
        Some((head, tail)) => {
            !head.is_empty()
                && !tail.contains(VERSION_WILDCARD)
                && valid_unit_name(&format!("{head}0{tail}"))
        }
    }
}

pub(crate) fn is_pattern(entry: &str) -> bool {
    entry.contains(VERSION_WILDCARD)
}

pub(crate) fn service_matches(entry: &str, name: &str) -> bool {
    match entry.split_once(VERSION_WILDCARD) {
        None => entry == name,
        Some((head, tail)) => name
            .strip_prefix(head)
            .and_then(|rest| rest.strip_suffix(tail))
            .is_some_and(|version| {
                !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.')
            }),
    }
}

pub(crate) fn valid_account_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= ACCOUNT_NAME_LIMIT
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn valid_user_prefix(prefix: &str) -> bool {
    let mut chars = prefix.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPE: &str = r#"
policy:
  file_roots: { zones: /etc/bind/zones, vhosts: /etc/nginx/conf.d, www: /var/www }
  services: [nginx, php8.3-fpm, named]
  checks: { nginx.test: ["nginx", "-t"] }
  exec_allow: [certbot, quotatool]
  products:
    panel: { user_prefix: hp_, drop_in_prefix: keel-panel- }
    dns:   { drop_in_prefix: keel-dns- }
"#;

    #[test]
    fn the_policy_in_the_shape_of_the_design_parses_into_its_sections() {
        let policy = Policy::parse(SHAPE).unwrap();
        assert_eq!(policy.root("vhosts"), Some(Path::new("/etc/nginx/conf.d")));
        assert_eq!(policy.root("etc"), None);
        assert!(policy.allows_service("nginx"));
        assert!(policy.allows_service("php8.3-fpm"));
        assert!(!policy.allows_service("sshd"));
        assert_eq!(policy.services(), ["nginx", "php8.3-fpm", "named"]);
        assert_eq!(
            policy.check("nginx.test"),
            Some(["nginx".to_owned(), "-t".to_owned()].as_slice())
        );
        assert_eq!(policy.check("other"), None);
        assert_eq!(
            policy.product("panel"),
            Some(&Product {
                user_prefix: Some("hp_".to_owned()),
                drop_in_prefix: Some("keel-panel-".to_owned()),
                account_roots: Vec::new(),
                classes: BTreeMap::new(),
            })
        );
        assert_eq!(policy.product("dns").unwrap().user_prefix, None);
        assert_eq!(
            policy.exec("certbot"),
            Some(["certbot".to_owned()].as_slice())
        );
        assert_eq!(policy.exec("sh"), None);
        assert_eq!(policy.product("bill"), None);
        assert_eq!(policy.uid_range(), None);
        assert_eq!(policy.tools(), &Tools::default());
        assert_eq!(policy.tools().systemctl, Path::new("systemctl"));
        assert_eq!(policy.tools().getent, Path::new("getent"));
    }

    #[test]
    fn the_shipped_policy_parses_with_its_uid_range_and_a_section_per_product() {
        let policy = Policy::parse(include_str!("../../../deploy/agent.yaml")).unwrap();
        let range = policy.uid_range().unwrap();
        assert_eq!(range.from, 100_000);
        assert_eq!(range.to, 165_535);
        assert!(range.contains(100_000));
        assert!(range.contains(165_535));
        assert!(!range.contains(99_999));
        assert!(!range.contains(165_536));
        assert_eq!(policy.root("zones"), Some(Path::new("/etc/bind/zones")));
        assert_eq!(policy.root("named"), Some(Path::new("/etc/bind/keel")));
        for root in ["www", "vhosts", "mail", "certs"] {
            assert!(policy.root(root).is_some_and(Path::is_absolute), "{root}");
        }
        for version in ["8.2", "8.3", "8.4"] {
            assert_eq!(
                policy.root(&format!("pools-{version}")),
                Some(Path::new(&format!("/etc/php/{version}/fpm/pool.d")))
            );
            assert_eq!(
                policy.check(&format!("php{version}-fpm.test")),
                Some([format!("php-fpm{version}"), "-t".to_owned()].as_slice())
            );
        }
        assert_eq!(
            policy.check("nginx.test"),
            Some(["nginx".to_owned(), "-t".to_owned()].as_slice())
        );
        for service in [
            "named",
            "nginx",
            "php8.4-fpm",
            "postfix",
            "dovecot",
            "mariadb",
            "vsftpd",
        ] {
            assert!(policy.allows_service(service), "{service}");
        }
        assert_eq!(policy.tools().usermod, Path::new("usermod"));
        assert_eq!(
            policy.root("dumps"),
            Some(Path::new("/var/lib/keel-panel-dumps"))
        );
        assert_eq!(
            policy.root("transfer"),
            Some(Path::new("/var/lib/keel-panel-transfer"))
        );
        assert_eq!(policy.tools().keel, Path::new("/proc/self/exe"));
        assert_eq!(policy.plugins(), None);
        assert_eq!(
            policy
                .exec("mariadb")
                .and_then(<[String]>::first)
                .map(String::as_str),
            Some("mariadb")
        );
        assert_eq!(
            policy
                .exec("mariadb-dump")
                .and_then(<[String]>::first)
                .map(String::as_str),
            Some("mariadb-dump")
        );
        assert_eq!(policy.root("ftp"), Some(Path::new("/etc/vsftpd/keel")));
        assert_eq!(
            policy.root("ftp-users"),
            Some(Path::new("/etc/vsftpd/keel-users"))
        );
        assert_eq!(
            policy.product("panel").unwrap().account_roots,
            ["ftp-users"]
        );
        assert_eq!(
            policy.root("backups"),
            Some(Path::new("/var/lib/keel-panel-backups"))
        );
        assert_eq!(
            policy.product("panel").unwrap().classes.get("backup"),
            Some(
                &serde_json::json!({ "archives": "backups", "homes": "www", "maildirs": "maildirs", "dumps": "dumps" })
            )
        );
        assert_eq!(
            policy.class("panel", "mail_signing"),
            Some(&serde_json::json!({}))
        );
        assert_eq!(
            policy.class("panel", "schedule"),
            Some(
                &serde_json::json!({ "memory_mb": 512, "tasks": 64, "run_minutes": 360, "account_memory_mb": 1024, "account_tasks": 100 })
            )
        );
        assert_eq!(
            policy.check("vsftpd.check"),
            Some(
                [
                    "vsftpd".to_owned(),
                    "/etc/vsftpd.conf".to_owned(),
                    "-v".to_owned()
                ]
                .as_slice()
            )
        );
        for product in ["bill", "dns", "panel"] {
            assert_eq!(
                policy.product(product).unwrap().drop_in_prefix.as_deref(),
                Some(format!("keel-{product}-").as_str())
            );
        }
        assert_eq!(
            policy.product("panel").unwrap().user_prefix.as_deref(),
            Some("hp_")
        );
        for (tool, seconds) in [
            ("apt_get", 1800),
            ("certbot", 600),
            ("keel", 600),
            ("mariadb", 3600),
            ("mariadb-dump", 3600),
            ("mail.archive", 3600),
            ("nginx.test", 120),
            ("systemctl", 120),
        ] {
            assert_eq!(policy.timeout(tool), Duration::from_secs(seconds), "{tool}");
        }
        for package in [
            "curl",
            "ca-certificates",
            "openssl",
            "zstd",
            "postgresql",
            "nginx",
            "php-fpm",
            "php-curl",
            "php-gd",
            "php-intl",
            "php-mbstring",
            "php-mysql",
            "php-xml",
            "php-zip",
            "mariadb-server",
            "mariadb-client",
            "postfix",
            "dovecot-core",
            "dovecot-imapd",
            "dovecot-lmtpd",
            "vsftpd",
            "libpam-pwdfile",
            "rspamd",
        ] {
            assert!(policy.allows_package(package), "{package}");
        }
        assert!(!policy.allows_package("openssh-server"));
        assert_eq!(policy.packages.allow.len(), 26);
    }

    #[test]
    fn the_timeouts_section_gives_a_tool_its_seconds_and_every_other_tool_the_default() {
        let policy = Policy::parse("policy: {}\n").unwrap();
        assert_eq!(policy.timeout("nginx.test"), Duration::from_secs(120));
        let policy = Policy::parse(
            "policy:\n  checks: { nginx.test: [nginx, -t] }\n  exec_allow: [certbot]\n  timeouts: { default_seconds: 30, tools: { certbot: 600, nginx.test: 5, apt_get: 1800 } }\n",
        )
        .unwrap();
        assert_eq!(policy.timeout("certbot"), Duration::from_secs(600));
        assert_eq!(policy.timeout("nginx.test"), Duration::from_secs(5));
        assert_eq!(policy.timeout("apt_get"), Duration::from_secs(1800));
        assert_eq!(policy.timeout("systemctl"), Duration::from_secs(30));
        let policy = Policy::parse(
            "policy:\n  timeouts: { tools: { keel: 9, systemd_run: 10, journalctl: 11 } }\n",
        )
        .unwrap();
        assert_eq!(policy.timeout("getent"), Duration::from_secs(120));
        assert_eq!(policy.timeout("keel"), Duration::from_secs(9));
        assert_eq!(policy.timeout("systemd_run"), Duration::from_secs(10));
        assert_eq!(policy.timeout("journalctl"), Duration::from_secs(11));
    }

    #[test]
    fn a_timeout_that_is_not_a_positive_bounded_number_of_seconds_or_names_no_tool_is_refused() {
        for text in [
            "policy:\n  timeouts: { default_seconds: 0 }\n",
            "policy:\n  timeouts: { default_seconds: 86401 }\n",
            "policy:\n  timeouts: { default_seconds: -1 }\n",
            "policy:\n  exec_allow: [certbot]\n  timeouts: { tools: { certbot: 0 } }\n",
            "policy:\n  exec_allow: [certbot]\n  timeouts: { tools: { certbot: 18446744073709551615 } }\n",
            "policy:\n  timeouts: { default_seconds: 5, retries: 2 }\n",
        ] {
            assert!(Policy::parse(text).is_err(), "{text}");
        }
        assert!(matches!(
            Policy::parse("policy:\n  timeouts: { default_seconds: 0 }\n").unwrap_err(),
            PolicyError::Timeout { name } if name == "default_seconds"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  timeouts: { tools: { certbot: 600 } }\n").unwrap_err(),
            PolicyError::TimeoutTool(name) if name == "certbot"
        ));
        assert!(Policy::parse("policy:\n  timeouts: { default_seconds: 86400 }\n").is_ok());
    }

    #[test]
    fn the_answer_limit_is_bounded_and_by_default_a_minute_over_the_longest_process_limit() {
        for (timeouts, seconds) in [
            ("{ answer_seconds: 5 }", 5),
            ("{ answer_seconds: 86400 }", 86400),
            ("{ default_seconds: 30 }", 90),
            (
                "{ default_seconds: 30, tools: { apt_get: 1800, keel: 9 } }",
                1860,
            ),
            ("{ tools: { keel: 9 } }", 180),
        ] {
            let policy = Policy::parse(&format!("policy:\n  timeouts: {timeouts}\n")).unwrap();
            assert_eq!(
                policy.answer_limit(),
                Duration::from_secs(seconds),
                "{timeouts}"
            );
        }
        let policy = Policy::parse("policy: {}\n").unwrap();
        assert_eq!(policy.answer_limit(), Duration::from_secs(180));
        for refused in ["0", "86401"] {
            let text = format!("policy:\n  timeouts: {{ answer_seconds: {refused} }}\n");
            assert!(
                matches!(
                    Policy::parse(&text).unwrap_err(),
                    PolicyError::Timeout { name } if name == "answer_seconds"
                ),
                "{refused}"
            );
        }
    }

    #[test]
    fn one_download_is_bounded_by_the_policy_and_a_policy_without_the_section_has_a_bound_too() {
        for (text, gibibytes) in [
            ("policy: {}\n", 10),
            ("policy:\n  downloads: {}\n", 10),
            ("policy:\n  downloads: { file_mb: 1024 }\n", 1),
            ("policy:\n  downloads: { file_mb: 1048576 }\n", 1024),
        ] {
            let policy = Policy::parse(text).unwrap();
            assert_eq!(policy.download_bytes(), gibibytes << 30, "{text}");
        }
        for refused in ["0", "1048577"] {
            let text = format!("policy:\n  downloads: {{ file_mb: {refused} }}\n");
            assert!(
                matches!(Policy::parse(&text), Err(PolicyError::DownloadSize)),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_tool_named_twice_in_the_timeouts_fails_the_policy_as_it_does_in_exec_allow() {
        let error = Policy::parse(
            "policy:\n  exec_allow: [certbot]\n  timeouts: { tools: { certbot: 600, certbot: 30 } }\n",
        )
        .unwrap_err();
        assert!(
            matches!(&error, PolicyError::Parse(source) if source.to_string().contains("certbot")),
            "{error}"
        );
    }

    #[test]
    fn the_packages_section_lists_the_packages_the_agent_may_touch_and_no_section_lists_none() {
        let policy = Policy::parse("policy: {}\n").unwrap();
        assert!(!policy.allows_package("nginx"));
        let policy = Policy::parse("policy:\n  packages: { allow: [nginx, \"g++\"] }\n").unwrap();
        assert!(policy.allows_package("nginx"));
        assert!(policy.allows_package("g++"));
        assert!(!policy.allows_package("nginx-extras"));
        assert!(!policy.allows_package("ngin"));
        assert!(
            !Policy::parse("policy:\n  packages: { allow: [] }\n")
                .unwrap()
                .allows_package("nginx")
        );
        assert!(matches!(
            Policy::parse("policy:\n  packages: { allow: [nginx, \"Bad Name\"] }\n").unwrap_err(),
            PolicyError::PackageName(name) if name == "Bad Name"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  packages: { allow: [nginx], deny: [x] }\n").unwrap_err(),
            PolicyError::Parse(_)
        ));
    }

    #[test]
    fn the_tools_section_points_the_binaries_elsewhere() {
        let policy = Policy::parse(
            "policy:\n  tools: { systemctl: /tmp/stub/systemctl, getent: /tmp/stub/getent }\n",
        )
        .unwrap();
        assert_eq!(policy.tools().systemctl, Path::new("/tmp/stub/systemctl"));
        assert_eq!(policy.tools().getent, Path::new("/tmp/stub/getent"));
        assert_eq!(policy.tools().useradd, Path::new("useradd"));
        assert_eq!(policy.tools().shells, Path::new("/etc/shells"));
        assert_eq!(policy.tools().apt_get, Path::new("apt-get"));
        assert_eq!(policy.tools().dpkg_query, Path::new("dpkg-query"));
        assert_eq!(policy.tools().apt_cache, Path::new("apt-cache"));
        assert_eq!(policy.tools().setquota, Path::new("setquota"));
        assert_eq!(policy.tools().repquota, Path::new("repquota"));
        assert_eq!(policy.tools().cron_dir, Path::new("/etc/cron.d"));
        assert_eq!(policy.tools().kill, Path::new("kill"));
        assert_eq!(policy.tools().setpriv, Path::new("setpriv"));
        assert_eq!(
            policy.tools().postgresql_bin,
            Path::new("/usr/lib/postgresql/17/bin")
        );
        assert_eq!(
            policy.tools().postgresql_socket,
            Path::new("/run/keel-panel-pg")
        );
        assert_eq!(policy.tools().keel, Path::new("/proc/self/exe"));
        assert_eq!(policy.tools().systemd_run, Path::new("systemd-run"));
        assert_eq!(policy.tools().journalctl, Path::new("journalctl"));
        assert_eq!(policy.tools().jobs, Path::new("/var/lib/keel-agent/jobs"));
        assert_eq!(
            policy.tools().credentials,
            Path::new("/run/keel-agent/credentials")
        );
        assert_eq!(policy.tools().units, Path::new("/run/systemd/system"));
        assert_eq!(policy.tools().runuser, Path::new("runuser"));
        assert_eq!(policy.tools().system_root, Path::new("/"));
        assert_eq!(policy.tools().agent_dir, Path::new("/var/lib/keel-agent"));
        assert_eq!(policy.source(), None);
        assert!(matches!(
            Policy::parse("policy:\n  tools: { useradd: \"\" }\n").unwrap_err(),
            PolicyError::EmptyTool { tool: "useradd" }
        ));
        assert!(matches!(
            Policy::parse("policy:\n  tools: { system_root: srv }\n").unwrap_err(),
            PolicyError::SystemRoot(_)
        ));
        assert!(matches!(
            Policy::parse("policy:\n  tools: { agent_dir: keel-agent }\n").unwrap_err(),
            PolicyError::AgentDir(_)
        ));
        assert!(matches!(
            Policy::parse("policy:\n  tools: { postgresql_socket: db.example.org }\n").unwrap_err(),
            PolicyError::PostgresqlSocket(_)
        ));
        assert!(matches!(
            Policy::parse("policy:\n  tools: { sudo: /usr/bin/sudo }\n").unwrap_err(),
            PolicyError::Parse(_)
        ));
    }

    #[test]
    fn the_sockets_of_jobs_lie_in_the_directories_the_policy_names_by_their_whole_path() {
        let of = |tools: &str| Policy::parse(&format!("policy:\n  tools: {{ {tools} }}\n"));
        for (tools, dirs) in [
            ("", &["/run/keel-link"][..]),
            ("job_sockets: []", &[]),
            ("job_sockets: [/run/a, /srv/b.d]", &["/run/a", "/srv/b.d"]),
        ] {
            let dirs: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
            assert_eq!(of(tools).unwrap().tools().job_sockets, dirs, "{tools}");
        }
        for wrong in [
            "run/a",
            "",
            "/run/../keel",
            "/run/a/..",
            "/run/./a",
            "/run/a/.",
        ] {
            assert!(
                matches!(
                    of(&format!("job_sockets: [/run/a, \"{wrong}\"]")).unwrap_err(),
                    PolicyError::JobSockets(dir) if dir == Path::new(wrong)
                ),
                "{wrong}"
            );
        }
    }

    #[test]
    fn exec_allow_names_a_binary_or_a_fixed_argument_vector_once() {
        let policy = Policy::parse(
            "policy:\n  exec_allow:\n    - certbot\n    - { certbot.renew: [certbot, renew, --quiet], keel.version: [/opt/keel/bin/current, --version] }\n",
        )
        .unwrap();
        assert_eq!(
            policy.exec("certbot"),
            Some(["certbot".to_owned()].as_slice())
        );
        assert_eq!(
            policy.exec("certbot.renew"),
            Some(
                [
                    "certbot".to_owned(),
                    "renew".to_owned(),
                    "--quiet".to_owned()
                ]
                .as_slice()
            )
        );
        assert_eq!(
            policy.exec("keel.version"),
            Some(["/opt/keel/bin/current".to_owned(), "--version".to_owned()].as_slice())
        );
        assert!(matches!(
            Policy::parse("policy:\n  exec_allow: [certbot, { certbot: [certbot, renew] }]\n")
                .unwrap_err(),
            PolicyError::Parse(error) if error.to_string().contains("certbot twice")
        ));
        assert!(matches!(
            Policy::parse("policy:\n  exec_allow: [{ certbot.renew: [] }]\n").unwrap_err(),
            PolicyError::EmptyExecAllow
        ));
        assert!(matches!(
            Policy::parse("policy:\n  exec_allow: [{ certbot.renew: [\"\", renew] }]\n")
                .unwrap_err(),
            PolicyError::EmptyExecAllow
        ));
    }

    #[test]
    fn a_product_section_carries_the_policy_classes_it_is_granted() {
        let policy = Policy::parse(
            "policy:\n  products:\n    demo: { drop_in_prefix: keel-demo-, classes: { note: { root: notes, limit: 3 } } }\n",
        )
        .unwrap();
        let demo = policy.product("demo").unwrap();
        assert_eq!(
            demo.classes.get("note"),
            Some(&serde_json::json!({ "root": "notes", "limit": 3 }))
        );
        assert_eq!(demo.classes.get("vm"), None);
    }

    #[test]
    fn a_broken_range_root_service_check_prefix_or_key_is_refused() {
        assert!(matches!(
            Policy::parse("policy:\n  uid_range: { from: 0, to: 10 }\n").unwrap_err(),
            PolicyError::UidRange { from: 0, to: 10 }
        ));
        assert!(matches!(
            Policy::parse("policy:\n  uid_range: { from: 20, to: 10 }\n").unwrap_err(),
            PolicyError::UidRange { from: 20, to: 10 }
        ));
        assert!(matches!(
            Policy::parse("policy:\n  uid_range: { from: 10 }\n").unwrap_err(),
            PolicyError::Parse(_)
        ));
        assert!(matches!(
            Policy::parse("policy:\n  file_roots: { vhosts: etc/nginx }\n").unwrap_err(),
            PolicyError::RelativeRoot { root, .. } if root == "vhosts"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  services: [\"nginx; rm -rf /\"]\n").unwrap_err(),
            PolicyError::ServiceName(name) if name == "nginx; rm -rf /"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  checks: { nginx.test: [] }\n").unwrap_err(),
            PolicyError::EmptyCheck { check } if check == "nginx.test"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  checks: { nginx.test: [\"\"] }\n").unwrap_err(),
            PolicyError::EmptyCheck { .. }
        ));
        assert!(matches!(
            Policy::parse("policy:\n  exec_allow: [certbot, \"\"]\n").unwrap_err(),
            PolicyError::EmptyExecAllow
        ));
        assert!(matches!(
            Policy::parse("policy:\n  products: { demo: { user_prefix: \"\" } }\n").unwrap_err(),
            PolicyError::EmptyPrefix { product, prefix } if product == "demo" && prefix == "user_prefix"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  products: { demo: { user_prefix: \"Hp-\" } }\n").unwrap_err(),
            PolicyError::UserPrefix { product, prefix } if product == "demo" && prefix == "Hp-"
        ));
        assert!(matches!(
            Policy::parse("policy:\n  file_roots: { ftp: /etc/ftp }\n  products: { panel: { user_prefix: hp_, account_roots: [users] } }\n").unwrap_err(),
            PolicyError::AccountRoot { product, root } if product == "panel" && root == "users"
        ));
        let without_prefix = Policy::parse("policy:\n  file_roots: { ftp: /etc/ftp }\n  products: { dns: { drop_in_prefix: keel-dns-, account_roots: [ftp] } }\n").unwrap_err();
        assert!(
            without_prefix.to_string().contains("no user_prefix"),
            "{without_prefix}"
        );
        assert!(matches!(
            without_prefix,
            PolicyError::AccountRootsWithoutPrefix { product } if product == "dns"
        ));
        assert_eq!(
            Policy::parse("policy:\n  file_roots: { ftp: /etc/ftp }\n  products: { panel: { user_prefix: hp_, account_roots: [ftp] } }\n")
                .unwrap()
                .product("panel")
                .unwrap()
                .account_roots,
            ["ftp"]
        );
        assert!(matches!(
            Policy::parse("policy:\n  sudoers: [alice]\n").unwrap_err(),
            PolicyError::Parse(_)
        ));
        assert!(matches!(
            Policy::parse("file_roots: {}\n").unwrap_err(),
            PolicyError::Parse(_)
        ));
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Policy::load(&dir.path().join("missing.yaml")).unwrap_err(),
            PolicyError::Read { .. }
        ));
    }

    #[test]
    fn a_uid_range_reaching_the_id_that_means_unchanged_is_refused() {
        let error =
            Policy::parse("policy:\n  uid_range: { from: 100000, to: 4294967295 }\n").unwrap_err();
        assert!(matches!(
            error,
            PolicyError::UidRange {
                from: 100_000,
                to: u32::MAX
            }
        ));
        assert_eq!(
            error.to_string(),
            "uid_range 100000..4294967295 is not a range above 0 that stays below 4294967295"
        );
        let policy =
            Policy::parse("policy:\n  uid_range: { from: 100000, to: 4294967294 }\n").unwrap();
        assert!(!policy.uid_range().unwrap().contains(u32::MAX));
    }

    #[test]
    fn a_service_named_like_an_option_never_reaches_systemctl() {
        for name in ["-Hroot@elsewhere", "--force", "-"] {
            let text = format!("policy:\n  services: [\"{name}\"]\n");
            assert!(
                matches!(Policy::parse(&text).unwrap_err(), PolicyError::ServiceName(refused) if refused == name),
                "{name}"
            );
        }
        let policy =
            Policy::parse("policy:\n  services: [nginx, php8.3-fpm, getty@tty1]\n").unwrap();
        assert!(policy.allows_service("getty@tty1"));
    }

    #[test]
    fn a_service_pattern_admits_the_versions_of_one_unit_and_nothing_else() {
        let policy = Policy::parse("policy:\n  services: [nginx, php*-fpm]\n").unwrap();
        for name in ["php8.3-fpm", "php8.4-fpm", "php7-fpm", "nginx"] {
            assert!(policy.allows_service(name), "{name}");
        }
        for name in [
            "php-fpm",
            "phpx-fpm",
            "php8.3-fpm-evil",
            "php8.3;-fpm",
            "php*-fpm",
            "nginx2",
        ] {
            assert!(!policy.allows_service(name), "{name}");
        }
        for entry in ["*", "*-fpm", "php**-fpm", "php*-fpm*", "php*;-fpm"] {
            let text = format!("policy:\n  services: [\"{entry}\"]\n");
            assert!(
                matches!(Policy::parse(&text).unwrap_err(), PolicyError::ServiceName(refused) if refused == entry),
                "{entry}"
            );
        }
    }

    #[test]
    fn the_plugins_section_names_an_absolute_root_and_an_account_prefix() {
        let policy = Policy::parse(
            "policy:\n  plugins: { root: /var/lib/keel/plugins, user_prefix: kp_ }\n",
        )
        .unwrap();
        assert_eq!(
            policy.plugins(),
            Some(&Plugins {
                root: PathBuf::from("/var/lib/keel/plugins"),
                user_prefix: "kp_".to_owned(),
            })
        );
        assert_eq!(Policy::parse("policy: {}\n").unwrap().plugins(), None);
        assert!(matches!(
            Policy::parse("policy:\n  plugins: { root: plugins, user_prefix: kp_ }\n").unwrap_err(),
            PolicyError::PluginsRoot(root) if root == Path::new("plugins")
        ));
        for prefix in ["\"\"", "Kp_", "kp/"] {
            let text = format!(
                "policy:\n  plugins: {{ root: /var/lib/keel/plugins, user_prefix: {prefix} }}\n"
            );
            assert!(
                matches!(
                    Policy::parse(&text).unwrap_err(),
                    PolicyError::PluginsPrefix(_)
                ),
                "{prefix}"
            );
        }
        assert!(matches!(
            Policy::parse("policy:\n  plugins: { root: /p, user_prefix: kp_, mode: x }\n")
                .unwrap_err(),
            PolicyError::Parse(_)
        ));
        for (plugins, panel) in [("hp_", "hp_"), ("h", "hp_"), ("hp_x", "hp_")] {
            let text = format!(
                "policy:\n  products: {{ panel: {{ user_prefix: {panel} }} }}\n  plugins: {{ root: /p, user_prefix: {plugins} }}\n"
            );
            assert!(
                matches!(
                    Policy::parse(&text).unwrap_err(),
                    PolicyError::PluginsPrefixOverlap { product, prefix }
                        if product == "panel" && prefix == plugins
                ),
                "{plugins} next to {panel}"
            );
        }
        assert!(
            Policy::parse(
                "policy:\n  products: { panel: { user_prefix: hp_ } }\n  plugins: { root: /p, user_prefix: kp_ }\n"
            )
            .is_ok()
        );
    }

    #[test]
    fn the_reserved_key_carries_user_or_group_names() {
        let policy = Policy::parse("policy:\n  reserved: [acme, _ops, web-1]\n").unwrap();
        assert_eq!(policy.reserved(), ["acme", "_ops", "web-1"]);
        assert!(Policy::parse("policy:\n").unwrap().reserved().is_empty());
        for name in ["\"\"", "Acme", "a/b", "1acme"] {
            assert!(
                matches!(
                    Policy::parse(&format!("policy:\n  reserved: [{name}]\n")).unwrap_err(),
                    PolicyError::ReservedName(_)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn a_section_names_its_accounts_bare_with_home_roots_and_without_the_keys_stays_strict() {
        let policy = Policy::parse(
            "policy:\n  uid_range: { from: 100000, to: 100009 }\n  file_roots: { www: /var/www, ftp-users: /etc/vsftpd/keel-users }\n  products:\n    panel: { user_prefix: hp_, names: bare, home_roots: [www], home_group: www-data, account_roots: [ftp-users] }\n    dns: { drop_in_prefix: keel-dns- }\n",
        )
        .unwrap();
        assert_eq!(
            policy.naming("panel"),
            Some(&Naming {
                names: Names::Bare,
                home_roots: vec!["www".to_owned()],
                home_group: Some("www-data".to_owned()),
            })
        );
        assert_eq!(policy.naming("dns"), Some(&Naming::default()));
        assert_eq!(policy.naming("dns").unwrap().names, Names::Strict);
        assert_eq!(policy.naming("bill"), None);
        assert_eq!(
            policy.product("panel").unwrap().user_prefix.as_deref(),
            Some("hp_")
        );
        let strict =
            Policy::parse("policy:\n  products: { panel: { user_prefix: hp_, names: strict } }\n")
                .unwrap();
        assert!(!strict.naming("panel").unwrap().bare());
    }

    #[test]
    fn bare_names_need_a_uid_range_one_bare_product_plain_file_roots_as_homes_and_those_beside_a_home_group()
     {
        let refused = |text: &str| Policy::parse(text).unwrap_err();
        assert!(matches!(
            refused("policy:\n  products: { panel: { names: bare } }\n"),
            PolicyError::BareWithoutRange { product } if product == "panel"
        ));
        assert!(matches!(
            refused("policy:\n  uid_range: { from: 1000, to: 2000 }\n  products: { panel: { names: bare, home_roots: [www] } }\n"),
            PolicyError::HomeRoot { product, root } if product == "panel" && root == "www"
        ));
        assert!(matches!(
            refused("policy:\n  uid_range: { from: 1000, to: 2000 }\n  file_roots: { ftp: /etc/ftp }\n  products: { panel: { user_prefix: hp_, names: bare, account_roots: [ftp], home_roots: [ftp] } }\n"),
            PolicyError::HomeRoot { root, .. } if root == "ftp"
        ));
        assert!(matches!(
            refused("policy:\n  uid_range: { from: 1000, to: 2000 }\n  file_roots: { www: /var/www }\n  products: { panel: { home_roots: [www] } }\n"),
            PolicyError::HomeRootsStrict { product } if product == "panel"
        ));
        assert!(matches!(
            refused("policy:\n  uid_range: { from: 1000, to: 2000 }\n  products: { panel: { names: bare, home_group: www-data } }\n"),
            PolicyError::HomeGroupWithoutRoots { product } if product == "panel"
        ));
        assert!(matches!(
            refused("policy:\n  uid_range: { from: 1000, to: 2000 }\n  products: { mail: { names: bare }, panel: { names: bare } }\n"),
            PolicyError::BareTwice { first, second } if first == "mail" && second == "panel"
        ));
        assert!(matches!(
            refused(
                "policy:\n  uid_range: { from: 1000, to: 2000 }\n  products: { panel: { names: loose } }\n"
            ),
            PolicyError::Parse(_)
        ));
        for range in [
            "{ from: 999, to: 2000 }",
            "{ from: 60000, to: 65534 }",
            "{ from: 65535, to: 70000 }",
        ] {
            assert!(
                matches!(
                    refused(&format!("policy:\n  uid_range: {range}\n  products: {{ panel: {{ names: bare }} }}\n")),
                    PolicyError::BareRange { product, .. } if product == "panel"
                ),
                "{range}"
            );
        }
        assert!(
            Policy::parse("policy:\n  uid_range: { from: 1000, to: 65533 }\n  products: { panel: { names: bare } }\n")
                .is_ok()
        );
        assert!(
            Policy::parse("policy:\n  uid_range: { from: 10, to: 20 }\n  products: { panel: { user_prefix: hp_ } }\n")
                .is_ok()
        );
        for group in ["\"\"", "root", "Www", "www data", "1www", "\"a:b\""] {
            assert!(
                matches!(
                    refused(&format!("policy:\n  uid_range: {{ from: 1000, to: 2000 }}\n  file_roots: {{ www: /var/www }}\n  products: {{ panel: {{ names: bare, home_roots: [www], home_group: {group} }} }}\n")),
                    PolicyError::HomeGroup { product, .. } if product == "panel"
                ),
                "{group}"
            );
        }
    }

    #[test]
    fn the_shipped_policy_names_the_panel_accounts_bare_and_keeps_its_prefix_after_the_installer_writes_the_range()
     {
        let shipped = include_str!("../../../deploy/agent.yaml");
        let lines: Vec<&str> = shipped
            .lines()
            .filter(|line| line.starts_with("  uid_range:"))
            .collect();
        assert_eq!(lines.len(), 1);
        let installed = shipped.replace(lines[0], "  uid_range: { from: 296608, to: 362143 }");
        let policy = Policy::parse(&installed).unwrap();
        assert_eq!(
            policy.uid_range(),
            Some(UidRange {
                from: 296_608,
                to: 362_143
            })
        );
        let panel = policy.naming("panel").unwrap();
        assert!(panel.bare());
        assert_eq!(panel.home_roots, ["www"]);
        assert_eq!(panel.home_group.as_deref(), Some("www-data"));
        assert_eq!(
            policy.product("panel").unwrap().user_prefix.as_deref(),
            Some("hp_")
        );
        for product in ["bill", "dns"] {
            assert!(!policy.naming(product).unwrap().bare(), "{product}");
        }
    }

    #[test]
    fn a_home_of_an_account_is_the_one_the_panel_makes_and_no_other() {
        let bare = Policy::parse(include_str!("../../../deploy/agent.yaml")).unwrap();
        let strict = Policy::parse(
            "policy:\n  file_roots: { www: /var/www }\n  products: { panel: { user_prefix: hp_, drop_in_prefix: keel-panel- } }\n",
        )
        .unwrap();
        for (policy, account, home, is_home) in [
            (&bare, "shop", "/var/www/shop", true),
            (&bare, "shop", "/var/www/shop/", true),
            (&bare, "shop", "/var/www/blog", false),
            (&bare, "shop", "/home/shop", false),
            (&bare, "shop", "/", false),
            (&strict, "hp_shop", "/var/www/keel-panel-shop", true),
            (&strict, "hp_shop", "/var/www/hp_shop", false),
            (&strict, "shop", "/var/www/keel-panel-shop", false),
        ] {
            let found = policy.is_home("panel", account, Path::new(home));
            assert_eq!(found, is_home, "{account} {home}");
        }
        assert!(!strict.is_home("vm", "shop", Path::new("/var/www/shop")));
    }
}
