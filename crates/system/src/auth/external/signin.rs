use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel_sdk::serde_json;
use keel_sdk::system::{CallExt, SecretCipher};
use keel_sdk::types::ErrorCode;
use subtle::ConstantTimeEq;
use tokio::time::{Instant, timeout, timeout_at};

use super::super::admission::{self, Entry, Factor};
use super::super::api::Places;
use super::super::entity::{identity, method};
use super::super::functions::{LoggedIn, http_client};
use super::super::limits::Lockout;
use super::super::mail::SETTING_SHELL_URL;
use super::super::password::{hex, random_bytes};
use super::super::session;
use super::create;
use super::flows::{Flow, Proof, ProviderFlow, Purpose};
use super::jwt::Reason;
use super::places::places_or_public;
use super::provider::{self, Attempt, Handover, Person, Tools, Trouble};
use super::settings::{self, Kind as ServiceKind, Settings, usable};
use super::{External, address, redirect};

pub const START: &str = "auth.provider.start";
pub const FINISH: &str = "auth.provider.finish";

const RANDOM_LEN: usize = 32;
const WARM_PATIENCE: Duration = Duration::from_secs(1);
const PATIENCE: Duration = Duration::from_millis(4500);
const NAME_PATIENCE: Duration = Duration::from_millis(4400);
const LOGGED_GROUPS: usize = 100;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct ProviderStart {
    #[schemars(length(min = 1, max = 26))]
    pub method: String,
    pub remember: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct ProviderStarted {
    pub url: String,
    pub state: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub binder: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct ProviderFinish {
    #[schemars(length(min = 1, max = 26))]
    pub method: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub state: Secret,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub binder: Secret,
    #[schemars(extend("maxLength" = 4096, "x-keel" = json!({ "secret": true })))]
    pub code: Secret,
    #[schemars(length(max = 512))]
    pub iss: Option<String>,
}

pub struct Service {
    pub settings: Settings,
    pub redirect: String,
}

struct Return<'a> {
    call: &'a Call<Value>,
    external: &'a External,
    service: &'a Service,
    answer: &'a ProviderFinish,
}

pub fn flow() -> KeelError {
    KeelError::unauthenticated("auth.error.flow")
}

pub fn name_of(row: &method::Model) -> &str {
    let brand = ServiceKind::named(&row.kind).and_then(ServiceKind::brand);
    brand.or(row.name.as_deref()).unwrap_or(&row.kind)
}

pub fn start(external: Arc<External>) -> FunctionDef {
    function::<ProviderStart, ProviderStarted>(START)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Guest)
        .unowned()
        .handler(move |call: Call<ProviderStart>| {
            let external = external.clone();
            async move {
                let client = http_client(&call)?;
                let now = call.require::<dyn Clock>()?.now();
                let method = call.params().method.as_str();
                let service = service(&call, method).await?.ok_or_else(|| {
                    KeelError::validation("auth.error.method_unknown")
                        .field("method")
                        .param("method", method)
                })?;
                let settings = &service.settings;
                let [nonce, verifier, binder] = [secret()?, secret()?, secret()?];
                let begun = Flow::Provider(ProviderFlow {
                    purpose: Purpose::SignIn {
                        remember: call.params().remember.unwrap_or_default(),
                    },
                    method: settings.id.clone(),
                    revision: settings.revision,
                    nonce: nonce.clone(),
                    verifier: verifier.clone(),
                    binder: session::hash(&binder),
                });
                let started = external.flows.begin(begun, client.ip, now)?;
                let attempt = Attempt {
                    state: &started.secret,
                    nonce: &nonce,
                    verifier: &verifier,
                };
                let tools = tools(&call, &external);
                let left =
                    provider::depart(&tools, settings, &service.redirect, &attempt, false, now)
                        .await;
                let url = match left {
                    Ok(url) => url,
                    Err(trouble) => {
                        external.flows.take_provider(&started.secret, now);
                        tracing::warn!(
                            request_id = call.request_id(),
                            method = settings.id.as_str(),
                            kind = settings.kind.as_str(),
                            ?trouble,
                            "nobody can be sent to an outside service"
                        );
                        return Err(trouble.error(&settings.name));
                    }
                };
                let warmed = timeout(WARM_PATIENCE, provider::warm(&tools, settings, now)).await;
                if let Err(trouble) = warmed.unwrap_or(Err(Trouble::Unreachable)) {
                    tracing::warn!(
                        request_id = call.request_id(),
                        method = settings.id.as_str(),
                        kind = settings.kind.as_str(),
                        ?trouble,
                        "the keys of an outside service were not read ahead of the answer"
                    );
                }
                Ok(ProviderStarted {
                    url: url.into(),
                    state: started.secret,
                    binder,
                    expires_at: started.expires_at,
                })
            }
        })
}

