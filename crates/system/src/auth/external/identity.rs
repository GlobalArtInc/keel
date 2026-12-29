use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{
    ColumnTrait, DbErr, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Set, SqlErr,
};
use keel_sdk::system::{CallExt, SecretCipher};
use tokio::time::timeout;

use super::super::entity::{self, identity, method, passkey};
use super::super::functions::{Nothing, below_caller, forget_ways};
use super::super::limits::Lockout;
use super::super::mail::SETTING_SHELL_URL;
use super::super::password::{self, Passwords};
use super::super::reach::{self, PASSWORD_MANAGE};
use super::super::{own, session, sever};
use super::flows::{Flow, Owner, ProviderFlow, Purpose};
use super::provider::{self, Attempt, Trouble};
use super::settings::{Kind as ServiceKind, usable};
use super::signin::{self, ProviderFinish, ProviderStarted, name_of, refused};
use super::{External, PASSKEY, address, letter, passkey_host};

pub const LINK: &str = "auth.identity.link";
pub const CONFIRM: &str = "auth.identity.confirm";

const PATIENCE: Duration = Duration::from_millis(4500);
const ONE_PERSON: &str = "auth_identity_method_id_issuer_subject_key";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct OwnPassword {
    pub set: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct OwnPasskey {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub usable: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct OwnPasskeys {
    pub offered: bool,
    pub items: Vec<OwnPasskey>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct OwnIdentity {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct OwnMethod {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub enabled: bool,
    pub trusted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<OwnIdentity>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct IdentityOverview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub editable: bool,
    pub password: OwnPassword,
    pub passkeys: OwnPasskeys,
    pub methods: Vec<OwnMethod>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct IdentityLink {
    #[schemars(length(min = 1, max = 26))]
    pub method: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" })))]
    pub current: Option<Secret>,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub code: Option<Secret>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct IdentityLinked {
    pub method: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct IdentityUnlink {
    pub id: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    pub principal: Option<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct IdentityUnlinked {
    pub removed: u64,
}

fn told(name: &str, label: Option<&str>) -> String {
    match label.filter(|label| !leads_somewhere(label)) {
        Some(label) => format!("{name} ({label})"),
        None => name.to_owned(),
    }
}

fn leads_somewhere(label: &str) -> bool {
    let label = label.to_lowercase();
    label.contains("://") || label.contains("www.")
}

fn password_absent() -> KeelError {
    KeelError::conflict("auth.error.password_absent")
}

fn linked_already(name: &str) -> KeelError {
    KeelError::conflict("auth.error.identity_linked").param("name", name)
}

fn taken(error: DbErr, name: &str) -> KeelError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(broken)) if broken.contains(ONE_PERSON) => {
            KeelError::conflict("auth.error.identity_taken")
                .param("name", name)
                .source(error)
        }
        Some(SqlErr::UniqueConstraintViolation(_)) => linked_already(name).source(error),
        _ => error.into(),
    }
}

async fn stored_password(db: &Db, principal: Id) -> Result<Option<entity::password::Model>> {
    Ok(entity::password::Entity::find_by_id(principal.to_string())
        .one(db)
        .await?)
}

async fn refuse_second(db: &Db, method: &str, principal: Id, name: &str) -> Result<()> {
    let linked = identity::Entity::find()
        .filter(identity::Column::MethodId.eq(method))
        .filter(identity::Column::PrincipalId.eq(principal.to_string()))
        .count(db)
        .await?;
    if linked > 0 {
        return Err(linked_already(name));
    }
    Ok(())
}

async fn has_ways(db: &Db, principal: Id) -> Result<bool> {
    let id = principal.to_string();
    let linked = identity::Entity::find()
        .filter(identity::Column::PrincipalId.eq(id.as_str()))
        .count(db)
        .await?;
    let keys = passkey::Entity::find()
        .filter(passkey::Column::PrincipalId.eq(id.as_str()))
        .count(db)
        .await?;
    Ok(linked + keys > 0)
}

pub fn overview() -> FunctionDef {
    function::<Nothing, IdentityOverview>("auth.identity.overview")
        .kind(Kind::Get)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let editable = own::own_session(&call).await.is_ok();
            let (db, me) = (call.db(), call.principal().id);
            let id = me.to_string();
            let url: String = call.setting(SETTING_SHELL_URL).await?;
            let address = address(&url);
            let cipher = call.require::<dyn SecretCipher>()?;
            let works =
                |row: &method::Model| row.enabled && usable(row, address.as_ref(), cipher.as_ref());
            let rows = method::Entity::find()
                .order_by_asc(method::Column::CreatedAt)
                .order_by_asc(method::Column::Id)
                .all(db)
                .await?;
            let linked = identity::Entity::find()
                .filter(identity::Column::PrincipalId.eq(id.as_str()))
                .all(db)
                .await?;
            let keys = passkey::Entity::find()
                .filter(passkey::Column::PrincipalId.eq(id.as_str()))
                .order_by_asc(passkey::Column::CreatedAt)
                .order_by_asc(passkey::Column::Id)
                .all(db)
                .await?;
            let host = address
                .as_ref()
                .and_then(|address| passkey_host(address).ok());
            let password = stored_password(db, me).await?;
            Ok(IdentityOverview {
                address: address.as_ref().map(|address| address.origin.clone()),
                editable,
                password: OwnPassword {
                    set: password.is_some(),
                    changed_at: password.map(|row| row.updated_at),
                },
                passkeys: OwnPasskeys {
                    offered: rows.iter().any(|row| row.kind == PASSKEY && works(row)),
                    items: keys
                        .into_iter()
                        .map(|key| OwnPasskey {
                            usable: host.as_ref() == Some(&key.rp_id),
                            id: key.id,
                            name: key.name,
                            created_at: key.created_at,
                        })
                        .collect(),
                },
                methods: ServiceKind::ALL
                    .iter()
                    .flat_map(|kind| rows.iter().filter(|row| row.kind == kind.as_str()))
                    .filter_map(|row| {
                        let own = linked.iter().find(|own| own.method_id == row.id);
                        if own.is_none() && !works(row) {
                            return None;
                        }
                        Some(OwnMethod {
                            id: row.id.clone(),
                            kind: row.kind.clone(),
                            name: name_of(row).to_owned(),
                            enabled: row.enabled,
                            trusted: row.trust_factor,
                            identity: own.map(|own| OwnIdentity {
                                id: own.id.clone(),
                                label: own.label.clone(),
                                created_at: own.created_at,
                            }),
                        })
                    })
                    .collect(),
            })
        })
}

pub async fn warm(external: Arc<External>, call: Call<Value>) -> Result<Before> {
    let method = call.params().get("method").and_then(Value::as_str);
    let read = async {
        let Some(method) = method else {
            return Ok(());
        };
        let Some(service) = signin::service(&call, method).await? else {
            return Ok(());
        };
        let now = call.require::<dyn Clock>()?.now();
        let tools = signin::tools(&call, &external);
        provider::warm(&tools, &service.settings, now)
            .await
            .map_err(|trouble| trouble.error(&service.settings.name))
    };
    let outcome = timeout(PATIENCE, read)
        .await
        .unwrap_or_else(|_| Err(Trouble::Unreachable.error(method.unwrap_or_default())));
    if let Err(error) = outcome {
        tracing::warn!(
            request_id = call.request_id(),
            method,
            error = %error,
            "an outside service was not read ahead of a link"
        );
    }
    Ok(Before::Proceed)
}

pub fn link(
    external: Arc<External>,
    passwords: Arc<Passwords>,
    lockout: Arc<Lockout>,
) -> FunctionDef {
    function::<IdentityLink, ProviderStarted>(LINK)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(move |call: Call<IdentityLink>| {
            let external = external.clone();
            let passwords = passwords.clone();
            let lockout = lockout.clone();
            async move {
                let opened = own::own_session(&call).await?;
                let (tx, me) = (call.tx()?, call.principal().id);
                stored_password(tx, me).await?.ok_or_else(password_absent)?;
                let IdentityLink {
                    method,
                    current,
                    code,
                } = call.params();
                let (current, code) = (current.as_ref(), code.as_ref());
                let confirmed = own::confirmed(&call, &passwords, &lockout, current, code).await?;
                let service = signin::service(&call, method).await?.ok_or_else(|| {
                    KeelError::validation("auth.error.method_unknown")
                        .field("method")
                        .param("method", method.as_str())
                })?;
                let settings = &service.settings;
                refuse_second(tx, &settings.id, me, &settings.name).await?;
                let now = call.require::<dyn Clock>()?.now();
                let [nonce, verifier, binder] =
                    [signin::secret()?, signin::secret()?, signin::secret()?];
                let begun = Flow::Provider(ProviderFlow {
                    purpose: Purpose::Own(Owner {
                        principal: me,
                        session: opened,
                        password: session::hash(&confirmed),
                    }),
                    method: settings.id.clone(),
                    revision: settings.revision,
                    nonce: nonce.clone(),
                    verifier: verifier.clone(),
                    binder: session::hash(&binder),
                });
                let ip = call.client().and_then(|client| client.ip);
                let started = external.flows.begin(begun, ip, now)?;
                let attempt = Attempt {
                    state: &started.secret,
                    nonce: &nonce,
                    verifier: &verifier,
                };
                let tools = signin::tools(&call, &external);
                let left =
                    provider::depart(&tools, settings, &service.redirect, &attempt, true, now)
                        .await;
                let url = left.map_err(|trouble| {
                    external.flows.take_provider(&started.secret, now);
                    tracing::warn!(
                        request_id = call.request_id(),
                        method = settings.id.as_str(),
                        kind = settings.kind.as_str(),
                        ?trouble,
                        "nobody can be sent to an outside service to link it"
                    );
                    trouble.error(&settings.name)
                })?;
                Ok(ProviderStarted {
                    url: url.into(),
                    state: started.secret,
                    binder,
                    expires_at: started.expires_at,
                })
            }
        })
}

pub async fn prove(external: Arc<External>, call: Call<Value>) -> Result<Before> {
    own::own_session(&call).await?;
    signin::prove(external, call, true).await
}

pub fn confirm(external: Arc<External>) -> FunctionDef {
    function::<ProviderFinish, IdentityLinked>(CONFIRM)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(move |call: Call<ProviderFinish>| {
            let external = external.clone();
            async move {
                let (tx, me) = (call.tx()?, call.principal().id);
                let password = password::shared(tx, me).await?;
                let opened = own::own_session(&call).await?;
                let params = call.params();
                let now = call.require::<dyn Clock>()?.now();
                let stale = |reason| refused(&call, &params.method, reason);
                let proof = external
                    .flows
                    .proven(params.state.expose(), now)
                    .filter(|proof| proof.method == params.method)
                    .ok_or_else(|| stale("nothing was proven"))?;
                let owner = match &proof.purpose {
                    Purpose::Own(owner) => owner,
                    Purpose::SignIn { .. } => return Err(stale("it was begun for something else")),
                };
                if owner.principal != me || owner.session != opened {
                    return Err(stale("another session began it"));
                }
                if password.map(|hash| session::hash(&hash)).as_ref() != Some(&owner.password) {
                    return Err(stale("the password changed meanwhile"));
                }
                let row = signin::held(&call, &proof).await?;
                signin::admitted(&row, &proof)
                    .inspect_err(|_| signin::turned_away(&call, &row, &proof))?;
                let name = name_of(&row);
                refuse_second(tx, &row.id, me, name).await?;
                identity::Entity::insert(identity::ActiveModel {
                    id: Set(Id::generate().to_string()),
                    method_id: Set(row.id.clone()),
                    principal_id: Set(me.to_string()),
                    issuer: Set(proof.issuer.clone()),
                    subject: Set(proof.subject.clone()),
                    label: Set(proof.label.clone()),
                    created_at: Set(now),
                })
                .exec(tx)
                .await
                .map_err(|error| taken(error, name))?;
                letter::linked(&call, &told(name, proof.label.as_deref())).await?;
                Ok(IdentityLinked {
                    method: row.id.clone(),
                    name: name.to_owned(),
                    label: proof.label.clone(),
                })
            }
        })
}

pub fn unlink() -> FunctionDef {
    function::<IdentityUnlink, IdentityUnlinked>("auth.identity.unlink")
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(|call: Call<IdentityUnlink>| async move {
            let removed = match (call.params().id, call.params().principal) {
                (Some(id), None) => unlink_own(&call, id).await?,
                (None, Some(target)) => unlink_all(&call, target).await?,
                (None, None) => {
                    return Err(KeelError::validation("keel.schema.required").field("id"));
                }
                (Some(_), Some(_)) => {
                    return Err(KeelError::validation("keel.schema.oneOf").field("principal"));
                }
            };
            Ok(IdentityUnlinked { removed })
        })
}

async fn unlink_own<P>(call: &Call<P>, id: Id) -> Result<u64> {
    let opened = own::own_session(call).await?;
    let (tx, me) = (call.tx()?, call.principal().id);
    let now = call.require::<dyn Clock>()?.now();
    password::shared(tx, me)
        .await?
        .ok_or_else(password_absent)?;
    let removed: Vec<identity::Model> = identity::Entity::delete_many()
        .filter(identity::Column::Id.eq(id.to_string()))
        .filter(identity::Column::PrincipalId.eq(me.to_string()))
        .exec_with_returning(tx)
        .await?;
    let [removed] = removed.as_slice() else {
        return Err(KeelError::not_found("keel.error.not_found"));
    };
    sever::of_method(tx, &removed.method_id, Some(me), now, Some(&opened)).await?;
    Ok(1)
}

async fn unlink_all<P>(call: &Call<P>, target: Id) -> Result<u64> {
    reach::password_of_another(call.principal())?;
    let target = below_caller(call, target).await?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    if password::hold(tx, target).await?.is_none() && has_ways(tx, target).await? {
        return Err(KeelError::conflict("auth.error.method_only_way").param("count", 1));
    }
    forget_ways(tx, target, now).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_names_the_account_unless_its_name_is_a_link() {
        assert_eq!(told("GitHub", Some("octocat")), "GitHub (octocat)");
        for label in [
            None,
            Some("see https://evil.example"),
            Some("WWW.evil.example"),
        ] {
            assert_eq!(told("GitHub", label), "GitHub", "{label:?}");
        }
    }
}
