pub(crate) mod files;
#[cfg(test)]
mod live;
mod login;
mod verifier;

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::io::Errno;
use serde_json::{Value, json};

use crate::accounts::{Accounts, User};
use crate::journal;
use crate::policy::{Policy, tool};
use crate::process;
use crate::protocol::{
    ERROR_EXEC_FAILED, ERROR_FOREIGN, ERROR_HELD, ERROR_INTERRUPTED, ERROR_NOT_FOUND, ERROR_PORT,
    ERROR_STOPPED, ERROR_UNAVAILABLE, Failure,
};
use crate::software::{self, Store};
use files::{Folder, Found, PUBLIC, SHARED, drop_if_empty, guarded, is_directory, is_link, look};

use login::LOGIN;
pub(crate) use login::login;

pub(crate) const PROGRAM: &str = "postgresql";
pub(crate) const VERSION: &str = "17";
pub(crate) const NAME: &str = "clients";
pub(crate) const SERVICE: &str = "postgresql@17-clients";
pub(crate) const OWNER: &str = "keel-panel-pg";
pub(crate) const TMPFILES: &str = "keel-panel-pg.conf";
const MAIN: &str = "main";
const PSQL: &str = "psql";
const HOST: &str = "127.0.0.1";
const HOST_V6: &str = "::1";
const DEFAULT_PORT: u16 = 5432;
const FIRST_PORT: u16 = 5433;
const LOWEST_PORT: u16 = 1024;
const UNFINISHED: &str = "postgresql-17-clients.unfinished";
const CONF: &str = "postgresql.conf";
const HBA: &str = "pg_hba.conf";
const IDENT: &str = "pg_ident.conf";
const PG_CTL_CONF: &str = "pg_ctl.conf";
const ENVIRONMENT: &str = "environment";
const START_CONF: &str = "start.conf";
const CONF_D: &str = "conf.d";
const OWN_CONF: &str = "keel-panel.conf";
const DATA_DIRECTORY: &str = "data_directory";
const PORT: &str = "port";
const BASE: &str = "base";
const TABLESPACES: &str = "pg_tblspc";
const WAL: &str = "pg_wal";
const LOG_DIR: &str = "var/log/postgresql";
const LOG: &str = "postgresql-17-clients.log";
const STOP_WITHOUT_SCRIPTS: &str = "ExecStop=\nKillSignal=SIGINT\nTimeoutStopSec=20\n";
const FIRST_OID: u32 = 16384;
const RUNNING: [&str; 2] = ["active", "reloading"];
const ASK_LIMIT: Duration = Duration::from_secs(20);
const MEASURED_LIMIT: usize = 1_000_000;
const HOLDINGS: &str = "holdings";
const ASK_HOLDINGS: &str = "SELECT 'holdings';
SELECT 'the database ' || datname FROM pg_catalog.pg_database WHERE datname NOT IN ('postgres', 'template0', 'template1') ORDER BY datname LIMIT 10;
SELECT 'the role ' || rolname FROM pg_catalog.pg_roles WHERE rolname NOT IN ('keel-panel-pg', 'keel') AND rolname !~ '^pg_' ORDER BY rolname LIMIT 10;
";
const ANSWERS: &str = "SELECT 1;\n";
const CLOSE: &str = "REVOKE ALL ON DATABASE postgres, template1 FROM PUBLIC;\n";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum State {
    Absent,
    Unfinished,
    Loose,
    Ours,
    Foreign(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Auto,
    Manual,
    Disabled,
}

impl Start {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::Disabled => "disabled",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let mut stated = text.lines().filter_map(statement);
        let word = stated.next()?;
        [Self::Auto, Self::Manual, Self::Disabled]
            .into_iter()
            .find(|start| start.as_str() == word)
            .filter(|_| stated.next().is_none())
    }

    fn stated_in(self, text: &str) -> String {
        let mut lines: Vec<&str> = text
            .lines()
            .filter(|line| statement(line).is_none())
            .collect();
        lines.push(self.as_str());
        format!("{}\n", lines.join("\n"))
    }
}

fn statement(line: &str) -> Option<&str> {
    let stated = line.split('#').next().unwrap_or_default().trim();
    (!stated.is_empty()).then_some(stated)
}

#[derive(Debug, PartialEq, Eq)]
struct Listed {
    version: String,
    name: String,
    port: Option<u16>,
}

impl Listed {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split_whitespace();
        Some(Self {
            version: fields.next()?.to_owned(),
            name: fields.next()?.to_owned(),
            port: fields.next()?.parse().ok(),
        })
    }

    fn is(&self, version: &str, name: &str) -> bool {
        self.version == version && self.name == name
    }
}

pub(crate) struct Cluster<'p> {
    policy: &'p Policy,
}

