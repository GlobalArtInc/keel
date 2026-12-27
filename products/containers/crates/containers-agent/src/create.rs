use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use keel_containers_engine::{Container, Inspect};
use keel_containers_rules::body::{self, Assigned, Prepared, StoredFile, docker, podman};
use keel_containers_rules::gate::{self, Operation};
use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{self, Facts, Reason};
use keel_containers_rules::names::{
    AdoptedName, ContainerId, ContainerPath, Digest, FileName, Name, NetworkId, OperationId,
};
use keel_containers_rules::policy::ContainerIds;
use keel_containers_rules::ports::{Published, Taken};
use keel_containers_rules::refusal::Refusal;
use keel_containers_rules::spec::{RecordedSpec, Spec, VolumeMount};
use keel_containers_rules::taint::{HostPath, Seen, Uses};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::changes::{clear, done, exists, kind as kind_of};
use crate::check::held_ports;
use crate::containers::{Bound, ContainerRecord, Made, Number, Numbered, Pending, Want};
use crate::describe::Asked;
use crate::files::{Content, FileText, HeldFile, Owner};
use crate::images::Found;
use crate::look::{Look, known_volume};
use crate::names::EngineName;
use crate::operations::Done;
use crate::refused::Refused;
use crate::secrets::Secrets;
use crate::server::{CHANGING, Held, READING, Server};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFile {
    pub name: FileName,
    pub content: FileText,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub op: OperationId,
    pub stack: Option<AdoptedName>,
    pub service: Option<AdoptedName>,
    pub spec: Spec,
    #[serde(default)]
    pub files: Vec<NewFile>,
    #[serde(default)]
    pub start: bool,
}

pub(crate) struct Ready {
    op: OperationId,
    pub(crate) target: Seen,
    pub(crate) digest: Digest,
    prepared: Prepared,
    body: Value,
    described: BTreeMap<String, Value>,
    files: BTreeSet<String>,
    nameless: Vec<AdoptedName>,
}

impl Ready {
    pub(crate) fn engine_name(&self) -> &str {
        self.prepared.engine_name()
    }

    pub(crate) fn published(&self) -> Vec<Published> {
        self.prepared.ports().to_vec()
    }

    pub(crate) fn recorded_spec(&self) -> RecordedSpec {
        self.prepared.spec().without_secrets()
    }
}

impl Server {
    pub fn create(&self, request: &Create) -> Result<Done, Refused> {
        let secrets = secrets_of(&request.spec, &request.files);
        self.create_hiding(request, &secrets)
            .map_err(|refused| refused.hiding(&secrets))
    }

    fn create_hiding(&self, request: &Create, secrets: &Secrets) -> Result<Done, Refused> {
        let op = &request.op;
        let args = self.args(request)?;
        let kind = kind_of("create")?;
        let guard = self.lock()?;
        if let Some(answer) = self.answered(op, &kind, &args)? {
            return answer;
        }
        let held = self.held(guard)?;
        let operations = self.store.operations();
        operations.begin(&held.guard, op, &kind, &args, SystemTime::now())?;
        let name = body::engine_name(&request.spec.name, op);
        let held = match self.clear_remains(&held, &name) {
            Ok(true) => self.held(held.guard)?,
            Ok(false) => held,
            Err(refused) => {
                return self.finish(&held.guard, op, Err(refused.hiding(secrets)));
            }
        };
        let created = self
            .create_or_find(&held, request, &name)
            .map_err(|refused| refused.hiding(secrets));
        let (number, id) = match created {
            Ok(created) => created,
            Err(refused) => return self.finish(&held.guard, op, Err(refused)),
        };
        let guard = held.guard;
        let started = self.held(guard).and_then(|held| {
            let container = held.look.expect(id.as_str())?;
            let answer = match request.start {
                true => self.run(&held, container),
                false => done(&held.look, container),
            };
            Ok((held, answer))
        });
        match started {
            Ok((held, answer)) => {
                let answer = answer.map_err(|refused| refused.hiding(secrets));
                self.finish(&held.guard, op, answer)
            }
            Err(refused) => {
                tracing::warn!(%refused, number = number.get(), "a container is made and not started");
                Err(refused)
            }
        }
    }

