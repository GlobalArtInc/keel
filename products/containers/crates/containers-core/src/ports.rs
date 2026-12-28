use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::Texts;
use keel::sdk::tokio;
use keel::sdk::tokio::time::timeout;
use keel::types::{ErrorCode, NoteTone};
use keel_containers_rules::ports::{Port, Protocol, is_closed};
use keel_containers_servers::api::{Fault, Server, Servers};

use crate::actions::{ERROR_OFFER, ERROR_SERVER, MANAGE, offered, stored, without_field};
use crate::api::{HostPort, Publications};
use crate::busy::{Busy, IN_PROGRESS, of_container};
use crate::clean;
use crate::container::READ;
use crate::create::{
    PORT_CLOSED, PORT_MAX, SERVER_PORT, SERVER_PORT_MIN, closed_at, drawn_inside, drawn_on_server,
    port_without_address,
};
use crate::entity::container;
use crate::offers::{self, OWN, Offers, takes_actions};
use crate::operation::{self, Accepted, Order};
use crate::ops;
use crate::page::{address_of, holds_its_ports, ports_there, recorded_ports, server_of};
use crate::reach::{self, NO_ANSWER, Reach};
use crate::read;
use crate::text::{on_row, removing};
use crate::wire::{Addresses, ContainerDetail};

pub(crate) const CHANGED: &str = "containers.container.error.ports_changed";
const LIST: &str = "containers.container.port.list";
const GET: &str = "containers.container.port.get";
pub(crate) const ADD: &str = "containers.container.port.add";
pub(crate) const EDIT: &str = "containers.container.port.edit";
pub(crate) const OPEN: &str = "containers.container.port.open";
pub(crate) const CLOSE: &str = "containers.container.port.close";
pub(crate) const REMOVE: &str = "containers.container.port.remove";
const ADDRESSES: &str = "containers.container.port.addresses";
const ERROR_IN_STACK: &str = "containers.container.port.error.in_stack";
const ERROR_ADDRESS: &str = "containers.container.port.error.address";
const ERROR_REPEATED: &str = "containers.container.port.error.repeated";
const ERROR_SAME: &str = "containers.container.port.error.same";
const TITLE_ADD: &str = "containers.container.port.action.add";
const TITLE_EDIT: &str = "containers.container.port.action.edit";
const TITLE_OPEN: &str = "containers.container.port.action.open";
const NOTE_REMADE: &str = "containers.container.port.note.remade";
const NOTE_OPEN: &str = "containers.container.port.note.open";
pub(crate) const SCOPE_CONTAINER: &str = "container";
const FIELD_ID: &str = "id";
const FIELD_PORT: &str = "port";
const FIELD_PORTS: &str = "ports";
const FIELD_ADDRESS: &str = "address";
const PAGE: &str = "main";
pub(crate) const ID_MAX: usize = 128;
const ADDRESS_MAX: usize = 45;
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Recorded {
    pub(crate) engine_id: String,
    pub(crate) ports: Vec<Port>,
    pub(crate) previous: Option<Vec<Port>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPortPick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPort",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    port: u16,
    server_port: u16,
    address: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPortAdd",
    rename_all = "camelCase"
)]
struct NewPort {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(range(min = 1, max = PORT_MAX), extend("x-ui" = drawn_inside()))]
    port: u16,
    #[serde(default)]
    #[schemars(range(min = SERVER_PORT_MIN, max = PORT_MAX), extend("x-ui" = drawn_on_server()))]
    server_port: Option<u16>,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPortEdit",
    rename_all = "camelCase"
)]
struct OtherPort {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(range(min = 1, max = PORT_MAX), extend("x-ui" = drawn_inside()))]
    port: u16,
    #[schemars(range(min = SERVER_PORT_MIN, max = PORT_MAX), extend("x-ui" = drawn_on_server()))]
    server_port: u16,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPortOpen")]
struct Opening {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = ADDRESS_MAX), extend("x-keel" = json!({ "options": ADDRESSES })))]
    address: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
    #[serde(default)]
    #[schemars(skip)]
    addresses: Option<Vec<IpAddr>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPortChosen")]
