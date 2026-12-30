use std::fs;
use std::path::Path;

use keel::prelude::*;
use sha2::{Digest, Sha256, Sha512};

use super::FakeJobs;
use crate::images::digest::Algorithm;
use crate::images::{JobKind, qcow2};

pub struct FakeImage {
    pub bytes: Vec<u8>,
    pub disk_mib: u64,
    algorithm: Algorithm,
}

impl FakeImage {
    pub fn new(content: &str, disk_mib: u64) -> Self {
        Self {
            bytes: content.as_bytes().to_vec(),
            disk_mib,
            algorithm: Algorithm::Sha256,
        }
    }

    pub fn known_by_sha512(self) -> Self {
        Self {
            algorithm: Algorithm::Sha512,
            ..self
        }
    }

    pub fn digest(&self) -> String {
        sum(self.algorithm, &self.bytes)
    }

    pub fn deliver(&self, jobs: &FakeJobs) -> usize {
        let mut finished = 0;
        for job in jobs.started() {
            let running = jobs
                .state(&job.id)
                .is_ok_and(|state| state.phase == JobPhase::Running);
            let Some(step) = JobKind::of(&job.id).filter(|_| running) else {
                continue;
            };
            self.write(step, &job);
            jobs.finish(&job.id, JobPhase::Succeeded);
            finished += 1;
        }
        finished
    }

    fn write(&self, step: JobKind, job: &AgentJob) {
        let file = |at: usize| -> &Path { &job.files[at].path };
        let written = match step {
            JobKind::ImageFetch => fs::write(file(0), &self.bytes),
            JobKind::ImageDigest => {
                let source = fs::read(file(0)).expect("the source of the job is there");
                let algorithm = [Algorithm::Sha256, Algorithm::Sha512]
                    .into_iter()
                    .find(|known| known.program() == job.args[3])
                    .expect("the job runs a program that sums up");
                fs::write(file(1), format!("{}  -\n", sum(algorithm, &source)))
            }
            JobKind::ImageInspect => {
                let format = &job.args[3];
                let report = json!({ "format": format, "virtual-size": self.disk_mib << 20 });
                fs::write(file(1), report.to_string())
            }
            JobKind::ImageConvert => fs::write(file(1), qcow2::blank(self.disk_mib << 20)),
        };
        written.expect("the result of the job is written");
    }
}

fn sum(algorithm: Algorithm, bytes: &[u8]) -> String {
    let digest = match algorithm {
        Algorithm::Sha256 => Sha256::digest(bytes).to_vec(),
        Algorithm::Sha512 => Sha512::digest(bytes).to_vec(),
    };
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
