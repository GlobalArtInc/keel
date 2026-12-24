use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use keel_sdk::StatCollector;
use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::limit::Unit;
use keel_sdk::prelude::*;

use crate::api::{Capacity, HostExecutor, Origin, SystemInfo, Ticks};

pub(crate) const GET: &str = "host.system.get";
pub(crate) const CPU_BUSY: &str = "host.cpu.busy";
pub(crate) const MEMORY_USED: &str = "host.memory.used";
pub(crate) const DISK_USED: &str = "host.disk.used";
const ORIGIN: &str = "host";
const ROOT: &str = "/";
const INTERVAL: Duration = Duration::from_secs(60);
const FRESH: TimeDelta = TimeDelta::seconds(30);
const STALE: TimeDelta = TimeDelta::seconds(150);
const RETRY: TimeDelta = TimeDelta::seconds(30);
const ERROR_NOT_STARTED: &str = "host.error.not_started";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel_sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) at: DateTime<Utc>,
    pub(crate) stale: bool,
    pub(crate) system: SystemInfo,
}

#[derive(Clone)]
struct Sampled {
    at: DateTime<Utc>,
    info: SystemInfo,
    cpu_busy: Option<f64>,
}

#[derive(Default)]
struct State {
    last: Option<Sampled>,
    attempts: u64,
    failure: Option<KeelError>,
    failed_at: Option<DateTime<Utc>>,
}

impl State {
    fn resting(&self, now: DateTime<Utc>) -> Option<&KeelError> {
        self.failure
            .as_ref()
            .filter(|_| self.failed_at.is_some_and(|at| now - at < RETRY))
    }
}

pub(crate) struct Machine {
    host: Arc<dyn HostExecutor>,
    clock: OnceLock<Arc<dyn Clock>>,
    state: Mutex<State>,
    turn: tokio::sync::Mutex<()>,
}

