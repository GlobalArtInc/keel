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
use rustix::fs::{FlockOperation, flock};
use rustix::io::{Errno, retry_on_intr};

use crate::{section, service};

pub(crate) const POLICY: &str = "etc/keel/agent.yaml";
const UNITS: &str = "etc/systemd/system";
const DOCKER_SOCKET: &str = "run/docker.sock";
const DOCKER: [&str; 3] = ["usr/bin/dockerd", "usr/sbin/dockerd", DOCKER_SOCKET];
const PODMAN: [&str; 1] = ["usr/bin/podman"];
const STORAGE: &str = "/var/lib/containers/storage";
const STORAGE_FILES: [&str; 2] = [
    "etc/containers/storage.conf",
    "usr/share/containers/storage.conf",
];
const GRAPH_ROOT: &str = "graphroot";
const STORAGE_MARKS: [&str; 2] = ["db.sql", "libpod/bolt_state.db"];
const CONTAINER_LISTS: [&str; 2] = ["containers.json", "volatile-containers.json"];
const PODMAN_SINCE_BOOT: &str = "run/libpod/alive";
const TURN: &str = "run/keel-containers-setup.lock";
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
const DOCKER_UNSEEN: &str = "Docker and Podman are both installed: Podman is taken, and the panel does not show the containers of Docker; root changes that with engine: docker in the section of containers";
const SEPARATE_IDS: &str = "this Docker separates the user numbers of containers already, so nothing is accepted: shared_ids: refuse";
const PODMAN_SEPARATES: &str = "Podman separates the user numbers of containers always, so --shared-ids=accept changes nothing";
const ANSWER: usize = 16 << 10;
const DETAIL: usize = 12 << 10;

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
        "the section of containers is already in the policy and says otherwise than --engine={0}; change it there by hand"
    )]
    SaysOtherwise(&'static str),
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
    #[error(
        "{} names graphroot in a way this command does not read; write it under [storage] as graphroot = \"/the/folder\" and run the setup again",
        .0.display()
    )]
    UnreadStorage(PathBuf),
    #[error("the answer of the check is over {max} bytes", max = ANSWER)]
    TooLong,
}

impl Fault {
    fn refusal(&self) -> Option<&'static str> {
        match self {
            Self::NotRoot
            | Self::Io { .. }
            | Self::Terminal(_)
            | Self::Program(_)
            | Self::Changed(_)
            | Self::TooLong
            | Self::Host(agent::PolicyError::Read { .. })
            | Self::NewPolicy(service::Fault::Host(agent::PolicyError::Read { .. }))
            | Self::OpenStorage(Error::Io { .. })
            | Self::NameServer(Error::Io { .. }) => None,
            Self::Host(_) => Some("policy"),
            Self::NotPlain(_) => Some("policy_not_plain"),
            Self::Section(_) => Some("section"),
            Self::Layout(_) => Some("policy_layout"),
            Self::NewPolicy(_) | Self::Misread => Some("new_policy"),
            Self::NoSiteUsers => Some("no_uid_range"),
            Self::TwoEngines | Self::UndecidedPolicy => Some("two_engines"),
            Self::SaysOtherwise(_) => Some("other_engine"),
            Self::NotDebian(_) => Some("not_debian"),
            Self::NoDocker => Some("no_docker"),
            Self::OpenStorage(_) => Some("open_storage"),
            Self::NoStorage(_) | Self::UnreadStorage(_) => Some("no_storage"),
            Self::NameServer(_) => Some("name_server"),
        }
    }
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
        requires = "check",
        help = "Print what the check has found as one line of JSON"
    )]
    pub(crate) json: bool,
    #[arg(
        long,
        value_name = "ENGINE",
        help = "The engine to use when Docker and Podman are both installed; without a terminal the answer is podman"
    )]
    engine: Option<EngineName>,
    #[arg(
        long,
        value_name = "ANSWER",
        help = "Whether the panel may create containers in a Docker without separate user numbers; without a terminal the answer is refuse. It also changes the answer that is in the policy already"
    )]
    shared_ids: Option<SharedIds>,
    #[arg(
        long,
        exclusive = true,
        help = "Only make or close the storage of Podman for root alone, before Podman is installed"
    )]
    close_storage: bool,
}

const READY: &str = "the server is ready for containers";
const CLOSED: &str = "the storage of Podman is closed to everyone but root";
const WAITING: &str =
    "another setup of containers is running on this server, and this one waits for its end";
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
    engine: Option<Kind>,
    accepts: Option<bool>,
    packages: Vec<&'static str>,
    changes: Vec<String>,
}

struct Wanted {
    engine: Kind,
    policy: Policy,
    text: Option<(String, String)>,
}

#[derive(Clone, Copy)]
enum PodmanIs {
    ToInstall,
    JustInstalled,
    There,
}