    fn clear_remains(&self, held: &Held<'_>, name: &str) -> Result<bool, Refused> {
        let left =
            made_as(&held.look, name).filter(|entry| entry.container.current.bound.is_none());
        let Some(Numbered { number, .. }) = left else {
            return Ok(false);
        };
        if let Some(id) = self.id_of(&held.look, name)? {
            clear(&held.look, &id)?;
        }
        self.store.containers().remove(&held.guard, *number)?;
        Ok(true)
    }

    fn create_or_find(
        &self,
        held: &Held<'_>,
        request: &Create,
        name: &str,
    ) -> Result<(Number, ContainerId), Refused> {
        let earlier = made_as(&held.look, name);
        if let Some(Numbered { number, container }) = earlier
            && let Some(bound) = &container.current.bound
        {
            return Ok((*number, bound.id.clone()));
        }
        name_is_free(&held.look, name)?;
        self.create_new(held, request, name)
    }

    fn create_new(
        &self,
        held: &Held<'_>,
        request: &Create,
        name: &str,
    ) -> Result<(Number, ContainerId), Refused> {
        let look = &held.look;
        let refusals = request.spec.check_before_resolving(&self.policy);
        if !refusals.is_empty() {
            return Err(refusals.into());
        }
        if request.stack.is_none() {
            name_is_free_in_networks(look, &request.spec)?;
        }
        let published = self.published(&request.spec.ports);
        self.addresses_are_here(&published)?;
        let by_containers: Vec<Taken> = match request.start {
            true => Vec::new(),
            false => look
                .containers
                .iter()
                .flat_map(|one| held_ports(look, one))
                .collect(),
        };
        self.ports_are_free(&published, &by_containers)?;
        let image = self.image(look, &request.spec.image)?;
        let ids = self.new_ids(held)?;
        let mut record = ContainerRecord {
            want: Want::Stopped,
            stack: request.stack.clone(),
            service: request.service.clone(),
            first_id: ids.map(ContainerIds::first),
            current: Made {
                engine_name: engine_name(name)?,
                image: image.digest.clone(),
                spec: request.spec.without_secrets(),
                files: Vec::new(),
                published,
                bound: None,
            },
            previous: None,
            pending: Some(Pending {
                operation: request.op.clone(),
                next: None,
                former: None,
                was_running: request.start,
            }),
        };
        let containers = self.store.containers();
        let number = containers.add(&held.guard, &record)?;
        let made = self
            .put_files(held, number, &record, &request.spec, &request.files)
            .and_then(|files| {
                let ready = self.ready(look, &request.spec, &request.op, &image, ids, &files)?;
                gate::allowed(
                    Operation::Create,
                    &ready.target,
                    &look.taint,
                    &look.facts.bounds,
                )?;
                record.current.files = files;
                record.current.spec = ready.recorded_spec();
                record.current.published = ready.published();
                containers.save(&held.guard, number, &record)?;
                self.make(held, &ready)
            });
        match made {
            Ok(bound) => {
                let id = bound.id.clone();
                record.current.bound = Some(bound);
                record.pending = None;
                containers.save(&held.guard, number, &record)?;
                Ok((number, id))
            }
            Err(refused) => {
                if !refused.is_passing()
                    && let Err(left) = self.forget_unmade(held, number, name)
                {
                    let number = number.get();
                    tracing::warn!(number, %left, "a container that is not made is not cleaned up");
                }
                Err(refused)
            }
        }
    }

    fn forget_unmade(&self, held: &Held<'_>, number: Number, name: &str) -> Result<(), Refused> {
        if self.id_of(&held.look, name)?.is_some() {
            return Err(exists(name));
        }
        self.store.containers().remove(&held.guard, number)?;
        Ok(())
    }

