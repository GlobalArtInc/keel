use std::collections::{BTreeMap, BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::escape_like;
use keel::sdk::sea_orm::sea_query::extension::postgres::PgExpr;
use keel::sdk::sea_orm::sea_query::{Expr, OnConflict};
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Set,
};
use keel::sdk::serde_json;
use keel::sdk::system::Texts;
use keel_dbclient::api::Rights;
use keel_host::api::Origin;
use keel_hosting_users::api::HostingUser;

use crate::choices::{self, RECOMPUTE, SCOPE_SERVER};
use crate::database::DROPPING;
use crate::databases::{
    Batch, Deleted, MANAGE, NOT_ADMIN, OPTIONS, READ, SERVERS, USERS, taken_or,
};
use crate::grant::{ALL, completed};
use crate::host::{CHANGE_OWNED, Change, Effects, Errand, Named, PASSWORD_AGAIN};
use crate::names::{LOGIN_MAX, NAME, NAME_MAX, OWNER, check_password, owner_on};
use crate::place::Place;
use crate::release::USER_RELEASE;
use crate::road::{Engine, Ways, gone};
use crate::server::{self, LOCAL, VIA_NETWORK};
use crate::servers::DEFAULTS;
use crate::{PRODUCT, database, grant, kept, limit, login, servers};

