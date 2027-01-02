use std::collections::BTreeSet;
use std::net::IpAddr;
use std::num::NonZeroU16;

use keel::prelude::*;
use keel_guard_agent::{Kept, RolledBack as Former, TrialLook, WayIn, Why};
use keel_guard_rules::rules::{Rule, Rules, What};

use super::access::{OpenTo, home, id_of, shown, sources, what_of};
use super::host::{Done, Loses, arrival, ask, change, look};
use super::ports::{NODES_OPEN, ROWS_MAX};
use super::refusal::{self, Foreign};
use super::rows::{Move, NODES, Table, in_force, is_apart, name, unreadable};
use super::words::Words;
use super::{MANAGE, READ};
use crate::ops::{KEEP, OFF, REVERT, Seen, State};
use crate::told::{POLICY, Told, WATCH_ONLY};

const GET: &str = "guard.firewall.get";
const ON: &str = "guard.firewall.on";
const PREVIEW: &str = "guard.firewall.off_preview";
const SYSTEM: &str = "guard.refused.system";
const ALREADY_ON: &str = "guard.error.on";
pub(super) const IS_OFF: &str = "guard.error.off";
const UNANSWERED: &str = "guard.error.unanswered";
const TWICE: &str = "guard.error.answered_twice";
const ONE_WAY: &str = "guard.error.ports_or_again";
const OPENS: &str = "guard.firewall.off.opens";
const ID_MAX: usize = 32;
const PORT_ID_MAX: usize = 64;
const ANSWERS_MAX: usize = ROWS_MAX as usize;
pub(super) const ADDRESSES_MAX: usize = 200;
pub(super) const NOTE_MAX: usize = 200;

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardNothing")]
struct Nothing {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardDone")]
struct Ended {}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardChange")]
struct One {
    #[schemars(length(min = 1, max = ID_MAX))]
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardAnswer",
    rename_all = "camelCase"
)]
struct Answer {
    #[schemars(length(min = 1, max = PORT_ID_MAX))]
    id: String,
    open_to: OpenTo,
    #[serde(default)]
    #[schemars(length(max = ADDRESSES_MAX))]
    addresses: Vec<String>,
    #[serde(default)]
    #[schemars(length(max = NOTE_MAX))]
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardTurnOn")]
struct TurnOn {
    #[serde(default)]
    #[schemars(length(max = ANSWERS_MAX))]
    ports: Option<Vec<Answer>>,
    #[serde(default)]
    #[schemars(length(min = 1, max = ID_MAX))]
    again: Option<String>,
    #[serde(default)]
    accept: BTreeSet<Loses>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardKept",
    rename_all = "camelCase"
)]
struct Confirmed {
    is_loaded: bool,
}

#[derive(Debug, PartialEq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardSaid")]
struct Said {
    key: String,
    params: Value,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardTrial",
    rename_all = "camelCase"
)]
struct Trial {
    id: String,
    left: u32,
    is_entered: bool,
    ssh_seen: Vec<IpAddr>,
    changes: Vec<Move>,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardWhy")]
enum Cause {
    Expired,
    Rebooted,
    Reverted,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardRolledBack",
    rename_all = "camelCase"
)]
struct RolledBack {
    id: String,
    why: Cause,
    can_repeat: bool,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "snake_case")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardWay")]
enum Way {
    Direct,
    Proxied,
    Tunnel,
    Unknown,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "GuardEntry")]
struct Entry {
    way: Way,
    address: Option<IpAddr>,
    port: Option<NonZeroU16>,
    network: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardSsh",
    rename_all = "camelCase"
)]
struct Ssh {
    is_installed: bool,
    ports: BTreeSet<NonZeroU16>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "GuardFirewall",
    rename_all = "camelCase"
)]
struct Shown {
    state: State,
    is_on: bool,
    is_manageable: bool,
    obstacle: Option<Said>,
    conflicts: Vec<Foreign>,
    rules: Option<usize>,
    trial: Option<Trial>,
    rolled_back: Option<RolledBack>,
    entry: Entry,
    ssh: Ssh,
    panel: BTreeSet<NonZeroU16>,
    nodes: BTreeSet<NonZeroU16>,
    always_from: Vec<String>,
    is_ftp_silent: bool,
    problems: Vec<Said>,
}

