use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use keel_containers_engine::Kind;
use rustix::io::Errno;

use crate::dir::Dir;
use crate::error::Error;
use crate::refused::Refused;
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
        let process = self.base.join("proc").join(pid.to_string());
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
}

impl Server {
    pub fn move_name_server(&self) {
        let moved = self.wanted().and_then(|engine| match engine {
            Kind::Docker => Ok(NamePort::Kept),
            Kind::Podman => Ok(NameServer::under(self.paths.base.clone()).move_port()?),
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
            }
            Err(refused) => {
                tracing::warn!(%refused, "the port of the name server of Podman is not set");
            }
        }
    }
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

        fn runs(&self, program: &str, port: &str) {
            let base = self.temporary.path();
            let (pid, process) = (base.join(PID), base.join("proc/77"));
            fs::create_dir_all(pid.parent().unwrap()).unwrap();
            fs::create_dir_all(&process).unwrap();
            fs::write(pid, "77").unwrap();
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
        for (program, port, expected) in [
            ("/usr/lib/podman/aardvark-dns", "53", NamePort::Later),
            (
                "/usr/lib/podman/aardvark-dns (deleted)",
                "53",
                NamePort::Later,
            ),
            ("/usr/lib/podman/aardvark-dns", "1003", NamePort::Moved),
            ("/usr/sbin/named", "53", NamePort::Moved),
        ] {
            let room = Room::new();
            room.runs(program, port);
            assert_eq!(room.server.move_port().unwrap(), expected, "{program}");
            assert_eq!(room.text().is_some(), expected == NamePort::Moved);
        }
        let room = Room::new();
        room.runs("/usr/lib/podman/aardvark-dns", "53");
        fs::remove_dir_all(room.temporary.path().join("proc")).unwrap();
        assert_eq!(room.server.move_port().unwrap(), NamePort::Moved);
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
