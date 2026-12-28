use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use keel_sdk::chrono::{DateTime, Utc};
use nix::unistd::geteuid;
use serde::Serialize;

use super::request::Request;
use super::update::{UpdateError, io_error, write_replacing};
use crate::error::describe;

const DIRECTORY_MODE: u32 = 0o755;
const FILE_MODE: u32 = 0o644;
const WRITABLE_BY_OTHERS: u32 = 0o022;
const MAX_ERROR: usize = 500;

#[derive(Debug, Serialize)]
struct Outcome<'a> {
    version: Option<String>,
    requested_by: Option<&'a str>,
    finished_at: DateTime<Utc>,
    ok: bool,
    error: Option<String>,
}

pub(crate) struct Report {
    path: PathBuf,
}

impl Report {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn succeeded(&self, request: &Request) {
        self.tell(Some(request), None);
    }

    pub(crate) fn failed(&self, request: Option<&Request>, error: &dyn std::error::Error) {
        self.tell(request, Some(one_line(&describe(error))));
    }

    fn tell(&self, request: Option<&Request>, error: Option<String>) {
        let outcome = Outcome {
            version: request.map(|request| request.version.to_string()),
            requested_by: request.map(|request| request.requested_by.as_str()),
            finished_at: Utc::now(),
            ok: error.is_none(),
            error,
        };
        if let Err(error) = self.write(&outcome) {
            eprintln!(
                "warning: the outcome of the update is not recorded: {}",
                describe(&error)
            );
        }
    }

    fn write(&self, outcome: &Outcome<'_>) -> Result<(), UpdateError> {
        let mut content = serde_json::to_vec(outcome)
            .map_err(io::Error::from)
            .map_err(io_error("encode", &self.path))?;
        content.push(b'\n');
        let dir = self.path.parent().unwrap_or(Path::new("."));
        own_directory(dir).map_err(io_error("prepare the directory", dir))?;
        write_replacing(&self.path, &content, FILE_MODE)
    }
}

fn own_directory(dir: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(DIRECTORY_MODE).create(dir) {
        Ok(()) => return fs::set_permissions(dir, Permissions::from_mode(DIRECTORY_MODE)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let found = fs::symlink_metadata(dir)?;
    if !found.is_dir() {
        return Err(io::Error::other("it is not a directory"));
    }
    if found.uid() != geteuid().as_raw() || found.mode() & WRITABLE_BY_OTHERS != 0 {
        return Err(io::Error::other(
            "it belongs to another account or others may write into it",
        ));
    }
    Ok(())
}

pub(super) fn one_line(text: &str) -> String {
    clipped(text, MAX_ERROR)
}

pub(super) fn clipped(text: &str, limit: usize) -> String {
    let plain: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ").chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_failure_is_one_bounded_line_in_a_file_everyone_may_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keel-update/result.json");
        let report = Report::new(path.clone());
        let long = format!("cut\n  caused by: \u{1b}[31m{}", "x".repeat(MAX_ERROR));
        report.failed(None, &io::Error::other(long));
        let told = read(&path);
        assert_eq!(told["version"], serde_json::Value::Null);
        assert_eq!(told["requested_by"], serde_json::Value::Null);
        assert_eq!(told["ok"], serde_json::json!(false));
        let error = told["error"].as_str().unwrap();
        assert!(error.starts_with("cut caused by: [31mxxx"), "{error}");
        assert_eq!(error.chars().count(), MAX_ERROR);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), FILE_MODE);
        assert_eq!(mode(path.parent().unwrap()), DIRECTORY_MODE);
    }

    #[test]
    fn a_directory_that_is_a_link_or_open_to_others_is_not_written_into() {
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, Permissions::from_mode(0o777)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        for refused in [&open, &link] {
            let path = refused.join("result.json");
            Report::new(path.clone()).failed(None, &io::Error::other("cut"));
            assert!(fs::symlink_metadata(&path).is_err());
        }
    }
}
