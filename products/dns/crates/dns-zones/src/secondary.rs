use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use keel::client::http::Uri;
use keel::prelude::*;
use keel::sdk::chrono::{self, DateTime, Utc};
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, Set, Statement,
};
use keel::sdk::system::{Features, ListedLink, PeerLinks, SecretCipher, Texts};
use keel::sdk::tokio::sync::watch;
use keel::sdk::tokio::time::Instant;
use keel::sdk::{serde_json, tokio};
use keel::types::{Check, Scope, Via};
use sha2::{Digest, Sha256};

use crate::api::RecordLine;
use crate::bind::BindProvider;
use crate::config::DnsConfig;
use crate::questions::Woken;
use crate::transfer::{KeyName, Transfers};
use crate::tsig::{ALGORITHM, TsigSecret, hex};
use crate::{PRODUCT, replica, zone};

pub(crate) const FEATURE: &str = "dns.secondary";
pub(crate) const MODULE: &str = "dns";
pub(crate) const LIST: &str = "dns.secondary.list";
pub(crate) const CREATE: &str = "dns.secondary.create";
pub(crate) const EDIT: &str = "dns.secondary.edit";
pub(crate) const ADD: &str = "dns.secondary.add";
pub(crate) const ADOPT: &str = "dns.secondary.adopt";
const GET: &str = "dns.secondary.get";
const PAIR_CODE: &str = "dns.secondary.pair_code";
const ROTATE: &str = "dns.secondary.rotate";
const DELETE: &str = "dns.secondary.delete";
const PULL: &str = "dns.secondary.pull";
const PEERS: &str = "dns.secondary.peers";
const PEER_PAIR_CODE: &str = "peer.pair_code";
const ACTIVE: &str = "active";
const REMOVING: &str = "removing";
const MAX_ADDRESSES: usize = 8;
const MAX_ZONES: usize = 10_000;
pub(crate) const MAX_BEHIND: usize = 100;
pub(crate) const WAIT_MAX: u32 = 25;
const MAX_OPTIONS: u32 = 100;
const TTL_MIN: u32 = 60;
const TTL_MAX: u32 = 86_400;
pub(crate) const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);
const LINK_TIMEOUT: Duration = Duration::from_secs(5);
const INVITE_KEPT: chrono::Duration = chrono::Duration::days(1);
pub(crate) const NOTIFY_PORT: u16 = 53;
const ERROR_PEER: &str = "dns.secondary.error.peer";
const ERROR_EXISTS: &str = "dns.secondary.error.exists";
const ERROR_NAMESERVER: &str = "dns.secondary.error.nameserver";
pub(crate) const ERROR_UNRESOLVED: &str = "dns.secondary.error.unresolved";
const ERROR_NO_ADDRESS: &str = "dns.secondary.error.no_address";
const ERROR_ADDRESS: &str = "dns.secondary.error.address";
const ERROR_LINK: &str = "dns.secondary.error.link";
const ERROR_UNKNOWN: &str = "dns.secondary.error.unknown";
const ERROR_TOO_MANY: &str = "dns.secondary.error.too_many";
const ERROR_STORED: &str = "dns.secondary.error.stored";
const ERROR_BEHIND: &str = "dns.secondary.error.behind";
const ERROR_ZONE: &str = "dns.secondary.error.zone";
const ERROR_PENDING: &str = "dns.secondary.error.pending";
const ERROR_ALONE: &str = "keel.schema.additionalProperties";
const ADDRESS_UNSET: &str = "dns.secondary.address_unset";
const NOTE_WAITING: &str = "dns.secondary.note.waiting";
const NOTE_USED: &str = "dns.secondary.note.used";
const NOTE_UNADDRESSED: &str = "dns.secondary.note.unaddressed";
const CREATED: &str = "dns.secondary.created";
const PEER_CREATED: &str = "peer.created";
const SUBJECT: &str = "dns.secondary";
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";
const ERROR_PAGE: &str = "keel.error.list.page";
const ERROR_PAGE_SIZE: &str = "keel.error.list.page_size";
pub(crate) const MAX_RECORDS: u32 = 200;
const PANEL_MAX: usize = 253;
const SHELL_URL: &str = "auth.shell_url";
const APEX: &str = "@";
const SOA: &str = "SOA";
const NS: &str = "NS";
const SERIALISE: &str = "LOCK TABLE dns_secondary IN SHARE ROW EXCLUSIVE MODE";
const PULLED: &str = "SELECT s.id, s.key_enc, \
     (SELECT coalesce(json_agg(json_build_array(z.name, z.serial)), '[]'::json) FROM \
     (SELECT name, CASE WHEN state = 'active' THEN serial END AS serial FROM dns_zone \
     WHERE kind = 'primary' AND (served OR transfer_serial IS NOT NULL) AND NOT suspended \
     LIMIT $2) z) AS zones \
     FROM dns_secondary s WHERE s.peer_id = $1 AND s.state = 'active'";
const STAMP: &str = "UPDATE dns_secondary SET seen_at = $2, behind = $3 WHERE id = $1";
const SEEN: &str = "UPDATE dns_secondary SET seen_at = $2 WHERE id = $1";
const TAKE_INVITE: &str = "DELETE FROM dns_secondary_invite WHERE code_id = $1 RETURNING id";
const DROP_INVITES: &str = "DELETE FROM dns_secondary_invite WHERE used_by = $1 OR code_id = $2";
const PRUNE_INVITES: &str = "DELETE FROM dns_secondary_invite WHERE id = ANY($1)";
const UNADDRESSED: &str = "UPDATE dns_secondary_invite SET used_by = $2, \
     error = CASE WHEN used_by IS NOT DISTINCT FROM $2 THEN $3 END \
     WHERE id = $1 AND (used_by IS DISTINCT FROM $2 OR error IS DISTINCT FROM $3)";

pub(crate) mod row {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_secondary")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub peer_id: String,
        pub nameserver: String,
        pub addresses: Vec<String>,
        pub key_enc: String,
        pub state: String,
        pub seen_at: Option<DateTimeUtc>,
        pub behind: Vec<String>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) mod invite {
    use keel::sdk::sea_orm;
    use keel::sdk::sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "dns_secondary_invite")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub code_id: String,
        pub expires_at: DateTimeUtc,
        pub created_by: String,
        pub created_at: DateTimeUtc,
        pub used_by: Option<String>,
        pub error: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone)]
