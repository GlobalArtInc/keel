use std::collections::BTreeSet;
use std::error::Error;
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::schemars::Schema;
use keel_sdk::sea_orm::sea_query::{Expr, Query};
use keel_sdk::sea_orm::{
    ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect, RuntimeErr, Select, Set,
    SqlErr,
};
use keel_sdk::serde_json;
use keel_sdk::system::{AccountSource, CallExt, SecretCipher, level_fits};
use keel_sdk::types::ErrorCode;
use tokio::time::timeout;

use super::super::super::entity::{identity, method, passkey, password};
use super::super::super::sever;
use super::super::documents::{Fault, probe};
use super::super::settings::{self, Kind as ServiceKind};
use super::super::{External, PASSKEY, passkey_host};
use super::read::{PASSWORD, Pick, shell_address};
use super::{
    MethodDraft, MethodLevel, Wanted, builtin, filled, no_shell_address, outside, pass, places,
    required,
};

pub const CREATE: &str = "auth.method.create";
const UPDATE: &str = "auth.method.update";
const NAME_INDEX: &str = "auth_method_name";
const NEXT_REVISION: &str = "nextval('auth_method_revision_seq')";
const DEADLOCK: &str = "40P01";
const DISCOVERY_LIMIT: Duration = Duration::from_millis(4500);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel_sdk::schemars")]
pub enum MethodLinks {
    #[default]
    Drop,
    Keep,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase", transform = stored)]
pub struct MethodUpdate {
    #[serde(flatten)]
    pub draft: MethodDraft,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "select", "help": "auth.method.help.links" })))]
    pub links: MethodLinks,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct MethodSaved {
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct MethodSwitched {
    pub id: String,
    pub enabled: bool,
    pub stranded: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct MethodPicks {
    #[schemars(length(min = 1, max = 50), inner(length(min = 1, max = 128)))]
    pub ids: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
pub struct MethodsDeleted {
    pub deleted: u64,
}

fn stored(schema: &mut Schema) {
    let members = schema.ensure_object();
    let required = members.entry("required").or_insert_with(|| json!([]));
    if let Some(required) = required.as_array_mut() {
        required.extend([json!("id"), json!("factor")]);
    }
    for field in ["audience", "createLogin", "factor"] {
        let property = schema.pointer_mut(&format!("/properties/{field}"));
        if let Some(property) = property.and_then(Value::as_object_mut) {
            property.remove("default");
        }
    }
    if let Some(kind) = schema.pointer_mut("/properties/id/type") {
        *kind = json!("string");
    }
    for field in ["secret", "privateKey"] {
        let hints = schema.pointer_mut(&format!("/properties/{field}/x-ui"));
        if let Some(hints) = hints.and_then(Value::as_object_mut) {
            hints.remove("placeholder");
            hints.insert("help".to_owned(), json!("auth.method.help.kept"));
        }
    }
}

fn form(title: &str, protection: &[&str]) -> Form {
    Form::new(title)
        .page(
            "connection",
            [
                "kind",
                "name",
                "issuer",
                "tenant",
                "clientId",
                "secret",
                "teamId",
                "keyId",
                "privateKey",
            ],
        )
        .page(
            "access",
            ["audience", "group", "createLogin", "account", "level"],
        )
        .show_if("kind == 'oidc'")
        .note("auth.method.note.admins")
        .note_if("level == 'admin'")
        .page("protection", protection.iter().copied())
        .field("kind")
        .readonly_if("$mode == 'edit'")
        .field("name")
        .show_if("kind == 'oidc'")
        .required_if("kind == 'oidc'")
        .field("issuer")
        .show_if("kind in ['oidc', 'gitlab']")
        .required_if("kind == 'oidc'")
        .readonly_if("$mode == 'edit'")
        .field("tenant")
        .show_if("kind == 'microsoft'")
        .required_if("kind == 'microsoft'")
        .readonly_if("$mode == 'edit'")
        .field("secret")
        .show_if("kind != 'apple'")
        .required_if("kind != 'apple' && $mode != 'edit'")
        .field("teamId")
        .show_if("kind == 'apple'")
        .required_if("kind == 'apple'")
        .field("keyId")
        .show_if("kind == 'apple'")
        .required_if("kind == 'apple'")
        .field("privateKey")
        .show_if("kind == 'apple'")
        .required_if("kind == 'apple' && $mode != 'edit'")
        .field("group")
        .show_if("audience == 'group'")
        .required_if("audience == 'group'")
        .field("createLogin")
        .show_if("audience == 'group'")
        .field("account")
        .show_if("audience == 'group' && createLogin")
        .required_if("audience == 'group' && createLogin")
        .field("level")
        .show_if("audience == 'group' && createLogin")
        .required_if("audience == 'group' && createLogin")
}

pub async fn discover(external: Arc<External>, call: Call<Value>) -> Result<Before> {
    shell_address(&call).await?.ok_or_else(no_shell_address)?;
    let draft: MethodDraft = serde_json::from_value(call.params().clone())
        .map_err(|error| KeelError::validation("keel.error.validation").source(error))?;
    let kind = draft.service()?;
    let wanted = draft.wanted(kind, None)?;
    let id = draft.method_id(kind)?.unwrap_or(kind.as_str());
    wanted.given_secret()?;
    let Some(entered) = draft.entered(&wanted, places(&call).as_ref())? else {
        return Ok(Before::Proceed);
    };
    let _pass = pass(&call, &external, id)?;
    let document = timeout(DISCOVERY_LIMIT, probe(kind, &entered))
        .await
        .unwrap_or(Err(Fault::Unreachable))
        .map_err(|fault| wanted.fault(fault))?;
    let now = call.require::<dyn Clock>()?.now();
    external.documents.remember(kind, &entered, document, now);
    Ok(Before::Proceed)
}

pub fn create(external: Arc<External>) -> FunctionDef {
    function::<MethodDraft, MethodSaved>(CREATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .ui(form("auth.method.create.title", &["factor"]))
        .handler(move |call: Call<MethodDraft>| {
            let external = external.clone();
            async move { add(&call, external).await }
        })
}

pub fn update(external: Arc<External>) -> FunctionDef {
    function::<MethodUpdate, MethodSaved>(UPDATE)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(form("auth.method.update.title", &["factor", "links"]).read("auth.method.get"))
        .handler(move |call: Call<MethodUpdate>| {
            let external = external.clone();
            async move { change(&call, external).await }
        })
}

pub fn enable(external: Arc<External>) -> FunctionDef {
    function::<Pick, MethodSwitched>("auth.method.enable")
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .handler(move |call: Call<Pick>| {
            let external = external.clone();
            async move { turn_on(&call, external).await }
        })
}

pub fn disable(external: Arc<External>) -> FunctionDef {
    function::<Pick, MethodSwitched>("auth.method.disable")
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .handler(move |call: Call<Pick>| {
            let external = external.clone();
            async move { turn_off(&call, external).await }
        })
}

pub fn delete(external: Arc<External>) -> FunctionDef {
    function::<MethodPicks, MethodsDeleted>("auth.method.delete")
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<MethodPicks>| {
            let external = external.clone();
            async move { remove(&call, external).await }
        })
}

async fn add(call: &Call<MethodDraft>, external: Arc<External>) -> Result<MethodSaved> {
    let draft = call.params();
    let kind = draft.service()?;
    let wanted = draft.wanted(kind, None)?;
    let id = match draft.method_id(kind)? {
        Some(id) => id.to_owned(),
        None => Id::generate().to_string().to_lowercase(),
    };
    let secret = wanted.given_secret()?;
    let now = call.require::<dyn Clock>()?.now();
    let issuer = match draft.entered(&wanted, places(call).as_ref())? {
        Some(entered) => {
            let document = external.documents.recall(kind, &entered, now);
            let document = document.ok_or_else(|| wanted.fault(Fault::Unreachable))?;
            Some(document.issuer)
        }
        None => None,
    };
    let tenant = filled(draft.tenant.as_deref()).filter(|_| kind == ServiceKind::Microsoft);
    let home = home_of(call, &wanted).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let sealed = settings::seal(cipher.as_ref(), &id, secret)?;
    let row = method::ActiveModel {
        id: Set(id.clone()),
        kind: Set(kind.as_str().to_owned()),
        enabled: Set(true),
        issuer: Set(issuer),
        tenant: Set(tenant.map(str::to_owned)),
        created_at: Set(now),
        updated_at: Set(now),
        ..written(&wanted, home, Some(sealed))
    };
    method::Entity::insert(row)
        .exec(call.tx()?)
        .await
        .map_err(|error| taken(error, &wanted))?;
    forget_after(call, external, vec![id.clone()]);
    Ok(MethodSaved { id })
}

async fn change(call: &Call<MethodUpdate>, external: Arc<External>) -> Result<MethodSaved> {
    let MethodUpdate { draft, links } = call.params();
    let id = draft.id.as_deref().ok_or_else(|| required("id"))?;
    let tx = call.tx()?;
    let row = held(tx, id).await?;
    let kind = outside(&row)?;
    draft.unmoved(&row)?;
    if kind == ServiceKind::Oidc && draft.audience.is_none() {
        return Err(required("audience"));
    }
    let wanted = draft.wanted(kind, Some(&row))?;
    let home = home_of(call, &wanted).await?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let sealed = match wanted.secret {
        Some(secret) => Some(settings::seal(cipher.as_ref(), id, secret)?),
        None => {
            settings::read(&row, cipher.as_ref())
                .map_err(|error| wanted.lost_secret().source(error))?;
            row.secret.clone()
        }
    };
    let now = call.require::<dyn Clock>()?.now();
    let another_client = row.client_id.as_deref() != Some(wanted.client_id);
    let another_group = wanted.group.is_some() && wanted.group != row.group_name.as_deref();
    let distrusted = row.trust_factor && !wanted.trust;
    if another_client && *links == MethodLinks::Drop {
        let picked = BTreeSet::from([id]);
        refuse_stranding(tx, &picked).await?;
        unlink(tx, id).await?;
    }
    method::Entity::update_many()
        .set(method::ActiveModel {
            updated_at: Set(now),
            ..written(&wanted, home, sealed)
        })
        .col_expr(method::Column::Revision, Expr::cust(NEXT_REVISION))
        .filter(method::Column::Id.eq(id))
        .exec(tx)
        .await
        .map_err(|error| taken(error, &wanted))?;
    if another_client || another_group || distrusted {
        cut(call, id).await?;
    }
    forget_after(call, external, vec![id.to_owned()]);
    Ok(MethodSaved { id: id.to_owned() })
}

async fn turn_on(call: &Call<Pick>, external: Arc<External>) -> Result<MethodSwitched> {
    let tx = call.tx()?;
    let row = held(tx, &call.params().id).await?;
    if row.kind == PASSWORD {
        return switched(tx, row.id, row.enabled, &row.kind).await;
    }
    let address = shell_address(call).await?.ok_or_else(no_shell_address)?;
    if row.kind == PASSKEY {
        passkey_host(&address).map_err(|host| {
            KeelError::validation("auth.error.passkey_address").param("host", host)
        })?;
    } else {
        let cipher = call.require::<dyn SecretCipher>()?;
        settings::read(&row, cipher.as_ref())?;
    }
    method::Entity::update_many()
        .set(method::ActiveModel {
            enabled: Set(true),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..Default::default()
        })
        .filter(method::Column::Id.eq(row.id.as_str()))
        .exec(tx)
        .await?;
    forget_after(call, external, vec![row.id.clone()]);
    switched(tx, row.id, true, &row.kind).await
}

async fn turn_off(call: &Call<Pick>, external: Arc<External>) -> Result<MethodSwitched> {
    let tx = call.tx()?;
    let row = held(tx, &call.params().id).await?;
    if row.kind == PASSWORD {
        return Err(builtin());
    }
    method::Entity::update_many()
        .set(method::ActiveModel {
            enabled: Set(false),
            updated_at: Set(call.require::<dyn Clock>()?.now()),
            ..Default::default()
        })
        .col_expr(method::Column::Revision, Expr::cust(NEXT_REVISION))
        .filter(method::Column::Id.eq(row.id.as_str()))
        .exec(tx)
        .await?;
    cut(call, &row.id).await?;
    forget_after(call, external, vec![row.id.clone()]);
    switched(tx, row.id, false, &row.kind).await
}

async fn remove(call: &Call<MethodPicks>, external: Arc<External>) -> Result<MethodsDeleted> {
    let tx = call.tx()?;
    let ids: BTreeSet<&str> = call.params().ids.iter().map(String::as_str).collect();
    let rows = method::Entity::find()
        .filter(method::Column::Id.is_in(ids.iter().copied()))
        .order_by_asc(method::Column::Id)
        .lock_exclusive()
        .all(tx)
        .await?;
    if rows.len() != ids.len() {
        return Err(unknown());
    }
    for row in &rows {
        outside(row)?;
    }
    refuse_stranding(tx, &ids).await?;
    for id in &ids {
        unlink(tx, id).await?;
        cut(call, id).await?;
    }
    let deleted = method::Entity::delete_many()
        .filter(method::Column::Id.is_in(ids.iter().copied()))
        .exec(tx)
        .await?
        .rows_affected;
    let ids = ids.into_iter().map(str::to_owned).collect();
    forget_after(call, external, ids);
    Ok(MethodsDeleted { deleted })
}

fn written(
    wanted: &Wanted<'_>,
    home: Option<(Id, MethodLevel)>,
    sealed: Option<String>,
) -> method::ActiveModel {
    let owned = |value: Option<&str>| Set(value.map(str::to_owned));
    let level = |(_, level)| Level::from(level).as_str().to_owned();
    method::ActiveModel {
        name: owned(wanted.name),
        client_id: Set(Some(wanted.client_id.to_owned())),
        secret: Set(sealed),
        team_id: owned(wanted.team_id),
        key_id: owned(wanted.key_id),
        group_name: owned(wanted.group),
        create_login: Set(home.is_some()),
        new_account_id: Set(home.map(|(account, _)| account.to_string())),
        new_level: Set(home.map(level)),
        trust_factor: Set(wanted.trust),
        ..Default::default()
    }
}

async fn home_of<P>(call: &Call<P>, wanted: &Wanted<'_>) -> Result<Option<(Id, MethodLevel)>> {
    let Some((account, level)) = wanted.creates else {
        return Ok(None);
    };
    let found = call
        .require::<dyn AccountSource>()?
        .by_id(account, call.tx()?)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.account_not_found").field("account"))?;
    let named = Level::from(level);
    if !level_fits(named, &found.kind) {
        return Err(KeelError::validation("auth.error.level_account")
            .field("level")
            .param("level", named.as_str())
            .param("kind", found.kind.as_str()));
    }
    Ok(Some((account, level)))
}

async fn held(tx: &Db, id: &str) -> Result<method::Model> {
    method::Entity::find_by_id(id)
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(unknown)
}

async fn unlink(tx: &Db, id: &str) -> Result<()> {
    identity::Entity::delete_many()
        .filter(identity::Column::MethodId.eq(id))
        .exec(tx)
        .await?;
    Ok(())
}

async fn cut<P>(call: &Call<P>, id: &str) -> Result<()> {
    let now = call.require::<dyn Clock>()?.now();
    let keep = call.client().and_then(|client| client.session.as_deref());
    sever::of_method(call.tx()?, id, None, now, keep)
        .await
        .map_err(contended)?;
    Ok(())
}

fn contended(error: KeelError) -> KeelError {
    let deadlock = match Error::source(&error).and_then(|source| source.downcast_ref()) {
        Some(
            DbErr::Exec(RuntimeErr::SqlxError(error)) | DbErr::Query(RuntimeErr::SqlxError(error)),
        ) => error
            .as_database_error()
            .and_then(|error| error.code())
            .is_some_and(|code| code == DEADLOCK),
        _ => false,
    };
    if deadlock {
        KeelError::new(ErrorCode::Conflict).source(error)
    } else {
        error
    }
}

async fn switched(tx: &Db, id: String, enabled: bool, kind: &str) -> Result<MethodSwitched> {
    let stranded = if kind == PASSKEY {
        let holders = passkey::Entity::find();
        without_password(tx, holders, passkey::Column::PrincipalId).await?
    } else {
        without_password(
            tx,
            linked(&BTreeSet::from([id.as_str()])),
            identity::Column::PrincipalId,
        )
        .await?
    };
    Ok(MethodSwitched {
        id,
        enabled,
        stranded,
    })
}

async fn refuse_stranding(tx: &Db, ids: &BTreeSet<&str>) -> Result<()> {
    match without_password(tx, linked(ids), identity::Column::PrincipalId).await? {
        0 => Ok(()),
        count => Err(KeelError::conflict("auth.error.method_only_way").param("count", count)),
    }
}

fn linked(ids: &BTreeSet<&str>) -> Select<identity::Entity> {
    identity::Entity::find().filter(identity::Column::MethodId.is_in(ids.iter().copied()))
}

async fn without_password<E: EntityTrait>(
    tx: &Db,
    holders: Select<E>,
    principal: E::Column,
) -> Result<u64> {
    let passwords = Query::select()
        .column(password::Column::PrincipalId)
        .from(password::Entity)
        .to_owned();
    let count: Option<i64> = holders
        .filter(principal.not_in_subquery(passwords))
        .select_only()
        .column_as(Expr::col(principal).count_distinct(), "stranded")
        .into_tuple()
        .one(tx)
        .await?;
    Ok(count.unwrap_or_default().unsigned_abs())
}

fn forget_after<P>(call: &Call<P>, external: Arc<External>, ids: Vec<String>) {
    call.after_commit(move |_| async move {
        for id in &ids {
            external.documents.forget(id);
            external.flows.forget_method(id);
        }
        Ok(())
    });
}

fn taken(error: DbErr, wanted: &Wanted<'_>) -> KeelError {
    let refused = match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(broken)) if broken.contains(NAME_INDEX) => {
            KeelError::conflict("auth.error.method_name")
                .field("name")
                .param("name", wanted.label())
        }
        Some(SqlErr::UniqueConstraintViolation(_)) => {
            KeelError::conflict("auth.error.method_exists").param("kind", wanted.label())
        }
        _ => return error.into(),
    };
    refused.source(error)
}

fn unknown() -> KeelError {
    KeelError::not_found("keel.error.not_found")
}
