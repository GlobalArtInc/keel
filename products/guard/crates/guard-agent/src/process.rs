use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

const DELETED: &str = " (deleted)";
const ROOT: [u32; 2] = [0, 0];
const SUDO: &str = "/usr/bin/sudo";
const SYSTEM: &str = "/system.slice/";
const TERMINAL_FIELD: usize = 4;
const NAME_LIMIT: usize = 15;
const KEEL_HOME: &str = "/opt/keel";
const KEEL: &str = "keel";
const POSTFIX: &str = "postfix";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Process {
    pub(crate) name: String,
    pub(crate) parent: u32,
    users: [u32; 2],
    exe: Option<PathBuf>,
    file: Option<(u64, u64)>,
    pub(crate) group: String,
    pub(crate) sockets: BTreeSet<u64>,
}

impl Process {
    pub(crate) fn is_root(&self) -> bool {
        self.users == ROOT
    }

    pub(crate) fn is_sudo(&self) -> bool {
        let [_, effective] = self.users;
        effective == 0 && self.exe.as_deref() == Some(Path::new(SUDO))
    }

    pub(crate) fn runs(&self, base: &Path, program: &str, unit: &str) -> bool {
        let file = fs::metadata(base.join(program)).ok();
        let is_same = file.is_some_and(|file| self.file == Some((file.dev(), file.ino())));
        let is_replaced = self.group == format!("/system.slice/{unit}")
            && self
                .exe
                .as_ref()
                .is_some_and(|exe| exe.as_os_str() == format!("/{program}{DELETED}").as_str());
        self.is_root() && (is_same || is_replaced)
    }

    pub(crate) fn is_named(&self, programs: &[&str]) -> bool {
        self.file_name()
            .is_some_and(|name| programs.contains(&name))
    }

    pub(crate) fn program(&self) -> String {
        let is_cut = self.name.len() == NAME_LIMIT;
        let name = match self.file_name() {
            _ if self.is_postfix() => POSTFIX,
            Some(KEEL) if self.is_at(KEEL_HOME) => KEEL,
            Some(whole) if is_cut && whole.starts_with(&self.name) => whole,
            _ => self.name.as_str(),
        };
        name.to_owned()
    }

    fn file_name(&self) -> Option<&str> {
        let name = self.exe.as_ref()?.file_name()?.to_str()?;
        Some(name.trim_end_matches(DELETED))
    }

    fn is_at(&self, folder: &str) -> bool {
        self.exe.as_ref().is_some_and(|exe| exe.starts_with(folder))
    }

    fn is_postfix(&self) -> bool {
        let unit = self.unit().filter(|_| self.group.starts_with(SYSTEM));
        let kind = unit.as_deref().and_then(|unit| {
            let name = unit.strip_suffix(".service")?;
            Some(name.split_once('@').map_or(name, |(kind, _)| kind))
        });
        kind == Some(POSTFIX)
    }

    pub(crate) fn is_in_unit(&self, unit: &str) -> bool {
        self.group
            .strip_prefix(SYSTEM)
            .and_then(|group| group.strip_prefix(unit))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    pub(crate) fn unit(&self) -> Option<String> {
        let unit = self
            .group
            .rsplit('/')
            .find(|part| part.ends_with(".service") || part.ends_with(".scope"))?;
        Some(unit.to_owned())
    }
}

pub(crate) fn processes(base: &Path) -> Result<Vec<Process>, String> {
    let folder = base.join("proc");
    let broken = |error: io::Error| format!("{}: {error}", folder.display());
    let mut found = Vec::new();
    for entry in fs::read_dir(&folder).map_err(broken)? {
        let name = entry.map_err(broken)?.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        found.extend(process(base, pid)?);
    }
    Ok(found)
}

pub(crate) fn process(base: &Path, pid: u32) -> Result<Option<Process>, String> {
    let folder = base.join("proc").join(pid.to_string());
    match read(&folder) {
        Ok(process) => process
            .map(Some)
            .ok_or_else(|| format!("{}: it is not understood", folder.display())),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(format!("{}: {error}", folder.display())),
    }
}

pub(crate) fn environment(base: &Path, pid: u32, name: &str) -> Result<Option<String>, String> {
    let path = base.join(format!("proc/{pid}/environ"));
    let text = text_of(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(text
        .split('\0')
        .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        .map(str::to_owned))
}

pub(crate) fn terminal(base: &Path, pid: u32) -> Result<u32, String> {
    let path = base.join(format!("proc/{pid}/stat"));
    let stat = text_of(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_ascii_whitespace().nth(TERMINAL_FIELD))
        .and_then(|number| number.parse::<i32>().ok())
        .map(i32::cast_unsigned)
        .ok_or_else(|| format!("{}: it is not understood", path.display()))
}

fn read(folder: &Path) -> io::Result<Option<Process>> {
    let status = text_of(&folder.join("status"))?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .map(str::trim)
    };
    let parsed = || {
        let mut users = field("Uid")?.split_ascii_whitespace();
        let mut user = || users.next()?.parse().ok();
        Some((
            field("Name")?.to_owned(),
            field("PPid")?.parse().ok()?,
            [user()?, user()?],
        ))
    };
    let Some((name, parent, users)) = parsed() else {
        return Ok(None);
    };
    let groups = match text_of(&folder.join("cgroup")) {
        Err(error) if users != ROOT && !is_gone(&error) => String::new(),
        read => read?,
    };
    let group = groups.lines().find_map(|line| line.strip_prefix("0::"));
    let Some(group) = group.or((users != ROOT).then_some("")) else {
        return Ok(None);
    };
    let link = folder.join("exe");
    let (exe, file) = if users == ROOT {
        let file = there(fs::metadata(&link))?;
        (there(fs::read_link(&link))?, file)
    } else {
        (fs::read_link(&link).ok(), None)
    };
    Ok(Some(Process {
        name,
        parent,
        users,
        exe,
        file: file.map(|file| (file.dev(), file.ino())),
        group: group.to_owned(),
        sockets: sockets(&folder.join("fd"))?,
    }))
}

fn sockets(folder: &Path) -> io::Result<BTreeSet<u64>> {
    let Some(entries) = there(fs::read_dir(folder))? else {
        return Ok(BTreeSet::new());
    };
    let mut sockets = BTreeSet::new();
    for entry in entries {
        let Some(entry) = there(entry)? else {
            continue;
        };
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let inode = target
            .to_str()
            .and_then(|target| target.strip_prefix("socket:[")?.strip_suffix(']'))
            .and_then(|inode| inode.parse().ok());
        sockets.extend::<Option<u64>>(inode);
    }
    Ok(sockets)
}

fn text_of(path: &Path) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

fn there<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_gone(error: &io::Error) -> bool {
    error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(Errno::SRCH.raw_os_error())
}
