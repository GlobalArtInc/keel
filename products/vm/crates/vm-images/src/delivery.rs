use std::collections::HashSet;
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, ContextExt, TaskRunner};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskStop, tokio};
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::images::{ImageFormat, ImageInfo, ImagesFound, JobKind, WorkEnd, WorkState};
use keel_vm_agent::names::{
    IMAGE_DROP, IMAGE_LIST, IMAGE_PUBLISH, JOB_CANCEL, JOB_START, JOB_STATUS,
};
use keel_vm_agent::ops::image::{ImageDropArgs, ImageListArgs, ImagePublishArgs};
use keel_vm_agent::ops::job::{ImageJob, JobCancelArgs, JobStartArgs, JobStatusArgs};
use keel_vm_nodes::api::{NodeDirectory, Nodes, Remote};

use crate::api::{CopyState, Delivered, Delivery, Outside, Watch};
use crate::catalog::Catalog;
use crate::config::ImageConfig;
use crate::copy::{Attempt, Old};
use crate::outside::{Astray, Internet, Place, place_of};
use crate::record::{
    Answer, CANCELLED, CHANGE, Change, CopyChange, INTERRUPTED, NO_STORAGE, Spot, Stage, Verdict,
    at, is_being_dropped,
};
use crate::refresh::LEARN;
use crate::sums::{SUMS, latest};
use crate::{copy, image};

const DAMAGED: &str = "vm.image.error.damaged";
const DETACHED: &str = "vm.image.error.detached";
const DIGEST: &str = "vm.image.error.digest";
pub(crate) const UNKNOWN: &str = "vm.image.error.unknown";
const BUSY: &str = "host.error.busy";
const EXISTS: &str = "host.error.exists";
const NOT_FOUND: &str = "host.error.not_found";
const POLICY: &str = "host.error.policy";
const SECOND: Duration = Duration::from_secs(1);
const QUEUE: Duration = Duration::from_secs(5 * 60);
const FAREWELL: Duration = Duration::from_secs(10);
const FAREWELL_PATIENCE: Duration = Duration::from_secs(3);
const LOOKS: usize = 3;
const KEY_LIMIT: usize = 128;
const DETAIL_LIMIT: usize = 512;
const OF_AN_ADDRESS: &str = "://";

#[derive(Default)]
pub(crate) struct StoredDelivery {
    links: OnceLock<Links>,
    starting: Mutex<HashSet<Id>>,
}

pub(crate) struct Links {
    pub(crate) db: Db,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) runner: Arc<dyn TaskRunner>,
    pub(crate) directory: Arc<dyn NodeDirectory>,
    pub(crate) nodes: Arc<dyn Nodes>,
    outside: Arc<dyn Outside>,
    catalog: Arc<Catalog>,
    pub(crate) config: Arc<ImageConfig>,
}

struct Drive<'a> {
    links: &'a Links,
    starting: &'a Mutex<HashSet<Id>>,
    spot: Spot,
    remote: Remote,
    request: String,
    watch: &'a dyn Watch,
}

struct Turn<'a> {
    starting: &'a Mutex<HashSet<Id>>,
    work: Id,
}

struct Farewell(Instant);

enum Halt {
    Ended(Delivered),
    Refused(KeelError),
    Broken(KeelError),
}

type Step<T> = Result<T, Halt>;

impl From<KeelError> for Halt {
    fn from(error: KeelError) -> Self {
        Halt::Broken(error)
    }
}

impl Links {
    pub(crate) async fn latest(&self, image: &image::Model) -> Result<String, Astray> {
        let known = image.catalog.as_deref();
        let entry = known
            .and_then(|id| self.catalog.entry(id))
            .ok_or_else(|| Astray {
                key: SUMS,
                detail: "the catalogue has no such image any more".to_owned(),
                passes: false,
            })?;
        latest(
            self.outside.as_ref(),
            &self.config.networks,
            entry,
            &image.url,
        )
        .await
    }
}

