use std::net::IpAddr;
use std::pin::pin;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, ContextExt, SecretCipher, TaskRunner};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskHandle, TaskStop, tokio};
use keel::types::ErrorCode;
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::names::{
    DISK_CREATE, MACHINE_PUT, MACHINE_START, NET_APPLY, NET_CHECK, SEED_WRITE,
};
use keel_vm_agent::ops::disk::{DiskCreateArgs, DiskSource};
use keel_vm_agent::ops::machine::{MachineArgs, MachineKept, MachinePutArgs};
use keel_vm_agent::ops::net::NetCheckArgs;
use keel_vm_agent::ops::power::MachineStarted;
use keel_vm_agent::ops::seed::{SeedAddress, SeedSecrets, SeedSources, SeedWriteArgs};
use keel_vm_agent::spec::{DiskSpec, InterfaceSpec, MachineSpec};
use keel_vm_images::api::{Delivered, Delivery, Watch};
use keel_vm_networks::api::Networks;
use keel_vm_nodes::api::{Nodes, Remote};

use crate::config::MachineConfig;
use crate::numbers::Numbers;
use crate::operation::{self, OperationKind, Stage, row};
use crate::record::{Answer, CHANGE, Change, IO, OperationChange, Verdict};
use crate::state::State;
use crate::view::cards;
use crate::{disk, machine, secret};

const DETACHED: &str = "vm.machine.error.detached";
const IMAGE_GONE: &str = "vm.machine.error.image_gone";
const NO_DIGEST: &str = "vm.machine.error.digest";
const NO_SECRET: &str = "vm.machine.error.secret";
const UNKNOWN: &str = "vm.machine.error.unknown";
const WANTED: &str = "vm.machine.error.wanted";
const WRITTEN: &str = "vm.machine.task.written";
const BUSY: &str = "host.error.busy";
const UNAVAILABLE: &str = "host.error.unavailable";
const NO_STORAGE: &str = "vm.image.error.storage";
const UNAVAILABLE_LIMIT: usize = 10;
const OF_THE_PANEL: &str = "keel.";
const SECOND: Duration = Duration::from_secs(1);
const TOLD_EVERY: Duration = Duration::from_secs(10);
const KEY_LIMIT: usize = 128;
const DETAIL_LIMIT: usize = 512;
const OF_AN_ADDRESS: &str = "://";

#[derive(Default)]
pub(crate) struct Operations {
    links: OnceLock<Links>,
}

pub(crate) struct Links {
    pub(crate) db: Db,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) runner: Arc<dyn TaskRunner>,
    nodes: Arc<dyn Nodes>,
    networks: Arc<dyn Networks>,
    delivery: Arc<dyn Delivery>,
    cipher: Arc<dyn SecretCipher>,
    config: Arc<MachineConfig>,
}

pub(crate) enum Carried {
    Ended,
    Refused {
        error: String,
        detail: Option<String>,
    },
    Stopped(TaskStop),
}

struct Script {
    node: Id,
    storage: Id,
    image: Option<Id>,
    stage: Stage,
    is_unknown: bool,
    starts: bool,
    instance: Id,
    seed: Id,
    addresses: Vec<SeedAddress>,
    put: MachinePutArgs,
    disk: DiskSpec,
    check: NetCheckArgs,
    net: MachineArgs,
    start: MachineArgs,
}

struct Attention<'a> {
    db: &'a Db,
    operation: Id,
    task: Option<&'a TaskHandle>,
    looked: Mutex<Option<Instant>>,
    told: Mutex<Option<Instant>>,
}

struct Drive<'a> {
    links: &'a Links,
    remote: Remote,
    request: String,
    script: Script,
    watch: Attention<'a>,
}

#[derive(Default)]
struct Tries {
    failures: usize,
    unavailable: usize,
}

enum Halt {
    Stopped(TaskStop),
    Undone,
    Ended,
    Refused(KeelError),
    Broken(KeelError),
}

type Step<T> = Result<T, Halt>;

impl From<KeelError> for Halt {
    fn from(error: KeelError) -> Self {
        Halt::Broken(error)
    }
}

impl Operations {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let links = Links {
            db: ctx.db(),
            caller: ctx.require::<dyn Caller>()?,
            runner: ctx.require::<dyn TaskRunner>()?,
            nodes: ctx.require::<dyn Nodes>()?,
            networks: ctx.require::<dyn Networks>()?,
            delivery: ctx.require::<dyn Delivery>()?,
            cipher: ctx.require::<dyn SecretCipher>()?,
            config: ctx.config::<MachineConfig>()?,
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

