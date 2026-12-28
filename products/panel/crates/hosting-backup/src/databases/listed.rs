use std::collections::{BTreeMap, BTreeSet};

use keel::prelude::*;
use keel::sdk::sea_orm;
use keel::sdk::sea_orm::sea_query::Expr;
use keel::sdk::sea_orm::{
    ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, QueryOrder, QuerySelect,
};
use keel_system::backup::api::Copies;

use super::record::record;
use super::returned::latest;
use super::row::{Column as Field, Entity, Model, RUNNING};
use super::{SCOPE_DATABASE, SCOPE_SERVER, SOURCE};
use crate::STATE_PENDING;
use crate::listed::Stage;
use crate::plan::Plan;
use crate::seat::{Attempt, Kept, Passage, Voice};

pub(crate) const ICON: &str = "database";
const HEADING: &str = "hosting.backup.database.list.heading";

#[derive(Default)]
pub(crate) struct Copied {
    pub(crate) server_name: String,
    pub(crate) newest_first: Vec<Attempt>,
}

#[derive(FromQueryResult)]
struct OfOne {
    server_id: String,
    server_name: String,
    database: String,
    #[sea_orm(nested)]
    attempt: Attempt,
}

pub(crate) async fn copied(db: &Db) -> Result<BTreeMap<(String, String), Copied>> {
    let newest_first = Entity::find()
        .select_only()
        .columns([Field::ServerId, Field::ServerName, Field::Database])
        .columns([
            Field::Id,
            Field::State,
            Field::Error,
            Field::Local,
            Field::StorageId,
            Field::Unsent,
            Field::Bytes,
            Field::CreatedAt,
        ])
        .column_as(Expr::cust("NULL::BIGINT"), "left_out")
        .column_as(Expr::cust("NULL::TEXT"), "left_out_first")
        .order_by_desc(Field::CreatedAt)
        .order_by_desc(Field::Id)
        .into_model::<OfOne>()
        .all(db)
        .await?;
    let mut copied: BTreeMap<(String, String), Copied> = BTreeMap::new();
    for one in newest_first {
        let mut attempt = one.attempt;
        if attempt.state == RUNNING {
            STATE_PENDING.clone_into(&mut attempt.state);
        }
        let of_database = copied.entry((one.server_id, one.database)).or_default();
        if of_database.newest_first.is_empty() {
            of_database.server_name = one.server_name;
        }
        of_database.newest_first.push(attempt);
    }
    Ok(copied)
}

fn scoped<'a>(query: &'a ListQuery, name: &str) -> Result<Option<&'a str>> {
    query
        .scope
        .get(name)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
        })
        .transpose()
}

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
        left_out: None,
        left_out_first: None,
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
        let database = scoped(call.params(), SCOPE_DATABASE)?;
        let mut select = Entity::find();
        let server = scoped(call.params(), SCOPE_SERVER)?;
        if let Some(server) = server {
            select = select.filter(Field::ServerId.eq(server));
        }
        if let Some(database) = database {
            select = select.filter(Field::Database.eq(database));
        }
        let page = fetch_page(select, call, spec).await?;
        let db = call.db();
        let voice = Voice::of(call).await?;
        let heading = database.map(|database| voice.say(HEADING, json!({ "database": database })));
        let now = call.require::<dyn Clock>()?.now();
        let notice = latest(db, server, database)
            .await?
            .and_then(|row| record(|key, params| voice.say(key, params), &row, now))
            .map(Box::new);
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
            heading: heading.or(page.heading),
            notes: page.notes,
            footer: page.footer,
            notice: notice.or(page.notice),
            columns: page.columns,
        })
    }
}
