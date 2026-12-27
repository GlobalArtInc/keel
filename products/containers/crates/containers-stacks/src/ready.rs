use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel_containers_compose::{Protocol, Service, Stack};
use keel_containers_core::api::{
    Gone, Present, StackFile, StackOrder, StackStep, StackValues, Until,
};
use keel_containers_rules::names::{ContainerId, Digest, ImageRef, Name};
use keel_containers_servers::api::Server;

use crate::check::Text;
use crate::deeds::{Deed, Why};
use crate::sight::{Message, Sight};
use crate::spec::{Described, Shelved};
use crate::stored::{ERROR_STORED, Placed, Snapshot, SnapshotFile, SnapshotVariable, text};

type Published = (u16, Protocol);

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersStackFolder")]
pub(crate) struct Folder {
    pub(crate) name: String,
    pub(crate) uid: u16,
    pub(crate) gid: u16,
}

pub(crate) struct Turn {
    pub(crate) described: Described,
    pub(crate) present: Option<Present>,
    pub(crate) deed: Deed,
    pub(crate) why: Option<Why>,
    pub(crate) needs: Vec<(String, Until)>,
    pub(crate) ports: Vec<Published>,
}

pub(crate) struct Ready {
    pub(crate) turns: Vec<Turn>,
    pub(crate) order: Vec<String>,
    pub(crate) gone: Vec<Present>,
    pub(crate) before: Option<Stack>,
    pub(crate) files: BTreeMap<String, Shelved>,
    pub(crate) volumes: Vec<Name>,
    pub(crate) networks: Vec<Name>,
    pub(crate) folders: Vec<Folder>,
    pub(crate) sight: Sight,
    pub(crate) text: Text,
}

#[derive(Default)]
struct Wanted<'a> {
    names: BTreeSet<&'a str>,
    ports: Vec<Published>,
}

impl Turn {
    pub(crate) fn is_about(&self, one: &Present) -> bool {
        let present = self.present.as_ref();
        present.is_some_and(|present| present.id == one.id)
    }

    pub(crate) fn name(&self) -> &str {
        self.described.spec.name.as_str()
    }

    pub(crate) fn service(&self) -> &str {
        self.described.service.as_str()
    }

    fn wait(&self, until: Until) -> Result<StackStep> {
        let present = self.present.as_ref().filter(|_| !self.deed.makes());
        Ok(StackStep::Wait {
            service: self.described.service.to_string(),
            name: self.name().to_owned(),
            id: present.map(container_id).transpose()?,
            until,
        })
    }

    fn begin(&self, steps: &mut Vec<StackStep>) -> Result<()> {
        let service = self.described.service.clone();
        let spec = || self.described.spec.clone();
        match (self.deed, &self.present) {
            (Deed::Keep, _) => {}
            (Deed::Start, Some(present)) => steps.push(StackStep::Start {
                service: service.to_string(),
                name: present.name.clone(),
                id: container_id(present)?,
            }),
            (Deed::Recreate, Some(present)) => steps.push(StackStep::Recreate {
                service,
                id: container_id(present)?,
                spec: spec(),
            }),
            (Deed::Create, recorded) => {
                steps.extend(recorded.as_ref().map(remove).transpose()?);
                steps.push(StackStep::Create {
                    service,
                    spec: spec(),
                });
            }
            (Deed::Start | Deed::Recreate, None) => {
                return Err(KeelError::internal(ERROR_STORED));
            }
        }
        Ok(())
    }
}

impl Ready {
    pub(crate) fn members(&self) -> Vec<&Present> {
        self.sight.members(&self.text.name)
    }

    pub(crate) fn has_volume(&self, name: &str) -> bool {
        self.sight.known.volumes.contains(name)
    }

    pub(crate) fn has_network(&self, name: &str) -> bool {
        let networks = &self.sight.known.networks;
        networks.iter().any(|(known, ..)| known == name)
    }

