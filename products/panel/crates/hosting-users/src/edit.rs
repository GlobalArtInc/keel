use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, QuerySelect, Set};
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::{AddressSource, PrincipalSource};
use keel::types::NoteTone;

use crate::api::{HostNaming, STRICT_PREFIX};
use crate::form::{
    ADDRESS_SET, API_TOKENS, CERTIFICATES, LIMIT_FIELDS, LimitHints, LimitValues, Offered,
    PASSWORD_SET, PRINCIPAL_CREATE, PRINCIPAL_GET, Wanted, apply_grants, by_default, holds, id_in,
    onto, present, principal_of, renamed, text,
};
use crate::functions::{EDIT, MANAGE, NAME_ERROR, Pick, READ, inserted, plain};
use crate::hints as hint;
use crate::host::Effects;
use crate::rows::{masks, shown};
use crate::user;

pub(crate) const VALUES: &str = "hosting.user.values";
const USER_LEVEL: &str = "user";
const OWNER_ROLE: &str = "owner";
const LOGIN_FIXED: &str = "hosting.user.error.login_fixed";
const LOGIN_REQUIRED: &str = "hosting.user.error.login_required";
const NO_OWNER: &str = "hosting.user.error.no_owner";
const SWITCHES_SHOWN: &str = "!owner || empty(ownerLogin)";
const RESELLER_SHOWN: &str = "$principal.level != 'user'";
const ACCESS_SHOWN: &str =
    "$principal.level != 'user' && ($principal.level != 'reseller' || !owner || empty(ownerLogin))";
pub(crate) const NO_SIGN_IN: &str = "hosting.user.error.no_sign_in";
const LOGIN_MAX: usize = 32;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct UserEdit {
    id: Id,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-keel" = json!({ "level": "admin" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.shell", "help": "hosting.user.hint.shell" })))]
    shell: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<String>", length(max = 200))]
    full_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<String>", length(max = 2000), extend("x-keel" = json!({ "level": "reseller" }), "x-ui" = json!({ "control": "textarea" })))]
    comment: Option<Option<String>>,
    #[schemars(length(min = 3, max = 254), extend("x-keel" = json!({ "level": "admin", "check": "email" }), "x-ui" = json!({ "help": "hosting.user.hint.email", "helpFrom": "emailHint" })))]
    email: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" }), "x-ui" = json!({ "help": "hosting.user.hint.owner", "helpFrom": "ownerHint" })))]
    owner: Option<bool>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    owner_login: Option<String>,
    #[schemars(length(min = 1, max = 64), extend("x-keel" = json!({ "level": "reseller" }), "x-ui" = json!({ "help": "hosting.user.hint.signIn", "helpFrom": "loginHint" })))]
    login: Option<String>,
    #[schemars(length(max = 4096), extend("x-ui" = json!({ "helpFrom": "homeHint" })))]
    home: Option<String>,
    #[schemars(length(max = 200), extend("x-keel" = json!({ "level": "reseller" })))]
    password_set: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "placeholder": "hosting.user.placeholder.newPassword", "help": "hosting.user.hint.newPassword", "helpFrom": "newPasswordHint" })))]
    password: Option<Secret>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.site" }), "x-ui" = json!({ "helpFrom": "sitesHint" })))]
    sites: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" }), "x-ui" = json!({ "helpFrom": "databasesHint" })))]
    databases: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.database" }), "x-ui" = json!({ "helpFrom": "databaseUsersHint" })))]
    database_users: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.ftp" }), "x-ui" = json!({ "helpFrom": "ftpAccountsHint" })))]
    ftp_accounts: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" }), "x-ui" = json!({ "helpFrom": "mailDomainsHint" })))]
    mail_domains: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.mail" }), "x-ui" = json!({ "helpFrom": "mailboxesHint" })))]
    mailboxes: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "level": "reseller", "component": "dns" }), "x-ui" = json!({ "helpFrom": "dnsZonesHint" })))]
    dns_zones: Option<Option<u64>>,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-keel" = json!({ "level": "reseller", "component": "hosting.certificate" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.certificates" })))]
    certificates: Option<bool>,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-keel" = json!({ "level": "reseller" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.apiTokens" })))]
    api_tokens: Option<bool>,
}

