use std::net::Ipv4Addr;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::sea_query::{Condition, Expr, IntoCondition};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, NotSet, QueryFilter,
    QuerySelect, Set, Statement,
};
use keel::sdk::serde::Deserializer;
use keel::sdk::serde_json;
use keel::sdk::system::AccountSource;
use keel::types::Scope;
use keel_hosting_users::api::{HostingUser, HostingUsers, account_labels};

use crate::api::{Deferred, DnsProvider, SiteCertificates, SiteZone};
use crate::host::{Effects, Files, Gone, Turn};
use crate::names::{self, ALIASES_MAX, PHP_PATTERN, ROOT_MAX, ROOT_PATTERN};
use crate::record::{self, Record};
use crate::target::{self, TARGET_MAX};
use crate::{lifecycle, own, site};

pub(crate) const READ: &str = "hosting.site.read";
pub(crate) const MANAGE: &str = "hosting.site.manage";
pub(crate) const LIST: &str = "hosting.site.list";
const GET: &str = "hosting.site.get";
const CREATE: &str = "hosting.site.create";
const DEFAULTS: &str = "hosting.site.defaults";
const ADDRESSES: &str = "host.address.options";
const EDIT: &str = "hosting.site.edit";
pub(crate) const DELETE: &str = "hosting.site.delete";
const OPEN_ZONE: &str = "hosting.site.open_zone";
const PHP: &str = "hosting.site.php";
const EXISTS: &str = "hosting.site.error.exists";
pub(crate) const USER: &str = "hosting.site.error.user";
pub(crate) const USER_PENDING: &str = "hosting.site.error.user_pending";
pub(crate) const SITE_ID: &str = "hosting.site.error.site_id";
const FOREIGN_ZONE: &str = "hosting.site.error.foreign_zone";
const ZONE_OF_ACCOUNT: &str = "hosting.site.error.zone_of_account";
const TARGET_FIXED: &str = "hosting.site.error.target_fixed";
const TARGET_PHP: &str = "hosting.site.error.target_php";
const REMOVING: &str = "hosting.site.error.removing";
const TOKEN_READ_ONLY: &str = "keel.error.token_read_only";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const VERSIONS: [&str; 3] = ["8.2", "8.3", "8.4"];
const SERIALISE: &str = "SELECT pg_advisory_xact_lock(hashtextextended('hosting_site:names', 0))";
const TAKEN: &str = "SELECT n FROM jsonb_array_elements_text($2::jsonb) AS n WHERE EXISTS (SELECT 1 FROM hosting_site s WHERE s.id <> $1 AND (s.domain = n OR s.aliases @> to_jsonb(n))) LIMIT 1";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SiteCreate {
    #[schemars(extend("x-keel" = json!({ "options": "hosting.user.options" })))]
    user: Id,
    #[schemars(length(min = 3, max = 253), extend("x-keel" = json!({ "check": "domain" })))]
    domain: String,
    #[serde(default)]
    #[schemars(length(max = ALIASES_MAX), extend("x-keel" = json!({ "check": "domain" }), "x-ui" = json!({ "control": "tags" })))]
    aliases: Vec<String>,
    #[serde(default)]
    #[schemars(length(min = 1, max = ROOT_MAX), pattern(ROOT_PATTERN), extend("x-ui" = json!({ "help": "hosting.site.hint.root" })))]
    root: Option<String>,
    #[serde(default)]
    #[schemars(pattern(PHP_PATTERN), extend("x-keel" = json!({ "options": PHP }), "x-ui" = json!({ "help": "hosting.site.hint.php" })))]
    php: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "component": "dns" })))]
    dns_zone: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv4", "options": ADDRESSES, "component": "dns" }), "x-ui" = json!({ "control": "select", "help": "hosting.site.hint.ip" })))]
    ip: Option<String>,
    #[serde(default)]
    lets_encrypt: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingSiteDefaults")]
