use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use super::digest::Digest;
use super::record::Order;
use super::refusal::Refusal;
use super::{ImageFormat, JobKind, Later, READ_BY_ALL, interrupted, qcow2, report};
use crate::errors::{IMAGE_DAMAGED, IMAGE_DIGEST, IMAGE_SIZE};
use crate::fetch::Request;
use crate::files::{created, folder, kept, power, sealed, sync_directory, unlink};
use crate::job_id;
use crate::volumes::{Storage, WORK, single};

const SHELL: &str = "/bin/sh";
const SOURCE: &str = "source";
const DIGEST: &str = "digest";
const REPORT: &str = "report";
const RESULT: &str = "result";
const FILES: [&str; 4] = [SOURCE, DIGEST, REPORT, RESULT];
const WRITTEN_BY_ALL: Mode = READ_BY_ALL
    .union(Mode::WUSR)
    .union(Mode::WGRP)
    .union(Mode::WOTH);

const FETCHING: &str =
    "exec /usr/bin/curl --disable \"$@\" --config \"$CREDENTIALS_DIRECTORY/request\" >&3";
const DIGESTING: &str = "said=$(\"$1\" <&3) || exit $?; printf '%s\\n' \"$said\" >&4 || exit 122";
const INSPECTING: &str = "case $(/usr/bin/head -c 4 <&3 | /usr/bin/od -An -tx1 | /usr/bin/tr -d ' ') in 514649fb) found=qcow2;; *) found=raw;; esac; [ \"$found\" = \"$1\" ] || exit 120; said=$(/usr/bin/qemu-img info --output=json \"$2\") || exit $?; printf '%s\\n' \"$said\" >&4 || exit 122";
const CONVERTING: &str = "said=$(/usr/bin/qemu-img convert -q -O qcow2 \"$1\" /proc/self/fd/4 2>&1) || { code=$?; echo \"$said\" >&2; case $said in *'File too large'*) exit 121;; *'No space left on device'*) exit 122;; esac; exit \"$code\"; }; /usr/bin/sync /proc/self/fd/4 || exit 122";

const MIB: u64 = 1 << 20;
const FETCH_MEMORY: u64 = 256 * MIB;
const DIGEST_MEMORY: u64 = 128 * MIB;
const INSPECT_MEMORY: u64 = 512 * MIB;
const CONVERT_MEMORY: u64 = 1024 * MIB;
const LONG: Duration = Duration::from_secs(2 * 60 * 60);
const SHORT: Duration = Duration::from_secs(60);
const TASKS: u32 = 64;
const ONE_PROCESSOR: u32 = 100;
const SMALL_FILE: u64 = MIB;
const REPORT_LIMIT: u64 = 64 * 1024;
const DIGEST_LIMIT: u64 = 256;
const OF_THE_INPUT: &str = "  -\n";

pub(super) struct Bench<'a> {
    storage: &'a Storage,
    id: Id,
}

impl<'a> Bench<'a> {
    pub(super) fn of(storage: &'a Storage, id: Id) -> Self {
        Self { storage, id }
    }

    pub(super) fn prepared(&self, step: JobKind) -> io::Result<()> {
        let dir = kept(&self.storage.work()?, &self.name(), Mode::RWXU)?;
        if step == JobKind::ImageInspect {
            let source = single(&dir, SOURCE, OFlags::RDONLY)?.ok_or(Errno::NOENT)?;
            opened_to(&source, READ_BY_ALL)?;
        }
        let output = output(step);
        unlink(&dir, output)?;
        let made = created(&dir, output)?;
        if step == JobKind::ImageConvert {
            opened_to(&made, WRITTEN_BY_ALL)?;
        }
        Ok(())
    }

    pub(super) fn fetching(
        &self,
        request: &Request,
        most_bytes: u64,
        authorities: Option<&Path>,
    ) -> AgentJob {
        let limits = JobLimits::new(FETCH_MEMORY, LONG)
            .tasks(TASKS)
            .cpu_percent(ONE_PROCESSOR)
            .file_size(most_bytes);
        let mut job = self
            .shell(JobKind::ImageFetch, limits, FETCHING)
            .args(["--silent", "--show-error", "--fail"])
            .args(["--location", "--max-redirs", "0"])
            .args(["--proto", "=https", "--proto-redir", "=https", "--tlsv1.2"])
            .args(["--noproxy", "*", "--globoff", "--path-as-is"])
            .args(["--connect-timeout", "15"])
            .args(["--speed-limit", "10240", "--speed-time", "60"])
            .args(["--max-filesize".to_owned(), most_bytes.to_string()]);
        if let Some(authorities) = authorities {
            job = job.args(["--cacert".to_owned(), authorities.display().to_string()]);
        }
        job.network(JobNetwork::Only(request.addresses().to_vec()))
            .credential("request", request.config())
            .file(SOURCE, self.path(SOURCE), JobFileMode::ReadWrite)
    }

    pub(super) fn following(&self, step: Later, order: &Order) -> AgentJob {
        match step {
            Later::Digest => {
                let limits = JobLimits::new(DIGEST_MEMORY, LONG)
                    .tasks(TASKS)
                    .cpu_percent(ONE_PROCESSOR)
                    .file_size(SMALL_FILE);
                self.on_the_source(step, limits, DIGESTING)
                    .args([order.digest.algorithm().program()])
            }
            Later::Inspect => {
                let limits = JobLimits::new(INSPECT_MEMORY, SHORT)
                    .tasks(TASKS)
                    .cpu_percent(ONE_PROCESSOR)
                    .file_size(SMALL_FILE);
                self.on_the_source(step, limits, INSPECTING)
                    .args([order.format.name(), named(order.format)])
            }
            Later::Convert => {
                let limits = JobLimits::new(CONVERT_MEMORY, LONG)
                    .tasks(TASKS)
                    .cpu_percent(2 * ONE_PROCESSOR)
                    .file_size(order.most_bytes);
                self.on_the_source(step, limits, CONVERTING)
                    .args([named(order.format)])
            }
        }
    }

