mod sizing;

use std::net::IpAddr;
use std::pin::pin;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, ContextExt, SecretCipher, TaskRunner};
use keel::sdk::tokio::time::{Instant, sleep};
use keel::sdk::{TaskHandle, TaskStop, tokio};
use keel::types::ErrorCode;
use keel_system::cron::api::owner;
use keel_vm_agent::errors::passing;
use keel_vm_agent::hypervisor::DomainState;
use keel_vm_agent::names::{
    DISK_CREATE, DISK_TRASH, HOST_INVENTORY, MACHINE_FORGET, MACHINE_PUT, MACHINE_REBOOT,
    MACHINE_RESET, MACHINE_SHUTDOWN, MACHINE_START, MACHINE_STOP, NET_APPLY, NET_CHECK, NET_DROP,
    SEED_WRITE,
};
use keel_vm_agent::ops::disk::{DiskCreateArgs, DiskSource, DiskTrashArgs};
use keel_vm_agent::ops::host::{HostInventory, InventoryArgs};
use keel_vm_agent::ops::machine::{MachineArgs, MachineKept, MachinePutArgs};
use keel_vm_agent::ops::net::NetCheckArgs;
use keel_vm_agent::ops::power::MachineStarted;
use keel_vm_agent::ops::seed::{SeedAddress, SeedSecrets, SeedSources, SeedWriteArgs};
use keel_vm_agent::spec::{DiskSpec, InterfaceSpec, MachineSpec};
use keel_vm_images::api::{Delivered, Delivery, Watch};
use keel_vm_networks::api::Networks;
use keel_vm_nodes::api::{NodeDirectory, Nodes, Remote};

use crate::close::{ORDER, disordered};
use crate::config::MachineConfig;
use crate::numbers::{BackNumbers, Numbers, PowerNumbers};
use crate::operation::{self, GUEST_SILENT, OperationKind, Stage, row};
use crate::power::{OFF, ban};
use crate::record::{Answer, CHANGE, Change, IO, OperationChange, Power, Verdict};
use crate::state::State;
use crate::view::{cards, not_found};
use crate::{disk, machine, secret};

const DETACHED: &str = "vm.machine.error.detached";
const IMAGE_GONE: &str = "vm.machine.error.image_gone";
const NO_DIGEST: &str = "vm.machine.error.digest";
const NO_SECRET: &str = "vm.machine.error.secret";
const UNKNOWN: &str = "vm.machine.error.unknown";
const WANTED: &str = "vm.machine.error.wanted";
const WRITTEN: &str = "vm.machine.task.written";
const BUSY: &str = "host.error.busy";
const DAMAGED: &str = "vm.machine.error.damaged";
const NOT_STARTED: &str = "vm.machine.error.refused";
const EXISTS: &str = "host.error.exists";
const NOT_FOUND: &str = "host.error.not_found";
const UNAVAILABLE: &str = "host.error.unavailable";
const NO_STORAGE: &str = "vm.image.error.storage";
const UNAVAILABLE_LIMIT: usize = 10;
const DAMAGED_LIMIT: usize = 2;
const GUEST_PATIENCE: TimeDelta = TimeDelta::seconds(90);
const OF_THE_PANEL: &str = "keel.";
pub(crate) const PAGE: u16 = 200;
pub(crate) const SECOND: Duration = Duration::from_secs(1);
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
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) nodes: Arc<dyn Nodes>,
    pub(crate) directory: Arc<dyn NodeDirectory>,
    pub(crate) config: Arc<MachineConfig>,
    networks: Arc<dyn Networks>,
    delivery: Arc<dyn Delivery>,
    cipher: Arc<dyn SecretCipher>,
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
    storage: Id,
    image: Option<Id>,
    instance: Id,
    seed: Id,
    addresses: Vec<SeedAddress>,
    put: MachinePutArgs,
    disk: DiskSpec,
}

