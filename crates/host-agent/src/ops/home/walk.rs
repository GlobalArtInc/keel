use std::ffi::{CString, OsStr, OsString};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{self as at, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

const LINKS: usize = 40;
const DEPTH: usize = 2048;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stray {
    Outside,
    Failed(Errno),
}

impl From<Errno> for Stray {
    fn from(errno: Errno) -> Self {
        Self::Failed(errno)
    }
}

enum Step {
    Top,
    Up,
    Into(OsString),
}

pub(super) struct Walk<'a> {
    pub(super) home: &'a Path,
    pub(super) named: &'a Path,
}

impl Walk<'_> {
    pub(super) fn to(&self, path: &Path) -> Result<PathBuf, Stray> {
        let levels: Vec<&OsStr> = self.home.iter().skip(1).collect();
        let home = at::open(self.home, directory(), Mode::empty())?;
        let mut inside: Vec<(OsString, OwnedFd)> = Vec::new();
        let mut above = 0;
        let mut links = 0;
        let mut last = None;
        let mut left = Vec::new();
        plan(&mut left, path);
        while let Some(step) = left.pop() {
            match step {
                Step::Top => {
                    inside.clear();
                    above = levels.len();
                }
                Step::Up => {
                    if inside.pop().is_none() {
                        above = levels.len().min(above + 1);
                    }
                }
                Step::Into(name) if above > 0 => {
                    if levels[levels.len() - above] != name {
                        return Err(Stray::Outside);
                    }
                    above -= 1;
                }
                Step::Into(name) => {
                    let dir = inside.last().map_or(&home, |(_, dir)| dir);
                    let stat = at::statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW)?;
                    match FileType::from_raw_mode(stat.st_mode) {
                        FileType::Symlink if links == LINKS => return Err(Errno::LOOP.into()),
                        FileType::Symlink => {
                            links += 1;
                            let target = at::readlinkat(dir, &name, Vec::new())?;
                            plan(&mut left, &self.at_home(&target));
                        }
                        _ if left.is_empty() => last = Some(name),
                        FileType::Directory if inside.len() == DEPTH => {
                            return Err(Errno::NAMETOOLONG.into());
                        }
                        FileType::Directory => {
                            let entered = at::openat(dir, &name, directory(), Mode::empty())?;
                            inside.push((name, entered));
                        }
                        _ => return Err(Errno::NOTDIR.into()),
                    }
                }
            }
        }
        if above > 0 {
            return Err(Stray::Outside);
        }
        let names = inside.into_iter().map(|(name, _)| name).chain(last);
        Ok(names.fold(self.home.to_owned(), |path, name| path.join(name)))
    }

    fn at_home(&self, target: &CString) -> PathBuf {
        let target = Path::new(OsStr::from_bytes(target.as_bytes()));
        match target.strip_prefix(self.named) {
            Ok(rest) => self.home.join(rest),
            Err(_) => target.to_owned(),
        }
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn plan(left: &mut Vec<Step>, path: &Path) {
    left.extend(
        path.components()
            .rev()
            .filter_map(|component| match component {
                Component::RootDir => Some(Step::Top),
                Component::ParentDir => Some(Step::Up),
                Component::Normal(name) => Some(Step::Into(name.to_owned())),
                Component::CurDir | Component::Prefix(_) => None,
            }),
    );
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_link_is_followed_inside_the_home_and_refused_at_the_first_step_out_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("homes/alice");
        fs::create_dir_all(home.join("site/public")).unwrap();
        fs::create_dir_all(root.join("homes/bob")).unwrap();
        fs::write(root.join("homes/bob/secret"), "theirs").unwrap();
        fs::write(home.join("site/page"), "ours").unwrap();
        symlink(root.join("homes"), root.join("named")).unwrap();
        let named = root.join("named/alice");
        let walk = Walk {
            home: &home,
            named: &named,
        };
        let links = home.join("links");
        fs::create_dir(&links).unwrap();
        let through = |target: &Path, rest: &str| {
            let link = links.join("link");
            symlink(target, &link).unwrap();
            let found = walk.to(&Path::new("links/link").join(rest));
            fs::remove_file(&link).unwrap();
            found
        };

        for target in [
            Path::new("../site"),
            Path::new("../../alice/./site"),
            Path::new("../site/public/.."),
            &home.join("site"),
            &named.join("site"),
        ] {
            let found = through(target, "page");
            assert_eq!(found, Ok(home.join("site/page")), "{}", target.display());
        }
        for (target, rest) in [
            (root.join("homes/bob"), "secret"),
            (root.join("homes/bob"), "missing"),
            (root.join("homes/bob/secret"), ""),
            (root.join("homes/missing"), ""),
            (root.join("homes/bob/../alice/site"), ""),
            (root.join("homes/missing/../alice/site"), ""),
            (root.join("homes"), ""),
            (PathBuf::from("../../bob"), "secret"),
            (PathBuf::from("../../missing"), "secret"),
            (PathBuf::from("../.."), ""),
            (PathBuf::from("/"), ""),
        ] {
            let found = through(&target, rest);
            assert_eq!(found, Err(Stray::Outside), "{} {rest}", target.display());
        }
        for (target, rest, errno) in [
            ("../site/missing", "", Errno::NOENT),
            ("../site/missing/../../../bob", "", Errno::NOENT),
            ("../site/page", "deeper", Errno::NOTDIR),
            ("link", "", Errno::LOOP),
        ] {
            let found = through(Path::new(target), rest);
            assert_eq!(found, Err(Stray::Failed(errno)), "{target} {rest}");
        }
        assert_eq!(walk.to(Path::new("")), Ok(home.clone()));
        assert_eq!(walk.to(Path::new("site")), Ok(home.join("site")));
    }
}
