use std::collections::HashMap;
use std::net::IpAddr;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel_containers_rules::spec::{RecordedSpec, Restart};
use keel_containers_servers::api::{Fault, Server, Servers};
use keel_host::api::{HostExecutor, Origin};

use crate::busy::{Busy, of_container};
use crate::container::{self as listed, READ};
use crate::entity::{container, volume};
use crate::offers::{self, Offers};
use crate::poll::PRODUCT;
use crate::read;
use crate::text::say;
use crate::wire::{ContainerDetail, Mount, Port};

pub(crate) const GET: &str = "containers.container.get";
const AGENT_GET: &str = "containers.get";
pub(crate) const NO_ANSWER: &str = "containers.server.error.no_answer";
const LOCAL_NAME: &str = "containers.server.local_name";
const OWN: &str = "own";
const BIND: &str = "bind";
const VOLUME: &str = "volume";
const FOLDER: &str = "folder";
const RUNNING: &str = "running";
const INTERNET: &str = "internet";
const PANEL: &str = "panel";
const SERVER: &str = "server";
const DIGEST_SHOWN: usize = 19;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerPick")]
struct Pick {
    id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerPage",
    rename_all = "camelCase"
)]
struct Shown {
    id: String,
    name: String,
    status: String,
    kind: String,
    server: String,
    project: Option<String>,
    note: Option<String>,
    is_stale: bool,
    seen_at: Option<DateTime<Utc>>,
    reason: Option<String>,
    can_start: bool,
    can_stop: bool,
    can_restart: bool,
    can_remove: bool,
    can_update: bool,
    can_revert: bool,
    image: ImageView,
    cpu: Option<f64>,
    cpu_limit: Option<f64>,
    memory_used: Option<i64>,
    memory_limit: Option<i64>,
    restarts_after_failure: Option<bool>,
    starts_with_server: Option<bool>,
    ports: Vec<PortView>,
    health: Option<HealthView>,
    volumes: Vec<VolumeView>,
    variables: Vec<VariableView>,
    secrets: Vec<SecretView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerImage",
    rename_all = "camelCase"
)]
struct ImageView {
    name: String,
    tag: Option<String>,
    digest: Option<String>,
    update_tag: Option<String>,
    previous: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerPort",
    rename_all = "camelCase"
)]
struct PortView {
    address: String,
    server_port: u16,
    container_port: String,
    reach: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerHealth",
    rename_all = "camelCase"
)]
struct HealthView {
    result: Option<String>,
    command: Option<String>,
    interval_seconds: Option<u32>,
    retries: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersContainerVolume",
    rename_all = "camelCase"
)]
struct VolumeView {
    kind: &'static str,
    name: String,
    path: String,
    read_only: bool,
    size: Option<i64>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerVariable")]
struct VariableView {
    name: String,
    value: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerSecret")]
struct SecretView {
    name: String,
    path: Option<String>,
}

pub(crate) async fn found(db: &Db, id: &str) -> Result<container::Model> {
    container::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

pub(crate) async fn server_of<P>(call: &Call<P>, row: &container::Model) -> Result<Server> {
    call.require::<dyn Servers>()?
        .get(call.db(), &row.server_id)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = found(call.db(), &call.params().id).await?;
            let server = server_of(&call, &row).await?;
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            let may = if Busy::now(&call)
                .await?
                .holds(&row.server_id, &of_container(&row))
            {
                Offers::default()
            } else {
                offers::container(&row)
            };
            let mut shown = Shown::stored(&row, &server, may, texts.as_ref(), lang);
            let Some(engine_id) = row.engine_id.as_deref() else {
                return Ok(shown);
            };
            if !server.local {
                shown.silent(say(texts.as_ref(), lang, NO_ANSWER, json!({})));
                return Ok(shown);
            }
            let executor = call.require::<dyn HostExecutor>()?;
            let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            match read::ask::<ContainerDetail>(&host, AGENT_GET, json!({ "id": engine_id })).await {
                Ok(detail) => {
                    shown.told(&row, detail);
                    shown.sized(call.db(), &row.server_id).await?;
                }
                Err(error) => {
                    let Fault { key, params, .. } = read::fault(&error);
                    tracing::warn!(
                        container = row.name,
                        key,
                        "a container was not read for its page"
                    );
                    shown.silent(say(texts.as_ref(), lang, &key, Value::Object(params)));
                }
            }
            Ok(shown)
        })
}

impl Shown {
    fn stored(
        row: &container::Model,
        server: &Server,
        may: Offers,
        texts: &dyn Texts,
        lang: &str,
    ) -> Self {
        let server_name = if server.local {
            say(texts, lang, LOCAL_NAME, json!({}))
        } else {
            server.name.clone()
        };
        let (name, tag) = parts(&row.image);
        let ports: Vec<Port> = serde_json::from_value(row.ports.clone()).unwrap_or_else(|error| {
            tracing::warn!(container = row.name, %error, "the recorded ports are not read");
            Vec::new()
        });
        let is_own = row.kind == OWN;
        Self {
            id: row.id.clone(),
            name: row.name.clone(),
            status: row.status.clone(),
            kind: row.kind.clone(),
            server: server_name,
            project: row.project.clone(),
            note: listed::note(row, texts, lang),
            is_stale: false,
            seen_at: row.seen_at,
            reason: None,
            can_start: may.start,
            can_stop: may.stop,
            can_restart: may.restart,
            can_remove: may.remove,
            can_update: may.update,
            can_revert: may.revert,
            image: ImageView {
                name,
                tag,
                digest: row.digest.clone(),
                update_tag: row.update_tag.clone(),
                previous: None,
            },
            cpu: row.cpu.map(|percent| f64::from(percent) / 100.0),
            cpu_limit: None,
            memory_used: row.memory_used,
            memory_limit: None,
            restarts_after_failure: None,
            starts_with_server: None,
            ports: ports
                .into_iter()
                .map(|port| {
                    let reach = certain_reach(&port.address, is_own);
                    port_view(port, reach)
                })
                .collect(),
            health: row.health.clone().map(|result| HealthView {
                result: Some(result),
                command: None,
                interval_seconds: None,
                retries: None,
            }),
            volumes: Vec::new(),
            variables: Vec::new(),
            secrets: Vec::new(),
        }
    }