struct Attention<'a> {
    db: &'a Db,
    operation: Id,
    task: Option<&'a TaskHandle>,
    is_ahead: bool,
    looked: Mutex<Option<Instant>>,
    told: Mutex<Option<Instant>>,
}

struct Drive<'a> {
    links: &'a Links,
    remote: Remote,
    request: String,
    node: Id,
    machine: Id,
    epoch: i64,
    is_unknown: bool,
    is_restart: bool,
    watch: Attention<'a>,
}

#[derive(Default)]
pub(crate) struct Tries {
    is_back: bool,
    failures: usize,
    unavailable: usize,
    damaged: usize,
}

pub(crate) enum Halt {
    Stopped(TaskStop),
    Off,
    Undone,
    Ended,
    Refused(KeelError),
    Broken(KeelError),
}

pub(crate) type Step<T> = Result<T, Halt>;

pub(crate) trait Heed {
    fn heed(&self) -> impl Future<Output = Step<()>> + Send;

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
}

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
            clock: ctx.require::<dyn Clock>()?,
            nodes: ctx.require::<dyn Nodes>()?,
            directory: ctx.require::<dyn NodeDirectory>()?,
            config: ctx.config::<MachineConfig>()?,
            networks: ctx.require::<dyn Networks>()?,
            delivery: ctx.require::<dyn Delivery>()?,
            cipher: ctx.require::<dyn SecretCipher>()?,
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
        let request = Id::generate().to_string();
        let told = links.carried(operation, task, &request).await;
        if let Err(error) = &told {
            let fell = Change::Fell {
                error: named(error.key()),
                detail: detail_of(error),
            };
            if let Err(error) = links.change(operation, &request, fell).await {
                tracing::error!(%operation, error = %error, "why the task of an operation failed is not written down, the next look at the node counts it");
            }
        }
        told
    }
}