struct Chosen {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPortRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    container: String,
    address: String,
    server_port: u16,
    port: String,
    can_change: bool,
    can_remove: bool,
    can_open: bool,
    can_close: bool,
}

struct Held {
    row: container::Model,
    server: Server,
    ports: Vec<Port>,
}

struct Ports;

pub(crate) async fn detail<P>(call: &Call<P>, row: &container::Model) -> Result<ContainerDetail> {
    let engine_id = row.engine_id.as_deref().ok_or_else(|| changed(row))?;
    let mut detail = told(call, row, ops::GET, json!({ "id": engine_id })).await?;
    let texts = call.require::<dyn Texts>()?;
    clean::detail(&mut detail, texts.as_ref(), &row.server_id);
    Ok(detail)
}

pub(crate) async fn read<P>(call: &Call<P>, row: &container::Model) -> Result<Recorded> {
    let detail = detail(call, row).await?;
    Ok(Recorded {
        engine_id: detail.view.id,
        ports: detail.spec.ok_or_else(|| changed(row))?.ports,
        previous: detail.previous.map(|previous| previous.ports),
    })
}

pub async fn server_addresses<P>(call: &Call<P>, server: &Server) -> Result<Vec<IpAddr>> {
    let op = ops::ADDRESSES;
    let found: Result<Addresses> = answered(call, server, op, json!({})).await?;
    let texts = call.require::<dyn Texts>()?;
    let found = found.map_err(|error| untold(&error, texts.as_ref(), &server.id, op))?;
    Ok(found.addresses)
}

async fn addresses_of<P>(call: &Call<P>, row: &container::Model) -> Result<Vec<IpAddr>> {
    server_addresses(call, &server_of(call, row).await?).await
}

async fn answered<P, R: DeserializeOwned>(
    call: &Call<P>,
    server: &Server,
    op: &str,
    args: Value,
) -> Result<Result<R>> {
    let reach = Reach::of(call, server)?;
    timeout(PATIENCE, read::ask(&reach.host(), op, args))
        .await
        .map_err(|_| KeelError::unavailable(NO_ANSWER))
}

fn untold(error: &KeelError, texts: &dyn Texts, subject: &str, op: &str) -> KeelError {
    let Fault { key, params, .. } = read::fault(error, texts);
    tracing::warn!(subject, op, key, "the agent refused to answer");
    with_params(KeelError::unavailable(key), params)
}

pub(crate) async fn heard<P, R: DeserializeOwned>(
    call: &Call<P>,
    row: &container::Model,
    op: &str,
    args: Value,
) -> Result<Result<R>> {
    answered(call, &server_of(call, row).await?, op, args).await
}

pub(crate) async fn told<P, R: DeserializeOwned>(
    call: &Call<P>,
    row: &container::Model,
    op: &str,
    args: Value,
) -> Result<R> {
    let heard = heard(call, row, op, args).await?;
    let texts = call.require::<dyn Texts>()?;
    heard.map_err(|error| untold(&error, texts.as_ref(), &row.name, op))
}

pub(crate) fn changed(row: &container::Model) -> KeelError {
    changed_meanwhile(&row.name)
}

pub(crate) fn changed_meanwhile(name: &str) -> KeelError {
    KeelError::conflict(CHANGED).param("name", name)
}

pub(crate) fn with_params(error: KeelError, params: Map<String, Value>) -> KeelError {
    params
        .into_iter()
        .fold(error, |error, (name, value)| error.param(name, value))
}

pub(crate) fn is_changeable(row: &container::Model, may: &Offers) -> bool {
    may.update && row.project.is_none()
}

pub(crate) fn alone(row: container::Model, in_stack: &str) -> Result<container::Model> {
    if row.project.is_some() {
        Err(KeelError::conflict(in_stack).param("name", row.name))
    } else {
        Ok(row)
    }
}

pub(crate) async fn changeable<P>(
    call: &Call<P>,
    id: &str,
    in_stack: &str,
) -> Result<container::Model> {
    let row = offered(stored(call.db(), id).await?, |may| may.update)?;
    let row = alone(row, in_stack)?;
    if Busy::now(call).await?.holds_container(&row) {
        return Err(KeelError::conflict(IN_PROGRESS));
    }
    Ok(row)
}

