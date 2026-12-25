use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::inspect::Engine;
use crate::kind::{
    Answer, Bounds, Facts, Kind, NO_NETWORK, Network, Reason, Record, SERVER_NETWORK, Verdict,
    classify, is_full_id, planned,
};

const KERNEL_FOLDERS: &[&str] = &["dev", "proc", "sys"];

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct HostPath(Vec<String>);

impl HostPath {
    pub fn parse(path: &str) -> Option<Self> {
        if !path.starts_with('/') || path.contains('\0') {
            return None;
        }
        let parts: Vec<&str> = path
            .split('/')
            .filter(|part| !matches!(*part, "" | "."))
            .collect();
        (!parts.contains(&"..")).then(|| Self(parts.into_iter().map(str::to_owned).collect()))
    }

    pub fn is_within(&self, other: &Self) -> bool {
        self.0.starts_with(&other.0)
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.is_within(other) || other.is_within(self)
    }

    pub(crate) fn depth_below(&self, root: &Self) -> Option<usize> {
        self.is_within(root).then(|| self.0.len() - root.0.len())
    }

    pub(crate) fn parent(mut self) -> Option<Self> {
        self.0.pop().map(|_| self)
    }

    pub(crate) fn ends_with(&self, parts: &[&str]) -> bool {
        self.0.len() >= parts.len()
            && self.0[self.0.len() - parts.len()..]
                .iter()
                .zip(parts)
                .all(|(own, part)| own == part)
    }

    pub(crate) fn is_mount_target(&self) -> bool {
        self.0
            .first()
            .is_some_and(|part| !KERNEL_FOLDERS.contains(&part.as_str()))
    }
}

impl fmt::Display for HostPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "/{}", self.0.join("/"))
    }
}

impl TryFrom<String> for HostPath {
    type Error = String;

    fn try_from(path: String) -> Result<Self, String> {
        Self::parse(&path).ok_or_else(|| format!("{path:?} is not an absolute path"))
    }
}

