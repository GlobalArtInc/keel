mod check;
mod read;
mod write;

use keel_sdk::prelude::*;
use keel_sdk::system::CallExt;

use super::super::api::Places;
use super::super::entity::method;
use super::External;
use super::apple;
use super::documents::{Fault, Wrong};
use super::gate::Pass;
use super::places::places_or_public;
use super::provider::{Trouble, misplaced};
use super::settings::Kind as ServiceKind;
use crate::present::present;

pub use check::check;
pub use read::{get, list, new, offered};
pub use write::{CREATE, create, delete, disable, discover, enable, update};

const GITLAB: &str = "https://gitlab.com";
const REQUIRED: &str = "keel.schema.required";
const NOT_ALLOWED: &str = "keel.schema.enum";
const TEAM_PATTERN: &str = "^[A-Z0-9]{10}$";
const SECRET_MAX: usize = 1024;
const PRIVATE_KEY_MAX: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum MethodAudience {
    #[default]
    Linked,
    Group,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum MethodLevel {
    User,
    Reseller,
    Admin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum MethodFactor {
    #[default]
    Ask,
    Trust,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct MethodDraft {
    #[schemars(length(min = 1, max = 128))]
    pub id: Option<String>,
    #[schemars(extend("enum" = ServiceKind::ALL.map(ServiceKind::as_str)))]
    pub kind: String,
    #[schemars(length(min = 1, max = 60))]
    pub name: Option<String>,
    #[schemars(length(max = 512), extend("x-ui" = json!({ "help": "auth.method.help.issuer" })))]
    pub issuer: Option<String>,
    #[schemars(length(max = 128), extend("x-ui" = json!({ "help": "auth.method.help.tenant" })))]
    pub tenant: Option<String>,
    #[schemars(length(min = 1, max = 256))]
    pub client_id: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "placeholder": "auth.method.placeholder.secret", "help": "auth.method.help.secret" }), "maxLength" = SECRET_MAX))]
    pub secret: Option<Secret>,
    #[schemars(regex(pattern = TEAM_PATTERN))]
    pub team_id: Option<String>,
    #[schemars(regex(pattern = TEAM_PATTERN))]
    pub key_id: Option<String>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "textarea", "help": "auth.method.help.secret" }), "maxLength" = PRIVATE_KEY_MAX))]
    pub private_key: Option<Secret>,
    #[serde(default)]
    #[schemars(with = "MethodAudience", extend("default" = "linked", "x-ui" = json!({ "control": "switcher" })))]
    pub audience: Option<MethodAudience>,
    #[schemars(length(min = 1, max = 200), extend("x-ui" = json!({ "help": "auth.method.help.group" })))]
    pub group: Option<String>,
    #[serde(default)]
    #[schemars(with = "bool", extend("default" = false, "x-ui" = json!({ "control": "checkbox", "caption": "auth.method.createLogin.caption", "help": "auth.method.help.createLogin" })))]
    pub create_login: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<Id>", extend("x-keel" = json!({ "options": "keel.account.options" })))]
    pub account: Option<Option<Id>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<MethodLevel>", extend("x-ui" = json!({ "help": "auth.method.help.level" })))]
    pub level: Option<Option<MethodLevel>>,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "select", "help": "auth.method.help.factor" })))]
    pub factor: MethodFactor,
}

struct Wanted<'a> {
    kind: ServiceKind,
    name: Option<&'a str>,
    client_id: &'a str,
    secret: Option<&'a Secret>,
    team_id: Option<&'a str>,
    key_id: Option<&'a str>,
    group: Option<&'a str>,
    creates: Option<(Id, MethodLevel)>,
    trust: bool,
}

impl From<MethodLevel> for Level {
    fn from(level: MethodLevel) -> Self {
        match level {
            MethodLevel::User => Level::User,
            MethodLevel::Reseller => Level::Reseller,
            MethodLevel::Admin => Level::Admin,
        }
    }
}

impl MethodLevel {
    fn stored(row: &method::Model) -> Option<Self> {
        let level: Level = row.new_level.as_deref()?.parse().ok()?;
        match level {
            Level::User => Some(MethodLevel::User),
            Level::Reseller => Some(MethodLevel::Reseller),
            Level::Admin => Some(MethodLevel::Admin),
            _ => None,
        }
    }
}

impl MethodDraft {
    fn service(&self) -> Result<ServiceKind> {
        ServiceKind::named(&self.kind).ok_or_else(|| not_allowed("kind"))
    }

