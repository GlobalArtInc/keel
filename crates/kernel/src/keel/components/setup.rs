use std::collections::BTreeMap;

use keel_sdk::system::call_with;
use keel_sdk::types::{CallError, TaskTitle};
use keel_sdk::{ProgramOffer, ProgramPresence, ProgramSetup, TaskHandle};

use super::super::product_setup::{
    CLASS, Claim, ERROR_INSTALLING, ERROR_REFUSED, ERROR_WITHDRAWN, Fate, News, Order, RESTARTS,
    Recipe, fate, installs, lacking, last_step, objection, offered, restart_after,
};
use super::super::products::{TASK, stored};
use super::*;
use crate::product_setup::{self, Attempts, Steps};

pub(crate) const SETUP: &str = "keel.component.setup";
pub(crate) const ON_PREVIEW: &str = "keel.component.on_preview";
const PROGRESS_ON: &str = "keel.component.setup.progress";
const ERROR_INLINE: &str = "keel.component.error.inline";
const TITLE: &str = "keel.product.setup.on_title";

fn key(id: &str) -> String {
    format!("component:{id}")
}

fn wanted<'a>(defs: impl IntoIterator<Item = &'a ComponentDef>) -> Vec<&'static str> {
    let mut programs = Vec::new();
    for program in defs.into_iter().flat_map(ComponentDef::to_install) {
        if !programs.contains(program) {
            programs.push(*program);
        }
    }
    programs
}

fn keys(switches: &Switches, ids: &[String]) -> Vec<String> {
    let installs = |id: &&String| {
        let def = switches.definition(id);
        def.is_some_and(|def| !def.to_install().is_empty())
    };
    ids.iter().filter(installs).map(|id| key(id)).collect()
}

fn wanted_by(switches: &Switches, ids: &[String]) -> Vec<&'static str> {
    wanted(ids.iter().filter_map(|id| switches.definition(id)))
}

fn names(words: &Words<'_>, switches: &Switches, ids: &[String]) -> String {
    let names = ids.iter().map(|id| words.name(switches, id)).collect();
    words.listing(names).unwrap_or_default()
}

fn own_refusal(words: &Words<'_>, defs: &[&ComponentDef], offer: &ProgramOffer) -> Option<String> {
    let refusal = offer.refusal.as_ref()?;
    let detail = refusal.detail.as_deref().filter(|said| !said.is_empty())?;
    let params = json!({ "detail": detail });
    defs.iter()
        .filter(|def| def.to_install().contains(&offer.program.as_str()))
        .find_map(|def| {
            let key = format!("{}.component.refusal.{}", def.id(), refusal.key);
            words.find(&key, &params)
        })
}

fn refusal(
    words: &Words<'_>,
    defs: &[&ComponentDef],
    name: &str,
    offers: &[ProgramOffer],
) -> Option<KeelError> {
    let reason = offers
        .iter()
        .filter(|offer| offer.state != ProgramPresence::Installed)
        .find_map(|offer| {
            own_refusal(words, defs, offer)
                .or_else(|| objection(|key, params| words.find(key, params), offer))
        })?;
    let refusal = KeelError::conflict(ERROR_REFUSED);
    Some(refusal.param("name", name).param("reason", reason))
}

fn busy(name: String, task: Id) -> KeelError {
    KeelError::conflict(ERROR_INSTALLING)
        .param("name", name)
        .param("task", task.to_string())
}

fn brings_nothing(offer: &ProgramOffer) -> bool {
    offer.state == ProgramPresence::Installed
        || (offer.packages.is_empty() && offer.download == Some(0))
}

fn has_its_packages(def: &ComponentDef, offers: &[ProgramOffer]) -> bool {
    let programs = def.to_install();
    let is_whole = |program: &&'static str| {
        let mut offers = offers.iter();
        offers.any(|offer| offer.program == **program && brings_nothing(offer))
    };
    !programs.is_empty() && programs.iter().all(is_whole)
}

