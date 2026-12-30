use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::serde_json;
use keel::sdk::system::{PermissionCatalogue, Texts};
use keel::types::ErrorCode;
use keel_containers_rules::names::{ImageRef, Name};
use keel_containers_servers::api::{Server, Servers};

use crate::api::{HostPort, Publications};
use crate::beside::RECORDED;
use crate::busy::{self, Busy, ENGINE, IN_PROGRESS, of_container, of_image, of_network, of_volume};
use crate::entity::{container, image, network, volume};
use crate::offers;
use crate::operation::{self, Accepted, Order};
use crate::ops;
use crate::page;
use crate::ports::{self, Recorded};
use crate::text::say;

pub(crate) const START: &str = "containers.container.start";
pub(crate) const STOP: &str = "containers.container.stop";
pub(crate) const RESTART: &str = "containers.container.restart";
pub(crate) const REMOVE: &str = "containers.container.remove";
pub(crate) const REMOVE_PREVIEW: &str = "containers.container.remove.preview";
pub(crate) const UPDATE: &str = "containers.container.update";
pub(crate) const REVERT: &str = "containers.container.revert";
pub(crate) const REVERT_PREVIEW: &str = "containers.container.revert.preview";
pub(crate) const IMAGE_PULL: &str = "containers.image.pull";
pub(crate) const IMAGE_REMOVE: &str = "containers.image.remove";
pub(crate) const VOLUME_CREATE: &str = "containers.volume.create";
pub(crate) const VOLUME_REMOVE: &str = "containers.volume.remove";
pub(crate) const NETWORK_CREATE: &str = "containers.network.create";
pub(crate) const NETWORK_REMOVE: &str = "containers.network.remove";
pub(crate) const ENGINE_RESTART: &str = "containers.server.engine_restart";
pub(crate) const SERVERS: &str = "containers.server.options";
const SERVER_DEFAULTS: &str = "containers.server.defaults";

const OPERATE: &str = "containers.container.operate";
pub(crate) const MANAGE: &str = "containers.container.manage";
const IMAGE_MANAGE: &str = "containers.image.manage";
const VOLUME_MANAGE: &str = "containers.volume.manage";
const NETWORK_MANAGE: &str = "containers.network.manage";
const SERVER_MANAGE: &str = "containers.server.manage";
const SERVER_READ: &str = "containers.server.read";

pub(crate) const ERROR_ID: &str = "containers.container.error.id";
pub(crate) const ERROR_OFFER: &str = "containers.container.error.not_offered";
const ERROR_NO_NAME: &str = "containers.container.error.no_image_name";
pub(crate) const ERROR_SERVER: &str = "containers.container.error.server";
const ERROR_REVERT_OPENS: &str = "containers.container.error.revert_opens";
const ERROR_IMAGE_ID: &str = "containers.image.error.id";
const ERROR_IMAGE_USED: &str = "containers.image.error.used";
pub(crate) const ERROR_REFERENCE: &str = "containers.image.error.reference";
const ERROR_VOLUME_ID: &str = "containers.volume.error.id";
const ERROR_VOLUME_KEPT: &str = "containers.volume.error.kept";
pub(crate) const ERROR_VOLUME_NAME: &str = "containers.volume.error.name";
pub(crate) const ERROR_NETWORK_ID: &str = "containers.network.error.id";
const ERROR_NETWORK_KEPT: &str = "containers.network.error.kept";
pub(crate) const ERROR_NETWORK_NAME: &str = "containers.network.error.name";

const REMOVING: &str = "containers.container.confirm.remove";
const REMOVING_PUBLISHED: &str = "containers.container.confirm.remove_published";
const REVERTING: &str = "containers.container.confirm.revert";
const REVERTING_OPENS: &str = "containers.container.confirm.revert_opens";
const UNPUBLISH: &str = "unpublish";
const OPEN: &str = "open";
const KEEP: &str = "keep";
pub(crate) const FIELD_SERVER: &str = "server";
const SERVER_OFFERED: &str = "!empty(server)";

