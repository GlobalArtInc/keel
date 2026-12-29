use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use keel_containers_engine::{Container, Engine, Error as EngineError, Inspect, Kind, Volume};
use keel_containers_rules::body::SLICE;
use keel_containers_rules::policy::EngineChoice;
use serde_json::Value;

use crate::containers::records_in;
use crate::dir::Dir;
use crate::error::Error;
use crate::machine::unit_of;
use crate::ours::{self, Ours};
use crate::server::{AT_ONCE, Paths, name_of};
use crate::store::{CONTAINERS, Entry, Store};
use crate::stored;

const THREAD: &str = "keel-held";
const ENGINES: [Kind; 2] = [Kind::Docker, Kind::Podman];
const UNITS: &str = "etc/systemd/system";
const NAMES: usize = 5;
const WORDS: usize = 200;

type IsOn = dyn Fn(Kind) -> Result<bool, String> + Send + Sync;

#[derive(Default)]
struct Kept {
    names: Vec<String>,
    ids: BTreeSet<String>,
    broken: Vec<String>,
    ours: Ours,
    unread: Vec<Error>,
}

enum Found {
    Whole {
        own: Vec<(String, String)>,
        volumes: Vec<Volume>,
    },
    Off,
    Untold(String),
    Failed(String),
    Late,
}

pub fn reasons_to_hold(
    paths: &Paths,
    engine: Option<EngineChoice>,
    is_on: impl Fn(Kind) -> Result<bool, String> + Send + Sync + 'static,
    within: Duration,
) -> Vec<String> {
    let deadline = Instant::now() + within;
    let kept = match (Kept::read(paths), engine) {
        (Some(kept), _) => kept,
        (None, Some(_)) => Kept::default(),
        (None, None) => return Vec::new(),
    };
    let installed = ENGINES.map(|kind| paths.has_engine(kind).then_some(kind));
    let own = own_engine(engine, installed);
    let is_on: Arc<IsOn> = Arc::new(is_on);
    let asked: Vec<_> = installed
        .into_iter()
        .flatten()
        .filter(|kind| *kind != Kind::Podman || own == Some(*kind) || has_podman_of_keel(paths))
        .map(|kind| (kind, ask(paths, kind, &is_on, deadline)))
        .collect();

    let mut containers = BTreeMap::new();
    let mut volumes = Vec::new();
    let mut is_whole = !asked.is_empty();
    let mut silent = Vec::new();
    for (kind, asked) in asked {
        match answer(asked, deadline) {
            Found::Whole {
                own,
                volumes: listed,
            } => {
                containers.extend(own);
                volumes.extend(listed);
            }
            found => {
                is_whole = false;
                silent.push((kind, found));
            }
        }
    }

    let mut names = kept.names;
    let unrecorded = containers
        .into_iter()
        .filter(|(id, _)| !kept.ids.contains(id));
    names.extend(unrecorded.map(|(_, name)| name));
    let is_there = |name: &str| {
        let mut listed = volumes.iter().filter(|volume| volume.name == name);
        listed.any(|volume| kept.ours.has_volume(volume))
    };
    let recorded = kept.ours.volume_names();
    let left = recorded.filter(|name| !is_whole || is_there(name.as_str()));
    let left: Vec<String> = left.cloned().collect();
    let is_unsure = left.iter().any(|name| !is_there(name.as_str()));
    let unknown = silent.iter().filter_map(|(kind, found)| {
        let is_wanted = is_unsure || own == Some(*kind);
        why_unknown(*kind, is_wanted, found, within)
    });
    let state = paths.state.display();
    let unread = kept.unread.iter();
    [
        listed("containers of Keel", names),
        listed("volumes of Keel", left),
        listed("records of containers that cannot be read", kept.broken),
    ]
    .into_iter()
    .flatten()
    .chain(unread.map(|error| format!("what Keel keeps in {state} cannot be read: {error}")))
    .chain(unknown)
    .collect()
}

impl Kept {
    fn read(paths: &Paths) -> Option<Self> {
        let mut kept = Self::default();
        match Store::look(&paths.state, paths.owner) {
            Ok(None) => return None,
            Ok(Some(root)) => {
                if let Err(error) = kept.read_records(&root) {
                    kept.unread.push(error);
                }
                match ours_in(&root) {
                    Ok(ours) => kept.ours = ours,
                    Err(error) => kept.unread.push(error),
                }
            }
            Err(error) => kept.unread.push(error),
        }
        Some(kept)
    }

    fn read_records(&mut self, root: &Dir) -> Result<(), Error> {
        let Some(dir) = root.child(CONTAINERS)? else {
            return Ok(());
        };
        for entry in records_in(&dir.private()?)? {
            match entry {
                Entry::Whole(numbered) => {
                    let record = numbered.container;
                    let ids = record.engine_ids().map(|id| id.as_str().to_owned());
                    self.ids.extend(ids);
                    self.names.push(record.current.spec.name.to_string());
                }
                Entry::Broken(broken) => self.broken.push(broken.file),
            }
        }
        Ok(())
    }
}

