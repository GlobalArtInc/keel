use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::Error;

const MOST_LINKS: usize = 40;
const UP: &str = "..";

pub(crate) fn real_path(base: &Path, path: &Path) -> Result<PathBuf, Error> {
    if !path.is_absolute() {
        return Err(Error::NotPlain);
    }
    let mut ahead: VecDeque<OsString> = parts(path).collect();
    let mut real: Vec<OsString> = Vec::new();
    let mut found = 0;
    let mut links = 0;
    while let Some(part) = ahead.pop_front() {
        if part == UP {
            real.pop();
            found = found.min(real.len());
            continue;
        }
        real.push(part);
        if found + 1 < real.len() {
            continue;
        }
        let here = base.join(real.iter().collect::<PathBuf>());
        let meta = match fs::symlink_metadata(&here) {
            Ok(meta) => meta,
            Err(error) if is_absent(error.kind()) => continue,
            Err(error) => return Err(Error::io(shown(&real), error)),
        };
        if !meta.is_symlink() {
            found = real.len();
            continue;
        }
        links += 1;
        if links > MOST_LINKS {
            return Err(Error::Links {
                path: path.to_owned(),
            });
        }
        let target = fs::read_link(&here).map_err(|error| Error::io(shown(&real), error))?;
        real.pop();
        if target.is_absolute() {
            real.clear();
            found = 0;
        }
        for part in parts(&target).rev() {
            ahead.push_front(part);
        }
    }
    Ok(shown(&real))
}

fn parts(path: &Path) -> impl DoubleEndedIterator<Item = OsString> {
    path.components().filter_map(|component| match component {
        Component::Normal(name) => Some(name.to_owned()),
        Component::ParentDir => Some(UP.into()),
        Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
    })
}

pub(crate) fn is_absent(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn shown(real: &[OsString]) -> PathBuf {
    Path::new("/").join(real.iter().collect::<PathBuf>())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_path_is_followed_to_its_end_and_a_missing_rest_is_kept() {
        let base = tempfile::tempdir().unwrap();
        let at = |path: &str| base.path().join(path);
        fs::create_dir_all(at("srv/app/data")).unwrap();
        fs::create_dir_all(at("etc")).unwrap();
        symlink("/etc", at("srv/absolute")).unwrap();
        symlink("app/data", at("srv/relative")).unwrap();
        symlink("/nowhere/at", at("srv/dangling")).unwrap();
        symlink("loop", at("srv/loop")).unwrap();
        for (path, real) in [
            ("/", "/"),
            ("/srv/app/data", "/srv/app/data"),
            ("/srv//app/./data/", "/srv/app/data"),
            ("/srv/absolute", "/etc"),
            ("/srv/absolute/passwd", "/etc/passwd"),
            ("/srv/relative/..", "/srv/app"),
            ("/srv/dangling/all", "/nowhere/at/all"),
            ("/srv/new/deep", "/srv/new/deep"),
            ("/srv/new/../absolute", "/etc"),
            ("/../../srv", "/srv"),
        ] {
            assert_eq!(
                real_path(base.path(), Path::new(path)).unwrap(),
                Path::new(real),
                "{path}"
            );
        }
        for path in ["/srv/loop", "srv", ""] {
            assert!(real_path(base.path(), Path::new(path)).is_err(), "{path}");
        }
    }
}
