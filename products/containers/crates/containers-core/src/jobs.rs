use std::collections::BTreeMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::serde_json::Map;
use keel_containers_engine::Progress;
use keel_containers_rules::names::{Digest, OperationId};

pub(crate) const BUSY: &str = "containers.failed.busy";
pub(crate) const OTHER: &str = "containers.failed.other_arguments";
const NOT_STOPPABLE: &str = "containers.failed.not_stoppable";
const BROKEN_OFF: &str = "containers.failed.broken_off";
const THREAD: &str = "containers-job";
const AT_ONCE: usize = 4;
const KEPT: usize = 200;
const KEPT_FOR: Duration = Duration::from_secs(10 * 60);
const MOST_LAYERS: usize = 1000;
const WHOLE_LAYER: u16 = 1000;
const LAST_PERCENT: u8 = 99;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Failed {
    pub(crate) key: String,
    pub(crate) params: Map<String, Value>,
    pub(crate) refusals: Value,
}

impl Failed {
    pub(crate) fn plain(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            params: Map::new(),
            refusals: json!([]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(crate = "keel::sdk::serde", tag = "state", rename_all = "lowercase")]
pub(crate) enum View {
    Running {
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        percent: Option<u8>,
    },
    Done {
        answer: Value,
    },
    Refused {
        failure: Failed,
    },
    Lost,
}

#[derive(Clone, Debug)]
pub(crate) enum End {
    Done(Value),
    Refused { failure: Failed, is_passing: bool },
}

#[derive(Debug)]
enum State {
    Running { percent: Option<u8> },
    Ended { end: End, at: Instant },
}

#[derive(Debug)]
struct Job {
    name: &'static str,
    seal: Digest,
    can_stop: bool,
    is_stopped: Arc<AtomicBool>,
    state: State,
}

#[derive(Debug, Default)]
pub(crate) struct Jobs(Mutex<BTreeMap<OperationId, Job>>);

pub(crate) struct Hand {
    jobs: Arc<Jobs>,
    op: OperationId,
    is_stopped: Arc<AtomicBool>,
}

impl fmt::Debug for Hand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Hand")
            .field("op", &self.op)
            .finish_non_exhaustive()
    }
}

impl Job {
    fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    fn may_begin_again(&self) -> bool {
        matches!(
            self.state,
            State::Ended {
                end: End::Refused {
                    is_passing: true,
                    ..
                },
                ..
            }
        )
    }

    fn view(&self) -> View {
        match &self.state {
            State::Running { percent } => View::Running {
                step: None,
                percent: *percent,
            },
            State::Ended {
                end: End::Done(answer),
                ..
            } => View::Done {
                answer: answer.clone(),
            },
            State::Ended {
                end: End::Refused { failure, .. },
                ..
            } => View::Refused {
                failure: failure.clone(),
            },
        }
    }
}

impl Jobs {
    pub(crate) fn begin(
        self: &Arc<Self>,
        name: &'static str,
        can_stop: bool,
        op: OperationId,
        seal: Digest,
        work: impl FnOnce(&Hand) -> End + Send + 'static,
    ) -> Result<View, &'static str> {
        let hand = {
            let mut jobs = self.held();
            forget(&mut jobs, Instant::now());
            if let Some(job) = jobs.get(&op) {
                if job.name != name || job.seal != seal {
                    return Err(OTHER);
                }
                if !job.may_begin_again() {
                    return Ok(job.view());
                }
            }
            if jobs.values().filter(|job| job.is_running()).count() >= AT_ONCE {
                return Err(BUSY);
            }
            let is_stopped = Arc::new(AtomicBool::new(false));
            jobs.insert(
                op.clone(),
                Job {
                    name,
                    seal,
                    can_stop,
                    is_stopped: Arc::clone(&is_stopped),
                    state: State::Running { percent: None },
                },
            );
            Hand {
                jobs: Arc::clone(self),
                op: op.clone(),
                is_stopped,
            }
        };
        let started = thread::Builder::new()
            .name(THREAD.to_owned())
            .spawn(move || {
                let ended = catch_unwind(AssertUnwindSafe(|| work(&hand)));
                let end = ended.unwrap_or_else(|_| {
                    tracing::error!(operation = name, op = %hand.op, "a work on containers has panicked");
                    End::Refused {
                        failure: Failed::plain(BROKEN_OFF),
                        is_passing: false,
                    }
                });
                hand.jobs.end(&hand.op, end);
            });
        if let Err(error) = started {
            tracing::error!(operation = name, %op, %error, "no thread is started for a work on containers");
            self.held().remove(&op);
            return Err(BUSY);
        }
        Ok(View::Running {
            step: None,
            percent: None,
        })
    }

    pub(crate) fn view(&self, op: &OperationId) -> Option<View> {
        self.held().get(op).map(Job::view)
    }

    pub(crate) fn stop(&self, op: &OperationId) -> Result<Option<View>, &'static str> {
        let jobs = self.held();
        let Some(job) = jobs.get(op) else {
            return Ok(None);
        };
        if job.is_running() {
            if !job.can_stop {
                return Err(NOT_STOPPABLE);
            }
            job.is_stopped.store(true, Ordering::SeqCst);
        }
        Ok(Some(job.view()))
    }

    fn end(&self, op: &OperationId, end: End) {
        let mut jobs = self.held();
        let at = Instant::now();
        if let Some(job) = jobs.get_mut(op) {
            job.state = State::Ended { end, at };
        }
        forget(&mut jobs, at);
    }

    fn held(&self) -> MutexGuard<'_, BTreeMap<OperationId, Job>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Hand {
    pub(crate) fn is_stopped(&self) -> bool {
        self.is_stopped.load(Ordering::SeqCst)
    }

    pub(crate) fn reached(&self, percent: u8) {
        if let Some(job) = self.jobs.held().get_mut(&self.op) {
            job.state = State::Running {
                percent: Some(percent),
            };
        }
    }
}

