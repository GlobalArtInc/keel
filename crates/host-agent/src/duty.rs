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
const APART_THREAD: &str = "keel-duty-";
const HOLD_THREAD: &str = "keel-hold";
const PERIOD_MAX: Duration = Duration::from_secs(366 * 24 * 60 * 60);
pub(crate) const ENDS_WITHIN: Duration = Duration::from_secs(5);

type Work = dyn Fn(&DutyCall<'_>) + Send + Sync;
type Keeper = dyn Fn(&OperationCall<'_>) -> Result<Vec<String>, Failure> + Send + Sync;
type Bare = dyn Fn() -> Result<Vec<String>, Failure> + Send + Sync;
type Errand = Box<dyn FnOnce() + Send>;
type Spawn = fn(String, Errand) -> io::Result<Thread>;

pub struct Duty {
    product: String,
    class: String,
    name: String,
    period: Duration,
    apart: bool,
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
            apart: false,
            run: Box::new(run),
        }
    }

    pub fn apart(mut self) -> Self {
        self.apart = true;
        self
    }

    fn within<T>(
        &self,
        context: &Context,
        act: impl FnOnce(&OperationCall<'_>) -> T,
    ) -> Result<T, Failure> {
        ops::of_the_agent(context, &self.product, &self.class, &self.name, true, act)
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

    fn run(&self, duties: &[Arc<Duty>], current: &AtomicUsize) {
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

fn spawned(name: String, errand: Errand) -> io::Result<Thread> {
    let handle = thread::Builder::new().name(name).spawn(errand)?;
    Ok(handle.thread().clone())
}

struct Hand {
    thread: Thread,
    over: oneshot::Receiver<()>,
    duties: Vec<Arc<Duty>>,
    current: Arc<AtomicUsize>,
}

impl Hand {
    fn start(
        rounds: &Arc<Rounds>,
        spawn: Spawn,
        name: String,
        duties: Vec<Arc<Duty>>,
    ) -> io::Result<Self> {
        let current = Arc::new(AtomicUsize::new(0));
        let (ends, over) = oneshot::channel::<()>();
        let errand: Errand = Box::new({
            let rounds = Arc::clone(rounds);
            let (duties, current) = (duties.clone(), Arc::clone(&current));
            move || {
                let _ends = ends;
                rounds.run(&duties, &current);
            }
        });
        Ok(Self {
            thread: spawn(name, errand)?,
            over,
            duties,
            current,
        })
    }
}

pub(crate) struct Clock {
    stop: watch::Sender<bool>,
    hands: Vec<Hand>,
}

impl Clock {
    pub(crate) fn start(
        context: &Arc<Context>,
        duties: Vec<Duty>,
        stop: &watch::Sender<bool>,
    ) -> Option<Self> {
        Self::start_with(spawned, context, duties, stop)
    }

    fn start_with(
        spawn: Spawn,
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
        let rounds = Arc::new(Rounds {
            context: Arc::clone(context),
            runtime: Handle::current(),
            stopped: stop.subscribe(),
            since: Instant::now(),
        });
        let (apart, together): (Vec<Arc<Duty>>, Vec<Arc<Duty>>) = duties
            .into_iter()
            .map(Arc::new)
            .partition(|duty| duty.apart);
        let mut hands = Vec::new();
        let mut common = Vec::new();
        for duty in apart {
            let name = format!("{APART_THREAD}{}", duty.name);
            match Hand::start(&rounds, spawn, name, vec![Arc::clone(&duty)]) {
                Ok(hand) => hands.push(hand),
                Err(error) => {
                    tracing::error!(duty = %duty.name, product = %duty.product, error = %error, "a duty kept apart is called on the common thread: there is no thread of its own for it");
                    common.push(duty);
                }
            }
        }
        common.extend(together);
        if !common.is_empty() {
            match Hand::start(&rounds, spawn, THREAD.to_owned(), common.clone()) {
                Ok(hand) => hands.push(hand),
                Err(error) => {
                    for duty in &common {
                        tracing::error!(duty = %duty.name, product = %duty.product, error = %error, "a duty is not called: there is no thread for it");
                    }
                }
            }
        }
        (!hands.is_empty()).then(|| Self {
            stop: stop.clone(),
            hands,
        })
    }

    fn stop(&self) {
        self.stop.send_replace(true);
        for hand in &self.hands {
            hand.thread.unpark();
        }
    }

    pub(crate) async fn ended(mut self, within: Duration) {
        self.stop();
        let deadline = tokio::time::Instant::now() + within;
        for hand in &mut self.hands {
            if tokio::time::timeout_at(deadline, &mut hand.over)
                .await
                .is_err()
            {
                let duty = &hand.duties[hand.current.load(Ordering::Relaxed)];
                tracing::warn!(duty = %duty.name, product = %duty.product, "a duty did not return within {within:?}, and the agent stops without waiting for it");
            }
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
    bare: Option<Box<Bare>>,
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
            bare: None,
        }
    }

    pub fn without_section(
        mut self,
        held: impl Fn() -> Result<Vec<String>, Failure> + Send + Sync + 'static,
    ) -> Self {
        self.bare = Some(Box::new(held));
        self
    }

    fn reasons(&self, context: &Context) -> Vec<String> {
        let asked = if context.knows(&self.product) {
            ops::of_the_agent(
                context,
                &self.product,
                &self.class,
                "its holds",
                false,
                |scope| catch_unwind(AssertUnwindSafe(|| (self.held)(scope))),
            )
        } else if let Some(bare) = &self.bare {
            Ok(catch_unwind(AssertUnwindSafe(bare)))
        } else {
            return vec![format!(
                "agent.yaml has no section for the product {}, so what it keeps on this host is not known",
                self.product
            )];
        };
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
    use crate::protocol::{ERROR_IO, ERROR_NOT_FOUND};

    const POLICY: &str =
        "policy:\n  products:\n    demo: { classes: { demo: { root: notes }, probe: {} } }\n";
    const HOUR: Duration = Duration::from_secs(3600);
    const PATIENCE: Duration = Duration::from_secs(60);
    const BEYOND_PATIENCE: Duration = Duration::from_secs(180);

    fn next<T>(events: &Receiver<T>) -> T {
        events.recv_timeout(PATIENCE).expect("an event")
    }

    async fn ended(clock: Clock, within: Duration) {
        tokio::time::timeout(PATIENCE, clock.ended(within))
            .await
            .expect("the agent waits for its duties without an end");
    }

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
            let _ = released.lock().unwrap().recv_timeout(BEYOND_PATIENCE);
            let _ = told.send((String::new(), agent.stopping()));
        });
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), vec![deaf], &stop).unwrap();
        assert_eq!(next(&events), (ERROR_NOT_FOUND.to_owned(), true));
        ended(clock, Duration::from_millis(50)).await;
        assert!(events.try_recv().is_err());
        release.send(()).unwrap();
        assert_eq!(next(&events), (String::new(), true));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_duty_kept_apart_goes_its_rounds_on_a_thread_of_its_own_while_another_takes_long() {
        let (told, events) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let tell = move |told: &mpsc::Sender<Option<String>>| {
            let _ = told.send(thread::current().name().map(str::to_owned));
        };
        let began = told.clone();
        let long = duty("long", Duration::from_millis(10), move |_| {
            tell(&began);
            let _ = released.lock().unwrap().recv_timeout(BEYOND_PATIENCE);
        });
        let urgent = duty("still", Duration::from_millis(50), move |_| tell(&told)).apart();
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), vec![long, urgent], &stop).unwrap();
        let (mut shared, mut own) = (0, 0);
        while own < 6 || shared == 0 {
            match next(&events).as_deref() {
                Some("keel-duties") => shared += 1,
                Some("keel-duty-still") => own += 1,
                other => panic!("a duty was called on {other:?}"),
            }
        }
        assert_eq!(shared, 1);
        drop(release);
        ended(clock, BEYOND_PATIENCE).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_duty_kept_apart_that_gets_no_thread_goes_its_rounds_on_the_common_one() {
        fn refused(name: String, errand: Errand) -> io::Result<Thread> {
            if name == "keel-duty-refused" {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            spawned(name, errand)
        }
        let (told, events) = mpsc::channel();
        let tell = |name: &'static str| {
            let told = told.clone();
            duty(name, Duration::from_millis(10), move |_| {
                let _ = told.send((name, thread::current().name().map(str::to_owned)));
            })
        };
        let duties = vec![
            tell("tend"),
            tell("refused").apart(),
            tell("granted").apart(),
        ];
        let stop = watch::Sender::new(false);
        let clock = Clock::start_with(refused, &Arc::new(context()), duties, &stop).unwrap();
        let mut calls = [("tend", 0), ("refused", 0), ("granted", 0)];
        let began = Instant::now();
        while calls.iter().any(|(_, times)| *times < 2) {
            assert!(began.elapsed() < PATIENCE, "{calls:?}");
            let (name, thread) = next(&events);
            let expected = if name == "granted" {
                "keel-duty-granted"
            } else {
                "keel-duties"
            };
            assert_eq!(thread.as_deref(), Some(expected), "{name}");
            for (_, times) in calls.iter_mut().filter(|(known, _)| *known == name) {
                *times += 1;
            }
        }
        ended(clock, BEYOND_PATIENCE).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_that_stops_wakes_every_thread_that_waits_for_its_next_call() {
        let (told, events) = mpsc::channel();
        let sleeping = |name: &str| {
            let told = told.clone();
            duty(name, HOUR, move |_| {
                let _ = told.send(());
            })
            .apart()
        };
        let stop = watch::Sender::new(false);
        let duties = vec![sleeping("a"), sleeping("b")];
        let clock = Clock::start(&Arc::new(context()), duties, &stop).unwrap();
        for _ in 0..2 {
            next(&events);
        }
        thread::sleep(Duration::from_millis(100));
        let began = Instant::now();
        ended(clock, BEYOND_PATIENCE).await;
        let waited = began.elapsed();
        assert!(waited < Duration::from_secs(1), "{waited:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_duty_whose_thread_breaks_takes_no_other_with_it() {
        struct Breaks;
        impl Drop for Breaks {
            fn drop(&mut self) {
                panic!("what the duty panicked with broke too");
            }
        }
        let (told, events) = mpsc::channel();
        let tend = duty("tend", Duration::from_millis(10), move |_| {
            let _ = told.send(());
        });
        let broken = duty("broken", HOUR, |_| std::panic::panic_any(Breaks)).apart();
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), vec![tend, broken], &stop).unwrap();
        let of_broken = clock.hands.iter().find(|hand| hand.duties[0].apart);
        let its_duty = &of_broken.unwrap().duties[0];
        let began = Instant::now();
        while Arc::strong_count(its_duty) > 1 {
            assert!(began.elapsed() < PATIENCE, "the thread goes on");
            thread::sleep(Duration::from_millis(5));
        }
        events.try_iter().for_each(drop);
        for _ in 0..3 {
            next(&events);
        }
        ended(clock, BEYOND_PATIENCE).await;
        assert!(began.elapsed() < PATIENCE);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_waits_for_all_its_duties_together_as_long_as_for_one() {
        let within = Duration::from_millis(200);
        let (told, events) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let deaf = |name: &str| {
            let (told, released) = (told.clone(), Arc::clone(&released));
            duty(name, HOUR, move |_| {
                let _ = told.send(());
                let _ = released.lock().unwrap().recv_timeout(BEYOND_PATIENCE);
            })
        };
        let duties = vec![
            deaf("a"),
            deaf("b").apart(),
            deaf("c").apart(),
            deaf("d").apart(),
        ];
        let stop = watch::Sender::new(false);
        let clock = Clock::start(&Arc::new(context()), duties, &stop).unwrap();
        for _ in 0..4 {
            next(&events);
        }
        let began = Instant::now();
        ended(clock, within).await;
        let waited = began.elapsed();
        assert!((within..within * 4).contains(&waited), "{waited:?}");
        drop(release);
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
        let began = [(); 6].map(|()| next(&calls).0);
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
        let [first, _next, after] = [(); 3].map(|()| next(&calls));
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
                    held("absent", "demo", two).without_section(|| Ok(Vec::new())),
                    held("absent", "demo", two)
                        .without_section(|| Ok(vec!["the machine c".to_owned()])),
                    held("absent", "demo", two).without_section(broken),
                    held("absent", "demo", two).without_section(|| panic!("nothing is read")),
                    held("demo", "demo", two).without_section(broken),
                    held("demo", "denied", two).without_section(two),
                ]
            ),
            [
                "the machine a",
                "the machine b",
                "the product demo could not tell what it keeps on this host: host.error.io: records: no access",
                "the product demo could not tell what it keeps on this host: it panicked: the records broke",
                "the product demo could not tell what it keeps on this host: host.error.policy: the product demo is not granted the policy class denied of its holds",
                "agent.yaml has no section for the product absent, so what it keeps on this host is not known",
                "the machine c",
                "the product absent could not tell what it keeps on this host: host.error.io: records: no access",
                "the product absent could not tell what it keeps on this host: it panicked: nothing is read",
                "the machine a",
                "the machine b",
                "the product demo could not tell what it keeps on this host: host.error.policy: the product demo is not granted the policy class denied of its holds",
            ]
        );
        let unread = || context().without_policy("no such file");
        assert_eq!(of(unread(), Vec::new()), [""; 0]);
        assert_eq!(
            of(
                unread(),
                vec![
                    held("demo", "demo", two),
                    held("absent", "demo", two).without_section(|| Ok(Vec::new())),
                ]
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
