use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use keel::client::http::Uri;
use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter,
    QueryOrder, Set, SqlErr, Statement,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Caller, CallerOptions, PeerLinks, SecretCipher, Texts};
use keel::sdk::tokio;
use keel::types::{ErrorCode, is_placeholder};

use crate::bind::BindProvider;
use crate::secondary;
use crate::sync::{self, Answer, Applier};
use crate::transfer::KeyName;
use crate::tsig::{Algorithm, LINKED, MANUAL, TsigSecret};
use crate::{PRODUCT, replica};

pub(crate) const LIST: &str = "dns.primary.list";
pub(crate) const CREATE: &str = "dns.primary.create";
pub(crate) const EDIT: &str = "dns.primary.edit";
pub(crate) const APPLY: &str = "dns.primary.apply";
pub(crate) const ADD: &str = "dns.primary.add";
const PEER_CREATE: &str = "peer.create";
const PEER_PAIRED: &str = "peer.error.paired";
const ERROR_PAIRED: &str = "dns.primary.error.paired";
const ERROR_PARTLY: &str = "dns.primary.error.partly";
const ERROR_PENDING: &str = "dns.primary.error.pending";
const ERROR_REQUIRED: &str = "keel.schema.required";
const ERROR_ALONE: &str = "keel.schema.additionalProperties";
const MAX_URL: usize = 2048;
const REASON_CAP: usize = 256;
const GET: &str = "dns.primary.get";
const DELETE: &str = "dns.primary.delete";
const SYNC: &str = "dns.primary.sync";
const PEERS: &str = "dns.primary.peers";
const OPTIONS: &str = "dns.primary.options";
const FILE_PREFIX: &str = "keel-dns-primary-";
const REFUSED_KEY: &str = "key";
const FILE_SUFFIX: &str = ".conf";
const MAX_ADDRESSES: usize = 8;
const MAX_LABEL: usize = 100;
const MAX_KEY_NAME: usize = 253;
const MAX_KEY_LABEL: usize = 63;
const MAX_OPTIONS: u32 = 100;
const ERROR_PEER: &str = "dns.primary.error.peer";
const ERROR_EXISTS: &str = "dns.primary.error.exists";
const ERROR_LABEL: &str = "dns.primary.error.label";
const ERROR_ADDRESS: &str = "dns.primary.error.address";
const ERROR_ADDRESSES: &str = "dns.primary.error.addresses";
const ERROR_UNRESOLVED: &str = "dns.primary.error.unresolved";
const ERROR_LINKED: &str = "dns.primary.error.linked";
const ERROR_KEY_NAME: &str = "dns.primary.error.key_name";
const ERROR_ALGORITHM: &str = "dns.primary.error.algorithm";
const ERROR_SECRET: &str = "dns.primary.error.secret";
const ERROR_STORED: &str = "dns.primary.error.stored";
const ERROR_READ_ONLY: &str = "keel.error.token_read_only";
const SERIALISE: &str = "LOCK TABLE dns_primary IN SHARE ROW EXCLUSIVE MODE";
const LOCKED: &str = "SELECT id FROM dns_primary WHERE id = $1 FOR UPDATE";
const HOLD: &str = "dns.primary.hold";
const COUNTS: &str = "SELECT primary_id, count(*) FILTER (WHERE state <> 'held')::bigint AS served, \
     count(*) FILTER (WHERE state = 'held')::bigint AS held FROM dns_replica GROUP BY primary_id";
const SOURCES: &str = "SELECT p.id, EXISTS (SELECT 1 FROM dns_replica r \
     WHERE r.primary_id = p.id AND r.state = 'active') AS served FROM dns_primary p \
     ORDER BY p.created_at, p.id";
const INSERT_REPLICA_CHUNK: usize = 500;

pub(crate) mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_primary")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub label: String,
        pub peer_id: Option<String>,
        pub addresses: Vec<String>,
        pub key_name: Option<String>,
        pub key_algorithm: Option<String>,
        pub key_enc: Option<String>,
        pub digest: Option<String>,
        pub synced_at: Option<DateTimeUtc>,
        pub failed_at: Option<DateTimeUtc>,
        pub error: Option<String>,
        pub error_params: Option<Json>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
        pub panel: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) struct SourceKey {
    pub(crate) name: String,
    pub(crate) algorithm: Algorithm,
    pub(crate) secret: TsigSecret,
}

pub(crate) struct SourceZone {
    pub(crate) id: String,
    pub(crate) name: String,
}

pub(crate) struct Source {
    pub(crate) id: String,
    pub(crate) served: bool,
    pub(crate) key: Option<SourceKey>,
    pub(crate) addresses: Vec<IpAddr>,
    pub(crate) zones: Vec<SourceZone>,
}

impl Source {
    pub(crate) fn file(&self) -> String {
        file_of(&self.id)
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Primary",
    rename_all = "camelCase"
)]
pub(crate) struct Primary {
    id: String,
    label: String,
    peer: Option<String>,
    url: Option<String>,
    addresses: Vec<String>,
    key_name: Option<String>,
    key_algorithm: Option<String>,
    replicas: i64,
    held: i64,
    synced_at: Option<DateTime<Utc>>,
    failed_at: Option<DateTime<Utc>>,
    error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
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

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "PrimaryKey")]
struct KeyInput {
    #[schemars(length(min = 3, max = 253))]
    name: String,
    #[schemars(length(min = 1, max = 32))]
    algorithm: String,
    #[schemars(length(min = 1, max = 128), extend("x-keel" = json!({ "secret": true })))]
    secret: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PrimaryCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "options": PEERS }), "x-ui" = json!({ "control": "select" })))]
    peer: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = MAX_LABEL))]
    label: Option<String>,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags" }))
    )]
    addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<KeyInput>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PrimaryAdd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(url, length(min = 1, max = MAX_URL))]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    code: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "options": PEERS }), "x-ui" = json!({ "control": "select" })))]
    peer: Option<Id>,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend(
            "x-keel" = json!({ "check": "ip" }),
            "x-ui" = json!({ "control": "tags", "help": "dns.primary.addresses_help" })
        )
    )]
    addresses: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PrimaryEdit {
    id: Id,
    #[schemars(length(min = 1, max = MAX_LABEL))]
    label: String,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags" }))
    )]
    addresses: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<KeyInput>")]
    key: Option<Option<KeyInput>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "snake_case")]
