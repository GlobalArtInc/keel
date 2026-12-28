use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_containers_agent::FILES_PER_OWNER;
use keel_containers_rules::names::{
    AdoptedName, ContainerPath, FileName, ImageRef, Name, TEXT_LIMIT, Text, VariableName,
};
use keel_containers_rules::policy::RESERVED_NETWORKS;
use keel_containers_rules::ports::{Port, Protocol, is_closed};
use keel_containers_rules::spec::{
    FileMount, Image, Network, Restart, Spec, Variable, VolumeMount,
};
use keel_containers_servers::api::{Server, Servers};

use crate::actions::{
    ERROR_NETWORK_ID, ERROR_NETWORK_NAME, ERROR_REFERENCE, ERROR_SERVER, ERROR_VOLUME_NAME, MANAGE,
    NAME_MAX, REFERENCE_MAX, SERVER_MAX, SERVERS, chosen, whole,
};
use crate::api::{HostPort, Publications};
use crate::busy::{Busy, IN_PROGRESS, of_network, of_new, of_volume};
use crate::entity::{container, network, operation as orders, volume};
use crate::files::{ERROR_NAME as ERROR_FILE_NAME, ERROR_TOTAL, is_small, sealable, too_large};
use crate::network::OPTIONS as NETWORKS;
use crate::operation::{self, Accepted, Order, State};
use crate::ops;

