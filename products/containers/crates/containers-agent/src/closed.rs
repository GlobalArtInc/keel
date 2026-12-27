use std::cell::Cell;
use std::net::{IpAddr, SocketAddr};
use std::time::SystemTime;

use keel_containers_engine::{ContainerSummary, Engine, Error as EngineError, Kind};
use keel_containers_rules::ports::{Protocol, Published, Taken};
use serde::{Deserialize, Serialize};

use crate::changes::{RESTART, STOP};
use crate::check::{EVERY_ADDRESS, ports_in};
use crate::containers::{ContainerRecord, Made, Number, Numbered, Want};
use crate::error::Error;
use crate::keeper::Problem;
use crate::lock::Guard;
use crate::names::EngineName;
use crate::operations::Operation;
use crate::refused::Refused;
use crate::server::{AT_ONCE, Server};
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
    open: Vec<Taken>,
    strangers: Option<Vec<Stranger>>,
}

struct Heard {
    client: Engine,
    listed: Vec<ContainerSummary>,
    is_silent: Cell<bool>,
    is_sure: Cell<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spared {
    container: Number,
    address: IpAddr,
    port: u16,
}

enum Before {
    Nothing,
    Kept(Vec<Spared>),
    Unread,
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
        let refused = match self.is_refused {
            true => Refused::new("containers.failed.port_held"),
            false => Refused::new("containers.failed.port_answered"),
        };
        let refused = refused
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

impl Heard {
    fn ports_of(
        &self,
        one: &ContainerSummary,
        down: &[Down],
        open: &[Taken],
        is_whole: bool,
    ) -> Vec<Taken> {
        let mut first = first_ports_of(one);
        if self.client.kind() != Kind::Podman {
            return first;
        }
        let may_reach = |place: &Taken| {
            let port = place.port;
            let mut lower = first.iter().filter(|one| one.port < port);
            lower.any(|one| Taken { port, ..*one }.is_in_the_way_of(place))
        };
        let places = down.iter().map(|down| down.place);
        let shut = places.filter(|place| !is_met(open, place));
        let reached: Vec<Taken> = shut.filter(may_reach).collect();
        if is_whole && reached.is_empty() {
            return first;
        }
        if !self.is_silent.get() {
            match self.client.containers(AT_ONCE).inspect(&one.id) {
                Ok(found) => return ports_in(&found.raw),
                Err(error) => {
                    tracing::warn!(
                        id = %one.id,
                        %error,
                        "only the first port of every range is known"
                    );
                    let is_late = matches!(error, EngineError::Timeout { .. });
                    self.is_silent.set(is_late);
                }
            }
        }
        self.is_sure.set(false);
        first.extend(reached);
        first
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
        let is_whole = unread.is_none();
        let is_partial = !is_whole && self.system.has_guards().map_err(failed)?;
        let Judgement {
            closed,
            open,
            strangers,
        } = self.judge(client, &records, turn, now, is_whole);
        let laid = if is_partial {
            let mut lifted = open;
            lifted.extend(self.store.vacated().known());
            let current = records.iter().map(|one| &one.container.current);
            lifted.extend(current.flat_map(places_of));
            self.system.close_ports(&closed, &lifted)
        } else {
            let mut published = more.to_vec();
            for made in records.iter().flat_map(|one| one.container.all_made()) {
                published.extend(&made.published);
            }
            published.sort();
            published.dedup();
            self.system.guard_ports(&published, &closed)
        };
        laid.map_err(failed)?;
        Ok(Laid { unread, strangers })
    }

    pub(crate) fn lay_or_tell(&self, guard: &Guard<'_>, client: Option<&Engine>, turn: Turn<'_>) {
        let laid = self.lay_rules(guard, client, &[], turn, SystemTime::now());
        if let Some(refused) = laid.map_or_else(Some, |laid| laid.unread) {
            tracing::error!(%refused, "the rules of the ports wait for the next pass");
        }
    }

    pub(crate) fn vacate(
        &self,
        guard: &Guard<'_>,
        number: Number,
        made: &Made,
        kept: &[Taken],
        now: SystemTime,
    ) -> Result<(), Refused> {
        let spared = match self.before() {
            Before::Kept(spared) => spared,
            Before::Nothing | Before::Unread => Vec::new(),
        };
        let is_spared = |place: &Taken| {
            let mut its_own = spared.iter().filter(|one| one.container == number);
            its_own.any(|one| one.has(place))
        };
        let mut left = places_of(made);
        left.retain(|place| !kept.contains(place) && !is_spared(place));
        let vacated = self.store.vacated();
        Ok(vacated.add(guard, &made.engine_name, &left, now)?)
    }