struct About {
    version: String,
    containers: usize,
    separates_ids: bool,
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
            engine: None,
            accepts: None,
            packages: Vec::new(),
            changes: Vec::new(),
        }
    }

    pub(crate) fn run(&mut self) -> Result<(), Fault> {
        let _turn = match self.asked.check {
            true => None,
            false => Some(self.turn()?),
        };
        let done = match self.asked.close_storage {
            true => self.close_first().map(|_| CLOSED)?,
            false => self.steps().map(|()| READY)?,
        };
        match (self.changes.is_empty(), self.asked.check) {
            (true, _) => (self.say)("nothing to change"),
            (false, true) => (self.say)("nothing is changed: this was a check"),
            (false, false) => (self.say)(done),
        }
        Ok(())
    }

    fn turn(&mut self) -> Result<File, Fault> {
        let path = self.base.join(TURN);
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(at(&path))?;
        let failed = |error: Errno| at(&path)(error.into());
        match retry_on_intr(|| flock(&file, FlockOperation::NonBlockingLockExclusive)) {
            Ok(()) => return Ok(file),
            Err(Errno::WOULDBLOCK) => (self.say)(WAITING),
            Err(error) => return Err(failed(error)),
        }
        retry_on_intr(|| flock(&file, FlockOperation::LockExclusive)).map_err(failed)?;
        Ok(file)
    }

    pub(crate) fn answer(&mut self) -> Result<String, Fault> {
        (self.asked.check, self.asked.json) = (true, true);
        let mut refusal = Value::Null;
        if let Err(fault) = self.steps() {
            let Some(key) = fault.refusal() else {
                return Err(fault);
            };
            refusal = json!({ "key": key, "detail": short(&fault.to_string()) });
            self.packages.clear();
            self.changes.clear();
        }
        let mut found = vec![Kind::Docker, Kind::Podman];
        found.retain(|engine| self.is_present(*engine));
        let subject = match (self.engine, found.as_slice()) {
            (Some(engine), _) => Some(engine),
            (None, [only]) => Some(*only),
            (None, _) => None,
        };
        let known = subject.filter(|engine| found.contains(engine));
        let about = known.and_then(|engine| self.about(engine));
        let about = about.as_ref();
        let separates_ids = match subject {
            Some(Kind::Podman) => Some(true),
            Some(Kind::Docker) => about.map(|about| about.separates_ids),
            None => None,
        };
        let other = self.engine.and_then(|engine| {
            let mut others = found.iter().filter(|found| **found != engine);
            others.next().map(|other| section::engine(*other))
        });
        let found: Vec<_> = found.into_iter().map(section::engine).collect();
        let answer = json!({
            "engine": self.engine.map(section::engine),
            "found": found,
            "version": about.map(|about| &about.version),
            "containers": about.map(|about| about.containers),
            "sharedIds": self.accepts.map(section::shared_ids),
            "separateIds": separates_ids,
            "other": other,
            "packages": self.packages,
            "changes": self.changes,
            "refusal": refusal,
        });
        let answer = answer.to_string();
        match answer.len() < ANSWER {
            true => Ok(answer),
            false => Err(Fault::TooLong),
        }
    }

    fn about(&mut self, engine: Kind) -> Option<About> {
        let about = match engine {
            Kind::Docker => self.about_docker(),
            Kind::Podman => self.about_podman(),
        };
        about
            .inspect_err(|reason| {
                (self.say)(&format!(
                    "the version and the containers of {} are not known: {reason}",
                    section::engine(engine)
                ));
            })
            .ok()
    }

    fn about_docker(&self) -> Result<About, String> {
        let unit = unit_of(Kind::Docker);
        if !self.is_on(unit).map_err(|fault| fault.to_string())? {
            return Err(format!("{unit} is stopped"));
        }
        let socket = self.base.join(DOCKER_SOCKET);
        let docker = Engine::connect(&socket, ANSWERING).map_err(|error| error.to_string())?;
        let listed = docker.containers(ANSWERING).list(true);
        let containers = listed.map_err(|error| error.to_string())?.len();
        let info = docker.info(ANSWERING).map_err(|error| error.to_string())?;
        Ok(About {
            version: docker.version().to_owned(),
            containers,
            separates_ids: info.userns_remap,
        })
    }

    fn about_podman(&self) -> Result<About, String> {
        let storage = self.known_storage().map_err(|fault| fault.to_string())?;
        let containers = containers_in(&self.under_base(&storage));
        let containers = containers.map_err(|fault| fault.to_string())?;
        let answer = self.programs.run(Program::Podman, &["--version"], None)?;
        let answer = answer.whole()?;
        let said = answer.out.trim();
        let version = said.strip_prefix("podman version ");
        Ok(About {
            version: version
                .ok_or_else(|| format!("it says {said:?}"))?
                .to_owned(),
            containers: containers.ok_or("the list of its containers is not understood")?,
            separates_ids: true,
        })
    }

    fn steps(&mut self) -> Result<(), Fault> {
        let wanted = self.wanted()?;
        self.accepts = Some(wanted.policy.shared_ids() == policy::SharedIds::Accept);
        if let Some((_, after)) = &wanted.text {
            self.try_policy(after, &wanted.policy)?;
        }
        let mut storage = PathBuf::from(STORAGE);
        let brings_podman = wanted.engine == Kind::Podman && !self.has(&PODMAN);
        if wanted.engine == Kind::Podman {
            if self.asked.shared_ids == Some(SharedIds::Accept) {
                (self.say)(PODMAN_SEPARATES);
            }
            self.names().plan().map_err(Fault::NameServer)?;
            storage = self.close_first()?;
        }
        self.install(wanted.engine)?;
        if brings_podman && !self.asked.check {
            storage = self.storage_of_podman()?;
            self.close_storage(&storage, PodmanIs::JustInstalled)?;
        }
        if let Some((before, after)) = &wanted.text {
            self.replace_policy(before, after, &wanted.policy)?;
        }
        self.turn_on(&wanted)?;
        if wanted.engine == Kind::Podman && !self.asked.check {
            let root = self.storage_of_the_service(&storage);
            self.storage_is_closed(&root).map_err(Fault::OpenStorage)?;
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
            let mut after = None;
            if earlier != Some(named) {
                after = Some(section::with_site_users(&before, users)?);
            }
            if let Some(accepts) = self.new_answer(engine, &policy)? {
                let text = after.as_deref().unwrap_or(&before);
                after = Some(section::with_shared_ids(text, accepts)?);
                class[section::SHARED_IDS] = section::shared_ids(accepts).into();
            }
            return Ok(Wanted {
                engine,
                policy: Policy::parse(&class)?,
                text: after.map(|after| (before, after)),
            });
        }
        let engine = match (self.asked.engine, self.has(&DOCKER), self.has(&PODMAN)) {
            (Some(engine), _, _) => engine.into(),
            (None, true, true) => self.one_of_two()?,
            (None, true, false) => Kind::Docker,
            (None, false, _) => Kind::Podman,
        };
        self.engine = Some(engine);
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

    fn chosen(&mut self, policy: &Policy) -> Result<Kind, Fault> {
        let engine = match policy.engine() {
            EngineChoice::Docker => Kind::Docker,
            EngineChoice::Podman => Kind::Podman,
            EngineChoice::Auto => match (self.has(&DOCKER), self.has(&PODMAN)) {
                (true, true) => return Err(Fault::UndecidedPolicy),
                (true, false) => Kind::Docker,
                (false, _) => Kind::Podman,
            },
        };
        self.engine = Some(engine);
        if let Some(asked) = self.asked.engine.map(Kind::from)
            && asked != engine
        {
            return Err(Fault::SaysOtherwise(section::engine(asked)));
        }
        self.is_there(engine)?;
        Ok(engine)
    }

    fn new_answer(&mut self, engine: Kind, policy: &Policy) -> Result<Option<bool>, Fault> {
        let accepts = policy.shared_ids() == policy::SharedIds::Accept;
        let wanted = match (self.asked.shared_ids, engine) {
            (Some(SharedIds::Refuse), _) => false,
            (Some(SharedIds::Accept), Kind::Docker) if !accepts => self.accepts_shared_ids()?,
            _ => accepts,
        };
        Ok((wanted != accepts).then_some(wanted))
    }

    fn is_there(&self, engine: Kind) -> Result<(), Fault> {
        match engine {
            Kind::Docker if !self.has(&DOCKER) => Err(Fault::NoDocker),
            Kind::Podman if !self.has(&PODMAN) => self.is_debian_13(),
            Kind::Docker | Kind::Podman => Ok(()),
        }
    }

    fn one_of_two(&mut self) -> Result<Kind, Fault> {
        match self.answer_to(TWO_ENGINES)?.as_deref() {
            Some("docker") => Ok(Kind::Docker),
            Some("podman") => Ok(Kind::Podman),
            Some(_) => Err(Fault::TwoEngines),
            None => {
                (self.say)(DOCKER_UNSEEN);
                Ok(Kind::Podman)
            }
        }
    }

    fn answer_to(&mut self, question: &str) -> Result<Option<String>, Fault> {
        match self.asked.json {
            true => Ok(None),
            false => (self.ask)(question).map_err(Fault::Terminal),
        }
    }

    fn accepts_shared_ids(&mut self) -> Result<bool, Fault> {
        let docker = unit_of(Kind::Docker);
        if !self.is_on(docker)? {
            (self.say)(&format!(
                "Docker is stopped, and the setup does not start it. Whether it separates user numbers is not known, so the panel may not create containers in it: shared_ids: refuse. To allow that run systemctl start {docker} and then the setup with --shared-ids=accept"
            ));
            return Ok(false);
        }
        let socket = self.base.join(DOCKER_SOCKET);
        let info = Engine::connect(&socket, ANSWERING).and_then(|docker| docker.info(ANSWERING));
        match info {
            Ok(info) if info.userns_remap => {
                if self.asked.shared_ids == Some(SharedIds::Accept) {
                    (self.say)(SEPARATE_IDS);
                }
                return Ok(false);
            }
            Ok(_) => {}
            Err(error) => {
                (self.say)(&format!(
                    "Docker does not say whether it separates user numbers, so the panel may not create containers in it: shared_ids: refuse: {error}"
                ));
                return Ok(false);
            }
        }
        if let Some(asked) = self.asked.shared_ids {
            return Ok(asked == SharedIds::Accept);
        }
        let answer = self.answer_to(SHARED_IDS)?;
        let accepts = answer.as_deref() == Some("yes");
        if !accepts {
            (self.say)("the panel may not create containers in this Docker: shared_ids: refuse");
        }
        Ok(accepts)
    }

    fn named_storage(&self) -> Result<PathBuf, Fault> {
        for file in STORAGE_FILES {
            let file = self.base.join(file);
            if let Some(text) = text_of(&file)? {
                return whole_path(root_named_in(&text, &file)?.unwrap_or(STORAGE));
            }
        }
        Ok(STORAGE.into())
    }

    fn known_storage(&self) -> Result<PathBuf, Fault> {
        let known = self.named_storage()?;
        let storage = self.under_base(&known);
        let is_used = STORAGE_MARKS.iter().any(|mark| storage.join(mark).exists());
        match is_used && self.base.join(PODMAN_SINCE_BOOT).exists() {
            true => self.storage_of_podman(),
            false => Ok(known),
        }
    }

    fn storage_of_podman(&self) -> Result<PathBuf, Fault> {
        let args = ["info", "--format", "{{.Store.GraphRoot}}"];
        let said = self.programs.run(Program::Podman, &args, None)?.whole()?;
        whole_path(said.out.trim())
    }

    fn under_base(&self, path: &Path) -> PathBuf {
        self.base.join(path.strip_prefix("/").unwrap_or(path))
    }

    fn close_first(&mut self) -> Result<PathBuf, Fault> {
        let (storage, podman) = match self.has(&PODMAN) {
            true => (self.known_storage()?, PodmanIs::There),
            false => (self.named_storage()?, PodmanIs::ToInstall),
        };
        self.close_storage(&storage, podman)?;
        Ok(storage)
    }

    fn close_storage(&mut self, root: &Path, podman: PodmanIs) -> Result<(), Fault> {
        let path = self.under_base(root);
        let shown = root.display();
        if !is_taken(&path)? {
            self.can_be_closed(root)?;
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
        if !is_itself || !self.may_be_closed(root, podman)? {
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

    fn may_be_closed(&self, root: &Path, podman: PodmanIs) -> Result<bool, Fault> {
        let path = self.under_base(root);
        let is_usual = root == Path::new(STORAGE);
        match podman {
            PodmanIs::ToInstall | PodmanIs::JustInstalled if is_usual => Ok(true),
            PodmanIs::ToInstall => is_empty(&path),
            PodmanIs::JustInstalled | PodmanIs::There => is_unused(&path),
        }
    }

    fn can_be_closed(&self, root: &Path) -> Result<(), Fault> {
        let mut above = root.ancestors().skip(1);
        let above = above.find(|above| fs::symlink_metadata(self.under_base(above)).is_ok());
        self.host()
            .can_hold_an_engine(above.unwrap_or(Path::new("/")))
            .map_err(Fault::OpenStorage)
    }

    fn host(&self) -> Host {
        let (owner, _) = ourselves();
        Host::new(self.base.clone(), owner)
    }

    fn storage_is_closed(&self, root: &Path) -> Result<(), Error> {
        let storage = Storage {
            kind: Kind::Podman,
            root_dir: root.to_owned(),
            containerd_images: false,
        };
        self.host().engine_is_closed(&storage, None)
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
        let packages: &[&'static str] = match engine {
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
        self.packages.clone_from(&missing);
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

    fn try_policy(&self, text: &str, wanted: &Policy) -> Result<(), Fault> {
        let trial = format!("run/keel-containers-setup.{}", std::process::id());
        let (owner, group) = ourselves();
        let trial = Staged::write(&self.base.join(trial), text, (owner, group, 0o600))?;
        reads_as(&trial.path, wanted)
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
        self.changes.push(what.to_owned());
        !self.asked.json && planned(self.say, self.asked.check, what)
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

    fn is_present(&self, engine: Kind) -> bool {
        match engine {
            Kind::Docker => self.has(&DOCKER),
            Kind::Podman => self.has(&PODMAN),
        }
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
    reads_as(&new.path, wanted)?;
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

fn is_taken(path: &Path) -> Result<bool, Fault> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(at(path)(source)),
    }
}

fn is_empty(folder: &Path) -> Result<bool, Fault> {
    let mut entries = fs::read_dir(folder).map_err(at(folder))?;
    Ok(entries.next().is_none())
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
            &CONTAINER_LISTS
        } else if name.ends_with("-images") {
            &["images.json"]
        } else {
            &[]
        };
        if listed_in(&path, lists)? != Some(0) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn containers_in(storage: &Path) -> Result<Option<usize>, Fault> {
    let entries = match fs::read_dir(storage) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(0)),
        entries => entries.map_err(at(storage))?,
    };
    let mut number = 0;
    for entry in entries {
        let entry = entry.map_err(at(storage))?;
        if !entry.file_name().to_string_lossy().ends_with("-containers") {
            continue;
        }
        let Some(listed) = listed_in(&entry.path(), &CONTAINER_LISTS)? else {
            return Ok(None);
        };
        number += listed;
    }
    Ok(Some(number))
}

fn listed_in(folder: &Path, lists: &[&str]) -> Result<Option<usize>, Fault> {
    let mut number = 0;
    for list in lists {
        let Some(text) = text_of(&folder.join(list))? else {
            continue;
        };
        let Ok(listed) = serde_json::from_str::<Vec<Value>>(&text) else {
            return Ok(None);
        };
        number += listed.len();
    }
    Ok(Some(number))
}

fn root_named_in<'t>(text: &'t str, file: &Path) -> Result<Option<&'t str>, Fault> {
    let unread = || Fault::UnreadStorage(file.to_owned());
    let (mut is_storage, mut is_mentioned) = (false, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        is_mentioned |= line.contains(GRAPH_ROOT);
        if line.starts_with('[') {
            is_storage = line.starts_with("[storage]");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if is_storage && key.trim_end() == GRAPH_ROOT {
            let root = inside_quotes(value.trim_start()).ok_or_else(unread)?;
            return Ok(Some(root).filter(|root| !root.is_empty()));
        }
    }
    match is_mentioned {
        true => Err(unread()),
        false => Ok(None),
    }
}

fn inside_quotes(value: &str) -> Option<&str> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (inside, left) = value.strip_prefix(quote)?.split_once(quote)?;
    let left = left.trim_start();
    let is_whole = left.is_empty() || left.starts_with('#');
    let is_plain = quote == '\'' || !inside.contains('\\');
    (is_whole && is_plain).then_some(inside)
}

fn whole_path(root: &str) -> Result<PathBuf, Fault> {
    match Path::new(root).is_absolute() {
        true => Ok(root.into()),
        false => Err(Fault::NoStorage(root.to_owned())),
    }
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

fn reads_as(path: &Path, wanted: &Policy) -> Result<(), Fault> {
    let (loaded, _) = service::section(path).map_err(Fault::NewPolicy)?;
    match loaded == *wanted {
        true => Ok(()),
        false => Err(Fault::Misread),
    }
}

fn short(text: &str) -> String {
    let mut length = 0;
    let fits = |c: &char| {
        length += match c {
            '"' | '\\' => 2,
            c if c.is_control() => 6,
            c => c.len_utf8(),
        };
        length <= DETAIL
    };
    text.chars().take_while(fits).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
    use std::thread;

    use super::*;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const APT_GET: &str = r#"echo "apt-get $*" >>"$here/log"
[ "$1" = install ] || exit 0
shift 3
for name; do echo "$name" >>"$here/installed"; done
cp -p "$here/podman-package" "$here/usr/bin/podman"
"#;
    const PODMAN_SCRIPT: &str = r#"if [ "$1" = --version ]; then
  echo "podman version 5.4.2"
  exit 0
fi
umask 022
root=$(cat "$here/graphroot" 2>/dev/null || echo /var/lib/containers/storage)
if ! [ -d "$here$root" ]; then
  mkdir -p "$here$root"
  : >"$here$root/db.sql"
fi
echo "$root"
"#;
    const DPKG_QUERY: &str = r#"grep -qx "$3" "$here/installed" 2>/dev/null && echo installed"#;
    const SYSTEMCTL: &str = r#"case $1 in
  is-enabled) [ -e "$here/enabled-$2" ] && echo enabled || echo disabled ;;
  is-active) [ -e "$here/active-$2" ] && echo active || echo inactive ;;
  *)
    if [ "$*" = "start keel-podman.service" ] &&
      ! grep -q 1003 "$here/etc/containers/containers.conf.d/10-keel.conf"; then
      echo "Podman starts before its name server has a port" >&2
      exit 1
    fi
    echo "$*" >>"$here/log"
    case $1 in
      enable) : >"$here/enabled-$2" ;;
      start) : >"$here/active-$2" ;;
    esac
    ;;
