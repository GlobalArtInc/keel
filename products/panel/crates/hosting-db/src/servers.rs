mod agent;
mod cluster;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::futures::future::join_all;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select, Set, Statement,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::system::{AuditEvent, AuditOutcome, AuditSink, CallExt, SecretCipher, Texts};
use keel::sdk::{serde_json, tokio};
use keel::types::NoteTone;
use keel_dbclient::api::{DbClient, Flavor, Password, Probe, Server, ServerKind, Tls};
use keel_host::api::Origin;
use keel_system::notify::api::{ProblemSource, Raise, Severity};

pub(crate) use agent::{LocalRow, mariadb_row};
use cluster::free_name;
pub(crate) use cluster::{ERROR_ABSENT, Gate, Keeper, local};

use crate::component::servers_off;
use crate::databases::{Deleted, MANAGE, taken_or};
use crate::place::refuse_resting;
use crate::server::{
    self, KIND_MARIADB, KIND_POSTGRESQL, LOCAL, STATE_CONNECTED, STATE_ERROR, TLS_OFF, TLS_VERIFY,
    VIA_AGENT, VIA_NETWORK,
};
use crate::unassigned::{COUNT as UNASSIGNED_COUNT, LIST as UNASSIGNED};
use crate::{PRODUCT, database, grant, limit, login, postgresql};

pub(crate) const LIST: &str = "hosting.database.server.list";
const GET: &str = "hosting.database.server.get";
pub(crate) const CREATE: &str = "hosting.database.server.create";
pub(crate) const EDIT: &str = "hosting.database.server.edit";
pub(crate) const DELETE: &str = "hosting.database.server.delete";
pub(crate) const FORGET: &str = "hosting.database.server.forget";
pub(crate) const CHECK: &str = "hosting.database.server.check";
const OPTIONS: &str = "hosting.database.server.options";
pub(crate) const DEFAULTS: &str = "hosting.database.defaults";
const EMPTY: &str = "hosting.database.server.empty";
const DETACHED: &str = "hosting.database.error.detached";
pub(crate) const DOWN: &str = "hosting.database.server.down";
const ERROR_NAME: &str = "hosting.database.server.error.name";
const ERROR_LOGIN: &str = "hosting.database.server.error.login";
const ERROR_ALONE: &str = "keel.schema.additionalProperties";
const ERROR_CA: &str = "hosting.database.server.error.ca";
const ERROR_EXISTS: &str = "hosting.database.server.error.exists";
const ERROR_SAME: &str = "hosting.database.server.error.same";
const ERROR_TWIN: &str = "hosting.database.server.error.twin";
const ERROR_MOVED: &str = "hosting.database.server.error.moved";
const ERROR_LOCAL: &str = "hosting.database.server.error.local";
const ERROR_CLUSTER: &str = "hosting.database.server.error.cluster";
const ERROR_RETYPE: &str = "hosting.database.server.error.retype";
const ERROR_KIND: &str = "hosting.database.server.error.kind";
const ERROR_SLOW: &str = "hosting.database.server.error.slow";
const ERROR_UNSUPPORTED: &str = "hosting.database.server.error.unsupported";
const ERROR_POWERLESS: &str = "hosting.database.server.error.powerless";
const ERROR_IN_USE: &str = "hosting.database.server.error.in_use";
const ERROR_GONE: &str = "hosting.database.server.error.gone";
const ERROR_UNFINISHED: &str = "hosting.database.server.error.unfinished";
const ERROR_UNCHECKED: &str = "hosting.database.server.error.unchecked";
const ERROR_FORGED: &str = "hosting.database.server.error.forged";
const ERROR_CHANGED: &str = "hosting.database.server.error.changed";
const ERROR_STORED: &str = "hosting.database.server.error.stored";
const ERROR_SEALED: &str = "hosting.database.server.error.sealed";
const ERROR_AGENT: &str = "hosting.database.server.error.agent";
const ERROR_REPLACED: &str = "hosting.database.server.error.replaced";
const ERROR_OWN_LOGIN: &str = "hosting.database.server.error.own_login";
const SUBMIT: &str = "hosting.database.server.submit";
const NOTE_TLS_OFF: &str = "hosting.database.server.note.tls_off";
const LOCAL_NAME: &str = "hosting.database.server.local_name";
const CLUSTER_NAME: &str = "hosting.database.postgresql.name";
const LOCAL_ADDRESS: &str = "hosting.database.server.local_address";
const NOTE_SUPERUSER: &str = "hosting.database.server.note.superuser";
const NOTE_DATABASES: &str = "hosting.database.server.note.create_databases";
const NOTE_LOGINS: &str = "hosting.database.server.note.create_logins";
const NOTE_PUBLIC: &str = "hosting.database.server.note.public_schema";
const NOTE_UNIDENTIFIED: &str = "hosting.database.server.note.unidentified";
const NOTE_PLAIN: &str = "hosting.database.server.note.plain";
const NOTE_OWN: &str = "hosting.database.server.note.own";
const NOTE_POSTGRESQL: &str = "hosting.database.server.note.postgresql";
const NOTE_MARIADB: &str = "hosting.database.server.note.mariadb";
const RIGHT_DATABASES: &str = "create_databases";
const RIGHT_LOGINS: &str = "create_logins";
const NOTICE_SUPERUSER: &str = "superuser";
const NOTICE_RIGHTS: &str = "rights";
const NOTICE_PUBLIC: &str = "public_schema";
const NOTICE_UNIDENTIFIED: &str = "unidentified";
const ENCRYPTION_AGENT: &str = "agent";
const ENCRYPTION_CA: &str = "ca";
const ENCRYPTION_MACHINE: &str = "machine";
const KEPT_BY_PANEL: &str = "via == 'agent' || !empty(cluster)";
const DETAIL: &str = "detail";
const LOST: [&str; 6] = [
    "dbclient.error.auth",
    "dbclient.error.connect",
    "dbclient.error.host",
    "dbclient.error.public_address",
    "dbclient.error.tls",
    ERROR_SLOW,
];
const PROBE_WAIT: Duration = Duration::from_secs(4);
const NAME_MAX: usize = 64;
const LOGIN_MAX: usize = 80;
const HOST_MAX: usize = 253;
const DATABASE_MAX: usize = 63;
const PASSWORD_MAX: usize = 1024;
const CA_MAX: usize = 65_536;
const MAX_OPTIONS: u32 = 100;
const MAX_BATCH: usize = 100;
const ID_MAX: usize = 64;
const DEFAULT_MAINTENANCE: &str = "postgres";
const SERIALISE: &str = "LOCK TABLE hosting_database_server IN SHARE ROW EXCLUSIVE MODE";
const OWN: &str = "SELECT CASE WHEN has_function_privilege('pg_control_system()', 'EXECUTE') \
     THEN (SELECT system_identifier::text FROM pg_control_system()) END AS identity, \
     current_database()::text AS database, current_user::text AS role";
const POSTGRESQL_COMMAND: &str = "CREATE ROLE keel_panel LOGIN CREATEDB CREATEROLE PASSWORD '…';\nGRANT pg_read_all_stats TO keel_panel;";
const MARIADB_COMMAND: &str = "CREATE USER 'keel_panel'@'%' IDENTIFIED BY '…';\nGRANT SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, INDEX, ALTER, REFERENCES, CREATE TEMPORARY TABLES, LOCK TABLES, EXECUTE, CREATE VIEW, SHOW VIEW, CREATE ROUTINE, ALTER ROUTINE, EVENT, TRIGGER, DELETE HISTORY ON *.* TO 'keel_panel'@'%' WITH GRANT OPTION;\nGRANT CREATE USER ON *.* TO 'keel_panel'@'%';";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DatabaseServerKind",
    rename_all = "lowercase"
)]
enum Engine {
    Postgresql,
    Mariadb,
}

