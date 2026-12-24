use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio;
use keel_host::api::{HostExecutor, HostPolicy, NameMode, Origin};

use crate::PRODUCT;
use crate::api::{HostNaming, Naming};

pub(crate) const REFRESH: Duration = Duration::from_secs(3600);
const UNKNOWN_OP: &str = "host.error.unknown_op";

#[derive(Default)]
pub(crate) struct Policy {
    host: OnceLock<Arc<dyn HostExecutor>>,
    known: Mutex<Option<Naming>>,
    turn: tokio::sync::Mutex<()>,
}

impl Policy {
    pub(crate) fn attach(&self, host: Arc<dyn HostExecutor>) {
        if self.host.set(host).is_err() {
            tracing::warn!("the naming of hosting users was attached twice; the first host stands");
        }
    }

    pub(crate) async fn follow(self: Arc<Self>) {
        loop {
            self.refresh().await;
            tokio::time::sleep(REFRESH).await;
        }
    }

    pub(crate) async fn refresh(&self) -> Option<Naming> {
        let _turn = self.turn.lock().await;
        self.ask().await
    }

    async fn ask(&self) -> Option<Naming> {
        let host = self.host.get()?;
        let request = Id::generate().to_string();
        let answer = host
            .on(Origin::installation(PRODUCT, &request))
            .policy()
            .await;
        let naming = match answer {
            Ok(policy) => naming_of(&policy),
            Err(error) if error.key() == UNKNOWN_OP => Naming::strict(),
            Err(error) => {
                tracing::warn!(
                    error = error.key(),
                    "the host agent did not tell how it names accounts; the panel keeps what it knew or the strict names"
                );
                return None;
            }
        };
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if known.as_ref() != Some(&naming) {
            tracing::info!(mode = ?naming.mode, "the host agent names the accounts of the panel");
        }
        *known = Some(naming.clone());
        Some(naming)
    }

    fn known(&self) -> Option<Naming> {
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl HostNaming for Policy {
    async fn naming(&self) -> Naming {
        if let Some(naming) = self.known() {
            return naming;
        }
        let _turn = self.turn.lock().await;
        if let Some(naming) = self.known() {
            return naming;
        }
        self.ask().await.unwrap_or_else(Naming::strict)
    }

    async fn recheck(&self) {
        self.refresh().await;
    }
}

fn naming_of(policy: &HostPolicy) -> Naming {
    match (policy.names, policy.home_roots.first()) {
        (NameMode::Bare, Some(root)) => Naming::bare(policy.user_prefix.as_deref(), root),
        _ => Naming::strict(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::types::ErrorCode;

    use super::*;
    use crate::api::NameMode as Mode;

    struct Agent {
        answers: Mutex<Vec<Result<Value>>>,
        asked: AtomicUsize,
    }

    impl Agent {
        fn answering(mut answers: Vec<Result<Value>>) -> Arc<Self> {
            answers.reverse();
            Arc::new(Self {
                answers: Mutex::new(answers),
                asked: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl HostExecutor for Agent {
        async fn execute(&self, _origin: &Origin, op: &str, _args: Value) -> Result<Value> {
            assert_eq!(op, "host.policy.get");
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.answers
                .lock()
                .unwrap()
                .pop()
                .expect("an answer per question")
        }
    }

    fn bare() -> Result<Value> {
        Ok(
            json!({ "names": "bare", "user_prefix": "hp_", "uid_range": { "from": 100000, "to": 165535 }, "home_roots": ["www"] }),
        )
    }

    fn strict() -> Result<Value> {
        Ok(
            json!({ "names": "strict", "user_prefix": "hp_", "uid_range": { "from": 100000, "to": 165535 }, "home_roots": [] }),
        )
    }

    fn policy(agent: &Arc<Agent>) -> Policy {
        let policy = Policy::default();
        policy.attach(Arc::clone(agent) as Arc<dyn HostExecutor>);
        policy
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn the_mode_is_asked_once_and_follows_a_switch_of_the_agent_without_a_restart() {
        let agent = Agent::answering(vec![strict(), bare(), strict()]);
        let policy = policy(&agent);
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(agent.asked.load(Ordering::SeqCst), 1);
        let switched = policy.refresh().await.expect("the agent answers");
        assert_eq!(switched.mode, Mode::Bare);
        assert_eq!(
            policy.naming().await,
            Naming {
                mode: Mode::Bare,
                prefix: "hp_".to_owned(),
                home_root: Some("www".to_owned()),
                name_max: 32,
            }
        );
        policy.refresh().await;
        assert_eq!(policy.naming().await.mode, Mode::Strict);
        assert_eq!(agent.asked.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn an_agent_that_never_answered_or_lacks_the_operation_names_strictly() {
        let unknown = KeelError::with_key(ErrorCode::Internal, UNKNOWN_OP);
        let down = KeelError::with_key(ErrorCode::Unavailable, "host.error.unreachable");
        let agent = Agent::answering(vec![Err(down), Err(unknown), bare()]);
        let policy = policy(&agent);
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(agent.asked.load(Ordering::SeqCst), 2);
        assert!(
            policy
                .refresh()
                .await
                .is_some_and(|naming| naming.is_bare())
        );
        assert!(policy.naming().await.is_bare());
        let detached = Policy::default();
        assert_eq!(detached.naming().await, Naming::strict());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_recheck_asks_the_agent_once_and_takes_the_mode_it_switched_to() {
        let agent = Agent::answering(vec![bare(), strict()]);
        let policy = policy(&agent);
        assert!(policy.naming().await.is_bare());
        HostNaming::recheck(&policy).await;
        assert_eq!(agent.asked.load(Ordering::SeqCst), 2);
        assert_eq!(policy.naming().await, Naming::strict());
        assert_eq!(agent.asked.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_bare_agent_without_a_home_root_names_strictly() {
        let agent = Agent::answering(vec![Ok(
            json!({ "names": "bare", "user_prefix": "hp_", "uid_range": { "from": 100000, "to": 165535 }, "home_roots": [] }),
        )]);
        assert_eq!(policy(&agent).naming().await, Naming::strict());
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_failure_after_an_answer_keeps_the_mode_the_agent_gave() {
        let down = KeelError::with_key(ErrorCode::Unavailable, "host.error.unreachable");
        let agent = Agent::answering(vec![bare(), Err(down)]);
        let policy = policy(&agent);
        assert!(policy.naming().await.is_bare());
        assert_eq!(policy.refresh().await, None);
        assert!(policy.naming().await.is_bare());
    }
}