struct Defaults {
    ip: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct SiteEdit {
    id: Id,
    #[serde(default)]
    #[schemars(length(max = TARGET_MAX))]
    target: Option<String>,
    #[serde(default)]
    #[schemars(with = "Vec<String>", length(max = ALIASES_MAX), extend("x-keel" = json!({ "check": "domain" }), "x-ui" = json!({ "control": "tags" })))]
    aliases: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(length(min = 1, max = ROOT_MAX), pattern(ROOT_PATTERN), extend("x-ui" = json!({ "help": "hosting.site.hint.root" })))]
    root: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<String>", pattern(PHP_PATTERN), extend("x-keel" = json!({ "options": PHP }), "x-ui" = json!({ "help": "hosting.site.hint.php" })))]
    php: Option<Option<String>>,
}

fn present<'de, D>(deserializer: D) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Batch {
    #[schemars(length(min = 1))]
    ids: Vec<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Deleted {
    deleted: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Opened {
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    url: String,
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<site::Model>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<site::Entity>()
        .ui(List::new("hosting.site.list.title")
            .search(["domain"])
            .column(
                Column::new("domain", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (site::STATE_PENDING, Tone::Neutral),
                        (site::STATE_ACTIVE, Tone::Success),
                        (site::STATE_ERROR, Tone::Danger),
                        (site::STATE_REMOVING, Tone::Neutral),
                    ])
                    .filter_options([
                        site::STATE_PENDING,
                        site::STATE_ACTIVE,
                        site::STATE_ERROR,
                        site::STATE_REMOVING,
                    ]),
            )
            .column(Column::new("suspended", ColumnType::Boolean))
            .column(Column::new("php", ColumnType::Text))
            .column(Column::new("root", ColumnType::Text))
            .column(Column::new("target", ColumnType::Text))
            .column(Column::new("error", ColumnType::Text).message())
            .column(Column::new("zoneError", ColumnType::Text).message())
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
            .action(Action::new("edit", ActionRole::Edit).screen(EDIT).default())
            .action(
                Action::new("open_zone", ActionRole::External)
                    .function(OPEN_ZONE)
                    .params([("id", "$id")]),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("domain".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "open_zone", "delete"])
            .empty("hosting.site.empty", Some("create"))
            .invalidate_on(["hosting.site.*"]))
        .default_sort("domain", SortDir::Asc)
        .source(entity_source::<site::Entity>())
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, site::Model>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<site::Entity>()
        .handler(|call: Call<Pick>| async move { load(call.db(), &call.params().id).await })
}