pub(crate) enum Change {
    Pulled,
    Judged,
    Unlinked,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "PrimaryApplyKey")]
pub(crate) struct ApplyKey {
    pub(crate) name: String,
    pub(crate) algorithm: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub(crate) secret: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "PrimaryApplyZone")]
pub(crate) struct ApplyZone {
    pub(crate) name: String,
    pub(crate) serial: Option<i64>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct PrimaryApply {
    pub(crate) id: Id,
    pub(crate) change: Change,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) asked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<ApplyKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub(crate) zones: Option<Vec<ApplyZone>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 253))]
    pub(crate) panel: Option<String>,
}

fn present<'de, D>(deserializer: D) -> std::result::Result<Option<Option<KeyInput>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<KeyInput>::deserialize(deserializer).map(Some)
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Primary;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Primary>> {
        let page = fetch_page(row::Entity::find(), call, spec).await?;
        let shown = Shown::read(call, call.db()).await?;
        Ok(Page {
            data: page.data.into_iter().map(|row| shown.of(row)).collect(),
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

struct Shown {
    urls: HashMap<String, Option<String>>,
    counts: HashMap<String, (i64, i64)>,
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Shown {
    async fn read<P>(call: &Call<P>, db: &Db) -> Result<Self> {
        let urls = match call.require::<dyn PeerLinks>() {
            Ok(links) => links
                .listed(db)
                .await?
                .into_iter()
                .map(|link| (link.id.to_string(), link.url))
                .collect(),
            Err(_) => HashMap::new(),
        };
        let mut counts = HashMap::new();
        for found in db
            .query_all(Statement::from_string(DbBackend::Postgres, COUNTS))
            .await?
        {
            let id: String = found.try_get("", "primary_id")?;
            let served: i64 = found.try_get("", "served")?;
            let held: i64 = found.try_get("", "held")?;
            counts.insert(id, (served, held));
        }
        Ok(Self {
            urls,
            counts,
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    fn of(&self, row: row::Model) -> Primary {
        let (replicas, held) = self.counts.get(&row.id).copied().unwrap_or_default();
        let error = match (row.error, row.peer_id.is_some() && row.synced_at.is_none()) {
            (Some(error), _) => Some((error, row.error_params.unwrap_or_else(|| json!({})))),
            (None, true) => Some((ERROR_PENDING.to_owned(), json!({}))),
            (None, false) => None,
        };
        Primary {
            url: row
                .peer_id
                .as_ref()
                .and_then(|peer| self.urls.get(peer).cloned().flatten()),
            id: row.id,
            label: row.label,
            peer: row.peer_id,
            addresses: row.addresses,
            key_name: row.key_name,
            key_algorithm: row.key_algorithm,
            replicas,
            held,
            synced_at: row.synced_at,
            failed_at: row.failed_at,
            error: error
                .map(|(error, params)| error_text(self.texts.as_ref(), &self.lang, error, params)),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Primary>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("dns.primary.list.title")
            .search(["label"])
            .column(
                Column::new("label", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("url", ColumnType::Text))
            .column(Column::new("addresses", ColumnType::Text))
            .column(Column::new("replicas", ColumnType::Number))
            .column(Column::new("syncedAt", ColumnType::Datetime))
            .column(Column::new("error", ColumnType::Text).message())
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .action(Action::new("add", ActionRole::New).screen(ADD).icon("plus"))
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("sync", ActionRole::Button)
                    .function(SYNC)
                    .params([("id", "$id")])
                    .icon("refresh-cw"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("label".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "sync", "delete"])
            .empty("dns.primary.empty", Some("add"))
            .invalidate_on(["dns.replica.*"]))
        .default_sort("createdAt", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Primary>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = row::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            Ok(Shown::read(&call, call.db()).await?.of(row))
        })
}

pub(crate) fn hold() -> FunctionDef {
    function::<Pick, Primary>(HOLD)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .handler(|call: Call<Pick>| async move {
            let tx = call.tx()?;
            let row = locked(tx, &call.params().id.to_string())
                .await?
                .ok_or_else(not_found)?;
            Ok(Shown::read(&call, tx).await?.of(row))
        })
}

pub(crate) fn create(bind: Arc<BindProvider>) -> FunctionDef {
    function::<PrimaryCreate, Primary>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("dns.primary.create.title").page("main", ["peer", "label", "addresses"]))
        .handler(move |call: Call<PrimaryCreate>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                serialise(tx).await?;
                let cipher = call.require::<dyn SecretCipher>()?;
                let (peer, label, key) = match params.peer {
                    Some(peer) => {
                        if params.key.is_some() {
                            return Err(KeelError::validation(ERROR_LINKED).field("key"));
                        }
                        let link = offered(&call, tx, peer).await?;
                        let peer = peer.to_string();
                        let taken = row::Entity::find()
                            .filter(row::Column::PeerId.eq(peer.as_str()))
                            .one(tx)
                            .await?;
                        if taken.is_some() {
                            return Err(KeelError::validation(ERROR_EXISTS)
                                .field("peer")
                                .param("peer", peer));
                        }
                        let fallback = link.url.unwrap_or_else(|| link.instance.to_string());
                        let label = label(params.label.as_deref().unwrap_or(&fallback))?;
                        (Some(peer), label, None)
                    }
                    None => {
                        let label = label(params.label.as_deref().unwrap_or_default())?;
                        let key = match &params.key {
                            Some(key) => Some(manual_key(tx, key, None, cipher.as_ref()).await?),
                            None => None,
                        };
                        (None, label, key)
                    }
                };
                let addresses = addresses(&params.addresses)?;
                let now = call.require::<dyn Clock>()?.now();
                let taken = match (&peer, &key) {
                    (Some(peer), _) => Some(
                        KeelError::validation(ERROR_EXISTS)
                            .field("peer")
                            .param("peer", peer.as_str()),
                    ),
                    (None, Some((name, _, _))) => Some(key_name_taken(name)),
                    (None, None) => None,
                };
                let (key_name, key_algorithm, key_enc) = match key {
                    Some((name, algorithm, sealed)) => (
                        Some(name),
                        Some(algorithm.as_str().to_owned()),
                        Some(sealed),
                    ),
                    None => (None, None, None),
                };
                let row = row::ActiveModel {
                    id: Set(Id::generate().to_string()),
                    label: Set(label),
                    peer_id: Set(peer),
                    addresses: Set(addresses),
                    key_name: Set(key_name),
                    key_algorithm: Set(key_algorithm),
                    key_enc: Set(key_enc),
                    digest: Set(None),
                    synced_at: Set(None),
                    failed_at: Set(None),
                    error: Set(None),
                    error_params: Set(None),
                    created_at: Set(now),
                    updated_at: Set(now),
                    panel: Set(None),
                }
                .insert(tx)
                .await
                .map_err(|error| unique(error, taken))?;
                call.after_commit(move |ctx| async move {
                    bind.settle_replicas_after(&ctx, now, &[]).await
                });
                Ok(Shown::read(&call, tx).await?.of(row))
            }
        })
}

pub(crate) fn add() -> FunctionDef {
    function::<PrimaryAdd, Primary>(ADD)
        .kind(Kind::Form)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .ui(Form::new("dns.primary.add.title")
            .page("main", ["url", "code", "peer", "addresses"])
            .note("dns.primary.add.note")
            .field("url")
            .show_if("empty(peer)")
            .required_if("empty(peer)")
            .field("code")
            .show_if("empty(peer)")
            .required_if("empty(peer)"))
        .handler(|call: Call<PrimaryAdd>| async move { added(&call).await })
}

async fn added(call: &Call<PrimaryAdd>) -> Result<Primary> {
    let params = call.params();
    let principal = call.principal();
    if !principal.scope.admits_write() {
        return Err(KeelError::forbidden(ERROR_READ_ONLY).param("function", ADD));
    }
    let url = params
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    let code = params
        .code
        .as_ref()
        .map(|code| code.expose().trim())
        .filter(|code| !code.is_empty());
    let caller = call.require::<dyn Caller>()?;
    let options = || CallerOptions {
        request_id: Some(call.request_id().to_owned()),
        task: None,
    };
    let created = |peer: Id| {
        caller.call(
            principal.clone(),
            CREATE,
            json!({ "peer": peer, "addresses": params.addresses }),
            options(),
        )
    };
    if let Some(peer) = params.peer {
        for (field, given) in [("url", url.is_some()), ("code", code.is_some())] {
            if given {
                return Err(KeelError::validation(ERROR_ALONE).field(field));
            }
        }
        return Ok(serde_json::from_value(created(peer).await?)?);
    }
    let url = url.ok_or_else(|| KeelError::validation(ERROR_REQUIRED).field("url"))?;
    let code = code.ok_or_else(|| KeelError::validation(ERROR_REQUIRED).field("code"))?;
    let linked = caller
        .call(
            principal.clone(),
            PEER_CREATE,
            json!({ "url": url, "code": code }),
            options(),
        )
        .await
        .map_err(paired)?;
    let link: Id = linked
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| KeelError::new(ErrorCode::Internal))?;
    let shown = linked
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or(url)
        .to_owned();
    match created(link).await {
        Ok(primary) => Ok(serde_json::from_value(primary)?),
        Err(error) => {
            let texts = call.require::<dyn Texts>()?;
            let reason = reason_of(texts.as_ref(), &principal.lang, &error);
            Err(KeelError::conflict(ERROR_PARTLY)
                .param("url", shown)
                .param("reason", reason))
        }
    }
}

fn paired(error: KeelError) -> KeelError {
    if error.code() != ErrorCode::Conflict || error.key() != PEER_PAIRED {
        return error;
    }
    let instance = error.params().get("instanceId").cloned();
    let mapped = KeelError::validation(ERROR_PAIRED).field("code");
    match instance {
        Some(instance) => mapped.param("instanceId", instance),
        None => mapped,
    }
}

fn reason_of(texts: &dyn Texts, lang: &str, error: &KeelError) -> String {
    let refused = error.to_call_error();
    let (key, params) = refused
        .fields
        .into_iter()
        .find_map(|field| field.key.map(|key| (key, field.params)))
        .unwrap_or((refused.key, refused.params));
    let text = texts
        .text(lang, &key, &Value::Object(params))
        .unwrap_or(key);
    sync::cap(&text, REASON_CAP)
}

pub(crate) fn edit(bind: Arc<BindProvider>) -> FunctionDef {
    function::<PrimaryEdit, Primary>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(Form::new("dns.primary.edit.title")
            .read(GET)
            .page("main", ["label", "addresses"]))
        .handler(move |call: Call<PrimaryEdit>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let id = params.id.to_string();
                let current = locked(tx, &id).await?.ok_or_else(not_found)?;
                let label = label(&params.label)?;
                let addresses = addresses(&params.addresses)?;
                let now = call.require::<dyn Clock>()?.now();
                let mut row: row::ActiveModel = current.clone().into();
                let mut taken = None;
                match (&current.peer_id, &params.key) {
                    (Some(_), Some(_)) => {
                        return Err(KeelError::validation(ERROR_LINKED).field("key"));
                    }
                    (None, Some(Some(key))) => {
                        let cipher = call.require::<dyn SecretCipher>()?;
                        let (name, algorithm, sealed) =
                            manual_key(tx, key, Some(&id), cipher.as_ref()).await?;
                        taken = Some(key_name_taken(&name));
                        row.key_name = Set(Some(name));
                        row.key_algorithm = Set(Some(algorithm.as_str().to_owned()));
                        row.key_enc = Set(Some(sealed));
                    }
                    (None, Some(None)) => {
                        row.key_name = Set(None);
                        row.key_algorithm = Set(None);
                        row.key_enc = Set(None);
                    }
                    (_, None) => {}
                }
                row.label = Set(label);
                row.addresses = Set(addresses);
                row.updated_at = Set(now);
                let row = row.update(tx).await.map_err(|error| unique(error, taken))?;
                call.after_commit(move |ctx| async move {
                    bind.settle_replicas_after(&ctx, now, &[]).await
                });
                Ok(Shown::read(&call, tx).await?.of(row))
            }
        })
}

pub(crate) fn delete(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("ids")
        .unowned()
        .handler(move |call: Call<Batch>| {
            let bind = Arc::clone(&bind);
            async move {
                let tx = call.tx()?;
                let mut removed = Vec::new();
                for id in &call.params().ids {
                    let id = id.to_string();
                    if locked(tx, &id).await?.is_some() {
                        forget(&call, tx, &id).await?;
                        removed.push(id);
                    }
                }
                let deleted = removed.len() as u64;
                if deleted > 0 {
                    let now = call.require::<dyn Clock>()?.now();
                    call.after_commit(move |ctx| async move {
                        bind.settle_replicas_after(&ctx, now, &removed).await
                    });
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) fn sync(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Pick, Primary>(SYNC)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let bind = Arc::clone(&bind);
            async move {
                if !call.principal().scope.admits_write() {
                    return Err(KeelError::forbidden(ERROR_READ_ONLY).param("function", SYNC));
                }
                let id = call.params().id.to_string();
                let current = row::Entity::find_by_id(id.as_str())
                    .one(call.db())
                    .await?
                    .ok_or_else(not_found)?;
                let now = call.require::<dyn Clock>()?.now();
                let synced = match &current.peer_id {
                    Some(peer) => {
                        let applier = Applier::new(
                            call.require::<dyn Caller>()?,
                            call.principal().clone(),
                            call.request_id(),
                        );
                        let link = match call.require::<dyn PeerLinks>() {
                            Ok(links) => links.link(peer_id(&current.id, peer)?, call.db()).await?,
                            Err(_) => None,
                        };
                        let link = link.ok_or_else(|| {
                            KeelError::conflict(ERROR_PEER).param("peer", peer.as_str())
                        })?;
                        let behind = sync::behind(call.db(), &current.id, now).await?;
                        let fetched = sync::fetch(&link, current.digest.as_deref(), &behind).await;
                        sync::settle(call.db(), &applier, &current, fetched, now).await
                    }
                    None => Ok(()),
                };
                bind.settle_replicas_for(call.db(), call.principal(), call.request_id(), now, &[])
                    .await?;
                let texts = call.require::<dyn Texts>()?;
                synced.map_err(|error| worded(texts.as_ref(), &call.principal().lang, error))?;
                let row = row::Entity::find_by_id(id.as_str())
                    .one(call.db())
                    .await?
                    .ok_or_else(not_found)?;
                Ok(Shown::read(&call, call.db()).await?.of(row))
            }
        })
}

pub(crate) fn peers() -> FunctionDef {
    function::<OptionsQuery, Choices>(PEERS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let taken: HashSet<String> = row::Entity::find()
                .all(call.db())
                .await?
                .into_iter()
                .filter_map(|row| row.peer_id)
                .collect();
            secondary::free_links(&call, &taken).await
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
            let search = query.search.to_lowercase();
            let mut manual: Vec<Choice> = row::Entity::find()
                .filter(row::Column::PeerId.is_null())
                .order_by_asc(row::Column::Id)
                .all(call.db())
                .await?
                .into_iter()
                .map(|row| Choice::new(row.id, row.label))
                .filter(|choice| {
                    query
                        .cursor
                        .as_deref()
                        .is_none_or(|cursor| choice.value.as_str() > cursor)
                })
                .filter(|choice| choice.label.to_lowercase().contains(&search))
                .collect();
            let more = manual.len() > limit;
            manual.truncate(limit);
            Ok(Choices {
                data: manual,
                more,
                total: None,
            })
        })
}

pub(crate) fn apply(bind: Arc<BindProvider>) -> FunctionDef {
    function::<PrimaryApply, Primary>(APPLY)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .internal()
        .handler(move |call: Call<PrimaryApply>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let id = params.id.to_string();
                let current = locked(tx, &id).await?.ok_or_else(not_found)?;
                let now = call.require::<dyn Clock>()?.now();
                let mut removed = Vec::new();
                let changed = match params.change {
                    Change::Unlinked => {
                        let peer = current
                            .peer_id
                            .as_deref()
                            .ok_or_else(|| not_linked(&current.label))?;
                        let live = match call.require::<dyn PeerLinks>() {
                            Ok(links) => links
                                .listed(tx)
                                .await?
                                .iter()
                                .any(|link| link.id.to_string() == peer),
                            Err(_) => true,
                        };
                        if !live {
                            forget(&call, tx, &id).await?;
                            removed.push(id.clone());
                        }
                        !live
                    }
                    Change::Judged => {
                        let names: Vec<String> = held(tx, &id)
                            .await?
                            .into_iter()
                            .map(|row| row.name)
                            .collect();
                        replica::lock_names(tx, &names).await?;
                        let changed = rejudge(&call, tx, &id, now).await?;
                        named(tx, &current, params.panel.as_deref()).await?;
                        changed
                    }
                    Change::Pulled if current.digest != params.asked => {
                        current
                            .peer_id
                            .as_deref()
                            .ok_or_else(|| not_linked(&current.label))?;
                        false
                    }
                    Change::Pulled => {
                        current
                            .peer_id
                            .as_deref()
                            .ok_or_else(|| not_linked(&current.label))?;
                        let answer = sync::accept(
                            params.digest.as_deref(),
                            params.key.as_ref(),
                            params.zones.as_deref(),
                            None,
                        )?;
                        pulled(&call, tx, &current, answer, now).await?;
                        named(tx, &current, params.panel.as_deref()).await?;
                        true
                    }
                };
                if changed {
                    call.after_commit(move |ctx| async move {
                        bind.settle_replicas_after(&ctx, now, &removed).await
                    });
                }
                let row = row::Entity::find_by_id(id.as_str()).one(tx).await?;
                let shown = Shown::read(&call, tx).await?;
                Ok(shown.of(row.unwrap_or(current)))
            }
        })
}

pub(crate) async fn resolve(call: Call<Value>) -> Result<Before> {
    let params = call.params();
    let given = params
        .get("addresses")
        .and_then(Value::as_array)
        .is_some_and(|addresses| !addresses.is_empty());
    if given {
        return Ok(Before::Proceed);
    }
    let peer = match params.get("peer").and_then(Value::as_str) {
        Some(peer) => Some(peer.to_owned()),
        None => match params.get("id").and_then(Value::as_str) {
            Some(id) => row::Entity::find_by_id(id)
                .one(call.db())
                .await?
                .and_then(|row| row.peer_id),
            None => None,
        },
    };
    let Some(peer) = peer else {
        return Ok(Before::Proceed);
    };
    let Ok(links) = call.require::<dyn PeerLinks>() else {
        return Ok(Before::Proceed);
    };
    let url = links
        .listed(call.db())
        .await?
        .into_iter()
        .find(|link| link.id.to_string() == peer)
        .and_then(|link| link.url);
    let Some(url) = url else {
        return Ok(Before::Proceed);
    };
    let host = host_of(&url).ok_or_else(|| unresolved(&url))?;
    let found: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(address) => vec![address.to_canonical()],
        Err(_) => {
            let looked = tokio::time::timeout(
                secondary::RESOLVE_TIMEOUT,
                tokio::net::lookup_host((host.as_str(), secondary::NOTIFY_PORT)),
            )
            .await;
            match looked {
                Ok(Ok(found)) => found.map(|socket| socket.ip().to_canonical()).collect(),
                Ok(Err(error)) => {
                    return Err(unresolved(&host).param("reason", error.to_string()));
                }
                Err(_) => return Err(unresolved(&host).param("reason", "timeout")),
            }
        }
    };
    let mut kept: Vec<IpAddr> = Vec::new();
    for address in found {
        if secondary::usable(address) && !kept.contains(&address) && kept.len() < MAX_ADDRESSES {
            kept.push(address);
        }
    }
    if kept.is_empty() {
        return Err(unresolved(&host));
    }
    let kept: Vec<String> = kept.iter().map(ToString::to_string).collect();
    Ok(Before::Enrich(json!({ "addresses": kept })))
}