    fn judge(
        &self,
        client: Option<&Engine>,
        records: &[Numbered],
        turn: Turn<'_>,
        now: SystemTime,
        is_whole: bool,
    ) -> Judgement {
        let judged: Vec<Judged<'_>> = records
            .iter()
            .map(|Numbered { number, container }| Judged {
                number: *number,
                container,
                change: self.open_change(container),
            })
            .collect();
        let mut down = self.store.vacated().closed(now);
        down.extend(judged.iter().flat_map(Judged::places));
        down.retain(|one| one.place.can_be_refused());
        let heard = self.heard(client);
        let (open, theirs) = self.answering(heard.as_ref(), &judged, &down, turn, is_whole);
        down.retain(|one| !is_met(&open, &one.place));
        let is_sure = heard.as_ref().is_some_and(|heard| heard.is_sure.get());
        let mut strangers = None;
        match (self.listening(&down, &theirs), self.before()) {
            (Some(busy), before) => {
                let taken = down.iter().filter(|one| is_met(&busy, &one.place));
                let held: Vec<Down> = taken.cloned().collect();
                let is_judged =
                    |one: &Spared| is_whole || judged.iter().any(|by| by.number == one.container);
                let spared = self.spare(&held, before, is_sure, is_whole, is_judged);
                down.retain(|one| !is_spared(&spared, &one.place));
                let found = held.into_iter().map(|on| Stranger {
                    is_refused: !is_spared(&spared, &on.place),
                    on,
                });
                strangers = heard.is_some().then(|| found.collect());
            }
            (None, Before::Nothing) => down.clear(),
            (None, Before::Kept(spared)) => down.retain(|one| !is_spared(&spared, &one.place)),
            (None, Before::Unread) => {}
        }
        Judgement {
            closed: down.iter().map(|one| one.place).collect(),
            open,
            strangers,
        }
    }

    fn listening(&self, down: &[Down], theirs: &[Taken]) -> Option<Vec<Taken>> {
        if down.is_empty() {
            return Some(Vec::new());
        }
        let busy = self.busy_beside(theirs).inspect_err(|refused| {
            tracing::error!(%refused, "it is not known who listens on the ports of the containers");
        });
        Some(busy.ok()?.listening)
    }

    fn before(&self) -> Before {
        match stored::load(&self.store.root, SPARED) {
            Ok(None) => Before::Nothing,
            Ok(Some(spared)) => Before::Kept(spared),
            Err(error) => {
                tracing::error!(%error, "every port of a container that does not run is refused");
                Before::Unread
            }
        }
    }

    fn spare(
        &self,
        held: &[Down],
        before: Before,
        is_sure: bool,
        is_whole: bool,
        is_judged: impl Fn(&Spared) -> bool,
    ) -> Vec<Spared> {
        let mine: Vec<Spared> = held.iter().filter_map(Spared::of).collect();
        let (spared, is_new) = match before {
            Before::Nothing => (mine, is_whole),
            Before::Unread => (Vec::new(), true),
            Before::Kept(mut spared) => {
                let count = spared.len();
                spared.retain(|one| !is_sure || mine.contains(one) || !is_judged(one));
                let is_new = spared.len() != count;
                (spared, is_new)
            }
        };
        if is_sure
            && is_new
            && let Err(error) = stored::save(&self.store.root, SPARED, &spared)
        {
            tracing::error!(%error, "the ports left to other programs are not written down");
        }
        spared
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
        heard: Option<&Heard>,
        judged: &[Judged<'_>],
        down: &[Down],
        turn: Turn<'_>,
        is_whole: bool,
    ) -> (Vec<Taken>, Vec<Taken>) {
        let started = match turn {
            Turn::Started(id) => Some(id),
            Turn::Nobody | Turn::Stops(_) => None,
        };
        let made = started.and_then(|id| judged.iter().find_map(|one| one.made(id)));
        let mut open = made.map(places_of).unwrap_or_default();
        let mut theirs = Vec::new();
        let Some(heard) = heard else {
            let up = judged.iter().filter(|one| one.is_up());
            open.extend(up.flat_map(|one| places_of(&one.container.current)));
            return (open, theirs);
        };
        let owner_of = |one: &ContainerSummary| judged.iter().find(|by| by.has(&one.id));
        let alive = heard.listed.iter();
        let alive = alive.filter(|one| !AT_REST.contains(&one.state.as_str()));
        let mut alive: Vec<_> = alive.map(|one| (owner_of(one), one)).collect();
        alive.sort_by_key(|(owner, _)| owner.is_none());
        for (owner, one) in alive {
            let ports = match owner.and_then(|owner| owner.made(&one.id)) {
                Some(made) => places_of(made),
                None => heard.ports_of(one, down, &open, is_whole),
            };
            theirs.extend_from_slice(&ports);
            let is_leaving = started != Some(one.id.as_str())
                && owner.is_some_and(|owner| self.is_stopped_now(owner, turn));
            if LIVE.contains(&one.state.as_str()) && !is_leaving {
                open.extend(ports);
            }
        }
        (open, theirs)
    }

    fn heard(&self, client: Option<&Engine>) -> Option<Heard> {
        let client = match client {
            Some(client) => Ok(client.clone()),
            None => self.connect_at_once(),
        };
        let heard = client.and_then(|client| {
            let listed = client.containers(AT_ONCE).list(true)?;
            Ok(Heard {
                client,
                listed,
                is_silent: Cell::new(false),
                is_sure: Cell::new(true),
            })
        });
        heard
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

fn is_spared(spared: &[Spared], place: &Taken) -> bool {
    spared.iter().any(|one| one.has(place))
}

fn is_met(by: &[Taken], place: &Taken) -> bool {
    by.iter().any(|one| one.is_in_the_way_of(place))
}

fn first_ports_of(container: &ContainerSummary) -> Vec<Taken> {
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
