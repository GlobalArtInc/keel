use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{
    DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, ValueEnum};
use keel::agent;
use keel::sdk::serde_json::{self, Value, json};
use keel_containers_agent::{
    Error, Host, NamePort, NameServer, Program, ProgramError, Programs, Storage, loss_of, unit_of,
};
use keel_containers_engine::{Engine, Kind, Timeouts};
use keel_containers_rules::policy::{self, EngineChoice, Policy, SITE_USERS, Span};

use crate::{section, service};

pub(crate) const POLICY: &str = "etc/keel/agent.yaml";
const UNITS: &str = "etc/systemd/system";
const DOCKER: [&str; 3] = ["usr/bin/dockerd", "usr/sbin/dockerd", "run/docker.sock"];
const PODMAN: [&str; 1] = ["usr/bin/podman"];
const STORAGE: &str = "/var/lib/containers/storage";
const PODMAN_SOCKET: &str = "run/keel-containers/podman.sock";
pub(crate) const KEEPER: &str = "keel-containers.service";
pub(crate) const AGENT: &str = "keel-privileged.service";
const SLICE: &str = "keel-containers.slice";
const KEEPER_UNIT: &str = include_str!("../../../deploy/systemd/keel-containers.service");
const PODMAN_UNIT: &str = include_str!("../../../deploy/systemd/keel-podman.service");
const FOR_PODMAN: [&str; 7] = [
    "podman",
    "catatonit",
    "crun",
    "netavark",
    "aardvark-dns",
    "uidmap",
    "nftables",
];
const FOR_DOCKER: [&str; 1] = ["nftables"];
const ANSWERING: Timeouts = Timeouts::new(Duration::from_secs(5), Duration::from_secs(10));
const SHARED_IDS: &str = "\
The user numbers inside the containers of this Docker are the user numbers of the server.
If the panel may create containers here, a break-in into the panel equals root on this server.
Without that the panel shows containers and their logs, starts and stops them.
The other ways are userns-remap on an empty Docker, or Podman.
May the panel create containers? [yes/No]";
const TWO_ENGINES: &str = "Docker and Podman are both installed, and keel runs containers in one of them. Which one? [docker/podman]";

#[derive(Debug, thiserror::Error)]
pub(crate) enum Fault {
    #[error("the setup changes the system; run it as root")]
    NotRoot,
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("the terminal does not answer: {0}")]
    Terminal(io::Error),
    #[error(transparent)]
    Program(#[from] ProgramError),
    #[error(transparent)]
    Host(#[from] agent::PolicyError),
    #[error("the section of containers in the policy of the host agent is not valid: {0}")]
    Section(#[from] policy::PolicyError),
    #[error(transparent)]
    Layout(#[from] section::Fault),
    #[error("the new policy is not taken, the old one stays: {0}")]
    NewPolicy(service::Fault),
    #[error("the new policy does not read as it was meant, the old one stays")]
    Misread,
    #[error("{} has changed while the command was running; run it again", .0.display())]
    Changed(PathBuf),
    #[error("{} is not a plain file", .0.display())]
    NotPlain(PathBuf),
    #[error(
        "Docker and Podman are both installed; choose one with --engine=docker or --engine=podman"
    )]
    TwoEngines,
    #[error(
        "the policy names both engines as possible and both are installed; write engine: docker or engine: podman into the section of containers"
    )]
    UndecidedPolicy,
    #[error(
        "the section of containers is already in the policy and says otherwise than --{key}={value}; change it there by hand"
    )]
    SaysOtherwise { key: &'static str, value: String },
    #[error(
        "there is no container engine, and only Debian 13 brings a Podman that fits; this server says it is {0:?}"
    )]
    NotDebian(String),
    #[error(
        "the engine is Docker and this server has no Docker; install docker.io of Debian or docker-ce of Docker and run the setup again, or choose Podman with --engine=podman"
    )]
    NoDocker,
    #[error(
        "the policy allots no uid_range, so nothing tells the user numbers of the sites from those of the containers; write uid_range under policy and run the setup again"
    )]
    NoSiteUsers,
    #[error(
        "the storage of Podman is not closed to everyone but root, and this command leaves it as it is; put it right and run the setup again: {0}"
    )]
    OpenStorage(Error),
    #[error("the port of the name server of Podman is not set: {0}")]
    NameServer(Error),
    #[error("Podman does not name the folder of its storage: it says {0:?}")]
    NoStorage(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum SharedIds {
    Refuse,
    Accept,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum EngineName {
    Docker,
    Podman,
}

#[derive(Clone, Copy, Debug, Default, Args)]
pub(crate) struct Asked {
    #[arg(long, help = "Show what would be changed and change nothing")]
    check: bool,
    #[arg(
        long,
        value_name = "ENGINE",
        help = "The engine to use when Docker and Podman are both installed"
    )]
    engine: Option<EngineName>,
    #[arg(
        long,
        value_name = "ANSWER",
        help = "Whether the panel may create containers in a Docker without separate user numbers; without a terminal the answer is refuse"
    )]
    shared_ids: Option<SharedIds>,
}

const READY: &str = "the server is ready for containers";
const NAMES_LATER: &str =
    "the name server of Podman is running, so its port changes at the next start of the server";