impl UserEdit {
    fn limits(&self) -> [Wanted<Option<Option<u64>>>; 7] {
        let values = [
            self.sites,
            self.databases,
            self.database_users,
            self.ftp_accounts,
            self.mail_domains,
            self.mailboxes,
            self.dns_zones,
        ];
        let mut wanted = LIMIT_FIELDS.map(|(field, key)| (field, key, None));
        for (slot, value) in wanted.iter_mut().zip(values) {
            slot.2 = value;
        }
        wanted
    }

    fn grants(&self) -> [Wanted<Option<bool>>; 2] {
        [
            (CERTIFICATES.0, CERTIFICATES.1, self.certificates),
            (API_TOKENS.0, API_TOKENS.1, self.api_tokens),
        ]
    }

    fn password(&self) -> Option<&Secret> {
        self.password
            .as_ref()
            .filter(|password| !password.expose().is_empty())
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserValues",
    rename_all = "camelCase"
)]
struct Values {
    id: String,
    name: String,
    home: Option<String>,
    home_hint: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    shell: bool,
    state: String,
    full_name: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    comment: Option<String>,
    sign_in: bool,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    owner: bool,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    login: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    login_hint: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    password_set: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    email: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "component": "hosting.certificate" })))]
    certificates: Option<bool>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    api_tokens: Option<bool>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    email_hint: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    new_password_hint: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    owner_login: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    owner_hint: Option<String>,
    #[serde(flatten)]
    limits: LimitValues,
    #[serde(flatten)]
    hints: LimitHints,
}

pub(crate) fn edit(offered: Arc<Offered>) -> FunctionDef {
    function::<UserEdit, user::Model>(EDIT)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .owned::<user::Entity>()
        .ui(Form::new("hosting.user.edit.title")
            .read(VALUES)
            .page("main", ["login", "fullName", "email", "home", "comment"])
            .page("password", ["owner", "passwordSet", "password"])
            .show_if(RESELLER_SHOWN)
            .note_after("hosting.user.hint.passwordChange")
            .note_tone(NoteTone::Info)
            .field("owner")
            .show_if("!empty(ownerLogin)")
            .field("login")
            .readonly_if("owner")
            .field("home")
            .readonly_if("$mode == 'edit'")
            .field("passwordSet")
            .readonly_if("$mode == 'edit'")
            .show_if("!empty(passwordSet)")
            .page("limits", LIMIT_FIELDS.map(|(field, _)| field))
            .hint("hosting.user.hint.limits")
            .show_if(RESELLER_SHOWN)
            .page("access", ["shell", "certificates", "apiTokens"])
            .show_if(ACCESS_SHOWN)
            .field("certificates")
            .show_if(SWITCHES_SHOWN)
            .field("apiTokens")
            .show_if(SWITCHES_SHOWN))
        .handler(move |call: Call<UserEdit>| {
            let offered = Arc::clone(&offered);
            async move { change(&call, &offered).await }
        })
}

struct Proposed {
    certificates: bool,
    api_tokens: bool,
}

impl Proposed {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        let caller = call.principal();
        Ok(Self {
            certificates: holds(call, caller, CERTIFICATES.1)?
                || by_default(call, caller, Level::User, CERTIFICATES.1)?,
            api_tokens: !holds(call, caller, API_TOKENS.1)?
                && by_default(call, caller, Level::User, API_TOKENS.1)?,
        })
    }
}

