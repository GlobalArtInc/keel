use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::sdk::system::Texts;
use keel::types::StatValue;

use crate::{listing, zone};

const WIDGET: &str = "dns.widget.zones";
const READ: &str = "dns.zone.read";
const FEATURE: &str = "dns.zones";
const RECEIVED: &str = "dns.widget.zones.received";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

pub(crate) fn zones(per_account: &'static str, total: &'static str) -> FunctionDef {
    function::<Nothing, StatValue>(WIDGET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .feature(FEATURE)
        .unowned()
        .ui(ObjectScreen::new("dns.widget.zones.title"))
        .handler(move |call: Call<Nothing>| async move {
            let scope = *call.account_scope();
            let zones = scope.apply(zone::Entity::find()).count(call.db()).await?;
            let (series, subject, received) = match scope {
                AccountScope::All => (Some(total), None, listing::received(call.db()).await?),
                AccountScope::Own(account) => (Some(per_account), Some(account), 0),
                AccountScope::Subtree(_) | AccountScope::Nothing => (None, None, 0),
            };
            let note = if received > 0 {
                let lang = call.principal().lang.as_str();
                let texts = call.require::<dyn Texts>()?;
                Some(
                    texts
                        .text(lang, RECEIVED, &json!({ "count": received }))
                        .unwrap_or_else(|| RECEIVED.to_owned()),
                )
            } else {
                None
            };
            Ok(StatValue {
                value: (zones + received) as f64,
                unit: Unit::Count.as_str().to_owned(),
                series: series.map(str::to_owned),
                subject,
                note,
            })
        })
}

pub(crate) fn widget() -> DashboardWidget {
    DashboardWidget::new(WidgetKind::Stat, WIDGET).order(40)
}

pub(crate) fn shortcut() -> DashboardShortcut {
    DashboardShortcut::new("dns.zone.create", "dns.zone.shortcut.create", "network").order(40)
}
