use keel_sdk::prelude::*;
use keel_sdk::schemars::Schema;
use keel_sdk::sea_orm::EntityTrait;
use keel_sdk::system::SecretCipher;

use super::super::super::entity::method;
use super::super::documents::{Documents, probe};
use super::super::http::{Failure, Outbound};
use super::super::places::fixed;
use super::super::provider::{Handover, Trouble, exchange, misplaced};
use super::super::settings::{self, Kind as ServiceKind, Settings};
use super::super::{External, redirect};
use super::read::shell_address;
use super::{MethodDraft, Wanted, no_shell_address, outside, pass, places};

const CHECK: &str = "auth.method.check";
const CODE: &str = "keel-check";
const VERIFIER: &str = "keel-check.keel-check.keel-check.keel-check.keel-check";
const GROUPS: &str = "groups";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum ClientVerdict {
    Accepted,
    Refused,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum GroupsVerdict {
    Declared,
    Undeclared,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Checked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<u64>,
    pub client: ClientVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    pub groups: GroupsVerdict,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "MethodDraft",
    rename_all = "camelCase",
    transform = unsaid
)]
pub struct MethodCheck {
    #[serde(flatten)]
    pub draft: MethodDraft,
}

fn unsaid(schema: &mut Schema) {
    let property = schema.pointer_mut("/properties/createLogin");
    if let Some(property) = property.and_then(Value::as_object_mut) {
        property.remove("default");
    }
}

struct Target<'a> {
    wanted: Wanted<'a>,
    settings: Settings,
    entered: Option<String>,
}

pub fn check(external: Arc<External>) -> FunctionDef {
    function::<MethodCheck, Checked>(CHECK)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<MethodCheck>| {
            let external = external.clone();
            async move { examine(&call, &external).await }
        })
}

async fn examine(call: &Call<MethodCheck>, external: &External) -> Result<Checked> {
    if !call.principal().scope.admits_write() {
        return Err(KeelError::forbidden("keel.error.token_read_only").param("function", CHECK));
    }
    let address = shell_address(call).await?.ok_or_else(no_shell_address)?;
    let Target {
        wanted,
        mut settings,
        entered,
    } = target(call).await?;
    let _pass = pass(call, external, &settings.id)?;
    let now = call.require::<dyn Clock>()?.now();
    let documents = Documents::default();
    let document = match (documented(wanted.kind), &entered) {
        (false, _) => None,
        (true, Some(entered)) => Some(Arc::new(
            probe(wanted.kind, entered)
                .await
                .map_err(|fault| wanted.fault(fault))?,
        )),
        (true, None) => Some(
            documents
                .of(&settings, now)
                .await
                .map_err(|fault| wanted.fault(fault))?,
        ),
    };
    let mut keys = None;
    let (token, basic) = match &document {
        Some(document) => {
            settings.issuer = Some(document.issuer.clone());
            let read = documents
                .keys(&settings, &document.jwks, None, now)
                .await
                .map_err(|fault| wanted.fault(fault))?;
            keys = Some(counted(&read));
            (document.token.clone(), document.basic)
        }
        None => {
            let place = fixed(places(call).as_ref(), wanted.kind)
                .ok_or_else(|| misplaced(wanted.kind).error(wanted.label()))?;
            (place.token, false)
        }
    };
    let silent = |_: Failure| Trouble::Unreachable.error(wanted.label());
    let outbound = Outbound::new().map_err(silent)?;
    let handover = Handover {
        redirect: &redirect(&address, &settings.id),
        code: &Secret::new(CODE),
        verifier: VERIFIER,
    };
    let answered = exchange(&outbound, &settings, &token, basic, &handover, now).await;
    let (client, answer) = judged(answered).map_err(silent)?;
    let names_groups = document.as_ref().is_some_and(|document| {
        let mut named = document.claims.iter().chain(&document.scopes);
        named.any(|name| name == GROUPS)
    });
    Ok(Checked {
        issuer: document.map(|document| document.issuer.clone()),
        keys,
        client,
        answer,
        groups: if names_groups {
            GroupsVerdict::Declared
        } else {
            GroupsVerdict::Undeclared
        },
    })
}

async fn target(call: &Call<MethodCheck>) -> Result<Target<'_>> {
    let draft = &call.params().draft;
    let row = match draft.id.as_deref() {
        Some(id) => method::Entity::find_by_id(id).one(call.db()).await?,
        None => None,
    };
    let kind = match &row {
        Some(row) => outside(row)?,
        None => draft.service()?,
    };
    let wanted = draft.wanted(kind, row.as_ref())?;
    let Some(row) = row else {
        let id = draft.method_id(kind)?.unwrap_or(kind.as_str()).to_owned();
        let secret = wanted.given_secret()?.clone();
        let entered = draft.entered(&wanted, places(call).as_ref())?;
        return Ok(Target {
            settings: settings_of(&wanted, id, secret),
            wanted,
            entered,
        });
    };
    let secret = match wanted.secret {
        Some(secret) => secret.clone(),
        None => {
            let cipher = call.require::<dyn SecretCipher>()?;
            settings::read(&row, cipher.as_ref())
                .map_err(|error| wanted.lost_secret().source(error))?
                .secret
        }
    };
    Ok(Target {
        settings: Settings {
            revision: row.revision,
            issuer: row.issuer,
            ..settings_of(&wanted, row.id, secret)
        },
        wanted,
        entered: None,
    })
}

fn settings_of(wanted: &Wanted<'_>, id: String, secret: Secret) -> Settings {
    let owned = |value: Option<&str>| value.map(str::to_owned);
    Settings {
        id,
        kind: wanted.kind,
        name: wanted.label().to_owned(),
        revision: 0,
        issuer: None,
        client_id: wanted.client_id.to_owned(),
        secret,
        team_id: owned(wanted.team_id),
        key_id: owned(wanted.key_id),
        group: owned(wanted.group),
    }
}

const fn documented(kind: ServiceKind) -> bool {
    !matches!(kind, ServiceKind::Github | ServiceKind::Facebook)
}

fn counted(keys: &Value) -> u64 {
    let all = keys.get("keys").and_then(Value::as_array);
    all.map_or(0, |all| all.len() as u64)
}

fn judged(answered: Result<Value, Failure>) -> Result<(ClientVerdict, Option<String>), Failure> {
    let (status, code) = match answered {
        Err(Failure::Unreachable) => return Err(Failure::Unreachable),
        Err(Failure::Refused { status, code }) => (status, code),
        Ok(_) | Err(Failure::Format) => return Ok((ClientVerdict::Unknown, None)),
    };
    Ok(match code.as_deref() {
        Some("invalid_grant" | "bad_verification_code") => (ClientVerdict::Accepted, None),
        Some("invalid_client" | "unauthorized_client" | "incorrect_client_credentials") => {
            (ClientVerdict::Refused, None)
        }
        _ => (
            ClientVerdict::Unknown,
            Some(code.unwrap_or_else(|| status.to_string())),
        ),
    })
}