pub(crate) async fn labels(db: &Db) -> Result<HashMap<String, String>> {
    Ok(row::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.id.clone(), shown_name(&row)))
        .collect())
}

pub(crate) fn shown_name(row: &row::Model) -> String {
    row.panel.clone().unwrap_or_else(|| row.label.clone())
}

async fn named(tx: &Db, current: &row::Model, panel: Option<&str>) -> Result<()> {
    let panel = sync::panel_of(panel);
    if current.panel == panel {
        return Ok(());
    }
    row::Entity::update_many()
        .col_expr(row::Column::Panel, Expr::value(panel))
        .filter(row::Column::Id.eq(current.id.as_str()))
        .exec(tx)
        .await?;
    Ok(())
}

pub(crate) async fn locked<C: ConnectionTrait>(db: &C, id: &str) -> Result<Option<row::Model>> {
    let found = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            LOCKED,
            [id.into()],
        ))
        .await?;
    if found.is_none() {
        return Ok(None);
    }
    Ok(row::Entity::find_by_id(id).one(db).await?)
}

pub(crate) async fn linked_among<C: ConnectionTrait>(
    db: &C,
    ids: &[String],
) -> Result<HashSet<String>> {
    Ok(row::Entity::find()
        .filter(row::Column::Id.is_in(ids.to_vec()))
        .filter(row::Column::PeerId.is_not_null())
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect())
}

