use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};

use keel::prelude::*;
use keel::sdk::chrono::Utc;
use rustix::io::Errno;

use super::held;
use crate::errors::{ARGS, BUSY, EXEC_FAILED, EXISTS, IO, NOT_FOUND};

const ID_LIMIT: usize = 64;

#[derive(Clone, Default)]
pub struct FakeJobs(Arc<Mutex<BTreeMap<String, Entry>>>);

struct Entry {
    job: AgentJob,
    state: JobState,
    cancelled: bool,
}

impl FakeJobs {
    pub fn started(&self) -> Vec<AgentJob> {
        held(&self.0)
            .values()
            .map(|entry| entry.job.clone())
            .collect()
    }

    pub fn finish(&self, id: &str, phase: JobPhase) {
        match held(&self.0).get_mut(id) {
            Some(entry) => {
                let cancelled = phase == JobPhase::Cancelled;
                assert_eq!(
                    cancelled, entry.cancelled,
                    "the job {id} ends cancelled when it was asked to, and only then"
                );
                entry.state.phase = phase;
                entry.state.ended_at = Some(Utc::now());
            }
            None => panic!("the fake node has no job {id}"),
        }
    }

    fn on<T>(
        &self,
        id: &str,
        act: impl FnOnce(&mut Entry) -> Result<T, AgentOpError>,
    ) -> Result<T, AgentOpError> {
        named(id)?;
        match held(&self.0).get_mut(id) {
            Some(entry) => act(entry),
            None => Err(unknown(id)),
        }
    }
}

impl AgentJobs for FakeJobs {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        named(&job.id)?;
        plain(&job.program)?;
        for file in &job.files {
            plain(&file.path)?;
        }
        let mut jobs = held(&self.0);
        if let Some(known) = jobs.get(&job.id) {
            return if same(&known.job, job) {
                Ok(known.state.clone())
            } else {
                Err(AgentOpError::new(
                    EXISTS,
                    format!("another job of the product is known as {}", job.id),
                ))
            };
        }
        for file in &job.files {
            opened(file)?;
        }
        let state = JobState::new(JobPhase::Running, Utc::now());
        let entry = Entry {
            job: job.clone(),
            state: state.clone(),
            cancelled: false,
        };
        jobs.insert(job.id.clone(), entry);
        Ok(state)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.on(id, |entry| Ok(entry.state.clone()))
    }

    fn log(&self, id: &str, _: usize) -> Result<String, AgentOpError> {
        self.on(id, |_| Ok(String::new()))
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.on(id, |entry| {
            entry.cancelled |= entry.state.phase == JobPhase::Running;
            Ok(entry.state.clone())
        })
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        named(id)?;
        let mut jobs = held(&self.0);
        match jobs.get(id) {
            None => Err(unknown(id)),
            Some(entry) if entry.state.phase == JobPhase::Running => {
                Err(AgentOpError::new(BUSY, format!("the job {id} is running")))
            }
            Some(_) => {
                jobs.remove(id);
                Ok(())
            }
        }
    }
}

fn unknown(id: &str) -> AgentOpError {
    AgentOpError::new(NOT_FOUND, format!("the product has no job {id}"))
}

fn named(id: &str) -> Result<(), AgentOpError> {
    let valid = (1..=ID_LIMIT).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(AgentOpError::new(
            ARGS,
            format!(
                "{id:?} is not the id of a job: at most {ID_LIMIT} lowercase letters, digits and -, no - at either end"
            ),
        ))
    }
}

fn plain(path: &Path) -> Result<(), AgentOpError> {
    let valid = path.is_absolute()
        && path
            .to_str()
            .is_some_and(|text| !text.contains(char::is_control))
        && !path.components().any(|part| part == Component::ParentDir);
    if valid {
        Ok(())
    } else {
        Err(AgentOpError::new(
            ARGS,
            format!("{path:?} is not an absolute path without .. and control characters"),
        ))
    }
}

