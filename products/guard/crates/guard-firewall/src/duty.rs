use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ipnet::IpNet;
use keel::prelude::*;
use keel_guard_agent::{Guard, System, Tended};
use keel_guard_rules::foreign::Conflict;

use crate::ID;
use crate::policy::Policy;
use crate::told::Told;

const NAME: &str = "guard.tend";
const PERIOD: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Watched {
    pub(crate) ago: u64,
    pub(crate) conflict: BTreeSet<Conflict>,
    pub(crate) problems: Vec<Told>,
}

struct Last {
    at: Instant,
    conflict: BTreeSet<Conflict>,
    problems: Vec<Told>,
}

#[derive(Default)]
pub(crate) struct Watch(Mutex<Option<Last>>);

impl Watch {
    pub(crate) fn last(&self) -> Option<Watched> {
        let last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        last.as_ref().map(|last| Watched {
            ago: last.at.elapsed().as_secs(),
            conflict: last.conflict.clone(),
            problems: last.problems.clone(),
        })
    }

    fn remember(&self, tended: Tended, unread: Option<Told>) {
        let mut problems: Vec<Told> = tended.problems.iter().map(Told::from).collect();
        problems.extend(unread);
        let last = Last {
            at: Instant::now(),
            conflict: tended.conflicts,
            problems,
        };
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_same = known.as_ref().is_some_and(|known| {
            known.problems == last.problems && known.conflict == last.conflict
        });
        if !is_same {
            for Told { key, params } in &last.problems {
                tracing::warn!(key, %params, "the watch over the firewall finds a problem");
            }
            if !last.conflict.is_empty() {
                let conflict = json!(last.conflict);
                tracing::warn!(%conflict, "another firewall is on this server beside the one of Keel");
            }
        }
        *known = Some(last);
    }
}

pub(crate) fn tend<S: System + 'static>(
    guards: fn(BTreeSet<IpNet>) -> Guard<S>,
    watch: Arc<Watch>,
) -> AgentDuty {
    AgentDuty::every(ID, NAME, PERIOD, move |agent| {
        let policy = Policy::parse(agent.scope().policy());
        let unread = policy.as_ref().err().map(Told::from);
        let always_from = policy.map(|policy| policy.always_from).unwrap_or_default();
        let tended = guards(always_from).tend();
        tell(&tended);
        watch.remember(tended, unread);
    })
    .policy(ID)
    .apart()
}

fn tell(tended: &Tended) {
    if tended.was_restored {
        tracing::warn!("the rules of the firewall were gone from the kernel and are back");
    }
    if let Some(why) = &tended.rolled_back {
        tracing::warn!(
            ?why,
            "a change of the firewall was not confirmed, and the former rules are back"
        );
    }
    let added = json!(tended.added);
    let is_grown = added
        .as_object()
        .is_some_and(|added| added.values().any(|one| one != &json!([])));
    if is_grown || !tended.removed.is_empty() {
        let removed = json!(tended.removed);
        tracing::info!(%added, %removed, "the firewall follows the ports of the server");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::World;

    #[test]
    fn the_watch_runs_every_fifteen_seconds_on_a_thread_of_its_own() {
        let duty = tend(World::guards(), Arc::default());
        assert_eq!(
            (duty.product(), duty.name(), duty.class(), duty.period()),
            (ID, NAME, ID, Duration::from_secs(15))
        );
        assert!(duty.is_apart());
    }

    #[test]
    fn rules_that_are_gone_come_back_also_under_a_class_that_is_not_understood() {
        for class in [
            json!({ "firewall": "manage" }),
            json!({ "firewall": "watch" }),
            json!({ "firewall": "nobody knows" }),
        ] {
            let world = World::new();
            world.turn_on();
            world.flush();
            assert!(!world.is_filtered());
            let watched = world.tend(&class);
            assert!(world.is_filtered(), "{class}");
            let is_read = Policy::parse(&class).is_ok();
            assert_eq!(watched.problems.is_empty(), is_read, "{class}");
        }
    }

    #[test]
    fn what_the_watch_could_not_do_is_remembered_for_the_look() {
        let world = World::new();
        world.turn_on();
        world.flush();
        world.refuse_to_load();
        let watched = world.tend(&json!({ "firewall": "manage" }));
        let keys: Vec<_> = watched.problems.iter().map(|told| &told.key).collect();
        assert_eq!(keys, ["guard.refused.not_loaded"]);
    }
}
