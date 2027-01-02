use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{
    DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown,
};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use nix::errno::Errno;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, geteuid};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
pub use tempfile::TempPath;

const RUN: &str = "/run";
const MARKS: &str = "/run/keel-setup";
const LOCK: &str = "/run/keel-setup/lock";
const USERS: &str = "/etc/passwd";
const GROUPS: &str = "/etc/group";
const START: &str = "start";
const ENABLED: &str = "enabled";
const RESTART: &str = "restart";
const STALE: &str = "stale";
const NEW: &str = ".keel-new";
const FOLDERS: [&str; 4] = ["/usr/sbin", "/usr/bin", "/sbin", "/bin"];
const ENVIRONMENT: [(&str, &str); 4] = [
    ("PATH", "/usr/sbin:/usr/bin:/sbin:/bin"),
    ("LC_ALL", "C"),
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("UCF_FORCE_CONFFOLD", "1"),
];
const APT_GET: &str = "apt-get";
const DPKG_QUERY: &str = "dpkg-query";
const SYSTEMCTL: &str = "systemctl";
pub const BY_NAME_ALONE: &str = "APT::Cmd::Pattern-Only=true";
const INSTALL: [&str; 15] = [
    "install",
    "--yes",
    "--quiet",
    "--no-install-recommends",
    "--no-remove",
    "-o",
    BY_NAME_ALONE,
    "-o",
    "Dpkg::Use-Pty=0",
    "-o",
    "Dpkg::Options::=--force-confdef",
    "-o",
    "Dpkg::Options::=--force-confold",
    "-o",
    "DPkg::Lock::Timeout=300",
];
const UNKNOWN_PACKAGE: i32 = 1;
const INSTALLED: &str = "installed";
const NOT_INSTALLED: &str = "not-installed";
const REMOVED: &str = "config-files";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const FOR_A_SERVICE: Duration = Duration::from_secs(4 * 60);
const FOR_THE_LISTS: Duration = Duration::from_secs(10 * 60);
const FOR_THE_PACKAGES: Duration = Duration::from_secs((5 + 30) * 60);
const UNTIL_SETTLED: Duration = Duration::from_millis(500);
const LOOK_EVERY: Duration = Duration::from_millis(10);
const GRACE: Duration = Duration::from_secs(10);
const KEPT: u64 = 1 << 20;
const SHOWN: usize = 500;
const ANSWER: usize = 16 << 10;
const DETAIL: usize = 12 << 10;

#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("{detail}")]
    Refused { key: &'static str, detail: String },
    #[error("the setup changes the system; run it as root")]
    NotRoot,
    #[error("another setup is running on this server; run this one again when it has ended")]
    Busy,
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{0} has changed while the setup was running; run it again")]
    Changed(String),
    #[error("{file} does not name {name}")]
    Unknown {
        file: &'static str,
        name: &'static str,
    },
    #[error("the program {0} is not on this server")]
    NoProgram(&'static str),
    #[error("{program} is not run: {source}")]
    NotRun {
        program: &'static str,
        source: io::Error,
    },
    #[error("{program} did not end in {} seconds", .after.as_secs())]
    TooLong {
        program: &'static str,
        after: Duration,
    },
    #[error("{program} ended with {status}: {message}")]
    Failed {
        program: &'static str,
        status: ExitStatus,
        message: String,
    },
    #[error("{0} was started and does not run; journalctl -u {0} says why")]
    Down(String),
    #[error("the answer of the check is over {max} bytes", max = ANSWER)]
    TooMuch,
}

impl Fault {
    pub fn refused(key: &'static str, detail: impl Into<String>) -> Self {
        Self::Refused {
            key,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Args)]
pub struct Asked {
    #[arg(long, help = "Show what would be changed and change nothing")]
    pub check: bool,
    #[arg(
        long,
        requires = "check",
        help = "Print what the check has found as one line of JSON"
    )]
    pub json: bool,
    #[arg(
        long,
        help = "Enable and start the services also when they were switched off"
    )]
    pub turn_on: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Package {
    pub name: &'static str,
    pub unit: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
pub struct Rights {
    pub user: &'static str,
    pub group: &'static str,
    pub mode: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    Reload,
    Restart,
    Stop,
}

#[derive(Clone, Copy, Debug)]
pub struct Service {
    pub unit: &'static str,
    pub refresh: Refresh,
}

#[derive(Clone, Debug)]
pub struct Found {
    file: &'static str,
    content: Option<Vec<u8>>,
    owned: Option<Owned>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owned {
    user: u32,
    group: u32,
    mode: u32,
}

#[derive(Debug)]
pub struct Answer {
    program: &'static str,
    pub status: ExitStatus,
    pub out: String,
    pub err: String,
}

pub type Say<'a> = &'a mut dyn FnMut(&str);
pub type Prepare = fn(&mut Setup<'_>, &[&'static str]) -> Result<(), Fault>;

pub struct Setup<'a> {
    base: PathBuf,
    asked: Asked,
    say: Say<'a>,
    found: Vec<&'static str>,
    packages: Vec<&'static str>,
    changes: Vec<String>,
    notes: Vec<Value>,
    brought: BTreeSet<&'static str>,
    enabled: BTreeSet<&'static str>,
    stale: BTreeSet<&'static str>,
    marked: BTreeSet<&'static str>,
    written: RefCell<Vec<(&'static str, &'static str)>>,
    gives_way: bool,
    held: Option<Fault>,
}