    fn silent(&mut self, reason: String) {
        self.is_stale = true;
        self.reason = Some(reason);
    }

    fn told(&mut self, row: &container::Model, detail: ContainerDetail) {
        let is_own = row.kind == OWN && detail.view.kind == OWN;
        let spec = detail.spec.filter(|_| is_own);
        let previous = detail.previous.filter(|_| is_own);
        self.image.previous = previous.and_then(|previous| before(&previous, &self.image));
        self.ports = detail
            .view
            .ports
            .into_iter()
            .map(|port| {
                let reach = reach(&port, spec.as_ref(), is_own);
                port_view(port, reach)
            })
            .collect();
        self.health = health(detail.view.health, spec.as_ref());
        self.volumes = detail.mounts.into_iter().filter_map(mounted).collect();
        let Some(spec) = spec else {
            return;
        };
        let is_wanted = detail
            .view
            .record
            .is_some_and(|record| record.want == RUNNING);
        let is_brought_back = spec.restart != Restart::No;
        self.restarts_after_failure = Some(is_brought_back);
        self.starts_with_server = Some(is_brought_back && is_wanted);
        self.cpu_limit = spec.cpu_millis.map(|millis| f64::from(millis) / 1000.0);
        self.memory_limit = spec.memory.and_then(|bytes| i64::try_from(bytes).ok());
        for variable in &spec.variables {
            let name = variable.name().as_str().to_owned();
            match variable.value().filter(|_| !variable.is_secret()) {
                Some(value) => self.variables.push(VariableView {
                    name,
                    value: value.as_str().to_owned(),
                }),
                None => self.secrets.push(SecretView { name, path: None }),
            }
        }
        self.secrets
            .extend(spec.secrets.iter().map(|secret| SecretView {
                name: secret.name.as_str().to_owned(),
                path: Some(secret.target.as_str().to_owned()),
            }));
    }