impl Engine {
    fn as_str(self) -> &'static str {
        match self {
            Self::Postgresql => KIND_POSTGRESQL,
            Self::Mariadb => KIND_MARIADB,
        }
    }

    fn of(row: &server::Model) -> Result<Self> {
        match row.kind.as_str() {
            KIND_POSTGRESQL => Ok(Self::Postgresql),
            KIND_MARIADB => Ok(Self::Mariadb),
            _ => Err(stored(row, "kind")),
        }
    }

    fn client(self) -> ServerKind {
        match self {
            Self::Postgresql => ServerKind::Postgresql,
            Self::Mariadb => ServerKind::Mariadb,
        }
    }

    fn port(self) -> u16 {
        match self {
            Self::Postgresql => 5432,
            Self::Mariadb => 3306,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DatabaseServerTls",
    rename_all = "lowercase"
)]
enum Encryption {
    #[default]
    Verify,
    Ca,
    Off,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Found {
    place: String,
    version: String,
    identity: Option<String>,
    superuser: bool,
    rights_missing: Vec<String>,
    public_schema_open: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Failure {
    key: String,
    detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
pub(crate) struct Probed {
    seen: DateTime<Utc>,
    found: Option<Found>,
    failure: Option<Failure>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ServerCreate {
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.name" })))]
    name: String,
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    kind: Engine,
    #[schemars(length(min = 1, max = HOST_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.host" })))]
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1), extend("x-ui" = json!({ "help": "hosting.database.server.help.port", "unlimited": false })))]
    port: Option<u16>,
    #[schemars(length(min = 1, max = LOGIN_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.login" })))]
    login: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "hosting.database.server.help.password" }), "minLength" = 1, "maxLength" = PASSWORD_MAX))]
    password: Secret,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = DATABASE_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.maintenanceDb" })))]
    maintenance_db: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "switcher", "help": "hosting.database.server.help.tls" })))]
    tls: Encryption,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = CA_MAX), extend("x-ui" = json!({ "control": "code" })))]
    ca_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Found>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ServerEdit {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.name" })))]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-ui" = json!({ "control": "switcher" })))]
    kind: Option<Engine>,
    #[schemars(length(min = 1, max = HOST_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.host" })))]
    host: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<u16>", range(min = 1), extend("x-ui" = json!({ "help": "hosting.database.server.help.port", "unlimited": false })))]
    port: Option<Option<u16>>,
    #[schemars(length(min = 1, max = LOGIN_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.login" })))]
    login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "hosting.database.server.help.kept" }), "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", length(min = 1, max = DATABASE_MAX), extend("x-ui" = json!({ "help": "hosting.database.server.help.maintenanceDb" })))]
    maintenance_db: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Encryption", extend("x-ui" = json!({ "control": "switcher", "help": "hosting.database.server.help.tls" })))]
    tls: Option<Encryption>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>", length(max = CA_MAX), extend("x-ui" = json!({ "control": "code" })))]
    ca_pem: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Found>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ServerCheck {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    probed: Option<Probed>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ServerBatch {
    #[schemars(length(min = 1, max = MAX_BATCH))]
    ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    lost: Option<Vec<Lost>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct ServerForget {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    lost: Option<Vec<Lost>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Lost {
    id: String,
    seen: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Forgotten {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) databases: Vec<String>,
    pub(crate) logins: Vec<String>,
    pub(crate) rights: Vec<ForgottenRight>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct ForgottenRight {
    pub(crate) login: String,
    pub(crate) database: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DatabaseServer",
    rename_all = "camelCase"
)]
struct View {
    id: String,
    name: String,
    kind: String,
    via: String,
    host: Option<String>,
    port: Option<u16>,
    login: Option<String>,
    maintenance_db: Option<String>,
    tls: Option<String>,
    ca_pem: Option<String>,
    version: Option<String>,
    superuser: bool,
    rights_missing: Vec<String>,
    public_schema_open: bool,
    identified: bool,
    state: String,
    error: Option<String>,
    detail: Option<String>,
    checked_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "DatabaseServerRow",
    rename_all = "camelCase"
)]
struct Listed {
    id: String,
    name: String,
    kind: String,
    via: String,
    address: String,
    version: Option<String>,
    encryption: String,
    notice: Option<String>,
    databases: u64,
    cluster: Option<String>,
    state: String,
    error: Option<String>,
    checked_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Down {
    name: String,
}

pub(crate) struct Own {
    pub(crate) identity: Option<String>,
    pub(crate) database: String,
    pub(crate) role: String,
}

impl Own {
    pub(crate) fn is(&self, row: &server::Model) -> bool {
        row.kind == KIND_POSTGRESQL
            && row.via == VIA_NETWORK
            && self.identity.is_some()
            && row.identity == self.identity
    }

    pub(crate) fn may_be(&self, row: &server::Model) -> bool {
        row.kind == KIND_POSTGRESQL
            && row.via == VIA_NETWORK
            && (self.identity.is_none() || row.identity.is_none() || row.identity == self.identity)
    }
}

struct Place {
    kind: Engine,
    host: String,
    port: u16,
    login: String,
    maintenance_db: Option<String>,
    tls: Encryption,
    ca_pem: Option<String>,
    socket: Option<String>,
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

impl ServerEdit {
    fn place(&self, kind: Engine, current: &server::Model) -> Result<Place> {
        let port = match self.port {
            Some(named) => named,
            None => Some(port_of(current)?),
        };
        let maintenance_db = match &self.maintenance_db {
            Some(named) => named.as_deref(),
            None => current.maintenance_db.as_deref(),
        };
        let tls = match self.tls {
            Some(named) => named,
            None => encryption_of(current)?,
        };
        let ca_pem = match &self.ca_pem {
            Some(named) => named.as_deref(),
            None => current.ca_pem.as_deref().filter(|_| tls == Encryption::Ca),
        };
        let mut place = Place::given(
            kind,
            &self.host,
            port,
            &self.login,
            maintenance_db,
            tls,
            ca_pem,
        )?;
        let moved = current.host.as_deref() != Some(place.host.as_str())
            || current.port != Some(i32::from(place.port));
        if self.tls.is_none() && place.tls == Encryption::Off && moved {
            place.tls = Encryption::Verify;
        }
        Ok(place)
    }
}

impl Place {
    fn given(
        kind: Engine,
        host: &str,
        port: Option<u16>,
        login: &str,
        maintenance_db: Option<&str>,
        tls: Encryption,
        ca_pem: Option<&str>,
    ) -> Result<Self> {
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() || host.chars().any(char::is_control) {
            return Err(KeelError::validation("dbclient.error.host")
                .field("host")
                .param(DETAIL, "the server address is a host name or an IP address"));
        }
        if login.is_empty() || login.chars().any(char::is_control) {
            return Err(KeelError::validation(ERROR_LOGIN).field("login"));
        }
        let maintenance_db = match kind {
            Engine::Postgresql => Some(
                maintenance_db
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(DEFAULT_MAINTENANCE)
                    .to_owned(),
            ),
            Engine::Mariadb => None,
        };
        if maintenance_db
            .as_deref()
            .is_some_and(|name| name.chars().any(char::is_control))
        {
            return Err(KeelError::validation(ERROR_NAME).field("maintenanceDb"));
        }
        let ca_pem = ca_pem.map(str::trim).filter(|pem| !pem.is_empty());
        match (tls, ca_pem) {
            (Encryption::Ca, None) => {
                return Err(KeelError::validation(ERROR_CA).field("caPem"));
            }
            (Encryption::Verify | Encryption::Off, Some(_)) => {
                return Err(KeelError::validation(ERROR_ALONE).field("caPem"));
            }
            _ => {}
        }
        Ok(Self {
            kind,
            host,
            port: port.unwrap_or_else(|| kind.port()),
            login: login.to_owned(),
            maintenance_db,
            tls,
            ca_pem: ca_pem.map(str::to_owned),
            socket: None,
        })
    }

    fn stored(row: &server::Model) -> Result<Self> {
        let kind = Engine::of(row)?;
        let host = row.host.clone().ok_or_else(|| stored(row, "host"))?;
        let port = port_of(row)?;
        let login = row.login.clone().ok_or_else(|| stored(row, "login"))?;
        let tls = encryption_of(row)?;
        if row.cluster.is_some() != row.socket.is_some() {
            return Err(stored(row, "socket"));
        }
        Ok(Self {
            kind,
            host,
            port,
            login,
            maintenance_db: row.maintenance_db.clone(),
            tls,
            ca_pem: row.ca_pem.clone(),
            socket: row.socket.clone(),
        })
    }

    fn print(&self) -> String {
        json!([
            self.kind.as_str(),
            self.host,
            self.port,
            self.login,
            self.maintenance_db,
            self.stored_tls(),
            self.ca_pem,
        ])
        .to_string()
    }

    fn stored_tls(&self) -> &'static str {
        match self.tls {
            Encryption::Verify | Encryption::Ca => TLS_VERIFY,
            Encryption::Off => TLS_OFF,
        }
    }

    fn reaches(&self, row: &server::Model) -> bool {
        row.kind == self.kind.as_str()
            && row.host.as_deref() == Some(self.host.as_str())
            && row.port == Some(i32::from(self.port))
            && row.login.as_deref() == Some(self.login.as_str())
            && row.tls.as_deref() == Some(self.stored_tls())
            && row.ca_pem == self.ca_pem
            && row.socket == self.socket
    }

    fn server(&self, password: Password) -> Server {
        Server {
            kind: self.kind.client(),
            host: self.host.clone(),
            port: self.port,
            socket: self.socket.as_ref().map(PathBuf::from),
            login: self.login.clone(),
            password,
            maintenance_db: self.maintenance_db.clone().unwrap_or_default(),
            tls: match self.tls {
                Encryption::Off => Tls::Off,
                Encryption::Verify | Encryption::Ca => Tls::Verify {
                    ca: self.ca_pem.clone(),
                },
            },
        }
    }
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let parts = call.require::<dyn Components>()?;
        let off = servers_off(parts.as_ref(), call.db()).await?;
        let select = server::Entity::find().filter(server::Column::Id.is_not_in(off));
        let page = fetch_page(select, call, spec).await?;
        let counts = counts(call.db()).await?;
        let own = own(call.db()).await?;
        let texts = call.require::<dyn Texts>()?;
        let lang = call.principal().lang.as_str();
        let mut notes = page.notes;
        let mut data = Vec::with_capacity(page.data.len());
        for row in page.data {
            notes.extend(findings(texts.as_ref(), lang, &row, &own));
            let databases = counts.get(&row.id).copied().unwrap_or(0);
            data.push(listed(texts.as_ref(), lang, row, databases));
        }
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<Listed>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("hosting.database.server.list.title")
            .search(["name", "host"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .plain_if(KEPT_BY_PANEL)
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("kind", ColumnType::Text)
                    .filter_options([KIND_POSTGRESQL, KIND_MARIADB]),
            )
            .column(Column::new("address", ColumnType::Text))
            .column(Column::new("version", ColumnType::Text))
            .column(Column::new("encryption", ColumnType::Status).map([
                (ENCRYPTION_AGENT, Tone::Neutral),
                (ENCRYPTION_MACHINE, Tone::Neutral),
                (TLS_VERIFY, Tone::Success),
                (ENCRYPTION_CA, Tone::Success),
                (TLS_OFF, Tone::Warning),
            ]))
            .column(Column::new("databases", ColumnType::Number))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (STATE_CONNECTED, Tone::Success),
                        (STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([STATE_CONNECTED, STATE_ERROR]),
            )
            .column(Column::new("checkedAt", ColumnType::Datetime).sortable())
            .column(Column::new("error", ColumnType::Text).message())
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .params([("kind", KIND_POSTGRESQL)])
                    .icon("plus"),
            )
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .default()
                    .hidden_if(KEPT_BY_PANEL),
            )
            .action(
                Action::new("check", ActionRole::Button)
                    .function(CHECK)
                    .params([("id", "$id")])
                    .icon("plug")
                    .hidden_if("via == 'agent'"),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .hidden_if(KEPT_BY_PANEL)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("forget", ActionRole::Button)
                    .function(FORGET)
                    .params([("id", "$id")])
                    .icon("eraser")
                    .hidden_if(KEPT_BY_PANEL)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: None,
                        input: Some(ConfirmInput::Name),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("remove", ActionRole::Button)
                    .function(postgresql::REMOVE)
                    .params([("id", "$id")])
                    .icon("trash-2")
                    .hidden_if("empty(cluster)")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: None,
                        input: Some(ConfirmInput::Name),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("unassigned", ActionRole::Button)
                    .screen(UNASSIGNED)
                    .icon("inbox")
                    .count_from(UNASSIGNED_COUNT),
            )
            .row_actions(["edit", "check", "delete", "forget", "remove"])
            .invalidate_on([
                "hosting.database.server.*",
                "hosting.database.postgresql.*",
                "hosting.database.mariadb.*",
            ]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, View>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = server::Entity::find_by_id(call.params().id.as_str())
                .one(call.db())
                .await?
                .ok_or_else(missing)?;
            Ok(view(row))
        })
}

pub(crate) fn create() -> FunctionDef {
    function::<ServerCreate, View>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(form("hosting.database.server.create.title"))
        .handler(|call: Call<ServerCreate>| async move {
            let params = call.params();
            let found = params.checked.clone().ok_or_else(unchecked)?;
            let name = named(&params.name)?;
            let place = Place::given(
                params.kind,
                &params.host,
                params.port,
                &params.login,
                params.maintenance_db.as_deref(),
                params.tls,
                params.ca_pem.as_deref(),
            )?;
            probed_at(&found, &place)?;
            let tx = call.tx()?;
            serialise(tx).await?;
            refuse_own_login(tx, place.kind, &found, &place.login).await?;
            refuse_name(tx, &name, None).await?;
            refuse_twin(tx, place.kind, found.identity.as_deref(), None).await?;
            let sealed = seal(&call, &params.password)?;
            let now = call.require::<dyn Clock>()?.now();
            let row = server::ActiveModel {
                id: Set(Id::generate().to_string()),
                name: Set(name.clone()),
                kind: Set(place.kind.as_str().to_owned()),
                via: Set(VIA_NETWORK.to_owned()),
                host: Set(Some(place.host.clone())),
                port: Set(Some(i32::from(place.port))),
                login: Set(Some(place.login.clone())),
                password_enc: Set(Some(sealed)),
                maintenance_db: Set(place.maintenance_db.clone()),
                tls: Set(Some(place.stored_tls().to_owned())),
                ca_pem: Set(place.ca_pem.clone()),
                default_hosts: Set(Vec::new()),
                identity: Set(found.identity.clone()),
                version: Set(Some(found.version.clone())),
                superuser: Set(found.superuser),
                rights_missing: Set(found.rights_missing.clone()),
                public_schema_open: Set(found.public_schema_open),
                state: Set(STATE_CONNECTED.to_owned()),
                error: Set(None),
                detail: Set(None),
                checked_at: Set(Some(now)),
                unassigned_count: Set(None),
                cluster: Set(None),
                socket: Set(None),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(tx)
            .await
            .map_err(|error| taken_or(error, ERROR_EXISTS, &name))?;
            Ok(view(row))
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<ServerEdit, View>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .ui(form("hosting.database.server.edit.title")
            .read(GET)
            .field("kind")
            .readonly_if("$mode == 'edit'"))
        .handler(|call: Call<ServerEdit>| async move {
            let params = call.params();
            let found = params.checked.clone().ok_or_else(unchecked)?;
            let name = named(&params.name)?;
            let tx = call.tx()?;
            serialise(tx).await?;
            let current = server::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            by_hand(&current)?;
            let kind = Engine::of(&current)?;
            refuse_kind_change(params.kind, kind)?;
            let place = params.place(kind, &current)?;
            probed_at(&found, &place)?;
            let password = typed(params.password.as_ref());
            if password.is_none() && !place.reaches(&current) {
                return Err(retype());
            }
            refuse_own_login(tx, kind, &found, &place.login).await?;
            refuse_replaced(tx, &current, found.identity.as_deref()).await?;
            refuse_name(tx, &name, Some(&current.id)).await?;
            refuse_twin(tx, kind, found.identity.as_deref(), Some(&current.id)).await?;
            let sealed = password.map(|password| seal(&call, password)).transpose()?;
            let now = call.require::<dyn Clock>()?.now();
            let identity = found.identity.clone().or_else(|| current.identity.clone());
            let undelivered = undelivered(tx, &current).await?;
            let mut row: server::ActiveModel = current.into();
            row.name = Set(name.clone());
            row.host = Set(Some(place.host.clone()));
            row.port = Set(Some(i32::from(place.port)));
            row.login = Set(Some(place.login.clone()));
            if let Some(sealed) = sealed {
                row.password_enc = Set(Some(sealed));
            }
            row.maintenance_db = Set(place.maintenance_db.clone());
            row.tls = Set(Some(place.stored_tls().to_owned()));
            row.ca_pem = Set(place.ca_pem.clone());
            row.identity = Set(identity);
            row.version = Set(Some(found.version.clone()));
            row.superuser = Set(found.superuser);
            row.rights_missing = Set(found.rights_missing.clone());
            row.public_schema_open = Set(found.public_schema_open);
            if !undelivered {
                row.state = Set(STATE_CONNECTED.to_owned());
                row.error = Set(None);
                row.detail = Set(None);
            }
            row.checked_at = Set(Some(now));
            row.updated_at = Set(now);
            let row = row
                .update(tx)
                .await
                .map_err(|error| taken_or(error, ERROR_EXISTS, &name))?;
            Ok(view(row))
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<ServerCheck, View>(CHECK)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<ServerCheck>| async move {
            let params = call.params();
            let probed = params.probed.clone().ok_or_else(unchecked)?;
            let now = call.require::<dyn Clock>()?.now();
            let tx = call.tx()?;
            serialise(tx).await?;
            let current = server::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            refuse_resting(&call, tx, &current).await?;
            Ok(view(settle(tx, now, &params.id, &probed).await?))
        })
}

async fn undelivered(tx: &Db, row: &server::Model) -> Result<bool> {
    Ok(server::unreached(row) && login::owed(tx, &row.id).await?)
}

pub(crate) async fn settle(
    tx: &Db,
    now: DateTime<Utc>,
    id: &str,
    probed: &Probed,
) -> Result<server::Model> {
    serialise(tx).await?;
    let current = server::Entity::find_by_id(id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(missing)?;
    fixed(&current)?;
    server::refuse_leaving(&current)?;
    if current.updated_at != probed.seen {
        return Err(KeelError::conflict(ERROR_CHANGED).param("name", current.name));
    }
    let undelivered = undelivered(tx, &current).await?;
    let failure = match (&probed.found, &probed.failure) {
        (Some(found), _) => moved(tx, &current, found).await?,
        (None, Some(failure)) => Some(failure.clone()),
        (None, None) => return Err(unchecked()),
    };
    let known = current.identity.clone();
    let mut row: server::ActiveModel = current.into();
    match (&probed.found, failure) {
        (_, Some(_)) if undelivered => {}
        (_, Some(failure)) => {
            row.state = Set(STATE_ERROR.to_owned());
            row.error = Set(Some(failure.key));
            row.detail = Set(failure.detail);
        }
        (Some(found), None) => {
            row.identity = Set(found.identity.clone().or(known));
            row.version = Set(Some(found.version.clone()));
            row.superuser = Set(found.superuser);
            row.rights_missing = Set(found.rights_missing.clone());
            row.public_schema_open = Set(found.public_schema_open);
            if !undelivered {
                row.state = Set(STATE_CONNECTED.to_owned());
                row.error = Set(None);
                row.detail = Set(None);
            }
        }
        (None, None) => return Err(unchecked()),
    }
    row.checked_at = Set(Some(now));
    Ok(row.update(tx).await?)
}

pub(crate) fn delete() -> FunctionDef {
    function::<ServerBatch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("ids")
        .unowned()
        .handler(|call: Call<ServerBatch>| async move {
            let ServerBatch { ids, lost } = call.params();
            let tx = call.tx()?;
            let rows = locked(tx, ids).await?;
            for row in &rows {
                let held = Held::on(tx, &row.id).await?;
                if !held.is_empty() {
                    let key = match found_lost(lost.as_deref(), row) {
                        Some(_) => ERROR_GONE,
                        None => ERROR_IN_USE,
                    };
                    return Err(held.refusal(key, row));
                }
            }
            erase(tx, &rows).await
        })
}

pub(crate) fn forget() -> FunctionDef {
    function::<ServerForget, Deleted>(FORGET)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("id")
        .unowned()
        .handler(|call: Call<ServerForget>| async move {
            let ServerForget { id, lost } = call.params();
            let tx = call.tx()?;
            let rows = locked(tx, std::slice::from_ref(id)).await?;
            let mut leaving = Vec::new();
            for row in &rows {
                let held = Held::on(tx, &row.id).await?;
                if held.is_empty() {
                    continue;
                }
                let Some(found) = found_lost(lost.as_deref(), row) else {
                    return Err(held.refusal(ERROR_IN_USE, row));
                };
                if found.seen != row.updated_at {
                    return Err(KeelError::conflict(ERROR_CHANGED).param("name", row.name.as_str()));
                }
                leaving.push(row);
            }
            let forgotten = forget_rows(tx, &leaving).await?;
            let deleted = erase(tx, &rows).await?;
            tell(&call, FORGET, forgotten)?;
            Ok(deleted)
        })
}

async fn locked(tx: &Db, ids: &[String]) -> Result<Vec<server::Model>> {
    serialise(tx).await?;
    let rows = server::Entity::find()
        .filter(server::Column::Id.is_in(ids.iter().cloned()))
        .order_by_asc(server::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    rows.iter().try_for_each(by_hand)?;
    Ok(rows)
}

fn found_lost<'a>(lost: Option<&'a [Lost]>, row: &server::Model) -> Option<&'a Lost> {
    lost?.iter().find(|lost| lost.id == row.id)
}

async fn erase(tx: &Db, rows: &[server::Model]) -> Result<Deleted> {
    let deleted = server::Entity::delete_many()
        .filter(server::Column::Id.is_in(rows.iter().map(|row| row.id.clone())))
        .exec(tx)
        .await?
        .rows_affected;
    Ok(Deleted { deleted })
}

struct Held {
    databases: u64,
    logins: u64,
}

impl Held {
    async fn on<C: ConnectionTrait>(db: &C, server: &str) -> Result<Self> {
        Ok(Self {
            databases: database::Entity::find()
                .filter(database::Column::ServerId.eq(server))
                .count(db)
                .await?,
            logins: login::Entity::find()
                .filter(login::Column::ServerId.eq(server))
                .count(db)
                .await?,
        })
    }

    fn is_empty(&self) -> bool {
        self.databases == 0 && self.logins == 0
    }

    fn refusal(&self, key: &str, row: &server::Model) -> KeelError {
        KeelError::conflict(key)
            .param("name", row.name.as_str())
            .param("databases", self.databases)
            .param("logins", self.logins)
    }
}

pub(crate) async fn empty(db: &Db, server: &str) -> Result<bool> {
    Ok(Held::on(db, server).await?.is_empty())
}

pub(crate) async fn unused(
    db: &Db,
    server: Select<server::Entity>,
    refusal: &str,
) -> Result<Option<server::Model>> {
    let server = if db.is_transaction() {
        server.lock_exclusive()
    } else {
        server
    };
    let Some(row) = server.one(db).await? else {
        return Ok(None);
    };
    let held = Held::on(db, &row.id).await?;
    if held.is_empty() {
        Ok(Some(row))
    } else {
        Err(held.refusal(refusal, &row))
    }
}

fn refuse_unfinished(databases: &[database::Model], logins: &[login::Model]) -> Result<()> {
    let unfinished = databases
        .iter()
        .filter(|base| base.state == database::STATE_PENDING)
        .map(|base| base.name.as_str())
        .chain(
            logins
                .iter()
                .filter(|login| login.state == login::STATE_PENDING)
                .map(|login| login.name.as_str()),
        )
        .next();
    match unfinished {
        Some(name) => Err(KeelError::conflict(ERROR_UNFINISHED).param("name", name)),
        None => Ok(()),
    }
}

async fn forget_rows(tx: &Db, servers: &[&server::Model]) -> Result<Vec<Forgotten>> {
    if servers.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = servers.iter().map(|row| row.id.as_str()).collect();
    let bases = database::Entity::find()
        .filter(database::Column::ServerId.is_in(ids.iter().copied()))
        .order_by_asc(database::Column::Name);
    let users = login::Entity::find()
        .filter(login::Column::ServerId.is_in(ids.iter().copied()))
        .order_by_asc(login::Column::Name);
    let databases = bases.clone().all(tx).await?;
    let logins = users.clone().all(tx).await?;
    refuse_unfinished(&databases, &logins)?;
    let mut names: Vec<(&str, &str, &str)> = databases
        .iter()
        .map(|base| {
            (
                base.server_id.as_str(),
                limit::DATABASE_NAME,
                base.name.as_str(),
            )
        })
        .chain(logins.iter().map(|login| {
            (
                login.server_id.as_str(),
                limit::LOGIN_NAME,
                login.name.as_str(),
            )
        }))
        .collect();
    names.sort_unstable();
    for (server, space, name) in names {
        limit::hold_name(tx, space, server, name).await?;
    }
    let databases = bases.lock_exclusive().all(tx).await?;
    let logins = users.lock_exclusive().all(tx).await?;
    refuse_unfinished(&databases, &logins)?;
    let grants = grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.is_in(logins.iter().map(|login| login.id.as_str())))
        .all(tx)
        .await?;
    let base_names: HashMap<&str, &str> = databases
        .iter()
        .map(|base| (base.id.as_str(), base.name.as_str()))
        .collect();
    let forgotten = servers
        .iter()
        .map(|row| {
            let mut rights: Vec<ForgottenRight> = logins
                .iter()
                .filter(|login| login.server_id == row.id)
                .flat_map(|login| {
                    grants
                        .iter()
                        .filter(|grant| grant.database_user_id == login.id)
                        .filter_map(|grant| base_names.get(grant.database_id.as_str()))
                        .map(|database| ForgottenRight {
                            login: login.name.clone(),
                            database: (*database).to_owned(),
                        })
                })
                .collect();
            rights.sort_unstable();
            Forgotten {
                id: row.id.clone(),
                name: row.name.clone(),
                databases: databases
                    .iter()
                    .filter(|base| base.server_id == row.id)
                    .map(|base| base.name.clone())
                    .collect(),
                logins: logins
                    .iter()
                    .filter(|login| login.server_id == row.id)
                    .map(|login| login.name.clone())
                    .collect(),
                rights,
            }
        })
        .collect();
    login::Entity::delete_many()
        .filter(login::Column::Id.is_in(logins.iter().map(|login| login.id.as_str())))
        .exec(tx)
        .await?;
    database::Entity::delete_many()
        .filter(database::Column::Id.is_in(databases.iter().map(|base| base.id.as_str())))
        .exec(tx)
        .await?;
    Ok(forgotten)
}

pub(crate) fn tell<P>(call: &Call<P>, function: &str, forgotten: Vec<Forgotten>) -> Result<()> {
    if forgotten.is_empty() {
        return Ok(());
    }
    let sink = match call.require::<dyn AuditSink>() {
        Ok(sink) => sink,
        Err(absent) => {
            tracing::warn!(
                error = absent.key(),
                forgotten = %json!(forgotten),
                function,
                "what an administrator forgot left the panel and there is no audit to name it"
            );
            return Ok(());
        }
    };
    let at = call.require::<dyn Clock>()?.now();
    let events: Vec<AuditEvent> = forgotten
        .into_iter()
        .map(|forgotten| AuditEvent {
            request_id: call.request_id().to_owned(),
            function: function.to_owned(),
            module: crate::MODULE.id.to_owned(),
            mode: call.mode(),
            principal: call.principal().clone(),
            client: call.client().cloned(),
            subject: Some(forgotten.id.clone()),
            params: json!({ "forgotten": forgotten }),
            result: None,
            nodes: Vec::new(),
            outcome: AuditOutcome::Committed,
            at,
            elapsed: Duration::ZERO,
        })
        .collect();
    call.after_commit(move |_ctx| async move {
        for event in events {
            sink.record(event);
        }
        Ok(())
    });
    Ok(())
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    server: Option<String>,
    server_hint: Option<String>,
}

async fn offered<P>(call: &Call<P>) -> Result<Select<server::Entity>> {
    let parts = call.require::<dyn Components>()?;
    let off = servers_off(parts.as_ref(), call.db()).await?;
    Ok(server::Entity::find().filter(server::Column::Id.is_not_in(off)))
}

pub(crate) fn defaults() -> FunctionDef {
    function::<Nothing, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .access(Level::User, MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let offered = offered(&call).await?;
            let staying = offered.clone().filter(server::staying());
            let local = staying
                .clone()
                .filter(server::Column::Id.eq(LOCAL))
                .one(call.db())
                .await?;
            let chosen = match local {
                Some(local) => Some(local),
                None => {
                    staying
                        .filter(server::Column::State.eq(STATE_CONNECTED))
                        .order_by_asc(server::Column::Id)
                        .one(call.db())
                        .await?
                }
            };
            let server_hint = if chosen.is_none() && offered.count(call.db()).await? == 0 {
                let texts = call.require::<dyn Texts>()?;
                let lang = call.principal().lang.as_str();
                Some(say(texts.as_ref(), lang, EMPTY, json!({})))
            } else {
                None
            };
            Ok(Defaults {
                server: chosen.map(|row| row.id),
                server_hint,
            })
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = offered(&call).await?;
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(
                        Condition::any()
                            .add(Expr::col(server::Column::Name).ilike(pattern.as_str()))
                            .add(server::Column::Id.eq(query.search.as_str())),
                    );
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(server::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(server::Column::Id.is_in(query.values.iter().cloned()));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(server::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let texts = call.require::<dyn Texts>()?;
            let lang = call.principal().lang.as_str();
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| {
                        let name = shown_name(texts.as_ref(), lang, &row);
                        Choice::new(row.id, name)
                    })
                    .collect(),
                more,
                total: None,
            })
        })
}

pub(crate) async fn probe_create(call: Call<Value>) -> Result<Before> {
    let given: ServerCreate = serde_json::from_value(call.params().clone())?;
    if given.checked.is_some() {
        return Err(forged());
    }
    named(&given.name)?;
    let place = Place::given(
        given.kind,
        &given.host,
        given.port,
        &given.login,
        given.maintenance_db.as_deref(),
        given.tls,
        given.ca_pem.as_deref(),
    )?;
    let client = call.require::<dyn DbClient>()?;
    let found = examine(client.as_ref(), &place, Password::from(given.password)).await?;
    Ok(Before::Enrich(json!({ "checked": found })))
}

pub(crate) async fn probe_edit(call: Call<Value>) -> Result<Before> {
    let given: ServerEdit = serde_json::from_value(call.params().clone())?;
    if given.checked.is_some() {
        return Err(forged());
    }
    named(&given.name)?;
    let current = server::Entity::find_by_id(given.id.as_str())
        .one(call.db())
        .await?
        .ok_or_else(missing)?;
    by_hand(&current)?;
    let kind = Engine::of(&current)?;
    refuse_kind_change(given.kind, kind)?;
    let place = given.place(kind, &current)?;
    let password = match typed(given.password.as_ref()) {
        Some(password) => Password::new(password.expose()),
        None if place.reaches(&current) => opened(&call, &current)?,
        None => return Err(retype()),
    };
    let client = call.require::<dyn DbClient>()?;
    let found = examine(client.as_ref(), &place, password).await?;
    Ok(Before::Enrich(json!({ "checked": found })))
}

pub(crate) async fn probe_check(call: Call<Value>) -> Result<Before> {
    let given: ServerCheck = serde_json::from_value(call.params().clone())?;
    if given.probed.is_some() {
        return Err(forged());
    }
    let current = server::Entity::find_by_id(given.id.as_str())
        .one(call.db())
        .await?
        .ok_or_else(missing)?;
    fixed(&current)?;
    refuse_resting(&call, call.db(), &current).await?;
    let origin = Origin::new(PRODUCT, call.principal(), call.request_id());
    let (_, probed) = Keeper::of(&call)?.probe(call.db(), origin, current).await?;
    Ok(Before::Enrich(json!({ "probed": probed })))
}

pub(crate) async fn probe_delete(call: Call<Value>) -> Result<Before> {
    refuse_lost(&call)?;
    let given: ServerBatch = serde_json::from_value(call.params().clone())?;
    ask_the_lost(&call, given.ids).await
}

pub(crate) async fn probe_forget(call: Call<Value>) -> Result<Before> {
    refuse_lost(&call)?;
    let given: ServerForget = serde_json::from_value(call.params().clone())?;
    ask_the_lost(&call, vec![given.id]).await
}

fn refuse_lost(call: &Call<Value>) -> Result<()> {
    match call.params().get("lost") {
        Some(_) => Err(forged()),
        None => Ok(()),
    }
}

async fn ask_the_lost(call: &Call<Value>, ids: Vec<String>) -> Result<Before> {
    let rows = server::Entity::find()
        .filter(server::Column::Id.is_in(ids))
        .filter(server::Column::Via.eq(VIA_NETWORK))
        .all(call.db())
        .await?;
    let mut asked = Vec::new();
    for row in rows {
        if !Held::on(call.db(), &row.id).await?.is_empty() {
            asked.push(row);
        }
    }
    if asked.is_empty() {
        return Ok(Before::Proceed);
    }
    let client = call.require::<dyn DbClient>()?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let answers = join_all(
        asked
            .iter()
            .map(|row| probed(client.as_ref(), cipher.as_ref(), row)),
    )
    .await;
    let mut lost = Vec::new();
    for (row, answer) in asked.into_iter().zip(answers) {
        if is_lost(&row, &answer?) {
            lost.push(Lost {
                id: row.id,
                seen: row.updated_at,
            });
        }
    }
    Ok(Before::Enrich(json!({ "lost": lost })))
}

fn is_lost(row: &server::Model, probed: &Probed) -> bool {
    match (&probed.found, &probed.failure) {
        (Some(found), _) => match (found.identity.as_deref(), row.identity.as_deref()) {
            (Some(found), Some(stored)) => found != stored,
            _ => false,
        },
        (None, Some(failure)) => LOST.contains(&failure.key.as_str()),
        (None, None) => false,
    }
}

pub(crate) async fn probed(
    client: &dyn DbClient,
    cipher: &dyn SecretCipher,
    current: &server::Model,
) -> Result<Probed> {
    fixed(current)?;
    let place = Place::stored(current)?;
    let password = unsealed(cipher, current)?;
    match examine(client, &place, password).await {
        Ok(found) => Ok(Probed {
            seen: current.updated_at,
            found: Some(found),
            failure: None,
        }),
        Err(refused) if is_answer(&refused) => Ok(Probed {
            seen: current.updated_at,
            found: None,
            failure: Some(Failure {
                key: refused.key().to_owned(),
                detail: detail_of(&refused),
            }),
        }),
        Err(failure) => Err(failure),
    }
}

pub(crate) async fn answers_as_itself(
    db: &Db,
    current: &server::Model,
    probed: &Probed,
) -> Result<bool> {
    match &probed.found {
        Some(found) => Ok(moved(db, current, found).await?.is_none()),
        None => Ok(false),
    }
}

#[derive(Default)]
pub(crate) struct Watch(OnceLock<Arc<dyn Components>>);

impl Watch {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let _ = self.0.set(ctx.require::<dyn Components>()?);
        Ok(())
    }

    async fn down(&self, db: &Db) -> Result<Vec<Raise>> {
        let parts = self
            .0
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))?;
        server::Entity::find()
            .filter(server::Column::Id.is_not_in(servers_off(parts.as_ref(), db).await?))
            .filter(server::Column::State.eq(STATE_ERROR))
            .filter(server::staying())
            .order_by_asc(server::Column::Id)
            .all(db)
            .await?
            .into_iter()
            .map(|row| {
                Raise::new(DOWN, &row.id, Severity::Critical).params(Down { name: row.name })
            })
            .collect()
    }
}