    pub(crate) async fn carry(&self, operation: Id, task: Option<&TaskHandle>) -> Result<Carried> {
        let links = self.links()?;
        let Some(open) = operation::going(&links.db, &operation).await? else {
            return Ok(Carried::Ended);
        };
        if open.is_undone() {
            return Ok(undone(open));
        }
        let script = links.script(&open).await?;
        let node = script.node;
        let request = Id::generate().to_string();
        let drive = Drive {
            links,
            remote: links.nodes.host(&node, &request)?,
            request,
            script,
            watch: Attention {
                db: &links.db,
                operation,
                task,
                looked: Mutex::default(),
                told: Mutex::default(),
            },
        };
        match drive.run().await {
            Ok(()) | Err(Halt::Ended) => Ok(Carried::Ended),
            Err(Halt::Undone) => {
                let open = operation::going(&links.db, &operation).await?;
                Ok(open.map_or(Carried::Ended, undone))
            }
            Err(Halt::Stopped(stop)) => {
                if stop == TaskStop::Cancelled {
                    drive.give_up().await;
                    links.nodes.poke(&node);
                }
                Ok(Carried::Stopped(stop))
            }
            Err(Halt::Refused(error) | Halt::Broken(error)) => Err(error),
        }
    }
}

fn undone(open: row::Model) -> Carried {
    let detail = open.detail;
    open.error
        .map_or(Carried::Ended, |error| Carried::Refused { error, detail })
}

impl Links {
    async fn script(&self, open: &row::Model) -> Result<Script> {
        if open.kind()? != OperationKind::Create {
            return Err(open.unreadable("kind"));
        }
        let machine = machine::Entity::find_by_id(open.machine_id.as_str())
            .one(&self.db)
            .await?
            .ok_or_else(|| open.unreadable("machine_id"))?;
        let Numbers {
            put,
            seed,
            net,
            start,
            storage,
            addresses,
            ..
        } = open.numbers()?;
        let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| machine.unreadable(member));
        let id = own("id", &machine.id)?;
        let row = disk::Entity::find()
            .filter(disk::Column::MachineId.eq(machine.id.as_str()))
            .order_by_asc(disk::Column::Position)
            .one(&self.db)
            .await?
            .ok_or_else(|| machine.unreadable("disk"))?;
        let disk = DiskSpec {
            id: own("disk", &row.id)?,
            storage,
            size_mib: u64::try_from(row.size_mib).map_err(|_| machine.unreadable("disk"))?,
        };
        let spec = self.spec(&machine, &disk).await?;
        let args = |operation| MachineArgs {
            operation,
            machine: id,
            epoch: machine.epoch,
        };
        Ok(Script {
            node: own("node", &machine.node_id)?,
            storage: own("storage", &row.storage_id)?,
            image: machine
                .image_id
                .as_deref()
                .map(|image| own("image", image))
                .transpose()?,
            stage: open.stage()?.unwrap_or(Stage::Image),
            is_unknown: machine.state == State::Unknown.as_str(),
            starts: machine.want == State::Running.as_str(),
            instance: own("instance", &machine.instance)?,
            seed,
            addresses,
            put: MachinePutArgs {
                operation: put,
                machine: id,
                epoch: machine.epoch,
                spec_rev: machine.spec_rev,
                spec,
            },
            disk,
            check: NetCheckArgs {
                machine: id,
                epoch: machine.epoch,
            },
            net: args(net),
            start: args(start),
        })
    }

    async fn spec(&self, machine: &machine::Model, disk: &DiskSpec) -> Result<MachineSpec> {
        let mut interfaces = Vec::new();
        let mut cards = cards(&self.db, &[machine.id.as_str()]).await?;
        for card in cards.remove(&machine.id).unwrap_or_default() {
            let unreadable = || machine.unreadable("network");
            let network: Id = card.row.network_id.parse().map_err(|_| unreadable())?;
            let network = self.networks.by_id(&self.db, &network).await?;
            let network = network.ok_or_else(unreadable)?;
            let addresses = card.addresses.iter().map(|ip| ip.parse::<IpAddr>());
            interfaces.push(InterfaceSpec {
                mac: card.row.mac,
                bridge: network.bridge,
                vlan: network.vlan,
                addresses: addresses
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| machine.unreadable("address"))?,
            });
        }
        Ok(MachineSpec {
            name: machine.name.clone(),
            vcpus: u32::try_from(machine.vcpu).map_err(|_| machine.unreadable("vcpu"))?,
            memory_mib: u64::try_from(machine.memory_mib)
                .map_err(|_| machine.unreadable("memory_mib"))?,
            cpu_level: read(machine, "cpu_level", &machine.cpu_level)?,
            firmware: read(machine, "firmware", &machine.firmware)?,
            disks: vec![disk.clone()],
            interfaces,
        })
    }
}

