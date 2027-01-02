use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use keel_types::{
    Account, BootProblems, CallError, DashboardLayout, DownloadFile, Event, EventSubject, Id,
    Level, Mode, Principal, TaskState, TaskTitle,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::access::AccountScope;
use crate::call::Call;
use crate::context::Context;
use crate::db::Db;
use crate::error::Result;
use crate::product::ProductManifest;
use crate::registrar::{Before, BeforeHook, Registrar};
use crate::secret::Secret;
use crate::settings::SettingsSource;
use crate::stream::ByteStream;
use crate::task::{TaskHandle, TaskStop};

pub const ASSISTANT_ENABLED: &str = "keel.assistant.enabled";

pub async fn assistant_enabled(settings: Option<&dyn SettingsSource>, db: &Db) -> Result<bool> {
    let Some(settings) = settings else {
        return Ok(false);
    };
    let value = settings
        .resolve(ASSISTANT_ENABLED, Id::ROOT_ACCOUNT, db)
        .await?;
    Ok(value == Some(Value::Bool(true)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelAddress(pub &'static str);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnNames(BTreeSet<String>);

impl FromIterator<String> for OwnNames {
    fn from_iter<I: IntoIterator<Item = String>>(names: I) -> Self {
        Self(names.into_iter().collect())
    }
}

impl OwnNames {
    pub fn holds(&self, name: &str) -> bool {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        self.0
            .iter()
            .any(|own| *own == name || is_under(own, &name) || is_under(&name, own))
    }
}

fn is_under(wildcard: &str, name: &str) -> bool {
    wildcard
        .strip_prefix("*.")
        .zip(name.split_once('.'))
        .is_some_and(|(parent, (_, rest))| parent == rest)
}

#[async_trait]
pub trait PanelNames: Send + Sync {
    async fn own(&self, db: &Db) -> Result<OwnNames>;
    fn named_by(&self, setting: &str, value: &Value) -> Result<Option<OwnNames>>;
}

#[derive(Clone, Debug)]
pub enum Credential {
    Bearer(Secret),
    Session(Secret),
    Assistant(Secret),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Client {
    pub ip: Option<IpAddr>,
    pub user_agent: Option<String>,
    pub session: Option<String>,
    pub token: Option<String>,
    #[serde(skip)]
    pub arrival: Option<Arrival>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub peer: SocketAddr,
    pub forwarded: Option<Forwarded>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forwarded {
    pub address: IpAddr,
    pub port: NonZeroU16,
}

#[derive(Clone, Debug)]
pub struct Authenticated {
    pub principal: Principal,
    pub session: Option<String>,
    pub token: Option<String>,
}

#[derive(Clone, Debug)]
pub enum SessionChange {
    Set(Secret),
    Keep { token: Secret, seconds: i64 },
    Clear,
}

#[async_trait]
pub trait Authenticator: Send + Sync {
    async fn authenticate(
        &self,
        credential: &Credential,
        client: &Client,
        db: &Db,
    ) -> Result<Option<Authenticated>>;
}

#[async_trait]
pub trait OnBehalf: Send + Sync {
    async fn act_for(&self, caller: &Principal, header: &str, db: &Db)
    -> Result<Option<Principal>>;
}

#[async_trait]
pub trait PeerReach: Send + Sync {
    async fn reaches(&self, link: Id, principal: &Principal, db: &Db) -> Result<bool>;
    async fn customer(&self, link: Id, external_id: &str, db: &Db) -> Result<Option<Principal>>;
    async fn admits(&self, principal: &Principal, origin: Option<&str>, db: &Db) -> Result<bool>;
    async fn holds(&self, link: Id, token: &str, db: &Db) -> Result<bool>;
}

#[derive(Clone, Debug)]
pub struct PeerLink {
    pub id: Id,
    pub instance: Id,
    pub url: String,
    pub token: Secret,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedLink {
    pub id: Id,
    pub instance: Id,
    pub url: Option<String>,
    pub products: Vec<String>,
    pub code: Option<Id>,
}

#[async_trait]
pub trait PeerLinks: Send + Sync {
    async fn offering(&self, product: &str, db: &Db) -> Result<Option<PeerLink>>;
    async fn listed(&self, db: &Db) -> Result<Vec<ListedLink>>;
    async fn link(&self, id: Id, db: &Db) -> Result<Option<PeerLink>>;
}

pub async fn peer_sees(
    reach: Option<&dyn PeerReach>,
    accounts: &dyn AccountSource,
    principal: &Principal,
    event: &Event,
    db: &Db,
) -> Result<bool> {
    let (Some(reach), Some(subject)) = (reach, event.subject.as_ref()) else {
        return Ok(true);
    };
    if subject.kind != crate::svc::SUBJECT {
        return Ok(true);
    }
    let origin = match subject.account_id {
        Some(account) => accounts
            .by_id(account, db)
            .await?
            .and_then(|account| account.origin),
        None => None,
    };
    reach.admits(principal, origin.as_deref(), db).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPrincipal {
    pub account: Id,
    pub login: String,
    pub level: Level,
    pub role: String,
    pub lang: String,
}

#[async_trait]
pub trait PrincipalSource: Send + Sync {
    async fn by_id(&self, id: Id, db: &Db) -> Result<Option<Principal>>;
    async fn by_login(&self, login: &str, db: &Db) -> Result<Option<Principal>>;
    async fn by_external(
        &self,
        origin: &str,
        external_id: &str,
        db: &Db,
    ) -> Result<Option<Principal>>;
    async fn of_external_id(&self, external_id: &str, db: &Db) -> Result<Vec<Principal>>;
    async fn at_or_above(&self, level: Level, db: &Db) -> Result<Vec<Principal>>;
    async fn of_account(&self, account: Id, db: &Db) -> Result<Vec<Principal>>;
    async fn touch_acl(&self, id: Id, db: &Db) -> Result<()>;
    async fn create(
        &self,
        principal: NewPrincipal,
        now: DateTime<Utc>,
        db: &Db,
    ) -> Result<Principal>;
}

const PRINCIPAL: &str = "keel.principal";
const PRINCIPAL_CREATED: &str = "keel.principal.created";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PrincipalCreated<'a> {
    id: Id,
    login: &'a str,
    account_id: Id,
}

pub fn principal_created<P>(call: &Call<P>, id: Id, login: &str, account: Id) -> Result<()> {
    call.emit_about(
        PRINCIPAL_CREATED,
        EventSubject {
            kind: PRINCIPAL.to_owned(),
            id,
            account_id: Some(account),
        },
        &PrincipalCreated {
            id,
            login,
            account_id: account,
        },
    )
}

#[async_trait]
pub trait ProblemCounter: Send + Sync {
    async fn counts(&self, principal: &Principal, db: &Db) -> Result<BootProblems>;
}

#[async_trait]
pub trait PermissionSource: Send + Sync {
    async fn grants(&self, principal: Id, db: &Db) -> Result<BTreeMap<String, bool>>;
}

pub trait PermissionCatalogue: Send + Sync {
    fn registered(&self, key: &str) -> bool;
    fn holds(&self, principal: &Principal, key: &str) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceOwner {
    pub component: String,
    pub title_key: String,
    pub stopped: bool,
    pub turn_on: Vec<String>,
    pub turn_on_titles: Vec<String>,
}

#[async_trait]
pub trait Components: Send + Sync {
    fn shown(&self, key: &str) -> bool;
    fn paused(&self, key: &str) -> bool;
    fn owner_of(&self, service: &str) -> Option<ServiceOwner>;
    async fn recorded_off(&self, db: &Db, id: &str) -> Result<bool>;
}

#[derive(Clone, Debug)]
pub struct Installation {
    pub instance: Option<Id>,
    pub products: Vec<&'static ProductManifest>,
}

#[async_trait]
pub trait AccountSource: Send + Sync {
    async fn ancestry(&self, account: Id, db: &Db) -> Result<Vec<Id>>;
    async fn by_id(&self, account: Id, db: &Db) -> Result<Option<Account>>;
    async fn of_external_id(&self, external_id: &str, db: &Db) -> Result<Vec<Account>>;

    async fn held_by_id(&self, account: Id, db: &Db) -> Result<Option<Account>> {
        self.by_id(account, db).await
    }
}

const SYSTEM_KIND: &str = "system";
const RESELLER_KIND: &str = "reseller";

pub fn level_fits(level: Level, kind: &str) -> bool {
    match level {
        Level::Admin | Level::Owner => kind == SYSTEM_KIND,
        Level::Reseller => kind == RESELLER_KIND,
        Level::Service | Level::User => true,
        Level::Guest => false,
    }
}

pub fn account_chain(account: &'static str) -> String {
    format!("(string_to_array(btrim({account}.path, '/'), '/') || {account}.id)")
}

pub fn account_in_service(account_id: &'static str) -> String {
    in_service(account_id, "")
}

pub fn account_itself_in_service(account_id: &'static str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM keel_account own WHERE own.id = {account_id} \
         AND own.state = 'active')"
    )
}

pub fn account_in_service_since(account_id: &'static str, since: &'static str) -> String {
    in_service(account_id, &format!(" OR up.suspended_at >= {since}"))
}

fn in_service(account_id: &str, since: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM keel_account own WHERE own.id = {account_id} \
         AND NOT EXISTS (SELECT 1 FROM unnest({chain}) AS link(id) \
         LEFT JOIN keel_account up ON up.id = link.id \
         WHERE up.id IS NULL OR up.state <> 'active'{since}))",
        chain = account_chain("own"),
    )
}

#[async_trait]
pub trait LimitSource: Send + Sync {
    async fn effective(&self, key: &str, account: Id, db: &Db) -> Result<Option<u64>>;
    async fn store(&self, key: &str, account: Id, value: Option<u64>, db: &Db) -> Result<()>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub lang: Option<String>,
    pub tz: Option<String>,
}

#[async_trait]
pub trait PreferenceSource: Send + Sync {
    async fn preferences(&self, principal: Id, db: &Db) -> Result<Preferences>;
    async fn dashboard(&self, principal: Id, db: &Db) -> Result<Option<DashboardLayout>>;
}

pub trait LanguageSource: Send + Sync {
    fn languages(&self) -> Vec<String>;
}

pub trait Texts: Send + Sync {
    fn text(&self, lang: &str, key: &str, params: &Value) -> Option<String>;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManifestPatch {
    pub name: Option<String>,
    pub logo: Option<String>,
    pub hue: Option<u16>,
    pub chroma: Option<f64>,
}

impl ManifestPatch {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.logo.is_none() && self.hue.is_none() && self.chroma.is_none()
    }
}

#[async_trait]
pub trait ManifestSource: Send + Sync {
    async fn patch(&self, host: &str, db: &Db) -> Result<Option<ManifestPatch>>;
}

pub trait SecretCipher: Send + Sync {
    fn seal(&self, plaintext: &[u8]) -> Result<String>;
    fn open(&self, sealed: &str) -> Result<Vec<u8>>;
}

#[async_trait]
pub trait SecondFactorSource: Send + Sync {
    async fn enrolled(&self, principal: Id, db: &Db) -> Result<bool>;
}

#[async_trait]
pub trait PasswordStore: Send + Sync {
    async fn set(&self, principal: Id, login: &str, password: &Secret, db: &Db) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub value: String,
    pub verified: bool,
}

#[async_trait]
pub trait AddressSource: Send + Sync {
    async fn email(&self, principal: Id, db: &Db) -> Result<Option<Address>>;

    async fn last_confirmed(&self, principal: Id, db: &Db) -> Result<Option<String>> {
        Ok(self
            .email(principal, db)
            .await?
            .filter(|address| address.verified)
            .map(|address| address.value))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReachCaller<'a> {
    principal: &'a Principal,
    scope: &'a AccountScope,
    session: bool,
}

impl<'a> ReachCaller<'a> {
    pub fn of<P>(call: &'a Call<P>) -> Self {
        Self {
            principal: call.principal(),
            scope: call.account_scope(),
            session: call
                .client_slot()
                .is_some_and(|client| client.session.is_some()),
        }
    }

    pub fn principal(&self) -> &'a Principal {
        self.principal
    }

    pub fn scope(&self) -> &'a AccountScope {
        self.scope
    }

    pub fn session(&self) -> bool {
        self.session
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    pub password: bool,
    pub enter: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordMoment {
    Never,
    Set(DateTime<Utc>),
}

#[async_trait]
pub trait SignInReach: Send + Sync {
    async fn reach(
        &self,
        caller: ReachCaller<'_>,
        principals: &[Id],
        db: &Db,
    ) -> Result<BTreeMap<Id, Reach>>;

    async fn password_set_at(
        &self,
        caller: ReachCaller<'_>,
        principal: Id,
        db: &Db,
    ) -> Result<Option<PasswordMoment>>;
}

pub trait CallExt {
    fn client(&self) -> Option<&Client>;
    fn session(&self, change: SessionChange);
    fn signs_in(&self, login: &str);
}

pub trait ContextExt {
    fn db(&self) -> Db;
    fn data_dir(&self) -> &Path;
}

impl ContextExt for Context {
    fn db(&self) -> Db {
        self.db_slot().clone()
    }

    fn data_dir(&self) -> &Path {
        self.data_dir_slot()
    }
}

impl<P> CallExt for Call<P> {
    fn client(&self) -> Option<&Client> {
        self.client_slot()
    }

    fn session(&self, change: SessionChange) {
        self.record_session(change);
    }

    fn signs_in(&self, login: &str) {
        self.sign_in_as(login);
    }
}

pub fn call_with<P, T>(call: &Call<P>, params: T) -> Call<T> {
    Call::from_parts(call.state_clone(), params)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub request_id: String,
    pub function: String,
    pub module: String,
    pub mode: Mode,
    pub principal: Principal,
    pub client: Option<Client>,
    pub params: Value,
    pub subject: Option<String>,
    pub result: Option<Value>,
    pub nodes: Vec<Id>,
    pub outcome: AuditOutcome,
    pub at: DateTime<Utc>,
    pub elapsed: Duration,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "result")]
pub enum AuditOutcome {
    Committed,
    Failed { error: CallError },
}

impl AuditOutcome {
    pub fn is_committed(&self) -> bool {
        matches!(self, AuditOutcome::Committed)
    }
}

pub trait AuditSink: Send + Sync {
    fn record(&self, event: AuditEvent);
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskSpec {
    pub function: String,
    pub params: Value,
    pub principal: Principal,
    pub class: String,
    pub sequence: Vec<String>,
    pub resumable: bool,
    pub request_id: Option<String>,
}

#[async_trait]
pub trait TaskRunner: Send + Sync {
    async fn spawn(&self, spec: TaskSpec) -> Result<Id>;
    async fn enqueue(&self, db: &Db, spec: TaskSpec) -> Result<Id>;
    async fn title(&self, _: &Db, _: Id, _: TaskTitle) -> Result<()> {
        Ok(())
    }
    async fn wake(&self, id: Id) -> Result<()>;
    async fn progress(
        &self,
        id: Id,
        done: u64,
        total: Option<u64>,
        message: Option<&str>,
    ) -> Result<()>;
    async fn log(&self, id: Id, line: &str) -> Result<()>;
    async fn checkpoint(&self, id: Id, state: Value) -> Result<()>;
    async fn cancel(&self, id: Id) -> Result<()>;
    async fn cancel_queued(&self, db: &Db, account: Id, except: Id) -> Result<u64>;
    async fn state(&self, id: Id) -> Result<TaskState>;
    async fn quiesce(&self, except: Id) -> Result<Vec<Id>>;
    fn resume(&self) -> Result<()>;
}

pub trait ParamMasker: Send + Sync {
    fn mask(&self, func: &str, params: &mut Value) -> Result<()>;
}

pub trait TaskGate: Send + Sync {
    fn admits(&self, func: &str, principal: &Principal) -> Result<()>;
}

#[async_trait]
pub trait TaskSink: Send + Sync {
    fn id(&self) -> Id;
    async fn progress(&self, done: u64, total: Option<u64>, message: Option<&str>) -> Result<()>;
    async fn log(&self, line: &str) -> Result<()>;
    async fn checkpoint(&self, state: Value) -> Result<()>;
    fn resume_from(&self) -> Option<Value>;
    fn stop(&self) -> Option<TaskStop>;
    fn output_path(&self) -> PathBuf;
    fn stored(&self, file: DownloadFile);
}

#[derive(Clone, Debug, Default)]
pub struct CallerOptions {
    pub request_id: Option<String>,
    pub task: Option<TaskHandle>,
}

#[async_trait]
pub trait Caller: Send + Sync {
    async fn call(
        &self,
        principal: Principal,
        func: &str,
        params: Value,
        options: CallerOptions,
    ) -> Result<Value>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub principal: Id,
    pub account: Id,
    pub kind: String,
    pub data: Value,
}

pub trait LiveEvents: Send + Sync {
    fn publish(&self, frame: Frame);
}

pub struct LockGuard {
    held: Box<dyn Any + Send>,
}

impl LockGuard {
    pub fn new(held: impl Any + Send) -> Self {
        Self {
            held: Box::new(held),
        }
    }

    pub fn held<T: Any>(&self) -> Option<&T> {
        self.held.downcast_ref::<T>()
    }
}

impl fmt::Debug for LockGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LockGuard")
    }
}

#[async_trait]
pub trait AdvisoryLock: Send + Sync {
    async fn take(&self, key: i64) -> Result<LockGuard>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub keel: String,
    pub at: DateTime<Utc>,
    pub instance: Option<String>,
    pub schema: String,
    pub products: Vec<BackupProduct>,
    pub modules: Vec<BackupModule>,
    pub tables: Vec<BackupTable>,
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    pub config: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<BackupLeftOut>,
    pub data: Vec<String>,
    pub secret_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupLeftOut {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without: Option<String>,
}

impl fmt::Display for BackupLeftOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} of the configuration directory is not in the backup, since it is for root alone: {}",
            self.file,
            self.without
                .as_deref()
                .unwrap_or("as root, keep a copy of it yourself")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProduct {
    pub id: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupModule {
    pub id: String,
    pub version: String,
    pub ledger: Option<String>,
    pub applied: u32,
    pub head: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupTable {
    pub name: String,
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupCreated {
    pub archive: PathBuf,
    pub bytes: u64,
    pub manifest: BackupManifest,
}

pub struct BackupPlan {
    pub customer_data: bool,
    pub passphrase: Option<Zeroizing<String>>,
}

impl Default for BackupPlan {
    fn default() -> Self {
        Self {
            customer_data: true,
            passphrase: None,
        }
    }
}

impl fmt::Debug for BackupPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupPlan")
            .field("customer_data", &self.customer_data)
            .field("passphrase", &self.passphrase.as_ref().map(|_| "***"))
            .finish()
    }
}

#[async_trait]
pub trait Backups: Send + Sync {
    fn directory(&self) -> PathBuf;
    async fn create(&self, archive: &Path) -> Result<BackupCreated>;
    async fn create_with(&self, archive: &Path, plan: BackupPlan) -> Result<BackupCreated>;
    async fn inspect(&self, archive: &Path) -> Result<BackupManifest>;
    fn admits(&self, manifest: &BackupManifest) -> Result<()>;
    async fn request_restore(&self, archive: &Path, requested_by: &str) -> Result<PathBuf>;
    async fn pending_restore(&self) -> Result<Option<PathBuf>>;
    async fn prune_dumps(&self, written: &Path) -> Result<Vec<String>>;
}

#[derive(Clone)]
pub struct StorageAccess {
    pub endpoint: String,
    pub bucket: String,
    pub folder: String,
    pub region: Option<String>,
    pub ca: Option<String>,
    pub access_key: Zeroizing<String>,
    pub secret_key: Zeroizing<String>,
}

impl fmt::Debug for StorageAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageAccess")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("folder", &self.folder)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sought {
    All,
    Server(Id),
    Copy(Id),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundCopy {
    pub id: Id,
    pub instance: Id,
    pub server: String,
    pub at: DateTime<Utc>,
    pub taken_at: DateTime<Utc>,
    pub keel: String,
    pub products: Vec<String>,
    pub file: String,
    pub size: u64,
    pub customer_data: bool,
    pub secret_key: bool,
    pub key: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadCopy {
    pub instance: Id,
    pub object: String,
    pub why: Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unreadable {
    #[error("it has a name copies do not have")]
    Name,
    #[error("it has no description")]
    NotDescribed,
    #[error("the object it describes is not there")]
    Gone,
    #[error("its description is too long")]
    Long,
    #[error("the storage does not give it back at once")]
    Archived,
    #[error("its description has a format this version of keel does not know")]
    Format,
    #[error("its description cannot be read")]
    Fields,
    #[error("it is not encrypted, and the panel never sends such a copy of itself")]
    Open,
    #[error("the file of its key is not in the storage or is damaged")]
    Key,
    #[error("the password does not open the file of its key")]
    Password,
    #[error("the signature of its description does not fit")]
    Signature,
    #[error("its description belongs to another copy")]
    Place,
    #[error("the object has another length than its description tells")]
    Length,
}

#[async_trait]
pub trait PanelCopies: Send + Sync {
    async fn look(&self, access: StorageAccess, sought: Sought) -> Result<Box<dyn FoundCopies>>;
}

#[async_trait]
pub trait FoundCopies: Send + Sync {
    fn is_locked(&self) -> bool;
    async fn unlock(&mut self, password: &Zeroizing<String>) -> Result<bool>;
    fn copies(&self) -> Vec<FoundCopy>;
    fn unread(&self) -> Vec<UnreadCopy>;
    fn passphrase(&self, id: Id) -> Option<Zeroizing<String>>;
    async fn fetch(
        &self,
        id: Id,
        into: &Path,
        stopped: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<()>;
}

#[async_trait]
pub trait OutboxSubscriber: Send + Sync {
    async fn after(&self, seq: u64, limit: u32) -> Result<Vec<Event>>;
    async fn newest(&self) -> Result<u64>;
    fn latest(&self) -> watch::Receiver<u64>;
}

#[async_trait]
pub trait EventRelay: Send + Sync {
    async fn relay(&self, event: &Event) -> Result<Option<u64>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EndpointMethod {
    Get,
    Post,
}

impl EndpointMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            EndpointMethod::Get => "GET",
            EndpointMethod::Post => "POST",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EndpointRequest {
    pub principal: Principal,
    pub client: Client,
    pub request_id: String,
    pub headers: Vec<(String, String)>,
    pub query: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl EndpointRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn param(&self, name: &str) -> impl Iterator<Item = &str> {
        self.query
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub type EndpointHandler =
    Arc<dyn Fn(EndpointRequest) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

#[derive(Clone)]
pub struct Endpoint {
    module: String,
    name: String,
    method: EndpointMethod,
    handler: EndpointHandler,
}

impl Endpoint {
    pub fn new<F, Fut>(method: EndpointMethod, name: &str, handler: F) -> Self
    where
        F: Fn(EndpointRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        Self {
            module: String::new(),
            name: name.to_owned(),
            method,
            handler: Arc::new(move |request| Box::pin(handler(request))),
        }
    }

    pub fn get<F, Fut>(name: &str, handler: F) -> Self
    where
        F: Fn(EndpointRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        Self::new(EndpointMethod::Get, name, handler)
    }

    pub fn post<F, Fut>(name: &str, handler: F) -> Self
    where
        F: Fn(EndpointRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        Self::new(EndpointMethod::Post, name, handler)
    }

    pub fn module(&self) -> &str {
        &self.module
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn method(&self) -> EndpointMethod {
        self.method
    }

    pub fn serve(&self, request: EndpointRequest) -> BoxFuture<'static, Result<Value>> {
        (self.handler)(request)
    }

    pub(crate) fn stamp(&mut self, module: &str) {
        module.clone_into(&mut self.module);
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("module", &self.module)
            .field("name", &self.name)
            .field("method", &self.method)
            .finish()
    }
}

pub type ModuleInit = Arc<dyn Fn(&mut Registrar) -> Result<()> + Send + Sync>;

#[derive(Clone)]
pub struct DataModule {
    pub id: String,
    pub version: String,
    pub init: ModuleInit,
}

impl fmt::Debug for DataModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataModule")
            .field("id", &self.id)
            .field("version", &self.version)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub id: String,
    pub version: String,
    pub refused: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Discovery {
    pub modules: Vec<DataModule>,
    pub refused: Vec<Extension>,
}

#[derive(Clone, Debug)]
pub struct Landscape {
    pub version: String,
    pub data_dir: PathBuf,
    pub modules: BTreeMap<String, String>,
    pub functions: BTreeMap<String, Level>,
    pub db: Db,
}

type Discover = Arc<dyn Fn(Landscape) -> BoxFuture<'static, Result<Discovery>> + Send + Sync>;

#[derive(Clone)]
pub struct ModuleSource {
    discover: Discover,
}

impl ModuleSource {
    pub fn new<F, Fut>(discover: F) -> Self
    where
        F: Fn(Landscape) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Discovery>> + Send + 'static,
    {
        Self {
            discover: Arc::new(move |landscape| Box::pin(discover(landscape))),
        }
    }

    pub fn discover(&self, landscape: Landscape) -> BoxFuture<'static, Result<Discovery>> {
        (self.discover)(landscape)
    }
}

impl fmt::Debug for ModuleSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleSource").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extensions(Vec<Extension>);

impl Extensions {
    pub fn new(extensions: Vec<Extension>) -> Self {
        Self(extensions)
    }

    pub fn all(&self) -> &[Extension] {
        &self.0
    }
}

#[derive(Clone)]
pub struct ExternalHook {
    function: String,
    hook: BeforeHook,
}

impl ExternalHook {
    pub fn new<F, Fut>(function: &str, hook: F) -> Self
    where
        F: Fn(Call<Value>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Before>> + Send + 'static,
    {
        Self {
            function: function.to_owned(),
            hook: Arc::new(move |call| Box::pin(hook(call))),
        }
    }

    pub fn function(&self) -> &str {
        &self.function
    }

    pub fn hook(&self) -> BeforeHook {
        Arc::clone(&self.hook)
    }
}

impl fmt::Debug for ExternalHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalHook")
            .field("function", &self.function)
            .finish_non_exhaustive()
    }
}

pub const PLUGIN_ROLE: &str = "plugin";

#[derive(Debug)]
pub struct PluginProcess {
    pub pid: u32,
    pub stdio: std::os::unix::net::UnixStream,
}

#[async_trait]
pub trait PluginLauncher: Send + Sync {
    async fn account(&self, plugin: &str, request_id: &str) -> Result<()>;

    async fn spawn(&self, plugin: &str, cmd: &[String], request_id: &str) -> Result<PluginProcess>;

    async fn stop(&self, plugin: &str, pid: Option<u32>, request_id: &str) -> Result<Option<i32>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeCall {
    Answer,
    Stream,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum NodeRoute {
    Local,
    Remote {
        stream: ByteStream,
        other: Option<String>,
    },
}

#[async_trait]
pub trait NodeLinks: Send + Sync {
    async fn open(&self, node: &Id, op: &str, args: &Value, call: NodeCall) -> Result<NodeRoute>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::CallBuilder;

    #[test]
    fn an_own_name_is_held_in_any_case_with_a_final_dot_and_under_a_wildcard() {
        let own: OwnNames = ["panel.example", "*.cloud.example"]
            .map(str::to_owned)
            .into_iter()
            .collect();
        for (name, held) in [
            ("panel.example", true),
            ("PANEL.Example.", true),
            ("a.cloud.example", true),
            ("*.example", true),
            ("cloud.example", false),
            ("a.b.cloud.example", false),
            ("www.panel.example", false),
            ("example", false),
        ] {
            assert_eq!(own.holds(name), held, "{name}");
        }
        assert!(!OwnNames::default().holds("panel.example"));
    }

    #[tokio::test]
    async fn an_endpoint_request_reads_headers_regardless_of_case_and_repeated_query_values() {
        let request = EndpointRequest {
            principal: crate::tests::principal(Level::Guest),
            client: Client::default(),
            request_id: "req-1".into(),
            headers: vec![
                ("x-keel-peer".into(), "01J9B".into()),
                ("x-keel-peer".into(), "second".into()),
            ],
            query: vec![
                ("types".into(), "dns.zone.*".into()),
                ("after".into(), "7".into()),
                ("types".into(), "svc.*".into()),
            ],
            body: b"{}".to_vec(),
        };
        assert_eq!(request.header("X-Keel-Peer"), Some("01J9B"));
        assert_eq!(request.header("x-keel-signature"), None);
        assert_eq!(
            request.param("types").collect::<Vec<_>>(),
            ["dns.zone.*", "svc.*"]
        );
        assert_eq!(request.param("limit").count(), 0);
        let endpoint = Endpoint::post("hook", |request: EndpointRequest| async move {
            Ok(serde_json::json!({ "bytes": request.body.len() }))
        });
        assert_eq!(endpoint.method(), EndpointMethod::Post);
        assert_eq!(endpoint.name(), "hook");
        assert_eq!(endpoint.module(), "");
        assert_eq!(
            endpoint.serve(request).await.unwrap(),
            serde_json::json!({ "bytes": 2 })
        );
        assert_eq!(EndpointMethod::Get.as_str(), "GET");
        assert_eq!(
            format!("{endpoint:?}"),
            "Endpoint { module: \"\", name: \"hook\", method: Post }"
        );
    }

    struct Origins;

    #[async_trait]
    impl AccountSource for Origins {
        async fn ancestry(&self, account: Id, _: &Db) -> Result<Vec<Id>> {
            Ok(vec![account])
        }

        async fn by_id(&self, account: Id, _: &Db) -> Result<Option<Account>> {
            let origin = match account.to_string().as_str() {
                "01J8A0000000000000000000A1" => Some("bill:alpha"),
                "01J8B0000000000000000000B1" => Some("bill:beta"),
                "01J8C0000000000000000000C1" => None,
                _ => return Ok(None),
            };
            Ok(Some(Account {
                id: account,
                kind: "user".into(),
                parent_id: Some(Id::ROOT_ACCOUNT),
                path: format!("/{account}"),
                state: keel_types::AccountState::Active,
                external_id: origin.map(|_| "acc-7".to_owned()),
                origin: origin.map(str::to_owned),
            }))
        }

        async fn of_external_id(&self, _: &str, _: &Db) -> Result<Vec<Account>> {
            Ok(Vec::new())
        }
    }

    struct Alpha;

    #[async_trait]
    impl PeerReach for Alpha {
        async fn reaches(&self, _: Id, _: &Principal, _: &Db) -> Result<bool> {
            unreachable!("only admits is asked")
        }

        async fn customer(&self, _: Id, _: &str, _: &Db) -> Result<Option<Principal>> {
            unreachable!("only admits is asked")
        }

        async fn admits(&self, _: &Principal, origin: Option<&str>, _: &Db) -> Result<bool> {
            Ok(origin == Some("bill:alpha"))
        }

        async fn holds(&self, _: Id, _: &str, _: &Db) -> Result<bool> {
            unreachable!("only admits is asked")
        }
    }

    fn about(kind: &str, account: Option<&str>) -> Event {
        serde_json::from_value(serde_json::json!({
            "id": Id::generate(),
            "seq": 7,
            "type": "svc.service.opened",
            "at": "2026-10-04T12:00:00Z",
            "instanceId": Id::generate(),
            "module": "svc",
            "subject": { "kind": kind, "id": Id::generate(), "accountId": account },
            "data": {}
        }))
        .expect("an event")
    }

    #[tokio::test]
    async fn a_service_event_is_seen_through_a_link_only_when_its_account_belongs_to_the_peer() {
        let db = Db::from_connection(sea_orm::DatabaseConnection::Disconnected);
        let principal = crate::tests::principal(Level::Admin);
        let seen = |reach: Option<&'static dyn PeerReach>, event: Event| {
            let principal = principal.clone();
            let db = db.clone();
            async move {
                peer_sees(reach, &Origins, &principal, &event, &db)
                    .await
                    .expect("no database is needed")
            }
        };
        let alpha: Option<&'static dyn PeerReach> = Some(&Alpha);
        let owned = Some("01J8A0000000000000000000A1");
        let foreign = Some("01J8B0000000000000000000B1");
        let local = Some("01J8C0000000000000000000C1");
        let gone = Some("01J8D0000000000000000000D1");
        assert!(seen(alpha, about(crate::svc::SUBJECT, owned)).await);
        assert!(!seen(alpha, about(crate::svc::SUBJECT, foreign)).await);
        assert!(!seen(alpha, about(crate::svc::SUBJECT, local)).await);
        assert!(!seen(alpha, about(crate::svc::SUBJECT, gone)).await);
        assert!(!seen(alpha, about(crate::svc::SUBJECT, None)).await);
        assert!(seen(alpha, about("dns.zone", foreign)).await);
        assert!(seen(None, about(crate::svc::SUBJECT, foreign)).await);
        let mut bare = about(crate::svc::SUBJECT, foreign);
        bare.subject = None;
        assert!(seen(alpha, bare).await);
    }

    #[test]
    fn a_peer_link_prints_its_address_and_never_its_token() {
        let link = PeerLink {
            id: Id::generate(),
            instance: Id::generate(),
            url: "https://dns.example:8443".into(),
            token: Secret::new("kpt_01J9B.never-printed"),
        };
        let printed = format!("{link:?}");
        assert!(printed.contains("https://dns.example:8443"), "{printed}");
        assert!(!printed.contains("never-printed"), "{printed}");
        assert_eq!(link.token.expose(), "kpt_01J9B.never-printed");
    }

    #[test]
    fn a_call_carries_the_client_of_its_request_and_records_one_session_change() {
        let client = Client {
            ip: Some("127.0.0.1".parse().expect("an address")),
            user_agent: Some("probe/1".into()),
            session: Some("abc".into()),
            ..Client::default()
        };
        let handle = CallBuilder::new(crate::tests::principal(Level::User), "req-1")
            .client(Some(client.clone()))
            .tz(chrono_tz::Asia::Tokyo)
            .read(sea_orm::DatabaseConnection::Disconnected);
        let call = handle.call(());
        assert_eq!(call.client(), Some(&client));
        assert_eq!(call.tz(), chrono_tz::Asia::Tokyo);
        assert_eq!(handle.tz(), chrono_tz::Asia::Tokyo);
        assert!(handle.take_session_change().is_none());
        call.session(SessionChange::Set(Secret::new("ks_1")));
        call.session(SessionChange::Clear);
        assert!(matches!(
            handle.take_session_change(),
            Some(SessionChange::Clear)
        ));
        assert!(handle.take_session_change().is_none());
        let bare = crate::tests::read_handle();
        assert!(bare.call(()).client().is_none());
        assert_eq!(bare.call(()).tz(), chrono_tz::UTC);
        assert_eq!(
            format!("{:?}", SessionChange::Set(Secret::new("ks_1"))),
            "Set(Secret(***))"
        );
        let kept = SessionChange::Keep {
            token: Secret::new("ks_1"),
            seconds: 60,
        };
        assert_eq!(
            format!("{kept:?}"),
            "Keep { token: Secret(***), seconds: 60 }"
        );
    }

    #[test]
    fn a_level_fits_only_the_kind_of_account_it_manages() {
        let fitting = |level| {
            ["system", "reseller", "client"]
                .into_iter()
                .filter(|kind| level_fits(level, kind))
                .collect::<Vec<_>>()
        };
        for level in [Level::Admin, Level::Owner] {
            assert_eq!(fitting(level), ["system"]);
        }
        assert_eq!(fitting(Level::Reseller), ["reseller"]);
        for level in [Level::Service, Level::User] {
            assert_eq!(fitting(level), ["system", "reseller", "client"]);
        }
        assert!(fitting(Level::Guest).is_empty());
    }

    #[tokio::test]
    async fn an_external_hook_names_its_function_and_answers_through_its_closure() {
        let hook = ExternalHook::new("dns.zone.delete", |call: Call<Value>| async move {
            Ok(Before::Enrich(
                serde_json::json!({ "seen": call.params()["id"] }),
            ))
        });
        assert_eq!(hook.function(), "dns.zone.delete");
        assert_eq!(
            format!("{hook:?}"),
            "ExternalHook { function: \"dns.zone.delete\", .. }"
        );
        let handle = CallBuilder::new(crate::tests::principal(Level::User), "req-1")
            .read(sea_orm::DatabaseConnection::Disconnected);
        let verdict = (hook.hook())(handle.call(serde_json::json!({ "id": 7 })))
            .await
            .expect("the hook answers");
        assert_eq!(verdict, Before::Enrich(serde_json::json!({ "seen": 7 })));
    }
}
