use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::time::SystemTime;

use keel_containers_engine::{ContainerState, Error as EngineError, Kind as EngineKind};
use keel_containers_rules::gate::{self, Operation};
use keel_containers_rules::kind::Kind;
use keel_containers_rules::names::{AdoptedName, Folder, Name};
use keel_containers_rules::policy::{IDS_PER_CONTAINER, Policy, Span};
use keel_containers_rules::ports::{self, Port, Protocol, Published, Taken};
use serde_json::Value;

use crate::closed::Turn;
use crate::containers::{ContainerRecord, Made};
use crate::look::{Look, Watched, ids_of, record_of};
use crate::ranges::Ranges;
use crate::refused::Refused;
use crate::server::{Held, Server};
use crate::system::{BusyPorts, Interface};

const PREPARED: &str = "initialized";
const IN_USE: &str = "address already in use";
const PORT_TAKEN: &str = "containers.refusal.port_taken";
const TAKEN_BY_ANOTHER: &str = "containers.failed.port_taken";
pub(crate) const EVERY_ADDRESS: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    IpAddr::V6(Ipv6Addr::UNSPECIFIED),
];
pub(crate) const LOCAL_TIME: [&str; 2] = ["/etc/localtime", "/etc/timezone"];

impl Server {
    pub(crate) fn before_start(
        &self,
        held: &Held<'_>,
        container: &Watched,
        operation: Operation<'_>,
    ) -> Result<(), Refused> {
        let look = &held.look;
        let recorded = look.recorded(&container.seen.id);
        if let Some((_, made)) = recorded {
            networks_are_there(look, made)?;
        }
        gate::allowed(operation, &container.seen, &look.taint, &look.facts.bounds)?;
        match container.seen.verdict.kind {
            Kind::Violator => Ok(()),
            Kind::Foreign => {
                for source in bound_folders(&container.inspect.raw) {
                    let folder = folder_of(&self.policy, source).ok_or_else(|| {
                        Refused::new("containers.failed.folder").with("folder", source)
                    })?;
                    self.folders().resolve(&folder)?;
                }
                self.engine_is_closed(look)
            }
            Kind::Own => {
                let (entry, made) = recorded.ok_or_else(|| {
                    Refused::new("containers.failed.no_container").with("id", &container.seen.id)
                })?;
                self.still_fits(look, &entry.container, made, &container.seen.id)?;
                let published = made.published.as_slice();
                self.ports_are_free(published, &held_ports(look, container))?;
                self.engine_is_closed(look)?;
                self.guard_ports(held, published)
            }
        }
    }

    pub(crate) fn still_fits(
        &self,
        look: &Look,
        container: &ContainerRecord,
        made: &Made,
        id: &str,
    ) -> Result<(), Refused> {
        self.numbers_are_its_own(look, container, id)?;
        for folder in &made.spec.folders {
            self.folders().resolve(&folder.source)?;
        }
        self.store.files().verify(&made.files)?;
        self.addresses_are_allowed(&made.published)
    }

    pub(crate) fn engine_is_closed(&self, look: &Look) -> Result<(), Refused> {
        Ok(self.host.engine_is_closed(&look.storage(), look.remap)?)
    }

    pub(crate) fn published(&self, ports: &[Port]) -> Vec<Published> {
        ports
            .iter()
            .map(|port| port.published(&self.policy))
            .collect()
    }

    fn addresses_are_allowed(&self, published: &[Published]) -> Result<(), Refused> {
        let site = self.policy.site_address();
        let moved = |port: &&Published| port.panel_only && port.address != site;
        match published.iter().find(moved) {
            Some(port) => {
                Err(Refused::new("containers.failed.address_changed").with("address", port.address))
            }
            None => Ok(()),
        }
    }

    pub(crate) fn interfaces(&self) -> Result<Vec<Interface>, Refused> {
        self.system
            .interfaces()
            .map_err(|message| Refused::new("containers.failed.addresses").with("message", message))
    }

