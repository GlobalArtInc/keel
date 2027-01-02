use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ActiveModelTrait, Set};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::types::{Check, TaskLink};
use keel_containers_publish::api::{USER_GONE, Websites};
use keel_containers_servers::api::Servers;

use crate::access::{Asker, of_the_installation};
use crate::entity::{INSTALLING, Options, PREPARE, app};
use crate::kept::sealed;
use crate::machine::{Machine, ready};
use crate::place::{Taken, taken_domain};
use crate::shelf::Shelf;
use crate::task::enqueue;
use crate::{CHANGED, MANAGE, fields, secrets};

pub(crate) const INSTALL: &str = "containers.app.install";
pub(crate) const TASK: &str = "containers.app.task.install";
pub(crate) const UNKNOWN_APP: &str = "containers.app.error.unknown_app";
const NOT_SEEN: &str = "containers.app.error.no_answer";
const DOMAIN_WRONG: &str = "containers.app.error.domain";
const NO_ADDRESS: &str = "containers.app.error.address";
const ADDRESSES: &str = "host.address.options";
const USERS: &str = "containers.publication.users";
const APP_MAX: usize = 63;
const NAME_MAX: usize = 40;
const DOMAIN_MAX: usize = 253;
const FIELDS_MAX: usize = 16;

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppInstall",
    rename_all = "camelCase"
)]
struct Wanted {
    #[schemars(length(min = 1, max = APP_MAX))]
    app: String,
    #[schemars(length(min = 3, max = DOMAIN_MAX), extend("x-keel" = json!({ "check": "domain" })))]
    domain: String,
    #[schemars(extend("x-keel" = json!({ "options": USERS })))]
    user: Id,
    #[serde(default)]
    #[schemars(length(max = NAME_MAX))]
    name: Option<String>,
    #[serde(default)]
    #[schemars(extend("maxProperties" = FIELDS_MAX))]
    fields: BTreeMap<String, String>,
    #[serde(default = "is_wanted")]
    lets_encrypt: bool,
    #[serde(default)]
    dns_record: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv4", "options": ADDRESSES })))]
    ip: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv6" })))]
    ip6: Option<String>,
    #[serde(default)]
    #[schemars(skip)]
    seen: Option<Machine>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppBegun")]
struct Begun {
    id: String,
    name: String,
    url: String,
    task: TaskLink,
}

fn is_wanted() -> bool {
    true
}

pub(crate) fn install(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Wanted, Begun>(INSTALL)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .audit_result()
        .handler(move |call: Call<Wanted>| {
            let shelf = Arc::clone(&shelf);
            async move { begin(&call, &shelf).await }
        })
}

async fn begin(call: &Call<Wanted>, shelf: &Shelf) -> Result<Begun> {
    let wanted = call.params();
    let app = shelf
        .find(&wanted.app)
        .ok_or_else(|| KeelError::not_found(UNKNOWN_APP).param("app", wanted.app.as_str()))?;
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    asker.may_install(websites.as_ref())?;
    if wanted.lets_encrypt {
        asker.may_certify()?;
    }
    if wanted.dns_record {
        asker.may_record(websites.as_ref())?;
        if wanted.ip.is_none() && wanted.ip6.is_none() {
            return Err(KeelError::validation(NO_ADDRESS).field("ip"));
        }
    }
    let server = ready(call).await?;
    let seen = wanted
        .seen
        .as_ref()
        .ok_or_else(|| KeelError::unavailable(NOT_SEEN))?;
    seen.fits(app.memory)?;
    let filled = fields::fill(app, &wanted.fields)?;
    let domain = wanted.domain.trim().to_ascii_lowercase();
    if !Check::Domain.matches(&domain) {
        return Err(KeelError::validation(DOMAIN_WRONG).field("domain"));
    }
    let user_name = user_name(websites.as_ref(), &asker, wanted.user).await?;

    let tx = call.tx()?;
    if !call.require::<dyn Servers>()?.lock(tx, &server.id).await? {
        return Err(KeelError::conflict(crate::machine::NOT_READY));
    }
    let taken = Taken::on(call, &server.id, &seen.names()).await?;
    taken.domain(&domain)?;
    if !websites.vacant(&asker, &domain).await? {
        return Err(taken_domain(&domain));
    }
    let name = taken.name(app, wanted.name.as_deref())?;
    let port = taken.port()?;
    let cipher = call.require::<dyn SecretCipher>()?;
    let made = secrets::make(app, cipher.as_ref())?;
    let images = app.images().map_err(|error| broken_app(&app.id, error))?;
    let options = Options {
        fields: filled.values,
        user: wanted.user,
        lets_encrypt: wanted.lets_encrypt,
        dns_record: wanted.dns_record,
        ip: wanted.ip.clone(),
        ip6: wanted.ip6.clone(),
        attempts: 1,
        ordered: None,
        started: false,
        by_hand: false,
        images,
        volumes: Vec::new(),
        errand: None,
        clearing: false,
        removal: None,
        cut: false,
        opens: Vec::new(),
        kept_at: None,
    };

    let id = Id::generate().to_string();
    let rights = of_the_installation(&options);
    let task = enqueue(call, &id, &name, TASK, &rights).await?;
    let now = call.require::<dyn Clock>()?.now();
    app::ActiveModel {
        id: Set(id.clone()),
        server_id: Set(server.id),
        app: Set(app.id.clone()),
        revision: Set(i32::try_from(app.revision).map_err(|error| broken_app(&app.id, error))?),
        version: Set(app.version.clone()),
        name: Set(name.clone()),
        stack_id: Set(None),
        stack_revision: Set(None),
        domain: Set(domain.clone()),
        user_name: Set(user_name),
        port: Set(i32::from(port)),
        state: Set(INSTALLING.to_owned()),
        step: Set(PREPARE.to_owned()),
        error: Set(None),
        task: Set(Some(task.to_string())),
        options: Set(serde_json::to_value(&options)?),
        admin_login: Set(filled.login),
        admin_sealed: Set(made.admin),
        secrets_sealed: Set(made.secrets),
        description_sealed: Set(sealed(app, cipher.as_ref())?),
        kept_sealed: Set(None),
        setup_done: Set(false),
        installed_at: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(tx)
    .await?;
    call.emit(CHANGED, &json!({ "id": id }))?;
    Ok(Begun {
        url: address(&domain, wanted.lets_encrypt),
        id,
        name,
        task: TaskLink { id: task },
    })
}

pub(crate) fn address(domain: &str, is_secure: bool) -> String {
    let scheme = if is_secure { "https" } else { "http" };
    format!("{scheme}://{domain}")
}

pub(crate) async fn user_name<P: Send + Sync>(
    websites: &dyn Websites,
    asker: &Asker<'_, P>,
    user: Id,
) -> Result<String> {
    let user = user.to_string();
    let query = OptionsQuery {
        limit: 1,
        values: vec![user.clone()],
        ..OptionsQuery::default()
    };
    let found = websites.users(asker, &query).await?;
    let mut found = found.data.into_iter();
    found
        .find(|choice| choice.value == user)
        .map(|choice| choice.label)
        .ok_or_else(|| KeelError::not_found(USER_GONE).field("user"))
}

pub(crate) fn broken_app(
    app: &str,
    error: impl std::error::Error + Send + Sync + 'static,
) -> KeelError {
    KeelError::internal(UNKNOWN_APP)
        .param("app", app)
        .source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalogue_entry_that_cannot_be_used_is_named() {
        let error = broken_app("blog", std::io::Error::other("no such image"));
        assert_eq!(error.params()["app"], "blog");
        assert_eq!(
            keel_testkit::unfilled(include_str!("../i18n/en.json"), error.key(), error.params()),
            Some(Vec::new()),
            "{error:?}"
        );
    }
}
