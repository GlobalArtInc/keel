use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use keel_sdk::system::BackupLeftOut;

use super::BackupError;

const TEMPORARY_SUFFIX: &str = ".partial";
pub const KEPT_SUFFIX: &str = ".restored";
const DEFAULT_MODE: u32 = 0o644;
const PRIVATE_DIR_MODE: u32 = 0o700;
pub const PRIVATE_MODE: u32 = 0o600;
const READ_BY_GROUP: u32 = 0o040;
const READ_BY_OTHERS: u32 = 0o004;
pub const ROOT: u32 = 0;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub written: Vec<String>,
    pub kept: Vec<String>,
}

pub fn plain_dir(path: &Path) -> Result<(), BackupError> {
    fs::create_dir_all(path).map_err(|source| BackupError::Create {
        path: path.to_owned(),
        source,
    })
}

pub fn private_dir(path: &Path) -> Result<(), BackupError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        plain_dir(parent)?;
    }
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIR_MODE)
        .create(path)
        .map_err(|source| BackupError::Create {
            path: path.to_owned(),
            source,
        })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub copied: Vec<String>,
    pub left_out: Vec<BackupLeftOut>,
}

pub struct RootFiles<'a> {
    pub owner: u32,
    pub is_read_by_owner: bool,
    pub known: &'a [(String, String)],
    pub needed: &'a Path,
}

impl RootFiles<'_> {
    fn known(&self, file: &Path) -> Option<BackupLeftOut> {
        self.known
            .iter()
            .find(|(known, _)| Path::new(known) == file)
            .map(|(known, without)| BackupLeftOut {
                file: known.clone(),
                without: Some(without.clone()),
            })
    }

    fn is_shut(&self, path: &Path, meta: &Metadata) -> bool {
        path != self.needed
            && meta.uid() == self.owner
            && is_for_owner_alone(meta.mode(), meta.gid())
    }
}

fn is_for_owner_alone(mode: u32, group: u32) -> bool {
    mode & READ_BY_OTHERS == 0 && (mode & READ_BY_GROUP == 0 || group == ROOT)
}

pub fn snapshot(from: &Path, into: &Path, skip: &[PathBuf]) -> Result<Vec<String>, BackupError> {
    Ok(taken(from, into, skip, None)?.copied)
}

pub fn snapshot_without(
    from: &Path,
    into: &Path,
    skip: &[PathBuf],
    root_files: &RootFiles<'_>,
) -> Result<Snapshot, BackupError> {
    taken(from, into, skip, Some(root_files))
}

fn taken(
    from: &Path,
    into: &Path,
    skip: &[PathBuf],
    root_files: Option<&RootFiles<'_>>,
) -> Result<Snapshot, BackupError> {
    let mut found = Snapshot::default();
    if !from.is_dir() {
        return Ok(found);
    }
    let skipped: Vec<PathBuf> = skip
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect();
    walk(from, into, Path::new(""), &skipped, root_files, &mut found)?;
    found.copied.sort();
    found.left_out.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(found)
}

fn walk(
    dir: &Path,
    into: &Path,
    relative: &Path,
    skipped: &[PathBuf],
    root_files: Option<&RootFiles<'_>>,
    found: &mut Snapshot,
) -> Result<(), BackupError> {
    let unread = |path: &Path| {
        let path = path.to_owned();
        move |source| BackupError::Read { path, source }
    };
    for entry in fs::read_dir(dir).map_err(unread(dir))? {
        let entry = entry.map_err(unread(dir))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(unread(&path))?;
        let child = relative.join(entry.file_name());
        if let Some(known) = root_files.and_then(|files| files.known(&child)) {
            found.left_out.push(known);
            continue;
        }
        if !(kind.is_dir() || kind.is_file()) || is_skipped(&path, skipped) {
            continue;
        }
        let opened = if kind.is_dir() {
            fs::read_dir(&path).map(drop)
        } else {
            File::open(&path).map(drop)
        };
        let is_for_root = |files: &RootFiles<'_>| -> Result<bool, BackupError> {
            let is_asked = match &opened {
                Ok(()) => files.is_read_by_owner,
                Err(error) => error.kind() == ErrorKind::PermissionDenied,
            };
            let meta = entry.metadata().map_err(unread(&path))?;
            Ok(is_asked && files.is_shut(&path, &meta))
        };
        if root_files.map_or(Ok(false), is_for_root)? {
            found.left_out.push(BackupLeftOut {
                file: child.display().to_string(),
                without: None,
            });
            continue;
        }
        opened.map_err(unread(&path))?;
        if kind.is_dir() {
            walk(&path, into, &child, skipped, root_files, found)?;
            continue;
        }
        let target = into.join(&child);
        if let Some(parent) = target.parent() {
            plain_dir(parent)?;
        }
        fs::copy(&path, &target).map_err(unread(&path))?;
        found.copied.push(child.display().to_string());
    }
    Ok(())
}