impl StoredDelivery {
    pub(crate) fn attach(&self, ctx: &Context, catalog: Arc<Catalog>) -> Result<()> {
        let outside = ctx.require::<dyn Outside>().ok();
        let links = Links {
            db: ctx.db(),
            caller: ctx.require::<dyn Caller>()?,
            runner: ctx.require::<dyn TaskRunner>()?,
            directory: ctx.require::<dyn NodeDirectory>()?,
            nodes: ctx.require::<dyn Nodes>()?,
            outside: outside.unwrap_or_else(|| Arc::new(Internet)),
            catalog,
            config: ctx.config::<ImageConfig>()?,
        };
        self.links
            .set(links)
            .map_err(|_| KeelError::internal(DETACHED))
    }

    pub(crate) fn links(&self) -> Result<&Links> {
        self.links
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    pub(crate) async fn go_on(&self, spot: Spot, watch: &dyn Watch) -> Result<Delivered> {
        ended(self.drive(spot, watch)?.run(false).await)
    }

    pub(crate) async fn give_up(&self, spot: Spot) -> Result<()> {
        let watch = Farewell(Instant::now() + FAREWELL);
        match self.drive(spot, &watch)?.give_up().await {
            Ok(()) | Err(Halt::Ended(_)) => Ok(()),
            Err(Halt::Refused(error) | Halt::Broken(error)) => Err(error),
        }
    }

    pub(crate) async fn stumbled(&self, spot: Spot, error: &KeelError) -> Result<()> {
        let watch = Farewell(Instant::now() + FAREWELL);
        let reason = Change::Stumbled {
            error: named(error.key()),
            detail: detail_of(error),
        };
        self.drive(spot, &watch)?.change(reason).await?;
        Ok(())
    }

    fn drive<'a>(&'a self, spot: Spot, watch: &'a dyn Watch) -> Result<Drive<'a>> {
        let links = self.links()?;
        let request = Id::generate().to_string();
        Ok(Drive {
            links,
            starting: &self.starting,
            spot,
            remote: links.nodes.host(&spot.node, &request)?,
            request,
            watch,
        })
    }
}

#[async_trait]
impl Watch for Farewell {
    async fn stop(&self) -> Result<Option<TaskStop>> {
        Ok((Instant::now() >= self.0).then_some(TaskStop::Cancelled))
    }

    fn patience(&self) -> Option<Duration> {
        Some(FAREWELL_PATIENCE)
    }

    async fn written(&self, _: u64) {}
}

#[async_trait]
impl Delivery for StoredDelivery {
    async fn advance(
        &self,
        image: &Id,
        node: &Id,
        storage: &Id,
        watch: &dyn Watch,
    ) -> Result<Delivered> {
        let spot = Spot {
            image: *image,
            node: *node,
            storage: *storage,
        };
        ended(self.drive(spot, watch)?.run(true).await)
    }
}

fn ended(driven: Step<Delivered>) -> Result<Delivered> {
    match driven {
        Ok(delivered) | Err(Halt::Ended(delivered)) => Ok(delivered),
        Err(Halt::Refused(error) | Halt::Broken(error)) => Err(error),
    }
}

impl Drive<'_> {
    async fn run(&self, is_repeated: bool) -> Step<Delivered> {
        self.heed().await?;
        match self.copy().await? {
            None => self.claim().await?,
            Some(copy) if copy.has_failed() && !(is_repeated && copy.is(CopyState::Ready)) => {
                self.let_go(&copy).await?;
                if !is_repeated {
                    return Ok(Delivered::Gone);
                }
                self.claim().await?;
            }
            Some(_) => {}
        }
        loop {
            let Some(copy) = self.copy().await? else {
                return Ok(Delivered::Gone);
            };
            let is_enough = is_repeated && copy.is(CopyState::Ready);
            if copy.has_failed() && !is_enough {
                return Ok(failure(copy));
            }
            if let Some(old) = copy.numbers.old.as_ref().filter(|_| !is_enough) {
                self.shed(old).await?;
            } else if copy.is(CopyState::Dropping) {
                self.erase(&copy).await?;
            } else if is_enough || copy.is(CopyState::Ready) && copy.rests() {
                if let Some(ready) = self.confirm(&copy).await? {
                    return Ok(ready);
                }
            } else if let Some(attempt) = &copy.numbers.attempt {
                if copy.numbers.void {
                    self.cancel(&copy, attempt).await?;
                    let work = attempt.work;
                    self.change(Change::Void { work }).await?;
                    continue;
                }
                match self.push(&copy, attempt).await {
                    Ok(Some(ready)) if is_repeated || copy.digest.is_none() => return Ok(ready),
                    Ok(_) => {}
                    Err(Halt::Refused(error)) => self.refused(&copy, attempt, &error).await?,
                    Err(halt) => return Err(halt),
                }
            } else {
                self.claim().await?;
            }
            self.pause(self.links.config.poll()).await?;
        }
    }

