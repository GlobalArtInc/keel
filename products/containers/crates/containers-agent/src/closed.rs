use std::net::IpAddr;
use std::time::SystemTime;

use keel_containers_engine::{ContainerSummary, Engine};
use keel_containers_rules::ports::{Protocol, Published, Taken};

use crate::changes::{RESTART, STOP};
use crate::check::EVERY_ADDRESS;
use crate::containers::{ContainerRecord, Made, Number, Numbered, Want};
use crate::error::Error;
use crate::operations::Operation;
use crate::refused::Refused;
use crate::server::{READING, Server};
use crate::steps::{is_a_return, is_stopping};
use crate::store::Entry;

const LIVE: [&str; 2] = ["running", "paused"];

#[derive(Clone, Copy)]
pub(crate) enum Turn<'a> {
    Nobody,
    Started(&'a str),
    Stops(Number),
}

struct Judged<'a> {
    number: Number,
    container: &'a ContainerRecord,
    change: Option<Operation>,
}

impl Judged<'_> {
    fn is_up(&self) -> bool {
        self.container.want == Want::Running && self.change.is_none()
    }

    fn idle(&self) -> impl Iterator<Item = &Published> {
        let container = self.container;
        let next = container.pending.as_ref();
        let next = next.and_then(|pending| pending.next.as_ref());
        let is_returning = self.change.as_ref().is_some_and(is_a_return);
        let previous = container.previous.as_ref().filter(|_| is_returning);
        let current = (!self.is_up()).then_some(&container.current);
        let next = next.filter(|_| self.change.is_some());
        let made = current.into_iter().chain(next).chain(previous);
        made.flat_map(|made| &made.published)
    }

    fn has(&self, id: &str) -> bool {
        self.container
            .engine_ids()
            .any(|known| known.as_str() == id)
    }

    fn made(&self, id: &str) -> Option<&Made> {
        self.container.all_made().find(|made| {
            made.bound
                .as_ref()
                .is_some_and(|bound| bound.id.as_str() == id)
        })
    }
}

impl Server {
    pub(crate) fn lay_rules(
        &self,
        client: Option<&Engine>,
        more: &[Published],
        turn: Turn<'_>,
        now: SystemTime,
    ) -> Result<Option<Refused>, Refused> {
        let failed =
            |message: String| Refused::new("containers.failed.port_rules").with("message", message);
        let (mut records, mut unread) = (Vec::new(), None);
        for entry in self.store.containers().list()? {
            match entry {
                Entry::Whole(numbered) => records.push(numbered),
                Entry::Broken(broken) => unread = Some(Refused::from(Error::from(broken))),
            }
        }
        if unread.is_some() && self.system.has_guards().map_err(failed)? {
            return Ok(unread);
        }
        let mut published = more.to_vec();
        for made in records.iter().flat_map(|one| one.container.all_made()) {
            published.extend(&made.published);
        }
        published.sort();
        published.dedup();
        let closed = self.closed(client, &records, turn, now);
        self.system
            .guard_ports(&published, &closed)
            .map_err(failed)?;
        Ok(unread)
    }

    pub(crate) fn lay_or_tell(&self, client: Option<&Engine>, turn: Turn<'_>) {
        let laid = self.lay_rules(client, &[], turn, SystemTime::now());
        if let Some(refused) = laid.unwrap_or_else(Some) {
            tracing::error!(%refused, "the rules of the ports wait for the next pass");
        }
    }

    fn closed(
        &self,
        client: Option<&Engine>,
        records: &[Numbered],
        turn: Turn<'_>,
        now: SystemTime,
    ) -> Vec<Taken> {
        let judged: Vec<Judged<'_>> = records
            .iter()
            .map(|Numbered { number, container }| Judged {
                number: *number,
                container,
                change: self.open_change(container),
            })
            .collect();
        let mut closed = self.store.vacated().closed(now);
        closed.extend(judged.iter().flat_map(Judged::idle).map(Taken::from));
        closed.retain(Taken::can_be_refused);
        if closed.is_empty() {
            return closed;
        }
        let up = judged.iter().filter(|one| one.is_up());
        let up = up.flat_map(|one| &one.container.current.published);
        let mut open: Vec<Taken> = up.map(Taken::from).collect();
        open.extend(self.held_by_the_live(client, &judged, turn));
        closed.retain(|port| !open.iter().any(|one| one.is_in_the_way_of(port)));
        closed
    }

