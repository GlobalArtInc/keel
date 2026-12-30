use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DbBackend, DbErr, EntityTrait,
    QueryFilter, QueryOrder, QuerySelect, Set, Statement,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::serde_json;
use keel::sdk::{escape_like, referenced};
use keel_vm_nodes::api::{Clusters, NodeDirectory};

use crate::access::reference;
use crate::api::Audience;
use crate::check::{CHECK, NetworkStanding, Report, last_answers};
use crate::{audience, network, viewer};

const LIST: &str = "vm.network.list";
const GET: &str = "vm.network.get";
const CREATE: &str = "vm.network.create";
const EDIT: &str = "vm.network.edit";
const DELETE: &str = "vm.network.delete";
const SUBJECT: &str = "vm.network";
const CLUSTERS: &str = "vm.node.cluster.options";
const CLUSTER_GET: &str = "vm.node.cluster.get";
const ACCOUNTS: &str = "keel.account.options";
const UNKNOWN_CLUSTER: &str = "vm.network.error.cluster";
const UNKNOWN_ACCOUNT: &str = "vm.network.error.account";
const NO_ACCOUNTS: &str = "vm.network.error.no_accounts";
const NAME_TAKEN: &str = "vm.network.error.name";
const BRIDGE_TAKEN: &str = "vm.network.error.bridge";
const FIXED: &str = "vm.network.error.fixed";
const IN_USE: &str = "vm.network.error.in_use";
const ROW: &str = "vm.network.error.row";
const NAME: &str = r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?$";
const BRIDGE: &str = r"^[a-z][a-z0-9_.-]{0,14}$";
const MAX_NAME: usize = 64;
const MAX_VLAN: u16 = 4094;
const MAX_ACCOUNTS: usize = 200;
const MAX_OPTIONS: u32 = 100;
const ACCOUNTS_SHOWN: &str = "audience == 'accounts'";
const AS_CREATED: &str = "$mode == 'edit'";
const SERIALISE: &str = "SELECT pg_advisory_xact_lock(hashtextextended('vm_network:' || $1, 0))";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct NetworkCreate {
    #[schemars(extend("x-keel" = json!({ "options": CLUSTERS })))]
    cluster: Id,
    #[schemars(length(min = 1, max = MAX_NAME), pattern(NAME))]
    name: String,
    #[schemars(pattern(BRIDGE), extend("x-ui" = json!({ "help": "vm.network.hint.bridge" })))]
    bridge: String,
    #[serde(default)]
    #[schemars(range(min = 1, max = MAX_VLAN), extend("x-ui" = json!({ "unlimited": false, "help": "vm.network.hint.vlan" })))]
    vlan: Option<u16>,
    audience: Audience,
    #[serde(default)]
    #[schemars(length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNTS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct NetworkEdit {
    id: Id,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": CLUSTERS })))]
    cluster: Option<Id>,
    #[schemars(length(min = 1, max = MAX_NAME), pattern(NAME))]
    name: String,
    #[serde(default)]
    bridge: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<u16>", extend("x-ui" = json!({ "unlimited": false })))]
    vlan: Option<Option<u16>>,
    audience: Audience,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<Id>", length(max = MAX_ACCOUNTS), extend("x-keel" = json!({ "options": ACCOUNTS }), "x-ui" = json!({ "control": "transfer" })))]
    accounts: Option<Vec<Id>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct NetworkRow {
    #[serde(flatten)]
    network: network::Model,
    state: NetworkStanding,
    cluster_name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct NetworkView {
    #[serde(flatten)]
    network: network::Model,
    cluster: String,
    accounts: Vec<Id>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ClusterName {
    name: String,
}

struct Networks;

#[async_trait]
impl ListSource for Networks {
    type Row = NetworkRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<NetworkRow>> {
        let page = fetch_page(network::Entity::find(), call, spec).await?;
        let directory = call.require::<dyn NodeDirectory>()?;
        let mut answers = HashMap::new();
        let mut names: HashMap<String, String> = HashMap::new();
        let mut rows = Vec::with_capacity(page.data.len());
        for network in page.data {
            let cluster_name = match names.get(&network.cluster_id) {
                Some(name) => name.clone(),
                None => {
                    let cluster = call
                        .invoke(CLUSTER_GET, json!({ "id": network.cluster_id }))
                        .await?;
                    let ClusterName { name } = serde_json::from_value(cluster)?;
                    names.insert(network.cluster_id.clone(), name.clone());
                    name
                }
            };
            let known = reference(network.clone())?;
            let heard = match answers.entry(known.cluster) {
                Entry::Occupied(heard) => heard.into_mut(),
                Entry::Vacant(cluster) => {
                    let heard = last_answers(call.db(), directory.as_ref(), cluster.key()).await?;
                    cluster.insert(heard)
                }
            };
            rows.push(NetworkRow {
                state: Report::of(&known, heard).state(),
                network,
                cluster_name,
            });
        }
        Ok(Page::new(rows, page.total))
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<NetworkRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.network.list.title")
            .search(["name", "bridge"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .beside()
                    .map(NetworkStanding::ALL.map(|state| (state.as_str(), state.tone()))),
            )
            .column(Column::new("bridge", ColumnType::Text).sortable())
            .column(Column::new("vlan", ColumnType::Number).sortable())
            .column(
                Column::new("audience", ColumnType::Status)
                    .map([
                        (audience::EVERYONE, Tone::Info),
                        (audience::ACCOUNTS, Tone::Neutral),
                        (audience::ADMINS, Tone::Neutral),
                    ])
                    .filter_options([audience::EVERYONE, audience::ACCOUNTS, audience::ADMINS]),
            )
            .column(Column::new("clusterName", ColumnType::Text))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        from: None,
                    }),
            )
            .action(
                Action::new("check", ActionRole::Button)
                    .screen(CHECK)
                    .params([("id", "$id")])
                    .icon("shield-check"),
            )
            .row_actions(["check", "edit", "delete"])
            .empty("vm.network.empty", Some("create"))
            .invalidate_on(["vm.network.*", "vm.node.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Networks)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, NetworkView>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let network = network::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let accounts = seen_by(call.db(), &network.id)
                .await?
                .iter()
                .map(|account| parsed(&network.id, "account", account))
                .collect::<Result<_>>()?;
            Ok(NetworkView {
                cluster: network.cluster_id.clone(),
                network,
                accounts,
            })
        })
}

pub(crate) fn create() -> FunctionDef {
    function::<NetworkCreate, network::Model>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("vm.network.create.title")
            .page(
                "main",
                ["cluster", "name", "bridge", "vlan", "audience", "accounts"],
            )
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(|call: Call<NetworkCreate>| async move {
            let params = call.params();
            let viewers = viewers(params.audience, &params.accounts)?;
            let tx = call.tx()?;
            if !call
                .require::<dyn Clusters>()?
                .exists(tx, &params.cluster)
                .await?
            {
                return Err(unknown_cluster());
            }
            let cluster = params.cluster.to_string();
            let vlan = params.vlan.map(i32::from);
            serialise(tx, &cluster).await?;
            refuse_name(tx, &cluster, &params.name, None).await?;
            refuse_bridge(tx, &cluster, &params.bridge, vlan).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = network::ActiveModel {
                id: Set(Id::generate().to_string()),
                cluster_id: Set(cluster),
                name: Set(params.name.clone()),
                bridge: Set(params.bridge.clone()),
                vlan: Set(vlan),
                audience: Set(params.audience.as_str().to_owned()),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| foreign(error, unknown_cluster))?;
            show_to(tx, &row.id, viewers).await?;
            announce(&call, "vm.network.created", &row)?;
            Ok(row)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<NetworkEdit, network::Model>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("vm.network.edit.title")
            .read(GET)
            .page(
                "main",
                ["cluster", "name", "bridge", "vlan", "audience", "accounts"],
            )
            .field("cluster")
            .readonly_if(AS_CREATED)
            .field("bridge")
            .readonly_if(AS_CREATED)
            .field("vlan")
            .readonly_if(AS_CREATED)
            .field("accounts")
            .show_if(ACCOUNTS_SHOWN)
            .required_if(ACCOUNTS_SHOWN))
        .handler(|call: Call<NetworkEdit>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let id = params.id.to_string();
            let cluster = network::Entity::find_by_id(id.clone())
                .one(tx)
                .await?
                .ok_or_else(not_found)?
                .cluster_id;
            serialise(tx, &cluster).await?;
            let before = network::Entity::find_by_id(id.clone())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(not_found)?;
            refuse_change(params, &before)?;
            let held = seen_by(tx, &id).await?;
            let viewers = match &params.accounts {
                None if params.audience == Audience::Accounts && !held.is_empty() => held.clone(),
                accounts => viewers(params.audience, accounts.as_deref().unwrap_or_default())?,
            };
            refuse_name(tx, &cluster, &params.name, Some(&id)).await?;
            let now = call.require::<dyn Clock>()?.now();
            let row = network::ActiveModel {
                id: Set(id.clone()),
                name: Set(params.name.clone()),
                audience: Set(params.audience.as_str().to_owned()),
                updated_at: Set(now),
                ..Default::default()
            }
            .update(tx)
            .await?;
            hide_from(tx, &id, held.difference(&viewers).cloned().collect()).await?;
            show_to(tx, &id, viewers.difference(&held).cloned().collect()).await?;
            announce(&call, "vm.network.updated", &row)?;
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let rows = network::Entity::find()
                .filter(network::Column::Id.is_in(ids))
                .order_by_asc(network::Column::Id)
                .lock_exclusive()
                .all(tx)
                .await?;
            let found = rows.iter().map(|row| row.id.as_str());
            let deleted = network::Entity::delete_many()
                .filter(network::Column::Id.is_in(found))
                .exec(tx)
                .await
                .map_err(|error| foreign(error, || KeelError::conflict(IN_USE)))?
                .rows_affected;
            for row in &rows {
                announce(&call, "vm.network.deleted", row)?;
            }
            Ok(Deleted { deleted })
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>("vm.network.options")
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS);
            let mut select = network::Entity::find();
            if !query.search.is_empty() {
                let pattern = format!("%{}%", escape_like(&query.search));
                select = select.filter(
                    Condition::any()
                        .add(Expr::col(network::Column::Name).ilike(pattern.as_str()))
                        .add(network::Column::Id.eq(query.search.as_str())),
                );
            }
            if let Some(cursor) = &query.cursor {
                select = select.filter(network::Column::Id.gt(cursor.as_str()));
            }
            let mut rows = select
                .order_by_asc(network::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| Choice::new(row.id, row.name))
                    .collect(),
                more,
                total: None,
            })
        })
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn refuse_change(params: &NetworkEdit, before: &network::Model) -> Result<()> {
    let cluster = params.cluster.map(|cluster| cluster.to_string());
    let changed = [
        (
            "cluster",
            cluster.is_some_and(|cluster| cluster != before.cluster_id),
        ),
        (
            "bridge",
            params
                .bridge
                .as_ref()
                .is_some_and(|bridge| *bridge != before.bridge),
        ),
        (
            "vlan",
            params
                .vlan
                .is_some_and(|vlan| vlan.map(i32::from) != before.vlan),
        ),
    ];
    match changed.into_iter().find(|(_, changed)| *changed) {
        Some((field, _)) => Err(KeelError::validation(FIXED).field(field)),
        None => Ok(()),
    }
}