    async fn give_up(&self) -> Step<()> {
        let Some(going) = self.copy().await?.filter(copy::Model::is_going) else {
            return Ok(());
        };
        self.change(Change::Failed {
            work: going.work(),
            error: CANCELLED.to_owned(),
            detail: None,
            held: true,
        })
        .await?;
        match self.copy().await? {
            Some(copy) if copy.has_failed() => self.let_go(&copy).await,
            _ => Ok(()),
        }
    }

    async fn let_go(&self, copy: &copy::Model) -> Step<()> {
        if let Some(old) = &copy.numbers.old {
            self.shed(old).await?;
        }
        if let Some(attempt) = &copy.numbers.attempt {
            self.cancel(copy, attempt).await?;
            self.change(Change::Failed {
                work: Some(attempt.work),
                error: copy.error.clone().unwrap_or_else(|| UNKNOWN.to_owned()),
                detail: copy.error_detail.clone(),
                held: false,
            })
            .await?;
        }
        Ok(())
    }

    async fn claim(&self) -> Step<()> {
        let is_begun = |copy: copy::Model| copy.is_going() && copy.numbers.target.is_some();
        let is_begun = self.copy().await?.is_some_and(is_begun);
        if let Some(refused) = self.unlearnt().await?
            && !is_begun
        {
            return self.fail(&refused).await;
        }
        let since = Instant::now();
        while self.change(Change::Claim).await? == Verdict::Wait {
            while self.waits_for_a_neighbour().await? {
                self.bear(since)?;
                self.pause(self.links.config.poll()).await?;
            }
        }
        Ok(())
    }

    async fn fail(&self, error: &KeelError) -> Step<()> {
        let (error, detail) = (named(error.key()), detail_of(error));
        let failed = Change::Failed {
            work: None,
            error: error.clone(),
            detail: detail.clone(),
            held: false,
        };
        let is_kept = self.change(failed).await? == Verdict::Kept;
        if is_kept && self.copy().await?.is_none() {
            return Err(Halt::Ended(Delivered::Failed { error, detail }));
        }
        Ok(())
    }

    async fn unlearnt(&self) -> Step<Option<KeelError>> {
        let image = self.image().await?;
        let of_the_catalogue =
            |image: &image::Model| image.catalog.is_some() && image.state == image::ACTIVE;
        let Some(image) = image.filter(of_the_catalogue) else {
            return Ok(None);
        };
        let digest = match self.persisted(|| self.links.latest(&image)).await {
            Ok(digest) => digest,
            Err(Halt::Refused(error)) => {
                let (key, detail) = (named(error.key()), detail_of(&error));
                tracing::warn!(
                    image = image.id,
                    key,
                    detail,
                    "the list of the sums of an image is not known"
                );
                return Ok(Some(error));
            }
            Err(halt) => return Err(halt),
        };
        let params = json!({ "image": image.id, "digest": digest, "refresh": false });
        self.call(LEARN, params).await?;
        Ok(None)
    }

    async fn waits_for_a_neighbour(&self) -> Step<bool> {
        let image = self.image().await?;
        let sum = image
            .filter(|image| image.state == image::ACTIVE)
            .and_then(|image| image.digest);
        match sum {
            Some(sum) => Ok(is_being_dropped(&self.links.db, &self.spot, &sum).await?),
            None => Ok(false),
        }
    }