fn read<T: DeserializeOwned>(machine: &machine::Model, member: &str, name: &str) -> Result<T> {
    serde_json::from_value(json!(name)).map_err(|error| machine.unreadable(member).source(error))
}

impl Attention<'_> {
    fn of_the_task(&self) -> Option<TaskStop> {
        self.task.and_then(TaskHandle::stop)
    }
}

#[async_trait]
impl Watch for Attention<'_> {
    async fn stop(&self) -> Result<Option<TaskStop>> {
        if let Some(stop) = self.of_the_task() {
            return Ok(Some(stop));
        }
        if !is_due(&self.looked, SECOND) {
            return Ok(None);
        }
        let open = operation::going(self.db, &self.operation).await?;
        let is_undone = open.is_none_or(|open| open.is_undone());
        Ok(is_undone.then_some(TaskStop::Cancelled))
    }

    fn patience(&self) -> Option<Duration> {
        None
    }

    async fn written(&self, bytes: u64) {
        if let Some(task) = self.task
            && is_due(&self.told, TOLD_EVERY)
            && let Err(error) = task.progress(bytes >> 20, None, Some(WRITTEN)).await
        {
            tracing::warn!(task = %task.id(), error = %error, "how far the image of a new machine is was not kept");
        }
    }
}

fn is_due(last: &Mutex<Option<Instant>>, every: Duration) -> bool {
    let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
    let is_due = last.is_none_or(|at| at.elapsed() >= every);
    if is_due {
        *last = Some(Instant::now());
    }
    is_due
}