pub(crate) fn problems(watch: Arc<Watch>) -> ProblemSource {
    ProblemSource::new(DOWN, move |db: Db| {
        let watch = Arc::clone(&watch);
        async move { watch.down(&db).await }
    })
}

pub(crate) async fn own<C: ConnectionTrait>(db: &C) -> Result<Own> {
    let row = db
        .query_one(Statement::from_string(DbBackend::Postgres, OWN))
        .await?
        .ok_or_else(|| KeelError::internal(ERROR_STORED).param("field", "own"))?;
    Ok(Own {
        identity: row.try_get::<Option<String>>("", "identity")?,
        database: row.try_get::<String>("", "database")?,
        role: row.try_get::<String>("", "role")?,
    })
}

fn form(title: &str) -> Form {
    Form::new(title)
        .submit(SUBMIT)
        .submit_icon("plug")
        .page(
            "connection",
            [
                "name",
                "kind",
                "host",
                "port",
                "login",
                "password",
                "maintenanceDb",
            ],
        )
        .page("encryption", ["tls", "caPem"])
        .note_after(NOTE_TLS_OFF)
        .note_tone(NoteTone::Warning)
        .note_if("tls == 'off'")
        .page("postgresql", [] as [&str; 0])
        .show_if("kind == 'postgresql'")
        .note(NOTE_POSTGRESQL)
        .note_command(POSTGRESQL_COMMAND)
        .page("mariadb", [] as [&str; 0])
        .show_if("kind == 'mariadb'")
        .note(NOTE_MARIADB)
        .note_command(MARIADB_COMMAND)
        .field("maintenanceDb")
        .show_if("kind == 'postgresql'")
        .field("caPem")
        .show_if("tls == 'ca'")
        .required_if("tls == 'ca'")
}

