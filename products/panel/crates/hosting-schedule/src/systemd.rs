use std::fs::{self, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;

use crate::folder::{broken, failed};
use crate::limits::Limits;
use crate::ops::ERROR_UNAVAILABLE;

const SYSTEMCTL: &str = "usr/bin/systemctl";
const RUNNING: &str = "run/systemd/system";
const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const SLICES: &str = "etc/systemd/system/keel-panel-.slice.d";
const SLICES_FILE: &str = "limits.conf";
const JOURNALS: &str = "etc/systemd";
const JOURNALS_FILE: &str = "journald@keel-tasks.conf";
const JOURNAL: &str = "[Journal]\nStorage=persistent\nSystemMaxUse=200M\nRuntimeMaxUse=200M\nForwardToSyslog=no\nForwardToWall=no\n";
const MEMORY_BESIDE_A_RUN: u64 = 64;
const TASKS_BESIDE_A_RUN: u64 = 8;
const PATIENCE: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(10);
const SAID_MAX: u64 = 4096;
const NOT_LOADED: i32 = 5;

#[derive(Clone, Debug)]
pub(crate) struct Systemd {
    base: PathBuf,
}

struct Answer {
    status: ExitStatus,
    out: String,
    err: String,
}

impl Systemd {
    pub(crate) fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub(crate) fn prepared(
        &self,
        limits: &Limits,
        is_prepared: &Mutex<bool>,
    ) -> Result<(), AgentOpError> {
        let mut is_prepared = is_prepared.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.runs_the_host() {
            return Err(AgentOpError::new(
                ERROR_UNAVAILABLE,
                "systemd does not run this host, and a task is a service of systemd",
            ));
        }
        let slices = self.kept(SLICES, SLICES_FILE, &limits_of(limits))?;
        let journals = self.kept(JOURNALS, JOURNALS_FILE, JOURNAL)?;
        if slices || journals {
            *is_prepared = false;
        }
        if !*is_prepared {
            self.done(&["daemon-reload"], PATIENCE)?;
            *is_prepared = true;
        }
        Ok(())
    }

    pub(crate) fn end_the_slice(&self, uid: u32, within: Duration) -> Result<(), AgentOpError> {
        self.stop(uid, &["stop"], within)
    }

    pub(crate) fn begin_to_end_the_slice(&self, uid: u32) -> Result<(), AgentOpError> {
        self.stop(uid, &["stop", "--no-block"], PATIENCE)
    }

    pub(crate) fn kill_the_slice(&self, uid: u32) -> Result<(), AgentOpError> {
        let slice = slice_of(uid);
        if !self.is_there(&slice)? {
            return Ok(());
        }
        match self.done(&["kill", "--signal=KILL", &slice], PATIENCE) {
            Err(error) if self.is_there(&slice)? => Err(error),
            _ => Ok(()),
        }
    }

    fn stop(&self, uid: u32, how: &[&str], within: Duration) -> Result<(), AgentOpError> {
        let slice = slice_of(uid);
        if !self.is_there(&slice)? {
            return Ok(());
        }
        let args: Vec<&str> = how.iter().copied().chain([slice.as_str()]).collect();
        let answer = self.run(&args, within)?;
        if answer.status.code() == Some(NOT_LOADED) {
            return Ok(());
        }
        self.checked(answer).map(drop)
    }

    fn is_there(&self, slice: &str) -> Result<bool, AgentOpError> {
        if !self.runs_the_host() {
            return Ok(false);
        }
        let state = self.done(
            &["show", "--property=ActiveState", "--value", slice],
            PATIENCE,
        )?;
        Ok(!matches!(state.trim(), "inactive" | "failed"))
    }

    fn runs_the_host(&self) -> bool {
        self.base.join(RUNNING).is_dir()
    }

    fn kept(&self, folder: &str, file: &str, text: &str) -> Result<bool, AgentOpError> {
        let folder = self.base.join(folder);
        let path = folder.join(file);
        match fs::read_to_string(&path) {
            Ok(there) if there == text => return Ok(false),
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(failed(&path, &error));
            }
            _ => {}
        }
        written(&folder, file, text).map_err(|error| failed(&path, &error))?;
        Ok(true)
    }

    fn done(&self, args: &[&str], within: Duration) -> Result<String, AgentOpError> {
        self.checked(self.run(args, within)?)
    }

    fn checked(&self, answer: Answer) -> Result<String, AgentOpError> {
        if answer.status.success() {
            return Ok(answer.out);
        }
        let why = format!("it ended with {}: {}", answer.status, answer.err.trim());
        Err(broken(&self.base.join(SYSTEMCTL), &why))
    }

    fn run(&self, args: &[&str], within: Duration) -> Result<Answer, AgentOpError> {
        let program = self.base.join(SYSTEMCTL);
        let not_run = |error: io::Error| failed(&program, &error);
        let mut child = Command::new(&program)
            .args(args)
            .env_clear()
            .env("PATH", PATH)
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(not_run)?;
        let began = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(not_run)? {
                break status;
            }
            if began.elapsed() > within {
                child.kill().and_then(|()| child.wait()).map_err(not_run)?;
                let why = format!("it did not end in {} seconds", within.as_secs());
                return Err(broken(&program, &why));
            }
            thread::sleep(LOOK_EVERY);
        };
        Ok(Answer {
            status,
            out: said(child.stdout.take()).map_err(not_run)?,
            err: said(child.stderr.take()).map_err(not_run)?,
        })
    }
}