type Ask<'a> = &'a mut dyn FnMut(&str) -> io::Result<Option<String>>;
pub(crate) type Say<'a> = &'a mut dyn FnMut(&str);

pub(crate) struct Setup<'a> {
    base: PathBuf,
    programs: Programs,
    asked: Asked,
    ask: Ask<'a>,
    say: Say<'a>,
    changes: usize,
}

struct Wanted {
    engine: Kind,
    policy: Policy,
    text: Option<(String, String)>,
}

impl From<EngineName> for Kind {
    fn from(name: EngineName) -> Self {
        match name {
            EngineName::Docker => Self::Docker,
            EngineName::Podman => Self::Podman,
        }
    }
}

impl<'a> Setup<'a> {
    pub(crate) fn new(base: PathBuf, asked: Asked, ask: Ask<'a>, say: Say<'a>) -> Self {
        Self {
            programs: Programs::under(base.clone()),
            base,
            asked,
            ask,
            say,
            changes: 0,
        }
    }

    pub(crate) fn run(&mut self) -> Result<(), Fault> {
        let wanted = self.wanted()?;
        let mut storage = PathBuf::from(STORAGE);
        let brings_podman = wanted.engine == Kind::Podman && !self.has(&PODMAN);
        if wanted.engine == Kind::Podman {
            self.names().plan().map_err(Fault::NameServer)?;
            if !brings_podman {
                storage = self.storage_of_podman()?;
            }
            self.close_storage(&storage, brings_podman)?;
        }
        self.install(wanted.engine)?;
        if brings_podman && !self.asked.check {
            storage = self.storage_of_podman()?;
            self.close_storage(&storage, brings_podman)?;
        }
        if let Some((before, after)) = &wanted.text {
            self.replace_policy(before, after, &wanted.policy)?;
        }
        self.turn_on(&wanted)?;
        if wanted.engine == Kind::Podman && !self.asked.check {
            let root = self.storage_of_the_service(&storage);
            self.storage_is_closed(&root).map_err(Fault::OpenStorage)?;
        }
        match (self.changes, self.asked.check) {
            (0, _) => (self.say)("nothing to change"),
            (_, true) => (self.say)("nothing is changed: this was a check"),
            (_, false) => (self.say)(READY),
        }
        Ok(())
    }

    fn wanted(&mut self) -> Result<Wanted, Fault> {
        let path = self.base.join(POLICY);
        let host = agent::Policy::load(&path)?;
        let before = text_of_policy(&path)?;
        let users = host.uids().and_then(|(from, to)| Span::new(from, to));
        let users = users.ok_or(Fault::NoSiteUsers)?;
        let named = json!({ "from": users.from(), "to": users.to() });
        if let Some(class) = host.class("containers", "containers") {
            let mut class = class.clone();
            let earlier = class
                .as_object_mut()
                .and_then(|fields| fields.insert(SITE_USERS.to_owned(), named.clone()));
            let policy = Policy::parse(&class)?;
            let engine = self.chosen(&policy)?;
            let text = match earlier == Some(named) {
                true => None,
                false => {
                    let after = section::with_site_users(&before, users)?;
                    Some((before, after))
                }
            };
            return Ok(Wanted {
                engine,
                policy,
                text,
            });
        }
        let engine = match (self.asked.engine, self.has(&DOCKER), self.has(&PODMAN)) {
            (Some(engine), _, _) => engine.into(),
            (None, true, true) => self.one_of_two()?,
            (None, true, false) => Kind::Docker,
            (None, false, _) => Kind::Podman,
        };
        self.is_there(engine)?;
        let accepts = engine == Kind::Docker && self.accepts_shared_ids()?;
        let after = section::added(&before, engine, accepts, users)?;
        let policy = Policy::parse(&json!({
            "engine": section::engine(engine),
            "shared_ids": section::shared_ids(accepts),
            SITE_USERS: named,
        }))?;
        Ok(Wanted {
            engine,
            policy,
            text: Some((before, after)),
        })
    }

    fn chosen(&self, policy: &Policy) -> Result<Kind, Fault> {
        let engine = match policy.engine() {
            EngineChoice::Docker => Kind::Docker,
            EngineChoice::Podman => Kind::Podman,
            EngineChoice::Auto => match (self.has(&DOCKER), self.has(&PODMAN)) {
                (true, true) => return Err(Fault::UndecidedPolicy),
                (true, false) => Kind::Docker,
                (false, _) => Kind::Podman,
            },
        };
        if let Some(asked) = self.asked.engine
            && Kind::from(asked) != engine
        {
            return Err(otherwise("engine", asked));
        }
        let accepts = policy.shared_ids() == policy::SharedIds::Accept;
        if let Some(asked) = self.asked.shared_ids
            && engine == Kind::Docker
            && (asked == SharedIds::Accept) != accepts
        {
            return Err(otherwise("shared-ids", asked));
        }
        self.is_there(engine)?;
        Ok(engine)
    }

    fn is_there(&self, engine: Kind) -> Result<(), Fault> {
        match engine {
            Kind::Docker if !self.has(&DOCKER) => Err(Fault::NoDocker),
            Kind::Podman if !self.has(&PODMAN) => self.is_debian_13(),
            Kind::Docker | Kind::Podman => Ok(()),
        }
    }

