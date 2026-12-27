use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use keel_system::backup::api::Copies;

use crate::backup;
use crate::seat::{Attempt, Kept, Sending, Voice};

pub(crate) const SCOPE_SITE: &str = "site";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRow",
    rename_all = "camelCase"
)]
pub(crate) struct Listed {
    #[serde(flatten)]
    row: backup::Model,
    places: Vec<String>,
    sending: Option<Sending>,
    reason: Option<String>,
}

pub(crate) struct Listing;

#[async_trait]
impl ListSource for Listing {
    type Row = Listed;

    async fn fetch(&self, call: &Call<ListQuery>, spec: &ListSpec) -> Result<Page<Listed>> {
        let mut select = call.account_scope().apply(backup::Entity::find());
        if let Some(given) = call.params().scope.get(SCOPE_SITE) {
            let site = given
                .as_str()
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            select = select.filter(backup::Column::SiteId.eq(site));
        }
        let page = fetch_page(select, call, spec).await?;
        let ids: Vec<String> = page.data.iter().map(|row| row.id.clone()).collect();
        let copies = call.require::<dyn Copies>()?;
        let kept = Kept::of(call.db(), copies.as_ref(), &ids).await?;
        let voice = Voice::of(call).await?;
        let data = page
            .data
            .into_iter()
            .map(|row| {
                let attempt = Attempt::of(&row);
                let seat = kept.seat(&attempt);
                Listed {
                    places: voice.places(seat),
                    sending: seat.sending(),
                    reason: voice.reason(seat),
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