pub(crate) struct Server {
    pub(crate) id: String,
    pub(crate) key: KeyName,
    pub(crate) nameserver: String,
    pub(crate) addresses: Vec<IpAddr>,
    pub(crate) active: bool,
    pub(crate) sealed: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "Secondary",
    rename_all = "camelCase"
)]
struct Secondary {
    id: String,
    peer: String,
    url: Option<String>,
    panel: String,
    nameserver: String,
    addresses: Vec<String>,
    state: String,
    seen_at: Option<DateTime<Utc>>,
    behind: Vec<String>,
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
#[schemars(crate = "keel::sdk::schemars")]
struct CodeIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = TTL_MIN, max = TTL_MAX),
        extend("x-ui" = json!({ "unlimited": false }))
    )]
    ttl: Option<u32>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Code {
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    code: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SecondaryCreate {
    #[schemars(extend("x-keel" = json!({ "options": PEERS }), "x-ui" = json!({ "control": "select" })))]
    peer: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    nameserver: Option<String>,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags" }))
    )]
    addresses: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SecondaryEdit {
    id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    nameserver: Option<String>,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend("x-keel" = json!({ "check": "ip" }), "x-ui" = json!({ "control": "tags" }))
    )]
    addresses: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SecondaryAdd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend(
        "x-keel" = json!({ "options": PEERS }),
        "x-ui" = json!({ "control": "select", "help": "dns.secondary.peer_help" })
    ))]
    peer: Option<Id>,
    #[serde(default)]
    #[schemars(
        length(max = MAX_ADDRESSES),
        extend(
            "x-keel" = json!({ "check": "ip" }),
            "x-ui" = json!({ "control": "tags", "help": "dns.secondary.addresses_help" })
        )
    )]
    addresses: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "SecondaryAdded",
    rename_all = "camelCase"
)]
struct Added {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    valid_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<Secondary>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Issued {
    id: Id,
    code: String,
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SecondaryAdopt {
    peer: Id,
    #[schemars(
        length(min = 1, max = MAX_ADDRESSES),
        extend("x-keel" = json!({ "check": "ip" }))
    )]
    addresses: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "SecondaryAdopted")]
struct Adopted {
    server: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PullRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 64, max = 64), pattern(r"^[0-9a-f]{64}$"))]
    digest: Option<String>,
    #[serde(default)]
    #[schemars(length(max = MAX_BEHIND), extend("x-keel" = json!({ "check": "domain" })))]
    behind: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    records: Option<PullRecords>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = WAIT_MAX))]
    wait: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct PullRecords {
    #[schemars(length(min = 1, max = 253))]
    pub(crate) zone: String,
    #[schemars(range(min = 1))]
    pub(crate) page: u32,
    #[schemars(range(min = 1, max = MAX_RECORDS))]
    pub(crate) page_size: u32,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pulled {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<PulledKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zones: Option<Vec<PulledZone>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    records: Option<PulledRecords>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    panel: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct PulledRecords {
    pub(crate) zone: String,
    pub(crate) serial: Option<i64>,
    pub(crate) total: u64,
    pub(crate) data: Vec<PulledRecord>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct PulledRecord {
    pub(crate) name: String,
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) value: String,
    pub(crate) ttl: i64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PulledKey {
    name: String,
    algorithm: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    secret: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct PulledZone {
    name: String,
    serial: Option<i64>,
}

struct Current {
    id: String,
    key: KeyName,
    secret: TsigSecret,
    zones: Vec<(String, Option<i64>)>,
    digest: String,
}

impl Current {
    fn into_digest(self) -> String {
        self.digest
    }

    fn answer(self, held: Option<&str>, panel: Option<String>) -> Pulled {
        if held == Some(self.digest.as_str()) {
            return unchanged(self.digest, panel);
        }
        Pulled {
            digest: Some(self.digest),
            key: Some(PulledKey {
                name: self.key.as_str().to_owned(),
                algorithm: ALGORITHM.to_owned(),
                secret: self.secret.text(),
            }),
            zones: Some(
                self.zones
                    .into_iter()
                    .map(|(name, serial)| PulledZone { name, serial })
                    .collect(),
            ),
            records: None,
            panel,
        }
    }
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Secondary;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Secondary>> {
        let page = fetch_page(row::Entity::find(), call, spec).await?;
        let links = links(call, call.db()).await?;
        let mut notes = page.notes;
        notes.extend(invite_notes(call, &links).await?);
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|row| shown(row, &links))
                .collect(),
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes,
            footer: page.footer,
        })
    }
}

async fn invite_notes(
    call: &Call<ListQuery>,
    links: &HashMap<String, ListedLink>,
) -> Result<Vec<String>> {
    let invites = invites(call.db()).await?;
    if invites.is_empty() {
        return Ok(Vec::new());
    }
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let now = call.require::<dyn Clock>()?.now();
    let tz = call.tz();
    let at = |moment: DateTime<Utc>| moment.with_timezone(&tz).format(TIME_FORMAT).to_string();
    let mut notes = Vec::new();
    for invite in invites {
        let used = match &invite.used_by {
            Some(link) => match links.get(link) {
                Some(link) => Some(link),
                None => continue,
            },
            None => links.values().find(|link| {
                link.code
                    .is_some_and(|code| code.to_string() == invite.code_id)
            }),
        };
        let note = match (used, invite.error.as_deref()) {
            (Some(link), Some(ERROR_UNRESOLVED)) => say(
                texts.as_ref(),
                lang,
                NOTE_UNADDRESSED,
                json!({ "panel": link_panel(link) }),
            ),
            (Some(link), _) => say(
                texts.as_ref(),
                lang,
                NOTE_USED,
                json!({ "panel": link_panel(link) }),
            ),
            (None, _) if invite.expires_at > now => say(
                texts.as_ref(),
                lang,
                NOTE_WAITING,
                json!({ "time": at(invite.created_at), "until": at(invite.expires_at) }),
            ),
            (None, _) => continue,
        };
        notes.push(note);
    }
    Ok(notes)
}

fn say(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Secondary>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(List::new("dns.secondary.list.title")
            .column(
                Column::new("panel", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .primary(),
            )
            .column(Column::new("addresses", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([(ACTIVE, Tone::Success), (REMOVING, Tone::Neutral)])
                    .filter_options([ACTIVE, REMOVING]),
            )
            .column(Column::new("seenAt", ColumnType::Datetime))
            .column(Column::new("createdAt", ColumnType::Datetime).sortable())
            .action(Action::new("add", ActionRole::New).screen(ADD).icon("plus"))
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .default()
                    .hidden_if("state != 'active'"),
            )
            .action(
                Action::new("rotate", ActionRole::Button)
                    .function(ROTATE)
                    .params([("id", "$id")])
                    .confirm()
                    .hidden_if("state != 'active'"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("panel".to_owned()),
                        input: Some(ConfirmInput::Count),
                    }),
            )
            .row_actions(["edit", "rotate", "delete"])
            .empty("dns.secondary.empty", Some("add"))
            .invalidate_on(["dns.secondary.*", PEER_CREATED]))
        .default_sort("createdAt", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Secondary>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = row::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(not_found)?;
            let links = links(&call, call.db()).await?;
            Ok(shown(row, &links))
        })
}

