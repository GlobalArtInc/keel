use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use keel_containers_engine::Kind;
use rustix::io::Errno;

use crate::dir::Dir;
use crate::error::Error;
use crate::server::Server;

const FOLDERS: [&str; 2] = ["containers", "containers.conf.d"];
const FILE: &str = "10-keel.conf";
const TEXT: &str = "[network]\ndns_bind_port = 1003\n";
const PORT: &[u8] = b"1003";
const MODE: u32 = 0o644;
const LIMIT: u64 = 64 << 10;
const ROOT_USER: u32 = 0;
const PID: &str = "run/containers/networks/aardvark-dns/aardvark.pid";
const PROGRAM: &str = "aardvark-dns";
const PROCESSES: &str = "proc";
const DELETED: &str = " (deleted)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamePort {
    Kept,
    Later,
    Moved,
}

#[derive(Clone, Debug)]
pub struct NameServer {
    base: PathBuf,
}

impl NameServer {
    pub fn under(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub fn file(&self) -> PathBuf {
        let mut path = self.base.join("etc");
        path.extend(FOLDERS);
        path.join(FILE)
    }

    pub fn plan(&self) -> Result<NamePort, Error> {
        self.planned(&mut || self.is_elsewhere())
    }

    pub fn move_port(&self) -> Result<NamePort, Error> {
        self.moved(|| self.is_elsewhere())
    }

    pub fn users_elsewhere(&self) -> Result<BTreeSet<u32>, Error> {
        let mut users = BTreeSet::new();
        let path = self.base.join(PROCESSES);
        let Some(processes) = there(&path, fs::read_dir(&path))? else {
            return Ok(users);
        };
        for process in processes {
            let process = process.map_err(|error| Error::io(&path, error))?.path();
            if matches!(serves_elsewhere(&process), Ok(true))
                && let Some(user) = user_of(&process)
                && user != ROOT_USER
            {
                users.insert(user);
            }
        }
        Ok(users)
    }

    fn planned(
        &self,
        is_elsewhere: &mut impl FnMut() -> Result<bool, Error>,
    ) -> Result<NamePort, Error> {
        if self.is_written()? {
            return Ok(NamePort::Kept);
        }
        Ok(match is_elsewhere()? {
            true => NamePort::Later,
            false => NamePort::Moved,
        })
    }

    fn moved(
        &self,
        mut is_elsewhere: impl FnMut() -> Result<bool, Error>,
    ) -> Result<NamePort, Error> {
        let planned = self.planned(&mut is_elsewhere)?;
        if planned != NamePort::Moved {
            return Ok(planned);
        }
        let mut dir = self.etc()?;
        for name in FOLDERS {
            dir = dir.ensure_public(name)?;
        }
        let earlier = dir.read_of_any_owner(FILE, LIMIT)?;
        dir.replace(FILE, TEXT.as_bytes(), MODE)?;
        let started = is_elsewhere();
        if matches!(started, Ok(false)) {
            return Ok(NamePort::Moved);
        }
        match earlier {
            Some(earlier) => dir.replace(FILE, &earlier, MODE)?,
            None => {
                dir.remove(FILE)?;
            }
        }
        started.map(|_| NamePort::Later)
    }

    fn etc(&self) -> Result<Dir, Error> {
        Dir::open(&self.base, Path::new("/"), ROOT_USER)?.expect_child("etc")
    }

    fn is_written(&self) -> Result<bool, Error> {
        let mut dir = self.etc()?;
        for name in FOLDERS {
            let Some(next) = dir.child(name)? else {
                return Ok(false);
            };
            dir = next;
        }
        let found = dir.read_of_any_owner(FILE, LIMIT)?;
        Ok(found.as_deref() == Some(TEXT.as_bytes()))
    }

    fn is_elsewhere(&self) -> Result<bool, Error> {
        let path = self.base.join(PID);
        let Some(text) = there(&path, fs::read_to_string(&path))? else {
            return Ok(false);
        };
        let Ok(pid) = text.trim().parse::<u32>() else {
            return Ok(true);
        };
        serves_elsewhere(&self.base.join(PROCESSES).join(pid.to_string()))
    }
}

impl Server {
    pub fn move_name_server(&self) {
        let names = NameServer::under(self.paths.base.clone());
        let moved = self.wanted().and_then(|engine| match engine {
            Kind::Docker => Ok(NamePort::Kept),
            Kind::Podman => Ok(names.move_port()?),
        });
        match moved {
            Ok(NamePort::Kept) => {}
            Ok(NamePort::Later) => tracing::info!(
                "the name server of Podman is running, so its port changes at the next start of the server"
            ),
            Ok(NamePort::Moved) => {
                tracing::info!("the name server of Podman has a port of its own from now on");
                if let Err(error) = self.system.refresh_engine(Kind::Podman) {
                    tracing::warn!(
                        %error,
                        "Podman does not know the new port of its name server; run systemctl restart keel-podman.service"
                    );
                }
                match names.users_elsewhere() {
                    Ok(users) => users
                        .into_iter()
                        .for_each(|user| tracing::warn!("{}", loss_of(user))),
                    Err(error) => {
                        tracing::warn!(%error, "it is not known whose containers lose their name server");
                    }
                }
            }
            Err(refused) => {
                tracing::warn!(%refused, "the port of the name server of Podman is not set");
            }
        }
    }
}

pub fn loss_of(user: u32) -> String {
    format!("the containers of user {user} lose their name server until they are restarted")
}

fn serves_elsewhere(process: &Path) -> Result<bool, Error> {
    let path = process.join("exe");
    let Some(program) = there(&path, fs::read_link(&path))? else {
        return Ok(false);
    };
    let program = program.to_string_lossy();
    let program = program.strip_suffix(DELETED).unwrap_or(&program);
    if Path::new(program).file_name() != Some(OsStr::new(PROGRAM)) {
        return Ok(false);
    }
    let path = process.join("cmdline");
    let Some(line) = there(&path, fs::read(&path))? else {
        return Ok(false);
    };
    let mut args = line.split(|byte| *byte == 0).skip_while(|arg| arg != b"-p");
    Ok(args.nth(1) != Some(PORT))
}

fn user_of(process: &Path) -> Option<u32> {
    let status = fs::read_to_string(process.join("status")).ok()?;
    let users = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    users.split_ascii_whitespace().next()?.parse().ok()
}

fn there<T>(path: &Path, read: io::Result<T>) -> Result<Option<T>, Error> {
    match read {
        Ok(found) => Ok(Some(found)),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) =>
        {
            Ok(None)
        }
        Err(error) => Err(Error::io(path, error)),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    const AARDVARK: &str = "/usr/lib/podman/aardvark-dns";

    struct Room {
        temporary: tempfile::TempDir,
        server: NameServer,
    }

    impl Room {
        fn new() -> Self {
            let temporary = tempfile::tempdir().unwrap();
            fs::create_dir(temporary.path().join("etc")).unwrap();
            let server = NameServer::under(temporary.path());
            Self { temporary, server }
        }

        fn names(&self, pid: &str) {
            let path = self.temporary.path().join(PID);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, pid).unwrap();
        }

        fn runs(&self, pid: u32, user: u32, program: &str, port: &str) {
            let process = self.temporary.path().join(format!("proc/{pid}"));
            fs::create_dir_all(&process).unwrap();
            let status = format!("Name:\taardvark-dns\nUid:\t{user}\t{user}\t{user}\t{user}\n");
            fs::write(process.join("status"), status).unwrap();
            symlink(program, process.join("exe")).unwrap();
            let line = format!("{program}\0--config\0/run\0-p\0{port}\0run\0");
            fs::write(process.join("cmdline"), line).unwrap();
        }

        fn put(&self, text: &str) {
            let file = self.server.file();
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        fn text(&self) -> Option<String> {
            fs::read_to_string(self.server.file()).ok()
        }
    }

    #[test]
    fn the_file_is_written_once_and_replaces_an_earlier_text() {
        let room = Room::new();
        assert_eq!(room.server.plan().unwrap(), NamePort::Moved);
        assert_eq!(room.text(), None);
        assert_eq!(room.server.move_port().unwrap(), NamePort::Moved);
        assert_eq!(room.text().as_deref(), Some(TEXT));
        let file = room.server.file();
        for (path, mode) in [(file.as_path(), 0o644), (file.parent().unwrap(), 0o755)] {
            let found = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(found & 0o7777, mode, "{}", path.display());
        }
        assert_eq!(room.server.move_port().unwrap(), NamePort::Kept);
        room.put("[network]\n");
        assert_eq!(room.server.move_port().unwrap(), NamePort::Moved);
        assert_eq!(room.text().as_deref(), Some(TEXT));
    }

    #[test]
    fn only_a_running_name_server_on_another_port_puts_the_change_off() {
        let deleted = format!("{AARDVARK}{DELETED}");
        for (pid, program, port, expected) in [
            ("77", AARDVARK, "53", NamePort::Later),
            ("77", deleted.as_str(), "53", NamePort::Later),
            ("nonsense", AARDVARK, "1003", NamePort::Later),
            ("77", AARDVARK, "1003", NamePort::Moved),
            ("77", "/usr/sbin/named", "53", NamePort::Moved),
            ("78", AARDVARK, "53", NamePort::Moved),
        ] {
            let room = Room::new();
            room.names(pid);
            room.runs(77, 0, program, port);
            assert_eq!(
                room.server.move_port().unwrap(),
                expected,
                "{pid} {program}"
            );
            assert_eq!(room.text().is_some(), expected == NamePort::Moved);
        }
    }

    #[test]
    fn the_name_servers_of_other_users_are_told_and_put_nothing_off() {
        let room = Room::new();
        room.runs(70, 0, AARDVARK, "53");
        room.runs(71, 1000, AARDVARK, "53");
        room.runs(72, 1001, AARDVARK, "1003");
        room.runs(73, 1002, "/usr/sbin/named", "53");
        room.runs(74, 1003, AARDVARK, "53");
        fs::remove_file(room.temporary.path().join("proc/74/status")).unwrap();
        assert_eq!(room.server.move_port().unwrap(), NamePort::Moved);
        let users = room.server.users_elsewhere().unwrap();
        assert_eq!(users, BTreeSet::from([1000]));
    }

    #[test]
    fn a_name_server_that_starts_during_the_write_takes_the_file_back() {
        for earlier in [None, Some("[network]\n")] {
            let room = Room::new();
            if let Some(earlier) = earlier {
                room.put(earlier);
            }
            let mut answers = [false, true].into_iter();
            let moved = room.server.moved(|| Ok(answers.next().unwrap()));
            assert_eq!(moved.unwrap(), NamePort::Later);
            assert_eq!(room.text().as_deref(), earlier);
        }
    }

    #[test]
    fn a_link_in_place_of_the_file_is_refused_and_its_target_stays() {
        let room = Room::new();
        room.put("");
        let target = room.temporary.path().join("target");
        fs::write(&target, "kept").unwrap();
        fs::remove_file(room.server.file()).unwrap();
        symlink(&target, room.server.file()).unwrap();
        let refused = room.server.move_port();
        assert!(matches!(refused, Err(Error::Kind { .. })), "{refused:?}");
        assert_eq!(fs::read_to_string(target).unwrap(), "kept");
    }
}