fn opened(file: &JobFile) -> Result<(), AgentOpError> {
    let path = &file.path;
    let failed = |key, error: &io::Error| AgentOpError::new(key, format!("{path:?}: {error}"));
    let regular = match fs::canonicalize(path).and_then(|real| Ok((fs::metadata(&real)?, real))) {
        Ok((found, real)) => {
            let kind = found.file_type();
            real == *path && (kind.is_file() || kind.is_block_device())
        }
        Err(error) => match Errno::from_io_error(&error) {
            Some(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => false,
            _ => return Err(failed(IO, &error)),
        },
    };
    if !regular {
        return Err(AgentOpError::new(
            ARGS,
            format!(
                "the file {path:?} of the job is not there, is reached through a link, or is neither a regular file nor a block device"
            ),
        ));
    }
    OpenOptions::new()
        .read(true)
        .write(file.mode == JobFileMode::ReadWrite)
        .open(path)
        .map(drop)
        .map_err(|error| failed(EXEC_FAILED, &error))
}

fn same(known: &AgentJob, asked: &AgentJob) -> bool {
    let secrets = |job: &AgentJob| -> Vec<String> {
        job.credentials
            .iter()
            .map(|secret| secret.name.clone())
            .collect()
    };
    known.program == asked.program
        && known.limits == asked.limits
        && known.args == asked.args
        && known.env == asked.env
        && known.user == asked.user
        && known.network == asked.network
        && known.files == asked.files
        && known.tool == asked.tool
        && known.folder == asked.folder
        && known.hosts == asked.hosts
        && secrets(known) == secrets(asked)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::time::Duration;

    use super::*;

    fn job(program: &str) -> AgentJob {
        let limits = JobLimits::new(1 << 30, Duration::from_secs(60));
        AgentJob::new("copy-1", program, limits)
    }

    #[test]
    fn a_job_runs_until_the_test_ends_it_and_a_repeated_start_answers_its_state() {
        let jobs = FakeJobs::default();
        let job = job("/usr/bin/cp").args(["a", "b"]);
        assert_eq!(jobs.start(&job).unwrap().phase, JobPhase::Running);
        assert_eq!(jobs.forget("copy-1").unwrap_err().key(), "host.error.busy");
        jobs.finish("copy-1", JobPhase::Failed);
        assert_eq!(jobs.start(&job).unwrap().phase, JobPhase::Failed);
        assert_eq!(jobs.cancel("copy-1").unwrap().phase, JobPhase::Failed);
        let other = job.clone().args(["c"]);
        assert_eq!(jobs.start(&other).unwrap_err().key(), "host.error.exists");
        assert_eq!(jobs.started().len(), 1);
        jobs.forget("copy-1").unwrap();
        assert_eq!(
            jobs.state("copy-1").unwrap_err().key(),
            "host.error.not_found"
        );
    }

    #[test]
    fn a_job_asked_to_cancel_runs_until_it_ends_cancelled() {
        let jobs = FakeJobs::default();
        jobs.start(&job("/usr/bin/cp")).unwrap();
        assert_eq!(jobs.cancel("copy-1").unwrap().phase, JobPhase::Running);
        assert_eq!(jobs.forget("copy-1").unwrap_err().key(), "host.error.busy");
        jobs.finish("copy-1", JobPhase::Cancelled);
        assert_eq!(jobs.state("copy-1").unwrap().phase, JobPhase::Cancelled);
    }

    #[test]
    fn a_job_is_refused_a_program_without_a_path_and_a_file_the_agent_would_not_hand_over() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("above")).unwrap();
        fs::write(root.join("above/disk"), "a disk").unwrap();
        symlink(root.join("above"), root.join("link")).unwrap();
        let jobs = FakeJobs::default();
        let mut refused = vec![job("cp"), job("/usr/../bin/cp")];
        for name in ["absent", "above", "link/disk", "above/disk/deeper"] {
            let path = root.join(name);
            refused.push(job("/usr/bin/cp").file("disk", path, JobFileMode::ReadOnly));
        }
        for job in refused {
            let error = jobs.start(&job).unwrap_err();
            assert_eq!(error.key(), "host.error.args", "{job:?}");
        }
        assert!(jobs.started().is_empty());
        let disk = root.join("above/disk");
        let taken = job("/usr/bin/cp").file("disk", &disk, JobFileMode::ReadWrite);
        if fs::metadata(&disk).unwrap().uid() != 0 {
            fs::set_permissions(&disk, fs::Permissions::from_mode(0o400)).unwrap();
            let error = jobs.start(&taken).unwrap_err();
            assert_eq!(error.key(), "host.error.exec_failed");
            fs::set_permissions(&disk, fs::Permissions::from_mode(0o600)).unwrap();
        }
        jobs.start(&taken).unwrap();
        fs::remove_file(disk).unwrap();
        assert_eq!(jobs.start(&taken).unwrap().phase, JobPhase::Running);
    }
}