fn parted(id: &str) -> Result<(&str, &str)> {
    id.split_once('/').ok_or_else(|| changed_meanwhile(id))
}

fn number_of(line: &str) -> Option<u16> {
    let (place, _) = line.split_once('/')?;
    place.parse::<SocketAddr>().ok().map(|place| place.port())
}

fn label_of(address: IpAddr, number: Option<u16>) -> String {
    match number {
        Some(number) => SocketAddr::new(address, number).to_string(),
        None => address.to_string(),
    }
}

fn line_of(port: &HostPort) -> String {
    let protocol = port.container_port.rsplit('/').next().unwrap_or_default();
    let number = port.server_port;
    match address_of(&port.address) {
        Some(address) => format!("{}/{protocol}", SocketAddr::new(address, number)),
        None => format!("{}:{number}/{protocol}", port.address),
    }
}

fn placed(ports: &[Port], line: &str, row: &container::Model, site: IpAddr) -> Result<usize> {
    let found = ports
        .iter()
        .position(|port| line_of(&HostPort::at(site, port)) == line);
    found.ok_or_else(|| changed(row))
}

fn stands_on(port: &Port, site: IpAddr) -> IpAddr {
    port.address.unwrap_or(site)
}

fn address_on(server: &Server, kept: Option<&Port>) -> Option<IpAddr> {
    match kept {
        None => closed_at(server),
        Some(port) if server.local => Some(stands_on(port, server.site())),
        Some(port) => port.address,
    }
}

fn place_of(port: &Port, site: IpAddr) -> (IpAddr, NonZeroU16, Protocol) {
    (stands_on(port, site), port.server_port, port.protocol)
}

fn is_open(port: &Port, site: IpAddr) -> bool {
    let address = stands_on(port, site);
    !address.is_loopback() && address != site
}

pub(crate) fn opened_again(recorded: &Recorded, site: IpAddr) -> Option<String> {
    let present = recorded.ports.iter().map(|port| place_of(port, site));
    let present: Vec<_> = present.collect();
    let previous = recorded.previous.iter().flatten();
    let places: BTreeSet<SocketAddr> = previous
        .filter(|port| is_open(port, site) && !present.contains(&place_of(port, site)))
        .map(|port| SocketAddr::new(stands_on(port, site), port.server_port.get()))
        .collect();
    let places: Vec<String> = places.iter().map(SocketAddr::to_string).collect();
    (!places.is_empty()).then(|| places.join(", "))
}

fn is_tcp(port: &Port) -> bool {
    port.protocol == Protocol::Tcp
}

fn one_of(asked: &str, addresses: &[IpAddr]) -> Result<IpAddr> {
    asked
        .trim()
        .parse::<IpAddr>()
        .ok()
        .filter(|address| addresses.contains(address))
        .filter(|address| {
            !address.is_unspecified() && !address.is_loopback() && !address.is_multicast()
        })
        .ok_or_else(|| KeelError::validation(ERROR_ADDRESS).field(FIELD_ADDRESS))
}

pub(crate) fn asked_container(call: &Call<Value>) -> Result<&str> {
    let id = call.params().get(FIELD_ID).and_then(Value::as_str);
    id.ok_or_else(|| KeelError::validation("keel.error.validation").field(FIELD_ID))
}