    pub(crate) fn new_ids(&self, held: &Held<'_>) -> Result<Option<ContainerIds>, Refused> {
        match held.look.engine() {
            Engine::Docker => Ok(None),
            Engine::PodmanLibpod => {
                let seen = held.look.ids_seen();
                Ok(Some(self.ranges()?.allocate(&held.guard, &seen)?))
            }
        }
    }

    pub(crate) fn put_files(
        &self,
        held: &Held<'_>,
        number: Number,
        record: &ContainerRecord,
        spec: &Spec,
        new: &[NewFile],
    ) -> Result<Vec<HeldFile>, Refused> {
        let files = self.store.files();
        let owner = Owner::Container(number);
        let mut contents = Vec::new();
        for file in new {
            let content = Content::new(file.content.as_str())?;
            contents.push((&file.name, content, file.secret));
        }
        let mut known = Vec::new();
        if record.current.bound.is_some() && !new.is_empty() {
            let mut staying = files.list(&owner)?;
            staying.retain(|held| new.iter().all(|file| file.name != held.name));
            known = files.put_aside(&held.guard, &owner, &contents, staying.len())?;
        } else {
            for (name, content, secret) in &contents {
                files.put(&held.guard, &owner, name, content, *secret)?;
            }
        }
        known.extend(files.list(&owner)?);
        if let Some(stack) = &record.stack {
            known.extend(files.list(&Owner::Stack(stack.clone()))?);
        }
        let wanted = spec.files.iter().chain(&spec.secrets);
        let mut found: Vec<HeldFile> = Vec::new();
        for file in wanted {
            if found.iter().any(|held| held.name == file.name) {
                continue;
            }
            found.extend(known.iter().find(|held| held.name == file.name).cloned());
        }
        Ok(found)
    }

    pub(crate) fn ready(
        &self,
        look: &Look,
        spec: &Spec,
        op: &OperationId,
        image: &Found,
        ids: Option<ContainerIds>,
        files: &[HeldFile],
    ) -> Result<Ready, Refused> {
        let mut spec = spec.clone();
        let nameless = name_volumes(&mut spec, image, op)?;
        for volume in &spec.volumes {
            let key = match look.facts.volumes.get(volume.name.as_str()) {
                Some(there) if there.driver == "local" && !there.has_options => continue,
                Some(_) => "containers.failed.volume_not_local",
                None if nameless.contains(&volume.name) => continue,
                None => "containers.failed.no_volume",
            };
            return Err(Refused::new(key).with("volume", &volume.name));
        }
        for folder in &spec.folders {
            self.folders().resolve(&folder.source)?;
        }
        let networks = networks_named(look, &spec);
        let stored = self.store.files().verify(files)?;
        let targets = targets(&spec, files, &stored);
        let prepared = Prepared::new(
            spec,
            &self.policy,
            Assigned {
                operation: op.clone(),
                ids,
                image: image.digest.clone(),
                image_user: image.user.clone(),
                image_labels: image.labels.keys().cloned().collect(),
                files: stored,
                networks: networks.clone(),
            },
        )?;
        let spec = prepared.spec();
        let body = match look.engine() {
            Engine::Docker => docker(&prepared),
            Engine::PodmanLibpod => podman(&prepared).map_err(|error| {
                Refused::new("containers.failed.user_numbers").with("message", error)
            })?,
        };
        let described = Asked {
            engine: look.engine(),
            spec,
            policy: &self.policy,
            body: &body,
            image_user: &image.user,
            image_labels: &image.labels,
            ids,
            ports: prepared.ports(),
            networks: &networks,
            files: &targets,
        }
        .described();
        self.engine_is_closed(look)?;
        Ok(Ready {
            op: op.clone(),
            target: Seen::planned(
                look.engine(),
                prepared.engine_name(),
                self.uses(look, spec, &networks)?,
                look.shares_ids(),
                &look.facts,
            ),
            digest: image.digest.clone(),
            body,
            described,
            files: targets.into_iter().map(|(source, _)| source).collect(),
            nameless,
            prepared,
        })
    }