pub(crate) async fn linked(db: &Db) -> Result<Vec<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::PeerId.is_not_null())
        .order_by_asc(row::Column::CreatedAt)
        .order_by_asc(row::Column::Id)
        .all(db)
        .await?)
}

pub(crate) async fn releasable(db: &Db, id: &str) -> Result<bool> {
    let held = replica::row::Entity::find()
        .filter(replica::row::Column::PrimaryId.eq(id))
        .filter(replica::row::Column::State.eq(replica::HELD))
        .all(db)
        .await?;
    let claims: Vec<replica::Claim<'_>> = held.iter().map(claim_of).collect();
    let verdicts = replica::judge(db, id, &claims).await?;
    Ok(verdicts
        .iter()
        .zip(&held)
        .any(|(verdict, row)| verdict.error() != row.error))
}

pub(crate) async fn sources(db: &Db, cipher: &dyn SecretCipher) -> Result<Vec<Source>> {
    let rows: HashMap<String, row::Model> = row::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    let mut zones: HashMap<String, Vec<SourceZone>> = HashMap::new();
    for found in replica::row::Entity::find()
        .filter(replica::row::Column::State.ne(replica::HELD))
        .order_by_asc(replica::row::Column::Name)
        .all(db)
        .await?
    {
        if !replica::is_name(&found.name) || found.id.parse::<Id>().is_err() {
            return Err(replica::stored(&found.id));
        }
        zones.entry(found.primary_id).or_default().push(SourceZone {
            id: found.id,
            name: found.name,
        });
    }
    let mut sources = Vec::with_capacity(rows.len());
    for listed in db
        .query_all(Statement::from_string(DbBackend::Postgres, SOURCES))
        .await?
    {
        let id: String = listed.try_get("", "id")?;
        let served: bool = listed.try_get("", "served")?;
        let Some(row) = rows.get(&id) else {
            continue;
        };
        sources.push(Source {
            served,
            key: stored_key(row, cipher)?,
            addresses: stored_addresses(row)?,
            zones: zones.remove(&id).unwrap_or_default(),
            id,
        });
    }
    Ok(sources)
}