pub(crate) async fn look_at_the_container(call: Call<Value>) -> Result<Before> {
    let row = changeable(&call, asked_container(&call)?, ERROR_IN_STACK).await?;
    let recorded = read(&call, &row).await?;
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

pub(crate) async fn look_at_the_port(call: Call<Value>) -> Result<Before> {
    let (container, _) = parted(asked_container(&call)?)?;
    let row = changeable(&call, container, ERROR_IN_STACK).await?;
    let recorded = read(&call, &row).await?;
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

pub(crate) async fn look_at_the_addresses(call: Call<Value>) -> Result<Before> {
    let (container, _) = parted(asked_container(&call)?)?;
    let row = changeable(&call, container, ERROR_IN_STACK).await?;
    let (recorded, addresses) = tokio::try_join!(read(&call, &row), addresses_of(&call, &row))?;
    Ok(Before::Enrich(
        json!({ "recorded": recorded, "addresses": addresses }),
    ))
}

pub(crate) async fn locked<P>(
    call: &Call<P>,
    id: &str,
    engine_id: &str,
    in_stack: &str,
) -> Result<(container::Model, Server)> {
    let tx = call.tx()?;
    let server = stored(tx, id).await?.server_id;
    if !call.require::<dyn Servers>()?.lock(tx, &server).await? {
        return Err(KeelError::not_found(ERROR_SERVER));
    }
    let row = changeable(call, id, in_stack).await?;
    let server = server_of(call, &row).await?;
    reach::admit(call, &server)?;
    if row.engine_id.as_deref() != Some(engine_id) {
        return Err(changed(&row));
    }
    Ok((row, server))
}

async fn held<P>(call: &Call<P>, id: &str, recorded: Option<&Recorded>) -> Result<Held> {
    let recorded = recorded.ok_or_else(|| KeelError::new(ErrorCode::Internal))?;
    let (row, server) = locked(call, id, &recorded.engine_id, ERROR_IN_STACK).await?;
    Ok(Held {
        row,
        server,
        ports: recorded.ports.clone(),
    })
}

impl Held {
    fn place(&self, line: &str, may: fn(&Port, IpAddr) -> bool) -> Result<usize> {
        let site = self.server.site();
        let place = placed(&self.ports, line, &self.row, site)?;
        if may(&self.ports[place], site) {
            Ok(place)
        } else {
            Err(KeelError::conflict(ERROR_OFFER).param("name", self.row.name.as_str()))
        }
    }

    fn with(&self, place: usize, port: Port) -> Vec<Port> {
        let mut ports = self.ports.clone();
        ports[place] = port;
        ports
    }
}

pub async fn may_listen<P>(
    call: &Call<P>,
    server: &Server,
    container: &str,
    ports: &[HostPort],
) -> Result<()> {
    let tx = call.tx()?;
    let publications = call.require::<dyn Publications>()?;
    for port in ports {
        publications
            .may_take(tx, server, container, port, FIELD_PORTS)
            .await
            .map_err(without_field)?;
    }
    Ok(())
}

pub(crate) async fn may_wake<P>(
    call: &Call<P>,
    server: &Server,
    row: &container::Model,
) -> Result<()> {
    if holds_its_ports(row) {
        return Ok(());
    }
    may_listen(call, server, &row.name, &ports_there(row)?).await
}

fn is_at(port: &HostPort, address: IpAddr) -> bool {
    address_of(&port.address).is_some_and(|there| {
        there == address || (there.is_unspecified() && there.is_ipv4() == address.is_ipv4())
    })
}

fn is_among(present: &[HostPort], port: &Port, site: IpAddr) -> bool {
    let address = stands_on(port, site);
    present.iter().any(|one| {
        is_at(one, address)
            && one.server_port == port.server_port.get()
            && one.is_tcp() == is_tcp(port)
    })
}

pub(crate) fn may_move(row: &container::Model, site: IpAddr) -> Result<bool> {
    Ok(ports_there(row)?.iter().any(|port| !is_at(port, site)))
}

async fn may_remake<P>(
    call: &Call<P>,
    server: &Server,
    row: &container::Model,
    ports: &[Port],
) -> Result<()> {
    let site = server.site();
    let present = if holds_its_ports(row) {
        ports_there(row)?
    } else {
        Vec::new()
    };
    let new = ports.iter().filter(|port| !is_among(&present, port, site));
    let new: Vec<HostPort> = new.map(|port| HostPort::at(site, port)).collect();
    may_listen(call, server, &row.name, &new).await
}

pub(crate) async fn may_make_again<P>(
    call: &Call<P>,
    server: &Server,
    row: &container::Model,
    ports: &[Port],
) -> Result<()> {
    let site = server.site();
    let present = ports_there(row)?;
    let is_moving = ports.iter().any(|port| !is_among(&present, port, site));
    if is_moving && may_move(row, site)? {
        let wanted = ports.iter().map(|port| HostPort::at(site, port));
        let wanted: Vec<HostPort> = wanted.collect();
        call.require::<dyn Publications>()?
            .may_change(call.tx()?, &row.server_id, &row.name, &wanted)
            .await?;
    }
    may_remake(call, server, row, ports).await
}

async fn altered<P>(
    call: &Call<P>,
    function: &'static str,
    held: Held,
    ports: Vec<Port>,
    touched: Option<Port>,
    field: Option<&str>,
) -> Result<Accepted> {
    let Held {
        row,
        server,
        ports: former,
    } = held;
    let site = server.site();
    let tx = call.tx()?;
    let publications = call.require::<dyn Publications>()?;
    if let Some(port) = &touched {
        let number = port.server_port.get();
        let place = place_of(port, site);
        let on_field = |error: KeelError| match field {
            Some(field) => error.field(field),
            None => error,
        };
        if ports
            .iter()
            .filter(|one| place_of(one, site) == place)
            .count()
            > 1
        {
            let error = KeelError::conflict(ERROR_REPEATED).param("port", number.to_string());
            return Err(on_field(error));
        }
        if is_closed(number) {
            return Err(on_field(KeelError::validation(PORT_CLOSED)));
        }
        let is_new = former.iter().all(|one| place_of(one, site) != place);
        if is_new || !holds_its_ports(&row) {
            let name = field.unwrap_or(SERVER_PORT);
            let port = HostPort::at(site, port);
            publications
                .may_take(tx, &server, &row.name, &port, name)
                .await
                .map_err(|error| match field {
                    Some(_) => error,
                    None => without_field(error),
                })?;
        }
    }
    let wanted = ports.iter().map(|port| HostPort::at(site, port));
    let wanted: Vec<HostPort> = wanted.collect();
    publications
        .may_change(tx, &row.server_id, &row.name, &wanted)
        .await?;
    may_remake(call, &server, &row, &ports).await?;
    let mut args = operation::asked_for(&row);
    args["ports"] = serde_json::to_value(&ports)?;
    args["files"] = Value::Null;
    operation::start(
        call,
        Order {
            server,
            function,
            objects: of_container(&row),
            name: row.name,
            op: ops::CHANGE,
            args,
        },
    )
    .await
}

#[async_trait]
impl ListSource for Ports {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Listed>> {
        let row = scoped(call).await?;
        Ok(one_page(call.params(), listed(call, &row).await?))
    }
}

pub(crate) async fn scoped(call: &Call<ListQuery>) -> Result<container::Model> {
    let query = call.params();
    if let Some(filter) = query.filters.first() {
        return Err(KeelError::validation("keel.error.list.not_filterable")
            .field("filters[0].key")
            .param("field", filter.key.as_str()));
    }
    let id = query.scope.get(SCOPE_CONTAINER).and_then(Value::as_str);
    stored(call.db(), id.unwrap_or_default()).await
}

pub(crate) fn one_page<T>(query: &ListQuery, rows: Vec<T>) -> Page<T> {
    let total = rows.len() as u64;
    let size = query.page_size as usize;
    let start = (query.page as usize - 1).saturating_mul(size);
    Page::new(rows.into_iter().skip(start).take(size).collect(), total)
}

async fn listed<P>(call: &Call<P>, row: &container::Model) -> Result<Vec<Listed>> {
    if row.kind != OWN || row.engine_id.is_none() {
        let seen = recorded_ports(row).into_iter().map(|port| HostPort {
            address: port.address,
            server_port: port.server_port,
            container_port: port.container_port,
        });
        return Ok(seen.map(|port| bare(row, port)).collect());
    }
    let ports = read(call, row).await?.ports;
    let server = server_of(call, row).await?;
    let site = server.site();
    let may = takes_actions(&server.state)
        && is_changeable(row, &offers::container(row))
        && !Busy::now(call).await?.holds_container(row);
    let publications = call.require::<dyn Publications>()?;
    let mut listed = Vec::with_capacity(ports.len());
    for (place, port) in ports.iter().enumerate() {
        let shown = bare(row, HostPort::at(site, port));
        if !may {
            listed.push(shown);
            continue;
        }
        let rest = ports.iter().enumerate();
        let rest = rest.filter(|(other, _)| *other != place);
        let rest: Vec<HostPort> = rest.map(|(_, port)| HostPort::at(site, port)).collect();
        let change = publications.may_change(call.db(), &row.server_id, &row.name, &rest);
        let may_leave = match change.await {
            Ok(_) => true,
            Err(error) if error.code() == ErrorCode::Conflict => false,
            Err(error) => return Err(error),
        };
        listed.push(Listed {
            can_change: is_tcp(port),
            can_remove: may_leave,
            can_open: may_leave && is_tcp(port) && !is_open(port, site),
            can_close: is_tcp(port) && is_open(port, site),
            ..shown
        });
    }
    Ok(listed)
}

fn bare(row: &container::Model, port: HostPort) -> Listed {
    let line = line_of(&port);
    Listed {
        id: format!("{}/{line}", row.id),
        container: row.id.clone(),
        address: address_of(&port.address).map_or(port.address, |address| address.to_string()),
        server_port: port.server_port,
        port: port.container_port,
        can_change: false,
        can_remove: false,
        can_open: false,
        can_close: false,
    }
}

pub(crate) fn all() -> Vec<FunctionDef> {
    vec![
        list(),
        get(),
        add(),
        edit(),
        open(),
        close(),
        remove(),
        addresses(),
    ]
}

fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .ui(List::new("containers.container.port.list.title")
            .scope([SCOPE_CONTAINER])
            .column(Column::new(FIELD_PORT, ColumnType::Text).primary())
            .column(Column::new(SERVER_PORT, ColumnType::Text))
            .column(Column::new(FIELD_ADDRESS, ColumnType::Text))
            .action(
                Action::new("add", ActionRole::Button)
                    .screen(ADD)
                    .params([(FIELD_ID, "$screen.params.container")])
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([(FIELD_ID, "$id")])
                    .icon("pencil")
                    .hidden_if("!canChange"),
            )
            .action(
                Action::new("open", ActionRole::Button)
                    .screen(OPEN)
                    .params([(FIELD_ID, "$id")])
                    .icon("globe")
                    .hidden_if("!canOpen"),
            )
            .action(on_row("close", CLOSE, "lock", "!canClose").confirm())
            .action(
                on_row("remove", REMOVE, "trash-2", "!canRemove")
                    .confirm_with(removing(FIELD_PORT, false)),
            )
            .row_actions(["edit", "open", "close", "remove"])
            .invalidate_on(["containers.container.*", "containers.publication.*"]))
        .source(Ports)
}

fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let id = &call.params().id;
            let (container, line) = parted(id)?;
            let row = stored(call.db(), container).await?;
            let ports = read(&call, &row).await?.ports;
            let site = server_of(&call, &row).await?.site();
            let port = &ports[placed(&ports, line, &row, site)?];
            Ok(Shown {
                id: id.clone(),
                port: port.container_port.get(),
                server_port: port.server_port.get(),
                address: is_open(port, site).then(|| stands_on(port, site).to_string()),
            })
        })
}

