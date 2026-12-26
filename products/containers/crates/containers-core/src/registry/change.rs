use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, QueryFilter, QuerySelect, Set, SqlErr,
};
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_containers_registry::{Client, Fault, Host, Invalid, Login, Refused};
use keel_containers_rules::names::Registry;

use super::keep::{ERROR_HOST, login_host_of, opened, unsealed};
use crate::api::RegistryProbe;
use crate::entity::registry;

pub(crate) const CREATE: &str = "containers.registry.create";
pub(crate) const UPDATE: &str = "containers.registry.update";
pub(crate) const DELETE: &str = "containers.registry.delete";
pub(crate) const CHECK: &str = "containers.registry.check";
const MANAGE: &str = "containers.registry.manage";
const SUBMIT: &str = "containers.registry.submit";
const ERROR_NAME: &str = "containers.registry.error.name";
const ERROR_LOGIN: &str = "containers.registry.error.login";
pub(super) const ERROR_LOGIN_HOST: &str = "containers.registry.error.login_host";
const ERROR_PASSWORD: &str = "containers.registry.error.password";
const ERROR_RETYPE: &str = "containers.registry.error.retype";
const ERROR_EXISTS: &str = "containers.registry.error.exists";
const ERROR_CHANGED: &str = "containers.registry.error.changed";
const ERROR_UNCHECKED: &str = "containers.registry.error.unchecked";
const PROBE: Duration = Duration::from_secs(4);
const NAME_MAX: usize = 64;
const HOST_MAX: usize = 255;
const LOGIN_MAX: usize = 255;
const PASSWORD_MAX: usize = 16 << 10;
const MAX_BATCH: usize = 100;
pub(super) const ID_MAX: usize = 64;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct RegistryCreate {
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[schemars(length(min = 1, max = HOST_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.host" })))]
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LOGIN_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.login" })))]
    login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = HOST_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.login_host" })))]
    login_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "containers.registry.help.password" }), "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct RegistryUpdate {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[schemars(length(min = 1, max = NAME_MAX))]
    name: String,
    #[schemars(length(min = 1, max = HOST_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.host" })))]
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = LOGIN_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.login" })))]
    login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = HOST_MAX), extend("x-ui" = json!({ "help": "containers.registry.help.login_host" })))]
    login_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "help": "containers.registry.help.kept" }), "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct RegistryCheck {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    checked: Option<Proof>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct RegistryBatch {
    #[schemars(length(min = 1, max = MAX_BATCH))]
    ids: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
struct Proof {
    host: String,
    login: Option<String>,
    login_host: Option<String>,
    seen: Option<DateTime<Utc>>,
    error: Option<String>,
}

struct Wanted<'a> {
    name: &'a str,
    host: Host,
    login: Option<&'a str>,
    login_host: Option<Host>,
    password: Option<&'a str>,
}

impl<'a> Wanted<'a> {
    fn read(
        name: &'a str,
        host: &str,
        login: Option<&'a String>,
        login_host: Option<&str>,
        password: Option<&'a Secret>,
    ) -> Result<Self> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(KeelError::validation(ERROR_NAME).field("name"));
        }
        let host = host_in("host", host)?;
        let login = login
            .map(|login| login.trim())
            .filter(|login| !login.is_empty());
        let login_host = login_host
            .filter(|host| !host.trim().is_empty())
            .map(|host| host_in("loginHost", host))
            .transpose()?;
        let password = password
            .map(Secret::expose)
            .filter(|password| !password.is_empty());
        if login.is_none() && password.is_some() {
            return Err(KeelError::validation(ERROR_LOGIN).field("login"));
        }
        Ok(Self {
            name,
            host,
            login,
            login_host,
            password,
        })
    }

    fn login_host(&self) -> Option<&str> {
        self.login_host.as_ref().map(Host::as_str)
    }

    fn is_at(&self, row: &registry::Model) -> bool {
        row.host == self.host.as_str()
            && row.login.as_deref() == self.login
            && row.login_host.as_deref() == self.login_host()
            && self.password.is_none()
    }

    fn typed(&self) -> Result<Option<Login>> {
        match (self.login, self.password) {
            (Some(user), Some(password)) => Login::new(user, password).map(Some).map_err(unfit),
            (Some(_), None) => Err(KeelError::validation(ERROR_PASSWORD).field("password")),
            (None, _) => Ok(None),
        }
    }

    fn typed_or_kept(
        &self,
        row: &registry::Model,
        cipher: &dyn SecretCipher,
    ) -> Result<Option<Login>> {
        let nowhere_new = row.host == self.host.as_str()
            && (self.login_host.is_none() || row.login_host.as_deref() == self.login_host());
        match (self.login, self.password, row.password_sealed.as_deref()) {
            (Some(user), None, Some(sealed)) if nowhere_new => {
                Login::new(user, unsealed(cipher, sealed)?.expose())
                    .map(Some)
                    .map_err(unfit)
            }
            (Some(_), None, Some(_)) => Err(KeelError::validation(ERROR_RETYPE).field("password")),
            _ => self.typed(),
        }
    }

    fn proof(&self, seen: Option<DateTime<Utc>>, error: Option<&str>) -> Proof {
        Proof {
            host: self.host.as_str().to_owned(),
            login: self.login.map(str::to_owned),
            login_host: self.login_host().map(str::to_owned),
            seen,
            error: error.map(str::to_owned),
        }
    }

    fn proven<'p>(
        &self,
        proof: Option<&'p Proof>,
        seen: Option<DateTime<Utc>>,
    ) -> Result<&'p Proof> {
        let proof = proof.ok_or_else(changed)?;
        if proof.host == self.host.as_str()
            && proof.login.as_deref() == self.login
            && proof.login_host.as_deref() == self.login_host()
            && proof.seen == seen
        {
            Ok(proof)
        } else {
            Err(changed())
        }
    }
}

