use std::cmp::Ordering;

use keel::prelude::*;
use keel::sdk::ServiceOwner;
use keel::sdk::chrono::{DateTime, SecondsFormat, Utc};
use keel::sdk::system::Texts;
use keel::types::{Filter, FilterOp, FilterValue};
use keel_host::api::{HostExecutor, Origin, ServiceStatus};

use crate::PRODUCT;
use crate::watch::{ACTIVE, FAILED, INACTIVE};

pub(crate) const LIST: &str = "hosting.service.list";

const START: &str = "hosting.service.start";
const STOP: &str = "hosting.service.stop";
const RESTART: &str = "hosting.service.restart";
const RELOAD: &str = "hosting.service.reload";
const COMPONENTS: &str = "keel.component.list";
const TURN_ON: &str = "keel.component.on";
const NAME: &str = "name";
const STATE: &str = "state";
const INSTALLED: &str = "installed";
const MEMORY: &str = "memoryMib";
const SINCE: &str = "since";
const COMPONENT: &str = "component";
const TURNS_ON: &str = "turnsOn";
const MIB: u64 = 1024 * 1024;
const OFF: &str = "componentOff == true";
const ACTIVATING: &str = "activating";
const DEACTIVATING: &str = "deactivating";
const RELOADING: &str = "reloading";

#[derive(Clone, Copy)]
enum Verb {
    Start,
    Stop,
    Restart,
    Reload,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Pick {
    #[schemars(length(min = 1, max = 256))]
    name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Done {
    name: String,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct ServiceRow {
    name: String,
    state: String,
    component: Option<String>,
    component_off: bool,
    stopped_by_component: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    component_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turns_on: Option<String>,
    installed: bool,
    memory_mib: Option<u64>,
    since: Option<DateTime<Utc>>,
}

impl ServiceRow {
    fn of(status: ServiceStatus) -> Self {
        Self {
            memory_mib: status.memory.map(|bytes| bytes.div_ceil(MIB)),
            since: status
                .since
                .and_then(|seconds| DateTime::from_timestamp(seconds, 0)),
            name: status.name,
            state: status.state,
            installed: status.installed,
            component: None,
            component_off: false,
            stopped_by_component: false,
            component_ids: None,
            turns_on: None,
        }
    }

    fn owned(mut self, owner: ServiceOwner, words: &Words<'_>) -> Self {
        let name = words.name(&owner);
        self.component_off = owner.stopped;
        self.stopped_by_component =
            owner.stopped && matches!(self.state.as_str(), INACTIVE | FAILED);
        self.component = Some(if self.stopped_by_component {
            words.say("hosting.service.component.off", json!({ "name": name }))
        } else {
            name
        });
        if owner.stopped {
            let names: Vec<String> = owner
                .turn_on_titles
                .iter()
                .map(|key| words.say(key, Value::Null))
                .collect();
            self.turns_on = Some(names.join(", "));
            self.component_ids = Some(owner.turn_on);
        }
        self
    }

    fn cell(&self, key: &str) -> Option<String> {
        match key {
            NAME => Some(self.name.clone()),
            STATE => Some(self.state.clone()),
            INSTALLED => Some(self.installed.to_string()),
            MEMORY => self.memory_mib.map(|mib| mib.to_string()),
            SINCE => self
                .since
                .map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true)),
            _ => None,
        }
    }

    fn matches(&self, filter: &Filter) -> bool {
        let Some(actual) = self.cell(&filter.key) else {
            return filter.op == FilterOp::Ne;
        };
        let compare = |expected: &str| match filter.key.as_str() {
            MEMORY => actual
                .parse::<u64>()
                .unwrap_or_default()
                .cmp(&expected.parse::<u64>().unwrap_or_default()),
            _ => actual.as_str().cmp(expected),
        };
        match &filter.value {
            FilterValue::Many(expected) => {
                let any = expected
                    .iter()
                    .any(|value| compare(value) == Ordering::Equal);
                if filter.op == FilterOp::Ne { !any } else { any }
            }
            FilterValue::One(expected) => {
                let ordering = compare(expected);
                match filter.op {
                    FilterOp::Eq => ordering == Ordering::Equal,
                    FilterOp::Ne => ordering != Ordering::Equal,
                    FilterOp::Gt => ordering == Ordering::Greater,
                    FilterOp::Gte => ordering != Ordering::Less,
                    FilterOp::Lt => ordering == Ordering::Less,
                    FilterOp::Lte => ordering != Ordering::Greater,
                }
            }
        }
    }

    fn order(&self, other: &Self, key: &str) -> Ordering {
        match key {
            STATE => self.state.cmp(&other.state),
            MEMORY => self.memory_mib.cmp(&other.memory_mib),
            SINCE => self.since.cmp(&other.since),
            _ => Ordering::Equal,
        }
        .then_with(|| self.name.cmp(&other.name))
    }
}

struct Words<'a> {
    texts: &'a dyn Texts,
    lang: &'a str,
}

impl Words<'_> {
    fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }

    fn name(&self, owner: &ServiceOwner) -> String {
        self.say(&owner.title_key, Value::Null)
    }
}

