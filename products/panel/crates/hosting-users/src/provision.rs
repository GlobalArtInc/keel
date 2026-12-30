use keel::prelude::*;
use keel::sdk::system::PermissionCatalogue;

use crate::api::HostNaming;
use crate::form::{
    self, ADDRESS_SET, API_TOKENS, CERTIFICATES, LIMIT_FIELDS, LimitHints, LimitValues, Offered,
    PASSWORD_REQUIRED, PASSWORD_SET, PRINCIPAL_CREATE, Wanted, apply_grants, id_in, onto, present,
    principal_of, renamed, text,
};
use crate::functions::{CREATE, MANAGE, NAME};
use crate::hints as hint;
use crate::user;

pub(crate) const PROVISION: &str = "hosting.user.provision";
const DEFAULTS: &str = "hosting.user.defaults";
const ACCOUNT_MANAGE: &str = "keel.account.manage";
const ACCOUNT_CREATE: &str = "keel.account.create";
const INVITE: &str = "auth.password.invite";
const USER_KIND: &str = "user";
const LINK_ADDRESS: &str = "hosting.user.error.link_address";
const PASSWORD_OR_LINK: &str = "hosting.user.error.password_or_link";
const NOT_HELD: &str = "keel.error.permission";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct UserProvision {
    #[schemars(length(min = 1, max = 32), pattern(NAME), extend("x-ui" = json!({ "help": "hosting.user.hint.login", "helpFrom": "loginHint" })))]
    login: String,
    #[schemars(length(max = 200), extend("x-ui" = json!({ "placeholder": "hosting.user.placeholder.fullName" })))]
    full_name: Option<String>,
    #[schemars(length(min = 3, max = 254), extend("x-keel" = json!({ "level": "admin", "check": "email" }), "x-ui" = json!({ "placeholder": "hosting.user.placeholder.email", "help": "hosting.user.hint.email" })))]
    email: Option<String>,
    #[schemars(length(max = 2000), extend("x-ui" = json!({ "control": "textarea" })))]
    comment: Option<String>,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "help": "hosting.user.hint.password" })))]
    password: Option<Secret>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "admin" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.mailLink", "help": "hosting.user.hint.mailLink", "helpFrom": "mailLinkHint" })))]
    mail_link: bool,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.site" }), "x-ui" = json!({ "helpFrom": "sitesHint" })))]
    sites: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.database" }), "x-ui" = json!({ "helpFrom": "databasesHint" })))]
    databases: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.database" }), "x-ui" = json!({ "helpFrom": "databaseUsersHint" })))]
    database_users: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.ftp" }), "x-ui" = json!({ "helpFrom": "ftpAccountsHint" })))]
    ftp_accounts: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.mail" }), "x-ui" = json!({ "helpFrom": "mailDomainsHint" })))]
    mail_domains: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "hosting.mail" }), "x-ui" = json!({ "helpFrom": "mailboxesHint" })))]
    mailboxes: Option<Option<u64>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<u64>", extend("x-keel" = json!({ "component": "dns" }), "x-ui" = json!({ "helpFrom": "dnsZonesHint" })))]
    dns_zones: Option<Option<u64>>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "level": "admin" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.shell", "help": "hosting.user.hint.shell" })))]
    shell: bool,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-keel" = json!({ "component": "hosting.certificate" }), "x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.certificates" })))]
    certificates: Option<bool>,
    #[serde(default)]
    #[schemars(with = "bool", extend("x-ui" = json!({ "control": "checkbox", "caption": "hosting.user.caption.apiTokens" })))]
    api_tokens: Option<bool>,
    #[schemars(extend("x-keel" = json!({ "level": "reseller", "options": "keel.account.options" })))]
    parent: Option<Id>,
}

impl UserProvision {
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
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingUserDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    shell: bool,
    mail_link: bool,
    #[schemars(extend("x-keel" = json!({ "component": "hosting.certificate" })))]
    certificates: bool,
    api_tokens: bool,
    login_hint: Option<String>,
    mail_link_hint: Option<String>,
    #[serde(flatten)]
    limits: LimitValues,
    #[serde(flatten)]
    hints: LimitHints,
}

