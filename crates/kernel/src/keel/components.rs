pub(super) mod setup;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::join_all;
use keel_sdk::prelude::*;
use keel_sdk::runtime::CallBuilder;
use keel_sdk::system::{Caller, CallerOptions, TaskRunner, TaskSpec, Texts};
use keel_sdk::types::TaskLink;
use keel_sdk::{ComponentDef, ComponentFacts, MenuNode, ProgramSwitch, ServiceNow, ServiceTarget};
use keel_types::ui::{Action as WireAction, ColumnLink, Confirm, ScreenUi};
use keel_types::{Expr, Scope};
use serde_json::Map;
use tokio::time::timeout;

use super::lifecycle;
use super::products::TASK;
use crate::components::{
    Aim, ComponentState, ComponentsError, Outlook, Switches, belongs, declared, program_id,
};
use crate::dispatcher::{CallerHandle, Unit};
use crate::home::reason;
use crate::menu;
use crate::product_setup::Steps;
use crate::registry::Registry;

pub(crate) const LIST: &str = "keel.component.list";
pub(super) const ON: &str = "keel.component.on";
pub(super) const OFF: &str = "keel.component.off";
pub(super) const PREVIEW: &str = "keel.component.preview";
pub(crate) const REMOVAL: &str = "keel.component.removal";
pub(super) const SETTLE: &str = "keel.component.settle";
const CHANGED: &str = "keel.component.changed";
const SETTLED: &str = "keel.component.settled";
const CLASS: &str = "component";
const ON_CAPTION: &str = "keel.component.action.on";
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);
const PROGRAMS_TIMEOUT: Duration = Duration::from_secs(4);
const FACTS: &str = "facts";
const OPEN: &str = "openScreen";
const STATE: &str = "state";
const TASK_ID: &str = "taskId";
const PROGRAM: &str = "program";
const REMOVE_ID: &str = "removeId";
const REMOVE_WITH: &str = "removeWith";
const HIDE: &str = "hide";
const INSTALL: &str = "install";
const MODULES: &str = "modules";
const REMOVE: &str = "remove";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Standing {
    On,
    Off,
    Hidden,
    Running,
    Stopped,
    Installed,
    Partial,
    Absent,
    Installing,
    Failed,
    Unfinished,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ComponentRow {
    id: String,
    name: String,
    icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<Standing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_text: Option<String>,
    sections: Option<String>,
    facts: Option<String>,
    needs: Option<String>,
    blocked: bool,
    startable: bool,
    stoppable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    installs: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_id: Option<Id>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    program: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_screen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remove_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remove_with: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pick {
    #[schemars(length(min = 1))]
    ids: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Removing {
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct TurnOff {
    #[schemars(length(min = 1))]
    ids: Vec<String>,
    #[serde(default)]
    hide: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Settle {
    #[schemars(length(min = 1))]
    ids: Vec<String>,
    #[serde(default)]
    raise: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Switched {
    ids: Vec<String>,
    changed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    services: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<TaskLink>,
}

impl Switched {
    fn unchanged(ids: &[String]) -> Self {
        Self {
            ids: ids.to_vec(),
            changed: false,
            services: Vec::new(),
            task: None,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Settled {
    ids: Vec<String>,
    stopped: Vec<String>,
    started: Vec<String>,
}

fn behind_window(id: &str) -> Action {
    Action::new(id, ActionRole::Group)
        .label(ON_CAPTION)
        .function(ON)
        .confirm_with(ConfirmDetails {
            from: Some(setup::ON_PREVIEW.to_owned()),
            ..ConfirmDetails::default()
        })
}

pub(super) fn list() -> FunctionDef {
    function::<ListQuery, Page<ComponentRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("keel.component.list.title")
            .column(
                Column::new("name", ColumnType::Text)
                    .primary()
                    .icon_from("icon")
                    .nested_from(PROGRAM),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([
                        ("on", Tone::Success),
                        ("off", Tone::Neutral),
                        ("hidden", Tone::Neutral),
                        ("running", Tone::Success),
                        ("stopped", Tone::Neutral),
                        ("installed", Tone::Neutral),
                        ("partial", Tone::Warning),
                        ("absent", Tone::Neutral),
                        ("installing", Tone::Info),
                        ("failed", Tone::Danger),
                        ("unfinished", Tone::Warning),
                    ])
                    .beside()
                    .text_from("stateText"),
            )
            .column(Column::new(FACTS, ColumnType::Text))
            .column(Column::new("sections", ColumnType::Text))
            .action(
                Action::new("on", ActionRole::Group)
                    .function(ON)
                    .hidden_if("startable == false || installs"),
            )
            .action(behind_window("on_install").hidden_if("!installs"))
            .action(behind_window("on_mixed").hidden_if("startable == false && !installs"))
            .action(
                Action::new("off", ActionRole::Group)
                    .function(OFF)
                    .confirm_with(ConfirmDetails {
                        from: Some(PREVIEW.to_owned()),
                        ..ConfirmDetails::default()
                    })
                    .hidden_if("stoppable == false"),
            )
            .row_actions(["on", "on_install", "off"])
            .empty("keel.component.empty", None)
            .invalidate_on(["keel.component.*"]))
        .handler(|call: Call<ListQuery>| async move { listed(&call).await })
}

#[derive(Debug, Default)]
pub(crate) struct ProgramLinks {
    pub install: BTreeSet<String>,
    pub modules: Option<String>,
    pub remove: BTreeMap<String, String>,
    pub switches: bool,
    pub tasks: bool,
}

pub(crate) fn link_programs(ui: &mut ScreenUi, links: &ProgramLinks) {
    let screens: BTreeSet<&String> = links.install.iter().chain(&links.modules).collect();
    for column in ui.columns.iter_mut().filter(|column| column.key == FACTS) {
        column.links = screens
            .iter()
            .map(|screen| ColumnLink {
                when: Expr::Eq(OPEN.to_owned(), json!(screen)),
                screen: Some((*screen).clone()),
                params: Map::new(),
            })
            .collect();
    }
    for column in ui.columns.iter_mut().filter(|column| column.key == STATE) {
        let to_task = || ColumnLink {
            when: Expr::Truthy(TASK_ID.to_owned()),
            screen: Some(TASK.to_owned()),
            params: Map::from_iter([("id".to_owned(), json!(format!("${TASK_ID}")))]),
        };
        column.links = links.tasks.then(to_task).into_iter().collect();
    }
    let absent = json!(Standing::Absent);
    let elsewhere = |screen: &str| Expr::Ne(OPEN.to_owned(), json!(screen));
    let opens = |id: &str, screen: &str, unless: Expr| WireAction {
        screen: Some(screen.to_owned()),
        params: Map::from_iter([("id".to_owned(), json!("$screen.params.id"))]),
        hidden_if: Some(Expr::Or(vec![elsewhere(screen), unless])),
        ..button(id)
    };
    let mut actions = Vec::new();
    if let Some(screen) = &links.modules {
        let absent = Expr::Eq(STATE.to_owned(), absent.clone());
        actions.push(WireAction {
            row_only: true,
            ..opens(MODULES, screen, absent)
        });
    }
    for (nth, screen) in links.install.iter().enumerate() {
        let there = Expr::And(vec![
            Expr::Ne(STATE.to_owned(), absent.clone()),
            Expr::Ne(STATE.to_owned(), json!(Standing::Partial)),
        ]);
        actions.push(numbered(nth, opens(INSTALL, screen, there)));
    }
    for (nth, (function, window)) in links.remove.iter().enumerate() {
        let unoffered = Expr::Empty(REMOVE_ID.to_owned());
        let hidden_if = if links.remove.len() > 1 {
            let others = Expr::Ne(REMOVE_WITH.to_owned(), json!(function));
            Expr::Or(vec![unoffered, others])
        } else {
            unoffered
        };
        let remove = WireAction {
            function: Some(function.clone()),
            params: Map::from_iter([("id".to_owned(), json!(format!("${REMOVE_ID}")))]),
            hidden_if: Some(hidden_if),
            confirm: Some(Confirm::Detailed(ConfirmDetails {
                destructive: true,
                input: Some(ConfirmInput::Name),
                from: Some(window.clone()),
                ..ConfirmDetails::default()
            })),
            ..button(REMOVE)
        };
        actions.push(numbered(nth, remove));
    }
    ui.fixed_if = (links.install.is_empty() && links.remove.is_empty() && !links.switches)
        .then(|| Expr::Truthy(PROGRAM.to_owned()));
    ui.row_actions
        .extend(actions.iter().map(|action| action.id.clone()));
    ui.actions.extend(actions);
}

fn numbered(nth: usize, action: WireAction) -> WireAction {
    if nth == 0 {
        return action;
    }
    WireAction {
        id: format!("{}_{}", action.id, nth + 1),
        label: Some(format!("keel.component.action.{}", action.id)),
        ..action
    }
}

pub(super) fn button(id: &str) -> WireAction {
    WireAction {
        id: id.to_owned(),
        role: ActionRole::Button,
        screen: None,
        function: None,
        icon: None,
        default: false,
        params: Map::new(),
        confirm: None,
        hidden_if: None,
        formats: Vec::new(),
        disabled: None,
        count_from: None,
        row_only: false,
        notice_only: false,
        label: None,
    }
}

pub(super) fn on() -> FunctionDef {
    function::<Pick, Switched>(ON)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .audit_result()
        .handler(|call: Call<Pick>| async move {
            let ids = call.params().ids.clone();
            if let Some(task) = setup::begun(&call).await? {
                return Ok(Switched {
                    task: Some(TaskLink { id: task }),
                    ..Switched::unchanged(&ids)
                });
            }
            switch(&call, ids, ServiceTarget::Running, false).await
        })
}

pub(super) fn off() -> FunctionDef {
    function::<TurnOff, Switched>(OFF)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .audit_result()
        .handler(|call: Call<TurnOff>| async move {
            let TurnOff { ids, hide } = call.params();
            setup::left(&call).await?;
            switch(&call, ids.clone(), ServiceTarget::Stopped, *hide).await
        })
}

pub(super) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move { previewed(&call).await })
}

pub(super) fn removal() -> FunctionDef {
    function::<Removing, ConfirmPreview>(REMOVAL)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Removing>| async move {
            let registry = registry_of(&call)?;
            let switches = call.require::<Switches>()?;
            let removal = Linked::of(&registry).asked.and_then(|function| {
                let sources = switches.definitions().iter();
                sources
                    .filter_map(ComponentDef::program_source)
                    .flat_map(|programs| programs.removals())
                    .find(|removal| removal.function == function)
            });
            let Some(removal) = removal else {
                return Err(unknown(&call.params().id));
            };
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            Ok(ConfirmPreview {
                text: Some(words.say(&removal.confirm_key, Value::Null)),
                ..ConfirmPreview::default()
            })
        })
}

pub(super) async fn learn(call: Call<Value>) -> Result<Before> {
    let Pick { ids } = serde_json::from_value(call.params().clone())?;
    let switches = call.require::<Switches>()?;
    let registry = registry_of(&call)?;
    let touched = switches.touched(&ids);
    join_all(touched.map(|def| looked(&call, &registry, def))).await;
    Ok(Before::Proceed)
}

pub(super) async fn examine(call: Call<Value>) -> Result<Before> {
    let TurnOff { ids, hide } = serde_json::from_value(call.params().clone())?;
    if hide {
        return Ok(Before::Proceed);
    }
    let switches = call.require::<Switches>()?;
    let registry = registry_of(&call)?;
    let chosen = switches.chosen(&ids);
    let touched = switches.touched(&ids);
    let (present, _) = tokio::join!(
        installed(&call, &registry, &switches, &chosen),
        join_all(touched.map(|def| looked(&call, &registry, def))),
    );
    present.map(|()| Before::Proceed)
}

async fn installed<P>(
    call: &Call<P>,
    registry: &Registry,
    switches: &Switches,
    ids: &[String],
) -> Result<()> {
    let programs: Vec<(&ComponentDef, &ProgramSwitch)> =
        ids.iter().filter_map(|id| switches.program(id)).collect();
    let surveys = join_all(
        programs
            .iter()
            .map(|(def, _)| surveyed(call, registry, def)),
    )
    .await;
    for ((_, switch), listed) in programs.iter().zip(surveys) {
        let found = listed.into_iter().find(|now| now.id == switch.program());
        match found.as_ref().map(|now| now.state) {
            Some(ProgramState::Running | ProgramState::Stopped | ProgramState::Installed) => {}
            Some(ProgramState::Absent | ProgramState::Partial) => {
                return Err(KeelError::conflict("keel.component.error.program_absent")
                    .param("name", switch.title()));
            }
            Some(ProgramState::Unknown) | None => {
                let note = found.and_then(|now| now.note);
                return Err(KeelError::unavailable("keel.error.unavailable")
                    .param("name", switch.title())
                    .param("detail", note));
            }
        }
    }
    Ok(())
}

pub(super) fn settle() -> FunctionDef {
    function::<Settle, Settled>(SETTLE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Settle>| async move { settled(&call).await })
}

struct Words<'a> {
    texts: &'a dyn Texts,
    lang: &'a str,
}

impl Words<'_> {
    fn find(&self, key: &str, params: &Value) -> Option<String> {
        self.texts.text(self.lang, key, params)
    }

    fn say(&self, key: &str, params: Value) -> String {
        self.find(key, &params).unwrap_or_else(|| key.to_owned())
    }

    fn name(&self, switches: &Switches, id: &str) -> String {
        if let Some((_, switch)) = switches.program(id) {
            return switch.title().to_owned();
        }
        match switches.definition(id) {
            Some(def) => self.say(def.title_key(), Value::Null),
            None => id.to_owned(),
        }
    }

    fn held(&self, key: &str, count: u64) -> String {
        let params = json!({ "count": count });
        let form = match count {
            0 => Some("_zero"),
            1 => Some("_one"),
            _ => None,
        };
        form.and_then(|form| self.find(&format!("{key}{form}"), &params))
            .unwrap_or_else(|| self.say(key, params))
    }

    fn fate(&self, key: &str, count: u64, fate: &str) -> Option<String> {
        if count == 0 {
            return None;
        }
        let params = json!({ "count": count });
        (count == 1)
            .then(|| self.find(&format!("{key}_{fate}_one"), &params))
            .flatten()
            .or_else(|| self.find(&format!("{key}_{fate}"), &params))
    }

    fn fates<'f>(
        &self,
        facts: impl IntoIterator<Item = &'f ComponentFacts>,
        fate: &str,
    ) -> Vec<String> {
        facts
            .into_iter()
            .flat_map(ComponentFacts::held)
            .filter_map(|(key, count)| self.fate(key, *count, fate))
            .collect()
    }

    fn fates_while_hidden<'f>(
        &self,
        facts: impl IntoIterator<Item = &'f ComponentFacts>,
    ) -> Vec<String> {
        facts
            .into_iter()
            .flat_map(ComponentFacts::held)
            .filter_map(|(key, count)| {
                self.fate(key, *count, "hidden")
                    .or_else(|| self.fate(key, *count, "kept"))
            })
            .collect()
    }

    fn listing(&self, mut names: Vec<String>) -> Option<String> {
        let last = names.pop()?;
        if names.is_empty() {
            return Some(last);
        }
        Some(self.say(
            "keel.component.preview.and",
            json!({ "first": names.join(", "), "last": last }),
        ))
    }

    fn told(&self, key: &str, services: &[String]) -> Option<String> {
        self.told_of(key, "", services)
    }

    fn told_of(&self, key: &str, name: &str, services: &[String]) -> Option<String> {
        let form = if services.len() > 1 { "_many" } else { "" };
        let services = self.listing(services.to_vec())?;
        let params = json!({ "name": name, "services": services });
        self.find(&format!("{key}{form}"), &params)
            .or_else(|| Some(self.say(key, params)))
    }

    fn facts(&self, facts: &ComponentFacts, versions: bool) -> String {
        let lacking = facts
            .packages()
            .iter()
            .any(|(_, version)| version.is_none());
        let packages = facts
            .packages()
            .iter()
            .filter(|_| versions)
            .map(|(name, version)| match version {
                Some(version) => format!("{name} {version}"),
                None => self.say("keel.component.facts.missing", json!({ "name": name })),
            });
        let held = facts
            .held()
            .iter()
            .filter(|(_, count)| *count > 0 || !lacking)
            .map(|(key, count)| self.held(key, *count));
        packages.chain(held).collect::<Vec<_>>().join(", ")
    }
}

fn registry_of<P>(call: &Call<P>) -> Result<Arc<Registry>> {
    call.require::<CallerHandle>()?.registry().ok_or_else(|| {
        KeelError::unavailable("keel.error.caller_unavailable").param("function", LIST)
    })
}

fn asking<P>(call: &Call<P>, registry: &Registry) -> Call<()> {
    CallBuilder::new(call.principal().clone(), call.request_id())
        .services(registry.services().clone())
        .tz(call.tz())
        .with_db(Mode::Read, call.db().clone())
        .call(())
}

async fn answered<T>(
    def: &ComponentDef,
    asked: &'static str,
    patience: Duration,
    answer: impl Future<Output = Result<T>>,
) -> Option<T> {
    match timeout(patience, AssertUnwindSafe(answer).catch_unwind()).await {
        Ok(Ok(Ok(answer))) => Some(answer),
        Ok(Ok(Err(error))) => {
            tracing::warn!(component = def.id(), asked, error = %error, "a component failed to answer");
            None
        }
        Ok(Err(panic)) => {
            tracing::error!(
                component = def.id(),
                asked,
                reason = reason(&*panic),
                "a component panicked"
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                component = def.id(),
                asked,
                "a component did not answer in time"
            );
            None
        }
    }
}

async fn gathered<P>(
    call: &Call<P>,
    registry: &Registry,
    def: &ComponentDef,
) -> Option<ComponentFacts> {
    let gathering = def.gather(asking(call, registry));
    let facts = answered(def, "facts", ANSWER_TIMEOUT, gathering).await?;
    Some(facts.unwrap_or_default())
}

async fn looked<P>(
    call: &Call<P>,
    registry: &Registry,
    def: &ComponentDef,
) -> Option<Vec<ServiceNow>> {
    let Some(services) = def.services() else {
        return Some(Vec::new());
    };
    let looking = services.look(asking(call, registry));
    let found = answered(def, "services", ANSWER_TIMEOUT, looking).await?;
    let names = found.iter().map(|now| now.name.clone()).collect();
    registry.components().learn(def.id(), names);
    Some(found)
}

async fn surveyed<P>(call: &Call<P>, registry: &Registry, def: &ComponentDef) -> Vec<ProgramNow> {
    let Some(programs) = def.program_source() else {
        return Vec::new();
    };
    let asking = asking(call, registry);
    answered(def, "programs", PROGRAMS_TIMEOUT, programs.list(&asking))
        .await
        .unwrap_or_default()
}

#[derive(Default)]
struct Linked<'a> {
    screens: BTreeSet<&'a str>,
    removes: BTreeSet<&'a str>,
    asked: Option<&'a str>,
}

