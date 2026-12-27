use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirEntry, File};
use std::io;
use std::path::Path;

use chrono::NaiveDateTime;
use semver::Version;

use super::BackupError;
use super::prechange::MANIFEST;

const KEPT_VERSIONS: usize = 3;
const KINDS: [&str; 2] = ["pre-update", "pre-restart"];
const INSTANT: &str = "%Y%m%dT%H%M%SZ";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DumpName {
    kind: &'static str,
    version: Version,
    at: NaiveDateTime,
}

impl DumpName {
    fn parse(name: &str) -> Option<Self> {
        KINDS.into_iter().find_map(|kind| {
            let rest = name.strip_prefix(kind)?.strip_prefix('-')?;
            let (version, at) = rest.rsplit_once('-')?;
            let parsed = Self {
                kind,
                version: Version::parse(version).ok()?,
                at: NaiveDateTime::parse_from_str(at, INSTANT).ok()?,
            };
            (parsed.to_string() == name).then_some(parsed)
        })
    }
}

impl fmt::Display for DumpName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}-{}-{}",
            self.kind,
            self.version,
            self.at.format(INSTANT)
        )
    }
}

#[derive(Debug)]
struct Found {
    name: DumpName,
    whole: bool,
}

pub(super) fn prune(backups: &Path, written: &Path) -> Result<Vec<String>, BackupError> {
    let refused = |reason| BackupError::Dump {
        path: written.to_owned(),
        reason,
    };
    let name = written
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(DumpName::parse)
        .ok_or_else(|| refused("its name is not the name of a dump"))?;
    let found = found(backups)?;
    match found.iter().find(|dump| dump.name == name) {
        Some(dump) if dump.whole => {}
        Some(_) => return Err(refused("it has no manifest")),
        None => return Ok(Vec::new()),
    }
    let surplus = surplus(&name, &found);
    if surplus.is_empty() {
        return Ok(Vec::new());
    }
    sync(backups, &backups.join(name.to_string()))?;
    let mut removed = Vec::new();
    for dump in surplus {
        let dump = dump.to_string();
        match remove(&backups.join(&dump)) {
            Ok(()) => removed.push(dump),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(dump = %dump, error = %error, "an old dump is left in place");
            }
        }
    }
    Ok(removed)
}

fn found(backups: &Path) -> Result<Vec<Found>, BackupError> {
    let unread = |source| BackupError::Read {
        path: backups.to_owned(),
        source,
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(backups).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        let Some(name) = entry.file_name().to_str().and_then(DumpName::parse) else {
            continue;
        };
        match wholeness(&entry) {
            Ok(Some(whole)) => found.push(Found { name, whole }),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(dump = %name, error = %error, "a dump that cannot be read is passed over");
            }
        }
    }
    Ok(found)
}

fn wholeness(entry: &DirEntry) -> io::Result<Option<bool>> {
    if !entry.file_type()?.is_dir() {
        return Ok(None);
    }
    match fs::symlink_metadata(entry.path().join(MANIFEST)) {
        Ok(meta) => Ok(Some(meta.is_file())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(false)),
        Err(error) => Err(error),
    }
}

fn surplus<'a>(written: &'a DumpName, found: &'a [Found]) -> BTreeSet<&'a DumpName> {
    let alike = move || {
        found
            .iter()
            .filter(move |dump| dump.name.kind == written.kind && dump.name != *written)
    };
    let mut newest: BTreeMap<&Version, NaiveDateTime> = BTreeMap::new();
    for dump in alike().filter(|dump| dump.whole && dump.name.version != written.version) {
        let at = newest.entry(&dump.name.version).or_insert(dump.name.at);
        *at = dump.name.at.max(*at);
    }
    let kept: BTreeMap<&Version, NaiveDateTime> =
        newest.into_iter().rev().take(KEPT_VERSIONS - 1).collect();
    alike()
        .filter(|dump| {
            let DumpName { version, at, .. } = &dump.name;
            if dump.whole {
                kept.get(version).is_none_or(|newest| at < newest)
            } else {
                *at < written.at
            }
        })
        .map(|dump| &dump.name)
        .collect()
}