pub(crate) async fn included(db: &Db, also: &[&str]) -> Result<Vec<String>> {
    let mut included = Vec::new();
    for listed in db
        .query_all(Statement::from_string(DbBackend::Postgres, SOURCES))
        .await?
    {
        let id: String = listed.try_get("", "id")?;
        let served: bool = listed.try_get("", "served")?;
        if id.parse::<Id>().is_err() {
            return Err(stored(&id));
        }
        if served || also.contains(&id.as_str()) {
            included.push(id);
        }
    }
    Ok(included)
}

pub(crate) fn error_text(texts: &dyn Texts, lang: &str, error: String, params: Value) -> String {
    let mut params = params;
    if let Some(text) = params
        .as_object()
        .and_then(|own| relayed(texts, lang, &error, own))
        .map(|(_, text)| text)
    {
        params[REFUSED_KEY] = Value::String(text);
    }
    texts.text(lang, &error, &params).unwrap_or(error)
}

pub(crate) fn relayed<'a>(
    texts: &dyn Texts,
    lang: &str,
    error: &str,
    params: &'a Map<String, Value>,
) -> Option<(&'a str, String)> {
    if error != sync::ERROR_REFUSED {
        return None;
    }
    let key = params
        .get(REFUSED_KEY)?
        .as_str()
        .filter(|key| *key != sync::ERROR_REFUSED)?;
    let text = texts.text(lang, key, &Value::Object(params.clone()))?;
    filled(&text).then_some((key, text))
}