    async fn confirm(&self, copy: &copy::Model) -> Step<Option<Delivered>> {
        let digest = copy.digest.clone().unwrap_or_default();
        let found = self.lying(&self.storage().await?).await?;
        if !found.whole || of_digest(found, &digest).is_some() {
            return Ok(Some(Delivered::Ready { digest }));
        }
        self.change(Change::Lost { digest }).await?;
        Ok(None)
    }

    async fn push(&self, copy: &copy::Model, attempt: &Attempt) -> Step<Option<Delivered>> {
        let work = attempt.work;
        let Some(told) = self.status(work).await? else {
            return self.begin(copy, attempt).await;
        };
        match &told.end {
            Some(WorkEnd::Refused { key, detail }) => {
                return Err(Halt::Refused(refusal(key, detail)));
            }
            Some(WorkEnd::Cancelled) => {
                return Err(Halt::Refused(refusal(
                    INTERRUPTED,
                    "the work was cancelled",
                )));
            }
            Some(WorkEnd::Published) => return self.publish(copy, attempt).await,
            None => {}
        }
        let state = stage_of(told.step);
        if copy.digest.is_none() && !copy.is(state.state()) {
            self.change(Change::Step { work, state }).await?;
        }
        if told.job.is_some_and(|job| job.phase == JobPhase::Running) {
            if let Some(bytes) = told.written_bytes {
                self.watch.written(bytes).await;
            }
            return Ok(None);
        }
        let (operation, job) = match told.step {
            JobKind::ImageFetch => (attempt.digest, ImageJob::ImageDigest { work }),
            JobKind::ImageDigest => (attempt.inspect, ImageJob::ImageInspect { work }),
            JobKind::ImageInspect => (attempt.convert, ImageJob::ImageConvert { work }),
            JobKind::ImageConvert => return self.publish(copy, attempt).await,
        };
        let args = JobStartArgs { operation, job };
        unless_busy(self.offer::<_, ()>(JOB_START, &args).await)?;
        Ok(None)
    }

    async fn begin(&self, copy: &copy::Model, attempt: &Attempt) -> Step<Option<Delivered>> {
        let work = attempt.work;
        let Some(_turn) = self.turn(work) else {
            return Ok(None);
        };
        if self.status(work).await?.is_some() {
            return Ok(None);
        }
        let storage = self.storage().await?;
        let digest = copy.numbers.target.clone().unwrap_or_default();
        let found = self.lying(&storage).await?;
        if found.broken.contains(&digest) {
            return Err(Halt::Refused(refusal(
                DAMAGED,
                "the storage has a file of this sum already and the node cannot use it",
            )));
        }
        if let Some(info) = of_digest(found, &digest) {
            self.cancel(copy, attempt).await?;
            return self.finish(copy, work, info).await;
        }
        let Some(image) = self.image().await? else {
            return Ok(None);
        };
        let Place { url, addresses } = self.place(&image.url).await?;
        let args = JobStartArgs {
            operation: work,
            job: ImageJob::ImageFetch {
                storage,
                url,
                addresses,
                digest,
                format: ImageFormat::Qcow2,
            },
        };
        let is_taken_over = match self.enqueue(work, &args).await {
            Err(Halt::Refused(error)) if error.key() == EXISTS => true,
            told => {
                told?;
                false
            }
        };
        match self.status(work).await? {
            Some(_) => Ok(None),
            None if is_taken_over => Err(Halt::Refused(refusal(
                BUSY,
                "the work waited for a place under another address and did not begin",
            ))),
            None => Err(Halt::Refused(refusal(
                INTERRUPTED,
                "the node does not know the work it was asked for",
            ))),
        }
    }

    async fn enqueue(&self, work: Id, args: &JobStartArgs) -> Step<()> {
        let since = Instant::now();
        let mut refusals = 0;
        loop {
            match self.offer(JOB_START, args).await {
                Err(Halt::Refused(error)) if error.key() == BUSY && since.elapsed() < QUEUE => {}
                told => return told,
            }
            self.pause(self.links.config.rung(refusals)).await?;
            refusals += 1;
            let copy = self.copy().await?;
            if !copy.is_some_and(|copy| copy.is_going() && copy.work() == Some(work)) {
                return Ok(());
            }
        }
    }