pub(crate) const NAME_MAX: usize = 63;
pub(crate) const REFERENCE_MAX: usize = 255;
pub(crate) const SERVER_MAX: usize = 64;
const HUB: &str = "docker.io";
const HUB_LIBRARY: &str = "docker.io/library";
const LATEST: &str = "latest";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOne")]
struct One {
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersOne")]
struct Renewal {
    id: String,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Recorded>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerRemove")]
struct Removal {
    id: String,
    #[serde(default)]
    unpublish: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersContainerRevert")]
struct Reversion {
    id: String,
    #[serde(default)]
    open: bool,
    #[serde(default)]
    #[schemars(skip)]
    recorded: Option<Value>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersImagePull")]
struct Pull {
    #[schemars(length(min = 1, max = REFERENCE_MAX), extend("x-ui" = json!({ "help": "containers.image.hint.reference" })))]
    reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = SERVER_MAX), extend("x-keel" = json!({ "options": SERVERS })))]
    server: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersVolumeCreate")]
struct NewVolume {
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "containers.volume.hint.name" })))]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = SERVER_MAX), extend("x-keel" = json!({ "options": SERVERS })))]
    server: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersNetworkCreate")]
struct NewNetwork {
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "containers.network.hint.name" })))]
    name: String,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "help": "containers.network.hint.internal" })))]
    internal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = SERVER_MAX), extend("x-keel" = json!({ "options": SERVERS })))]
    server: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersServerNothing")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    server: Option<String>,
    several_servers: bool,
}

pub(crate) fn all() -> Vec<FunctionDef> {
    vec![
        on_container(START, ops::START, OPERATE, |may| may.start),
        on_container(STOP, ops::STOP, OPERATE, |may| may.stop),
        on_container(RESTART, ops::RESTART, OPERATE, |may| may.restart),
        update(),
        revert(),
        revert_preview(),
        remove(),
        remove_preview(),
        image_pull(),
        image_remove(),
        volume_create(),
        volume_remove(),
        network_create(),
        network_remove(),
        engine_restart(),
        server_defaults(),
    ]
}

fn on_container(
    name: &'static str,
    op: &'static str,
    permission: &str,
    is_offered: fn(&offers::Offers) -> bool,
) -> FunctionDef {
    function::<One, Accepted>(name)
        .kind(Kind::Action)
        .access(Level::Admin, permission)
        .key("id")
        .unowned()
        .audit_result()
        .handler(move |call: Call<One>| async move {
            let (row, server) = locked(&call, &call.params().id, is_offered).await?;
            if op != ops::STOP {
                ports::may_wake(&call, &server, &row).await?;
            }
            let args = if call.principal().is_assistant() {
                json!({ KEEP: true })
            } else {
                json!({})
            };
            operation::start(
                &call,
                Order {
                    server,
                    function: name,
                    objects: of_container(&row),
                    name: row.name,
                    op,
                    args,
                },
            )
            .await
        })
}

fn update() -> FunctionDef {
    function::<Renewal, Accepted>(UPDATE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<Renewal>| async move {
            let Renewal { id, recorded } = call.params();
            let (row, server) = locked(&call, id, |may| may.update).await?;
            let reference = ImageRef::new(whole(&row.image))
                .map_err(|_| KeelError::conflict(ERROR_NO_NAME).param("name", row.name.as_str()))?;
            match recorded {
                Some(recorded) if row.engine_id.as_ref() == Some(&recorded.engine_id) => {
                    ports::may_make_again(&call, &server, &row, &recorded.ports).await?;
                }
                None if !ports::may_move(&row, server.site())? => {
                    ports::may_wake(&call, &server, &row).await?;
                }
                _ => return Err(ports::changed(&row)),
            }
            operation::start(
                &call,
                Order {
                    server,
                    function: UPDATE,
                    objects: of_container(&row),
                    name: row.name,
                    op: ops::UPDATE_START,
                    args: json!({
                        "reference": reference.as_str(),
                        "pull": Id::generate().to_string(),
                        RECORDED: recorded.as_ref().map(|recorded| &recorded.ports),
                    }),
                },
            )
            .await
        })
}

