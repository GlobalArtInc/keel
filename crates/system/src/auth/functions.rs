use std::sync::Arc;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use keel_sdk::system::{CallExt, Client, PermissionCatalogue, PrincipalSource, SessionChange};
use keel_sdk::types::{ErrorCode, MetaPrincipal, Via};

use super::admission::{self, Entry, Factor, PASSWORD};
use super::api::{LOCAL_METHOD, LoginMethod};
use super::entity::{identity, method, passkey};
use super::limits::Lockout;
use super::mail::{self, Purpose};
use super::password::{self, Passwords, check_policy, credentials};
use super::reach::{self, PASSWORD_MANAGE, PASSWORD_SET};
use super::retire::Lineage;
use super::{State, own, policy, session, sever, standing, totp};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasswordSet {
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    pub principal: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" })))]
    pub current: Option<Secret>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" })))]
    pub password: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasswordChanged {
    pub principal: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Login {
    #[schemars(length(min = 1, max = 64))]
    pub login: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" })))]
    pub password: Secret,
    pub method: Option<String>,
    pub remember: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum LoginState {
    Authenticated,
    Totp,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct LoggedIn {
    pub state: LoginState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<MetaPrincipal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub challenge: Option<String>,
}

impl LoggedIn {
    pub fn authenticated(principal: MetaPrincipal) -> Self {
        Self {
            state: LoginState::Authenticated,
            principal: Some(principal),
            challenge: None,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct LoggedOut {
    pub revoked: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Unlock {
    #[schemars(length(min = 1, max = 64))]
    pub login: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Unlocked {
    pub login: String,
    pub cleared: u32,
}

pub fn password_set(passwords: Arc<Passwords>, lockout: Arc<Lockout>) -> FunctionDef {
    function::<PasswordSet, PasswordChanged>(PASSWORD_SET)
        .kind(Kind::Form)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .ui(Form::new("auth.password.set.title").page("main", ["principal", "current", "password"]))
        .handler(move |call: Call<PasswordSet>| {
            let passwords = passwords.clone();
            let lockout = lockout.clone();
            async move {
                let params = call.params();
                let (target, login) = match params.principal {
                    Some(target) => {
                        reach::password_of_another(call.principal())?;
                        let target = below_caller(&call, target).await?;
                        (target, login_of(&call, target).await?)
                    }
                    None => (call.principal().id, call.principal().login.clone()),
                };
                check_policy(&params.password, &login, policy::min_length(&call).await?)?;
                let verified = match params.principal {
                    Some(_) => None,
                    None => {
                        let current = params.current.as_ref();
                        Some(own::password(&call, &passwords, &lockout, current).await?)
                    }
                };
                let hash = passwords.hash(&params.password).await?;
                let tx = call.tx()?;
                let now = call.require::<dyn Clock>()?.now();
                let held = password::hold(tx, target).await?;
                if params.principal.is_some() && held.is_some() {
                    forget_ways(tx, target, now).await?;
                }
                if verified.is_some_and(|verified| held != Some(verified)) {
                    return Err(credentials());
                }
                if params.principal.is_some() {
                    reach::hold(tx, target).await?;
                    below_caller(&call, target).await?;
                }
                let keep = match params.principal {
                    Some(_) => None,
                    None => call.client().and_then(|client| client.session.clone()),
                };
                password::store(tx, target, hash, now).await?;
                retire_password(tx, target, now, session::REASON_PASSWORD, keep.as_deref()).await?;
                Ok(PasswordChanged { principal: target })
            }
        })
}

pub(super) async fn retire_password(
    tx: &Db,
    principal: Id,
    now: DateTime<Utc>,
    reason: &str,
    keep: Option<&str>,
) -> Result<()> {
    mail::consume_all(tx, Purpose::Reset, principal, now).await?;
    mail::consume_all(tx, Purpose::Verify, principal, now).await?;
    totp::challenge::void_of(tx, principal, now).await?;
    session::revoke_held(tx, principal, now, reason, keep).await?;
    Ok(())
}

pub(super) async fn forget_ways(tx: &Db, principal: Id, now: DateTime<Utc>) -> Result<u64> {
    let id = principal.to_string();
    let linked = identity::Entity::delete_many()
        .filter(identity::Column::PrincipalId.eq(id.as_str()))
        .exec(tx)
        .await?
        .rows_affected;
    let keys = passkey::Entity::delete_many()
        .filter(passkey::Column::PrincipalId.eq(id.as_str()))
        .exec(tx)
        .await?
        .rows_affected;
    let methods = method::Entity::find()
        .filter(method::Column::Id.ne(admission::PASSWORD))
        .order_by_asc(method::Column::Id)
        .all(tx)
        .await?;
    for method in methods {
        sever::of_method(tx, &method.id, Some(principal), now, None).await?;
    }
    Ok(linked + keys)
}

async fn login_of<P>(call: &Call<P>, id: Id) -> Result<String> {
    let principals = call.require::<dyn PrincipalSource>()?;
    principals
        .by_id(id, call.db())
        .await?
        .map(|principal| principal.login)
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

pub(super) async fn below_caller<P>(call: &Call<P>, target: Id) -> Result<Id> {
    below_caller_with_account(call, target)
        .await
        .map(|(target, _)| target)
}

pub(super) async fn below_caller_with_account<P>(call: &Call<P>, target: Id) -> Result<(Id, Id)> {
    let permissions = call.require::<dyn PermissionCatalogue>()?;
    reach::below(
        call.db(),
        call.principal(),
        call.account_scope(),
        permissions.as_ref(),
        target,
    )
    .await
    .map(|account| (target, account))
}

pub fn login(state: Arc<State>, lockout: Arc<Lockout>) -> FunctionDef {
    function::<Login, LoggedIn>("auth.login")
        .kind(Kind::Form)
        .mode(Mode::Write)
        .level(Level::Guest)
        .unowned()
        .ui(Form::new("auth.login.title").page("main", ["login", "password"]))
        .handler(move |call: Call<Login>| {
            let state = state.clone();
            let lockout = lockout.clone();
            async move {
                let client = http_client(&call)?;
                let params = call.params();
                let now = call.require::<dyn Clock>()?.now();
                let lockout_policy = lockout.check(&call, &params.login, client.ip, now).await?;
                let method = params.method.as_deref().unwrap_or(LOCAL_METHOD);
                let verifier = state.method(method).ok_or_else(|| {
                    KeelError::validation("auth.error.method_unknown")
                        .field("method")
                        .param("method", method)
                })?;
                let id = match verifier
                    .verify(&params.login, &params.password, call.db())
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        if error.code() == ErrorCode::Unauthenticated {
                            lockout.failed(&params.login, client.ip, now, lockout_policy);
                        }
                        return Err(error);
                    }
                };
                let method = match verifier.id() {
                    LOCAL_METHOD => PASSWORD,
                    other => other,
                };
                let entry = Entry {
                    principal: id,
                    method,
                    factor: Factor::Ask,
                    remember: params.remember.unwrap_or_default(),
                    refused: credentials,
                };
                let entered = admission::admit(&call, &lockout, entry).await?;
                if entered.state == LoginState::Authenticated {
                    lockout.succeeded(&params.login, client.ip);
                }
                Ok(entered)
            }
        })
}

pub(super) async fn login_principal<P>(
    call: &Call<P>,
    id: Id,
    refused: fn() -> KeelError,
) -> Result<Principal> {
    let principals = call.require::<dyn PrincipalSource>()?;
    let Some(mut principal) = principals.by_id(id, call.db()).await? else {
        return Err(refused());
    };
    if principal.level >= Level::Owner {
        return Err(refused());
    }
    principal.via = Via::Http;
    Ok(principal)
}

pub(super) fn http_client<P>(call: &Call<P>) -> Result<&Client> {
    call.client()
        .filter(|_| call.principal().via == Via::Http)
        .ok_or_else(|| KeelError::validation("auth.error.http_only"))
}

pub(super) fn session_client<P>(call: &Call<P>) -> Result<(&Client, String)> {
    let session_only = || KeelError::validation("auth.error.session_only");
    let client = call.client().ok_or_else(session_only)?;
    let id_hash = client.session.clone().ok_or_else(session_only)?;
    Ok((client, id_hash))
}

pub(super) async fn open_session<P>(
    call: &Call<P>,
    principal: Principal,
    client: &Client,
    now: DateTime<Utc>,
    lineage: Lineage,
    method: Option<&str>,
    remember: bool,
) -> Result<MetaPrincipal> {
    let tx = call.tx()?;
    standing::admit(tx, principal.id).await?;
    let lifetime = policy::lifetime(call, remember).await?;
    if let Some(previous) = &client.session {
        session::revoke(tx, previous, now, session::REASON_REPLACED).await?;
    }
    let token = session::open(tx, &principal, client, now, lifetime, lineage, method).await?;
    call.session(if lifetime.remembered {
        SessionChange::Keep {
            token,
            seconds: lifetime.absolute.num_seconds(),
        }
    } else {
        SessionChange::Set(token)
    });
    Ok(MetaPrincipal {
        id: principal.id,
        login: principal.login,
        level: principal.level,
        account: principal.account_id,
        actor: None,
    })
}

pub fn logout() -> FunctionDef {
    function::<Nothing, LoggedOut>("auth.logout")
        .kind(Kind::Action)
        .level(Level::Service)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let (_, id_hash) = session_client(&call)?;
            let now = call.require::<dyn Clock>()?.now();
            let revoked =
                session::revoke(call.tx()?, &id_hash, now, session::REASON_LOGOUT).await?;
            call.session(SessionChange::Clear);
            Ok(LoggedOut { revoked })
        })
}

pub fn unlock(lockout: Arc<Lockout>) -> FunctionDef {
    function::<Unlock, Unlocked>("auth.unlock")
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<Unlock>| {
            let lockout = lockout.clone();
            async move {
                let login = call.params().login.clone();
                let cleared = lockout.unlock(&login);
                Ok(Unlocked {
                    login,
                    cleared: u32::try_from(cleared).unwrap_or(u32::MAX),
                })
            }
        })
}

pub struct Local {
    passwords: Arc<Passwords>,
}

impl Local {
    pub fn new(passwords: Arc<Passwords>) -> Self {
        Self { passwords }
    }
}

#[async_trait]
impl LoginMethod for Local {
    fn id(&self) -> &str {
        LOCAL_METHOD
    }

    async fn verify(&self, login: &str, secret: &Secret, db: &Db) -> Result<Id> {
        self.passwords.verify(login, secret, db).await
    }
}