    fn one_of_two(&mut self) -> Result<Kind, Fault> {
        let answer = (self.ask)(TWO_ENGINES).map_err(Fault::Terminal)?;
        match answer.as_deref() {
            Some("docker") => Ok(Kind::Docker),
            Some("podman") => Ok(Kind::Podman),
            _ => Err(Fault::TwoEngines),
        }
    }

    fn accepts_shared_ids(&mut self) -> Result<bool, Fault> {
        let socket = self.base.join("run/docker.sock");
        let docker = unit_of(Kind::Docker);
        if self.is_on(docker)? {
            let info =
                Engine::connect(&socket, ANSWERING).and_then(|docker| docker.info(ANSWERING));
            match info {
                Ok(info) if info.userns_remap => return Ok(false),
                Ok(_) => {}
                Err(error) => (self.say)(&format!(
                    "Docker does not say whether it separates user numbers, so it is taken for one that does not: {error}"
                )),
            }
        } else {
            (self.say)(&format!(
                "Docker is stopped, and the setup does not start it. Whether it separates user numbers is not known, so it is taken for one that does not. For a sure answer run systemctl start {docker} and then the setup again"
            ));
        }
        if let Some(asked) = self.asked.shared_ids {
            return Ok(asked == SharedIds::Accept);
        }
        let answer = (self.ask)(SHARED_IDS).map_err(Fault::Terminal)?;
        let accepts = answer.as_deref() == Some("yes");
        if !accepts {
            (self.say)("the panel may not create containers in this Docker: shared_ids: refuse");
        }
        Ok(accepts)
    }

    fn storage_of_podman(&self) -> Result<PathBuf, Fault> {
        let args = ["info", "--format", "{{.Store.GraphRoot}}"];
        let said = self.programs.run(Program::Podman, &args, None)?.whole()?;
        let root = said.out.trim();
        match Path::new(root).is_absolute() {
            true => Ok(root.into()),
            false => Err(Fault::NoStorage(root.to_owned())),
        }
    }

    fn close_storage(&mut self, root: &Path, is_new: bool) -> Result<(), Fault> {
        let path = self.base.join(root.strip_prefix("/").unwrap_or(root));
        let shown = root.display();
        if !path.try_exists().map_err(at(&path))? {
            if self.plan(&format!("make {shown} for root alone")) {
                let above = path.parent().unwrap_or(&path);
                let mut parents = fs::DirBuilder::new();
                parents.recursive(true).mode(0o755);
                parents.create(above).map_err(at(above))?;
                let made = fs::DirBuilder::new().mode(0o700).create(&path);
                made.map_err(at(&path))?;
                self.storage_is_closed(root).map_err(Fault::OpenStorage)?;
            }
            return Ok(());
        }
        let Err(open) = self.storage_is_closed(root) else {
            return Ok(());
        };
        let is_itself = matches!(&open, Error::Open { path, .. } if path == root);
        if !is_itself || (!is_new && !is_unused(&path)?) {
            return Err(Fault::OpenStorage(open));
        }
        if self.plan(&format!("close {shown} to everyone but root")) {
            let (owner, group) = ourselves();
            let storage = File::open(&path).map_err(at(&path))?;
            fchown(&storage, Some(owner), Some(group))
                .and_then(|()| storage.set_permissions(Permissions::from_mode(0o700)))
                .map_err(at(&path))?;
            self.storage_is_closed(root).map_err(Fault::OpenStorage)?;
        }
        Ok(())
    }

    fn storage_is_closed(&self, root: &Path) -> Result<(), Error> {
        let storage = Storage {
            kind: Kind::Podman,
            root_dir: root.to_owned(),
            containerd_images: false,
        };
        let (owner, _) = ourselves();
        Host::new(self.base.clone(), owner).engine_is_closed(&storage, None)
    }

    fn storage_of_the_service(&mut self, known: &Path) -> PathBuf {
        let socket = self.base.join(PODMAN_SOCKET);
        let info = Engine::connect(&socket, ANSWERING).and_then(|podman| podman.info(ANSWERING));
        match info {
            Ok(info) => info.root_dir.into(),
            Err(error) => {
                (self.say)(&format!(
                    "the service of Podman does not say where its storage is, so {} is looked at: {error}",
                    known.display()
                ));
                known.to_owned()
            }
        }
    }

    fn install(&mut self, engine: Kind) -> Result<(), Fault> {
        let packages: &[&str] = match engine {
            Kind::Docker if self.programs.has(Program::Nft) => &[],
            Kind::Docker => &FOR_DOCKER,
            Kind::Podman => &FOR_PODMAN,
        };
        let mut missing = Vec::new();
        for package in packages {
            if !self.is_installed(package)? {
                missing.push(*package);
            }
        }
        if missing.is_empty() || !self.plan(&format!("install {}", missing.join(" "))) {
            return Ok(());
        }
        self.done(Program::AptGet, &["update"])?;
        let mut args = vec!["install", "-y", "--no-install-recommends"];
        args.extend(missing);
        self.done(Program::AptGet, &args)
    }