impl From<HostPath> for String {
    fn from(path: HostPath) -> Self {
        path.to_string()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Uses {
    pub volumes: BTreeSet<String>,
    pub folders: BTreeSet<HostPath>,
    pub networks: BTreeSet<String>,
    pub(crate) read_only: BTreeSet<HostPath>,
    pub(crate) unresolved: BTreeSet<String>,
    pub(crate) joins: BTreeSet<String>,
    pub(crate) beneath: BTreeSet<String>,
}

impl Uses {
    pub fn add_folder(&mut self, folder: HostPath, writable: bool, facts: &Facts) {
        let is_storage = facts.bounds.is_storage(&folder);
        for (name, volume) in &facts.volumes {
            let Some(mountpoint) = HostPath::parse(&volume.mountpoint) else {
                continue;
            };
            if folder.is_within(&mountpoint) {
                self.volumes.insert(name.clone());
            } else if is_storage && mountpoint.is_within(&folder) {
                self.beneath.insert(name.clone());
            }
        }
        if writable {
            self.read_only.remove(&folder);
        } else if !self.folders.contains(&folder) {
            self.read_only.insert(folder.clone());
        }
        self.folders.insert(folder);
    }

    pub(crate) fn add_path(&mut self, path: &str, writable: bool, facts: &Facts) {
        match facts
            .real_paths
            .get(path)
            .and_then(|real| HostPath::parse(real))
        {
            Some(real) => self.add_folder(real, writable, facts),
            None => {
                self.unresolved.insert(path.to_owned());
            }
        }
        if let Some(folder) = HostPath::parse(path) {
            self.add_folder(folder, writable, facts);
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Touched {
    pub volumes: BTreeSet<String>,
    pub folders: BTreeSet<HostPath>,
}

impl Touched {
    pub fn add(&mut self, uses: &Uses) {
        self.volumes.extend(uses.volumes.iter().cloned());
        self.folders
            .extend(uses.folders.difference(&uses.read_only).cloned());
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Seen {
    pub engine: Engine,
    pub id: String,
    pub name: String,
    pub verdict: Verdict,
    pub uses: Uses,
}

impl Seen {
    pub fn look(engine: Engine, inspect: &Value, record: Option<&Record>, facts: &Facts) -> Self {
        let answer = Answer { engine, inspect };
        let name = answer.text("/Name").unwrap_or_default();
        Self {
            engine,
            id: answer.text("/Id").unwrap_or_default().to_owned(),
            name: name.trim_start_matches('/').to_owned(),
            verdict: classify(engine, inspect, record, facts),
            uses: answer.uses(facts),
        }
    }

    pub fn planned(
        engine: Engine,
        name: &str,
        uses: Uses,
        shared_ids: bool,
        facts: &Facts,
    ) -> Self {
        Self {
            engine,
            id: String::new(),
            name: name.to_owned(),
            verdict: Verdict {
                kind: Kind::Own,
                reasons: planned(&uses.networks, facts),
                shared_ids,
                drifted: false,
                refresh: false,
            },
            uses,
        }
    }

    fn is_made_by_keel(&self) -> bool {
        self.verdict.kind == Kind::Own || self.verdict.drifted
    }

    fn is_named(&self, name: &str) -> bool {
        !name.is_empty() && (self.id == name || self.name == name.trim_start_matches('/'))
    }

    fn may_be(&self, name: &str) -> bool {
        self.is_named(name) || (!name.is_empty() && self.id.starts_with(name))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    Volume(String),
    Folder(String),
    Network(String),
    Container(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Neighbour {
    pub container: Option<String>,
    pub resource: Resource,
    pub reasons: Vec<Reason>,
}

impl Neighbour {
    fn new(container: &Seen, resource: Resource) -> Self {
        Self {
            container: Some(container.name.clone()),
            resource,
            reasons: container.verdict.reasons.clone(),
        }
    }

    fn unnamed(resource: Resource) -> Self {
        Self {
            container: None,
            resource,
            reasons: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Taint {
    containers: Vec<Seen>,
    networks: Vec<Network>,
    touched: Touched,
    bounds: Bounds,
}

impl Taint {
    pub fn of(
        containers: &[Seen],
        networks: &[Network],
        touched: &Touched,
        bounds: &Bounds,
    ) -> Self {
        Self {
            containers: containers.to_vec(),
            networks: networks.to_vec(),
            touched: touched.clone(),
            bounds: bounds.clone(),
        }
    }

    pub fn volume(&self, name: &str) -> Option<Neighbour> {
        self.violators()
            .find(|violator| {
                !violator.uses.unresolved.is_empty() || self.reaches_volume(&violator.uses, name)
            })
            .map(|violator| Neighbour::new(violator, Resource::Volume(name.to_owned())))
    }

    pub fn folder(&self, path: &HostPath) -> Option<Neighbour> {
        self.violators()
            .find(|violator| {
                !violator.uses.unresolved.is_empty()
                    || violator.uses.folders.iter().any(|folder| {
                        self.bounds.roots().any(|root| folder.is_within(root))
                            && folder.overlaps(path)
                    })
            })
            .map(|violator| Neighbour::new(violator, Resource::Folder(path.to_string())))
    }

    pub fn network(&self, id: &str) -> Option<Neighbour> {
        let resource = Resource::Network(self.network_name(id));
        if !self.knows(id) {
            return Some(Neighbour::unnamed(resource));
        }
        let wanted = self.connecting(id);
        self.violators()
            .find(|violator| {
                let company = self.company(violator).0;
                !wanted.is_empty()
                    && (company.iter().any(|seen| self.is_lost(seen))
                        || !wanted.is_disjoint(&self.networks_of(&company)))
            })
            .map(|violator| Neighbour::new(violator, resource))
    }

    pub fn container(&self, id: &str) -> Option<Neighbour> {
        self.violators()
            .find(|violator| {
                violator.id != id && self.company(violator).0.iter().any(|seen| seen.id == id)
            })
            .map(|violator| Neighbour::new(violator, Resource::Container(violator.name.clone())))
    }

    pub fn neighbour(&self, container: &Seen) -> Option<Neighbour> {
        let uses = &container.uses;
        uses.volumes
            .iter()
            .find_map(|volume| self.volume(volume))
            .or_else(|| uses.folders.iter().find_map(|folder| self.folder(folder)))
            .or_else(|| {
                uses.networks
                    .iter()
                    .find_map(|network| self.network(network))
            })
            .or_else(|| self.container(&container.id))
    }

    pub fn may_start_foreign_violator(&self, violator: &Seen) -> Result<(), Neighbour> {
        let (company, missing) = self.company(violator);
        if let Some(container) = missing {
            return Err(Neighbour::unnamed(Resource::Container(container)));
        }
        for member in company.iter().filter(|member| member.id != violator.id) {
            if member.is_made_by_keel() {
                return Err(Neighbour::new(
                    member,
                    Resource::Container(member.name.clone()),
                ));
            }
        }
        let is_touched = !self.touched.volumes.is_empty() || !self.touched.folders.is_empty();
        for member in &company {
            if let Some(path) = member.uses.unresolved.first().filter(|_| is_touched) {
                return Err(Neighbour::unnamed(Resource::Folder(path.clone())));
            }
            let mut volumes = self.touched.volumes.iter();
            if let Some(volume) = volumes.find(|name| self.reaches_volume(&member.uses, name)) {
                return Err(Neighbour::unnamed(Resource::Volume(volume.clone())));
            }
            for folder in &member.uses.folders {
                if let Some(touched) = self
                    .touched
                    .folders
                    .iter()
                    .find(|touched| self.reaches(folder, touched))
                {
                    return Err(Neighbour::unnamed(Resource::Folder(touched.to_string())));
                }
            }
        }
        for member in &company {
            for network in &member.uses.networks {
                let wanted = self.connecting(network);
                let ours = self.containers.iter().find(|seen| {
                    let networks = self.networks_of(&[*seen]);
                    let lost = self.is_lost(member) || self.is_lost(seen);
                    seen.id != violator.id
                        && seen.is_made_by_keel()
                        && ((lost && !wanted.is_empty() && !networks.is_empty())
                            || !wanted.is_disjoint(&networks))
                });
                if let Some(ours) = ours {
                    let network = self.network_name(network);
                    return Err(Neighbour::new(ours, Resource::Network(network)));
                }
            }
        }
        Ok(())
    }

    fn reaches_volume(&self, uses: &Uses, name: &str) -> bool {
        uses.volumes.contains(name)
            || uses.beneath.contains(name)
            || uses
                .folders
                .iter()
                .any(|folder| self.bounds.covers_volume(folder, name))
    }

    fn reaches(&self, folder: &HostPath, touched: &HostPath) -> bool {
        folder.is_within(touched)
            || (touched.is_within(folder) && !self.bounds.is_above_roots(folder))
    }

    fn knows(&self, id: &str) -> bool {
        [NO_NETWORK, SERVER_NETWORK].contains(&id)
            || self
                .networks
                .iter()
                .any(|network| network.id == id || network.name == id)
    }

    fn is_lost(&self, seen: &Seen) -> bool {
        seen.uses
            .networks
            .iter()
            .any(|network| !self.knows(network) && !is_full_id(network))
    }

    pub(crate) fn violators(&self) -> impl Iterator<Item = &Seen> {
        self.containers
            .iter()
            .filter(|seen| seen.verdict.kind == Kind::Violator)
    }

    pub(crate) fn user_of_volume(&self, name: &str) -> Option<&Seen> {
        self.containers
            .iter()
            .find(|seen| seen.uses.volumes.contains(name))
    }

    pub(crate) fn user_of_network(&self, id: &str) -> Option<&Seen> {
        let aliases = self.aliases(id);
        self.containers.iter().find(|seen| {
            self.is_lost(seen)
                || seen
                    .uses
                    .networks
                    .iter()
                    .any(|network| !aliases.is_disjoint(&self.aliases(network)))
        })
    }

    fn company<'a>(&'a self, container: &'a Seen) -> (Vec<&'a Seen>, Option<String>) {
        let mut company = vec![container];
        let mut missing = None;
        let mut next = 0;
        while let Some(member) = company.get(next).copied() {
            next += 1;
            for join in &member.uses.joins {
                let mut found = false;
                for seen in self.containers.iter().filter(|seen| seen.may_be(join)) {
                    found |= seen.is_named(join);
                    if company.iter().all(|known| known.id != seen.id) {
                        company.push(seen);
                    }
                }
                if !found {
                    missing.get_or_insert_with(|| join.clone());
                }
            }
        }
        (company, missing)
    }

    fn networks_of(&self, containers: &[&Seen]) -> BTreeSet<String> {
        containers
            .iter()
            .flat_map(|seen| &seen.uses.networks)
            .flat_map(|network| self.connecting(network))
            .collect()
    }

    fn connecting(&self, id: &str) -> BTreeSet<String> {
        let mut aliases = self.aliases(id);
        for network in &self.networks {
            if aliases.contains(&network.id)
                && (network.driver == "null"
                    || self.bounds.trusted_networks.contains(&network.name))
            {
                aliases.remove(&network.id);
                aliases.remove(&network.name);
            }
        }
        aliases
            .retain(|alias| alias != NO_NETWORK && !self.bounds.trusted_networks.contains(alias));
        aliases
    }

    fn aliases(&self, id: &str) -> BTreeSet<String> {
        let mut aliases: BTreeSet<String> = self
            .networks
            .iter()
            .filter(|network| network.id == id || network.name == id)
            .flat_map(|network| [network.id.clone(), network.name.clone()])
            .collect();
        aliases.insert(id.to_owned());
        aliases
    }

    fn network_name(&self, id: &str) -> String {
        self.networks
            .iter()
            .find(|network| network.id == id)
            .map_or(id, |network| network.name.as_str())
            .to_owned()
    }
}