fn is_skipped(path: &Path, skipped: &[PathBuf]) -> bool {
    path.canonicalize()
        .is_ok_and(|canonical| skipped.iter().any(|skip| canonical.starts_with(skip)))
}

pub fn restore(
    from: &Path,
    into: &Path,
    keep: &[PathBuf],
    except: &[&str],
) -> Result<Restored, BackupError> {
    let mut restored = Restored::default();
    if !from.is_dir() {
        return Ok(restored);
    }
    let kept: Vec<PathBuf> = keep
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .collect();
    let mut files = Vec::new();
    collect(from, Path::new(""), &mut files)?;
    files.sort();
    for relative in files {
        if except.iter().any(|name| Path::new(name) == relative) {
            continue;
        }
        let source = from.join(&relative);
        let target = into.join(&relative);
        let mode = fs::metadata(&source)
            .map(|meta| meta.permissions().mode() & 0o777)
            .unwrap_or(DEFAULT_MODE);
        let content = fs::read(&source).map_err(|source_error| BackupError::Read {
            path: source.clone(),
            source: source_error,
        })?;
        let name = relative.display().to_string();
        if kept.iter().any(|kept| {
            target
                .canonicalize()
                .is_ok_and(|canonical| canonical == *kept)
        }) {
            let mut beside = target.as_os_str().to_owned();
            beside.push(KEPT_SUFFIX);
            write_whole(Path::new(&beside), &content, mode)?;
            restored.kept.push(name);
        } else {
            write_whole(&target, &content, mode)?;
            restored.written.push(name);
        }
    }
    Ok(restored)
}