pub(crate) fn open_zone() -> FunctionDef {
    function::<Pick, Opened>(OPEN_ZONE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .access(Level::User, READ)
        .owned::<site::Entity>()
        .handler(|call: Call<Pick>| async move {
            full_scope(&call.principal().scope)?;
            let db = call.db();
            let site = load(db, &call.params().id).await?;
            let account: Id = site
                .account_id
                .parse()
                .map_err(|_| KeelError::internal(SITE_ID).param("site", site.id.as_str()))?;
            let zone = SiteZone {
                name: site.domain,
                account,
                own_account: account == call.principal().account_id,
            };
            let url = call.require::<dyn DnsProvider>()?.open(db, &zone).await?;
            Ok(Opened { url })
        })
}

fn full_scope(scope: &Scope) -> Result<()> {
    let refusal = match scope {
        Scope::Full => return Ok(()),
        Scope::ReadOnly => TOKEN_READ_ONLY,
        Scope::Functions(_) | Scope::Peer(_) | Scope::Assistant(_) => TOKEN_SCOPE,
    };
    Err(KeelError::forbidden(refusal).param("function", OPEN_ZONE))
}

pub(crate) fn create(turn: Turn) -> FunctionDef {
    function::<SiteCreate, site::Model>(CREATE)
        .kind(Kind::Wizard)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .ui(Form::new("hosting.site.create.title")
            .read(DEFAULTS)
            .page("site", ["user", "domain", "aliases", "root"])
            .page("php", ["php"])
            .page("dns", ["dnsZone", "ip"])
            .page("tls", ["letsEncrypt"])
            .field("ip")
            .show_if("dnsZone"))
        .handler(move |call: Call<SiteCreate>| {
            let turn = Arc::clone(&turn);
            async move {
                let params = call.params();
                let owner = owner_of(&call, &params.user).await?;
                let account = call.resolve_account(Some(owner.account)).await?;
                let domain = names::host_name(&params.domain, "domain")?;
                let aliases = names::aliases(&domain, &params.aliases)?;
                let root = names::chosen_root(params.root.as_deref().unwrap_or(&domain), None)?;
                let php = names::php(params.php.as_deref())?;
                let ip = params
                    .ip
                    .as_deref()
                    .filter(|_| params.dns_zone)
                    .map(record::ipv4)
                    .transpose()?;
                place(
                    &call,
                    &turn,
                    NewSite {
                        account,
                        user: owner.id,
                        domain,
                        aliases,
                        root,
                        php,
                        target: None,
                        origin: None,
                        dns_zone: params.dns_zone,
                        ip,
                        record: None,
                        lets_encrypt: params.lets_encrypt,
                    },
                )
                .await
            }
        })
}

pub(crate) fn defaults() -> FunctionDef {
    function::<Nothing, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .access(Level::User, MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let main = call
                .require::<dyn ServerAddresses>()?
                .main_v4(call.db())
                .await?;
            Ok(Defaults {
                ip: main.map(|main| main.to_string()),
            })
        })
}

pub(crate) struct NewSite {
    pub(crate) account: Id,
    pub(crate) user: Id,
    pub(crate) domain: String,
    pub(crate) aliases: Vec<String>,
    pub(crate) root: String,
    pub(crate) php: Option<String>,
    pub(crate) target: Option<String>,
    pub(crate) origin: Option<String>,
    pub(crate) dns_zone: bool,
    pub(crate) ip: Option<Ipv4Addr>,
    pub(crate) record: Option<Record>,
    pub(crate) lets_encrypt: bool,
}

pub(crate) async fn place<P: Send + Sync>(
    call: &Call<P>,
    turn: &Turn,
    new: NewSite,
) -> Result<site::Model> {
    let tx = call.tx()?;
    let account = new.account;
    admit(call, account, None, &new.domain, &new.aliases).await?;
    let accounts = call.require::<dyn AccountSource>()?;
    let suspended = lifecycle::off(tx, accounts.as_ref(), tx, account).await?;
    let now = call.require::<dyn Clock>()?.now();
    let id = Id::generate();
    let zone = new.dns_zone && zones(call)?;
    let row = site::ActiveModel {
        id: Set(id.to_string()),
        account_id: Set(account.to_string()),
        user_id: Set(new.user.to_string()),
        domain: Set(new.domain.clone()),
        aliases: Set(site::Aliases(new.aliases)),
        root: Set(new.root),
        php: Set(new.php),
        php_applied: Set(None),
        target: Set(new.target),
        origin: Set(new.origin),
        zone_asked: Set(zone),
        certificate_asked: Set(new.lets_encrypt),
        suspended: Set(suspended),
        server_config: Set(String::new()),
        pool_config: Set(String::new()),
        state: Set(site::STATE_PENDING.to_owned()),
        error: Set(None),
        zone_error: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(tx)
    .await?;
    let asked = Asked {
        zone,
        ip: new.ip,
        record: new.record.as_ref(),
        certificate: new.lets_encrypt,
    };
    ask(call, &id, account, &new.domain, asked).await?;
    apply_after_commit(call, turn, vec![row.id.clone()], Files::Prepare)?;
    Ok(row)
}

pub(crate) fn zones<P>(call: &Call<P>) -> Result<bool> {
    Ok(call.require::<dyn Components>()?.shown("dns"))
}

pub(crate) async fn has_zone<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    domain: &str,
) -> Result<bool> {
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    call.require::<dyn DnsProvider>()?
        .add_records(&invoke, &zone_of(call, account, domain), &[])
        .await
}

