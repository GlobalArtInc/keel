use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use keel_containers_engine::{Kind as EngineKind, Stats, Usage};
use keel_containers_rules::gate::{self, EngineOperation, Operation as Wanted};
use keel_containers_rules::images::label_is_open;
use keel_containers_rules::kind::{Kind, Reason};
use keel_containers_rules::names::{
    AdoptedName, ContainerId, Digest, FileName, ImageRef, OperationId,
};
use keel_containers_rules::policy::is_private;
use keel_containers_rules::ports::{Published, has_panel_for};
use keel_containers_rules::spec::RecordedSpec;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::containers::{ContainerRecord, Number, Want};
use crate::error::Error;
use crate::files::{FileText, HeldFile, Owner};
use crate::look::{Look, Watched};
use crate::mounts::MountView;
use crate::operations::{Failure, Operation, Outcome};
use crate::refused::Refused;
use crate::server::{READING, Server, name_of};
use crate::steps::goes_on;

const MOST_SAMPLES: usize = 256;
const RESTART_POLICY: &str = "/HostConfig/RestartPolicy/Name";
const UNIT_LABEL: &str = "PODMAN_SYSTEMD_UNIT";
const NO_RESTARTS: [&str; 2] = ["", "no"];
const BRIDGE: &str = "bridge";
const BRIDGES_OF_DOCKER: [&str; 2] = ["docker0", "docker_gwbridge"];
const BRIDGE_MODE: &str = "mode";
const NOT_OF_THE_ENGINE: &str = "unmanaged";
const SHORT_ID: usize = 12;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EngineView {
    pub kind: &'static str,
    pub version: String,
    pub api: String,
    pub storage_driver: String,
    pub root_dir: String,
    pub shares_ids: bool,
    pub accepts_shared_ids: bool,
    pub memory_total: Option<u64>,
    pub memory_available: Option<u64>,
    pub memory_max: u64,
    pub problems: Vec<Refused>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContainerView {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub reasons: Vec<Reason>,
    pub shares_ids: bool,
    pub drifted: bool,
    pub is_previous: bool,
    pub status: String,
    pub running: bool,
    pub health: Option<String>,
    pub exit_code: i64,
    pub created: String,
    pub started_at: String,
    pub finished_at: String,
    pub restarts: i64,
    pub image: String,
    pub labels: BTreeMap<String, String>,
    pub volumes: Vec<String>,
    pub networks: Vec<String>,
    pub ports: Vec<PortView>,
    pub record: Option<RecordView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PortView {
    pub address: String,
    pub server_port: u16,
    pub container_port: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RecordView {
    pub number: Number,
    pub stack: Option<AdoptedName>,
    pub service: Option<AdoptedName>,
    pub name: String,
    pub want: Want,
    pub reference: ImageRef,
    pub image: Digest,
    pub has_previous: bool,
    pub operation: Option<OperationId>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Listed {
    pub containers: Vec<ContainerView>,
    pub missing: Vec<RecordView>,
    pub broken: Vec<BrokenView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BrokenView {
    pub file: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct One {
    pub id: ContainerId,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub view: ContainerView,
    pub spec: Option<RecordedSpec>,
    pub previous: Option<RecordedSpec>,
    pub files: Vec<FileView>,
    pub mounts: Vec<MountView>,
    pub published: Vec<Published>,
    pub restart_policy: Option<String>,
    pub restarts_at_boot: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileView {
    pub owner: Owner,
    pub name: String,
    pub size: u64,
    pub secret: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRead {
    pub id: ContainerId,
    pub name: FileName,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileContent {
    pub name: FileName,
    pub size: u64,
    pub content: FileText,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Samples {
    pub ids: Vec<ContainerId>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct EnvValue {
    pub name: String,
    pub value: String,
    pub secret: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SampleView {
    pub cpu_total: u64,
    pub cpu_system: u64,
    pub online_cpus: u64,
    pub memory_usage: u64,
    pub memory_inactive_file: u64,
    pub memory_limit: u64,
    pub pids: u64,
    pub network_received: u64,
    pub network_sent: u64,
    pub block_read: u64,
    pub block_written: u64,
}

impl From<Stats> for SampleView {
    fn from(stats: Stats) -> Self {
        Self {
            cpu_total: stats.cpu_total,
            cpu_system: stats.cpu_system,
            online_cpus: stats.online_cpus,
            memory_usage: stats.memory_usage,
            memory_inactive_file: stats.memory_inactive_file,
            memory_limit: stats.memory_limit,
            pids: stats.pids,
            network_received: stats.network_received,
            network_sent: stats.network_sent,
            block_read: stats.block_read,
            block_written: stats.block_written,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UsageView {
    pub layers: i64,
    pub images: BTreeMap<String, i64>,
    pub containers: BTreeMap<String, i64>,
    pub volumes: BTreeMap<String, i64>,
}

impl From<Usage> for UsageView {
    fn from(usage: Usage) -> Self {
        let volumes = usage.volumes.into_iter();
        Self {
            layers: usage.layers_size,
            images: usage
                .images
                .into_iter()
                .map(|one| (one.id, one.size))
                .collect(),
            containers: usage
                .containers
                .into_iter()
                .map(|one| (one.id, one.size_rw))
                .collect(),
            volumes: volumes
                .filter_map(|one| Some((one.name, one.used?.size)))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImageView {
    pub id: String,
    pub tags: Vec<String>,
    pub digests: Vec<String>,
    pub created: i64,
    pub size: i64,
    pub used_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VolumeView {
    pub name: String,
    pub driver: String,
    pub created: String,
    pub has_options: bool,
    pub is_ours: bool,
    pub used_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetworkView {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub internal: bool,
    pub is_ours: bool,
    pub used_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Addresses {
    pub addresses: Vec<IpAddr>,
    pub site: IpAddr,
    pub panel_known: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OperationView {
    pub id: OperationId,
    pub kind: String,
    pub container: Option<Number>,
    pub step: Option<String>,
    pub cause: Option<Failure>,
    pub stuck: Option<Failure>,
    pub outcome: Option<Outcome>,
    pub started: u64,
    pub changed: u64,
}

impl std::fmt::Debug for EnvValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EnvValue")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Server {
    pub fn engine_info(&self) -> Result<EngineView, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::EngineInfo, &look.taint)?;
        let mut problems = Vec::new();
        let mut note = |found: Result<(), Refused>| problems.extend(found.err());
        note(self.engine_is_closed(&look));
        let room = self
            .host
            .has_room_for_images(&look.storage(), self.policy.min_free());
        note(room.map(drop).map_err(Refused::from));
        if look.client.kind() == keel_containers_engine::Kind::Podman {
            note(self.ranges().map(drop));
        }
        let memory = self.host.memory().map_err(Refused::from);
        let shown = memory.as_ref().ok().copied();
        note(memory.map(drop));
        Ok(EngineView {
            kind: name_of(look.info.kind),
            version: look.info.version.clone(),
            api: look.info.api.to_string(),
            storage_driver: look.info.storage_driver.clone(),
            root_dir: look.info.root_dir.clone(),
            shares_ids: look.shares_ids(),
            accepts_shared_ids: look.facts.bounds.accept_shared_ids,
            memory_total: shown.map(|memory| memory.total),
            memory_available: shown.map(|memory| memory.available),
            memory_max: self.policy.memory_max(),
            problems,
        })
    }

    pub fn usage(&self) -> Result<UsageView, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::Usage, &look.taint)?;
        Ok(look.client.images(READING).usage()?.into())
    }

    pub fn list(&self) -> Result<Listed, Refused> {
        let look = self.look()?;
        let mut containers = Vec::new();
        for container in &look.containers {
            self.may_read(&look, container, Wanted::List)?;
            containers.push(self.view(&look, container));
        }
        let missing = look.records.iter().filter(|entry| {
            let bound = entry.container.current.bound.as_ref();
            bound.is_none_or(|bound| look.find(bound.id.as_str()).is_none())
        });
        Ok(Listed {
            missing: missing
                .map(|entry| record_view(entry.number, &entry.container))
                .collect(),
            broken: look
                .broken
                .iter()
                .map(|broken| BrokenView {
                    file: broken.file.clone(),
                    reason: broken.reason.to_string(),
                })
                .collect(),
            containers,
        })
    }

    pub fn get(&self, request: &One) -> Result<Detail, Refused> {
        let look = self.look()?;
        let container = look.expect(request.id.as_str())?;
        self.may_read(&look, container, Wanted::Get)?;
        let recorded = look.recorded(&container.seen.id);
        let files = recorded.map(|(_, made)| made.files.as_slice());
        let published = match (container.seen.verdict.kind, recorded) {
            (Kind::Own, Some((_, made))) => made.published.clone(),
            _ => Vec::new(),
        };
        let restart_policy = restart_policy_of(&container.inspect.raw);
        let is_left_to_podman = restart_policy.is_some()
            && container.seen.verdict.kind != Kind::Own
            && look.client.kind() == EngineKind::Podman
            && !container
                .inspect
                .typed
                .config
                .labels
                .contains_key(UNIT_LABEL);
        Ok(Detail {
            view: self.view(&look, container),
            spec: recorded.map(|(_, made)| made.spec.clone()),
            previous: recorded
                .and_then(|(entry, _)| entry.container.previous.as_ref())
                .map(|made| made.spec.clone()),
            files: files.unwrap_or_default().iter().map(file_view).collect(),
            mounts: self.mounts(&container.inspect.raw),
            published,
            restart_policy,
            restarts_at_boot: is_left_to_podman.then(|| self.restarts_at_boot()).flatten(),
        })
    }

    pub fn file_read(&self, request: &FileRead) -> Result<FileContent, Refused> {
        let look = self.look()?;
        let container = look.expect(request.id.as_str())?;
        self.may_read(&look, container, Wanted::FileRead)?;
        let recorded = look.recorded(&container.seen.id);
        let made = recorded.map(|(_, made)| made);
        if made.is_some_and(|made| made.hides(&request.name)) {
            return Err(Refused::of_secret_file(&request.name));
        }
        let file = made
            .and_then(|made| made.file(&request.name))
            .ok_or_else(|| Refused::of_missing_file(&request.name, "name"))?;
        Ok(FileContent {
            name: file.name.clone(),
            size: file.size,
            content: self.store.files().text(file)?,
        })
    }

    fn restarts_at_boot(&self) -> Option<bool> {
        self.system
            .restarts_at_boot()
            .inspect_err(|error| {
                tracing::warn!(
                    %error,
                    "it is not known whether Podman starts containers with the server"
                );
            })
            .ok()
    }

    pub fn samples(&self, request: &Samples) -> Result<BTreeMap<String, SampleView>, Refused> {
        if request.ids.len() > MOST_SAMPLES {
            return Err(Refused::new("containers.failed.limit").with("most", MOST_SAMPLES));
        }
        let look = self.look()?;
        let mut samples = BTreeMap::new();
        for id in &request.ids {
            let Some(container) = look.find(id.as_str()).filter(|one| one.is_running()) else {
                continue;
            };
            self.may_read(&look, container, Wanted::Samples)?;
            match look.client.containers(READING).stats_once(id.as_str()) {
                Ok(stats) => {
                    samples.insert(id.to_string(), stats.into());
                }
                Err(error) => {
                    tracing::warn!(id = id.as_str(), %error, "a container gives no sample");
                }
            }
        }
        Ok(samples)
    }

    pub fn env_read(&self, request: &One) -> Result<Vec<EnvValue>, Refused> {
        let look = self.look()?;
        let container = look.expect(request.id.as_str())?;
        self.may_read(&look, container, Wanted::EnvRead)?;
        let recorded = look.recorded(&container.seen.id);
        let is_secret = |name: &str| {
            recorded.is_some_and(|(_, made)| {
                let mut variables = made.spec.variables.iter();
                variables.any(|variable| variable.is_secret() && variable.name().as_str() == name)
            })
        };
        let entries = container.inspect.raw.pointer("/Config/Env");
        let entries = entries.and_then(Value::as_array).into_iter().flatten();
        Ok(entries
            .filter_map(Value::as_str)
            .map(|entry| entry.split_once('=').unwrap_or((entry, "")))
            .map(|(name, value)| EnvValue {
                name: name.to_owned(),
                value: value.to_owned(),
                secret: is_secret(name),
            })
            .collect())
    }

    pub fn image_list(&self) -> Result<Vec<ImageView>, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::ImageList, &look.taint)?;
        let images = look.client.images(READING).list()?;
        Ok(images
            .into_iter()
            .map(|image| ImageView {
                used_by: look
                    .containers
                    .iter()
                    .filter(|one| one.inspect.typed.image_id == image.id)
                    .map(|one| one.seen.name.clone())
                    .collect(),
                id: image.id,
                tags: image.repo_tags,
                digests: image.repo_digests,
                created: image.created,
                size: image.size,
            })
            .collect())
    }

    pub fn volume_list(&self) -> Result<Vec<VolumeView>, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::VolumeList, &look.taint)?;
        let ours = self.store.ours().get()?;
        Ok(look
            .volumes
            .iter()
            .map(|volume| VolumeView {
                name: volume.name.clone(),
                driver: volume.driver.clone(),
                created: volume.created_at.clone(),
                has_options: !volume.options.is_empty(),
                is_ours: ours.has_volume(volume),
                used_by: names_of(&look, |one| one.seen.uses.volumes.contains(&volume.name)),
            })
            .collect())
    }

    pub fn network_list(&self) -> Result<Vec<NetworkView>, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::NetworkList, &look.taint)?;
        let ours = self.store.ours().get()?;
        Ok(look
            .networks
            .iter()
            .map(|network| NetworkView {
                id: network.id.clone(),
                name: network.name.clone(),
                driver: network.driver.clone(),
                internal: network.internal,
                is_ours: ours.has_network(&network.id),
                used_by: names_of(&look, |one| {
                    let networks = &one.seen.uses.networks;
                    networks.contains(&network.id) || networks.contains(&network.name)
                }),
            })
            .collect())
    }

    pub fn addresses(&self) -> Result<Addresses, Refused> {
        let look = self.look()?;
        gate::allowed_on_engine(EngineOperation::NetworkList, &look.taint)?;
        let interfaces = self.interfaces()?;
        let bridges = bridges_of(&look);
        let site = self.policy.site_address();
        let found: BTreeSet<(bool, IpAddr)> = interfaces
            .into_iter()
            .filter(|one| !bridges.contains(&one.name))
            .map(|one| one.address)
            .filter(|address| *address != site && is_reached_from_outside(*address))
            .map(|address| (is_private(address), address))
            .collect();
        Ok(Addresses {
            addresses: found.into_iter().map(|(_, address)| address).collect(),
            site,
            panel_known: has_panel_for(site, &self.policy),
        })
    }

    pub fn op_state(&self, op: &OperationId) -> Result<OperationView, Refused> {
        let operation = self.store.operations().get(op)?;
        let operation = operation.ok_or_else(|| Error::UnknownOperation(op.clone()))?;
        Ok(OperationView {
            id: operation.id,
            kind: operation.kind.to_string(),
            container: operation.container,
            step: operation.step.map(|step| step.to_string()),
            cause: operation.cause,
            stuck: operation.stuck,
            outcome: operation.outcome,
            started: operation.started,
            changed: operation.changed,
        })
    }

    pub fn update_state(&self, op: &OperationId) -> Result<OperationView, Refused> {
        let operation = self.store.operations().get(op)?;
        match operation.is_some_and(|operation: Operation| goes_on(&operation)) {
            true => self.op_state(op),
            false => Err(Refused::new("containers.failed.not_a_change")),
        }
    }

    fn may_read(
        &self,
        look: &Look,
        container: &Watched,
        operation: Wanted<'_>,
    ) -> Result<(), Refused> {
        Ok(gate::allowed(
            operation,
            &container.seen,
            &look.taint,
            &look.facts.bounds,
        )?)
    }

    fn view(&self, look: &Look, container: &Watched) -> ContainerView {
        let (seen, typed) = (&container.seen, &container.inspect.typed);
        let recorded = look.recorded(&seen.id);
        let labels = typed.config.labels.iter();
        ContainerView {
            id: seen.id.clone(),
            name: seen.name.clone(),
            kind: seen.verdict.kind,
            reasons: seen.verdict.reasons.clone(),
            shares_ids: seen.verdict.shared_ids,
            drifted: seen.verdict.drifted,
            is_previous: recorded
                .is_some_and(|(entry, made)| !std::ptr::eq(made, &entry.container.current)),
            status: typed.state.status.clone(),
            running: typed.state.running,
            health: typed
                .state
                .health
                .as_ref()
                .map(|health| health.status.clone()),
            exit_code: typed.state.exit_code,
            created: typed.created.clone(),
            started_at: typed.state.started_at.clone(),
            finished_at: typed.state.finished_at.clone(),
            restarts: typed.restart_count,
            image: typed.config.image.clone(),
            labels: labels
                .filter(|(name, _)| label_is_open(name, &self.policy))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            volumes: seen.uses.volumes.iter().cloned().collect(),
            networks: networks_of(&container.inspect.raw),
            ports: ports_of(&container.inspect.raw),
            record: recorded.map(|(entry, _)| record_view(entry.number, &entry.container)),
        }
    }
}

fn names_of(look: &Look, is_used: impl Fn(&Watched) -> bool) -> Vec<String> {
    let containers = look.containers.iter().filter(|one| is_used(one));
    containers.map(|one| one.seen.name.clone()).collect()
}

fn bridges_of(look: &Look) -> BTreeSet<String> {
    let bridges = look.networks.iter().filter(|network| {
        let mode = network.options.get(BRIDGE_MODE);
        network.driver == BRIDGE && mode.is_none_or(|mode| mode != NOT_OF_THE_ENGINE)
    });
    let named = bridges.filter_map(|network| match look.client.kind() {
        EngineKind::Docker if network.interface.is_none() => {
            Some(format!("br-{}", network.id.get(..SHORT_ID)?))
        }
        EngineKind::Docker | EngineKind::Podman => network.interface.clone(),
    });
    named.chain(BRIDGES_OF_DOCKER.map(str::to_owned)).collect()
}

fn is_reached_from_outside(address: IpAddr) -> bool {
    let is_of_the_link = match address {
        IpAddr::V4(address) => address.is_link_local(),
        IpAddr::V6(address) => address.is_unicast_link_local(),
    };
    !is_of_the_link
        && !address.is_loopback()
        && !address.is_unspecified()
        && !address.is_multicast()
}

fn restart_policy_of(inspect: &Value) -> Option<String> {
    let name = inspect.pointer(RESTART_POLICY)?.as_str()?;
    (!NO_RESTARTS.contains(&name)).then(|| name.to_owned())
}

fn networks_of(inspect: &Value) -> Vec<String> {
    let networks = inspect.pointer("/NetworkSettings/Networks");
    let networks = networks.and_then(Value::as_object).into_iter().flatten();
    networks.map(|(name, _)| name.clone()).collect()
}

fn ports_of(inspect: &Value) -> Vec<PortView> {
    let bindings = inspect.pointer("/HostConfig/PortBindings");
    let bindings = bindings.and_then(Value::as_object).into_iter().flatten();
    bindings
        .flat_map(|(container_port, places)| {
            let places = places.as_array().into_iter().flatten();
            places.filter_map(move |place| {
                let field = |name: &str| place.get(name).and_then(Value::as_str);
                Some(PortView {
                    address: field("HostIp").unwrap_or_default().to_owned(),
                    server_port: field("HostPort")?.parse().ok()?,
                    container_port: container_port.clone(),
                })
            })
        })
        .collect()
}

fn record_view(number: Number, record: &ContainerRecord) -> RecordView {
    RecordView {
        number,
        stack: record.stack.clone(),
        service: record.service.clone(),
        name: record.current.spec.name.to_string(),
        want: record.want,
        reference: record.current.spec.image.reference.clone(),
        image: record.current.image.clone(),
        has_previous: record.previous.is_some(),
        operation: record
            .pending
            .as_ref()
            .map(|pending| pending.operation.clone()),
    }
}

fn file_view(file: &HeldFile) -> FileView {
    FileView {
        owner: file.owner.clone(),
        name: file.name.to_string(),
        size: file.size,
        secret: file.secret,
    }
}
