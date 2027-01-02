use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use keel::sdk::system::{OwnNames, PanelNames};
use keel_system::notify::api::{ProblemSource, Raise, Severity};

use crate::functions::lock_names;
use crate::host::{Renderer, detail};
use crate::site;

pub(crate) const SET: &str = "settings.set";
const PROBLEM: &str = "hosting.site.own_name";
const REFUSED: &str = "hosting.site.error.own_name";
const UNKNOWN: &str = "hosting.site.error.own_names_unknown";
const ADDRESS: &str = "hosting.site.error.panel_address";
const ADDRESS_HELD: &str = "hosting.site.error.panel_address_held";

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Held {
    domain: String,
    name: String,
}

struct Named {
    id: String,
    state: String,
    names: Vec<String>,
}

impl Named {
    fn held(self, own: &OwnNames) -> Option<(String, Held)> {
        let name = self.names.iter().find(|name| own.holds(name))?.clone();
        let domain = self.names.into_iter().next()?;
        Some((self.id, Held { domain, name }))
    }
}

pub(crate) async fn refuse<P: Send + Sync>(
    call: &Call<P>,
    account: Id,
    asked: &[(&'static str, &str)],
) -> Result<()> {
    if account == Id::ROOT_ACCOUNT || asked.is_empty() {
        return Ok(());
    }
    let own = known(call.require::<dyn PanelNames>()?.as_ref(), call.tx()?).await?;
    match asked.iter().find(|(_, name)| own.holds(name)) {
        Some((field, name)) => Err(KeelError::validation(REFUSED)
            .field(*field)
            .param("domain", *name)),
        None => Ok(()),
    }
}

pub(crate) async fn refuse_address(call: Call<Value>) -> Result<()> {
    if call.principal().level < Level::Admin {
        return Ok(());
    }
    let Some(key) = call.params()["key"].as_str() else {
        return Ok(());
    };
    let named = call
        .require::<dyn PanelNames>()?
        .named_by(key, &call.params()["value"])
        .map_err(|error| KeelError::validation(ADDRESS).field("value").source(error))?;
    let Some(own) = named else {
        return Ok(());
    };
    let tx = call.tx()?;
    lock_names(tx).await?;
    let held = of_clients(tx, None)
        .await?
        .into_iter()
        .find_map(|site| site.held(&own));
    match held {
        Some((_, held)) => Err(KeelError::conflict(ADDRESS_HELD)
            .field("value")
            .param("domain", held.domain)
            .param("name", held.name)),
        None => Ok(()),
    }
}

pub(crate) async fn among(
    names: &dyn PanelNames,
    db: &Db,
    sites: &[String],
) -> Result<BTreeMap<String, String>> {
    let sites = of_clients(db, Some(sites)).await?;
    if sites.is_empty() {
        return Ok(BTreeMap::new());
    }
    let own = known(names, db).await?;
    Ok(sites
        .into_iter()
        .filter_map(|site| site.held(&own))
        .map(|(id, held)| (id, held.name))
        .collect())
}

pub(crate) fn problem(renderer: Arc<Renderer>) -> ProblemSource {
    ProblemSource::new(PROBLEM, move |db| {
        let renderer = Arc::clone(&renderer);
        async move {
            let mut sites = of_clients(&db, None).await?;
            sites.retain(|site| site.state != site::STATE_REMOVING);
            if sites.is_empty() {
                return Ok(Vec::new());
            }
            let own = known(renderer.attached()?.panel(), &db).await?;
            sites
                .into_iter()
                .filter_map(|site| site.held(&own))
                .map(|(id, held)| Raise::new(PROBLEM, &id, Severity::Critical).params(held))
                .collect()
        }
    })
}

async fn known(names: &dyn PanelNames, db: &Db) -> Result<OwnNames> {
    names.own(db).await.map_err(|error| {
        tracing::error!(
            error = error.key(),
            detail = detail(&error),
            "the names of the panel itself are not known, so none can be told apart from them"
        );
        KeelError::unavailable(UNKNOWN).source(error)
    })
}

async fn of_clients(db: &Db, only: Option<&[String]>) -> Result<Vec<Named>> {
    let mut sites = site::Entity::find()
        .select_only()
        .column(site::Column::Id)
        .column(site::Column::State)
        .column(site::Column::Domain)
        .column(site::Column::Aliases)
        .filter(site::Column::AccountId.ne(Id::ROOT_ACCOUNT.to_string()))
        .order_by_asc(site::Column::Domain);
    if let Some(only) = only {
        sites = sites.filter(site::Column::Id.is_in(only));
    }
    let rows: Vec<(String, String, String, site::Aliases)> = sites.into_tuple().all(db).await?;
    Ok(rows
        .into_iter()
        .map(|(id, state, domain, aliases)| Named {
            id,
            state,
            names: [domain].into_iter().chain(aliases.0).collect(),
        })
        .collect())
}