async fn examine(client: &dyn DbClient, place: &Place, password: Password) -> Result<Found> {
    let server = place.server(password);
    let probe = match tokio::time::timeout(PROBE_WAIT, client.probe(&server)).await {
        Ok(Ok(probe)) => probe,
        Ok(Err(refused)) => return Err(placed(refused)),
        Err(_) => {
            return Err(KeelError::unavailable(ERROR_SLOW).field("host").param(
                DETAIL,
                format!("no answer within {} seconds", PROBE_WAIT.as_secs()),
            ));
        }
    };
    let mut found = judged(probe)?;
    found.place = place.print();
    Ok(found)
}

fn probed_at(found: &Found, place: &Place) -> Result<()> {
    if found.place == place.print() {
        Ok(())
    } else {
        Err(unchecked())
    }
}

fn judged(probe: Probe) -> Result<Found> {
    let version = shown_version(&probe);
    if !probe.supported {
        return Err(KeelError::validation(ERROR_UNSUPPORTED)
            .field("host")
            .param(
                DETAIL,
                format!("{version}; the panel needs {} or newer", probe.minimum),
            ));
    }
    if probe.agent_journal {
        return Err(KeelError::validation(ERROR_AGENT).field("host").param(
            DETAIL,
            "the schema keel_agent of a host agent is on this server",
        ));
    }
    let mut rights_missing = Vec::new();
    if !probe.superuser {
        if !probe.create_databases {
            rights_missing.push(RIGHT_DATABASES.to_owned());
        }
        if !probe.create_logins {
            rights_missing.push(RIGHT_LOGINS.to_owned());
        }
    }
    if rights_missing.len() == 2 {
        return Err(KeelError::validation(ERROR_POWERLESS)
            .field("login")
            .param(DETAIL, probe.login));
    }
    Ok(Found {
        place: String::new(),
        version,
        identity: probe.identity,
        superuser: probe.superuser,
        rights_missing,
        public_schema_open: probe.public_schema_open,
    })
}