fn filled(text: &str) -> bool {
    !text.split('{').skip(1).any(|after| {
        after
            .split_once('}')
            .is_some_and(|(name, _)| is_placeholder(name))
    })
}

fn worded(texts: &dyn Texts, lang: &str, error: KeelError) -> KeelError {
    match relayed(texts, lang, error.key(), error.params()).map(|(_, text)| text) {
        Some(text) => error.param(REFUSED_KEY, text),
        None => error,
    }
}

pub(crate) fn file_of(id: &str) -> String {
    format!("{FILE_PREFIX}{}{FILE_SUFFIX}", id.to_ascii_lowercase())
}

pub(crate) fn stored(id: &str) -> KeelError {
    KeelError::internal(ERROR_STORED).param("id", id)
}

async fn pulled(
    call: &Call<PrimaryApply>,
    tx: &Db,
    current: &row::Model,
    answer: Answer,
    now: DateTime<Utc>,
) -> Result<()> {
    let Some(full) = answer.full else {
        return Ok(());
    };
    let listed: Vec<String> = full.zones.iter().map(|(name, _)| name.clone()).collect();
    replica::lock_names(tx, &listed).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let sealed = full.secret.seal(cipher.as_ref())?;
    row::Entity::update_many()
        .col_expr(row::Column::KeyName, Expr::value(full.key.as_str()))
        .col_expr(
            row::Column::KeyAlgorithm,
            Expr::value(Algorithm::HmacSha256.as_str()),
        )
        .col_expr(row::Column::KeyEnc, Expr::value(sealed))
        .col_expr(row::Column::Digest, Expr::value(answer.digest))
        .col_expr(row::Column::UpdatedAt, Expr::value(now))
        .filter(row::Column::Id.eq(current.id.as_str()))
        .exec(tx)
        .await
        .map_err(|error| unique(error, Some(key_name_taken(full.key.as_str()))))?;
    let existing: HashMap<String, replica::row::Model> = replica::row::Entity::find()
        .filter(replica::row::Column::PrimaryId.eq(current.id.as_str()))
        .all(tx)
        .await?
        .into_iter()
        .map(|row| (row.name.clone(), row))
        .collect();
    let listed: HashMap<&str, Option<i64>> = full
        .zones
        .iter()
        .map(|(name, serial)| (name.as_str(), *serial))
        .collect();
    let gone: Vec<&replica::row::Model> = existing
        .values()
        .filter(|row| !listed.contains_key(row.name.as_str()))
        .collect();
    if !gone.is_empty() {
        replica::row::Entity::delete_many()
            .filter(replica::row::Column::Id.is_in(gone.iter().map(|row| row.id.clone())))
            .exec(tx)
            .await?;
        for row in &gone {
            replica::announce(call, replica::DELETED, row)?;
        }
    }
    for (name, serial) in &full.zones {
        if let Some(row) = existing.get(name)
            && row.serial != *serial
        {
            replica::row::Entity::update_many()
                .col_expr(replica::row::Column::Serial, Expr::value(*serial))
                .col_expr(replica::row::Column::UpdatedAt, Expr::value(now))
                .filter(replica::row::Column::Id.eq(row.id.as_str()))
                .exec(tx)
                .await?;
            let mut updated = row.clone();
            updated.serial = *serial;
            replica::announce(call, replica::UPDATED, &updated)?;
        }
    }
    let fresh: Vec<(String, String, Option<i64>)> = full
        .zones
        .iter()
        .filter(|(name, _)| !existing.contains_key(name))
        .map(|(name, serial)| (Id::generate().to_string(), name.clone(), *serial))
        .collect();
    let claims: Vec<replica::Claim<'_>> = fresh
        .iter()
        .map(|(id, name, _)| replica::Claim {
            name,
            created_at: now,
            id,
        })
        .collect();
    let verdicts = replica::judge(tx, &current.id, &claims).await?;
    let models: Vec<replica::row::Model> = fresh
        .iter()
        .zip(verdicts)
        .map(|((id, name, serial), verdict)| replica::row::Model {
            id: id.clone(),
            primary_id: current.id.clone(),
            name: name.clone(),
            serial: *serial,
            loaded: None,
            behind_since: None,
            state: verdict.state().to_owned(),
            error: verdict.error(),
            created_at: now,
            updated_at: now,
        })
        .collect();
    for chunk in models.chunks(INSERT_REPLICA_CHUNK) {
        replica::row::Entity::insert_many(
            chunk.iter().cloned().map(replica::row::ActiveModel::from),
        )
        .exec(tx)
        .await?;
    }
    for model in &models {
        replica::announce(call, replica::CREATED, model)?;
    }
    rejudge(call, tx, &current.id, now).await?;
    Ok(())
}

