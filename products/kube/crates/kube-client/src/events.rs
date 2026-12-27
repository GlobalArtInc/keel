use chrono::{DateTime, Utc};

use crate::address::{Namespace, ObjectName, Path, Scope, uid};
use crate::catalog::{self, Entry, KINDS};
use crate::client::Client;
use crate::error::Error;
use crate::model::{Event, RawEvent};
use crate::pages::Objects;
use crate::text::clean;
use crate::workloads::EVENTS;

const SECRET: &str = "Secret";
const NAMESPACE: &str = "Namespace";
const KIND_CAP: usize = 64;
const NAME_CAP: usize = 253;
const REASON_CAP: usize = 128;
const TEXT_CAP: usize = 512;
const MORE: &str = "…";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventList {
    pub events: Vec<ListedEvent>,
    pub cut: bool,
    pub closed: Vec<Namespace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedEvent {
    pub uid: String,
    pub own_name: String,
    pub warning: bool,
    pub reason: String,
    pub text: String,
    pub count: i32,
    pub last_at: Option<DateTime<Utc>>,
    pub kind: String,
    pub entry: Option<&'static Entry>,
    pub name: String,
    pub object: Option<ObjectName>,
    pub namespace: Option<Namespace>,
    pub home: Option<Namespace>,
}

pub(crate) struct Origin {
    pub uid: String,
    pub name: String,
    pub namespace: String,
    pub group: Option<String>,
}

impl ListedEvent {
    pub(crate) fn new(origin: Origin, event: Event) -> Self {
        let entry = known(origin.group.as_deref(), &event.kind);
        let placed = |text: &str| Namespace::parse(text).ok();
        let namespace = match entry {
            Some(entry) if !entry.namespaced => None,
            _ => event
                .namespace
                .as_deref()
                .and_then(placed)
                .or_else(|| placed(&origin.namespace)),
        };
        let name = clean(&event.name, NAME_CAP);
        Self {
            uid: uid(Some(origin.uid)),
            own_name: clean(&origin.name, NAME_CAP),
            warning: event.warning,
            reason: clean(&event.reason, REASON_CAP),
            text: line(&event.text),
            count: event.count,
            last_at: event.last_at,
            kind: clean(&event.kind, KIND_CAP),
            entry,
            object: ObjectName::parse(&event.name)
                .ok()
                .filter(|_| name == event.name),
            name,
            namespace,
            home: placed(&origin.namespace),
        }
    }

    pub fn is_about_a_secret(&self) -> bool {
        is_secret(&self.kind)
    }
}

impl Event {
    pub fn is_about_a_secret(&self) -> bool {
        is_secret(&self.kind)
    }

    pub fn is_about_a_namespace(&self) -> bool {
        clean(&self.kind, KIND_CAP) == NAMESPACE
    }
}

fn is_secret(kind: &str) -> bool {
    clean(kind, KIND_CAP) == SECRET
}

fn known(group: Option<&str>, kind: &str) -> Option<&'static Entry> {
    if let Some(group) = group {
        return catalog::by_kind(group, kind);
    }
    let mut same = KINDS.iter().filter(|entry| entry.kind == kind);
    let first = same.next();
    first.filter(|_| same.next().is_none())
}

fn line(text: &str) -> String {
    let whole = clean(text, TEXT_CAP + 1);
    if whole.chars().count() <= TEXT_CAP {
        return whole;
    }
    clean(&whole, TEXT_CAP - 1) + MORE
}

impl Client {
    pub async fn event_list(&self, scope: &Scope, most: usize) -> Result<EventList, Error> {
        let found = self
            .wire
            .capped(
                scope,
                |namespace| Path::of(EVENTS, namespace),
                &mut Objects(RawEvent::listed),
                most,
            )
            .await?;
        Ok(EventList {
            events: found.items,
            cut: found.cut,
            closed: found.closed,
        })
    }
}