    pub(crate) fn port_moves(&self) -> Vec<Message> {
        let mut held: BTreeMap<Published, &str> = BTreeMap::new();
        for turn in &self.turns {
            let ports = self.held_now(turn).into_iter();
            held.extend(ports.map(|port| (port, turn.service())));
        }
        let mut found: BTreeSet<(u16, &str, &str)> = BTreeSet::new();
        for turn in self.in_order().filter(|turn| turn.deed != Deed::Keep) {
            let to = turn.service();
            held.retain(|_, holder| *holder != to);
            for port in &turn.ports {
                match held.get(port) {
                    Some(from) if *from == to => {}
                    Some(from) => {
                        found.insert((port.0, *from, to));
                    }
                    None => {
                        held.insert(*port, to);
                    }
                }
            }
        }
        let found = found.into_iter();
        found
            .map(|(port, from, to)| Message::port_moves(port, from, to))
            .collect()
    }

    fn held_now(&self, turn: &Turn) -> Vec<Published> {
        let is_running = turn.present.as_ref().is_some_and(|one| one.is_running);
        if !is_running {
            return Vec::new();
        }
        if !turn.deed.makes() {
            return turn.ports.clone();
        }
        let before = self.before.as_ref();
        let before = before.and_then(|before| service_of(before, turn.service()));
        before.map(ports_of).unwrap_or_default()
    }

    pub(crate) fn is_unrecorded(&self, applied: Option<&Snapshot>, expected: i32) -> Result<bool> {
        let mut turns = self.turns.iter();
        let is_still = self.gone.is_empty() && turns.all(|turn| turn.deed == Deed::Keep);
        if !is_still {
            return Ok(false);
        }
        let is_counted = usize::try_from(expected).is_ok_and(|count| count == self.turns.len());
        let is_done = is_counted && self.steps()?.is_empty();
        match applied {
            Some(applied) if is_done => Ok(!applied.is_like(&self.snapshot()?)),
            _ => Ok(true),
        }
    }

    pub(crate) fn order(
        &self,
        server: Server,
        stack: &str,
        function: &'static str,
    ) -> Result<StackOrder> {
        let members = self.members().into_iter();
        let made = self.turns.iter().filter(|turn| turn.deed.makes());
        let named = |names: &[Name]| names.iter().map(Name::to_string).collect();
        Ok(StackOrder {
            server,
            stack: stack.to_owned(),
            name: self.text.name.clone(),
            function,
            steps: self.steps()?,
            values: self.values(),
            containers: members.map(|one| one.id.clone()).collect(),
            new_containers: made.map(|turn| turn.name().to_owned()).collect(),
            volumes: named(&self.volumes),
            networks: named(&self.networks),
            awaits: Vec::new(),
        })
    }

    fn steps(&self) -> Result<Vec<StackStep>> {
        let mut steps = self.first_steps()?;
        let (early, late): (Vec<_>, Vec<_>) = {
            let wanted = self.wanted();
            self.gone
                .iter()
                .partition(|one| self.is_in_the_way(one, &wanted))
        };
        for one in early {
            steps.push(remove(one)?);
        }
        let mut waited: Vec<(&str, Until)> = Vec::new();
        for turn in self.in_order().filter(|turn| turn.deed != Deed::Keep) {
            for (service, until) in &turn.needs {
                let need = (service.as_str(), *until);
                if waited.contains(&need) {
                    continue;
                }
                waited.push(need);
                if let Some(needed) = turn_of(&self.turns, service) {
                    steps.push(needed.wait(*until)?);
                }
            }
            turn.begin(&mut steps)?;
        }
        for turn in self.in_order().filter(|turn| turn.deed != Deed::Keep) {
            steps.push(turn.wait(Until::Up)?);
        }
        for one in late {
            steps.push(remove(one)?);
        }
        Ok(steps)
    }

    fn first_steps(&self) -> Result<Vec<StackStep>> {
        let mut pulled: Vec<&ImageRef> = Vec::new();
        for turn in self.in_order().filter(|turn| turn.deed.makes()) {
            let reference = &turn.described.spec.image.reference;
            if !pulled.contains(&reference) {
                pulled.push(reference);
            }
        }
        let pulls = pulled.into_iter().map(|reference| StackStep::Pull {
            reference: reference.clone(),
        });
        let volumes = self.volumes.iter();
        let volumes = volumes.filter(|name| !self.has_volume(name.as_str()));
        let volumes = volumes.map(|name| StackStep::Volume { name: name.clone() });
        let networks = self.networks.iter();
        let networks = networks.filter(|name| !self.has_network(name.as_str()));
        let networks = networks.map(|name| StackStep::Network { name: name.clone() });
        let mut steps: Vec<StackStep> = pulls.chain(volumes).chain(networks).collect();
        for folder in &self.folders {
            steps.push(StackStep::Folder {
                folder: Name::new(folder.name.as_str())
                    .map_err(|_| KeelError::internal(ERROR_STORED))?,
                uid: folder.uid,
                gid: folder.gid,
            });
        }
        Ok(steps)
    }