fn ours_in(root: &Dir) -> Result<Ours, Error> {
    let is_prepared = root.has(CONTAINERS)?;
    match stored::load(root, ours::FILE)? {
        Some(ours) => Ok(ours),
        None if is_prepared => Err(Error::Missing {
            path: root.path_of(ours::FILE)?,
        }),
        None => Ok(Ours::default()),
    }
}

fn has_podman_of_keel(paths: &Paths) -> bool {
    let unit = paths.base.join(UNITS).join(unit_of(Kind::Podman));
    [&unit, &paths.podman].into_iter().any(|path| {
        let found = fs::symlink_metadata(path);
        !found.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

fn own_engine(engine: Option<EngineChoice>, installed: [Option<Kind>; 2]) -> Option<Kind> {
    match (engine?, installed) {
        (EngineChoice::Docker, _) => Some(Kind::Docker),
        (EngineChoice::Podman, _) => Some(Kind::Podman),
        (EngineChoice::Auto, [Some(only), None] | [None, Some(only)]) => Some(only),
        (EngineChoice::Auto, _) => None,
    }
}

fn ask(
    paths: &Paths,
    kind: Kind,
    is_on: &Arc<IsOn>,
    deadline: Instant,
) -> io::Result<Receiver<Found>> {
    let (sender, answer) = mpsc::channel();
    let socket = paths.socket(kind).to_owned();
    let is_on = Arc::clone(is_on);
    thread::Builder::new()
        .name(THREAD.to_owned())
        .spawn(move || {
            let found = look_at(&socket, is_on(kind), deadline);
            if sender.send(found).is_err() {
                tracing::debug!("nobody waits any more for what an engine keeps for Keel");
            }
        })?;
    Ok(answer)
}

fn answer(asked: io::Result<Receiver<Found>>, deadline: Instant) -> Found {
    let answer = match asked {
        Ok(answer) => answer,
        Err(error) => return Found::Failed(format!("there is no thread to ask it: {error}")),
    };
    match answer.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(found) => found,
        Err(RecvTimeoutError::Timeout) => Found::Late,
        Err(RecvTimeoutError::Disconnected) => Found::Failed("the question broke off".to_owned()),
    }
}

fn look_at(socket: &Path, is_on: Result<bool, String>, deadline: Instant) -> Found {
    match is_on {
        Ok(true) => {
            look_into(socket, deadline).unwrap_or_else(|error| Found::Failed(error.to_string()))
        }
        Ok(false) => Found::Off,
        Err(message) => Found::Untold(message),
    }
}

fn look_into(socket: &Path, deadline: Instant) -> Result<Found, EngineError> {
    let is_late = || Instant::now() >= deadline;
    if is_late() {
        return Ok(Found::Late);
    }
    let client = Engine::connect(socket, AT_ONCE)?;
    let containers = client.containers(AT_ONCE);
    let mut own = Vec::new();
    for summary in containers.list(true)? {
        if is_late() {
            return Ok(Found::Late);
        }
        match containers.inspect(&summary.id) {
            Ok(inspect) if is_in_the_slice(&inspect) => {
                own.push((inspect.typed.id, inspect.typed.name));
            }
            Ok(_) | Err(EngineError::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    if is_late() {
        return Ok(Found::Late);
    }
    let volumes = client.volumes(AT_ONCE).list()?;
    Ok(Found::Whole { own, volumes })
}

fn is_in_the_slice(inspect: &Inspect<Container>) -> bool {
    let parent = inspect.raw.pointer("/HostConfig/CgroupParent");
    parent.and_then(Value::as_str) == Some(SLICE)
}

fn why_unknown(kind: Kind, is_wanted: bool, found: &Found, within: Duration) -> Option<String> {
    let (engine, unit) = (name_of(kind), unit_of(kind));
    let unknown = format!("so what {engine} keeps for Keel is not known");
    let unknown_of_it = "so what it keeps for Keel is not known";
    match found {
        Found::Whole { .. } => None,
        Found::Off => {
            is_wanted.then(|| format!("{unit} is not active, {unknown}; systemctl start {unit}"))
        }
        Found::Untold(message) => Some(format!(
            "systemd does not tell whether {unit} is active, {unknown}: {}",
            short(message)
        )),
        Found::Failed(error) => Some(format!(
            "{engine} does not answer, {unknown_of_it}: {}",
            short(error)
        )),
        Found::Late => Some(format!(
            "{engine} did not answer within {within:?}, {unknown_of_it}"
        )),
    }
}

fn listed(what: &str, mut names: Vec<String>) -> Option<String> {
    names.sort();
    let shown: Vec<String> = names.iter().take(NAMES).map(|name| short(name)).collect();
    let shown = shown.join(", ");
    match names.len() {
        0 => None,
        count @ 1..=NAMES => Some(format!("{what}: {count} ({shown})")),
        count => Some(format!(
            "{what}: {count} ({shown} and {} more)",
            count - NAMES
        )),
    }
}

fn short(text: &str) -> String {
    text.chars()
        .take(WORDS)
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect()
}