impl<'a> Linked<'a> {
    fn of(registry: &'a Registry) -> Self {
        let list = registry.function(LIST);
        let Some(ui) = list.and_then(|list| list.descriptor().ui.as_ref()) else {
            return Self::default();
        };
        let links = ui.columns.iter().flat_map(|column| &column.links);
        let removals = || {
            let actions = ui.actions.iter();
            actions.filter(|action| action.id.starts_with(REMOVE))
        };
        let asking = removals().find(|action| {
            matches!(&action.confirm, Some(Confirm::Detailed(details))
                if details.from.as_deref() == Some(REMOVAL))
        });
        Self {
            screens: links.filter_map(|link| link.screen.as_deref()).collect(),
            removes: removals()
                .filter_map(|action| action.function.as_deref())
                .collect(),
            asked: asking.and_then(|action| action.function.as_deref()),
        }
    }
}

struct Handle {
    off: bool,
    moving: bool,
    text: Option<String>,
    runs: bool,
}

fn program_row(
    words: &Words<'_>,
    def: &ComponentDef,
    on: bool,
    linked: &Linked<'_>,
    program: ProgramNow,
    handle: Option<Handle>,
) -> ComponentRow {
    let (startable, stoppable) = match &handle {
        Some(handle) if on && !handle.moving => match (handle.off, program.state) {
            (true, ProgramState::Unknown) => (false, false),
            (true, _) => (true, handle.runs),
            (false, ProgramState::Stopped) => (true, true),
            (false, ProgramState::Running | ProgramState::Installed) => (false, true),
            (false, _) => (false, false),
        },
        _ => (false, false),
    };
    let off = handle.as_ref().is_some_and(|handle| handle.off);
    let free = on && !off && !handle.as_ref().is_some_and(|handle| handle.moving);
    let covers = format!("{}.component.program.{}", def.id(), program.id);
    let open = program
        .open
        .filter(|open| free && linked.screens.contains(open.screen.as_str()));
    let (remove_id, remove_with) = program
        .removal
        .filter(|removal| free && linked.removes.contains(removal.function.as_str()))
        .map(|removal| (removal.id, removal.function))
        .unzip();
    let (label, screen) = match open {
        Some(open) => (
            Some(match program.count {
                Some(count) => words.held(&open.label_key, count),
                None => words.say(&open.label_key, Value::Null),
            }),
            Some(open.screen),
        ),
        None => (None, None),
    };
    ComponentRow {
        id: format!("{}:{}", def.id(), program.id),
        name: program.title,
        icon: None,
        state: match program.state {
            _ if off => Some(Standing::Off),
            ProgramState::Running => Some(Standing::Running),
            ProgramState::Stopped => Some(Standing::Stopped),
            ProgramState::Installed => Some(Standing::Installed),
            ProgramState::Partial => Some(Standing::Partial),
            ProgramState::Absent => Some(Standing::Absent),
            ProgramState::Unknown => None,
        },
        state_text: handle.and_then(|handle| handle.text),
        sections: words.find(&covers, &Value::Null),
        facts: joined(
            [program.version, program.note, label]
                .into_iter()
                .flatten()
                .collect(),
        ),
        needs: None,
        blocked: false,
        startable,
        stoppable,
        installs: false,
        task_id: None,
        program: true,
        open_screen: screen,
        remove_id,
        remove_with,
    }
}