    fn values(&self) -> StackValues {
        let mut values = StackValues::default();
        for turn in self.turns.iter().filter(|turn| turn.deed.makes()) {
            let described = &turn.described;
            let service = described.service.to_string();
            values
                .variables
                .insert(service, described.variables.clone());
            for mount in described.spec.files.iter().chain(&described.spec.secrets) {
                let name = mount.name.as_str();
                if let Some(file) = self.files.get(name) {
                    let file = StackFile {
                        content: file.content.clone(),
                        secret: file.secret,
                    };
                    values.files.insert(name.to_owned(), file);
                }
            }
        }
        values
    }

    fn in_order(&self) -> impl Iterator<Item = &Turn> {
        let order = self.order.iter();
        order.filter_map(move |name| turn_of(&self.turns, name))
    }

    fn wanted(&self) -> Wanted<'_> {
        let mut wanted = Wanted::default();
        for turn in self.turns.iter().filter(|turn| turn.deed != Deed::Keep) {
            wanted.names.insert(turn.name());
            wanted.ports.extend(&turn.ports);
        }
        wanted
    }

    fn is_in_the_way(&self, one: &Present, wanted: &Wanted<'_>) -> bool {
        if wanted.names.contains(one.name.as_str()) {
            return true;
        }
        let before = self.before.as_ref();
        let service = before.zip(one.service.as_deref());
        let service = service.and_then(|(before, name)| service_of(before, name));
        match service {
            Some(service) => ports_of(service)
                .iter()
                .any(|port| wanted.ports.contains(port)),
            None => !wanted.ports.is_empty(),
        }
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot> {
        let services = self.turns.iter().map(|turn| {
            let placed = Placed {
                mark: turn.described.mark.clone(),
                engine_id: None,
                is_in_doubt: false,
            };
            (turn.described.service.to_string(), placed)
        });
        let variables = self.text.variables.iter();
        let variables = variables.map(|variable| SnapshotVariable {
            name: variable.name.clone(),
            value: variable.value.clone(),
            secret: variable.secret,
        });
        let files = self.text.files.iter().map(|file| {
            Ok(SnapshotFile {
                name: file.name.clone(),
                sha256: Digest::of(&file.content).hex().to_owned(),
                secret: file.secret,
                content: Some(text(file.content.clone())?),
            })
        });
        Ok(Snapshot {
            file: self.text.text.clone(),
            variables: variables.collect(),
            files: files.collect::<Result<_>>()?,
            services: services.collect(),
        })
    }
}

pub(crate) fn turn_of<'t>(turns: &'t [Turn], service: &str) -> Option<&'t Turn> {
    let mut turns = turns.iter();
    turns.find(|turn| turn.described.service.as_str() == service)
}

pub(crate) fn service_of<'s>(stack: &'s Stack, name: &str) -> Option<&'s Service> {
    stack.services.iter().find(|service| service.name == name)
}

pub(crate) fn ports_of(service: &Service) -> Vec<Published> {
    let ports = service.ports.iter();
    ports
        .filter_map(|port| Some((port.published?, port.protocol)))
        .collect()
}

pub(crate) fn container_id(one: &Present) -> Result<ContainerId> {
    let id = one.engine_id.as_deref();
    id.and_then(|id| ContainerId::new(id).ok())
        .ok_or_else(|| KeelError::internal(ERROR_STORED).param("name", one.name.as_str()))
}

pub(crate) fn remove(one: &Present) -> Result<StackStep> {
    let container = match (one.number, &one.engine_id) {
        (Some(number), None) => Gone::Number(number),
        _ => Gone::Id(container_id(one)?),
    };
    Ok(StackStep::Remove {
        service: one.service.clone().unwrap_or_default(),
        name: one.name.clone(),
        container,
    })
}
