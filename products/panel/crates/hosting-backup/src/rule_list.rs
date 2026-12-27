use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{EntityTrait, QueryOrder};

use crate::functions::under_the_rule;
use crate::plan::Plan;
use crate::rules::{ALL_SITES, RuleView};
use crate::seat::Voice;
use crate::{READ, rule, schedule};

const RULES: &str = "hosting.backup.rules";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRuleKind",
    rename_all = "lowercase"
)]
enum RuleKind {
    Rule,
    Exception,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRuleMode",
    rename_all = "lowercase"
)]
enum RuleMode {
    On,
    Own,
    Off,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingBackupRuleRow",
    rename_all = "camelCase"
)]
struct RuleRow {
    id: String,
    subject: String,
    kind: RuleKind,
    mode: RuleMode,
    sites: Option<usize>,
    schedule: Option<String>,
    keep_local: Option<usize>,
    keep_remote: Option<usize>,
    storage: Option<String>,
    next_at: Option<DateTime<Utc>>,
}

impl RuleRow {
    fn of_all_sites(voice: &Voice, rule: Option<rule::Model>, sites: usize) -> Self {
        let rule = RuleView::of(rule);
        let keep_remote = usize::try_from(rule.keep_remote).unwrap_or(0);
        let storage = rule.storage.filter(|_| keep_remote > 0);
        Self {
            id: rule::SITES.to_owned(),
            subject: voice.say(ALL_SITES, Value::Null),
            kind: RuleKind::Rule,
            mode: if rule.enabled {
                RuleMode::On
            } else {
                RuleMode::Off
            },
            sites: Some(sites),
            schedule: Some(rule.schedule),
            keep_local: usize::try_from(rule.keep_local).ok(),
            keep_remote: Some(keep_remote),
            storage: storage.map(|storage| named(voice, storage)),
            next_at: rule.next_at,
        }
    }

    fn of_exception(voice: &Voice, rule: Option<&rule::Model>, own: schedule::Model) -> Self {
        let plan = Plan::of(rule, Some(&own));
        let is_off = own.is_off();
        let off = Self {
            id: own.id,
            subject: own.domain,
            kind: RuleKind::Exception,
            mode: RuleMode::Off,
            sites: None,
            schedule: None,
            keep_local: None,
            keep_remote: None,
            storage: None,
            next_at: None,
        };
        if is_off {
            return off;
        }
        Self {
            mode: RuleMode::Own,
            schedule: Some(own.schedule),
            keep_local: Some(plan.local),
            keep_remote: Some(plan.remote.as_ref().map_or(0, |remote| remote.keep)),
            storage: plan.storage().map(|storage| named(voice, storage)),
            next_at: Some(own.next_at),
            ..off
        }
    }
}

fn named(voice: &Voice, storage: String) -> String {
    voice
        .name_of(&storage)
        .map(str::to_owned)
        .unwrap_or(storage)
}

struct Rules;

#[async_trait]
impl ListSource for Rules {
    type Row = RuleRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<RuleRow>> {
        let query = call.params();
        let db = call.db();
        let voice = Voice::of(call).await?;
        let rule = rule::of_sites().one(db).await?;
        let sites = under_the_rule(call, db).await?.len();
        let exceptions = schedule::Entity::find()
            .order_by_asc(schedule::Column::Domain)
            .order_by_asc(schedule::Column::Id)
            .all(db)
            .await?;
        let size = query.page_size as usize;
        let before = size.saturating_mul(query.page.saturating_sub(1) as usize);
        let exceptions = exceptions
            .into_iter()
            .map(|own| RuleRow::of_exception(&voice, rule.as_ref(), own));
        let mut data: Vec<RuleRow> =
            std::iter::once(RuleRow::of_all_sites(&voice, rule.clone(), sites))
                .chain(exceptions)
                .collect();
        let looked_for = query.search.to_lowercase();
        data.retain(|row| row.subject.to_lowercase().contains(&looked_for));
        let total = data.len() as u64;
        let data = data.into_iter().skip(before).take(size).collect();
        Ok(Page::new(data, total))
    }
}

pub(crate) fn rules() -> FunctionDef {
    function::<ListQuery, Page<RuleRow>>(RULES)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .source(Rules)
}