    fn is_installed(&self, package: &str) -> Result<bool, Fault> {
        let args = ["-W", "-f=${db:Status-Status}", package];
        let answer = self.programs.run(Program::DpkgQuery, &args, None)?;
        Ok(answer.is_success() && answer.out.trim() == "installed")
    }

    fn is_debian_13(&self) -> Result<(), Fault> {
        let path = self.base.join("etc/os-release");
        let release = fs::read_to_string(&path).map_err(at(&path))?;
        let value = |name: &str| {
            let mut lines = release.lines();
            lines
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .map_or("", |value| value.trim_matches('"'))
        };
        let (id, version) = (value("ID"), value("VERSION_ID"));
        match (id, version) {
            ("debian", "13") => Ok(()),
            _ => Err(Fault::NotDebian(format!("{id} {version}"))),
        }
    }

    fn replace_policy(&mut self, before: &str, after: &str, wanted: &Policy) -> Result<(), Fault> {
        let path = self.base.join(POLICY);
        let what = format!(
            "write the section of containers into {}, with the previous file kept as {}",
            path.display(),
            kept_beside(&path).display()
        );
        match self.plan(&what) {
            true => put_policy(&path, before, after, wanted),
            false => Ok(()),
        }
    }

    fn turn_on(&mut self, wanted: &Wanted) -> Result<(), Fault> {
        let slice = format!(
            "[Unit]\nDescription=Every container of keel on this server\nBefore=slices.target\n\n[Slice]\nMemoryMax={}\n",
            wanted.policy.memory_max()
        );
        let podman = unit_of(Kind::Podman);
        let mut units = vec![(SLICE, slice.as_str()), (KEEPER, KEEPER_UNIT)];
        if wanted.engine == Kind::Podman {
            units.push((podman, PODMAN_UNIT));
        }
        let mut changed = Vec::new();
        for (name, text) in &units {
            let path = self.base.join(UNITS).join(name);
            if text_of(&path)?.as_deref() == Some(*text) {
                continue;
            }
            changed.push(*name);
            if self.plan(&format!("write {}", path.display())) {
                let (owner, group) = ourselves();
                Staged::write(&path, text, (owner, group, 0o644))?.put()?;
            }
        }
        if !changed.is_empty() && self.plan("let systemd read its units again") {
            self.done(Program::Systemctl, &["daemon-reload"])?;
        }
        let is_podman_restarted = wanted.engine == Kind::Podman && self.move_name_server()?;
        for (name, _) in &units[1..] {
            let is_stale = changed.contains(name) || wanted.text.is_some();
            let is_fresh = is_podman_restarted && *name == podman;
            if !self.is(name, "is-enabled", "enabled")? && self.plan(&format!("enable {name}")) {
                self.done(Program::Systemctl, &["enable", name])?;
            }
            if !self.is(name, "is-active", "active")? {
                if self.plan(&format!("start {name}")) {
                    self.done(Program::Systemctl, &["start", name])?;
                }
            } else if is_stale && !is_fresh && self.plan(&format!("restart {name}")) {
                self.done(Program::Systemctl, &["restart", name])?;
            }
        }
        if self.is(AGENT, "is-active", "active")? {
            if self.asked.check {
                (self.say)(&format!("every setup ends with a restart of {AGENT}"));
            } else {
                (self.say)(&format!(
                    "==> restart {AGENT}, which reads the policy when it starts"
                ));
                self.done(Program::Systemctl, &["restart", AGENT])?;
            }
        }
        Ok(())
    }

    fn names(&self) -> NameServer {
        NameServer::under(self.base.clone())
    }

    fn move_name_server(&mut self) -> Result<bool, Fault> {
        let names = self.names();
        let mut port = names.plan().map_err(Fault::NameServer)?;
        let users = names.users_elsewhere().map_err(Fault::NameServer)?;
        if port == NamePort::Moved && self.plan(&format!("write {}", names.file().display())) {
            port = names.move_port().map_err(Fault::NameServer)?;
        }
        if port == NamePort::Later {
            (self.say)(NAMES_LATER);
        }
        if port != NamePort::Moved {
            return Ok(false);
        }
        for user in users {
            (self.say)(&loss_of(user));
        }
        let podman = unit_of(Kind::Podman);
        if !self.is(podman, "is-active", "active")? {
            return Ok(false);
        }
        if self.plan(&format!("restart {podman}")) {
            self.done(Program::Systemctl, &["restart", podman])?;
        }
        Ok(true)
    }

    fn plan(&mut self, what: &str) -> bool {
        self.changes += 1;
        planned(self.say, self.asked.check, what)
    }

    fn done(&self, program: Program, args: &[&str]) -> Result<(), Fault> {
        self.programs.run(program, args, None)?.whole()?;
        Ok(())
    }

    fn is(&self, unit: &str, question: &str, answer: &str) -> Result<bool, Fault> {
        let said = self
            .programs
            .run(Program::Systemctl, &[question, unit], None)?;
        Ok(said.out.trim() == answer)
    }

    fn is_on(&self, unit: &str) -> Result<bool, Fault> {
        let said = self
            .programs
            .run(Program::Systemctl, &["is-active", unit], None)?;
        Ok(matches!(said.out.trim(), "active" | "reloading"))
    }