fn sync(backups: &Path, dump: &Path) -> Result<(), BackupError> {
    let flush = |path: &Path| {
        File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|source| BackupError::Write {
                path: path.to_owned(),
                source,
            })
    };
    let unread = |source| BackupError::Read {
        path: dump.to_owned(),
        source,
    };
    for entry in fs::read_dir(dump).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        if entry.file_type().map_err(unread)?.is_file() {
            flush(&entry.path())?;
        }
    }
    flush(dump)?;
    flush(backups)
}

fn remove(dir: &Path) -> io::Result<()> {
    if let Err(error) = fs::remove_file(dir.join(MANIFEST))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    use super::*;

    const WRITTEN: &str = "pre-update-0.8.0-rc.10-20261227T100000Z";

    fn dump(name: &str, whole: bool) -> Found {
        Found {
            name: DumpName::parse(name).unwrap(),
            whole,
        }
    }

    fn surplus_of(written: &str, whole: &[&str], broken: &[&str]) -> Vec<String> {
        let found: Vec<Found> = whole
            .iter()
            .chain([&written])
            .map(|name| dump(name, true))
            .chain(broken.iter().map(|name| dump(name, false)))
            .collect();
        surplus(&DumpName::parse(written).unwrap(), &found)
            .into_iter()
            .map(ToString::to_string)
            .collect()
    }

    fn directory(backups: &Path, name: &str, whole: bool) -> PathBuf {
        let dir = backups.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("keel_kv.copy"), "row").unwrap();
        if whole {
            fs::write(dir.join(MANIFEST), "{}").unwrap();
        }
        dir
    }

    #[test]
    fn only_the_exact_name_of_a_dump_is_one() {
        let at = "2026-09-21T10:15:30Z".parse().unwrap();
        let restart = super::super::prechange::dir_of(Path::new("/b"), "restart", "0.8.0-rc.9", at);
        for name in [WRITTEN, restart.file_name().unwrap().to_str().unwrap()] {
            assert_eq!(DumpName::parse(name).unwrap().to_string(), name);
        }
        for name in [
            "keel-0.8.0-20261227T100000Z.tar.zst",
            "pre-import-0.8.0-20261227T100000Z",
            "pre-update-0.8-20261227T100000Z",
            "pre-update-0.8.0-20261227T100000",
            "pre-update-0.8.0-20261327T100000Z",
            "pre-update-0.8.0- 20261227T100000Z",
            "pre-update-0.8.0-20261227T100000Z.old",
        ] {
            assert_eq!(DumpName::parse(name), None, "{name}");
        }
    }

    #[test]
    fn the_newest_dump_of_the_three_newest_versions_of_the_kind_is_kept() {
        assert_eq!(
            surplus_of(
                WRITTEN,
                &[
                    "pre-update-0.8.0-rc.10-20300101T000000Z",
                    "pre-update-0.8.0-rc.10-20261226T100000Z",
                    "pre-update-0.8.0-rc.9-20261225T110000Z",
                    "pre-update-0.8.0-rc.9-20261225T100000Z",
                    "pre-update-0.8.0-rc.8-20261224T100000Z",
                    "pre-update-0.8.0-rc.7-20261223T100000Z",
                    "pre-restart-0.7.0-20261201T100000Z",
                ],
                &[],
            ),
            [
                "pre-update-0.8.0-rc.7-20261223T100000Z",
                "pre-update-0.8.0-rc.9-20261225T100000Z",
                "pre-update-0.8.0-rc.10-20261226T100000Z",
                "pre-update-0.8.0-rc.10-20300101T000000Z",
            ]
        );
    }

    #[test]
    fn the_written_dump_of_an_older_version_takes_one_of_the_three_places() {
        assert_eq!(
            surplus_of(
                "pre-update-0.5.0-20261227T100000Z",
                &[
                    "pre-update-0.8.0-20261226T100000Z",
                    "pre-update-0.7.0-20261225T100000Z",
                    "pre-update-0.6.0-20261224T100000Z",
                ],
                &[],
            ),
            ["pre-update-0.6.0-20261224T100000Z"]
        );
    }

    #[test]
    fn a_broken_dump_takes_no_place_and_goes_only_when_it_is_older() {
        assert_eq!(
            surplus_of(
                WRITTEN,
                &["pre-update-0.8.0-rc.9-20261225T100000Z"],
                &[
                    "pre-update-0.8.0-rc.9-20261225T110000Z",
                    "pre-update-0.8.0-rc.11-20261227T110000Z",
                ],
            ),
            ["pre-update-0.8.0-rc.9-20261225T110000Z"]
        );
    }

    #[test]
    fn pruning_removes_directories_alone_and_follows_no_link() {
        let root = tempfile::tempdir().unwrap();
        let backups = root.path().join("backups");
        let written = directory(&backups, WRITTEN, true);
        let old = "pre-update-0.8.0-rc.10-20261220T100000Z";
        directory(&backups, old, true);
        let outside = directory(root.path(), "outside", true);
        let unmarked = "pre-update-0.8.0-rc.10-20261221T100000Z";
        symlink(&outside, directory(&backups, unmarked, false).join("link")).unwrap();
        symlink(
            outside.join(MANIFEST),
            backups.join(unmarked).join(MANIFEST),
        )
        .unwrap();
        let link = backups.join("pre-update-0.8.0-rc.10-20261222T100000Z");
        symlink(&outside, &link).unwrap();
        let file = backups.join("pre-update-0.8.0-rc.10-20261223T100000Z");
        fs::write(&file, "a file").unwrap();
        let foreign = directory(&backups, "mine", true);

        assert_eq!(prune(&backups, &written).unwrap(), [old, unmarked]);
        assert!(!backups.join(old).exists());
        assert!(!backups.join(unmarked).exists());
        assert!(link.is_symlink());
        for kept in [&written, &outside, &foreign] {
            assert!(kept.join(MANIFEST).is_file(), "{}", kept.display());
            assert!(kept.join("keel_kv.copy").is_file(), "{}", kept.display());
        }
        assert!(file.is_file());
        assert!(prune(&backups, &written).unwrap().is_empty());
    }

    #[test]
    fn an_unreadable_dump_is_passed_over_and_an_unsynced_one_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let chmod = |path: &Path, mode: u32| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let written = directory(root.path(), WRITTEN, true);
        let table = written.join("keel_kv.copy");
        let old = "pre-update-0.8.0-rc.10-20261220T100000Z";
        let old_dir = directory(root.path(), old, true);
        let locked = directory(root.path(), "pre-update-0.8.0-rc.10-20261219T100000Z", true);
        chmod(&locked, 0o000);

        chmod(&table, 0o000);
        let error = prune(root.path(), &written).unwrap_err();
        assert!(matches!(error, BackupError::Write { .. }), "{error}");
        assert!(old_dir.join(MANIFEST).is_file());

        chmod(&table, 0o600);
        assert_eq!(prune(root.path(), &written).unwrap(), [old]);
        chmod(&locked, 0o700);
        assert!(locked.join(MANIFEST).is_file());
    }

    #[test]
    fn pruning_after_a_dump_it_does_not_know_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let old = directory(root.path(), "pre-update-0.8.0-20261220T100000Z", true);
        let broken = directory(root.path(), "pre-update-0.8.0-20261221T100000Z", false);
        for written in [root.path().join("elsewhere"), broken] {
            let error = prune(root.path(), &written).unwrap_err();
            assert!(matches!(error, BackupError::Dump { .. }), "{error}");
        }
        let gone = root.path().join("pre-update-0.8.0-20261222T100000Z");
        assert!(prune(root.path(), &gone).unwrap().is_empty());
        assert!(old.join(MANIFEST).is_file());
    }
}