fn shown_version(probe: &Probe) -> String {
    let release = probe
        .version
        .split(['-', ' '])
        .next()
        .unwrap_or(probe.version.as_str());
    match probe.flavor {
        Flavor::Postgresql => format!("PostgreSQL {}.{}", probe.major, probe.minor),
        Flavor::Mariadb => format!("MariaDB {release}"),
        Flavor::Mysql => format!("MySQL {release}"),
    }
}

fn placed(refused: KeelError) -> KeelError {
    let field = match refused.key() {
        "dbclient.error.host" | "dbclient.error.connect" | "dbclient.error.timeout" => Some("host"),
        "dbclient.error.tls" | "dbclient.error.public_address" => Some("tls"),
        "dbclient.error.auth" | "dbclient.error.password" => Some("password"),
        "dbclient.error.unsupported" => Some("kind"),
        "dbclient.error.not_found" => Some("maintenanceDb"),
        "dbclient.error.denied" => Some("login"),
        _ => None,
    };
    match field {
        Some(field) => refused.field(field),
        None => refused,
    }
}

fn is_answer(error: &KeelError) -> bool {
    error.key().starts_with("dbclient.error.")
        || matches!(
            error.key(),
            ERROR_SLOW | ERROR_UNSUPPORTED | ERROR_POWERLESS | ERROR_AGENT
        )
}