    pub(super) fn delivered(
        &self,
        order: &Order,
        most_disk_mib: u64,
    ) -> io::Result<Result<(), Refusal>> {
        let output = output(order.step);
        let Some(file) = self.file(output)? else {
            return Ok(Err(interrupted(
                "the file the last job wrote is not there any more",
            )));
        };
        Ok(match order.step {
            JobKind::ImageFetch | JobKind::ImageConvert => Ok(()),
            JobKind::ImageDigest => summed(text(&file, DIGEST_LIMIT)?, &order.digest),
            JobKind::ImageInspect => match text(&file, REPORT_LIMIT)? {
                Some(told) => report::judged(&told, order.format, most_disk_mib),
                None => Err(Refusal::new(
                    IMAGE_DAMAGED,
                    "qemu-img says more about the image than the 64 KiB the node reads",
                )),
            },
        })
    }

    pub(super) fn publish(
        &self,
        images: &File,
        order: &Order,
        most_disk_mib: u64,
    ) -> io::Result<Result<(), Refusal>> {
        let dir = self.dir()?.ok_or(Errno::NOENT)?;
        let result = single(&dir, RESULT, OFlags::RDONLY)?.ok_or(Errno::NOENT)?;
        sealed(&result, READ_BY_ALL)?;
        let bytes = match qcow2::disk_bytes(&result)? {
            Ok(bytes) => bytes,
            Err(why) => {
                return Ok(Err(Refusal::new(
                    IMAGE_DAMAGED,
                    format!("the converted image is not one the node takes: {why}"),
                )));
            }
        };
        if bytes.div_ceil(MIB) > most_disk_mib {
            return Ok(Err(Refusal::new(
                IMAGE_SIZE,
                format!(
                    "limits.disk_mib: the disk of the converted image is bigger than the {most_disk_mib} MiB the node allows"
                ),
            )));
        }
        power::step("rename")?;
        rustix::fs::renameat_with(
            &dir,
            RESULT,
            images,
            order.digest.file(),
            RenameFlags::NOREPLACE,
        )?;
        sync_directory(images)?;
        sync_directory(&dir)?;
        Ok(Ok(()))
    }

    pub(super) fn written(&self, step: JobKind) -> io::Result<Option<u64>> {
        self.file(output(step))?
            .map(|file| Ok(file.metadata()?.len()))
            .transpose()
    }

    pub(super) fn left(&self) -> io::Result<bool> {
        Ok(self.dir()?.is_some())
    }

    pub(super) fn removed(&self) -> io::Result<()> {
        let work = self.storage.work()?;
        let Some(dir) = folder(&work, self.name())? else {
            return Ok(());
        };
        for name in FILES {
            unlink(&dir, name)?;
        }
        power::step("remove the directory")?;
        match rustix::fs::unlinkat(&work, self.name(), AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => sync_directory(&work),
            Err(error) => Err(error.into()),
        }
    }

    fn on_the_source(&self, step: Later, limits: JobLimits, script: &str) -> AgentJob {
        let output = output(step.kind());
        self.shell(step.kind(), limits, script)
            .file(SOURCE, self.path(SOURCE), JobFileMode::ReadOnly)
            .file(output, self.path(output), JobFileMode::ReadWrite)
    }

    fn shell(&self, step: JobKind, limits: JobLimits, script: &str) -> AgentJob {
        AgentJob::new(job_id(self.id, step.name()), SHELL, limits)
            .args(["-c", script, step.name()])
            .env("LC_ALL", "C")
    }

    fn file(&self, name: &str) -> io::Result<Option<File>> {
        match self.dir()? {
            Some(dir) => single(&dir, name, OFlags::RDONLY),
            None => Ok(None),
        }
    }

    fn dir(&self) -> io::Result<Option<File>> {
        folder(&self.storage.work()?, self.name())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.storage.path().join(WORK).join(self.name()).join(name)
    }

    fn name(&self) -> String {
        self.id.to_string()
    }
}

fn output(step: JobKind) -> &'static str {
    match step {
        JobKind::ImageFetch => SOURCE,
        JobKind::ImageDigest => DIGEST,
        JobKind::ImageInspect => REPORT,
        JobKind::ImageConvert => RESULT,
    }
}

fn named(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Qcow2 => {
            r#"json:{"driver":"qcow2","backing":null,"file":{"driver":"file","filename":"/proc/self/fd/3"}}"#
        }
        ImageFormat::Raw => {
            r#"json:{"driver":"raw","file":{"driver":"file","filename":"/proc/self/fd/3"}}"#
        }
    }
}

fn summed(told: Option<Vec<u8>>, asked: &Digest) -> Result<(), Refusal> {
    let expected = format!("{}{OF_THE_INPUT}", asked.as_str());
    match told {
        Some(told) if told == expected.as_bytes() => Ok(()),
        Some(told) if told.len() == expected.len() => Err(Refusal::new(
            IMAGE_DIGEST,
            format!(
                "the file is not the one that was asked for: its {} is another",
                asked.algorithm().name()
            ),
        )),
        _ => Err(interrupted(
            "the job that was to sum the file up said nothing",
        )),
    }
}

fn opened_to(file: &File, mode: Mode) -> io::Result<()> {
    power::step("open the file to the job")?;
    Ok(rustix::fs::fchmod(file, mode)?)
}

fn text(file: &File, most: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    file.take(most + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= most).then_some(bytes))
}
