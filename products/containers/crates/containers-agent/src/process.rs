use std::io;
use std::path::Path;
use std::time::Duration;

use crate::dir::descend;
use crate::error::Error;

const CGROUP_LIMIT: u64 = 64 << 10;

#[cfg(target_os = "linux")]
mod handle {
    use std::io;
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fd::OwnedFd;
    use rustix::io::Errno;
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

    #[derive(Debug)]
    pub(super) struct Handle(OwnedFd);

    impl Handle {
        pub(super) fn open(pid: u32) -> io::Result<Option<Self>> {
            let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
                return Ok(None);
            };
            match pidfd_open(pid, PidfdFlags::empty()) {
                Ok(handle) => Ok(Some(Self(handle))),
                Err(Errno::SRCH) => Ok(None),
                Err(error) => Err(error.into()),
            }
        }

        pub(super) fn hang_up(&self) -> io::Result<()> {
            self.send(Signal::HUP)
        }

        pub(super) fn kill(&self) -> io::Result<()> {
            self.send(Signal::KILL)
        }

        pub(super) fn ends_within(&self, patience: Duration) -> io::Result<bool> {
            let mut waited = [PollFd::new(&self.0, PollFlags::IN)];
            let patience = Timespec::try_from(patience).map_err(io::Error::other)?;
            loop {
                match poll(&mut waited, Some(&patience)) {
                    Ok(ended) => return Ok(ended > 0),
                    Err(Errno::INTR) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }

        fn send(&self, signal: Signal) -> io::Result<()> {
            match pidfd_send_signal(&self.0, signal) {
                Ok(()) | Err(Errno::SRCH) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod handle {
    use std::io;
    use std::time::Duration;

    #[derive(Debug)]
    pub(super) struct Handle(std::convert::Infallible);

    impl Handle {
        pub(super) fn open(_: u32) -> io::Result<Option<Self>> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(super) fn hang_up(&self) -> io::Result<()> {
            match self.0 {}
        }

        pub(super) fn kill(&self) -> io::Result<()> {
            match self.0 {}
        }

        pub(super) fn ends_within(&self, _: Duration) -> io::Result<bool> {
            match self.0 {}
        }
    }
}

#[derive(Debug)]
pub(crate) struct Process {
    handle: handle::Handle,
    pid: u32,
}

impl Process {
    pub(crate) fn inside(
        base: &Path,
        owner: u32,
        container: &str,
        pid: u32,
    ) -> Result<Option<Self>, Error> {
        let opened = handle::Handle::open(pid);
        let Some(handle) = opened.map_err(|error| Error::io(place(pid), error))? else {
            return Ok(None);
        };
        let groups = match descend(base, Path::new(&place(pid)), owner) {
            Ok(walk) => walk.dir.read_of_any_owner("cgroup", CGROUP_LIMIT)?,
            Err(Error::Missing { .. }) => None,
            Err(error) => return Err(error),
        };
        let is_inside = groups.is_some_and(|groups| {
            !container.is_empty() && String::from_utf8_lossy(&groups).contains(container)
        });
        Ok(is_inside.then_some(Self { handle, pid }))
    }

    pub(crate) fn end(&self, patience: Duration) -> Result<(), Error> {
        let end = || -> io::Result<()> {
            self.handle.hang_up()?;
            if !self.handle.ends_within(patience)? {
                self.handle.kill()?;
            }
            Ok(())
        };
        end().map_err(|error| Error::io(place(self.pid), error))
    }
}

fn place(pid: u32) -> String {
    format!("/proc/{pid}")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn a_shell_is_ended_only_when_its_cgroup_names_the_container() {
        let owner = nix::unistd::geteuid().as_raw();
        let id = "c".repeat(64);
        for (command, signal) in [("sleep 60", 1), ("trap '' HUP; echo; sleep 60", 9)] {
            let mut shell = Command::new("sh")
                .args(["-c", &format!("exec 2>&1; {command}; :")])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            if signal == 9 {
                let mut ready = [0];
                let output = shell.stdout.as_mut().unwrap();
                std::io::Read::read_exact(output, &mut ready).unwrap();
            }
            let base = tempfile::tempdir().unwrap();
            let base = base.path().canonicalize().unwrap();
            let folder = base.join(format!("proc/{}", shell.id()));
            fs::create_dir_all(&folder).unwrap();
            let write = |text: &str| fs::write(folder.join("cgroup"), text).unwrap();
            write("0::/system.slice/another.scope\n");
            let found = || Process::inside(&base, owner, &id, shell.id()).unwrap();
            assert!(found().is_none());
            write(&format!("0::/keel-containers.slice/docker-{id}.scope\n"));
            let process = found().unwrap();
            process.end(Duration::from_millis(300)).unwrap();
            assert_eq!(shell.wait().unwrap().signal(), Some(signal));
            assert!(process.end(Duration::from_millis(300)).is_ok());
        }
    }
}