    pub(crate) fn make(&self, held: &Held<'_>, ready: &Ready) -> Result<Bound, Refused> {
        let look = &held.look;
        if look.engine() == Engine::PodmanLibpod {
            self.ranges()?;
        }
        for name in &ready.nameless {
            self.make_volume(held, name.as_str(), &ready.op)?;
        }
        self.store.touched().add(&held.guard, &ready.target.uses)?;
        self.guard_ports(held, ready.prepared.ports())?;
        let name = ready.prepared.engine_name();
        let id = match look.client.containers(CHANGING).create(name, &ready.body) {
            Ok(created) => created.id,
            Err(error) if error.outcome_unknown() => self
                .id_of(look, name)?
                .ok_or_else(|| Refused::from(error))?,
            Err(error) => return Err(error.into()),
        };
        self.confirm(look, &id, ready).inspect_err(|refused| {
            if !refused.is_passing()
                && let Err(left) = clear(look, &id)
            {
                tracing::warn!(id, %left, "a container that is refused is left in the engine");
            }
        })
    }

    fn confirm(&self, look: &Look, id: &str, ready: &Ready) -> Result<Bound, Refused> {
        let (engine, described) = (look.engine(), &ready.described);
        let files = || ready.files.clone();
        let differs = |reasons: Vec<Reason>| {
            Refused::new("containers.failed.not_as_described").because(&reasons)
        };
        if engine == Engine::PodmanLibpod {
            let (inspect, facts) = self.not_started(look, id)?;
            kind::confirm_before_init(engine, &inspect.raw, files(), described, &facts)
                .map_err(differs)?;
            let prepared = look.client.containers(CHANGING).init(id);
            prepared.map_err(|error| self.not_prepared(ready.prepared.ports(), error))?;
        }
        let (inspect, facts) = self.not_started(look, id)?;
        let record =
            kind::confirm(engine, &inspect.raw, files(), described, &facts).map_err(differs)?;
        Ok(Bound {
            id: ContainerId::new(&record.id).map_err(|error| {
                Refused::new("containers.failed.engine_broken").with("message", error)
            })?,
            record,
        })
    }

    fn not_started(&self, look: &Look, id: &str) -> Result<(Inspect<Container>, Facts), Refused> {
        let inspect = look.client.containers(READING).inspect(id)?;
        if inspect.typed.state.running {
            return Err(Refused::new("containers.failed.started_elsewhere"));
        }
        let facts = self.facts_with(look, &inspect)?;
        Ok((inspect, facts))
    }

    pub(crate) fn id_of(&self, look: &Look, name: &str) -> Result<Option<String>, Refused> {
        let listed = look.client.containers(READING).list(true)?;
        Ok(listed
            .into_iter()
            .find(|one| one.names.iter().any(|known| known == name))
            .map(|one| one.id))
    }

    fn facts_with(&self, look: &Look, inspect: &Inspect<Container>) -> Result<Facts, Refused> {
        let volumes = look.client.volumes(READING).list()?;
        let known: BTreeMap<_, _> = volumes
            .iter()
            .map(|volume| (volume.name.clone(), known_volume(volume)))
            .collect();
        Ok(Facts {
            real_paths: self.paths_of(&known, std::slice::from_ref(inspect)),
            volumes: known,
            oci: self.runtime_config(look.engine(), &inspect.raw),
            ..look.facts.clone()
        })
    }

    fn uses(
        &self,
        look: &Look,
        spec: &Spec,
        networks: &BTreeMap<Name, NetworkId>,
    ) -> Result<Uses, Refused> {
        let mut uses = Uses::default();
        for volume in &spec.volumes {
            uses.volumes.insert(volume.name.to_string());
        }
        for folder in &spec.folders {
            let path = self
                .policy
                .folder(&folder.source)
                .and_then(|path| HostPath::parse(&path))
                .ok_or_else(|| {
                    Refused::new("containers.failed.folder").with("folder", &folder.source)
                })?;
            uses.add_folder(path, !folder.read_only, &look.facts);
        }
        uses.networks = networks.values().map(ToString::to_string).collect();
        Ok(uses)
    }
}