fn viewers(audience: Audience, accounts: &[Id]) -> Result<BTreeSet<String>> {
    if audience != Audience::Accounts {
        return Ok(BTreeSet::new());
    }
    if accounts.is_empty() {
        return Err(KeelError::validation(NO_ACCOUNTS).field("accounts"));
    }
    Ok(accounts.iter().map(ToString::to_string).collect())
}

async fn seen_by<C: ConnectionTrait>(db: &C, network: &str) -> Result<BTreeSet<String>> {
    Ok(viewer::Entity::find()
        .filter(viewer::Column::NetworkId.eq(network))
        .all(db)
        .await?
        .into_iter()
        .map(|viewer| viewer.account_id)
        .collect())
}

async fn hide_from<C: ConnectionTrait>(
    db: &C,
    network: &str,
    accounts: BTreeSet<String>,
) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::delete_many()
        .filter(viewer::Column::NetworkId.eq(network))
        .filter(viewer::Column::AccountId.is_in(accounts))
        .exec(db)
        .await?;
    Ok(())
}

async fn show_to<C: ConnectionTrait>(
    db: &C,
    network: &str,
    accounts: BTreeSet<String>,
) -> Result<()> {
    if accounts.is_empty() {
        return Ok(());
    }
    viewer::Entity::insert_many(accounts.into_iter().map(|account| viewer::ActiveModel {
        network_id: Set(network.to_owned()),
        account_id: Set(account),
    }))
    .exec_without_returning(db)
    .await
    .map_err(|error| {
        foreign(error, || {
            KeelError::validation(UNKNOWN_ACCOUNT).field("accounts")
        })
    })?;
    Ok(())
}

