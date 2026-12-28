use std::collections::BTreeSet;

use keel_link::pki::Fingerprint;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::sea_query::LockType;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel_sdk::serde_json;
use keel_sdk::system::SecretCipher;
use keel_sdk::types::InstanceInfo;

use super::admission::{self, Invitation, Server};
use super::api::{ClusterNode, Doubt, ERROR_STORED, ERROR_UNKNOWN, NodeKind, NodeMode, NodeState};
use super::authority::Authorities;
use super::config::ClusterConfig;
use super::entity::{admission as request, node};
use super::holds::{self, Held};
use super::nodes::{self, Registry, held, parsed};
use super::restore::{self, RolledBack, rolled_back};

pub const LIST: &str = "cluster.node.list";
pub const GET: &str = "cluster.node.get";
pub const INVITE: &str = "cluster.node.invite";
pub const APPROVE: &str = "cluster.node.approve";
pub const REJECT: &str = "cluster.node.reject";
pub const REVOKE: &str = "cluster.node.revoke";
pub const REMOVE: &str = "cluster.node.remove";
pub const CONFIRM: &str = "cluster.node.confirm";
pub const RENAME: &str = "cluster.node.rename";
pub const REPLACE: &str = "cluster.authority.replace";
pub const TAKE_OVER: &str = "cluster.take_over";
pub const EVENT_INVITED: &str = "cluster.node.invited";
pub const EVENT_APPROVED: &str = "cluster.node.approved";
pub const EVENT_REJECTED: &str = "cluster.node.rejected";
pub const EVENT_REVOKED: &str = "cluster.node.revoked";
pub const EVENT_REMOVED: &str = "cluster.node.removed";
pub const EVENT_CONFIRMED: &str = "cluster.node.confirmed";
pub const EVENT_RENAMED: &str = "cluster.node.renamed";
pub const EVENT_REPLACED: &str = "cluster.authority.replaced";
pub const EVENT_TAKEN_OVER: &str = "cluster.taken_over";
pub const ERROR_ONE: &str = "cluster.node.error.one";
pub const ERROR_PRODUCT: &str = "cluster.node.error.product";
pub const ERROR_NAME_FORM: &str = "cluster.node.error.name_form";
pub const ERROR_TYPED: &str = "cluster.node.error.typed";
pub const ERROR_INSTALLATION: &str = "cluster.error.installation";
pub const ERROR_NOT_REPLACED: &str = "cluster.error.not_replaced";

const INSTALLER: &str = "https://dl.globalart.hu/keel/install.sh";
const NAME: u32 = 64;
const PRODUCT: u32 = 64;
const PRODUCTS: u32 = 64;
const TYPED: u32 = 260;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Invite {
    #[serde(default)]
    #[schemars(length(min = 1, max = NAME))]
    name: Option<String>,
    #[serde(default)]
    id: Option<Id>,
    #[serde(default)]
    #[schemars(
        length(min = 1, max = PRODUCTS),
        inner(length(min = 1, max = PRODUCT))
    )]
    products: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
