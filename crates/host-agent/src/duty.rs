use std::fmt::Display;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use keel_types::Id;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};

use crate::agent::{self, AgentError, Stopped};
use crate::contact::Moment;
use crate::journal;
use crate::ops::{self, Context, OperationCall};
use crate::protocol::{Actor, ERROR_UNAVAILABLE, Failure, Request};

const LEVEL: &str = "service";
const THREAD: &str = "keel-duties";
const HOLD_THREAD: &str = "keel-hold";
const PERIOD_MAX: Duration = Duration::from_secs(366 * 24 * 60 * 60);
pub(crate) const ENDS_WITHIN: Duration = Duration::from_secs(5);

type Work = dyn Fn(&DutyCall<'_>) + Send + Sync;
type Keeper = dyn Fn(&OperationCall<'_>) -> Result<Vec<String>, Failure> + Send + Sync;

pub struct Duty {
    product: String,
    class: String,
    name: String,
    period: Duration,
    run: Box<Work>,
}

impl Duty {
    pub fn new(
        product: &str,
        class: &str,
        name: &str,
        period: Duration,
        run: impl Fn(&DutyCall<'_>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: class.to_owned(),
            name: name.to_owned(),
            period,
            run: Box::new(run),
        }
    }

    fn within<T>(
        &self,
        context: &Context,
        act: impl FnOnce(&OperationCall<'_>) -> T,
    ) -> Result<T, Failure> {
        ops::of_the_agent(context, &self.product, &self.class, &self.name, act)
    }
}

pub(crate) fn checked(duties: &[Duty]) -> Result<(), AgentError> {
    for (position, duty) in duties.iter().enumerate() {
        if duty.period.is_zero() || duty.period > PERIOD_MAX {
            return Err(AgentError::DutyPeriod {
                product: duty.product.clone(),
                name: duty.name.clone(),
                period: duty.period,
            });
        }
        let twice = |other: &Duty| other.product == duty.product && other.name == duty.name;
        if duties[..position].iter().any(twice) {
            return Err(AgentError::DutyTwice {
                product: duty.product.clone(),
                name: duty.name.clone(),
            });
        }
    }
    Ok(())
}

pub struct DutyCall<'a> {
    rounds: &'a Rounds,
    duty: &'a Duty,
    scope: &'a OperationCall<'a>,
    request_id: &'a str,
    began: Instant,
    uptime: Duration,
}

impl DutyCall<'_> {
    pub fn scope(&self) -> &OperationCall<'_> {
        self.scope
    }

    pub fn call(&self, op: &str, args: Value) -> Result<Value, Failure> {
        let request = Request {
            id: 0,
            op: op.to_owned(),
            actor: Actor {
                login: self.duty.name.clone(),
                level: LEVEL.to_owned(),
            },
            request_id: self.request_id.to_owned(),
            product: self.duty.product.clone(),
            node: None,
            args,
        };
        let context = Arc::clone(&self.rounds.context);
        let stopped = self.rounds.stopped.clone();
        let (sender, answer) = oneshot::channel();
        self.rounds.runtime.spawn(async move {
            let _ = sender.send(agent::called(&context, &request, stopped).await);
        });
        answer.blocking_recv().unwrap_or_else(|_| {
            Err(Failure::new(
                ERROR_UNAVAILABLE,
                format!("the agent stopped before {op} answered"),
            ))
        })
    }

    pub fn uptime(&self) -> Duration {
        self.uptime + self.began.elapsed()
    }

    pub fn stopping(&self) -> bool {
        self.rounds.stopping()
    }
}

struct Rounds {
    context: Arc<Context>,
    runtime: Handle,
    stopped: Stopped,
    since: Instant,
}

impl Rounds {
    fn stopping(&self) -> bool {
        *self.stopped.borrow()
    }

    fn run(&self, duties: &[Duty], current: &AtomicUsize) {
        let mut due = vec![self.since; duties.len()];
        while let Some(next) = (0..due.len()).min_by_key(|&position| due[position]) {
            if !self.rested(due[next]) {
                return;
            }
            current.store(next, Ordering::Relaxed);
            due[next] = Instant::now() + duties[next].period;
            self.once(&duties[next]);
        }
    }