pub(crate) const LIST: &str = "hosting.database.user.list";
const GET: &str = "hosting.database.user.get";
pub(crate) const CREATE: &str = "hosting.database.user.create";
const EDIT: &str = "hosting.database.user.edit";
pub(crate) const DELETE: &str = "hosting.database.user.delete";
const APPLY: &str = "hosting.database.user.apply";
const REPAIR: &str = "hosting.database.user.repair";
pub(crate) const LOGIN_OPTIONS: &str = "hosting.database.user.options";
const EXISTS: &str = "hosting.database.error.user_exists";
const FOREIGN: &str = "hosting.database.error.foreign";
const UNREADY: &str = "hosting.database.error.unready";
const UNREADY_RIGHTS: &str = "hosting.database.error.unready_rights";
const MAKING: &str = "hosting.database.error.user_pending";
const REPAIR_FIRST: &str = "hosting.database.error.repair_first";
const ADOPTED: &str = "hosting.database.error.user_adopted";
const NOT_FAILED: &str = "hosting.database.error.not_failed";
const OWNS: &str = "hosting.database.error.owns";
const ACCOUNT: &str = "hosting.database.error.account";
pub(crate) const CHOOSE_LOGIN: &str = "hosting.database.error.choose_user";
const NEEDED: &str = "hosting.database.error.needed";
const RIGHTS_LEFT: &str = "hosting.database.error.rights_left";
const OWNER_RIGHTS: &str = "hosting.database.error.owner_rights";
const HOSTS_ALONE: &str = "hosting.database.error.hosts_alone";
pub(crate) const PASSWORD_MIN: u32 = 8;
pub(crate) const PASSWORD_MAX: u32 = 128;
const MAX_OPTIONS: u32 = 100;
const IDENTITY: &str = "hosting.database.user.identity";
const REACH: &str = "hosting.database.user.reach";
const KEEPS_PASSWORD: &str = "hosting.database.user.repair.password.kept";
const SCOPE_DATABASE: &str = "database";
const HEADING: &str = "hosting.database.user.list.heading";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    id: Id,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct RightRow {
    #[schemars(extend("x-ui" = json!({ "key": true })))]
    database: Id,
    #[serde(default)]
    read: bool,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "implies": ["read"] })))]
    write: bool,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "implies": ["write"] })))]
    change: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct DatabaseUserCreate {
    #[schemars(length(min = 1, max = NAME_MAX), pattern(NAME), extend("x-ui" = json!({ "help": "hosting.database.user.hint.name" })))]
    name: String,
    #[serde(default)]
    #[schemars(pattern(OWNER), extend("x-keel" = json!({ "options": USERS }), "x-ui" = json!({ "help": "hosting.database.user.hint.owner" })))]
    owner: Option<String>,
    #[serde(default = "local")]
    #[schemars(extend("x-keel" = json!({ "options": SERVERS }), "x-ui" = json!({ "helpFrom": "serverHint" })))]
    server: String,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "placeholder": "hosting.database.placeholder.password", "help": "hosting.database.hint.password" }), "minLength" = PASSWORD_MIN, "maxLength" = PASSWORD_MAX))]
    password: Secret,
    #[serde(default)]
    #[schemars(length(max = 32), extend("x-ui" = json!({ "control": "tags", "help": "hosting.database.user.hint.hosts" })))]
    hosts: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "options": OPTIONS }), "x-ui" = json!({ "control": "transfer" })))]
    databases: Vec<Id>,
    #[serde(default)]
    #[schemars(length(max = 200), extend("x-keel" = json!({ "options": OPTIONS }), "x-ui" = json!({ "control": "matrix", "help": "hosting.database.user.hint.rights" })))]
    rights: Vec<RightRow>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct DatabaseUserEdit {
    id: Id,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "placeholder": "hosting.database.user.placeholder.keep", "help": "hosting.database.user.hint.newPassword" }), "minLength" = PASSWORD_MIN, "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
    #[serde(default)]
    #[schemars(length(max = 32), extend("x-ui" = json!({ "control": "tags", "help": "hosting.database.user.hint.hosts" })))]
    hosts: Option<Vec<String>>,
    #[serde(default)]
    #[schemars(with = "Vec<Id>", extend("x-keel" = json!({ "options": OPTIONS }), "x-ui" = json!({ "control": "transfer" })))]
    databases: Option<Vec<Id>>,
    #[serde(default)]
    #[schemars(with = "Vec<RightRow>", extend("x-keel" = json!({ "options": OPTIONS }), "x-ui" = json!({ "control": "matrix", "help": "hosting.database.user.hint.rights" })))]
    rights: Option<Vec<RightRow>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Repair {
    id: Id,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "helpFrom": "passwordHint" }), "minLength" = PASSWORD_MIN, "maxLength" = PASSWORD_MAX))]
    password: Option<Secret>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct GrantView {
    database: Id,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct DatabaseUserView {
    #[serde(flatten)]
    login: login::Model,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    databases: Vec<Id>,
    rights: Vec<RightRow>,
    grants: Vec<GrantView>,
    identity: String,
    reach: String,
    keeps_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    password_hint: Option<String>,
}

#[derive(Default)]
struct Granted {
    names: Vec<String>,
    left: Vec<String>,
}

impl Granted {
    fn unconfirmed(&self) -> Option<String> {
        (!self.left.is_empty()).then(|| format!("{RIGHTS_LEFT}: {}", self.left.join(", ")))
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct LoginRow {
    #[serde(flatten)]
    row: login::Model,
    owner: Option<String>,
    databases: Vec<String>,
    count: u64,
    addresses: Option<String>,
    can_forget: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

fn local() -> String {
    LOCAL.to_owned()
}

pub(crate) struct Asked {
    database: String,
    rights: Rights,
}

impl Asked {
    pub(crate) fn of(database: &str, rights: Rights) -> Self {
        Self {
            database: database.to_owned(),
            rights: completed(rights),
        }
    }
}

fn asked(rights: &[RightRow], databases: &[Id]) -> Vec<Asked> {
    let mut wanted: BTreeMap<String, Rights> = BTreeMap::new();
    for row in rights {
        wanted.insert(
            row.database.to_string(),
            completed(Rights {
                read: row.read,
                write: row.write,
                change: row.change,
            }),
        );
    }
    for id in databases {
        wanted.entry(id.to_string()).or_insert(ALL);
    }
    wanted
        .into_iter()
        .filter(|(_, rights)| *rights != Rights::NONE)
        .map(|(database, rights)| Asked { database, rights })
        .collect()
}

fn field_of(rights: &[RightRow]) -> &'static str {
    if rights.is_empty() {
        "databases"
    } else {
        "rights"
    }
}

fn admin<P>(call: &Call<P>) -> bool {
    call.principal().level == Level::Admin
}

struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = LoginRow;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<LoginRow>> {
        let reached = scoped_database(call).await?;
        let mut select = call.account_scope().apply(login::Entity::find());
        if let Some(base) = &reached {
            let users: Vec<String> = grant::Entity::find()
                .select_only()
                .column(grant::Column::DatabaseUserId)
                .filter(grant::Column::DatabaseId.eq(base.id.as_str()))
                .into_tuple()
                .all(call.db())
                .await?;
            select = select.filter(login::Column::Id.is_in(users));
        }
        let page = fetch_page(select, call, spec).await?;
        let admin = admin(call);
        let owners =
            choices::owner_names(call, page.data.iter().map(|row| row.user_id.as_str())).await?;
        let mut granted = granted_names(call.db(), &page.data).await?;
        let heading = match &reached {
            Some(base) => Some(servers::say(
                call.require::<dyn Texts>()?.as_ref(),
                call.principal().lang.as_str(),
                HEADING,
                json!({ "name": base.name }),
            )),
            None => page.heading,
        };
        Ok(Page {
            data: page
                .data
                .into_iter()
                .map(|mut row| {
                    let held = granted.remove(&row.id).unwrap_or_default();
                    row.error = row.error.or_else(|| held.unconfirmed());
                    LoginRow {
                        owner: owners.get(&row.user_id).cloned(),
                        count: held.names.len() as u64,
                        databases: held.names,
                        addresses: (!row.hosts.is_empty()).then(|| row.hosts.join(", ")),
                        can_forget: admin && login::forgettable(&row),
                        detail: row
                            .detail
                            .clone()
                            .filter(|told| admin && told != kept::ABSENT),
                        row,
                    }
                })
                .collect(),
            total: page.total,
            totals: page.totals,
            heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

async fn granted_names(db: &Db, logins: &[login::Model]) -> Result<HashMap<String, Granted>> {
    if logins.is_empty() {
        return Ok(HashMap::new());
    }
    let grants = grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.is_in(logins.iter().map(|login| login.id.clone())))
        .all(db)
        .await?;
    let databases: HashMap<String, String> = database::Entity::find()
        .filter(database::Column::Id.is_in(grants.iter().map(|grant| grant.database_id.clone())))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
    let mut names: HashMap<String, Granted> = HashMap::new();
    for grant in grants {
        let Some(name) = databases.get(&grant.database_id) else {
            continue;
        };
        let held = names.entry(grant.database_user_id).or_default();
        held.names.push(name.clone());
        if grant.state == grant::STATE_ERROR {
            held.left.push(name.clone());
        }
    }
    for held in names.values_mut() {
        held.names.sort();
        held.left.sort();
    }
    Ok(names)
}

async fn scoped_database(call: &Call<ListQuery>) -> Result<Option<database::Model>> {
    let Some(given) = call.params().scope.get(SCOPE_DATABASE) else {
        return Ok(None);
    };
    let found = match given.as_str() {
        Some(id) => {
            call.account_scope()
                .apply(database::Entity::find())
                .filter(database::Column::Id.eq(id))
                .one(call.db())
                .await?
        }
        None => None,
    };
    found
        .map(Some)
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<LoginRow>>(LIST)
        .kind(Kind::List)
        .access(Level::User, READ)
        .owned::<login::Entity>()
        .ui(List::new("hosting.database.user.list.title")
            .search(["name"])
            .scope([SCOPE_DATABASE])
            .column(
                Column::new("name", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("owner", ColumnType::Text))
            .column(Column::new("serverId", ColumnType::Text).filter_remote(SERVERS))
            .column(Column::new("databases", ColumnType::Tags))
            .column(Column::new("count", ColumnType::Number))
            .column(Column::new("addresses", ColumnType::Text))
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        (login::STATE_PENDING, Tone::Neutral),
                        (login::STATE_ACTIVE, Tone::Success),
                        (login::STATE_SUSPENDED, Tone::Warning),
                        (login::STATE_ERROR, Tone::Danger),
                    ])
                    .filter_options([
                        login::STATE_PENDING,
                        login::STATE_ACTIVE,
                        login::STATE_SUSPENDED,
                        login::STATE_ERROR,
                    ]),
            )
            .column(Column::new("error", ColumnType::Text).message())
            .column(
                Column::new("detail", ColumnType::Text)
                    .message()
                    .level(Level::Admin),
            )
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
                Action::new("apply", ActionRole::Button)
                    .function(APPLY)
                    .params([("id", "$id")])
                    .icon("refresh-cw")
                    .hidden_if("state == 'pending' || state == 'error'"),
            )
            .action(
                Action::new("repair", ActionRole::Button)
                    .screen(REPAIR)
                    .params([("id", "$id")])
                    .icon("wrench")
                    .hidden_if("state != 'error'"),
            )
            .action(
                Action::new("release", ActionRole::Group)
                    .function(USER_RELEASE)
                    .icon("unlink")
                    .hidden_if(&format!(
                        "origin != '{}' || {NOT_ADMIN}",
                        login::ORIGIN_ADOPTED
                    ))
                    .confirm_with(ConfirmDetails {
                        destructive: false,
                        items: Some("name".to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    }),
            )
            .action(
                Action::new("delete", ActionRole::Delete)
                    .function(DELETE)
                    .hidden_if(&format!("origin == '{}'", login::ORIGIN_ADOPTED))
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some("name".to_owned()),
                        input: Some(ConfirmInput::Count),
                        ..ConfirmDetails::default()
                    }),
            )
            .row_actions(["edit", "apply", "repair", "release", "delete"])
            .empty("hosting.database.user.empty", Some("create"))
            .invalidate_on(["hosting.database.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Listing)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, DatabaseUserView>(GET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<login::Entity>()
        .handler(|call: Call<Pick>| async move {
            let db = call.db();
            let login = load(db, &call.params().id).await?;
            let admin = admin(&call);
            let mut databases = Vec::new();
            let mut rights = Vec::new();
            let mut grants = Vec::new();
            for row in grants_of(db, &login.id).await? {
                let Ok(database) = row.database_id.parse::<Id>() else {
                    continue;
                };
                let given = row.rights();
                if given != Rights::NONE {
                    databases.push(database);
                    rights.push(RightRow {
                        database,
                        read: given.read,
                        write: given.write,
                        change: given.change,
                    });
                }
                grants.push(GrantView {
                    database,
                    state: row.state,
                    error: row.error,
                    detail: row.detail.filter(|_| admin),
                });
            }
            let (identity, reach) = described(&call, &login).await?;
            let keeps_password = kept::waits(&login);
            let password_hint = if keeps_password {
                Some(servers::say(
                    call.require::<dyn Texts>()?.as_ref(),
                    call.principal().lang.as_str(),
                    KEEPS_PASSWORD,
                    json!({}),
                ))
            } else {
                None
            };
            Ok(DatabaseUserView {
                identity,
                reach,
                keeps_password,
                password_hint,
                detail: login.detail.clone().filter(|_| admin),
                login,
                databases,
                rights,
                grants,
            })
        })
}

async fn described<P>(call: &Call<P>, login: &login::Model) -> Result<(String, String)> {
    let owner = choices::owner_names(call, [login.user_id.as_str()])
        .await?
        .remove(&login.user_id)
        .unwrap_or_default();
    let server = choices::servers_of(call.db(), [login.server_id.clone()]).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let server = server
        .get(&login.server_id)
        .map(|server| servers::shown_name(texts.as_ref(), lang, server))
        .unwrap_or_default();
    let params = json!({ "name": login.name, "server": server, "owner": owner });
    Ok((
        servers::say(texts.as_ref(), lang, IDENTITY, params.clone()),
        servers::say(texts.as_ref(), lang, REACH, params),
    ))
}

pub(crate) struct Fresh {
    name: String,
    hosts: Vec<String>,
    pub(crate) password: Secret,
}

impl Fresh {
    pub(crate) async fn checked<P>(
        call: &Call<P>,
        place: &Place,
        name: Option<&str>,
        owner: Option<&str>,
        password: Option<&Secret>,
        hosts: Option<&[String]>,
    ) -> Result<(Self, HostingUser)> {
        let name = name.ok_or_else(|| KeelError::validation(NEEDED).field("login"))?;
        let password = password.ok_or_else(|| KeelError::validation(NEEDED).field("password"))?;
        check_password(password)?;
        let owner = owner_on(call, name, owner, place.login_max(LOGIN_MAX), place).await?;
        let tx = call.tx()?;
        place.refuse_login(tx, name).await?;
        refuse_taken(tx, &place.row.id, name).await?;
        Ok((
            Self {
                name: name.to_owned(),
                hosts: place.hosts(hosts)?,
                password: password.clone(),
            },
            owner,
        ))
    }

    pub(crate) async fn insert<C: ConnectionTrait>(
        &self,
        db: &C,
        place: &Place,
        account: &Id,
        owner: &Id,
        now: DateTime<Utc>,
    ) -> Result<login::Model> {
        login::ActiveModel {
            id: Set(Id::generate().to_string()),
            account_id: Set(account.to_string()),
            user_id: Set(owner.to_string()),
            server_id: Set(place.row.id.clone()),
            name: Set(self.name.clone()),
            hosts: Set(self.hosts.clone()),
            origin: Set(login::ORIGIN_CREATED.to_owned()),
            state: Set(login::STATE_PENDING.to_owned()),
            error: Set(None),
            detail: Set(None),
            on_host: Set(None),
            behind: Set(false),
            uncompared: Set(false),
            kept_method: Set(None),
            kept_secret_enc: Set(None),
            leaving: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .map_err(|error| taken_or(error, EXISTS, &self.name))
    }
}

pub(crate) fn create() -> FunctionDef {
    function::<DatabaseUserCreate, login::Model>(CREATE)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<login::Entity>()
        .ui(Form::new("hosting.database.user.create.title")
            .read(DEFAULTS)
            .submit("hosting.database.create.submit")
            .page("main", ["server", "name", "owner", "password", "hosts"])
            .page("grants", ["rights"])
            .field("server")
            .required_if("$mode == 'create'")
            .recompute(RECOMPUTE)
            .field("owner")
            .recompute(RECOMPUTE))
        .handler(|call: Call<DatabaseUserCreate>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let place = Place::held(&call, &params.server).await?;
            let (fresh, owner) = Fresh::checked(
                &call,
                &place,
                Some(&params.name),
                params.owner.as_deref(),
                Some(&params.password),
                params.hosts.as_deref(),
            )
            .await?;
            let account = call.resolve_account(Some(owner.account)).await?;
            limit::logins(&call, &account).await?;
            let wanted = asked(&params.rights, &params.databases);
            let held = own_databases(
                tx,
                &account,
                &place.row.id,
                &wanted,
                field_of(&params.rights),
            )
            .await?;
            refuse_unready(&held, &wanted, &[], field_of(&params.rights))?;
            refuse_changes(&place, &held, &wanted, None)?;
            let now = call.require::<dyn Clock>()?.now();
            let row = fresh.insert(tx, &place, &account, &owner.id, now).await?;
            ask(tx, &row.id, &wanted).await?;
            let effects = Effects::of(&call)?;
            let id = row.id.clone();
            let password = fresh.password;
            call.after_commit(move |ctx| async move {
                effects
                    .create_login(&ctx, &id, Some(&password), false)
                    .await
            });
            Ok(row)
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<DatabaseUserEdit, login::Model>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<login::Entity>()
        .ui(Form::new("hosting.database.user.edit.title")
            .read(GET)
            .page("main", ["password", "hosts"])
            .hint_from("identity")
            .page("grants", ["rights"])
            .hint_from("reach"))
        .handler(|call: Call<DatabaseUserEdit>| async move {
            let params = call.params();
            if let Some(password) = &params.password {
                check_password(password)?;
            }
            let tx = call.tx()?;
            let seen = load(tx, &params.id).await?;
            let place = Place::held(&call, &seen.server_id).await?;
            let account = account_of(&seen)?;
            let hosts = match &params.hosts {
                Some(hosts) => Some(place.hosts(Some(hosts))?),
                None => None,
            };
            let given = params.rights.is_some() || params.databases.is_some();
            let rights = params.rights.as_deref().unwrap_or_default();
            let wanted = asked(rights, params.databases.as_deref().unwrap_or_default());
            let held = if given {
                own_databases(tx, &account, &place.row.id, &wanted, field_of(rights)).await?
            } else {
                Vec::new()
            };
            let current = lock(tx, &seen.id).await?;
            if login::dropping(&current) {
                return Err(KeelError::conflict(DROPPING).param("name", current.name.as_str()));
            }
            let moved = hosts.as_ref().is_some_and(|hosts| *hosts != current.hosts);
            let rows = grants_of(tx, &current.id).await?;
            let (touched, revoked) = if given {
                refuse_unready(&held, &wanted, &rows, field_of(rights))?;
                refuse_changes(&place, &held, &wanted, Some(&current))?;
                refuse_owner_rights(tx, &current, &rows, &wanted, field_of(rights)).await?;
                diff(&rows, &wanted)
            } else {
                (Vec::new(), Vec::new())
            };
            let sheds_only = params.password.is_none()
                && !moved
                && touched.is_empty()
                && !revoked.is_empty()
                && login::sheds_rights(&current);
            let changes =
                params.password.is_some() || moved || !touched.is_empty() || !revoked.is_empty();
            if login::making(&current) {
                if changes {
                    return Err(KeelError::conflict(MAKING).param("name", current.name.as_str()));
                }
            } else if !login::usable(&current) && !sheds_only {
                return Err(KeelError::conflict(REPAIR_FIRST).param("name", current.name.as_str()));
            }
            if moved && !place.remote() {
                let reaches = if given {
                    held.iter().any(database::usable)
                } else {
                    reaches_a_database(tx, &rows).await?
                };
                if !reaches {
                    return Err(KeelError::validation(HOSTS_ALONE).field("hosts"));
                }
            }
            for asked in wanted
                .iter()
                .filter(|asked| touched.contains(&asked.database))
            {
                upsert(tx, &current.id, asked).await?;
            }
            for database in &revoked {
                upsert(tx, &current.id, &Asked::of(database, Rights::NONE)).await?;
            }
            let now = call.require::<dyn Clock>()?.now();
            let mut update = login::ActiveModel {
                id: Set(current.id.clone()),
                updated_at: Set(now),
                ..Default::default()
            };
            if let (true, Some(hosts)) = (moved, hosts) {
                update.hosts = Set(hosts);
            }
            let row = update.update(tx).await?;
            if changes {
                let change = Change {
                    password: params.password.clone(),
                    hosts: moved,
                    touched,
                    revoked,
                };
                let effects = Effects::of(&call)?;
                let id = row.id.clone();
                call.after_commit(move |ctx| async move {
                    effects.change_login(&ctx, &id, &change).await
                });
            }
            Ok(row)
        })
}

pub(crate) fn apply() -> FunctionDef {
    function::<Pick, login::Model>(APPLY)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("id")
        .owned::<login::Entity>()
        .handler(|call: Call<Pick>| async move {
            let tx = call.tx()?;
            let seen = load(tx, &call.params().id).await?;
            let account = account_of(&seen)?;
            let ids: Vec<String> = grants_of(tx, &seen.id)
                .await?
                .into_iter()
                .map(|row| row.database_id)
                .collect();
            hold_databases(tx, &account, &ids).await?;
            let current = lock(tx, &seen.id).await?;
            if login::dropping(&current) {
                return Err(KeelError::conflict(DROPPING).param("name", current.name.as_str()));
            }
            if login::making(&current) {
                return Err(KeelError::conflict(MAKING).param("name", current.name.as_str()));
            }
            if !login::usable(&current) {
                return Err(KeelError::conflict(REPAIR_FIRST).param("name", current.name.as_str()));
            }
            let rows = grants_of(tx, &current.id).await?;
            let owned = owned_by_login(tx, &current, &ids_of(&rows)).await?;
            if let Some(base) = owned.first().filter(|_| owned.len() == rows.len()) {
                return Err(owner_rights(&current, base, "id"));
            }
            grant::Entity::update_many()
                .col_expr(grant::Column::State, Expr::value(grant::STATE_PENDING))
                .filter(grant::Column::DatabaseUserId.eq(current.id.as_str()))
                .filter(grant::Column::DatabaseId.is_not_in(owned.into_iter().map(|base| base.id)))
                .exec(tx)
                .await?;
            let effects = Effects::of(&call)?;
            let id = current.id.clone();
            call.after_commit(move |ctx| async move {
                effects.settle(&ctx, &id, login::usable, true).await
            });
            Ok(current)
        })
}

pub(crate) fn repair() -> FunctionDef {
    function::<Repair, login::Model>(REPAIR)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<login::Entity>()
        .ui(Form::new("hosting.database.user.repair.title")
            .read(GET)
            .page("main", ["password"]))
        .handler(|call: Call<Repair>| async move {
            let params = call.params();
            if let Some(password) = &params.password {
                check_password(password)?;
            }
            let tx = call.tx()?;
            let seen = load(tx, &params.id).await?;
            limit::serialise(tx, &seen.account_id).await?;
            let current = lock(tx, &seen.id).await?;
            if login::dropping(&current) {
                return Err(KeelError::conflict(DROPPING).param("name", current.name.as_str()));
            }
            if current.state != login::STATE_ERROR {
                return Err(KeelError::conflict(NOT_FAILED).param("name", current.name.as_str()));
            }
            if current.leaving {
                let now = call.require::<dyn Clock>()?.now();
                let dropped =
                    drop_rows(tx, login::Column::Id.eq(current.id.as_str()), Some(now)).await?;
                drop_after_commit(&call, dropped)?;
                return lock(tx, &current.id).await;
            }
            let effects = Effects::of(&call)?;
            let id = current.id.clone();
            if current.on_host != Some(true) {
                let password = params.password.clone();
                if password.is_none() && current.kept_secret_enc.is_none() {
                    return Err(KeelError::validation(PASSWORD_AGAIN).field("password"));
                }
                call.after_commit(move |ctx| async move {
                    effects
                        .create_login(&ctx, &id, password.as_ref(), true)
                        .await
                });
                return Ok(current);
            }
            let state = if effects.in_service(tx, &current.account_id).await? {
                login::STATE_ACTIVE
            } else {
                login::STATE_SUSPENDED
            };
            let row = login::ActiveModel {
                id: Set(id.clone()),
                state: Set(state.to_owned()),
                error: Set(None),
                detail: Set(None),
                behind: Set(true),
                updated_at: Set(call.require::<dyn Clock>()?.now()),
                ..Default::default()
            }
            .update(tx)
            .await?;
            grant::Entity::update_many()
                .col_expr(grant::Column::State, Expr::value(grant::STATE_PENDING))
                .filter(grant::Column::DatabaseUserId.eq(id.as_str()))
                .filter(grant::Column::State.ne(grant::STATE_ACTIVE))
                .exec(tx)
                .await?;
            let again = Change {
                password: params.password.clone(),
                hosts: true,
                touched: Vec::new(),
                revoked: Vec::new(),
            };
            call.after_commit(move |ctx| async move {
                let changed = effects.change_login(&ctx, &id, &again).await;
                effects
                    .align(&Errand::of(&ctx)?, std::slice::from_ref(&id))
                    .await?;
                changed
            });
            Ok(row)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .access(Level::User, MANAGE)
        .key("ids")
        .owned::<login::Entity>()
        .handler(|call: Call<Batch>| async move {
            let ids: Vec<String> = call.params().ids.iter().map(ToString::to_string).collect();
            let tx = call.tx()?;
            let adopted = login::Entity::find()
                .filter(login::Column::Id.is_in(ids.iter().cloned()))
                .filter(login::Column::Origin.eq(login::ORIGIN_ADOPTED))
                .order_by_asc(login::Column::Name)
                .one(tx)
                .await?;
            if let Some(row) = adopted {
                return Err(KeelError::conflict(ADOPTED).param("name", row.name.as_str()));
            }
            let now = call.require::<dyn Clock>()?.now();
            let dropped = drop_rows(tx, login::Column::Id.is_in(ids), Some(now)).await?;
            let deleted = dropped.deleted;
            drop_after_commit(&call, dropped)?;
            Ok(Deleted { deleted })
        })
}

pub(crate) async fn refuse_owners(call: Call<Value>) -> Result<Before> {
    let ids: Vec<Id> = serde_json::from_value(call.params()["ids"].clone())?;
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let db = call.db();
    let rows: Vec<login::Model> = call
        .account_scope()
        .apply(login::Entity::find())
        .filter(login::Column::Id.is_in(ids))
        .filter(login::Column::ServerId.ne(LOCAL))
        .order_by_asc(login::Column::Name)
        .all(db)
        .await?
        .into_iter()
        .filter(|row| login::sends_drop(row) && !login::dropping(row))
        .collect();
    if rows.is_empty() {
        return Ok(Before::Proceed);
    }
    let ways = Ways::of(&call)?;
    let origin = Origin::new(PRODUCT, call.principal(), call.request_id());
    for row in rows {
        let Some(server) = server::Entity::find_by_id(row.server_id.as_str())
            .one(db)
            .await?
        else {
            continue;
        };
        if server.via != VIA_NETWORK {
            continue;
        }
        let owned = match ways
            .road_of(&server, origin.clone())?
            .owned_by(&row.name)
            .await
        {
            Err(missing) if gone(&missing) => continue,
            owned => owned?,
        };
        if !owned.is_empty() {
            let left: Vec<String> = owned
                .iter()
                .map(|item| match &item.database {
                    Some(database) => format!("{} {} ({database})", item.count, item.kind),
                    None => format!("{} {}", item.count, item.kind),
                })
                .collect();
            return Err(KeelError::conflict(OWNS)
                .param("name", row.name.as_str())
                .param("left", left.join(", ")));
        }
    }
    Ok(Before::Proceed)
}

pub(crate) fn options() -> FunctionDef {
    function::<OptionsQuery, Choices>(LOGIN_OPTIONS)
        .kind(Kind::Options)
        .access(Level::User, READ)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let mut select = call
                .account_scope()
                .apply(login::Entity::find())
                .filter(login::Column::State.is_in([login::STATE_ACTIVE, login::STATE_SUSPENDED]))
                .filter(login::not_refused());
            let server = query.scope.get(SCOPE_SERVER).and_then(Value::as_str);
            if let Some(server) = server {
                select = select.filter(login::Column::ServerId.eq(server));
            }
            let limit = if query.values.is_empty() {
                if !query.search.is_empty() {
                    let pattern = format!("%{}%", escape_like(&query.search));
                    select = select.filter(Expr::col(login::Column::Name).ilike(pattern.as_str()));
                }
                if let Some(cursor) = &query.cursor {
                    select = select.filter(login::Column::Id.gt(cursor.as_str()));
                }
                query.limit.clamp(1, MAX_OPTIONS)
            } else {
                select = select.filter(login::Column::Id.is_in(query.values.iter().cloned()));
                MAX_OPTIONS
            };
            let mut rows = select
                .order_by_asc(login::Column::Id)
                .limit(u64::from(limit) + 1)
                .all(call.db())
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let data = choices::login_choices(&call, rows, server.is_some()).await?;
            Ok(Choices {
                data,
                more,
                total: None,
            })
        })
}

pub(crate) struct Dropped {
    pub(crate) deleted: u64,
    pub(crate) named: Vec<Named>,
    pub(crate) marked: Vec<String>,
    pub(crate) left: Vec<login::Model>,
}

pub(crate) async fn drop_rows<C: ConnectionTrait>(
    db: &C,
    filter: impl keel::sdk::sea_orm::sea_query::IntoCondition,
    marking: Option<DateTime<Utc>>,
) -> Result<Dropped> {
    let rows = login::Entity::find()
        .filter(filter.into_condition())
        .order_by_asc(login::Column::Name)
        .lock_exclusive()
        .all(db)
        .await?;
    let mut dropped = Dropped {
        deleted: 0,
        named: Vec::new(),
        marked: Vec::new(),
        left: Vec::new(),
    };
    let mut removed = Vec::new();
    for row in rows {
        if marking.is_some() && login::dropping(&row) {
            dropped.deleted += 1;
            continue;
        }
        if !login::sends_drop(&row) {
            removed.push(row.id.clone());
            if row.origin == login::ORIGIN_ADOPTED {
                dropped.left.push(row);
            }
            continue;
        }
        if marking.is_some() {
            dropped.marked.push(row.id);
            continue;
        }
        let ids: Vec<String> = grants_of(db, &row.id)
            .await?
            .into_iter()
            .map(|grant| grant.database_id)
            .collect();
        let databases = if ids.is_empty() {
            Vec::new()
        } else {
            database::Entity::find()
                .filter(database::Column::Id.is_in(ids))
                .order_by_asc(database::Column::Name)
                .all(db)
                .await?
                .into_iter()
                .map(|database| database.name)
                .collect()
        };
        removed.push(row.id);
        dropped.named.push(Named {
            server: row.server_id,
            name: row.name,
            databases,
        });
    }
    if !removed.is_empty() {
        dropped.deleted += login::Entity::delete_many()
            .filter(login::Column::Id.is_in(removed))
            .exec(db)
            .await?
            .rows_affected;
    }
    if let (Some(now), false) = (marking, dropped.marked.is_empty()) {
        dropped.deleted += login::Entity::update_many()
            .col_expr(login::Column::State, Expr::value(login::STATE_PENDING))
            .col_expr(login::Column::Error, Expr::value(database::DROPPING))
            .col_expr(login::Column::Detail, Expr::value(Option::<String>::None))
            .col_expr(login::Column::OnHost, Expr::cust(database::STILL_MADE))
            .col_expr(login::Column::Leaving, Expr::value(true))
            .col_expr(login::Column::UpdatedAt, Expr::value(now))
            .filter(login::Column::Id.is_in(dropped.marked.iter().cloned()))
            .exec(db)
            .await?
            .rows_affected;
    }
    Ok(dropped)
}

pub(crate) fn drop_after_commit<P>(call: &Call<P>, dropped: Dropped) -> Result<()> {
    if dropped.named.is_empty() && dropped.marked.is_empty() {
        return Ok(());
    }
    let effects = Effects::of(call)?;
    let Dropped { named, marked, .. } = dropped;
    call.after_commit(move |ctx| async move {
        let late = effects.drop_logins(&ctx, &named).await;
        effects.drop_marked_logins(&ctx, &marked).await?;
        late
    });
    Ok(())
}

async fn own_databases<C: ConnectionTrait>(
    db: &C,
    account: &Id,
    server: &str,
    wanted: &[Asked],
    field: &str,
) -> Result<Vec<database::Model>> {
    let ids: BTreeSet<String> = wanted.iter().map(|asked| asked.database.clone()).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = database::Entity::find()
        .filter(database::Column::Id.is_in(ids.iter().cloned()))
        .filter(database::Column::AccountId.eq(account.to_string()))
        .filter(database::Column::ServerId.eq(server))
        .order_by_asc(database::Column::Name)
        .lock_shared()
        .all(db)
        .await?;
    if rows.len() != ids.len() {
        return Err(KeelError::validation(FOREIGN).field(field));
    }
    Ok(rows)
}

fn refuse_unready(
    held: &[database::Model],
    wanted: &[Asked],
    rows: &[grant::Model],
    field: &str,
) -> Result<()> {
    for base in held.iter().filter(|base| !database::usable(base)) {
        let given = rows
            .iter()
            .find(|row| row.database_id == base.id)
            .map_or(Rights::NONE, grant::Model::rights);
        let kept = wanted
            .iter()
            .filter(|asked| asked.database == base.id)
            .all(|asked| asked.rights == given);
        if !kept {
            let key = if given == Rights::NONE {
                UNREADY
            } else {
                UNREADY_RIGHTS
            };
            return Err(KeelError::validation(key)
                .field(field)
                .param("name", base.name.as_str()));
        }
    }
    Ok(())
}

async fn hold_databases<C: ConnectionTrait>(db: &C, account: &Id, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    database::Entity::find()
        .select_only()
        .column(database::Column::Id)
        .filter(database::Column::Id.is_in(ids.iter().cloned()))
        .filter(database::Column::AccountId.eq(account.to_string()))
        .order_by_asc(database::Column::Name)
        .lock_shared()
        .into_tuple::<String>()
        .all(db)
        .await?;
    Ok(())
}

async fn reaches_a_database<C: ConnectionTrait>(db: &C, rows: &[grant::Model]) -> Result<bool> {
    let ids: Vec<&str> = rows
        .iter()
        .filter(|row| row.rights() != Rights::NONE)
        .map(|row| row.database_id.as_str())
        .collect();
    if ids.is_empty() {
        return Ok(false);
    }
    Ok(database::Entity::find()
        .filter(database::Column::Id.is_in(ids))
        .all(db)
        .await?
        .iter()
        .any(database::usable))
}

fn refuse_changes(
    place: &Place,
    held: &[database::Model],
    wanted: &[Asked],
    login: Option<&login::Model>,
) -> Result<()> {
    if !(place.remote() && place.engine == Engine::Postgresql) {
        return Ok(());
    }
    for asked in wanted.iter().filter(|asked| asked.rights.change) {
        let Some(base) = held.iter().find(|base| base.id == asked.database) else {
            continue;
        };
        let owner =
            login.is_some_and(|login| base.owner_role.as_deref() == Some(login.name.as_str()));
        if !owner && !database::owns_itself(base) {
            return Err(KeelError::validation(CHANGE_OWNED)
                .field("rights")
                .param("database", base.name.as_str())
                .param("owner", base.owner_role.clone().unwrap_or_default()));
        }
    }
    Ok(())
}

fn ids_of(rows: &[grant::Model]) -> BTreeSet<String> {
    rows.iter().map(|row| row.database_id.clone()).collect()
}

fn owner_rights(login: &login::Model, base: &database::Model, field: &str) -> KeelError {
    KeelError::validation(OWNER_RIGHTS)
        .field(field)
        .param("name", login.name.as_str())
        .param("database", base.name.as_str())
}

pub(crate) fn owns(login: &login::Model, base: &database::Model) -> bool {
    login.origin == login::ORIGIN_ADOPTED
        && login.server_id == base.server_id
        && base.owner_role.as_deref() == Some(login.name.as_str())
}

async fn owned_by_login<C: ConnectionTrait>(
    db: &C,
    login: &login::Model,
    ids: &BTreeSet<String>,
) -> Result<Vec<database::Model>> {
    if login.origin != login::ORIGIN_ADOPTED || ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(database::Entity::find()
        .filter(database::Column::Id.is_in(ids.iter().cloned()))
        .order_by_asc(database::Column::Name)
        .all(db)
        .await?
        .into_iter()
        .filter(|base| owns(login, base))
        .collect())
}

async fn refuse_owner_rights<C: ConnectionTrait>(
    db: &C,
    login: &login::Model,
    rows: &[grant::Model],
    wanted: &[Asked],
    field: &str,
) -> Result<()> {
    let mut ids = ids_of(rows);
    ids.extend(wanted.iter().map(|asked| asked.database.clone()));
    let changed = owned_by_login(db, login, &ids)
        .await?
        .into_iter()
        .find(|base| {
            !wanted
                .iter()
                .any(|asked| asked.database == base.id && asked.rights == ALL)
        });
    match changed {
        Some(base) => Err(owner_rights(login, &base, field)),
        None => Ok(()),
    }
}

pub(crate) async fn hold_for_grant<C: ConnectionTrait>(
    db: &C,
    id: &Id,
    account: &Id,
    server: &str,
) -> Result<login::Model> {
    let row = login::Entity::find_by_id(id.to_string())
        .lock_shared()
        .one(db)
        .await?
        .filter(|row| row.account_id == account.to_string() && row.server_id == server)
        .ok_or_else(|| KeelError::validation(CHOOSE_LOGIN).field("existing"))?;
    if login::dropping(&row) {
        return Err(KeelError::conflict(DROPPING)
            .field("existing")
            .param("name", row.name.as_str()));
    }
    if !login::usable(&row) {
        return Err(KeelError::conflict(MAKING)
            .field("existing")
            .param("name", row.name.as_str()));
    }
    Ok(row)
}

fn diff(rows: &[grant::Model], wanted: &[Asked]) -> (Vec<String>, Vec<String>) {
    let touched = wanted
        .iter()
        .filter(|asked| {
            rows.iter()
                .find(|row| row.database_id == asked.database)
                .is_none_or(|row| row.rights() != asked.rights || row.state != grant::STATE_ACTIVE)
        })
        .map(|asked| asked.database.clone())
        .collect();
    let revoked = rows
        .iter()
        .filter(|row| !wanted.iter().any(|asked| asked.database == row.database_id))
        .map(|row| row.database_id.clone())
        .collect();
    (touched, revoked)
}

pub(crate) async fn ask<C: ConnectionTrait>(db: &C, login: &str, wanted: &[Asked]) -> Result<()> {
    for asked in wanted {
        upsert(db, login, asked).await?;
    }
    Ok(())
}

async fn upsert<C: ConnectionTrait>(db: &C, login: &str, asked: &Asked) -> Result<()> {
    let row = grant::ActiveModel {
        database_user_id: Set(login.to_owned()),
        database_id: Set(asked.database.clone()),
        can_read: Set(asked.rights.read),
        can_write: Set(asked.rights.write),
        can_change: Set(asked.rights.change),
        state: Set(grant::STATE_PENDING.to_owned()),
        error: Set(None),
        detail: Set(None),
    };
    grant::Entity::insert(row)
        .on_conflict(
            OnConflict::columns([grant::Column::DatabaseUserId, grant::Column::DatabaseId])
                .update_columns([
                    grant::Column::CanRead,
                    grant::Column::CanWrite,
                    grant::Column::CanChange,
                    grant::Column::State,
                    grant::Column::Error,
                    grant::Column::Detail,
                ])
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub(crate) async fn grants_of<C: ConnectionTrait>(
    db: &C,
    login: &str,
) -> Result<Vec<grant::Model>> {
    Ok(grant::Entity::find()
        .filter(grant::Column::DatabaseUserId.eq(login))
        .order_by_asc(grant::Column::DatabaseId)
        .all(db)
        .await?)
}

async fn refuse_taken<C: ConnectionTrait>(db: &C, server: &str, name: &str) -> Result<()> {
    let taken = login::Entity::find()
        .filter(login::Column::ServerId.eq(server))
        .filter(login::Column::Name.eq(name))
        .one(db)
        .await?;
    match taken {
        Some(_) => Err(KeelError::conflict(EXISTS)
            .field("name")
            .param("name", name)),
        None => Ok(()),
    }
}

fn account_of(row: &login::Model) -> Result<Id> {
    row.account_id
        .parse()
        .map_err(|_| KeelError::internal(ACCOUNT).param("account", row.account_id.as_str()))
}

async fn lock<C: ConnectionTrait>(db: &C, id: &str) -> Result<login::Model> {
    login::Entity::find_by_id(id)
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

async fn load<C: ConnectionTrait>(db: &C, id: &Id) -> Result<login::Model> {
    login::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_list_of_databases_means_every_right_and_rows_complete_their_flags() {
        let first = Id::generate();
        let second = Id::generate();
        let rows = [RightRow {
            database: first,
            read: false,
            write: false,
            change: true,
        }];
        let wanted = asked(&rows, &[first, second]);
        assert_eq!(wanted.len(), 2);
        assert!(wanted.iter().all(|asked| asked.rights == ALL));
        let none = [RightRow {
            database: first,
            read: false,
            write: false,
            change: false,
        }];
        assert!(asked(&none, &[]).is_empty());
    }
}