fn detail_of(error: &KeelError) -> Option<String> {
    error
        .params()
        .get(DETAIL)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

async fn moved<C: ConnectionTrait>(
    db: &C,
    current: &server::Model,
    found: &Found,
) -> Result<Option<Failure>> {
    let Some(identity) = found.identity.as_deref() else {
        return Ok(None);
    };
    if let Some(stored) = current.identity.as_deref() {
        return Ok((stored != identity).then(|| Failure {
            key: ERROR_MOVED.to_owned(),
            detail: Some("the identity of the server changed".to_owned()),
        }));
    }
    let twin = server::Entity::find()
        .filter(server::Column::Kind.eq(current.kind.as_str()))
        .filter(server::Column::Identity.eq(identity))
        .filter(server::Column::Id.ne(current.id.as_str()))
        .one(db)
        .await?;
    Ok(twin.map(|twin| Failure {
        key: ERROR_TWIN.to_owned(),
        detail: Some(twin.name),
    }))
}

async fn serialise<C: ConnectionTrait>(tx: &C) -> Result<()> {
    tx.execute(Statement::from_string(DbBackend::Postgres, SERIALISE))
        .await?;
    Ok(())
}

async fn refuse_name<C: ConnectionTrait>(db: &C, name: &str, except: Option<&str>) -> Result<()> {
    let mut select = server::Entity::find().filter(server::Column::Name.eq(name));
    if let Some(except) = except {
        select = select.filter(server::Column::Id.ne(except));
    }
    match select.one(db).await? {
        Some(_) => Err(KeelError::conflict(ERROR_EXISTS)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

async fn refuse_twin<C: ConnectionTrait>(
    db: &C,
    kind: Engine,
    identity: Option<&str>,
    except: Option<&str>,
) -> Result<()> {
    let Some(identity) = identity else {
        return Ok(());
    };
    let mut select = server::Entity::find()
        .filter(server::Column::Kind.eq(kind.as_str()))
        .filter(server::Column::Identity.eq(identity));
    if let Some(except) = except {
        select = select.filter(server::Column::Id.ne(except));
    }
    match select.one(db).await? {
        Some(twin) => Err(KeelError::conflict(ERROR_SAME)
            .field("host")
            .param("existing", twin.name)),
        None => Ok(()),
    }
}

async fn refuse_own_login<C: ConnectionTrait>(
    db: &C,
    kind: Engine,
    found: &Found,
    login: &str,
) -> Result<()> {
    if kind != Engine::Postgresql || found.identity.is_none() {
        return Ok(());
    }
    let own = own(db).await?;
    if found.identity == own.identity && login == own.role {
        Err(KeelError::validation(ERROR_OWN_LOGIN)
            .field("login")
            .param("role", own.role))
    } else {
        Ok(())
    }
}

async fn refuse_replaced<C: ConnectionTrait>(
    db: &C,
    current: &server::Model,
    found: Option<&str>,
) -> Result<()> {
    let (Some(found), Some(stored)) = (found, current.identity.as_deref()) else {
        return Ok(());
    };
    if found == stored {
        return Ok(());
    }
    let databases = database::Entity::find()
        .filter(database::Column::ServerId.eq(current.id.as_str()))
        .count(db)
        .await?;
    let logins = login::Entity::find()
        .filter(login::Column::ServerId.eq(current.id.as_str()))
        .count(db)
        .await?;
    if databases == 0 && logins == 0 {
        Ok(())
    } else {
        Err(KeelError::conflict(ERROR_REPLACED)
            .field("host")
            .param("name", current.name.as_str())
            .param("databases", databases)
            .param("logins", logins))
    }
}

async fn counts<C: ConnectionTrait>(db: &C) -> Result<HashMap<String, u64>> {
    let rows: Vec<(String, i64)> = database::Entity::find()
        .select_only()
        .column(database::Column::ServerId)
        .column_as(database::Column::Id.count(), "databases")
        .group_by(database::Column::ServerId)
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(server, count)| (server, u64::try_from(count).unwrap_or(0)))
        .collect())
}

fn seal<P>(call: &Call<P>, password: &Secret) -> Result<String> {
    call.require::<dyn SecretCipher>()?
        .seal(password.expose().as_bytes())
}

fn opened<P>(call: &Call<P>, row: &server::Model) -> Result<Password> {
    unsealed(call.require::<dyn SecretCipher>()?.as_ref(), row)
}

pub(crate) fn target(row: &server::Model, cipher: &dyn SecretCipher) -> Result<Server> {
    fixed(row)?;
    let place = Place::stored(row)?;
    Ok(place.server(unsealed(cipher, row)?))
}

fn unsealed(cipher: &dyn SecretCipher, row: &server::Model) -> Result<Password> {
    let sealed = row
        .password_enc
        .as_deref()
        .ok_or_else(|| stored(row, "password"))?;
    let bytes = cipher.open(sealed)?;
    String::from_utf8(bytes)
        .map(Password::new)
        .map_err(|_| KeelError::internal(ERROR_SEALED).param("server", row.id.as_str()))
}

fn typed(password: Option<&Secret>) -> Option<&Secret> {
    password.filter(|password| !password.expose().is_empty())
}

fn named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(KeelError::validation(ERROR_NAME).field("name"));
    }
    Ok(name.to_owned())
}