fn add() -> FunctionDef {
    function::<NewPort, Accepted>(ADD)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .ui(Form::new(TITLE_ADD)
            .page(PAGE, [FIELD_PORT, SERVER_PORT])
            .note(NOTE_REMADE))
        .audit_result()
        .handler(|call: Call<NewPort>| async move {
            let asked = call.params();
            let wanted = port_without_address(asked.port, asked.server_port)?;
            let held = held(&call, &asked.id, asked.recorded.as_ref()).await?;
            let port = Port {
                address: address_on(&held.server, None),
                ..wanted
            };
            let mut ports = held.ports.clone();
            ports.push(port.clone());
            altered(&call, ADD, held, ports, Some(port), Some(SERVER_PORT)).await
        })
}

fn edit() -> FunctionDef {
    function::<OtherPort, Accepted>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .ui(Form::new(TITLE_EDIT)
            .read(GET)
            .page(PAGE, [FIELD_PORT, SERVER_PORT])
            .note(NOTE_REMADE))
        .audit_result()
        .handler(|call: Call<OtherPort>| async move {
            let asked = call.params();
            let (container, line) = parted(&asked.id)?;
            let wanted = port_without_address(asked.port, Some(asked.server_port))?;
            let held = held(&call, container, asked.recorded.as_ref()).await?;
            let place = held.place(line, |port, _| is_tcp(port))?;
            let site = held.server.site();
            let former = &held.ports[place];
            let port = Port {
                address: address_on(&held.server, Some(former)),
                ..wanted
            };
            let is_there = place_of(&port, site) == place_of(former, site);
            if is_there && port.container_port == former.container_port {
                return Err(KeelError::conflict(ERROR_SAME).field(SERVER_PORT));
            }
            let ports = held.with(place, port.clone());
            altered(&call, EDIT, held, ports, Some(port), Some(SERVER_PORT)).await
        })
}

