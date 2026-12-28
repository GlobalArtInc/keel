use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;

use rustix::io::Errno;

const ROOT_UID: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Own,
    Foreign,
    Unseen,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub path: String,
    pub target: Target,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Open,
    Refused(Refused),
    Hidden,
}

pub(crate) fn way(home: &str, root: &str) -> io::Result<Way> {
    known(walk(home, root))
}

fn known(walked: io::Result<Option<Refused>>) -> io::Result<Way> {
    match walked {
        Ok(None) => Ok(Way::Open),
        Ok(Some(refused)) => Ok(Way::Refused(refused)),
        Err(error) if leads_nowhere(&error) => Ok(Way::Open),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(Way::Hidden),
        Err(error) => Err(error),
    }
}

fn leads_nowhere(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    ) || error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

fn walk(home: &str, root: &str) -> io::Result<Option<Refused>> {
    let user = fs::metadata(home)?.uid();
    let mut path = home.to_owned();
    for level in root.split('/') {
        path.push('/');
        path.push_str(level);
        let link = fs::symlink_metadata(&path)?;
        if !link.is_symlink() {
            continue;
        }
        let target = fs::metadata(&path).map(|target| target.uid());
        if let Some(target) = judge(user, link.uid(), target)? {
            return Ok(Some(Refused { path, target }));
        }
    }
    Ok(None)
}

fn judge(user: u32, link: u32, target: io::Result<u32>) -> io::Result<Option<Target>> {
    match target {
        Ok(target) if target == link => Ok(None),
        Ok(target) if target == user && target != ROOT_UID => Ok(Some(Target::Own)),
        Ok(_) => Ok(Some(Target::Foreign)),
        Err(error) if error.kind() == ErrorKind::PermissionDenied && link != user => {
            Ok(Some(Target::Unseen))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_path_is_open_through_directories_and_links_of_the_owner_of_their_target() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let long = "x".repeat(300);
        fs::create_dir_all(dir.path().join("own/public")).unwrap();
        fs::write(dir.path().join("page"), "").unwrap();
        for (target, link) in [
            ("own", "linked"),
            ("nowhere", "dangling"),
            ("loop", "loop"),
            (long.as_str(), "long"),
        ] {
            symlink(target, dir.path().join(link)).unwrap();
        }
        for root in [
            "own/public",
            "linked/public",
            "missing",
            "dangling",
            "loop",
            "long",
            "page/public",
        ] {
            assert_eq!(way(home, root).unwrap(), Way::Open, "{root}");
        }
    }

    #[test]
    fn a_link_of_another_owner_is_refused_and_named_by_what_is_known_of_its_target() {
        for (user, link, target, judged) in [
            (1001, 1001, 1001, None),
            (1001, 0, 0, None),
            (1001, 0, 1001, Some(Target::Own)),
            (1001, 1001, 1002, Some(Target::Foreign)),
            (1001, 1001, 0, Some(Target::Foreign)),
            (0, 1001, 0, Some(Target::Foreign)),
        ] {
            assert_eq!(judge(user, link, Ok(target)).unwrap(), judged);
        }
        let hidden = || Err(ErrorKind::PermissionDenied.into());
        assert_eq!(judge(1001, 0, hidden()).unwrap(), Some(Target::Unseen));
        assert!(judge(1001, 1001, hidden()).is_err());
        assert!(judge(1001, 0, Err(ErrorKind::NotFound.into())).is_err());
    }

    #[test]
    fn only_a_refusal_hides_a_path_and_any_other_failure_is_an_error() {
        let hidden = known(Err(ErrorKind::PermissionDenied.into()));
        assert_eq!(hidden.unwrap(), Way::Hidden);
        for errno in [Errno::MFILE, Errno::IO] {
            assert!(known(Err(errno.into())).is_err(), "{errno}");
        }
        assert!(known(Err(io::Error::other("the task was cancelled"))).is_err());
    }
}
