use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{EntityTrait, QueryOrder};
use keel::sdk::system::Texts;
use keel_hosting_db::api::{RemotePostgres, RemoteServer};
use keel_system::cron::api::Pace;

use crate::databases::{self, RULE_EDIT, RUN_RULE, ruled};
use crate::functions::under_the_rule;
use crate::plan::Plan;
use crate::rule_run::RUN_NOW;
use crate::rules::{self, ALL_SITES, RuleView};
use crate::seat::Voice;
use crate::{READ, rule, schedule, schedules};

pub(crate) const RULES: &str = "hosting.backup.rules";
const SITES_UNDER: &str = "hosting.backup.rules.scope.sites";
const TURNED_OFF: &str = "hosting.backup.rules.scope.off";
const OWN_SETTINGS: &str = "hosting.backup.rules.scope.own";
const NOT_COPIED: &str = "hosting.backup.rules.scope.none";
const KEPT_HERE: &str = "hosting.backup.rules.keeps.here";
const KEPT_THERE: &str = "hosting.backup.rules.keeps.there";
const KEPT_BOTH: &str = "hosting.backup.rules.keeps.both";
const NEW_SITES: &str = "hosting.backup.rules.notice";
const DATABASES_OF: &str = "hosting.backup.rules.databases";
const EVERY_DATABASE: &str = "hosting.backup.rules.scope.databases_all";
const CHOSEN_DATABASES: &str = "hosting.backup.rules.scope.databases_chosen";
const ASLEEP_TITLE: &str = "hosting.backup.overview.notice.title";
const ASLEEP_TEXT: &str = "hosting.backup.overview.notice.text";
const ASLEEP_OPEN: &str = "hosting.backup.overview.notice.open";
const IS_THE_RULE: &str = "kind == 'rule'";
const IS_NO_EXCEPTION: &str = "kind != 'exception'";
const IS_NOT_THE_RULE: &str = "kind != 'rule'";
const IS_A_SERVER: &str = "kind == 'server'";
const IS_NO_SERVER: &str = "kind != 'server'";
const ALL_SITES_ICON: &str = "globe";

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
    Server,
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
    scope: String,
    when: Option<String>,
    keeps: Option<String>,
    nested: bool,
    icon: Option<String>,
}

impl RuleRow {
    fn of_all_sites(
        voice: &Voice,
        said: &impl Fn(&str) -> String,
        rule: Option<rule::Model>,
        sites: usize,
    ) -> Self {
        let rule = RuleView::of(rule);
        let keep_local = usize::try_from(rule.keep_local).ok();
        let keep_remote = usize::try_from(rule.keep_remote).unwrap_or(0);
        let storage = rule
            .storage
            .filter(|_| keep_remote > 0)
            .map(|storage| named(voice, storage));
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
            scope: if rule.enabled {
                voice.say(SITES_UNDER, json!({ "count": sites }))
            } else {
                voice.say(TURNED_OFF, Value::Null)
            },
            when: Some(said(&rule.schedule)),
            keeps: Some(kept(
                voice,
                keep_local.unwrap_or(0),
                keep_remote,
                storage.as_deref(),
            )),
            schedule: Some(rule.schedule),
            keep_local,
            keep_remote: Some(keep_remote),
            storage,
            next_at: rule.next_at,
            nested: false,
            icon: Some(ALL_SITES_ICON.to_owned()),
        }
    }

    fn of_exception(
        voice: &Voice,
        said: &impl Fn(&str) -> String,
        rule: Option<&rule::Model>,
        own: schedule::Model,
    ) -> Self {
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
            scope: voice.say(NOT_COPIED, Value::Null),
            when: None,
            keeps: None,
            nested: true,
            icon: None,
        };
        if is_off {
            return off;
        }
        let keep_remote = plan.remote.as_ref().map_or(0, |remote| remote.keep);
        let local = plan.local;
        let storage = plan.storage().map(|storage| named(voice, storage));
        Self {
            mode: RuleMode::Own,
            scope: voice.say(OWN_SETTINGS, Value::Null),
            when: Some(said(&own.schedule)),
            keeps: Some(kept(voice, local, keep_remote, storage.as_deref())),
            schedule: Some(own.schedule),
            keep_local: Some(local),
            keep_remote: Some(keep_remote),
            storage,
            next_at: Some(own.next_at),
            ..off
        }
    }
}