pub(crate) fn zone_of<P>(call: &Call<P>, account: Id, domain: &str) -> SiteZone {
    SiteZone {
        name: domain.to_owned(),
        account,
        own_account: account == call.principal().account_id,
    }
}

pub(crate) struct Asked<'a> {
    pub(crate) zone: bool,
    pub(crate) ip: Option<Ipv4Addr>,
    pub(crate) record: Option<&'a Record>,
    pub(crate) certificate: bool,
}

pub(crate) async fn ask<P: Send + Sync>(
    call: &Call<P>,
    id: &Id,
    account: Id,
    domain: &str,
    asked: Asked<'_>,
) -> Result<()> {
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    if asked.zone {
        let dns = call.require::<dyn DnsProvider>()?;
        let after = |hook: Deferred| call.after_commit(hook);
        let ip = match asked.ip {
            Some(ip) => Some(ip),
            None => {
                call.require::<dyn ServerAddresses>()?
                    .main_v4(call.tx()?)
                    .await?
            }
        };
        dns.add_zone(&invoke, &after, id, &zone_of(call, account, domain), ip)
            .await?;
    }
    if let Some(record) = asked.record {
        record::add(call, account, domain, record).await?;
    }
    if asked.certificate {
        call.require::<dyn SiteCertificates>()?
            .request(&invoke, id)
            .await?;
    }
    Ok(())
}

pub(crate) fn edit(turn: Turn) -> FunctionDef {
    function::<SiteEdit, site::Model>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<site::Entity>()
        .ui(Form::new("hosting.site.edit.title")
            .read(GET)
            .page("main", ["target", "aliases", "root", "php"])
            .field("target")
            .readonly_if("$mode == 'edit'")
            .show_if("!empty(target)")
            .field("root")
            .required_if("empty(target)")
            .show_if("empty(target)")
            .field("php")
            .show_if("empty(target)"))
        .handler(move |call: Call<SiteEdit>| {
            let turn = Arc::clone(&turn);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                let current = claim(tx, &params.id).await?;
                refuse_target(&current, params)?;
                let aliases = params
                    .aliases
                    .as_deref()
                    .map(|aliases| names::aliases(&current.domain, aliases))
                    .transpose()?;
                let root = names::chosen_root(
                    params.root.as_deref().unwrap_or(&current.root),
                    Some(&current.root),
                )?;
                let php = params
                    .php
                    .as_ref()
                    .map(|php| names::php(php.as_deref()))
                    .transpose()?;
                if let Some(aliases) = &aliases {
                    let account: Id = current.account_id.parse().map_err(|_| {
                        KeelError::internal(SITE_ID).param("site", current.id.as_str())
                    })?;
                    admit(&call, account, Some(&current), &current.domain, aliases).await?;
                }
                let now = call.require::<dyn Clock>()?.now();
                let row = site::ActiveModel {
                    id: Set(current.id.clone()),
                    aliases: aliases.map_or(NotSet, |aliases| Set(site::Aliases(aliases))),
                    root: Set(root),
                    php: php.map_or(NotSet, Set),
                    state: Set(site::STATE_PENDING.to_owned()),
                    error: Set(None),
                    updated_at: Set(now),
                    ..Default::default()
                }
                .update(tx)
                .await?;
                let files = files_of(&current, &row.root);
                apply_after_commit(&call, &turn, vec![row.id.clone()], files)?;
                Ok(row)
            }
        })
}

fn refuse_target(current: &site::Model, params: &SiteEdit) -> Result<()> {
    if params.target.is_some() && params.target != current.target {
        return Err(KeelError::validation(TARGET_FIXED).field(target::FIELD));
    }
    if current.target.is_some() && params.php.as_ref().is_some_and(Option::is_some) {
        return Err(KeelError::validation(TARGET_PHP).field("php"));
    }
    Ok(())
}

