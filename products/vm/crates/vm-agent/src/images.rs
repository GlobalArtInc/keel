mod bench;
pub(crate) mod digest;
mod failure;
pub(crate) mod qcow2;
mod record;
mod refusal;
mod report;
pub mod url;

use std::cmp::Reverse;
use std::fs::File;
use std::io;
use std::net::IpAddr;
use std::os::unix::fs::MetadataExt;
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::chrono::{TimeDelta, Utc};
use rustix::fs::Mode;

use self::bench::Bench;
use self::digest::Digest;
use self::record::{Found, Order, Record, Records};
use self::refusal::Refusal;
use crate::errors::{
    BUSY, EXISTS, IMAGE_INTERRUPTED, IO, NOT_FOUND, POLICY, UNAVAILABLE, of_a_job,
};
use crate::fetch::Request;
use crate::files::{names, sync_directory, unlink};
use crate::job_id;
use crate::policy::NodePolicy;
use crate::volumes::{Storage, failed, published};
use crate::{Parts, ops};

const AT_ONCE: usize = 4;
const SHARE_OF_THE_ROOM: u64 = 5;
const MIB: u64 = 1 << 20;
const BLOCK: u64 = 512;
const ASKED_EVERY: Duration = Duration::from_millis(20);
const KEPT: TimeDelta = TimeDelta::days(7);
const SWEEP_LIMIT: usize = 16;
const LISTED: usize = 1024;
const READ_BY_ALL: Mode = Mode::RUSR.union(Mode::RGRP).union(Mode::ROTH);
const STEPS: [JobKind; 4] = [
    JobKind::ImageFetch,
    JobKind::ImageDigest,
    JobKind::ImageInspect,
    JobKind::ImageConvert,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum ImageFormat {
    Qcow2,
    Raw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "kebab-case")]
pub enum JobKind {
    ImageFetch,
    ImageDigest,
    ImageInspect,
    ImageConvert,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub enum WorkEnd {
    Published,
    Cancelled,
    Refused { key: String, detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct WorkState {
    pub work: Id,
    pub storage: String,
    pub digest: String,
    pub step: JobKind,
    pub job: Option<JobState>,
    pub written_bytes: Option<u64>,
    pub end: Option<WorkEnd>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct WorksFound {
    pub works: Vec<WorkState>,
    pub whole: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ImageInfo {
    pub digest: String,
    pub disk_mib: u64,
    pub used_mib: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub struct ImagesFound {
    pub images: Vec<ImageInfo>,
    pub broken: Vec<String>,
    pub whole: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Later {
    Digest,
    Inspect,
    Convert,
}

pub(crate) struct Wanted<'a> {
    pub(crate) storage: &'a str,
    pub(crate) url: &'a str,
    pub(crate) addresses: &'a [IpAddr],
    pub(crate) digest: &'a str,
    pub(crate) format: ImageFormat,
}

pub(crate) struct Works<'a> {
    ports: &'a ops::image::Ports,
    parts: &'a Parts,
    policy: &'a NodePolicy,
    jobs: &'a dyn AgentJobs,
    records: Records,
}

impl ImageFormat {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2",
            Self::Raw => "raw",
        }
    }
}

impl JobKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ImageFetch => "image-fetch",
            Self::ImageDigest => "image-digest",
            Self::ImageInspect => "image-inspect",
            Self::ImageConvert => "image-convert",
        }
    }

    #[cfg(feature = "testing")]
    pub(crate) fn of(job: &str) -> Option<Self> {
        STEPS.into_iter().find(|step| job.ends_with(step.name()))
    }
}

impl Later {
    fn kind(self) -> JobKind {
        match self {
            Self::Digest => JobKind::ImageDigest,
            Self::Inspect => JobKind::ImageInspect,
            Self::Convert => JobKind::ImageConvert,
        }
    }

    fn after(self) -> JobKind {
        match self {
            Self::Digest => JobKind::ImageFetch,
            Self::Inspect => JobKind::ImageDigest,
            Self::Convert => JobKind::ImageInspect,
        }
    }
}

impl WorkEnd {
    fn refuses(&self) -> AgentOpError {
        match self {
            Self::Published => AgentOpError::new(EXISTS, "the image of the work is published"),
            Self::Cancelled => AgentOpError::new(IMAGE_INTERRUPTED, "the work was cancelled"),
            Self::Refused { key, detail } => AgentOpError::new(key, detail.clone()),
        }
    }
}