impl Drive<'_> {
    async fn run(&self) -> Step<()> {
        match self.forward().await {
            Err(Halt::Refused(error)) => {
                let (error, detail) = (named(error.key()), detail_of(&error));
                let Attention { operation, .. } = self.watch;
                tracing::warn!(%operation, node = %self.script.node, key = error, detail, "a machine is not created");
                self.change(Change::Refuse { error, detail }).await?;
                Err(Halt::Undone)
            }
            told => told,
        }
    }

    async fn forward(&self) -> Step<()> {
        let script = &self.script;
        let mut stage = script.stage;
        loop {
            self.heed().await?;
            self.change(Change::Step { step: stage }).await?;
            stage = match stage {
                Stage::Image => self.image().await?,
                Stage::Put => {
                    self.ask::<_, MachineKept>(MACHINE_PUT, &script.put).await?;
                    Stage::Disk
                }
                Stage::Disk => self.disk().await?,
                Stage::Seed => {
                    self.ask::<_, ()>(SEED_WRITE, &self.seed().await?).await?;
                    Stage::Net
                }
                Stage::Net => {
                    self.ask::<_, ()>(NET_CHECK, &script.check).await?;
                    self.ask::<_, ()>(NET_APPLY, &script.net).await?;
                    if !script.starts {
                        self.heed().await?;
                        return self.done(None).await;
                    }
                    Stage::Start
                }
                Stage::Start => return self.start().await,
            };
        }
    }

    async fn image(&self) -> Step<Stage> {
        let Script {
            image,
            node,
            storage,
            ..
        } = &self.script;
        let gone = || Halt::Refused(KeelError::conflict(IMAGE_GONE));
        let image = image.as_ref().ok_or_else(gone)?;
        let mut silences = 0;
        loop {
            self.heed().await?;
            let delivery = &self.links.delivery;
            match delivery.advance(image, node, storage, &self.watch).await {
                Ok(Delivered::Ready { digest }) => {
                    self.change(Change::Digest { digest }).await?;
                    return Ok(Stage::Put);
                }
                Ok(Delivered::Failed { error, detail }) => {
                    let error = KeelError::unavailable(error);
                    return Err(Halt::Refused(match detail {
                        Some(detail) => error.param("detail", detail),
                        None => error,
                    }));
                }
                Ok(Delivered::Gone) => return Err(gone()),
                Ok(Delivered::Stopped(_)) => return Err(self.halted()),
                Ok(Delivered::Silent) => {
                    self.pause(self.links.config.rung(silences)).await?;
                    silences += 1;
                }
                Err(error) if is_final(&error) => return Err(Halt::Refused(error)),
                Err(error) => return Err(Halt::Broken(error)),
            }
        }
    }

    async fn disk(&self) -> Step<Stage> {
        let Numbers {
            disk,
            digest,
            rounds,
            ..
        } = self.numbers().await?;
        let digest = digest.ok_or_else(|| KeelError::internal(NO_DIGEST))?;
        let DiskSpec { id, size_mib, .. } = self.script.disk;
        let args = DiskCreateArgs {
            operation: disk,
            machine: self.script.put.machine,
            epoch: self.script.put.epoch,
            disk: id,
            from: DiskSource::Image { digest },
            size_mib,
        };
        match self.ask::<_, ()>(DISK_CREATE, &args).await {
            Err(Halt::Refused(error)) if error.key() == IO => {
                let detail = detail_of(&error);
                self.change(Change::Back { detail }).await?;
                self.pause(self.links.config.rung(rounds.into())).await?;
                Ok(Stage::Image)
            }
            told => told.map(|()| Stage::Seed),
        }
    }

    async fn seed(&self) -> Step<SeedWriteArgs> {
        let MachinePutArgs {
            machine,
            epoch,
            spec,
            ..
        } = &self.script.put;
        let Links { db, cipher, .. } = self.links;
        let unreadable = || KeelError::internal(NO_SECRET).param("id", machine.to_string());
        let secrets = secret::read(db, cipher.as_ref(), machine).await?;
        let secrets = secrets.ok_or_else(unreadable)?;
        let secrets: SeedSecrets =
            serde_json::from_str(secrets.expose()).map_err(|_| unreadable())?;
        Ok(SeedWriteArgs {
            operation: self.script.seed,
            machine: *machine,
            epoch: *epoch,
            sources: SeedSources {
                instance: self.script.instance,
                hostname: spec.name.clone(),
                addresses: self.script.addresses.clone(),
                secrets: Some(secrets),
            },
            sealed: false,
        })
    }

    async fn start(&self) -> Step<()> {
        let Script { net, start, .. } = &self.script;
        let mut is_unknown = self.script.is_unknown;
        let mut tries = Tries::default();
        loop {
            let ruled: Result<()> = self.attended(self.remote.op(NET_APPLY, net)).await?;
            let is_asked = ruled.is_ok();
            let told: Result<MachineStarted> = match ruled {
                Ok(()) => self.attended(self.remote.op(MACHINE_START, start)).await?,
                Err(error) => Err(error),
            };
            let error = match told {
                Ok(MachineStarted { machine_type }) => return self.done(machine_type).await,
                Err(error) => error,
            };
            let is_silent = is_in_doubt(is_unknown, error.key(), is_asked);
            if is_silent != is_unknown {
                self.change(Change::Silent { is_silent }).await?;
                is_unknown = is_silent;
            }
            tries.bear(error)?;
            self.pause(tries.rung(&self.links.config)).await?;
        }
    }

    async fn done(&self, machine_type: Option<String>) -> Step<()> {
        let machine_type = machine_type.filter(|name| {
            let is_known = is_a_word(name);
            if !is_known {
                let machine = self.script.put.machine;
                tracing::warn!(%machine, "the node named the type of a machine in a way the panel does not keep");
            }
            is_known
        });
        match self.verdict(Change::Done { machine_type }).await? {
            Verdict::Ended => Ok(()),
            Verdict::Undo => Err(Halt::Undone),
            Verdict::Forward => Err(Halt::Broken(
                KeelError::internal(WANTED).param("id", self.script.put.machine.to_string()),
            )),
        }
    }

    async fn give_up(&self) {
        if let Err(error) = self.verdict(Change::Cancel).await {
            let Attention { operation, .. } = self.watch;
            tracing::error!(%operation, error = %error, "a cancel is not written down yet, the next look at the node does it");
        }
    }

    async fn numbers(&self) -> Step<Numbers> {
        let open = operation::going(&self.links.db, &self.watch.operation).await?;
        Ok(open.ok_or(Halt::Ended)?.numbers()?)
    }

    async fn change(&self, change: Change) -> Step<()> {
        match self.verdict(change).await? {
            Verdict::Forward => Ok(()),
            Verdict::Undo => Err(Halt::Undone),
            Verdict::Ended => Err(Halt::Ended),
        }
    }

    async fn verdict(&self, change: Change) -> Result<Verdict> {
        let params = serde_json::to_value(OperationChange {
            operation: self.watch.operation,
            change,
        })?;
        let options = CallerOptions {
            request_id: Some(self.request.clone()),
            task: None,
        };
        let told = self.links.caller.call(owner(), CHANGE, params, options);
        let Answer { verdict } = serde_json::from_value(told.await?)?;
        Ok(verdict)
    }

    async fn ask<A, R>(&self, op: &str, args: &A) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let mut tries = Tries::default();
        loop {
            match self.attended(self.remote.op(op, args)).await? {
                Ok(told) => return Ok(told),
                Err(error) => tries.bear(error)?,
            }
            self.pause(tries.rung(&self.links.config)).await?;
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
            Some(_) => Err(self.halted()),
            None => Ok(()),
        }
    }

    fn halted(&self) -> Halt {
        self.watch.of_the_task().map_or(Halt::Undone, Halt::Stopped)
    }
}