struct Invited {
    id: Id,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    key: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    command: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Approve {
    id: Id,
    #[schemars(length(min = 1, max = 128))]
    fingerprint: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Named {
    id: Id,
    #[schemars(length(min = 1, max = NAME))]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Typed {
    #[schemars(length(min = 1, max = TYPED))]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Replaced {
    fingerprint: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct TakenOver {
    term: i64,
    doubted: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "ClusterNode",
    rename_all = "camelCase"
)]
struct Node {
    id: Id,
    name: String,
    kind: String,
    state: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    waits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    products: Option<Vec<String>>,
    mode: String,
    doubt: Option<String>,
    doubt_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
struct Card {
    #[serde(flatten)]
    node: Node,
    request: Option<Request>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
struct Detail {
    #[serde(flatten)]
    card: Card,
    held: Vec<Held>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Removed {
    removed: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "ClusterNodeRequest",
    rename_all = "camelCase"
)]
struct Request {
    fingerprint: Option<String>,
    fingerprint_shown: Option<String>,
    server: Option<Server>,
    address: Option<String>,
    keep: bool,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

fn row(node: node::Model, waits: bool, products: Option<Vec<String>>) -> Result<Node> {
    let has_lapsed = !waits && node.approved_at.is_none();
    let state = if node.state == NodeState::Pending.as_str() && has_lapsed {
        NodeState::Invited.as_str().to_owned()
    } else {
        node.state
    };
    Ok(Node {
        id: parsed(&node.id)?,
        name: node.name,
        kind: node.kind,
        state,
        waits,
        products,
        mode: node.mode,
        doubt: node.doubt,
        doubt_at: node.doubt_at,
        created_at: node.created_at,
        approved_at: node.approved_at,
        revoked_at: node.revoked_at,
    })
}

fn asked(request: request::Model) -> Result<Request> {
    let shown = request
        .fingerprint
        .as_deref()
        .map(|text| text.parse::<Fingerprint>().map(|found| found.short()))
        .transpose()
        .map_err(|error| {
            KeelError::internal(ERROR_STORED)
                .param("value", request.id.as_str())
                .source(error)
        })?;
    Ok(Request {
        fingerprint: request.fingerprint,
        fingerprint_shown: shown,
        server: request.facts_json.map(serde_json::from_value).transpose()?,
        address: request.addr,
        keep: request.keep,
        created_at: request.created_at,
        expires_at: request.expires_at,
    })
}

async fn card(db: &Db, id: &Id, now: DateTime<Utc>) -> Result<Card> {
    let found = node::Entity::find_by_id(id.to_string())
        .filter(node::Column::RemovedAt.is_null())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_UNKNOWN))?;
    let request = admission::latest(db, id, now).await?;
    let waits = request
        .as_ref()
        .is_some_and(|request| request.public_key.is_some());
    let products = admission::installed(db, vec![id.to_string()])
        .await?
        .remove(&found.id);
    Ok(Card {
        node: row(found, waits, products)?,
        request: request.map(asked).transpose()?,
    })
}

fn legible(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(KeelError::validation(ERROR_NAME_FORM).field("name"));
    }
    Ok(name)
}

fn confirmed(node: &ClusterNode, name: &str) -> Result<()> {
    if node.name == name.trim() {
        return Ok(());
    }
    Err(KeelError::validation(ERROR_TYPED)
        .field("name")
        .param("name", node.name.as_str()))
}

fn typed(call: &Call<Typed>) -> Result<()> {
    let config = call.config::<ClusterConfig>()?;
    let host = config.host()?;
    if call.params().name.trim().eq_ignore_ascii_case(host) {
        return Ok(());
    }
    Err(KeelError::validation(ERROR_INSTALLATION)
        .field("name")
        .param("name", host))
}

fn authorities<P>(call: &Call<P>) -> Result<Authorities> {
    Ok(Authorities::new(
        call.require::<dyn SecretCipher>()?,
        call.require::<InstanceInfo>()?.instance_id,
    ))
}

fn now<P>(call: &Call<P>) -> Result<DateTime<Utc>> {
    Ok(call.require::<dyn Clock>()?.now())
}

fn told<P>(call: &Call<P>, registry: &Arc<Registry>, event: &str, data: Value) -> Result<()> {
    let registry = registry.clone();
    call.after_commit(move |_| async move {
        registry.changed();
        Ok(())
    });
    call.emit(event, &data)
}

fn composition(
    enabled: &[String],
    placed: &BTreeSet<String>,
    asked: Option<Vec<String>>,
) -> Result<Vec<String>> {
    let mut offered: Vec<String> = enabled
        .iter()
        .filter(|product| placed.contains(*product))
        .cloned()
        .collect();
    let Some(asked) = asked else {
        return Ok(offered);
    };
    if let Some(stranger) = asked.iter().find(|product| !offered.contains(product)) {
        return Err(KeelError::validation(ERROR_PRODUCT)
            .field("products")
            .param("product", stranger.as_str()));
    }
    offered.retain(|product| asked.contains(product));
    Ok(offered)
}

fn command(keel: &str, products: &[String], address: &str, authority: &Fingerprint) -> String {
    let products = match products.join(",") {
        none if none.is_empty() => none,
        products => format!(" --product {products}"),
    };
    let address = if address.starts_with('[') {
        format!("'{address}'")
    } else {
        address.to_owned()
    };
    format!(
        "curl -fsSL {INSTALLER} | bash -s -- --node{products} --version {keel} --panel {address} --ca sha256:{authority}"
    )
}

struct Nodes;

#[async_trait]
impl ListSource for Nodes {
    type Row = Node;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Node>> {
        let living = node::Entity::find().filter(node::Column::RemovedAt.is_null());
        let page = fetch_page(living, call, spec).await?;
        let waiting = admission::waiting(call.db(), now(call)?).await?;
        let shown = page.data.iter().map(|node| node.id.clone()).collect();
        let mut installed = admission::installed(call.db(), shown).await?;
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|node| {
                    let waits = waiting.contains(&node.id);
                    let products = installed.remove(&node.id);
                    row(node, waits, products)
                })
                .collect::<Result<_>>()?,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(super) fn list() -> FunctionDef {
    function::<ListQuery, Page<Node>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(List::new("cluster.node.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("kind", ColumnType::Status).map([
                (NodeKind::Local.as_str(), Tone::Neutral),
                (NodeKind::Remote.as_str(), Tone::Info),
            ]))
            .column(
                Column::new("state", ColumnType::Status)
                    .sortable()
                    .beside()
                    .map([
                        (NodeState::Invited.as_str(), Tone::Neutral),
                        (NodeState::Pending.as_str(), Tone::Warning),
                        (NodeState::Active.as_str(), Tone::Success),
                        (NodeState::Revoked.as_str(), Tone::Danger),
                    ]),
            )
            .column(
                Column::new("waits", ColumnType::Status)
                    .beside()
                    .map([("true", Tone::Warning)]),
            )
            .column(Column::new("mode", ColumnType::Status).map([
                (NodeMode::Active.as_str(), Tone::Success),
                (NodeMode::Draining.as_str(), Tone::Warning),
                (NodeMode::Maintenance.as_str(), Tone::Warning),
            ]))
            .column(Column::new("doubt", ColumnType::Status).beside().map([
                (Doubt::Copied.as_str(), Tone::Danger),
                (Doubt::Restored.as_str(), Tone::Warning),
            ]))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .column(Column::new("approvedAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(INVITE)
                    .icon("plus"),
            )
            .action(
                Action::new("confirm", ActionRole::Button)
                    .function(CONFIRM)
                    .icon("shield-check")
                    .params([("id", "$id")])
                    .hidden_if("doubt != 'restored'")
                    .confirm(),
            )
            .action(
                Action::new("reject", ActionRole::Button)
                    .function(REJECT)
                    .icon("x")
                    .params([("id", "$id")])
                    .hidden_if("waits != true")
                    .confirm(),
            )
            .action(
                Action::new("revoke", ActionRole::Button)
                    .function(REVOKE)
                    .icon("unlink")
                    .params([("id", "$id"), ("name", "$name")])
                    .hidden_if("kind == 'local' || state == 'revoked'")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        input: Some(ConfirmInput::Name),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("remove", ActionRole::Button)
                    .function(REMOVE)
                    .icon("trash-2")
                    .params([("id", "$id"), ("name", "$name")])
                    .hidden_if("kind == 'local'")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        input: Some(ConfirmInput::Name),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["confirm", "reject", "revoke", "remove"])
            .empty("cluster.node.empty", Some("create"))
            .invalidate_on(["cluster.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Nodes)
}

pub(super) fn get(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Pick, Detail>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let registry = registry.clone();
            async move {
                let (db, id) = (call.db(), &call.params().id);
                let card = card(db, id, now(&call)?).await?;
                let held = if card.node.kind == NodeKind::Local.as_str() {
                    Vec::new()
                } else {
                    holds::asked(registry.holds()?, db, id).await
                };
                Ok(Detail { card, held })
            }
        })
}

pub(super) fn invite(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Invite, Invited>(INVITE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(Form::new("cluster.node.invite.title").page("main", ["name"]))
        .handler(move |call: Call<Invite>| {
            let registry = registry.clone();
            async move {
                let (tx, now, by) = (call.tx()?, now(&call)?, call.principal().id);
                let params = call.params();
                restore::managing(tx, LockType::Share).await?;
                let config = call.config::<ClusterConfig>()?;
                config.host()?;
                let panel = call.require::<InstanceInfo>()?;
                let current = authorities(&call)?.ensure(tx, now).await?;
                let id = match (&params.name, params.id) {
                    (Some(name), None) => nodes::create(tx, legible(name)?, &by, now).await?,
                    (None, Some(id)) => id,
                    _ => return Err(KeelError::validation(ERROR_ONE).field("name")),
                };
                call.on_node(id);
                let asked = match &params.products {
                    Some(products) => Some(products.clone()),
                    None => admission::composition(tx, &id).await?,
                };
                let products = composition(&panel.products, registry.products()?, asked)?;
                let Invitation { key, expires_at } =
                    admission::open(tx, &id, &products, &by, now).await?;
                told(&call, &registry, EVENT_INVITED, json!({ "id": id }))?;
                Ok(Invited {
                    id,
                    key: key.into_inner(),
                    command: command(
                        &panel.keel,
                        &products,
                        &config.address,
                        &current.authority.fingerprint(),
                    ),
                    expires_at,
                })
            }
        })
}

pub(super) fn approve(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Approve, Card>(APPROVE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Approve>| {
            let registry = registry.clone();
            async move {
                let (tx, now, by) = (call.tx()?, now(&call)?, call.principal().id);
                let Approve { id, fingerprint } = call.params();
                call.on_node(*id);
                let issued =
                    admission::approve(tx, &authorities(&call)?, id, fingerprint, &by, now).await?;
                told(
                    &call,
                    &registry,
                    EVENT_APPROVED,
                    json!({ "id": id, "fingerprint": issued.fingerprint }),
                )?;
                card(tx, id, now).await
            }
        })
}

pub(super) fn reject(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Pick, Card>(REJECT)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let registry = registry.clone();
            async move {
                let (tx, now, id) = (call.tx()?, now(&call)?, call.params().id);
                call.on_node(id);
                admission::reject(tx, &id, &call.principal().id, now).await?;
                told(&call, &registry, EVENT_REJECTED, json!({ "id": id }))?;
                card(tx, &id, now).await
            }
        })
}

pub(super) fn revoke(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Named, Card>(REVOKE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Named>| {
            let registry = registry.clone();
            async move {
                let (tx, now) = (call.tx()?, now(&call)?);
                let Named { id, name } = call.params();
                call.on_node(*id);
                confirmed(&held(tx, id).await?, name)?;
                nodes::revoke(tx, id, &call.principal().id, now).await?;
                told(&call, &registry, EVENT_REVOKED, json!({ "id": id }))?;
                card(tx, id, now).await
            }
        })
}

pub(super) fn remove(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Named, Removed>(REMOVE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Named>| {
            let registry = registry.clone();
            async move {
                let (tx, now) = (call.tx()?, now(&call)?);
                let Named { id, name } = call.params();
                call.on_node(*id);
                confirmed(&held(tx, id).await?, name)?;
                holds::freed(registry.holds()?, tx, id).await?;
                nodes::remove(tx, id, &call.principal().id, now).await?;
                told(&call, &registry, EVENT_REMOVED, json!({ "id": id }))?;
                let removed = *id;
                call.after_commit(move |_| async move {
                    registry.dismiss(&removed);
                    Ok(())
                });
                Ok(Removed { removed: true })
            }
        })
}

pub(super) fn confirm(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Pick, Card>(CONFIRM)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let registry = registry.clone();
            async move {
                let (tx, id) = (call.tx()?, call.params().id);
                call.on_node(id);
                nodes::confirm(tx, &id).await?;
                told(&call, &registry, EVENT_CONFIRMED, json!({ "id": id }))?;
                card(tx, &id, now(&call)?).await
            }
        })
}