pub(crate) fn pair_code() -> FunctionDef {
    function::<CodeIssue, Code>(PAIR_CODE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.secondary.pair_code.title").page("main", ["ttl"]))
        .handler(|call: Call<CodeIssue>| async move {
            let mut grant = json!({ "scopes": [PULL], "level": "service", "onBehalf": false });
            if let Some(ttl) = call.params().ttl {
                grant["ttl"] = json!(ttl);
            }
            let issued = call.invoke(PEER_PAIR_CODE, grant).await?;
            Ok(serde_json::from_value::<Code>(issued)?)
        })
}

pub(crate) fn create(bind: Arc<BindProvider>) -> FunctionDef {
    function::<SecondaryCreate, Secondary>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.secondary.create.title").page("main", ["peer", "addresses"]))
        .handler(move |call: Call<SecondaryCreate>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                serialise(tx).await?;
                let links = offered(&call, tx, params.peer).await?;
                let peer = params.peer.to_string();
                if taken(tx, &peer).await? {
                    return Err(KeelError::validation(ERROR_EXISTS)
                        .field("peer")
                        .param("peer", peer));
                }
                let config = call.config::<DnsConfig>()?;
                let nameserver = match given(params.nameserver.as_deref()) {
                    Some(name) => nameserver(tx, &config, name, None).await?,
                    None => String::new(),
                };
                let addresses = addresses_of(&nameserver, &params.addresses)?;
                let code = links.get(&peer).and_then(|link| link.code);
                let row = insert_server(&call, tx, peer, nameserver, addresses, code).await?;
                call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                Ok(shown(row, &links))
            }
        })
}

pub(crate) fn add(bind: Arc<BindProvider>) -> FunctionDef {
    function::<SecondaryAdd, Added>(ADD)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .ui(Form::new("dns.secondary.add.title")
            .page("main", ["peer", "addresses"])
            .note("dns.secondary.add.note")
            .field("addresses")
            .show_if("!empty(peer)"))
        .handler(move |call: Call<SecondaryAdd>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let Some(peer) = params.peer else {
                    if !params.addresses.is_empty() {
                        return Err(KeelError::validation(ERROR_ALONE).field("addresses"));
                    }
                    return issue(&call).await;
                };
                let tx = call.tx()?;
                serialise(tx).await?;
                let links = offered(&call, tx, peer).await?;
                let peer = peer.to_string();
                if taken(tx, &peer).await? {
                    return Err(KeelError::validation(ERROR_EXISTS)
                        .field("peer")
                        .param("peer", peer));
                }
                let addresses = addresses_of("", &params.addresses)?;
                let code = links.get(&peer).and_then(|link| link.code);
                let row = insert_server(&call, tx, peer, String::new(), addresses, code).await?;
                call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                Ok(Added {
                    address: None,
                    code: None,
                    valid_until: None,
                    expires_at: None,
                    server: Some(shown(row, &links)),
                })
            }
        })
}

async fn issue(call: &Call<SecondaryAdd>) -> Result<Added> {
    let grant = json!({ "scopes": [PULL], "level": "service", "onBehalf": false });
    let issued: Issued = serde_json::from_value(call.invoke(PEER_PAIR_CODE, grant).await?)?;
    let now = call.require::<dyn Clock>()?.now();
    invite::ActiveModel {
        id: Set(Id::generate().to_string()),
        code_id: Set(issued.id.to_string()),
        expires_at: Set(issued.expires_at),
        created_by: Set(call.principal().id.to_string()),
        created_at: Set(now),
        used_by: Set(None),
        error: Set(None),
    }
    .insert(call.tx()?)
    .await?;
    let address = match shell_url(call).await? {
        Some(url) => url,
        None => say(
            call.require::<dyn Texts>()?.as_ref(),
            &call.principal().lang,
            ADDRESS_UNSET,
            json!({}),
        ),
    };
    let until = issued
        .expires_at
        .with_timezone(&call.tz())
        .format(TIME_FORMAT)
        .to_string();
    Ok(Added {
        address: Some(address),
        code: Some(issued.code),
        valid_until: Some(until),
        expires_at: Some(issued.expires_at),
        server: None,
    })
}

pub(crate) fn adopt(bind: Arc<BindProvider>) -> FunctionDef {
    function::<SecondaryAdopt, Adopted>(ADOPT)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .internal()
        .handler(move |call: Call<SecondaryAdopt>| {
            let bind = Arc::clone(&bind);
            async move {
                let adopted = adopted(&call).await?;
                if adopted.server.is_some() {
                    call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                }
                Ok(adopted)
            }
        })
}

async fn adopted(call: &Call<SecondaryAdopt>) -> Result<Adopted> {
    let nothing = || Adopted { server: None };
    let degraded = call
        .require::<dyn Features>()
        .ok()
        .and_then(|features| features.degradation(MODULE));
    if degraded.is_some() {
        return Ok(nothing());
    }
    let params = call.params();
    let tx = call.tx()?;
    serialise(tx).await?;
    let listed = call.require::<dyn PeerLinks>()?.listed(tx).await?;
    let Some(link) = listed.iter().find(|link| link.id == params.peer) else {
        return Ok(nothing());
    };
    let Some(code) = link.code.filter(|_| offers(link)) else {
        return Ok(nothing());
    };
    let invited = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            TAKE_INVITE,
            [code.to_string().into()],
        ))
        .await?;
    let peer = params.peer.to_string();
    if invited.is_none() || taken(tx, &peer).await? {
        return Ok(nothing());
    }
    let addresses = addresses("", &params.addresses)?;
    let row = insert_server(call, tx, peer, String::new(), addresses, Some(code)).await?;
    Ok(Adopted {
        server: Some(row.id),
    })
}

async fn insert_server<P>(
    call: &Call<P>,
    tx: &Db,
    peer: String,
    nameserver: String,
    addresses: Vec<String>,
    code: Option<Id>,
) -> Result<row::Model> {
    let cipher = call.require::<dyn SecretCipher>()?;
    let sealed = TsigSecret::generate()?.seal(cipher.as_ref())?;
    let now = call.require::<dyn Clock>()?.now();
    let row = row::ActiveModel {
        id: Set(Id::generate().to_string()),
        peer_id: Set(peer),
        nameserver: Set(nameserver),
        addresses: Set(addresses),
        key_enc: Set(sealed),
        state: Set(ACTIVE.to_owned()),
        seen_at: Set(None),
        behind: Set(Vec::new()),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(tx)
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        DROP_INVITES,
        [
            row.peer_id.as_str().into(),
            code.map(|code| code.to_string()).into(),
        ],
    ))
    .await?;
    announce(call, &row)?;
    Ok(row)
}