    pub(crate) fn addresses_are_here(&self, published: &[Published]) -> Result<(), Refused> {
        let open = published.iter().filter(|port| port.open);
        let open: Vec<IpAddr> = open
            .map(|port| port.address.to_canonical())
            .filter(|address| !address.is_unspecified())
            .collect();
        if open.is_empty() {
            return Ok(());
        }
        let interfaces = self.interfaces()?;
        let is_gone = |address: &&IpAddr| {
            interfaces
                .iter()
                .all(|one| one.address.to_canonical() != **address)
        };
        match open.iter().find(is_gone) {
            Some(address) => {
                Err(Refused::new("containers.failed.address_gone").with("address", address))
            }
            None => Ok(()),
        }
    }

    pub(crate) fn ports_are_free(
        &self,
        published: &[Published],
        own: &[Taken],
    ) -> Result<(), Refused> {
        if published.is_empty() {
            return Ok(());
        }
        let busy = self.busy_beside(own)?;
        let refusals = ports::taken(published, &busy.service, &busy.listening);
        match refusals.is_empty() {
            true => Ok(()),
            false => Err(refusals.into()),
        }
    }

    pub(crate) fn busy_beside(&self, own: &[Taken]) -> Result<BusyPorts, Refused> {
        let mut busy = self.system.busy_ports().map_err(|message| {
            Refused::new("containers.failed.busy_ports").with("message", message)
        })?;
        busy.listening.retain(|taken| !own.contains(taken));
        Ok(busy)
    }

    pub(crate) fn ports_pass_on(
        &self,
        look: &Look,
        old: &Watched,
        next: Option<&Watched>,
        former: &[Published],
        new: &[Published],
    ) -> Result<(), Refused> {
        self.addresses_are_here(new)?;
        let held = held_ports(look, old);
        let mut own = held.clone();
        own.extend(next.into_iter().flat_map(|next| held_ports(look, next)));
        self.ports_are_free(new, &own)?;
        let returning: Vec<Taken> = former.iter().map(Taken::from).chain(held).collect();
        if returning.is_empty() || !old.is_running() {
            return Ok(());
        }
        let others = self.busy_beside(&own)?.listening;
        let is_taken = |port: &&Taken| others.iter().any(|other| other.is_in_the_way_of(port));
        match returning.iter().find(is_taken) {
            Some(port) => Err(Refused::new(TAKEN_BY_ANOTHER)
                .with("port", port.port)
                .with("protocol", port.protocol.as_str())),
            None => Ok(()),
        }
    }

    pub(crate) fn not_prepared(&self, published: &[Published], error: EngineError) -> Refused {
        let refused = Refused::from(error);
        let message = refused.params().get("message");
        let is_in_use = message.is_some_and(|message| message.contains(IN_USE));
        if !is_in_use {
            return refused;
        }
        let Err(busy) = self.ports_are_free(published, &[]) else {
            return refused;
        };
        taken_port(&busy).unwrap_or(refused)
    }

    pub(crate) fn guard_ports(
        &self,
        held: &Held<'_>,
        published: &[Published],
    ) -> Result<(), Refused> {
        let (client, now) = (Some(&held.look.client), SystemTime::now());
        let laid = self.lay_rules(&held.guard, client, published, Turn::Nobody, now)?;
        laid.unread.map_or(Ok(()), Err)
    }

    pub(crate) fn ranges(&self) -> Result<Ranges, Refused> {
        let etc = self.paths.base.join("etc");
        let range = self.policy.id_range();
        Ok(Ranges::check(range, &etc, self.uid_range)?)
    }

    fn numbers_are_its_own(
        &self,
        look: &Look,
        container: &ContainerRecord,
        id: &str,
    ) -> Result<(), Refused> {
        if look.client.kind() != EngineKind::Podman {
            return Ok(());
        }
        self.ranges()?;
        let moved = || Refused::new("containers.failed.range_moved");
        let first = container.first_id.ok_or_else(moved)?;
        let ids = self.policy.id_range().recorded(first).ok_or_else(moved)?;
        let own = Span::counted(ids.first(), IDS_PER_CONTAINER).ok_or_else(moved)?;
        let is_same = |other: &str| {
            container
                .all_made()
                .filter_map(record_of)
                .any(|record| record.id == other)
        };
        let neighbour = look.containers.iter().find(|other| {
            other.seen.id != id
                && !is_same(&other.seen.id)
                && ids_of(&other.inspect.raw)
                    .iter()
                    .any(|span| span.from() <= own.to() && own.from() <= span.to())
        });
        match neighbour {
            Some(other) => {
                Err(Refused::new("containers.failed.range_taken")
                    .with("neighbour", &other.seen.name))
            }
            None => Ok(()),
        }
    }
}