impl From<&Told> for Said {
    fn from(told: &Told) -> Self {
        Self {
            key: told.key.clone(),
            params: told.params.clone(),
        }
    }
}

impl From<&Former> for RolledBack {
    fn from(former: &Former) -> Self {
        Self {
            id: former.id.as_str().to_owned(),
            why: match former.why {
                Why::Expired => Cause::Expired,
                Why::Rebooted => Cause::Rebooted,
                Why::Reverted => Cause::Reverted,
            },
            can_repeat: former.rules.is_some(),
        }
    }
}

impl From<WayIn> for Entry {
    fn from(way: WayIn) -> Self {
        let (way, address, port) = match way {
            WayIn::Direct { address, port } => (Way::Direct, Some(address), Some(port)),
            WayIn::Proxied { address, port } => (Way::Proxied, Some(address), Some(port)),
            WayIn::Tunnel => (Way::Tunnel, None, None),
            WayIn::Unknown => (Way::Unknown, None, None),
        };
        Self {
            way,
            address,
            port,
            network: address.and_then(home).as_ref().map(shown),
        }
    }
}

pub(super) fn all() -> Vec<FunctionDef> {
    vec![get(), on(), off(), off_preview(), keep(), revert()]
}

fn get() -> FunctionDef {
    function::<Nothing, Shown>(GET)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let words = Words::of(&call)?;
            Ok(shown_of(look(&call).await?, &words))
        })
}

fn on() -> FunctionDef {
    function::<TurnOn, Done>(ON)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<TurnOn>| async move {
            let TurnOn {
                ports,
                again,
                accept,
            } = call.params();
            let seen = look(&call).await?;
            let rules = match (ports, again) {
                (Some(answers), None) => answered(&call, &seen, answers)?,
                (None, Some(id)) => repeated(&seen, id)?,
                _ => return Err(KeelError::validation(ONE_WAY)),
            };
            change(&call, seen.current.as_ref(), &rules, accept).await
        })
}

fn off() -> FunctionDef {
    function::<Nothing, Ended>(OFF)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            ask::<_, ()>(&call, OFF, json!({})).await?;
            Ok(Ended {})
        })
}

fn off_preview() -> FunctionDef {
    function::<Nothing, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .access(Level::Admin, READ)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let seen = look(&call).await?;
            let words = Words::of(&call)?;
            let rules = in_force(&seen)?.ok_or_else(|| KeelError::conflict(IS_OFF))?;
            Ok(ConfirmPreview {
                banner: Some(words.say(OPENS, json!({}))),
                banner_status: Some(NoteTone::Warning),
                items: Table::new(&seen, &words, Some(rules)).opened_by_turning_off(),
                ..ConfirmPreview::default()
            })
        })
}

fn keep() -> FunctionDef {
    function::<One, Confirmed>(KEEP)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<One>| async move {
            let arrival = arrival(&call).ok_or_else(|| KeelError::conflict(refusal::NO_ENTRY))?;
            let args = json!({ "id": call.params().id, "arrival": arrival });
            let Kept { is_loaded } = ask(&call, KEEP, args).await?;
            Ok(Confirmed { is_loaded })
        })
}

fn revert() -> FunctionDef {
    function::<One, Ended>(REVERT)
        .kind(Kind::Action)
        .access(Level::Admin, MANAGE)
        .unowned()
        .handler(|call: Call<One>| async move {
            ask::<_, ()>(&call, REVERT, json!({ "id": call.params().id })).await?;
            Ok(Ended {})
        })
}