async fn taken<C: ConnectionTrait>(tx: &C, peer: &str) -> Result<bool> {
    Ok(row::Entity::find()
        .filter(row::Column::PeerId.eq(peer))
        .one(tx)
        .await?
        .is_some())
}

fn announce<P>(call: &Call<P>, row: &row::Model) -> Result<()> {
    let id: Id = row.id.parse().map_err(|_| stored(&row.id))?;
    call.emit_about(
        CREATED,
        EventSubject {
            kind: SUBJECT.to_owned(),
            id,
            account_id: None,
        },
        &json!({ "id": row.id, "peer": row.peer_id, "state": row.state }),
    )
}

pub(crate) fn edit(bind: Arc<BindProvider>) -> FunctionDef {
    function::<SecondaryEdit, Secondary>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("id")
        .unowned()
        .ui(Form::new("dns.secondary.edit.title")
            .read(GET)
            .page("main", ["addresses"]))
        .handler(move |call: Call<SecondaryEdit>| {
            let bind = Arc::clone(&bind);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                serialise(tx).await?;
                let id = params.id.to_string();
                let current = row::Entity::find_by_id(id.as_str())
                    .filter(row::Column::State.eq(ACTIVE))
                    .one(tx)
                    .await?
                    .ok_or_else(not_found)?;
                let config = call.config::<DnsConfig>()?;
                let nameserver = match given(params.nameserver.as_deref()) {
                    Some(name) => nameserver(tx, &config, name, Some(&id)).await?,
                    None => current.nameserver.clone(),
                };
                let addresses = addresses_of(&nameserver, &params.addresses)?;
                let now = call.require::<dyn Clock>()?.now();
                let mut row: row::ActiveModel = current.into();
                row.nameserver = Set(nameserver);
                row.addresses = Set(addresses);
                row.updated_at = Set(now);
                let row = row.update(tx).await?;
                call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                let links = links(&call, tx).await?;
                Ok(shown(row, &links))
            }
        })
}