esac
"#;
    pub(crate) const FOREIGN: &str = "# written by hand\npolicy:\n  uid_range: { from: 100000, to: 165535 }\n  products:\n    # zones\n    dns: { drop_in_prefix: keel-dns- } # keep\n";

    type Case = (&'static str, fn(&Room));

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
            room.folder("run", 0o755);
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
            self.put(path, &(HERE.to_owned() + PODMAN_SCRIPT), 0o755);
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

        fn json(&self, asked: Asked) -> Result<Value, Fault> {
            let mut ask = |question: &str| -> io::Result<Option<String>> { panic!("{question}") };
            let mut say = |line: &str| assert!(!line.contains("to do"), "{line}");
            let base = self.temporary.path().to_owned();
            let before = self.files();
            let answer = Setup::new(base, asked, &mut ask, &mut say).answer();
            assert_eq!(self.files(), before);
            let answer = answer?;
            assert!(answer.len() < 16 << 10 && !answer.contains('\n'));
            Ok(serde_json::from_str(&answer).unwrap())
        }

        fn put_docker(&self, separates_ids: bool) {
            let options = match separates_ids {
                true => vec!["name=userns"],
                false => Vec::new(),
            };
            self.put("usr/bin/dockerd", "", 0o755);
            self.put("installed", "nftables\n", 0o644);
            self.put("active-docker.service", "", 0o644);
            let socket = UnixListener::bind(self.path(DOCKER_SOCKET)).unwrap();
            thread::spawn(move || {
                for stream in socket.incoming() {
                    let stream = stream.unwrap();
                    let mut asked = String::new();
                    let mut head = BufReader::new(&stream);
                    while head.read_line(&mut asked).unwrap() > 2 {}
                    let one = json!({ "Id": "a", "Created": 1, "State": "running" });
                    let line = asked.lines().next().unwrap();
                    let answer = if line.contains("/_ping") {
                        "OK".to_owned()
                    } else if line.contains("/version") {
                        let engine = json!({ "Name": "Engine", "Version": "29.0.1" });
                        json!({ "Version": "29.0.1", "ApiVersion": "1.51", "Components": [engine] })
                            .to_string()
                    } else if line.contains("/containers/json") {
                        json!([one, one]).to_string()
                    } else {
                        json!({
                            "DockerRootDir": "/var/lib/docker",
                            "MemTotal": 1,
                            "SecurityOptions": options,
                        })
                        .to_string()
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                        answer.len()
                    );
                    (&stream).write_all((head + &answer).as_bytes()).unwrap();
                }
            });
        }

        pub(crate) fn files(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let (mut files, mut left) = (BTreeMap::new(), vec![self.path("")]);
            while let Some(directory) = left.pop() {
                for entry in fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    if path.ends_with(TURN) {
                        continue;
                    }
                    let found = fs::symlink_metadata(&path).unwrap();
                    let mut bytes = Vec::new();
                    if found.is_dir() {
                        left.push(path.clone());
                    } else if found.is_file() {
                        bytes = fs::read(&path).unwrap();
                    } else if found.is_symlink() {
                        let target = fs::read_link(&path).unwrap();
                        bytes = target.as_os_str().as_encoded_bytes().to_vec();
                    }
                    files.insert(path, (found.mode(), bytes));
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
        let (_, log) = after.get_mut(&room.path("log")).unwrap();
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
            for service in ["keel-containers", "keel-podman"] {
                assert!(written < place(&said, &format!("start {service}")).unwrap());
            }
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
            room.put_docker(false);
            room.run(asked, answer).unwrap();
            let policy = room.read(POLICY);
            assert!(policy.contains("engine: docker"), "{policy}");
            let line = format!("shared_ids: {shared_ids}\n");
            assert!(policy.contains(&line), "{asked:?} {answer:?} {policy}");
            assert!(!room.path(&format!("{UNITS}/keel-podman.service")).exists());
            let again = room.run(Asked::default(), Some("yes")).unwrap();
            assert_eq!(again.last().unwrap(), "nothing to change");
            assert_eq!(room.read(POLICY), policy);
        }
    }

    #[test]
    fn the_answer_in_the_policy_is_changed_by_the_key_alone_and_another_engine_is_refused() {
        let room = Room::new();
        room.put_docker(false);
        room.run(Asked::default(), None).unwrap();
        let refuse = Asked {
            shared_ids: Some(SharedIds::Refuse),
            ..Asked::default()
        };
        for (asked, from, to) in [(accept(), "refuse", "accept"), (refuse, "accept", "refuse")] {
            let before = room.read(POLICY);
            fs::remove_file(room.path("log")).unwrap();
            room.run(asked, None).unwrap();
            let line = |answer: &str| format!("shared_ids: {answer}\n");
            let after = before.replacen(&line(from), &line(to), 1);
            assert_ne!(after, before);
            assert_eq!(room.read(POLICY), after);
            assert_eq!(room.read("etc/keel/agent.yaml.before-containers"), before);
            assert_eq!(
                room.read("log"),
                "restart keel-containers.service\nrestart keel-privileged.service\n"
            );
            let again = room.run(asked, None).unwrap();
            assert_eq!(again.last().unwrap(), "nothing to change");
        }
        let podman = Asked {
            engine: Some(EngineName::Podman),
            ..accept()
        };
        let before = room.files();
        let refused = room.run(podman, None);
        assert!(
            matches!(refused, Err(Fault::SaysOtherwise("podman"))),
            "{refused:?}"
        );
        assert_eq!(room.files(), before);
        let answer = room.json(podman).unwrap();
        assert_eq!(answer["refusal"]["key"], "other_engine");
    }

    #[test]
    fn a_change_the_policy_would_not_take_is_refused_before_anything_changes() {
        let room = Room::new();
        room.put_docker(false);
        let policy = section::added(FOREIGN, Kind::Docker, false, users()).unwrap();
        let line = "          shared_ids: refuse\n";
        assert!(policy.contains(line), "{policy}");
        room.put(POLICY, &policy.replacen(line, &line.repeat(2), 1), 0o640);
        let before = room.files();
        let refused = room.run(accept(), None);
        assert!(matches!(refused, Err(Fault::Misread)), "{refused:?}");
        assert_eq!(room.files(), before);
        assert_eq!(room.json(accept()).unwrap()["refusal"]["key"], "new_policy");
    }

    #[test]
    fn a_docker_with_user_numbers_of_its_own_accepts_nothing() {
        let room = Room::new();
        room.put_docker(true);
        room.run(accept(), None).unwrap();
        assert!(room.read(POLICY).contains("shared_ids: refuse\n"));
        let again = room.run(accept(), None).unwrap();
        assert_eq!(again[0], SEPARATE_IDS);
        assert_eq!(again.last().unwrap(), "nothing to change");
    }

    #[test]
    fn the_json_tells_a_docker_with_user_numbers_of_its_own_from_an_ordinary_one() {
        for separates_ids in [true, false] {
            let room = Room::new();
            room.put_docker(separates_ids);
            let planned = room.json(Asked::default()).unwrap();
            assert_eq!(planned["separateIds"], separates_ids);
            assert_eq!(planned["sharedIds"], "refuse");
            room.run(Asked::default(), None).unwrap();
            assert_eq!(
                room.json(Asked::default()).unwrap(),
                json!({
                    "engine": "docker", "found": ["docker"], "version": "29.0.1", "containers": 2,
                    "sharedIds": "refuse", "separateIds": separates_ids, "other": null,
                    "packages": [], "changes": [], "refusal": null,
                })
            );
        }
    }

    #[test]
    fn the_json_of_a_check_says_what_the_text_does_and_nothing_after_the_setup() {
        let room = Room::new();
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        let said = room.run(check, None).unwrap();
        let changes: Vec<_> = said
            .iter()
            .filter_map(|l| l.strip_prefix("to do: "))
            .collect();
        assert_eq!(
            room.json(Asked::default()).unwrap(),
            json!({
                "engine": "podman", "found": [], "version": null, "containers": null,
                "sharedIds": "refuse", "separateIds": true, "other": null,
                "packages": FOR_PODMAN, "changes": changes, "refusal": null,
            })
        );
        room.run(Asked::default(), None).unwrap();
        for (list, kept) in [("containers", "[{}, {}]"), ("volatile-containers", "[{}]")] {
            let list = format!("{}/overlay-containers/{list}.json", &STORAGE[1..]);
            room.put(&list, kept, 0o600);
        }
        assert_eq!(
            room.json(Asked::default()).unwrap(),
            json!({
                "engine": "podman", "found": ["podman"], "version": "5.4.2", "containers": 3,
                "sharedIds": "refuse", "separateIds": true, "other": null,
                "packages": [], "changes": [], "refusal": null,
            })
        );
    }

    #[test]
    fn a_podman_that_never_ran_makes_no_storage_during_the_check() {
        let room = Room::new();
        room.put_podman("usr/bin/podman");
        let answer = room.json(Asked::default()).unwrap();
        assert_eq!(answer["version"], "5.4.2");
        assert_eq!(answer["containers"], 0);
        let first = format!("make {STORAGE} for root alone");
        assert_eq!(answer["changes"][0], first);
        assert!(!room.path(&STORAGE[1..]).exists());
    }

    #[test]
    fn what_the_setup_would_refuse_is_in_the_json_and_stops_it_before_anything_changes() {
        fn section_of(room: &Room, engine: &str) {
            let policy = section::added(FOREIGN, Kind::Docker, false, users()).unwrap();
            let policy = policy.replacen("engine: docker", engine, 1);
            room.put(POLICY, &policy, 0o640);
        }
        let cases: [Case; 14] = [
            ("policy", |room| room.put(POLICY, "policy: [\n", 0o640)),
            ("policy_not_plain", |room| {
                fs::rename(room.path(POLICY), room.path("elsewhere.yaml")).unwrap();
                symlink(room.path("elsewhere.yaml"), room.path(POLICY)).unwrap();
            }),
            ("policy_layout", |room| {
                let policy = "policy: { uid_range: { from: 100000, to: 165535 } }\n";
                room.put(POLICY, policy, 0o640);
            }),
            ("no_uid_range", |room| {
                room.put(POLICY, "policy:\n  services: [named]\n", 0o640);
            }),
            ("section", |room| section_of(room, "engine: another")),
            ("no_docker", |room| section_of(room, "engine: docker")),
            ("two_engines", |room| {
                section_of(room, "engine: auto");
                room.put("usr/bin/dockerd", "", 0o755);
                room.put_podman("usr/bin/podman");
            }),
            ("not_debian", |room| {
                let release = format!("ID={}\n", "\\".repeat(20_000));
                room.put("etc/os-release", &release, 0o644);
            }),
            ("name_server", |room| {
                room.folder("elsewhere", 0o755);
                symlink(room.path("elsewhere"), room.path("etc/containers")).unwrap();
            }),
            ("open_storage", |room| {
                room.folder("var/lib/containers", 0o777);
            }),
            ("open_storage", |room| {
                room.folder("var/lib/containers", 0o755);
                symlink("/no/such/disk", room.path(&STORAGE[1..])).unwrap();
            }),
            ("open_storage", |room| {
                room.folder("var/lib", 0o755);
                symlink("/no/such/disk", room.path("var/lib/containers")).unwrap();
            }),
            ("no_storage", |room| {
                room.put_podman("usr/bin/podman");
                let storage = "[storage]\ngraphroot = 'nowhere'\n";
                room.put(STORAGE_FILES[0], storage, 0o644);
            }),
            ("no_storage", |room| {
                let storage = "[ storage ]\ngraphroot = \"/data/podman\"\n";
                room.put(STORAGE_FILES[0], storage, 0o644);
            }),
        ];
        for (key, prepare) in cases {
            let room = Room::new();
            prepare(&room);
            let answer = room.json(Asked::default()).unwrap();
            assert_eq!(answer["refusal"]["key"], key, "{answer}");
            assert_eq!(answer["packages"], json!([]));
            assert_eq!(answer["changes"], json!([]));
            let before = room.files();
            let refused = room.run(Asked::default(), None).unwrap_err().to_string();
            let detail = answer["refusal"]["detail"].as_str().unwrap();
            assert!(refused.starts_with(detail), "{key}: {refused}");
            assert!(detail == refused || key == "not_debian", "{key}: {detail}");
            assert_eq!(room.files(), before, "{key}");
            assert!(!room.path(&STORAGE[1..]).exists(), "{key}");
        }
        let room = Room::new();
        fs::remove_file(room.path(POLICY)).unwrap();
        let broken = room.json(Asked::default());
        assert!(matches!(broken, Err(Fault::Host(_))), "{broken:?}");
        let unread = service::section(&room.path(POLICY)).map_err(Fault::NewPolicy);
        assert_eq!(unread.unwrap_err().refusal(), None);
    }

    #[test]
    fn of_two_engines_podman_is_taken_without_a_terminal_and_a_system_without_podman_is_refused() {
        let room = Room::new();
        room.put("usr/bin/dockerd", "", 0o755);
        room.put_podman("usr/bin/podman");
        let refused = room.run(accept(), Some(""));
        assert!(matches!(refused, Err(Fault::TwoEngines)), "{refused:?}");
        assert_eq!(room.read(POLICY), FOREIGN);
        let answer = room.json(Asked::default()).unwrap();
        assert_eq!(answer["engine"], "podman");
        assert_eq!(answer["found"], json!(["docker", "podman"]));
        assert_eq!(answer["other"], "docker");
        let said = room.run(accept(), None).unwrap();
        assert_eq!(said[..2], [DOCKER_UNSEEN, PODMAN_SEPARATES]);
        let section = section::text(Kind::Podman, false, users(), 4);
        assert!(room.read(POLICY).contains(&section));
        let again = room.run(accept(), None).unwrap();
        assert_eq!(again.last().unwrap(), "nothing to change");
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
    fn a_storage_closed_before_another_hand_installs_podman_is_not_refused_afterwards() {
        let close = Asked {
            close_storage: true,
            ..Asked::default()
        };
        for closes_first in [false, true] {
            let room = Room::new();
            let storage = &STORAGE[1..];
            room.folder(storage, 0o755);
            room.put(&format!("{storage}/volumes/data/_data/file"), "", 0o600);
            let checked = room.json(Asked::default()).unwrap();
            assert_eq!(checked["refusal"], Value::Null);
            assert_eq!(checked["packages"], json!(FOR_PODMAN));
            if closes_first {
                assert_eq!(room.run(close, None).unwrap().last().unwrap(), CLOSED);
                assert_eq!(room.storage(), 0o700);
                assert_eq!(room.read(POLICY), FOREIGN);
                assert!(!room.path("log").exists());
                let again = room.run(close, None).unwrap();
                assert_eq!(again, ["nothing to change"]);
            }
            room.put_podman("usr/bin/podman");
            room.put("installed", &FOR_PODMAN.join("\n"), 0o644);
            let ended = room.run(Asked::default(), None);
            if closes_first {
                assert_eq!(ended.unwrap().last().unwrap(), READY);
            } else {
                assert!(matches!(ended, Err(Fault::OpenStorage(_))), "{ended:?}");
                let refused = room.run(close, None);
                assert!(matches!(refused, Err(Fault::OpenStorage(_))), "{refused:?}");
                assert_eq!(room.storage(), 0o755);
            }
        }
    }

    #[test]
    fn a_second_setup_waits_for_the_first_and_a_check_for_nobody() {
        let room = Room::new();
        let before = room.files();
        let held = File::create(room.path(TURN)).unwrap();
        flock(&held, FlockOperation::LockExclusive).unwrap();
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        assert!(!room.run(check, None).unwrap().contains(&WAITING.to_owned()));
        let base = room.temporary.path().to_owned();
        let (tell, told) = mpsc::channel();
        let second = thread::spawn(move || {
            let mut say = |line: &str| tell.send(line.to_owned()).unwrap();
            let mut ask = |_: &str| Ok(None);
            let ended = Setup::new(base, Asked::default(), &mut ask, &mut say).run();
            ended.map_err(|fault| fault.to_string())
        });
        assert_eq!(told.recv().unwrap(), WAITING);
        assert_eq!(room.files(), before);
        drop(held);
        second.join().unwrap().unwrap();
        assert_eq!(told.iter().last().unwrap(), READY);
    }

    #[test]
    fn a_storage_podman_keeps_elsewhere_is_looked_at_before_anything_changes() {
        let ways: [fn(&Room); 2] = [
            |room| {
                let storage = "[storage]\n# graphroot = \"/a\"\ngraphroot = \"/data/podman\" # b\n";
                room.put(STORAGE_FILES[0], storage, 0o644);
                let shipped = "[storage]\ngraphroot = \"/c\"\n";
                room.put(STORAGE_FILES[1], shipped, 0o644);
            },
            |room| {
                room.put("graphroot", "/data/podman\n", 0o644);
                room.folder(&STORAGE[1..], 0o700);
                let mark = format!("{}/{}", &STORAGE[1..], STORAGE_MARKS[0]);
                room.put(&mark, "", 0o600);
                room.put(PODMAN_SINCE_BOOT, "", 0o644);
            },
        ];
        for name_it in ways {
            let room = Room::new();
            room.put_podman("usr/bin/podman");
            name_it(&room);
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
            let had_usual = room.path(&STORAGE[1..]).exists();
            room.run(Asked::default(), None).unwrap();
            assert_eq!(room.mode("data/podman"), 0o700);
            assert_eq!(room.path(&STORAGE[1..]).exists(), had_usual);
        }

        let room = Room::new();
        room.put("graphroot", "/data/podman\n", 0o644);
        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.mode("data/podman"), 0o700);
    }

    #[test]
    fn a_folder_named_for_a_podman_to_install_is_looked_at_before_the_installation() {
        let room = Room::new();
        let storage = "[storage]\ngraphroot = \"/data/podman\"\n";
        room.put(STORAGE_FILES[0], storage, 0o644);
        room.put("graphroot", "/data/podman\n", 0o644);
        room.put(PODMAN_SINCE_BOOT, "", 0o644);
        room.folder("data/podman", 0o755);
        room.put("data/podman/db.sql", "", 0o600);
        let before = room.files();
        for check in [true, false] {
            let asked = Asked {
                check,
                ..Asked::default()
            };
            let refused = room.run(asked, None).unwrap_err();
            assert!(matches!(refused, Fault::OpenStorage(_)), "{refused}");
            assert!(refused.to_string().ends_with(" /data/podman"), "{refused}");
            assert_eq!(room.files(), before);
        }
        fs::remove_file(room.path("data/podman/db.sql")).unwrap();
        room.run(Asked::default(), None).unwrap();
        assert_eq!(room.mode("data/podman"), 0o700);
        assert!(!room.path(&STORAGE[1..]).exists());
    }

    #[test]
    fn the_folder_in_the_file_of_podman_is_read_or_the_file_is_named() {
        let file = Path::new("/etc/containers/storage.conf");
        for (text, root) in [
            ("[storage]\ngraphroot = '/a' # b\n", Some("/a")),
            ("[storage]\ngraphroot = \"\"\n", None),
            ("# graphroot = \"/a\"\n[storage]\n", None),
        ] {
            assert_eq!(root_named_in(text, file).unwrap(), root, "{text}");
        }
        for text in [
            "[ storage ]\ngraphroot = \"/a\"\n",
            "storage.graphroot = \"/a\"\n",
            "[storage]\n\"graphroot\" = \"/a\"\n",
            "storage = { graphroot = \"/a\" }\n",
            "[storage]\ngraphroot = \"\"\"/a\"\"\"\n",
        ] {
            let refused = root_named_in(text, file).unwrap_err();
            assert_eq!(refused.refusal(), Some("no_storage"), "{text}");
            let refused = refused.to_string();
            assert!(refused.starts_with("/etc/containers/storage.conf names"));
        }
    }

    #[test]
    fn a_stopped_docker_is_named_and_neither_woken_nor_accepted() {
        let room = Room::new();
        room.put("installed", "nftables\n", 0o644);
        let docker = UnixListener::bind(room.path(DOCKER_SOCKET)).unwrap();
        docker.set_nonblocking(true).unwrap();
        let said = room.run(accept(), Some("yes")).unwrap();
        assert!(said[0].starts_with("Docker is stopped"), "{said:?}");
        assert!(said[0].contains("systemctl start docker.service"));
        assert!(room.read(POLICY).contains("shared_ids: refuse\n"));
        assert_eq!(
            room.json(accept()).unwrap(),
            json!({
                "engine": "docker", "found": ["docker"], "version": null, "containers": null,
                "sharedIds": "refuse", "separateIds": null, "other": null,
                "packages": [], "changes": [], "refusal": null,
            })
        );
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