fn files_of(before: &site::Model, root: &str) -> Files {
    if before.state != site::STATE_ACTIVE || before.root != root {
        Files::Prepare
    } else {
        Files::Keep
    }
}

async fn admit<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    current: Option<&site::Model>,
    domain: &str,
    aliases: &[String],
) -> Result<()> {
    let tx = call.tx()?;
    lock_names(tx).await?;
    refuse_taken(tx, current.map(|row| row.id.as_str()), domain, aliases).await?;
    let asked: Vec<(&'static str, &str)> = current
        .is_none()
        .then_some(("domain", domain))
        .into_iter()
        .chain(aliases.iter().map(|alias| ("aliases", alias.as_str())))
        .collect();
    let mut added = asked.clone();
    if let Some(row) = current {
        added.retain(|(_, name)| !row.aliases.0.iter().any(|alias| alias == name));
    }
    own::refuse(call, account, &added).await?;
    refuse_foreign(call, account, &asked).await
}

async fn refuse_foreign<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    asked: &[(&'static str, &str)],
) -> Result<()> {
    let dns = call.require::<dyn DnsProvider>()?;
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let own_account = account == call.principal().account_id;
    for (field, name) in asked.iter().copied() {
        let zone = SiteZone {
            name: name.to_owned(),
            account,
            own_account,
        };
        if dns.foreign(&invoke, &zone).await? {
            let refusal = named_holder(call, &zone, field).await?;
            return Err(refusal.unwrap_or_else(|| {
                KeelError::validation(FOREIGN_ZONE)
                    .field(field)
                    .param("name", name)
            }));
        }
    }
    Ok(())
}

pub(crate) async fn named_holder<P: Send + Sync>(
    call: &Call<P>,
    site: &SiteZone,
    field: &str,
) -> Result<Option<KeelError>> {
    if !zones(call)? {
        return Ok(None);
    }
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    let Some(holder) = call
        .require::<dyn DnsProvider>()?
        .holder(&invoke, &call.principal().scope, site)
        .await?
    else {
        return Ok(None);
    };
    let labels = account_labels(call, [holder.account.as_str()]).await?;
    Ok(labels.get(&holder.account).map(|label| {
        KeelError::validation(ZONE_OF_ACCOUNT)
            .field(field)
            .param("name", site.name.as_str())
            .param("zone", holder.zone.as_str())
            .param("account", label.as_str())
    }))
}

pub(crate) fn delete(turn: Turn) -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<site::Entity>()
        .handler(move |call: Call<Batch>| {
            let turn = Arc::clone(&turn);
            async move {
                let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
                let tx = call.tx()?;
                let now = call.require::<dyn Clock>()?.now();
                let leaving = leave(tx, now, site::Column::Id.is_in(ids.clone())).await?;
                let gone = drop_rows(tx, site::Column::Id.is_in(ids)).await?;
                let deleted = u64::try_from(gone.len() + leaving.len()).unwrap_or(u64::MAX);
                remove_after_commit(&call, &turn, gone)?;
                if !leaving.is_empty() {
                    apply_after_commit(&call, &turn, leaving, Files::Keep)?;
                }
                Ok(Deleted { deleted })
            }
        })
}

pub(crate) fn php() -> FunctionDef {
    function::<OptionsQuery, Choices>(PHP)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let search = call.params().search.to_ascii_lowercase();
            Ok(Choices {
                data: VERSIONS
                    .iter()
                    .filter(|version| version.contains(search.as_str()))
                    .map(|version| Choice::new(*version, format!("PHP {version}")))
                    .collect(),
                more: false,
                total: None,
            })
        })
}

