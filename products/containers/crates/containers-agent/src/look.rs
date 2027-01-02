use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use keel_containers_engine::{
    Container, ContainerState, Engine as Client, Error as EngineError, Info, Inspect, Kind, Volume,
};
use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{self, Bounds, Facts, IdRange, Record};
use keel_containers_rules::names::{ContainerId, Name};
use keel_containers_rules::policy::{SharedIds, Span};
use keel_containers_rules::taint::{HostPath, Seen, Taint};
use serde_json::Value;

use crate::accounts::Accounts;
use crate::containers::{Made, Numbered};
use crate::dir::descend;
use crate::error::Error;
use crate::folders::Remap;
use crate::host::Storage;
use crate::known::Reached;
use crate::paths::real_path;
use crate::refused::Refused;
use crate::server::{READING, Server, name_of};
use crate::store::{Broken, Entry};

const RUNTIME_CONFIG_LIMIT: u64 = 4 << 20;
const PODMAN_BORROWER: &str = "containers";
const STOPPING: &str = "stopping";

pub(crate) struct Look {
    pub(crate) client: Client,
    pub(crate) info: Info,
    pub(crate) facts: Facts,
    pub(crate) remap: Option<Remap>,
    pub(crate) taint: Taint,
    pub(crate) containers: Vec<Watched>,
    pub(crate) volumes: Vec<Volume>,
    pub(crate) networks: Vec<keel_containers_engine::Network>,
    pub(crate) records: Vec<Numbered>,
    pub(crate) broken: Vec<Broken>,
}

pub(crate) struct Watched {
    pub(crate) seen: Seen,
    pub(crate) inspect: Inspect<Container>,
}

impl Watched {
    pub(crate) fn is_running(&self) -> bool {
        self.inspect.typed.state.running
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.inspect.typed.state.paused
    }

    pub(crate) fn is_alive(&self) -> bool {
        is_alive(&self.inspect.typed.state)
    }
}

impl Look {
    pub(crate) fn engine(&self) -> Engine {
        rules_name(self.client.kind())
    }

    pub(crate) fn storage(&self) -> Storage {
        Storage::from(&self.info)
    }

    pub(crate) fn find(&self, id: &str) -> Option<&Watched> {
        self.containers.iter().find(|one| one.seen.id == id)
    }

    pub(crate) fn expect(&self, id: &str) -> Result<&Watched, Refused> {
        self.find(id)
            .ok_or_else(|| Refused::new("containers.failed.no_container").with("id", id))
    }

    pub(crate) fn recorded(&self, id: &str) -> Option<(&Numbered, &Made)> {
        recorded(&self.records, id)
    }

    pub(crate) fn keeps_names(&self, network: &Name) -> bool {
        let mut named = self.networks_named(network);
        named.any(|known| !known.without_names)
    }

    pub(crate) fn has_name(&self, network: &Name, name: &Name, except: &[&ContainerId]) -> bool {
        let is_same = |known: &str| known.eq_ignore_ascii_case(name.as_str());
        let is_network = |known: &str| {
            known == network.as_str() || self.networks_named(network).any(|one| one.id == known)
        };
        self.containers
            .iter()
            .filter(|one| except.iter().all(|id| id.as_str() != one.seen.id))
            .any(|one| {
                let joined = one.inspect.raw.pointer("/NetworkSettings/Networks");
                let joined = joined.and_then(Value::as_object).into_iter().flatten();
                joined
                    .filter(|(key, attachment)| {
                        let id = attachment.get("NetworkID").and_then(Value::as_str);
                        is_network(key.as_str()) || id.is_some_and(is_network)
                    })
                    .any(|(_, attachment)| {
                        let mut names = ["Aliases", "DNSNames"]
                            .into_iter()
                            .filter_map(|list| attachment.get(list)?.as_array())
                            .flatten()
                            .filter_map(Value::as_str);
                        is_same(&one.seen.name) || names.any(is_same)
                    })
            })
    }

    fn networks_named(
        &self,
        name: &Name,
    ) -> impl Iterator<Item = &keel_containers_engine::Network> {
        self.networks
            .iter()
            .filter(move |known| known.name == name.as_str())
    }