fn labelled<'n>(def: &ComponentDef, names: impl IntoIterator<Item = &'n String>) -> Vec<String> {
    names
        .into_iter()
        .map(|name| match def.services() {
            Some(services) => services.label(name),
            None => name.clone(),
        })
        .collect()
}

fn named<'n>(
    def: &ComponentDef,
    services: impl IntoIterator<Item = &'n ServiceNow>,
) -> Vec<String> {
    labelled(def, services.into_iter().map(|now| &now.name))
}

fn presumed(switches: &Switches, def: &ComponentDef, only: &[String]) -> Vec<String> {
    let mut found = switches.services_of(def);
    found.retain(|name| {
        def.services()
            .and_then(|services| services.declared(name))
            .is_some_and(|declared| only.contains(&declared))
    });
    if found.is_empty() {
        return only.to_vec();
    }
    found
}

fn served_by(
    def: &ComponentDef,
    switch: &ProgramSwitch,
    services: Option<&[ServiceNow]>,
) -> Option<Vec<ServiceNow>> {
    let of_program = |now: &&ServiceNow| belongs(def, switch, &now.name);
    Some(services?.iter().filter(of_program).cloned().collect())
}

struct Expected<'a> {
    only: &'a [String],
    services: Option<&'a [ServiceNow]>,
    heading: Option<ServiceTarget>,
}