pub(crate) fn provision(offered: Arc<Offered>) -> FunctionDef {
    function::<UserProvision, user::Model>(PROVISION)
        .kind(Kind::Form)
        .access(Level::Reseller, ACCOUNT_MANAGE)
        .unowned()
        .ui(Form::new("hosting.user.provision.title")
            .read(DEFAULTS)
            .page("main", ["login", "fullName", "email", "comment", "parent"])
            .page("password", ["password", "mailLink"])
            .field("password")
            .show_if("!mailLink")
            .required_if("!mailLink")
            .page("limits", LIMIT_FIELDS.map(|(field, _)| field))
            .hint("hosting.user.hint.limits")
            .page("access", ["shell", "certificates", "apiTokens"])
            .submit("hosting.user.provision.submit"))
        .handler(move |call: Call<UserProvision>| {
            let offered = Arc::clone(&offered);
            async move { provide(&call, &offered).await }
        })
}

async fn provide(call: &Call<UserProvision>, offered: &Offered) -> Result<user::Model> {
    let params = call.params();
    if !call
        .require::<dyn PermissionCatalogue>()?
        .holds(call.principal(), MANAGE)
    {
        return Err(KeelError::forbidden(NOT_HELD).param("permission", MANAGE));
    }
    let email = text(params.email.as_deref());
    let password = params
        .password
        .as_ref()
        .filter(|password| !password.expose().is_empty());
    match (params.mail_link, password) {
        (true, Some(_)) => {
            return Err(KeelError::validation(PASSWORD_OR_LINK).field("password"));
        }
        (true, None) if email.is_none() => {
            return Err(KeelError::validation(LINK_ADDRESS).field("email"));
        }
        (false, None) => return Err(KeelError::validation(PASSWORD_REQUIRED).field("password")),
        _ => {}
    }
    let created = call
        .invoke(
            ACCOUNT_CREATE,
            json!({ "kind": USER_KIND, "parent": params.parent }),
        )
        .await?;
    let account = id_in(&created, "id", ACCOUNT_CREATE)?;
    let made = call
        .invoke(
            PRINCIPAL_CREATE,
            json!({ "login": params.login, "level": USER_KIND, "account": account }),
        )
        .await
        .map_err(|error| renamed(error, &[("account", "parent")]))?;
    let principal = id_in(&made, "id", PRINCIPAL_CREATE)?;
    if let Some(password) = password {
        call.invoke(
            PASSWORD_SET,
            json!({ "principal": principal, "password": password.expose() }),
        )
        .await
        .map_err(|error| renamed(error, &[("principal", "login")]))?;
    }
    if let Some(email) = &email {
        call.invoke(
            ADDRESS_SET,
            json!({ "principal": principal, "value": email }),
        )
        .await
        .map_err(|error| renamed(error, &[("value", "email"), ("principal", "email")]))?;
    }
    offered.apply(call, account, &params.limits()).await?;
    let target = principal_of(call, principal, call.tx()?).await?;
    apply_grants(call, &target, &params.grants()).await?;
    if params.mail_link {
        call.invoke(INVITE, json!({ "principal": principal }))
            .await
            .map_err(|error| onto(error, "mailLink"))?;
    }
    let mut wanted = json!({
        "name": params.login,
        "account": account,
        "principal": principal,
        "fullName": text(params.full_name.as_deref()),
        "comment": text(params.comment.as_deref()),
    });
    if params.shell {
        wanted["shell"] = json!(true);
    }
    let row = call.invoke(CREATE, wanted).await.map_err(|error| {
        renamed(
            error,
            &[
                ("name", "login"),
                ("account", "parent"),
                ("principal", "login"),
            ],
        )
    })?;
    Ok(keel::sdk::serde_json::from_value(row)?)
}

pub(crate) fn defaults(offered: Arc<Offered>) -> FunctionDef {
    function::<Nothing, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .access(Level::Reseller, ACCOUNT_MANAGE)
        .unowned()
        .handler(move |call: Call<Nothing>| {
            let offered = Arc::clone(&offered);
            async move {
                let caller = call.principal();
                let limits = LimitValues::of(
                    offered
                        .in_force(&call, caller.account_id, call.db())
                        .await?,
                );
                let naming = call.require::<dyn HostNaming>()?.naming().await;
                Ok(Defaults {
                    login_hint: Some(hint::login_rule(&call, &naming)?),
                    mail_link_hint: hint::link_valid(&call).await?,
                    hints: offered.defaults(&call)?,
                    shell: false,
                    mail_link: false,
                    certificates: form::holds(&call, caller, CERTIFICATES.1)?
                        || form::by_default(&call, caller, Level::User, CERTIFICATES.1)?,
                    api_tokens: !form::holds(&call, caller, API_TOKENS.1)?
                        && form::by_default(&call, caller, Level::User, API_TOKENS.1)?,
                    limits,
                })
            }
        })
}
