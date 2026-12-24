use std::collections::{HashMap, HashSet};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::EntityTrait;
use keel::sdk::system::Caller;
use keel::sdk::tokio::task::{AbortHandle, JoinSet};
use keel::sdk::tokio::time::{Instant, sleep};
use keel_system::cron::api::owner;
use rand::RngExt;

use crate::api::Following;
use crate::bind::BindProvider;
use crate::primary;
use crate::secondary::FEATURE;
use crate::sync::{self, Applier, Fetched, NO_ADDRESS, Waited};

const WAIT: u32 = 20;
const EARLY: Duration = Duration::from_secs(WAIT as u64 / 2);
const EARLY_RUN: u32 = 3;
const LINKS_PAUSE: Duration = Duration::from_secs(5);
const GAP: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
const REFUSED_PAUSE: Duration = Duration::from_secs(3600);
const IGNORED_PAUSE: Duration = Duration::from_secs(600);
const JITTER: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Answered,
    Early,
    Refused,
    Gone,
}

#[derive(Debug)]
struct Pace {
    retry: Duration,
    early: u32,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            retry: RETRY,
            early: 0,
        }
    }
}

impl Pace {
    fn failed(&mut self) -> Duration {
        self.early = 0;
        let pause = self.retry;
        self.retry = (pause * 2).min(RETRY_MAX);
        pause
    }

    fn after(&mut self, asked: Asked) -> Option<Duration> {
        self.retry = RETRY;
        self.early = match asked {
            Asked::Early => self.early + 1,
            Asked::Answered | Asked::Refused | Asked::Gone => 0,
        };
        match asked {
            Asked::Gone => None,
            Asked::Refused => Some(REFUSED_PAUSE),
            Asked::Early if self.early >= EARLY_RUN => {
                self.early = 0;
                Some(IGNORED_PAUSE)
            }
            Asked::Answered | Asked::Early => Some(GAP),
        }
    }
}

pub(crate) async fn run(
    bind: Arc<BindProvider>,
    following: Arc<Following>,
    db: Db,
    caller: Arc<dyn Caller>,
) {
    let mut asking: HashMap<String, AbortHandle> = HashMap::new();
    let mut questions = JoinSet::new();
    loop {
        match linked(&bind, &following, &db).await {
            Ok(linked) => {
                asking.retain(|id, question| {
                    let kept = linked.contains(id) && !question.is_finished();
                    if !kept {
                        question.abort();
                    }
                    kept
                });
                for id in linked {
                    asking.entry(id).or_insert_with_key(|id| {
                        questions.spawn(keep_asking(
                            bind.clone(),
                            db.clone(),
                            caller.clone(),
                            id.clone(),
                        ))
                    });
                }
            }
            Err(error) => {
                tracing::error!(error = %error, "the linked primary servers could not be read");
            }
        }
        while let Some(ended) = questions.try_join_next() {
            if let Err(error) = ended
                && error.is_panic()
            {
                tracing::error!("the question to a primary server panicked; it is asked again");
            }
        }
        sleep(LINKS_PAUSE).await;
    }
}

async fn linked(bind: &BindProvider, following: &Following, db: &Db) -> Result<HashSet<String>> {
    let Some(links) = bind.links()? else {
        return Ok(HashSet::new());
    };
    if following.is_paused() || !bind.allows(FEATURE)? {
        return Ok(HashSet::new());
    }
    let rows = primary::linked(db).await?;
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let live: HashSet<String> = links
        .listed(db)
        .await?
        .into_iter()
        .map(|link| link.id.to_string())
        .collect();
    Ok(rows
        .into_iter()
        .filter(|row| row.peer_id.as_ref().is_some_and(|peer| live.contains(peer)))
        .map(|row| row.id)
        .collect())
}

async fn keep_asking(bind: Arc<BindProvider>, db: Db, caller: Arc<dyn Caller>, id: String) {
    let mut pace = Pace::default();
    loop {
        let pause = match ask(&bind, &db, &caller, &id).await {
            Ok(asked) => match pace.after(asked) {
                Some(pause) => pause,
                None => return,
            },
            Err(error) => {
                let pause = jittered(pace.failed());
                tracing::warn!(
                    primary = id,
                    error = %error,
                    pause = ?pause,
                    "the question to a primary server failed; the sync job reports its failures"
                );
                pause
            }
        };
        sleep(pause).await;
    }
}

async fn ask(bind: &BindProvider, db: &Db, caller: &Arc<dyn Caller>, id: &str) -> Result<Asked> {
    let Some(links) = bind.links()? else {
        return Ok(Asked::Gone);
    };
    if !bind.allows(FEATURE)? {
        return Ok(Asked::Gone);
    }
    let Some(row) = primary::row::Entity::find_by_id(id).one(db).await? else {
        return Ok(Asked::Gone);
    };
    let link = links
        .link(sync::linked_of(&row)?, db)
        .await?
        .ok_or_else(|| sync::unreachable("", NO_ADDRESS))?;
    let behind = sync::behind(db, &row.id, bind.now()?).await?;
    let started = Instant::now();
    let answer = match sync::fetch_later(&link, row.digest.as_deref(), &behind, WAIT).await {
        Waited::Refused => return Ok(Asked::Refused),
        Waited::Fetched(Fetched::Failed(error)) => return Err(error),
        Waited::Fetched(Fetched::Answer(answer)) => answer,
    };
    let early = answer.full.is_none() && started.elapsed() < EARLY;
    let request = format!("req-{}", Id::generate().to_string().to_lowercase());
    let now = bind.now()?;
    if let Some(params) = sync::to_apply(db, &row, answer).await? {
        Applier::new(caller.clone(), owner(), &request)
            .apply(&params)
            .await?;
        bind.settle_replicas(db, &request, now, &[]).await?;
    }
    sync::synced(db, &row.id, now).await?;
    Ok(if early { Asked::Early } else { Asked::Answered })
}

fn jittered(pause: Duration) -> Duration {
    pause.mul_f64(1.0 + rand::rng().random_range(0.0..=JITTER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_waits_from_five_seconds_up_to_a_minute_and_an_answer_starts_over() {
        let mut pace = Pace::default();
        let waited: Vec<u64> = (0..6).map(|_| pace.failed().as_secs()).collect();
        assert_eq!(waited, [5, 10, 20, 40, 60, 60]);
        assert_eq!(pace.after(Asked::Answered), Some(GAP));
        assert_eq!(pace.failed(), RETRY);
        for _ in 0..100 {
            let pause = jittered(RETRY_MAX);
            assert!((RETRY_MAX..=RETRY_MAX.mul_f64(1.0 + JITTER)).contains(&pause));
        }
    }

    #[test]
    fn a_primary_that_refuses_the_wait_rests_an_hour_and_one_that_ignores_it_ten_minutes() {
        let mut pace = Pace::default();
        assert_eq!(pace.after(Asked::Refused), Some(REFUSED_PAUSE));
        let paced = |pace: &mut Pace| (0..3).map(|_| pace.after(Asked::Early)).collect::<Vec<_>>();
        let older = [Some(GAP), Some(GAP), Some(IGNORED_PAUSE)];
        assert_eq!(paced(&mut pace), older);
        assert_eq!(paced(&mut pace), older);
        pace.after(Asked::Early);
        pace.after(Asked::Answered);
        assert_eq!(paced(&mut pace), older);
        pace.after(Asked::Early);
        pace.after(Asked::Early);
        pace.failed();
        assert_eq!(paced(&mut pace), older);
        assert_eq!(pace.after(Asked::Gone), None);
    }
}