fn mismatch(
    words: &Words<'_>,
    switches: &Switches,
    def: &ComponentDef,
    expected: &Expected<'_>,
    target: ServiceTarget,
) -> Option<String> {
    let Expected {
        only,
        services,
        heading,
    } = *expected;
    let (moving, unknown, wrong, later) = match target {
        ServiceTarget::Stopped => (
            "keel.component.state.stopping",
            "keel.component.state.offUnknown",
            "keel.component.state.offRunning",
            "keel.component.state.offBoot",
        ),
        ServiceTarget::Running => (
            "keel.component.state.starting",
            "keel.component.state.onUnknown",
            "keel.component.state.onStopped",
            "keel.component.state.onNoBoot",
        ),
    };
    let underway = heading == Some(target);
    let Some(services) = services else {
        let key = if underway { moving } else { unknown };
        return words.told(key, &labelled(def, &presumed(switches, def, only)));
    };
    let due: Vec<&ServiceNow> = services.iter().filter(|now| !now.is(target)).collect();
    if underway {
        return words.told(moving, &named(def, due));
    }
    let running = target == ServiceTarget::Running;
    let against = named(
        def,
        due.iter().copied().filter(|now| now.running != running),
    );
    words
        .told(wrong, &against)
        .or_else(|| words.told(later, &named(def, due)))
}

fn section_at<'a>(registry: &'a Registry, path: &str) -> Option<&'a MenuSection> {
    let mut sections = registry.sections().iter();
    sections.find(|section| section.path() == path)
}

fn menu_place<'a>(registry: &'a Registry, node: &'a MenuNode) -> (usize, Vec<(i32, &'a str)>) {
    let group = registry
        .groups()
        .iter()
        .position(|group| group.id == menu::group_of(node.path()))
        .unwrap_or(usize::MAX);
    let mut place = vec![(node.order_value(), node.path())];
    let mut path = node.path();
    while let Some(parent) = menu::parent_of(path) {
        if let Some(section) = section_at(registry, parent) {
            place.push((section.order_value(), section.path()));
        }
        path = parent;
    }
    place.reverse();
    (group, place)
}

fn placed(registry: &Registry) -> impl Iterator<Item = (&MenuNode, &ComponentDef)> {
    let mut nodes: Vec<&MenuNode> = registry.menu().iter().collect();
    nodes.sort_by_cached_key(|node| menu_place(registry, node));
    nodes
        .into_iter()
        .filter_map(|node| Some((node, registry.components().covering(node.func())?)))
}

fn label_of<'a>(registry: &'a Registry, node: &'a MenuNode) -> Option<&'a str> {
    match registry.function(node.func()) {
        Some(function) => menu::label_of(node, function),
        None => node.label_key(),
    }
}

fn sections(registry: &Registry, words: &Words<'_>) -> BTreeMap<String, Vec<String>> {
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (node, def) in placed(registry) {
        let Some(label) = label_of(registry, node) else {
            continue;
        };
        let label = words.say(label, Value::Null);
        let listed = sections.entry(def.id().to_owned()).or_default();
        if !listed.contains(&label) {
            listed.push(label);
        }
    }
    sections
}

fn entries(registry: &Registry, words: &Words<'_>, leaving: &BTreeSet<&str>) -> Vec<String> {
    let leaves = |node: &MenuNode| {
        registry
            .components()
            .covering(node.func())
            .is_some_and(|def| leaving.contains(def.id()))
    };
    let emptied = |node: &MenuNode| {
        let above = [menu::section_of(node.path()), menu::parent_of(node.path())];
        let emptied = above.into_iter().flatten().find(|path| {
            let mut entries = registry.menu().iter();
            !entries.any(|entry| menu::is_under(entry.path(), path) && !leaves(entry))
        })?;
        section_at(registry, emptied).map(MenuSection::label_key)
    };
    let mut entries: Vec<String> = Vec::new();
    for (node, _) in placed(registry).filter(|(node, _)| leaves(node)) {
        let Some(label) = emptied(node).or_else(|| label_of(registry, node)) else {
            continue;
        };
        let label = words.say(label, Value::Null);
        if !entries.contains(&label) {
            entries.push(label);
        }
    }
    entries
}

fn missing_note(
    words: &Words<'_>,
    name: &str,
    sections: Option<&Vec<String>>,
    facts: &ComponentFacts,
) -> Option<String> {
    let (package, _) = facts.packages().first()?;
    let absent = facts
        .packages()
        .iter()
        .all(|(_, version)| version.is_none());
    let empty = facts.held().iter().all(|(_, count)| *count == 0);
    (absent && empty).then(|| {
        let sections = sections.map_or_else(|| name.to_owned(), |listed| listed.join(", "));
        words.say(
            "keel.component.note.missing",
            json!({ "package": package, "sections": sections, "name": name }),
        )
    })
}

fn joined(names: Vec<String>) -> Option<String> {
    (!names.is_empty()).then(|| names.join(", "))
}