pub(crate) fn of_the_panel(service: &str) -> bool {
    service.contains(PROGRAM) && service != SERVICE
}

pub(crate) fn info(policy: &Policy) -> Result<Value, Failure> {
    let cluster = Cluster::new(policy);
    if cluster.state()? != State::Ours {
        return Ok(json!({ "cluster": null }));
    }
    Ok(json!({ "cluster": {
        "version": VERSION,
        "name": NAME,
        "port": cluster.port()?,
        "running": cluster.running()?,
        "enabled": cluster.start_mode()? == Some(Start::Auto),
        "service": SERVICE,
        "data_bytes": cluster.data_bytes(),
    } }))
}

impl<'p> Cluster<'p> {
    pub(crate) fn new(policy: &'p Policy) -> Self {
        Self { policy }
    }

    fn system(&self, path: &str) -> PathBuf {
        self.policy.tools().system_root.join(path)
    }

    fn conf_dir(&self) -> PathBuf {
        self.system("etc/postgresql").join(VERSION).join(NAME)
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.system("var/lib/postgresql").join(VERSION).join(NAME)
    }

    pub(crate) fn run_dir(&self) -> &Path {
        &self.policy.tools().postgresql_socket
    }

    pub(crate) fn guarded(&self) -> Result<(), Failure> {
        let owner = Accounts::new(self.policy)
            .user(OWNER)?
            .ok_or_else(|| foreign(&format!("its owner {OWNER} is not a user of this host")))?;
        match guarded(self.run_dir(), owner.uid)? {
            Some(reason) => Err(foreign(&reason)),
            None => Ok(()),
        }
    }

    fn pid_file(&self) -> PathBuf {
        self.run_dir().join(format!("{VERSION}-{NAME}.pid"))
    }

    fn tmpfiles_dir(&self) -> PathBuf {
        self.system("etc/tmpfiles.d")
    }

    fn drop_in_dir(&self) -> PathBuf {
        self.system("etc/systemd/system")
            .join(format!("{SERVICE}.service.d"))
    }

    pub(crate) fn proc_root(&self) -> PathBuf {
        self.system("proc")
    }

    pub(crate) fn log(&self) -> PathBuf {
        self.system(LOG_DIR).join(LOG)
    }

    pub(crate) fn state(&self) -> Result<State, Failure> {
        let store = Store::open(&self.policy.tools().software_dir)?;
        let unfinished = match &store {
            Some(store) => self.unfinished(store)?,
            None => false,
        };
        if !unfinished {
            return self.standing();
        }
        Ok(match self.elsewhere()? {
            Some(reason) => State::Foreign(reason),
            None => State::Unfinished,
        })
    }

    pub(crate) fn unfinished(&self, store: &Store) -> Result<bool, Failure> {
        store.flagged(UNFINISHED)
    }

    fn elsewhere(&self) -> Result<Option<String>, Failure> {
        let (conf_dir, data_dir) = (self.conf_dir(), self.data_dir());
        if look(&conf_dir)?.is_some_and(|stat| !is_directory(&stat)) {
            return Ok(Some(format!("{} is not a directory", conf_dir.display())));
        }
        if self.holds_files()? && !self.owned()? {
            return Ok(Some(format!(
                "{} belongs to another user than {OWNER}",
                data_dir.display()
            )));
        }
        let stated = match Folder::open(&conf_dir)? {
            Some(folder) => data_directory(&folder)?,
            None => None,
        };
        Ok(stated.filter(|stated| *stated != data_dir).map(|_| {
            format!(
                "{} names another data directory than {}",
                conf_dir.join(CONF).display(),
                data_dir.display()
            )
        }))
    }

    fn standing(&self) -> Result<State, Failure> {
        if let Some(reason) = self.elsewhere()? {
            return Ok(State::Foreign(reason));
        }
        let (conf_dir, data_dir) = (self.conf_dir(), self.data_dir());
        let folder = Folder::open(&conf_dir)?;
        let configured = match &folder {
            Some(folder) => folder.stat(CONF)?.is_some() || folder.stat(HBA)?.is_some(),
            None => false,
        };
        let Some(folder) = folder.filter(|_| configured) else {
            return self.unconfigured();
        };
        if !self.owned()? {
            return Ok(State::Foreign(format!(
                "{} is missing or empty",
                data_dir.display()
            )));
        }
        if !signed(&folder)? {
            return Ok(State::Foreign(format!(
                "{} has no {CONF_D}/{OWN_CONF} written by the panel",
                conf_dir.display()
            )));
        }
        if !folder.sealed()? {
            return Ok(State::Loose);
        }
        if data_directory(&folder)?.is_none() {
            return Ok(State::Foreign(format!(
                "{} names no data directory",
                conf_dir.join(CONF).display()
            )));
        }
        Ok(State::Ours)
    }