fn answered<P>(call: &Call<P>, seen: &Seen, answers: &[Answer]) -> Result<Vec<Rule>> {
    if seen.is_on {
        return Err(KeelError::conflict(ALREADY_ON));
    }
    let words = Words::of(call)?;
    let table = Table::new(seen, &words, None);
    let is_answered = |id: &str| answers.iter().any(|answer| answer.id == id);
    let left = table.offered().filter(|line| !is_answered(&line.id));
    let left: Vec<String> = left.map(|line| table.name(line)).collect();
    if !left.is_empty() {
        return Err(KeelError::conflict(UNANSWERED).param("names", left.join(", ")));
    }
    let mut rules = Vec::new();
    let mut told: Vec<What> = Vec::new();
    for (place, answer) in answers.iter().enumerate() {
        let at = format!("ports[{place}].id");
        let what = what_of(&answer.id, &at)?;
        if told.contains(&what) {
            let twice = KeelError::validation(TWICE).field(at);
            return Err(twice.param("name", name(seen, &words, &what)));
        }
        is_apart(seen, &words, &what, &told)?;
        told.push(what.clone());
        let at = format!("ports[{place}].addresses");
        match sources(answer.open_to, &answer.addresses, &at)? {
            Some(from) => rules.push(Rule {
                id: id_of(&what),
                what,
                from,
                note: answer.note.trim().to_owned(),
            }),
            None if what == NODES => return Err(KeelError::conflict(NODES_OPEN)),
            None => {}
        }
    }
    Ok(rules)
}

fn repeated(seen: &Seen, id: &str) -> Result<Vec<Rule>> {
    let former = seen.rolled_back.as_ref();
    let former = former
        .filter(|former| former.id.as_str() == id)
        .ok_or_else(|| KeelError::conflict(refusal::CHANGED))?;
    let rules = former.rules.as_ref().ok_or_else(|| unreadable(seen))?;
    Ok(rules.as_slice().to_vec())
}

fn shown_of(seen: Seen, words: &Words) -> Shown {
    let rules = in_force(&seen).ok().flatten().map(<[Rule]>::len);
    let trial = seen.trial.as_ref().map(|trial| tried(&seen, trial, words));
    let obstacle = obstacle(&seen);
    let watched = seen.watch.iter().flat_map(|watch| &watch.problems);
    let mut problems: Vec<Said> = Vec::new();
    for told in seen.problems.iter().chain(watched) {
        let said = Said::from(told);
        if told.key != POLICY && told.key != SYSTEM && !problems.contains(&said) {
            problems.push(said);
        }
    }
    Shown {
        state: seen.state,
        is_on: seen.is_on,
        is_manageable: obstacle.is_none(),
        obstacle,
        conflicts: seen.conflict.iter().map(Foreign::from).collect(),
        rules,
        trial,
        rolled_back: seen.rolled_back.as_ref().map(RolledBack::from),
        entry: seen.way.into(),
        ssh: Ssh {
            is_installed: seen.ssh.is_installed,
            ports: seen.ssh.ports,
        },
        panel: seen.panel,
        nodes: seen.nodes,
        always_from: seen.always_from.iter().map(shown).collect(),
        is_ftp_silent: seen.is_ftp_silent,
        problems,
    }
}

fn tried(seen: &Seen, trial: &TrialLook, words: &Words) -> Trial {
    let before = seen.rules.as_ref().map(Rules::as_slice);
    let before = (before.is_some() || !seen.is_on).then_some(before);
    let after = trial.rules.as_ref().map(Rules::as_slice);
    let changes = before.zip(after).map(|(before, after)| {
        let after = Table::new(seen, words, Some(after));
        Table::new(seen, words, before).moves_to(&after)
    });
    Trial {
        id: trial.id.as_str().to_owned(),
        left: trial.left,
        is_entered: trial.entered,
        ssh_seen: trial.ssh_seen.iter().copied().collect(),
        changes: changes.unwrap_or_default(),
    }
}

fn obstacle(seen: &Seen) -> Option<Said> {
    if let Some(told) = &seen.policy {
        return Some(told.into());
    }
    if !seen.is_manageable {
        return Some(Said {
            key: WATCH_ONLY.to_owned(),
            params: json!({}),
        });
    }
    if seen.is_proven {
        return None;
    }
    let told = seen.problems.iter().find(|told| told.key == SYSTEM);
    let named = seen.system.as_ref().map(|system| Said {
        key: SYSTEM.to_owned(),
        params: json!({ "reason": system.name }),
    });
    named.or_else(|| told.map(Said::from))
}