async fn listed(call: &Call<ListQuery>) -> Result<Page<ComponentRow>> {
    let switches = call.require::<Switches>()?;
    let registry = registry_of(call)?;
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    let states = switches
        .states(call.db())
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    let defs = switches.definitions();
    let asked = Instant::now();
    let headings: Vec<Option<ServiceTarget>> = defs
        .iter()
        .map(|def| switches.heading(def.id(), asked))
        .collect();
    let programs_heading: BTreeMap<String, ServiceTarget> = switches
        .program_ids()
        .filter_map(|id| {
            let heading = switches.heading(&id, asked)?;
            Some((id, heading))
        })
        .collect();
    let (setups, facts, services, programs) = tokio::join!(
        setup::Surveyed::of(call, &switches),
        join_all(defs.iter().map(|def| gathered(call, &registry, def))),
        join_all(defs.iter().map(|def| looked(call, &registry, def))),
        join_all(defs.iter().map(|def| surveyed(call, &registry, def))),
    );
    let setups = setups?;
    let steps = call.require::<Steps>()?;
    let mut notice = None;
    let sections = sections(&registry, &words);
    let linked = Linked::of(&registry);
    let mut rows = Vec::with_capacity(defs.len());
    let mut notes = Vec::new();
    let answers = defs.iter().zip(facts).zip(services).zip(headings);
    for ((((def, facts), services), heading), programs) in answers.zip(programs) {
        let name = words.say(def.title_key(), Value::Null);
        let state = states.get(def.id()).unwrap_or(&ComponentState::On);
        if *state == ComponentState::On
            && let Some(facts) = &facts
        {
            notes.extend(missing_note(&words, &name, sections.get(def.id()), facts));
        }
        let apart = |name: &str| {
            *state == ComponentState::On
                && def.program_switches().iter().any(|switch| {
                    let id = program_id(def, switch);
                    let own = states.get(&id) == Some(&ComponentState::Off)
                        || programs_heading.contains_key(&id);
                    own && belongs(def, switch, name)
                })
        };
        let mut only = declared(def);
        only.retain(|name| !apart(name));
        let mine = services.clone().map(|mut found| {
            found.retain(|now| !apart(&now.name));
            found
        });
        let expected = Expected {
            only: &only,
            services: mine.as_deref(),
            heading,
        };
        let standing = |target| mismatch(&words, &switches, def, &expected, target);
        let reached = |target| {
            mine.as_ref()
                .map(|services| services.iter().all(|now| now.is(target)))
        };
        let blocked = def.needed().iter().any(|needed| {
            states
                .get(needed)
                .is_some_and(|state| *state != ComponentState::On)
        });
        let hidden = matches!(
            state,
            ComponentState::Hidden | ComponentState::HiddenWith(_)
        );
        if hidden {
            let running = named(def, services.iter().flatten().filter(|now| now.running));
            notes.extend(words.told_of("keel.component.note.running", &name, &running));
        }
        let repeated = !programs.is_empty()
            && programs
                .iter()
                .all(|program| program.state != ProgramState::Unknown);
        let on = *state == ComponentState::On;
        let setup = setups.row(&words, &steps, def, on);
        let installing = setup.as_ref().is_some_and(|found| !found.installs);
        let row = ComponentRow {
            id: def.id().to_owned(),
            name,
            icon: def.icon_name().map(str::to_owned),
            state: Some(match state {
                ComponentState::On => Standing::On,
                ComponentState::Off | ComponentState::OffWith(_) => Standing::Off,
                ComponentState::Hidden | ComponentState::HiddenWith(_) => Standing::Hidden,
            }),
            state_text: match state {
                ComponentState::On => standing(ServiceTarget::Running),
                ComponentState::Off => standing(ServiceTarget::Stopped),
                ComponentState::OffWith(needed) => standing(ServiceTarget::Stopped).or_else(|| {
                    Some(words.say(
                        "keel.component.state.offWith",
                        json!({ "name": words.name(&switches, needed) }),
                    ))
                }),
                ComponentState::Hidden => None,
                ComponentState::HiddenWith(needed) => Some(words.say(
                    "keel.component.state.hiddenWith",
                    json!({ "name": words.name(&switches, needed) }),
                )),
            },
            sections: sections
                .get(def.id())
                .and_then(|listed| joined(listed.clone())),
            facts: match &facts {
                Some(facts) => Some(words.facts(facts, !repeated)).filter(|text| !text.is_empty()),
                None => Some(words.say("keel.component.facts.unknown", Value::Null)),
            },
            needs: joined(
                def.needed()
                    .iter()
                    .map(|needed| words.name(&switches, needed))
                    .collect(),
            ),
            blocked,
            startable: !blocked
                && !installing
                && (!on || reached(ServiceTarget::Running) == Some(false)),
            stoppable: match state {
                _ if installing => false,
                ComponentState::On => true,
                ComponentState::Hidden | ComponentState::HiddenWith(_) => def.stops(),
                ComponentState::Off | ComponentState::OffWith(_) => {
                    reached(ServiceTarget::Stopped) != Some(true)
                }
            },
            installs: !blocked && !installing && setup.is_some(),
            task_id: setup.as_ref().and_then(|found| found.task),
            program: false,
            open_screen: None,
            remove_id: None,
            remove_with: None,
        };
        rows.push(match setup {
            Some(found) => {
                notice = notice.or(found.notice);
                ComponentRow {
                    state: found.state.or(row.state),
                    state_text: found.text.or(row.state_text.filter(|_| !installing)),
                    ..row
                }
            }
            None => row,
        });
        rows.extend(programs.into_iter().map(|program| {
            let mut switched = def.program_switches().iter();
            let switch = switched.find(|switch| switch.program() == program.id);
            let handle = switch.map(|switch| {
                let id = program_id(def, switch);
                let off = states.get(&id) == Some(&ComponentState::Off);
                let own = programs_heading.get(&id).copied();
                let heading = own.or(heading.filter(|_| !off));
                let found = served_by(def, switch, services.as_deref());
                let expected = Expected {
                    only: switch.services(),
                    services: found.as_deref(),
                    heading,
                };
                let target = if off {
                    ServiceTarget::Stopped
                } else {
                    ServiceTarget::Running
                };
                let told = off || (on && heading == Some(target));
                Handle {
                    off,
                    moving: heading.is_some(),
                    text: told
                        .then(|| mismatch(&words, &switches, def, &expected, target))
                        .flatten(),
                    runs: found.is_some_and(|found| {
                        found.iter().any(|now| !now.is(ServiceTarget::Stopped))
                    }),
                }
            });
            program_row(&words, def, on, &linked, program, handle)
        }));
    }
    let total = rows.len() as u64;
    let page = Page::new(rows, total).notes(notes);
    Ok(match notice {
        Some(notice) => page.notice(notice),
        None => page,
    })
}

async fn switch<P>(
    call: &Call<P>,
    ids: Vec<String>,
    target: ServiceTarget,
    hide: bool,
) -> Result<Switched> {
    let switches = call.require::<Switches>()?;
    let turned = match target {
        ServiceTarget::Running => switches.turn_on(call, &ids).await,
        ServiceTarget::Stopped => switches.turn_off(call, &ids, hide).await,
    };
    let turned = match turned {
        Ok(turned) => turned,
        Err(error) => {
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            return Err(refused(&switches, &words, error));
        }
    };
    if !turned.changed.is_empty() {
        let state = match target {
            ServiceTarget::Running => Standing::On,
            ServiceTarget::Stopped => Standing::Off,
        };
        call.emit(CHANGED, &json!({ "ids": turned.changed, "state": state }))?;
        if target == ServiceTarget::Stopped {
            let dispatcher = lifecycle::dispatcher(call, OFF)?;
            call.on_commit(move || dispatcher.standing_changed());
        }
    }
    let switched = Switched {
        ids,
        changed: !turned.changed.is_empty(),
        services: turned.services.clone(),
        task: None,
    };
    if !turned.settling.is_empty() {
        let ticket = settle_after(call, &turned.settling, target).await?;
        call.on_commit(move || switches.queued(&turned, &ticket, target, Instant::now()));
    }
    Ok(switched)
}

