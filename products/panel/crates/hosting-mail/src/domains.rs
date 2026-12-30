use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use keel::types::ErrorCode;
use keel_hosting_web::api::{DnsProvider, HeldZone, Placement, SiteZone};

use crate::component::Survey;
use crate::host::{Changed, Mail};
use crate::ops::KeyName;
use crate::shown::{self, DomainRow, Rows};
use crate::signing::Signing;
use crate::{MANAGE, READ, STATE_ERROR, STATE_PENDING, check, domain, mailbox, names, records};

const LIST: &str = "hosting.mail.domain.list";
pub(crate) const CREATE: &str = "hosting.mail.domain.create";
const DELETE: &str = "hosting.mail.domain.delete";
pub(crate) const OPTIONS: &str = "hosting.mail.domain.options";
const MAX_OPTIONS: u32 = 100;
const EXISTS: &str = "hosting.mail.domain.error.exists";
const FOREIGN_ZONE: &str = "hosting.mail.domain.error.foreign_zone";
const UNPROVEN: &str = "hosting.mail.domain.error.unproven";
const CLAIM: &str = "dns.zone.claim";
const NO_FUNCTION: &str = "keel.error.function_not_found";
const NOT_FOUND: &str = "keel.error.not_found";
const INTERNAL: &str = "keel.error.internal";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct DomainCreate {
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    name: String,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    account: Option<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingMailDomainCreated",
    rename_all = "camelCase"
)]
struct Created {
    #[serde(flatten)]
    domain: domain::Model,
    needs_records: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Batch {
    #[schemars(length(min = 1))]
    pub(crate) ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Deleted {
    pub(crate) deleted: u64,
}

pub(crate) fn list(signing: Arc<Signing>, survey: Arc<Survey>) -> FunctionDef {
    function::<ListQuery, Page<DomainRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<domain::Entity>()
        .ui(List::new("hosting.mail.domain.list.title")
            .search(["name"])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(check::CHECK, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(state_column())
            .column(Column::new("signing", ColumnType::Status).map([
                (shown::SIGNING, Tone::Success),
                (shown::NEW, Tone::Warning),
                (shown::NONE, Tone::Neutral),
                (shown::STOPPED, Tone::Danger),
            ]))
            .column(Column::new("error", ColumnType::Text).message())
            .column(
                Column::new("accountId", ColumnType::Text)
                    .level(Level::Reseller)
                    .filter_remote("keel.account.options"),
            )
            .action(
                Action::new("create", ActionRole::New)
                    .screen(CREATE)
                    .icon("plus"),
            )
            .action(
                Action::new("open", ActionRole::Child)
                    .screen(check::CHECK)
                    .params([("id", "$id")])
                    .icon("list-checks")
                    .default()
                    .row_only(),
            )
            .action(
                Action::new("publish", ActionRole::Group)
                    .function(records::PUBLISH)
                    .icon("upload")
                    .confirm_with(ConfirmDetails {
                        items: Some("name".to_owned()),
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["open", "publish", "delete"])
            .empty("hosting.mail.domain.empty", Some("create"))
            .invalidate_on(["hosting.mail.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Rows { signing, survey })
}

pub(crate) fn state_column() -> Column {
    Column::new("state", ColumnType::Status)
        .map([
            (STATE_PENDING, Tone::Neutral),
            (crate::STATE_ACTIVE, Tone::Success),
            (STATE_ERROR, Tone::Danger),
        ])
        .filter_options([STATE_PENDING, crate::STATE_ACTIVE, STATE_ERROR])
}

pub(crate) fn create(mail: Arc<Mail>, signing: Arc<Signing>) -> FunctionDef {
    function::<DomainCreate, Created>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<domain::Entity>()
        .ui(Form::new("hosting.mail.domain.create.title")
            .page("main", ["name"])
            .page("owner", ["account"])
            .show_if("$principal.level != 'user'"))
        .handler(move |call: Call<DomainCreate>| {
            let mail = Arc::clone(&mail);
            let signing = Arc::clone(&signing);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let account = call.resolve_account(params.account).await?;
                let name = names::domain(&params.name)?;
                refuse_taken(tx, &name).await?;
                let zone = SiteZone {
                    name: name.clone(),
                    account,
                    own_account: account == call.principal().account_id,
                };
                let invoke = |func: &str, params: Value| call.invoke(func, params);
                let dns = call.require::<dyn DnsProvider>()?;
                if call.principal().level < Level::Admin {
                    prove(&call, &name, account).await?;
                } else if dns.foreign(&invoke, &zone).await? {
                    return Err(KeelError::validation(FOREIGN_ZONE)
                        .field("name")
                        .param("name", name));
                }
                let now = call.require::<dyn Clock>()?.now();
                let row = domain::ActiveModel {
                    id: Set(Id::generate().to_string()),
                    account_id: Set(account.to_string()),
                    name: Set(name.clone()),
                    state: Set(STATE_PENDING.to_owned()),
                    error: Set(None),
                    created_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(tx)
                .await?;
                let addresses = call.require::<dyn ServerAddresses>()?;
                let public = records::public(&addresses.list(tx).await?);
                let (dmarc, mail_records): (Vec<_>, Vec<_>) = records::needed(&name, &public, &[])
                    .into_iter()
                    .partition(records::is_dmarc);
                let mut placed = dns.place(&invoke, &zone, &mail_records).await?;
                for record in &dmarc {
                    placed.extend(
                        records::place_within_limit(tx, dns.as_ref(), &invoke, &zone, record)
                            .await?,
                    );
                }
                let needs_records = placed.len() < mail_records.len() + dmarc.len()
                    || placed
                        .iter()
                        .any(|one| matches!(one, Placement::Taken | Placement::NotOurs));
                for (record, placement) in mail_records.iter().chain(&dmarc).zip(placed) {
                    if placement == Placement::Taken {
                        tracing::info!(
                            domain = %name,
                            kind = record.kind,
                            record = %record.name,
                            "the zone holds another record, it was left as it is"
                        );
                    }
                }
                let changed = Changed {
                    domains: vec![row.id.clone()],
                    ..Changed::default()
                };
                call.after_commit(move |ctx| async move { mail.apply(&ctx, changed).await });
                let id = row.id.clone();
                call.after_commit(move |ctx| async move { signing.key_for(ctx.db()?, &id).await });
                Ok(Created {
                    domain: row,
                    needs_records,
                })
            }
        })
}

pub(crate) fn delete(mail: Arc<Mail>, signing: Arc<Signing>) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<domain::Entity>()
        .handler(move |call: Call<Batch>| {
            let mail = Arc::clone(&mail);
            let signing = Arc::clone(&signing);
            async move {
                let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
                let going = domain::Column::Id.is_in(ids);
                let keys = shown::withdrawn(&call, going.clone()).await?;
                let (deleted, gone) = drop_rows(call.tx()?, going).await?;
                forget_after_commit(&call, signing, keys);
                apply_after_commit(&call, mail, gone);
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = call.account_scope().apply(domain::Entity::find());
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(Expr::col(domain::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(domain::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(domain::Column::Id.is_in(query.values.iter().cloned()));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(domain::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            Ok(Choices {
                data: rows
                    .into_iter()
                    .map(|row| Choice::new(row.id, row.name))
                    .collect(),
                more,
                total: None,
            })
        })
}

pub(crate) async fn drop_rows<C: ConnectionTrait>(
    db: &C,
    filter: impl keel::sdk::sea_orm::sea_query::IntoCondition,
) -> Result<(u64, Vec<String>)> {
    let condition = filter.into_condition();
    let domains: Vec<String> = domain::Entity::find()
        .filter(condition.clone())
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if domains.is_empty() {
        return Ok((0, Vec::new()));
    }
    let gone =
        crate::mailboxes::drop_rows(db, mailbox::Column::DomainId.is_in(domains.clone())).await?;
    let deleted = domain::Entity::delete_many()
        .filter(domain::Column::Id.is_in(domains))
        .exec(db)
        .await?
        .rows_affected;
    Ok((deleted, gone))
}

pub(crate) fn apply_after_commit<P>(call: &Call<P>, mail: Arc<Mail>, gone: Vec<String>) {
    let changed = Changed {
        gone,
        ..Changed::default()
    };
    call.after_commit(move |ctx| async move { mail.apply(&ctx, changed).await });
}

pub(crate) fn forget_after_commit<P>(call: &Call<P>, signing: Arc<Signing>, keys: Vec<KeyName>) {
    if !keys.is_empty() {
        call.after_commit(move |ctx| async move { signing.forget(ctx.db()?, &keys).await });
    }
}

pub(crate) async fn held<P>(call: &Call<P>, id: &Id) -> Result<domain::Model> {
    call.account_scope()
        .apply(domain::Entity::find())
        .filter(domain::Column::Id.eq(id.to_string()))
        .one(call.db())
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))
}

pub(crate) fn account_of(row: &domain::Model) -> Result<Id> {
    row.account_id
        .parse()
        .map_err(|_| KeelError::internal(INTERNAL))
}

pub(crate) fn site_zone<P>(call: &Call<P>, row: &domain::Model) -> Result<SiteZone> {
    let account = account_of(row)?;
    Ok(SiteZone {
        name: row.name.clone(),
        account,
        own_account: account == call.principal().account_id,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ZoneSeen {
    Here(String),
    Elsewhere,
    Hidden,
}

pub(crate) async fn zone_held<P: Send + Sync>(
    call: &Call<P>,
    row: &domain::Model,
) -> Result<ZoneSeen> {
    let zone = site_zone(call, row)?;
    let dns = call.require::<dyn DnsProvider>()?;
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    seen(dns.holding(&invoke, &zone).await, &row.name)
}

pub(crate) async fn holds_zone<P: Send + Sync>(call: &Call<P>, row: &domain::Model) -> bool {
    match zone_held(call, row).await {
        Ok(seen) => matches!(seen, ZoneSeen::Here(_)),
        Err(error) => {
            tracing::warn!(
                domain = row.name,
                error = %error,
                "it is not known whether the panel holds the zone of a mail domain, so its DKIM record counts as one to copy"
            );
            false
        }
    }
}

fn seen(answer: Result<Option<HeldZone>>, name: &str) -> Result<ZoneSeen> {
    match answer {
        Ok(held) => Ok(held
            .filter(|one| one.name == name)
            .map_or(ZoneSeen::Elsewhere, |one| ZoneSeen::Here(one.id))),
        Err(error) => match error.code() {
            ErrorCode::Forbidden => Ok(ZoneSeen::Hidden),
            ErrorCode::Conflict => Ok(ZoneSeen::Elsewhere),
            ErrorCode::NotFound if error.key() == NO_FUNCTION => Ok(ZoneSeen::Elsewhere),
            _ => Err(error),
        },
    }
}

pub(crate) async fn zone_is_here<P>(call: &Call<P>, row: &domain::Model) -> Result<bool> {
    let account = account_of(row)?;
    let requested = (account != call.principal().account_id).then_some(account);
    match call
        .invoke(CLAIM, json!({ "name": row.name, "account": requested }))
        .await
    {
        Ok(answer) => Ok(answer["foreign"].as_bool() != Some(false)
            || answer["covered"].as_bool() != Some(false)),
        Err(error) if error.code() == ErrorCode::NotFound && error.key() == NO_FUNCTION => {
            Ok(false)
        }
        Err(error) if error.code() == ErrorCode::Forbidden => Ok(true),
        Err(error) => Err(error),
    }
}

async fn prove(call: &Call<DomainCreate>, name: &str, account: Id) -> Result<()> {
    let requested = (account != call.principal().account_id).then_some(account);
    let answer = match call
        .invoke(CLAIM, json!({ "name": name, "account": requested }))
        .await
    {
        Ok(answer) => answer,
        Err(error) if error.code() == ErrorCode::NotFound && error.key() == NO_FUNCTION => {
            return Err(unproven(name));
        }
        Err(error) => return Err(error),
    };
    if answer["contested"].as_bool() != Some(false) {
        return Err(KeelError::validation(FOREIGN_ZONE)
            .field("name")
            .param("name", name));
    }
    if answer["covered"].as_bool() != Some(true) {
        return Err(unproven(name));
    }
    Ok(())
}

fn unproven(name: &str) -> KeelError {
    KeelError::validation(UNPROVEN)
        .field("name")
        .param("name", name)
}

async fn refuse_taken<C: ConnectionTrait>(db: &C, name: &str) -> Result<()> {
    let taken = domain::Entity::find()
        .filter(domain::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(_) => Err(KeelError::conflict(EXISTS)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_the_caller_may_not_see_is_not_said_to_be_elsewhere() {
        let asked = |error| seen(Err(error), "example.org").expect("an answer");
        let refused = KeelError::with_key(ErrorCode::Forbidden, "keel.error.forbidden");
        assert_eq!(asked(refused), ZoneSeen::Hidden);
        let peer = KeelError::conflict("dns.peer.error.elsewhere");
        assert_eq!(asked(peer), ZoneSeen::Elsewhere);
        let absent = KeelError::with_key(ErrorCode::NotFound, NO_FUNCTION);
        assert_eq!(asked(absent), ZoneSeen::Elsewhere);
        let other = KeelError::not_found(NOT_FOUND);
        assert!(seen(Err(other), "example.org").is_err());

        let held = |name: &str| {
            let zone = HeldZone {
                id: "zone-1".to_owned(),
                name: name.to_owned(),
            };
            seen(Ok(Some(zone)), "mail.example.org").expect("an answer")
        };
        assert_eq!(
            held("mail.example.org"),
            ZoneSeen::Here("zone-1".to_owned())
        );
        assert_eq!(held("example.org"), ZoneSeen::Elsewhere);
    }
}
