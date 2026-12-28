use keel::prelude::*;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel_hosting_users::api::{HostingUser, HostingUsers};

use crate::functions::{
    Asked, DELETE, MANAGE, NewSite, READ, SITE_ID, USER, apply_after_commit, ask, has_zone, place,
    ready, staying, zones,
};
use crate::host::{Files, Turn, lacks_root};
use crate::names::{self, ALIASES_MAX};
use crate::record::{self, Record};
use crate::target::{TARGET_MAX, Target};
use crate::{LIMIT, limit, site};

const PUBLISH: &str = "hosting.site.publish";
const RETARGET: &str = "hosting.site.retarget";
const UNPUBLISH: &str = "hosting.site.unpublish";
const ADMITTED: &str = "hosting.site.admitted";
const TARGETS_MAX: usize = 100;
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
    #[schemars(extend("x-keel" = json!({ "check": "ipv4" })))]
    ip: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv6" })))]
    ip6: Option<String>,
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

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Targets {
    #[schemars(length(max = TARGETS_MAX), inner(length(max = TARGET_MAX)))]
    targets: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Unpublished {
    state: &'static str,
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
                let addresses = record::addresses(
                    params.ip.as_deref(),
                    params.ip6.as_deref(),
                    params.dns_zone,
                )?;
                let account = call.resolve_account(Some(params.account)).await?;
                limit::serialise(tx, &account.to_string()).await?;
                let before = published(tx, account, &domain, &params.origin).await?;
                let record = record::planned(&call, account, &domain, addresses).await?;
                if let Some(row) = before.map(staying).transpose()?
                    && row.target.as_deref() == Some(target.as_str())
                    && row.aliases.0 == aliases
                    && params
                        .user
                        .is_none_or(|user| user.to_string() == row.user_id)
                {
                    return repeat(&call, &turn, account, row, record).await;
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
                        ip: None,
                        record,
                        lets_encrypt: params.lets_encrypt,
                    },
                )
                .await
            }
        })
}

async fn repeat(
    call: &Call<SitePublish>,
    turn: &Turn,
    account: Id,
    row: site::Model,
    record: Option<Record>,
) -> Result<site::Model> {
    let params = call.params();
    let zone = params.dns_zone && !row.zone_asked && zones(call)?;
    let certificate = params.lets_encrypt && !row.certificate_asked;
    let refused = row.state == site::STATE_ERROR;
    let changes = zone || certificate || refused;
    if !changes && record.is_none() {
        return Ok(row);
    }
    let id = row
        .id
        .parse()
        .map_err(|_| KeelError::internal(SITE_ID).param("site", row.id.as_str()))?;
    let missing = zone && !has_zone(call, account, &row.domain).await?;
    let asked = Asked {
        zone: missing,
        ip: None,
        record: record.as_ref(),
        certificate,
    };
    ask(call, &id, account, &row.domain, asked).await?;
    if !changes {
        return Ok(row);
    }
    let lacking = lacks_root(&row);
    let mut change = site::ActiveModel {
        id: Set(row.id),
        zone_asked: Set(row.zone_asked || zone),
        certificate_asked: Set(row.certificate_asked || certificate),
        updated_at: Set(call.require::<dyn Clock>()?.now()),
        ..Default::default()
    };
    if refused {
        change.state = Set(site::STATE_PENDING.to_owned());
        change.error = Set(row.error.filter(|_| lacking));
    }
    let row = change.update(call.tx()?).await?;
    if refused {
        apply_after_commit(call, turn, vec![row.id.clone()], Files::Prepare)?;
    }
    Ok(row)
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
                let current = staying(of_origin(tx, &params.id, &params.origin).await?)?;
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
    function::<SiteUnpublish, Unpublished>(UNPUBLISH)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .internal()
        .handler(|call: Call<SiteUnpublish>| async move {
            let params = call.params();
            let row = of_origin(call.tx()?, &params.id, &params.origin).await?;
            call.invoke(DELETE, json!({ "ids": [row.id] })).await?;
            Ok(Unpublished {
                state: site::STATE_REMOVING,
            })
        })
}

pub(crate) fn admitted() -> FunctionDef {
    function::<Targets, Targets>(ADMITTED)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .unowned()
        .internal()
        .handler(|call: Call<Targets>| async move {
            Ok(Targets {
                targets: call
                    .params()
                    .targets
                    .iter()
                    .filter(|target| Target::parse(target).is_ok())
                    .cloned()
                    .collect(),
            })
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
        .lock_exclusive()
        .one(db)
        .await?)
}

async fn of_origin<C: ConnectionTrait>(db: &C, id: &Id, origin: &str) -> Result<site::Model> {
    site::Entity::find_by_id(id.to_string())
        .filter(site::Column::Origin.eq(origin))
        .lock_exclusive()
        .one(db)
        .await?
        .filter(|row| row.target.is_some() || row.is_removing())
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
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