pub fn perform(asked: Asked, steps: impl Fn(&mut Setup<'_>) -> Result<(), Fault>) -> ExitCode {
    match performed(asked, steps) {
        Ok(()) => ExitCode::SUCCESS,
        Err(fault) => {
            eprintln!("error: {fault}");
            ExitCode::FAILURE
        }
    }
}

fn performed(
    asked: Asked,
    steps: impl Fn(&mut Setup<'_>) -> Result<(), Fault>,
) -> Result<(), Fault> {
    if !geteuid().is_root() {
        return Err(Fault::NotRoot);
    }
    if asked.json {
        let mut note = |line: &str| eprintln!("{line}");
        let answer = Setup::new("/", asked, &mut note).answer(steps)?;
        println!("{answer}");
        return Ok(());
    }
    Setup::new("/", asked, &mut |line: &str| println!("{line}")).run(steps)
}

impl Found {
    pub fn content(&self) -> Option<&[u8]> {
        self.content.as_deref()
    }
}

impl Answer {
    pub fn whole(self) -> Result<Self, Fault> {
        if self.status.success() {
            return Ok(self);
        }
        let said = match self.err.trim() {
            "" => self.out.trim(),
            said => said,
        };
        let skipped = said.chars().count().saturating_sub(SHOWN);
        Err(Fault::Failed {
            program: self.program,
            status: self.status,
            message: said.chars().skip(skipped).collect(),
        })
    }
}

impl<'a> Setup<'a> {
    pub fn new(base: impl Into<PathBuf>, asked: Asked, say: Say<'a>) -> Self {
        Self {
            base: base.into(),
            asked,
            say,
            found: Vec::new(),
            packages: Vec::new(),
            changes: Vec::new(),
            notes: Vec::new(),
            brought: BTreeSet::new(),
            enabled: BTreeSet::new(),
            stale: BTreeSet::new(),
            marked: BTreeSet::new(),
            written: RefCell::default(),
            gives_way: false,
            held: None,
        }
    }

    pub fn run(
        &mut self,
        steps: impl Fn(&mut Setup<'_>) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let _alone = match self.asked.check {
            true => None,
            false => {
                let (alone, held) = self.rehearsed(&steps)?;
                self.held = held;
                Some(alone)
            }
        };
        steps(self)?;
        self.say(match (self.changes.is_empty(), self.asked.check) {
            (true, _) => "nothing to change",
            (false, true) => "nothing is changed: this was a check",
            (false, false) => "the server is ready",
        });
        Ok(())
    }

    pub fn answer(
        &mut self,
        steps: impl Fn(&mut Setup<'_>) -> Result<(), Fault>,
    ) -> Result<String, Fault> {
        (self.asked.check, self.asked.json) = (true, true);
        let refusal = match steps(self) {
            Ok(()) => Value::Null,
            Err(Fault::Refused { key, detail }) => {
                self.packages.clear();
                self.changes.clear();
                json!({ "key": key, "detail": short(&detail) })
            }
            Err(fault) => return Err(fault),
        };
        let mut answer = json!({
            "found": self.found,
            "packages": self.packages,
            "changes": self.changes,
            "refusal": refusal,
        });
        if !self.notes.is_empty() {
            answer["notes"] = json!(self.notes);
        }
        let answer = answer.to_string();
        match answer.len() < ANSWER {
            true => Ok(answer),
            false => Err(Fault::TooMuch),
        }
    }

    pub fn is_check(&self) -> bool {
        self.asked.check
    }

    pub fn give_way(&mut self) {
        self.gives_way = true;
    }

    pub fn go_on(&mut self) -> Result<(), Fault> {
        self.held.take().map_or(Ok(()), Err)
    }

    pub fn say(&mut self, line: &str) {
        (self.say)(line);
    }

    pub fn note(&mut self, key: &'static str, detail: &str) {
        self.notes.push(json!({ "key": key, "detail": detail }));
        self.say(&format!("note: {detail} ({key})"));
    }

    pub fn plan(&mut self, what: &str) -> bool {
        if !self.asked.json {
            let line = match self.asked.check {
                true => format!("to do: {what}"),
                false => format!("==> {what}"),
            };
            self.say(&line);
        }
        self.changes.push(what.to_owned());
        !self.asked.check
    }

    pub fn install(&mut self, packages: &[Package]) -> Result<Vec<&'static str>, Fault> {
        self.install_after(packages, |_, _| Ok(()))
    }

    pub fn install_after(
        &mut self,
        packages: &[Package],
        prepare: Prepare,
    ) -> Result<Vec<&'static str>, Fault> {
        if [APT_GET, DPKG_QUERY].iter().any(|name| !self.has(name)) {
            return Err(Fault::refused(
                "not_debian",
                "this server has no apt-get, and the setup installs packages of Debian and Ubuntu only",
            ));
        }
        let mut missing = Vec::new();
        for package in packages {
            let status = self.status_of(package.name)?;
            if status == INSTALLED {
                self.found.push(package.name);
                continue;
            }
            missing.push(package.name);
            if matches!(status.as_str(), NOT_INSTALLED | REMOVED) {
                self.brought.extend(package.unit);
            }
        }
        self.packages.extend(&missing);
        if missing.is_empty() || !self.plan(&format!("install {}", missing.join(" "))) {
            return Ok(missing);
        }
        self.done(APT_GET, &["update", "--quiet"], FOR_THE_LISTS)?;
        prepare(self, &missing)?;
        for unit in &self.brought {
            self.mark(unit, START)?;
        }
        let mut args = INSTALL.to_vec();
        args.extend(&missing);
        self.done(APT_GET, &args, FOR_THE_PACKAGES)?;
        Ok(missing)
    }

    pub fn folder(&mut self, folder: &str, rights: Rights) -> Result<(), Fault> {
        let path = self.path(folder);
        if fs::metadata(&path).is_ok_and(|found| found.is_dir()) {
            return Ok(());
        }
        if is_taken(&path)? {
            return Err(Fault::refused(
                "not_a_folder",
                format!("{folder} is there and is not a directory; the setup leaves it as it is"),
            ));
        }
        if !self.plan(&format!("make {folder}")) {
            return Ok(());
        }
        let owned = self.owned(rights)?;
        let new = beside(&path);
        gone(fs::remove_dir(&new)).map_err(at(&new))?;
        let mut maker = DirBuilder::new();
        maker.mode(0o700).create(&new).map_err(at(&new))?;
        File::open(&new)
            .and_then(|made| owned.give(&made))
            .map_err(at(&new))?;
        fs::rename(&new, &path).map_err(at(&path))?;
        settled(&path)
    }

    pub fn own_folder(&mut self, folder: &str, rights: Rights) -> Result<(), Fault> {
        self.folder(folder, rights)?;
        match self.look(folder)? {
            Some(found) => self.own(folder, Owned::of(&found), rights),
            None => Ok(()),
        }
    }

    pub fn own_file(&mut self, file: &'static str, rights: Rights) -> Result<(), Fault> {
        match self.file(file)?.owned {
            Some(now) => self.own(file, now, rights),
            None => Ok(()),
        }
    }

    fn own(&mut self, path: &str, now: Owned, rights: Rights) -> Result<(), Fault> {
        let owned = match self.owned(rights) {
            Ok(owned) => Some(owned),
            Err(Fault::Unknown { .. }) if self.asked.check => None,
            Err(fault) => return Err(fault),
        };
        if owned == Some(now) || !self.plan(&format!("set the owner and the mode of {path}")) {
            return Ok(());
        }
        let path = self.path(path);
        let owned = self.owned(rights)?;
        File::open(&path)
            .and_then(|found| owned.give(&found))
            .map_err(at(&path))
    }

    pub fn look(&self, path: &str) -> Result<Option<Metadata>, Fault> {
        let path = self.path(path);
        match fs::metadata(&path) {
            Ok(found) => Ok(Some(found)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(source) => Err(at(&path)(source)),
        }
    }

    pub fn names(&self, folder: &str) -> Result<Vec<String>, Fault> {
        let path = self.path(folder);
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(at(&path)(source)),
        };
        let mut names = entries
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(at(&path))?;
        names.sort_unstable();
        Ok(names)
    }

    pub fn file(&self, file: &'static str) -> Result<Found, Fault> {
        let path = self.path(file);
        if !is_taken(&path)? {
            return Ok(Found {
                file,
                content: None,
                owned: None,
            });
        }
        let found = fs::symlink_metadata(&path).map_err(at(&path))?;
        if !found.is_file() {
            return Err(not_plain(file));
        }
        Ok(Found {
            file,
            content: Some(fs::read(&path).map_err(at(&path))?),
            owned: Some(Owned::of(&found)),
        })
    }

    pub fn text(&self, file: &str) -> Result<Option<String>, Fault> {
        let path = self.path(file);
        match fs::read(&path) {
            Ok(text) => Ok(Some(String::from_utf8_lossy(&text).into_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::IsADirectory => Err(not_plain(file)),
            Err(source) => Err(at(&path)(source)),
        }
    }

    pub fn write(
        &mut self,
        found: &Found,
        after: &[u8],
        rights: Rights,
        service: Option<&Service>,
    ) -> Result<bool, Fault> {
        if found.content() == Some(after) {
            return Ok(false);
        }
        let unit = service.map(|service| service.unit);
        self.stale.extend(unit);
        if self.plan(&format!("write {}", found.file)) {
            if let Some(unit) = unit {
                if !self.is_marked(unit, STALE)? {
                    self.marked.insert(unit);
                    self.mark(unit, STALE)?;
                }
                self.written.get_mut().push((found.file, unit));
            }
            let owned = match found.owned {
                Some(owned) => owned,
                None => self.owned(rights)?,
            };
            self.place(found, found.content(), after, owned)?;
        }
        Ok(true)
    }

    pub fn remove(&mut self, found: &Found) -> Result<(), Fault> {
        if found.content().is_none() || !self.plan(&format!("remove {}", found.file)) {
            return Ok(());
        }
        self.still(found, found.content())?;
        self.take_away(found.file)
    }

    pub fn remove_socket(&mut self, socket: &str) -> Result<(), Fault> {
        let path = self.path(socket);
        let is_there = match fs::symlink_metadata(&path) {
            Ok(found) => found.file_type().is_socket(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(source) => return Err(at(&path)(source)),
        };
        if !is_there || !self.plan(&format!("remove {socket}")) {
            return Ok(());
        }
        gone(fs::remove_file(&path)).map_err(at(&path))
    }

    pub fn withdraw(&mut self, found: &Found, service: &Service) -> Result<(), Fault> {
        if found.content().is_none() {
            return Ok(());
        }
        self.stale.insert(service.unit);
        if !self.asked.check {
            self.mark(service.unit, STALE)?;
        }
        self.remove(found)
    }

    fn take_away(&self, file: &str) -> Result<(), Fault> {
        let path = self.path(file);
        fs::remove_file(&path).map_err(at(&path))?;
        settled(&path)
    }

    pub fn restore(&self, found: &Found, written: &[u8]) -> Result<(), Fault> {
        if let (Some(before), Some(owned)) = (found.content(), found.owned) {
            self.place(found, Some(written), before, owned)?;
            return self.put_back(found.file);
        }
        self.still(found, Some(written))?;
        self.take_away(found.file)?;
        self.put_back(found.file)
    }

    pub fn keep(&self, found: &Found, beside: &'static str) -> Result<(), Fault> {
        match (found.content(), found.owned) {
            (Some(content), Some(owned)) => {
                Staged::write(self.path(beside), content, owned)?.put(false)
            }
            _ => Ok(()),
        }
    }

    pub fn trial(&self, text: &str) -> Result<NamedTempFile, Fault> {
        let run = self.path(RUN);
        let mut trial = tempfile::Builder::new()
            .prefix("keel-setup.")
            .tempfile_in(&run)
            .map_err(at(&run))?;
        trial.write_all(text.as_bytes()).map_err(at(&run))?;
        Ok(trial)
    }

    pub fn bring(&mut self, service: &Service, is_new: bool) -> Result<(), Fault> {
        let unit = service.unit;
        if !is_new && !self.is_marked(unit, START)? {
            return Ok(());
        }
        self.brought.insert(unit);
        match self.asked.check {
            true => Ok(()),
            false => self.mark(unit, START),
        }
    }

    pub fn read_units(&mut self, unit: &str) -> Result<(), Fault> {
        let args = ["show", "--property=NeedDaemonReload", "--value", unit];
        let answer = self.ask(SYSTEMCTL, &args, FOR_A_QUESTION)?.whole()?;
        if answer.out.trim() != "yes" || !self.plan("make systemd read its units again") {
            return Ok(());
        }
        self.done(SYSTEMCTL, &["daemon-reload"], FOR_A_SERVICE)
    }

    pub fn is_stale(&self, service: &Service) -> Result<bool, Fault> {
        Ok(self.stale.contains(service.unit) || self.is_marked(service.unit, STALE)?)
    }

    pub fn refresh(&mut self, service: &Service) -> Result<(), Fault> {
        self.refresh_with(service, |_| Ok(()))
    }

    pub fn refresh_with(
        &mut self,
        service: &Service,
        proof: impl FnOnce(&Self) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let unit = service.unit;
        if self.is_stale(service)? {
            if is_up(&self.state("is-active", unit)?) {
                self.turn(service.refresh.verb(), unit)?;
            }
            if !self.asked.check {
                proof(self)?;
            }
        }
        self.caught_up(service)
    }

    pub fn caught_up(&mut self, service: &Service) -> Result<(), Fault> {
        let unit = service.unit;
        self.stale.remove(unit);
        if self.asked.check {
            return Ok(());
        }
        self.written.get_mut().retain(|(_, other)| *other != unit);
        self.unmark(unit, STALE)
    }

    pub fn service(&mut self, service: &Service) -> Result<(), Fault> {
        let unit = service.unit;
        let set = self.state("is-enabled", unit)?;
        let is_enabled = set == ENABLED || self.enabled.contains(unit);
        let is_left_to_start = is_enabled && self.is_marked(unit, START)?;
        let is_started = self.asked.turn_on || self.brought.contains(unit) || is_left_to_start;
        if is_started && set.starts_with("masked") {
            return Err(Fault::refused(
                "masked",
                format!(
                    "{unit} is masked, so it cannot start; run systemctl unmask {unit} and the setup again"
                ),
            ));
        }
        let state = self.state("is-active", unit)?;
        let is_running = is_up(&state);
        let is_down = is_down(&state);
        let is_stale = self.is_stale(service)?;
        if is_started && !is_enabled {
            self.turn("enable", unit)?;
        }
        if is_started && !is_running {
            self.turn(START, unit)?;
        } else if is_stale && !is_down {
            if service.refresh == Refresh::Restart && !self.asked.check {
                self.mark(unit, START)?;
            }
            self.turn(service.refresh.verb(), unit)?;
        } else if is_down {
            self.say(&format!(
                "{unit} does not run and is left so; the setup with --turn-on starts it"
            ));
        }
        if self.asked.check {
            return Ok(());
        }
        for what in [START, STALE] {
            self.unmark(unit, what)?;
        }
        Ok(())
    }

    pub fn enable(&mut self, service: &Service) -> Result<(), Fault> {
        let unit = service.unit;
        if !self.is_enabled(service)? {
            self.turn("enable", unit)?;
        }
        self.enabled.insert(unit);
        Ok(())
    }

    pub fn is_masked(&self, service: &Service) -> Result<bool, Fault> {
        Ok(self
            .state("is-enabled", service.unit)?
            .starts_with("masked"))
    }

    pub fn is_enabled(&self, service: &Service) -> Result<bool, Fault> {
        Ok(self.state("is-enabled", service.unit)? == ENABLED)
    }

    pub fn is_off(&self, service: &Service) -> Result<bool, Fault> {
        Ok(!self.is_enabled(service)? && is_down(&self.state("is-active", service.unit)?))
    }

    pub fn switch_off(&mut self, service: &Service) -> Result<(), Fault> {
        let unit = service.unit;
        if self.is_enabled(service)? {
            self.turn("disable", unit)?;
        }
        if !is_down(&self.state("is-active", unit)?) {
            self.turn("stop", unit)?;
        }
        if self.asked.check {
            return Ok(());
        }
        for what in [START, STALE] {
            self.unmark(unit, what)?;
        }
        Ok(())
    }

    pub fn has(&self, program: &str) -> bool {
        self.program(program).is_some()
    }

    pub fn ask(
        &self,
        program: &'static str,
        args: &[&str],
        patience: Duration,
    ) -> Result<Answer, Fault> {
        let path = self.program(program).ok_or(Fault::NoProgram(program))?;
        let not_run = |source| Fault::NotRun { program, source };
        let mut out = tempfile::tempfile().map_err(not_run)?;
        let mut err = tempfile::tempfile().map_err(not_run)?;
        let mut child = Command::new(path)
            .args(args)
            .env_clear()
            .envs(ENVIRONMENT)
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(out.try_clone().map_err(not_run)?)
            .stderr(err.try_clone().map_err(not_run)?)
            .process_group(0)
            .spawn()
            .map_err(not_run)?;
        let status = match ended_within(&mut child, patience) {
            Ok(Some(status)) => status,
            unended => {
                end(&mut child).map_err(not_run)?;
                return Err(match unended {
                    Err(source) => not_run(source),
                    Ok(_) => Fault::TooLong {
                        program,
                        after: patience,
                    },
                });
            }
        };
        Ok(Answer {
            program,
            status,
            out: said(&mut out).map_err(not_run)?,
            err: said(&mut err).map_err(not_run)?,
        })
    }

    pub fn done(
        &self,
        program: &'static str,
        args: &[&str],
        patience: Duration,
    ) -> Result<(), Fault> {
        self.ask(program, args, patience)?.whole().map(drop)
    }

    fn rehearsed(
        &self,
        steps: impl Fn(&mut Setup<'_>) -> Result<(), Fault>,
    ) -> Result<(File, Option<Fault>), Fault> {
        let alone = self.locked()?;
        let check = Asked {
            check: true,
            ..self.asked
        };
        let mut quiet = |_: &str| {};
        let mut rehearsal = Setup::new(&self.base, check, &mut quiet);
        match steps(&mut rehearsal) {
            Ok(()) => Ok((alone, None)),
            Err(fault) if rehearsal.gives_way => Ok((alone, Some(fault))),
            Err(fault) => Err(fault),
        }
    }

    fn locked(&self) -> Result<File, Fault> {
        private(&self.path(MARKS))?;
        let path = self.path(LOCK);
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(false).mode(0o600);
        let lock = options.open(&path).map_err(at(&path))?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => Err(Fault::Busy),
            Err(TryLockError::Error(source)) => Err(at(&path)(source)),
        }
    }

    fn mark_of(&self, unit: &str, what: &str) -> PathBuf {
        self.path(MARKS).join(format!("{unit}.{what}"))
    }

    fn mark(&self, unit: &str, what: &str) -> Result<(), Fault> {
        private(&self.path(MARKS))?;
        let mark = self.mark_of(unit, what);
        File::create(&mark).map(drop).map_err(at(&mark))
    }

    fn unmark(&self, unit: &str, what: &str) -> Result<(), Fault> {
        let mark = self.mark_of(unit, what);
        gone(fs::remove_file(&mark)).map_err(at(&mark))
    }

    fn put_back(&self, file: &str) -> Result<(), Fault> {
        let mut written = self.written.borrow_mut();
        let Some(last) = written.iter().rposition(|(name, _)| *name == file) else {
            return Ok(());
        };
        let (_, unit) = written.remove(last);
        let is_changed = written.iter().any(|(_, other)| *other == unit);
        match self.marked.contains(unit) && !is_changed {
            true => self.unmark(unit, STALE),
            false => Ok(()),
        }
    }

    fn is_marked(&self, unit: &str, what: &str) -> Result<bool, Fault> {
        is_taken(&self.mark_of(unit, what))
    }

    fn turn(&mut self, verb: &str, unit: &str) -> Result<(), Fault> {
        if !self.plan(&format!("{verb} {unit}")) {
            return Ok(());
        }
        self.done(SYSTEMCTL, &[verb, unit], FOR_A_SERVICE)?;
        if !matches!(verb, START | RESTART) {
            return Ok(());
        }
        thread::sleep(UNTIL_SETTLED);
        match is_up(&self.state("is-active", unit)?) {
            true => Ok(()),
            false => Err(Fault::Down(unit.to_owned())),
        }
    }

    fn state(&self, question: &str, unit: &str) -> Result<String, Fault> {
        let answer = self.ask(SYSTEMCTL, &[question, unit], FOR_A_QUESTION)?;
        Ok(answer.out.trim().to_owned())
    }

    fn status_of(&self, package: &str) -> Result<String, Fault> {
        let args = ["-W", "-f=${db:Status-Status}", package];
        let answer = self.ask(DPKG_QUERY, &args, FOR_A_QUESTION)?;
        if answer.status.code() == Some(UNKNOWN_PACKAGE) {
            return Ok(NOT_INSTALLED.to_owned());
        }
        Ok(answer.whole()?.out.trim().to_owned())
    }

    fn place(
        &self,
        found: &Found,
        now: Option<&[u8]>,
        after: &[u8],
        owned: Owned,
    ) -> Result<(), Fault> {
        let staged = Staged::write(self.path(found.file), after, owned)?;
        self.still(found, now)?;
        staged.put(now.is_none())
    }

    fn still(&self, found: &Found, now: Option<&[u8]>) -> Result<(), Fault> {
        match self.file(found.file)?.content() == now {
            true => Ok(()),
            false => Err(Fault::Changed(found.file.to_owned())),
        }
    }

    fn owned(&self, rights: Rights) -> Result<Owned, Fault> {
        Ok(Owned {
            user: self.number_of(USERS, rights.user)?,
            group: self.number_of(GROUPS, rights.group)?,
            mode: rights.mode,
        })
    }

    fn number_of(&self, file: &'static str, name: &'static str) -> Result<u32, Fault> {
        let text = self.text(file)?.unwrap_or_default();
        let mut lines = text.lines().map(|line| line.split(':'));
        lines
            .find_map(|mut fields| match fields.next() == Some(name) {
                true => fields.nth(1)?.parse().ok(),
                false => None,
            })
            .ok_or(Fault::Unknown { file, name })
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        let mut paths = FOLDERS.iter().map(|folder| self.path(folder).join(name));
        paths.find(|path| path.is_file())
    }

    fn path(&self, path: &str) -> PathBuf {
        self.base.join(path.trim_start_matches('/'))
    }
}

impl Refresh {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::Restart => RESTART,
            Self::Stop => "stop",
        }
    }
}

impl Owned {
    fn of(found: &Metadata) -> Self {
        Self {
            user: found.uid(),
            group: found.gid(),
            mode: found.mode() & 0o7777,
        }
    }

    fn give(self, file: &File) -> io::Result<()> {
        fchown(file, Some(self.user), Some(self.group))?;
        file.set_permissions(Permissions::from_mode(self.mode))?;
        file.sync_all()
    }
}

struct Staged {
    path: PathBuf,
    target: PathBuf,
}

impl Staged {
    fn write(target: PathBuf, text: &[u8], owned: Owned) -> Result<Self, Fault> {
        let path = beside(&target);
        gone(fs::remove_file(&path)).map_err(at(&path))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(&path).map_err(at(&path))?;
        let staged = Self { path, target };
        file.write_all(text)
            .and_then(|()| owned.give(&file))
            .map_err(at(&staged.path))?;
        Ok(staged)
    }

    fn put(self, is_new: bool) -> Result<(), Fault> {
        let put = match is_new {
            true => fs::hard_link(&self.path, &self.target),
            false => fs::rename(&self.path, &self.target),
        };
        put.map_err(at(&self.target))?;
        settled(&self.target)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Err(error) = gone(fs::remove_file(&self.path)) {
            eprintln!("{} is left behind: {error}", self.path.display());
        }
    }
}

fn private(folder: &Path) -> Result<(), Fault> {
    let mut maker = DirBuilder::new();
    maker.recursive(true).mode(0o700);
    maker.create(folder).map_err(at(folder))
}

fn is_up(state: &str) -> bool {
    matches!(state, "active" | "reloading")
}

fn is_down(state: &str) -> bool {
    matches!(state, "" | "inactive" | "failed" | "unknown")
}

fn beside(target: &Path) -> PathBuf {
    let mut path = target.as_os_str().to_owned();
    path.push(NEW);
    path.into()
}

fn settled(path: &Path) -> Result<(), Fault> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    File::open(parent)
        .and_then(|parent| parent.sync_all())
        .map_err(at(parent))
}

fn is_taken(path: &Path) -> Result<bool, Fault> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(at(path)(source)),
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn not_plain(file: &str) -> Fault {
    Fault::refused(
        "not_plain",
        format!("{file} is not a plain file; the setup leaves it as it is"),
    )
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> Fault {
    let path = path.to_owned();
    move |source| Fault::Io { path, source }
}

fn said(kept: &mut File) -> io::Result<String> {
    let mut said = Vec::new();
    let length = kept.seek(SeekFrom::End(0))?;
    kept.seek(SeekFrom::Start(length.saturating_sub(KEPT)))?;
    kept.take(KEPT).read_to_end(&mut said)?;
    Ok(String::from_utf8_lossy(&said).into_owned())
}

fn ended_within(child: &mut Child, patience: Duration) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= patience {
            return Ok(None);
        }
        thread::sleep(LOOK_EVERY);
    }
}

