use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use futures::FutureExt;
use futures::future::join_all;
use keel_sdk::prelude::*;
use keel_sdk::runtime::CallBuilder;
use keel_sdk::system::Texts;
use keel_sdk::{ComponentDef, ComponentFacts, MenuNode};
use tokio::time::timeout;

use super::lifecycle;
use crate::components::{ComponentState, ComponentsError, Switches};
use crate::dispatcher::CallerHandle;
use crate::home::reason;
use crate::menu;
use crate::registry::Registry;

pub(super) const LIST: &str = "keel.component.list";
pub(super) const ON: &str = "keel.component.on";
pub(super) const OFF: &str = "keel.component.off";
pub(super) const PREVIEW: &str = "keel.component.preview";
const CHANGED: &str = "keel.component.changed";
const FACTS_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Switch {
    On,
    Off,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ComponentRow {
    id: String,
    name: String,
    icon: Option<String>,
    state: Switch,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_text: Option<String>,
    sections: Option<String>,
    facts: Option<String>,
    needs: Option<String>,
    blocked: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pick {
    #[schemars(length(min = 1))]
    ids: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Switched {
    ids: Vec<String>,
    changed: bool,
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
                    .icon_from("icon"),
            )
            .column(
                Column::new("state", ColumnType::Status)
                    .map([("on", Tone::Success), ("off", Tone::Neutral)])
                    .beside()
                    .text_from("stateText"),
            )
            .column(Column::new("sections", ColumnType::Text))
            .column(Column::new("facts", ColumnType::Text))
            .column(Column::new("needs", ColumnType::Text))
            .action(
                Action::new("on", ActionRole::Group)
                    .function(ON)
                    .hidden_if("state == 'on' || blocked == true"),
            )
            .action(
                Action::new("off", ActionRole::Group)
                    .function(OFF)
                    .confirm_with(ConfirmDetails {
                        from: Some(PREVIEW.to_owned()),
                        ..ConfirmDetails::default()
                    })
                    .hidden_if("state == 'off'"),
            )
            .row_actions(["on", "off"])
            .empty("keel.component.empty", None)
            .invalidate_on(["keel.component.*"]))
        .handler(|call: Call<ListQuery>| async move { listed(&call).await })
}

pub(super) fn on() -> FunctionDef {
    function::<Pick, Switched>(ON)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Pick>| async move { switch(&call, Switch::On).await })
}

pub(super) fn off() -> FunctionDef {
    function::<Pick, Switched>(OFF)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("ids")
        .handler(|call: Call<Pick>| async move { switch(&call, Switch::Off).await })
}

pub(super) fn preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move { previewed(&call).await })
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

    fn kept(&self, key: &str, count: u64) -> Option<String> {
        if count == 0 {
            return None;
        }
        let params = json!({ "count": count });
        (count == 1)
            .then(|| self.find(&format!("{key}_kept_one"), &params))
            .flatten()
            .or_else(|| self.find(&format!("{key}_kept"), &params))
    }

    fn facts(&self, facts: &ComponentFacts) -> String {
        let lacking = facts
            .packages()
            .iter()
            .any(|(_, version)| version.is_none());
        let packages = facts
            .packages()
            .iter()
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

fn registry_of<P>(call: &Call<P>) -> Result<std::sync::Arc<Registry>> {
    call.require::<CallerHandle>()?.registry().ok_or_else(|| {
        KeelError::unavailable("keel.error.caller_unavailable").param("function", LIST)
    })
}

async fn gathered<P>(
    call: &Call<P>,
    registry: &Registry,
    def: &ComponentDef,
) -> Option<ComponentFacts> {
    let asking: Call<()> = CallBuilder::new(call.principal().clone(), call.request_id())
        .services(registry.services().clone())
        .tz(call.tz())
        .with_db(Mode::Read, call.db().clone())
        .call(());
    let gathering = AssertUnwindSafe(def.gather(asking)).catch_unwind();
    match timeout(FACTS_TIMEOUT, gathering).await {
        Ok(Ok(Ok(facts))) => Some(facts.unwrap_or_default()),
        Ok(Ok(Err(error))) => {
            tracing::warn!(component = def.id(), error = %error, "the facts of a component failed");
            None
        }
        Ok(Err(panic)) => {
            tracing::error!(
                component = def.id(),
                reason = reason(&*panic),
                "the facts of a component panicked"
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                component = def.id(),
                "the facts of a component did not come in time"
            );
            None
        }
    }
}

fn menu_place<'a>(registry: &'a Registry, node: &'a MenuNode) -> (usize, i32, &'a str, i32) {
    let group = registry
        .groups()
        .iter()
        .position(|group| group.id == menu::group_of(node.path()))
        .unwrap_or(usize::MAX);
    let (order, path) = menu::section_of(node.path())
        .and_then(|path| {
            registry
                .sections()
                .iter()
                .find(|section| section.path() == path)
        })
        .map_or((node.order_value(), node.path()), |section| {
            (section.order_value(), section.path())
        });
    (group, order, path, node.order_value())
}