pub(crate) fn fixed(row: &server::Model) -> Result<()> {
    if row.id == LOCAL || row.via == VIA_AGENT {
        Err(KeelError::forbidden(ERROR_LOCAL))
    } else {
        Ok(())
    }
}

fn by_hand(row: &server::Model) -> Result<()> {
    fixed(row)?;
    if row.cluster.is_some() {
        Err(KeelError::forbidden(ERROR_CLUSTER))
    } else {
        Ok(())
    }
}

fn refuse_kind_change(given: Option<Engine>, kind: Engine) -> Result<()> {
    match given {
        Some(given) if given != kind => Err(KeelError::validation(ERROR_KIND).field("kind")),
        _ => Ok(()),
    }
}

fn retype() -> KeelError {
    KeelError::validation(ERROR_RETYPE).field("password")
}

pub(crate) fn unchecked() -> KeelError {
    KeelError::internal(ERROR_UNCHECKED)
}

pub(crate) fn forged() -> KeelError {
    KeelError::forbidden(ERROR_FORGED)
}

pub(crate) fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn port_of(row: &server::Model) -> Result<u16> {
    row.port
        .and_then(|port| u16::try_from(port).ok())
        .ok_or_else(|| stored(row, "port"))
}

fn encryption_of(row: &server::Model) -> Result<Encryption> {
    match (row.tls.as_deref(), row.ca_pem.is_some()) {
        (Some(TLS_VERIFY), false) => Ok(Encryption::Verify),
        (Some(TLS_VERIFY), true) => Ok(Encryption::Ca),
        (Some(TLS_OFF), _) => Ok(Encryption::Off),
        _ => Err(stored(row, "tls")),
    }
}

fn stored(row: &server::Model, field: &str) -> KeelError {
    KeelError::internal(ERROR_STORED)
        .param("server", row.id.as_str())
        .param("field", field)
}

fn view(row: server::Model) -> View {
    View {
        identified: row.identity.is_some(),
        port: row.port.and_then(|port| u16::try_from(port).ok()),
        tls: row.tls.as_deref().map(|tls| {
            match (tls, row.ca_pem.is_some()) {
                (TLS_VERIFY, true) => ENCRYPTION_CA,
                (TLS_VERIFY, false) => TLS_VERIFY,
                _ => TLS_OFF,
            }
            .to_owned()
        }),
        id: row.id,
        name: row.name,
        kind: row.kind,
        via: row.via,
        host: row.socket.or(row.host),
        login: row.login,
        maintenance_db: row.maintenance_db,
        ca_pem: row.ca_pem,
        version: row.version,
        superuser: row.superuser,
        rights_missing: row.rights_missing,
        public_schema_open: row.public_schema_open,
        state: row.state,
        error: row.error,
        detail: row.detail,
        checked_at: row.checked_at,
    }
}

pub(crate) fn address(row: &server::Model) -> String {
    match (row.socket.as_ref(), row.host.as_ref(), row.port) {
        (Some(folder), _, Some(port)) => format!("host={folder} port={port}"),
        (_, Some(host), Some(port)) if host.contains(':') => format!("[{host}]:{port}"),
        (_, Some(host), Some(port)) => format!("{host}:{port}"),
        (_, Some(host), None) => host.clone(),
        (_, None, _) => String::new(),
    }
}