pub(crate) async fn leave<C: ConnectionTrait>(
    db: &C,
    now: DateTime<Utc>,
    filter: impl IntoCondition,
) -> Result<Vec<String>> {
    let rows = site::Entity::update_many()
        .col_expr(site::Column::State, Expr::value(site::STATE_REMOVING))
        .col_expr(site::Column::Error, Expr::value(None::<String>))
        .col_expr(site::Column::UpdatedAt, Expr::value(now))
        .filter(filter.into_condition())
        .filter(site::Column::Target.is_not_null())
        .exec_with_returning(db)
        .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

pub(crate) async fn drop_rows<C: ConnectionTrait>(
    db: &C,
    filter: impl IntoCondition,
) -> Result<Vec<Gone>> {
    let condition = Condition::all()
        .add(filter.into_condition())
        .add(site::Column::Target.is_null());
    let rows = site::Entity::find()
        .filter(condition.clone())
        .all(db)
        .await?;
    site::Entity::delete_many()
        .filter(condition)
        .exec(db)
        .await?;
    Ok(rows.into_iter().map(Gone::from).collect())
}

pub(crate) fn remove_after_commit<P>(call: &Call<P>, turn: &Turn, gone: Vec<Gone>) -> Result<()> {
    if gone.is_empty() {
        return Ok(());
    }
    let effects = Effects::of(call, turn)?;
    call.after_commit(move |ctx| async move { effects.remove(&ctx, &gone).await });
    Ok(())
}

pub(crate) fn apply_after_commit<P>(
    call: &Call<P>,
    turn: &Turn,
    ids: Vec<String>,
    files: Files,
) -> Result<()> {
    let effects = Effects::of(call, turn)?;
    call.after_commit(move |ctx| async move { effects.apply(&ctx, &ids, files).await });
    Ok(())
}

async fn owner_of<P>(call: &Call<P>, user: &Id) -> Result<HostingUser> {
    let tx = call.tx()?;
    let missing = || KeelError::not_found(USER).field("user");
    let owner = call
        .require::<dyn HostingUsers>()?
        .get(tx, user)
        .await?
        .ok_or_else(missing)?;
    if !call.account_scope().includes(tx, owner.account).await? {
        return Err(missing());
    }
    ready(owner)
}

pub(crate) fn ready(owner: HostingUser) -> Result<HostingUser> {
    if owner.home.is_none() || !owner.confirmed {
        return Err(KeelError::conflict(USER_PENDING)
            .field("user")
            .param("user", owner.name.as_str()));
    }
    Ok(owner)
}

pub(crate) async fn lock_names<C: ConnectionTrait>(tx: &C) -> Result<()> {
    tx.execute(Statement::from_string(DbBackend::Postgres, SERIALISE))
        .await?;
    Ok(())
}

async fn refuse_taken<C: ConnectionTrait>(
    db: &C,
    except: Option<&str>,
    domain: &str,
    aliases: &[String],
) -> Result<()> {
    let mut names = vec![domain.to_owned()];
    names.extend(aliases.iter().cloned());
    let Some(name) = held(db, except, &names).await? else {
        return Ok(());
    };
    let field = if name == domain { "domain" } else { "aliases" };
    Err(KeelError::conflict(EXISTS).field(field).param("name", name))
}

pub(crate) async fn held<C: ConnectionTrait>(
    db: &C,
    except: Option<&str>,
    names: &[String],
) -> Result<Option<String>> {
    let taken = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            TAKEN,
            [
                except.unwrap_or_default().into(),
                serde_json::to_string(names)?.into(),
            ],
        ))
        .await?;
    taken
        .map(|row| row.try_get("", "n"))
        .transpose()
        .map_err(KeelError::from)
}

pub(crate) async fn claim<C: ConnectionTrait>(db: &C, id: &Id) -> Result<site::Model> {
    let row = site::Entity::find_by_id(id.to_string())
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    staying(row)
}

pub(crate) fn staying(row: site::Model) -> Result<site::Model> {
    if row.is_removing() {
        Err(KeelError::conflict(REMOVING).param("name", row.domain))
    } else {
        Ok(row)
    }
}

pub(crate) async fn load<C: ConnectionTrait>(db: &C, id: &Id) -> Result<site::Model> {
    site::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}
