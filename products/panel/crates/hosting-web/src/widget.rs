use keel::prelude::*;
use keel::sdk::limit::Unit;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::types::StatValue;

use crate::{FEATURE, site};

pub(crate) const WIDGET: &str = "hosting.site.widget";
const READ: &str = "hosting.site.read";
const CREATE: &str = "hosting.site.create";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

pub(crate) fn sites(per_account: &'static str, total: &'static str) -> FunctionDef {
    function::<Nothing, StatValue>(WIDGET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .feature(FEATURE)
        .unowned()
        .ui(ObjectScreen::new("hosting.site.widget.title"))
        .handler(move |call: Call<Nothing>| async move {
            let scope = *call.account_scope();
            let sites = scope.apply(site::Entity::find()).count(call.db()).await?;
            let (series, subject) = match scope {
                AccountScope::All => (Some(total), None),
                AccountScope::Own(account) => (Some(per_account), Some(account)),
                AccountScope::Subtree(_) | AccountScope::Nothing => (None, None),
            };
            Ok(StatValue {
                value: sites as f64,
                unit: Unit::Count.as_str().to_owned(),
                series: series.map(str::to_owned),
                subject,
                note: None,
            })
        })
}

pub(crate) fn widget() -> DashboardWidget {
    DashboardWidget::new(WidgetKind::Stat, WIDGET).order(20)
}

pub(crate) fn shortcut() -> DashboardShortcut {
    DashboardShortcut::new(CREATE, "hosting.site.shortcut.create", "globe").order(30)
}