async fn serialise<C: ConnectionTrait>(db: &C, cluster: &str) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        SERIALISE,
        [cluster.into()],
    ))
    .await?;
    Ok(())
}

async fn refuse_name<C: ConnectionTrait>(
    db: &C,
    cluster: &str,
    name: &str,
    except: Option<&str>,
) -> Result<()> {
    let mut select = network::Entity::find()
        .filter(network::Column::ClusterId.eq(cluster))
        .filter(network::Column::Name.eq(name));
    if let Some(id) = except {
        select = select.filter(network::Column::Id.ne(id));
    }
    match select.one(db).await? {
        Some(_) => Err(KeelError::conflict(NAME_TAKEN)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

async fn refuse_bridge<C: ConnectionTrait>(
    db: &C,
    cluster: &str,
    bridge: &str,
    vlan: Option<i32>,
) -> Result<()> {
    let same_vlan = match vlan {
        Some(vlan) => network::Column::Vlan.eq(vlan),
        None => network::Column::Vlan.is_null(),
    };
    let taken = network::Entity::find()
        .filter(network::Column::ClusterId.eq(cluster))
        .filter(network::Column::Bridge.eq(bridge))
        .filter(same_vlan)
        .one(db)
        .await?;
    match taken {
        Some(other) => Err(KeelError::conflict(BRIDGE_TAKEN)
            .field("bridge")
            .param("bridge", bridge)
            .param("name", other.name)),
        None => Ok(()),
    }
}

fn announce<P>(call: &Call<P>, kind: &str, row: &network::Model) -> Result<()> {
    call.emit_about(
        kind,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id: parsed(&row.id, "id", &row.id)?,
            account_id: None,
        },
        &json!({ "id": row.id, "name": row.name }),
    )
}

fn parsed(network: &str, member: &str, id: &str) -> Result<Id> {
    id.parse().map_err(|_| {
        KeelError::internal(ROW)
            .param("id", network)
            .param("member", member)
    })
}

fn foreign(error: DbErr, refusal: impl FnOnce() -> KeelError) -> KeelError {
    if referenced(&error).is_some() {
        refusal().source(error)
    } else {
        error.into()
    }
}

fn unknown_cluster() -> KeelError {
    KeelError::validation(UNKNOWN_CLUSTER).field("cluster")
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