struct ServiceSource;

#[async_trait]
impl ListSource for ServiceSource {
    type Row = ServiceRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<ServiceRow>> {
        let host = call.require::<dyn HostExecutor>()?;
        let parts = call.require::<dyn Components>()?;
        let texts = call.require::<dyn Texts>()?;
        let words = Words {
            texts: texts.as_ref(),
            lang: &call.principal().lang,
        };
        let statuses = host
            .on(Origin::new(PRODUCT, call.principal(), call.request_id()))
            .services()
            .status()
            .await?;
        let query = call.params();
        let search = query.search.trim().to_lowercase();
        let mut rows: Vec<ServiceRow> = statuses
            .into_iter()
            .filter(|status| {
                status.installed || component_of(&status.name).is_none_or(|part| parts.shown(part))
            })
            .map(ServiceRow::of)
            .map(|row| match parts.owner_of(&row.name) {
                Some(owner) => row.owned(owner, &words),
                None => row,
            })
            .filter(|row| search.is_empty() || row.name.to_lowercase().contains(&search))
            .filter(|row| query.filters.iter().all(|filter| row.matches(filter)))
            .collect();
        let (key, dir) = query
            .sort
            .as_ref()
            .map_or((NAME, SortDir::Asc), |sort| (sort.key.as_str(), sort.dir));
        rows.sort_by(|left, right| match dir {
            SortDir::Asc => left.order(right, key),
            SortDir::Desc => left.order(right, key).reverse(),
        });
        let total = rows.len() as u64;
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        let data = rows.into_iter().skip(start).take(size).collect();
        Ok(Page::new(data, total))
    }
}

pub(crate) fn component_of(unit: &str) -> Option<&'static str> {
    match unit {
        "nginx" => Some("hosting.site"),
        "named" | "bind9" => Some("dns"),
        "postfix" | "dovecot" => Some("hosting.mail"),
        "vsftpd" => Some("hosting.ftp"),
        "mariadb" => Some("hosting.database"),
        _ if unit.starts_with("php") && unit.ends_with("-fpm") => Some("hosting.site"),
        _ if unit.starts_with("postgresql@") && unit.ends_with("-clients") => {
            Some("hosting.database")
        }
        _ => None,
    }
}

fn on_row(id: &str, function: &str, icon: &str) -> Action {
    Action::new(id, ActionRole::Button)
        .function(function)
        .params([(NAME, "$id")])
        .icon(icon)
}

pub(crate) fn list() -> FunctionDef {
    function::<ListQuery, Page<ServiceRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .key(NAME)
        .ui(List::new("hosting.service.list.title")
            .search([NAME])
            .column(Column::new(NAME, ColumnType::Text).sortable().primary())
            .column(
                Column::new(STATE, ColumnType::Status)
                    .sortable()
                    .map([
                        (ACTIVE, Tone::Success),
                        (RELOADING, Tone::Info),
                        (ACTIVATING, Tone::Info),
                        (DEACTIVATING, Tone::Warning),
                        (INACTIVE, Tone::Neutral),
                        (FAILED, Tone::Danger),
                    ])
                    .filter_options([ACTIVE, INACTIVE, FAILED]),
            )
            .column(Column::new(COMPONENT, ColumnType::Text).to_if(
                "stoppedByComponent == true",
                COMPONENTS,
                [],
            ))
            .column(Column::new(INSTALLED, ColumnType::Boolean))
            .column(Column::new(MEMORY, ColumnType::Number).sortable())
            .column(Column::new(SINCE, ColumnType::Datetime).sortable())
            .action(on_row("start", START, "play").hidden_if(OFF))
            .action(
                on_row("stop", STOP, "square")
                    .confirm_with(ConfirmDetails {
                        destructive: true,
                        items: Some(NAME.to_owned()),
                        input: None,
                        ..ConfirmDetails::default()
                    })
                    .hidden_if(OFF),
            )
            .action(
                on_row("restart", RESTART, "rotate-cw")
                    .confirm()
                    .hidden_if(OFF),
            )
            .action(on_row("reload", RELOAD, "refresh-cw").hidden_if(OFF))
            .action(
                Action::new("turnOn", ActionRole::Button)
                    .function(TURN_ON)
                    .params([("ids", "$componentIds")])
                    .confirm_with(ConfirmDetails {
                        items: Some(TURNS_ON.to_owned()),
                        ..ConfirmDetails::default()
                    })
                    .hidden_if("componentOff == false"),
            )
            .action(Action::new("refresh", ActionRole::Refresh))
            .row_actions(["start", "stop", "restart", "reload", "turnOn"])
            .empty("hosting.service.empty", None)
            .invalidate_on(["hosting.service.*", "keel.component.*"]))
        .default_sort(NAME, SortDir::Asc)
        .source(ServiceSource)
}

pub(crate) fn start() -> FunctionDef {
    act(START, Verb::Start)
}

pub(crate) fn stop() -> FunctionDef {
    act(STOP, Verb::Stop)
}

pub(crate) fn restart() -> FunctionDef {
    act(RESTART, Verb::Restart)
}

pub(crate) fn reload() -> FunctionDef {
    act(RELOAD, Verb::Reload)
}