async fn settle_after<P>(call: &Call<P>, ids: &[String], target: ServiceTarget) -> Result<String> {
    let params = json!({ "ids": ids, "raise": target == ServiceTarget::Running });
    let request_id = Some(call.request_id().to_owned());
    let mut principal = call.principal().clone();
    principal.scope = Scope::Functions(vec![SETTLE.to_owned()]);
    if let Some(runner) = registry_of(call)?.services().get::<dyn TaskRunner>() {
        let spec = TaskSpec {
            function: SETTLE.to_owned(),
            params,
            principal,
            class: CLASS.to_owned(),
            sequence: Vec::new(),
            resumable: true,
            request_id,
        };
        let id = runner.enqueue(call.db(), spec).await?;
        call.after_commit(move |_| async move { runner.wake(id).await });
        return Ok(id.to_string());
    }
    let caller = call.require::<CallerHandle>()?;
    call.after_commit(move |_| async move {
        let options = CallerOptions {
            request_id,
            task: None,
        };
        caller
            .call(principal, SETTLE, params, options)
            .await
            .map(drop)
    });
    Ok(call.request_id().to_owned())
}

async fn settled(call: &Call<Settle>) -> Result<Settled> {
    let Settle { ids, raise } = call.params();
    let switches = call.require::<Switches>()?;
    let registry = registry_of(call)?;
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    let underway = switches.underway(match call.task() {
        Some(task) => task.id().to_string(),
        None => call.request_id().to_owned(),
    });
    let _alone = switches.settling().lock().await;
    let targets = switches
        .targets(call.db(), ids, *raise)
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    let mut settled = Settled {
        ids: ids.clone(),
        stopped: Vec::new(),
        started: Vec::new(),
    };
    let mut running = Vec::new();
    let mut resting = Vec::new();
    let mut stopped = None;
    for Aim { def, target, only } in targets {
        let Some(services) = def.services() else {
            continue;
        };
        if only.is_empty() {
            continue;
        }
        if let Some(task) = call.task()
            && let Some(stop) = task.stop()
        {
            stopped = Some(task.stopped(stop));
            break;
        }
        let (reached, missed) = match target {
            ServiceTarget::Stopped => (&mut settled.stopped, &mut running),
            ServiceTarget::Running => (&mut settled.started, &mut resting),
        };
        match services.bring(asking(call, &registry), target, &only).await {
            Ok(outcomes) => {
                for outcome in outcomes {
                    let done = outcome.is(target);
                    note(call, def, &outcome.now.name, target, done, outcome.error).await?;
                    if done {
                        reached.push(outcome.now.name);
                    } else {
                        missed.extend(labelled(def, [&outcome.now.name]));
                    }
                }
            }
            Err(error) => {
                let names = presumed(&switches, def, &only);
                note(call, def, &names.join(", "), target, false, Some(error)).await?;
                missed.extend(labelled(def, &names));
            }
        }
    }
    drop(underway);
    announce(call, &settled).await?;
    if let Some(stopped) = stopped {
        return Err(stopped);
    }
    for (key, services) in [
        ("keel.component.error.not_stopped", running),
        ("keel.component.error.not_started", resting),
    ] {
        if let Some(services) = words.listing(services) {
            return Err(KeelError::unavailable(key).param("services", services));
        }
    }
    Ok(settled)
}

async fn note(
    call: &Call<Settle>,
    def: &ComponentDef,
    service: &str,
    target: ServiceTarget,
    done: bool,
    error: Option<KeelError>,
) -> Result<()> {
    let verdict = match (target, done) {
        (ServiceTarget::Stopped, true) => "is stopped and stays stopped after a restart",
        (ServiceTarget::Stopped, false) => "did not stop",
        (ServiceTarget::Running, true) => "runs and starts with the server",
        (ServiceTarget::Running, false) => "did not start",
    };
    let mut line = format!("{service} {verdict}");
    if let Some(error) = &error {
        line.push_str(&format!(": {}", error.key()));
        if let Some(detail) = error.params().get("detail").and_then(Value::as_str) {
            line.push_str(&format!(": {detail}"));
        }
    }
    if !done || error.is_some() {
        tracing::warn!(component = def.id(), "{line}");
    }
    match call.task() {
        Some(task) => task.log(&line).await,
        None => Ok(()),
    }
}

async fn announce(call: &Call<Settle>, settled: &Settled) -> Result<()> {
    let dispatcher = call
        .require::<CallerHandle>()?
        .dispatcher()
        .ok_or_else(|| {
            KeelError::unavailable("keel.error.caller_unavailable").param("function", SETTLE)
        })?;
    let unit = Unit {
        module: "keel",
        principal: call.principal(),
        request_id: call.request_id(),
        task: None,
    };
    let data = serde_json::to_value(settled)?;
    dispatcher
        .unit(unit, (), |call: Call<()>| async move {
            call.emit(SETTLED, &data)
        })
        .await
}

fn refused(switches: &Switches, words: &Words<'_>, error: ComponentsError) -> KeelError {
    match error {
        ComponentsError::Unknown { id } => unknown(&id),
        ComponentsError::Needs { id, needs } => KeelError::conflict("keel.component.error.needs")
            .param("name", words.name(switches, &id))
            .param("needs", words.name(switches, &needs))
            .param("component", needs),
        ComponentsError::CarriesPanel { id, proxy } => {
            KeelError::conflict("keel.component.error.carries_panel")
                .param("name", words.name(switches, &id))
                .param("id", id)
                .param("proxy", proxy.to_string())
        }
        ComponentsError::ProgramHide { id } => {
            KeelError::conflict("keel.component.error.program_hide")
                .param("name", words.name(switches, &id))
        }
        ComponentsError::Addresses { reason } => {
            KeelError::internal("keel.component.error.addresses").param("reason", reason)
        }
        ComponentsError::Stored { reason } => {
            KeelError::internal("keel.component.error.stored").param("reason", reason)
        }
        ComponentsError::Unreadable { reason } => {
            KeelError::internal("keel.component.error.unreadable").param("reason", reason)
        }
        ComponentsError::Database(error) => KeelError::from(error),
        ComponentsError::Call(error) => error,
    }
}

fn unknown(id: &str) -> KeelError {
    KeelError::validation("keel.component.error.unknown")
        .field("ids")
        .param("id", id)
}