async fn rejudge(
    call: &Call<PrimaryApply>,
    tx: &Db,
    primary: &str,
    now: DateTime<Utc>,
) -> Result<bool> {
    let held = held(tx, primary).await?;
    if held.is_empty() {
        return Ok(false);
    }
    let claims: Vec<replica::Claim<'_>> = held.iter().map(claim_of).collect();
    let verdicts = replica::judge(tx, primary, &claims).await?;
    let mut changed = false;
    for (row, verdict) in held.iter().zip(verdicts) {
        let error = verdict.error();
        if verdict.state() == row.state && error == row.error {
            continue;
        }
        replica::row::Entity::update_many()
            .col_expr(replica::row::Column::State, Expr::value(verdict.state()))
            .col_expr(replica::row::Column::Error, Expr::value(error.clone()))
            .col_expr(replica::row::Column::UpdatedAt, Expr::value(now))
            .filter(replica::row::Column::Id.eq(row.id.as_str()))
            .filter(replica::row::Column::State.eq(replica::HELD))
            .exec(tx)
            .await?;
        let mut updated = row.clone();
        verdict.state().clone_into(&mut updated.state);
        updated.error = error;
        replica::announce(call, replica::UPDATED, &updated)?;
        changed = true;
    }
    Ok(changed)
}

async fn held(tx: &Db, primary: &str) -> Result<Vec<replica::row::Model>> {
    Ok(replica::row::Entity::find()
        .filter(replica::row::Column::PrimaryId.eq(primary))
        .filter(replica::row::Column::State.eq(replica::HELD))
        .order_by_asc(replica::row::Column::CreatedAt)
        .order_by_asc(replica::row::Column::Id)
        .all(tx)
        .await?)
}

async fn forget<P>(call: &Call<P>, tx: &Db, id: &str) -> Result<()> {
    drop_replicas(call, tx, id).await?;
    row::Entity::delete_by_id(id).exec(tx).await?;
    Ok(())
}

async fn drop_replicas<P>(call: &Call<P>, tx: &Db, id: &str) -> Result<()> {
    let replicas = replica::row::Entity::find()
        .filter(replica::row::Column::PrimaryId.eq(id))
        .order_by_asc(replica::row::Column::Name)
        .all(tx)
        .await?;
    replica::row::Entity::delete_many()
        .filter(replica::row::Column::PrimaryId.eq(id))
        .exec(tx)
        .await?;
    for row in &replicas {
        replica::announce(call, replica::DELETED, row)?;
    }
    Ok(())
}

fn claim_of(row: &replica::row::Model) -> replica::Claim<'_> {
    replica::Claim {
        name: &row.name,
        created_at: row.created_at,
        id: &row.id,
    }
}

async fn manual_key(
    tx: &Db,
    key: &KeyInput,
    except: Option<&str>,
    cipher: &dyn SecretCipher,
) -> Result<(String, Algorithm, String)> {
    let name = key.name.to_ascii_lowercase();
    let mut taken = row::Entity::find().filter(row::Column::KeyName.eq(name.as_str()));
    if let Some(id) = except {
        taken = taken.filter(row::Column::Id.ne(id));
    }
    if !is_key_name(&name) || taken.one(tx).await?.is_some() {
        return Err(key_name_taken(&name));
    }
    let algorithm = Algorithm::parse(&key.algorithm).ok_or_else(|| {
        KeelError::validation(ERROR_ALGORITHM)
            .field("key.algorithm")
            .param("algorithm", key.algorithm.as_str())
    })?;
    let secret = TsigSecret::decode(&key.secret, &MANUAL)
        .ok_or_else(|| KeelError::validation(ERROR_SECRET).field("key.secret"))?;
    Ok((name, algorithm, secret.seal(cipher)?))
}

async fn offered<P>(call: &Call<P>, db: &Db, peer: Id) -> Result<keel::sdk::system::ListedLink> {
    let refused = || {
        KeelError::validation(ERROR_PEER)
            .field("peer")
            .param("peer", peer.to_string())
    };
    let links = call.require::<dyn PeerLinks>().map_err(|_| refused())?;
    links
        .listed(db)
        .await?
        .into_iter()
        .find(|link| link.id == peer && link.products.iter().any(|product| product == PRODUCT))
        .ok_or_else(refused)
}

async fn serialise<C: ConnectionTrait>(tx: &C) -> Result<()> {
    tx.execute(Statement::from_string(DbBackend::Postgres, SERIALISE))
        .await?;
    Ok(())
}

pub(crate) fn is_key_name(name: &str) -> bool {
    name.len() <= MAX_KEY_NAME
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= MAX_KEY_LABEL
                && label.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'_')
                })
        })
}

fn key_name_taken(name: &str) -> KeelError {
    KeelError::validation(ERROR_KEY_NAME)
        .field("key.name")
        .param("name", name)
}

fn unique(error: DbErr, refusal: Option<KeelError>) -> KeelError {
    match (error.sql_err(), refusal) {
        (Some(SqlErr::UniqueConstraintViolation(_)), Some(refusal)) => refusal.source(error),
        _ => error.into(),
    }
}

fn label(given: &str) -> Result<String> {
    let label: String = given.trim().chars().take(MAX_LABEL).collect();
    if label.is_empty() || label.chars().any(char::is_control) {
        return Err(KeelError::validation(ERROR_LABEL).field("label"));
    }
    Ok(label)
}

pub(crate) fn addresses(given: &[String]) -> Result<Vec<String>> {
    if given.is_empty() {
        return Err(KeelError::validation(ERROR_ADDRESSES).field("addresses"));
    }
    let mut kept: Vec<IpAddr> = Vec::with_capacity(given.len());
    for (index, text) in given.iter().enumerate() {
        let refused = || {
            KeelError::validation(ERROR_ADDRESS)
                .field(format!("addresses[{index}]"))
                .param("address", text.as_str())
        };
        let address = text
            .parse::<IpAddr>()
            .map_err(|_| refused())?
            .to_canonical();
        if index >= MAX_ADDRESSES || !secondary::usable(address) || kept.contains(&address) {
            return Err(refused());
        }
        kept.push(address);
    }
    Ok(kept.iter().map(ToString::to_string).collect())
}

fn stored_key(row: &row::Model, cipher: &dyn SecretCipher) -> Result<Option<SourceKey>> {
    let (Some(name), Some(algorithm), Some(sealed)) =
        (&row.key_name, &row.key_algorithm, &row.key_enc)
    else {
        return Ok(None);
    };
    let algorithm = Algorithm::parse(algorithm).ok_or_else(|| stored(&row.id))?;
    let (named, size) = if row.peer_id.is_some() {
        (
            name.parse::<KeyName>().is_ok() && algorithm == Algorithm::HmacSha256,
            LINKED,
        )
    } else {
        (is_key_name(name), MANUAL)
    };
    if !named {
        return Err(stored(&row.id));
    }
    let secret = TsigSecret::open_within(cipher, sealed, &size, || stored(&row.id))?;
    Ok(Some(SourceKey {
        name: name.clone(),
        algorithm,
        secret,
    }))
}