    fn has(&self, paths: &[&str]) -> bool {
        paths.iter().any(|path| {
            let path = self.base.join(path);
            match path.extension() {
                Some(_) => {
                    fs::symlink_metadata(&path).is_ok_and(|found| found.file_type().is_socket())
                }
                None => path.exists(),
            }
        })
    }
}

pub(crate) fn planned(say: Say<'_>, is_check: bool, what: &str) -> bool {
    let line = match is_check {
        true => format!("to do: {what}"),
        false => format!("==> {what}"),
    };
    say(&line);
    !is_check
}

pub(crate) fn kept_beside(policy: &Path) -> PathBuf {
    policy.with_extension("yaml.before-containers")
}

pub(crate) fn put_policy(
    path: &Path,
    before: &str,
    after: &str,
    wanted: &Policy,
) -> Result<(), Fault> {
    let found = plain(path)?;
    let rights = (found.uid(), found.gid(), found.mode() & 0o7777);
    let new = Staged::write(path, after, rights)?;
    let (loaded, _) = service::section(&new.path).map_err(Fault::NewPolicy)?;
    if loaded != *wanted {
        return Err(Fault::Misread);
    }
    Staged::write(&kept_beside(path), before, rights)?.put()?;
    if fs::read_to_string(path).map_err(at(path))? != before {
        return Err(Fault::Changed(path.to_owned()));
    }
    new.put()
}

struct Staged {
    path: PathBuf,
    target: PathBuf,
}

impl Staged {
    fn write(
        target: &Path,
        text: &str,
        (owner, group, mode): (u32, u32, u32),
    ) -> Result<Self, Fault> {
        let mut path = target.as_os_str().to_owned();
        path.push(".keel-new");
        let path = PathBuf::from(path);
        gone(fs::remove_file(&path)).map_err(at(&path))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(at(&path))?;
        let staged = Self {
            path,
            target: target.to_owned(),
        };
        file.write_all(text.as_bytes())
            .and_then(|()| fchown(&file, Some(owner), Some(group)))
            .and_then(|()| file.set_permissions(Permissions::from_mode(mode)))
            .and_then(|()| file.sync_all())
            .map_err(at(&staged.path))?;
        Ok(staged)
    }