    fn unconfigured(&self) -> Result<State, Failure> {
        let conf_dir = self.conf_dir();
        if self.holds_files()? {
            return Ok(State::Foreign(format!(
                "{} holds files and has no configuration",
                self.data_dir().display()
            )));
        }
        match Folder::open(&conf_dir)? {
            Some(folder) if !folder.names()?.is_empty() && !signed(&folder)? => {
                Ok(State::Foreign(format!(
                    "{} holds files that are not of the panel",
                    conf_dir.display()
                )))
            }
            _ => Ok(State::Absent),
        }
    }

    fn holds_files(&self) -> Result<bool, Failure> {
        let path = self.data_dir();
        match look(&path)? {
            None => Ok(false),
            Some(stat) if !is_directory(&stat) => Ok(true),
            Some(_) => match Folder::open(&path)? {
                Some(folder) => Ok(!folder.names()?.is_empty()),
                None => Ok(false),
            },
        }
    }

    fn owned(&self) -> Result<bool, Failure> {
        let Some(stat) = look(&self.data_dir())? else {
            return Ok(false);
        };
        let owner = Accounts::new(self.policy).user(OWNER)?;
        Ok(is_directory(&stat) && owner.is_some_and(|user| user.uid == stat.st_uid))
    }

    pub(crate) fn ours(&self) -> Result<(), Failure> {
        match self.state()? {
            State::Ours => Ok(()),
            State::Absent => Err(absent()),
            State::Unfinished => Err(Failure::new(
                ERROR_INTERRUPTED,
                format!("the PostgreSQL server for clients, {VERSION}/{NAME}, is not finished"),
            )),
            State::Loose => Err(loose()),
            State::Foreign(reason) => Err(foreign(&reason)),
        }
    }

    pub(crate) fn running(&self) -> Result<bool, Failure> {
        let state = software::standing(self.policy, &format!("{SERVICE}.service"))?.state;
        Ok(RUNNING.contains(&state.as_str()))
    }

