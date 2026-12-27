use std::ops::ControlFlow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::json;

use crate::decode::{Ending, Record, each_record, is_full_number, or_default, unix_time};
use crate::engine::{Engine, Kind};
use crate::error::Error;
use crate::http::Request;
use crate::wire::{Patience, Timeouts};

const PODMAN_ROUNDING: Duration = Duration::from_micros(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Die,
    Destroy,
    HealthStatus(HealthState),
    Rename,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthState {
    Starting,
    Healthy,
    Unhealthy,
    Unknown,
}

impl HealthState {
    fn parse(state: &str) -> Self {
        match state.trim() {
            "starting" => Self::Starting,
            "healthy" => Self::Healthy,
            "unhealthy" => Self::Unhealthy,
            _ => Self::Unknown,
        }
    }
}

impl ContainerAction {
    fn parse(action: &str, health: Option<&str>) -> Option<Self> {
        let (action, detail) = action.split_once(':').unwrap_or((action, ""));
        match action {
            "start" => Some(Self::Start),
            "die" => Some(Self::Die),
            "destroy" | "remove" => Some(Self::Destroy),
            "health_status" => Some(Self::HealthStatus(HealthState::parse(
                health.unwrap_or(detail),
            ))),
            "rename" => Some(Self::Rename),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerEvent {
    pub id: String,
    pub action: ContainerAction,
    pub exit_code: Option<i64>,
    pub at: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    Opened,
    Container(ContainerEvent),
    Skipped,
}

#[derive(Deserialize)]
struct Said {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Action")]
    action: String,
    #[serde(rename = "Actor")]
    actor: Actor,
    #[serde(rename = "timeNano")]
    time_nano: u64,
    #[serde(rename = "HealthStatus")]
    health: Option<String>,
}

#[derive(Deserialize)]
struct Actor {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Attributes", default, deserialize_with = "or_default")]
    attributes: Attributes,
}

#[derive(Default, Deserialize)]
struct Attributes {
    #[serde(rename = "exitCode")]
    exit_code: Option<String>,
}

pub(crate) fn follow(
    engine: &Engine,
    within: Timeouts,
    since: Option<SystemTime>,
    on_event: &mut dyn FnMut(EngineEvent) -> ControlFlow<()>,
) -> Result<Ending, Error> {
    let destroyed = match engine.kind() {
        Kind::Docker => "destroy",
        Kind::Podman => "remove",
    };
    let filters = json!({
        "type": ["container"],
        "event": ["start", "die", destroyed, "health_status", "rename"],
    });
    let mut path = engine
        .path()
        .fixed("events")
        .query("filters", &filters.to_string())?;
    if let Some(since) = since {
        let since = match engine.kind() {
            Kind::Docker => since,
            Kind::Podman => since.checked_sub(PODMAN_ROUNDING).unwrap_or(since),
        };
        path = path.query("since", &unix_time("the start of the events", since)?)?;
    }
    let answer = engine.listen(&Request::get(path), Patience::Silence, within)?;
    if on_event(EngineEvent::Opened).is_break() {
        return Ok(Ending::Stopped);
    }
    let kind = engine.kind();
    each_record(answer.body, |said: Record<Said>| {
        let event = match said {
            Record::Whole(said) => event(kind, said)?.map(EngineEvent::Container),
            Record::TooLong => Some(EngineEvent::Skipped),
        };
        Ok(event.map_or(ControlFlow::Continue(()), &mut *on_event))
    })
}

fn event(engine: Kind, said: Said) -> Result<Option<ContainerEvent>, Error> {
    let Some(action) = ContainerAction::parse(&said.action, said.health.as_deref()) else {
        return Ok(None);
    };
    if said.kind != "container" {
        return Ok(None);
    }
    let id = said.actor.id;
    if !is_full_number(&id) {
        return Err(Error::unread("an event names no container"));
    }
    let exit_code = match (engine, action) {
        (Kind::Podman, ContainerAction::Die) => said.actor.attributes.exit_code,
        _ => None,
    };
    Ok(Some(ContainerEvent {
        id,
        action,
        exit_code: exit_code.and_then(|code| code.parse().ok()),
        at: UNIX_EPOCH + Duration::from_nanos(said.time_nano),
    }))
}