pub(crate) async fn look_at_the_ports(call: Call<Value>) -> Result<Before> {
    let given: One = serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))?;
    let row = offered(stored(call.db(), &given.id).await?, |may| may.update)?;
    let site = page::server_of(&call, &row).await?.site();
    let mut recorded = None;
    if ports::may_move(&row, site)? {
        if Busy::now(&call).await?.holds_container(&row) {
            return Err(KeelError::conflict(IN_PROGRESS));
        }
        recorded = Some(ports::read(&call, &row).await?);
    }
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

fn revert() -> FunctionDef {
    function::<Reversion, Accepted>(REVERT)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<Reversion>| async move {
            let Reversion { id, open, recorded } = call.params();
            let recorded = recorded.clone();
            let recorded = recorded.ok_or_else(|| KeelError::new(ErrorCode::Internal))?;
            let recorded: Recorded = serde_json::from_value(recorded)?;
            let (row, server) = locked(&call, id, |may| may.revert).await?;
            if row.engine_id.as_ref() != Some(&recorded.engine_id) {
                return Err(ports::changed(&row));
            }
            let site = server.site();
            let opened = ports::opened_again(&recorded, site);
            let previous = recorded.previous.ok_or_else(|| ports::changed(&row))?;
            if let Some(address) = opened.filter(|_| !open) {
                return Err(KeelError::conflict(ERROR_REVERT_OPENS)
                    .param("name", row.name)
                    .param("address", address));
            }
            let ports = previous.iter().map(|port| HostPort::at(site, port));
            let ports: Vec<HostPort> = ports.collect();
            call.require::<dyn Publications>()?
                .may_change(call.tx()?, &row.server_id, &row.name, &ports)
                .await?;
            ports::may_listen(&call, &server, &row.name, &ports).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: REVERT,
                    objects: of_container(&row),
                    args: operation::asked_for(&row),
                    name: row.name,
                    op: ops::UPDATE_REVERT,
                },
            )
            .await
        })
}

fn revert_preview() -> FunctionDef {
    function::<One, ConfirmPreview>(REVERT_PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<One>| async move {
            let row = stored(call.db(), &call.params().id).await?;
            let row = offered(row, |may| may.revert)?;
            let recorded = ports::read(&call, &row).await?;
            if recorded.previous.is_none() {
                return Err(ports::changed(&row));
            }
            let texts = call.require::<dyn Texts>()?;
            let words =
                |key: &str, params: Value| say(texts.as_ref(), &call.principal().lang, key, params);
            let preview = ConfirmPreview {
                text: Some(words(REVERTING, json!({}))),
                ..ConfirmPreview::default()
            };
            let site = page::server_of(&call, &row).await?.site();
            let Some(address) = ports::opened_again(&recorded, site) else {
                return Ok(preview);
            };
            let told = words(REVERTING_OPENS, json!({ "address": address }));
            Ok(warned(preview, OPEN, told))
        })
}

fn warned(preview: ConfirmPreview, param: &str, told: String) -> ConfirmPreview {
    ConfirmPreview {
        banner: Some(told.clone()),
        banner_status: Some(NoteTone::Warning),
        option: Some(ConfirmOption {
            param: param.to_owned(),
            label: told,
            always: true,
            ..ConfirmOption::default()
        }),
        ..preview
    }
}

pub(crate) async fn look_back(call: Call<Value>) -> Result<Before> {
    let given: One = serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))?;
    let row = offered(stored(call.db(), &given.id).await?, |may| may.revert)?;
    let recorded = ports::read(&call, &row).await?;
    Ok(Before::Enrich(json!({ "recorded": recorded })))
}

pub(crate) fn without_field(error: KeelError) -> KeelError {
    if error.field_path().is_none() {
        return error;
    }
    let told = KeelError::with_key(error.code(), error.key());
    ports::with_params(told, error.params().clone())
}

fn remove() -> FunctionDef {
    function::<Removal, Accepted>(REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<Removal>| async move {
            let row = container_of(&call, &call.params().id, |may| may.remove).await?;
            let server = server_of(&call, &row.server_id).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: REMOVE,
                    objects: of_container(&row),
                    args: operation::asked_for(&row),
                    name: row.name,
                    op: ops::REMOVE,
                },
            )
            .await
        })
}

