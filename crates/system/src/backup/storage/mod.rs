mod check;
mod connect;
pub mod copy;
mod delete;
mod entity;
mod files;
mod given;
mod key;
mod list;
mod password;
mod probe;
mod reason;
mod seal;
pub mod shelf;
pub mod uses;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::EntityTrait;
use keel_sdk::system::{Caller, CallerOptions, SecretCipher, Texts};
use keel_sdk::types::Scope;
use tracing::Instrument;

pub use probe::StorageProbe;
pub(super) use reason::{kept, parted};
pub(super) use seal::{ERROR_KEY_SEALED, PanelKey, panel_key};

pub const LIST: &str = "backup.storage.list";
pub const GET: &str = "backup.storage.get";
pub const CREATE: &str = "backup.storage.create";
pub const UPDATE: &str = "backup.storage.update";
pub const CHECK: &str = "backup.storage.check";
pub const PREVIEW: &str = "backup.storage.preview";
pub const DELETE: &str = "backup.storage.delete";
pub const OPTIONS: &str = "backup.storage.options";
pub const PASSWORD: &str = "backup.storage.password";
pub const KEY: &str = "backup.storage.key";
pub const CONNECTED: &str = "backup.storage.connected";
pub const CHANGED: &str = "backup.storage.changed";
pub const CHECKED: &str = "backup.storage.checked";
pub const REKEYED: &str = "backup.storage.rekeyed";
pub const FUNCTIONS: [&str; 14] = [
    LIST, GET, CREATE, UPDATE, CHECK, PREVIEW, DELETE, OPTIONS, PASSWORD, KEY, CONNECTED, CHANGED,
    CHECKED, REKEYED,
];
const MANAGE: &str = "backup.storage.manage";
const EVENT_SAVED: &str = "backup.storage.saved";
const EVENT_TESTED: &str = "backup.storage.tested";
const EVENT_DELETED: &str = "backup.storage.deleted";
const EVENTS: &str = "backup.storage.*";
const WORKS: &str = "works";
const DOWN: &str = "down";
const FULL: &str = "full";
const ERROR_SEALED: &str = "backup.storage.error.sealed";
const ERROR_CHANGED: &str = "backup.storage.error.changed";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const ID_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupStoragePick")]
struct Pick {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

pub(super) struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Words {
    pub(super) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    pub(super) fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }
}

pub(super) fn register(r: &mut Registrar) {
    r.require::<dyn Caller>()
        .require::<dyn SecretCipher>()
        .require::<dyn Texts>()
        .permission(MANAGE, &[])
        .function(list::list())
        .function(list::get())
        .function(list::options())
        .function(connect::create())
        .function(connect::update())
        .function(connect::connected())
        .function(connect::changed())
        .function(check::check())
        .function(check::checked())
        .function(password::password())
        .function(password::rekeyed())
        .function(password::key())
        .function(delete::preview())
        .function(delete::delete());
    copy::register(r);
}

pub(super) fn writable(principal: &Principal, function: &str) -> Result<()> {
    if principal.scope.admits_write() {
        Ok(())
    } else {
        Err(KeelError::forbidden(TOKEN_READ_ONLY).param("function", function))
    }
}

fn continuation(principal: &Principal, function: &str) -> Result<Principal> {
    if matches!(principal.scope, Scope::Assistant(_)) {
        return Err(KeelError::forbidden(TOKEN_SCOPE).param("function", function));
    }
    writable(principal, function)?;
    let mut principal = principal.clone();
    principal.scope = Scope::Full;
    Ok(principal)
}

async fn record<P>(
    call: &Call<P>,
    principal: Principal,
    function: &str,
    params: Value,
) -> Result<Value> {
    let options = CallerOptions {
        request_id: Some(call.request_id().to_owned()),
        task: None,
    };
    call.require::<dyn Caller>()?
        .call(principal, function, params, options)
        .await
}

async fn found(db: &Db, id: &str) -> Result<entity::Model> {
    entity::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(missing)
}

async fn whole<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    match tokio::spawn(work.in_current_span()).await {
        Ok(answer) => answer,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(error) => Err(KeelError::unavailable("keel.error.unavailable").source(error)),
        },
    }
}

fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn changed_since() -> KeelError {
    KeelError::conflict(ERROR_CHANGED)
}

fn unsealed(cipher: &dyn SecretCipher, sealed: &str) -> Result<Secret> {
    cipher
        .open(sealed)
        .ok()
        .and_then(|plain| String::from_utf8(plain).ok())
        .map(Secret::new)
        .ok_or_else(|| KeelError::unavailable(ERROR_SEALED))
}