pub(crate) fn on_preview() -> FunctionDef {
    function::<Pick, ConfirmPreview>(ON_PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Pick>| async move {
            let ids = &call.params().ids;
            let switches = call.require::<Switches>()?;
            let registry = registry_of(&call)?;
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            switches
                .may_turn_on(call.db(), ids)
                .await
                .map_err(|error| refused(&switches, &words, error))?;
            let defs: Vec<&ComponentDef> = ids
                .iter()
                .filter_map(|id| switches.definition(id))
                .collect();
            let programs = wanted(defs.iter().copied());
            let asking = call_with(&call, ());
            let (offers, surveys) = tokio::join!(
                offered(&asking, &programs),
                join_all(defs.iter().map(|def| surveyed(&call, &registry, def))),
            );
            let name = names(&words, &switches, ids);
            let title = Some(words.say(TITLE, json!({ "name": name })));
            if let Some(refusal) = refusal(&words, &defs, &name, &offers) {
                let refusal = refusal.to_call_error();
                return Ok(ConfirmPreview {
                    title,
                    banner: Some(words.say(&refusal.key, Value::Object(refusal.params))),
                    banner_status: Some(NoteTone::Warning),
                    refused: true,
                    ..ConfirmPreview::default()
                });
            }
            let lacks = defs
                .iter()
                .zip(surveys)
                .filter(|(def, _)| !has_its_packages(def, &offers))
                .flat_map(|(_, programs)| programs)
                .filter(|program| {
                    matches!(program.state, ProgramState::Absent | ProgramState::Partial)
                });
            let what = words.listing(lacks.map(|program| program.title).collect());
            let is_left = offers.is_empty() || !offers.iter().all(brings_nothing);
            let what = what.or_else(|| is_left.then(|| name.clone()));
            let first =
                what.map(|what| installs(|key, params| words.say(key, params), &what, &offers));
            let has_services = defs.iter().any(|def| def.services().is_some());
            let starts =
                has_services.then(|| words.say("keel.component.setup.starts", Value::Null));
            let warnings = defs
                .iter()
                .filter_map(|def| def.warns_key())
                .map(|key| words.say(key, Value::Null));
            let is_restarted = defs.iter().any(|def| def.needs_restart());
            let restarts = is_restarted.then(|| words.say(RESTARTS, Value::Null));
            Ok(ConfirmPreview {
                title,
                items: first
                    .into_iter()
                    .chain(starts)
                    .chain(warnings)
                    .chain(restarts)
                    .collect(),
                ..ConfirmPreview::default()
            })
        })
}

pub(super) async fn begun(call: &Call<Pick>) -> Result<Option<Id>> {
    let ids = &call.params().ids;
    let switches = call.require::<Switches>()?;
    let programs = wanted_by(&switches, ids);
    if programs.is_empty() {
        return Ok(None);
    }
    let keys = keys(&switches, ids);
    let lacks = lacking(&call_with(call, ()), &programs).await;
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    let tx = call.tx()?;
    let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
    let mut live = None;
    let mut broken = false;
    for key in &keys {
        match fate(call, &attempts, key).await? {
            Fate::Live(task) => live = live.or(Some((key, task))),
            Fate::Failed(..) | Fate::Cancelled(_) => broken = true,
            Fate::Over => {}
        }
    }
    if let Some((key, task)) = live {
        let pressed = attempts.get(key).map(|attempt| &attempt.pressed);
        let is_same = pressed.is_some_and(|pressed| ids.iter().all(|id| pressed.contains(id)));
        return if is_same {
            Ok(Some(task))
        } else {
            Err(busy(names(&words, &switches, ids), task))
        };
    }
    if !broken && lacks.is_none_or(|programs| programs.is_empty()) {
        return Ok(None);
    }
    switches
        .may_turn_on(tx, ids)
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    let order = Order {
        function: SETUP,
        params: json!({ "ids": ids }),
        title: TaskTitle::new(TITLE)?.with("name", names(&words, &switches, ids))?,
        keys,
        pressed: ids.clone(),
    };
    order.queue(call, &mut attempts).await.map(Some)
}

pub(super) async fn left(call: &Call<TurnOff>) -> Result<()> {
    let switches = call.require::<Switches>()?;
    if wanted(switches.definitions()).is_empty() {
        return Ok(());
    }
    let tx = call.tx()?;
    let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
    let ids = &call.params().ids;
    let leaning: Vec<&str> = switches.leaning(ids).map(ComponentDef::id).collect();
    for def in switches.definitions() {
        let own = key(def.id());
        let Some(attempt) = attempts.get(&own) else {
            continue;
        };
        let is_concerned =
            leaning.contains(&def.id()) || ids.iter().any(|id| attempt.pressed.contains(id));
        if is_concerned && let Fate::Live(task) = fate(call, &attempts, &own).await? {
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            return Err(busy(words.name(&switches, def.id()), task));
        }
    }
    let mut forgotten = false;
    for id in ids {
        forgotten |= attempts.remove(&key(id)).is_some();
    }
    if forgotten {
        product_setup::write(tx, &attempts).await.map_err(stored)?;
    }
    Ok(())
}