pub(crate) fn secrets_of(spec: &Spec, files: &[NewFile]) -> Secrets {
    files
        .iter()
        .filter(|file| file.secret)
        .fold(Secrets::of(spec), |secrets, file| {
            secrets.and(file.content.as_str())
        })
}

fn made_as<'a>(look: &'a Look, name: &str) -> Option<&'a Numbered> {
    let mut records = look.records.iter();
    records.find(|entry| entry.container.current.engine_name.as_str() == name)
}

pub(crate) fn name_is_free(look: &Look, name: &str) -> Result<(), Refused> {
    match look.containers.iter().any(|one| one.seen.name == name) {
        true => Err(exists(name)),
        false => Ok(()),
    }
}

fn name_is_free_in_networks(look: &Look, spec: &Spec) -> Result<(), Refused> {
    let name = &spec.name;
    let taken = spec
        .networks
        .iter()
        .find(|network| network.aliases.contains(name) && look.has_name(&network.name, name, &[]));
    match taken {
        Some(network) => {
            let refusal = Refusal::new("containers.refusal.name_taken", "name")
                .with("name", name)
                .with("network", &network.name);
            Err(vec![refusal].into())
        }
        None => Ok(()),
    }
}

pub(crate) fn engine_name(name: &str) -> Result<EngineName, Refused> {
    EngineName::new(name)
        .map_err(|error| Refused::new("containers.failed.state").with("message", error))
}

fn networks_named(look: &Look, spec: &Spec) -> BTreeMap<Name, NetworkId> {
    let mut found = BTreeMap::new();
    for network in &spec.networks {
        let mut named = look
            .networks
            .iter()
            .filter(|known| known.name == network.name.as_str());
        if let (Some(only), None) = (named.next(), named.next())
            && let Ok(id) = NetworkId::new(&only.id)
        {
            found.insert(network.name.clone(), id);
        }
    }
    found
}

fn targets(spec: &Spec, files: &[HeldFile], stored: &[StoredFile]) -> Vec<(String, String)> {
    spec.files
        .iter()
        .chain(&spec.secrets)
        .filter_map(|wanted| {
            let place = files.iter().position(|held| held.name == wanted.name)?;
            let source = stored.get(place)?.path().to_owned();
            Some((source, wanted.target.to_string()))
        })
        .collect()
}

fn name_volumes(
    spec: &mut Spec,
    image: &Found,
    op: &OperationId,
) -> Result<Vec<AdoptedName>, Refused> {
    let taken: BTreeSet<&str> = spec
        .volumes
        .iter()
        .map(|volume| &volume.target)
        .chain(spec.folders.iter().map(|folder| &folder.target))
        .chain(spec.tmpfs.iter().map(|tmpfs| &tmpfs.target))
        .chain(
            spec.files
                .iter()
                .chain(&spec.secrets)
                .map(|file| &file.target),
        )
        .map(ContainerPath::as_str)
        .collect();
    let refused = |path: &str| Refused::new("containers.failed.image_volume").with("path", path);
    let name_at = |path: &str| {
        let hash = Digest::of(format!("{op} {path}").as_bytes());
        AdoptedName::new(hash.hex()).map_err(|_| refused(path))
    };
    let mut names = Vec::new();
    for volume in &spec.volumes {
        if name_at(volume.target.as_str())? == volume.name {
            names.push(volume.name.clone());
        }
    }
    let mut nameless = Vec::new();
    for path in image
        .volumes
        .iter()
        .filter(|path| !taken.contains(path.as_str()))
    {
        nameless.push(VolumeMount {
            name: name_at(path)?,
            target: ContainerPath::new(path).map_err(|_| refused(path))?,
            read_only: false,
        });
    }
    names.extend(nameless.iter().map(|volume| volume.name.clone()));
    spec.volumes.extend(nameless);
    Ok(names)
}
