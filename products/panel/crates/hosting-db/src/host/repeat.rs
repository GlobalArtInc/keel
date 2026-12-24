use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
pub(crate) struct Repeats {
    servers: Mutex<HashMap<String, BTreeMap<String, usize>>>,
}

pub(crate) struct Round {
    pub(crate) tries: usize,
    pub(crate) logins: Vec<String>,
}

pub(crate) struct Turn {
    repeats: Arc<Repeats>,
    server: String,
    over: bool,
}

impl Turn {
    pub(crate) fn next(&mut self) -> Option<Round> {
        let round = self.repeats.next(&self.server);
        self.over = round.is_none();
        round
    }

    pub(crate) fn done(&self, login: &str) {
        self.repeats.done(&self.server, login);
    }

    pub(crate) fn missed(&self, login: &str, budget: usize) -> bool {
        self.repeats.missed(&self.server, login, budget)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.over {
            return;
        }
        let left = self.repeats.leave(&self.server);
        tracing::error!(
            server = self.server.as_str(),
            logins = left.join(", "),
            "the repeated locks and unlocks of a database server were cut short"
        );
    }
}

impl Repeats {
    pub(crate) fn join(self: &Arc<Self>, server: &str, login: &str) -> Option<Turn> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        let first = !servers.contains_key(server);
        servers
            .entry(server.to_owned())
            .or_default()
            .entry(login.to_owned())
            .or_insert(0);
        first.then(|| Turn {
            repeats: Arc::clone(self),
            server: server.to_owned(),
            over: false,
        })
    }

    fn leave(&self, server: &str) -> Vec<String> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        servers
            .remove(server)
            .map(|waiting| waiting.into_keys().collect())
            .unwrap_or_default()
    }

    fn next(&self, server: &str) -> Option<Round> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(waiting) = servers.get(server).filter(|waiting| !waiting.is_empty()) else {
            servers.remove(server);
            return None;
        };
        Some(Round {
            tries: waiting.values().copied().min().unwrap_or(0),
            logins: waiting.keys().cloned().collect(),
        })
    }

    fn done(&self, server: &str, login: &str) {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(waiting) = servers.get_mut(server) {
            waiting.remove(login);
        }
    }

    fn missed(&self, server: &str, login: &str, budget: usize) -> bool {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(waiting) = servers.get_mut(server) else {
            return false;
        };
        let Some(tries) = waiting.get_mut(login) else {
            return false;
        };
        *tries += 1;
        if *tries < budget {
            return false;
        }
        waiting.remove(login);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logins_of_one_server_wait_in_one_round_until_their_tries_run_out() {
        let repeats = Arc::new(Repeats::default());
        let mut turn = repeats.join("db1", "a").expect("the first one repeats");
        assert!(repeats.join("db1", "b").is_none());
        let other = repeats.join("db2", "c").expect("another server");
        let round = turn.next().expect("a round for db1");
        assert_eq!(
            (round.tries, round.logins.as_slice()),
            (0, ["a", "b"].map(String::from).as_slice())
        );
        assert!(!turn.missed("a", 2));
        turn.done("b");
        let round = turn.next().expect("a second round");
        assert_eq!((round.tries, round.logins), (1, vec!["a".to_owned()]));
        assert!(turn.missed("a", 2));
        assert!(turn.next().is_none());
        let later = repeats.join("db1", "a").expect("the server is free again");
        drop(turn);
        assert!(repeats.join("db1", "b").is_none());
        drop((later, other));
    }

    #[test]
    fn a_turn_cut_short_by_a_panic_lets_the_server_go() {
        let repeats = Arc::new(Repeats::default());
        let mut turn = repeats.join("db1", "a").expect("the first one repeats");
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            turn.next().expect("a round");
            panic!("cut");
        }));
        assert!(cut.is_err());
        let mut turn = repeats.join("db1", "b").expect("the server is free again");
        assert_eq!(
            turn.next().expect("a round").logins,
            ["b".to_owned()].as_slice()
        );
    }
}