pub(crate) fn setup() -> FunctionDef {
    function::<Pick, Switched>(SETUP)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .resumable()
        .handler(|call: Call<Pick>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let ids = &call.params().ids;
            let switches = call.require::<Switches>()?;
            let news = News {
                dispatcher: lifecycle::dispatcher(&call, SETUP)?,
                principal: call.principal().clone(),
                request_id: call.request_id().to_owned(),
                event: CHANGED,
                about: json!({ "ids": ids }),
                keys: keys(&switches, ids),
            };
            let steps = call.require::<Steps>()?;
            let outcome = run(&call, task, &news, &steps).await;
            news.close(task, &steps, outcome).await
        })
}

async fn run(
    call: &Call<Pick>,
    task: &TaskHandle,
    news: &News,
    steps: &Arc<Steps>,
) -> Result<Switched> {
    let ids = &call.params().ids;
    let switches = call.require::<Switches>()?;
    let texts = call.require::<dyn Texts>()?;
    let words = Words {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
    };
    let attempts = product_setup::attempts(call.db()).await.map_err(stored)?;
    let states = switches
        .states(call.db())
        .await
        .map_err(|error| refused(&switches, &words, error))?;
    if let Claim::Recorded = claim(&switches, &attempts, &states, ids, task.id())? {
        return Ok(Switched::unchanged(ids));
    }
    let name = names(&words, &switches, ids);
    let programs = wanted_by(&switches, ids);
    let defs: Vec<&ComponentDef> = ids
        .iter()
        .filter_map(|id| switches.definition(id))
        .collect();
    let recipe = Recipe {
        asking: call_with(call, ()),
        programs: call.require::<dyn ProgramSetup>()?,
        wanted: &programs,
        needed: &programs,
        task,
        news,
        steps,
    };
    recipe
        .install(|offers: &[ProgramOffer]| refusal(&words, &defs, &name, offers))
        .await?;
    let last = last_step(task, steps, PROGRESS_ON).await?;
    let switched = record(news, ids, task.id()).await?;
    if !switched.changed {
        news.moved().await;
    }
    if let Err(error) = task.progress(last, Some(last), Some(PROGRESS_ON)).await {
        tracing::warn!(components = ?ids, error = %error, "the last step of components is not reported");
    }
    Ok(switched)
}

fn claim(
    switches: &Switches,
    attempts: &Attempts,
    states: &BTreeMap<String, ComponentState>,
    ids: &[String],
    task: Id,
) -> Result<Claim> {
    let ours = |key: &String| {
        let attempt = attempts.get(key);
        attempt.is_some_and(|attempt| attempt.task == task)
    };
    let keys = keys(switches, ids);
    if !keys.is_empty() && keys.iter().all(ours) {
        return Ok(Claim::Ours);
    }
    let is_on = |id: &&String| states.get(*id) == Some(&ComponentState::On);
    match ids.iter().find(|id| !is_on(id)) {
        None => Ok(Claim::Recorded),
        Some(id) => Err(KeelError::conflict(ERROR_WITHDRAWN).param("id", id.as_str())),
    }
}

async fn record(news: &News, ids: &[String], task: Id) -> Result<Switched> {
    let mut switched = Switched::unchanged(ids);
    let outcome = &mut switched;
    news.dispatcher
        .unit(news.unit(), (), |call: Call<()>| async move {
            let tx = call.tx()?;
            let mut attempts = product_setup::locked(tx).await.map_err(stored)?;
            let switches = call.require::<Switches>()?;
            let texts = call.require::<dyn Texts>()?;
            let words = Words {
                texts: texts.as_ref(),
                lang: &call.principal().lang,
            };
            let states = switches
                .states(tx)
                .await
                .map_err(|error| refused(&switches, &words, error))?;
            if let Claim::Recorded = claim(&switches, &attempts, &states, ids, task)? {
                return Ok(());
            }
            attempts.retain(|_, attempt| attempt.task != task);
            product_setup::write(tx, &attempts).await.map_err(stored)?;
            *outcome = switch(&call, ids.to_vec(), ServiceTarget::Running, false).await?;
            let waiting = ids
                .iter()
                .filter_map(|id| switches.definition(id))
                .find(|def| def.needs_restart())
                .map(|def| format!("component on {}", def.id()));
            if let Some(reason) = waiting {
                restart_after(&call, &reason).await?;
            }
            Ok(())
        })
        .await?;
    tracing::info!(
        components = ?ids,
        by = news.principal.login,
        changed = switched.changed,
        "the programs of the components are installed and the components are on"
    );
    Ok(switched)
}