fn act(name: &str, verb: Verb) -> FunctionDef {
    function::<Pick, Done>(name)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key(NAME)
        .handler(move |call: Call<Pick>| async move {
            if !matches!(verb, Verb::Stop) {
                refuse_off(&call)?;
            }
            let host = call.require::<dyn HostExecutor>()?;
            let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
            let services = host.services();
            let unit = call.params().name.as_str();
            match verb {
                Verb::Start => services.start(unit, None).await?,
                Verb::Stop => services.stop(unit).await?,
                Verb::Restart => services.restart(unit, None).await?,
                Verb::Reload => services.reload(unit, None).await?,
            }
            Ok(Done {
                name: unit.to_owned(),
            })
        })
}

fn refuse_off(call: &Call<Pick>) -> Result<()> {
    let parts = call.require::<dyn Components>()?;
    let Some(owner) = parts
        .owner_of(&call.params().name)
        .filter(|owner| owner.stopped)
    else {
        return Ok(());
    };
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    Err(KeelError::conflict("hosting.service.error.component_off")
        .param("name", words.name(&owner))
        .param("component", owner.component))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, state: &str, memory: Option<u64>) -> ServiceRow {
        ServiceRow::of(ServiceStatus {
            name: name.to_owned(),
            state: state.to_owned(),
            installed: true,
            memory,
            since: memory.map(|_| 1_790_000_000),
            enabled: None,
        })
    }

    fn filter(value: Value) -> Filter {
        keel::sdk::serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_row_rounds_memory_up_to_mebibytes_and_reads_its_start_as_an_instant() {
        let nginx = row("nginx", ACTIVE, Some(MIB + 1));
        assert_eq!(nginx.memory_mib, Some(2));
        assert_eq!(nginx.cell(SINCE).as_deref(), Some("2026-09-21T14:13:20Z"));
        assert_eq!(row("postfix", INACTIVE, None).cell(MEMORY), None);
    }

    #[test]
    fn filters_compare_states_as_text_and_memory_as_a_number() {
        let nginx = row("nginx", ACTIVE, Some(12 * MIB));
        let postfix = row("postfix", FAILED, None);
        let failed = filter(json!({ "key": STATE, "op": "eq", "value": [FAILED] }));
        assert!(!nginx.matches(&failed));
        assert!(postfix.matches(&failed));
        let large = filter(json!({ "key": MEMORY, "op": "gt", "value": "9" }));
        assert!(nginx.matches(&large));
        assert!(!postfix.matches(&large));
        let not_failed = filter(json!({ "key": STATE, "op": "ne", "value": [FAILED] }));
        assert!(nginx.matches(&not_failed));
        assert!(!postfix.matches(&not_failed));
    }

    #[test]
    fn a_row_says_its_part_is_off_only_while_the_service_rests() {
        struct Echo;
        impl Texts for Echo {
            fn text(&self, _: &str, key: &str, params: &Value) -> Option<String> {
                Some(match params.get("name").and_then(Value::as_str) {
                    Some(name) => format!("{key} {name}"),
                    None => key.to_owned(),
                })
            }
        }
        let words = Words {
            texts: &Echo,
            lang: "en",
        };
        let owned = |state, stopped| {
            let owner = ServiceOwner {
                component: "hosting.ftp".to_owned(),
                title_key: "ftp".to_owned(),
                stopped,
                turn_on: vec!["hosting.site".to_owned(), "hosting.ftp".to_owned()],
                turn_on_titles: vec!["site".to_owned(), "ftp".to_owned()],
            };
            let row = row("vsftpd", state, None).owned(owner, &words);
            (
                row.component.unwrap(),
                row.component_off,
                row.stopped_by_component,
                row.turns_on,
            )
        };
        let said = "hosting.service.component.off ftp";
        for resting in [INACTIVE, FAILED] {
            assert_eq!(
                owned(resting, true),
                (said.to_owned(), true, true, Some("site, ftp".to_owned()))
            );
        }
        assert_eq!(
            owned(ACTIVE, true),
            ("ftp".to_owned(), true, false, Some("site, ftp".to_owned()))
        );
        assert_eq!(
            owned(INACTIVE, false),
            ("ftp".to_owned(), false, false, None)
        );
    }

    #[test]
    fn of_postgresql_only_the_server_for_clients_belongs_to_a_part() {
        assert_eq!(component_of("mariadb"), Some("hosting.database"));
        assert_eq!(
            component_of("postgresql@17-clients"),
            Some("hosting.database")
        );
        assert_eq!(component_of("postgresql@17-main"), None);
    }

    #[test]
    fn the_actions_are_admin_writes_and_the_list_an_admin_read() {
        for def in [start(), stop(), restart(), reload()] {
            assert_eq!(def.kind(), Kind::Action, "{}", def.name());
            assert_eq!(def.mode(), Mode::Write, "{}", def.name());
            assert_eq!(def.access().level, Level::Admin, "{}", def.name());
        }
        let list = list();
        assert_eq!(list.mode(), Mode::Read);
        assert_eq!(list.access().level, Level::Admin);
    }
}