impl Wanted<'_> {
    fn is(&self, order: &Order) -> bool {
        self.storage == order.storage
            && self.digest == order.digest.as_str()
            && self.format == order.format
    }
}

impl<'a> Works<'a> {
    pub(crate) fn of(parts: &'a Parts, policy: &'a NodePolicy, jobs: &'a dyn AgentJobs) -> Self {
        Self {
            ports: &parts.image,
            parts,
            policy,
            jobs,
            records: Records::of(policy),
        }
    }

    pub(crate) fn fetch(&self, id: Id, wanted: &Wanted<'_>) -> Result<(), AgentOpError> {
        let request = Request::of(
            wanted.url,
            wanted.addresses,
            &self.policy.images,
            &self.ports.own_addresses,
        )?;
        let digest = Digest::of("digest", wanted.digest)?;
        Storage::open(self.policy, wanted.storage)?;
        self.sweep();
        let most_bytes = match self.records.known(id)? {
            Some(known) => {
                let order = going(&known)?;
                if !wanted.is(order) {
                    return Err(AgentOpError::new(EXISTS, "the work is on another image"));
                }
                if order.step != JobKind::ImageFetch || self.begun(id, order)? {
                    return Ok(());
                }
                self.settled(id, order, self.most_bytes(wanted.storage)?)?
            }
            None => {
                self.admit()?;
                self.most_bytes(wanted.storage)??
            }
        };
        let order = Order {
            storage: wanted.storage.to_owned(),
            digest,
            format: wanted.format,
            step: JobKind::ImageFetch,
            boot: self
                .parts
                .facts
                .boot_id()
                .ok_or_else(|| AgentOpError::new(IO, "the boot of the node has no id"))?,
            most_bytes,
        };
        self.records
            .write(&Record::new(id, Some(order.clone()), None))?;
        self.launch(id, &order, |bench| {
            bench.fetching(
                &request,
                order.most_bytes,
                self.ports.authorities.as_deref(),
            )
        })
    }

    pub(crate) fn follow(&self, id: Id, step: Later) -> Result<(), AgentOpError> {
        let record = self.records.known(id)?.ok_or_else(missing)?;
        let mut order = going(&record)?.clone();
        if order.step == step.kind() {
            if self.begun(id, &order)? {
                return Ok(());
            }
            self.settled(id, &order, self.of_this_boot(&order))?;
        } else if order.step == step.after() {
            self.settled(id, &order, self.judged(id, &order)?)?;
            if step == Later::Convert {
                order.most_bytes = self.settled(id, &order, self.most_bytes(&order.storage)?)?;
            }
            order.step = step.kind();
            self.records
                .write(&Record::new(id, Some(order.clone()), None))?;
        } else {
            return Err(AgentOpError::new(
                EXISTS,
                format!(
                    "the work is at {} and {} comes after {}",
                    order.step.name(),
                    step.kind().name(),
                    step.after().name()
                ),
            ));
        }
        self.launch(id, &order, |bench| bench.following(step, &order))
    }

    pub(crate) fn publish(&self, id: Id) -> Result<ImageInfo, AgentOpError> {
        let record = self.records.known(id)?.ok_or_else(missing)?;
        let order = match &record.end {
            Some(WorkEnd::Published) => record.order.as_ref().ok_or_else(missing)?,
            _ => going(&record)?,
        };
        let storage = Storage::open(self.policy, &order.storage)?;
        let images = storage.images().map_err(|error| failed(&error))?;
        let placed = || image(&images, &order.digest).map_err(|error| failed(&error));
        if record.end.is_some() {
            return placed()?.ok_or_else(|| {
                AgentOpError::new(NOT_FOUND, "the image was published and is gone since")
            });
        }
        if order.step != JobKind::ImageConvert {
            return Err(AgentOpError::new(
                EXISTS,
                format!("the work is at {} still", order.step.name()),
            ));
        }
        if placed()?.is_some() {
            sync_directory(&images).map_err(|error| failed(&error))?;
        } else {
            self.settled(id, order, self.judged(id, order)?)?;
            let done = Bench::of(&storage, id)
                .publish(&images, order, self.policy.limits.disk_mib)
                .map_err(|error| failed(&error))?;
            self.settled(id, order, done)?;
        }
        let published = placed()?.ok_or_else(|| {
            AgentOpError::new(IO, "the storage: the image is not where it was put")
        })?;
        self.end(id, order, WorkEnd::Published, self.ports.patience)?;
        Ok(published)
    }

