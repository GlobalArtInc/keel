use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use keel_types::{
    AgentJob, JobCredential, JobFile, JobFileMode, JobLimits, JobNetwork, JobPhase, JobUser,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::account::{self, Account};
use crate::protocol::{ERROR_EXEC_FAILED, Failure};

pub(super) const PROPERTIES: &str = "--property=LoadState,ActiveState,StatusText";
pub(super) const NOT_ENFORCED: &str = "the kernel of this host does not enforce a list of addresses for a service, so a job with one is not started";

const TOOL: &str = "agent-tool";
const UNIT_PREFIX: &str = "keel-job-";
const JOURNAL_PREFIX: &str = "keel-";
const JOURNAL_LIMIT: usize = 24;
const ID_LIMIT: usize = 64;
const NAME_LIMIT: usize = 63;
const TEXT_LIMIT: usize = 128 * 1024;
const STRING_LIMIT: usize = 32 * 1024;
const CREDENTIALS_LIMIT: usize = 16;
const CREDENTIAL_LIMIT: usize = 64 * 1024;
const FILES_LIMIT: usize = 32;
const ADDRESSES_LIMIT: usize = 64;
const HOSTS_LIMIT: usize = 64;
const HOST_NAMES_LIMIT: usize = 16;
const HOST_NAME_LIMIT: usize = 253;
const HOST_LABEL_LIMIT: usize = 63;
const LOCAL_HOST: &str = "localhost";
const HOSTS: &str = "/etc/hosts";
const PRIVATE_UMASK: &str = "UMask=0077";
const GROUP_UMASK: &str = "UMask=0007";
const WRITABLE_LIMIT: usize = 64;
const MEMORY_MIN: u64 = 16 * 1024 * 1024;
const FILE_SIZE_MIN: u64 = 1024 * 1024;
const RUN_TIME_MIN: Duration = Duration::from_secs(1);
const RUN_TIME_MAX: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const CPU_PERCENT_MAX: u32 = 100_000;
const TASKS_MIN: u32 = 16;
const TASKS_MAX: u32 = 65_536;
const LOADER_PREFIX: &str = "LD_";
const RESERVED_VARIABLES: [&str; 8] = [
    "BASH_ENV",
    "SHELLOPTS",
    "GCONV_PATH",
    "LOCPATH",
    "GLIBC_TUNABLES",
    "SERVICE_RESULT",
    "EXIT_CODE",
    "EXIT_STATUS",
];
const STATUS_TEXT: &str = "StatusText=";
const START_PRE: &str = "ExecStartPre=";
const UNENFORCED_EXIT: &str = "code=exited ; status=77 ";
const PROBE: &str = "/bin/bash -c \"if echo x > /dev/udp/127.0.0.1/9; then exit 77; fi\"";
const BURST: &str = "LogRateLimitBurst=1000";
const BURST_OF_ITS_OWN: &str = "LogRateLimitBurst=20000";
const ALWAYS: [&str; 22] = [
    "Restart=no",
    "KillMode=control-group",
    "TimeoutStopSec=30",
    "NoNewPrivileges=yes",
    "ProtectSystem=strict",
    "ProtectHome=yes",
    "PrivateTmp=yes",
    "ProtectKernelTunables=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelLogs=yes",
    "ProtectControlGroups=yes",
    "ProtectClock=yes",
    "ProtectHostname=yes",
    "RestrictSUIDSGID=yes",
    "RestrictRealtime=yes",
    "LockPersonality=yes",
    PRIVATE_UMASK,
    "NotifyAccess=main",
    "LimitCORE=0",
    "LogRateLimitIntervalSec=30",
    BURST,
    "MemorySwapMax=0",
];
const OF_AN_ACCOUNT: [&str; 13] = [
    "Restart=no",
    "KillMode=control-group",
    "TimeoutStopSec=10",
    "CapabilityBoundingSet=",
    "ProtectProc=invisible",
    "UMask=0022",
    "NotifyAccess=none",
    "LimitCORE=0",
    "LogRateLimitIntervalSec=30",
    BURST,
    "MemorySwapMax=0",
    "CPUWeight=50",
    "IOWeight=50",
];

pub(super) struct Placement<'a> {
    pub(super) product: &'a str,
    pub(super) label: &'a str,
    pub(super) program: &'a Path,
    pub(super) credentials: &'a Path,
    pub(super) files: &'a [String],
    pub(super) folder: Option<(&'a Path, u32)>,
    pub(super) hosts: Option<&'a Path>,
    pub(super) account: Option<&'a Account>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Shown {
    Absent,
    Over,
    Running(Option<String>),
}

pub(super) fn valid_product(id: &str) -> bool {
    id.starts_with(|first: char| first.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() <= ID_LIMIT
        && !id.is_empty()
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub(super) fn valid_name(name: &str) -> bool {
    name.len() <= NAME_LIMIT
        && name.starts_with(|first: char| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
}

fn valid_journal(name: &str) -> bool {
    name.strip_prefix(JOURNAL_PREFIX)
        .is_some_and(|own| own.len() <= JOURNAL_LIMIT && valid_id(own))
}

pub(super) fn label(product: &str, id: &str) -> String {
    format!("{UNIT_PREFIX}{product}-{id}")
}

pub(super) fn is_label(text: &str) -> bool {
    text.strip_prefix(UNIT_PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(product, id)| valid_product(product) && valid_id(id))
}

pub(super) fn check(job: &AgentJob) -> Result<(), Failure> {
    match &job.tool {
        None => path("the program", &job.program).map(drop)?,
        Some(tool) if !job.program.as_os_str().is_empty() || !valid_name(tool) => {
            return Err(Failure::args(format!(
                "a job runs either a program or a tool of its product, and {tool:?} is not a tool, or comes beside a program"
            )));
        }
        Some(_) => {}
    }
    texts(job)?;
    limits(&job.limits, job.files.len())?;
    if let Some(journal) = &job.journal
        && !valid_journal(journal)
    {
        return Err(Failure::args(format!(
            "{journal:?} is not the name of a journal of its own: {JOURNAL_PREFIX} and at most {JOURNAL_LIMIT} lowercase letters, digits and -, no - at the end"
        )));
    }
    if matches!(job.user, JobUser::Account { .. }) {
        check_of_an_account(job)?;
    }
    if let JobUser::Root { writable } = &job.user {
        if writable.len() > WRITABLE_LIMIT {
            return Err(Failure::args(format!(
                "a job writes to at most {WRITABLE_LIMIT} paths"
            )));
        }
        for dir in writable {
            check_writable(dir)?;
        }
    }
    if let Some(folder) = &job.folder {
        check_folder(folder, &job.user)?;
    }
    if let JobNetwork::Only(addresses) = &job.network {
        check_addresses(addresses)?;
    }
    check_hosts(&job.hosts, &job.network)?;
    check_credentials(&job.credentials)?;
    check_files(&job.files)
}

fn check_of_an_account(job: &AgentJob) -> Result<(), Failure> {
    if job.network != JobNetwork::Full {
        return Err(Failure::args(
            "a job of an account has the whole network, as its sites do: a narrower one would keep its programs from the group a file of theirs gives them",
        ));
    }
    if !job.files.is_empty() || job.folder.is_some() || !job.hosts.is_empty() {
        return Err(Failure::args(
            "a job of an account opens what it needs itself and is handed no file, socket, folder or name of a host: the agent would open them as root",
        ));
    }
    if job.tool.is_some() {
        return Err(Failure::args(
            "a tool of a product does not run as an account: its other processes could steer it and speak for it",
        ));
    }
    if job.limits.tasks.is_none() {
        return Err(Failure::args(
            "a job of an account names the number of its tasks",
        ));
    }
    match job.env.keys().find(|name| account::sets(name)) {
        Some(name) => Err(Failure::args(format!(
            "the agent itself sets the variable {name} of a job of an account"
        ))),
        None => Ok(()),
    }
}

fn texts(job: &AgentJob) -> Result<(), Failure> {
    for (position, argument) in job.args.iter().enumerate() {
        if argument.contains(['\0', '\n']) {
            return Err(Failure::args(format!(
                "the argument {} of the job carries a NUL or a newline",
                position + 1
            )));
        }
        if argument.len() > STRING_LIMIT {
            return Err(Failure::args(format!(
                "the argument {} of the job is over {STRING_LIMIT} bytes",
                position + 1
            )));
        }
    }
    for (name, value) in &job.env {
        let named = name.starts_with(|first: char| first.is_ascii_uppercase() || first == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !named {
            return Err(Failure::args(format!(
                "{name:?} is not the name of a variable: uppercase letters, digits and _, not a digit first"
            )));
        }
        if name.starts_with(LOADER_PREFIX) || RESERVED_VARIABLES.contains(&name.as_str()) {
            return Err(Failure::args(format!(
                "the variable {name} would steer the step that records the end of a job as root"
            )));
        }
        if value.contains(['\0', '\n']) {
            return Err(Failure::args(format!(
                "the variable {name} carries a NUL or a newline"
            )));
        }
        if value.len() > STRING_LIMIT {
            return Err(Failure::args(format!(
                "the variable {name} is over {STRING_LIMIT} bytes"
            )));
        }
    }
    let carried = job.args.iter().map(String::len).sum::<usize>()
        + job
            .env
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum::<usize>();
    if carried > TEXT_LIMIT {
        return Err(Failure::args(format!(
            "the arguments and variables of a job are over {TEXT_LIMIT} bytes"
        )));
    }
    Ok(())
}

fn limits(limits: &JobLimits, files: usize) -> Result<(), Failure> {
    if limits.memory < MEMORY_MIN {
        return Err(Failure::args(format!(
            "the memory of a job is at least {MEMORY_MIN} bytes"
        )));
    }
    if !(RUN_TIME_MIN..=RUN_TIME_MAX).contains(&limits.run_time) {
        return Err(Failure::args(format!(
            "the run time of a job is between {} and {} seconds",
            RUN_TIME_MIN.as_secs(),
            RUN_TIME_MAX.as_secs()
        )));
    }
    if limits
        .cpu_percent
        .is_some_and(|percent| !(1..=CPU_PERCENT_MAX).contains(&percent))
    {
        return Err(Failure::args(format!(
            "the cpu_percent of a job is between 1 and {CPU_PERCENT_MAX}"
        )));
    }
    let tasks_min = TASKS_MIN.saturating_add(u32::try_from(files).unwrap_or(TASKS_MAX));
    if limits
        .tasks
        .is_some_and(|tasks| !(tasks_min..=TASKS_MAX).contains(&tasks))
    {
        return Err(Failure::args(format!(
            "the tasks of a job are between {TASKS_MIN}, with one more for each of its files, and {TASKS_MAX}"
        )));
    }
    if limits.file_size.is_some_and(|size| size < FILE_SIZE_MIN) {
        return Err(Failure::args(format!(
            "the file_size of a job is at least {FILE_SIZE_MIN} bytes"
        )));
    }
    Ok(())
}

fn path<'a>(what: &str, path: &'a Path) -> Result<&'a str, Failure> {
    path.to_str()
        .filter(|text| {
            path.is_absolute()
                && !text.contains(char::is_control)
                && !path.components().any(|part| part == Component::ParentDir)
        })
        .ok_or_else(|| {
            Failure::args(format!(
                "{what} {path:?} is not an absolute path without .. and control characters"
            ))
        })
}

fn plain_path(what: &str, at: &Path) -> Result<(), Failure> {
    let text = path(what, at)?;
    if text.contains(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\\')) {
        return Err(Failure::args(format!(
            "{what} {text:?} carries whitespace, a quote or a backslash"
        )));
    }
    Ok(())
}

fn check_writable(dir: &Path) -> Result<(), Failure> {
    plain_path("the writable path", dir)?;
    if dir.components().eq([Component::RootDir]) {
        return Err(Failure::args(
            "the root of the file system is not a writable path of a job",
        ));
    }
    Ok(())
}

fn check_folder(folder: &Path, user: &JobUser) -> Result<(), Failure> {
    if !matches!(user, JobUser::Temporary) {
        return Err(Failure::args(
            "a job of root names the paths it writes to with its user and is given no folder",
        ));
    }
    check_writable(folder)?;
    let normal: PathBuf = folder.components().collect();
    if normal.as_os_str() != folder.as_os_str() {
        return Err(Failure::args(format!(
            "the folder {folder:?} is not a normal path: it is written as {normal:?}"
        )));
    }
    Ok(())
}

fn check_addresses(addresses: &[IpAddr]) -> Result<(), Failure> {
    if addresses.is_empty() || addresses.len() > ADDRESSES_LIMIT {
        return Err(Failure::args(format!(
            "a job names between 1 and {ADDRESSES_LIMIT} addresses"
        )));
    }
    for address in addresses {
        let mapped = matches!(address, IpAddr::V6(address) if address.to_ipv4_mapped().is_some());
        if mapped || address.is_loopback() || address.is_unspecified() || address.is_multicast() {
            return Err(Failure::args(format!(
                "{address} is a loopback, unspecified, multicast or IPv4-mapped address"
            )));
        }
    }
    Ok(())
}

fn check_hosts(hosts: &[(String, IpAddr)], network: &JobNetwork) -> Result<(), Failure> {
    if hosts.is_empty() {
        return Ok(());
    }
    let JobNetwork::Only(addresses) = network else {
        return Err(Failure::args(
            "a job is given names of hosts only with the list of the addresses it reaches",
        ));
    };
    let too_many = || {
        Failure::args(format!(
            "a job is given at most {HOST_NAMES_LIMIT} names of hosts and {HOSTS_LIMIT} addresses for them"
        ))
    };
    if hosts.len() > HOSTS_LIMIT {
        return Err(too_many());
    }
    let mut names = BTreeSet::new();
    for (name, address) in hosts {
        if !is_host_name(name) {
            return Err(Failure::args(format!(
                "{:?} is not the name of a host a job can be given: labels of letters, digits and - with a dot in between, the last one not a number, and not {LOCAL_HOST}",
                first_bytes(name, HOST_NAME_LIMIT)
            )));
        }
        if !addresses.contains(address) {
            return Err(Failure::args(format!(
                "{name} leads to {address}, which is not among the addresses the job reaches"
            )));
        }
        names.insert(name.to_ascii_lowercase());
    }
    if names.len() > HOST_NAMES_LIMIT {
        return Err(too_many());
    }
    Ok(())
}

fn is_host_name(name: &str) -> bool {
    let label = |label: &str| {
        (1..=HOST_LABEL_LIMIT).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    name.len() <= HOST_NAME_LIMIT
        && name.split('.').all(label)
        && !last.bytes().all(|byte| byte.is_ascii_digit())
        && !name.eq_ignore_ascii_case(LOCAL_HOST)
}

pub(super) fn hosts(job: &AgentJob) -> Option<String> {
    if job.hosts.is_empty() {
        return None;
    }
    let own = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
        .map(|address: IpAddr| format!("{address} {LOCAL_HOST}\n"));
    let given = job
        .hosts
        .iter()
        .map(|(name, address)| format!("{address} {name}\n"));
    Some(own.into_iter().chain(given).collect())
}

fn check_credentials(credentials: &[JobCredential]) -> Result<(), Failure> {
    if credentials.len() > CREDENTIALS_LIMIT {
        return Err(Failure::args(format!(
            "a job has at most {CREDENTIALS_LIMIT} credentials"
        )));
    }
    unique(
        "a credential",
        credentials
            .iter()
            .map(|credential| credential.name.as_str()),
    )?;
    match credentials
        .iter()
        .find(|credential| credential.bytes.len() > CREDENTIAL_LIMIT)
    {
        Some(credential) => Err(Failure::args(format!(
            "the credential {} is over {CREDENTIAL_LIMIT} bytes",
            credential.name
        ))),
        None => Ok(()),
    }
}

fn check_files(files: &[JobFile]) -> Result<(), Failure> {
    if files.len() > FILES_LIMIT {
        return Err(Failure::args(format!(
            "a job has at most {FILES_LIMIT} files"
        )));
    }
    unique("a file", files.iter().map(|file| file.name.as_str()))?;
    for file in files {
        let text = path("the file", &file.path)?;
        if text.contains([':', '\\']) {
            return Err(Failure::args(format!(
                "the path {text:?} of a file carries a colon or a backslash"
            )));
        }
        if file.mode == JobFileMode::Socket {
            plain_path("the socket", &file.path)?;
            if text.contains('%') {
                return Err(Failure::args(format!(
                    "the path {text:?} of a socket carries a percent sign"
                )));
            }
        }
    }
    Ok(())
}

fn unique<'a>(what: &str, names: impl Iterator<Item = &'a str>) -> Result<(), Failure> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !valid_name(name) {
            return Err(Failure::args(format!(
                "{name:?} is not the name of {what}: at most {NAME_LIMIT} lowercase letters, digits, _, . and -, a letter or a digit first"
            )));
        }
        if !seen.insert(name) {
            return Err(Failure::args(format!("{name} names {what} twice")));
        }
    }
    Ok(())
}

pub(super) fn digest(job: &AgentJob) -> Result<String, Failure> {
    let user = match &job.user {
        JobUser::Temporary => json!("temporary"),
        JobUser::Root { writable } => json!({ "root": writable }),
        JobUser::Account { name } => json!({ "account": name }),
        other => return Err(unknown("user", other)),
    };
    let network = match &job.network {
        JobNetwork::None => json!("none"),
        JobNetwork::Only(addresses) => json!({ "only": addresses }),
        JobNetwork::Full => json!("full"),
        other => return Err(unknown("network", other)),
    };
    let files = job
        .files
        .iter()
        .map(|file| Ok(json!([file.name, file.path, kind(file.mode)?])))
        .collect::<Result<Vec<Value>, Failure>>()?;
    let credentials: Vec<&str> = job
        .credentials
        .iter()
        .map(|credential| credential.name.as_str())
        .collect();
    let mut seen = json!({
        "program": job.program,
        "args": job.args,
        "env": job.env,
        "user": user,
        "network": network,
        "memory": job.limits.memory,
        "run_time": job.limits.run_time.as_millis().to_string(),
        "cpu_percent": job.limits.cpu_percent,
        "tasks": job.limits.tasks,
        "file_size": job.limits.file_size,
        "credentials": credentials,
        "files": files,
    });
    if let Some(tool) = &job.tool {
        seen["tool"] = json!(tool);
    }
    if let Some(folder) = &job.folder {
        seen["folder"] = json!(folder);
    }
    if !job.hosts.is_empty() {
        seen["hosts"] = json!(job.hosts);
    }
    if let Some(journal) = &job.journal {
        seen["journal"] = json!(journal);
    }
    Ok(Sha256::digest(seen.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn unknown(what: &str, value: &impl std::fmt::Debug) -> Failure {
    Failure::args(format!("this agent does not know the {what} {value:?}"))
}

fn kind(mode: JobFileMode) -> Result<&'static str, Failure> {
    match mode {
        JobFileMode::ReadOnly => Ok(":read-only"),
        JobFileMode::ReadWrite => Ok(""),
        JobFileMode::Socket => Ok("socket"),
        other => Err(unknown("file mode", &other)),
    }
}

fn option(mode: JobFileMode) -> Result<&'static str, Failure> {
    match mode {
        JobFileMode::Socket => Ok(""),
        file => kind(file),
    }
}

pub(super) fn arguments(job: &AgentJob, at: &Placement<'_>) -> Result<Vec<String>, Failure> {
    let label = at.label;
    let mut properties: Vec<String> = match at.account {
        Some(_) => OF_AN_ACCOUNT
            .map(|property| match &job.journal {
                Some(_) if property == BURST => BURST_OF_ITS_OWN,
                _ => property,
            })
            .map(str::to_owned)
            .to_vec(),
        None => ALWAYS
            .map(|property| match at.folder {
                Some(_) if property == PRIVATE_UMASK => GROUP_UMASK,
                _ => property,
            })
            .map(str::to_owned)
            .to_vec(),
    };
    let limits = &job.limits;
    properties.push(format!("MemoryMax={}", limits.memory));
    properties.push(format!("RuntimeMaxSec={}ms", limits.run_time.as_millis()));
    if let Some(percent) = limits.cpu_percent {
        properties.push(format!("CPUQuota={percent}%"));
    }
    if let Some(tasks) = limits.tasks {
        properties.push(format!("TasksMax={tasks}"));
    }
    if let Some(size) = limits.file_size {
        properties.push(format!("LimitFSIZE={size}"));
    }
    match (&job.user, at.account) {
        (JobUser::Temporary, None) => {
            properties.push("DynamicUser=yes".to_owned());
            properties.push("PrivateDevices=yes".to_owned());
            properties.push("CapabilityBoundingSet=".to_owned());
        }
        (JobUser::Root { writable }, None) => properties.extend(
            writable
                .iter()
                .map(|dir| format!("ReadWritePaths={}", dir.display())),
        ),
        (JobUser::Account { .. }, Some(account)) => {
            properties.push(format!("User={}", account.name));
            properties.push(format!("Group={}", account.gid));
            properties.push(format!("WorkingDirectory={}", account.home.display()));
            properties.push(format!("Slice=keel-{}-{}.slice", at.product, account.uid));
            properties.push(format!("AssertPathExists={}", at.credentials.display()));
        }
        (other, _) => return Err(unknown("user", other)),
    }
    if let Some((folder, group)) = at.folder {
        properties.push(format!("ReadWritePaths={}", folder.display()));
        properties.push(format!("SupplementaryGroups={group}"));
    }
    match &job.network {
        JobNetwork::None => {
            properties.push("PrivateNetwork=yes".to_owned());
            properties.push("RestrictAddressFamilies=AF_UNIX".to_owned());
        }
        JobNetwork::Only(addresses) => {
            properties.push("IPAddressDeny=any".to_owned());
            properties.extend(
                addresses
                    .iter()
                    .map(|address| format!("IPAddressAllow={address}")),
            );
            properties.push("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6".to_owned());
            properties.push(format!("ExecStartPre={PROBE}"));
        }
        JobNetwork::Full if at.account.is_some() => {}
        JobNetwork::Full => properties
            .push("RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK".to_owned()),
        other => return Err(unknown("network", other)),
    }
    if let Some(hosts) = at.hosts {
        properties.push(format!("BindReadOnlyPaths={}:{HOSTS}", hosts.display()));
    }
    for credential in &job.credentials {
        let name = &credential.name;
        properties.push(format!(
            "LoadCredential={name}:{}",
            at.credentials.join(name).display()
        ));
    }
    for (file, handed) in job.files.iter().zip(at.files) {
        properties.push(format!(
            "OpenFile={handed}:{}{}",
            file.name,
            option(file.mode)?
        ));
    }
    if let Some(journal) = &job.journal {
        properties.push(format!("LogNamespace={journal}"));
    }

    let mut arguments = vec![
        "--quiet".to_owned(),
        "--no-ask-password".to_owned(),
        "--collect".to_owned(),
        "--service-type=exec".to_owned(),
        format!("--unit={label}.service"),
        format!("--description={label}"),
    ];
    arguments.extend(
        properties
            .into_iter()
            .map(|property| format!("--property={property}")),
    );
    let set = at.account.map(Account::environment).into_iter().flatten();
    arguments.extend(set.map(|(name, value)| format!("--setenv={name}={value}")));
    arguments.extend(
        job.env
            .iter()
            .map(|(name, value)| format!("--setenv={name}={value}")),
    );
    arguments.push("--".to_owned());
    arguments.push(at.program.display().to_string());
    if let Some(tool) = &job.tool {
        arguments.extend([TOOL.to_owned(), tool.clone()]);
    }
    arguments.extend(job.args.iter().map(|argument| literal(argument)));
    Ok(arguments)
}

fn literal(argument: &str) -> String {
    argument.replace('$', "$$")
}

pub(super) fn shown(text: &str) -> Result<Shown, Failure> {
    let property = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
    };
    let (Some(load), Some(active)) = (property("LoadState"), property("ActiveState")) else {
        return Err(Failure::new(
            ERROR_EXEC_FAILED,
            "systemctl show did not answer the state of the service",
        ));
    };
    Ok(match (load, active) {
        ("not-found", _) => Shown::Absent,
        (_, "inactive" | "failed") => Shown::Over,
        _ => Shown::Running(property("StatusText").and_then(filled)),
    })
}

pub(super) fn listed(text: &str) -> BTreeSet<&str> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

fn filled(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

pub(super) fn reported(report: &str) -> Option<String> {
    report
        .lines()
        .find_map(|line| line.strip_prefix(STATUS_TEXT))
        .and_then(filled)
}

pub(super) fn unenforced(report: &str) -> bool {
    report
        .lines()
        .any(|line| line.starts_with(START_PRE) && line.contains(UNENFORCED_EXIT))
}

pub(super) fn judged(ended: &str, cancelled: bool) -> (JobPhase, Option<String>) {
    let mut words = ended.split_whitespace();
    let Some(result) = words.next() else {
        return (JobPhase::Lost, None);
    };
    if cancelled {
        return (JobPhase::Cancelled, None);
    }
    let reason = match (result, words.next(), words.next()) {
        ("success", Some("exited"), Some("0")) => return (JobPhase::Succeeded, None),
        ("oom-kill", ..) => "memory".to_owned(),
        ("timeout", ..) => "run_time".to_owned(),
        (_, Some("exited"), Some(status)) if status != "0" => format!("exit {status}"),
        (_, Some("killed" | "dumped"), Some(signal)) => format!("signal {signal}"),
        _ => result.to_owned(),
    };
    (JobPhase::Failed, Some(reason))
}

pub(super) fn first_bytes(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(super) fn turned_over(text: &str) -> String {
    let lines = text.split_terminator('\n').rev();
    lines.flat_map(|line| [line, "\n"]).collect()
}

pub(super) fn last_bytes(text: &str, limit: usize) -> &str {
    let mut start = text.len().saturating_sub(limit);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ERROR_ARGS;

    const HOUR: Duration = Duration::from_secs(3600);
    const NEAR: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

    fn job() -> AgentJob {
        AgentJob::new("copy-1", "/usr/bin/cp", JobLimits::new(MEMORY_MIN, HOUR))
    }

    fn of_an_account() -> AgentJob {
        let mut job = job()
            .user(JobUser::Account {
                name: "alice".to_owned(),
            })
            .network(JobNetwork::Full);
        job.limits = job.limits.tasks(64);
        job
    }

    fn at(files: &[String]) -> Placement<'_> {
        Placement {
            product: "vm",
            label: "keel-job-vm-copy-1",
            program: Path::new("/usr/bin/cp"),
            files,
            credentials: Path::new("/run/keel-agent/credentials/keel-job-vm-copy-1"),
            folder: None,
            hosts: None,
            account: None,
        }
    }

    fn names(count: usize) -> Vec<(String, IpAddr)> {
        let leads = |number| (format!("s{number}.example.org"), NEAR.into());
        (0..count).map(leads).collect()
    }

    fn expected(own: &[&str], command: &[&str]) -> Vec<String> {
        let mut expected: Vec<String> = [
            "--quiet",
            "--no-ask-password",
            "--collect",
            "--service-type=exec",
            "--unit=keel-job-vm-copy-1.service",
            "--description=keel-job-vm-copy-1",
            "--property=Restart=no",
            "--property=KillMode=control-group",
            "--property=TimeoutStopSec=30",
            "--property=NoNewPrivileges=yes",
            "--property=ProtectSystem=strict",
            "--property=ProtectHome=yes",
            "--property=PrivateTmp=yes",
            "--property=ProtectKernelTunables=yes",
            "--property=ProtectKernelModules=yes",
            "--property=ProtectKernelLogs=yes",
            "--property=ProtectControlGroups=yes",
            "--property=ProtectClock=yes",
            "--property=ProtectHostname=yes",
            "--property=RestrictSUIDSGID=yes",
            "--property=RestrictRealtime=yes",
            "--property=LockPersonality=yes",
            "--property=UMask=0077",
            "--property=NotifyAccess=main",
            "--property=LimitCORE=0",
            "--property=LogRateLimitIntervalSec=30",
            "--property=LogRateLimitBurst=1000",
            "--property=MemorySwapMax=0",
            "--property=MemoryMax=16777216",
            "--property=RuntimeMaxSec=3600000ms",
        ]
        .map(str::to_owned)
        .to_vec();
        expected.extend(own.iter().map(|&argument| argument.to_owned()));
        expected.extend(command.iter().map(|&argument| argument.to_owned()));
        expected
    }

    #[test]
    fn a_job_of_a_temporary_user_has_no_capability_no_device_and_no_network() {
        let job = job()
            .args(["--force", "a"])
            .env("STEP", "two words")
            .credential("token", "hunter2")
            .file("disk", "/srv/disks/a b.raw", JobFileMode::ReadOnly)
            .file("copy", "/srv/disks/c.raw", JobFileMode::ReadWrite)
            .socket("peer", "/run/keel-link/peer.sock");
        let files = [9, 10, 11].map(|number| format!("/proc/7/fd/{number}"));
        assert_eq!(
            arguments(&job, &at(&files)).unwrap(),
            expected(
                &[
                    "--property=DynamicUser=yes",
                    "--property=PrivateDevices=yes",
                    "--property=CapabilityBoundingSet=",
                    "--property=PrivateNetwork=yes",
                    "--property=RestrictAddressFamilies=AF_UNIX",
                    "--property=LoadCredential=token:/run/keel-agent/credentials/keel-job-vm-copy-1/token",
                    "--property=OpenFile=/proc/7/fd/9:disk:read-only",
                    "--property=OpenFile=/proc/7/fd/10:copy",
                    "--property=OpenFile=/proc/7/fd/11:peer",
                ],
                &[
                    "--setenv=STEP=two words",
                    "--",
                    "/usr/bin/cp",
                    "--force",
                    "a"
                ],
            )
        );
    }

    #[test]
    fn a_job_with_a_folder_and_hosts_writes_there_with_its_group_and_reads_its_own_names() {
        let job = job()
            .folder("/srv/backups")
            .network(JobNetwork::Only(vec![NEAR.into()]))
            .hosts(vec![("s3.example.org".to_owned(), NEAR.into())]);
        check(&job).unwrap();
        let mut placed = at(&[]);
        placed.folder = Some((Path::new("/srv/backups"), 34));
        placed.hosts = Some(Path::new("/var/lib/keel-agent/jobs/vm/copy-1/hosts"));
        let mut wanted = expected(
            &[
                "--property=DynamicUser=yes",
                "--property=PrivateDevices=yes",
                "--property=CapabilityBoundingSet=",
                "--property=ReadWritePaths=/srv/backups",
                "--property=SupplementaryGroups=34",
                "--property=IPAddressDeny=any",
                "--property=IPAddressAllow=192.0.2.1",
                "--property=RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
                "--property=ExecStartPre=/bin/bash -c \"if echo x > /dev/udp/127.0.0.1/9; then exit 77; fi\"",
                "--property=BindReadOnlyPaths=/var/lib/keel-agent/jobs/vm/copy-1/hosts:/etc/hosts",
            ],
            &["--", "/usr/bin/cp"],
        );
        for argument in &mut wanted {
            if argument == "--property=UMask=0077" {
                "--property=UMask=0007".clone_into(argument);
            }
        }
        assert_eq!(arguments(&job, &placed).unwrap(), wanted);
        assert_eq!(
            hosts(&job).unwrap(),
            "127.0.0.1 localhost\n::1 localhost\n192.0.2.1 s3.example.org\n"
        );
    }

    #[test]
    fn a_tool_is_run_by_the_binary_the_agent_found_with_its_name_before_its_arguments() {
        let tool = AgentJob::tool("copy-1", "vm.carry", job().limits).args(["send", "$1"]);
        check(&tool).unwrap();
        let mut placed = at(&[]);
        placed.program = Path::new("/opt/keel/versions/0.9.0/keel");
        let arguments = arguments(&tool, &placed).unwrap();
        assert!(
            arguments.ends_with(
                &[
                    "--",
                    "/opt/keel/versions/0.9.0/keel",
                    "agent-tool",
                    "vm.carry",
                    "send",
                    "$$1"
                ]
                .map(str::to_owned)
            )
        );
    }

    #[test]
    fn a_job_of_root_writes_where_it_is_told_and_reaches_the_addresses_it_names() {
        let mut job = job()
            .user(JobUser::Root {
                writable: vec!["/srv/disks".into(), "/srv/images".into()],
            })
            .network(JobNetwork::Only(vec![
                "192.0.2.1".parse().unwrap(),
                "2001:db8::1".parse().unwrap(),
            ]));
        job.limits = job
            .limits
            .cpu_percent(150)
            .tasks(64)
            .file_size(FILE_SIZE_MIN);
        assert_eq!(
            arguments(&job, &at(&[])).unwrap(),
            expected(
                &[
                    "--property=CPUQuota=150%",
                    "--property=TasksMax=64",
                    "--property=LimitFSIZE=1048576",
                    "--property=ReadWritePaths=/srv/disks",
                    "--property=ReadWritePaths=/srv/images",
                    "--property=IPAddressDeny=any",
                    "--property=IPAddressAllow=192.0.2.1",
                    "--property=IPAddressAllow=2001:db8::1",
                    "--property=RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
                    "--property=ExecStartPre=/bin/bash -c \"if echo x > /dev/udp/127.0.0.1/9; then exit 77; fi\"",
                ],
                &["--", "/usr/bin/cp"],
            )
        );
        let open = arguments(&job.network(JobNetwork::Full), &at(&[])).unwrap();
        assert!(open.contains(
            &"--property=RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK".to_owned()
        ));
        assert!(!open.iter().any(|argument| argument.contains("IPAddress")));
    }

    #[test]
    fn a_job_of_an_account_is_the_account_in_its_home_and_keeps_the_rights_a_file_gives() {
        let ours = of_an_account()
            .args(["-c", "true"])
            .env("STEP", "1")
            .credential("command", "hunter2")
            .journal("keel-tasks");
        check(&ours).unwrap();
        let account = Account {
            name: "alice".to_owned(),
            uid: 100_001,
            gid: 100_002,
            home: "/var/www/alice".into(),
        };
        let mut placed = at(&[]);
        placed.account = Some(&account);
        let wanted = [
            "--quiet",
            "--no-ask-password",
            "--collect",
            "--service-type=exec",
            "--unit=keel-job-vm-copy-1.service",
            "--description=keel-job-vm-copy-1",
            "--property=Restart=no",
            "--property=KillMode=control-group",
            "--property=TimeoutStopSec=10",
            "--property=CapabilityBoundingSet=",
            "--property=ProtectProc=invisible",
            "--property=UMask=0022",
            "--property=NotifyAccess=none",
            "--property=LimitCORE=0",
            "--property=LogRateLimitIntervalSec=30",
            "--property=LogRateLimitBurst=20000",
            "--property=MemorySwapMax=0",
            "--property=CPUWeight=50",
            "--property=IOWeight=50",
            "--property=MemoryMax=16777216",
            "--property=RuntimeMaxSec=3600000ms",
            "--property=TasksMax=64",
            "--property=User=alice",
            "--property=Group=100002",
            "--property=WorkingDirectory=/var/www/alice",
            "--property=Slice=keel-vm-100001.slice",
            "--property=AssertPathExists=/run/keel-agent/credentials/keel-job-vm-copy-1",
            "--property=LoadCredential=command:/run/keel-agent/credentials/keel-job-vm-copy-1/command",
            "--property=LogNamespace=keel-tasks",
            "--setenv=HOME=/var/www/alice",
            "--setenv=USER=alice",
            "--setenv=LOGNAME=alice",
            "--setenv=SHELL=/bin/sh",
            "--setenv=PATH=/usr/local/bin:/usr/bin:/bin",
            "--setenv=LANG=C.UTF-8",
            "--setenv=STEP=1",
            "--",
            "/usr/bin/cp",
            "-c",
            "true",
        ];
        assert_eq!(arguments(&ours, &placed).unwrap(), wanted);
        let in_the_journal_of_the_host = arguments(&of_an_account(), &placed).unwrap();
        assert!(in_the_journal_of_the_host.contains(&format!("--property={BURST}")));
        assert_eq!(arguments(&ours, &at(&[])).unwrap_err().key, ERROR_ARGS);
        assert_eq!(arguments(&job(), &placed).unwrap_err().key, ERROR_ARGS);
    }

    #[test]
    fn an_argument_reaches_the_program_as_it_is() {
        for (argument, passed) in [
            ("$HOME", "$$HOME"),
            ("${HOME}$$", "$${HOME}$$$$"),
            ("%n 100% \"a\" 'b' \\x", "%n 100% \"a\" 'b' \\x"),
            ("", ""),
        ] {
            let arguments = arguments(&job().args([argument]), &at(&[])).unwrap();
            assert_eq!(arguments.last().unwrap(), passed);
        }
    }

    #[test]
    fn a_job_outside_the_rules_is_refused_and_the_bounds_themselves_pass() {
        let text = |bytes: usize| "x".repeat(bytes);
        let limited = |limits: JobLimits| AgentJob::new("a", "/bin/true", limits);
        let writable = |path: &str| {
            job().user(JobUser::Root {
                writable: vec![path.into()],
            })
        };
        let writes = |count: usize| {
            job().user(JobUser::Root {
                writable: vec!["/srv".into(); count],
            })
        };
        let only = |addresses: &[&str]| {
            job().network(JobNetwork::Only(
                addresses
                    .iter()
                    .map(|address| address.parse().unwrap())
                    .collect(),
            ))
        };
        let file = |name: &str, path: &str| job().file(name, path, JobFileMode::ReadOnly);
        let program =
            |path: &str| AgentJob::new("a", path, JobLimits::new(MEMORY_MIN, RUN_TIME_MIN));
        let credentials = |count: usize| {
            (0..count).fold(job(), |job, number| {
                job.credential(format!("c{number}"), "x")
            })
        };
        let files = |count: usize| {
            (0..count).fold(job(), |job, number| {
                job.file(format!("f{number}"), "/a", JobFileMode::ReadOnly)
            })
        };
        let reaching = |names: Vec<(String, IpAddr)>| only(&["192.0.2.1"]).hosts(names);
        let named = |name: &str| reaching(vec![(name.to_owned(), NEAR.into())]);
        let tasked = |files: usize, tasks: u32| {
            let mut job = (0..files).fold(job(), |job, number| {
                job.file(format!("f{number}"), "/a", JobFileMode::ReadOnly)
            });
            job.limits = job.limits.tasks(tasks);
            job
        };
        let tool = |name: &str| AgentJob::tool("a", name, job().limits);
        let mut both = tool("vm.carry");
        both.program = "/bin/true".into();
        let mut uncounted = of_an_account();
        uncounted.limits.tasks = None;
        let mut tool_of_an_account = of_an_account();
        tool_of_an_account.program = tool("vm.carry").program;
        tool_of_an_account.tool = tool("vm.carry").tool;
        let refused = [
            tool(""),
            tool("../keel"),
            tool("vm carry"),
            both,
            job().socket("peer", "/run/a b.sock"),
            job().socket("peer", "/run/it's.sock"),
            job().socket("peer", "/run/a:b.sock"),
            job().socket("peer", "/run/%n.sock"),
            job().socket("peer", "run/peer.sock"),
            program("bin/true"),
            program("/bin/../true"),
            program("/bin/tr\u{7}ue"),
            job().args(["a\0b"]),
            job().args(["a\nb"]),
            job().args([text(STRING_LIMIT + 1)]),
            job().args(vec![text(STRING_LIMIT); 4]).args(["x"]),
            job().env("lower", "x"),
            job().env("", "x"),
            job().env("1A", "x"),
            job().env("A=B", "x"),
            job().env("A", "x\ny"),
            job().env("A", "x\0"),
            job().env("A", text(STRING_LIMIT + 1)),
            job()
                .args(vec![text(STRING_LIMIT); 3])
                .env("A", text(STRING_LIMIT)),
            job().env("LD_PRELOAD", "/tmp/x.so"),
            job().env("BASH_ENV", "/tmp/x"),
            job().env("LOCPATH", "/tmp"),
            job().env("GLIBC_TUNABLES", "x"),
            job().env("EXIT_STATUS", "0"),
            limited(JobLimits::new(MEMORY_MIN - 1, HOUR)),
            limited(JobLimits::new(MEMORY_MIN, Duration::from_millis(999))),
            limited(JobLimits::new(MEMORY_MIN, RUN_TIME_MAX + RUN_TIME_MIN)),
            limited(JobLimits::new(MEMORY_MIN, HOUR).cpu_percent(0)),
            limited(JobLimits::new(MEMORY_MIN, HOUR).cpu_percent(CPU_PERCENT_MAX + 1)),
            limited(JobLimits::new(MEMORY_MIN, HOUR).tasks(TASKS_MIN - 1)),
            limited(JobLimits::new(MEMORY_MIN, HOUR).tasks(TASKS_MAX + 1)),
            limited(JobLimits::new(MEMORY_MIN, HOUR).file_size(FILE_SIZE_MIN - 1)),
            writable("/"),
            writable("//."),
            writable("srv"),
            writable("/srv/../etc"),
            writable("/srv/.\\./etc"),
            writable("/srv/a b"),
            writable("/srv/\"a\""),
            writable("/srv/it's"),
            writes(WRITABLE_LIMIT + 1),
            only(&[]),
            only(&["127.0.0.1"]),
            only(&["::1"]),
            only(&["0.0.0.0"]),
            only(&["::"]),
            only(&["224.0.0.1"]),
            only(&["ff02::1"]),
            only(&["::ffff:192.0.2.1"]),
            only(&["192.0.2.1"; ADDRESSES_LIMIT + 1]),
            credentials(CREDENTIALS_LIMIT + 1),
            job().credential("a", "x").credential("a", "y"),
            job().credential("../a", "x"),
            job().credential("A", "x"),
            job().credential(".a", "x"),
            job().credential(text(NAME_LIMIT + 1), "x"),
            job().credential("a", vec![0; CREDENTIAL_LIMIT + 1]),
            files(FILES_LIMIT + 1),
            file("a", "/a").file("a", "/b", JobFileMode::ReadOnly),
            file("a:b", "/a"),
            file("a", "disk"),
            file("a", "/a:b"),
            file("a", "/a/\\x2e\\x2e/b"),
            file("a", "/a/../b"),
            tasked(3, TASKS_MIN + 2),
            tasked(FILES_LIMIT, TASKS_MIN + 31),
            job().folder("srv"),
            job().folder("/"),
            job().folder("/srv/../etc"),
            job().folder("/srv/./backups"),
            job().folder("/srv//backups"),
            job().folder("/srv/backups/"),
            job().folder("/srv/a b"),
            writable("/srv").folder("/srv/backups"),
            job().hosts(names(1)),
            job().network(JobNetwork::Full).hosts(names(1)),
            reaching(names(HOST_NAMES_LIMIT + 1)),
            reaching(vec![names(1).remove(0); HOSTS_LIMIT + 1]),
            reaching(vec![("a.example.org".to_owned(), [192, 0, 2, 2].into())]),
            named(""),
            named("a b"),
            named("a\nb"),
            named("a#b"),
            named("a_b"),
            named("-a"),
            named("a-"),
            named("a..b"),
            named("a."),
            named("192.0.2.7"),
            named("LocalHost"),
            named(&text(HOST_LABEL_LIMIT + 1)),
            named(&["x"; 128].join(".")),
            uncounted,
            tool_of_an_account,
            of_an_account().network(JobNetwork::None),
            of_an_account().network(JobNetwork::Only(vec![NEAR.into()])),
            of_an_account().file("a", "/a", JobFileMode::ReadOnly),
            of_an_account().socket("a", "/a"),
            of_an_account().folder("/srv/backups"),
            of_an_account().hosts(names(1)),
            of_an_account().env("HOME", "/root"),
            of_an_account().env("USER", "root"),
            of_an_account().env("LOGNAME", "root"),
            of_an_account().env("SHELL", "/bin/bash"),
            of_an_account().env("PATH", "/tmp"),
            of_an_account().env("LANG", "C"),
            job().journal(""),
            job().journal("tasks"),
            job().journal("keel-"),
            job().journal("keel-a-"),
            job().journal("keel-A"),
            job().journal("keel-a.b"),
            job().journal("keel-*"),
            job().journal("keel-a b"),
            job().journal(format!("keel-{}", text(JOURNAL_LIMIT + 1))),
        ];
        for job in refused {
            let failure = check(&job).unwrap_err();
            assert_eq!(failure.key, ERROR_ARGS, "{}: {job:?}", failure.detail);
        }
        for job in [
            program("/opt/a b/$x"),
            job().args(vec![text(STRING_LIMIT); 4]),
            job().env("_A1", text(STRING_LIMIT)),
            limited(JobLimits::new(MEMORY_MIN, RUN_TIME_MIN)),
            limited(JobLimits::new(MEMORY_MIN, RUN_TIME_MAX)),
            limited(
                JobLimits::new(MEMORY_MIN, HOUR)
                    .cpu_percent(1)
                    .tasks(TASKS_MIN),
            ),
            limited(
                JobLimits::new(MEMORY_MIN, HOUR)
                    .cpu_percent(CPU_PERCENT_MAX)
                    .tasks(TASKS_MAX)
                    .file_size(FILE_SIZE_MIN),
            ),
            writable("/srv"),
            writes(WRITABLE_LIMIT),
            only(&["192.0.2.1"; ADDRESSES_LIMIT]),
            credentials(CREDENTIALS_LIMIT),
            job().credential(text(NAME_LIMIT), vec![0; CREDENTIAL_LIMIT]),
            files(FILES_LIMIT),
            tasked(3, TASKS_MIN + 3),
            tasked(FILES_LIMIT, TASKS_MIN + 32),
            job().folder("/srv/backups"),
            reaching(names(HOST_NAMES_LIMIT)),
            reaching(vec![names(1).remove(0); HOSTS_LIMIT]),
            named("a"),
            named("S3.eu-1.example.org"),
            named("7.example"),
            named(&text(HOST_LABEL_LIMIT)),
            named(&["x"; 127].join(".")),
            of_an_account().credential("command", "true"),
            of_an_account().env("STEP", "1"),
            job().env("HOME", "/root"),
            job().journal("keel-tasks"),
            job().journal(format!("keel-{}", text(JOURNAL_LIMIT))),
        ] {
            check(&job).unwrap();
        }
        for id in ["a", "0", "copy-1", text(ID_LIMIT).as_str()] {
            assert!(valid_id(id), "{id}");
        }
        for id in [
            "",
            "-a",
            "a-",
            "A",
            "a_b",
            "a.b",
            "a/b",
            "..",
            text(ID_LIMIT + 1).as_str(),
        ] {
            assert!(!valid_id(id), "{id}");
        }
    }

    #[test]
    fn a_digest_changes_with_every_part_of_a_job_but_the_value_of_a_credential() {
        let base = || job().args(["a"]).credential("token", "one");
        let same = digest(&base()).unwrap();
        assert_eq!(
            same, "3f0f22d989abacdb013ca5fec24bcd0e1bfe4f2457bc4068e95973d1c09d476f",
            "a job started by an earlier agent is no longer the same job"
        );
        assert_eq!(
            digest(&job().args(["a"]).credential("token", "two")).unwrap(),
            same
        );
        let mut seen = BTreeSet::from([same]);
        let tool = |name: &str| AgentJob::tool("copy-1", name, job().limits).args(["a"]);
        let mut slower = base();
        slower.limits = slower.limits.cpu_percent(50);
        let mut larger = base();
        larger.limits.memory += 1;
        for other in [
            job().args(["a"]).credential("key", "one"),
            base().args(["b"]),
            base().env("A", "1"),
            base().user(JobUser::Root {
                writable: Vec::new(),
            }),
            base().network(JobNetwork::Full),
            base().file("f", "/a", JobFileMode::ReadOnly),
            base().file("f", "/a", JobFileMode::ReadWrite),
            base().socket("f", "/a"),
            base().folder("/a"),
            base().folder("/b"),
            base().hosts(names(1)),
            base().hosts(names(2)),
            base().user(JobUser::Account {
                name: "alice".to_owned(),
            }),
            base().user(JobUser::Account {
                name: "bob".to_owned(),
            }),
            base().journal("keel-tasks"),
            tool("vm.carry"),
            tool("vm.read"),
            slower,
            larger,
        ] {
            assert!(seen.insert(digest(&other).unwrap()), "{other:?}");
        }
    }

    #[test]
    fn the_words_systemd_leaves_at_the_end_name_the_phase_and_the_reason() {
        for (ended, phase, reason) in [
            ("success exited 0\n", JobPhase::Succeeded, None),
            ("exit-code exited 7\n", JobPhase::Failed, Some("exit 7")),
            (
                "success killed TERM\n",
                JobPhase::Failed,
                Some("signal TERM"),
            ),
            (
                "signal killed KILL\n",
                JobPhase::Failed,
                Some("signal KILL"),
            ),
            (
                "core-dump dumped ABRT\n",
                JobPhase::Failed,
                Some("signal ABRT"),
            ),
            ("timeout killed TERM\n", JobPhase::Failed, Some("run_time")),
            ("oom-kill killed KILL\n", JobPhase::Failed, Some("memory")),
            ("oom-kill exited 0\n", JobPhase::Failed, Some("memory")),
            ("resources  \n", JobPhase::Failed, Some("resources")),
            ("\n", JobPhase::Lost, None),
            ("", JobPhase::Lost, None),
        ] {
            assert_eq!(
                judged(ended, false),
                (phase, reason.map(str::to_owned)),
                "{ended}"
            );
        }
        for ended in ["success exited 0\n", "success killed TERM\n"] {
            assert_eq!(judged(ended, true), (JobPhase::Cancelled, None));
        }
    }

    #[test]
    fn a_text_is_cut_to_its_limit_between_two_characters() {
        assert_eq!(first_bytes("жжж", 3), "ж");
        assert_eq!(last_bytes("жжж", 3), "ж");
        assert_eq!(first_bytes("ab", 3), "ab");
        assert_eq!(last_bytes("ab", 3), "ab");
    }

    #[test]
    fn the_newest_line_that_came_first_is_the_last() {
        for (told, text) in [("", ""), ("b\n\na\n", "a\n\nb\n"), ("a", "a\n")] {
            assert_eq!(turned_over(told), text);
        }
    }
}
