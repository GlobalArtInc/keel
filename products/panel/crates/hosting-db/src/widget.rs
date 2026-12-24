use std::time::Duration;

use keel::prelude::*;
use keel::sdk::StatCollector;
use keel::sdk::limit::Unit;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, EntityTrait, PaginatorTrait, Statement};
use keel::types::StatValue;

use crate::databases::{CREATE, READ};
use crate::{FEATURE, database};

pub(crate) const WIDGET: &str = "hosting.database.widget";
pub(crate) const COUNT: &str = "hosting.database.count";
pub(crate) const TOTAL: &str = "hosting.database.total";
const INTERVAL: Duration = Duration::from_secs(3_600);
const PER_ACCOUNT: &str =
    "SELECT account_id, count(*) FROM hosting_database GROUP BY account_id ORDER BY account_id";
const ALL: &str = "SELECT count(*) FROM hosting_database";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Nothing {}

pub(crate) fn databases() -> FunctionDef {
    function::<Nothing, StatValue>(WIDGET)
        .kind(Kind::Get)
        .access(Level::User, READ)
        .feature(FEATURE)
        .unowned()
        .ui(ObjectScreen::new("hosting.database.widget.title"))
        .handler(|call: Call<Nothing>| async move {
            let scope = *call.account_scope();
            let databases = scope
                .apply(database::Entity::find())
                .count(call.db())
                .await?;
            let (series, subject) = match scope {
                AccountScope::All => (Some(TOTAL), None),
                AccountScope::Own(account) => (Some(COUNT), Some(account)),
                AccountScope::Subtree(_) | AccountScope::Nothing => (None, None),
            };
            Ok(StatValue {
                value: databases as f64,
                unit: Unit::Count.as_str().to_owned(),
                series: series.map(str::to_owned),
                subject,
                note: None,
            })
        })
}

pub(crate) fn per_account() -> StatCollector {
    StatCollector::per_account(COUNT, Unit::Count, INTERVAL, |db| async move {
        let rows = db
            .query_all(Statement::from_string(DbBackend::Postgres, PER_ACCOUNT))
            .await?;
        let mut counts = Vec::with_capacity(rows.len());
        for row in rows {
            let account: String = row.try_get_by_index(0)?;
            let databases: i64 = row.try_get_by_index(1)?;
            if let Ok(account) = account.parse::<Id>() {
                counts.push((account, databases as f64));
            }
        }
        Ok(counts)
    })
}

pub(crate) fn total() -> StatCollector {
    StatCollector::new(TOTAL, Unit::Count, INTERVAL, |db| async move {
        let row = db
            .query_one(Statement::from_string(DbBackend::Postgres, ALL))
            .await?
            .ok_or_else(|| KeelError::internal("hosting.database.error.total"))?;
        let databases: i64 = row.try_get_by_index(0)?;
        Ok(databases as f64)
    })
}

pub(crate) fn widget() -> DashboardWidget {
    DashboardWidget::new(WidgetKind::Stat, WIDGET).order(30)
}

pub(crate) fn shortcut() -> DashboardShortcut {
    DashboardShortcut::new(CREATE, "hosting.database.shortcut.create", "database").order(10)
}