    pub(crate) fn cancel(&self, id: Id) -> Result<(), AgentOpError> {
        let cancelled = |order| Record::new(id, order, Some(WorkEnd::Cancelled));
        match self.records.read(id)? {
            Found::Absent => self.records.write(&cancelled(None)),
            Found::Kept(Record { order, end, .. }) => {
                if end.is_none() {
                    self.records.write(&cancelled(order.clone()))?;
                }
                match order {
                    Some(order) => self.cleared(id, &order.storage, self.ports.patience),
                    None => Ok(()),
                }
            }
            Found::Damaged(reason) => {
                tracing::warn!(work = %id, reason, "the record of a work on an image cannot be read, the work is cancelled");
                for storage in self.policy.storages.keys() {
                    self.cleared(id, storage, self.ports.patience)?;
                }
                self.records.write(&cancelled(None))
            }
        }
    }

    pub(crate) fn state(&self, id: Id) -> Result<WorkState, AgentOpError> {
        let record = self.records.known(id)?.ok_or_else(missing)?;
        self.seen(record)?.ok_or_else(missing)
    }

    pub(crate) fn list(&self) -> Result<WorksFound, AgentOpError> {
        let mut records = Vec::new();
        for id in self.records.ids()? {
            match self.records.read(id)? {
                Found::Kept(record) => records.push(record),
                Found::Absent => {}
                Found::Damaged(reason) => {
                    tracing::warn!(work = %id, reason, "the record of a work on an image cannot be read, the work is not listed");
                }
            }
        }
        records.sort_by_key(|record| (record.end.is_some(), Reverse(record.id)));
        let whole = records.len() <= LISTED;
        let works = records
            .into_iter()
            .take(LISTED)
            .filter_map(|record| self.seen(record).transpose())
            .collect::<Result<_, _>>()?;
        Ok(WorksFound { works, whole })
    }

    fn seen(&self, record: Record) -> Result<Option<WorkState>, AgentOpError> {
        let Record { id, order, end, .. } = record;
        let Some(order) = order else {
            return Ok(None);
        };
        let (job, written_bytes) = if end.is_none() {
            (self.job(id, order.step)?, self.written(id, &order))
        } else {
            (None, None)
        };
        Ok(Some(WorkState {
            work: id,
            storage: order.storage,
            digest: order.digest.into(),
            step: order.step,
            job,
            written_bytes,
            end,
        }))
    }

    fn written(&self, id: Id, order: &Order) -> Option<u64> {
        let written = Storage::open(self.policy, &order.storage).and_then(|storage| {
            Bench::of(&storage, id)
                .written(order.step)
                .map_err(|error| failed(&error))
        });
        written.unwrap_or_else(|error| {
            tracing::warn!(work = %id, %error, "how much of an image is there is not known");
            None
        })
    }

