use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::json;

use crate::decode::{each_object, or_default, unix_time};
use crate::engine::{Engine, Kind};
use crate::error::Error;
use crate::http::Request;
use crate::wire::Timeouts;

const PODMAN_ROUNDING: Duration = Duration::from_micros(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Die,
    Destroy,
    HealthStatus,
    Rename,
}

impl ContainerAction {
    fn parse(action: &str) -> Option<Self> {
        match action.split(':').next()? {
            "start" => Some(Self::Start),
            "die" => Some(Self::Die),
            "destroy" | "remove" => Some(Self::Destroy),
            "health_status" => Some(Self::HealthStatus),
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
    on_event: &mut dyn FnMut(ContainerEvent),
) -> Result<(), Error> {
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
    let answer = engine.listen(&Request::get(path), within)?;
    each_object(answer.body, |said: Said| {
        if let Some(event) = event(said)? {
            on_event(event);
        }
        Ok(())
    })
}

fn event(said: Said) -> Result<Option<ContainerEvent>, Error> {
    let Some(action) = ContainerAction::parse(&said.action) else {
        return Ok(None);
    };
    if said.kind != "container" {
        return Ok(None);
    }
    let id = said.actor.id;
    if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::unread("an event names no container"));
    }
    let exit_code = match action {
        ContainerAction::Die => said.actor.attributes.exit_code,
        _ => None,
    };
    Ok(Some(ContainerEvent {
        id,
        action,
        exit_code: exit_code.and_then(|code| code.parse().ok()),
        at: UNIX_EPOCH + Duration::from_nanos(said.time_nano),
    }))
}
