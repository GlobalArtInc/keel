use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel::sdk::system::Caller;
use keel_containers_core::api::{Subject, subject, subject_named};

use crate::api::{Asking, Websites};
use crate::asker::Asker;
use crate::change::{by_id, server_of};
use crate::entity::publication;
use crate::keeper::confirmed_gone;
use crate::{MANAGE, port};

pub(crate) const CONTAINERS: &str = "containers.publication.containers";
pub(crate) const PORTS: &str = "containers.publication.ports";
pub(crate) const USERS: &str = "containers.publication.users";
const SCOPE_CONTAINER: &str = "container";
const SCOPE_PUBLICATION: &str = "id";
const MAX_OPTIONS: u32 = 100;

pub(crate) fn containers() -> FunctionDef {
    function::<OptionsQuery, Choices>(CONTAINERS)
        .kind(Kind::Options)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let found = scoped(&call).await?;
            Ok(all(found
                .map(|(found, _)| Choice::new(found.id, found.name))
                .into_iter()
                .collect()))
        })
}

pub(crate) fn ports() -> FunctionDef {
    function::<OptionsQuery, Choices>(PORTS)
        .kind(Kind::Options)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let Some((found, own)) = scoped(&call).await? else {
                return Ok(all(Vec::new()));
            };
            let websites = call.require::<dyn Websites>()?;
            let asker = Asker::of(&call)?;
            let site = server_of(&call, &found.server).await?.site_for_websites();
            let caller = call.require::<dyn Caller>()?;
            let open = port::open(
                websites.as_ref(),
                &asker,
                caller.as_ref(),
                site.ok(),
                &found,
            )
            .await?;
            let taken = taken(call.db(), websites.as_ref(), &asker, &found, own.as_deref()).await?;
            let search = call.params().search.trim();
            Ok(all(open
                .into_iter()
                .filter(|port| !taken.contains(port))
                .map(port::shown)
                .filter(|port| port.contains(search))
                .map(|port| Choice::new(port.clone(), port))
                .collect()))
        })
}

pub(crate) fn users() -> FunctionDef {
    function::<OptionsQuery, Choices>(USERS)
        .kind(Kind::Options)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<OptionsQuery>| async move {
            let query = call.params();
            let query = OptionsQuery {
                search: query.search.clone(),
                limit: query.limit.clamp(1, MAX_OPTIONS),
                cursor: query.cursor.clone(),
                ..OptionsQuery::default()
            };
            call.require::<dyn Websites>()?
                .users(&Asker::of(&call)?, &query)
                .await
        })
}

fn all(data: Vec<Choice>) -> Choices {
    Choices {
        data,
        more: false,
        total: None,
    }
}

async fn scoped(call: &Call<OptionsQuery>) -> Result<Option<(Subject, Option<String>)>> {
    let scope = &call.params().scope;
    let named = |name: &str| scope.get(name).and_then(Value::as_str);
    if let Some(id) = named(SCOPE_CONTAINER) {
        return subject(call, id).await.map(|found| Some((found, None)));
    }
    let Some(Ok(id)) = named(SCOPE_PUBLICATION).map(str::parse::<Id>) else {
        return Ok(None);
    };
    let row = by_id(call.db(), &id).await?;
    let name = row.container.as_deref().unwrap_or_default();
    let found = subject_named(call, &row.server_id, name).await?;
    Ok(found.map(|found| (found, Some(row.id))))
}

async fn taken(
    db: &Db,
    websites: &dyn Websites,
    asking: &dyn Asking,
    found: &Subject,
    own: Option<&str>,
) -> Result<BTreeSet<u16>> {
    let rows = publication::Entity::find()
        .filter(publication::Column::ServerId.eq(found.server.as_str()))
        .filter(publication::Column::Container.eq(found.name.as_str()))
        .all(db)
        .await?;
    let gone = confirmed_gone(websites, asking, &rows).await?;
    Ok(rows
        .into_iter()
        .filter(|row| Some(row.id.as_str()) != own && !gone.contains(&row.site_id))
        .map(|row| port::number(row.port))
        .collect())
}
