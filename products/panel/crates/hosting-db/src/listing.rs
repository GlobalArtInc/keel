use std::collections::{BTreeSet, HashMap};

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::chrono_tz::Tz;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::system::Texts;

use crate::choices;
use crate::server::{self, LOCAL};
use crate::{database, grant, servers};

const SIZES_AS_OF: &str = "hosting.database.note.sizes";
const TIME: &str = "%H:%M";
const DATE_TIME: &str = "%Y-%m-%d %H:%M";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingDatabaseRow",
    rename_all = "camelCase"
)]
pub(crate) struct Listed {
    #[serde(flatten)]
    row: database::Model,
    local: bool,
    owner: Option<String>,
    version: Option<String>,
    users: u64,
    can_forget: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

pub(crate) struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let page = fetch_page(
            call.account_scope().apply(database::Entity::find()),
            call,
            spec,
        )
        .await?;
        let ids: Vec<String> = page.data.iter().map(|row| row.id.clone()).collect();
        let users: HashMap<String, u64> = if ids.is_empty() {
            HashMap::new()
        } else {
            grant::Entity::find()
                .select_only()
                .column(grant::Column::DatabaseId)
                .column_as(grant::Column::DatabaseUserId.count(), "users")
                .filter(grant::Column::DatabaseId.is_in(ids))
                .group_by(grant::Column::DatabaseId)
                .into_tuple::<(String, i64)>()
                .all(call.db())
                .await?
                .into_iter()
                .map(|(id, count)| (id, u64::try_from(count).unwrap_or(0)))
                .collect()
        };
        let on: BTreeSet<&str> = page.data.iter().map(|row| row.server_id.as_str()).collect();
        let versions: HashMap<String, Option<String>> = if on.is_empty() {
            HashMap::new()
        } else {
            server::Entity::find()
                .select_only()
                .column(server::Column::Id)
                .column(server::Column::Version)
                .filter(server::Column::Id.is_in(on))
                .into_tuple::<(String, Option<String>)>()
                .all(call.db())
                .await?
                .into_iter()
                .collect()
        };
        let owners =
            choices::owner_names(call, page.data.iter().map(|row| row.user_id.as_str())).await?;
        let footer = match page.data.iter().filter_map(|row| row.size_at).min() {
            Some(oldest) => {
                let at = moment(oldest, call.require::<dyn Clock>()?.now(), call.tz());
                Some(servers::say(
                    call.require::<dyn Texts>()?.as_ref(),
                    call.principal().lang.as_str(),
                    SIZES_AS_OF,
                    json!({ "at": at }),
                ))
            }
            None => page.footer,
        };
        let admin = call.principal().level == Level::Admin;
        let data = page
            .data
            .into_iter()
            .map(|row| Listed {
                local: row.server_id == LOCAL,
                owner: owners.get(&row.user_id).cloned(),
                version: versions.get(&row.server_id).cloned().flatten(),
                users: users.get(&row.id).copied().unwrap_or(0),
                can_forget: admin && database::forgettable(&row),
                detail: row.detail.clone().filter(|_| admin),
                row,
            })
            .collect();
        Ok(Page {
            data,
            total: page.total,
            totals: page.totals,
            heading: page.heading,
            notes: page.notes,
            footer,
            notice: page.notice,
            columns: page.columns,
        })
    }
}

fn moment(at: DateTime<Utc>, now: DateTime<Utc>, tz: Tz) -> String {
    let (at, now) = (at.with_timezone(&tz), now.with_timezone(&tz));
    let shape = if at.date_naive() == now.date_naive() {
        TIME
    } else {
        DATE_TIME
    };
    at.format(shape).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_today_show_the_hour_of_the_reader_and_older_ones_the_day_too() {
        let at = |text: &str| text.parse::<DateTime<Utc>>().expect("a moment");
        let tz = Tz::Europe__Moscow;
        let now = at("2026-12-24T12:30:00Z");
        assert_eq!(moment(at("2026-12-24T08:00:00Z"), now, tz), "11:00");
        assert_eq!(
            moment(at("2026-12-23T20:00:00Z"), now, tz),
            "2026-12-23 23:00"
        );
    }
}