#[derive(Default)]
pub(super) struct Surveyed {
    lacking: Vec<&'static str>,
    fates: BTreeMap<String, Fate>,
}

pub(super) struct Found {
    pub(super) state: Option<Standing>,
    pub(super) text: Option<String>,
    pub(super) task: Option<Id>,
    pub(super) installs: bool,
    pub(super) notice: Option<Notice>,
}

impl Surveyed {
    pub(super) async fn of(call: &Call<ListQuery>, switches: &Switches) -> Result<Self> {
        let programs = wanted(switches.definitions());
        if programs.is_empty() {
            return Ok(Self::default());
        }
        let attempts = product_setup::attempts(call.db()).await.map_err(stored)?;
        let mut fates = BTreeMap::new();
        for def in switches.definitions() {
            if def.to_install().is_empty() {
                continue;
            }
            let fate = fate(call, &attempts, &key(def.id())).await?;
            fates.insert(def.id().to_owned(), fate);
        }
        let lacking = lacking(&call_with(call, ()), &programs).await;
        Ok(Self {
            lacking: lacking.unwrap_or_default(),
            fates,
        })
    }

    pub(super) fn row(
        &self,
        words: &Words<'_>,
        steps: &Steps,
        def: &ComponentDef,
        on: bool,
    ) -> Option<Found> {
        let mut found = Found {
            state: None,
            text: None,
            task: None,
            installs: false,
            notice: None,
        };
        let reason = match self.fates.get(def.id()) {
            Some(Fate::Live(task)) => {
                found.state = Some(Standing::Installing);
                found.task = Some(*task);
                found.text = steps.of(*task).map(|step| {
                    let params = json!({ "step": step.current(), "steps": step.total });
                    words.say("keel.product.setup.step", params)
                });
                return Some(found);
            }
            Some(Fate::Failed(task, reason)) => Some((*task, reason.as_ref())),
            Some(Fate::Cancelled(task)) if on => Some((*task, None)),
            _ => None,
        };
        let lacks = def.to_install().iter().any(|id| self.lacking.contains(id));
        if !lacks && reason.is_none() {
            return None;
        }
        found.installs = true;
        if on {
            found.state = Some(Standing::Unfinished);
            found.text = lacks.then(|| words.say("keel.component.state.onAbsent", Value::Null));
        }
        if let Some((task, reason)) = reason {
            found.state = found.state.or(Some(Standing::Failed));
            found.task = Some(task);
            found.notice = Some(told(words, def, on, task, reason));
        }
        Some(found)
    }
}

fn told(
    words: &Words<'_>,
    def: &ComponentDef,
    on: bool,
    task: Id,
    reason: Option<&CallError>,
) -> Notice {
    let (title, text) = if on {
        (
            "keel.product.setup.unfinished",
            "keel.component.setup.unfinished_text",
        )
    } else {
        (
            "keel.product.setup.failed",
            "keel.component.setup.failed_text",
        )
    };
    let name = words.say(def.title_key(), Value::Null);
    let mut text = words.say(text, Value::Null);
    if let Some(reason) = reason {
        let why = words.say(&reason.key, Value::Object(reason.params.clone()));
        let params = json!({ "why": why.trim_end_matches('.') });
        text = format!("{} {text}", words.say("keel.product.setup.reason", params));
    }
    Notice::new(words.say(title, json!({ "name": name })))
        .tone(NoticeTone::Danger)
        .text(text)
        .open(
            words.say("keel.product.setup.open_task", Value::Null),
            TASK,
            [("id".to_owned(), json!(task))],
        )
}
