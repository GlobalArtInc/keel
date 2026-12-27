use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde::Deserialize;
use keel_sdk::serde_json;
use semver::Version;

pub const RESULT_PATH: &str = "/run/keel-update/result.json";
const MAX_BYTES: u64 = 4 * 1024;
const MAX_ERROR: usize = 500;
const UNNAMED: &str = "the root side gave no reason";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel_sdk::serde")]
pub(super) struct Outcome {
    version: Option<Version>,
    pub(super) finished_at: DateTime<Utc>,
    ok: bool,
    error: Option<String>,
}

impl Outcome {
    pub(super) fn answers(&self, version: &Version, asked_at: DateTime<Utc>) -> bool {
        self.finished_at >= asked_at
            && self
                .version
                .as_ref()
                .is_none_or(|finished| finished == version)
    }

    pub(super) fn failure(&self) -> Option<String> {
        if self.ok {
            return None;
        }
        let said: String = self
            .error
            .iter()
            .flat_map(|error| error.chars())
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_ERROR)
            .collect();
        let said = said.trim();
        Some(if said.is_empty() { UNNAMED } else { said }.to_owned())
    }
}

pub(super) async fn read(path: &Path) -> io::Result<Option<Outcome>> {
    let path: PathBuf = path.to_owned();
    tokio::task::spawn_blocking(move || read_now(&path))
        .await
        .map_err(io::Error::other)?
}

fn read_now(path: &Path) -> io::Result<Option<Outcome>> {
    let named = match fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !named.file_type().is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
        return Err(io::Error::other("it was replaced while it was opened"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(format!("it is over {MAX_BYTES} bytes")));
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    const FAILED: &str = r#"{"version":"0.2.0","requested_by":"admin","finished_at":"2026-12-25T10:00:00.5Z","ok":false,"error":"cut\nshort"}"#;

    #[test]
    fn a_link_a_fifo_a_large_and_a_broken_file_are_not_an_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("result.json");
        assert_eq!(read_now(&path).unwrap(), None);

        fs::write(&path, FAILED).unwrap();
        assert!(read_now(&path).unwrap().is_some());

        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(read_now(&link).is_err());

        let fifo = dir.path().join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(read_now(&fifo).is_err());

        let padded = format!("{FAILED}{}", " ".repeat(MAX_BYTES as usize));
        fs::write(&path, padded).unwrap();
        assert!(read_now(&path).is_err());
        fs::write(&path, &FAILED[..40]).unwrap();
        assert!(read_now(&path).is_err());
    }

    #[test]
    fn an_outcome_answers_the_request_written_before_it_for_the_same_version() {
        let outcome: Outcome = serde_json::from_str(FAILED).unwrap();
        let asked = Version::new(0, 2, 0);
        let at = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        assert!(outcome.answers(&asked, at("2026-12-25T10:00:00.5Z")));
        assert!(!outcome.answers(&asked, at("2026-12-25T10:00:00.6Z")));
        assert!(!outcome.answers(&Version::new(0, 3, 0), at("2026-12-25T10:00:00Z")));
        let unread = Outcome {
            version: None,
            ..outcome.clone()
        };
        assert!(unread.answers(&Version::new(0, 3, 0), at("2026-12-25T10:00:00Z")));

        assert_eq!(outcome.failure().as_deref(), Some("cut short"));
        let long = Outcome {
            error: Some("x".repeat(MAX_ERROR + 1)),
            ..outcome.clone()
        };
        assert_eq!(long.failure().map(|error| error.len()), Some(MAX_ERROR));
        let silent = Outcome {
            error: None,
            ..outcome.clone()
        };
        assert_eq!(silent.failure().as_deref(), Some(UNNAMED));
        let done = Outcome {
            ok: true,
            ..outcome
        };
        assert_eq!(done.failure(), None);
    }
}