    async fn sized(&mut self, db: &Db, server: &str) -> Result<()> {
        let names: Vec<&str> = self
            .volumes
            .iter()
            .filter(|one| one.kind == VOLUME)
            .map(|one| one.name.as_str())
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        let sizes: HashMap<String, i64> = volume::Entity::find()
            .filter(volume::Column::ServerId.eq(server))
            .filter(volume::Column::Name.is_in(names))
            .all(db)
            .await?
            .into_iter()
            .filter_map(|row| Some((row.name, row.size?)))
            .collect();
        for one in self.volumes.iter_mut().filter(|one| one.kind == VOLUME) {
            one.size = sizes.get(&one.name).copied();
        }
        Ok(())
    }
}

fn parts(reference: &str) -> (String, Option<String>) {
    let named = reference
        .split_once('@')
        .map_or(reference, |(name, _)| name);
    match named.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') => (name.to_owned(), Some(tag.to_owned())),
        _ => (named.to_owned(), None),
    }
}

fn before(previous: &RecordedSpec, present: &ImageView) -> Option<String> {
    let (_, tag) = parts(previous.image.reference.as_str());
    let digest = previous.image.digest.as_ref();
    let digest: Option<String> =
        digest.map(|digest| digest.as_str().chars().take(DIGEST_SHOWN).collect());
    match (tag, digest) {
        (Some(tag), Some(digest)) if present.tag.as_ref() == Some(&tag) => {
            Some(format!("{tag} ({digest})"))
        }
        (Some(tag), _) => Some(tag),
        (None, digest) => digest,
    }
}

fn is_loopback(address: &str) -> bool {
    address
        .parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

fn is_everywhere(address: &str) -> bool {
    address.is_empty()
        || address
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_unspecified())
}

fn certain_reach(address: &str, is_own: bool) -> Option<&'static str> {
    if is_loopback(address) {
        Some(SERVER)
    } else if is_everywhere(address) || !is_own {
        Some(INTERNET)
    } else {
        None
    }
}

fn reach(port: &Port, spec: Option<&RecordedSpec>, is_own: bool) -> Option<&'static str> {
    if let Some(certain) = certain_reach(&port.address, is_own) {
        return Some(certain);
    }
    let is_left_to_the_server = spec.is_some_and(|spec| {
        spec.ports.iter().any(|asked| {
            let inside = format!("{}/{}", asked.container_port, asked.protocol.as_str());
            asked.address.is_none()
                && asked.server_port.get() == port.server_port
                && inside == port.container_port
        })
    });
    Some(if is_left_to_the_server {
        PANEL
    } else {
        INTERNET
    })
}

fn port_view(port: Port, reach: Option<&'static str>) -> PortView {
    PortView {
        address: port.address,
        server_port: port.server_port,
        container_port: port.container_port,
        reach,
    }
}

fn health(result: Option<String>, spec: Option<&RecordedSpec>) -> Option<HealthView> {
    let check = spec
        .and_then(|spec| spec.health.as_ref())
        .filter(|check| !check.is_off());
    if result.is_none() && check.is_none() {
        return None;
    }
    Some(HealthView {
        result,
        command: check.map(|check| {
            let words = check.test.iter().skip(1).map(|word| word.as_str());
            words.collect::<Vec<_>>().join(" ")
        }),
        interval_seconds: check.and_then(|check| check.interval),
        retries: check.and_then(|check| check.retries),
    })
}

fn mounted(mount: Mount) -> Option<VolumeView> {
    let (kind, name) = match mount.kind.as_str() {
        VOLUME => (VOLUME, mount.source),
        BIND => (FOLDER, mount.folder.unwrap_or(mount.source)),
        _ => return None,
    };
    Some(VolumeView {
        kind,
        name,
        path: mount.path,
        read_only: mount.read_only,
        size: None,
    })
}