fn stored_addresses(row: &row::Model) -> Result<Vec<IpAddr>> {
    let mut addresses = Vec::with_capacity(row.addresses.len());
    for text in &row.addresses {
        let address: IpAddr = text.parse().map_err(|_| stored(&row.id))?;
        if !secondary::usable(address) || addresses.contains(&address) {
            return Err(stored(&row.id));
        }
        addresses.push(address);
    }
    if addresses.is_empty() || addresses.len() > MAX_ADDRESSES || row.id.parse::<Id>().is_err() {
        return Err(stored(&row.id));
    }
    Ok(addresses)
}

fn host_of(url: &str) -> Option<String> {
    let uri: Uri = url.parse().ok()?;
    let host = uri.host()?;
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn peer_id(primary: &str, peer: &str) -> Result<Id> {
    peer.parse().map_err(|_| stored(primary))
}

fn unresolved(name: &str) -> KeelError {
    KeelError::validation(ERROR_UNRESOLVED)
        .field("addresses")
        .param("name", name)
}

fn not_linked(label: &str) -> KeelError {
    KeelError::conflict(ERROR_PEER).param("peer", label)
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_trimmed_and_bounded_and_an_address_is_parsed_once() {
        assert_eq!(label("  edge  ").expect("a label"), "edge");
        assert_eq!(label(&"x".repeat(150)).expect("a label").len(), 100);
        assert_eq!(label("").expect_err("empty").key(), ERROR_LABEL);
        assert_eq!(label("a\nb").expect_err("control").key(), ERROR_LABEL);
        assert_eq!(
            addresses(&["::ffff:203.0.113.5".to_owned(), "2001:DB8::5".to_owned()])
                .expect("usable"),
            ["203.0.113.5", "2001:db8::5"]
        );
        assert_eq!(addresses(&[]).expect_err("none").key(), ERROR_ADDRESSES);
        let local = addresses(&["127.0.0.1".to_owned()]).expect_err("loopback");
        assert_eq!(local.field_path(), Some("addresses[0]"));
        assert_eq!(
            host_of("https://[2001:DB8::5]:8443/keel").as_deref(),
            Some("2001:db8::5")
        );
        assert_eq!(
            host_of("https://Panel.Example:8443").as_deref(),
            Some("panel.example")
        );
        assert_eq!(
            file_of("01J9Q3W6B1R8N5X2K4T7M0V9Z3"),
            "keel-dns-primary-01j9q3w6b1r8n5x2k4t7m0v9z3.conf"
        );
    }

    #[test]
    fn a_manual_key_name_is_one_label_or_more_of_lower_case_letters_digits_hyphens_and_underscores()
    {
        for good in ["xfr", "transfer-key", "transfer_key.example", "a1.b2.c3"] {
            assert!(is_key_name(good), "{good}");
        }
        let longest = [
            "x".repeat(63),
            "y".repeat(63),
            "z".repeat(63),
            "w".repeat(61),
        ]
        .join(".");
        assert_eq!(longest.len(), MAX_KEY_NAME);
        assert!(is_key_name(&longest));
        assert!(!is_key_name(&format!("{longest}w")));
        for bad in [
            "",
            "Xfr",
            "a..b",
            ".xfr",
            "xfr.",
            "x\"y",
            "x y",
            "x;y",
            "x{y",
            &"x".repeat(64),
        ] {
            assert!(!is_key_name(bad), "{bad}");
        }
    }

    struct Words(&'static [(&'static str, &'static str)]);

    impl Texts for Words {
        fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
            let (_, text) = self.0.iter().find(|(known, _)| *known == key)?;
            let params = params.as_object()?;
            Some(params.iter().fold(
                (*text).to_owned(),
                |text, (name, value)| match value.as_str() {
                    Some(value) => text.replace(&format!("{{{name}}}"), value),
                    None => text,
                },
            ))
        }
    }

    #[test]
    fn a_refusal_of_the_primary_is_worded_only_by_a_known_text_that_is_filled_completely() {
        let texts = Words(&[
            (sync::ERROR_REFUSED, "refused: {key}"),
            ("a.error.scope", "no scope for {function}"),
            ("a.error.link", "the link {peer} is gone"),
        ]);
        for (key, relays, shown) in [
            (
                "a.error.scope",
                true,
                "refused: no scope for dns.secondary.pull",
            ),
            ("a.error.link", false, "refused: a.error.link"),
            ("a.error.unheard", false, "refused: a.error.unheard"),
        ] {
            let params = json!({ "key": key, "function": "dns.secondary.pull" });
            let refused = || sync::ERROR_REFUSED.to_owned();
            assert_eq!(
                error_text(&texts, "en", refused(), params.clone()),
                shown,
                "{key}"
            );
            let own = params.as_object().expect("an object");
            assert_eq!(
                relayed(&texts, "en", sync::ERROR_REFUSED, own).map(|(key, _)| key),
                relays.then_some(key)
            );
            let error = KeelError::peer(sync::ERROR_REFUSED)
                .param("key", key)
                .param("function", "dns.secondary.pull");
            let worded = worded(&texts, "en", error);
            assert_eq!(
                worded.params()["key"] == json!(key),
                !relays,
                "{:?}",
                worded.params()
            );
        }
    }

    #[test]
    fn a_link_that_cannot_be_followed_fills_its_message() {
        let text = include_str!("../i18n/en.json");
        let unread = peer_id("01J9Q3W6B1R8N5X2K4T7M0V9Z3", "nobody").expect_err("not an id");
        for error in [unread, not_linked("edge")] {
            assert_eq!(
                keel_testkit::unfilled(text, error.key(), error.params()),
                Some(Vec::new()),
                "{error:?}"
            );
        }
    }
}