async fn change(call: &Call<UserEdit>, offered: &Offered) -> Result<user::Model> {
    let params = call.params();
    let tx = call.tx()?;
    let current = user::Entity::find_by_id(params.id.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    let account = account_of(&current)?;
    let principal = match current.principal_id.as_deref() {
        Some(linked) => Some(signed_in(call, linked).await?),
        None => sign_in(call, account).await?,
    };
    if principal.is_none() {
        refuse_without_sign_in(call)?;
    }
    let now = call.require::<dyn Clock>()?.now();
    let mut update = user::ActiveModel {
        id: Set(current.id.clone()),
        updated_at: Set(now),
        ..Default::default()
    };
    if current.principal_id.is_none()
        && let Some(principal) = principal
    {
        update.principal_id = Set(Some(principal.to_string()));
    }
    if let Some(shell) = params.shell {
        update.shell = Set(shell);
    }
    if let Some(full_name) = &params.full_name {
        update.full_name = Set(text(full_name.as_deref()));
    }
    if let Some(comment) = &params.comment {
        update.comment = Set(text(comment.as_deref()));
    }
    let row = update
        .update(tx)
        .await
        .map_err(|error| renamed(inserted(error, &current.name), &[("principal", "login")]))?;
    if let Some(principal) = principal {
        if let Some(password) = params.password() {
            call.invoke(
                PASSWORD_SET,
                json!({ "principal": principal, "password": password.expose() }),
            )
            .await
            .map_err(|error| renamed(error, &[("principal", "password")]))?;
        }
        address(call, principal).await?;
        let links_owner = current.principal_id.is_none() && params.owner == Some(true);
        if !links_owner {
            let target = principal_of(call, principal, tx).await?;
            apply_grants(call, &target, &params.grants()).await?;
        }
    }
    offered.apply(call, account, &params.limits()).await?;
    if current.shell != row.shell && user::usable(&current) {
        let effects = Effects::of(call)?;
        let id = row.id.clone();
        call.after_commit(move |ctx| async move { effects.shell(&ctx, &id).await });
    }
    Ok(shown(row, masks(call).await?))
}

async fn signed_in(call: &Call<UserEdit>, linked: &str) -> Result<Id> {
    let id: Id = linked.parse().map_err(|_| {
        KeelError::internal("hosting.user.error.principal_id").param("principal", linked)
    })?;
    let found = call
        .invoke(PRINCIPAL_GET, json!({ "id": id }))
        .await
        .map_err(|error| onto(error, "login"))?;
    if let Some(login) = text(call.params().login.as_deref())
        && found["login"].as_str() != Some(login.as_str())
    {
        return Err(KeelError::validation(LOGIN_FIXED).field("login"));
    }
    Ok(id)
}

async fn sign_in(call: &Call<UserEdit>, account: Id) -> Result<Option<Id>> {
    let params = call.params();
    if params.owner == Some(true) {
        let Some(owner) = owner_of(call, account, call.tx()?).await? else {
            return Err(KeelError::validation(NO_OWNER).field("owner"));
        };
        call.invoke(PRINCIPAL_GET, json!({ "id": owner.id }))
            .await
            .map_err(|error| onto(error, "owner"))?;
        return Ok(Some(owner.id));
    }
    let login = text(params.login.as_deref());
    if params.password().is_none() {
        return Ok(None);
    }
    let Some(login) = login else {
        return Err(KeelError::validation(LOGIN_REQUIRED).field("login"));
    };
    if !plain(&login, LOGIN_MAX) {
        return Err(KeelError::validation(NAME_ERROR)
            .field("login")
            .param("name", login.as_str())
            .param("max", LOGIN_MAX));
    }
    let made = call
        .invoke(
            PRINCIPAL_CREATE,
            json!({ "login": login, "level": USER_LEVEL, "account": account }),
        )
        .await
        .map_err(|error| renamed(error, &[("account", "login"), ("level", "login")]))?;
    id_in(&made, "id", PRINCIPAL_CREATE).map(Some)
}

fn refuse_without_sign_in(call: &Call<UserEdit>) -> Result<()> {
    let params = call.params();
    let proposed = Proposed::of(call)?;
    let typed = [
        ("email", text(params.email.as_deref()).is_some()),
        (
            CERTIFICATES.0,
            params.certificates == Some(true) && !proposed.certificates,
        ),
        (
            API_TOKENS.0,
            params.api_tokens == Some(true) && !proposed.api_tokens,
        ),
    ];
    match typed.into_iter().find(|(_, typed)| *typed) {
        Some((field, _)) => Err(KeelError::validation(NO_SIGN_IN).field(field)),
        None => Ok(()),
    }
}

async fn address(call: &Call<UserEdit>, principal: Id) -> Result<()> {
    let Some(email) = text(call.params().email.as_deref()) else {
        return Ok(());
    };
    let known = call
        .require::<dyn AddressSource>()?
        .email(principal, call.tx()?)
        .await?;
    if known.is_some_and(|known| known.value == email) {
        return Ok(());
    }
    call.invoke(
        ADDRESS_SET,
        json!({ "principal": principal, "value": email }),
    )
    .await
    .map_err(|error| renamed(error, &[("value", "email"), ("principal", "email")]))?;
    Ok(())
}

async fn owner_of<P>(call: &Call<P>, account: Id, db: &Db) -> Result<Option<Principal>> {
    let mut candidates: Vec<Principal> = call
        .require::<dyn PrincipalSource>()?
        .of_account(account, db)
        .await?
        .into_iter()
        .filter(|principal| principal.role == OWNER_ROLE && principal.level == Level::User)
        .collect();
    if candidates.len() != 1 {
        return Ok(None);
    }
    let only = candidates.remove(0);
    let linked = user::Entity::find()
        .filter(user::Column::PrincipalId.eq(only.id.to_string()))
        .one(db)
        .await?;
    Ok(linked.is_none().then_some(only))
}

fn account_of(row: &user::Model) -> Result<Id> {
    row.account_id.parse().map_err(|_| {
        KeelError::internal("hosting.user.error.account").param("account", row.account_id.as_str())
    })
}

pub(crate) fn values(offered: Arc<Offered>) -> FunctionDef {
    function::<Pick, Values>(VALUES)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .owned::<user::Entity>()
        .handler(move |call: Call<Pick>| {
            let offered = Arc::clone(&offered);
            async move { read(&call, &offered).await }
        })
}

async fn read(call: &Call<Pick>, offered: &Offered) -> Result<Values> {
    let db = call.db();
    let row = user::Entity::find_by_id(call.params().id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
    let account = account_of(&row)?;
    let naming = call.require::<dyn HostNaming>()?.naming().await;
    let mut values = Values {
        id: row.id.clone(),
        name: row.name.clone(),
        home: Some(
            row.home
                .clone()
                .unwrap_or_else(|| hint::home_path(&naming, &row.name)),
        ),
        home_hint: user::uncompared(&row)
            .then(|| hint::not_found_yet(call))
            .transpose()?,
        shell: row.shell,
        state: row.state.clone(),
        full_name: row.full_name.clone(),
        comment: row.comment.clone(),
        sign_in: row.principal_id.is_some(),
        owner: false,
        login: None,
        login_hint: None,
        password_set: None,
        email: None,
        certificates: None,
        api_tokens: None,
        email_hint: None,
        new_password_hint: None,
        owner_login: None,
        owner_hint: None,
        limits: LimitValues::default(),
        hints: LimitHints::default(),
    };
    if call.principal().level < Level::Reseller {
        return Ok(values);
    }
    let linked = match row.principal_id.as_deref() {
        Some(linked) => {
            let id = linked.parse().map_err(|_| {
                KeelError::internal("hosting.user.error.principal_id").param("principal", linked)
            })?;
            Some(principal_of(call, id, db).await?)
        }
        None => None,
    };
    match &linked {
        Some(principal) => {
            values.owner = true;
            values.login = Some(principal.login.clone());
            values.login_hint = Some(hint::login_fixed(call)?);
            values.password_set = hint::password_set(call, principal.id).await?;
            values.certificates = Some(holds(call, principal, CERTIFICATES.1)?);
            values.api_tokens = Some(holds(call, principal, API_TOKENS.1)?);
            if call.principal().level >= Level::Admin {
                let address = call
                    .require::<dyn AddressSource>()?
                    .email(principal.id, db)
                    .await?;
                values.email_hint = address
                    .as_ref()
                    .map(|address| hint::email_standing(call, address.verified))
                    .transpose()?;
                values.email = address.map(|address| address.value);
            }
        }
        None => {
            let bare = row
                .name
                .strip_prefix(naming.prefix.as_str())
                .or_else(|| row.name.strip_prefix(STRICT_PREFIX))
                .unwrap_or(&row.name);
            values.login = Some(bare.to_owned());
            let proposed = Proposed::of(call)?;
            values.certificates = Some(proposed.certificates);
            values.api_tokens = Some(proposed.api_tokens);
            if let Some(owner) = owner_of(call, account, db).await? {
                values.owner_hint = Some(hint::owner_login(call, &owner.login)?);
                values.owner_login = Some(owner.login);
            }
        }
    }
    values.new_password_hint = hint::min_length(call).await?;
    values.limits = LimitValues::of(offered.in_force(call, account, db).await?);
    values.hints = offered.used(call, account, db).await?;
    Ok(values)
}

#[cfg(test)]
mod tests {
    use keel::types::Context;

    use super::*;

    #[test]
    fn the_existing_login_is_offered_only_while_there_is_one_to_link() {
        let descriptor = edit(Arc::new(Offered::default()))
            .descriptor()
            .expect("the descriptor compiles");
        let ui = descriptor.ui.expect("a form");
        let show_if = ui.fields["owner"].show_if.as_ref().expect("a condition");
        let shown = |values: Value| {
            let fields = values.as_object().expect("an object").clone();
            show_if
                .eval(&Context {
                    fields,
                    ..Context::default()
                })
                .expect("evaluates")
        };
        assert!(shown(json!({ "owner": false, "ownerLogin": "a1" })));
        assert!(!shown(json!({ "owner": true, "ownerLogin": null })));
        assert!(!shown(json!({ "owner": false, "ownerLogin": null })));
    }

    fn page_shown(id: &str, level: &str, owner: bool, owner_login: Option<&str>) -> bool {
        let descriptor = edit(Arc::new(Offered::default()))
            .descriptor()
            .expect("the descriptor compiles");
        let ui = descriptor.ui.expect("a form");
        let page = ui
            .pages
            .iter()
            .find(|page| page.id == id)
            .expect("the page");
        let show_if = page.show_if.as_ref().expect("a condition");
        let context: Context = keel::sdk::serde_json::from_value(json!({
            "fields": { "owner": owner, "ownerLogin": owner_login },
            "principal": { "level": level }
        }))
        .expect("a context");
        show_if.eval(&context).expect("evaluates")
    }

    #[test]
    fn the_access_page_is_shown_to_those_who_have_a_field_on_it() {
        let shown = |level, owner, owner_login| page_shown("access", level, owner, owner_login);
        assert!(!shown("user", false, Some("a1")));
        assert!(shown("reseller", false, Some("a1")));
        assert!(!shown("reseller", true, Some("a1")));
        assert!(shown("reseller", true, None));
        assert!(shown("admin", true, Some("a1")));
        assert!(shown("owner", true, Some("a1")));
    }

    #[test]
    fn the_password_and_limits_pages_are_shown_from_the_level_of_the_reseller() {
        for page in ["password", "limits"] {
            for owner in [false, true] {
                let shown = |level| page_shown(page, level, owner, Some("a1"));
                assert!(!shown("user"), "{page} {owner}");
                assert!(shown("reseller"), "{page} {owner}");
                assert!(shown("admin"), "{page} {owner}");
                assert!(shown("owner"), "{page} {owner}");
            }
        }
    }
}
