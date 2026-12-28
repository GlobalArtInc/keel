use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
};
use keel::sdk::system::Caller;
use keel_containers_core::api::{Subject, ports_beside, subject, subject_named};
use keel_containers_servers::api::{Server, Servers, Unfit};

use crate::api::{
    Addresses, Asking, DELETED, Deed, Forgetting, HOSTING_OFF, Wanted, Website, Websites, Withdrawn,
};
use crate::asker::Asker;
use crate::entity::{ACTIVE, origin, publication};
use crate::held::keep_port;
use crate::keeper::{Rows, confirmed_gone, is_resting};
use crate::{MANAGE, READ, choices, port};

pub(crate) const CREATE: &str = "containers.publication.create";
pub(crate) const EDIT: &str = "containers.publication.edit";
pub(crate) const DELETE: &str = "containers.publication.delete";
const DEFAULTS: &str = "containers.publication.defaults";
const GET: &str = "containers.publication.get";
const ADDRESSES: &str = "host.address.options";

pub(crate) const NOT_FOUND: &str = "keel.error.not_found";
const FOREIGN: &str = "containers.publication.error.foreign";
const CHANGED_OUTSIDE: &str = "containers.publication.error.changed";
const ADDRESS_UNCONFIRMED: &str = "containers.publication.error.address_unconfirmed";
const ADDRESS_CHANGED: &str = "containers.publication.error.address_changed";
const PANEL_UNKNOWN: &str = "containers.publication.error.panel_unknown";
const LEAVING: &str = "containers.publication.error.leaving";
const IN_PROGRESS: &str = "containers.failed.in_progress";
const GONE: &str = "containers.publication.error.gone";
const PUBLISHED: &str = "containers.publication.error.published";
pub(crate) const PORT_LEAVING: &str = "containers.publication.error.port_leaving";
const PORT_TCP: &str = "containers.publication.error.port_tcp";
const PORT_MISSING: &str = "containers.publication.error.port_missing";
const PORT_ADDRESS: &str = "containers.publication.error.port_address";
const PORT_TAKEN: &str = "containers.refusal.port_taken";
const NO_ADDRESS: &str = "containers.publication.error.address";
const NO_USER: &str = "containers.publication.hint.no_user";

const CREATED: &str = "containers.publication.created";
const CHANGED: &str = "containers.publication.changed";

const FIELD_CONTAINER: &str = "container";
const FIELD_PORT: &str = "port";
const FIELD_IP: &str = "ip";
const FIELD_IP6: &str = "ip6";
const FIELD_RECORD: &str = "dnsRecord";
const ID_MAX: usize = 64;
const DOMAIN_MAX: usize = 253;
const ALIASES_MAX: usize = 50;
const PORT_TEXT_MAX: usize = 16;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPublicationCreate",
    rename_all = "camelCase"
)]
struct NewPublication {
    #[schemars(length(min = 1, max = ID_MAX), extend("x-keel" = json!({ "options": choices::CONTAINERS })))]
    container: String,
    #[schemars(length(min = 3, max = DOMAIN_MAX), extend("x-keel" = json!({ "check": "domain" }), "x-ui" = json!({ "help": "containers.publication.hint.domain" })))]
    domain: String,
    #[serde(default)]
    #[schemars(length(max = ALIASES_MAX), extend("x-keel" = json!({ "check": "domain" }), "x-ui" = json!({ "control": "tags", "help": "containers.publication.hint.aliases" })))]
    aliases: Vec<String>,
    #[schemars(length(min = 1, max = PORT_TEXT_MAX), extend("x-keel" = json!({ "options": choices::PORTS })))]
    port: String,
    #[schemars(extend("x-keel" = json!({ "options": choices::USERS }), "x-ui" = json!({ "help": "containers.publication.hint.user" })))]
    user: Id,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "containers.publication.caption.lets_encrypt", "help": "containers.publication.hint.lets_encrypt" })))]
    lets_encrypt: bool,
    #[serde(default)]
    #[schemars(extend("x-ui" = json!({ "control": "checkbox", "caption": "containers.publication.caption.dns_record", "help": "containers.publication.hint.dns_record" })))]
    dns_record: bool,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv4", "options": ADDRESSES }), "x-ui" = json!({ "control": "select", "help": "containers.publication.hint.ip" })))]
    ip: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "check": "ipv6" }), "x-ui" = json!({ "help": "containers.publication.hint.ip6" })))]
    ip6: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dns_offered: Option<bool>,
}