    fn put(self) -> Result<(), Fault> {
        fs::rename(&self.path, &self.target).map_err(at(&self.target))?;
        let parent = self.target.parent().unwrap_or(Path::new("/"));
        File::open(parent)
            .and_then(|parent| parent.sync_all())
            .map_err(at(parent))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Err(error) = gone(fs::remove_file(&self.path)) {
            eprintln!("{} is left behind: {error}", self.path.display());
        }
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn ourselves() -> (u32, u32) {
    let owner = rustix::process::geteuid().as_raw();
    (owner, rustix::process::getegid().as_raw())
}

fn is_unused(storage: &Path) -> Result<bool, Fault> {
    for entry in fs::read_dir(storage).map_err(at(storage))? {
        let entry = entry.map_err(at(storage))?;
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        if name == "volumes" {
            if fs::read_dir(&path).map_err(at(&path))?.next().is_some() {
                return Ok(false);
            }
            continue;
        }
        let lists: &[&str] = if name.ends_with("-containers") {
            &["containers.json", "volatile-containers.json"]
        } else if name.ends_with("-images") {
            &["images.json"]
        } else {
            &[]
        };
        for list in lists {
            let Some(text) = text_of(&path.join(list))? else {
                continue;
            };
            let kept = serde_json::from_str::<Vec<Value>>(&text);
            if !matches!(&kept, Ok(kept) if kept.is_empty()) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn plain(path: &Path) -> Result<fs::Metadata, Fault> {
    let found = fs::symlink_metadata(path).map_err(at(path))?;
    match found.is_file() {
        true => Ok(found),
        false => Err(Fault::NotPlain(path.to_owned())),
    }
}

pub(crate) fn text_of_policy(path: &Path) -> Result<String, Fault> {
    plain(path)?;
    fs::read_to_string(path).map_err(at(path))
}

fn text_of(path: &Path) -> Result<Option<String>, Fault> {
    let mut text = String::new();
    match File::open(path).and_then(|mut file| file.read_to_string(&mut text)) {
        Ok(_) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(at(path)(source)),
    }
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> Fault {
    let path = path.to_owned();
    move |source| Fault::Io { path, source }
}

fn otherwise(key: &'static str, value: impl ValueEnum) -> Fault {
    let value = value.to_possible_value();
    Fault::SaysOtherwise {
        key,
        value: value.map_or_else(String::new, |value| value.get_name().to_owned()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::*;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $*" >>"$here/log"
[ "$1" = install ] || exit 0
shift 3
for name; do echo "$name" >>"$here/installed"; done
cp -p "$here/podman-package" "$here/usr/bin/podman"
"#;
    const PODMAN_INFO: &str =
        r#"cat "$here/graphroot" 2>/dev/null || echo /var/lib/containers/storage"#;
    const DPKG_QUERY: &str = r#"grep -qx "$3" "$here/installed" 2>/dev/null && echo installed"#;
    const SYSTEMCTL: &str = r#"case $1 in
  is-enabled) [ -e "$here/enabled-$2" ] && echo enabled || echo disabled ;;
  is-active) [ -e "$here/active-$2" ] && echo active || echo inactive ;;
  *)
    echo "$*" >>"$here/log"
    case $1 in
      enable) : >"$here/enabled-$2" ;;
      start) : >"$here/active-$2" ;;
    esac
    ;;
esac
"#;
    pub(crate) const FOREIGN: &str = "# written by hand\npolicy:\n  uid_range: { from: 100000, to: 165535 }\n  products:\n    # zones\n    dns: { drop_in_prefix: keel-dns- } # keep\n";

    pub(crate) struct Room {
        temporary: tempfile::TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        pub(crate) fn new() -> Self {
            let room = Self {
                temporary: tempfile::tempdir().unwrap(),
                _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
            };
            room.folder("", 0o755);
            for (name, script) in [
                ("apt-get", APT_GET),
                ("dpkg-query", DPKG_QUERY),
                ("systemctl", SYSTEMCTL),
            ] {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script), 0o755);
            }
            room.put_podman("podman-package");
            room.put("etc/os-release", "ID=debian\nVERSION_ID=\"13\"\n", 0o644);
            room.put(POLICY, FOREIGN, 0o640);
            room.put("active-keel-privileged.service", "", 0o644);
            fs::create_dir_all(room.path(UNITS)).unwrap();
            room
        }

        pub(crate) fn path(&self, path: &str) -> PathBuf {
            self.temporary.path().join(path)
        }

        fn folder(&self, path: &str, mode: u32) {
            let mut whole = self.path("");
            for part in Path::new(path) {
                whole.push(part);
                if !whole.exists() {
                    fs::create_dir(&whole).unwrap();
                    fs::set_permissions(&whole, Permissions::from_mode(0o755)).unwrap();
                }
            }
            fs::set_permissions(whole, Permissions::from_mode(mode)).unwrap();
        }

        fn put_podman(&self, path: &str) {
            self.put(path, &(HERE.to_owned() + PODMAN_INFO), 0o755);
        }

        fn storage(&self) -> u32 {
            self.mode(&STORAGE[1..])
        }

        pub(crate) fn mode(&self, path: &str) -> u32 {
            fs::metadata(self.path(path)).unwrap().mode() & 0o777
        }

        pub(crate) fn put(&self, path: &str, text: &str, mode: u32) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        }

        pub(crate) fn read(&self, path: &str) -> String {
            fs::read_to_string(self.path(path)).unwrap()
        }

        fn run(&self, asked: Asked, answer: Option<&str>) -> Result<Vec<String>, Fault> {
            let mut said = Vec::new();
            let mut ask = |_: &str| Ok(answer.map(str::to_owned));
            let mut say = |line: &str| said.push(line.to_owned());
            let base = self.temporary.path().to_owned();
            Setup::new(base, asked, &mut ask, &mut say).run()?;
            Ok(said)
        }

        pub(crate) fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            let (mut files, mut left) = (BTreeMap::new(), vec![self.path("")]);
            while let Some(directory) = left.pop() {
                for entry in fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        left.push(path);
                    } else {
                        let bytes = fs::read(&path).unwrap();
                        files.insert(path, bytes);
                    }
                }
            }
            files
        }
    }

    pub(crate) fn users() -> Span {
        Span::new(100_000, 165_535).unwrap()
    }

    fn accept() -> Asked {
        Asked {
            shared_ids: Some(SharedIds::Accept),
            ..Asked::default()
        }
    }

    #[test]
    fn an_empty_server_gets_podman_the_section_and_the_services_and_a_repeat_changes_nothing() {
        let room = Room::new();
        let before = room.files();
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        let planned = room.run(check, None).unwrap();
        assert!(
            planned[0].starts_with("to do: make /var/lib"),
            "{planned:?}"
        );
        assert!(
            planned[1].starts_with("to do: install podman"),
            "{planned:?}"
        );
        assert!(!room.path(&STORAGE[1..]).exists());
        assert_eq!(room.files(), before);

        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.storage(), 0o700);
        let section = section::text(Kind::Podman, false, users(), 4);
        let policy = room.read(POLICY);
        assert_eq!(policy.replacen(&section, "", 1), FOREIGN);
        assert!(policy.contains(&section));
        assert_eq!(room.read("etc/keel/agent.yaml.before-containers"), FOREIGN);
        let mode = fs::metadata(room.path(POLICY)).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let slice = room.read(&format!("{UNITS}/{SLICE}"));
        assert!(
            slice.ends_with(&format!("MemoryMax={}\n", 8_u64 << 30)),
            "{slice}"
        );
        assert_eq!(
            room.read("log"),
            "apt-get update\n\
             apt-get install -y --no-install-recommends podman catatonit crun netavark aardvark-dns uidmap nftables\n\
             daemon-reload\n\
             enable keel-containers.service\nstart keel-containers.service\n\
             enable keel-podman.service\nstart keel-podman.service\n\
             restart keel-privileged.service\n"
        );

        let mut after = room.files();
        let log = after.get_mut(&room.path("log")).unwrap();
        log.extend_from_slice(b"restart keel-privileged.service\n");
        let again = room.run(Asked::default(), None).unwrap();
        assert_eq!(again.last().unwrap(), "nothing to change");
        assert_eq!(room.files(), after);
    }

    #[test]
    fn the_name_server_moves_before_the_services_start_and_waits_while_it_runs() {
        let room = Room::new();
        let names = NameServer::under(room.path(""));
        let step = format!("write {}", names.file().display());
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        let place = |said: &[String], what: &str| said.iter().position(|line| line.contains(what));
        for asked in [check, Asked::default()] {
            let said = room.run(asked, None).unwrap();
            let written = place(&said, &step).unwrap();
            assert!(written < place(&said, "start keel-containers").unwrap());
            assert_eq!(names.file().exists(), !asked.check);
        }

        fs::remove_file(names.file()).unwrap();
        let running = "run/containers/networks/aardvark-dns/aardvark.pid";
        room.put(running, "77", 0o644);
        room.put("proc/77/cmdline", "aardvark-dns\0-p\x0053\0run\0", 0o444);
        symlink("/usr/lib/podman/aardvark-dns", room.path("proc/77/exe")).unwrap();
        let said = room.run(Asked::default(), None).unwrap();
        assert!(place(&said, NAMES_LATER).is_some(), "{said:?}");
        assert_eq!(said.last().unwrap(), "nothing to change");
        assert!(!names.file().exists());

        fs::remove_file(room.path(running)).unwrap();
        fs::remove_file(room.path("log")).unwrap();
        room.put("proc/77/status", "Uid:\t1000\t1000\t1000\t1000\n", 0o444);
        let said = room.run(Asked::default(), None).unwrap();
        assert!(said.contains(&loss_of(1000)), "{said:?}");
        assert_eq!(
            room.read("log"),
            "restart keel-podman.service\nrestart keel-privileged.service\n"
        );
    }

    #[test]
    fn a_link_on_the_way_to_the_port_of_the_name_server_stops_the_setup_before_anything_changes() {
        let room = Room::new();
        room.folder("elsewhere", 0o755);
        symlink(room.path("elsewhere"), room.path("etc/containers")).unwrap();
        let before = room.files();
        let refused = room.run(Asked::default(), None);
        assert!(matches!(refused, Err(Fault::NameServer(_))), "{refused:?}");
        assert_eq!(room.files(), before);
    }

    #[test]
    fn a_docker_that_shares_user_numbers_makes_containers_only_after_a_yes() {
        for (asked, answer, shared_ids) in [
            (Asked::default(), None, "refuse"),
            (Asked::default(), Some(""), "refuse"),
            (Asked::default(), Some("yes"), "accept"),
            (accept(), None, "accept"),
        ] {
            let room = Room::new();
            room.put("usr/bin/dockerd", "", 0o755);
            room.run(asked, answer).unwrap();
            let policy = room.read(POLICY);
            assert!(policy.contains("engine: docker"), "{policy}");
            let line = format!("shared_ids: {shared_ids}\n");
            assert!(policy.contains(&line), "{asked:?} {answer:?} {policy}");
            assert!(!room.path(&format!("{UNITS}/keel-podman.service")).exists());
            let again = room.run(accept(), None);
            match shared_ids {
                "accept" => assert_eq!(again.unwrap().last().unwrap(), "nothing to change"),
                _ => assert!(
                    matches!(again, Err(Fault::SaysOtherwise { .. })),
                    "{again:?}"
                ),
            }
        }
    }

    #[test]
    fn two_engines_without_a_choice_and_a_system_without_podman_are_refused() {
        let room = Room::new();
        for engine in ["dockerd", "podman"] {
            room.put(&format!("usr/bin/{engine}"), "", 0o755);
        }
        assert!(matches!(room.run(accept(), None), Err(Fault::TwoEngines)));
        assert_eq!(room.read(POLICY), FOREIGN);
        drop(room);
        let room = Room::new();
        room.put("etc/os-release", "ID=debian\nVERSION_ID=\"12\"\n", 0o644);
        let refused = room.run(Asked::default(), None);
        assert!(matches!(refused, Err(Fault::NotDebian(_))), "{refused:?}");
        assert_eq!(room.read(POLICY), FOREIGN);
    }

    #[test]
    fn a_missing_docker_and_a_policy_behind_a_link_are_refused_before_anything_changes() {
        let docker = Asked {
            engine: Some(EngineName::Docker),
            ..accept()
        };
        let room = Room::new();
        let before = room.files();
        let refused = room.run(docker, None);
        assert!(matches!(refused, Err(Fault::NoDocker)), "{refused:?}");
        assert_eq!(room.files(), before);
        let policy = section::added(FOREIGN, Kind::Docker, true, users()).unwrap();
        room.put(POLICY, &policy, 0o640);
        let refused = room.run(Asked::default(), None);
        assert!(matches!(refused, Err(Fault::NoDocker)), "{refused:?}");

        room.put("elsewhere.yaml", FOREIGN, 0o640);
        fs::remove_file(room.path(POLICY)).unwrap();
        symlink(room.path("elsewhere.yaml"), room.path(POLICY)).unwrap();
        let before = room.files();
        let refused = room.run(Asked::default(), None);
        assert!(matches!(refused, Err(Fault::NotPlain(_))), "{refused:?}");
        assert_eq!(room.files(), before);
    }

    #[test]
    fn an_open_storage_is_closed_while_it_is_empty_and_left_alone_when_it_is_not() {
        let room = Room::new();
        room.put_podman("usr/bin/podman");
        let storage = &STORAGE[1..];
        room.folder(storage, 0o755);
        for (file, text, is_used) in [
            ("overlay-images/images.json", "[]", false),
            ("overlay-images/images.json", "[{\"id\":\"a\"}]", true),
            (
                "overlay-containers/containers.json",
                "[{\"id\":\"a\"}]",
                true,
            ),
            ("overlay-containers/containers.json", "", true),
            ("volumes/data/_data/file", "", true),
        ] {
            let path = format!("{storage}/{file}");
            room.folder(storage, 0o755);
            room.put(&path, text, 0o600);
            let answer = room.run(Asked::default(), None);
            match is_used {
                false => assert_eq!(answer.unwrap().last().unwrap(), READY),
                true => {
                    let refused = answer.unwrap_err();
                    assert!(matches!(refused, Fault::OpenStorage(_)), "{file} {refused}");
                    let refused = refused.to_string();
                    let (_, command) = refused.split_once("; run: chmod ").unwrap();
                    assert!(command.ends_with(STORAGE), "{refused}");
                }
            }
            assert_eq!(
                room.storage(),
                if is_used { 0o755 } else { 0o700 },
                "{file}"
            );
            let top = file.split('/').next().unwrap();
            fs::remove_dir_all(room.path(storage).join(top)).unwrap();
        }
        fs::remove_file(room.path("usr/bin/podman")).unwrap();
        fs::remove_file(room.path("installed")).unwrap();
        room.put(&format!("{storage}/volumes/data/_data/file"), "", 0o600);
        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.storage(), 0o700);
    }

    #[test]
    fn a_storage_podman_keeps_elsewhere_is_looked_at_before_anything_changes() {
        let room = Room::new();
        room.put_podman("usr/bin/podman");
        room.put("graphroot", "/data/podman\n", 0o644);
        room.folder("data/podman", 0o755);
        room.put("data/podman/volumes/data/_data/file", "", 0o600);
        let before = room.files();
        for check in [true, false] {
            let asked = Asked {
                check,
                ..Asked::default()
            };
            let refused = room.run(asked, None).unwrap_err().to_string();
            assert!(refused.ends_with(" /data/podman"), "{refused}");
            assert_eq!(room.files(), before);
        }
        fs::remove_dir_all(room.path("data/podman/volumes")).unwrap();
        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.mode("data/podman"), 0o700);
        assert!(!room.path(&STORAGE[1..]).exists());
        drop(room);

        let room = Room::new();
        room.put("graphroot", "/data/podman\n", 0o644);
        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.mode("data/podman"), 0o700);
    }

    #[test]
    fn a_stopped_docker_is_named_and_not_woken() {
        let room = Room::new();
        room.folder("run", 0o755);
        let docker = UnixListener::bind(room.path("run/docker.sock")).unwrap();
        docker.set_nonblocking(true).unwrap();
        let asked = Asked {
            check: true,
            ..accept()
        };
        let said = room.run(asked, None).unwrap();
        assert!(said[0].starts_with("Docker is stopped"), "{said:?}");
        assert!(said[0].contains("systemctl start docker.service"));
        let woken = docker.accept().map_err(|error| error.kind());
        assert!(matches!(woken, Err(io::ErrorKind::WouldBlock)), "{woken:?}");
    }

    #[test]
    fn the_user_numbers_of_the_sites_follow_the_policy() {
        let room = Room::new();
        room.run(Asked::default(), None).unwrap();
        let policy = room.read(POLICY);
        let moved = policy.replacen("to: 165535", "to: 199999", 1);
        room.put(POLICY, &moved, 0o640);
        let said = room.run(Asked::default(), None).unwrap();
        assert!(
            said.iter()
                .any(|line| line.contains("restart keel-containers"))
        );
        assert_eq!(room.read(POLICY), policy.replace("165535", "199999"));
        let again = room.run(Asked::default(), None).unwrap();
        assert_eq!(again.last().unwrap(), "nothing to change");

        let none = FOREIGN.replace("  uid_range: { from: 100000, to: 165535 }\n", "");
        room.put(POLICY, &none, 0o640);
        let refused = room.run(Asked::default(), None);
        assert!(matches!(refused, Err(Fault::NoSiteUsers)), "{refused:?}");
        assert_eq!(room.read(POLICY), none);
    }

    #[test]
    fn a_policy_that_does_not_load_never_replaces_the_working_one() {
        let room = Room::new();
        let before = room.files();
        let (mut ask, mut say) = (|_: &str| Ok(None), |_: &str| {});
        let base = room.temporary.path().to_owned();
        let mut setup = Setup::new(base, Asked::default(), &mut ask, &mut say);
        let meant = json!({ "site_users": { "from": 100_000, "to": 165_535 } });
        let meant = Policy::parse(&meant).unwrap();
        let mut replace = |after: &str| setup.replace_policy(FOREIGN, after, &meant).unwrap_err();
        assert!(matches!(replace("policy: ["), Fault::NewPolicy(_)));
        let other = section::added(FOREIGN, Kind::Docker, true, users()).unwrap();
        assert!(matches!(replace(&other), Fault::Misread));
        assert_eq!(room.files(), before);
    }
}