fn open() -> FunctionDef {
    function::<Opening, Accepted>(OPEN)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .ui(Form::new(TITLE_OPEN)
            .read(GET)
            .submit("containers.container.port.open.submit")
            .page(PAGE, [FIELD_ADDRESS])
            .note(NOTE_OPEN)
            .note_tone(NoteTone::Warning))
        .audit_result()
        .handler(|call: Call<Opening>| async move {
            let asked = call.params();
            let (container, line) = parted(&asked.id)?;
            let addresses = asked.addresses.as_deref();
            let addresses = addresses.ok_or_else(|| KeelError::new(ErrorCode::Internal))?;
            let address = one_of(&asked.address, addresses)?;
            let held = held(&call, container, asked.recorded.as_ref()).await?;
            let place = held.place(line, |port, site| is_tcp(port) && !is_open(port, site))?;
            let port = Port {
                address: Some(address),
                ..held.ports[place].clone()
            };
            let ports = held.with(place, port.clone());
            altered(&call, OPEN, held, ports, Some(port), Some(FIELD_ADDRESS)).await
        })
}

fn close() -> FunctionDef {
    function::<Chosen, Accepted>(CLOSE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .audit_result()
        .handler(|call: Call<Chosen>| async move {
            let asked = call.params();
            let (container, line) = parted(&asked.id)?;
            let held = held(&call, container, asked.recorded.as_ref()).await?;
            let place = held.place(line, |port, site| is_tcp(port) && is_open(port, site))?;
            let port = Port {
                address: address_on(&held.server, None),
                ..held.ports[place].clone()
            };
            let ports = held.with(place, port.clone());
            altered(&call, CLOSE, held, ports, Some(port), None).await
        })
}

fn remove() -> FunctionDef {
    function::<Chosen, Accepted>(REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key(FIELD_ID)
        .unowned()
        .audit_result()
        .handler(|call: Call<Chosen>| async move {
            let asked = call.params();
            let (container, line) = parted(&asked.id)?;
            let held = held(&call, container, asked.recorded.as_ref()).await?;
            let place = held.place(line, |_, _| true)?;
            let mut ports = held.ports.clone();
            ports.remove(place);
            altered(&call, REMOVE, held, ports, None, None).await
        })
}

fn addresses() -> FunctionDef {
    function::<OptionsQuery, Choices>(ADDRESSES)
        .kind(Kind::Options)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut data = Vec::new();
            if let Some(id) = query.scope.get(FIELD_ID).and_then(Value::as_str) {
                let (container, line) = parted(id)?;
                let number = number_of(line);
                let row = stored(call.db(), container).await?;
                let found = addresses_of(&call, &row).await?;
                data = found
                    .iter()
                    .map(|address| Choice::new(address.to_string(), label_of(*address, number)))
                    .filter(|choice| choice.label.contains(query.search.trim()))
                    .collect();
            }
            Ok(Choices {
                data,
                more: false,
                total: None,
            })
        })
}