fn collect(dir: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<(), BackupError> {
    let entries = fs::read_dir(dir).map_err(|source| BackupError::Read {
        path: dir.to_owned(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| BackupError::Read {
            path: dir.to_owned(),
            source,
        })?;
        let kind = entry.file_type().map_err(|source| BackupError::Read {
            path: entry.path(),
            source,
        })?;
        let child = relative.join(entry.file_name());
        if kind.is_dir() {
            collect(&entry.path(), &child, files)?;
        } else if kind.is_file() {
            files.push(child);
        }
    }
    Ok(())
}

pub fn write_whole(path: &Path, content: &[u8], mode: u32) -> Result<(), BackupError> {
    let failed = |source| BackupError::Write {
        path: path.to_owned(),
        source,
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| BackupError::Create {
            path: parent.to_owned(),
            source,
        })?;
    }
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        fs::remove_file(path).map_err(failed)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(TEMPORARY_SUFFIX);
    let temporary = PathBuf::from(temporary);
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)
        .map_err(failed)?;
    let written = file
        .write_all(content)
        .and_then(|()| file.set_permissions(fs::Permissions::from_mode(mode)))
        .and_then(|()| file.sync_all());
    if let Err(source) = written {
        let _ = fs::remove_file(&temporary);
        return Err(failed(source));
    }
    fs::rename(&temporary, path).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_directory_is_private_and_the_ones_above_it_are_as_usual() {
        let dir = tempfile::tempdir().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let usual = dir.path().join("usual");
        fs::create_dir(&usual).unwrap();
        let place = dir.path().join("srv").join("copies");
        private_dir(&place.join(".staging-a")).unwrap();
        private_dir(&place.join(".staging-a")).unwrap();
        assert_eq!(mode(&place.join(".staging-a")), PRIVATE_DIR_MODE);
        for above in [place.as_path(), &dir.path().join("srv")] {
            assert_eq!(mode(above), mode(&usual), "{}", above.display());
        }
    }

    #[test]
    fn a_snapshot_copies_regular_files_and_skips_links_and_the_named_trees() {
        let dir = tempfile::tempdir().unwrap();
        let etc = dir.path().join("etc");
        fs::create_dir_all(etc.join("templates").join("bind")).unwrap();
        fs::create_dir_all(etc.join("lib").join("backups")).unwrap();
        fs::write(etc.join("config.yaml"), "listen: x\n").unwrap();
        fs::write(etc.join("templates/bind/zone.j2"), "zone").unwrap();
        fs::write(etc.join("lib/backups/old.tar.zst"), "big").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", etc.join("link")).unwrap();
        let into = dir.path().join("staging");
        let copied = snapshot(&etc, &into, &[etc.join("lib")]).unwrap();
        assert_eq!(copied, ["config.yaml", "templates/bind/zone.j2"]);
        assert_eq!(
            fs::read_to_string(into.join("templates/bind/zone.j2")).unwrap(),
            "zone"
        );
        assert!(!into.join("link").exists());
        assert!(!into.join("lib").exists());
        assert!(
            snapshot(&dir.path().join("missing"), &into, &[])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn what_its_owner_alone_may_read_is_left_out_and_named_and_other_failures_stay() {
        let dir = tempfile::tempdir().unwrap();
        let etc = dir.path().join("etc");
        let into = dir.path().join("staging");
        let owner = fs::metadata(dir.path()).unwrap().uid();
        let shut = |name: &str, mode: u32| {
            fs::set_permissions(etc.join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        fs::create_dir_all(etc.join("private")).unwrap();
        for name in ["agent.yaml", "config.yaml", "mail.key", "node.yaml"] {
            fs::write(etc.join(name), name).unwrap();
        }
        shut("node.yaml", 0o200);
        shut("private", 0o300);
        let known = [("mail.key".to_owned(), "its values are made anew".to_owned())];
        let needed = etc.join("config.yaml");
        let of = |owner| RootFiles {
            owner,
            is_read_by_owner: false,
            known: &known,
            needed: &needed,
        };

        let found = snapshot_without(&etc, &into, &[], &of(owner)).unwrap();
        assert_eq!(found.copied, ["agent.yaml", "config.yaml"]);
        let left_out: Vec<_> = found
            .left_out
            .iter()
            .map(|left| (left.file.as_str(), left.without.as_deref()))
            .collect();
        assert_eq!(
            left_out,
            [
                ("mail.key", Some("its values are made anew")),
                ("node.yaml", None),
                ("private", None)
            ]
        );
        assert!(!into.join("mail.key").exists());

        let is_denied = |outcome: Result<Snapshot, BackupError>, name: &str| {
            matches!(outcome, Err(BackupError::Read { path, source })
                if path == etc.join(name) && source.kind() == ErrorKind::PermissionDenied)
        };
        shut("private", 0o700);
        let another = snapshot_without(&etc, &into, &[], &of(owner + 1));
        assert!(is_denied(another, "node.yaml"));
        let strict = snapshot(&etc, &into, &[]).map(|_| Snapshot::default());
        assert!(is_denied(strict, "node.yaml"));
        shut("node.yaml", 0o204);
        assert!(is_denied(
            snapshot_without(&etc, &into, &[], &of(owner)),
            "node.yaml"
        ));
        shut("node.yaml", 0o600);
        shut("config.yaml", 0o600);
        for (is_read_by_owner, left_out) in [(false, 1), (true, 3)] {
            let into = dir.path().join(format!("staging-{left_out}"));
            let files = RootFiles {
                is_read_by_owner,
                ..of(owner)
            };
            let found = snapshot_without(&etc, &into, &[], &files).unwrap();
            assert_eq!(found.left_out.len(), left_out, "{:?}", found.left_out);
            assert!(found.copied.contains(&"config.yaml".to_owned()));
        }
        shut("config.yaml", 0o200);
        assert!(is_denied(
            snapshot_without(&etc, &into, &[], &of(owner)),
            "config.yaml"
        ));
    }

    #[test]
    fn a_file_a_group_may_read_is_for_its_owner_alone_when_the_group_is_of_root() {
        for (mode, group, is_alone) in [
            (0o100_600, 999, true),
            (0o100_640, ROOT, true),
            (0o100_640, 999, false),
            (0o100_604, ROOT, false),
        ] {
            assert_eq!(
                is_for_owner_alone(mode, group),
                is_alone,
                "{mode:o} {group}"
            );
        }
    }

    #[test]
    fn a_restore_writes_files_with_their_modes_replaces_links_and_keeps_the_named_file_beside() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        fs::create_dir_all(staged.join("tls")).unwrap();
        fs::write(staged.join("config.yaml"), "from: archive\n").unwrap();
        fs::write(staged.join("tls/key.pem"), "KEY").unwrap();
        fs::set_permissions(
            staged.join("tls/key.pem"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(staged.join("agent.yaml"), "agent").unwrap();
        let target = dir.path().join("etc");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("config.yaml"), "from: host\n").unwrap();
        fs::write(dir.path().join("elsewhere"), "old").unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), target.join("agent.yaml"))
            .unwrap();
        fs::write(staged.join("secret.key.sealed"), "sealed").unwrap();
        let restored = restore(
            &staged,
            &target,
            &[target.join("config.yaml")],
            &["secret.key.sealed"],
        )
        .unwrap();
        assert_eq!(restored.written, ["agent.yaml", "tls/key.pem"]);
        assert!(!target.join("secret.key.sealed").exists());
        assert_eq!(restored.kept, ["config.yaml"]);
        assert_eq!(
            fs::read_to_string(target.join("config.yaml")).unwrap(),
            "from: host\n"
        );
        assert_eq!(
            fs::read_to_string(target.join("config.yaml.restored")).unwrap(),
            "from: archive\n"
        );
        assert!(
            !fs::symlink_metadata(target.join("agent.yaml"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(target.join("agent.yaml")).unwrap(),
            "agent"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("elsewhere")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::metadata(target.join("tls/key.pem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            restore(&dir.path().join("missing"), &target, &[], &[]).unwrap(),
            Restored::default()
        );
    }
}