    async fn publish(&self, copy: &copy::Model, attempt: &Attempt) -> Step<Option<Delivered>> {
        let args = ImagePublishArgs {
            operation: attempt.publish,
            work: attempt.work,
        };
        match unless_busy(self.offer(IMAGE_PUBLISH, &args).await)? {
            Some(info) => self.finish(copy, attempt.work, info).await,
            None => Ok(None),
        }
    }

    async fn finish(
        &self,
        copy: &copy::Model,
        work: Id,
        info: ImageInfo,
    ) -> Step<Option<Delivered>> {
        let ImageInfo {
            digest, disk_mib, ..
        } = info;
        if copy.numbers.target.as_ref() != Some(&digest) {
            return Err(Halt::Refused(refusal(
                DIGEST,
                "the node has an image of another sum than it was asked for",
            )));
        }
        let ready = Change::Ready {
            work,
            digest: digest.clone(),
            disk: i64::try_from(disk_mib).unwrap_or(i64::MAX),
        };
        let is_kept = self.change(ready).await? == Verdict::Changed;
        Ok(is_kept.then_some(Delivered::Ready { digest }))
    }

    async fn refused(&self, copy: &copy::Model, attempt: &Attempt, error: &KeelError) -> Step<()> {
        let Attempt { work, .. } = *attempt;
        let (key, detail) = (named(error.key()), detail_of(error));
        let Spot { image, node, .. } = self.spot;
        tracing::warn!(%image, %node, %work, key, detail, "an attempt to deliver an image ended");
        let is_stale = key == DIGEST && !copy.numbers.mismatched && self.is_catalogued().await?;
        let is_again = is_stale || [BUSY, INTERRUPTED, EXISTS, NOT_FOUND].contains(&key.as_str());
        let is_cancelled = match self.cancel(copy, attempt).await {
            Err(Halt::Refused(error)) if !is_again => {
                let (key, detail) = (named(error.key()), detail_of(&error));
                tracing::warn!(%image, %node, %work, key, detail, "the node does not cancel a work on an image yet");
                false
            }
            told => {
                told?;
                true
            }
        };
        if is_again {
            self.unlearnt().await?;
        }
        self.change(if is_again {
            Change::Renew {
                work,
                queued: key == BUSY,
                mismatched: is_stale,
            }
        } else {
            Change::Failed {
                work: Some(work),
                error: key,
                detail,
                held: !is_cancelled,
            }
        })
        .await?;
        Ok(())
    }

    async fn erase(&self, copy: &copy::Model) -> Step<()> {
        if let Some(attempt) = &copy.numbers.attempt {
            self.cancel(copy, attempt).await?;
        }
        let (Some(drop), Some(sum)) = (copy.numbers.drop, copy.sum()) else {
            self.change(Change::Drop).await?;
            return Ok(());
        };
        self.remove(drop, sum).await?;
        self.change(Change::Gone { drop }).await?;
        Ok(())
    }

    async fn shed(&self, Old { digest, drop }: &Old) -> Step<()> {
        self.remove(*drop, digest).await?;
        self.change(Change::Shed { drop: *drop }).await?;
        Ok(())
    }

    async fn remove(&self, drop: Id, sum: &str) -> Step<()> {
        let erased = match self.storage().await {
            Ok(storage) => {
                let args = ImageDropArgs {
                    operation: drop,
                    storage,
                    digest: sum.to_owned(),
                };
                self.ask::<_, ()>(IMAGE_DROP, &args).await
            }
            Err(halt) => Err(halt),
        };
        match erased {
            Err(Halt::Refused(error)) if [POLICY, NO_STORAGE].contains(&error.key()) => {
                let Spot {
                    image,
                    node,
                    storage,
                } = self.spot;
                tracing::warn!(%image, %node, %storage, digest = sum, key = error.key(), "the node does not offer the storage of a file to remove any more, so it stays there");
                Ok(())
            }
            told => told,
        }
    }

