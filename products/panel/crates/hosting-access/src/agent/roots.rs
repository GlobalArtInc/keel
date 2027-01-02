use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use keel::setup::Setup;

use super::folder::{Folder, broken, failed};
use super::{ERROR_POLICY, unfit};

const LIB: &str = "var/lib/keel-access";
const ROOTS: &str = "roots";
const NSENTER: &str = "nsenter";
const UMOUNT: &str = "umount";
const OF_THE_SERVER: &str = "--mount=/proc/1/ns/mnt";
const SEEN_BY_THE_SERVER: &str = "proc/1/root";
const MOUNTS_OF_THE_SERVER: &str = "proc/1/mountinfo";
const MOUNTS_OF_THE_AGENT: &str = "proc/self/mountinfo";
const HARMLESS: [&str; 2] = ["nosuid", "nodev"];
const FOR_A_CALL: Duration = Duration::from_secs(5);
const DEPTH: usize = 16;

pub(super) struct Roots<'a, 's> {
    pub(super) base: &'a Path,
    pub(super) setup: &'a Setup<'s>,
}

pub(super) struct Mounts(Vec<Mount>);

struct Mount {
    place: PathBuf,
    options: String,
}

impl Mounts {
    pub(super) fn of_the_server(base: &Path) -> Result<Self, AgentOpError> {
        Self::read(&base.join(MOUNTS_OF_THE_SERVER))
    }

    fn read(path: &Path) -> Result<Self, AgentOpError> {
        let text = fs::read_to_string(path).map_err(|error| failed(path, &error))?;
        let mounts = text.lines().map(|line| {
            let mut words = line.split(' ').skip(4);
            let place = words.next().map(unescaped);
            let options = words.next().map(str::to_owned);
            place.zip(options)
        });
        let mounts: Option<Vec<Mount>> = mounts
            .map(|mount| mount.map(|(place, options)| Mount { place, options }))
            .collect();
        mounts
            .map(Self)
            .ok_or_else(|| broken(path, "the agent does not read a line of it"))
    }

    fn within(&self, root: &Path) -> Vec<&Mount> {
        let mounts = self.0.iter();
        mounts
            .filter(|mount| mount.place.starts_with(root))
            .collect()
    }
}

impl Roots<'_, '_> {
    pub(super) fn names(&self) -> Result<BTreeSet<String>, AgentOpError> {
        match Folder::of(self.base, ROOTS)? {
            Some(roots) => Ok(roots.names()?.into_iter().collect()),
            None => Ok(BTreeSet::new()),
        }
    }

    pub(super) fn is_open(
        &self,
        mounts: &Mounts,
        name: &str,
        home: &Path,
    ) -> Result<bool, AgentOpError> {
        let root = self.root_of(name);
        let within = mounts.within(&root);
        let [mount] = within[..] else {
            return Ok(false);
        };
        let is_harmless = HARMLESS
            .iter()
            .all(|wanted| mount.options.split(',').any(|option| option == *wanted));
        if !is_harmless || mount.place != inside(&root, home) {
            return Ok(false);
        }
        let (there, here) = (self.seen(&mount.place)?, self.seen(home)?);
        Ok(there.is_some() && there == here)
    }

    pub(super) fn open(&self, name: &str, home: &Path) -> Result<(), AgentOpError> {
        let parts = parts_of(home)?;
        if self.is_open(&Mounts::of_the_server(self.base)?, name, home)? {
            return Ok(());
        }
        self.unmount(name)?;
        let roots = Folder::of(self.base, ROOTS)?.ok_or_else(|| {
            broken(
                &self.base.join(LIB).join(ROOTS),
                "it is not there, and keel panel setup ssh makes it",
            )
        })?;
        let mut folder = roots.with(name)?;
        for part in parts {
            folder = folder.with(part)?;
        }
        let (from, to) = (home.to_string_lossy(), folder.path().to_string_lossy());
        let mount = [
            OF_THE_SERVER,
            "--",
            "mount",
            "--bind",
            "-o",
            "nosuid,nodev",
            "--",
            &*from,
            &*to,
        ];
        let mounted = self.setup.done(NSENTER, &mount, FOR_A_CALL).map_err(unfit);
        let is_open =
            Mounts::of_the_server(self.base).and_then(|mounts| self.is_open(&mounts, name, home));
        if let (Ok(()), Ok(true)) = (&mounted, &is_open) {
            return Ok(());
        }
        let why = mounted
            .err()
            .or(is_open.err())
            .unwrap_or_else(|| broken(folder.path(), "the home of the account is not seen there"));
        match self.unmount(name) {
            Ok(()) => Err(why),
            Err(stuck) => Err(AgentOpError::new(
                why.key(),
                format!("{}; and it is not undone: {}", why.detail(), stuck.detail()),
            )),
        }
    }