fn forget(jobs: &mut BTreeMap<OperationId, Job>, now: Instant) {
    let mut ended: Vec<(Instant, OperationId)> = jobs
        .iter()
        .filter_map(|(op, job)| match &job.state {
            State::Ended { at, .. } => Some((*at, op.clone())),
            State::Running { .. } => None,
        })
        .collect();
    ended.sort();
    let surplus = ended.len().saturating_sub(KEPT);
    for (place, (at, op)) in ended.into_iter().enumerate() {
        if place < surplus || now.saturating_duration_since(at) >= KEPT_FOR {
            jobs.remove(&op);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Layers {
    parts: BTreeMap<String, u16>,
    shown: u8,
}

impl Layers {
    pub(crate) fn heard(&mut self, said: &Progress) -> Option<u8> {
        let layer = said.layer.as_ref()?;
        let part = part_of(said)?;
        if self.parts.len() >= MOST_LAYERS && !self.parts.contains_key(layer) {
            return None;
        }
        let known = self.parts.entry(layer.clone()).or_default();
        *known = part.max(*known);
        let sum: usize = self.parts.values().copied().map(usize::from).sum();
        let whole = self.parts.len() * usize::from(WHOLE_LAYER);
        let percent = u8::try_from(sum * 100 / whole)
            .map_or(LAST_PERCENT, |percent| percent.min(LAST_PERCENT));
        (percent > self.shown).then(|| {
            self.shown = percent;
            percent
        })
    }
}

fn part_of(said: &Progress) -> Option<u16> {
    match said.status.as_str() {
        "Pulling fs layer" | "Waiting" => Some(0),
        "Downloading" => {
            let (current, total) = (said.current.unwrap_or(0), said.total.unwrap_or(0));
            if total <= 0 {
                return Some(0);
            }
            let part =
                i128::from(current.clamp(0, total)) * i128::from(WHOLE_LAYER) / i128::from(total);
            u16::try_from(part).ok()
        }
        "Verifying Checksum" | "Download complete" | "Extracting" | "Pull complete"
        | "Already exists" => Some(WHOLE_LAYER),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const NAME: &str = "containers.start";
    const PATIENCE: Duration = Duration::from_secs(20);

    fn op(number: usize) -> OperationId {
        OperationId::new(format!("01JFZ3QK5V8N2M4R6T7W9XY{number:03}")).expect("an operation")
    }

    fn seal() -> Digest {
        Digest::of(b"{}")
    }

    fn running() -> View {
        View::Running {
            step: None,
            percent: None,
        }
    }

    fn ended(jobs: &Jobs, op: &OperationId) -> View {
        let until = Instant::now() + PATIENCE;
        loop {
            match jobs.view(op).expect("the job is known") {
                View::Running { .. } => {
                    assert!(Instant::now() < until, "the job does not end");
                    thread::sleep(Duration::from_millis(5));
                }
                view => return view,
            }
        }
    }

    fn passing() -> End {
        End::Refused {
            failure: Failed::plain(BUSY),
            is_passing: true,
        }
    }

    #[test]
    fn the_same_number_begins_one_work_and_only_a_passing_refusal_is_begun_again() {
        let jobs = Arc::new(Jobs::default());
        let (go, wait) = mpsc::channel::<()>();
        let work = move |_: &Hand| {
            wait.recv().expect("the test lets it go");
            passing()
        };
        let never = |_: &Hand| -> End { panic!("a second work has begun") };
        assert_eq!(jobs.begin(NAME, false, op(1), seal(), work), Ok(running()));
        assert_eq!(jobs.begin(NAME, false, op(1), seal(), never), Ok(running()));
        assert_eq!(
            jobs.begin("containers.stop", false, op(1), seal(), never),
            Err(OTHER)
        );
        assert_eq!(
            jobs.begin(NAME, false, op(1), Digest::of(b"[]"), never),
            Err(OTHER)
        );
        go.send(()).expect("the work waits");
        ended(&jobs, &op(1));

        let answer = json!({ "container": 1 });
        let kept = answer.clone();
        let again = jobs.begin(NAME, false, op(1), seal(), move |_| End::Done(kept));
        assert_eq!(again, Ok(running()));
        let done = View::Done { answer };
        assert_eq!(ended(&jobs, &op(1)), done);
        assert_eq!(jobs.begin(NAME, false, op(1), seal(), never), Ok(done));
    }

    #[test]
    fn a_fifth_work_waits_for_one_of_the_four_to_end() {
        let jobs = Arc::new(Jobs::default());
        let mut held = Vec::new();
        for number in 0..AT_ONCE {
            let (go, wait) = mpsc::channel::<()>();
            let begun = jobs.begin(NAME, false, op(number), seal(), move |_| {
                wait.recv().expect("the test lets it go");
                End::Done(Value::Null)
            });
            assert_eq!(begun, Ok(running()));
            held.push(go);
        }
        let fifth = || jobs.begin(NAME, false, op(9), seal(), |_| End::Done(Value::Null));
        assert_eq!(fifth(), Err(BUSY));
        assert_eq!(jobs.view(&op(9)), None);
        held[0].send(()).expect("the work waits");
        ended(&jobs, &op(0));
        assert_eq!(fifth(), Ok(running()));
        for go in &held[1..] {
            go.send(()).expect("the work waits");
        }
    }

    #[test]
    fn a_panic_ends_the_work_and_what_it_was_given_is_seen_nowhere() {
        let jobs = Arc::new(Jobs::default());
        let secret = "hunter2-correct-horse".to_owned();
        let (go, wait) = mpsc::channel::<()>();
        let begun = jobs.begin(NAME, false, op(1), seal(), move |_| {
            wait.recv().expect("the test lets it go");
            assert!(secret.is_empty(), "the work breaks off");
            End::Done(Value::Null)
        });
        assert_eq!(begun, Ok(running()));
        assert!(!format!("{jobs:?}").contains("hunter2"));
        go.send(()).expect("the work waits");
        assert_eq!(
            ended(&jobs, &op(1)),
            View::Refused {
                failure: Failed::plain(BROKEN_OFF)
            }
        );
        assert!(!format!("{jobs:?}").contains("hunter2"));
    }

    #[test]
    fn only_a_work_that_can_be_stopped_is_told_to_stop() {
        let jobs = Arc::new(Jobs::default());
        let until_stopped = |hand: &Hand| {
            while !hand.is_stopped() {
                thread::sleep(Duration::from_millis(5));
            }
            End::Done(Value::Null)
        };
        assert_eq!(jobs.stop(&op(1)), Ok(None));
        jobs.begin(NAME, true, op(1), seal(), until_stopped)
            .expect("it begins");
        assert_eq!(jobs.stop(&op(1)), Ok(Some(running())));
        ended(&jobs, &op(1));

        let (go, wait) = mpsc::channel::<()>();
        jobs.begin(NAME, false, op(2), seal(), move |_| {
            wait.recv().expect("the test lets it go");
            End::Done(Value::Null)
        })
        .expect("it begins");
        assert_eq!(jobs.stop(&op(2)), Err(NOT_STOPPABLE));
        go.send(()).expect("the work waits");
    }

    #[test]
    fn what_has_ended_is_kept_for_a_while_and_not_without_end() {
        let ended_at = |at| Job {
            name: NAME,
            seal: seal(),
            can_stop: false,
            is_stopped: Arc::default(),
            state: State::Ended {
                end: End::Done(Value::Null),
                at,
            },
        };
        let now = Instant::now();
        let mut jobs: BTreeMap<OperationId, Job> = (0..=KEPT)
            .map(|number| {
                let at = now + Duration::from_millis(number as u64);
                (op(number), ended_at(at))
            })
            .collect();
        forget(&mut jobs, now);
        assert_eq!(jobs.len(), KEPT);
        assert!(!jobs.contains_key(&op(0)));
        forget(&mut jobs, now + KEPT_FOR + Duration::from_millis(1));
        assert_eq!(jobs.len(), KEPT - 1);
    }

    #[test]
    fn the_percent_counts_layers_never_goes_back_and_leaves_the_last_one_to_the_end() {
        let said = |layer: &str, status: &str, current, total| Progress {
            layer: Some(layer.to_owned()),
            status: status.to_owned(),
            current,
            total,
        };
        let mut layers = Layers::default();
        let mut heard =
            |layer, status, current, total| layers.heard(&said(layer, status, current, total));
        assert_eq!(
            heard("1.29", "Pulling from library/nginx", None, None),
            None
        );
        assert_eq!(heard("a", "Pulling fs layer", None, None), None);
        assert_eq!(heard("b", "Already exists", None, None), Some(50));
        assert_eq!(heard("a", "Downloading", Some(50), Some(100)), Some(75));
        assert_eq!(heard("a", "Downloading", Some(10), Some(100)), None);
        assert_eq!(heard("a", "Pull complete", None, None), Some(99));
        assert_eq!(heard("c", "Pulling fs layer", None, None), None);
    }
}