    async fn cancel(&self, copy: &copy::Model, attempt: &Attempt) -> Step<()> {
        let args = JobCancelArgs {
            operation: attempt.cancel,
            work: attempt.work,
        };
        match self.ask(JOB_CANCEL, &args).await {
            Err(Halt::Refused(error)) if error.key() == POLICY => {
                let Spot {
                    image,
                    node,
                    storage,
                } = self.spot;
                tracing::warn!(%image, %node, %storage, digest = copy.sum(), work = %attempt.work, "the node does not offer the storage of a cancelled work any more, its files stay there");
                Ok(())
            }
            told => told,
        }
    }

    async fn place(&self, url: &str) -> Step<Place> {
        let Links {
            outside, config, ..
        } = self.links;
        self.persisted(|| place_of(outside.as_ref(), &config.networks, url))
            .await
    }

    async fn persisted<T, F>(&self, look: impl Fn() -> F) -> Step<T>
    where
        F: Future<Output = Result<T, Astray>>,
    {
        let mut looks = 1;
        loop {
            match self.attended(look()).await? {
                Ok(found) => return Ok(found),
                Err(astray) if astray.passes && looks < LOOKS => {
                    self.pause(self.links.config.rung(looks - 1)).await?;
                    looks += 1;
                }
                Err(astray) => return Err(Halt::Refused(refusal(astray.key, &astray.detail))),
            }
        }
    }

    async fn status(&self, work: Id) -> Step<Option<WorkState>> {
        match self.ask(JOB_STATUS, &JobStatusArgs { work }).await {
            Err(Halt::Refused(error)) if error.key() == NOT_FOUND => Ok(None),
            told => told.map(Some),
        }
    }

    async fn lying(&self, storage: &str) -> Step<ImagesFound> {
        let storage = storage.to_owned();
        self.ask(IMAGE_LIST, &ImageListArgs { storage }).await
    }

    async fn storage(&self) -> Step<String> {
        let Links { db, directory, .. } = self.links;
        let rooms = directory.room(db, &self.spot.node).await?;
        rooms
            .into_iter()
            .find(|room| room.storage == self.spot.storage)
            .map(|room| room.name)
            .ok_or_else(|| {
                Halt::Refused(refusal(
                    NO_STORAGE,
                    "the node does not offer the storage any more",
                ))
            })
    }

    async fn copy(&self) -> Step<Option<copy::Model>> {
        let copy = at(&self.spot).one(&self.links.db).await;
        Ok(copy.map_err(KeelError::from)?)
    }

    async fn image(&self) -> Step<Option<image::Model>> {
        let image = image::Entity::find_by_id(self.spot.image.to_string());
        let image = image.one(&self.links.db).await;
        Ok(image.map_err(KeelError::from)?)
    }

    async fn is_catalogued(&self) -> Step<bool> {
        let image = self.image().await?;
        Ok(image.is_some_and(|image| image.catalog.is_some()))
    }

    async fn change(&self, change: Change) -> Result<Verdict> {
        let Spot {
            image,
            node,
            storage,
        } = self.spot;
        let params = serde_json::to_value(CopyChange {
            image,
            node,
            storage,
            change,
        })?;
        let Answer { verdict } = serde_json::from_value(self.call(CHANGE, params).await?)?;
        Ok(verdict)
    }

    async fn call(&self, function: &str, params: Value) -> Result<Value> {
        let options = CallerOptions {
            request_id: Some(self.request.clone()),
            task: None,
        };
        let caller = &self.links.caller;
        caller.call(owner(), function, params, options).await
    }

