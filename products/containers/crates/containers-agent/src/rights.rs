use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::error::Error;

const STICKY: u32 = 0o1000;
const SHARED: [&str; 10] = [
    "/", "/media", "/mnt", "/opt", "/srv", "/tmp", "/var", "/var/lib", "/var/opt", "/var/tmp",
];

#[derive(Clone, Debug)]
pub(crate) struct Rights {
    pub(crate) path: PathBuf,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) mode: u32,
}

impl Rights {
    pub(crate) fn of(path: PathBuf, meta: &Metadata) -> Self {
        Self {
            path,
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode() & 0o7777,
        }
    }

    pub(crate) fn is_private(&self, owner: u32) -> bool {
        self.uid == owner && self.mode & 0o777 == 0o700
    }

    fn is_closed(&self, owner: u32) -> bool {
        self.uid == owner && self.mode & 0o077 == 0
    }

    fn is_closed_by_engine(&self, owner: u32, group: Option<u32>) -> bool {
        let group_is_trusted =
            self.mode & 0o070 == 0 || self.gid == 0 || group.is_some_and(|group| group == self.gid);
        self.uid == owner && self.mode & 0o027 == 0 && group_is_trusted
    }

    fn is_guarded(&self, owner: u32) -> bool {
        (self.uid == 0 || self.uid == owner) && (self.mode & 0o022 == 0 || self.mode & STICKY != 0)
    }

    pub(crate) fn refused(&self, owner: u32, change: &str) -> Error {
        let path = quoted(&self.path);
        let command = if self.uid == owner {
            format!("chmod {change} {path}")
        } else {
            format!("chown root:root {path} && chmod {change} {path}")
        };
        self.open(Some(command))
    }

    fn open(&self, command: Option<String>) -> Error {
        Error::Open {
            path: self.path.clone(),
            uid: self.uid,
            mode: self.mode,
            command,
        }
    }
}

pub(crate) fn guarded(steps: &[Rights], owner: u32) -> Result<(), Error> {
    match steps.iter().find(|step| !step.is_guarded(owner)) {
        Some(step) => Err(step.refused(owner, "go-w")),
        None => Ok(()),
    }
}

pub(crate) fn closed_above(steps: &[Rights], owner: u32) -> Result<(), Error> {
    let Some(last) = reach_closed(steps, owner, |step| step.is_closed(owner))? else {
        return Ok(());
    };
    if SHARED.iter().any(|shared| Path::new(shared) == last.path) {
        Err(last.open(None))
    } else {
        Err(last.refused(owner, "0700"))
    }
}

pub(crate) fn closed_by_engine(
    steps: &[Rights],
    owner: u32,
    group: Option<u32>,
) -> Result<(), Error> {
    match reach_closed(steps, owner, |step| step.is_closed_by_engine(owner, group))? {
        None => Ok(()),
        Some(last) if last.mode & 0o070 == 0 || last.gid == 0 => {
            Err(last.refused(owner, "g-w,o-rwx"))
        }
        Some(last) => Err(last.refused(owner, "go-rwx")),
    }
}

pub(crate) fn can_hold_closed(steps: &[Rights], owner: u32) -> Result<(), Error> {
    reach_closed(steps, owner, |step| step.is_closed_by_engine(owner, None)).map(|_| ())
}

fn reach_closed(
    steps: &[Rights],
    owner: u32,
    is_closed: impl Fn(&Rights) -> bool,
) -> Result<Option<&Rights>, Error> {
    for step in steps {
        if is_closed(step) {
            return Ok(None);
        }
        if !step.is_guarded(owner) {
            return Err(step.refused(owner, "go-w"));
        }
    }
    steps.last().map(Some).ok_or(Error::NotPlain)
}

fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    let plain = path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'));
    if plain {
        path
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(path: &str, uid: u32, gid: u32, mode: u32) -> Rights {
        Rights {
            path: path.into(),
            uid,
            gid,
            mode,
        }
    }

    fn command(refused: Result<(), Error>) -> Option<String> {
        match refused {
            Err(Error::Open { command, .. }) => command,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_folder_is_closed_by_a_directory_of_root_that_nobody_can_swap() {
        let root = step("/", 0, 0, 0o755);
        let opt = step("/opt", 0, 0, 0o755);
        let app = |uid, mode| step("/opt/an app", uid, 0, mode);
        assert!(closed_above(&[root.clone(), opt.clone(), app(0, 0o700)], 0).is_ok());
        assert_eq!(
            command(closed_above(&[root.clone(), opt.clone(), app(0, 0o755)], 0)),
            Some("chmod 0700 '/opt/an app'".to_owned())
        );
        assert_eq!(
            command(closed_above(
                &[root.clone(), opt.clone(), app(1000, 0o700)],
                0
            )),
            Some("chown root:root '/opt/an app' && chmod go-w '/opt/an app'".to_owned())
        );
        let loose = step("/opt", 0, 50, 0o775);
        assert_eq!(
            command(closed_above(&[root.clone(), loose, app(0, 0o700)], 0)),
            Some("chmod go-w /opt".to_owned())
        );
        assert_eq!(command(closed_above(&[root, opt], 0)), None);
    }

    #[test]
    fn a_directory_of_the_engine_opens_only_to_the_group_of_its_own_range() {
        let engine = |gid, mode| [step("/", 0, 0, 0o755), step("/data", 0, gid, mode)];
        for (gid, mode, group) in [
            (0, 0o700, None),
            (0, 0o710, None),
            (231_072, 0o710, Some(231_072)),
        ] {
            assert!(
                closed_by_engine(&engine(gid, mode), 0, group).is_ok(),
                "{mode:o}"
            );
        }
        for (gid, mode, group, change) in [
            (0, 0o711, None, "g-w,o-rwx"),
            (0, 0o755, None, "g-w,o-rwx"),
            (50, 0o710, None, "go-rwx"),
            (50, 0o710, Some(231_072), "go-rwx"),
        ] {
            assert_eq!(
                command(closed_by_engine(&engine(gid, mode), 0, group)),
                Some(format!("chmod {change} /data")),
                "{mode:o}"
            );
        }
    }

    #[test]
    fn a_closed_directory_is_made_only_where_nobody_can_swap_it() {
        for (uid, mode, is_fit) in [
            (0, 0o755, true),
            (0, 0o1777, true),
            (0, 0o777, false),
            (1000, 0o755, false),
        ] {
            let steps = [step("/", 0, 0, 0o755), step("/data", uid, 0, mode)];
            assert_eq!(can_hold_closed(&steps, 0).is_ok(), is_fit, "{uid} {mode:o}");
        }
    }

    #[test]
    fn a_path_in_a_command_cannot_leave_its_quotes() {
        assert_eq!(quoted(Path::new("/srv/a-b_c.d")), "/srv/a-b_c.d");
        assert_eq!(
            quoted(Path::new("/srv/a'; rm -rf /")),
            r"'/srv/a'\''; rm -rf /'"
        );
    }
}