fn end(child: &mut Child) -> io::Result<()> {
    let group = Pid::from_raw(child.id().cast_signed());
    signalled(killpg(group, Signal::SIGTERM))?;
    if ended_within(child, GRACE)?.is_none() {
        signalled(killpg(group, Signal::SIGKILL))?;
        child.wait()?;
    }
    Ok(())
}

fn signalled(sent: Result<(), Errno>) -> io::Result<()> {
    match sent {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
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
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    const FILE: &str = "/etc/thing.conf";
    const RIGHTS: Rights = Rights {
        user: "root",
        group: "thing",
        mode: 0o640,
    };

    fn room() -> TempDir {
        let room = tempfile::tempdir().unwrap();
        for folder in ["run", "etc"] {
            fs::create_dir(room.path().join(folder)).unwrap();
        }
        let ours = fs::metadata(room.path().join("etc")).unwrap();
        for (file, line) in [
            ("etc/passwd", format!("root:x:{}:0::/:\n", ours.uid())),
            ("etc/group", format!("a:x:1:\nthing:x:{}:\n", ours.gid())),
        ] {
            fs::write(room.path().join(file), line).unwrap();
        }
        room
    }

    fn write_and_refuse(setup: &mut Setup<'_>) -> Result<(), Fault> {
        let found = setup.file(FILE)?;
        setup.write(&found, b"ours\n", RIGHTS, None)?;
        Err(Fault::refused("foreign", "\"\n".repeat(ANSWER)))
    }

    #[test]
    fn a_refusal_comes_before_the_first_change_and_fits_into_the_answer() {
        let room = room();
        let mut say = |_: &str| {};
        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        let refused = setup.run(write_and_refuse);
        assert!(matches!(
            refused,
            Err(Fault::Refused { key: "foreign", .. })
        ));
        assert!(!room.path().join("etc/thing.conf").exists());

        let answer = setup.answer(write_and_refuse).unwrap();
        assert!(answer.len() < ANSWER && !answer.contains('\n'));
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["changes"], json!([]));
        assert_eq!(answer["refusal"]["key"], "foreign");
    }

    #[test]
    fn a_refusal_that_gives_way_changes_the_server_first_and_a_check_does_not() {
        fn step_aside(setup: &mut Setup<'_>) -> Result<(), Fault> {
            let found = setup.file(FILE)?;
            setup.give_way();
            setup.remove(&found)?;
            Err(Fault::refused("foreign", ""))
        }
        let room = room();
        let path = room.path().join("etc/thing.conf");
        fs::write(&path, "ours").unwrap();
        let mut said = Vec::new();
        let mut say = |line: &str| said.push(line.to_owned());
        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        let answer: Value = serde_json::from_str(&setup.answer(step_aside).unwrap()).unwrap();
        assert_eq!(answer["changes"], json!([]));
        assert!(path.exists());

        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        let refused = setup.run(step_aside);
        assert!(matches!(
            refused,
            Err(Fault::Refused { key: "foreign", .. })
        ));
        assert!(!path.exists());
        assert_eq!(said, ["==> remove /etc/thing.conf"]);
    }

    #[test]
    fn what_the_rehearsal_refuses_besides_giving_way_is_refused_right_after_it() {
        fn step_aside_and_go_on(setup: &mut Setup<'_>) -> Result<(), Fault> {
            if !setup.is_check() {
                setup.go_on()?;
            }
            let found = setup.file(FILE)?;
            setup.write(&found, b"ours", RIGHTS, None)?;
            if setup.is_check() {
                setup.give_way();
                return Err(Fault::refused("late", ""));
            }
            Ok(())
        }
        let room = room();
        let mut say = |_: &str| {};
        let refused = Setup::new(room.path(), Asked::default(), &mut say).run(step_aside_and_go_on);
        assert!(
            matches!(refused, Err(Fault::Refused { key: "late", .. })),
            "{refused:?}"
        );
        assert!(!room.path().join("etc/thing.conf").exists());
    }

    #[test]
    fn a_file_is_replaced_with_its_rights_and_never_over_a_change_of_somebody_else() {
        let room = room();
        let path = room.path().join("etc/thing.conf");
        let mode = || fs::metadata(&path).unwrap().mode() & 0o7777;
        let mut say = |_: &str| {};
        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        let absent = setup.file(FILE).unwrap();
        assert!(setup.write(&absent, b"one", RIGHTS, None).unwrap());
        assert_eq!(mode(), 0o640);
        let late = setup.write(&absent, b"two", RIGHTS, None);
        assert!(matches!(late, Err(Fault::Changed(_))), "{late:?}");
        assert_eq!(fs::read(&path).unwrap(), b"one");

        fs::set_permissions(&path, Permissions::from_mode(0o604)).unwrap();
        let first = setup.file(FILE).unwrap();
        assert!(setup.write(&first, b"two", RIGHTS, None).unwrap());
        assert_eq!(mode(), 0o604);
        setup.restore(&first, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        setup.restore(&absent, b"one").unwrap();
        assert!(!path.exists());
        assert!(!beside(&path).exists());

        symlink("/dev/null", &path).unwrap();
        let link = setup.file(FILE);
        assert!(
            matches!(
                link,
                Err(Fault::Refused {
                    key: "not_plain",
                    ..
                })
            ),
            "{link:?}"
        );
    }

    #[test]
    fn a_file_put_back_takes_its_mark_along_and_no_other() {
        const THING: Service = Service {
            unit: "thing.service",
            refresh: Refresh::Reload,
        };
        for (is_left, has_other) in [(false, false), (true, false), (false, true)] {
            let room = room();
            let mut say = |_: &str| {};
            let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
            if is_left {
                setup.mark(THING.unit, STALE).unwrap();
            }
            let first = setup.file(FILE).unwrap();
            setup.write(&first, b"one", RIGHTS, Some(&THING)).unwrap();
            if has_other {
                let other = setup.file("/etc/other.conf").unwrap();
                setup.write(&other, b"two", RIGHTS, Some(&THING)).unwrap();
            }
            assert!(setup.is_marked(THING.unit, STALE).unwrap());
            setup.restore(&first, b"one").unwrap();
            let is_marked = setup.is_marked(THING.unit, STALE).unwrap();
            assert_eq!(is_marked, is_left || has_other);
        }
    }

    #[test]
    fn a_file_gets_its_rights_back_and_is_kept_as_it_was_beside_the_new_one() {
        const KEPT_AS: &str = "/etc/thing.conf.before";
        let room = room();
        let path = room.path().join("etc/thing.conf");
        let kept = room.path().join("etc/thing.conf.before");
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o7777;
        let mut say = |_: &str| {};
        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        setup.own_file(FILE, RIGHTS).unwrap();
        assert!(!path.exists());
        fs::write(&path, "one").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o666)).unwrap();
        setup.own_file(FILE, RIGHTS).unwrap();
        assert_eq!(mode(&path), 0o640);

        for text in ["one", "two"] {
            fs::write(&path, text).unwrap();
            let found = setup.file(FILE).unwrap();
            setup.keep(&found, KEPT_AS).unwrap();
            assert_eq!(fs::read_to_string(&kept).unwrap(), text);
            assert_eq!(mode(&kept), 0o640);
        }
    }

    #[test]
    fn two_setups_do_not_run_at_once() {
        let room = room();
        let mut say = |_: &str| {};
        let mut setup = Setup::new(room.path(), Asked::default(), &mut say);
        let alone = setup.locked().unwrap();
        assert!(matches!(setup.run(|_| Ok(())), Err(Fault::Busy)));
        drop(alone);
        setup.run(|_| Ok(())).unwrap();
    }

    #[test]
    fn a_program_that_does_not_end_is_ended() {
        let mut say = |_: &str| {};
        let setup = Setup::new("/", Asked::default(), &mut say);
        let late = setup.ask("sleep", &["60"], Duration::from_millis(50));
        assert!(matches!(late, Err(Fault::TooLong { .. })), "{late:?}");
    }

    #[test]
    fn a_long_output_keeps_its_end() {
        let mut say = |_: &str| {};
        let setup = Setup::new("/", Asked::default(), &mut say);
        let script = "head -c 2000000 /dev/zero | tr '\\0' a; echo last";
        let answer = setup.ask("sh", &["-c", script], FOR_A_QUESTION).unwrap();
        assert_eq!(answer.out.len() as u64, KEPT);
        assert!(answer.out.ends_with("alast\n"));
    }
}