pub(crate) fn rotate(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Pick, Secondary>(ROTATE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("id")
        .unowned()
        .handler(move |call: Call<Pick>| {
            let bind = Arc::clone(&bind);
            async move {
                let tx = call.tx()?;
                let id = call.params().id.to_string();
                let cipher = call.require::<dyn SecretCipher>()?;
                let sealed = TsigSecret::generate()?.seal(cipher.as_ref())?;
                let now = call.require::<dyn Clock>()?.now();
                let rotated = row::Entity::update_many()
                    .col_expr(row::Column::KeyEnc, Expr::value(sealed))
                    .col_expr(row::Column::UpdatedAt, Expr::value(now))
                    .filter(row::Column::Id.eq(id.as_str()))
                    .filter(row::Column::State.eq(ACTIVE))
                    .exec(tx)
                    .await?
                    .rows_affected;
                if rotated == 0 {
                    return Err(not_found());
                }
                let row = row::Entity::find_by_id(id.as_str())
                    .one(tx)
                    .await?
                    .ok_or_else(not_found)?;
                call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                let links = links(&call, tx).await?;
                Ok(shown(row, &links))
            }
        })
}

pub(crate) fn delete(bind: Arc<BindProvider>) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .feature(FEATURE)
        .key("ids")
        .unowned()
        .handler(move |call: Call<Batch>| {
            let bind = Arc::clone(&bind);
            async move {
                let tx = call.tx()?;
                let now = call.require::<dyn Clock>()?.now();
                let mut deleted = 0;
                for id in &call.params().ids {
                    if revoke(tx, &id.to_string(), now).await? {
                        deleted += 1;
                    }
                }
                if deleted > 0 {
                    call.after_commit(move |ctx| async move { bind.settle_after(&ctx).await });
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) fn pull(bind: Arc<BindProvider>) -> FunctionDef {
    function::<PullRequest, Pulled>(PULL)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Service)
        .feature(FEATURE)
        .unowned()
        .handler(move |call: Call<PullRequest>| {
            let bind = Arc::clone(&bind);
            async move { pulled(&call, &bind).await }
        })
}

async fn pulled(call: &Call<PullRequest>, bind: &BindProvider) -> Result<Pulled> {
    let link = linked(call.principal())?;
    let behind = reported(&call.params().behind)?;
    if let Some(asked) = &call.params().records {
        let records = records_of(call, bind, link, asked).await?;
        return Ok(Pulled {
            digest: None,
            key: None,
            zones: None,
            records: Some(records),
            panel: own_panel(call).await?,
        });
    }
    listed_to(call, bind, link, behind).await
}

async fn listed_to(
    call: &Call<PullRequest>,
    bind: &BindProvider,
    link: Id,
    behind: Vec<String>,
) -> Result<Pulled> {
    let changes = bind.questions().changes();
    let current = current(call, link).await?;
    let now = call.require::<dyn Clock>()?.now();
    stamp(call.db(), &current.id, now, behind).await?;
    let panel = own_panel(call).await?;
    let params = call.params();
    match params.wait {
        Some(wait) if params.digest.as_ref() == Some(&current.digest) => {
            let held = Held {
                digest: current.into_digest(),
                panel,
                until: Instant::now() + Duration::from_secs(u64::from(wait.min(WAIT_MAX))),
            };
            answered_later(call, bind, link, held, changes).await
        }
        _ => Ok(current.answer(params.digest.as_deref(), panel)),
    }
}

struct Held {
    digest: String,
    panel: Option<String>,
    until: Instant,
}

async fn answered_later(
    call: &Call<PullRequest>,
    bind: &BindProvider,
    link: Id,
    held: Held,
    mut changes: watch::Receiver<u64>,
) -> Result<Pulled> {
    let mut question = bind.questions().enter(link);
    loop {
        let woken = question.woken(&mut changes, held.until).await;
        if woken == Woken::Released {
            return Ok(unchanged(held.digest, held.panel));
        }
        if !still_linked(call, link).await? {
            return Err(KeelError::not_found(ERROR_UNKNOWN));
        }
        let current = current(call, link).await?;
        if woken == Woken::Changed && current.digest == held.digest {
            continue;
        }
        let now = call.require::<dyn Clock>()?.now();
        seen(call.db(), &current.id, now).await?;
        let panel = own_panel(call).await?;
        return Ok(current.answer(Some(&held.digest), panel));
    }
}

async fn still_linked(call: &Call<PullRequest>, link: Id) -> Result<bool> {
    let Ok(links) = call.require::<dyn PeerLinks>() else {
        return Ok(false);
    };
    Ok(links
        .listed(call.db())
        .await?
        .iter()
        .any(|listed| listed.id == link))
}

fn unchanged(digest: String, panel: Option<String>) -> Pulled {
    Pulled {
        digest: Some(digest),
        key: None,
        zones: None,
        records: None,
        panel,
    }
}

async fn current(call: &Call<PullRequest>, link: Id) -> Result<Current> {
    let limit = i64::try_from(MAX_ZONES + 1).unwrap_or(i64::MAX);
    let found = call
        .db()
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            PULLED,
            [link.to_string().into(), limit.into()],
        ))
        .await?;
    let Some(found) = found else {
        return Err(unserved(call, link).await?);
    };
    let id: String = found.try_get("", "id")?;
    let sealed: String = found.try_get("", "key_enc")?;
    let listed: Value = found.try_get("", "zones")?;
    let mut zones: Vec<(String, Option<i64>)> = serde_json::from_value(listed)?;
    if zones.len() > MAX_ZONES {
        return Err(KeelError::conflict(ERROR_TOO_MANY).param("limit", MAX_ZONES));
    }
    zones.sort();
    let key = KeyName::from(id.parse::<Id>().map_err(|_| stored(&id))?);
    let cipher = call.require::<dyn SecretCipher>()?;
    let secret = TsigSecret::open(cipher.as_ref(), &sealed, &id)?;
    let digest = digest(&key, &secret, &zones);
    Ok(Current {
        id,
        key,
        secret,
        zones,
        digest,
    })
}

async fn records_of(
    call: &Call<PullRequest>,
    bind: &BindProvider,
    link: Id,
    asked: &PullRecords,
) -> Result<PulledRecords> {
    let (skip, size) = paged(asked)?;
    let db = call.db();
    let served = row::Entity::find()
        .filter(row::Column::PeerId.eq(link.to_string()))
        .filter(row::Column::State.eq(ACTIVE))
        .one(db)
        .await?;
    if served.is_none() {
        return Err(unserved(call, link).await?);
    }
    let zone = given_zone(db, &asked.zone)
        .await?
        .ok_or_else(|| KeelError::not_found(ERROR_ZONE))?;
    let (_, transfers) = bind.settled_transfers(db).await?;
    let lines = bind.zone_lines(db, &zone).await?;
    let rendered = rendered(&zone, &transfers, lines);
    let total = rendered.len() as u64;
    let serial = (zone.state == zone::STATE_ACTIVE).then_some(zone.serial);
    Ok(PulledRecords {
        zone: zone.name,
        serial,
        total,
        data: rendered.into_iter().skip(skip).take(size).collect(),
    })
}

async fn unserved(call: &Call<PullRequest>, link: Id) -> Result<KeelError> {
    let unknown = || KeelError::not_found(ERROR_UNKNOWN);
    let db = call.db();
    if invite::Entity::find().one(db).await?.is_none() {
        return Ok(unknown());
    }
    let Ok(links) = call.require::<dyn PeerLinks>() else {
        return Ok(unknown());
    };
    let code = links
        .listed(db)
        .await?
        .into_iter()
        .find(|listed| listed.id == link)
        .and_then(|listed| listed.code);
    let Some(code) = code else {
        return Ok(unknown());
    };
    let waiting = invite::Entity::find()
        .filter(invite::Column::CodeId.eq(code.to_string()))
        .one(db)
        .await?;
    Ok(match waiting {
        Some(_) => KeelError::conflict(ERROR_PENDING),
        None => unknown(),
    })
}

fn paged(asked: &PullRecords) -> Result<(usize, usize)> {
    if asked.page == 0 {
        return Err(KeelError::validation(ERROR_PAGE).field("records.page"));
    }
    if asked.page_size == 0 || asked.page_size > MAX_RECORDS {
        return Err(KeelError::validation(ERROR_PAGE_SIZE).field("records.pageSize"));
    }
    let skip = (u64::from(asked.page) - 1) * u64::from(asked.page_size);
    Ok((
        usize::try_from(skip).unwrap_or(usize::MAX),
        asked.page_size as usize,
    ))
}

async fn given_zone(db: &Db, name: &str) -> Result<Option<zone::Model>> {
    if !replica::is_name(name) {
        return Ok(None);
    }
    Ok(zone::Entity::find()
        .filter(zone::Column::Name.eq(name))
        .filter(zone::Column::Kind.eq(zone::KIND_PRIMARY))
        .filter(zone::Column::Suspended.eq(false))
        .filter(
            Condition::any()
                .add(zone::Column::Served.eq(true))
                .add(zone::Column::TransferSerial.is_not_null()),
        )
        .one(db)
        .await?)
}

fn rendered(
    zone: &zone::Model,
    transfers: &Transfers,
    lines: Vec<RecordLine>,
) -> Vec<PulledRecord> {
    let ttl = i64::from(zone.minimum);
    let apex = |kind: &str, value: String| PulledRecord {
        name: APEX.to_owned(),
        kind: kind.to_owned(),
        value,
        ttl,
    };
    let mut rendered = Vec::with_capacity(1 + transfers.nameservers().len() + lines.len());
    rendered.push(apex(
        SOA,
        format!(
            "{}. {}. {} {} {} {} {}",
            transfers.mname(),
            transfers.hostmaster(),
            zone.serial,
            zone.refresh,
            zone.retry,
            zone.expire,
            zone.minimum
        ),
    ));
    for nameserver in transfers.nameservers() {
        rendered.push(apex(NS, format!("{nameserver}.")));
    }
    rendered.extend(lines.into_iter().map(|line| PulledRecord {
        name: line.name,
        kind: line.kind,
        value: line.data,
        ttl: i64::from(line.ttl),
    }));
    rendered
}

async fn own_panel<P>(call: &Call<P>) -> Result<Option<String>> {
    Ok(shell_url(call)
        .await?
        .as_deref()
        .and_then(host_of)
        .filter(|host| is_panel(host)))
}

async fn shell_url<P>(call: &Call<P>) -> Result<Option<String>> {
    let settings = call.require::<dyn SettingsSource>()?;
    let stored = settings
        .resolve(SHELL_URL, Id::ROOT_ACCOUNT, call.db())
        .await?;
    Ok(stored
        .as_ref()
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned))
}

pub(crate) fn is_panel(host: &str) -> bool {
    host.len() <= PANEL_MAX
        && !host.bytes().any(|byte| byte.is_ascii_uppercase())
        && (Check::Domain.matches(host) || host.parse::<IpAddr>().is_ok())
}

pub(crate) fn peers() -> FunctionDef {
    function::<OptionsQuery, Choices>(PEERS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .feature(FEATURE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let taken: HashSet<String> = row::Entity::find()
                .all(call.db())
                .await?
                .into_iter()
                .map(|row| row.peer_id)
                .collect();
            free_links(&call, &taken).await
        })
}

