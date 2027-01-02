use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::setup::Setup;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};

use super::folder::{broken, failed};

const PROCESSES: &str = "proc";
const LINGER: &str = "var/lib/systemd/linger";
const KNOWN_TO_LOGIND: &str = "run/systemd/users";
const LOGINCTL: &str = "loginctl";
const OF_SSHD: [&str; 2] = ["sshd", "sshd-session"];
const UNITS_OF_SSHD: [&str; 2] = ["ssh.service", "sshd.service"];
const UNIT_OF_A_CONNECTION: &str = "ssh@";
const FOR_A_CALL: Duration = Duration::from_secs(5);
const WITHIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const GRACE: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1000 });
const LOOK_EVERY: Duration = Duration::from_millis(20);
const ROUNDS: usize = 3;

pub(super) type Kill = dyn Fn(&Path, i32) -> io::Result<()> + Send + Sync;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whose {
    All,
    ThoseBefore,
}

pub(super) struct Sessions<'a, 's> {
    pub(super) base: &'a Path,
    pub(super) setup: &'a Setup<'s>,
    pub(super) kill: &'a Kill,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Process {
    number: i32,
    began: u64,
}

pub(super) fn killed(_: &Path, number: i32) -> io::Result<()> {
    match Pid::from_raw(number).map(|pid| kill_process(pid, Signal::KILL)) {
        Some(Ok(()) | Err(Errno::SRCH)) => Ok(()),
        Some(Err(error)) => Err(error.into()),
        None => Err(Errno::INVAL.into()),
    }
}

impl Sessions<'_, '_> {
    pub(super) fn leave_nothing_behind(&self, name: &str) -> Result<(), AgentOpError> {
        let path = self.base.join(LINGER).join(name);
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(failed(&path, &error)),
            _ => Ok(()),
        }
    }

    pub(super) fn end(&self, name: &str, uid: u32, whose: Whose) -> Result<(), AgentOpError> {
        if uid == 0 {
            return Err(AgentOpError::new(
                super::ERROR_POLICY,
                "the sessions of root are not ended",
            ));
        }
        if self.tell_logind(name, uid) {
            let calm = Instant::now() + GRACE;
            while Instant::now() < calm && !self.of(name, uid)?.is_empty() {
                thread::sleep(LOOK_EVERY);
            }
        }
        let until = Instant::now() + WITHIN;
        let late = || {
            broken(
                &self.base.join(PROCESSES),
                &format!("the sessions of {name} do not end"),
            )
        };
        for round in 0.. {
            let there = self.of(name, uid)?;
            if there.is_empty() || (whose == Whose::ThoseBefore && round == ROUNDS) {
                return Ok(());
            }
            if round > 0 && Instant::now() > until {
                return Err(late());
            }
            for process in &there {
                let folder = self.folder(process.number);
                if self.looked(process.number, name, uid)? == Some(*process) {
                    (self.kill)(&folder, process.number)
                        .map_err(|error| failed(&folder, &error))?;
                }
            }
            for process in &there {
                while self.looked(process.number, name, uid)? == Some(*process) {
                    if Instant::now() > until {
                        return Err(late());
                    }
                    thread::sleep(LOOK_EVERY);
                }
            }
        }
        Ok(())
    }

    fn tell_logind(&self, name: &str, uid: u32) -> bool {
        let uid = uid.to_string();
        if !self.base.join(KNOWN_TO_LOGIND).join(&uid).exists() {
            return false;
        }
        let ended = self
            .setup
            .done(LOGINCTL, &["terminate-user", &uid], FOR_A_CALL);
        if let Err(fault) = ended {
            tracing::warn!(account = name, detail = %fault, "logind did not end the sessions of an account, its processes are killed all the same");
            return false;
        }
        true
    }

    fn of(&self, name: &str, uid: u32) -> Result<Vec<Process>, AgentOpError> {
        let processes = self.base.join(PROCESSES);
        let unread = |error: io::Error| failed(&processes, &error);
        let mut found = Vec::new();
        for entry in fs::read_dir(&processes).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let number = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok());
            if let Some(number) = number {
                found.extend(self.looked(number, name, uid)?);
            }
        }
        Ok(found)
    }

    fn looked(&self, number: i32, name: &str, uid: u32) -> Result<Option<Process>, AgentOpError> {
        let read = |file: &str| {
            let path = self.folder(number).join(file);
            let is_gone = |error: &io::Error| {
                error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(Errno::SRCH.raw_os_error())
            };
            match fs::read(&path) {
                Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
                Err(error) if is_gone(&error) => Ok(None),
                Err(error) => Err(failed(&path, &error)),
            }
        };
        let (Some(status), Some(stat)) = (read("status")?, read("stat")?) else {
            return Ok(None);
        };
        let unread = || broken(&self.folder(number), "the agent does not read it");
        let value = |name: &str| status.lines().find_map(|line| line.strip_prefix(name));
        let program = value("Name:").ok_or_else(unread)?.trim();
        let uids = value("Uid:").ok_or_else(unread)?.split_whitespace();
        let uids: Option<Vec<u32>> = uids.map(|uid| uid.parse().ok()).collect();
        let uids = uids.filter(|uids| !uids.is_empty()).ok_or_else(unread)?;
        if value("State:").is_some_and(|state| state.trim().starts_with(['Z', 'X']))
            && value("Threads:").is_none_or(|threads| threads.trim() == "1")
        {
            return Ok(None);
        }
        let is_of_sshd = OF_SSHD.contains(&program);
        let is_to_end = if uids.contains(&uid) {
            is_of_sshd || read("cgroup")?.is_some_and(|groups| is_of_a_session(&groups, uid))
        } else if is_of_sshd && uids.iter().all(|uid| *uid == 0) {
            let title = format!("{program}: {name} [priv]");
            read("cmdline")?.is_some_and(|line| line.trim_end_matches(['\0', ' ']) == title)
        } else {
            false
        };
        if !is_to_end {
            return Ok(None);
        }
        let began = stat.rsplit_once(") ").and_then(|(_, rest)| {
            let began = rest.split(' ').nth(19)?;
            began.trim().parse().ok()
        });
        let began = began.ok_or_else(unread)?;
        Ok(Some(Process { number, began }))
    }

    fn folder(&self, number: i32) -> PathBuf {
        self.base.join(PROCESSES).join(number.to_string())
    }
}

fn is_of_a_session(groups: &str, uid: u32) -> bool {
    let slice = format!("user-{uid}.slice");
    groups.lines().any(|line| {
        line.split(['/', ':']).any(|part| {
            part == slice || UNITS_OF_SSHD.contains(&part) || part.starts_with(UNIT_OF_A_CONNECTION)
        })
    })
}