pub async fn prove(external: Arc<External>, call: Call<Value>, own: bool) -> Result<Before> {
    let entered = Instant::now();
    let client = http_client(&call)?;
    let answer: ProviderFinish = serde_json::from_value(call.params().clone())
        .map_err(|_| KeelError::new(ErrorCode::Internal))?;
    let Some(service) = service(&call, &answer.method).await? else {
        return Err(refused(&call, &answer.method, "the method cannot be used"));
    };
    let settings = &service.settings;
    let caller = call.principal();
    let signed_in = (caller.level > Level::Guest).then_some(caller.id);
    let _pass = external
        .gate
        .enter(&settings.id, client.ip, signed_in)
        .ok_or_else(|| KeelError::unavailable("auth.error.busy"))?;
    let clock = call.require::<dyn Clock>()?;
    let now = clock.now();
    let state = answer.state.expose();
    let begun = external
        .flows
        .take_provider(state, now)
        .ok_or_else(|| refused(&call, &settings.id, "nothing was begun with this state"))?;
    if let Some(reason) = mismatch(&call, settings, &begun, &answer.binder, own) {
        return Err(refused(&call, &settings.id, reason));
    }
    let back = Return {
        call: &call,
        external: &external,
        service: &service,
        answer: &answer,
    };
    let person = timeout_at(
        entered + PATIENCE,
        back.person(&begun, entered + NAME_PATIENCE, now),
    )
    .await
    .unwrap_or(Err(Trouble::Unreachable))
    .map_err(|trouble| {
        tracing::warn!(
            request_id = call.request_id(),
            method = settings.id.as_str(),
            kind = settings.kind.as_str(),
            ?trouble,
            "the answer of an outside service names nobody"
        );
        trouble.error(&settings.name)
    })?;
    let proof = Proof {
        purpose: begun.purpose,
        method: begun.method,
        revision: begun.revision,
        issuer: person.issuer,
        subject: person.subject,
        label: person.label,
        groups: person.groups,
        username: person.username,
    };
    external.flows.prove(state, proof, clock.now());
    Ok(Before::Proceed)
}

pub fn finish(external: Arc<External>, lockout: Arc<Lockout>) -> FunctionDef {
    function::<ProviderFinish, LoggedIn>(FINISH)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::Guest)
        .unowned()
        .handler(move |call: Call<ProviderFinish>| {
            let external = external.clone();
            let lockout = lockout.clone();
            async move {
                let params = call.params();
                let now = call.require::<dyn Clock>()?.now();
                let unproven = || refused(&call, &params.method, "nothing was proven");
                let proof = external
                    .flows
                    .proven(params.state.expose(), now)
                    .filter(|proof| matches!(proof.purpose, Purpose::SignIn { .. }))
                    .filter(|proof| proof.method == params.method)
                    .ok_or_else(unproven)?;
                let row = held(&call, &proof).await?;
                admitted(&row, &proof).inspect_err(|_| turned_away(&call, &row, &proof))?;
                let entry = Entry {
                    principal: resolve(&call, &row, &proof).await?,
                    method: &row.id,
                    factor: if row.trust_factor {
                        Factor::Trusted
                    } else {
                        Factor::Ask
                    },
                    remember: matches!(proof.purpose, Purpose::SignIn { remember: true }),
                    refused: flow,
                };
                admission::admit(&call, &lockout, entry).await
            }
        })
}

pub async fn held<P>(call: &Call<P>, proof: &Proof) -> Result<method::Model> {
    method::Entity::find_by_id(proof.method.as_str())
        .lock_shared()
        .one(call.tx()?)
        .await?
        .filter(|row| row.enabled && row.revision == proof.revision)
        .ok_or_else(|| refused(call, &proof.method, "the method changed meanwhile"))
}

pub fn admitted(row: &method::Model, proof: &Proof) -> Result<()> {
    let Some(wanted) = &row.group_name else {
        return Ok(());
    };
    let Some(groups) = &proof.groups else {
        return Err(KeelError::forbidden("auth.error.group_unknown").param("name", name_of(row)));
    };
    if groups.contains(wanted) {
        return Ok(());
    }
    Err(KeelError::forbidden("auth.error.group").param("name", name_of(row)))
}