pub(crate) async fn free_links(
    call: &Call<OptionsQuery>,
    taken: &HashSet<String>,
) -> Result<Choices> {
    let query = call.params();
    let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
    let Ok(links) = call.require::<dyn PeerLinks>() else {
        return Ok(Choices::default());
    };
    let search = query.search.to_lowercase();
    let mut free: Vec<Choice> = links
        .listed(call.db())
        .await?
        .into_iter()
        .filter(|link| link.products.iter().any(|product| product == PRODUCT))
        .map(|link| {
            let label = link.url.unwrap_or_else(|| link.instance.to_string());
            Choice::new(link.id.to_string(), label)
        })
        .filter(|choice| !taken.contains(&choice.value))
        .filter(|choice| {
            query
                .cursor
                .as_deref()
                .is_none_or(|cursor| choice.value.as_str() > cursor)
        })
        .filter(|choice| choice.label.to_lowercase().contains(&search))
        .collect();
    free.sort_by(|one, other| one.value.cmp(&other.value));
    let more = free.len() > limit;
    free.truncate(limit);
    Ok(Choices { data: free, more })
}

pub(crate) async fn resolve(call: Call<Value>) -> Result<Before> {
    let params = call.params();
    let given_addresses = params
        .get("addresses")
        .and_then(Value::as_array)
        .is_some_and(|addresses| !addresses.is_empty());
    if given_addresses {
        return Ok(Before::Proceed);
    }
    if let Some(name) = given(params.get("nameserver").and_then(Value::as_str)) {
        let name = name.to_ascii_lowercase();
        let kept = looked_up(&name, unresolved(&name)).await?;
        return Ok(Before::Enrich(json!({ "addresses": kept })));
    }
    let peer = match params.get("peer").and_then(Value::as_str) {
        Some(peer) => Some(peer.to_owned()),
        None => match params.get("id").and_then(Value::as_str) {
            Some(id) => match row::Entity::find_by_id(id).one(call.db()).await? {
                Some(row) if !row.nameserver.is_empty() => {
                    let kept = looked_up(&row.nameserver, unresolved(&row.nameserver)).await?;
                    return Ok(Before::Enrich(json!({ "addresses": kept })));
                }
                found => found.map(|row| row.peer_id),
            },
            None => None,
        },
    };
    let Some(peer) = peer else {
        return Ok(Before::Proceed);
    };
    let Ok(links) = call.require::<dyn PeerLinks>() else {
        return Ok(Before::Proceed);
    };
    let Some(link) = links
        .listed(call.db())
        .await?
        .into_iter()
        .find(|link| link.id.to_string() == peer)
    else {
        return Ok(Before::Proceed);
    };
    let Some(host) = link.url.as_deref().and_then(host_of) else {
        return Err(no_address());
    };
    let kept = match host.parse::<IpAddr>() {
        Ok(address) if usable(address) => vec![address.to_canonical().to_string()],
        Ok(_) => return Err(unresolved_link(&host)),
        Err(_) => looked_up(&host, unresolved_link(&host)).await?,
    };
    Ok(Before::Enrich(json!({ "addresses": kept })))
}

async fn looked_up(name: &str, refused: KeelError) -> Result<Vec<String>> {
    let found = tokio::time::timeout(
        RESOLVE_TIMEOUT,
        tokio::net::lookup_host((name, NOTIFY_PORT)),
    )
    .await;
    let found = match found {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => return Err(refused.param("reason", error.to_string())),
        Err(_) => return Err(refused.param("reason", "timeout")),
    };
    let kept = kept(found.map(|socket| socket.ip()));
    if kept.is_empty() {
        return Err(refused);
    }
    Ok(kept.iter().map(ToString::to_string).collect())
}

fn kept(found: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    kept_by(found, usable)
}

fn kept_by(found: impl IntoIterator<Item = IpAddr>, admits: fn(IpAddr) -> bool) -> Vec<IpAddr> {
    let mut kept: Vec<IpAddr> = Vec::new();
    for address in found.into_iter().map(|address| address.to_canonical()) {
        if admits(address) && !kept.contains(&address) && kept.len() < MAX_ADDRESSES {
            kept.push(address);
        }
    }
    kept
}

fn routable(address: IpAddr) -> bool {
    let unrouted = match address.to_canonical() {
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[0] == 0 || v4.octets()[0] >= 240,
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    };
    usable(address) && !unrouted
}

pub(crate) async fn reach(link: &ListedLink) -> Option<Vec<String>> {
    let host = link.url.as_deref().and_then(host_of)?;
    let found: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => {
            let looked = tokio::time::timeout(
                LINK_TIMEOUT,
                tokio::net::lookup_host((host.as_str(), NOTIFY_PORT)),
            )
            .await;
            match looked {
                Ok(Ok(found)) => found.map(|socket| socket.ip()).collect(),
                Ok(Err(_)) | Err(_) => return None,
            }
        }
    };
    let kept = kept_by(found, routable);
    (!kept.is_empty()).then(|| kept.iter().map(ToString::to_string).collect())
}

pub(crate) async fn invites<C: ConnectionTrait>(db: &C) -> Result<Vec<invite::Model>> {
    Ok(invite::Entity::find()
        .order_by_asc(invite::Column::CreatedAt)
        .order_by_asc(invite::Column::Id)
        .all(db)
        .await?)
}

pub(crate) async fn waiting(
    db: &Db,
    invites: Vec<invite::Model>,
    listed: &[ListedLink],
    now: DateTime<Utc>,
) -> Result<Vec<(invite::Model, ListedLink)>> {
    let served: HashSet<String> = row::Entity::find()
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.peer_id)
        .collect();
    let mut pruned = Vec::new();
    let mut waiting = Vec::new();
    for invite in invites {
        let link = listed.iter().find(|link| {
            link.code
                .is_some_and(|code| code.to_string() == invite.code_id)
        });
        let gone = match &invite.used_by {
            None => invite.expires_at < now - INVITE_KEPT,
            Some(used) => !listed.iter().any(|link| &link.id.to_string() == used),
        };
        let served = link.is_some_and(|link| served.contains(&link.id.to_string()));
        match link {
            _ if gone || served => pruned.push(invite.id),
            Some(link) if offers(link) => waiting.push((invite, link.clone())),
            _ => {}
        }
    }
    if !pruned.is_empty() {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            PRUNE_INVITES,
            [pruned.into()],
        ))
        .await?;
    }
    waiting.sort_by_key(|(invite, _)| invite.error.is_some());
    Ok(waiting)
}

pub(crate) async fn unaddressed(db: &Db, invite: &invite::Model, link: &ListedLink) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        UNADDRESSED,
        [
            invite.id.as_str().into(),
            link.id.to_string().into(),
            ERROR_UNRESOLVED.into(),
        ],
    ))
    .await?;
    Ok(())
}