    fn rested(&self, until: Instant) -> bool {
        while !self.stopping() {
            let rest = until.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return true;
            }
            thread::park_timeout(rest);
        }
        false
    }

    fn uptime(&self) -> Option<Duration> {
        match Moment::now().uptime {
            None if cfg!(not(target_os = "linux")) => Some(self.since.elapsed()),
            uptime => uptime,
        }
    }

    fn once(&self, duty: &Duty) {
        let Some(uptime) = self.uptime() else {
            tracing::error!(duty = %duty.name, product = %duty.product, "a duty is left out this time: the uptime of the host cannot be read");
            return;
        };
        let began = Instant::now();
        let request_id = Id::generate().to_string();
        let ran = duty.within(&self.context, |scope| {
            let call = DutyCall {
                rounds: self,
                duty,
                scope,
                request_id: &request_id,
                began,
                uptime,
            };
            catch_unwind(AssertUnwindSafe(|| (duty.run)(&call)))
        });
        match ran {
            Ok(Ok(())) => {}
            Ok(Err(panic)) => {
                let message = agent::message(&*panic).unwrap_or_default();
                let node = self.context.node();
                journal::duty_panicked(&duty.product, node, &duty.name, &request_id, message);
            }
            Err(failure) => {
                tracing::error!(duty = %duty.name, product = %duty.product, detail = %failure.detail, "a duty is not called");
            }
        }
    }
}

pub(crate) struct Clock {
    stop: watch::Sender<bool>,
    thread: Thread,
    over: oneshot::Receiver<()>,
    duties: Arc<[Duty]>,
    current: Arc<AtomicUsize>,
}

impl Clock {
    pub(crate) fn start(
        context: &Arc<Context>,
        mut duties: Vec<Duty>,
        stop: &watch::Sender<bool>,
    ) -> Option<Self> {
        duties.retain(|duty| match duty.within(context, |_| ()) {
            Ok(()) => true,
            Err(failure) => {
                tracing::info!(duty = %duty.name, product = %duty.product, detail = %failure.detail, "a duty is not called on this host");
                false
            }
        });
        if duties.is_empty() {
            return None;
        }
        let duties: Arc<[Duty]> = duties.into();
        let current = Arc::new(AtomicUsize::new(0));
        let (ends, over) = oneshot::channel::<()>();
        let rounds = Rounds {
            context: Arc::clone(context),
            runtime: Handle::current(),
            stopped: stop.subscribe(),
            since: Instant::now(),
        };
        let started = thread::Builder::new().name(THREAD.to_owned()).spawn({
            let (duties, current) = (Arc::clone(&duties), Arc::clone(&current));
            move || {
                let _ends = ends;
                rounds.run(&duties, &current);
            }
        });
        match started {
            Ok(handle) => Some(Self {
                stop: stop.clone(),
                thread: handle.thread().clone(),
                over,
                duties,
                current,
            }),
            Err(error) => {
                tracing::error!(error = %error, "the duties of the products are not called: there is no thread for them");
                None
            }
        }
    }

    fn stop(&self) {
        self.stop.send_replace(true);
        self.thread.unpark();
    }

