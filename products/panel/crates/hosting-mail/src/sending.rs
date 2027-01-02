use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keel::prelude::*;
use keel::setup::{Fault, Setup};
use rustix::fs::{Mode, OFlags, open};

use crate::keys::NAME_MAX;

pub(crate) const PER_HOUR: u32 = 200;
pub(crate) const PER_HOUR_MAX: u32 = 100_000;
pub(crate) const LIMITED: &str = "/var/lib/keel-mail-filter/limited";
pub(crate) const LMTP: &str = "/var/spool/postfix/private/dovecot-lmtp";
const POSTQUEUE: &str = "postqueue";
const LIMITED_MAX: u64 = 1024 * 1024;
const TOLD_MAX: usize = 1_000;
const LOCAL_MAX: usize = 64;
const HOUR: u64 = 60 * 60;
const AHEAD: u64 = 5 * 60;
const FOR_THE_QUEUE: Duration = Duration::from_secs(20);
const COMES_BACK_IN: Duration = Duration::from_secs(10);
const LOOKS_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Limited {
    pub(crate) mailbox: String,
    pub(crate) at: u64,
}

pub(crate) fn limited(path: &Path) -> Vec<Limited> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    match read(path) {
        Ok(said) => told(&said, now.map_or(0, |now| now.as_secs())),
        Err(error) => {
            tracing::warn!(path = %path.display(), error = %error, "what the mail filter says about the limits is not read");
            Vec::new()
        }
    }
}

fn read(path: &Path) -> io::Result<String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match open(path, flags, Mode::empty()).map_err(io::Error::from) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        file => File::from(file?),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a plain file"));
    }
    let mut said = String::new();
    file.take(LIMITED_MAX).read_to_string(&mut said)?;
    Ok(said)
}

fn told(said: &str, now: u64) -> Vec<Limited> {
    let mut told: Vec<Limited> = said
        .lines()
        .filter_map(|line| {
            let (at, mailbox) = line.split_once(' ')?;
            let at: u64 = at.parse().ok()?;
            let is_fresh = at <= now + AHEAD && now <= at.saturating_add(HOUR);
            (is_fresh && is_address(mailbox)).then(|| Limited {
                mailbox: mailbox.to_owned(),
                at,
            })
        })
        .take(TOLD_MAX)
        .collect();
    told.sort();
    told.dedup_by(|next, kept| next.mailbox == kept.mailbox);
    told
}

fn is_address(text: &str) -> bool {
    let is_plain = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
    };
    text.split_once('@').is_some_and(|(local, domain)| {
        (1..=LOCAL_MAX).contains(&local.len())
            && (1..=NAME_MAX).contains(&domain.len())
            && local.bytes().chain(domain.bytes()).all(is_plain)
    })
}

pub(crate) fn try_the_queue_again(
    setup: &Setup<'_>,
    is_back: impl Fn() -> bool,
) -> Result<bool, Fault> {
    let until = Instant::now() + COMES_BACK_IN;
    while !is_back() {
        if Instant::now() >= until {
            return Ok(false);
        }
        sleep(LOOKS_EVERY);
    }
    setup.done(POSTQUEUE, &["-f"], FOR_THE_QUEUE).map(|()| true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn what_the_filter_says_is_taken_line_by_line_and_only_while_it_is_fresh() {
        let now = 1_800_000_000;
        let hour = now - HOUR;
        let said = format!(
            "{now} box@alpha.test\n{hour} desk@alpha.test\n{} old@alpha.test\n{} ahead@alpha.test\n-1 a@b\n{now} a b@alpha.test\n{now} ../etc\n{now} A@alpha.test\n{now} @alpha.test\n{now}\n{} box@alpha.test",
            hour - 1,
            now + AHEAD + 1,
            now - 5,
        );
        let limited = |mailbox: &str, at| Limited {
            mailbox: mailbox.to_owned(),
            at,
        };
        assert_eq!(
            told(&said, now),
            [
                limited("box@alpha.test", now - 5),
                limited("desk@alpha.test", hour)
            ]
        );
        let many: String = (0..2 * TOLD_MAX)
            .map(|at| format!("{now} b{at}@alpha.test\n"))
            .collect();
        assert_eq!(told(&many, now).len(), TOLD_MAX);
    }

    #[test]
    fn only_a_plain_file_is_read_and_a_link_is_never_followed() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("limited");
        assert_eq!(read(&path).unwrap(), "");
        fs::write(folder.path().join("other"), "1 a@b").unwrap();
        symlink("other", &path).unwrap();
        assert!(read(&path).is_err());
        assert!(limited(&path).is_empty());
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(read(&path).is_err());
    }
}