impl Tries {
    fn bear(&mut self, error: KeelError) -> Step<()> {
        let key = error.key();
        self.failures += 1;
        self.unavailable = if key == UNAVAILABLE {
            self.unavailable + 1
        } else {
            0
        };
        if passing(key) || (1..=UNAVAILABLE_LIMIT).contains(&self.unavailable) {
            Ok(())
        } else if key.starts_with(OF_THE_PANEL) {
            Err(Halt::Broken(error))
        } else {
            Err(Halt::Refused(error))
        }
    }

    fn rung(&self, config: &MachineConfig) -> Duration {
        config.rung(self.failures.saturating_sub(1))
    }
}

fn is_in_doubt(was: bool, key: &str, is_asked: bool) -> bool {
    if key == BUSY || key.starts_with(OF_THE_PANEL) {
        was
    } else {
        passing(key) || (was && !is_asked)
    }
}

fn is_final(error: &KeelError) -> bool {
    let code = error.code();
    let judged = [
        ErrorCode::Conflict,
        ErrorCode::NotFound,
        ErrorCode::Validation,
    ];
    error.key() == NO_STORAGE || (judged.contains(&code) && !passing(error.key()))
}

fn is_a_word(text: &str) -> bool {
    (1..=KEY_LIMIT).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn named(key: &str) -> String {
    if is_a_word(key) { key } else { UNKNOWN }.to_owned()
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
        let told = |detail: &str| detail_of(&KeelError::internal(IO).param("detail", detail));
        assert_eq!(told("exit 22\n\u{1b}[31m"), Some("exit 22[31m".to_owned()));
        assert_eq!(told(&"x".repeat(1000)).map(|told| told.len()), Some(512));
        assert_eq!(told("https://b.example/x?s=hunter2"), None);
        assert_eq!(named(IO), IO);
        assert_eq!(named("https://b.example/x"), UNKNOWN);
    }

    #[test]
    fn only_an_answer_to_the_start_itself_takes_the_doubt_about_it_away() {
        let unreachable = "host.error.unreachable";
        for (was, key, is_asked, is_doubted) in [
            (false, unreachable, true, true),
            (false, unreachable, false, true),
            (false, BUSY, true, false),
            (true, BUSY, true, true),
            (true, "keel.error.internal", true, true),
            (true, UNAVAILABLE, true, false),
            (true, UNAVAILABLE, false, true),
            (false, UNAVAILABLE, false, false),
        ] {
            let case = format!("{was} {key} {is_asked}");
            assert_eq!(is_in_doubt(was, key, is_asked), is_doubted, "{case}");
        }
    }

    #[test]
    fn a_refused_delivery_is_final_and_a_broken_one_is_not() {
        let withdrawn = "the node does not offer the storage any more";
        let withdrawn = KeelError::unavailable(NO_STORAGE).param("detail", withdrawn);
        for (error, is_judged) in [
            (withdrawn, true),
            (KeelError::conflict("vm.image.error.no_digest"), true),
            (KeelError::not_found("keel.error.not_found"), true),
            (KeelError::conflict(BUSY), false),
            (KeelError::internal(IO), false),
            (KeelError::unavailable("host.error.unreachable"), false),
        ] {
            assert_eq!(is_final(&error), is_judged, "{error}");
        }
    }
}