fn remove_preview() -> FunctionDef {
    function::<One, ConfirmPreview>(REMOVE_PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<One>| async move {
            let row = stored(call.db(), &call.params().id).await?;
            let domains = call
                .require::<dyn Publications>()?
                .domains(call.db(), call.principal(), &row.server_id, &row.name)
                .await?;
            let texts = call.require::<dyn Texts>()?;
            let words =
                |key: &str, params: Value| say(texts.as_ref(), &call.principal().lang, key, params);
            let preview = ConfirmPreview {
                text: Some(words(REMOVING, json!({}))),
                items: vec![row.name],
                ..ConfirmPreview::default()
            };
            if domains.is_empty() {
                return Ok(preview);
            }
            let told = words(REMOVING_PUBLISHED, json!({ "domain": domains.join(", ") }));
            Ok(warned(preview, UNPUBLISH, told))
        })
}

fn image_pull() -> FunctionDef {
    function::<Pull, Accepted>(IMAGE_PULL)
        .kind(Kind::Form)
        .access(Level::Admin, IMAGE_MANAGE)
        .unowned()
        .ui(Form::new("containers.image.pull.title")
            .read(SERVER_DEFAULTS)
            .submit("containers.image.pull.submit")
            .page("main", ["reference", FIELD_SERVER])
            .field(FIELD_SERVER)
            .show_if(SERVER_OFFERED))
        .audit_result()
        .handler(|call: Call<Pull>| async move {
            let reference = whole(&call.params().reference);
            let reference = ImageRef::new(reference)
                .map_err(|_| KeelError::validation(ERROR_REFERENCE).field("reference"))?;
            let server = chosen(&call, call.params().server.as_deref()).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: IMAGE_PULL,
                    objects: vec![of_image(reference.as_str())],
                    name: reference.to_string(),
                    op: ops::IMAGE_PULL,
                    args: json!({ "reference": reference.as_str(), "credentials": null }),
                },
            )
            .await
        })
}

fn image_remove() -> FunctionDef {
    function::<One, Accepted>(IMAGE_REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, IMAGE_MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<One>| async move {
            let id = &call.params().id;
            let row = image::Entity::find_by_id(id.clone())
                .one(call.tx()?)
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_IMAGE_ID))?;
            let name = match (row.repository.as_str(), &row.tag) {
                ("", _) => row.engine_id.clone(),
                (repository, Some(tag)) => format!("{repository}:{tag}"),
                (repository, None) => repository.to_owned(),
            };
            if !offers::image(&row) {
                return Err(KeelError::conflict(ERROR_IMAGE_USED).param("name", name));
            }
            let server = server_of(&call, &row.server_id).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: IMAGE_REMOVE,
                    objects: busy::names_of(&row),
                    name,
                    op: ops::IMAGE_REMOVE,
                    args: json!({ "id": row.engine_id }),
                },
            )
            .await
        })
}

fn volume_create() -> FunctionDef {
    function::<NewVolume, Accepted>(VOLUME_CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, VOLUME_MANAGE)
        .unowned()
        .ui(Form::new("containers.volume.create.title")
            .read(SERVER_DEFAULTS)
            .page("main", ["name", FIELD_SERVER])
            .field(FIELD_SERVER)
            .show_if(SERVER_OFFERED))
        .audit_result()
        .handler(|call: Call<NewVolume>| async move {
            let name = Name::new(call.params().name.trim())
                .map_err(|_| KeelError::validation(ERROR_VOLUME_NAME).field("name"))?;
            let server = chosen(&call, call.params().server.as_deref()).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: VOLUME_CREATE,
                    objects: vec![of_volume(name.as_str())],
                    name: name.to_string(),
                    op: ops::VOLUME_CREATE,
                    args: json!({ "name": name.as_str() }),
                },
            )
            .await
        })
}