    fn open_change(&self, container: &ContainerRecord) -> Option<Operation> {
        let op = &container.pending.as_ref()?.operation;
        match self.store.operations().get(op) {
            Ok(operation) => operation.filter(|one| one.outcome.is_none()),
            Err(error) => {
                tracing::warn!(%op, %error, "the ports of a change are judged without it");
                None
            }
        }
    }

    fn held_by_the_live(
        &self,
        client: Option<&Engine>,
        judged: &[Judged<'_>],
        turn: Turn<'_>,
    ) -> Vec<Taken> {
        let started = match turn {
            Turn::Started(id) => Some(id),
            Turn::Nobody | Turn::Stops(_) => None,
        };
        let made = started.and_then(|id| judged.iter().find_map(|one| one.made(id)));
        let mut held: Vec<Taken> = made
            .into_iter()
            .flat_map(|made| &made.published)
            .map(Taken::from)
            .collect();
        for one in self.listed(client) {
            let id = one.id.as_str();
            if !LIVE.contains(&one.state.as_str()) {
                continue;
            }
            let owner = judged.iter().find(|judged| judged.has(id));
            if let Some(owner) = owner
                && started != Some(id)
                && self.is_stopped_now(owner, turn)
            {
                continue;
            }
            match owner.and_then(|owner| owner.made(id)) {
                Some(made) => held.extend(made.published.iter().map(Taken::from)),
                None => held.extend(ports_of(&one)),
            }
        }
        held
    }

    fn listed(&self, client: Option<&Engine>) -> Vec<ContainerSummary> {
        let list = |client: &Engine| -> Result<Vec<ContainerSummary>, Refused> {
            Ok(client.containers(READING).list(true)?)
        };
        let listed = match client {
            Some(client) => list(client),
            None => self.connect().and_then(|client| list(&client)),
        };
        listed.unwrap_or_else(|refused| {
            tracing::info!(%refused, "the ports are judged without the engine");
            Vec::new()
        })
    }

    fn is_stopped_now(&self, one: &Judged<'_>, turn: Turn<'_>) -> bool {
        if matches!(turn, Turn::Stops(number) if number == one.number) {
            return true;
        }
        match &one.change {
            Some(change) => {
                (change.kind.as_str() == RESTART || is_stopping(change)) && self.is_led(&change.id)
            }
            None => one.container.want == Want::Stopped && self.has_an_open_stop(one.number),
        }
    }

    fn has_an_open_stop(&self, number: Number) -> bool {
        let led = self.store.led().unwrap_or_else(|error| {
            tracing::warn!(%error, "it is not known which operations go on");
            Vec::new()
        });
        led.iter().any(|op| match self.store.operations().get(op) {
            Ok(Some(operation)) => {
                operation.outcome.is_none()
                    && operation.kind.as_str() == STOP
                    && operation.container == Some(number)
                    && self.is_led(op)
            }
            Ok(None) => false,
            Err(error) => {
                tracing::warn!(%op, %error, "an operation is not read");
                false
            }
        })
    }
}

fn ports_of(container: &ContainerSummary) -> Vec<Taken> {
    let mut held = Vec::new();
    for port in &container.ports {
        let protocol = match port.protocol.as_str() {
            "tcp" => Protocol::Tcp,
            "udp" => Protocol::Udp,
            _ => continue,
        };
        let Some(number) = port.public_port else {
            continue;
        };
        let addresses = match port.ip.as_str() {
            "" => EVERY_ADDRESS.to_vec(),
            address => Vec::from_iter(address.parse::<IpAddr>()),
        };
        held.extend(addresses.into_iter().map(|address| Taken {
            address: address.to_canonical(),
            port: number,
            protocol,
        }));
    }
    held
}