impl NewPublication {
    fn record(&self) -> Result<Option<Addresses>> {
        if !self.dns_record {
            return Ok(None);
        }
        if self.ip.is_none() && self.ip6.is_none() {
            return Err(KeelError::validation(NO_ADDRESS).field(FIELD_IP));
        }
        Ok(Some(Addresses {
            ip: self.ip.clone(),
            ip6: self.ip6.clone(),
        }))
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPublicationEdit")]
struct Moved {
    id: Id,
    #[schemars(length(min = 1, max = PORT_TEXT_MAX), extend("x-keel" = json!({ "options": choices::PORTS })))]
    port: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPublicationPick")]
pub(crate) struct Pick {
    pub(crate) id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPublicationNothing")]
pub(crate) struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPublicationDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    user: Option<String>,
    lets_encrypt: bool,
    dns_offered: bool,
    ip: Option<String>,
    no_user: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersPublication")]
struct Shown {
    id: String,
    port: String,
    domain: String,
}

impl From<publication::Model> for Shown {
    fn from(row: publication::Model) -> Self {
        Self {
            port: port::shown(port::number(row.port)),
            id: row.id,
            domain: row.domain,
        }
    }
}

pub(crate) struct Opening {
    pub(crate) port: u16,
    pub(crate) target: String,
}

pub(crate) fn create() -> FunctionDef {
    function::<NewPublication, Shown>(CREATE)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .unowned()
        .ui(Form::new("containers.publication.create.title")
            .read(DEFAULTS)
            .submit("containers.publication.create.submit")
            .page(
                "website",
                [FIELD_CONTAINER, "domain", "aliases", FIELD_PORT],
            )
            .page("hosting", ["user", "letsEncrypt"])
            .hint_from("noUser")
            .page("dns", [FIELD_RECORD, FIELD_IP, FIELD_IP6])
            .show_if("dnsOffered")
            .field(FIELD_CONTAINER)
            .readonly_if("$screen.params.container")
            .field(FIELD_IP)
            .show_if(FIELD_RECORD)
            .field(FIELD_IP6)
            .show_if(FIELD_RECORD))
        .handler(|call: Call<NewPublication>| async move { publish(&call).await.map(Shown::from) })
}

async fn publish(call: &Call<NewPublication>) -> Result<publication::Model> {
    let params = call.params();
    let record = params.record()?;
    let tx = call.tx()?;
    let seen = subject(call, &params.container).await?;
    hold(call, &seen.server).await?;
    let found = subject(call, &params.container).await?;
    let opening = opening(call, &found, &params.port, FIELD_CONTAINER).await?;
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    let before = on_port(tx, &found.server, &found.name, opening.port).await?;
    if let Some(row) = &before {
        if row.is_leaving() {
            vacant(websites.as_ref(), &asker, row).await?;
        } else if row.user_id != params.user.to_string()
            || !row.domain.eq_ignore_ascii_case(&params.domain)
        {
            return Err(published(row));
        }
    }
    let id = before
        .as_ref()
        .map_or_else(|| Id::generate().to_string(), |row| row.id.clone());
    let Website {
        id: site,
        account,
        user,
        domain,
    } = websites
        .publish(
            &asker,
            Wanted {
                user: params.user,
                domain: params.domain.clone(),
                aliases: params.aliases.clone(),
                target: opening.target.clone(),
                origin: origin(&id),
                record,
                lets_encrypt: params.lets_encrypt,
            },
        )
        .await?;
    let now = call.require::<dyn Clock>()?.now();
    if let Some(row) = before.as_ref().filter(|row| is_resting(row, now)) {
        keep_port(tx, row, &found.name, &opening.target, now).await?;
    }
    let is_new = before.is_none();
    let row = publication::ActiveModel {
        id: Set(id),
        server_id: Set(found.server),
        container: Set(Some(found.name)),
        container_id: Set(Some(found.id)),
        stack_id: Set(None),
        service: Set(None),
        port: Set(i32::from(opening.port)),
        domain: Set(domain),
        site_id: Set(site),
        account_id: Set(account),
        user_id: Set(user),
        target: Set(opening.target),
        state: Set(ACTIVE.to_owned()),
        reason: Set(None),
        gone_at: Set(None),
        created_at: Set(before
            .filter(|row| !row.is_leaving())
            .map_or(now, |row| row.created_at)),
        updated_at: Set(now),
    };
    let row = if is_new {
        row.insert(tx).await?
    } else {
        row.update(tx).await?
    };
    call.emit(CREATED, &json!({}))?;
    Ok(row)
}

pub(crate) fn defaults() -> FunctionDef {
    function::<Nothing, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let websites = call.require::<dyn Websites>()?;
            let asker = Asker::of(&call)?;
            let query = OptionsQuery {
                limit: 2,
                ..OptionsQuery::default()
            };
            let users = websites.users(&asker, &query).await?;
            let missing = if websites.is_here() {
                NO_USER
            } else {
                HOSTING_OFF
            };
            let main = call
                .require::<dyn ServerAddresses>()?
                .main_v4(call.db())
                .await?;
            Ok(Defaults {
                ip: main.map(|main| main.to_string()),
                no_user: users.data.is_empty().then(|| asker.say(missing, json!({}))),
                user: match users.data.as_slice() {
                    [only] if !users.more => Some(only.value.clone()),
                    _ => None,
                },
                lets_encrypt: true,
                dns_offered: websites.may(&asker, Deed::Record),
            })
        })
}

pub(crate) fn edit() -> FunctionDef {
    function::<Moved, Shown>(EDIT)
        .kind(Kind::Form)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .ui(Form::new("containers.publication.edit.title")
            .read(GET)
            .page("port", [FIELD_PORT])
            .note("containers.publication.note.edit"))
        .handler(|call: Call<Moved>| async move { retarget(&call).await.map(Shown::from) })
}

async fn retarget(call: &Call<Moved>) -> Result<publication::Model> {
    let tx = call.tx()?;
    let row = held(call, &call.params().id).await?;
    if row.is_leaving() {
        return Err(KeelError::not_found(NOT_FOUND));
    }
    let name = row.container.as_deref().unwrap_or_default();
    let found = subject_named(call, &row.server_id, name)
        .await?
        .ok_or_else(|| KeelError::conflict(GONE).param("name", name))?;
    let opening = opening(call, &found, &call.params().port, FIELD_PORT).await?;
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    if let Some(other) = on_port(tx, &row.server_id, name, opening.port).await?
        && other.id != row.id
    {
        if !other.is_leaving() {
            return Err(published(&other));
        }
        vacant(websites.as_ref(), &asker, &other).await?;
        let now = call.require::<dyn Clock>()?.now();
        if is_resting(&other, now) {
            keep_port(tx, &other, name, &opening.target, now).await?;
        }
        publication::Entity::delete_by_id(other.id).exec(tx).await?;
    }
    lead(call, websites.as_ref(), &asker, row, found, opening).await
}

pub(crate) async fn lead<P>(
    call: &Call<P>,
    websites: &dyn Websites,
    asking: &dyn Asking,
    row: publication::Model,
    found: Subject,
    to: Opening,
) -> Result<publication::Model> {
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    websites
        .retarget(asking, &row.site_id, &row.origin(), &to.target)
        .await?;
    keep_port(tx, &row, &found.name, &to.target, now).await?;
    let row = publication::ActiveModel {
        id: Set(row.id),
        container_id: Set(Some(found.id)),
        port: Set(i32::from(to.port)),
        target: Set(to.target),
        state: Set(ACTIVE.to_owned()),
        reason: Set(None),
        updated_at: Set(now),
        ..Default::default()
    }
    .update(tx)
    .await?;
    call.emit(CHANGED, &json!({}))?;
    Ok(row)
}

pub(crate) fn get() -> FunctionDef {
    function::<Pick, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            by_id(call.db(), &call.params().id).await.map(Shown::from)
        })
}

