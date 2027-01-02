use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_guard_rules::rules::{Protocol, Rule, What};

use super::access::{OpenTo, id_of, ranges, service, sources, what_of};
use super::firewall::{ADDRESSES_MAX, IS_OFF, NOTE_MAX};
use super::host::{Done, Loses, change, look};
use super::refusal::{self, CHANGED, PENDING};
use super::rows::{NODES, Row, Table, in_force, is_apart, name, revision};
use super::words::Words;
use super::{MANAGE, READ, TITLE};
use crate::ops::Seen;

const LIST: &str = "guard.port.list";
const OPEN: &str = "guard.port.open";
const EDIT: &str = "guard.port.edit";
const CLOSE: &str = "guard.port.close";
const ALREADY_OPEN: &str = "guard.error.opened";
const ALREADY_CLOSED: &str = "guard.error.closed";
const NOBODY: &str = "guard.error.nobody";
pub(super) const NODES_OPEN: &str = "guard.error.nodes_open";
const SERVICE_OR_PORTS: &str = "guard.error.service_or_ports";
const AT: &str = "addresses";
pub(super) const ROWS_MAX: u32 = 1000;
const ID_MAX: usize = 80;
const PORTS_MAX: usize = 200;
const SERVICE_MAX: usize = 8;
const REVISION: usize = 64;

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardProtocol")]
enum Carrier {
    Tcp,
    Udp,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardPortOpen",
    rename_all = "camelCase"
)]
struct Opening {
    #[serde(default)]
    #[schemars(length(max = SERVICE_MAX))]
    service: Option<String>,
    #[serde(default)]
    protocol: Option<Carrier>,
    #[serde(default)]
    #[schemars(length(max = PORTS_MAX))]
    ports: Option<String>,
    open_to: OpenTo,
    #[serde(default)]
    #[schemars(length(max = ADDRESSES_MAX))]
    addresses: Vec<String>,
    #[serde(default)]
    #[schemars(length(max = NOTE_MAX))]
    note: String,
    #[serde(default)]
    accept: BTreeSet<Loses>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardPortEdit",
    rename_all = "camelCase"
)]
struct Editing {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = REVISION, max = REVISION))]
    revision: String,
    open_to: OpenTo,
    #[serde(default)]
    #[schemars(length(max = ADDRESSES_MAX))]
    addresses: Vec<String>,
    #[serde(default)]
    #[schemars(length(max = NOTE_MAX))]
    note: String,
    #[serde(default)]
    accept: BTreeSet<Loses>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardPortClose")]
struct Closing {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = REVISION, max = REVISION))]
    revision: String,
    #[serde(default)]
    accept: BTreeSet<Loses>,
}

struct Ports;

pub(super) fn all() -> Vec<FunctionDef> {
    vec![list(), open(), edit(), close()]
}

fn list() -> FunctionDef {
    function::<ListQuery, Page<Row>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .max_page_size(ROWS_MAX)
        .ui(columns())
        .source(Ports)
}

#[async_trait]
impl ListSource for Ports {
    type Row = Row;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Row>> {
        let seen = look(call).await?;
        let words = Words::of(call)?;
        let rows = Table::new(&seen, &words, in_force(&seen)?).rows();
        let total = rows.len() as u64;
        let query = call.params();
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        let rows = rows.into_iter().skip(start).take(size).collect();
        Ok(Page::new(rows, total))
    }
}

fn columns() -> List {
    let reach = Column::new("openTo", ColumnType::Status)
        .beside()
        .text_from("openText")
        .map([
            ("everyone", Tone::Warning),
            ("addresses", Tone::Info),
            ("server", Tone::Neutral),
            ("container", Tone::Neutral),
        ]);
    List::new(TITLE)
        .column(Column::new("name", ColumnType::Text).primary())
        .column(Column::new("ports", ColumnType::Text).under())
        .column(Column::new("program", ColumnType::Text).under())
        .column(reach)
        .column(Column::new("markText", ColumnType::Text).under())
}