impl RuleRow {
    fn of_server(
        voice: &Voice,
        said: &impl Fn(&str) -> String,
        server: RemoteServer,
        saved: Option<rule::Model>,
    ) -> Self {
        let failed = saved
            .as_ref()
            .filter(|saved| saved.enabled)
            .and_then(|saved| {
                let key = saved.error.as_deref()?;
                Some(voice.say(key, saved.error_params.clone().unwrap_or_default()))
            });
        let chosen = saved
            .as_ref()
            .filter(|saved| !saved.takes_all())
            .map(|saved| saved.chosen().len());
        let rule = ruled(saved);
        let keep_local = usize::try_from(rule.keep_local).ok();
        let keep_remote = usize::try_from(rule.keep_remote).unwrap_or(0);
        let storage = rule
            .storage
            .filter(|_| keep_remote > 0)
            .map(|storage| named(voice, storage));
        let scope = match (failed, chosen) {
            _ if !rule.enabled => voice.say(TURNED_OFF, Value::Null),
            (Some(failed), _) => failed,
            (None, Some(count)) => voice.say(CHOSEN_DATABASES, json!({ "count": count })),
            (None, None) => voice.say(EVERY_DATABASE, Value::Null),
        };
        Self {
            subject: voice.say(DATABASES_OF, json!({ "server": server.name })),
            id: server.id,
            kind: RuleKind::Server,
            mode: if rule.enabled {
                RuleMode::On
            } else {
                RuleMode::Off
            },
            sites: None,
            scope,
            when: Some(said(&rule.schedule)),
            keeps: Some(kept(
                voice,
                keep_local.unwrap_or(0),
                keep_remote,
                storage.as_deref(),
            )),
            schedule: Some(rule.schedule),
            keep_local,
            keep_remote: Some(keep_remote),
            storage,
            next_at: rule.next_at,
            nested: false,
            icon: Some(databases::ICON.to_owned()),
        }
    }
}

fn named(voice: &Voice, storage: String) -> String {
    voice
        .name_of(&storage)
        .map(str::to_owned)
        .unwrap_or(storage)
}

fn kept(voice: &Voice, local: usize, remote: usize, storage: Option<&str>) -> String {
    let params = json!({ "local": local, "remote": remote, "storage": storage });
    let key = match storage {
        None => KEPT_HERE,
        Some(_) if local == 0 => KEPT_THERE,
        Some(_) => KEPT_BOTH,
    };
    voice.say(key, params)
}

fn notice(voice: &Voice, is_on: bool) -> Notice {
    if is_on {
        return Notice::new(voice.say(NEW_SITES, Value::Null)).tone(NoticeTone::Info);
    }
    Notice::new(voice.say(ASLEEP_TITLE, Value::Null))
        .tone(NoticeTone::Warning)
        .text(voice.say(ASLEEP_TEXT, Value::Null))
        .open(voice.say(ASLEEP_OPEN, Value::Null), rules::EDIT, [])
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
        let servers = call.require::<dyn RemotePostgres>()?.servers(db).await?;
        let mut of_servers: BTreeMap<String, rule::Model> = rule::of_servers()
            .all(db)
            .await?
            .into_iter()
            .filter_map(|saved| Some((saved.server_id.clone()?, saved)))
            .collect();
        let texts = call.require::<dyn Texts>()?;
        let lang = &call.principal().lang;
        let said = |expression: &str| Pace::said(texts.as_ref(), lang, expression);
        let is_on = rule.as_ref().is_some_and(|rule| rule.enabled);
        let size = query.page_size as usize;
        let before = size.saturating_mul(query.page.saturating_sub(1) as usize);
        let exceptions = exceptions
            .into_iter()
            .map(|own| RuleRow::of_exception(&voice, &said, rule.as_ref(), own));
        let servers = servers.into_iter().map(|server| {
            let saved = of_servers.remove(&server.id);
            RuleRow::of_server(&voice, &said, server, saved)
        });
        let mut data: Vec<RuleRow> =
            std::iter::once(RuleRow::of_all_sites(&voice, &said, rule.clone(), sites))
                .chain(exceptions)
                .chain(servers)
                .collect();
        let looked_for = query.search.to_lowercase();
        data.retain(|row| row.subject.to_lowercase().contains(&looked_for));
        let total = data.len() as u64;
        let data = data.into_iter().skip(before).take(size).collect();
        Ok(Page::new(data, total).notice(notice(&voice, is_on)))
    }
}

