use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use keel_sdk::Result;

use crate::error::{self, DUMP_PROGRAM};

const DIRECTORY: &str = "/usr/lib/postgresql";
const PROGRAM: &str = "pg_dump";
const PACKAGE: &str = "postgresql-client";
const ROOT: u32 = 0;
const WRITABLE_BY_OTHERS: u32 = 0o022;

#[derive(Clone)]
pub(super) struct Programs {
    pub(super) directory: PathBuf,
    pub(super) owner: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Program {
    pub(super) major: u32,
    pub(super) path: PathBuf,
}

impl Default for Programs {
    fn default() -> Self {
        Self {
            directory: PathBuf::from(DIRECTORY),
            owner: ROOT,
        }
    }
}

impl Programs {
    pub(super) fn newest(&self) -> Result<Program> {
        let mut majors = self
            .majors()
            .map_err(|source| missing(format!("{}: {source}", self.directory.display())))?;
        majors.sort_unstable_by(|one, other| other.cmp(one));
        let mut refused = None;
        for major in majors {
            let version = self.directory.join(major.to_string());
            let programs = version.join("bin");
            let path = programs.join(PROGRAM);
            match self.is_guarded(&[&self.directory, &version, &programs, &path]) {
                Ok(true) => return Ok(Program { major, path }),
                Ok(false) => {
                    tracing::warn!(program = %path.display(), "a pg_dump that others may replace is not run");
                    refused = refused.or(Some(path));
                }
                Err(source) if source.kind() == io::ErrorKind::NotFound => (),
                Err(source) => return Err(missing(format!("{}: {source}", path.display()))),
            }
        }
        Err(missing(match refused {
            Some(path) => format!(
                "{} or a directory above it does not belong to root or may be written by others",
                path.display()
            ),
            None => format!("install the package {PACKAGE}"),
        }))
    }

    fn majors(&self) -> io::Result<Vec<u32>> {
        let entries = match fs::read_dir(&self.directory) {
            Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut majors = Vec::new();
        for entry in entries {
            majors.extend(
                entry?
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<u32>().ok()),
            );
        }
        Ok(majors)
    }

    fn is_guarded(&self, parts: &[&Path]) -> io::Result<bool> {
        for part in parts {
            let found = fs::metadata(part)?;
            if found.uid() != self.owner || found.mode() & WRITABLE_BY_OTHERS != 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn missing(detail: String) -> keel_sdk::KeelError {
    error::failure(DUMP_PROGRAM, detail)
}
