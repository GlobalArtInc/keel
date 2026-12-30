use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde_json::{self, Map};
use keel::sdk::system::{Installation, Texts};
use keel::sdk::tokio::time::timeout;
use keel::types::{Check, ErrorCode, HomeOffer, HomeOfferItem, TaskLink};
use keel_host::api::{HostExecutor, Origin};
use keel_hosting_users::api::HostingUsers;
use keel_hosting_web::api::{DnsProvider, SiteZone};

use crate::shelf::{APPS, Category, Memory, Reason, Shelved};
use crate::{CATALOG, OFFER, PRODUCT, ZONE};

const CONTAINERS: &str = "containers";
const PRODUCTS: &str = "keel.product.list";
const INSTALLED: &str = "containers.app.list";
const INSTALL_SCREEN: &str = "hosting.app.install";
const DNS: &str = "dns";
const ZONE_READ: &str = "hosting.site.read";
const DOMAIN_MAX: usize = 253;
const PATIENCE: Duration = Duration::from_secs(4);
const MEBIBYTE: u64 = 1024 * 1024;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
enum Containers {
    On,
    Off,
    Enabling,
    Failed,
    Missing,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Catalog {
    containers: Containers,
    task: Option<TaskLink>,
    apps: Vec<Listed>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Listed {
    id: &'static str,
    name: &'static str,
    category: Category,
    version: &'static str,
    website: &'static str,
    license: &'static str,
    memory: Memory,
    disk: u64,
    fits: bool,
    reason: Option<Reason>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Products {
    data: Vec<Product>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
struct Product {
    id: String,
    state: Standing,
    #[serde(default)]
    task_id: Option<Id>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
enum Standing {
    Enabled,
    Disabled,
    Installing,
    Failed,
    Unfinished,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Total {
    total: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct ZoneAsked {
    #[schemars(length(max = DOMAIN_MAX))]
    domain: String,
    user: Id,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Zone {
    zone: Option<String>,
}

pub(crate) fn catalog() -> FunctionDef {
    function::<Nothing, Catalog>(CATALOG)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .ui(ObjectScreen::new("hosting.app.title"))
        .handler(|call: Call<Nothing>| async move {
            let (containers, task) = containers(&call).await?;
            let memory = memory(&call).await?;
            Ok(Catalog {
                containers,
                task,
                apps: APPS.iter().map(|app| listed(app, memory)).collect(),
            })
        })
}

pub(crate) fn offer() -> FunctionDef {
    function::<Nothing, HomeOffer>(OFFER)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move { offered(&call).await })
}

pub(crate) fn zone() -> FunctionDef {
    function::<ZoneAsked, Zone>(ZONE)
        .kind(Kind::Get)
        .access(Level::Admin, ZONE_READ)
        .unowned()
        .handler(|call: Call<ZoneAsked>| async move {
            Ok(Zone {
                zone: held(&call).await?,
            })
        })
}

async fn containers<P: Send + Sync>(call: &Call<P>) -> Result<(Containers, Option<TaskLink>)> {
    let installation = call.require::<Installation>()?;
    if installation
        .products
        .iter()
        .any(|product| product.id == CONTAINERS)
    {
        return Ok((Containers::On, None));
    }
    let answer = call.invoke(PRODUCTS, json!({})).await?;
    let products: Products = serde_json::from_value(answer)?;
    let Some(product) = products
        .data
        .into_iter()
        .find(|product| product.id == CONTAINERS)
    else {
        return Ok((Containers::Missing, None));
    };
    let task = product.task_id.map(|id| TaskLink { id });
    Ok(match product.state {
        Standing::Disabled => (Containers::Off, None),
        Standing::Installing => (Containers::Enabling, task),
        Standing::Failed => (Containers::Failed, task),
        Standing::Enabled | Standing::Unfinished => (Containers::Enabling, None),
    })
}

async fn memory<P>(call: &Call<P>) -> Result<Option<u64>> {
    let executor = call.require::<dyn HostExecutor>()?;
    let host = executor.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    match timeout(PATIENCE, host.system_info()).await {
        Ok(Ok(info)) => Ok(info.memory.map(|memory| memory.total / MEBIBYTE)),
        Ok(Err(error)) => {
            tracing::warn!(error = %error, "the memory of the server is unknown");
            Ok(None)
        }
        Err(elapsed) => {
            tracing::warn!(error = %elapsed, "the memory of the server is unknown");
            Ok(None)
        }
    }
}

fn listed(app: &Shelved, memory: Option<u64>) -> Listed {
    let reason = app.refusal(memory);
    Listed {
        id: app.id,
        name: app.name,
        category: app.category,
        version: app.version,
        website: app.website,
        license: app.license,
        memory: app.memory,
        disk: app.disk,
        fits: reason.is_none(),
        reason,
    }
}

async fn holds_back<P>(call: &Call<P>) -> Result<bool> {
    match call.invoke(INSTALLED, json!({ "pageSize": 1 })).await {
        Ok(answer) => Ok(serde_json::from_value::<Total>(answer)?.total > 0),
        Err(error) if error.code() == ErrorCode::Forbidden => Ok(true),
        Err(error) => Err(error),
    }
}

async fn offered<P: Send + Sync>(call: &Call<P>) -> Result<HomeOffer> {
    let (containers, _) = containers(call).await?;
    if containers == Containers::Missing
        || (containers == Containers::On && holds_back(call).await?)
    {
        return Ok(HomeOffer::default());
    }
    let memory = memory(call).await?;
    let texts = call.require::<dyn Texts>()?;
    let lang = call.principal().lang.as_str();
    let said = |key: &str| {
        texts
            .text(lang, key, &json!({}))
            .unwrap_or_else(|| key.to_owned())
    };
    let main = APPS.iter().position(|app| app.refusal(memory).is_none());
    let items = APPS.iter().enumerate().map(|(index, app)| {
        let reason = app.refusal(memory);
        HomeOfferItem {
            id: app.id.to_owned(),
            name: app.name.to_owned(),
            note: said(match reason {
                None => app.kind,
                Some(Reason::Memory) => "hosting.app.offer.unfit",
                Some(Reason::Unknown) => "hosting.app.offer.unknown",
            }),
            icon: app.icon.to_owned(),
            hue: app.hue,
            action: said("hosting.app.install"),
            screen: INSTALL_SCREEN.to_owned(),
            params: Map::from_iter([("app".to_owned(), json!(app.id))]),
            main: main == Some(index),
            disabled: reason.is_some(),
        }
    });
    let text = match containers {
        Containers::On => "hosting.app.offer.text",
        _ => "hosting.app.offer.text_off",
    };
    Ok(HomeOffer {
        text: Some(said(text)),
        items: items.collect(),
        more: Some(said("hosting.app.offer.more")),
    })
}

async fn held(call: &Call<ZoneAsked>) -> Result<Option<String>> {
    let asked = call.params();
    if !call.require::<dyn Components>()?.shown(DNS) {
        return Ok(None);
    }
    let name = asked.domain.to_ascii_lowercase();
    if !Check::Domain.matches(&name) {
        return Ok(None);
    }
    let users = call.require::<dyn HostingUsers>()?;
    let Some(owner) = users.get(call.db(), &asked.user).await? else {
        return Ok(None);
    };
    let account = match call.resolve_account(Some(owner.account)).await {
        Ok(account) => account,
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let site = SiteZone {
        name,
        account,
        own_account: account == call.principal().account_id,
    };
    let invoke = |func: &str, params: Value| call.invoke(func, params);
    match call
        .require::<dyn DnsProvider>()?
        .holding(&invoke, &site)
        .await
    {
        Ok(zone) => Ok(zone.map(|zone| zone.name)),
        Err(error) if error.code() == ErrorCode::Forbidden => Ok(None),
        Err(error) => Err(error),
    }
}