impl Links {
    async fn carried(
        &self,
        operation: Id,
        task: Option<&TaskHandle>,
        request: &str,
    ) -> Result<Carried> {
        let Some(open) = operation::going(&self.db, &operation).await? else {
            return Ok(Carried::Ended);
        };
        let first = match open.kind()? {
            OperationKind::Create => Stage::Image,
            OperationKind::Start => Stage::Net,
            OperationKind::Shutdown => Stage::Shutdown,
            OperationKind::Restart => {
                let first = open.power_numbers()?.first;
                first.ok_or_else(|| open.unreadable("numbers"))?
            }
            OperationKind::Stop => Stage::Off,
            OperationKind::Edit | OperationKind::Grow => Stage::Size,
            OperationKind::Delete => Stage::Stop,
            _ => return Err(open.unreadable("kind")),
        };
        let stage = open.stage()?.unwrap_or(first);
        let machine = machine::Entity::find_by_id(open.machine_id.as_str())
            .one(&self.db)
            .await?
            .ok_or_else(|| open.unreadable("machine_id"))?;
        let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| machine.unreadable(member));
        let node = own("node", &machine.node_id)?;
        let mut drive = Drive {
            links: self,
            remote: self.nodes.host(&node, request)?,
            request: request.to_owned(),
            node,
            machine: own("id", &machine.id)?,
            epoch: machine.epoch,
            is_unknown: machine.state == State::Unknown.as_str(),
            is_restart: open.is_restart(),
            watch: Attention {
                db: &self.db,
                operation,
                task,
                is_ahead: !open.is_undone(),
                looked: Mutex::default(),
                told: Mutex::default(),
            },
        };
        let mut told = Err(Halt::Undone);
        if open.is_resize() && stage != Stage::Off {
            let sizing = self.sizing(&open, &machine).await?;
            told = drive.resized(stage, &sizing).await;
            if matches!(told, Err(Halt::Off)) {
                let numbers = open.power_numbers()?;
                told = drive.judged(drive.off(&numbers).await, false).await;
            }
        } else if drive.watch.is_ahead {
            let script = if open.is_committed() {
                None
            } else {
                match self.script(&open, &machine).await {
                    Err(_) if operation::going(&self.db, &operation).await?.is_none() => {
                        return self.end_of(&operation).await;
                    }
                    script => Some(script?),
                }
            };
            let numbers = open.power_numbers()?;
            told = drive.forward(stage, script.as_ref(), &numbers).await;
            told = drive.judged(told, open.is_creation()).await;
            if matches!(told, Err(Halt::Off)) {
                told = drive.judged(drive.off(&numbers).await, false).await;
            }
        }
        if matches!(told, Err(Halt::Undone)) {
            drive.watch.is_ahead = false;
            told = drive.back().await;
        }
        match told {
            Ok(()) | Err(Halt::Ended) => self.end_of(&operation).await,
            Err(Halt::Stopped(stop)) => {
                if stop == TaskStop::Cancelled {
                    drive.give_up().await;
                    self.nodes.poke(&node);
                }
                Ok(Carried::Stopped(stop))
            }
            Err(Halt::Undone | Halt::Off) => Err(disordered(&open)),
            Err(Halt::Refused(error) | Halt::Broken(error)) => Err(error),
        }
    }

    async fn end_of(&self, operation: &Id) -> Result<Carried> {
        let ended = operation::by_id(&self.db, operation).await?;
        let refused = ended.and_then(|row| Some((row.error?, row.detail)));
        Ok(
            refused.map_or(Carried::Ended, |(error, detail)| Carried::Refused {
                error,
                detail,
            }),
        )
    }

    async fn is_unknown(&self, machine: &Id) -> Result<bool> {
        let found = machine::Entity::find_by_id(machine.to_string())
            .one(&self.db)
            .await?;
        let machine = found.ok_or_else(not_found)?;
        Ok(machine.state == State::Unknown.as_str())
    }

    async fn change(&self, operation: Id, request: &str, change: Change) -> Result<Verdict> {
        let params = serde_json::to_value(OperationChange { operation, change })?;
        let options = CallerOptions {
            request_id: Some(request.to_owned()),
            task: None,
        };
        let told = self.caller.call(owner(), CHANGE, params, options).await?;
        let Answer { verdict } = serde_json::from_value(told)?;
        Ok(verdict)
    }

    async fn script(&self, open: &row::Model, machine: &machine::Model) -> Result<Script> {
        let Numbers {
            put,
            seed,
            storage,
            addresses,
            ..
        } = open.numbers()?;
        let own = |member: &str, id: &str| id.parse::<Id>().map_err(|_| machine.unreadable(member));
        let id = own("id", &machine.id)?;
        let row = disk::first_of(&self.db, &machine.id).await?;
        let row = row.ok_or_else(|| machine.unreadable("disk"))?;
        let disk = DiskSpec {
            id: own("disk", &row.id)?,
            storage,
            size_mib: u64::try_from(row.size_mib).map_err(|_| machine.unreadable("disk"))?,
        };
        let spec = self.spec(machine, &disk).await?;
        Ok(Script {
            storage: own("storage", &row.storage_id)?,
            image: machine
                .image_id
                .as_deref()
                .map(|image| own("image", image))
                .transpose()?,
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

    async fn halt(&self) -> Result<Option<Halt>> {
        if let Some(stop) = self.of_the_task() {
            return Ok(Some(Halt::Stopped(stop)));
        }
        if !self.is_ahead || !is_due(&self.looked, SECOND) {
            return Ok(None);
        }
        let open = operation::going(self.db, &self.operation).await?;
        Ok(match open {
            Some(open) if open.gives_way() => Some(Halt::Off),
            Some(open) if !open.is_undone() => None,
            _ => Some(Halt::Undone),
        })
    }
}

#[async_trait]
impl Watch for Attention<'_> {
    async fn stop(&self) -> Result<Option<TaskStop>> {
        Ok(self.halt().await?.map(|halt| match halt {
            Halt::Stopped(stop) => stop,
            _ => TaskStop::Cancelled,
        }))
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

pub(crate) fn is_due(last: &Mutex<Option<Instant>>, every: Duration) -> bool {
    let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
    let is_due = last.is_none_or(|at| at.elapsed() >= every);
    if is_due {
        *last = Some(Instant::now());
    }
    is_due
}

impl Drive<'_> {
    async fn judged(&self, told: Step<()>, is_creation: bool) -> Step<()> {
        let Err(Halt::Refused(error)) = told else {
            return told;
        };
        let power = if is_creation || error.key() == NOT_STARTED {
            Power::Off
        } else {
            self.power(None).await?
        };
        self.refuse(&error, power).await
    }

    async fn refuse(&self, error: &KeelError, power: Power) -> Step<()> {
        let (error, detail) = (named(error.key()), detail_of(error));
        let Attention { operation, .. } = self.watch;
        tracing::warn!(%operation, node = %self.node, key = error, detail, "a node refuses what an operation asks of it for a machine");
        self.change(Change::Refuse {
            error,
            detail,
            power,
        })
        .await?;
        Err(Halt::Undone)
    }

    async fn power(&self, mut is_unknown: Option<&mut bool>) -> Step<Power> {
        let mut after = None;
        loop {
            let page = InventoryArgs { after, limit: PAGE };
            let doubt = is_unknown.as_deref_mut();
            let told = self
                .asked::<_, HostInventory>(HOST_INVENTORY, &page, doubt)
                .await;
            let HostInventory { machines, next, .. } = match told {
                Err(Halt::Refused(error)) => {
                    let Self { machine, node, .. } = self;
                    tracing::warn!(%machine, %node, error = %error, "whether a machine runs is not known");
                    return Ok(Power::Unsure);
                }
                told => told?,
            };
            if let Some(seen) = machines.iter().find(|seen| seen.id == self.machine) {
                return Ok(match seen.state {
                    DomainState::Running => Power::On,
                    DomainState::Stopped => Power::Off,
                    _ => Power::Unsure,
                });
            }
            if next.is_none_or(|next| next >= self.machine) {
                return Ok(Power::Off);
            }
            if next <= after {
                return Ok(Power::Unsure);
            }
            after = next;
        }
    }

    async fn forward(
        &self,
        first: Stage,
        script: Option<&Script>,
        numbers: &PowerNumbers,
    ) -> Step<()> {
        let mut stage = first;
        loop {
            self.heed().await?;
            self.change(Change::Step { step: stage }).await?;
            stage = match (stage, script) {
                (Stage::Image, Some(script)) => self.image(script).await?,
                (Stage::Put, Some(script)) => {
                    self.ask::<_, MachineKept>(MACHINE_PUT, &script.put).await?;
                    Stage::Disk
                }
                (Stage::Disk, Some(script)) => self.disk(script).await?,
                (Stage::Seed, Some(script)) => {
                    let seed = self.seed(script).await?;
                    self.ask::<_, ()>(SEED_WRITE, &seed).await?;
                    Stage::Net
                }
                (Stage::Net, _) => {
                    let check = NetCheckArgs {
                        machine: self.machine,
                        epoch: self.epoch,
                    };
                    self.ask::<_, ()>(NET_CHECK, &check).await?;
                    self.ask::<_, ()>(NET_APPLY, &self.args(numbers.net))
                        .await?;
                    Stage::Start
                }
                (Stage::Start, _) => return self.start(numbers).await,
                (Stage::Shutdown, _) => {
                    self.shut_down(numbers).await?;
                    if !self.is_restart {
                        return self.done(None).await;
                    }
                    Stage::Net
                }
                (Stage::Reboot, _) => return self.restart(MACHINE_REBOOT, numbers).await,
                (Stage::Reset, _) => return self.restart(MACHINE_RESET, numbers).await,
                _ => return Err(Halt::Undone),
            };
        }
    }

    async fn restart(&self, op: &str, numbers: &PowerNumbers) -> Step<()> {
        let mut is_unknown = self.is_unknown;
        let args = self.args(numbers.guest);
        let told = self.asked::<_, ()>(op, &args, Some(&mut is_unknown)).await;
        let Err(Halt::Refused(error)) = told else {
            told?;
            return self.done(None).await;
        };
        let power = self.power(None).await?;
        if power != Power::Off {
            return self.refuse(&error, power).await;
        }
        let detail = detail_of(&error).unwrap_or_else(|| named(error.key()));
        let error = KeelError::conflict(OFF).param("detail", detail);
        self.refuse(&error, power).await
    }

    async fn shut_down(&self, numbers: &PowerNumbers) -> Step<()> {
        let mut is_unknown = self.is_unknown;
        if numbers.asked_at.is_none() {
            let args = self.args(numbers.guest);
            let told = self.asked::<_, ()>(MACHINE_SHUTDOWN, &args, Some(&mut is_unknown));
            match told.await {
                Err(Halt::Refused(error)) => {
                    return match self.power(None).await? {
                        Power::Off => Ok(()),
                        power => self.refuse(&error, power).await,
                    };
                }
                told => told?,
            }
            self.change(Change::Asked).await?;
        }
        let open = operation::going(&self.links.db, &self.watch.operation).await?;
        let open = open.ok_or(Halt::Ended)?;
        let asked_at = open.power_numbers()?.asked_at;
        let until = asked_at.ok_or_else(|| open.unreadable("numbers"))? + GUEST_PATIENCE;
        let mut looks = 0;
        loop {
            let power = self.power(Some(&mut is_unknown)).await?;
            if power == Power::Off {
                return Ok(());
            }
            if is_unknown && power == Power::On {
                is_unknown = false;
                self.change(Change::Silent { is_silent: false }).await?;
            }
            if self.links.clock.now() >= until {
                return self.refuse(&KeelError::conflict(GUEST_SILENT), power).await;
            }
            self.pause(self.links.config.rung(looks)).await?;
            looks = 1;
        }
    }

    fn args(&self, operation: Id) -> MachineArgs {
        MachineArgs {
            operation,
            machine: self.machine,
            epoch: self.epoch,
        }
    }

    async fn back(&self) -> Step<()> {
        let open = operation::going(&self.links.db, &self.watch.operation).await?;
        let open = open.ok_or(Halt::Ended)?;
        let mut next = open.way_back()?;
        while let Some(stage) = next {
            self.heed().await?;
            self.change_back(Change::Step { step: stage }).await?;
            match self.taken_back(stage, &open.back_numbers()?).await {
                Err(Halt::Refused(error)) => return self.stay(stage, &error).await,
                told => told?,
            }
            next = stage.next_back();
        }
        self.change_back(Change::Undone).await
    }

    async fn taken_back(&self, stage: Stage, numbers: &BackNumbers) -> Step<()> {
        match stage {
            Stage::Stop => match self.ask(MACHINE_STOP, &self.args(numbers.stop)).await {
                Err(Halt::Refused(error)) if error.key() == NOT_FOUND => Ok(()),
                told => told,
            },
            Stage::Trash => {
                let trash = DiskTrashArgs {
                    operation: numbers.trash,
                    machine: self.machine,
                    epoch: self.epoch,
                    disk: None,
                };
                self.ask(DISK_TRASH, &trash).await
            }
            Stage::Forget => self.ask(MACHINE_FORGET, &self.args(numbers.forget)).await,
            Stage::Drop => self.ask(NET_DROP, &self.args(numbers.drop)).await,
            _ => Err(Halt::Undone),
        }
    }

    async fn stay(&self, stage: Stage, error: &KeelError) -> Step<()> {
        let detail = detail_of(error);
        let key = named(error.key());
        let Attention { operation, .. } = self.watch;
        tracing::error!(%operation, node = %self.node, step = stage.as_str(), key, detail, "a machine that was to be taken off its node stays there with everything it holds");
        let may_run = stage == Stage::Stop || (stage == Stage::Trash && key == EXISTS);
        self.change_back(if may_run {
            Change::Unsure { detail }
        } else {
            Change::Stuck { error: key, detail }
        })
        .await
    }

    async fn image(&self, script: &Script) -> Step<Stage> {
        let Script { image, storage, .. } = script;
        let gone = || Halt::Refused(KeelError::conflict(IMAGE_GONE));
        let image = image.as_ref().ok_or_else(gone)?;
        let mut silences = 0;
        loop {
            self.heed().await?;
            let delivery = &self.links.delivery;
            match delivery
                .advance(image, &self.node, storage, &self.watch)
                .await
            {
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

    async fn disk(&self, script: &Script) -> Step<Stage> {
        let Numbers {
            disk,
            digest,
            rounds,
            ..
        } = self.numbers().await?;
        let digest = digest.ok_or_else(|| KeelError::internal(NO_DIGEST))?;
        let DiskSpec { id, size_mib, .. } = script.disk;
        let args = DiskCreateArgs {
            operation: disk,
            machine: self.machine,
            epoch: self.epoch,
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

    async fn seed(&self, script: &Script) -> Step<SeedWriteArgs> {
        let (machine, epoch) = (self.machine, self.epoch);
        let Links { db, cipher, .. } = self.links;
        let unreadable = || KeelError::internal(NO_SECRET).param("id", machine.to_string());
        let secrets = secret::read(db, cipher.as_ref(), &machine).await?;
        let Some(secrets) = secrets else {
            let open = operation::going(db, &self.watch.operation).await?;
            return Err(match open {
                None => Halt::Ended,
                Some(open) if open.is_undone() => Halt::Undone,
                Some(_) => unreadable().into(),
            });
        };
        let secrets: SeedSecrets =
            serde_json::from_str(secrets.expose()).map_err(|_| unreadable())?;
        Ok(SeedWriteArgs {
            operation: script.seed,
            machine,
            epoch,
            sources: SeedSources {
                instance: script.instance,
                hostname: script.put.spec.name.clone(),
                addresses: script.addresses.clone(),
                secrets: Some(secrets),
            },
            sealed: false,
        })
    }

    async fn start(&self, numbers: &PowerNumbers) -> Step<()> {
        let (net, start) = (self.args(numbers.net), self.args(numbers.start));
        let mut is_unknown = self.links.is_unknown(&self.machine).await?;
        let mut tries = Tries::default();
        loop {
            let ruled: Result<()> = self.attended(self.remote.op(NET_APPLY, &net)).await?;
            let is_asked = ruled.is_ok();
            let told: Result<MachineStarted> = match ruled {
                Ok(()) => {
                    self.allowed().await?;
                    self.attended(self.remote.op(MACHINE_START, &start)).await?
                }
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

    async fn allowed(&self) -> Step<()> {
        let Self { links, machine, .. } = self;
        if ban(&links.db, &machine.to_string()).await?.is_none() {
            return Ok(());
        }
        let is_off = self.power(None).await? == Power::Off;
        self.change(Change::Banned { is_off }).await
    }

    async fn off(&self, numbers: &PowerNumbers) -> Step<()> {
        let stop = self.args(numbers.stop);
        let mut is_silent = false;
        let mut tries = Tries::default();
        loop {
            self.heed().await?;
            let told: Result<()> = self.attended(self.remote.op(MACHINE_STOP, &stop)).await?;
            let Err(error) = told else {
                return self.done(None).await;
            };
            if !is_silent && is_in_doubt(false, error.key(), true) {
                is_silent = true;
                self.told(Change::Silent { is_silent }, Verdict::Off)
                    .await?;
            }
            tries.bear(error)?;
            self.pause(tries.rung(&self.links.config)).await?;
        }
    }

    async fn done(&self, machine_type: Option<String>) -> Step<()> {
        let machine_type = machine_type.filter(|name| {
            let is_known = is_a_word(name);
            if !is_known {
                let Self { machine, .. } = self;
                tracing::warn!(%machine, "the node named the type of a machine in a way the panel does not keep");
            }
            is_known
        });
        match self.verdict(Change::Done { machine_type }).await? {
            Verdict::Ended => Ok(()),
            Verdict::Off => Err(Halt::Off),
            Verdict::Undo => Err(Halt::Undone),
            Verdict::Forward => Err(Halt::Broken(
                KeelError::internal(WANTED).param("id", self.machine.to_string()),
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
        self.told(change, Verdict::Forward).await
    }

    async fn change_back(&self, change: Change) -> Step<()> {
        self.told(change, Verdict::Undo).await
    }

    async fn told(&self, change: Change, course: Verdict) -> Step<()> {
        let verdict = self.verdict(change).await?;
        if verdict == course {
            return Ok(());
        }
        Err(match verdict {
            Verdict::Off => Halt::Off,
            Verdict::Undo => Halt::Undone,
            Verdict::Ended => Halt::Ended,
            Verdict::Forward => {
                let operation = self.watch.operation.to_string();
                Halt::Broken(KeelError::internal(ORDER).param("id", operation))
            }
        })
    }

    async fn verdict(&self, change: Change) -> Result<Verdict> {
        let Attention { operation, .. } = self.watch;
        self.links.change(operation, &self.request, change).await
    }

    async fn ask<A, R>(&self, op: &str, args: &A) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        self.asked(op, args, None).await
    }

    async fn asked<A, R>(&self, op: &str, args: &A, mut is_unknown: Option<&mut bool>) -> Step<R>
    where
        A: Serialize + Sync,
        R: DeserializeOwned,
    {
        let mut tries = Tries {
            is_back: !self.watch.is_ahead,
            ..Tries::default()
        };
        loop {
            let error = match self.attended(self.remote.op(op, args)).await? {
                Ok(told) => return Ok(told),
                Err(error) => error,
            };
            if let Some(is_unknown) = is_unknown.as_deref_mut()
                && !*is_unknown
                && is_in_doubt(false, error.key(), true)
            {
                *is_unknown = true;
                self.change(Change::Silent { is_silent: true }).await?;
            }
            tries.bear(error)?;
            self.pause(tries.rung(&self.links.config)).await?;
        }
    }

    fn halted(&self) -> Halt {
        self.watch.of_the_task().map_or(Halt::Undone, Halt::Stopped)
    }
}

impl Heed for Drive<'_> {
    async fn heed(&self) -> Step<()> {
        match self.watch.halt().await? {
            Some(Halt::Off) => self.change(Change::Step { step: Stage::Off }).await,
            Some(halt) => Err(halt),
            None => Ok(()),
        }
    }
}

impl Tries {
    pub(crate) fn bear(&mut self, error: KeelError) -> Step<()> {
        let key = error.key();
        self.failures += 1;
        self.unavailable = if key == UNAVAILABLE {
            self.unavailable + 1
        } else {
            0
        };
        let is_damaged = self.is_back && [IO, DAMAGED].contains(&key);
        self.damaged += usize::from(is_damaged);
        if passing(key)
            || (1..=UNAVAILABLE_LIMIT).contains(&self.unavailable)
            || (is_damaged && self.damaged <= DAMAGED_LIMIT)
        {
            Ok(())
        } else if key.starts_with(OF_THE_PANEL) {
            Err(Halt::Broken(error))
        } else {
            Err(Halt::Refused(error))
        }
    }

    pub(crate) fn rung(&self, config: &MachineConfig) -> Duration {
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

pub(crate) fn named(key: &str) -> String {
    if is_a_word(key) { key } else { UNKNOWN }.to_owned()
}

pub(crate) fn detail_of(error: &KeelError) -> Option<String> {
    let params = error.params();
    let detail = params.get("detail").or_else(|| params.get("member"));
    let detail = detail.and_then(Value::as_str)?;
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