    pub(crate) fn shares_ids(&self) -> bool {
        self.engine() == Engine::Docker && self.facts.remapped.is_none()
    }

    pub(crate) fn ids_seen(&self) -> Vec<Span> {
        self.containers
            .iter()
            .flat_map(|one| ids_of(&one.inspect.raw))
            .collect()
    }
}

impl Server {
    pub(crate) fn look(&self) -> Result<Look, Refused> {
        self.look_through(self.reach()?)
    }

    pub(crate) fn look_and_wake(&self) -> Result<Look, Refused> {
        self.look_through(self.reach_and_wake()?)
    }

    fn look_through(&self, mut reached: Reached) -> Result<Look, Refused> {
        let info = reached.info()?;
        let client = reached.client;
        let mut inspected = Vec::new();
        for summary in client.containers(READING).list(true)? {
            match client.containers(READING).inspect(&summary.id) {
                Ok(inspect) => inspected.push(inspect),
                Err(EngineError::NotFound { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let volumes = client.volumes(READING).list()?;
        let networks = client.networks(READING).list()?;
        let (mut records, mut broken) = (Vec::new(), Vec::new());
        for entry in self.store.containers().list()? {
            match entry {
                Entry::Whole(record) => records.push(record),
                Entry::Broken(record) => broken.push(record),
            }
        }
        let remap = info
            .userns_remap
            .then(|| remap_of(&info.root_dir))
            .flatten();
        let known: BTreeMap<String, kind::Volume> = volumes
            .iter()
            .map(|volume| (volume.name.clone(), known_volume(volume)))
            .collect();
        let (remapped, separate_ids) = self.separate_ids(remap);
        let mut facts = Facts {
            bounds: self.bounds(&info, remap)?,
            real_paths: self.paths_of(&known, &inspected),
            volumes: known,
            networks: networks.iter().map(known_network).collect(),
            remapped,
            separate_ids,
            version: format!("{} {} {}", name_of(info.kind), info.version, info.api),
            oci: None,
        };
        let engine = rules_name(info.kind);
        let mut containers = Vec::new();
        for inspect in inspected {
            containers.push(self.watched(engine, inspect, &records, &mut facts));
        }
        Ok(Look {
            taint: self.taint(&containers, &facts)?,
            client,
            info,
            facts,
            remap,
            containers,
            volumes,
            networks,
            records,
            broken,
        })
    }

    pub(crate) fn look_again(&self, look: &mut Look, id: &str) -> Result<(), Refused> {
        let found = look.client.containers(READING).inspect(id);
        look.containers.retain(|one| one.seen.id != id);
        match found {
            Ok(inspect) => {
                let paths = self.paths_of(&BTreeMap::new(), std::slice::from_ref(&inspect));
                look.facts.real_paths.extend(paths);
                let engine = look.engine();
                let seen = self.watched(engine, inspect, &look.records, &mut look.facts);
                look.containers.push(seen);
            }
            Err(EngineError::NotFound { .. }) => {}
            Err(error) => return Err(error.into()),
        }
        look.taint = self.taint(&look.containers, &look.facts)?;
        Ok(())
    }

    fn watched(
        &self,
        engine: Engine,
        inspect: Inspect<Container>,
        records: &[Numbered],
        facts: &mut Facts,
    ) -> Watched {
        facts.oci = self.runtime_config(engine, &inspect.raw);
        let record = recorded(records, &inspect.typed.id)
            .and_then(|(_, made)| Some(&made.bound.as_ref()?.record));
        let seen = Seen::look(engine, &inspect.raw, record, facts);
        facts.oci = None;
        Watched { seen, inspect }
    }

    fn taint(&self, containers: &[Watched], facts: &Facts) -> Result<Taint, Refused> {
        let seen: Vec<Seen> = containers.iter().map(|one| one.seen.clone()).collect();
        let touched = self.store.touched().get()?;
        Ok(Taint::of(&seen, &facts.networks, &touched, &facts.bounds))
    }

    pub(crate) fn runtime_config(&self, engine: Engine, inspect: &Value) -> Option<Value> {
        if engine != Engine::PodmanLibpod {
            return None;
        }
        let path = inspect.pointer("/OCIConfigPath")?.as_str()?;
        if path.is_empty() {
            return None;
        }
        match self.read_runtime_config(Path::new(path)) {
            Ok(config) => config,
            Err(Error::Missing { .. }) => None,
            Err(error) => {
                tracing::warn!(path, %error, "the settings of the runtime cannot be read");
                None
            }
        }
    }

    fn read_runtime_config(&self, path: &Path) -> Result<Option<Value>, Error> {
        let real = real_path(&self.paths.base, path)?;
        let parent = real.parent().ok_or(Error::NotPlain)?;
        let name = real
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(Error::NotPlain)?;
        let dir = descend(&self.paths.base, parent, self.paths.owner)?.dir;
        let Some(bytes) = dir.read_of_any_owner(name, RUNTIME_CONFIG_LIMIT)? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| Error::Format {
                path: real.clone(),
                line: error.line(),
                column: error.column(),
            })
    }

    fn bounds(&self, info: &Info, remap: Option<Remap>) -> Result<Bounds, Refused> {
        let root = PathBuf::from(&info.root_dir);
        let mut storage = vec![root.clone(), real_path(&self.paths.base, &root)?];
        if remap.is_some() {
            storage.extend(root.parent().map(Path::to_owned));
        }
        let storage = storage
            .iter()
            .map(|path| path.to_str().and_then(HostPath::parse));
        let folders = self.policy.folders().values();
        let allowed = self.policy.allow().iter();
        let trusted = self.policy.trusted_networks().iter();
        Ok(Bounds {
            stacks: HostPath::parse(self.policy.stacks()).ok_or(Error::NotPlain)?,
            folders: folders
                .map(|folder| HostPath::parse(folder))
                .collect::<Option<_>>()
                .ok_or(Error::NotPlain)?,
            trusted_networks: trusted.map(ToString::to_string).collect(),
            capabilities: allowed.map(|one| one.as_str().to_owned()).collect(),
            accept_shared_ids: self.policy.shared_ids() == SharedIds::Accept,
            storage: storage.collect::<Option<_>>().ok_or(Error::NotPlain)?,
        })
    }

    fn separate_ids(&self, remap: Option<Remap>) -> (Option<IdRange>, Vec<IdRange>) {
        let accounts = match Accounts::read(&self.paths.base.join("etc")) {
            Ok(accounts) => accounts,
            Err(error) => {
                tracing::warn!(%error, "no user numbers are taken for separate ones");
                return (None, Vec::new());
            }
        };
        let own = self.policy.id_range();
        let own = Span::new(own.from(), own.to()).filter(|span| accounts.claim(*span).is_none());
        let lent = remap.and_then(|remap| accounts.lent_from(remap.uid, remap.gid));
        let borrowed = accounts.lent_to(PODMAN_BORROWER);
        let mut separate: Vec<IdRange> = own.into_iter().chain(borrowed).map(id_range).collect();
        separate.extend(lent.into_iter().flatten().map(id_range));
        (lent.map(|[users, _]| id_range(users)), separate)
    }

    pub(crate) fn paths_of(
        &self,
        volumes: &BTreeMap<String, kind::Volume>,
        containers: &[Inspect<Container>],
    ) -> BTreeMap<String, String> {
        self.real_paths(paths_in(volumes, containers))
    }

    fn real_paths<'a>(&self, paths: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
        let unique: BTreeSet<&str> = paths.filter(|path| path.starts_with('/')).collect();
        let mut real = BTreeMap::new();
        for path in unique {
            let found = real_path(&self.paths.base, Path::new(path)).and_then(|found| {
                found
                    .into_os_string()
                    .into_string()
                    .map_err(|_| Error::NotPlain)
            });
            match found {
                Ok(found) => {
                    real.insert(path.to_owned(), found);
                }
                Err(error) => tracing::warn!(path, %error, "a folder of a container is not found"),
            }
        }
        real
    }
}

pub(crate) fn is_alive(state: &ContainerState) -> bool {
    state.running || state.paused || state.status == STOPPING
}

fn recorded<'a>(records: &'a [Numbered], id: &str) -> Option<(&'a Numbered, &'a Made)> {
    records.iter().find_map(|entry| {
        let made = entry.container.all_made().find(|made| {
            made.bound
                .as_ref()
                .is_some_and(|bound| bound.id.as_str() == id)
        })?;
        Some((entry, made))
    })
}

pub(crate) fn record_of(made: &Made) -> Option<&Record> {
    made.bound.as_ref().map(|bound| &bound.record)
}

fn rules_name(kind: Kind) -> Engine {
    match kind {
        Kind::Docker => Engine::Docker,
        Kind::Podman => Engine::PodmanLibpod,
    }
}

fn id_range(span: Span) -> IdRange {
    IdRange {
        from: span.from(),
        to: span.to(),
    }
}

fn remap_of(root_dir: &str) -> Option<Remap> {
    let (uid, gid) = root_dir.rsplit_once('/')?.1.split_once('.')?;
    Some(Remap {
        uid: uid.parse().ok()?,
        gid: gid.parse().ok()?,
    })
}

pub(crate) fn known_volume(volume: &Volume) -> kind::Volume {
    let given = |name: &str| volume.options.get(name).map(String::as_str);
    let is_elsewhere = matches!(given("type"), Some("cifs" | "nfs" | "nfs4" | "tmpfs"));
    let is_mounted = given("type").is_some() || given("device").is_some();
    kind::Volume {
        driver: volume.driver.clone(),
        has_options: !volume.options.is_empty(),
        device: (is_mounted && !is_elsewhere)
            .then(|| given("device").unwrap_or_default().to_owned()),
        mountpoint: volume.mountpoint.clone(),
    }
}

fn known_network(network: &keel_containers_engine::Network) -> kind::Network {
    kind::Network {
        id: network.id.clone(),
        name: network.name.clone(),
        driver: network.driver.clone(),
        interface: network.interface.clone().unwrap_or_default(),
        options: network.options.clone(),
        internal: network.internal,
    }
}

fn paths_in<'a>(
    volumes: &'a BTreeMap<String, kind::Volume>,
    containers: &'a [Inspect<Container>],
) -> impl Iterator<Item = &'a str> {
    let sources = containers
        .iter()
        .flat_map(|one| texts(&one.raw, "/Mounts", Some("Source")));
    let overlays = containers
        .iter()
        .flat_map(|one| texts(&one.raw, "/Config/CreateCommand", None))
        .flat_map(overlaid);
    volumes
        .values()
        .filter_map(|volume| volume.device.as_deref())
        .chain(sources)
        .chain(overlays)
}

