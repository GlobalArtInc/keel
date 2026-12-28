use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel_link::panel::Session;
use keel_link::pki::Fingerprint;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::Value;
use tokio::time::Instant;

pub(super) const REPLACED: &str = "replaced";
pub(super) const REVOKED: &str = "revoked";
pub(super) const STOPPED: &str = "stopped";
const UNTOLD: &str = "unknown";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Agent {
    pub(super) version: String,
    pub(super) ops: HashSet<String>,
}

impl Agent {
    fn of(facts: &Value) -> Self {
        let ops = facts["ops"].as_array().into_iter().flatten();
        Self {
            version: facts["version"].as_str().unwrap_or(UNTOLD).to_owned(),
            ops: ops.filter_map(Value::as_str).map(str::to_owned).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Known {
    pub(super) decisions: u64,
    pub(super) is_frozen: bool,
    pub(super) is_closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    Gone,
    Opening,
    Here { agent_up: bool },
}

struct Welcomed {
    number: i64,
    fingerprint: Fingerprint,
    agent: Option<Arc<Agent>>,
}

#[derive(Clone)]
pub(super) struct Live {
    pub(super) session: Session,
    pub(super) fingerprint: Fingerprint,
    pub(super) beaten: bool,
    pub(super) recorded: Option<bool>,
    pub(super) answered: Arc<tokio::sync::Mutex<Option<Instant>>>,
    pub(super) agent_up: bool,
    pub(super) agent: Option<Arc<Agent>>,
    known: Option<Known>,
    untold: Option<Arc<Value>>,
}

#[derive(Clone, Debug)]
pub(super) struct Loss {
    pub(super) node: String,
    pub(super) number: i64,
    pub(super) reason: String,
    pub(super) at: DateTime<Utc>,
}

#[derive(Default)]
struct Memory {
    welcomed: HashMap<String, Welcomed>,
    live: HashMap<String, Live>,
    lost: HashMap<String, Loss>,
    stopping: bool,
}

#[derive(Default)]
pub(super) struct Sessions(Mutex<Memory>);

impl Sessions {
    pub(super) fn welcome(
        &self,
        node: &str,
        number: i64,
        fingerprint: Fingerprint,
        facts: Option<&Value>,
    ) {
        let mut memory = self.memory();
        match memory.welcomed.get(node) {
            Some(later) if later.number > number => {}
            _ => {
                let welcomed = Welcomed {
                    number,
                    fingerprint,
                    agent: facts.map(Agent::of).map(Arc::new),
                };
                memory.welcomed.insert(node.to_owned(), welcomed);
            }
        }
    }

    pub(super) fn open(&self, session: Session) {
        let mut memory = self.memory();
        let (node, number) = (session.node().to_owned(), session.number());
        if memory.stopping {
            return session.close(STOPPED);
        }
        let welcomed = match memory.welcomed.remove(&node) {
            Some(welcomed) if welcomed.number == number => welcomed,
            other => {
                memory
                    .welcomed
                    .extend(other.map(|welcomed| (node, welcomed)));
                return session.close(REPLACED);
            }
        };
        if let Some(present) = memory.live.get(&node) {
            if present.session.number() > number {
                return session.close(REPLACED);
            }
            present.session.close(REPLACED);
        }
        memory.live.insert(
            node,
            Live {
                session,
                fingerprint: welcomed.fingerprint,
                beaten: false,
                recorded: None,
                answered: Arc::default(),
                agent_up: false,
                agent: welcomed.agent,
                known: None,
                untold: None,
            },
        );
    }

    pub(super) fn close(&self, session: &Session, reason: &str, at: DateTime<Utc>) -> bool {
        let mut memory = self.memory();
        let node = session.node();
        let present = memory.live.get(node);
        let is_live = present.is_some_and(|live| live.session == *session);
        if is_live {
            memory.live.remove(node);
        }
        memory.lose(Loss {
            node: node.to_owned(),
            number: session.number(),
            reason: reason.to_owned(),
            at,
        });
        is_live
    }

    pub(super) fn of(&self, node: &str) -> Option<Live> {
        self.memory().live.get(node).cloned()
    }

    pub(super) fn presence(&self, node: &str) -> Presence {
        match self.memory().live.get(node) {
            None => Presence::Gone,
            Some(live) if live.recorded.is_none() => Presence::Opening,
            Some(live) => Presence::Here {
                agent_up: live.agent_up,
            },
        }
    }

    pub(super) fn heard(&self, session: &Session, agent_up: bool) -> Option<Live> {
        let mut memory = self.memory();
        let live = memory.live_of(session)?;
        live.beaten = true;
        live.agent_up = agent_up;
        Some(live.clone())
    }

    pub(super) fn learn(&self, session: &Session, known: Known) {
        if let Some(live) = self.memory().live_of(session) {
            live.known = Some(match live.known {
                Some(former) if former.decisions > known.decisions => former,
                Some(former) if former.decisions == known.decisions => Known {
                    is_frozen: former.is_frozen || known.is_frozen,
                    is_closed: former.is_closed || known.is_closed,
                    ..known
                },
                _ => known,
            });
        }
    }

    pub(super) fn known(&self, session: &Session) -> Option<Known> {
        self.memory().live_of(session)?.known
    }

    pub(super) fn is_live(&self, session: &Session) -> bool {
        self.memory().live_of(session).is_some()
    }

    pub(super) fn record(&self, session: &Session, agent_up: bool) -> bool {
        let mut memory = self.memory();
        memory
            .live_of(session)
            .is_some_and(|live| live.recorded.replace(agent_up) != Some(agent_up))
    }

    pub(super) fn tell(&self, session: &Session, facts: Value) {
        if let Some(live) = self.memory().live_of(session) {
            live.agent = Some(Arc::new(Agent::of(&facts)));
            live.untold = Some(Arc::new(facts));
        }
    }

    pub(super) fn untold(&self, session: &Session) -> Option<Arc<Value>> {
        self.memory().live_of(session)?.untold.clone()
    }

    pub(super) fn told(&self, session: &Session, facts: &Arc<Value>) {
        if let Some(live) = self.memory().live_of(session)
            && live
                .untold
                .as_ref()
                .is_some_and(|untold| Arc::ptr_eq(untold, facts))
        {
            live.untold = None;
        }
    }

    pub(super) fn take_losses(&self) -> Vec<Loss> {
        let mut memory = self.memory();
        memory.lost.drain().map(|(_, loss)| loss).collect()
    }

    pub(super) fn put_back(&self, loss: Loss) {
        self.memory().lose(loss);
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.memory().stopping
    }

    pub(super) fn stop(&self) -> Vec<Session> {
        let mut memory = self.memory();
        memory.stopping = true;
        let live = memory.live.values();
        let sessions: Vec<Session> = live.map(|live| live.session.clone()).collect();
        for session in &sessions {
            session.close(STOPPED);
        }
        sessions
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Memory {
    fn live_of(&mut self, session: &Session) -> Option<&mut Live> {
        self.live
            .get_mut(session.node())
            .filter(|live| live.session == *session)
    }

    fn lose(&mut self, loss: Loss) {
        match self.lost.get(&loss.node) {
            Some(later) if later.number > loss.number => {}
            _ => {
                self.lost.insert(loss.node.clone(), loss);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use keel_link::pki::NodeKey;

    use super::*;

    #[test]
    fn of_the_sessions_a_node_never_opened_only_the_last_welcome_is_kept() {
        let sessions = Sessions::default();
        let [former, present] = [(); 2].map(|()| NodeKey::generate().unwrap().fingerprint());
        for (number, fingerprint) in [(1, former), (3, present), (2, former)] {
            sessions.welcome("alpha", number, fingerprint, None);
        }
        let memory = sessions.memory();
        assert_eq!(memory.welcomed.len(), 1);
        let kept = &memory.welcomed["alpha"];
        assert!((kept.number, kept.fingerprint) == (3, present));
    }
}
