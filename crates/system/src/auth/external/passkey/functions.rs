use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Select, Set, SqlErr,
};
use keel_sdk::system::CallExt;
use keel_sdk::types::ErrorCode;

use super::super::super::admission::{self, Entry, Factor};
use super::super::super::entity::{method, passkey};
use super::super::super::functions::{LoggedIn, http_client};
use super::super::super::limits::Lockout;
use super::super::super::mail::SETTING_SHELL_URL;
use super::super::super::password::{self, Passwords};
use super::super::super::reach::PASSWORD_MANAGE;
use super::super::super::{own, session, sever};
use super::super::flows::{Flow, Flows, Owner, PasskeyFlow, Purpose};
use super::super::provider::is_invisible;
use super::super::{External, PASSKEY, address, letter, passkey_host};
use super::verify::{
    Algorithm, Refusal, Registered, Signed, Site, Stored, asserted, challenge_of, registered,
};

const ES256: &str = "ES256";
const RS256: &str = "RS256";
const COSE_ES256: i32 = -7;
const COSE_RS256: i32 = -257;
const MOST_KEYS: u64 = 20;
const CREDENTIAL_CHARS: u32 = chars_of(1023);
const CLIENT_DATA_CHARS: u32 = chars_of(4096);
const AUTHENTICATOR_DATA_CHARS: u32 = chars_of(2048);
const SIGNATURE_CHARS: u32 = chars_of(1024);
const USER_HANDLE_CHARS: u32 = chars_of(64);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyAsk {
    pub remember: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct PasskeyChallenge {
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub challenge: String,
    pub rp_id: String,
    pub timeout: i64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct PasskeyAnswer {
    #[schemars(with = "String", length(min = 1, max = CREDENTIAL_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub id: Secret,
    #[schemars(with = "String", length(min = 1, max = CLIENT_DATA_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub client_data: Secret,
    #[schemars(with = "String", length(min = 1, max = AUTHENTICATOR_DATA_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub authenticator_data: Secret,
    #[schemars(with = "String", length(min = 1, max = SIGNATURE_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub signature: Secret,
    #[schemars(with = "String", length(max = USER_HANDLE_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub user_handle: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyBegin {
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password" })))]
    pub current: Option<Secret>,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub code: Option<Secret>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyUser {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct PasskeyBegun {
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub challenge: String,
    pub rp_id: String,
    pub rp_name: String,
    pub user: PasskeyUser,
    pub algorithms: Vec<i32>,
    pub exclude: Vec<String>,
    pub timeout: i64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct PasskeyAdd {
    #[schemars(length(min = 1, max = 60))]
    pub name: String,
    #[schemars(with = "String", length(min = 1, max = CREDENTIAL_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub id: Secret,
    #[schemars(with = "String", length(min = 1, max = CLIENT_DATA_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub client_data: Secret,
    #[schemars(with = "String", length(min = 1, max = AUTHENTICATOR_DATA_CHARS), extend("x-keel" = json!({ "secret": true })))]
    pub authenticator_data: Secret,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyAdded {
    pub id: Id,
    pub name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyPick {
    pub id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct PasskeyDeleted {
    pub deleted: bool,
}

struct Place {
    origin: String,
    host: String,
}

impl Place {
    fn site(&self) -> Site<'_> {
        Site {
            origin: &self.origin,
            host: &self.host,
        }
    }
}

struct Taken {
    client_data: Vec<u8>,
    challenge: String,
    purpose: Purpose,
}

const fn chars_of(bytes: u32) -> u32 {
    (bytes * 4).div_ceil(3)
}

fn encoded(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decoded(text: &Secret) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.expose()).ok()
}

fn method_unknown() -> KeelError {
    KeelError::validation("auth.error.method_unknown").param("method", PASSKEY)
}

fn stale() -> KeelError {
    KeelError::unauthenticated("auth.error.flow")
}

fn unaccepted() -> KeelError {
    KeelError::forbidden("auth.error.passkey")
}

fn refused(refusal: Refusal) -> KeelError {
    tracing::info!(reason = refusal.as_str(), "a passkey was not accepted");
    unaccepted()
}

fn not_added(refusal: Refusal) -> KeelError {
    match refusal {
        Refusal::Key | Refusal::Verification => {
            KeelError::validation("auth.error.passkey_unsupported")
        }
        other => refused(other),
    }
}

fn unreadable(row: &passkey::Model) -> KeelError {
    KeelError::new(ErrorCode::Internal).param("passkey", row.id.as_str())
}

fn switch() -> Select<method::Entity> {
    method::Entity::find_by_id(PASSKEY)
}

fn keys_of(principal: Id) -> Select<passkey::Entity> {
    passkey::Entity::find().filter(passkey::Column::PrincipalId.eq(principal.to_string()))
}

async fn place<P>(call: &Call<P>, switch: Select<method::Entity>) -> Result<Option<Place>> {
    let row = switch.one(call.db()).await?;
    if !row.is_some_and(|row| row.enabled) {
        return Ok(None);
    }
    let url: String = call.setting(SETTING_SHELL_URL).await?;
    Ok(address(&url).and_then(|address| {
        let host = passkey_host(&address).ok()?;
        Some(Place {
            origin: address.origin,
            host,
        })
    }))
}

fn take(flows: &Flows, client_data: &Secret, now: DateTime<Utc>) -> Result<Taken> {
    let client_data = decoded(client_data).ok_or_else(stale)?;
    let challenge = challenge_of(&client_data).map_err(|_| stale())?;
    let flow = flows.take_passkey(&challenge, now).ok_or_else(stale)?;
    Ok(Taken {
        client_data,
        challenge,
        purpose: flow.purpose,
    })
}

async fn signed_by(
    tx: &Db,
    place: &Place,
    taken: &Taken,
    answer: &PasskeyAnswer,
) -> Result<passkey::Model> {
    let credential = decoded(&answer.id).ok_or_else(|| refused(Refusal::Credential))?;
    let row = passkey::Entity::find()
        .filter(passkey::Column::CredentialId.eq(encoded(&credential)))
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| refused(Refusal::Credential))?;
    if row.rp_id != place.host {
        return Err(refused(Refusal::RelyingParty));
    }
    if decoded(&answer.user_handle).as_deref() != Some(row.principal_id.as_bytes()) {
        return Err(refused(Refusal::Credential));
    }
    let authenticator_data =
        decoded(&answer.authenticator_data).ok_or_else(|| refused(Refusal::Size))?;
    let signature = decoded(&answer.signature).ok_or_else(|| refused(Refusal::Signature))?;
    let public_key = URL_SAFE_NO_PAD
        .decode(&row.public_key)
        .map_err(|_| unreadable(&row))?;
    let stored = Stored {
        algorithm: algorithm_named(&row.algorithm).ok_or_else(|| unreadable(&row))?,
        public_key: &public_key,
        sign_count: u32::try_from(row.sign_count).map_err(|_| unreadable(&row))?,
        backup_eligible: row.backup_eligible,
    };
    let signed = Signed {
        client_data: &taken.client_data,
        authenticator_data: &authenticator_data,
        signature: &signature,
    };
    let count = asserted(&place.site(), &taken.challenge, &stored, &signed).map_err(|refusal| {
        if refusal != Refusal::Counter {
            return refused(refusal);
        }
        tracing::warn!(
            principal = %row.principal_id,
            "the counter of a passkey did not grow, so it may have been copied"
        );
        unaccepted()
    })?;
    let mut counted: passkey::ActiveModel = row.into();
    counted.sign_count = Set(i64::from(count));
    Ok(counted.update(tx).await?)
}

fn algorithm_named(name: &str) -> Option<Algorithm> {
    match name {
        ES256 => Some(Algorithm::Es256),
        RS256 => Some(Algorithm::Rs256),
        _ => None,
    }
}

const fn name_of(algorithm: Algorithm) -> &'static str {
    match algorithm {
        Algorithm::Es256 => ES256,
        Algorithm::Rs256 => RS256,
    }
}

fn named(name: &str) -> Result<String> {
    let plain: String = name
        .chars()
        .filter(|sign| !sign.is_control() && !is_invisible(*sign))
        .collect();
    match plain.trim() {
        "" => Err(KeelError::validation("keel.schema.minLength")
            .field("name")
            .param("limit", 1)),
        name => Ok(name.to_owned()),
    }
}

fn check_room(held: u64) -> Result<()> {
    if held >= MOST_KEYS {
        return Err(KeelError::conflict("auth.error.passkey_limit").param("max", MOST_KEYS));
    }
    Ok(())
}

async fn hold_room(tx: &Db, principal: Id) -> Result<()> {
    keys_of(principal)
        .order_by_asc(passkey::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    check_room(keys_of(principal).count(tx).await?)
}

async fn check_password(tx: &Db, principal: Id) -> Result<()> {
    match password::shared(tx, principal).await? {
        Some(_) => Ok(()),
        None => Err(KeelError::conflict("auth.error.password_absent")),
    }
}

pub fn challenge(external: Arc<External>) -> FunctionDef {
    function::<PasskeyAsk, PasskeyChallenge>("auth.passkey.challenge")
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Guest)
        .unowned()
        .handler(move |call: Call<PasskeyAsk>| {
            let external = external.clone();
            async move {
                let client = http_client(&call)?;
                let place = place(&call, switch()).await?.ok_or_else(method_unknown)?;
                let now = call.require::<dyn Clock>()?.now();
                let flow = Flow::Passkey(PasskeyFlow {
                    purpose: Purpose::SignIn {
                        remember: call.params().remember.unwrap_or_default(),
                    },
                });
                let started = external.flows.begin(flow, client.ip, now)?;
                Ok(PasskeyChallenge {
                    challenge: started.secret,
                    rp_id: place.host,
                    timeout: (started.expires_at - now).num_milliseconds(),
                })
            }
        })
}

pub fn verify(external: Arc<External>, lockout: Arc<Lockout>) -> FunctionDef {
    function::<PasskeyAnswer, LoggedIn>("auth.passkey.verify")
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Guest)
        .unowned()
        .handler(move |call: Call<PasskeyAnswer>| {
            let (external, lockout) = (external.clone(), lockout.clone());
            async move {
                http_client(&call)?;
                let answer = call.params();
                let now = call.require::<dyn Clock>()?.now();
                let taken = take(&external.flows, &answer.client_data, now)?;
                let Purpose::SignIn { remember } = taken.purpose else {
                    return Err(stale());
                };
                let place = place(&call, switch().lock_shared())
                    .await?
                    .ok_or_else(stale)?;
                let row = signed_by(call.tx()?, &place, &taken, answer).await?;
                let entry = Entry {
                    principal: row.principal_id.parse().map_err(|_| unreadable(&row))?,
                    method: PASSKEY,
                    factor: Factor::Trusted,
                    remember,
                    refused: unaccepted,
                };
                admission::admit(&call, &lockout, entry).await
            }
        })
}

pub fn begin(
    external: Arc<External>,
    passwords: Arc<Passwords>,
    lockout: Arc<Lockout>,
) -> FunctionDef {
    function::<PasskeyBegin, PasskeyBegun>("auth.passkey.begin")
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(move |call: Call<PasskeyBegin>| {
            let (external, passwords, lockout) =
                (external.clone(), passwords.clone(), lockout.clone());
            async move {
                let opened = own::own_session(&call).await?;
                let (tx, me) = (call.tx()?, call.principal());
                check_password(tx, me.id).await?;
                let PasskeyBegin { current, code } = call.params();
                let (current, code) = (current.as_ref(), code.as_ref());
                let confirmed = own::confirmed(&call, &passwords, &lockout, current, code).await?;
                let place = place(&call, switch()).await?.ok_or_else(method_unknown)?;
                check_room(keys_of(me.id).count(tx).await?)?;
                let exclude = keys_of(me.id)
                    .filter(passkey::Column::RpId.eq(place.host.as_str()))
                    .order_by_asc(passkey::Column::Id)
                    .all(tx)
                    .await?;
                let now = call.require::<dyn Clock>()?.now();
                let flow = Flow::Passkey(PasskeyFlow {
                    purpose: Purpose::Own(Owner {
                        principal: me.id,
                        session: opened,
                        password: session::hash(&confirmed),
                    }),
                });
                let ip = call.client().and_then(|client| client.ip);
                let started = external.flows.begin(flow, ip, now)?;
                Ok(PasskeyBegun {
                    challenge: started.secret,
                    rp_name: place.host.clone(),
                    rp_id: place.host,
                    user: PasskeyUser {
                        id: encoded(me.id.to_string().as_bytes()),
                        name: me.login.clone(),
                    },
                    algorithms: vec![COSE_ES256, COSE_RS256],
                    exclude: exclude.into_iter().map(|row| row.credential_id).collect(),
                    timeout: (started.expires_at - now).num_milliseconds(),
                })
            }
        })
}

pub fn add(external: Arc<External>) -> FunctionDef {
    function::<PasskeyAdd, PasskeyAdded>("auth.passkey.add")
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(move |call: Call<PasskeyAdd>| {
            let external = external.clone();
            async move {
                let opened = own::own_session(&call).await?;
                let params = call.params();
                let name = named(&params.name)?;
                let now = call.require::<dyn Clock>()?.now();
                let taken = take(&external.flows, &params.client_data, now)?;
                let (tx, me) = (call.tx()?, call.principal().id);
                let Purpose::Own(owner) = &taken.purpose else {
                    return Err(stale());
                };
                if owner.principal != me || owner.session != opened {
                    return Err(stale());
                }
                let held = password::shared(tx, me).await?;
                if held.is_none_or(|held| session::hash(&held) != owner.password) {
                    return Err(stale());
                }
                let place = place(&call, switch().lock_shared())
                    .await?
                    .ok_or_else(stale)?;
                hold_room(tx, me).await?;
                let credential = decoded(&params.id).ok_or_else(|| refused(Refusal::Credential))?;
                let authenticator_data =
                    decoded(&params.authenticator_data).ok_or_else(|| refused(Refusal::Size))?;
                let Registered {
                    algorithm,
                    public_key,
                    sign_count,
                    backup_eligible,
                } = registered(
                    &place.site(),
                    &taken.challenge,
                    &taken.client_data,
                    &authenticator_data,
                    &credential,
                )
                .map_err(not_added)?;
                let id = Id::generate();
                passkey::ActiveModel {
                    id: Set(id.to_string()),
                    principal_id: Set(me.to_string()),
                    credential_id: Set(encoded(&credential)),
                    algorithm: Set(name_of(algorithm).to_owned()),
                    public_key: Set(encoded(&public_key)),
                    sign_count: Set(i64::from(sign_count)),
                    backup_eligible: Set(backup_eligible),
                    rp_id: Set(place.host),
                    name: Set(name.clone()),
                    created_at: Set(now),
                }
                .insert(tx)
                .await
                .map_err(|error| match error.sql_err() {
                    Some(SqlErr::UniqueConstraintViolation(_)) => {
                        KeelError::conflict("auth.error.passkey_exists")
                    }
                    _ => error.into(),
                })?;
                letter::linked(&call, &format!("Passkey ({name})")).await?;
                Ok(PasskeyAdded { id, name })
            }
        })
}

pub fn delete() -> FunctionDef {
    function::<PasskeyPick, PasskeyDeleted>("auth.passkey.delete")
        .kind(Kind::Action)
        .mode(Mode::Write)
        .access(Level::User, PASSWORD_MANAGE)
        .unowned()
        .handler(|call: Call<PasskeyPick>| async move {
            let opened = own::own_session(&call).await?;
            let (tx, me) = (call.tx()?, call.principal().id);
            check_password(tx, me).await?;
            let deleted = passkey::Entity::delete_many()
                .filter(passkey::Column::Id.eq(call.params().id.to_string()))
                .filter(passkey::Column::PrincipalId.eq(me.to_string()))
                .exec(tx)
                .await?;
            if deleted.rows_affected == 0 {
                return Err(KeelError::not_found("keel.error.not_found"));
            }
            let now = call.require::<dyn Clock>()?.now();
            sever::of_method(tx, PASSKEY, Some(me), now, Some(&opened)).await?;
            Ok(PasskeyDeleted { deleted: true })
        })
}