impl Machine {
    pub(crate) fn new(host: Arc<dyn HostExecutor>) -> Self {
        Self {
            host,
            clock: OnceLock::new(),
            state: Mutex::new(State::default()),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) fn start(&self, ctx: &Context) -> Result<()> {
        self.set_clock(ctx.require::<dyn Clock>()?);
        Ok(())
    }

    fn set_clock(&self, clock: Arc<dyn Clock>) {
        if self.clock.set(clock).is_err() {
            tracing::warn!("the host module was started twice; the first clock stands");
        }
    }

    fn now(&self) -> Result<DateTime<Utc>> {
        self.clock
            .get()
            .map(|clock| clock.now())
            .ok_or_else(|| KeelError::unavailable(ERROR_NOT_STARTED))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) async fn snapshot(&self) -> Result<Snapshot> {
        let now = self.now()?;
        let kept = {
            let state = self.lock();
            let resting = state.resting(now);
            match (&state.last, resting) {
                (Some(last), _) if now - last.at <= STALE => Some(last.clone()),
                (Some(last), Some(_)) => Some(last.clone()),
                (None, Some(failure)) => return Err(copied(failure)),
                _ => None,
            }
        };
        let sampled = match kept {
            Some(sampled) => sampled,
            None => match self.sampled(now - STALE).await {
                Ok(sampled) => sampled,
                Err(error) => {
                    let last = self.lock().last.clone();
                    last.ok_or(error)?
                }
            },
        };
        let now = self.now()?;
        let failed = self.lock().failure.is_some();
        Ok(Snapshot {
            at: sampled.at,
            stale: failed || now - sampled.at > STALE,
            system: sampled.info,
        })
    }

    async fn fresh(&self) -> Result<Sampled> {
        let since = self.now()? - FRESH;
        self.sampled(since).await
    }

    async fn sampled(&self, since: DateTime<Utc>) -> Result<Sampled> {
        let seen = {
            let state = self.lock();
            if let Some(last) = state.last.as_ref().filter(|last| last.at >= since) {
                return Ok(last.clone());
            }
            state.attempts
        };
        let _turn = self.turn.lock().await;
        {
            let state = self.lock();
            if let Some(last) = state.last.as_ref().filter(|last| last.at >= since) {
                return Ok(last.clone());
            }
            if state.attempts != seen
                && let Some(failure) = &state.failure
            {
                return Err(copied(failure));
            }
        }
        self.now()?;
        let request = Id::generate().to_string();
        let answer = self
            .host
            .on(Origin::installation(ORIGIN, &request))
            .system_info()
            .await;
        let at = self.now()?;
        let mut state = self.lock();
        state.attempts += 1;
        match answer {
            Ok(info) => {
                let cpu_busy = state
                    .last
                    .as_ref()
                    .and_then(|last| busy(last.info.ticks.as_ref(), info.ticks.as_ref()));
                let sampled = Sampled { at, info, cpu_busy };
                state.last = Some(sampled.clone());
                state.failure = None;
                state.failed_at = None;
                Ok(sampled)
            }
            Err(error) => {
                state.failure = Some(copied(&error));
                state.failed_at = Some(at);
                Err(error)
            }
        }
    }
}

fn copied(error: &KeelError) -> KeelError {
    error.params().iter().fold(
        KeelError::with_key(error.code(), error.key()),
        |copy, (name, value)| copy.param(name.as_str(), value.clone()),
    )
}

fn busy(before: Option<&Ticks>, after: Option<&Ticks>) -> Option<f64> {
    let (before, after) = (before?, after?);
    let total = after.total.checked_sub(before.total)?;
    let busy = after.busy.checked_sub(before.busy)?;
    if busy > total {
        return None;
    }
    percent(busy, total)
}

fn percent(part: u64, whole: u64) -> Option<f64> {
    (whole > 0 && part <= whole).then(|| part as f64 * 100.0 / whole as f64)
}

fn used(usage: &Capacity) -> Option<f64> {
    percent(usage.used, usage.total)
}

fn root_used(info: &SystemInfo) -> Option<f64> {
    info.disks
        .iter()
        .find(|disk| disk.mount == ROOT)
        .and_then(|disk| percent(disk.used, disk.total))
}

fn memory_used(info: &SystemInfo) -> Option<f64> {
    info.memory.as_ref().and_then(used)
}

fn sample(value: Option<f64>) -> Vec<(String, f64)> {
    value
        .map(|value| vec![(String::new(), value)])
        .unwrap_or_default()
}

fn collector(key: &str, machine: Arc<Machine>, read: fn(&Sampled) -> Option<f64>) -> StatCollector {
    StatCollector::per_subject(key, Unit::Percent, INTERVAL, move |_| {
        let machine = Arc::clone(&machine);
        async move { Ok(sample(read(&machine.fresh().await?))) }
    })
}

pub(crate) fn cpu(machine: Arc<Machine>) -> StatCollector {
    collector(CPU_BUSY, machine, |sampled| sampled.cpu_busy)
}

pub(crate) fn memory(machine: Arc<Machine>) -> StatCollector {
    collector(MEMORY_USED, machine, |sampled| memory_used(&sampled.info))
}

pub(crate) fn disk(machine: Arc<Machine>) -> StatCollector {
    collector(DISK_USED, machine, |sampled| root_used(&sampled.info))
}

pub(crate) fn get(machine: Arc<Machine>) -> FunctionDef {
    function::<Nothing, Snapshot>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(move |_: Call<Nothing>| {
            let machine = Arc::clone(&machine);
            async move { machine.snapshot().await }
        })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel_sdk::sea_orm::DatabaseConnection;
    use keel_sdk::types::ErrorCode;
    use tokio::sync::Notify;

    use super::*;

    struct Agent {
        answers: Mutex<VecDeque<Result<Value>>>,
        calls: AtomicUsize,
        gate: Option<Arc<Notify>>,
    }

    impl Agent {
        fn answering(answers: Vec<Result<Value>>) -> Self {
            Self {
                answers: Mutex::new(answers.into()),
                calls: AtomicUsize::new(0),
                gate: None,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl HostExecutor for Agent {
        async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
            assert_eq!(origin.product, "host");
            assert_eq!(origin.level, Level::Service);
            assert_eq!((op, args), ("host.system.info", json!({})));
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .expect("an answer is queued")
        }
    }

    struct Manual(Mutex<DateTime<Utc>>);

    impl Manual {
        fn advance(&self, seconds: i64) {
            *self.0.lock().unwrap() += TimeDelta::seconds(seconds);
        }
    }

    impl Clock for Manual {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock().unwrap()
        }
    }

    fn noon() -> DateTime<Utc> {
        "2026-12-24T12:00:00Z".parse().unwrap()
    }

    fn machine(agent: Arc<Agent>) -> (Arc<Machine>, Arc<Manual>) {
        let clock = Arc::new(Manual(Mutex::new(noon())));
        let machine = Arc::new(Machine::new(agent));
        machine.set_clock(clock.clone());
        (machine, clock)
    }

    fn info(busy: u64, total: u64) -> Value {
        json!({
            "cpu": { "model": null, "cores": 4 },
            "memory": { "total": 8000, "used": 2000 },
            "swap": null,
            "disks": [
                { "mount": "/", "total": 1000, "used": 250 },
                { "mount": "/srv", "total": 1000, "used": 900 }
            ],
            "load": { "one": 0.5, "five": 0.25, "fifteen": 0.0 },
            "uptime": 100,
            "processes": 120,
            "node": "keel-panel",
            "os": "Debian GNU/Linux 13 (trixie)",
            "kernel": "6.12.48+deb13-amd64",
            "arch": "x86_64",
            "ticks": { "busy": busy, "total": total }
        })
    }

    fn db() -> Db {
        Db::from_connection(DatabaseConnection::Disconnected)
    }

    fn unreachable() -> KeelError {
        KeelError::unavailable("host.error.unreachable").param("detail", "refused")
    }

    #[test]
    fn the_processor_share_is_the_busy_part_of_the_ticks_between_two_samples() {
        let ticks = |busy, total| Ticks { busy, total };
        assert_eq!(
            busy(Some(&ticks(100, 1000)), Some(&ticks(150, 1200))),
            Some(25.0)
        );
        assert_eq!(busy(None, Some(&ticks(150, 1200))), None);
        assert_eq!(busy(Some(&ticks(100, 1000)), None), None);
        assert_eq!(busy(Some(&ticks(100, 1000)), Some(&ticks(100, 1000))), None);
        assert_eq!(busy(Some(&ticks(100, 1000)), Some(&ticks(10, 1100))), None);
        assert_eq!(busy(Some(&ticks(100, 1000)), Some(&ticks(150, 900))), None);
        assert_eq!(busy(Some(&ticks(100, 1000)), Some(&ticks(300, 1100))), None);
    }

    #[tokio::test]
    async fn the_processor_series_skips_the_first_sample_and_a_counter_that_went_back() {
        let agent = Arc::new(Agent::answering(vec![
            Ok(info(100, 1000)),
            Ok(info(160, 1200)),
            Ok(info(10, 50)),
            Ok(info(20, 100)),
        ]));
        let (machine, clock) = machine(agent.clone());
        let cpu = cpu(machine.clone());
        let memory = memory(machine.clone());
        let disk = disk(machine.clone());
        let mut series = Vec::new();
        for _ in 0..4 {
            series.push(cpu.sample(db()).await.unwrap());
            assert_eq!(memory.sample(db()).await.unwrap(), [(String::new(), 25.0)]);
            assert_eq!(disk.sample(db()).await.unwrap(), [(String::new(), 25.0)]);
            clock.advance(60);
        }
        assert_eq!(
            series,
            [
                vec![],
                vec![(String::new(), 30.0)],
                vec![],
                vec![(String::new(), 20.0)]
            ]
        );
        assert_eq!(agent.calls(), 4);
        assert_eq!(cpu.unit(), Unit::Percent);
        assert_eq!(cpu.interval(), INTERVAL);
    }

    #[tokio::test]
    async fn a_missing_source_gives_no_sample_rather_than_a_failed_run() {
        let agent = Arc::new(Agent::answering(vec![Ok(json!({ "arch": "aarch64" }))]));
        let (machine, _) = machine(agent);
        for collector in [
            cpu(machine.clone()),
            memory(machine.clone()),
            disk(machine.clone()),
        ] {
            assert!(collector.sample(db()).await.unwrap().is_empty());
        }
        let snapshot = machine.snapshot().await.unwrap();
        assert_eq!(snapshot.system.arch.as_deref(), Some("aarch64"));
        assert!(snapshot.system.disks.is_empty());
    }

    #[tokio::test]
    async fn concurrent_reads_before_the_first_snapshot_share_one_call_of_the_agent() {
        let gate = Arc::new(Notify::new());
        let agent = Arc::new(Agent {
            gate: Some(gate.clone()),
            ..Agent::answering(vec![Ok(info(1, 2))])
        });
        let (machine, _) = machine(agent.clone());
        let opened = async {
            while agent.calls() == 0 {
                tokio::task::yield_now().await;
            }
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            gate.notify_one();
        };
        let (first, second, third, ()) = tokio::join!(
            machine.snapshot(),
            machine.snapshot(),
            machine.snapshot(),
            opened
        );
        for snapshot in [first, second, third] {
            let snapshot = snapshot.unwrap();
            assert_eq!(snapshot.at, noon());
            assert!(!snapshot.stale);
        }
        assert_eq!(agent.calls(), 1);
        machine.snapshot().await.unwrap();
        assert_eq!(agent.calls(), 1);
    }

    #[tokio::test]
    async fn concurrent_reads_share_the_failure_of_the_one_call_they_waited_for() {
        let gate = Arc::new(Notify::new());
        let agent = Arc::new(Agent {
            gate: Some(gate.clone()),
            ..Agent::answering(vec![Err(unreachable())])
        });
        let (machine, _) = machine(agent.clone());
        let opened = async {
            while agent.calls() == 0 {
                tokio::task::yield_now().await;
            }
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            gate.notify_one();
        };
        let (first, second, ()) = tokio::join!(machine.snapshot(), machine.snapshot(), opened);
        for refused in [first.unwrap_err(), second.unwrap_err()] {
            assert_eq!(refused.key(), "host.error.unreachable");
            assert_eq!(refused.code(), ErrorCode::Unavailable);
            assert_eq!(refused.params()["detail"], json!("refused"));
        }
        assert_eq!(agent.calls(), 1);
    }

    #[tokio::test]
    async fn a_snapshot_the_agent_could_not_renew_or_that_aged_is_served_as_stale() {
        let agent = Arc::new(Agent::answering(vec![
            Ok(info(1, 2)),
            Err(unreachable()),
            Ok(info(2, 4)),
        ]));
        let (machine, clock) = machine(agent.clone());
        let memory = memory(machine.clone());
        memory.sample(db()).await.unwrap();
        clock.advance(60);
        assert!(!machine.snapshot().await.unwrap().stale);
        let refused = memory.sample(db()).await.unwrap_err();
        assert_eq!(refused.key(), "host.error.unreachable");
        let kept = machine.snapshot().await.unwrap();
        assert_eq!((kept.at, kept.stale), (noon(), true));
        memory.sample(db()).await.unwrap();
        let renewed = machine.snapshot().await.unwrap();
        assert_eq!(
            (renewed.at, renewed.stale),
            (noon() + TimeDelta::seconds(60), false)
        );
        clock.advance(150);
        assert!(!machine.snapshot().await.unwrap().stale);
        assert_eq!(agent.calls(), 3);
    }

    #[tokio::test]
    async fn an_aged_snapshot_is_renewed_on_a_read_and_a_silent_agent_is_asked_every_30_seconds() {
        let agent = Arc::new(Agent::answering(vec![
            Err(unreachable()),
            Ok(info(1, 2)),
            Err(unreachable()),
            Ok(info(2, 4)),
        ]));
        let (machine, clock) = machine(agent.clone());
        for _ in 0..2 {
            let refused = machine.snapshot().await.unwrap_err();
            assert_eq!(refused.key(), "host.error.unreachable");
            clock.advance(29);
        }
        assert_eq!(agent.calls(), 1);
        clock.advance(1);
        let first = machine.snapshot().await.unwrap();
        assert_eq!(first.at, noon() + TimeDelta::seconds(59));
        clock.advance(151);
        let kept = machine.snapshot().await.unwrap();
        assert_eq!((kept.at, kept.stale), (first.at, true));
        assert_eq!(agent.calls(), 3);
        clock.advance(29);
        assert!(machine.snapshot().await.unwrap().stale);
        assert_eq!(agent.calls(), 3);
        clock.advance(1);
        let renewed = machine.snapshot().await.unwrap();
        assert_eq!(
            (renewed.at, renewed.stale),
            (first.at + TimeDelta::seconds(181), false)
        );
        assert_eq!(agent.calls(), 4);
    }

    #[tokio::test]
    async fn a_cancelled_leading_read_leaves_the_waiting_ones_an_answer_and_the_next_read_working()
    {
        let gate = Arc::new(Notify::new());
        let agent = Arc::new(Agent {
            gate: Some(gate.clone()),
            ..Agent::answering(vec![Ok(info(1, 2)), Ok(info(2, 4))])
        });
        let (machine, clock) = machine(agent.clone());
        let leader = tokio::spawn({
            let machine = machine.clone();
            async move { machine.snapshot().await }
        });
        while agent.calls() == 0 {
            tokio::task::yield_now().await;
        }
        let waiter = tokio::spawn({
            let machine = machine.clone();
            async move { machine.snapshot().await }
        });
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        leader.abort();
        assert!(leader.await.unwrap_err().is_cancelled());
        while agent.calls() < 2 {
            tokio::task::yield_now().await;
        }
        gate.notify_one();
        let answered = waiter.await.unwrap().unwrap();
        assert_eq!((answered.at, answered.stale), (noon(), false));
        clock.advance(151);
        let next = tokio::spawn({
            let machine = machine.clone();
            async move { machine.snapshot().await }
        });
        while agent.calls() < 3 {
            tokio::task::yield_now().await;
        }
        gate.notify_one();
        let renewed = next.await.unwrap().unwrap();
        assert_eq!(
            (renewed.at, renewed.stale),
            (noon() + TimeDelta::seconds(151), false)
        );
    }

    #[tokio::test]
    async fn a_machine_that_was_not_started_refuses_without_calling_the_agent() {
        let agent = Arc::new(Agent::answering(vec![]));
        let machine = Machine::new(agent.clone());
        let refused = machine.snapshot().await.unwrap_err();
        assert_eq!(refused.key(), ERROR_NOT_STARTED);
        assert_eq!(agent.calls(), 0);
    }
}