    pub(crate) fn awake(&self) -> Result<(), Failure> {
        if self.running()? {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_STOPPED,
            format!("the PostgreSQL server for clients, {SERVICE}, does not run"),
        ))
    }

    pub(crate) fn start_mode(&self) -> Result<Option<Start>, Failure> {
        let Some(folder) = Folder::open(&self.conf_dir())? else {
            return Ok(None);
        };
        Ok(match folder.find(START_CONF)? {
            Found::Nothing => Some(Start::Auto),
            Found::Odd => None,
            Found::File { text, .. } => Start::parse(&text),
        })
    }

    pub(crate) fn startable(&self) -> Result<(), Failure> {
        match self.start_mode()? {
            Some(Start::Auto | Start::Manual) => Ok(()),
            stated => Err(Failure::new(
                ERROR_STOPPED,
                format!(
                    "{} says {}, so {SERVICE} starts only when it is turned on for good",
                    self.conf_dir().join(START_CONF).display(),
                    stated.map_or("nothing the agent knows", Start::as_str)
                ),
            )),
        }
    }

    pub(crate) fn set_start(&self, start: Start) -> Result<(), Failure> {
        let folder = self.conf()?;
        let text = match folder.find(START_CONF)? {
            Found::File { text, .. } => text,
            Found::Nothing | Found::Odd => String::new(),
        };
        folder.put(START_CONF, &start.stated_in(&text), SHARED)?;
        self.reload_units()
    }

    pub(crate) fn hold_down(&self) -> Result<(), Failure> {
        if look(&self.conf_dir())?.is_none() {
            return Ok(());
        }
        self.set_start(Start::Disabled)
    }

    pub(crate) fn reload_units(&self) -> Result<(), Failure> {
        let systemctl = &self.policy.tools().systemctl;
        process::checked(
            systemctl,
            process::tool(
                systemctl,
                ["daemon-reload"],
                &[],
                self.policy.timeout(tool::SYSTEMCTL),
            )?,
        )
        .map(drop)
    }

    pub(crate) fn port(&self) -> Result<u16, Failure> {
        self.stated_port()?.ok_or_else(|| {
            Failure::new(
                ERROR_EXEC_FAILED,
                format!("{} names no port", self.conf_dir().join(CONF).display()),
            )
        })
    }

    fn stated_port(&self) -> Result<Option<u16>, Failure> {
        Ok(match Folder::open(&self.conf_dir())? {
            Some(folder) => setting(&folder, PORT)?.and_then(|port| port.parse().ok()),
            None => None,
        })
    }

    fn others(&self) -> Result<Vec<Listed>, Failure> {
        let root = self.system("etc/postgresql");
        clusters(&root)
            .map_err(|error| Failure::io(root.display(), &error))?
            .into_iter()
            .filter_map(|(version, name)| self.listed(&version, &name).transpose())
            .collect()
    }

    fn listed(&self, version: &str, name: &str) -> Result<Option<Listed>, Failure> {
        let program = &self.policy.tools().pg_lsclusters;
        let limit = self.policy.timeout(tool::PG_LSCLUSTERS).min(ASK_LIMIT);
        let output = match process::tool(program, ["--no-header", "--", version, name], &[], limit)
        {
            Ok(output) if output.status.success() => output,
            Ok(output) => return Err(unlisted(&process::detail(program, &output))),
            Err(failure) if failure.key == ERROR_UNAVAILABLE => return Ok(None),
            Err(failure) => return Err(failure),
        };
        let text = process::stdout(&output);
        text.lines()
            .find_map(Listed::parse)
            .filter(|listed| listed.is(version, name))
            .map(Some)
            .ok_or_else(|| unlisted(&text))
    }

    pub(crate) fn port_for(&self, asked: Option<u16>) -> Result<u16, Failure> {
        let state = self.state()?;
        if let State::Foreign(reason) = &state {
            return Err(foreign(reason));
        }
        if state == State::Ours {
            let port = self.port()?;
            return match asked {
                Some(asked) if asked != port => Err(Failure::new(
                    ERROR_PORT,
                    format!("{VERSION}/{NAME} is already there on the port {port}"),
                )),
                _ => Ok(port),
            };
        }
        let others = self.others()?;
        let own = self.stated_port()?;
        let kept = own.filter(|_| state == State::Loose);
        if let Some(port) = kept
            && refusal(&others, own, port)?.is_none()
        {
            return Ok(port);
        }
        if let Some(port) = asked.or(kept) {
            return match refusal(&others, own, port)? {
                Some(reason) => Err(Failure::new(ERROR_PORT, reason)),
                None => Ok(port),
            };
        }
        for port in FIRST_PORT..=u16::MAX {
            if refusal(&others, own, port)?.is_none() {
                return Ok(port);
            }
        }
        Err(Failure::new(
            ERROR_PORT,
            format!("every port from {FIRST_PORT} is taken"),
        ))
    }

    fn ask(&self, port: u16, sql: &str) -> Result<String, Failure> {
        let tools = self.policy.tools();
        let args = [
            "-u".to_owned(),
            OWNER.to_owned(),
            "--".to_owned(),
            tools.postgresql_bin.join(PSQL).display().to_string(),
            "--no-psqlrc".to_owned(),
            "--no-password".to_owned(),
            "--quiet".to_owned(),
            "--no-align".to_owned(),
            "--tuples-only".to_owned(),
            "--set=ON_ERROR_STOP=1".to_owned(),
            "--set=VERBOSITY=terse".to_owned(),
            format!(
                "--dbname=host={} port={port} user={OWNER} dbname=postgres connect_timeout=5",
                self.run_dir().display()
            ),
        ];
        let limit = self.policy.timeout(tool::RUNUSER).min(ASK_LIMIT);
        let output = process::feed(&tools.runuser, &args, sql.as_bytes(), limit)?;
        Ok(process::stdout(&output))
    }

    pub(crate) fn answers(&self, port: u16) -> Result<(), Failure> {
        self.ask(port, ANSWERS).map(drop)
    }

    pub(crate) fn close(&self, port: u16) -> Result<(), Failure> {
        self.ask(port, CLOSE).map(drop)
    }

    pub(crate) fn empty(&self) -> Result<(), Failure> {
        self.awake()?;
        let answer = self.ask(self.port()?, ASK_HOLDINGS)?;
        let mut lines = answer.lines();
        if lines.next() != Some(HOLDINGS) {
            return Err(Failure::new(
                ERROR_EXEC_FAILED,
                format!("{SERVICE} did not say which databases and roles it holds"),
            ));
        }
        let held: Vec<String> = lines
            .map(|line| line.replace(char::is_control, " "))
            .collect();
        if held.is_empty() {
            Ok(())
        } else {
            Err(holds(&held.join(", ")))
        }
    }

    pub(crate) fn disposable(&self) -> Result<(), Failure> {
        if !self.holds_files()? {
            return Ok(());
        }
        let path = self.data_dir();
        if !self.owned()? {
            return Err(foreign(&format!(
                "{} belongs to another user than {OWNER}",
                path.display()
            )));
        }
        match Folder::open(&path)? {
            Some(data) => spare(&data, &path),
            None => Ok(()),
        }
    }

    pub(crate) fn begin(&self, store: &Store) -> Result<(), Failure> {
        store.flag(UNFINISHED)
    }

    pub(crate) fn finish(&self, store: &Store) -> Result<(), Failure> {
        match self.standing()? {
            State::Ours => self.forget(store),
            State::Loose => Err(loose()),
            State::Foreign(reason) => Err(foreign(&reason)),
            State::Absent | State::Unfinished => Err(absent()),
        }
    }

    pub(crate) fn forget(&self, store: &Store) -> Result<(), Failure> {
        store.unflag(UNFINISHED)
    }

    pub(crate) fn erase(&self) -> Result<(), Failure> {
        if let Some(conf) = Folder::open(&self.conf_dir())? {
            conf.remove(CONF)?;
        }
        for place in ["etc/postgresql", "var/lib/postgresql"] {
            if let Some(folder) = Folder::open(&self.system(place).join(VERSION))? {
                folder.erase(NAME)?;
            }
        }
        let Some(logs) = Folder::open(&self.system(LOG_DIR))? else {
            return Ok(());
        };
        for name in logs.names()?.iter().filter(|name| is_log(name)) {
            logs.remove(name)?;
        }
        Ok(())
    }

    pub(crate) fn gone(&self) -> Result<(), Failure> {
        for path in [self.conf_dir(), self.data_dir()] {
            if look(&path)?.is_some() {
                return Err(Failure::new(
                    ERROR_EXEC_FAILED,
                    format!("{} is still there", path.display()),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn write_unit_files(&self) -> Result<(), Failure> {
        Folder::make(&self.tmpfiles_dir())?.put(
            TMPFILES,
            &format!("d {} 0755 {OWNER} {OWNER} -\n", self.run_dir().display()),
            PUBLIC,
        )?;
        self.write_drop_in("")
    }

    pub(crate) fn stop_without_scripts(&self) -> Result<(), Failure> {
        self.write_drop_in(STOP_WITHOUT_SCRIPTS)?;
        self.reload_units()
    }

    fn write_drop_in(&self, more: &str) -> Result<(), Failure> {
        Folder::make(&self.drop_in_dir())?.put(
            OWN_CONF,
            &format!("[Service]\nPIDFile={}\n{more}", self.pid_file().display()),
            PUBLIC,
        )
    }

    pub(crate) fn remove_unit_files(&self) -> Result<(), Failure> {
        if let Some(folder) = Folder::open(&self.tmpfiles_dir())? {
            folder.remove(TMPFILES)?;
        }
        let drop_in = self.drop_in_dir();
        if let Some(folder) = Folder::open(&drop_in)? {
            folder.remove(OWN_CONF)?;
            drop_if_empty(&drop_in)?;
        }
        Ok(())
    }

    pub(crate) fn write_access(&self) -> Result<(), Failure> {
        self.conf()?.put(HBA, &access(), SHARED)
    }

    pub(crate) fn write_settings(&self) -> Result<(), Failure> {
        self.conf()?
            .make_inner(CONF_D)?
            .put(OWN_CONF, &self.settings(), SHARED)
    }

    fn settings(&self) -> String {
        format!(
            "external_pid_file = '{}'\nlisten_addresses = '{HOST}, {HOST_V6}'\npassword_encryption = 'scram-sha-256'\n",
            self.pid_file().display()
        )
    }

    pub(crate) fn rewrite(&self, port: u16) -> Result<(), Failure> {
        let start = self.start_mode()?.unwrap_or(Start::Auto).stated_in("");
        let conf_dir = self.conf_dir();
        let settings = format!(
            "data_directory = '{}'\nhba_file = '{}'\nident_file = '{}'\nport = {port}\nunix_socket_directories = '{}'\ninclude_dir = '{CONF_D}'\n",
            self.data_dir().display(),
            conf_dir.join(HBA).display(),
            conf_dir.join(IDENT).display(),
            self.run_dir().display()
        );
        let conf = self.conf()?;
        for (name, text) in [
            (CONF, settings.as_str()),
            (IDENT, ""),
            (PG_CTL_CONF, ""),
            (ENVIRONMENT, ""),
            (START_CONF, start.as_str()),
        ] {
            conf.put(name, text, SHARED)?;
        }
        conf.keep_only(&[
            CONF,
            HBA,
            IDENT,
            PG_CTL_CONF,
            ENVIRONMENT,
            START_CONF,
            CONF_D,
        ])?;
        conf.make_inner(CONF_D)?.keep_only(&[OWN_CONF])
    }

    pub(crate) fn sealed(&self) -> Result<bool, Failure> {
        match Folder::open(&self.conf_dir())? {
            Some(folder) => folder.sealed(),
            None => Ok(false),
        }
    }

    pub(crate) fn hand_over(&self, group: u32) -> Result<(), Failure> {
        self.conf()?.hand_over(group)
    }

    fn conf(&self) -> Result<Folder, Failure> {
        Folder::open(&self.conf_dir())?.ok_or_else(absent)
    }

    pub(crate) fn creation(&self, port: u16) -> Vec<String> {
        [
            VERSION,
            NAME,
            "-u",
            OWNER,
            "-g",
            OWNER,
            "-p",
            &port.to_string(),
            "-s",
            &self.run_dir().display().to_string(),
            "--datadir",
            &self.data_dir().display().to_string(),
            "--locale",
            "C.UTF-8",
            "--encoding",
            "UTF8",
            "--start-conf",
            Start::Manual.as_str(),
            "--no-status",
            "--",
            "--auth-local=peer",
            "--auth-host=scram-sha-256",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    pub(crate) fn account_fits(&self, user: &User) -> Result<(), Failure> {
        let managed = self
            .policy
            .uid_range()
            .is_some_and(|range| range.contains(user.uid));
        if user.uid == 0 || managed {
            return Err(foreign(&format!(
                "the user {OWNER} has the id {}, which is not one of a system user",
                user.uid
            )));
        }
        Ok(())
    }

    fn data_bytes(&self) -> Option<u64> {
        let path = self.data_dir();
        match measured(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "the size of the PostgreSQL server for clients is not known");
                None
            }
        }
    }
}

fn access() -> String {
    format!(
        "local all {OWNER} peer
local all {LOGIN} scram-sha-256
host all {LOGIN} all reject
host all all {HOST}/32 scram-sha-256
host all all {HOST_V6}/128 scram-sha-256
local all all scram-sha-256
"
    )
}

fn spare(data: &Folder, path: &Path) -> Result<(), Failure> {
    if data.stat(WAL)?.is_some_and(|stat| is_link(&stat)) {
        return Err(holds(&format!("{WAL} outside of {}", path.display())));
    }
    if let Some(spaces) = data.inner(TABLESPACES)?
        && !spaces.names()?.is_empty()
    {
        return Err(holds("tablespaces"));
    }
    let created = match data.inner(BASE)? {
        Some(base) => base
            .names()?
            .iter()
            .filter(|name| name.parse::<u32>().is_ok_and(|oid| oid >= FIRST_OID))
            .count(),
        None => 0,
    };
    if created > 0 {
        return Err(holds(&format!("{created} database(s) in its files")));
    }
    Ok(())
}

fn signed(folder: &Folder) -> Result<bool, Failure> {
    if !folder.stat(CONF_D)?.is_some_and(|stat| is_directory(&stat)) {
        return Ok(false);
    }
    Ok(match folder.inner(CONF_D)? {
        Some(inner) => matches!(inner.find(OWN_CONF)?, Found::File { own: true, .. }),
        None => false,
    })
}

fn data_directory(folder: &Folder) -> Result<Option<PathBuf>, Failure> {
    Ok(setting(folder, DATA_DIRECTORY)?.map(PathBuf::from))
}

fn setting(folder: &Folder, name: &str) -> Result<Option<String>, Failure> {
    Ok(match folder.find(CONF)? {
        Found::File { text, .. } => assigned(&text, name).map(str::to_owned),
        Found::Nothing | Found::Odd => None,
    })
}

fn assigned<'t>(text: &'t str, name: &str) -> Option<&'t str> {
    let splits = |c: char| c == '=' || c.is_whitespace();
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.trim_start().split_once(splits)?;
            let value = value.trim_start_matches(splits);
            if !key.eq_ignore_ascii_case(name) {
                return None;
            }
            match value.strip_prefix('\'') {
                Some(quoted) => quoted.split_once('\'').map(|(value, _)| value),
                None => value.split(|c: char| c == '#' || c.is_whitespace()).next(),
            }
        })
        .next_back()
}