pub(crate) fn delete() -> FunctionDef {
    function::<Pick, Shown>(DELETE)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .key("id")
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let row = held(&call, &call.params().id).await?;
            if row.gone_at.is_some() {
                return Err(KeelError::not_found(NOT_FOUND));
            }
            let asker = Asker::of(&call)?;
            let websites = call.require::<dyn Websites>()?;
            withdraw(&call, websites.as_ref(), &asker, &row).await?;
            Ok(Shown::from(row))
        })
}

pub(crate) async fn withdraw<P>(
    call: &Call<P>,
    websites: &dyn Websites,
    asking: &dyn Asking,
    row: &publication::Model,
) -> Result<()> {
    let withdrawn = websites
        .unpublish(asking, &row.site_id, &row.origin())
        .await?;
    let tx = call.tx()?;
    let now = call.require::<dyn Clock>()?.now();
    let sites = [row.site_id.clone()];
    Rows.leave(tx, &sites, now).await?;
    if withdrawn == Withdrawn::Gone {
        Rows.gone(tx, &sites, now).await?;
    }
    call.emit(DELETED, &json!({}))
}

pub(crate) async fn hold<P>(call: &Call<P>, server: &str) -> Result<()> {
    if call
        .require::<dyn Servers>()?
        .lock(call.tx()?, server)
        .await?
    {
        Ok(())
    } else {
        Err(KeelError::not_found(NOT_FOUND))
    }
}

