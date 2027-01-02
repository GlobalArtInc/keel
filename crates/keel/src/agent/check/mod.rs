mod node;
mod products;
mod server;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::builder::PossibleValuesParser;
use clap::{Args, ValueEnum};
use keel_host_agent::{
    Agent, DEFAULT_STATE, DEFAULT_TEMPLATES, DEFAULT_USER, Hold, Node, NodeError, Policy,
    PolicyError, state_file,
};
use keel_kernel::doctor::{Check, Layout, Report};
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::{AgentCheck, AgentChecks, CheckStage, CheckStatus};
use nix::unistd::User;
use serde::Serialize;
use tokio::runtime::Builder;

use super::console::{Terminal, Tty, plain};
use super::{Commands, Tools};
use crate::VERSION;
use crate::error::{Error, describe};
use crate::privileged::{
    Catalogue, DEFAULT_NODE, DEFAULT_POLICY, DEFAULT_SYSTEMCTL, DEFAULT_UNIT_DIR,
};
use crate::runtime::Runtime;

const NODE_FILE: &str = "node.yaml";
const LINK_DIR: &str = "/var/lib/keel-link";
const TIMEDATECTL: &str = "timedatectl";
const PRODUCTS_LIMIT: Duration = Duration::from_secs(10);
const START_LIMIT: Duration = Duration::from_secs(5);
const HOLDS_LIMIT: Duration = Duration::from_secs(10);
const TEXT_LIMIT: usize = 512;
const REASONS_LIMIT: usize = 64;

const NAME: &str = "check";
const PRODUCTS_ARG: &str = "products";
const CHECKS: &str = "checks";
const HOLDS: &str = "holds";
const POLICY: &str = "policy";
const VERSIONS: &str = "versions";
const POLICY_FIELDS: &[&str] = &[
    "account_roots",
    "agent_dir",
    "allow",
    "answer_seconds",
    "apt_cache",
    "apt_get",
    "checks",
    "classes",
    "credentials",
    "cron_dir",
    "cron_spool",
    "default_seconds",
    "deny",
    "dpkg",
    "dpkg_query",
    "drop_in_prefix",
    "exec_allow",
    "file_roots",
    "from",
    "getent",
    "groupadd",
    "groupdel",
    "home_group",
    "home_roots",
    "job_sockets",
    "jobs",
    "journalctl",
    "keel",
    "kill",
    "names",
    "packages",
    "pg_createcluster",
    "pg_lsclusters",
    "plugins",
    "policy",
    "postgresql_bin",
    "postgresql_socket",
    "products",
    "repquota",
    "reserved",
    "root",
    "runuser",
    "services",
    "setpriv",
    "setquota",
    "shells",
    "software",
    "software_dir",
    "system_root",
    "systemctl",
    "systemd_run",
    "systemd_tmpfiles",
    "timeouts",
    "to",
    "tools",
    "uid_range",
    "units",
    "user_prefix",
    "useradd",
    "userdel",
    "usermod",
];
const UPDATE_DIR: &str = "update";
const UPDATE_FILES: [(&str, &str); 2] = [
    ("trial.json", "an update is on trial and not confirmed yet"),
    (
        "held.json",
        "the version of this node is held, so it takes no updates",
    ),
];

#[derive(Debug, Args)]
pub(crate) struct CheckArgs {
    #[arg(long, value_enum, help = "What the server is about to do or does")]
    stage: Stage,
    #[arg(long, help = "Print the checks as JSON")]
    json: bool,
    #[arg(
        long = "product",
        value_name = "ID",
        help = "Ask this product, and again for another; without it, the products agent.yaml grants their class"
    )]
    products: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Stage {
    #[value(help = "Keel is not installed yet")]
    Bare,
    #[value(help = "The programs of the products are installed, Keel is not")]
    Ready,
    #[value(help = "This binary is about to become the running version")]
    Start,
    #[value(help = "The node is about to be let go: nothing of a product may be left on it")]
    Empty,
    #[value(help = "Keel works on this server")]
    Running,
}

impl From<Stage> for CheckStage {
    fn from(stage: Stage) -> Self {
        match stage {
            Stage::Bare => Self::Bare,
            Stage::Ready => Self::Ready,
            Stage::Start => Self::Start,
            Stage::Empty => Self::Empty,
            Stage::Running => Self::Running,
        }
    }
}

type Found = Result<Option<Node>, NodeError>;

#[derive(Clone, Debug)]
pub(crate) struct Host {
    root: PathBuf,
    node: PathBuf,
    policy: PathBuf,
    opt: PathBuf,
    state: PathBuf,
    link: PathBuf,
    unit_dir: PathBuf,
    systemctl: PathBuf,
    timedatectl: PathBuf,
    user: String,
    arch: &'static str,
    products_within: Duration,
}

