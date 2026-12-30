use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{self as at, Dir, Mode, OFlags};
use rustix::io::Errno;

use crate::folder::{opened, whole};
use crate::store::is_name;

const SPOOL: &str = "var/spool/cron/crontabs";
const FILE_MAX: u64 = 1024 * 1024;

pub(crate) struct Crontabs {
    folder: Option<File>,
    path: PathBuf,
}

impl Crontabs {
    pub(crate) fn open(base: &Path) -> Result<Self, String> {
        let path = base.join(SPOOL);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match at::open(&path, flags, Mode::empty()) {
            Ok(folder) => Ok(Self {
                folder: Some(folder.into()),
                path,
            }),
            Err(Errno::NOENT) => Ok(Self { folder: None, path }),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    pub(crate) fn names(&self) -> Result<BTreeSet<String>, String> {
        let unread = |error: Errno| format!("{}: {error}", self.path.display());
        let Some(folder) = &self.folder else {
            return Ok(BTreeSet::new());
        };
        let mut names = BTreeSet::new();
        for entry in Dir::read_from(folder).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name().to_str().ok();
            names.extend(name.filter(|name| is_name(name)).map(str::to_owned));
        }
        Ok(names)
    }

    pub(crate) fn lines(&self, name: &str) -> Result<usize, String> {
        let Some(folder) = &self.folder else {
            return Ok(0);
        };
        let read = opened(folder, name).and_then(|file| match file {
            Some(file) if file.metadata()?.is_file() => whole(file, FILE_MAX),
            Some(_) => Err(io::Error::other("it is not a plain file")),
            None => Ok(Vec::new()),
        });
        let bytes = read.map_err(|error| format!("{}: {error}", self.path.join(name).display()))?;
        Ok(bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| runs(line))
            .count())
    }
}

fn runs(line: &[u8]) -> bool {
    let line = line.trim_ascii();
    let is_setting = || {
        let name = line
            .split(|byte| *byte == b'=')
            .next()
            .unwrap_or(line)
            .trim_ascii();
        let is_quoted = name.starts_with(b"\"") || name.starts_with(b"'");
        name.len() < line.len() && (is_quoted || !name.iter().any(u8::is_ascii_whitespace))
    };
    !line.is_empty() && !line.starts_with(b"#") && !is_setting()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_a_crontab_counts_when_cron_would_run_it() {
        for (line, counts) in [
            ("* * * * * php a.php", true),
            (" 5 4 * * * A=b php a.php", true),
            ("@reboot A=b php a.php", true),
            ("", false),
            ("  \t", false),
            ("# * * * * * php a.php", false),
            ("  # note", false),
            ("MAILTO=a@example.com", false),
            ("PATH = /usr/bin:/bin", false),
            ("\"A B\"=c", false),
        ] {
            assert_eq!(runs(line.as_bytes()), counts, "{line:?}");
        }
    }
}