    fn wanted(&self, kind: ServiceKind, before: Option<&method::Model>) -> Result<Wanted<'_>> {
        let only = |of: ServiceKind, field: &str, value| {
            if kind == of {
                needed(field, value).map(Some)
            } else {
                Ok(None)
            }
        };
        let secret = match kind {
            ServiceKind::Apple => &self.private_key,
            _ => &self.secret,
        };
        let secret = secret
            .as_ref()
            .filter(|secret| !secret.expose().trim().is_empty());
        let group = match self.audience.unwrap_or_default() {
            MethodAudience::Linked => None,
            MethodAudience::Group if kind == ServiceKind::Oidc => {
                Some(needed("group", self.group.as_deref())?)
            }
            MethodAudience::Group => return Err(not_allowed("audience")),
        };
        let creating = before.filter(|row| group.is_some() && row.create_login);
        let kept = creating.filter(|row| row.group_name.as_deref() == group);
        let creates_login = match self.create_login {
            Some(named) => named,
            None if creating.is_some() && kept.is_none() => return Err(required("createLogin")),
            None => kept.is_some(),
        };
        if creates_login && group.is_none() {
            return Err(not_allowed("createLogin"));
        }
        let creates = if creates_login {
            let account = self
                .account
                .unwrap_or_else(|| kept?.new_account_id.as_deref()?.parse().ok());
            let level = self
                .level
                .unwrap_or_else(|| kept.and_then(MethodLevel::stored));
            let account = account.ok_or_else(|| required("account"))?;
            Some((account, level.ok_or_else(|| required("level"))?))
        } else {
            None
        };
        let wanted = Wanted {
            kind,
            name: only(ServiceKind::Oidc, "name", self.name.as_deref())?,
            client_id: needed("clientId", Some(&self.client_id))?,
            secret,
            team_id: only(ServiceKind::Apple, "teamId", self.team_id.as_deref())?,
            key_id: only(ServiceKind::Apple, "keyId", self.key_id.as_deref())?,
            group,
            creates,
            trust: self.factor == MethodFactor::Trust,
        };
        if kind == ServiceKind::Apple && secret.is_some_and(|key| !apple::readable(key)) {
            return Err(KeelError::validation("auth.error.method_key").field(wanted.secret_field()));
        }
        Ok(wanted)
    }

    fn method_id(&self, kind: ServiceKind) -> Result<Option<&str>> {
        let Some(id) = self.id.as_deref() else {
            return Ok((kind != ServiceKind::Oidc).then_some(kind.as_str()));
        };
        let fits = if kind == ServiceKind::Oidc {
            is_lowercase_ulid(id)
        } else {
            id == kind.as_str()
        };
        if fits {
            Ok(Some(id))
        } else {
            Err(KeelError::validation("auth.error.method_id").field("id"))
        }
    }

    fn entered(&self, wanted: &Wanted<'_>, places: &dyn Places) -> Result<Option<String>> {
        let kind = wanted.kind;
        let entered = match kind {
            ServiceKind::Github | ServiceKind::Facebook => return Ok(None),
            ServiceKind::Oidc => needed("issuer", self.issuer.as_deref())?.to_owned(),
            ServiceKind::Gitlab => filled(self.issuer.as_deref()).unwrap_or(GITLAB).to_owned(),
            ServiceKind::Microsoft => {
                let tenant = needed("tenant", self.tenant.as_deref())?;
                places
                    .issuer(kind.as_str(), Some(tenant))
                    .ok_or_else(|| wanted.fault(Wrong::Url.into()))?
            }
            ServiceKind::Google | ServiceKind::Apple => places
                .issuer(kind.as_str(), None)
                .ok_or_else(|| misplaced(kind).error(wanted.label()))?,
        };
        Ok(Some(entered))
    }

    fn unmoved(&self, row: &method::Model) -> Result<()> {
        let kind = Some(self.kind.as_str());
        let moved = [
            ("kind", kind, Some(row.kind.as_str())),
            (
                "issuer",
                filled(self.issuer.as_deref()),
                row.issuer.as_deref(),
            ),
            (
                "tenant",
                filled(self.tenant.as_deref()),
                row.tenant.as_deref(),
            ),
        ]
        .into_iter()
        .find(|(_, sent, stored)| sent.is_some() && sent != stored);
        match moved {
            Some((field, ..)) => Err(KeelError::validation("auth.error.method_fixed").field(field)),
            None => Ok(()),
        }
    }
}

impl<'a> Wanted<'a> {
    fn label(&self) -> &'a str {
        let own = self.name.unwrap_or(self.kind.as_str());
        self.kind.brand().unwrap_or(own)
    }

    fn secret_field(&self) -> &'static str {
        match self.kind {
            ServiceKind::Apple => "privateKey",
            _ => "secret",
        }
    }

    fn given_secret(&self) -> Result<&'a Secret> {
        self.secret.ok_or_else(|| match self.kind {
            ServiceKind::Apple => required("privateKey"),
            _ => self.lost_secret(),
        })
    }

    fn lost_secret(&self) -> KeelError {
        KeelError::validation("auth.error.method_secret").field(self.secret_field())
    }

    fn fault(&self, fault: Fault) -> KeelError {
        match fault {
            Fault::Unreachable => Trouble::Unreachable.error(self.label()),
            Fault::Wrong(wrong) => KeelError::validation("auth.error.issuer")
                .field(match self.kind {
                    ServiceKind::Microsoft => "tenant",
                    _ => "issuer",
                })
                .param("reason", wrong.as_str()),
        }
    }
}

fn pass<P>(call: &Call<P>, external: &External, method: &str) -> Result<Pass> {
    let ip = call.client().and_then(|client| client.ip);
    external
        .gate
        .enter(method, ip, Some(call.principal().id))
        .ok_or_else(|| KeelError::unavailable("auth.error.busy"))
}

fn places<P>(call: &Call<P>) -> Arc<dyn Places> {
    places_or_public(call.require::<dyn Places>().ok())
}

fn outside(row: &method::Model) -> Result<ServiceKind> {
    ServiceKind::named(&row.kind).ok_or_else(builtin)
}

fn builtin() -> KeelError {
    KeelError::conflict("auth.error.method_builtin")
}

fn no_shell_address() -> KeelError {
    KeelError::validation("auth.error.shell_url_https")
}

fn required(field: &str) -> KeelError {
    KeelError::validation(REQUIRED).field(field)
}

fn not_allowed(field: &str) -> KeelError {
    KeelError::validation(NOT_ALLOWED).field(field)
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn needed<'a>(field: &str, value: Option<&'a str>) -> Result<&'a str> {
    filled(value).ok_or_else(|| required(field))
}

fn is_lowercase_ulid(id: &str) -> bool {
    id.to_uppercase()
        .parse::<Id>()
        .is_ok_and(|parsed| parsed.to_string().to_lowercase() == id)
}