fn texts<'a>(
    inspect: &'a Value,
    list: &str,
    field: Option<&'static str>,
) -> impl Iterator<Item = &'a str> {
    let items = inspect.pointer(list).and_then(Value::as_array);
    items.into_iter().flatten().filter_map(move |item| {
        field
            .map_or(Some(item), |field| item.get(field))
            .and_then(Value::as_str)
    })
}

fn overlaid(argument: &str) -> Vec<&str> {
    let mut parts = argument.split(':');
    let first = parts.next().unwrap_or_default();
    let options: Vec<&str> = parts.skip(1).flat_map(|part| part.split(',')).collect();
    if !options.contains(&"O") {
        return Vec::new();
    }
    let sources = first.match_indices('/').map(|(place, _)| &first[place..]);
    let written = options.iter().filter_map(|option| {
        option
            .strip_prefix("upperdir=")
            .or_else(|| option.strip_prefix("workdir="))
    });
    sources.chain(written).collect()
}

pub(crate) fn ids_of(inspect: &Value) -> Vec<Span> {
    ["UidMap", "GidMap"]
        .into_iter()
        .flat_map(|map| {
            let pointer = format!("/HostConfig/IDMappings/{map}");
            texts(inspect, &pointer, None)
                .filter_map(|entry| {
                    let mut parts = entry.split(':').skip(1).map(str::parse::<u32>);
                    Span::counted(parts.next()?.ok()?, parts.next()?.ok()?)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