fn open() -> FunctionDef {
    function::<Opening, Done>(OPEN)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Opening>| async move {
            let asked = call.params();
            let what = asked.what()?;
            let from = sources(asked.open_to, &asked.addresses, AT)?;
            let from = from.ok_or_else(|| KeelError::validation(NOBODY).field("openTo"))?;
            let seen = look(&call).await?;
            let mut rules = changeable(&seen)?;
            let words = Words::of(&call)?;
            let id = id_of(&what);
            if rules.iter().any(|rule| rule.id == id || rule.what == what) {
                let name = name(&seen, &words, &what);
                return Err(KeelError::conflict(ALREADY_OPEN).param("name", name));
            }
            is_apart(&seen, &words, &what, rules.iter().map(|rule| &rule.what))?;
            rules.push(Rule {
                id,
                what,
                from,
                note: asked.note.trim().to_owned(),
            });
            change(&call, seen.current.as_ref(), &rules, &asked.accept).await
        })
}

fn edit() -> FunctionDef {
    function::<Editing, Done>(EDIT)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Editing>| async move {
            let asked = call.params();
            let from = sources(asked.open_to, &asked.addresses, AT)?;
            let seen = look(&call).await?;
            let mut rules = changeable(&seen)?;
            let known = known(&rules, &asked.id, &asked.revision)?;
            if from.is_none() && is_of_nodes(&rules, known, &asked.id) {
                return Err(KeelError::conflict(NODES_OPEN));
            }
            let former = known.map(|place| rules.remove(place));
            if let Some(from) = from {
                let what = match former {
                    Some(former) => former.what,
                    None => what_of(&asked.id, "id")?,
                };
                let others = rules.iter().map(|rule| &rule.what);
                is_apart(&seen, &Words::of(&call)?, &what, others)?;
                let rule = Rule {
                    id: asked.id.clone(),
                    what,
                    from,
                    note: asked.note.trim().to_owned(),
                };
                rules.insert(known.unwrap_or(rules.len()), rule);
            } else if former.is_none() {
                return Err(KeelError::conflict(ALREADY_CLOSED));
            }
            change(&call, seen.current.as_ref(), &rules, &asked.accept).await
        })
}

fn close() -> FunctionDef {
    function::<Closing, Done>(CLOSE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Closing>| async move {
            let asked = call.params();
            let seen = look(&call).await?;
            let mut rules = changeable(&seen)?;
            let place = known(&rules, &asked.id, &asked.revision)?;
            if is_of_nodes(&rules, place, &asked.id) {
                return Err(KeelError::conflict(NODES_OPEN));
            }
            rules.remove(place.ok_or_else(|| KeelError::conflict(ALREADY_CLOSED))?);
            change(&call, seen.current.as_ref(), &rules, &asked.accept).await
        })
}

fn changeable(seen: &Seen) -> Result<Vec<Rule>> {
    if let Some(trial) = &seen.trial {
        let mut params = Map::new();
        params.insert("id".to_owned(), json!(trial.id));
        params.insert("left".to_owned(), json!(trial.left));
        return Err(refusal::refused(PENDING, params));
    }
    let rules = in_force(seen)?.ok_or_else(|| KeelError::conflict(IS_OFF))?;
    Ok(rules.to_vec())
}

fn known(rules: &[Rule], id: &str, seen: &str) -> Result<Option<usize>> {
    let place = rules.iter().position(|rule| rule.id == id);
    if revision(place.map(|place| &rules[place])) == seen {
        Ok(place)
    } else {
        Err(KeelError::conflict(CHANGED))
    }
}

fn is_of_nodes(rules: &[Rule], place: Option<usize>, id: &str) -> bool {
    place.map_or_else(|| id == id_of(&NODES), |place| rules[place].what == NODES)
}

impl Opening {
    fn what(&self) -> Result<What> {
        match (&self.service, self.protocol, &self.ports) {
            (Some(name), None, None) => service(name)
                .map(What::Service)
                .ok_or_else(|| KeelError::validation(SERVICE_OR_PORTS).field("service")),
            (None, Some(carrier), Some(ports)) => Ok(What::Ports {
                protocol: carrier.into(),
                ports: ranges(ports)?,
            }),
            _ => Err(KeelError::validation(SERVICE_OR_PORTS).field("ports")),
        }
    }
}

impl From<Carrier> for Protocol {
    fn from(carrier: Carrier) -> Self {
        match carrier {
            Carrier::Tcp => Self::Tcp,
            Carrier::Udp => Self::Udp,
        }
    }
}
