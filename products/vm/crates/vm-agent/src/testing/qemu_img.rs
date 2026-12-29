use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use keel::prelude::*;

use super::FakeJobs;
use crate::volumes::qcow2;

const PROGRAM: &str = "/usr/bin/qemu-img";

pub(crate) struct WithQemuImg(pub(crate) FakeJobs);

pub fn blank_disk(size_mib: u64) -> Vec<u8> {
    qcow2::blank(size_mib << 20)
}

impl AgentJobs for WithQemuImg {
    fn start(&self, job: &AgentJob) -> Result<JobState, AgentOpError> {
        let known = self.0.state(&job.id).is_ok();
        let state = self.0.start(job)?;
        if known || job.program != Path::new(PROGRAM) {
            return Ok(state);
        }
        let [
            "create" | "resize",
            "-q",
            "-f",
            "qcow2",
            "/proc/self/fd/3",
            bytes,
        ] = job.args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        else {
            return Ok(state);
        };
        let bytes = bytes.parse().expect("a size in bytes");
        let mut disk = OpenOptions::new()
            .write(true)
            .open(&job.files[0].path)
            .expect("the disk handed to the job");
        let shaped = if job.args[0] == "create" {
            disk.write_all(&qcow2::blank(bytes))
        } else {
            qcow2::resize(&disk, bytes)
        };
        shaped.expect("the disk is written");
        self.0.finish(&job.id, JobPhase::Succeeded);
        self.0.state(&job.id)
    }

    fn state(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.state(id)
    }

    fn log(&self, id: &str, lines: usize) -> Result<String, AgentOpError> {
        self.0.log(id, lines)
    }

    fn cancel(&self, id: &str) -> Result<JobState, AgentOpError> {
        self.0.cancel(id)
    }

    fn forget(&self, id: &str) -> Result<(), AgentOpError> {
        self.0.forget(id)
    }
}