pub(crate) fn rules() -> FunctionDef {
    function::<ListQuery, Page<RuleRow>>(RULES)
        .kind(Kind::List)
        .access(Level::Admin, READ)
        .unowned()
        .key("id")
        .ui(screen())
        .source(Rules)
}

fn screen() -> List {
    List::new("hosting.backup.rules.title")
        .search(["subject"])
        .column(
            Column::new("subject", ColumnType::Link)
                .to(schedules::EDIT, [("id", "$id")])
                .to_if(IS_THE_RULE, rules::EDIT, [])
                .to_if(IS_A_SERVER, RULE_EDIT, [("server", "$id")])
                .icon_from("icon")
                .nested_from("nested")
                .primary(),
        )
        .column(Column::new("scope", ColumnType::Text))
        .column(Column::new("when", ColumnType::Text))
        .column(Column::new("keeps", ColumnType::Text))
        .column(Column::new("nextAt", ColumnType::Datetime))
        .fixed_if(IS_NO_EXCEPTION)
        .action(
            Action::new("own", ActionRole::New)
                .screen(schedules::CREATE)
                .icon("plus"),
        )
        .action(
            Action::new("rule", ActionRole::Button)
                .screen(rules::EDIT)
                .icon("pencil")
                .row_only()
                .hidden_if(IS_NOT_THE_RULE),
        )
        .action(
            Action::new("database", ActionRole::Button)
                .screen(RULE_EDIT)
                .params([("server", "$id")])
                .icon("pencil")
                .row_only()
                .hidden_if(IS_NO_SERVER),
        )
        .action(
            Action::new("edit", ActionRole::Edit)
                .screen(schedules::EDIT)
                .params([("id", "$id")])
                .default()
                .hidden_if(IS_NO_EXCEPTION),
        )
        .action(
            Action::new("run", ActionRole::Group)
                .function(RUN_NOW)
                .icon("play")
                .confirm_with(ConfirmDetails {
                    items: Some("subject".to_owned()),
                    ..ConfirmDetails::default()
                }),
        )
        .action(
            Action::new("run_all", ActionRole::Group)
                .function(RUN_NOW)
                .icon("play")
                .row_only()
                .hidden_if(IS_NOT_THE_RULE)
                .confirm(),
        )
        .action(
            Action::new("run_server", ActionRole::Button)
                .function(RUN_RULE)
                .params([("server", "$id")])
                .icon("play")
                .row_only()
                .hidden_if(IS_NO_SERVER)
                .confirm(),
        )
        .action(
            Action::new("delete", ActionRole::Delete)
                .function(schedules::DELETE)
                .hidden_if(IS_NO_EXCEPTION)
                .confirm_with(ConfirmDetails {
                    destructive: true,
                    items: Some("subject".to_owned()),
                    ..ConfirmDetails::default()
                }),
        )
        .row_actions([
            "rule",
            "database",
            "edit",
            "run_all",
            "run_server",
            "run",
            "delete",
        ])
        .invalidate_on(["hosting.backup.*"])
}