pub(crate) async fn held<P>(call: &Call<P>, id: &Id) -> Result<publication::Model> {
    let tx = call.tx()?;
    let seen = stored(tx, id).await?;
    hold(call, &seen.server_id).await?;
    publication::Entity::find_by_id(id.to_string())
        .lock_exclusive()
        .one(tx)
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))
}

pub(crate) async fn by_id(db: &Db, id: &Id) -> Result<publication::Model> {
    let row = stored(db, id).await?;
    if row.is_leaving() {
        return Err(KeelError::not_found(NOT_FOUND));
    }
    Ok(row)
}

async fn stored(db: &Db, id: &Id) -> Result<publication::Model> {
    publication::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))
}

async fn on_port(
    tx: &Db,
    server: &str,
    container: &str,
    port: u16,
) -> Result<Option<publication::Model>> {
    Ok(publication::Entity::find()
        .filter(publication::Column::ServerId.eq(server))
        .filter(publication::Column::Container.eq(container))
        .filter(publication::Column::Port.eq(i32::from(port)))
        .lock_exclusive()
        .one(tx)
        .await?)
}

async fn vacant(
    websites: &dyn Websites,
    asking: &dyn Asking,
    row: &publication::Model,
) -> Result<()> {
    if !websites.is_here() {
        return Err(KeelError::conflict(HOSTING_OFF));
    }
    let gone = confirmed_gone(websites, asking, std::slice::from_ref(row)).await?;
    if gone.contains(&row.site_id) {
        Ok(())
    } else {
        Err(on_row(PORT_LEAVING, row))
    }
}

fn published(row: &publication::Model) -> KeelError {
    on_row(PUBLISHED, row)
}

fn on_row(key: &str, row: &publication::Model) -> KeelError {
    KeelError::conflict(key)
        .field(FIELD_PORT)
        .param("port", port::shown(port::number(row.port)))
        .param("domain", row.domain.as_str())
}

async fn opening<P>(
    call: &Call<P>,
    found: &Subject,
    asked: &str,
    told_on: &str,
) -> Result<Opening> {
    let refused = |key: &str| {
        KeelError::conflict(key)
            .field(told_on)
            .param("name", found.name.as_str())
    };
    if found.is_changed {
        return Err(refused(CHANGED_OUTSIDE));
    }
    if !found.is_own {
        return Err(refused(FOREIGN));
    }
    if found.is_leaving {
        return Err(refused(LEAVING));
    }
    if found.is_busy {
        return Err(refused(IN_PROGRESS));
    }
    let server = server_of(call, &found.server).await?;
    let on_port = |key: &str| {
        KeelError::validation(key)
            .field(FIELD_PORT)
            .param("port", asked)
    };
    let port = port::inside(asked).ok_or_else(|| on_port(PORT_TCP))?;
    let best = port::tcp(&found.ports, &server)
        .remove(&port)
        .ok_or_else(|| on_port(PORT_MISSING))?
        .map_err(|unfit| match unfit {
            Unfit::Elsewhere(address) => {
                on_port(key_of(unfit)).param("address", address.to_string())
            }
            Unfit::Unconfirmed | Unfit::Changed | Unfit::PanelUnknown => refused(key_of(unfit)),
        })?;
    let websites = call.require::<dyn Websites>()?;
    let caller = call.require::<dyn Caller>()?;
    let targets = port::targets(&found.ports, port, &server);
    let mut fit = port::all_admitted(websites.as_ref(), caller.as_ref(), targets).await?;
    if fit.is_empty() {
        fit.push(best);
    }
    let best = fit[0].clone();
    if found.is_running {
        return Ok(Opening { port, target: best });
    }
    let beside = ports_beside(call, &server, &found.name).await?;
    let Some(target) = port::first_free(fit, &beside)? else {
        let number = port::on_server(&best)?;
        return Err(KeelError::conflict(PORT_TAKEN)
            .field(FIELD_PORT)
            .param("port", number.to_string()));
    };
    Ok(Opening { port, target })
}

pub(crate) fn key_of(unfit: Unfit) -> &'static str {
    match unfit {
        Unfit::Unconfirmed => ADDRESS_UNCONFIRMED,
        Unfit::Changed => ADDRESS_CHANGED,
        Unfit::PanelUnknown => PANEL_UNKNOWN,
        Unfit::Elsewhere(_) => PORT_ADDRESS,
    }
}

pub(crate) async fn server_of<P>(call: &Call<P>, server: &str) -> Result<Server> {
    call.require::<dyn Servers>()?
        .get(call.db(), server)
        .await?
        .ok_or_else(|| KeelError::not_found(NOT_FOUND))
}