async fn previewed(call: &Call<Pick>) -> Result<ConfirmPreview> {
    let switches = call.require::<Switches>()?;
    let registry = registry_of(call)?;
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    if let Some(id) = call.params().ids.iter().find(|id| !switches.knows(id)) {
        return Err(unknown(id));
    }
    let ids = switches.chosen(&call.params().ids);
    let mut programs = Vec::new();
    for id in &ids {
        if let Some((def, switch)) = switches.program(id) {
            programs.push((def, switch, switch.check(call.db().clone()).await?));
        }
    }
    let Outlook {
        before,
        after,
        settling,
        barred,
    } = switches
        .outlook(call.db(), &ids)
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    let picked = |def: &ComponentDef| ids.iter().any(|id| id == def.id());
    let (chosen, followers): (Vec<&ComponentDef>, Vec<&ComponentDef>) = switches
        .definitions()
        .iter()
        .filter(|def| picked(def) || before.get(def.id()) != after.get(def.id()))
        .partition(|def| picked(def));
    let parts: Vec<&ComponentDef> = switches
        .definitions()
        .iter()
        .filter(|def| {
            let mut going = chosen.iter().chain(&followers);
            going.any(|other| other.id() == def.id())
        })
        .collect();
    let served: Vec<&ComponentDef> = switches
        .definitions()
        .iter()
        .filter(|def| def.services().is_some())
        .filter(|def| {
            let mut going = parts.iter().map(|part| part.id());
            going.any(|id| id == def.id())
                || settling.iter().any(|id| id == def.id())
                || programs.iter().any(|(part, _, _)| part.id() == def.id())
        })
        .collect();
    let (facts, looks, present) = tokio::join!(
        join_all(parts.iter().map(|def| gathered(call, &registry, def))),
        join_all(served.iter().map(|def| looked(call, &registry, def))),
        installed(call, &registry, &switches, &ids),
    );
    present?;
    let facts: BTreeMap<&str, ComponentFacts> = parts
        .iter()
        .zip(facts)
        .filter_map(|(def, facts)| Some((def.id(), facts?)))
        .collect();
    let stopping: Vec<String> = programs
        .iter()
        .filter(|(def, _, _)| !settling.iter().any(|id| id == def.id()))
        .flat_map(|(def, switch, _)| {
            let mut looks = served.iter().zip(&looks);
            let look = looks.find(|(part, _)| part.id() == def.id());
            let found = served_by(def, switch, look.and_then(|(_, found)| found.as_deref()));
            falling(&switches, def, switch.services(), found)
        })
        .collect();
    let falling: BTreeMap<&str, Vec<String>> = served
        .iter()
        .zip(looks)
        .map(|(def, look)| (def.id(), falling(&switches, def, &declared(def), look)))
        .collect();
    let resting = |id: &str| falling.get(id).is_some_and(Vec::is_empty);
    let services: BTreeMap<&str, &Vec<String>> = settling
        .iter()
        .filter_map(|id| Some((id.as_str(), falling.get(id.as_str())?)))
        .filter(|(_, services)| !services.is_empty())
        .collect();
    let title = match ids.as_slice() {
        [one] => words.say(
            "keel.component.preview.title",
            json!({ "name": words.name(&switches, one) }),
        ),
        _ => words.say(
            "keel.component.preview.title_many",
            json!({ "count": ids.len() }),
        ),
    };
    let off = |states: &BTreeMap<String, ComponentState>, def: &ComponentDef| {
        matches!(
            states.get(def.id()),
            Some(ComponentState::Off | ComponentState::OffWith(_))
        )
    };
    let falls = |def: &ComponentDef| {
        let pauses = def.services().is_none() && off(&after, def) && !off(&before, def);
        pauses || services.contains_key(def.id())
    };
    let needs = |def: &ComponentDef| {
        let going = |id: &str| parts.iter().any(|part| part.id() == id);
        let needed = def.needed().iter().filter(|needed| going(needed));
        let names: Vec<String> = needed.map(|needed| words.name(&switches, needed)).collect();
        names.join(", ")
    };
    let sections = sections(&registry, &words);
    let concealed = |kept: Vec<String>| {
        let mut items: Vec<String> = chosen
            .iter()
            .map(|def| shown(&sections, &words, def).join(", "))
            .collect();
        items.extend(followers.iter().map(|def| {
            words.say(
                "keel.component.preview.goes",
                json!({ "sections": shown(&sections, &words, def).join(", "), "needs": needs(def) }),
            )
        }));
        let again = if chosen.len() == 1 {
            "keel.component.preview.again"
        } else {
            "keel.component.preview.again_many"
        };
        let safe = if settling.iter().any(|id| resting(id)) {
            "keel.component.preview.undeleted"
        } else {
            "keel.component.preview.safe"
        };
        let banner = [
            Some(words.say(safe, Value::Null)),
            sentence(&words, kept),
            Some(words.say(again, Value::Null)),
        ];
        ConfirmContent {
            banner: Some(banner.into_iter().flatten().collect::<Vec<_>>().join(" ")),
            banner_status: None,
            text: Some(words.say("keel.component.preview.text", Value::Null)),
            items,
        }
    };
    let working = parts
        .iter()
        .filter(|def| !off(&after, def) && !resting(def.id()));
    let kept = words.fates(working.filter_map(|def| facts.get(def.id())), "kept");
    if !programs.is_empty() || parts.iter().any(|def| falls(def)) {
        let names: Vec<String> = switches
            .definitions()
            .iter()
            .filter_map(|def| services.get(def.id()))
            .copied()
            .flatten()
            .cloned()
            .chain(stopping)
            .collect();
        let keeps = chosen
            .iter()
            .filter(|def| off(&after, def))
            .filter_map(|def| def.keeps_key())
            .chain(programs.iter().map(|(_, switch, _)| switch.keeps_key()))
            .map(|key| words.say(key, Value::Null));
        let banner = words
            .told("keel.component.preview.stops", &names)
            .into_iter()
            .chain(keeps)
            .chain(sentence(&words, kept));
        let mut items = Vec::new();
        for def in parts.iter().filter(|def| falls(def)) {
            let affected = facts
                .get(def.id())
                .into_iter()
                .flat_map(ComponentFacts::affected);
            for (key, count) in affected {
                let Some(text) = words.fate(key, *count, "lost") else {
                    continue;
                };
                if picked(def) {
                    items.push(text);
                    continue;
                }
                let form = if *count == 1 { "_one" } else { "" };
                items.push(words.say(
                    &format!("keel.component.preview.lost{form}"),
                    json!({ "text": text, "needs": needs(def) }),
                ));
            }
        }
        for (key, count) in programs.iter().flat_map(|(_, _, facts)| facts.affected()) {
            items.extend(words.fate(key, *count, "lost"));
        }
        let leaving: BTreeSet<&str> = parts
            .iter()
            .map(|def| def.id())
            .filter(|id| before.get(*id) == Some(&ComponentState::On))
            .collect();
        let entries = entries(&registry, &words, &leaving);
        let form = if entries.len() > 1 { "_many" } else { "" };
        if let Some(sections) = words.listing(entries) {
            items.push(words.say(
                &format!("keel.component.preview.leaves{form}"),
                json!({ "sections": sections }),
            ));
            items.push(words.say(&format!("keel.component.preview.silent{form}"), Value::Null));
        }
        let banner = banner.collect::<Vec<_>>().join(" ");
        let still = words.fates_while_hidden(
            parts
                .iter()
                .filter(|def| falls(def))
                .filter_map(|def| facts.get(def.id())),
        );
        let everything = words.fates(
            parts
                .iter()
                .filter(|def| !resting(def.id()))
                .filter_map(|def| facts.get(def.id())),
            "kept",
        );
        let banner_status = (!names.is_empty()).then_some(NoteTone::Warning);
        let form = if chosen.len() > 1 { "_many" } else { "" };
        let again = chosen.iter().any(|def| off(&before, def));
        let services = words
            .listing(names)
            .filter(|_| !again && programs.is_empty());
        let option = services.map(|services| ConfirmOption {
            param: HIDE.to_owned(),
            label: words.say(
                &format!("keel.component.preview.hide{form}"),
                json!({ "services": services }),
            ),
            hint: capitalized(&words, still),
            always: false,
            content: concealed(everything),
        });
        return Ok(ConfirmPreview {
            title: Some(title),
            banner: Some(banner),
            banner_status,
            text: (!items.is_empty())
                .then(|| words.say("keel.component.preview.changes", Value::Null)),
            items,
            option,
            ..ConfirmPreview::default()
        });
    }
    let mut content = concealed(kept);
    let option = barred.map(|(id, proxy)| {
        let form = if chosen.len() > 1 { "_many" } else { "" };
        let name = words.name(&switches, &id);
        let only = words.say(
            &format!("keel.component.preview.only_hidden{form}"),
            json!({ "name": name }),
        );
        let why = words.say(
            "keel.component.preview.carries_panel",
            json!({ "name": name, "proxy": proxy.to_string() }),
        );
        let said = [Some(why), Some(only.clone()), content.banner.take()];
        content.banner = Some(said.into_iter().flatten().collect::<Vec<_>>().join(" "));
        content.banner_status = Some(NoteTone::Warning);
        ConfirmOption {
            param: HIDE.to_owned(),
            label: only,
            hint: None,
            always: true,
            content: content.clone(),
        }
    });
    Ok(ConfirmPreview {
        title: Some(title),
        banner: content.banner,
        banner_status: content.banner_status,
        text: content.text,
        items: content.items,
        option,
        ..ConfirmPreview::default()
    })
}

