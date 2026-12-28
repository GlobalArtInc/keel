use std::collections::BTreeSet;
use std::fs;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use keel::sdk::tokio;
use keel::sdk::tokio::sync::oneshot;
use keel::sdk::tokio::time::timeout;
use keel::types::way::{Looker, Way};

const LOOK_MAX: Duration = Duration::from_secs(2);
const LOOKS_MAX: usize = 16;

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

    pub(crate) async fn ask<F>(&self, site: &str, question: F) -> io::Result<F::Output>
    where
        F: Future<Output: Send> + Send + 'static,
    {
        self.answer(site, LOOK_MAX, question).await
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

    async fn answer<F>(&self, site: &str, longest: Duration, question: F) -> io::Result<F::Output>
    where
        F: Future<Output: Send> + Send + 'static,
    {
        let going = self.begin(site)?;
        let answer = tokio::spawn(async move {
            let answer = question.await;
            drop(going);
            answer
        });
        match timeout(longest, answer).await {
            Ok(answer) => answer.map_err(io::Error::other),
            Err(_) => Err(ErrorKind::TimedOut.into()),
        }
    }
}

fn way(home: &str, root: &str) -> io::Result<Way> {
    let link = |path: &str| {
        let meta = fs::symlink_metadata(path)?;
        Ok(meta.is_symlink().then(|| meta.uid()))
    };
    let target = |path: &str| Ok(fs::metadata(path)?.uid());
    Way::find(Looker::Panel, home, root, link, target)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::sync::mpsc;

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

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn an_answer_that_is_late_keeps_the_place_of_its_site_until_it_comes() {
        let looks = Looks::default();
        let (release, hold) = oneshot::channel::<()>();
        let late = looks.answer("a", Duration::from_millis(20), hold).await;
        assert_eq!(late.unwrap_err().kind(), ErrorKind::TimedOut);
        let again = looks.ask("a", async {}).await;
        assert_eq!(again.unwrap_err().kind(), ErrorKind::WouldBlock);
        release.send(()).unwrap();
        let ended = async {
            while looks.ask("a", async {}).await.is_err() {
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
}