pub(super) fn rename(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Named, Card>(RENAME)
        .kind(Kind::Form)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(Form::new("cluster.node.rename.title")
            .read(GET)
            .page("main", ["name"]))
        .handler(move |call: Call<Named>| {
            let registry = registry.clone();
            async move {
                let tx = call.tx()?;
                let Named { id, name } = call.params();
                call.on_node(*id);
                nodes::rename(tx, id, legible(name)?).await?;
                told(&call, &registry, EVENT_RENAMED, json!({ "id": id }))?;
                card(tx, id, now(&call)?).await
            }
        })
}

pub(super) fn replace(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Typed, Replaced>(REPLACE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<Typed>| {
            let registry = registry.clone();
            async move {
                let tx = call.tx()?;
                restore::managing(tx, LockType::Update).await?;
                typed(&call)?;
                let current =
                    nodes::replace(tx, &authorities(&call)?, &call.principal().id, now(&call)?)
                        .await?;
                let fingerprint = current.authority.fingerprint().to_string();
                told(
                    &call,
                    &registry,
                    EVENT_REPLACED,
                    json!({ "fingerprint": fingerprint }),
                )?;
                Ok(Replaced { fingerprint })
            }
        })
}

pub(super) fn take_over(registry: &Arc<Registry>) -> FunctionDef {
    let registry = registry.clone();
    function::<Typed, TakenOver>(TAKE_OVER)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<Typed>| {
            let registry = registry.clone();
            async move {
                let tx = call.tx()?;
                let above = restore::replaced_by(tx, LockType::Update)
                    .await?
                    .ok_or_else(|| KeelError::conflict(ERROR_NOT_REPLACED))?;
                typed(&call)?;
                let RolledBack { term, doubted } =
                    rolled_back(tx, Some(above), now(&call)?).await?;
                told(
                    &call,
                    &registry,
                    EVENT_TAKEN_OVER,
                    json!({ "term": term, "doubted": doubted }),
                )?;
                Ok(TakenOver { term, doubted })
            }
        })
}

#[cfg(test)]
mod tests {
    use keel_link::pki::NodeKey;

    use super::*;

    #[test]
    fn the_command_names_the_products_the_version_the_panel_and_its_authority_and_no_key() {
        let authority = NodeKey::generate().unwrap().fingerprint();
        let products = ["dns".to_owned(), "vm".to_owned()];
        assert_eq!(
            command("1.4.0", &products, "panel.example.com:1501", &authority),
            format!(
                "curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --node \
                 --product dns,vm --version 1.4.0 --panel panel.example.com:1501 --ca sha256:{authority}"
            )
        );
        assert_eq!(
            command("1.4.0", &[], "[2001:db8::1]:1501", &authority),
            format!(
                "curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --node \
                 --version 1.4.0 --panel '[2001:db8::1]:1501' --ca sha256:{authority}"
            )
        );
    }
}
