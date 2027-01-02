use keel_sdk::prelude::*;
use keel_sdk::system::{Client, PeerReach, PrincipalSource};
use keel_sdk::types::{MetaPrincipal, Via};

use super::super::functions::{below_caller, http_client, login_principal, open_session};
use super::super::mail::{SETTING_SHELL_URL, shell_base};
use super::super::retire::{Lineage, inherited, lineage};
use super::{
    Issue as Row, MAX_TTL_SECONDS, hash, is_local_path, issue as issue_row, issued_by,
    issuer_level, principal_id, redeem as redeem_row, url_of,
};

pub const PERMISSION_ISSUE: &str = "auth.key.issue";
pub const HANDOVER: &str = "auth.key.handover";
pub const ERROR_TARGET: &str = "auth.error.key_target";
pub const ERROR_EXTERNAL_ID: &str = "auth.error.external_id";
pub const ERROR_HANDOVER: &str = "auth.error.handover";
pub const ERROR_OTHER: &str = "auth.error.key_other";
pub const MAX_EXTERNAL_ID: usize = 256;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct Issue {
    #[serde(default)]
    pub principal: Option<Id>,
    #[serde(default)]
    #[schemars(length(min = 1, max = MAX_EXTERNAL_ID))]
    pub external_id: Option<String>,
    #[schemars(range(min = 1, max = MAX_TTL_SECONDS))]
    pub ttl: u32,
    #[schemars(length(min = 1, max = 2048))]
    pub redirect: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Handover {
    #[schemars(range(min = 1, max = MAX_TTL_SECONDS))]
    pub ttl: u32,
    #[schemars(length(min = 1, max = 2048))]
    pub redirect: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Issued {
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub key: String,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    pub url: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct Redeem {
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    pub key: Secret,
    pub replace: Option<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub struct Redeemed {
    pub redirect: String,
    pub principal: MetaPrincipal,
    pub issued_by: Id,
}

fn key_refused() -> KeelError {
    KeelError::unauthenticated("auth.error.key")
}

fn through_peer(principal: &Principal) -> bool {
    matches!(principal.via, Via::Peer(_))
}

fn unknown_target() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}

async fn target_of(call: &Call<Issue>) -> Result<Id> {
    let params = call.params();
    let link = match call.principal().via {
        Via::Peer(link) => Some(link),
        _ => None,
    };
    match (params.principal, params.external_id.as_deref(), link) {
        (Some(_), Some(_), _) => Err(KeelError::validation(ERROR_TARGET).field("externalId")),
        (None, None, _) => Err(KeelError::validation(ERROR_TARGET).field("principal")),
        (Some(principal), None, None) => Ok(principal),
        (Some(principal), None, Some(link)) => {
            let found = call
                .require::<dyn PrincipalSource>()?
                .by_id(principal, call.db())
                .await?;
            reached(call, link, found).await?.ok_or_else(unknown_target)
        }
        (None, Some(_), None) => Err(KeelError::validation(ERROR_EXTERNAL_ID).field("externalId")),
        (None, Some(external_id), Some(link)) => {
            let found = by_external_id(call, link, external_id).await?;
            reached(call, link, found)
                .await?
                .ok_or_else(|| unknown_target().field("externalId"))
        }
    }
}

async fn by_external_id(
    call: &Call<Issue>,
    link: Id,
    external_id: &str,
) -> Result<Option<Principal>> {
    let caller = call.principal();
    if caller.actor.is_none() {
        return call
            .require::<dyn PeerReach>()?
            .customer(link, external_id, call.db())
            .await;
    }
    match caller.origin.as_deref() {
        Some(origin) => {
            call.require::<dyn PrincipalSource>()?
                .by_external(origin, external_id, call.db())
                .await
        }
        None => Ok(None),
    }
}

async fn reached(call: &Call<Issue>, link: Id, found: Option<Principal>) -> Result<Option<Id>> {
    let Some(principal) = found else {
        return Ok(None);
    };
    let reach = call.require::<dyn PeerReach>()?;
    Ok(reach
        .reaches(link, &principal, call.db())
        .await?
        .then_some(principal.id))
}

async fn login_url<P>(call: &Call<P>, key: &str) -> Result<String> {
    let url = url_of(key);
    if !through_peer(call.principal()) {
        return Ok(url);
    }
    let shell: String = call.setting(SETTING_SHELL_URL).await?;
    Ok(match shell_base(&shell) {
        Some(base) => format!("{base}{url}"),
        None => url,
    })
}

pub fn issue() -> FunctionDef {
    function::<Issue, Issued>("auth.key.issue")
        .kind(Kind::Form)
        .access(Level::Reseller, PERMISSION_ISSUE)
        .unowned()
        .ui(Form::new("auth.key.issue.title")
            .page("main", ["principal", "ttl", "redirect"])
            .field("principal")
            .required_if("externalId == null"))
        .handler(|call: Call<Issue>| async move {
            let params = call.params();
            let target = below_caller(&call, target_of(&call).await?).await?;
            if !is_local_path(&params.redirect) {
                return Err(KeelError::validation("auth.error.redirect").field("redirect"));
            }
            let now = call.require::<dyn Clock>()?.now();
            let lineage = inherited(&call).await?;
            let key = issue_row(
                call.tx()?,
                Row {
                    principal: target,
                    issued_by: call.principal().id,
                    lineage,
                    redirect: &params.redirect,
                    ttl: params.ttl,
                },
                now,
            )
            .await?;
            Ok(Issued {
                url: login_url(&call, key.expose()).await?,
                key: key.expose().to_owned(),
            })
        })
}

fn delegating_peer(principal: &Principal) -> Result<&Principal> {
    principal
        .actor
        .as_deref()
        .filter(|actor| through_peer(actor))
        .ok_or_else(|| KeelError::forbidden(ERROR_HANDOVER))
}

pub fn handover() -> FunctionDef {
    function::<Handover, Issued>(HANDOVER)
        .kind(Kind::Action)
        .mode(Mode::Write)
        .level(Level::User)
        .unowned()
        .handler(|call: Call<Handover>| async move {
            let params = call.params();
            let customer = call.principal();
            let peer = delegating_peer(customer)?;
            if customer.level >= peer.level {
                return Err(KeelError::forbidden("auth.error.not_below")
                    .param("level", customer.level.as_str())
                    .param("caller", peer.level.as_str()));
            }
            if !is_local_path(&params.redirect) {
                return Err(KeelError::validation("auth.error.redirect").field("redirect"));
            }
            let now = call.require::<dyn Clock>()?.now();
            let lineage = Lineage {
                link: lineage(&call).await?,
                ..Lineage::default()
            };
            let key = issue_row(
                call.tx()?,
                Row {
                    principal: customer.id,
                    issued_by: peer.id,
                    lineage,
                    redirect: &params.redirect,
                    ttl: params.ttl,
                },
                now,
            )
            .await?;
            Ok(Issued {
                url: login_url(&call, key.expose()).await?,
                key: key.expose().to_owned(),
            })
        })
}

fn session_holder(caller: &Principal) -> &Principal {
    caller
        .actor
        .as_deref()
        .filter(|actor| actor.via == Via::Su)
        .unwrap_or(caller)
}

fn may_replace(call: &Call<Redeem>, client: &Client, next: &Principal) -> Result<()> {
    let holder = session_holder(call.principal());
    if client.session.is_none() || holder.id == next.id || call.params().replace == Some(holder.id)
    {
        return Ok(());
    }
    Err(KeelError::conflict(ERROR_OTHER)
        .param("login", next.login.as_str())
        .param("current", holder.login.as_str())
        .param("holder", holder.id.to_string()))
}

pub fn redeem() -> FunctionDef {
    function::<Redeem, Redeemed>("auth.key.redeem")
        .kind(Kind::Form)
        .mode(Mode::Write)
        .level(Level::Guest)
        .unowned()
        .ui(Form::new("auth.key.redeem.title").page("main", ["key"]))
        .handler(|call: Call<Redeem>| async move {
            let client = http_client(&call)?;
            let now = call.require::<dyn Clock>()?.now();
            let tx = call.tx()?;
            let (row, lineage) = redeem_row(tx, &hash(call.params().key.expose()), now)
                .await?
                .ok_or_else(key_refused)?;
            let issued_by = issued_by(&row)?;
            let principals = call.require::<dyn PrincipalSource>()?;
            if issuer_level(principals.as_ref(), issued_by, tx)
                .await?
                .is_none()
            {
                return Err(key_refused());
            }
            let principal = login_principal(&call, principal_id(&row)?, key_refused).await?;
            may_replace(&call, client, &principal)?;
            let principal =
                open_session(&call, principal, client, now, lineage, None, false).await?;
            Ok(Redeemed {
                redirect: row.redirect,
                principal,
                issued_by,
            })
        })
}