pub(crate) fn create() -> FunctionDef {
    function::<RegistryCreate, registry::Model>(CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(form("containers.registry.create.title"))
        .handler(|call: Call<RegistryCreate>| async move {
            let params = call.params();
            let wanted = Wanted::read(
                &params.name,
                &params.host,
                params.login.as_ref(),
                params.login_host.as_deref(),
                params.password.as_ref(),
            )?;
            let proof = params
                .checked
                .as_ref()
                .ok_or_else(|| KeelError::internal(ERROR_UNCHECKED))?;
            let proof = wanted.proven(Some(proof), None)?;
            let sealed = sealed(&call, wanted.typed()?.as_ref())?;
            let now = call.require::<dyn Clock>()?.now();
            registry::ActiveModel {
                id: Set(Id::generate().to_string()),
                name: Set(wanted.name.to_owned()),
                host: Set(wanted.host.as_str().to_owned()),
                login: Set(wanted.login.map(str::to_owned)),
                login_host: Set(wanted.login_host().map(str::to_owned)),
                password_sealed: Set(sealed),
                checked_at: Set(Some(now)),
                error: Set(proof.error.clone()),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(call.tx()?)
            .await
            .map_err(|error| taken_or(error, &wanted.host))
        })
}

pub(crate) fn update() -> FunctionDef {
    function::<RegistryUpdate, registry::Model>(UPDATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(form("containers.registry.update.title").read(super::GET))
        .handler(|call: Call<RegistryUpdate>| async move {
            let params = call.params();
            let wanted = Wanted::read(
                &params.name,
                &params.host,
                params.login.as_ref(),
                params.login_host.as_deref(),
                params.password.as_ref(),
            )?;
            let tx = call.tx()?;
            let current = registry::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            let now = call.require::<dyn Clock>()?.now();
            let mut row: registry::ActiveModel = current.clone().into();
            row.name = Set(wanted.name.to_owned());
            row.updated_at = Set(now);
            if !wanted.is_at(&current) {
                let cipher = call.require::<dyn SecretCipher>()?;
                let login = wanted.typed_or_kept(&current, cipher.as_ref())?;
                let proof = wanted.proven(params.checked.as_ref(), Some(current.updated_at))?;
                row.host = Set(wanted.host.as_str().to_owned());
                row.login = Set(wanted.login.map(str::to_owned));
                row.login_host = Set(wanted.login_host().map(str::to_owned));
                if login.is_none() || wanted.password.is_some() {
                    row.password_sealed = Set(sealed(&call, login.as_ref())?);
                }
                row.checked_at = Set(Some(now));
                row.error = Set(proof.error.clone());
            }
            row.update(tx)
                .await
                .map_err(|error| taken_or(error, &wanted.host))
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<RegistryBatch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("ids")
        .unowned()
        .handler(|call: Call<RegistryBatch>| async move {
            let deleted = registry::Entity::delete_many()
                .filter(registry::Column::Id.is_in(call.params().ids.iter().cloned()))
                .exec(call.tx()?)
                .await?
                .rows_affected;
            Ok(Deleted { deleted })
        })
}

pub(crate) fn check() -> FunctionDef {
    function::<RegistryCheck, registry::Model>(CHECK)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<RegistryCheck>| async move {
            let params = call.params();
            let proof = params
                .checked
                .as_ref()
                .ok_or_else(|| KeelError::internal(ERROR_UNCHECKED))?;
            let tx = call.tx()?;
            let current = registry::Entity::find_by_id(params.id.as_str())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(missing)?;
            if proof.seen != Some(current.updated_at) {
                return Err(changed());
            }
            let mut row: registry::ActiveModel = current.into();
            row.checked_at = Set(Some(call.require::<dyn Clock>()?.now()));
            row.error = Set(proof.error.clone());
            Ok(row.update(tx).await?)
        })
}

pub(crate) async fn probe_create(call: Call<Value>) -> Result<Before> {
    let given: RegistryCreate = parsed(&call)?;
    refuse_forged(given.checked.as_ref())?;
    let wanted = Wanted::read(
        &given.name,
        &given.host,
        given.login.as_ref(),
        given.login_host.as_deref(),
        given.password.as_ref(),
    )?;
    let login = wanted.typed()?;
    refuse_taken(call.db(), &wanted.host, None).await?;
    let error = accepted(
        probe(
            &call,
            &wanted.host,
            wanted.login_host.as_ref(),
            login.as_ref(),
        )
        .await,
    )?;
    proceed(&wanted.proof(None, error))
}

pub(crate) async fn probe_update(call: Call<Value>) -> Result<Before> {
    let given: RegistryUpdate = parsed(&call)?;
    refuse_forged(given.checked.as_ref())?;
    let wanted = Wanted::read(
        &given.name,
        &given.host,
        given.login.as_ref(),
        given.login_host.as_deref(),
        given.password.as_ref(),
    )?;
    let current = found(call.db(), &given.id).await?;
    if wanted.is_at(&current) {
        return Ok(Before::Proceed);
    }
    let cipher = call.require::<dyn SecretCipher>()?;
    let login = wanted.typed_or_kept(&current, cipher.as_ref())?;
    refuse_taken(call.db(), &wanted.host, Some(&current.id)).await?;
    let error = accepted(
        probe(
            &call,
            &wanted.host,
            wanted.login_host.as_ref(),
            login.as_ref(),
        )
        .await,
    )?;
    proceed(&wanted.proof(Some(current.updated_at), error))
}

pub(crate) async fn probe_check(call: Call<Value>) -> Result<Before> {
    let given: RegistryCheck = parsed(&call)?;
    refuse_forged(given.checked.as_ref())?;
    let current = found(call.db(), &given.id).await?;
    let host = Host::parse(&current.host).map_err(|_| KeelError::unavailable(ERROR_HOST))?;
    let login_host = login_host_of(&current)?;
    let login = opened(call.require::<dyn SecretCipher>()?.as_ref(), &current)?;
    let error = probe(&call, &host, login_host.as_ref(), login.as_ref())
        .await
        .err();
    proceed(&Proof {
        host: current.host,
        login: current.login,
        login_host: current.login_host,
        seen: Some(current.updated_at),
        error: error.map(|fault| key_of(&fault).to_owned()),
    })
}

pub(super) async fn probe<P>(
    call: &Call<P>,
    host: &Host,
    login_host: Option<&Host>,
    login: Option<&Login>,
) -> Result<(), Fault> {
    match call.require::<dyn RegistryProbe>() {
        Ok(other) => other.check(host, login_host, login).await,
        Err(_) => Client::new(PROBE)?.check(host, login_host, login).await,
    }
}

fn accepted(answer: Result<(), Fault>) -> Result<Option<&'static str>> {
    let Err(fault) = answer else {
        return Ok(None);
    };
    let field = match &fault {
        Fault::Unreachable | Fault::Certificate => return Ok(Some(key_of(&fault))),
        Fault::LoginRefused(Refused::Elsewhere(place)) => {
            return Err(KeelError::validation(ERROR_LOGIN_HOST)
                .field("loginHost")
                .param("host", place.as_str()));
        }
        Fault::Forbidden
        | Fault::NotRegistry
        | Fault::NotFound
        | Fault::LoginRefused(Refused::Realm) => "host",
        Fault::LoginRefused(Refused::Wrong) => "password",
        Fault::LoginRefused(Refused::Missing) => "login",
    };
    Err(KeelError::validation(key_of(&fault)).field(field))
}

pub(super) fn key_of(fault: &Fault) -> &'static str {
    match fault {
        Fault::Forbidden => "containers.registry.error.forbidden",
        Fault::Unreachable => "containers.registry.error.unreachable",
        Fault::Certificate => "containers.registry.error.certificate",
        Fault::NotRegistry | Fault::NotFound => "containers.registry.error.not_registry",
        Fault::LoginRefused(Refused::Wrong) => "containers.registry.error.login_refused",
        Fault::LoginRefused(Refused::Missing) => "containers.registry.error.login_required",
        Fault::LoginRefused(Refused::Elsewhere(_)) => "containers.registry.error.login_elsewhere",
        Fault::LoginRefused(Refused::Realm) => "containers.registry.error.login_realm",
    }
}

fn host_in(field: &str, text: &str) -> Result<Host> {
    Registry::new(text.trim().to_ascii_lowercase())
        .ok()
        .and_then(|registry| Host::parse(registry.as_str()).ok())
        .ok_or_else(|| KeelError::validation(ERROR_HOST).field(field))
}

fn unfit(invalid: Invalid) -> KeelError {
    match invalid {
        Invalid::User => KeelError::validation(ERROR_LOGIN).field("login"),
        Invalid::Password => KeelError::validation(ERROR_PASSWORD).field("password"),
        Invalid::Host | Invalid::Reference => KeelError::validation(ERROR_HOST).field("host"),
    }
}

fn parsed<P: DeserializeOwned>(call: &Call<Value>) -> Result<P> {
    serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::validation("keel.error.validation"))
}

fn proceed(proof: &Proof) -> Result<Before> {
    Ok(Before::Enrich(json!({ "checked": proof })))
}

fn refuse_forged(proof: Option<&Proof>) -> Result<()> {
    match proof {
        Some(_) => Err(KeelError::validation(ERROR_UNCHECKED).field("checked")),
        None => Ok(()),
    }
}

async fn found(db: &Db, id: &str) -> Result<registry::Model> {
    registry::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(missing)
}

async fn refuse_taken(db: &Db, host: &Host, except: Option<&str>) -> Result<()> {
    let taken = registry::Entity::find()
        .filter(registry::Column::Host.eq(host.as_str()))
        .one(db)
        .await?;
    match taken {
        Some(row) if except != Some(row.id.as_str()) => Err(exists(host)),
        _ => Ok(()),
    }
}

fn taken_or(error: DbErr, host: &Host) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => exists(host),
        _ => error.into(),
    }
}

