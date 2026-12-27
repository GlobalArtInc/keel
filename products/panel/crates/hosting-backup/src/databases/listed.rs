use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel_system::backup::api::Copies;

use super::SOURCE;
use super::row::{Entity, Model};
use crate::listed::Stage;
use crate::plan::Plan;
use crate::seat::{Attempt, Kept, Passage, Voice};

const ICON: &str = "database";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupDatabaseRow",
    rename_all = "camelCase"
)]
pub(crate) struct Listed {
    #[serde(flatten)]
    row: Model,
    stage: Stage,
    places: Vec<String>,
    sending: Option<Passage>,
    reason: Option<String>,
    available: bool,
    icon: &'static str,
}

pub(super) fn attempt_of(row: &Model) -> Attempt {
    Attempt {
        id: row.id.clone(),
        state: row.state.clone(),
        error: row.error.clone(),
        local: row.local,
        storage_id: row.storage_id.clone(),
        unsent: row.unsent.clone(),
        bytes: row.bytes,
        created_at: row.created_at,
    }
}

async fn sending_servers(db: &Db, rows: &[Model]) -> Result<BTreeMap<String, bool>> {
    let servers: BTreeSet<&str> = rows.iter().map(|row| row.server_id.as_str()).collect();
    let mut sending = BTreeMap::new();
    for server in servers {
        let plan = Plan::of_server(db, server).await?;
        sending.insert(server.to_owned(), plan.remote.is_some());
    }
    Ok(sending)
}

pub(super) struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(Entity::find(), call, spec).await?;
        let db = call.db();
        let voice = Voice::of(call).await?;
        let sending = sending_servers(db, &page.data).await?;
        let ids: Vec<String> = page.data.iter().map(|row| row.id.clone()).collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(db, copies.as_ref(), SOURCE, &ids).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let attempt = attempt_of(&row);
                let is_sent = sending.get(&row.server_id) == Some(&true);
                let seat = kept.seat(&attempt).when_meant(is_sent);
                Listed {
                    stage: Stage::of(seat),
                    places: voice.places(seat),
                    sending: seat.passage(),
                    reason: voice.reason(seat),
                    available: seat.is_available(),
                    icon: ICON,
                    row,
                }
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer: page.footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}
