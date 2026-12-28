use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{DbErr, EntityTrait, QuerySelect, SqlErr};
use keel::sdk::serde_json;
use keel_system::cluster::api::{ClusterNode, ClusterNodes, ERROR_NAME as NODE_NAME, NodeKind};
use keel_system::cluster::{
    APPROVE as NODE_APPROVE, ERROR_PRODUCT as NODE_PRODUCT, GET as NODE_GET, INVITE as NODE_INVITE,
    REJECT as NODE_REJECT,
};

use crate::PRODUCT;
use crate::cluster::Cluster;
use crate::functions::{MANAGE, ONLY_LOCAL};
use crate::server;
use crate::words::SETUP;

const CREATE: &str = "containers.server.create";
const INVITE: &str = "containers.server.invite";
const APPROVE: &str = "containers.server.approve";
const REJECT: &str = "containers.server.reject";
const EVENT_CREATED: &str = "containers.server.created";
const EVENT_INVITED: &str = "containers.server.invited";
const EVENT_APPROVED: &str = "containers.server.approved";
const EVENT_REJECTED: &str = "containers.server.rejected";
const ERROR_INVITATION: &str = "containers.server.error.invitation";
const ERROR_LISTED: &str = "containers.server.error.listed";
const ERROR_NAME: &str = "containers.server.error.name";
const ERROR_ONE: &str = "containers.server.error.one";
const ERROR_PANEL: &str = "containers.server.error.panel";
const ERROR_RECORD: &str = "containers.server.error.record";
const ERROR_UNKNOWN: &str = "containers.server.error.unknown";
const OURS_ALONE: &str = " --product containers ";
const NAME: u32 = 64;
const FINGERPRINT: u32 = 128;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerCreate",
    rename_all = "camelCase"
)]
struct Asked {
    #[serde(default)]
    #[schemars(length(min = 1, max = NAME))]
    name: Option<String>,
    #[serde(default)]
    node: Option<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersServerCreated",
    rename_all = "camelCase"
)]
struct Created {
    id: String,
    node: Id,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    key: Option<String>,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    command: String,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersServerPick")]
struct Pick {
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersServerApprove")]
struct Approve {
    id: String,
    #[schemars(length(min = 1, max = FINGERPRINT))]
    fingerprint: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersServerRejected")]
struct Rejected {
    id: String,
    removed: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Invitation {
    id: Id,
    key: String,
    command: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Card {
    #[serde(default)]
    waits: bool,
    approved_at: Option<DateTime<Utc>>,
    request: Option<Value>,
}

struct Remote {
    id: String,
    node: Id,
}

impl Created {
    fn invited(id: String, invitation: Invitation) -> Self {
        Self {
            id,
            node: invitation.id,
            key: Some(invitation.key),
            command: invitation.command,
            expires_at: Some(invitation.expires_at),
        }
    }
}

pub(crate) fn create(cluster: &Arc<Cluster>) -> FunctionDef {
    let cluster = Arc::clone(cluster);
    function::<Asked, Created>(CREATE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(move |call: Call<Asked>| {
            let cluster = Arc::clone(&cluster);
            async move {
                let nodes = connected(&cluster)?;
                let params = call.params();
                let created = match (&params.name, params.node) {
                    (Some(name), None) => invited(&call, nodes, name).await?,
                    (None, Some(node)) => chosen(&call, nodes, &node).await?,
                    _ => return Err(KeelError::validation(ERROR_ONE).field("name")),
                };
                call.emit(EVENT_CREATED, &json!({ "serverId": created.id }))?;
                call.after_commit(move |_| async move {
                    cluster.wake();
                    Ok(())
                });
                Ok(created)
            }
        })
}

async fn invited(call: &Call<Asked>, nodes: &dyn ClusterNodes, name: &str) -> Result<Created> {
    let name = name.trim();
    let invitation = match left_by(call, nodes, name).await? {
        Some(node) => reissued(call, &node, name).await?,
        None => invitation(call, json!({ "name": name, "products": [PRODUCT] })).await?,
    };
    call.on_node(invitation.id);
    let node = nodes.node(call.tx()?, &invitation.id).await?;
    let node = node.ok_or_else(|| KeelError::internal(ERROR_INVITATION))?;
    let id = added(call, &node).await?;
    Ok(Created::invited(id, invitation))
}

async fn left_by(call: &Call<Asked>, nodes: &dyn ClusterNodes, name: &str) -> Result<Option<Id>> {
    let tx = call.tx()?;
    let known = nodes.list(tx).await?.into_iter();
    let Some(node) = known
        .filter(|node| node.kind == NodeKind::Remote && !node.removed)
        .find(|node| node.name == name)
    else {
        return Ok(None);
    };
    if server::server_on(tx, &node.id).await?.is_some() {
        return Ok(None);
    }
    let card = card(call, &node.id).await?;
    let is_left = card.approved_at.is_none() && !card.waits;
    Ok(is_left.then_some(node.id))
}

async fn reissued(call: &Call<Asked>, node: &Id, name: &str) -> Result<Invitation> {
    match invitation(call, json!({ "id": node })).await {
        Ok(invitation) if is_for_containers_alone(&invitation.command) => Ok(invitation),
        Err(error) if error.key() != NODE_PRODUCT => Err(error),
        Ok(_) | Err(_) => Err(KeelError::conflict(NODE_NAME).param("name", name)),
    }
}

fn is_for_containers_alone(command: &str) -> bool {
    command.contains(OURS_ALONE)
}

async fn chosen(call: &Call<Asked>, nodes: &dyn ClusterNodes, node: &Id) -> Result<Created> {
    call.on_node(*node);
    let node = nodes.usable(call.tx()?, node).await?;
    if node.kind != NodeKind::Remote {
        return Err(KeelError::conflict(ERROR_PANEL));
    }
    Ok(Created {
        id: added(call, &node).await?,
        node: node.id,
        key: None,
        command: SETUP.to_owned(),
        expires_at: None,
    })
}

pub(crate) fn invite(cluster: &Arc<Cluster>) -> FunctionDef {
    let cluster = Arc::clone(cluster);
    function::<Pick, Created>(INVITE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let cluster = Arc::clone(&cluster);
            async move {
                connected(&cluster)?;
                let Remote { id, node } = remote(&call, &call.params().id).await?;
                let invitation = invitation(&call, json!({ "id": node })).await?;
                call.emit(EVENT_INVITED, &json!({ "serverId": id }))?;
                Ok(Created::invited(id, invitation))
            }
        })
}

pub(crate) fn approve(cluster: &Arc<Cluster>) -> FunctionDef {
    let cluster = Arc::clone(cluster);
    function::<Approve, Pick>(APPROVE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(move |call: Call<Approve>| {
            let cluster = Arc::clone(&cluster);
            async move {
                connected(&cluster)?;
                let params = call.params();
                let Remote { id, node } = remote(&call, &params.id).await?;
                let asked = json!({ "id": node, "fingerprint": params.fingerprint });
                call.invoke(NODE_APPROVE, asked).await?;
                call.emit(EVENT_APPROVED, &json!({ "serverId": id }))?;
                Ok(Pick { id })
            }
        })
}

pub(crate) fn reject(cluster: &Arc<Cluster>) -> FunctionDef {
    let cluster = Arc::clone(cluster);
    function::<Pick, Rejected>(REJECT)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let cluster = Arc::clone(&cluster);
            async move {
                connected(&cluster)?;
                let tx = call.tx()?;
                let Remote { id, node } = remote(&call, &call.params().id).await?;
                let card = card(&call, &node).await?;
                let removed = card.approved_at.is_none() && !cluster.is_used(tx, &node).await?;
                if card.request.is_some() || !removed {
                    call.invoke(NODE_REJECT, json!({ "id": node })).await?;
                }
                if removed {
                    server::Entity::delete_by_id(id.as_str()).exec(tx).await?;
                }
                call.emit(EVENT_REJECTED, &json!({ "serverId": id }))?;
                Ok(Rejected { id, removed })
            }
        })
}

fn connected(cluster: &Cluster) -> Result<&dyn ClusterNodes> {
    cluster
        .nodes()?
        .ok_or_else(|| KeelError::conflict(ONLY_LOCAL))
}

async fn remote<P>(call: &Call<P>, id: &str) -> Result<Remote> {
    let row = server::Entity::find_by_id(id)
        .lock_exclusive()
        .one(call.tx()?)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_UNKNOWN))?;
    let node = row.node.ok_or_else(|| KeelError::conflict(ERROR_PANEL))?;
    let node = node
        .parse::<Id>()
        .map_err(|error| KeelError::internal(ERROR_RECORD).source(error))?;
    call.on_node(node);
    Ok(Remote { id: row.id, node })
}

async fn card<P>(call: &Call<P>, node: &Id) -> Result<Card> {
    let answer = call.invoke(NODE_GET, json!({ "id": node })).await?;
    serde_json::from_value(answer).map_err(|error| KeelError::internal(ERROR_RECORD).source(error))
}

async fn invitation<P>(call: &Call<P>, asked: Value) -> Result<Invitation> {
    let answer = call.invoke(NODE_INVITE, asked).await?;
    serde_json::from_value(answer).map_err(|error| {
        tracing::error!(
            category = ?error.classify(),
            "the invitation of a node has a form the servers of containers do not know"
        );
        KeelError::internal(ERROR_INVITATION)
    })
}

async fn added<P>(call: &Call<P>, node: &ClusterNode) -> Result<String> {
    let tx = call.tx()?;
    if server::server_on(tx, &node.id).await?.is_some() {
        return Err(KeelError::conflict(ERROR_LISTED));
    }
    let now = call.require::<dyn Clock>()?.now();
    server::add(tx, &node.name, &node.id, now)
        .await
        .map_err(|error| taken(error, &node.name))
}

fn taken(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => KeelError::conflict(ERROR_NAME)
            .param("name", name)
            .source(error),
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invitation_that_names_another_product_is_not_for_containers_alone() {
        for (products, expected) in [
            (" --product containers", true),
            (" --product containers,vm", false),
            (" --product dns,containers", false),
            (" --product dns", false),
            ("", false),
        ] {
            let command = format!("bash -s -- --node{products} --version 1.4.0");
            assert_eq!(is_for_containers_alone(&command), expected, "{command}");
        }
    }
}
