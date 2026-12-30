use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::ServerAddresses;
use keel::sdk::system::Texts;
use keel_containers_publish::api::Websites;

use crate::READ;
use crate::access::Asker;
use crate::install::UNKNOWN_APP;
use crate::machine::{Machine, ready};
use crate::manifest::{App, Category, FieldKind};
use crate::place::Taken;
use crate::shelf::{Limit, Shelf};
use crate::words::Message;

const CATALOG: &str = "containers.app.catalog";
const DEFAULTS: &str = "containers.app.defaults";
const NO_USER: &str = "containers.app.error.no_user";
const USERS_MAX: u32 = 100;
const APP_MAX: usize = 63;

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppNothing")]
struct Nothing {}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppChoice")]
struct Chosen {
    #[schemars(length(min = 1, max = APP_MAX))]
    app: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppOffer",
    rename_all = "camelCase"
)]
struct Offer {
    id: String,
    name: String,
    version: String,
    revision: u32,
    category: &'static str,
    website: String,
    license: String,
    memory: Memory,
    limits: Vec<Limit>,
    disk: u64,
    fields: Vec<Field>,
    fits: bool,
    why_not: Option<Message>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppMemory")]
struct Memory {
    least: u64,
    advised: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ContainersAppField")]
struct Field {
    name: String,
    kind: &'static str,
    max: Option<u16>,
    default: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersAppDefaults",
    rename_all = "camelCase"
)]
struct Defaults {
    user: Option<String>,
    users: Vec<Choice>,
    name: Option<String>,
    lets_encrypt: bool,
    dns_offered: bool,
    ip: Option<String>,
    warnings: Vec<Message>,
    blockers: Vec<Message>,
}

impl Offer {
    fn of(app: &App, limits: &[Limit], why_not: Option<Message>) -> Self {
        Self {
            id: app.id.clone(),
            name: app.name.clone(),
            version: app.version.clone(),
            revision: app.revision,
            category: match app.category {
                Category::Site => "site",
                Category::Files => "files",
                Category::Code => "code",
            },
            website: app.website.clone(),
            license: app.license.clone(),
            memory: Memory {
                least: app.memory.least,
                advised: app.memory.advised,
            },
            limits: limits.to_vec(),
            disk: app.disk,
            fields: app
                .fields
                .iter()
                .map(|field| Field {
                    name: field.name.clone(),
                    kind: match field.kind {
                        FieldKind::Text => "text",
                        FieldKind::Login => "login",
                        FieldKind::Email => "email",
                    },
                    max: field.max,
                    default: field.default.clone(),
                })
                .collect(),
            fits: why_not.is_none(),
            why_not,
        }
    }
}

pub(crate) fn catalog(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Nothing, Vec<Offer>>(CATALOG)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(move |call: Call<Nothing>| {
            let shelf = Arc::clone(&shelf);
            async move {
                let texts = call.require::<dyn Texts>()?;
                let machine = Machine::of(&call).await;
                let lang = call.principal().lang.as_str();
                let why_not = |app: &App| {
                    let error = match &machine {
                        Ok(machine) => machine.fits(app.memory).err(),
                        Err(error) => return Some(Message::told(error, texts.as_ref(), lang)),
                    };
                    error.map(|error| Message::told(&error, texts.as_ref(), lang))
                };
                let apps = shelf.apps().iter();
                let offer = |app: &App| Offer::of(app, shelf.limits(&app.id), why_not(app));
                Ok(apps.map(offer).collect())
            }
        })
}

pub(crate) fn defaults(shelf: &Arc<Shelf>) -> FunctionDef {
    let shelf = Arc::clone(shelf);
    function::<Chosen, Defaults>(DEFAULTS)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(move |call: Call<Chosen>| {
            let shelf = Arc::clone(&shelf);
            async move { propose(&call, &shelf).await }
        })
}

async fn propose(call: &Call<Chosen>, shelf: &Shelf) -> Result<Defaults> {
    let wanted = call.params().app.as_str();
    let app = shelf
        .find(wanted)
        .ok_or_else(|| KeelError::not_found(UNKNOWN_APP).param("app", wanted))?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let told = |error: &KeelError| Message::told(error, texts.as_ref(), lang);
    let websites = call.require::<dyn Websites>()?;
    let asker = Asker::of(call)?;
    let main = call.require::<dyn ServerAddresses>()?;
    let main = main.main_v4(call.db()).await?;
    let mut shown = Defaults {
        user: None,
        users: Vec::new(),
        name: None,
        lets_encrypt: asker.may_certify().is_ok(),
        dns_offered: asker.may_record(websites.as_ref()).is_ok(),
        ip: main.map(|main| main.to_string()),
        warnings: Vec::new(),
        blockers: Vec::new(),
    };
    let volumes = match Machine::of(call).await {
        Ok(machine) => {
            match machine.fits(app.memory) {
                Ok(()) => shown
                    .warnings
                    .extend(machine.is_tight(app.memory).as_ref().map(told)),
                Err(error) => shown.blockers.push(told(&error)),
            }
            machine.names()
        }
        Err(error) => {
            shown.blockers.push(told(&error));
            BTreeSet::new()
        }
    };
    if let Err(error) = asker.may_install(websites.as_ref()) {
        shown.blockers.push(told(&error));
        return Ok(shown);
    }
    let query = OptionsQuery {
        limit: USERS_MAX,
        ..OptionsQuery::default()
    };
    let users = websites.users(&asker, &query).await?;
    match users.data.as_slice() {
        [] => shown.blockers.push(told(&KeelError::conflict(NO_USER))),
        [only] if !users.more => shown.user = Some(only.value.clone()),
        _ => {}
    }
    shown.users = users.data;
    if let Ok(server) = ready(call).await {
        let taken = Taken::on(call, &server.id, &volumes).await?;
        shown.name = Some(taken.free_name(app)?);
    }
    Ok(shown)
}
