use std::net::{IpAddr, SocketAddr};
use std::time::SystemTime;

use keel_containers_engine::{ContainerSummary, Engine};
use keel_containers_rules::ports::{Protocol, Published, Taken};
use serde::{Deserialize, Serialize};

use crate::changes::{RESTART, STOP};
use crate::check::EVERY_ADDRESS;
use crate::containers::{ContainerRecord, Made, Number, Numbered, Want};
use crate::error::Error;
use crate::keeper::Problem;
use crate::lock::Guard;
use crate::names::EngineName;
use crate::operations::Operation;
use crate::refused::Refused;
use crate::server::{READING, Server};
use crate::steps::{is_a_return, is_stopping};
use crate::store::Entry;
use crate::stored;

const SPARED: &str = "spared.json";
const LIVE: [&str; 3] = ["paused", "restarting", "running"];
const AT_REST: [&str; 5] = ["configured", "created", "dead", "exited", "stopped"];

#[derive(Clone, Copy)]
pub(crate) enum Turn<'a> {
    Nobody,
    Started(&'a str),
    Stops(Number),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Down {
    pub(crate) container: Option<Number>,
    pub(crate) name: EngineName,
    pub(crate) place: Taken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stranger {
    on: Down,
    is_refused: bool,
}

pub(crate) struct Laid {
    pub(crate) unread: Option<Refused>,
    pub(crate) strangers: Option<Vec<Stranger>>,
}

struct Judgement {
    closed: Vec<Taken>,
    strangers: Option<Vec<Stranger>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spared {
    container: Number,
    address: IpAddr,
    port: u16,
}

struct Judged<'a> {
    number: Number,
    container: &'a ContainerRecord,
    change: Option<Operation>,
}

impl Stranger {
    fn address(&self) -> SocketAddr {
        SocketAddr::new(self.on.place.address, self.on.place.port)
    }

    pub(crate) fn tell(&self) {
        tracing::warn!(
            container = %self.on.name,
            address = %self.address(),
            is_refused = self.is_refused,
            "another program listens on the port of a container that does not run"
        );
    }

    pub(crate) fn problem(&self) -> Option<Problem> {
        let container = self.on.container?;
        let refused = Refused::new("containers.failed.port_held")
            .with("name", &self.on.name)
            .with("address", self.address());
        Some(Problem {
            container: Some(container),
            failure: refused.failure(),
        })
    }
}

impl Spared {
    fn of(down: &Down) -> Option<Self> {
        Some(Self {
            container: down.container?,
            address: down.place.address,
            port: down.place.port,
        })
    }

    fn has(&self, place: &Taken) -> bool {
        (self.address, self.port) == (place.address, place.port)
    }
}

impl Judged<'_> {
    fn is_up(&self) -> bool {
        self.container.want == Want::Running && self.change.is_none()
    }

    fn places(&self) -> impl Iterator<Item = Down> {
        let (number, container) = (self.number, self.container);
        let next = container.pending.as_ref();
        let next = next.and_then(|pending| pending.next.as_ref());
        let next = next.filter(|_| self.change.is_some());
        let is_returning = self.change.as_ref().is_some_and(is_a_return);
        let previous = container.previous.as_ref().filter(|_| is_returning);
        let made = [Some(&container.current), next, previous].into_iter();
        made.flatten()
            .flat_map(|made| &made.published)
            .map(move |port| Down {
                container: Some(number),
                name: container.current.engine_name.clone(),
                place: port.into(),
            })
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
        guard: &Guard<'_>,
        client: Option<&Engine>,
        more: &[Published],
        turn: Turn<'_>,
        now: SystemTime,
    ) -> Result<Laid, Refused> {
        guard.holds(&self.store)?;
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
            return Ok(Laid {
                unread,
                strangers: None,
            });
        }
        let mut published = more.to_vec();
        for made in records.iter().flat_map(|one| one.container.all_made()) {
            published.extend(&made.published);
        }
        published.sort();
        published.dedup();
        let Judgement { closed, strangers } =
            self.judge(client, &records, turn, now, unread.is_none())?;
        self.system
            .guard_ports(&published, &closed)
            .map_err(failed)?;
        Ok(Laid { unread, strangers })
    }

    pub(crate) fn lay_or_tell(&self, guard: &Guard<'_>, client: Option<&Engine>, turn: Turn<'_>) {
        let laid = self.lay_rules(guard, client, &[], turn, SystemTime::now());
        if let Some(refused) = laid.map_or_else(Some, |laid| laid.unread) {
            tracing::error!(%refused, "the rules of the ports wait for the next pass");
        }
    }

    fn judge(
        &self,
        client: Option<&Engine>,
        records: &[Numbered],
        turn: Turn<'_>,
        now: SystemTime,
        is_whole: bool,
    ) -> Result<Judgement, Refused> {
        let judged: Vec<Judged<'_>> = records
            .iter()
            .map(|Numbered { number, container }| Judged {
                number: *number,
                container,
                change: self.open_change(container),
            })
            .collect();
        let listed = self.listed(client);
        let is_known = is_whole && listed.is_some();
        let (mut open, theirs) =
            self.answering(listed.as_deref().unwrap_or_default(), &judged, turn);
        if listed.is_none() {
            let up = judged.iter().filter(|one| one.is_up());
            open.extend(up.flat_map(|one| places_of(&one.container.current)));
        }
        let mut down = self.store.vacated().closed(now);
        down.extend(judged.iter().flat_map(Judged::places));
        down.retain(|one| one.place.can_be_refused() && !is_met(&open, &one.place));
        let mut held = Vec::new();
        if !down.is_empty() {
            let busy = self.busy_beside(&theirs)?.listening;
            let taken = down.iter().filter(|one| is_met(&busy, &one.place));
            held.extend(taken.cloned());
        }
        let spared = self.spared(&held, is_known)?;
        let is_spared = |place: &Taken| spared.iter().any(|one| one.has(place));
        down.retain(|one| !is_spared(&one.place));
        let strangers = held.into_iter().map(|on| Stranger {
            is_refused: !is_spared(&on.place),
            on,
        });
        Ok(Judgement {
            closed: down.iter().map(|one| one.place).collect(),
            strangers: is_known.then(|| strangers.collect()),
        })
    }

    fn spared(&self, held: &[Down], is_known: bool) -> Result<Vec<Spared>, Refused> {
        let root = &self.store.root;
        let read = stored::load::<Vec<Spared>>(root, SPARED);
        let is_first = matches!(read, Ok(None));
        let before = read.unwrap_or_else(|error| {
            tracing::error!(%error, "every port of a container that does not run is refused");
            None
        });
        let mine = held.iter().filter_map(Spared::of);
        let spared: Vec<Spared> = match &before {
            Some(before) if is_known => mine.filter(|one| before.contains(one)).collect(),
            Some(before) => before.clone(),
            None if is_first => mine.collect(),
            None => Vec::new(),
        };
        if is_known && before.as_ref() != Some(&spared) {
            stored::save(root, SPARED, &spared)?;
        }
        Ok(spared)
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

    fn answering(
        &self,
        listed: &[ContainerSummary],
        judged: &[Judged<'_>],
        turn: Turn<'_>,
    ) -> (Vec<Taken>, Vec<Taken>) {
        let started = match turn {
            Turn::Started(id) => Some(id),
            Turn::Nobody | Turn::Stops(_) => None,
        };
        let made = started.and_then(|id| judged.iter().find_map(|one| one.made(id)));
        let mut open = made.map(places_of).unwrap_or_default();
        let mut theirs = Vec::new();
        for one in listed {
            let (id, state) = (one.id.as_str(), one.state.as_str());
            if AT_REST.contains(&state) {
                continue;
            }
            let owner = judged.iter().find(|judged| judged.has(id));
            let ports = match owner.and_then(|owner| owner.made(id)) {
                Some(made) => places_of(made),
                None => ports_of(one),
            };
            theirs.extend_from_slice(&ports);
            let is_leaving =
                started != Some(id) && owner.is_some_and(|owner| self.is_stopped_now(owner, turn));
            if LIVE.contains(&state) && !is_leaving {
                open.extend(ports);
            }
        }
        (open, theirs)
    }

    fn listed(&self, client: Option<&Engine>) -> Option<Vec<ContainerSummary>> {
        let list = |client: &Engine| -> Result<Vec<ContainerSummary>, Refused> {
            Ok(client.containers(READING).list(true)?)
        };
        let listed = match client {
            Some(client) => list(client),
            None => self.connect().and_then(|client| list(&client)),
        };
        listed
            .inspect_err(|refused| {
                tracing::info!(%refused, "the ports are judged without the engine");
            })
            .ok()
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

pub(crate) fn places_of(made: &Made) -> Vec<Taken> {
    made.published.iter().map(Taken::from).collect()
}

fn is_met(by: &[Taken], place: &Taken) -> bool {
    by.iter().any(|one| one.is_in_the_way_of(place))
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