fn is_log(name: &str) -> bool {
    name.strip_prefix(LOG).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix('.')
                .is_some_and(|rotated| rotated.starts_with(|c: char| c.is_ascii_digit()))
    })
}

fn clusters(root: &Path) -> io::Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for version in entries(root)? {
        let folder = root.join(&version);
        if !is_version(&version) || !folder.is_dir() {
            continue;
        }
        for name in entries(&folder)? {
            let own = version == VERSION && name == NAME;
            if own || !folder.join(&name).join(CONF).exists() {
                continue;
            }
            if askable(&name) {
                found.push((version.clone(), name));
            } else {
                tracing::warn!(
                    ?version,
                    ?name,
                    "the port of a PostgreSQL server with such a name is not looked up"
                );
            }
        }
    }
    found.sort();
    Ok(found)
}

fn entries(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    entries
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

fn is_version(name: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    match name.split_once('.') {
        Some((major, minor)) => digits(major) && digits(minor),
        None => digits(name),
    }
}

fn askable(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || ['.', '_', '-'].contains(&c))
}

fn refusal(others: &[Listed], own: Option<u16>, port: u16) -> Result<Option<String>, Failure> {
    if port < LOWEST_PORT {
        return Ok(Some(format!("{port} is below {LOWEST_PORT}")));
    }
    if let Some(cluster) = others.iter().find(|cluster| cluster.port == Some(port)) {
        return Ok(Some(format!(
            "{port} belongs to the PostgreSQL server {}/{}",
            cluster.version, cluster.name
        )));
    }
    if port == DEFAULT_PORT && !others.iter().any(|cluster| cluster.is(VERSION, MAIN)) {
        return Ok(Some(format!(
            "{port} is kept for the PostgreSQL server {VERSION}/{MAIN}"
        )));
    }
    if own != Some(port) && !vacant(port)? {
        return Ok(Some(format!("another program listens on {port}")));
    }
    Ok(None)
}