    pub(super) fn close(&self, name: &str) -> Result<(), AgentOpError> {
        let Some(roots) = Folder::of(self.base, ROOTS)? else {
            return Ok(());
        };
        self.unmount(name)?;
        match roots.child(name)? {
            Some(root) => {
                emptied(&root, 0)?;
                roots.take_away_empty(name)
            }
            None => Ok(()),
        }
    }

    fn unmount(&self, name: &str) -> Result<(), AgentOpError> {
        let root = self.root_of(name);
        for (mounts, of_whom) in [
            (MOUNTS_OF_THE_SERVER, Some(OF_THE_SERVER)),
            (MOUNTS_OF_THE_AGENT, None),
        ] {
            let path = self.base.join(mounts);
            let there = Mounts::read(&path)?;
            for mount in there.within(&root).iter().rev() {
                let place = mount.place.to_string_lossy();
                let (program, args) = match of_whom {
                    Some(whom) => (NSENTER, vec![whom, "--", UMOUNT, "--lazy", "--", &*place]),
                    None => (UMOUNT, vec!["--lazy", "--", &*place]),
                };
                let undone = self.setup.done(program, &args, FOR_A_CALL);
                undone.map_err(unfit)?;
            }
            if let Some(mount) = Mounts::read(&path)?.within(&root).first() {
                return Err(broken(&mount.place, "it stays mounted"));
            }
        }
        Ok(())
    }

    fn root_of(&self, name: &str) -> PathBuf {
        self.base.join(LIB).join(ROOTS).join(name)
    }

    fn seen(&self, path: &Path) -> Result<Option<(u64, u64)>, AgentOpError> {
        let path = inside(&self.base.join(SEEN_BY_THE_SERVER), path);
        match fs::metadata(&path) {
            Ok(meta) => Ok(Some((meta.dev(), meta.ino()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(failed(&path, &error)),
        }
    }
}

fn emptied(folder: &Folder, depth: usize) -> Result<(), AgentOpError> {
    if depth == DEPTH {
        return Err(broken(
            folder.path(),
            "it lies deeper than the agent has made it",
        ));
    }
    for name in folder.names()? {
        if let Some(inner) = folder.child(&name)? {
            emptied(&inner, depth + 1)?;
            folder.take_away_empty(&name)?;
        }
    }
    Ok(())
}

fn inside(root: &Path, path: &Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap_or(path))
}

fn parts_of(home: &Path) -> Result<Vec<&str>, AgentOpError> {
    let mut parts = home.components();
    let is_whole = parts.next() == Some(Component::RootDir);
    let parts: Option<Vec<&str>> = parts
        .map(|part| match part {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    match parts {
        Some(parts) if is_whole && (1..DEPTH).contains(&parts.len()) => Ok(parts),
        _ => Err(AgentOpError::new(
            ERROR_POLICY,
            "the home of the account is not a plain path",
        )),
    }
}

fn unescaped(text: &str) -> PathBuf {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let sign = match (first, after) {
            (b'\\', [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..]) => {
                rest = &after[3..];
                (a - b'0') << 6 | (b - b'0') << 3 | (c - b'0')
            }
            _ => {
                rest = after;
                *first
            }
        };
        bytes.push(sign);
    }
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}