pub(crate) fn holds_its_ports(look: &Look, container: &Watched) -> bool {
    container.is_running() || is_prepared(look, &container.inspect.typed.state)
}

pub(crate) fn held_ports(look: &Look, container: &Watched) -> Vec<Taken> {
    match holds_its_ports(look, container) {
        true => ports_in(&container.inspect.raw),
        false => Vec::new(),
    }
}

pub(crate) fn ports_in(inspect: &Value) -> Vec<Taken> {
    let mut held = Vec::new();
    let ports = inspect.pointer("/NetworkSettings/Ports");
    for (inside, places) in ports.and_then(Value::as_object).into_iter().flatten() {
        let protocol = match inside.rsplit_once('/') {
            Some((_, "tcp")) => Protocol::Tcp,
            Some((_, "udp")) => Protocol::Udp,
            _ => continue,
        };
        for place in places.as_array().into_iter().flatten() {
            let field = |name: &str| place.get(name).and_then(Value::as_str);
            let Some(port) = field("HostPort").and_then(|port| port.parse::<u16>().ok()) else {
                continue;
            };
            let addresses = match field("HostIp").unwrap_or_default() {
                "" => EVERY_ADDRESS.to_vec(),
                address => Vec::from_iter(address.parse::<IpAddr>()),
            };
            held.extend(addresses.into_iter().map(|address| Taken {
                address: address.to_canonical(),
                port,
                protocol,
            }));
        }
    }
    held
}

pub(crate) fn taken_port(busy: &Refused) -> Option<Refused> {
    let mut refusals = busy.refusals().iter();
    let taken = refusals.find(|refusal| refusal.key == PORT_TAKEN)?;
    let named = Refused::new(TAKEN_BY_ANOTHER);
    let params = taken.params.iter();
    Some(params.fold(named, |refused, (name, value)| refused.with(name, value)))
}

pub(crate) fn is_prepared(look: &Look, state: &ContainerState) -> bool {
    look.client.kind() == EngineKind::Podman && state.status == PREPARED
}

pub(crate) fn networks_are_there(look: &Look, made: &Made) -> Result<(), Refused> {
    let gone = record_of(made)
        .into_iter()
        .flat_map(|record| &record.networks)
        .find(|joined| {
            joined.id != "none"
                && !look
                    .facts
                    .networks
                    .iter()
                    .any(|network| network.id == joined.id)
        });
    match gone {
        Some(network) => {
            Err(Refused::new("containers.failed.network_gone").with("network", &network.name))
        }
        None => Ok(()),
    }
}

fn bound_folders(inspect: &Value) -> impl Iterator<Item = &str> {
    let mounts = inspect.get("Mounts").and_then(Value::as_array);
    mounts.into_iter().flatten().filter_map(|mount| {
        let field = |name: &str| mount.get(name).and_then(Value::as_str);
        let source = field("Source").unwrap_or_default();
        (field("Type") == Some("bind") && !LOCAL_TIME.contains(&source)).then_some(source)
    })
}

pub(crate) fn folder_of(policy: &Policy, source: &str) -> Option<Folder> {
    let mut named = policy.folders().iter();
    if let Some((name, _)) = named.find(|(_, path)| path.as_str() == source) {
        return Some(Folder {
            stack: None,
            folder: name.clone(),
        });
    }
    let inside = Path::new(source).strip_prefix(policy.stacks()).ok()?;
    let (stack, folder) = inside.to_str()?.split_once('/')?;
    Some(Folder {
        stack: Some(AdoptedName::new(stack).ok()?),
        folder: Name::new(folder).ok()?,
    })
}