fn vacant(port: u16) -> Result<bool, Failure> {
    for host in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        let address = SocketAddr::new(host, port);
        match TcpListener::bind(address) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Ok(false),
            Err(error) if host.is_ipv6() && unknown_here(&error) => {}
            Err(error) => return Err(Failure::io(address, &error)),
        }
    }
    Ok(true)
}

fn unknown_here(error: &io::Error) -> bool {
    matches!(
        Errno::from_io_error(error),
        Some(Errno::ADDRNOTAVAIL | Errno::AFNOSUPPORT)
    )
}

fn measured(root: &Path) -> io::Result<u64> {
    let mut bytes = 0_u64;
    let mut seen = 0_usize;
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound && folder != root => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let meta = match entry.metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                meta => meta?,
            };
            seen += 1;
            if seen > MEASURED_LIMIT {
                return Err(io::Error::other(format!(
                    "more than {MEASURED_LIMIT} files"
                )));
            }
            if meta.is_dir() {
                folders.push(entry.path());
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Ok(bytes)
}

fn absent() -> Failure {
    Failure::new(
        ERROR_NOT_FOUND,
        format!("this host has no PostgreSQL server for clients, {VERSION}/{NAME}"),
    )
}

pub(crate) fn loose() -> Failure {
    Failure::new(
        ERROR_INTERRUPTED,
        format!(
            "the configuration of the PostgreSQL server for clients, {VERSION}/{NAME}, does not belong to root, and an installation writes it anew"
        ),
    )
}