pub fn turned_away<P>(call: &Call<P>, row: &method::Model, proof: &Proof) {
    let groups = proof.groups.as_ref();
    tracing::warn!(
        request_id = call.request_id(),
        method = row.id.as_str(),
        subject = proof.subject.as_str(),
        wanted = row.group_name.as_deref(),
        told = groups.map(Vec::len),
        groups = ?groups.map(|groups| groups.iter().take(LOGGED_GROUPS).collect::<Vec<_>>()),
        "the group of a sign-in method keeps a person out"
    );
}

pub async fn resolve<P>(call: &Call<P>, row: &method::Model, proof: &Proof) -> Result<Id> {
    match linked(call, row, proof).await? {
        Some(known) => Ok(known),
        None if row.create_login => create::login(call, row, proof).await,
        None => {
            Err(KeelError::forbidden("auth.error.identity_unknown").param("name", name_of(row)))
        }
    }
}

pub async fn linked<P>(call: &Call<P>, row: &method::Model, proof: &Proof) -> Result<Option<Id>> {
    let known = identity::Entity::find()
        .filter(identity::Column::MethodId.eq(row.id.as_str()))
        .filter(identity::Column::Issuer.eq(proof.issuer.as_str()))
        .filter(identity::Column::Subject.eq(proof.subject.as_str()))
        .lock_shared()
        .one(call.tx()?)
        .await?;
    known
        .map(|known| {
            known.principal_id.parse().map_err(|_| {
                KeelError::new(ErrorCode::Internal)
                    .param("identity", known.id.as_str())
                    .param("principal", known.principal_id.as_str())
            })
        })
        .transpose()
}

impl Return<'_> {
    async fn person(
        &self,
        begun: &ProviderFlow,
        name_until: Instant,
        now: DateTime<Utc>,
    ) -> Result<Person, Trouble> {
        let Service { settings, redirect } = self.service;
        let tools = tools(self.call, self.external);
        let document = provider::document(&tools, settings, now).await?;
        let told = self.answer.iss.as_deref();
        let same = match provider::expected_iss(settings, document.as_deref()) {
            Some((issuer, required)) => told.map_or(!required, |told| told == issuer),
            None => true,
        };
        if !same {
            return Err(Trouble::Answer(Reason::Issuer));
        }
        let handover = Handover {
            redirect,
            code: &self.answer.code,
            verifier: &begun.verifier,
        };
        provider::arrive(&tools, settings, &handover, &begun.nonce, name_until, now).await
    }
}

pub fn secret() -> Result<String> {
    Ok(hex(&random_bytes(RANDOM_LEN)?))
}

pub fn tools<'a, P>(call: &Call<P>, external: &'a External) -> Tools<'a> {
    Tools {
        documents: &external.documents,
        places: places_or_public(call.require::<dyn Places>().ok()),
    }
}

pub async fn service<P>(call: &Call<P>, method: &str) -> Result<Option<Service>> {
    let Some(row) = method::Entity::find_by_id(method).one(call.db()).await? else {
        return Ok(None);
    };
    if !row.enabled || ServiceKind::named(&row.kind).is_none() {
        return Ok(None);
    }
    let shell: String = call.setting(SETTING_SHELL_URL).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let Some(address) = address(&shell) else {
        return Ok(None);
    };
    if !usable(&row, Some(&address), cipher.as_ref()) {
        return Ok(None);
    }
    Ok(Some(Service {
        redirect: redirect(&address, &row.id),
        settings: settings::read(&row, cipher.as_ref())?,
    }))
}

fn mismatch(
    call: &Call<Value>,
    settings: &Settings,
    begun: &ProviderFlow,
    binder: &Secret,
    own: bool,
) -> Option<&'static str> {
    let bound = session::hash(binder.expose());
    let same_browser = bound.as_bytes().ct_eq(begun.binder.as_bytes());
    let same_purpose = match &begun.purpose {
        Purpose::SignIn { .. } => !own,
        Purpose::Own(owner) => {
            let session = call.client().and_then(|client| client.session.as_deref());
            own && owner.principal == call.principal().id && session == Some(owner.session.as_str())
        }
    };
    if !bool::from(same_browser) {
        Some("another browser began it")
    } else if !same_purpose {
        Some("it was begun for something else")
    } else if begun.method != settings.id {
        Some("it was begun with another method")
    } else if begun.revision != settings.revision {
        Some("the method changed meanwhile")
    } else {
        None
    }
}

pub fn refused<P>(call: &Call<P>, method: &str, reason: &'static str) -> KeelError {
    tracing::warn!(
        request_id = call.request_id(),
        method,
        reason,
        "an answer of an outside service was not accepted"
    );
    flow()
}