fn sections(registry: &Registry, words: &Words<'_>) -> BTreeMap<String, Vec<String>> {
    let mut nodes: Vec<&MenuNode> = registry.menu().iter().collect();
    nodes.sort_by_key(|node| (menu_place(registry, node), node.path()));
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in nodes {
        let Some(def) = registry.components().covering(node.func()) else {
            continue;
        };
        let label = match registry.function(node.func()) {
            Some(function) => menu::label_of(node, function),
            None => node.label_key(),
        };
        let Some(label) = label else {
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
    let facts = join_all(defs.iter().map(|def| gathered(call, &registry, def))).await;
    let sections = sections(&registry, &words);
    let mut rows = Vec::with_capacity(defs.len());
    let mut notes = Vec::new();
    for (def, facts) in defs.iter().zip(facts) {
        let name = words.say(def.title_key(), Value::Null);
        let state = states.get(def.id()).unwrap_or(&ComponentState::On);
        if *state == ComponentState::On
            && let Some(facts) = &facts
        {
            notes.extend(missing_note(&words, &name, sections.get(def.id()), facts));
        }
        rows.push(ComponentRow {
            id: def.id().to_owned(),
            name,
            icon: def.icon_name().map(str::to_owned),
            state: match state {
                ComponentState::On => Switch::On,
                _ => Switch::Off,
            },
            state_text: match state {
                ComponentState::OffWith(needed) => Some(words.say(
                    "keel.component.state.offWith",
                    json!({ "name": words.name(&switches, needed) }),
                )),
                _ => None,
            },
            sections: sections
                .get(def.id())
                .and_then(|listed| joined(listed.clone())),
            facts: match &facts {
                Some(facts) => Some(words.facts(facts)).filter(|text| !text.is_empty()),
                None => Some(words.say("keel.component.facts.unknown", Value::Null)),
            },
            needs: joined(
                def.needed()
                    .iter()
                    .map(|needed| words.name(&switches, needed))
                    .collect(),
            ),
            blocked: def.needed().iter().any(|needed| {
                states
                    .get(needed)
                    .is_some_and(|state| *state != ComponentState::On)
            }),
        });
    }
    let total = rows.len() as u64;
    Ok(Page::new(rows, total).notes(notes))
}

async fn switch(call: &Call<Pick>, to: Switch) -> Result<Switched> {
    let switches = call.require::<Switches>()?;
    let ids = call.params().ids.clone();
    let turned = match to {
        Switch::On => switches.turn_on(call, &ids).await,
        Switch::Off => switches.turn_off(call, &ids).await,
    };
    let changed = match turned {
        Ok(changed) => changed,
        Err(error) => {
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            return Err(refused(&switches, &words, error));
        }
    };
    if !changed.is_empty() {
        call.emit(CHANGED, &json!({ "ids": changed, "state": to }))?;
        if to == Switch::Off {
            let dispatcher = lifecycle::dispatcher(call, OFF)?;
            call.on_commit(move || dispatcher.standing_changed());
        }
    }
    Ok(Switched {
        ids,
        changed: !changed.is_empty(),
    })
}

fn refused(switches: &Switches, words: &Words<'_>, error: ComponentsError) -> KeelError {
    match error {
        ComponentsError::Unknown { id } => unknown(&id),
        ComponentsError::Needs { id, needs } => KeelError::conflict("keel.component.error.needs")
            .param("name", words.name(switches, &id))
            .param("needs", words.name(switches, &needs))
            .param("component", needs),
        ComponentsError::Stored { reason } => {
            KeelError::internal("keel.component.error.stored").param("reason", reason)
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
    if let Some(id) = call
        .params()
        .ids
        .iter()
        .find(|id| switches.definition(id).is_none())
    {
        return Err(unknown(id));
    }
    let states = switches
        .states(call.db())
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    let defs = switches.definitions();
    let chosen: Vec<&ComponentDef> = defs
        .iter()
        .filter(|def| call.params().ids.iter().any(|id| id == def.id()))
        .collect();
    let mut going: BTreeSet<&str> = chosen.iter().map(|def| def.id()).collect();
    loop {
        let before = going.len();
        for def in defs {
            if states.get(def.id()) == Some(&ComponentState::On)
                && def
                    .needed()
                    .iter()
                    .any(|needed| going.contains(needed.as_str()))
            {
                going.insert(def.id());
            }
        }
        if going.len() == before {
            break;
        }
    }
    let followers: Vec<&ComponentDef> = defs
        .iter()
        .filter(|def| going.contains(def.id()) && !chosen.iter().any(|one| one.id() == def.id()))
        .collect();
    let facts = join_all(
        defs.iter()
            .filter(|def| going.contains(def.id()))
            .map(|def| gathered(call, &registry, def)),
    )
    .await;
    let sections = sections(&registry, &words);
    let shown = |def: &ComponentDef| {
        sections.get(def.id()).map_or_else(
            || words.name(&switches, def.id()),
            |listed| listed.join(", "),
        )
    };
    let mut items: Vec<String> = chosen.iter().map(|def| shown(def)).collect();
    items.extend(followers.iter().map(|def| {
        let needs: Vec<String> = def
            .needed()
            .iter()
            .filter(|needed| going.contains(needed.as_str()))
            .map(|needed| words.name(&switches, needed))
            .collect();
        words.say(
            "keel.component.preview.goes",
            json!({ "sections": shown(def), "needs": needs.join(", ") }),
        )
    }));
    let title = match chosen.as_slice() {
        [one] => words.say(
            "keel.component.preview.title",
            json!({ "name": words.name(&switches, one.id()) }),
        ),
        _ => words.say(
            "keel.component.preview.title_many",
            json!({ "count": chosen.len() }),
        ),
    };
    let kept: Vec<String> = facts
        .iter()
        .flatten()
        .flat_map(ComponentFacts::held)
        .filter_map(|(key, count)| words.kept(key, *count))
        .collect();
    let again = if chosen.len() == 1 {
        "keel.component.preview.again"
    } else {
        "keel.component.preview.again_many"
    };
    let banner = [
        Some(words.say("keel.component.preview.safe", Value::Null)),
        sentence(&words, kept),
        Some(words.say(again, Value::Null)),
    ];
    Ok(ConfirmPreview {
        title: Some(title),
        banner: Some(banner.into_iter().flatten().collect::<Vec<_>>().join(" ")),
        text: Some(words.say("keel.component.preview.text", Value::Null)),
        items,
    })
}

fn sentence(words: &Words<'_>, mut phrases: Vec<String>) -> Option<String> {
    let mut joined = phrases.pop()?;
    if !phrases.is_empty() {
        joined = words.say(
            "keel.component.preview.and",
            json!({ "first": phrases.join(", "), "last": joined }),
        );
    }
    let mut chars = joined.chars();
    let first = chars.next()?;
    Some(format!("{}{}.", first.to_uppercase(), chars.as_str()))
}