fn listed(texts: &dyn Texts, lang: &str, row: server::Model, databases: u64) -> Listed {
    let local = row.via == VIA_AGENT;
    let address = if local {
        say(texts, lang, LOCAL_ADDRESS, json!({}))
    } else {
        address(&row)
    };
    let encryption = match (local, row.tls.as_deref(), row.ca_pem.is_some()) {
        (true, _, _) => ENCRYPTION_AGENT,
        _ if row.cluster.is_some() => ENCRYPTION_MACHINE,
        (false, Some(TLS_VERIFY), true) => ENCRYPTION_CA,
        (false, Some(TLS_VERIFY), false) => TLS_VERIFY,
        _ => TLS_OFF,
    };
    let notice = if local {
        None
    } else if row.superuser {
        Some(NOTICE_SUPERUSER)
    } else if !row.rights_missing.is_empty() {
        Some(NOTICE_RIGHTS)
    } else if row.public_schema_open {
        Some(NOTICE_PUBLIC)
    } else if row.identity.is_none() {
        Some(NOTICE_UNIDENTIFIED)
    } else {
        None
    };
    let error = row.error.as_deref().map(|key| {
        say(
            texts,
            lang,
            key,
            json!({ DETAIL: row.detail.clone().unwrap_or_default() }),
        )
    });
    Listed {
        name: shown_name(texts, lang, &row),
        address,
        encryption: encryption.to_owned(),
        notice: notice.map(str::to_owned),
        databases,
        error,
        id: row.id,
        kind: row.kind,
        via: row.via,
        version: row.version,
        cluster: row.cluster,
        state: row.state,
        checked_at: row.checked_at,
    }
}

fn findings(texts: &dyn Texts, lang: &str, row: &server::Model, own: &Own) -> Vec<String> {
    if row.via == VIA_AGENT {
        return Vec::new();
    }
    let name = shown_name(texts, lang, row);
    let named = json!({ "name": name });
    let mut notes = Vec::new();
    if own.is(row) {
        notes.push(say(
            texts,
            lang,
            NOTE_OWN,
            json!({ "name": name, "database": own.database, "role": own.role }),
        ));
    }
    if row.superuser {
        notes.push(say(texts, lang, NOTE_SUPERUSER, named.clone()));
    }
    for right in &row.rights_missing {
        let key = match right.as_str() {
            RIGHT_DATABASES => NOTE_DATABASES,
            RIGHT_LOGINS => NOTE_LOGINS,
            _ => continue,
        };
        notes.push(say(texts, lang, key, named.clone()));
    }
    if row.public_schema_open {
        notes.push(say(texts, lang, NOTE_PUBLIC, named.clone()));
    }
    if row.tls.as_deref() == Some(TLS_OFF) && row.cluster.is_none() {
        notes.push(say(texts, lang, NOTE_PLAIN, named.clone()));
    }
    if row.identity.is_none() {
        notes.push(say(texts, lang, NOTE_UNIDENTIFIED, named));
    }
    notes
}

pub(crate) fn shown_name(texts: &dyn Texts, lang: &str, row: &server::Model) -> String {
    if row.id == LOCAL {
        say(texts, lang, LOCAL_NAME, json!({}))
    } else if row.cluster.is_some() {
        say(texts, lang, CLUSTER_NAME, json!({}))
    } else {
        row.name.clone()
    }
}

pub(crate) fn say(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(agent_journal: bool) -> Probe {
        Probe {
            flavor: Flavor::Mariadb,
            version: "11.8.3-MariaDB".to_owned(),
            major: 11,
            minor: 8,
            login: "keel_panel@%".to_owned(),
            create_databases: true,
            create_logins: true,
            superuser: false,
            minimum: "MariaDB 10.6",
            supported: true,
            public_schema_open: false,
            identity: Some("uid".to_owned()),
            agent_journal,
        }
    }

    #[test]
    fn a_server_holding_the_journal_of_a_host_agent_is_refused_and_a_check_stores_why() {
        let refused = judged(probe(true)).expect_err("the server of an agent is refused");
        assert_eq!(refused.key(), ERROR_AGENT);
        assert!(is_answer(&refused));
        assert_eq!(
            judged(probe(false)).expect("a plain server").version,
            "MariaDB 11.8.3"
        );
    }

    fn connected(ca_pem: Option<&str>) -> server::Model {
        let now = Utc::now();
        server::Model {
            id: "db1".to_owned(),
            name: "db1".to_owned(),
            kind: KIND_MARIADB.to_owned(),
            via: VIA_NETWORK.to_owned(),
            host: Some("db.example.com".to_owned()),
            port: Some(3307),
            login: Some("keel_panel".to_owned()),
            password_enc: None,
            maintenance_db: None,
            tls: Some(TLS_VERIFY.to_owned()),
            ca_pem: ca_pem.map(str::to_owned),
            default_hosts: Vec::new(),
            identity: None,
            version: None,
            superuser: false,
            rights_missing: Vec::new(),
            public_schema_open: false,
            state: STATE_CONNECTED.to_owned(),
            error: None,
            detail: None,
            checked_at: None,
            unassigned_count: None,
            cluster: None,
            socket: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn edited(row: &server::Model, changes: Value) -> Result<Place> {
        let mut params = json!({
            "id": "db1", "name": "db1", "host": "db.example.com", "login": "keel_panel",
        });
        let named = changes.as_object().expect("an object").clone();
        params.as_object_mut().expect("an object").extend(named);
        let params: ServerEdit = serde_json::from_value(params).expect("params");
        params.place(Engine::Mariadb, row)
    }

    #[test]
    fn an_edit_keeps_the_port_the_encryption_and_the_certificate_it_does_not_name() {
        for row in [connected(None), connected(Some("a certificate"))] {
            let place = edited(&row, json!({})).expect("a place");
            let before = Place::stored(&row).expect("a stored place");
            assert_eq!(place.print(), before.print());
            assert!(place.reaches(&row));
        }
        let row = connected(Some("a certificate"));
        for changes in [
            json!({ "port": null }),
            json!({ "tls": "verify" }),
            json!({ "tls": "off" }),
            json!({ "caPem": "another certificate" }),
            json!({ "tls": "verify", "caPem": "" }),
        ] {
            let place = edited(&row, changes.clone()).expect("a place");
            assert!(!place.reaches(&row), "{changes}");
        }
        let plain = server::Model {
            tls: Some(TLS_OFF.to_owned()),
            ..connected(None)
        };
        let given = json!({ "caPem": "another certificate" });
        let named = json!({ "tls": "verify", "caPem": "another certificate" });
        for (row, changes, wanted) in [
            (connected(None), json!({ "tls": "ca" }), ERROR_CA),
            (row.clone(), json!({ "caPem": null }), ERROR_CA),
            (row, named, ERROR_ALONE),
            (connected(None), given.clone(), ERROR_ALONE),
            (plain, given, ERROR_ALONE),
        ] {
            let refused = edited(&row, changes).err().expect("a refusal");
            assert_eq!(refused.key(), wanted);
            assert_eq!(refused.field_path(), Some("caPem"));
        }
    }

    #[test]
    fn a_server_at_another_address_or_port_is_verified_unless_the_edit_turns_encryption_off() {
        let plain = server::Model {
            tls: Some(TLS_OFF.to_owned()),
            ..connected(None)
        };
        for (changes, wanted) in [
            (json!({}), Encryption::Off),
            (json!({ "host": " DB.example.com" }), Encryption::Off),
            (json!({ "host": "other.example.com" }), Encryption::Verify),
            (json!({ "port": 3308 }), Encryption::Verify),
            (json!({ "port": 3308, "tls": "off" }), Encryption::Off),
        ] {
            let place = edited(&plain, changes.clone()).expect("a place");
            assert_eq!(place.tls, wanted, "{changes}");
        }
        for (ca_pem, wanted) in [
            (None, Encryption::Verify),
            (Some("a certificate"), Encryption::Ca),
        ] {
            let moved = json!({ "host": "other.example.com" });
            let place = edited(&connected(ca_pem), moved).expect("a place");
            assert_eq!((place.tls, place.ca_pem.as_deref()), (wanted, ca_pem));
        }
    }
}