fn volume_remove() -> FunctionDef {
    function::<One, Accepted>(VOLUME_REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, VOLUME_MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<One>| async move {
            let row = volume::Entity::find_by_id(call.params().id.clone())
                .one(call.tx()?)
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_VOLUME_ID))?;
            if !offers::volume(&row) {
                return Err(KeelError::conflict(ERROR_VOLUME_KEPT).param("name", row.name));
            }
            let server = server_of(&call, &row.server_id).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: VOLUME_REMOVE,
                    objects: vec![of_volume(&row.name)],
                    args: json!({ "name": row.name }),
                    name: row.name,
                    op: ops::VOLUME_REMOVE,
                },
            )
            .await
        })
}

fn network_create() -> FunctionDef {
    function::<NewNetwork, Accepted>(NETWORK_CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, NETWORK_MANAGE)
        .unowned()
        .ui(Form::new("containers.network.create.title")
            .read(SERVER_DEFAULTS)
            .page("main", ["name", FIELD_SERVER, "internal"])
            .field(FIELD_SERVER)
            .show_if(SERVER_OFFERED))
        .audit_result()
        .handler(|call: Call<NewNetwork>| async move {
            let params = call.params();
            let name = Name::new(params.name.trim())
                .map_err(|_| KeelError::validation(ERROR_NETWORK_NAME).field("name"))?;
            let server = chosen(&call, call.params().server.as_deref()).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: NETWORK_CREATE,
                    objects: vec![of_network(name.as_str())],
                    name: name.to_string(),
                    op: ops::NETWORK_CREATE,
                    args: json!({ "name": name.as_str(), "internal": params.internal }),
                },
            )
            .await
        })
}

fn network_remove() -> FunctionDef {
    function::<One, Accepted>(NETWORK_REMOVE)
        .kind(Kind::Action)
        .access(Level::Admin, NETWORK_MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<One>| async move {
            let row = network::Entity::find_by_id(call.params().id.clone())
                .one(call.tx()?)
                .await?
                .ok_or_else(|| KeelError::not_found(ERROR_NETWORK_ID))?;
            if !offers::network(&row) {
                return Err(KeelError::conflict(ERROR_NETWORK_KEPT).param("name", row.name));
            }
            let server = server_of(&call, &row.server_id).await?;
            operation::start(
                &call,
                Order {
                    server,
                    function: NETWORK_REMOVE,
                    objects: vec![of_network(&row.name)],
                    name: row.name,
                    op: ops::NETWORK_REMOVE,
                    args: json!({ "id": row.engine_id }),
                },
            )
            .await
        })
}

fn engine_restart() -> FunctionDef {
    function::<One, Accepted>(ENGINE_RESTART)
        .kind(Kind::Action)
        .access(Level::Admin, SERVER_MANAGE)
        .key("id")
        .unowned()
        .audit_result()
        .handler(|call: Call<One>| async move {
            let server = server_of(&call, &call.params().id).await?;
            operation::start(
                &call,
                Order {
                    name: server.engine.clone().unwrap_or_else(|| server.name.clone()),
                    server,
                    function: ENGINE_RESTART,
                    objects: vec![ENGINE.to_owned()],
                    op: ops::ENGINE_RESTART,
                    args: json!({}),
                },
            )
            .await
        })
}

fn server_defaults() -> FunctionDef {
    function::<Nothing, Defaults>(SERVER_DEFAULTS)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let permissions = call.require::<dyn PermissionCatalogue>()?;
            let servers = if may_choose(call.principal(), permissions.as_ref()) {
                call.require::<dyn Servers>()?.list(call.db()).await?
            } else {
                Vec::new()
            };
            let several_servers = servers.len() > 1;
            let local = servers.into_iter().find(|one| one.local);
            Ok(Defaults {
                server: local.filter(|_| several_servers).map(|one| one.id),
                several_servers,
            })
        })
}

fn may_choose(principal: &Principal, permissions: &dyn PermissionCatalogue) -> bool {
    principal.scope.admits(SERVERS) && permissions.holds(principal, SERVER_READ)
}

async fn container_of<P>(
    call: &Call<P>,
    id: &str,
    is_offered: fn(&offers::Offers) -> bool,
) -> Result<container::Model> {
    offered(stored(call.tx()?, id).await?, is_offered)
}