fn exists(host: &Host) -> KeelError {
    KeelError::conflict(ERROR_EXISTS)
        .field("host")
        .param("host", host.as_str())
}

fn changed() -> KeelError {
    KeelError::conflict(ERROR_CHANGED)
}

pub(super) fn missing() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

fn sealed<P>(call: &Call<P>, login: Option<&Login>) -> Result<Option<String>> {
    let cipher = call.require::<dyn SecretCipher>()?;
    login
        .map(|login| cipher.seal(login.password().as_bytes()))
        .transpose()
}

fn form(title: &str) -> Form {
    Form::new(title)
        .submit(SUBMIT)
        .submit_icon("plug")
        .page("main", ["name", "host", "login", "loginHost", "password"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fault_has_its_words_in_both_dictionaries() {
        let faults = [
            Fault::Forbidden,
            Fault::Unreachable,
            Fault::Certificate,
            Fault::NotRegistry,
            Fault::NotFound,
            Fault::LoginRefused(Refused::Wrong),
            Fault::LoginRefused(Refused::Missing),
            Fault::LoginRefused(Refused::Elsewhere(
                Host::parse("a.example.com").expect("a host"),
            )),
            Fault::LoginRefused(Refused::Realm),
        ];
        let own = [
            ERROR_NAME,
            ERROR_HOST,
            ERROR_LOGIN,
            ERROR_LOGIN_HOST,
            ERROR_PASSWORD,
            ERROR_RETYPE,
            ERROR_EXISTS,
            ERROR_CHANGED,
            ERROR_UNCHECKED,
            super::super::keep::ERROR_SEALED,
        ];
        for text in [
            include_str!("../../i18n/en.json"),
            include_str!("../../i18n/ru.json"),
        ] {
            let words: Value = serde_json::from_str(text).expect("a dictionary");
            for key in faults.iter().map(key_of).chain(own) {
                let place = format!("/{}", key.replace('.', "/"));
                assert!(words.pointer(&place).is_some_and(Value::is_string), "{key}");
            }
        }
    }
}