#[cfg(test)]
mod tests {
    use keel_containers_servers::api::STATE_CONNECTED;

    use super::*;

    #[test]
    fn a_line_names_the_address_the_number_and_the_protocol_of_a_port() {
        let port = |address: &str, container_port: &str| HostPort {
            address: address.to_owned(),
            server_port: 8080,
            container_port: container_port.to_owned(),
        };
        for (port, expected) in [
            (port("127.0.0.1", "80/tcp"), "127.0.0.1:8080/tcp"),
            (port("2001:db8::1", "53/udp"), "[2001:db8::1]:8080/udp"),
            (port("", "80/tcp"), "0.0.0.0:8080/tcp"),
        ] {
            assert_eq!(line_of(&port), expected);
        }
    }

    #[test]
    fn a_port_without_an_address_stands_where_the_server_keeps_its_websites_and_is_not_open() {
        let site: IpAddr = "10.20.0.5".parse().expect("an address");
        let port = |address: Option<&str>| Port {
            address: address.map(|address| address.parse().expect("an address")),
            server_port: NonZeroU16::new(8080).expect("a port"),
            container_port: NonZeroU16::new(80).expect("a port"),
            protocol: Protocol::Tcp,
        };
        let bare = port(None);
        assert_eq!(line_of(&HostPort::at(site, &bare)), "10.20.0.5:8080/tcp");
        for (address, opens) in [
            (None, false),
            (Some("10.20.0.5"), false),
            (Some("127.0.0.1"), false),
            (Some("192.0.2.1"), true),
            (Some("10.20.0.6"), true),
        ] {
            assert_eq!(is_open(&port(address), site), opens, "{address:?}");
        }
    }