async fn locked<P>(
    call: &Call<P>,
    id: &str,
    is_offered: fn(&offers::Offers) -> bool,
) -> Result<(container::Model, Server)> {
    let tx = call.tx()?;
    let server = stored(tx, id).await?.server_id;
    if !call.require::<dyn Servers>()?.lock(tx, &server).await? {
        return Err(KeelError::not_found(ERROR_SERVER));
    }
    let row = container_of(call, id, is_offered).await?;
    let server = server_of(call, &row.server_id).await?;
    Ok((row, server))
}

pub(crate) fn offered(
    row: container::Model,
    is_offered: fn(&offers::Offers) -> bool,
) -> Result<container::Model> {
    if is_offered(&offers::container(&row)) {
        Ok(row)
    } else {
        Err(KeelError::conflict(ERROR_OFFER).param("name", row.name))
    }
}

pub(crate) async fn stored(db: &Db, id: &str) -> Result<container::Model> {
    container::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_ID))
}

async fn server_of<P>(call: &Call<P>, id: &str) -> Result<Server> {
    call.require::<dyn Servers>()?
        .get(call.tx()?, id)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_SERVER))
}

pub(crate) async fn chosen<P>(call: &Call<P>, asked: Option<&str>) -> Result<Server> {
    let Some(id) = asked.filter(|id| !id.is_empty()) else {
        return local(call).await;
    };
    call.require::<dyn Servers>()?
        .get(call.tx()?, id)
        .await?
        .ok_or_else(|| KeelError::validation(ERROR_SERVER).field(FIELD_SERVER))
}

async fn local<P>(call: &Call<P>) -> Result<Server> {
    call.require::<dyn Servers>()?
        .local(call.tx()?)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_SERVER))
}

pub(crate) fn whole(asked: &str) -> String {
    let asked = asked.trim();
    let named = match asked.split_once('/') {
        None => format!("{HUB_LIBRARY}/{asked}"),
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => asked.to_owned(),
        Some(_) => format!("{HUB}/{asked}"),
    };
    let last = named.rsplit('/').next().unwrap_or_default();
    if last.contains([':', '@']) {
        named
    } else {
        format!("{named}:{LATEST}")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel::types::{Scope, Via};

    use super::*;

    struct Held(&'static [&'static str]);

    impl PermissionCatalogue for Held {
        fn registered(&self, _: &str) -> bool {
            true
        }

        fn holds(&self, _: &Principal, key: &str) -> bool {
            self.0.contains(&key)
        }
    }

    #[test]
    fn a_server_is_chosen_only_with_the_permission_and_a_token_that_reach_the_servers() {
        let narrow = Scope::Functions(vec![IMAGE_PULL.to_owned()]);
        let wide = Scope::Functions(vec!["containers.server.*".to_owned()]);
        for (scope, held, expected) in [
            (Scope::Full, Held(&[SERVER_READ]), true),
            (Scope::Full, Held(&[IMAGE_MANAGE]), false),
            (wide, Held(&[SERVER_READ]), true),
            (narrow, Held(&[SERVER_READ]), false),
        ] {
            let principal = Principal {
                id: Id::generate(),
                login: "caller".to_owned(),
                level: Level::Admin,
                account_id: Id::generate(),
                role: "owner".to_owned(),
                actor: None,
                scope,
                assistant: None,
                via: Via::Http,
                external_id: None,
                origin: None,
                lang: "en".to_owned(),
                grants: BTreeMap::new(),
            };
            assert_eq!(may_choose(&principal, &held), expected, "{principal:?}");
        }
    }

    #[test]
    fn a_short_name_of_an_image_is_completed_with_its_registry_and_tag() {
        for (asked, expected) in [
            ("nginx", "docker.io/library/nginx:latest"),
            (" nginx:1.29 ", "docker.io/library/nginx:1.29"),
            ("grafana/grafana", "docker.io/grafana/grafana:latest"),
            (
                "registry.example.com:5000/shop",
                "registry.example.com:5000/shop:latest",
            ),
        ] {
            assert_eq!(whole(asked), expected);
            assert!(ImageRef::new(whole(asked)).is_ok());
        }
    }
}