    async fn ask<A, R>(&self, op: &str, args: &A) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let mut refusals = 0;
        loop {
            match self.offer(op, args).await {
                Err(Halt::Refused(error)) if error.key() == BUSY => {
                    self.pause(self.links.config.rung(refusals)).await?;
                    refusals += 1;
                }
                told => return told,
            }
        }
    }

    async fn offer<A, R>(&self, op: &str, args: &A) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let since = Instant::now();
        let mut failures = 0;
        loop {
            match self.attended(self.remote.op(op, args)).await? {
                Ok(told) => return Ok(told),
                Err(error) if error.key() == BUSY || !passing(error.key()) => {
                    return Err(Halt::Refused(error));
                }
                Err(_) => self.bear(since)?,
            }
            self.pause(self.links.config.rung(failures)).await?;
            failures += 1;
        }
    }

    async fn attended<T>(&self, work: impl Future<Output = T>) -> Step<T> {
        let mut work = pin!(work);
        loop {
            tokio::select! {
                biased;
                done = &mut work => return Ok(done),
                () = sleep(SECOND) => self.heed().await?,
            }
        }
    }

    async fn pause(&self, length: Duration) -> Step<()> {
        let until = Instant::now() + length;
        loop {
            self.heed().await?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            sleep(left.min(SECOND)).await;
        }
    }

    async fn heed(&self) -> Step<()> {
        match self.watch.stop().await? {
            Some(stop) => Err(Halt::Ended(Delivered::Stopped(stop))),
            None => Ok(()),
        }
    }

    fn bear(&self, since: Instant) -> Step<()> {
        match self.watch.patience() {
            Some(patience) if since.elapsed() >= patience => Err(Halt::Ended(Delivered::Silent)),
            _ => Ok(()),
        }
    }

    fn turn(&self, work: Id) -> Option<Turn<'_>> {
        let starting = self.starting;
        held(starting).insert(work).then(|| Turn { starting, work })
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        held(self.starting).remove(&self.work);
    }
}

fn held(starting: &Mutex<HashSet<Id>>) -> MutexGuard<'_, HashSet<Id>> {
    starting.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failure(copy: copy::Model) -> Delivered {
    Delivered::Failed {
        error: copy.error.unwrap_or_else(|| UNKNOWN.to_owned()),
        detail: copy.error_detail,
    }
}

const fn stage_of(step: JobKind) -> Stage {
    match step {
        JobKind::ImageFetch => Stage::Fetching,
        JobKind::ImageDigest | JobKind::ImageInspect => Stage::Checking,
        JobKind::ImageConvert => Stage::Converting,
    }
}

fn unless_busy<T>(told: Step<T>) -> Step<Option<T>> {
    match told {
        Err(Halt::Refused(error)) if error.key() == BUSY => Ok(None),
        told => told.map(Some),
    }
}

fn of_digest(found: ImagesFound, digest: &str) -> Option<ImageInfo> {
    let mut images = found.images.into_iter();
    images.find(|image| image.digest == digest)
}

fn refusal(key: &str, detail: &str) -> KeelError {
    KeelError::unavailable(key).param("detail", detail)
}

pub(crate) fn named(key: &str) -> String {
    let is_a_key = (1..=KEY_LIMIT).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    if is_a_key { key } else { UNKNOWN }.to_owned()
}

fn detail_of(error: &KeelError) -> Option<String> {
    let detail = error.params().get("detail").and_then(Value::as_str)?;
    let detail = detail.chars().filter(|letter| !letter.is_control());
    let detail: String = detail.take(DETAIL_LIMIT).collect();
    (!detail.is_empty() && !detail.contains(OF_AN_ADDRESS)).then_some(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_node_says_is_kept_without_an_address_a_control_character_or_a_key_of_its_own_make() {
        let told = |detail: &str| detail_of(&refusal(DIGEST, detail));
        assert_eq!(told("exit 22\n\u{1b}[31m"), Some("exit 22[31m".to_owned()));
        assert_eq!(told(&"x".repeat(1000)).map(|told| told.len()), Some(512));
        assert_eq!(told("curl: https://b.example/x?s=hunter2"), None);
        assert_eq!(told(""), None);
        assert_eq!(named(DIGEST), DIGEST);
        for key in ["", "https://b.example/x?s=hunter2", &"x".repeat(129)] {
            assert_eq!(named(key), UNKNOWN, "{key}");
        }
    }
}