    fn launch(
        &self,
        id: Id,
        order: &Order,
        built: impl FnOnce(&Bench<'_>) -> AgentJob,
    ) -> Result<(), AgentOpError> {
        let storage = Storage::open(self.policy, &order.storage)?;
        let bench = Bench::of(&storage, id);
        bench.prepared(order.step).map_err(|error| failed(&error))?;
        match self.jobs.start(&built(&bench)) {
            Ok(_) => Ok(()),
            Err(error) if error.key() == UNAVAILABLE => {
                let refusal = Refusal::new(UNAVAILABLE, not_run(&error).detail());
                self.settled(id, order, Err(refusal))
            }
            Err(error) => Err(not_run(&error)),
        }
    }

    fn begun(&self, id: Id, order: &Order) -> Result<bool, AgentOpError> {
        match self.job(id, order.step)? {
            None => Ok(false),
            Some(state) if state.phase != JobPhase::Lost => Ok(true),
            Some(_) => {
                self.settled(id, order, self.of_this_boot(order))?;
                match self.jobs.forget(&job_id(id, order.step.name())) {
                    Err(error) if error.key() != NOT_FOUND => Err(not_run(&error)),
                    _ => Ok(false),
                }
            }
        }
    }

    fn judged(&self, id: Id, order: &Order) -> Result<Result<(), Refusal>, AgentOpError> {
        if let Err(refusal) = self.of_this_boot(order) {
            return Ok(Err(refusal));
        }
        let Some(state) = self.job(id, order.step)? else {
            return Ok(Err(interrupted("the node does not know the job any more")));
        };
        match state.phase {
            JobPhase::Running => Err(AgentOpError::new(
                BUSY,
                format!("{} is still at work", order.step.name()),
            )),
            JobPhase::Succeeded => {
                let storage = Storage::open(self.policy, &order.storage)?;
                Bench::of(&storage, id)
                    .delivered(order, self.policy.limits.disk_mib)
                    .map_err(|error| failed(&error))
            }
            _ => {
                let scarce = order.most_bytes < self.policy.images.size_mib * MIB;
                Ok(Err(failure::explained(
                    order.step,
                    &state,
                    order.most_bytes,
                    scarce,
                )))
            }
        }
    }

    fn of_this_boot(&self, order: &Order) -> Result<(), Refusal> {
        if self.parts.facts.boot_id().as_ref() == Some(&order.boot) {
            Ok(())
        } else {
            Err(interrupted("the node was started anew in the middle of it"))
        }
    }

    fn settled<T>(
        &self,
        id: Id,
        order: &Order,
        judged: Result<T, Refusal>,
    ) -> Result<T, AgentOpError> {
        match judged {
            Ok(passed) => Ok(passed),
            Err(refusal) => {
                let end = WorkEnd::Refused {
                    key: refusal.key.to_owned(),
                    detail: refusal.detail.clone(),
                };
                self.end(id, order, end, Duration::ZERO)?;
                Err(refusal.into())
            }
        }
    }

    fn end(
        &self,
        id: Id,
        order: &Order,
        end: WorkEnd,
        patience: Duration,
    ) -> Result<(), AgentOpError> {
        self.records
            .write(&Record::new(id, Some(order.clone()), Some(end)))?;
        if let Err(error) = self.cleared(id, &order.storage, patience) {
            tracing::warn!(work = %id, %error, "the files of a work that ended stay until the next one begins");
        }
        Ok(())
    }

    fn cleared(&self, id: Id, storage: &str, patience: Duration) -> Result<(), AgentOpError> {
        let until = Instant::now() + patience;
        for step in STEPS {
            self.forgotten(id, step, until)?;
        }
        let storage = Storage::open(self.policy, storage)?;
        Bench::of(&storage, id)
            .removed()
            .map_err(|error| failed(&error))
    }

    fn forgotten(&self, id: Id, step: JobKind, until: Instant) -> Result<(), AgentOpError> {
        let job = job_id(id, step.name());
        let mut asked = false;
        loop {
            match self.jobs.forget(&job) {
                Err(error) if error.key() == BUSY && !asked => {
                    self.jobs.cancel(&job).map_err(|error| not_run(&error))?;
                    asked = true;
                }
                Err(error) if error.key() == BUSY && Instant::now() < until => {
                    thread::sleep(ASKED_EVERY);
                }
                Err(error) if error.key() == NOT_FOUND => return Ok(()),
                outcome => return outcome.map_err(|error| not_run(&error)),
            }
        }
    }

    fn job(&self, id: Id, step: JobKind) -> Result<Option<JobState>, AgentOpError> {
        match self.jobs.state(&job_id(id, step.name())) {
            Ok(state) => Ok(Some(state)),
            Err(error) if error.key() == NOT_FOUND => Ok(None),
            Err(error) => Err(not_run(&error)),
        }
    }

    fn admit(&self) -> Result<(), AgentOpError> {
        let mut unfinished = 0;
        for id in self.records.ids()? {
            if let Found::Kept(Record {
                order: Some(_),
                end: None,
                ..
            }) = self.records.read(id)?
            {
                unfinished += 1;
            }
        }
        if unfinished < AT_ONCE {
            Ok(())
        } else {
            Err(AgentOpError::new(
                BUSY,
                format!("{AT_ONCE} works on images are not over yet, and the node keeps no more"),
            ))
        }
    }

    fn most_bytes(&self, storage: &str) -> Result<Result<u64, Refusal>, AgentOpError> {
        let path = self.policy.storage(storage)?;
        let room = self.parts.facts.storage(path).free_mib / SHARE_OF_THE_ROOM;
        Ok(match room.min(self.policy.images.size_mib) {
            0 => Err(failure::full()),
            most => Ok(most * MIB),
        })
    }

    fn sweep(&self) {
        let ids = match self.records.ids() {
            Ok(ids) => ids,
            Err(error) => {
                tracing::warn!(%error, "the works on images are not looked through");
                return;
            }
        };
        let mut left = SWEEP_LIMIT;
        for id in ids {
            if left == 0 {
                return;
            }
            match self.expired(id) {
                Ok(false) => {}
                Ok(true) => left -= 1,
                Err(error) => {
                    left -= 1;
                    tracing::warn!(work = %id, %error, "what an old work on an image left stays");
                }
            }
        }
    }

    fn expired(&self, id: Id) -> Result<bool, AgentOpError> {
        let Some(Record { order, end, at, .. }) = self.records.known(id)? else {
            return Ok(false);
        };
        let old = Utc::now() - at > KEPT;
        match (order, end) {
            (Some(order), None) if old => {
                self.end(id, &order, WorkEnd::Cancelled, Duration::ZERO)?;
                Ok(true)
            }
            (Some(order), Some(_)) if self.left(id, &order)? => {
                self.cleared(id, &order.storage, Duration::ZERO)?;
                Ok(true)
            }
            (_, Some(_)) if old => {
                self.records.remove(id)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn left(&self, id: Id, order: &Order) -> Result<bool, AgentOpError> {
        match Storage::open(self.policy, &order.storage) {
            Ok(storage) => Bench::of(&storage, id)
                .left()
                .map_err(|error| failed(&error)),
            Err(error) if error.key() == POLICY => Ok(false),
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn discard(
    policy: &NodePolicy,
    storage: &str,
    digest: &str,
) -> Result<(), AgentOpError> {
    let digest = Digest::of("digest", digest)?;
    let storage = Storage::open(policy, storage)?;
    storage
        .images()
        .and_then(|images| {
            unlink(&images, digest.file())?;
            sync_directory(&images)
        })
        .map_err(|error| failed(&error))
}

pub(crate) fn list(policy: &NodePolicy, storage: &str) -> Result<ImagesFound, AgentOpError> {
    let storage = Storage::open(policy, storage)?;
    let images = storage.images().map_err(|error| failed(&error))?;
    let mut digests: Vec<Digest> = names(&images)
        .map_err(|error| failed(&error))?
        .iter()
        .filter_map(|name| Digest::of_file(name))
        .collect();
    digests.sort_unstable_by(|one, other| one.as_str().cmp(other.as_str()));
    let mut found = ImagesFound {
        whole: digests.len() <= LISTED,
        ..ImagesFound::default()
    };
    for digest in digests.into_iter().take(LISTED) {
        match image(&images, &digest) {
            Ok(Some(image)) => found.images.push(image),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(digest = digest.as_str(), %error, "an image of the storage cannot be used");
                found.broken.push(digest.into());
            }
        }
    }
    Ok(found)
}

fn image(images: &File, digest: &Digest) -> io::Result<Option<ImageInfo>> {
    let Some(file) = published(images, digest)? else {
        return Ok(None);
    };
    let bytes = qcow2::disk_bytes(&file)?
        .map_err(|why| io::Error::other(format!("the image is not one the node made: {why}")))?;
    Ok(Some(ImageInfo {
        digest: digest.as_str().to_owned(),
        disk_mib: bytes.div_ceil(MIB),
        used_mib: (file.metadata()?.blocks() * BLOCK).div_ceil(MIB),
    }))
}

fn going(record: &Record) -> Result<&Order, AgentOpError> {
    match (&record.order, &record.end) {
        (_, Some(end)) => Err(end.refuses()),
        (Some(order), None) => Ok(order),
        (None, None) => Err(missing()),
    }
}

fn missing() -> AgentOpError {
    AgentOpError::new(NOT_FOUND, "the node knows no such work on an image")
}

fn interrupted(why: &str) -> Refusal {
    Refusal::new(
        IMAGE_INTERRUPTED,
        format!("{why}, a new work begins from the start"),
    )
}

fn not_run(error: &AgentOpError) -> AgentOpError {
    tracing::warn!(
        key = error.key(),
        detail = error.detail(),
        "the job of a work on an image"
    );
    AgentOpError::new(
        of_a_job(error.key()),
        "the node cannot run or ask the job of the work",
    )
}

#[cfg(all(test, feature = "testing"))]
mod tests;
