use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use keel::sdk::tokio::sync::oneshot;
use keel::sdk::tokio::time::timeout;
use rustix::io::Errno;

const ROOT_UID: u32 = 0;
const LOOK_MAX: Duration = Duration::from_secs(2);
const LOOKS_MAX: usize = 16;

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

#[derive(Clone, Default)]
pub(crate) struct Looks(Arc<Mutex<BTreeSet<String>>>);

struct Look {
    looks: Looks,
    site: String,
}

impl Drop for Look {
    fn drop(&mut self) {
        self.looks.going().remove(&self.site);
    }
}

impl Looks {
    pub(crate) async fn way(&self, site: &str, home: String, root: String) -> io::Result<Way> {
        self.run(site, LOOK_MAX, move || way(&home, &root)).await
    }

    fn going(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self, site: &str) -> io::Result<Look> {
        let mut going = self.going();
        if going.len() >= LOOKS_MAX || !going.insert(site.to_owned()) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "an earlier look has not ended yet",
            ));
        }
        Ok(Look {
            looks: self.clone(),
            site: site.to_owned(),
        })
    }

    async fn run<F>(&self, site: &str, longest: Duration, look: F) -> io::Result<Way>
    where
        F: FnOnce() -> io::Result<Way> + Send + 'static,
    {
        let going = self.begin(site)?;
        let (tell, told) = oneshot::channel();
        thread::Builder::new()
            .name("site-links".to_owned())
            .spawn(move || {
                let found = look();
                drop(going);
                let _ = tell.send(found);
            })?;
        match timeout(longest, told).await {
            Ok(Ok(found)) => found,
            Ok(Err(_)) => Err(io::Error::other("the look ended without an answer")),
            Err(_) => Err(ErrorKind::TimedOut.into()),
        }
    }
}

fn way(home: &str, root: &str) -> io::Result<Way> {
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
    use std::sync::mpsc;

    use keel::sdk::tokio;

    use super::*;

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_look_that_hangs_is_waited_for_once_and_not_begun_again_before_it_ends() {
        let looks = Looks::default();
        let (release, hold) = mpsc::channel::<()>();
        let hangs = move || {
            let _ = hold.recv();
            Ok(Way::Open)
        };
        let hung = looks.run("a", Duration::from_millis(20), hangs).await;
        assert_eq!(hung.unwrap_err().kind(), ErrorKind::TimedOut);
        let again = looks.run("a", LOOK_MAX, || panic!("a second look")).await;
        assert_eq!(again.unwrap_err().kind(), ErrorKind::WouldBlock);
        let other = looks.run("b", LOOK_MAX, || Ok(Way::Hidden)).await;
        assert_eq!(other.unwrap(), Way::Hidden);
        drop(release);
        let ended = async {
            while looks.begin("a").is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(10), ended).await.unwrap();
    }

    #[test]
    fn only_so_many_looks_go_on_at_once() {
        let looks = Looks::default();
        let mut going: Vec<Look> = (0..LOOKS_MAX)
            .map(|site| looks.begin(&site.to_string()).unwrap())
            .collect();
        assert!(looks.begin("more").is_err());
        going.pop();
        assert!(looks.begin("more").is_ok());
    }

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