fn slice_of(uid: u32) -> String {
    format!("keel-panel-{uid}.slice")
}

fn limits_of(limits: &Limits) -> String {
    let memory = limits
        .account_memory_mb
        .max(limits.memory_mb + MEMORY_BESIDE_A_RUN);
    let tasks = limits.account_tasks.max(limits.tasks + TASKS_BESIDE_A_RUN);
    format!("[Slice]\nMemoryMax={memory}M\nTasksMax={tasks}\n")
}

fn written(folder: &Path, file: &str, text: &str) -> io::Result<()> {
    if !folder.is_dir() {
        fs::create_dir(folder)?;
        fs::set_permissions(folder, Permissions::from_mode(0o755))?;
    }
    let staged = folder.join(format!("{file}.new"));
    match fs::remove_file(&staged) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut new = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&staged)?;
    new.set_permissions(Permissions::from_mode(0o644))?;
    new.write_all(text.as_bytes())?;
    new.sync_all()?;
    fs::rename(&staged, folder.join(file))?;
    fs::File::open(folder)?.sync_all()
}

fn said(pipe: Option<impl Read>) -> io::Result<String> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(SAID_MAX).read_to_end(&mut bytes)?;
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const LOG: &str = "asked";

    pub(crate) fn installed(base: &Path, script: &str) {
        for folder in ["usr/bin", RUNNING, "etc/systemd/system"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        let log = base.join(LOG);
        let text = format!("#!/bin/sh\necho \"$*\" >>{}\n{script}\n", log.display());
        let written = Command::new("/bin/sh")
            .args(["-c", "printf %s \"$1\" >\"$0\" && chmod 755 \"$0\""])
            .arg(base.join(SYSTEMCTL))
            .arg(text)
            .status();
        assert!(written.unwrap().success());
    }

    pub(crate) fn asked(base: &Path) -> Vec<String> {
        let log = base.join(LOG);
        let asked = fs::read_to_string(&log).unwrap_or_default();
        fs::write(&log, "").unwrap();
        asked.lines().map(str::to_owned).collect()
    }

    #[test]
    fn the_limits_are_written_and_told_to_systemd_once_and_again_when_they_change() {
        let base = tempfile::tempdir().unwrap();
        let (systemd, is_prepared) = (Systemd::at(base.path()), Mutex::new(false));
        let limits = Limits::default();
        let refused = systemd.prepared(&limits, &is_prepared).unwrap_err();
        assert_eq!(refused.key(), ERROR_UNAVAILABLE);
        installed(base.path(), "test ! -e \"$0.broken\"");
        for told in [&["daemon-reload"][..], &[]] {
            systemd.prepared(&limits, &is_prepared).unwrap();
            assert_eq!(asked(base.path()), told);
        }
        let slices = base.path().join(SLICES).join(SLICES_FILE);
        assert_eq!(
            fs::read_to_string(&slices).unwrap(),
            "[Slice]\nMemoryMax=1024M\nTasksMax=100\n"
        );
        let journals = base.path().join(JOURNALS).join(JOURNALS_FILE);
        assert_eq!(fs::read_to_string(journals).unwrap(), JOURNAL);

        let full = json!({ "memory_mb": 1024, "account_tasks": 64 });
        let full = Limits::of(&full).unwrap();
        let mark = base.path().join("usr/bin/systemctl.broken");
        fs::write(&mark, "").unwrap();
        assert!(systemd.prepared(&full, &is_prepared).is_err());
        fs::remove_file(&mark).unwrap();
        systemd.prepared(&full, &is_prepared).unwrap();
        assert_eq!(asked(base.path()), ["daemon-reload", "daemon-reload"]);
        assert_eq!(
            fs::read_to_string(&slices).unwrap(),
            "[Slice]\nMemoryMax=1088M\nTasksMax=72\n"
        );
    }

    #[test]
    fn a_slice_is_stopped_when_it_is_there_and_a_stop_that_hangs_is_an_error() {
        let base = tempfile::tempdir().unwrap();
        let systemd = Systemd::at(base.path());
        systemd.end_the_slice(7, PATIENCE).unwrap();
        installed(base.path(), "test \"$1\" = show && echo inactive");
        systemd.end_the_slice(7, PATIENCE).unwrap();
        let show = "show --property=ActiveState --value keel-panel-7.slice";
        assert_eq!(asked(base.path()), [show]);
        for (script, is_ended) in [
            ("test \"$1\" = show && echo active || exit 0", true),
            ("test \"$1\" = show && echo active || exit 5", true),
            ("test \"$1\" = show && echo active || exit 1", false),
            ("test \"$1\" = show && echo active || exec sleep 60", false),
        ] {
            installed(base.path(), script);
            let ended = systemd.end_the_slice(7, Duration::from_millis(200));
            assert_eq!(ended.is_ok(), is_ended, "{script}");
            assert_eq!(asked(base.path()), [show, "stop keel-panel-7.slice"]);
        }
    }

    #[test]
    fn a_slice_is_killed_when_it_is_there_and_one_that_went_meanwhile_is_no_error() {
        let base = tempfile::tempdir().unwrap();
        let systemd = Systemd::at(base.path());
        systemd.kill_the_slice(7).unwrap();
        let show = "show --property=ActiveState --value keel-panel-7.slice";
        let kill = "kill --signal=KILL keel-panel-7.slice";
        for (script, is_killed, told) in [
            ("echo inactive", true, &[show][..]),
            ("test \"$1\" != show || echo active", true, &[show, kill]),
            (
                "test \"$1\" = show || { rm \"$0\".active; exit 1; }\ntest -e \"$0\".active && echo active || echo inactive",
                true,
                &[show, kill, show],
            ),
            (
                "test \"$1\" = show && echo active",
                false,
                &[show, kill, show],
            ),
        ] {
            installed(base.path(), script);
            fs::write(base.path().join("usr/bin/systemctl.active"), "").unwrap();
            assert_eq!(systemd.kill_the_slice(7).is_ok(), is_killed, "{script}");
            assert_eq!(asked(base.path()), told, "{script}");
        }
    }
}