pub(crate) const CREATE: &str = "containers.container.create";
const ERROR_NAME: &str = "containers.container.error.name";
const ERROR_TAKEN: &str = "containers.container.error.taken";
const ERROR_VARIABLE: &str = "containers.container.error.variable";
const ERROR_VALUE: &str = "containers.container.error.value";
const ERROR_REPEATED: &str = "containers.container.error.repeated";
pub(crate) const ERROR_TARGET: &str = "containers.container.error.target";
const ERROR_PORT_INSIDE: &str = "containers.container.error.port_inside";
const ERROR_NETWORK_FOREIGN: &str = "containers.container.error.network_foreign";
const ERROR_NAME_RESERVED: &str = "containers.container.error.name_reserved";
const ERROR_TOO_MANY: &str = "containers.container.error.too_many";
const NAME_TAKEN: &str = "containers.refusal.name_taken";
pub(crate) const PORT_CLOSED: &str = "containers.refusal.port_closed";
pub(crate) const TARGET_TWICE: &str = "containers.refusal.target_twice";
const SECRETS: &str = "secrets";
const FILES: &str = "files";
pub(crate) const SERVER_PORT: &str = "serverPort";
pub(crate) const SERVER_PORT_MIN: u16 = 1024;
pub(crate) const PORT_MAX: u16 = 65_535;
const NUMBER_MAX: usize = 256;
pub(crate) const PATH_MAX: usize = 1024;
const VARIABLE_MAX: usize = 128;
const ABOVE_CLOSED: u16 = 8000;
const MIB: u64 = 1 << 20;
const MEMORY_MIN: u64 = 6;
const MEMORY_MAX: u64 = 1 << 24;
const CPU_MIN: f64 = 0.01;
const CPU_MAX: f64 = 1024.0;
const MILLIS: f64 = 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "kebab-case")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersRestartWhen",
    rename_all = "kebab-case"
)]
enum RestartWhen {
    #[default]
    Always,
    OnFailure,
    No,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersNewVariable")]
struct NewVariable {
    #[schemars(length(min = 1, max = VARIABLE_MAX))]
    name: String,
    #[serde(default)]
    #[schemars(length(max = TEXT_LIMIT), extend("x-keel" = json!({ "secret": true })))]
    value: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersNewSecret")]
struct NewSecret {
    #[schemars(length(min = 1, max = VARIABLE_MAX))]
    name: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" }), "maxLength" = TEXT_LIMIT))]
    value: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersNewMount",
    rename_all = "camelCase"
)]
struct NewMount {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[schemars(length(min = 1, max = PATH_MAX))]
    target: String,
    #[serde(default)]
    read_only: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersNewFile")]
struct NewFile {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[schemars(length(min = 1, max = PATH_MAX))]
    target: String,
    #[serde(default)]
    secret: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    content: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerCreate",
    rename_all = "camelCase"
)]
struct NewContainer {
    #[schemars(length(min = 1, max = REFERENCE_MAX), extend("x-ui" = json!({ "help": "containers.image.hint.reference" })))]
    image: String,
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "containers.container.hint.name" })))]
    name: String,
    #[serde(default)]
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-keel" = json!({ "options": NETWORKS }), "x-ui" = json!({ "help": "containers.container.hint.network" })))]
    network: Option<String>,
    #[serde(default)]
    #[schemars(range(min = 1, max = PORT_MAX), extend("x-ui" = drawn_inside()))]
    port: Option<u16>,
    #[serde(default)]
    #[schemars(range(min = SERVER_PORT_MIN, max = PORT_MAX), extend("x-ui" = drawn_on_server()))]
    server_port: Option<u16>,
    #[serde(default)]
    #[schemars(length(max = NUMBER_MAX), extend("x-ui" = json!({ "control": "list", "help": "containers.container.hint.variables" })))]
    variables: Vec<NewVariable>,
    #[serde(default)]
    #[schemars(length(max = NUMBER_MAX), extend("x-ui" = json!({ "control": "list", "help": "containers.container.hint.secrets" })))]
    secrets: Vec<NewSecret>,
    #[serde(default)]
    #[schemars(length(max = NUMBER_MAX), extend("x-ui" = json!({ "control": "list", "help": "containers.container.hint.volumes" })))]
    volumes: Vec<NewMount>,
    #[serde(default)]
    #[schemars(length(max = FILES_PER_OWNER), extend("x-ui" = json!({ "control": "list" })))]
    files: Vec<NewFile>,
    #[serde(default)]
    #[schemars(range(min = MEMORY_MIN, max = MEMORY_MAX), extend("x-ui" = json!({ "help": "containers.container.hint.memory" })))]
    memory: Option<u64>,
    #[serde(default)]
    #[schemars(range(min = CPU_MIN, max = CPU_MAX), extend("x-ui" = json!({ "help": "containers.container.hint.cpu" })))]
    cpu: Option<f64>,
    #[serde(default)]
    restart: RestartWhen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = SERVER_MAX), extend("x-keel" = json!({ "options": SERVERS })))]
    server: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Fresh {
    pub(crate) op: String,
    pub(crate) name: Name,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Creation {
    pub(crate) pull: String,
    pub(crate) volumes: Vec<Fresh>,
    pub(crate) network: Option<Fresh>,
    pub(crate) spec: Spec,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Values {
    pub(crate) variables: Vec<Variable>,
    pub(crate) files: Vec<GivenFile>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct GivenFile {
    name: FileName,
    content: String,
    secret: bool,
}

pub(crate) fn create() -> FunctionDef {
    function::<NewContainer, Accepted>(CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(Form::new("containers.container.create.title")
            .submit("containers.container.create.submit")
            .page("container", ["image", "name"])
            .page("access", ["network", "port", SERVER_PORT])
            .page("settings", ["variables", "secrets"])
            .page(FILES, ["volumes", FILES])
            .page("limits", ["memory", "cpu", "restart"])
            .field(SERVER_PORT)
            .show_if("port"))
        .audit_result()
        .handler(|call: Call<NewContainer>| async move {
            let server = chosen(&call, call.params().server.as_deref()).await?;
            let mut spec = described(call.params(), &server)?;
            let values = Values {
                variables: values(call.params())?,
                files: attached(&call.params().files, &mut spec)?,
            };
            let too_long = KeelError::validation(ERROR_TOTAL).field(FILES);
            let values = sealable(&values, too_long)?;
            let tx = call.tx()?;
            if !call.require::<dyn Servers>()?.lock(tx, &server.id).await? {
                return Err(KeelError::not_found(ERROR_SERVER));
            }
            let busy = Busy::now(&call).await?;
            let object = of_new(spec.name.as_str());
            if busy.holds(&server.id, &object) || is_taken(tx, &server.id, &spec.name).await? {
                return Err(KeelError::conflict(ERROR_TAKEN)
                    .field("name")
                    .param("name", spec.name.as_str()));
            }
            let publications = call.require::<dyn Publications>()?;
            for port in &spec.ports {
                let port = HostPort::at(server.site(), port);
                publications
                    .may_take(tx, &server, spec.name.as_str(), &port, SERVER_PORT)
                    .await?;
            }
            let volumes = missing(tx, &server.id, &busy, &spec.volumes).await?;
            let chosen = call.params().network.as_deref();
            let (joined, network) = joined(tx, &server.id, &busy, chosen, &spec.name).await?;
            spec.networks = vec![Network::joined_by(&spec.name, joined)];
            let sealed = call.require::<dyn SecretCipher>()?.seal(&values)?;
            let creation = Creation {
                pull: Id::generate().to_string(),
                volumes,
                network,
                spec,
            };
            operation::start_with(
                &call,
                Order {
                    server,
                    function: CREATE,
                    objects: vec![object],
                    name: creation.spec.name.to_string(),
                    op: ops::CREATE,
                    args: serde_json::to_value(&creation)?,
                },
                Some(sealed),
            )
            .await
        })
}

async fn is_taken(tx: &Db, server: &str, name: &Name) -> Result<bool> {
    let row = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Name.eq(name.as_str()))
        .one(tx)
        .await?;
    if row.is_some() {
        return Ok(true);
    }
    let polled = network::Entity::find()
        .filter(network::Column::ServerId.eq(server))
        .order_by_desc(network::Column::SeenAt)
        .one(tx)
        .await?;
    let Some(polled) = polled else {
        return Ok(false);
    };
    let ended = [State::Done, State::Failed, State::Lost].map(State::as_str);
    let unseen = orders::Entity::find()
        .filter(orders::Column::ServerId.eq(server))
        .filter(orders::Column::Function.eq(CREATE))
        .filter(orders::Column::Name.eq(name.as_str()))
        .filter(orders::Column::State.is_in(ended))
        .filter(orders::Column::UpdatedAt.gt(polled.seen_at))
        .one(tx)
        .await?;
    Ok(unseen.is_some())
}

async fn missing(tx: &Db, server: &str, busy: &Busy, wanted: &[VolumeMount]) -> Result<Vec<Fresh>> {
    let known: BTreeSet<String> = volume::Entity::find()
        .filter(volume::Column::ServerId.eq(server))
        .filter(volume::Column::Name.is_in(wanted.iter().map(|one| one.name.as_str())))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| row.name)
        .collect();
    let mut fresh = BTreeMap::new();
    for (place, mount) in wanted.iter().enumerate() {
        let name = mount.name.as_str();
        let field = format!("volumes[{place}].name");
        if busy.holds(server, &of_volume(name)) {
            return Err(KeelError::conflict(IN_PROGRESS).field(field));
        }
        if !known.contains(name) {
            let name = Name::new(name)
                .map_err(|_| KeelError::validation(ERROR_VOLUME_NAME).field(field))?;
            fresh.insert(name, Id::generate().to_string());
        }
    }
    Ok(fresh
        .into_iter()
        .map(|(name, op)| Fresh { op, name })
        .collect())
}

async fn joined(
    tx: &Db,
    server: &str,
    busy: &Busy,
    chosen: Option<&str>,
    container: &Name,
) -> Result<(Name, Option<Fresh>)> {
    let on_field = |error: KeelError| error.field("network");
    let name = match chosen {
        None if RESERVED_NETWORKS.contains(&container.as_str()) => {
            return Err(KeelError::validation(ERROR_NAME_RESERVED)
                .field("name")
                .param("name", container.as_str()));
        }
        None => container.clone(),
        Some(id) => {
            let row = network::Entity::find_by_id(id)
                .filter(network::Column::ServerId.eq(server))
                .filter(network::Column::Own.eq(true))
                .one(tx)
                .await?
                .ok_or_else(|| on_field(KeelError::validation(ERROR_NETWORK_ID)))?;
            Name::new(&row.name).map_err(|_| on_field(KeelError::validation(ERROR_NETWORK_NAME)))?
        }
    };
    if busy.holds(server, &of_network(name.as_str())) {
        return Err(on_field(KeelError::conflict(IN_PROGRESS)));
    }
    let known = network::Entity::find()
        .filter(network::Column::ServerId.eq(server))
        .filter(network::Column::Name.eq(name.as_str()))
        .all(tx)
        .await?;
    if known.iter().any(|row| !row.own) {
        let error = KeelError::conflict(ERROR_NETWORK_FOREIGN);
        return Err(on_field(error).param("name", name.as_str()));
    }
    if is_service_in(tx, server, &known, container).await? {
        return Err(KeelError::conflict(NAME_TAKEN)
            .field("name")
            .param("name", container.as_str())
            .param("network", name.as_str()));
    }
    let fresh = known.is_empty().then(|| Fresh {
        op: Id::generate().to_string(),
        name: name.clone(),
    });
    Ok((name, fresh))
}

async fn is_service_in(
    tx: &Db,
    server: &str,
    networks: &[network::Model],
    name: &Name,
) -> Result<bool> {
    let members = networks.iter().flat_map(|row| &row.used_by.0);
    let row = container::Entity::find()
        .filter(container::Column::ServerId.eq(server))
        .filter(container::Column::Service.eq(name.as_str()))
        .filter(container::Column::Number.is_not_null())
        .filter(container::Column::Name.is_in(members.map(String::as_str)))
        .one(tx)
        .await?;
    Ok(row.is_some())
}

fn described(asked: &NewContainer, server: &Server) -> Result<Spec> {
    let reference = ImageRef::new(whole(&asked.image))
        .map_err(|_| KeelError::validation(ERROR_REFERENCE).field("image"))?;
    let name = Name::new(asked.name.trim())
        .map_err(|_| KeelError::validation(ERROR_NAME).field("name"))?;
    Ok(Spec {
        name,
        image: Image {
            reference,
            digest: None,
        },
        entrypoint: Vec::new(),
        command: Vec::new(),
        variables: Vec::new(),
        secrets: Vec::new(),
        files: Vec::new(),
        volumes: mounts(&asked.volumes)?,
        folders: Vec::new(),
        tmpfs: Vec::new(),
        ports: ports(asked, server)?,
        networks: Vec::new(),
        memory: asked.memory.map(|memory| memory.saturating_mul(MIB)),
        cpu_millis: asked.cpu.map(|cpu| (cpu * MILLIS).round() as u32),
        processes: None,
        user: None,
        working_dir: None,
        hostname: None,
        health: None,
        init: false,
        read_only: false,
        stop_grace_period: None,
        restart: match asked.restart {
            RestartWhen::Always => Restart::Always,
            RestartWhen::OnFailure => Restart::OnFailure,
            RestartWhen::No => Restart::No,
        },
        capabilities: Vec::new(),
        cap_drop: Vec::new(),
        shm_size: None,
        ulimits: Vec::new(),
        labels: Vec::new(),
    })
}

fn ports(asked: &NewContainer, server: &Server) -> Result<Vec<Port>> {
    match (asked.port, asked.server_port) {
        (Some(inside), number) => Ok(vec![Port {
            address: closed_at(server),
            ..port_without_address(inside, number)?
        }]),
        (None, Some(_)) => Err(no_port()),
        (None, None) => Ok(Vec::new()),
    }
}

pub(crate) fn closed_at(server: &Server) -> Option<IpAddr> {
    server.local.then_some(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

pub(crate) fn port_without_address(inside: u16, server: Option<u16>) -> Result<Port> {
    let server = server.unwrap_or_else(|| usual_port(inside));
    if is_closed(server) {
        return Err(KeelError::validation(PORT_CLOSED).field(SERVER_PORT));
    }
    Ok(Port {
        address: None,
        server_port: NonZeroU16::new(server).ok_or_else(no_port)?,
        container_port: NonZeroU16::new(inside).ok_or_else(no_port)?,
        protocol: Protocol::Tcp,
    })
}

pub(crate) fn drawn_inside() -> Value {
    json!({ "unlimited": false, "help": "containers.container.hint.port" })
}

pub(crate) fn drawn_on_server() -> Value {
    json!({ "unlimited": false, "help": "containers.container.hint.server_port" })
}

fn no_port() -> KeelError {
    KeelError::validation(ERROR_PORT_INSIDE).field("port")
}

fn usual_port(inside: u16) -> u16 {
    if is_closed(inside) {
        inside + ABOVE_CLOSED
    } else {
        inside
    }
}

fn mounts(asked: &[NewMount]) -> Result<Vec<VolumeMount>> {
    let mut targets = BTreeSet::new();
    let mut mounts = Vec::new();
    for (place, one) in asked.iter().enumerate() {
        let field = |part: &str| format!("volumes[{place}].{part}");
        let name = AdoptedName::new(one.name.trim())
            .map_err(|_| KeelError::validation(ERROR_VOLUME_NAME).field(field("name")))?;
        let target = ContainerPath::new(one.target.trim())
            .map_err(|_| KeelError::validation(ERROR_TARGET).field(field("target")))?;
        if !targets.insert(target.clone()) {
            return Err(KeelError::validation(TARGET_TWICE)
                .field(field("target"))
                .param("target", target.as_str()));
        }
        mounts.push(VolumeMount {
            name,
            target,
            read_only: one.read_only,
        });
    }
    Ok(mounts)
}

fn attached(asked: &[NewFile], spec: &mut Spec) -> Result<Vec<GivenFile>> {
    let mut names = BTreeSet::new();
    let mut targets: BTreeSet<ContainerPath> =
        spec.volumes.iter().map(|one| one.target.clone()).collect();
    let mut given = Vec::new();
    for (place, one) in asked.iter().enumerate() {
        let field = |part: &str| format!("{FILES}[{place}].{part}");
        let name = FileName::new(one.name.trim())
            .map_err(|_| KeelError::validation(ERROR_FILE_NAME).field(field("name")))?;
        let target = ContainerPath::new(one.target.trim())
            .map_err(|_| KeelError::validation(ERROR_TARGET).field(field("target")))?;
        if !is_small(&one.content) {
            return Err(too_large(field("content")));
        }
        if !names.insert(name.clone()) {
            return Err(KeelError::validation(ERROR_REPEATED)
                .field(field("name"))
                .param("name", name.as_str()));
        }
        if !targets.insert(target.clone()) {
            return Err(KeelError::validation(TARGET_TWICE)
                .field(field("target"))
                .param("target", target.as_str()));
        }
        let mount = FileMount {
            name: name.clone(),
            target,
        };
        if one.secret {
            spec.secrets.push(mount);
        } else {
            spec.files.push(mount);
        }
        given.push(GivenFile {
            name,
            content: one.content.clone(),
            secret: one.secret,
        });
    }
    Ok(given)
}

fn values(asked: &NewContainer) -> Result<Vec<Variable>> {
    if asked.variables.len() + asked.secrets.len() > NUMBER_MAX {
        return Err(KeelError::validation(ERROR_TOO_MANY)
            .field(SECRETS)
            .param("most", NUMBER_MAX));
    }
    let open = asked.variables.iter().enumerate();
    let open = open.map(|(place, one)| ("variables", place, &one.name, one.value.as_str()));
    let hidden = asked.secrets.iter().enumerate();
    let hidden = hidden.map(|(place, one)| (SECRETS, place, &one.name, one.value.expose()));
    let mut names = BTreeSet::new();
    let mut values = Vec::new();
    for (list, place, name, value) in open.chain(hidden) {
        let field = |part: &str| format!("{list}[{place}].{part}");
        let name = VariableName::new(name.trim())
            .map_err(|_| KeelError::validation(ERROR_VARIABLE).field(field("name")))?;
        let value = Text::new(value)
            .map_err(|_| KeelError::validation(ERROR_VALUE).field(field("value")))?;
        if !names.insert(name.clone()) {
            return Err(KeelError::validation(ERROR_REPEATED)
                .field(field("name"))
                .param("name", name.as_str()));
        }
        values.push(Variable {
            name,
            value,
            secret: list == SECRETS,
        });
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use keel_containers_servers::api::STATE_CONNECTED;

    use super::*;

    #[test]
    fn a_closed_port_gets_a_number_eight_thousand_above_it() {
        for (inside, expected) in [(80, 8080), (443, 8443), (1024, 1024), (5432, 13_432)] {
            assert_eq!(usual_port(inside), expected);
        }
    }

    #[test]
    fn a_new_port_is_on_loopback_of_the_panel_and_left_to_the_agent_of_another_server() {
        let asked = json!({ "image": "nginx", "name": "shop", "port": 80 });
        let asked: NewContainer = serde_json::from_value(asked).expect("a container");
        for (node, address) in [
            (None, Some(IpAddr::V4(Ipv4Addr::LOCALHOST))),
            (Some("node-1".to_owned()), None),
        ] {
            let server = Server {
                id: "one".to_owned(),
                name: "one".to_owned(),
                local: node.is_none(),
                node,
                engine: None,
                state: STATE_CONNECTED.to_owned(),
                site_told: None,
                site_address: None,
                panel_known: false,
            };
            let spec = described(&asked, &server).expect("a description");
            let ports: Vec<_> = spec.ports.iter().map(|port| port.address).collect();
            assert_eq!(ports, [address]);
        }
    }
}