impl Host {
    fn here(opt: PathBuf) -> Self {
        Self {
            root: PathBuf::from("/"),
            node: PathBuf::from(DEFAULT_NODE),
            policy: PathBuf::from(DEFAULT_POLICY),
            opt,
            state: PathBuf::from(DEFAULT_STATE),
            link: PathBuf::from(LINK_DIR),
            unit_dir: PathBuf::from(DEFAULT_UNIT_DIR),
            systemctl: PathBuf::from(DEFAULT_SYSTEMCTL),
            timedatectl: PathBuf::from(TIMEDATECTL),
            user: DEFAULT_USER.to_owned(),
            arch: std::env::consts::ARCH,
            products_within: PRODUCTS_LIMIT,
        }
    }

    pub(crate) fn of_node(policy: PathBuf, layout: &Layout) -> Option<Self> {
        let node = policy.with_file_name(NODE_FILE);
        let absent = matches!(
            fs::symlink_metadata(&node),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        );
        (!absent).then(|| Self {
            node,
            policy,
            unit_dir: layout.unit_dir.clone(),
            systemctl: layout.systemctl.clone(),
            ..Self::here(layout.opt.clone())
        })
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn account(&self) -> Result<u32, String> {
        match User::from_name(&self.user) {
            Ok(Some(user)) => Ok(user.uid.as_raw()),
            Ok(None) => Err(format!("this server has no account {}", self.user)),
            Err(error) => Err(format!(
                "the account {} is not found out: {error}",
                self.user
            )),
        }
    }

    fn agent(&self, policy: Policy, node: Option<Node>) -> Result<Agent, String> {
        let agent = Agent::new(policy, self.account()?, PathBuf::from(DEFAULT_TEMPLATES))
            .kept_in(self.opt.clone(), &self.state);
        Ok(match node {
            Some(node) => agent.on_node(node),
            None => agent,
        })
    }
}

struct Findings {
    id: &'static str,
    problems: Vec<(CheckStatus, String)>,
}

impl Findings {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            problems: Vec::new(),
        }
    }

    fn warn(&mut self, detail: impl Into<String>) {
        self.problems.push((CheckStatus::Warn, detail.into()));
    }

    fn fail(&mut self, detail: impl Into<String>) {
        self.problems.push((CheckStatus::Fail, detail.into()));
    }

    fn finish(self, healthy: impl Into<String>) -> AgentCheck {
        let Some(status) = self.problems.iter().map(|(status, _)| *status).max() else {
            return AgentCheck::ok(self.id, healthy);
        };
        let details: Vec<String> = self
            .problems
            .into_iter()
            .map(|(_, detail)| detail)
            .collect();
        AgentCheck::new(self.id, status, details.join("; "))
    }
}

#[derive(Debug, Serialize)]
struct Row {
    product: Option<String>,
    #[serde(flatten)]
    check: AgentCheck,
}

#[derive(Debug, Serialize)]
pub(crate) struct Table {
    stage: CheckStage,
    version: &'static str,
    at: DateTime<Utc>,
    checks: Vec<Row>,
}

impl Table {
    pub(crate) fn report(&self) -> Report {
        let checks = self.checks.iter().map(|Row { product, check }| {
            let id = match product {
                Some(product) => format!("{product}.{}", check.id),
                None => check.id.clone(),
            };
            let (id, detail) = (plain(&id), plain(&check.detail));
            match check.status {
                CheckStatus::Ok => Check::ok(&id, detail),
                CheckStatus::Warn => Check::warn(&id, detail),
                CheckStatus::Fail => Check::fail(&id, detail),
            }
        });
        Report {
            at: self.at,
            version: self.version.to_owned(),
            checks: checks.collect(),
        }
    }

