use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set,
};
use keel::sdk::serde_json;
use keel_hosting_users::api::{HostingUser, HostingUsers};

use crate::functions::{
    DELETE, Deleted, MANAGE, NewSite, USER, apply_after_commit, load, place, ready,
};
use crate::host::{Files, Turn, lacks_root};
use crate::names::{self, ALIASES_MAX};
use crate::target::{TARGET_MAX, Target};
use crate::{LIMIT, limit, site};

const PUBLISH: &str = "hosting.site.publish";
const RETARGET: &str = "hosting.site.retarget";
const UNPUBLISH: &str = "hosting.site.unpublish";
const PUBLISHER: &str = "hosting.site.error.publisher";
const ORIGIN_MAX: usize = 128;
const ORIGIN_PATTERN: &str = r"^[a-z][a-z0-9_]*:[A-Za-z0-9._-]+$";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SitePublish {
    account: Id,
    #[serde(default)]
    user: Option<Id>,
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    domain: String,
    #[serde(default)]
    #[schemars(length(max = ALIASES_MAX), extend("x-keel" = json!({ "check": "domain" })))]
    aliases: Vec<String>,
    #[schemars(length(min = 1, max = TARGET_MAX))]
    target: String,
    #[schemars(length(min = 3, max = ORIGIN_MAX), pattern(ORIGIN_PATTERN))]
    origin: String,
    #[serde(default)]
    dns_zone: bool,
    #[serde(default)]
    lets_encrypt: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SiteRetarget {
    id: Id,
    #[schemars(length(min = 3, max = ORIGIN_MAX), pattern(ORIGIN_PATTERN))]
    origin: String,
    #[schemars(length(min = 1, max = TARGET_MAX))]
    target: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SiteUnpublish {
    id: Id,
    #[schemars(length(min = 3, max = ORIGIN_MAX), pattern(ORIGIN_PATTERN))]
    origin: String,
}

pub(crate) fn publish(turn: Turn) -> FunctionDef {
    function::<SitePublish, site::Model>(PUBLISH)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .internal()
        .handler(move |call: Call<SitePublish>| {
            let turn = Arc::clone(&turn);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let target = Target::parse(&params.target)?.to_string();
                let domain = names::host_name(&params.domain, "domain")?;
                let aliases = names::aliases(&domain, &params.aliases)?;
                let root = names::chosen_root(&domain, None)?;
                let account = call.resolve_account(Some(params.account)).await?;
                limit::serialise(tx, &account.to_string()).await?;
                let before = published(tx, account, &domain, &params.origin).await?;
                if let Some(row) = before
                    && row.target.as_deref() == Some(target.as_str())
                    && row.aliases.0 == aliases
                    && params
                        .user
                        .is_none_or(|user| user.to_string() == row.user_id)
                {
                    return Ok(row);
                }
                let owner = publisher(&call, account, params.user).await?;
                let kept = limit::kept(tx, &account.to_string()).await?;
                call.check_limit(LIMIT, kept).await?;
                place(
                    &call,
                    &turn,
                    NewSite {
                        account,
                        user: owner.id,
                        domain,
                        aliases,
                        root,
                        php: None,
                        target: Some(target),
                        origin: Some(params.origin.clone()),
                        dns_zone: params.dns_zone,
                        lets_encrypt: params.lets_encrypt,
                    },
                )
                .await
            }
        })
}

pub(crate) fn retarget(turn: Turn) -> FunctionDef {
    function::<SiteRetarget, site::Model>(RETARGET)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .internal()
        .handler(move |call: Call<SiteRetarget>| {
            let turn = Arc::clone(&turn);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let target = Target::parse(&params.target)?.to_string();
                let current = of_origin(tx, &params.id, &params.origin).await?;
                if current.state == site::STATE_ACTIVE
                    && current.target.as_deref() == Some(target.as_str())
                {
                    return Ok(current);
                }
                let lacking = lacks_root(&current);
                let row = site::ActiveModel {
                    id: Set(current.id),
                    target: Set(Some(target)),
                    state: Set(site::STATE_PENDING.to_owned()),
                    error: Set(current.error.filter(|_| lacking)),
                    updated_at: Set(call.require::<dyn Clock>()?.now()),
                    ..Default::default()
                }
                .update(tx)
                .await?;
                apply_after_commit(&call, &turn, vec![row.id.clone()], Files::Keep)?;
                Ok(row)
            }
        })
}

pub(crate) fn unpublish() -> FunctionDef {
    function::<SiteUnpublish, Deleted>(UNPUBLISH)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .internal()
        .handler(|call: Call<SiteUnpublish>| async move {
            let params = call.params();
            let row = of_origin(call.tx()?, &params.id, &params.origin).await?;
            let deleted = call.invoke(DELETE, json!({ "ids": [row.id] })).await?;
            Ok(serde_json::from_value(deleted)?)
        })
}

async fn published<C: ConnectionTrait>(
    db: &C,
    account: Id,
    domain: &str,
    origin: &str,
) -> Result<Option<site::Model>> {
    Ok(site::Entity::find()
        .filter(site::Column::Domain.eq(domain))
        .filter(site::Column::AccountId.eq(account.to_string()))
        .filter(site::Column::Origin.eq(origin))
        .one(db)
        .await?)
}

async fn of_origin<C: ConnectionTrait>(db: &C, id: &Id, origin: &str) -> Result<site::Model> {
    let row = load(db, id).await?;
    if row.target.is_some() && row.origin.as_deref() == Some(origin) {
        Ok(row)
    } else {
        Err(KeelError::not_found("keel.error.not_found"))
    }
}

async fn publisher<P>(call: &Call<P>, account: Id, user: Option<Id>) -> Result<HostingUser> {
    let tx = call.tx()?;
    let users = call.require::<dyn HostingUsers>()?;
    let owner = match user {
        Some(user) => users
            .get(tx, &user)
            .await?
            .filter(|found| found.account == account)
            .ok_or_else(|| KeelError::not_found(USER).field("user"))?,
        None => users
            .sole(tx, &AccountScope::Own(account))
            .await?
            .ok_or_else(|| KeelError::conflict(PUBLISHER).field("user"))?,
    };
    ready(owner)
}