fn shown(
    sections: &BTreeMap<String, Vec<String>>,
    words: &Words<'_>,
    def: &ComponentDef,
) -> Vec<String> {
    match sections.get(def.id()) {
        Some(listed) => listed.clone(),
        None => vec![words.say(def.title_key(), Value::Null)],
    }
}

fn falling(
    switches: &Switches,
    def: &ComponentDef,
    only: &[String],
    look: Option<Vec<ServiceNow>>,
) -> Vec<String> {
    match look {
        Some(services) => named(
            def,
            services
                .iter()
                .filter(|now| !now.is(ServiceTarget::Stopped)),
        ),
        None => labelled(def, &presumed(switches, def, only)),
    }
}

fn capitalized(words: &Words<'_>, phrases: Vec<String>) -> Option<String> {
    let joined = words.listing(phrases)?;
    let mut chars = joined.chars();
    let first = chars.next()?;
    Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
}

fn sentence(words: &Words<'_>, phrases: Vec<String>) -> Option<String> {
    capitalized(words, phrases).map(|text| format!("{text}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::testing::{get, module};
    use crate::loader::{Composition, Frozen};

    fn dock_init(r: &mut Registrar) -> Result<()> {
        r.section(MenuSection::new("system/dock", "dock.menu.dock", "users").own_menu())
            .section(MenuSection::new("system/dock/cargo", "dock.menu.cargo", "boxes").order(20))
            .section(MenuSection::new("system/dock/yard", "dock.menu.yard", "boxes").order(10));
        for (path, func, label, order) in [
            ("cargo/ships", "dock.sea.ships", "dock.menu.ships", 1),
            ("cargo/crews", "dock.sea.crews", "dock.menu.crews", 2),
            ("yard/desk", "dock.office.desk", "dock.menu.desk", 1),
            ("yard/cranes", "dock.land.cranes", "dock.menu.cranes", 9),
            ("trucks", "dock.land.trucks", "dock.menu.trucks", 15),
        ] {
            r.function(get(func)).menu(
                MenuNode::new(&format!("system/dock/{path}"), func)
                    .label(label)
                    .order(order),
            );
        }
        for id in ["dock.sea", "dock.land", "dock.office"] {
            r.contribute(ComponentDef::new(id, "dock.menu.dock"));
        }
        r.i18n(
            "en",
            r#"{ "dock": { "menu": { "dock": "Dock", "cargo": "Cargo", "yard": "Yard", "ships": "Ships",
                                     "crews": "Crews", "desk": "Desk", "cranes": "Cranes", "trucks": "Trucks" } } }"#,
        );
        Ok(())
    }

    module!(DOCK, "dock", [], dock_init);

    static DOCK_BUNDLE: ProductManifest = ProductManifest {
        id: "dock",
        name: "dock.menu.dock",
        version: "0.1.0",
        api: keel_types::DESCRIPTOR_VERSION,
        brand: Brand {
            logo: "dock.logo",
            hue: 30,
            chroma: 0.1,
        },
        modules: &[&DOCK],
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &[],
        i18n: &[],
        assets: &[],
        setup: None,
    };

    fn dock() -> Frozen {
        Composition::new()
            .product(&DOCK_BUNDLE)
            .resolve()
            .unwrap()
            .init()
            .unwrap()
            .freeze()
            .unwrap()
    }

    #[test]
    fn entries_stand_in_the_order_of_the_branches_above_them() {
        let frozen = dock();
        let order: Vec<&str> = placed(frozen.registry())
            .map(|(node, _)| node.func())
            .collect();
        assert_eq!(
            order,
            [
                "dock.office.desk",
                "dock.land.cranes",
                "dock.land.trucks",
                "dock.sea.ships",
                "dock.sea.crews"
            ]
        );
    }

    #[test]
    fn what_leaves_the_menu_is_named_by_the_highest_part_that_is_left_empty() {
        let frozen = dock();
        let registry = frozen.registry();
        let texts = registry.services().get::<dyn Texts>().unwrap();
        let words = Words {
            texts: texts.as_ref(),
            lang: "en",
        };
        let left = |ids: &[&str]| entries(registry, &words, &ids.iter().copied().collect());
        assert_eq!(left(&["dock.land"]), ["Cranes", "Trucks"]);
        assert_eq!(left(&["dock.sea"]), ["Cargo"]);
        assert_eq!(left(&["dock.sea", "dock.land", "dock.office"]), ["Dock"]);
    }

    #[test]
    fn a_program_row_is_picked_only_while_a_program_can_be_installed_removed_or_turned_off() {
        let target = || "yard.site.list".to_owned();
        let fixed = |links: ProgramLinks| {
            let mut ui = ScreenUi::default();
            link_programs(&mut ui, &links);
            ui.fixed_if
        };
        let held = Some(Expr::Truthy(PROGRAM.to_owned()));
        assert_eq!(fixed(ProgramLinks::default()), held);
        assert_eq!(
            fixed(ProgramLinks {
                modules: Some(target()),
                ..ProgramLinks::default()
            }),
            held
        );
        for links in [
            ProgramLinks {
                install: BTreeSet::from([target()]),
                ..ProgramLinks::default()
            },
            ProgramLinks {
                remove: BTreeMap::from([(target(), REMOVAL.to_owned())]),
                ..ProgramLinks::default()
            },
            ProgramLinks {
                switches: true,
                ..ProgramLinks::default()
            },
        ] {
            assert_eq!(fixed(links), None);
        }
    }
}