    #[test]
    fn a_container_made_again_has_already_what_stands_at_the_same_address_number_and_protocol() {
        let site: IpAddr = "10.20.0.5".parse().expect("an address");
        let bare = Port {
            address: None,
            server_port: NonZeroU16::new(8080).expect("a port"),
            container_port: NonZeroU16::new(80).expect("a port"),
            protocol: Protocol::Tcp,
        };
        for (address, server_port, container_port, expected) in [
            ("10.20.0.5", 8080, "80/tcp", true),
            ("10.20.0.5", 8080, "81/tcp", true),
            ("0.0.0.0", 8080, "80/tcp", true),
            ("", 8080, "80/tcp", true),
            ("::", 8080, "80/tcp", false),
            ("10.20.0.6", 8080, "80/tcp", false),
            ("10.20.0.5", 8081, "80/tcp", false),
            ("10.20.0.5", 8080, "80/udp", false),
        ] {
            let present = [HostPort {
                address: address.to_owned(),
                server_port,
                container_port: container_port.to_owned(),
            }];
            assert_eq!(is_among(&present, &bare, site), expected, "{present:?}");
        }
    }

    #[test]
    fn a_port_without_an_address_gets_one_from_the_panel_only_on_its_own_server() {
        let at = |address: &str| address.parse::<IpAddr>().expect("an address");
        let port = |address: Option<IpAddr>| Port {
            address,
            server_port: NonZeroU16::new(8080).expect("a port"),
            container_port: NonZeroU16::new(80).expect("a port"),
            protocol: Protocol::Tcp,
        };
        let open = Some(at("192.0.2.1"));
        let site = Some(at("10.20.0.5"));
        let loopback = Some(at("127.0.0.1"));
        for (node, new_or_closed, without, explicit) in [
            (None, loopback, site, open),
            (Some("node-1".to_owned()), None, None, open),
        ] {
            let server = Server {
                id: "one".to_owned(),
                name: "one".to_owned(),
                local: node.is_none(),
                node,
                engine: None,
                state: STATE_CONNECTED.to_owned(),
                site_told: site,
                site_address: None,
                panel_known: true,
            };
            assert_eq!(address_on(&server, None), new_or_closed);
            assert_eq!(address_on(&server, Some(&port(None))), without);
            assert_eq!(address_on(&server, Some(&port(open))), explicit);
        }
    }

    #[test]
    fn a_port_is_opened_only_on_an_address_the_server_told_of() {
        let told: Vec<IpAddr> = ["192.0.2.1", "2001:db8::1", "0.0.0.0", "::", "127.0.0.1"]
            .iter()
            .map(|address| address.parse().expect("an address"))
            .collect();
        for good in ["192.0.2.1", " 2001:db8::1 "] {
            assert!(one_of(good, &told).is_ok(), "{good}");
        }
        for bad in [
            "",
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "192.0.2.2",
            "::ffff:192.0.2.1",
            "host",
        ] {
            let error = one_of(bad, &told).expect_err(bad);
            assert_eq!(error.key(), ERROR_ADDRESS, "{bad}");
        }
    }
}