    pub(crate) async fn ended(mut self, within: Duration) {
        self.stop();
        if tokio::time::timeout(within, &mut self.over).await.is_err() {
            let duty = &self.duties[self.current.load(Ordering::Relaxed)];
            tracing::warn!(duty = %duty.name, product = %duty.product, "a duty did not return within {within:?}, and the agent stops without waiting for it");
        }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Hold {
    product: String,
    class: String,
    held: Box<Keeper>,
}

impl Hold {
    pub fn new(
        product: &str,
        class: &str,
        held: impl Fn(&OperationCall<'_>) -> Result<Vec<String>, Failure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            product: product.to_owned(),
            class: class.to_owned(),
            held: Box::new(held),
        }
    }

    fn reasons(&self, context: &Context) -> Vec<String> {
        if !context.knows(&self.product) {
            tracing::info!(product = %self.product, "a product without a section in the policy is not asked what it keeps on this host");
            return Vec::new();
        }
        let asked = ops::of_the_agent(context, &self.product, &self.class, "its holds", |scope| {
            catch_unwind(AssertUnwindSafe(|| (self.held)(scope)))
        });
        match asked {
            Ok(Ok(Ok(reasons))) => reasons,
            Ok(Ok(Err(failure))) | Err(failure) => {
                self.unknown(format_args!("{}: {}", failure.key, failure.detail))
            }
            Ok(Err(panic)) => self.unknown(format_args!(
                "it panicked: {}",
                agent::message(&*panic).unwrap_or_default()
            )),
        }
    }

    fn unknown(&self, why: impl Display) -> Vec<String> {
        vec![format!(
            "the product {} could not tell what it keeps on this host: {why}",
            self.product
        )]
    }
}

pub(crate) fn holds(context: &Arc<Context>, within: Duration) -> Vec<String> {
    let holds = context.holds();
    if let Some(reason) = context.unread().filter(|_| !holds.is_empty()) {
        return vec![format!(
            "the policy was not read, so what the products keep on this host is not known: {reason}"
        )];
    }
    let began = Instant::now();
    let answers: Vec<_> = (0..holds.len())
        .map(|position| asked(context, position))
        .collect();
    holds
        .iter()
        .zip(answers)
        .flat_map(|(hold, answer)| match answer {
            Ok(answer) => answer
                .recv_timeout(within.saturating_sub(began.elapsed()))
                .unwrap_or_else(|_| hold.unknown(format_args!("no answer within {within:?}"))),
            Err(error) => hold.unknown(format_args!("there is no thread to ask it: {error}")),
        })
        .collect()
}

fn asked(context: &Arc<Context>, position: usize) -> io::Result<Receiver<Vec<String>>> {
    let (sender, answer) = mpsc::channel();
    let context = Arc::clone(context);
    thread::Builder::new()
        .name(HOLD_THREAD.to_owned())
        .spawn(move || {
            let _ = sender.send(context.holds()[position].reasons(&context));
        })?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::policy::Policy;
    use crate::protocol::ERROR_IO;

    const POLICY: &str =
        "policy:\n  products:\n    demo: { classes: { demo: { root: notes }, probe: {} } }\n";
    const HOUR: Duration = Duration::from_secs(3600);

    fn context() -> Context {
        Context::new(Policy::parse(POLICY).unwrap(), 0, PathBuf::new())
    }

    fn duty(
        name: &str,
        period: Duration,
        run: impl Fn(&DutyCall<'_>) + Send + Sync + 'static,
    ) -> Duty {
        Duty::new("demo", "demo", name, period, run)
    }

    #[test]
    fn a_duty_has_a_name_of_its_own_in_its_product_and_a_period() {
        let of = |duties: &[(&str, &str, Duration)]| {
            let duties: Vec<Duty> = duties
                .iter()
                .map(|(product, name, period)| Duty::new(product, "demo", name, *period, |_| {}))
                .collect();
            checked(&duties)
        };
        assert!(
            of(&[
                ("vm", "tend", HOUR),
                ("dns", "tend", HOUR),
                ("vm", "raise", PERIOD_MAX)
            ])
            .is_ok()
        );
        assert!(matches!(
            of(&[("vm", "tend", HOUR), ("vm", "tend", HOUR)]),
            Err(AgentError::DutyTwice { .. })
        ));
        for period in [Duration::ZERO, PERIOD_MAX + HOUR, Duration::MAX] {
            assert!(matches!(
                of(&[("vm", "tend", period)]),
                Err(AgentError::DutyPeriod { .. })
            ));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_waits_for_a_duty_that_does_not_return_only_as_long_as_it_is_told() {
        let (told, events) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released: Mutex<Receiver<()>> = Mutex::new(released);
        let deaf = duty("deaf", HOUR, move |agent| {
            let jobs = agent.scope().jobs().state("a").unwrap_err();
            let _ = told.send((jobs.key, agent.uptime() > Duration::ZERO));
            let _ = released.lock().unwrap().recv();
            let _ = told.send((String::new(), agent.stopping()));
        });
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), vec![deaf], &stop).unwrap();
        assert_eq!(events.recv().unwrap(), (ERROR_UNAVAILABLE.to_owned(), true));
        clock.ended(Duration::from_millis(50)).await;
        assert!(events.try_recv().is_err());
        release.send(()).unwrap();
        assert_eq!(events.recv().unwrap(), (String::new(), true));
    }

    fn watched(
        period: Duration,
        work: impl Fn(usize) -> Duration + Send + Sync + 'static,
    ) -> (Clock, Receiver<(Instant, Instant)>) {
        let (told, calls) = mpsc::channel();
        let number = AtomicUsize::new(0);
        let tend = duty("tend", period, move |_| {
            let began = Instant::now();
            thread::sleep(work(number.fetch_add(1, Ordering::Relaxed)));
            let _ = told.send((began, Instant::now()));
        });
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), vec![tend], &stop).unwrap();
        (clock, calls)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_period_is_counted_from_the_beginning_of_a_call_and_not_from_its_end() {
        let (period, work) = (Duration::from_millis(100), Duration::from_millis(80));
        let before = Instant::now();
        let (_clock, calls) = watched(period, move |_| work);
        let began: Vec<Instant> = calls.iter().take(6).map(|(began, _)| began).collect();
        for (number, began) in (0..).zip(&began) {
            assert!(*began >= before + period * number, "the call {number}");
        }
        let apart: Vec<Duration> = began.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(
            apart.iter().any(|apart| *apart < period + work),
            "{apart:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_calls_missed_during_a_long_one_are_not_made_up_for() {
        let period = Duration::from_millis(60);
        let long = move |number| {
            if number == 0 {
                period * 3
            } else {
                Duration::ZERO
            }
        };
        let (_clock, calls) = watched(period, long);
        let [first, _next, after] = [(); 3].map(|()| calls.recv().unwrap());
        assert!(after.0 >= first.1 + period, "{:?}", after.0 - first.1);
    }

    #[test]
    fn a_host_is_held_by_what_its_products_name_and_by_a_product_that_cannot_tell() {
        let held = |product: &str, class: &str, answer: fn() -> Result<Vec<String>, Failure>| {
            Hold::new(product, class, move |call| {
                assert!(call.policy().is_object());
                answer()
            })
        };
        let of = |mut context: Context, holds: Vec<Hold>| {
            context.hold(holds);
            super::holds(&Arc::new(context), HOUR)
        };
        let two = || Ok(vec!["the machine a".to_owned(), "the machine b".to_owned()]);
        let broken = || Err(Failure::new(ERROR_IO, "records: no access"));
        assert_eq!(
            of(
                context(),
                vec![
                    held("demo", "demo", two),
                    held("demo", "demo", || Ok(Vec::new())),
                    held("demo", "probe", broken),
                    held("demo", "probe", || panic!("the records broke")),
                    held("demo", "denied", two),
                    held("absent", "demo", two),
                ]
            ),
            [
                "the machine a",
                "the machine b",
                "the product demo could not tell what it keeps on this host: host.error.io: records: no access",
                "the product demo could not tell what it keeps on this host: it panicked: the records broke",
                "the product demo could not tell what it keeps on this host: host.error.policy: the product demo is not granted the policy class denied of its holds",
            ]
        );
        let unread = || context().without_policy("no such file");
        assert_eq!(of(unread(), Vec::new()), [""; 0]);
        assert_eq!(
            of(
                unread(),
                vec![held("demo", "demo", two), held("absent", "demo", two)]
            ),
            [
                "the policy was not read, so what the products keep on this host is not known: no such file"
            ]
        );
        let tend = duty("tend", HOUR, |_| {});
        let stop = watch::Sender::new(false);
        assert!(Clock::start(&Arc::new(unread()), vec![tend], &stop).is_none());
    }

    #[test]
    fn a_product_that_does_not_answer_in_time_holds_the_host_and_keeps_no_other_waiting() {
        const LONG: Duration = Duration::from_secs(10);
        let held = |within: Duration, holds: Vec<Hold>| {
            let mut context = context();
            context.hold(holds);
            super::holds(&Arc::new(context), within)
        };
        let after = |signal: Receiver<()>, name: &'static str| {
            let signal = Mutex::new(signal);
            Hold::new("demo", "demo", move |_| {
                let _ = signal.lock().unwrap().recv_timeout(LONG);
                Ok(vec![name.to_owned()])
            })
        };
        let (release, released) = mpsc::channel();
        assert_eq!(
            held(
                Duration::from_millis(50),
                vec![after(released, "the machine a")]
            ),
            ["the product demo could not tell what it keeps on this host: no answer within 50ms"]
        );
        drop(release);
        let (tell, told) = mpsc::channel();
        let second = Hold::new("demo", "demo", move |_| {
            let _ = tell.send(());
            Ok(vec!["the machine b".to_owned()])
        });
        let began = Instant::now();
        assert_eq!(
            held(HOUR, vec![after(told, "the machine a"), second]),
            ["the machine a", "the machine b"]
        );
        assert!(began.elapsed() < LONG);
    }
}