pub(crate) fn link_panel(link: &ListedLink) -> String {
    link.url
        .as_deref()
        .and_then(host_of)
        .unwrap_or_else(|| link.instance.to_string())
}

fn offers(link: &ListedLink) -> bool {
    link.products.iter().any(|product| product == PRODUCT)
}

pub(crate) async fn servers<C: ConnectionTrait>(db: &C) -> Result<Vec<Server>> {
    row::Entity::find()
        .order_by_asc(row::Column::CreatedAt)
        .order_by_asc(row::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(parsed)
        .collect()
}

pub(crate) async fn active(db: &Db) -> Result<Vec<row::Model>> {
    Ok(row::Entity::find()
        .filter(row::Column::State.eq(ACTIVE))
        .order_by_asc(row::Column::CreatedAt)
        .order_by_asc(row::Column::Id)
        .all(db)
        .await?)
}

pub(crate) async fn drop_unlinked(
    db: &Db,
    links: Option<&dyn PeerLinks>,
    now: DateTime<Utc>,
) -> Result<()> {
    let Some(links) = links else {
        return Ok(());
    };
    let active = row::Entity::find()
        .filter(row::Column::State.eq(ACTIVE))
        .all(db)
        .await?;
    if active.is_empty() {
        return Ok(());
    }
    let live: HashSet<String> = links
        .listed(db)
        .await?
        .into_iter()
        .map(|link| link.id.to_string())
        .collect();
    for row in active.iter().filter(|row| !live.contains(&row.peer_id)) {
        revoke(db, &row.id, now).await?;
    }
    Ok(())
}

pub(crate) async fn forget(db: &Db, id: &str) -> Result<()> {
    row::Entity::delete_many()
        .filter(row::Column::Id.eq(id))
        .filter(row::Column::State.eq(REMOVING))
        .exec(db)
        .await?;
    Ok(())
}

async fn revoke<C: ConnectionTrait>(db: &C, id: &str, now: DateTime<Utc>) -> Result<bool> {
    let revoked = row::Entity::update_many()
        .col_expr(row::Column::State, Expr::value(REMOVING))
        .col_expr(row::Column::UpdatedAt, Expr::value(now))
        .filter(row::Column::Id.eq(id))
        .filter(row::Column::State.eq(ACTIVE))
        .exec(db)
        .await?
        .rows_affected;
    Ok(revoked == 1)
}

fn parsed(row: row::Model) -> Result<Server> {
    let id: Id = row.id.parse().map_err(|_| stored(&row.id))?;
    let active = match row.state.as_str() {
        ACTIVE => true,
        REMOVING => false,
        _ => return Err(stored(&row.id)),
    };
    if !row.nameserver.is_empty() && !is_nameserver(&row.nameserver) {
        return Err(stored(&row.id));
    }
    let mut addresses = Vec::with_capacity(row.addresses.len());
    for text in &row.addresses {
        let address: IpAddr = text.parse().map_err(|_| stored(&row.id))?;
        if !usable(address) || addresses.contains(&address) {
            return Err(stored(&row.id));
        }
        addresses.push(address);
    }
    if addresses.is_empty() || addresses.len() > MAX_ADDRESSES {
        return Err(stored(&row.id));
    }
    Ok(Server {
        key: KeyName::from(id),
        id: row.id,
        nameserver: row.nameserver,
        addresses,
        active,
        sealed: row.key_enc,
    })
}

fn shown(row: row::Model, links: &HashMap<String, ListedLink>) -> Secondary {
    let link = links.get(&row.peer_id);
    Secondary {
        url: link.and_then(|link| link.url.clone()),
        panel: panel_of(&row, link),
        id: row.id,
        peer: row.peer_id,
        nameserver: row.nameserver,
        addresses: row.addresses,
        state: row.state,
        seen_at: row.seen_at,
        behind: row.behind,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

pub(crate) fn panel_of(row: &row::Model, link: Option<&ListedLink>) -> String {
    if let Some(host) = link.and_then(|link| link.url.as_deref()).and_then(host_of) {
        return host;
    }
    if !row.nameserver.is_empty() {
        return row.nameserver.clone();
    }
    link.map_or_else(|| row.peer_id.clone(), |link| link.instance.to_string())
}

pub(crate) async fn listed_links(
    links: Option<&dyn PeerLinks>,
    db: &Db,
) -> Result<HashMap<String, ListedLink>> {
    let Some(links) = links else {
        return Ok(HashMap::new());
    };
    Ok(links
        .listed(db)
        .await?
        .into_iter()
        .map(|link| (link.id.to_string(), link))
        .collect())
}

async fn links<P>(call: &Call<P>, db: &Db) -> Result<HashMap<String, ListedLink>> {
    let links = call.require::<dyn PeerLinks>().ok();
    listed_links(links.as_deref(), db).await
}

async fn offered<P>(call: &Call<P>, db: &Db, peer: Id) -> Result<HashMap<String, ListedLink>> {
    let refused = || {
        KeelError::validation(ERROR_PEER)
            .field("peer")
            .param("peer", peer.to_string())
    };
    let links = call.require::<dyn PeerLinks>().map_err(|_| refused())?;
    let listed = links.listed(db).await?;
    let offers = listed
        .iter()
        .any(|link| link.id == peer && link.products.iter().any(|product| product == PRODUCT));
    if !offers {
        return Err(refused());
    }
    Ok(listed
        .into_iter()
        .map(|link| (link.id.to_string(), link))
        .collect())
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

fn given(name: Option<&str>) -> Option<&str> {
    name.filter(|name| !name.is_empty())
}

async fn serialise<C: ConnectionTrait>(tx: &C) -> Result<()> {
    tx.execute(Statement::from_string(DbBackend::Postgres, SERIALISE))
        .await?;
    Ok(())
}

async fn nameserver<C: ConnectionTrait>(
    tx: &C,
    config: &DnsConfig,
    given: &str,
    except: Option<&str>,
) -> Result<String> {
    let name = given.to_ascii_lowercase();
    let refused = || {
        KeelError::validation(ERROR_NAMESERVER)
            .field("nameserver")
            .param("name", name.as_str())
    };
    if !is_nameserver(&name) || name.eq_ignore_ascii_case(&config.nameserver) {
        return Err(refused());
    }
    let mut taken = row::Entity::find()
        .filter(row::Column::Nameserver.eq(name.as_str()))
        .filter(row::Column::State.eq(ACTIVE));
    if let Some(id) = except {
        taken = taken.filter(row::Column::Id.ne(id));
    }
    if taken.one(tx).await?.is_some() {
        return Err(refused());
    }
    Ok(name)
}

fn addresses_of(nameserver: &str, given: &[String]) -> Result<Vec<String>> {
    if given.is_empty() && nameserver.is_empty() {
        return Err(no_address());
    }
    addresses(nameserver, given)
}

fn addresses(nameserver: &str, given: &[String]) -> Result<Vec<String>> {
    if given.is_empty() {
        return Err(unresolved(nameserver));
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
        if index >= MAX_ADDRESSES || !usable(address) || kept.contains(&address) {
            return Err(refused());
        }
        kept.push(address);
    }
    Ok(kept.iter().map(ToString::to_string).collect())
}

pub(crate) fn usable(address: IpAddr) -> bool {
    let address = address.to_canonical();
    let broadcast = matches!(address, IpAddr::V4(v4) if v4.is_broadcast());
    !(address.is_unspecified() || address.is_loopback() || address.is_multicast() || broadcast)
}

fn is_nameserver(name: &str) -> bool {
    Check::Domain.matches(name) && !name.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn reported(names: &[String]) -> Result<Vec<String>> {
    if names.len() > MAX_BEHIND {
        return Err(KeelError::validation(ERROR_BEHIND)
            .field("behind")
            .param("limit", MAX_BEHIND));
    }
    for (index, name) in names.iter().enumerate() {
        if !replica::is_name(name) {
            return Err(KeelError::validation(ERROR_BEHIND)
                .field(format!("behind[{index}]"))
                .param("limit", MAX_BEHIND));
        }
    }
    Ok(names.to_vec())
}

async fn stamp(db: &Db, id: &str, now: DateTime<Utc>, behind: Vec<String>) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        STAMP,
        [id.into(), now.into(), behind.into()],
    ))
    .await?;
    Ok(())
}

async fn seen(db: &Db, id: &str, now: DateTime<Utc>) -> Result<()> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        SEEN,
        [id.into(), now.into()],
    ))
    .await?;
    Ok(())
}