fn unlisted(detail: &str) -> Failure {
    tracing::warn!(
        detail = ?journal::clip(detail),
        "the PostgreSQL servers of this host could not be listed"
    );
    Failure::new(
        ERROR_EXEC_FAILED,
        "the PostgreSQL servers of this host could not be listed, the journal of the agent says why",
    )
}

pub(crate) fn foreign(reason: &str) -> Failure {
    Failure::new(
        ERROR_FOREIGN,
        format!("the PostgreSQL server {VERSION}/{NAME}: {reason}"),
    )
}

fn holds(what: &str) -> Failure {
    Failure::new(
        ERROR_HELD,
        format!("the PostgreSQL server for clients still holds {what}"),
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn start_conf_is_read_as_the_server_scripts_read_it_and_keeps_its_comments() {
        assert_eq!(Start::parse("# a note\n\nauto # on\n"), Some(Start::Auto));
        assert_eq!(Start::parse(" disabled\n"), Some(Start::Disabled));
        for unclear in ["", "# auto\n", "automatic\n", "auto\ndisabled\n"] {
            assert_eq!(Start::parse(unclear), None, "{unclear:?}");
        }
        let stated = Start::Disabled.stated_in("# a note\nauto # on\n");
        assert_eq!(stated, "# a note\ndisabled\n");
        assert_eq!(Start::parse(&stated), Some(Start::Disabled));
        assert_eq!(Start::Auto.stated_in(""), "auto\n");
    }

    #[test]
    fn a_port_is_refused_for_what_holds_it_even_while_that_server_is_down() {
        let others: Vec<Listed> = [
            "17 main 5432 online postgres /var/lib/postgresql/17/main /var/log/a.log",
            "17 shop 6001 down postgres /var/lib/postgresql/17/shop /var/log/b.log",
        ]
        .iter()
        .map(|line| Listed::parse(line).unwrap())
        .collect();
        let refused = |others: &[Listed], port| refusal(others, None, port).unwrap().unwrap();
        assert_eq!(refused(&others, 1023), "1023 is below 1024");
        assert_eq!(
            refused(&others, 5432),
            "5432 belongs to the PostgreSQL server 17/main"
        );
        assert_eq!(
            refused(&others, 6001),
            "6001 belongs to the PostgreSQL server 17/shop"
        );
        assert_eq!(
            refused(&[], 5432),
            "5432 is kept for the PostgreSQL server 17/main"
        );
        for host in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            let socket = match TcpListener::bind((host, 0)) {
                Err(error) if host.is_ipv6() && unknown_here(&error) => continue,
                socket => socket.unwrap(),
            };
            let port = socket.local_addr().unwrap().port();
            assert_eq!(
                refused(&[], port),
                format!("another program listens on {port}")
            );
            assert_eq!(refusal(&others, Some(port), port).unwrap(), None);
        }
        assert_eq!(Listed::parse("17 main"), None);
    }

    #[test]
    fn every_server_but_the_one_for_clients_is_asked_for_its_port() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(clusters(&dir.path().join("absent")).unwrap(), Vec::new());
        for name in [
            "17/main",
            "17/clients",
            "17/old copy",
            "9.6/shop",
            "common/main",
        ] {
            let folder = dir.path().join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(CONF), "").unwrap();
        }
        fs::create_dir(dir.path().join("17/empty")).unwrap();
        fs::write(dir.path().join("18"), "").unwrap();
        let found = clusters(dir.path()).unwrap();
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(version, name)| (version.as_str(), name.as_str()))
            .collect();
        assert_eq!(found, [("17", "main"), ("9.6", "shop")]);
    }

    #[test]
    fn every_unit_of_postgresql_but_the_one_for_clients_is_of_the_panel() {
        for name in [
            "postgresql",
            "postgresql.service",
            "postgresql@17-main",
            "postgresql@17-main.service",
            "postgresql@17-clients.service",
            "postgresql@17\\x2dmain",
            "system-postgresql.slice",
        ] {
            assert!(of_the_panel(name), "{name}");
        }
        for name in [SERVICE, "mariadb", "nginx"] {
            assert!(!of_the_panel(name), "{name}");
        }
    }

    #[test]
    fn files_that_lead_out_of_the_data_directory_are_never_spare() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        for inner in ["base/1", "pg_tblspc", "pg_wal"] {
            fs::create_dir_all(path.join(inner)).unwrap();
        }
        let checked = || {
            let data = Folder::open(&path).unwrap().unwrap();
            spare(&data, &path).map_err(|failure| failure.key)
        };
        assert_eq!(checked(), Ok(()));
        let space = path.join("pg_tblspc/16400");
        symlink(dir.path(), &space).unwrap();
        assert_eq!(checked(), Err(ERROR_HELD.to_owned()));
        fs::remove_file(&space).unwrap();
        fs::remove_dir(path.join(WAL)).unwrap();
        symlink(dir.path(), path.join(WAL)).unwrap();
        assert_eq!(checked(), Err(ERROR_HELD.to_owned()));
    }

    #[test]
    fn the_owner_is_neither_root_nor_an_account_of_a_client() {
        let policy = Policy::parse("policy:\n  uid_range: { from: 20000, to: 29999 }\n").unwrap();
        let fits = |uid| {
            let user = User {
                name: OWNER.to_owned(),
                uid,
                gid: uid,
                home: "/nonexistent".to_owned(),
                shell: "/usr/sbin/nologin".to_owned(),
            };
            Cluster::new(&policy)
                .account_fits(&user)
                .map_err(|failure| failure.key)
        };
        assert_eq!(fits(997), Ok(()));
        for uid in [0, 20000, 29999] {
            assert_eq!(fits(uid), Err(ERROR_FOREIGN.to_owned()), "{uid}");
        }
    }

    #[test]
    fn the_last_data_directory_a_configuration_names_counts() {
        let named = |text| assigned(text, DATA_DIRECTORY);
        assert_eq!(named("#data_directory = 'ConfigDir'\nport = 5433\n"), None);
        assert_eq!(
            named("data_directory = '/srv/a b'\t\t# use data in another directory\n"),
            Some("/srv/a b")
        );
        assert_eq!(
            named("data_directory = '/one'\n  Data_Directory=/two # moved\n"),
            Some("/two")
        );
    }

    #[test]
    fn only_the_log_of_this_server_and_its_rotations_are_its_log() {
        for name in [
            LOG,
            "postgresql-17-clients.log.1",
            "postgresql-17-clients.log.12.gz",
        ] {
            assert!(is_log(name), "{name}");
        }
        for name in [
            "postgresql-17-main.log",
            "postgresql-17-clients.log.d",
            "postgresql-17-clients.logs",
            "postgresql-17-clients2.log",
        ] {
            assert!(!is_log(name), "{name}");
        }
    }
}