    fn told(&self, json: bool, terminal: &dyn Terminal) -> ExitCode {
        let report = self.report();
        if json {
            match serde_json::to_string_pretty(self) {
                Ok(text) => terminal.say(&text),
                Err(error) => {
                    terminal.complain(&format!("error: the checks are not written: {error}"));
                    return ExitCode::FAILURE;
                }
            }
        } else {
            terminal.say(report.render().trim_end());
        }
        if report.failed() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

struct Offered {
    assembled: Result<usize, String>,
    holds: Vec<Hold>,
    checks: Vec<AgentChecks>,
}

impl Offered {
    fn of(catalogue: Result<Catalogue, Error>) -> Self {
        let catalogue = match catalogue {
            Ok(catalogue) => catalogue,
            Err(error) => {
                return Self {
                    assembled: Err(one_line(&error)),
                    holds: Vec::new(),
                    checks: Vec::new(),
                };
            }
        };
        let Catalogue {
            operations,
            templates,
            commands,
            duties,
            holds,
            leavings: _,
            tools,
            checks,
        } = catalogue;
        let count = operations.len();
        let assembled = Commands::of(commands)
            .map(drop)
            .map_err(|error| one_line(&error))
            .and_then(|()| Tools::of(tools).map(drop).map_err(|error| one_line(&error)))
            .and_then(|()| {
                Agent::new(Policy::default(), 0, PathBuf::new())
                    .extend(operations, templates)
                    .and_then(|agent| agent.duties(duties))
                    .map_err(|error| one_line(&error))
            })
            .map(|_| count);
        Self {
            assembled,
            holds,
            checks,
        }
    }
}

struct Grounds {
    node: Found,
    policy: Result<Option<Policy>, String>,
    enabled: Option<BTreeSet<String>>,
}

impl Grounds {
    fn of(host: &Host) -> Self {
        let policy = match Policy::load(&host.policy) {
            Ok(policy) => Ok(Some(policy)),
            Err(PolicyError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(without_values(&host.policy, &error)),
        };
        Self {
            node: Node::load(&host.node),
            policy,
            enabled: None,
        }
    }

    fn node(&self) -> Option<&Node> {
        self.node.as_ref().ok().and_then(Option::as_ref)
    }

    fn known(&self) -> Option<&Policy> {
        self.policy.as_ref().ok().and_then(Option::as_ref)
    }

    fn unread(&self, path: &Path) -> Option<String> {
        match &self.policy {
            Ok(Some(_)) => None,
            Ok(None) => Some(format!("{} is not there", path.display())),
            Err(reason) => Some(reason.clone()),
        }
    }
}

fn without_values(path: &Path, error: &PolicyError) -> String {
    let path = path.display();
    let (place, field) = match error {
        PolicyError::Read { source, .. } => return format!("{path} is not read: {source}"),
        PolicyError::Parse(error) => (
            error.location().map(|at| (at.line(), at.column())),
            parsed_field(&error.to_string()),
        ),
        error => (None, ruled_field(error).map(str::to_owned)),
    };
    let place = place.map_or_else(String::new, |(line, column)| {
        format!(" at line {line}, column {column}")
    });
    let field = field.map_or_else(String::new, |field| format!(", field {field}"));
    format!("{path} is not a valid policy{place}{field}")
}

fn parsed_field(message: &str) -> Option<String> {
    let (parent, message) = message.split_once(": ").unwrap_or(("", message));
    let named = ["missing field `", "duplicate field `"]
        .iter()
        .find_map(|lead| message.strip_prefix(lead))
        .and_then(|rest| rest.split_once('`'))
        .map(|(name, _)| name);
    let field: Vec<&str> = parent
        .split(['.', '['])
        .chain(named)
        .filter(|name| POLICY_FIELDS.contains(name))
        .collect();
    (!field.is_empty()).then(|| field.join("."))
}

fn ruled_field(error: &PolicyError) -> Option<&str> {
    Some(match error {
        PolicyError::RelativeRoot { .. } => "file_roots",
        PolicyError::ServiceName(_) => "services",
        PolicyError::EmptyCheck { .. } => "checks",
        PolicyError::EmptyExecAllow => "exec_allow",
        PolicyError::EmptyPrefix { prefix, .. } => prefix,
        PolicyError::UserPrefix { .. } => "user_prefix",
        PolicyError::AccountRoot { .. } | PolicyError::AccountRootsWithoutPrefix { .. } => {
            "account_roots"
        }
        PolicyError::UidRange { .. }
        | PolicyError::BareWithoutRange { .. }
        | PolicyError::BareTwice { .. }
        | PolicyError::BareRange { .. } => "uid_range",
        PolicyError::EmptyTool { .. } => "tools",
        PolicyError::JobSockets(_) => "tools.job_sockets",
        PolicyError::PluginsRoot(_)
        | PolicyError::PluginsPrefix(_)
        | PolicyError::PluginsPrefixOverlap { .. } => "plugins",
        PolicyError::Timeout { .. } | PolicyError::TimeoutTool(_) => "timeouts",
        PolicyError::PackageName(_) => "packages.allow",
        PolicyError::HomeRootsStrict { .. } | PolicyError::HomeRoot { .. } => "home_roots",
        PolicyError::HomeGroupWithoutRoots { .. } | PolicyError::HomeGroup { .. } => "home_group",
        PolicyError::ReservedName(_) => "reserved",
        PolicyError::SoftwareName(_) => "software.allow",
        PolicyError::SoftwareDenied(_) => "software.deny",
        _ => return None,
    })
}

impl Runtime {
    pub(crate) fn naming_products(&self, cli: clap::Command) -> clap::Command {
        let ids: Vec<&'static str> = self.products.iter().map(|product| product.id).collect();
        let known = |arg: clap::Arg| arg.value_parser(PossibleValuesParser::new(ids.clone()));
        cli.mut_subcommands(|command| {
            if command.get_name() != super::NAME {
                return command;
            }
            command.mut_subcommands(|action| {
                if action.get_name() == NAME {
                    action.mut_arg(PRODUCTS_ARG, known)
                } else {
                    action
                }
            })
        })
    }

    pub(super) fn agent_check(&self, opt: PathBuf, args: &CheckArgs) -> Result<ExitCode, Error> {
        let table = self.checked(&Host::here(opt), args.stage.into(), &args.products)?;
        Ok(table.told(args.json, &Tty))
    }

    pub(crate) fn checked(
        &self,
        host: &Host,
        stage: CheckStage,
        named: &[String],
    ) -> Result<Table, Error> {
        let mut grounds = Grounds::of(host);
        let Offered {
            assembled,
            holds,
            checks,
        } = Offered::of(self.host_catalogue());
        if named.is_empty() && products::depends_on_the_panel(stage, &grounds, &checks) {
            grounds.enabled = waited(products::enabled(host))?;
        }
        let own = match stage {
            CheckStage::Bare | CheckStage::Ready => bare(host, &grounds, &assembled)?,
            CheckStage::Start => vec![
                AgentCheck::ok(VERSIONS, format!("this binary is {VERSION}"))
                    .param("version", VERSION),
                policy(host, &grounds, &assembled),
                node::identity(host, &grounds.node),
                node::named(&grounds.node),
            ],
            CheckStage::Empty => vec![held(host, &grounds, &assembled, holds)],
            CheckStage::Running => running(host, &grounds, &assembled)?,
        };
        let limit = match stage {
            CheckStage::Start => host.products_within.min(START_LIMIT),
            _ => host.products_within,
        };
        let mut rows: Vec<Row> = own
            .into_iter()
            .map(|check| Row {
                product: None,
                check,
            })
            .collect();
        if assembled.is_ok() {
            rows.extend(products::without_checks(named, &checks));
        }
        rows.extend(products::asked(host, stage, &grounds, checks, named, limit));
        Ok(Table {
            stage,
            version: VERSION,
            at: Utc::now(),
            checks: rows,
        })
    }
}

fn bare(
    host: &Host,
    grounds: &Grounds,
    assembled: &Result<usize, String>,
) -> Result<Vec<AgentCheck>, Error> {
    let clock = waited(server::clock(host))?;
    let mut checks = vec![
        server::system(host),
        server::arch(host, grounds.node()),
        server::container(host),
        server::systemd(host),
        clock,
        server::space(host),
    ];
    if let Err(reason) = assembled {
        checks.push(AgentCheck::fail(
            CHECKS,
            format!("the checks of the products are not known: {reason}"),
        ));
    }
    Ok(checks)
}

fn running(
    host: &Host,
    grounds: &Grounds,
    assembled: &Result<usize, String>,
) -> Result<Vec<AgentCheck>, Error> {
    let (clock, units, jobs, panel) = waited(async {
        tokio::join!(
            server::clock(host),
            server::units(host, grounds.node()),
            server::jobs(host),
            node::panel(&grounds.node),
        )
    })?;
    Ok(vec![
        server::system(host),
        server::arch(host, grounds.node()),
        server::container(host),
        server::systemd(host),
        clock,
        policy(host, grounds, assembled),
        node::identity(host, &grounds.node),
        node::link(host, &grounds.node),
        versions(host),
        units,
        server::space(host),
        jobs,
        panel,
    ])
}

fn waited<T>(work: impl Future<Output = T>) -> Result<T, Error> {
    let executor = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Error::Executor)?;
    let answer = executor.block_on(work);
    executor.shutdown_background();
    Ok(answer)
}

fn policy(host: &Host, grounds: &Grounds, assembled: &Result<usize, String>) -> AgentCheck {
    let mut findings = Findings::new(POLICY);
    if let Some(reason) = grounds.unread(&host.policy) {
        findings.fail(reason);
    }
    if let Err(reason) = assembled {
        findings.fail(format!(
            "the operations of the products are not assembled: {reason}"
        ));
    }
    findings.finish(format!(
        "{} is read, and {} operations of the products are assembled",
        host.policy.display(),
        assembled.as_ref().copied().unwrap_or_default()
    ))
}

fn held(
    host: &Host,
    grounds: &Grounds,
    assembled: &Result<usize, String>,
    holds: Vec<Hold>,
) -> AgentCheck {
    if let Err(reason) = assembled {
        return AgentCheck::fail(
            HOLDS,
            format!("what the products keep on this host is not known: {reason}"),
        );
    }
    if holds.is_empty() {
        return AgentCheck::ok(HOLDS, "no product of this binary keeps anything on a node");
    }
    let agent = match (grounds.unread(&host.policy), grounds.known()) {
        (None, Some(policy)) => host.agent(policy.clone(), grounds.node().cloned()),
        (reason, _) => Err(format!(
            "the policy was not read: {}",
            reason.unwrap_or_default()
        )),
    };
    let reasons = match agent {
        Ok(agent) => agent.held_by(holds).holds(HOLDS_LIMIT),
        Err(reason) => vec![format!(
            "what the products keep on this host is not known: {reason}"
        )],
    };
    if reasons.is_empty() {
        return AgentCheck::ok(HOLDS, "the products keep nothing on this host");
    }
    let mut shown: Vec<String> = reasons
        .iter()
        .take(REASONS_LIMIT)
        .map(|reason| cut(reason))
        .collect();
    if let Some(more) = reasons.len().checked_sub(REASONS_LIMIT).filter(|&n| n > 0) {
        shown.push(format!("and {more} more"));
    }
    AgentCheck::fail(HOLDS, shown.join("; ")).param("reasons", shown)
}

fn versions(host: &Host) -> AgentCheck {
    let mut findings = Findings::new(VERSIONS);
    let installed = |link: &str| keel_host_agent::installed(&host.opt, link);
    let current = match installed("current") {
        Ok(Some(version)) => {
            if version != VERSION {
                findings.warn(format!(
                    "the version {version} is current, and this binary is {VERSION}"
                ));
            }
            version
        }
        Ok(None) => {
            findings.fail(format!(
                "no version is current under {}",
                host.opt.display()
            ));
            String::new()
        }
        Err(detail) => {
            findings.fail(detail);
            String::new()
        }
    };
    let previous = installed("previous").unwrap_or_else(|detail| {
        findings.warn(detail);
        None
    });
    for (file, meaning) in UPDATE_FILES {
        match state_file(&host.state.join(UPDATE_DIR).join(file)) {
            Ok(Some(_)) => findings.warn(meaning),
            Ok(None) => {}
            Err(failure) => findings.warn(cut(&format!(
                "{file} of the updates is not read: {}",
                failure.detail()
            ))),
        }
    }
    let before = previous.map_or_else(
        || "none before it is kept".to_owned(),
        |previous| format!("{previous} before it is kept"),
    );
    findings
        .finish(format!("{current} is current, {before}"))
        .param("version", current)
}

fn one_line(error: &dyn std::error::Error) -> String {
    describe(error).replace("\n  caused by: ", ": ")
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(TEXT_LIMIT) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod testing {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use keel_sdk::serde_json::json;
    use nix::unistd::geteuid;
    use tempfile::TempDir;

    use super::*;

    pub(super) const NODE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
    pub(super) const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
    pub(super) const SECRET: &str = "the-key-of-the-node";

    pub(super) struct Site {
        dir: TempDir,
        pub(super) host: Host,
    }

    impl Site {
        pub(super) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let at = |path: &str| root.join(path);
            for path in ["run/systemd/system", "var/lib", "opt/bin", "bin"] {
                fs::create_dir_all(at(path)).unwrap();
            }
            let host = Host {
                root: root.to_owned(),
                node: at("etc/keel/node.yaml"),
                policy: at("etc/keel/agent.yaml"),
                opt: at("opt"),
                state: at("state"),
                link: at("link"),
                unit_dir: at("units"),
                systemctl: script(&at("bin/systemctl"), "echo fine"),
                timedatectl: script(&at("bin/timedatectl"), "echo yes"),
                user: User::from_uid(geteuid()).unwrap().unwrap().name,
                arch: "x86_64",
                products_within: PRODUCTS_LIMIT,
            };
            let current = at("opt/versions").join(VERSION).join("keel");
            symlink(current, at("opt/bin/current")).unwrap();
            let site = Self { dir, host };
            site.write(
                "etc/os-release",
                "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\nVERSION_ID=\"13\"\n",
            );
            site.write("proc/1/cgroup", "0::/init.scope\n");
            site.write("units/keel-privileged.service", "[Service]\n");
            site.write("units/keel-link.service", "[Service]\n");
            site.write("etc/keel/agent.yaml", "policy: {}\n");
            site.node(Some(NODE), "panel.example.net:1501", "c");
            let identity = json!({ "version": 1, "current": { "key": SECRET } });
            site.write("link/identity.json", &identity.to_string());
            fs::set_permissions(
                site.host.link.join("identity.json"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            site.write("link/state.json", r#"{ "connected": true, "since": 1 }"#);
            site.contact(None);
            site
        }

        pub(super) fn root(&self) -> &Path {
            self.dir.path()
        }

        pub(super) fn write(&self, path: &str, content: &str) {
            let path = self.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        pub(super) fn node(&self, id: Option<&str>, panel: &str, ca: &str) {
            let id = id.unwrap_or("null");
            self.write(
                "etc/keel/node.yaml",
                &format!(
                    "version: 1\npanel: {panel}\nca: {ca}\ninstance: {INSTANCE}\nnode: {id}\n"
                ),
            );
        }

        pub(super) fn contact(&self, revoked: Option<i64>) {
            let read = |path: &str| fs::read_to_string(path).ok();
            let uptime = read("/proc/uptime")
                .and_then(|text| text.split(' ').next()?.parse::<f64>().ok())
                .map(|seconds| (seconds * 1000.0) as u64);
            let boot = read("/proc/sys/kernel/random/boot_id").map(|id| id.trim().to_owned());
            let contact = json!({
                "version": 1,
                "recordedAt": Utc::now().timestamp_millis(),
                "bootId": boot,
                "uptimeMs": uptime,
                "term": 1,
                "revokedAt": revoked,
            });
            self.write("state/contact.json", &contact.to_string());
        }
    }

    pub(super) fn script(path: &Path, body: &str) -> PathBuf {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::symlink;

    use keel_sdk::CheckStatus::{Fail, Ok as Fine, Warn};
    use keel_sdk::prelude::*;
    use keel_sdk::serde_json;

    use super::super::console::testing::Transcript;
    use super::testing::{SECRET, Site};
    use super::*;
    use crate::VERSION;

    fn init(r: &mut Registrar) -> keel_sdk::Result<()> {
        r.contribute(AgentChecks::new("probe", |context| {
            let known = context.scope().map_or("nothing", |scope| scope.product());
            vec![AgentCheck::ok(
                "heard",
                format!("{:?} with {known}", context.stage()),
            )]
        }))
        .contribute(AgentHold::new("probe", |scope| {
            let kept = scope.policy()["keeps"].as_array().cloned();
            Ok(kept
                .unwrap_or_default()
                .iter()
                .map(Value::to_string)
                .collect())
        }));
        Ok(())
    }

    static MODULE: ModuleDef = ModuleDef {
        id: "probe",
        version: "0.1.0",
        sdk: keel_sdk::VERSION,
        requires: &[],
        migrations: None,
        init,
    };

    static PROBE: ProductManifest = ProductManifest {
        id: "probe",
        name: "product.probe.brand",
        version: "0.1.0",
        api: 1,
        brand: Brand {
            logo: "product.probe.logo",
            hue: 30,
            chroma: 0.1,
        },
        modules: &[&MODULE],
        companion: false,
        bridges: &[],
        setup: None,
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &["user"],
        i18n: &[("en", r#"{ "product": { "probe": { "brand": "Probe" } } }"#)],
        assets: &[],
    };

    fn checked(host: &Host, stage: CheckStage) -> Table {
        naming(host, stage, &[])
    }

    fn naming(host: &Host, stage: CheckStage, named: &[&str]) -> Table {
        let named: Vec<String> = named.iter().map(|id| (*id).to_owned()).collect();
        let runtime = Runtime::new().product(&PROBE);
        runtime.checked(host, stage, &named).unwrap()
    }

    fn told(table: &Table, json: bool) -> (ExitCode, String) {
        let terminal = Transcript::default();
        let code = table.told(json, &terminal);
        (code, terminal.said.into_inner().join("\n"))
    }

    fn statuses(table: &Table) -> Vec<(&str, CheckStatus)> {
        table
            .checks
            .iter()
            .map(|row| (row.check.id.as_str(), row.check.status))
            .collect()
    }

    #[test]
    fn a_server_without_keel_is_checked_without_its_files_its_accounts_and_its_policy() {
        let site = Site::new();
        for path in ["etc/keel", "state", "link", "units", "opt/bin"] {
            fs::remove_dir_all(site.root().join(path)).unwrap();
        }
        let host = Host {
            user: "keel-is-not-installed".to_owned(),
            ..site.host.clone()
        };
        let (code, text) = told(&checked(&host, CheckStage::Bare), false);
        assert_eq!(code, ExitCode::SUCCESS, "{text}");
        assert!(text.contains("the products are not asked: "), "{text}");
        assert!(!text.contains("heard"), "{text}");
        let (_, text) = told(&checked(&host, CheckStage::Ready), true);
        assert!(text.contains("the products are not asked: "), "{text}");

        let table = naming(&host, CheckStage::Bare, &["probe", "probe"]);
        assert!(!table.report().failed(), "{table:?}");
        let ids: Vec<&str> = statuses(&table).iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            [
                "system",
                "arch",
                "container",
                "systemd",
                "clock",
                "space",
                "heard"
            ]
        );
        let (_, text) = told(&table, false);
        assert!(text.contains("probe.heard  Bare with nothing"), "{text}");
    }

    #[test]
    fn a_product_the_binary_does_not_carry_is_refused_with_the_known_ones() {
        let runtime = Runtime::new().product(&PROBE);
        let parsed = |id: &str| {
            let line = ["keel", "agent", "check", "--stage", "bare", "--product", id];
            runtime.matched(&mut runtime.known().unwrap(), &line.map(OsString::from))
        };
        assert!(parsed("probe").is_ok());
        let error = parsed("prob").unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("[possible values: probe]"),
            "{error}"
        );
    }

    #[test]
    fn a_version_does_not_start_over_an_identity_it_cannot_read() {
        let site = Site::new();
        let start = || checked(&site.host, CheckStage::Start);
        let (code, text) = told(&start(), true);
        assert_eq!(code, ExitCode::SUCCESS, "{text}");
        assert!(!text.contains(SECRET), "{text}");
        let shown: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(shown["stage"], "start");
        let own = &shown["checks"][0];
        assert_eq!(own["product"], Value::Null);
        assert_eq!(
            (&own["id"], &own["status"]),
            (&json!("versions"), &json!("ok"))
        );
        assert_eq!(own["params"], json!({ "version": VERSION }));

        fs::write(site.host.link.join("identity.json"), "{").unwrap();
        for json in [false, true] {
            let (code, text) = told(&start(), json);
            assert_eq!(code, ExitCode::FAILURE);
            assert!(text.contains("is not an identity in JSON"), "{text}");
        }
    }

    #[test]
    fn a_node_is_empty_once_every_product_says_that_it_keeps_nothing() {
        let site = Site::new();
        let empty = |policy: &str| {
            site.write("etc/keel/agent.yaml", policy);
            let table = checked(&site.host, CheckStage::Empty);
            let holds = table.checks[0].check.clone();
            assert_eq!(holds.id, "holds");
            holds
        };
        let keeping = |kept: &str| {
            empty(&format!(
                "policy:\n  products:\n    probe: {{ classes: {{ probe: {{ keeps: {kept} }} }} }}\n"
            ))
        };
        assert_eq!(keeping("[]").status, Fine);
        let held = keeping("[web, mail]");
        assert_eq!(
            (held.status, held.detail.as_str()),
            (Fail, r#""web"; "mail""#)
        );
        assert_eq!(held.params["reasons"], json!([r#""web""#, r#""mail""#]));
        assert!(empty("policy: {}\n").detail.contains("no section"));
        assert_eq!(empty("policy: 7\n").status, Fail);
        let none = Runtime::new().checked(&site.host, CheckStage::Empty, &[]);
        assert_eq!(none.unwrap().checks[0].check.status, Fine);
    }

    #[test]
    fn a_policy_that_is_not_valid_is_told_without_its_values() {
        let site = Site::new();
        for (policy, reason) in [
            (
                format!("policy: {SECRET}\n"),
                "at line 1, column 9, field policy",
            ),
            (
                format!("policy:\n  unknown: {SECRET}\n"),
                "at line 2, column 3, field policy",
            ),
            (format!("policy: {{ {SECRET}"), ", field policy"),
            (
                format!("policy: {{ file_roots: {{ {SECRET}: [] }} }}\n"),
                ", field policy.file_roots",
            ),
            (
                "policy: { uid_range: { from: 1 } }\n".to_owned(),
                ", field policy.uid_range.to",
            ),
            (
                format!("policy: {{ file_roots: {{ zones: {SECRET} }} }}\n"),
                "is not a valid policy, field file_roots",
            ),
        ] {
            site.write("etc/keel/agent.yaml", &policy);
            for (stage, id) in [
                (CheckStage::Running, "policy"),
                (CheckStage::Empty, "holds"),
            ] {
                let table = checked(&site.host, stage);
                let (_, text) = told(&table, true);
                assert!(!text.contains(SECRET), "{text}");
                let row = table.checks.iter().find(|row| row.check.id == id);
                let check = &row.unwrap().check;
                assert_eq!(check.status, Fail);
                assert!(
                    check.detail.contains("etc/keel/agent.yaml is not a valid")
                        && check.detail.ends_with(reason),
                    "{check:?}"
                );
            }
        }
    }

    #[test]
    fn the_policy_install_sh_writes_on_a_node_is_read_and_allots_the_users_alone() {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/install.sh");
        let written = std::process::Command::new("bash")
            .args([
                "-c",
                "source \"$1\"; uid_from=100000; uid_to=165535; render_node_policy",
            ])
            .args(["bash", script])
            .output()
            .unwrap();
        assert!(written.status.success(), "{written:?}");
        let site = Site::new();
        site.write(
            "etc/keel/agent.yaml",
            &String::from_utf8(written.stdout).unwrap(),
        );
        let policy = Policy::load(&site.host.policy).unwrap();
        assert_eq!(policy.uids(), Some((100_000, 165_535)));
        assert!(policy.class("panel", "backup").is_none());
        let table = checked(&site.host, CheckStage::Start);
        assert!(statuses(&table).contains(&("policy", Fine)), "{table:?}");
    }

    #[test]
    fn a_product_the_panel_of_the_server_has_not_enabled_is_asked_only_by_its_name() {
        let site = Site::new();
        site.write(
            "etc/keel/agent.yaml",
            "policy:\n  products:\n    probe: { classes: { probe: {} } }\n",
        );
        let answer = site.root().join("answer");
        let keel = format!("opt/versions/{VERSION}/keel");
        site.write(&keel, "");
        testing::script(
            &site.root().join(keel),
            &format!(
                "[ \"$*\" = 'ctl keel.product.list' ] && cat '{}'",
                answer.display()
            ),
        );
        let heard = |named: &[&str]| {
            [CheckStage::Start, CheckStage::Running].map(|stage| {
                let table = naming(&site.host, stage, named);
                statuses(&table).contains(&("heard", Fine))
            })
        };
        let listed = |enabled_at: &str| {
            site.write(
                "answer",
                &format!(r#"{{"data":{{"data":[{{"id":"probe","enabledAt":{enabled_at}}}]}}}}"#),
            );
        };
        listed("null");
        assert_eq!(heard(&[]), [true, true], "a node has no panel to ask");
        fs::remove_file(&site.host.node).unwrap();
        assert_eq!(heard(&[]), [false, false]);
        assert_eq!(heard(&["probe"]), [true, true]);
        listed(r#""2027-01-02T00:00:00Z""#);
        assert_eq!(heard(&[]), [true, true]);
        fs::remove_file(&answer).unwrap();
        assert_eq!(heard(&[]), [true, true], "the panel does not answer");
    }

    #[test]
    fn a_running_server_reads_its_policy_and_knows_its_versions() {
        let site = Site::new();
        fs::remove_file(&site.host.node).unwrap();
        let table = checked(&site.host, CheckStage::Running);
        for (id, status) in statuses(&table) {
            assert_eq!(status, Fine, "{id}: {table:?}");
        }
        assert_eq!(table.checks[table.checks.len() - 1].check.id, "checks");

        site.write("etc/keel/agent.yaml", "policy: { unknown: 1 }\n");
        let table = checked(&site.host, CheckStage::Running);
        assert!(statuses(&table).contains(&("policy", Fail)), "{table:?}");
        fs::remove_file(&site.host.policy).unwrap();
        let table = checked(&site.host, CheckStage::Start);
        assert!(statuses(&table).contains(&("policy", Fail)), "{table:?}");
        let host = &site.host;
        assert!(
            policy(host, &Grounds::of(host), &Err("twice".to_owned()))
                .detail
                .contains("twice")
        );

        site.write(
            "state/update/trial.json",
            r#"{ "from": "0.1.0", "to": "0.2.0" }"#,
        );
        let trial = versions(host);
        assert_eq!(trial.status, Warn);
        assert!(trial.detail.contains("is on trial"), "{trial:?}");
        let file = host.state.join("update/trial.json");
        fs::rename(&file, host.state.join("update/other.json")).unwrap();
        symlink(host.state.join("update/other.json"), &file).unwrap();
        let unread = versions(host);
        assert_eq!(unread.status, Warn);
        assert!(
            unread
                .detail
                .contains("trial.json of the updates is not read: ")
                && !unread.detail.contains("on trial"),
            "{unread:?}"
        );
        fs::remove_file(host.opt.join("bin/current")).unwrap();
        assert_eq!(versions(host).status, Fail);
    }
}