fn linked(principal: &Principal) -> Result<Id> {
    match (&principal.via, &principal.scope, &principal.actor) {
        (Via::Peer(link), Scope::Peer(_), None) => Ok(*link),
        _ => Err(KeelError::forbidden(ERROR_LINK)),
    }
}

fn digest(key: &KeyName, secret: &TsigSecret, zones: &[(String, Option<i64>)]) -> String {
    let mut hasher = Sha256::new();
    let mut line = |words: &[&str]| {
        hasher.update(words.join(" ").as_bytes());
        hasher.update(b"\n");
    };
    line(&["key", key.as_str()]);
    line(&["secret", &secret.fingerprint()]);
    for (name, serial) in zones {
        let serial = serial.map_or_else(|| "-".to_owned(), |serial| serial.to_string());
        line(&["zone", name, &serial]);
    }
    hex(&hasher.finalize())
}

fn unresolved(name: &str) -> KeelError {
    KeelError::validation(ERROR_UNRESOLVED)
        .field("nameserver")
        .param("name", name)
}

fn no_address() -> KeelError {
    KeelError::validation(ERROR_NO_ADDRESS).field("addresses")
}

fn unresolved_link(name: &str) -> KeelError {
    KeelError::validation(ERROR_UNRESOLVED)
        .field("addresses")
        .param("name", name)
}

fn stored(id: &str) -> KeelError {
    KeelError::internal(ERROR_STORED).param("id", id)
}

fn not_found() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_host_is_taken_only_at_an_address_that_routes() {
        for kept in [
            "198.51.100.7",
            "10.0.0.5",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.254",
            "2001:db8::7",
            "fd00::1",
        ] {
            assert!(routable(kept.parse().expect("an address")), "{kept}");
        }
        for typed in [
            "169.254.0.1",
            "169.254.255.254",
            "fe80::1",
            "febf::1",
            "0.0.0.1",
            "0.255.255.255",
            "240.0.0.1",
            "255.255.255.254",
            "::ffff:169.254.1.1",
        ] {
            let address = typed.parse().expect("an address");
            assert!(!routable(address) && usable(address), "{typed}");
        }
        for refused in ["127.0.0.1", "::1", "224.0.0.251", "255.255.255.255"] {
            assert!(!routable(refused.parse().expect("an address")), "{refused}");
        }
    }

    #[test]
    fn an_address_is_taken_only_when_a_notify_can_reach_it() {
        for kept in [
            "198.51.100.7",
            "10.0.0.5",
            "2001:db8::7",
            "fd00::1",
            "::ffff:203.0.113.9",
        ] {
            assert!(usable(kept.parse().expect("an address")), "{kept}");
        }
        for refused in [
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "224.0.0.251",
            "ff02::1",
            "255.255.255.255",
        ] {
            assert!(!usable(refused.parse().expect("an address")), "{refused}");
        }
        assert_eq!(
            addresses(
                "ns2.example.net",
                &["::ffff:203.0.113.9".to_owned(), "2001:DB8::7".to_owned()]
            )
            .expect("both are usable"),
            ["203.0.113.9", "2001:db8::7"]
        );
        let twice = addresses(
            "ns2.example.net",
            &["203.0.113.9".to_owned(), "::ffff:203.0.113.9".to_owned()],
        )
        .expect_err("the same address twice");
        assert_eq!(twice.key(), ERROR_ADDRESS);
        assert_eq!(twice.field_path(), Some("addresses[1]"));
        let local = addresses("ns2.example.net", &["127.0.0.1".to_owned()])
            .expect_err("a loopback address");
        assert_eq!(local.field_path(), Some("addresses[0]"));
        let none = addresses("ns2.example.net", &[]).expect_err("no address");
        assert_eq!(none.key(), ERROR_UNRESOLVED);
        assert_eq!(none.params()["name"], "ns2.example.net");
    }

    #[test]
    fn the_pull_digest_changes_with_the_secret_and_every_line_and_nothing_else() {
        let key = KeyName::from("01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse::<Id>().expect("an id"));
        let secret = TsigSecret::generate().expect("a secret");
        let zones = vec![
            ("a.org".to_owned(), Some(2_026_122_201)),
            ("b.org".to_owned(), None),
        ];
        let digest = digest(&key, &secret, &zones);
        assert_eq!(digest.len(), 64);
        assert_eq!(super::digest(&key, &secret, &zones), digest);
        assert!(!digest.contains(&secret.text()));
        let other = TsigSecret::generate().expect("a secret");
        assert_ne!(super::digest(&key, &other, &zones), digest);
        let served = vec![
            ("a.org".to_owned(), Some(2_026_122_201)),
            ("b.org".to_owned(), Some(2_026_122_200)),
        ];
        assert_ne!(super::digest(&key, &secret, &served), digest);
        assert_ne!(super::digest(&key, &secret, &zones[..1]), digest);
    }
}
