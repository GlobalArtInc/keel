use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel_link::panel::Session;
use keel_link::pki::Fingerprint;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::serde_json::Value;
use tokio::time::Instant;

pub(super) const REPLACED: &str = "replaced";
pub(super) const STOPPED: &str = "stopped";

#[derive(Clone)]
pub(super) struct Live {
    pub(super) session: Session,
    pub(super) fingerprint: Fingerprint,
    pub(super) beaten: bool,
    pub(super) recorded: Option<bool>,
    pub(super) answered: Arc<tokio::sync::Mutex<Option<Instant>>>,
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
    welcomed: HashMap<String, (i64, Fingerprint)>,
    live: HashMap<String, Live>,
    lost: HashMap<String, Loss>,
    stopping: bool,
}

#[derive(Default)]
pub(super) struct Sessions(Mutex<Memory>);

impl Sessions {
    pub(super) fn welcome(&self, node: &str, number: i64, fingerprint: Fingerprint) {
        let mut memory = self.memory();
        match memory.welcomed.get(node) {
            Some((later, _)) if *later > number => {}
            _ => {
                memory
                    .welcomed
                    .insert(node.to_owned(), (number, fingerprint));
            }
        }
    }

    pub(super) fn open(&self, session: Session) {
        let mut memory = self.memory();
        let (node, number) = (session.node().to_owned(), session.number());
        if memory.stopping {
            return session.close(STOPPED);
        }
        let fingerprint = match memory.welcomed.get(&node) {
            Some((welcomed, fingerprint)) if *welcomed == number => *fingerprint,
            _ => return session.close(REPLACED),
        };
        memory.welcomed.remove(&node);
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
                fingerprint,
                beaten: false,
                recorded: None,
                answered: Arc::default(),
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

    pub(super) fn heard(&self, session: &Session) -> Option<Live> {
        let mut memory = self.memory();
        let live = memory.live_of(session)?;
        live.beaten = true;
        Some(live.clone())
    }

    pub(super) fn record(&self, session: &Session, agent_up: bool) -> bool {
        let mut memory = self.memory();
        memory
            .live_of(session)
            .is_some_and(|live| live.recorded.replace(agent_up) != Some(agent_up))
    }

    pub(super) fn tell(&self, session: &Session, facts: Value) {
        if let Some(live) = self.memory().live_of(session) {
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
            sessions.welcome("alpha", number, fingerprint);
        }
        let memory = sessions.memory();
        assert_eq!(memory.welcomed.len(), 1);
        assert!(memory.welcomed["alpha"] == (3, present));
    }
}
