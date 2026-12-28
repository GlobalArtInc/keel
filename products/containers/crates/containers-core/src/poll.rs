use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskHandle;
use keel::sdk::futures::future::BoxFuture;
use keel::sdk::futures::stream::{self, StreamExt};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, TaskRunner, Texts};
use keel::sdk::tokio::sync::Mutex as Exclusive;
use keel::sdk::tokio::time::{Instant, sleep, timeout};
use keel_containers_servers::api::{Fault, Server, Servers};
use keel_host::api::HostExecutor;
use keel_system::cron::api::{
    CronJob, ERROR_NOT_LEADER, ERROR_RUNNING, JobRun, JobRunExt, Scheduler, owner,
};

use crate::operation;
use crate::reach::{self, Reach};
use crate::read::{self, Basis, Former, Reading};
use crate::store::{self, Changed};

pub(crate) const PRODUCT: &str = "containers";
const JOB: &str = "containers.container.poll";
pub(crate) const POLLED: &str = "containers.container.polled";
const EVERY_MINUTE: &str = "* * * * *";
const LEADER_PAUSE: Duration = Duration::from_millis(250);
const AT_ONCE: usize = 8;
const PER_READING: Duration = Duration::from_secs(40);
const PER_SILENT: Duration = Duration::from_secs(10);
const FULL_TURN: usize = 5;
pub(crate) const NOT_STARTED: &str = "containers.container.error.not_started";

#[derive(Default)]
pub(crate) struct Poller {
    attached: OnceLock<Attached>,
    lanes: Lanes,
}

struct Attached {
    host: Arc<dyn HostExecutor>,
    servers: Arc<dyn Servers>,
    clock: Arc<dyn Clock>,
    components: Arc<dyn Components>,
    runner: Arc<dyn TaskRunner>,
    texts: Arc<dyn Texts>,
}

pub(crate) struct Voice {
    pub(crate) principal: Principal,
    pub(crate) request_id: String,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) task: Option<TaskHandle>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "ContainersPolled",
    rename_all = "camelCase"
)]
pub(crate) struct Polled {
    server_id: String,
    #[serde(flatten)]
    changed: Changed,
}

type Outcome<T> = std::result::Result<T, Fault>;

#[async_trait]
trait Visitor: Send + Sync {
    type Begun: Send;
    type Found: Send;

    async fn begin(&self, server: &Server, former: &mut Former) -> Result<Outcome<Self::Begun>>;

    async fn complete(
        &self,
        server: &Server,
        begun: Self::Begun,
        former: &mut Former,
        until: Instant,
    ) -> Self::Found;

    async fn write(&self, server: &Server, outcome: Outcome<Self::Found>) -> Result<()>;
}

struct Visits<'a> {
    attached: &'a Attached,
    db: &'a Db,
    voice: &'a Voice,
}

#[derive(Default)]
struct Lanes {
    known: Mutex<HashMap<String, Arc<Lane>>>,
}

struct Lane {
    former: Exclusive<Former>,
    is_hung: AtomicBool,
    turn: AtomicUsize,
}

impl Poller {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let attached = Attached {
            host: ctx.require::<dyn HostExecutor>()?,
            servers: ctx.require::<dyn Servers>()?,
            clock: ctx.require::<dyn Clock>()?,
            components: ctx.require::<dyn Components>()?,
            runner: ctx.require::<dyn TaskRunner>()?,
            texts: ctx.require::<dyn Texts>()?,
        };
        if self.attached.set(attached).is_err() {
            tracing::warn!("the poll of containers was attached twice; the first one stands");
        }
        Ok(())
    }

    pub(crate) fn job(self: Arc<Self>) -> CronJob {
        CronJob::new(JOB, EVERY_MINUTE, move |run| {
            let poller = Arc::clone(&self);
            async move { poller.run(run).await }
        })
    }

    async fn run(&self, run: JobRun) -> Result<()> {
        let attached = self.attached()?;
        operation::forget_values(&run.db(), attached.clock.now()).await?;
        if !attached.components.shown(JOB) {
            return Ok(());
        }
        operation::close_orphaned(&run, attached.runner.as_ref()).await?;
        let db = run.db();
        let servers = attached.servers.list(&db).await?;
        self.lanes.keep(&servers);
        let reachable: Vec<&Server> = servers
            .iter()
            .filter(|server| reach::is_reachable(server))
            .collect();
        let voice = Voice {
            principal: owner(),
            request_id: run.request_id(),
            caller: run.caller(),
            task: None,
        };
        let visits = Visits {
            attached,
            db: &db,
            voice: &voice,
        };
        go_round(&self.lanes, &reachable, &visits).await
    }

    pub(crate) async fn refresh(&self, db: &Db, server: &Server, voice: &Voice) -> Result<()> {
        let visits = Visits {
            attached: self.attached()?,
            db,
            voice,
        };
        let lane = self.lanes.of(server);
        lane.wait_and_poll(&visits, server).await
    }

    fn attached(&self) -> Result<&Attached> {
        self.attached
            .get()
            .ok_or_else(|| KeelError::unavailable(NOT_STARTED))
    }
}

impl Lanes {
    fn of(&self, server: &Server) -> Arc<Lane> {
        let mut known = self.held();
        let turn = known.len();
        let lane = known
            .entry(server.id.clone())
            .or_insert_with(|| Arc::new(Lane::at(turn)));
        Arc::clone(lane)
    }

    fn keep(&self, servers: &[Server]) {
        let ids: HashSet<&str> = servers.iter().map(|server| server.id.as_str()).collect();
        self.held()
            .retain(|id, lane| ids.contains(id.as_str()) || Arc::strong_count(lane) > 1);
    }

    fn held(&self) -> MutexGuard<'_, HashMap<String, Arc<Lane>>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Lane {
    fn at(turn: usize) -> Self {
        Self {
            former: Exclusive::default(),
            is_hung: AtomicBool::new(false),
            turn: AtomicUsize::new(turn),
        }
    }

    fn next_patience(&self, server: &Server) -> Duration {
        let turn = self.turn.fetch_add(1, Ordering::Relaxed);
        let is_cut = !server.local
            && self.is_hung.load(Ordering::Relaxed)
            && !turn.is_multiple_of(FULL_TURN);
        if is_cut { PER_SILENT } else { PER_READING }
    }

    async fn wait_and_poll<V: Visitor>(&self, visitor: &V, server: &Server) -> Result<()> {
        let mut former = self.former.lock().await;
        self.poll(visitor, server, &mut former, PER_READING).await
    }

    async fn poll_if_free<V: Visitor>(
        &self,
        visitor: &V,
        server: &Server,
        patience: Duration,
    ) -> Result<bool> {
        let Ok(mut former) = self.former.try_lock() else {
            return Ok(false);
        };
        self.poll(visitor, server, &mut former, patience).await?;
        Ok(true)
    }

    async fn poll<V: Visitor>(
        &self,
        visitor: &V,
        server: &Server,
        former: &mut Former,
        patience: Duration,
    ) -> Result<()> {
        let until = Instant::now() + PER_READING;
        let begun = timeout(patience, visitor.begin(server, former)).await;
        self.is_hung.store(begun.is_err(), Ordering::Relaxed);
        let begun = match begun {
            Ok(begun) => begun?,
            Err(_) => Err(read::no_answer()),
        };
        let outcome = match begun {
            Ok(begun) => Ok(visitor.complete(server, begun, former, until).await),
            Err(fault) => Err(fault),
        };
        if let Err(fault) = &outcome {
            tracing::warn!(
                server = server.name,
                key = fault.key,
                "the containers of a server were not read; the former rows stay"
            );
        }
        visitor.write(server, outcome).await
    }
}

async fn go_round<V: Visitor>(lanes: &Lanes, servers: &[&Server], visitor: &V) -> Result<()> {
    let mut stops: Vec<(Arc<Lane>, &Server, Duration)> = servers
        .iter()
        .map(|server| {
            let lane = lanes.of(server);
            let patience = lane.next_patience(server);
            (lane, *server, patience)
        })
        .collect();
    stops.sort_by_cached_key(|(lane, _, patience)| {
        (lane.is_hung.load(Ordering::Relaxed), Reverse(*patience))
    });
    let mut waiting: Vec<BoxFuture<'_, (&Server, Result<bool>)>> = Vec::with_capacity(stops.len());
    for (lane, server, patience) in &stops {
        waiting.push(Box::pin(async move {
            (*server, lane.poll_if_free(visitor, server, *patience).await)
        }));
    }
    let mut visits = stream::iter(waiting).buffer_unordered(AT_ONCE);
    let mut is_any_polled = false;
    let mut failure = None;
    while let Some((server, outcome)) = visits.next().await {
        match outcome {
            Ok(is_polled) => is_any_polled |= is_polled,
            Err(error) => {
                tracing::warn!(
                    server = server.name,
                    %error,
                    "the poll of a server failed; the other servers are polled all the same"
                );
                failure.get_or_insert(error);
            }
        }
    }
    match failure {
        Some(error) if !is_any_polled => Err(error),
        _ => Ok(()),
    }
}

#[async_trait]
impl<'a> Visitor for Visits<'a> {
    type Begun = (Reach, Basis<'a>);
    type Found = Reading;

    async fn begin(&self, server: &Server, former: &mut Former) -> Result<Outcome<Self::Begun>> {
        let attached: &'a Attached = self.attached;
        let reach = Reach::of_installation(&attached.host, server, &self.voice.request_id)?;
        let basis = read::begin(&reach.host(), former, attached.texts.as_ref()).await;
        Ok(basis.map(|basis| (reach, basis)))
    }

    async fn complete(
        &self,
        server: &Server,
        (reach, basis): Self::Begun,
        former: &mut Former,
        until: Instant,
    ) -> Reading {
        let host = reach.host();
        basis.complete(&host, former, &server.name, until).await
    }

    async fn write(&self, server: &Server, outcome: Outcome<Reading>) -> Result<()> {
        let changed = store::write(
            self.db,
            self.attached.servers.as_ref(),
            &server.id,
            outcome,
            self.attached.clock.now(),
        )
        .await?;
        if changed.any() {
            let polled = Polled {
                server_id: server.id.clone(),
                changed,
            };
            self.voice
                .tell(POLLED, serde_json::to_value(polled)?)
                .await?;
        }
        Ok(())
    }
}

impl Voice {
    pub(crate) async fn tell(&self, function: &str, params: Value) -> Result<Value> {
        self.caller
            .call(
                self.principal.clone(),
                function,
                params,
                CallerOptions {
                    request_id: Some(self.request_id.clone()),
                    task: self.task.clone(),
                },
            )
            .await
    }
}

pub(crate) async fn first(scheduler: Arc<Scheduler>) {
    loop {
        match scheduler.run_now(JOB).await {
            Ok(_) => return,
            Err(error) if error.key() == ERROR_NOT_LEADER => sleep(LEADER_PAUSE).await,
            Err(error) if error.key() == ERROR_RUNNING => return,
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the first poll of containers did not start; the next one comes within a minute"
                );
                return;
            }
        }
    }
}

pub(crate) fn polled() -> FunctionDef {
    function::<Polled, Polled>(POLLED)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Polled>| async move {
            let polled = call.params().clone();
            let changed = polled.changed;
            for (kind, is_changed) in [
                ("containers.server.polled", changed.server),
                ("containers.container.polled", changed.container),
                ("containers.image.polled", changed.image),
                ("containers.volume.polled", changed.volume),
                ("containers.network.polled", changed.network),
            ] {
                if is_changed {
                    call.emit(kind, &json!({ "serverId": polled.server_id }))?;
                }
            }
            Ok(polled)
        })
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use keel_containers_servers::api::STATE_CONNECTED;
    use tokio::time::sleep_until;

    use super::*;

    const PACE: Duration = Duration::from_secs(5);

    struct Fake {
        hangs: Option<&'static str>,
        breaks: &'static [&'static str],
        lingers: bool,
        refuses: bool,
        started: Instant,
        notes: Mutex<Notes>,
    }

    #[derive(Default)]
    struct Notes {
        read: Vec<String>,
        going: usize,
        most: usize,
        written: Vec<(String, Option<String>, u64)>,
    }

    impl Fake {
        fn new(hangs: Option<&'static str>, breaks: &'static [&'static str]) -> Self {
            Self {
                hangs,
                breaks,
                lingers: false,
                refuses: false,
                started: Instant::now(),
                notes: Mutex::default(),
            }
        }

        fn notes(&self) -> MutexGuard<'_, Notes> {
            self.notes.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    #[async_trait]
    impl Visitor for Fake {
        type Begun = ();
        type Found = ();

        async fn begin(&self, server: &Server, _: &mut Former) -> Result<Outcome<()>> {
            {
                let mut notes = self.notes();
                notes.read.push(server.id.clone());
                notes.going += 1;
                notes.most = notes.most.max(notes.going);
            }
            if self.hangs.is_some_and(|start| server.id.starts_with(start)) {
                pending::<()>().await;
            }
            if self.refuses {
                return Ok(Err(read::no_answer()));
            }
            sleep(PACE).await;
            Ok(Ok(()))
        }

        async fn complete(&self, _: &Server, _: (), _: &mut Former, until: Instant) {
            if self.lingers {
                sleep_until(until).await;
            }
        }

        async fn write(&self, server: &Server, outcome: Outcome<()>) -> Result<()> {
            let mut notes = self.notes();
            notes.going -= 1;
            if self.breaks.contains(&server.id.as_str()) {
                return Err(KeelError::unavailable(NOT_STARTED));
            }
            let key = outcome.err().map(|fault| fault.key);
            let at = self.started.elapsed().as_secs();
            notes.written.push((server.id.clone(), key, at));
            Ok(())
        }
    }

    fn server(id: &str) -> Server {
        Server {
            id: id.to_owned(),
            name: id.to_owned(),
            node: Some("n".to_owned()),
            local: false,
            engine: None,
            state: STATE_CONNECTED.to_owned(),
            site_told: None,
            site_address: None,
            panel_known: false,
        }
    }

    fn written(id: &str, key: Option<&str>, at: u64) -> (String, Option<String>, u64) {
        (id.to_owned(), key.map(str::to_owned), at)
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_hangs_holds_back_only_itself_and_only_until_the_deadline() {
        let (a, b) = (server("a"), server("b"));
        let visitor = Fake::new(Some("a"), &[]);
        go_round(&Lanes::default(), &[&a, &b], &visitor)
            .await
            .expect("the round");
        assert_eq!(
            visitor.notes().written,
            [
                written("b", None, 5),
                written("a", Some("containers.server.error.no_answer"), 40),
            ]
        );
        assert_eq!(visitor.started.elapsed().as_secs(), 40);
    }

    #[tokio::test(start_paused = true)]
    async fn a_scheduled_poll_passes_a_busy_server_by_and_one_after_an_operation_waits() {
        let (lanes, a) = (Lanes::default(), server("a"));
        let visitor = Fake::new(None, &[]);
        let lane = lanes.of(&a);
        let servers = [&a];
        let (first, passed, second) = tokio::join!(
            lane.wait_and_poll(&visitor, &a),
            go_round(&lanes, &servers, &visitor),
            lane.wait_and_poll(&visitor, &a),
        );
        first.and(passed).and(second).expect("the polls");
        let notes = visitor.notes();
        assert_eq!(
            notes.written,
            [written("a", None, 5), written("a", None, 10)]
        );
        assert_eq!(notes.most, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn eight_servers_are_read_at_once_and_a_silent_one_goes_last_the_next_time() {
        let servers: Vec<Server> = (0..10)
            .map(|number| server(&format!("s{number}")))
            .collect();
        let servers: Vec<&Server> = servers.iter().collect();
        let lanes = Lanes::default();
        let hanging = Fake::new(Some("s0"), &[]);
        let answering = Fake::new(None, &[]);
        for visitor in [&hanging, &answering] {
            go_round(&lanes, &servers, visitor)
                .await
                .expect("the round");
            assert_eq!(visitor.notes().most, AT_ONCE);
        }
        assert_eq!(hanging.notes().read[0], "s0");
        assert_eq!(answering.notes().read[9], "s0");
    }

    #[tokio::test(start_paused = true)]
    async fn thirty_silent_servers_do_not_get_their_full_time_in_the_same_round() {
        let servers: Vec<Server> = (0..30)
            .map(|number| server(&format!("s{number}")))
            .collect();
        let servers: Vec<&Server> = servers.iter().collect();
        let (lanes, visitor) = (Lanes::default(), Fake::new(Some("s"), &[]));
        for passed in [160, 220] {
            go_round(&lanes, &servers, &visitor)
                .await
                .expect("the round");
            assert_eq!(visitor.started.elapsed().as_secs(), passed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_gets_its_full_time_every_fifth_round_and_after_an_operation() {
        let (lanes, a) = (Lanes::default(), server("a"));
        let visitor = Fake::new(Some("a"), &[]);
        for passed in [40, 50, 60, 70, 80, 120, 130] {
            go_round(&lanes, &[&a], &visitor).await.expect("the round");
            assert_eq!(visitor.started.elapsed().as_secs(), passed);
        }
        let lane = lanes.of(&a);
        lane.wait_and_poll(&visitor, &a).await.expect("the poll");
        assert_eq!(visitor.started.elapsed().as_secs(), 170);
    }

    #[tokio::test(start_paused = true)]
    async fn only_another_server_that_hung_is_waited_for_less() {
        let a = server("a");
        let here = Server {
            node: None,
            local: true,
            ..server("here")
        };
        for (server, refuses, passed) in [(&a, true, 40), (&here, true, 40), (&here, false, 80)] {
            let lanes = Lanes::default();
            let first = Fake {
                refuses,
                ..Fake::new((!refuses).then_some(""), &[])
            };
            let hanging = Fake::new(Some(""), &[]);
            for visitor in [&first, &hanging] {
                go_round(&lanes, &[server], visitor)
                    .await
                    .expect("the round");
            }
            assert_eq!(first.started.elapsed().as_secs(), passed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_hung_and_begins_in_time_has_the_rest_of_the_forty_seconds() {
        let (lanes, a) = (Lanes::default(), server("a"));
        let hanging = Fake::new(Some("a"), &[]);
        go_round(&lanes, &[&a], &hanging).await.expect("the round");
        let lingering = Fake {
            lingers: true,
            ..Fake::new(None, &[])
        };
        go_round(&lanes, &[&a], &lingering)
            .await
            .expect("the round");
        assert_eq!(lingering.notes().written, [written("a", None, 40)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_slow_after_its_first_answers_is_written_and_is_not_silent() {
        let (lanes, a) = (Lanes::default(), server("a"));
        let visitor = Fake {
            lingers: true,
            ..Fake::new(None, &[])
        };
        go_round(&lanes, &[&a], &visitor).await.expect("the round");
        assert_eq!(visitor.notes().written, [written("a", None, 40)]);
        assert!(!lanes.of(&a).is_hung.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_of_one_server_is_not_a_failure_of_the_round_until_all_fail() {
        let (a, b) = (server("a"), server("b"));
        let one = Fake::new(None, &["a"]);
        go_round(&Lanes::default(), &[&a, &b], &one)
            .await
            .expect("the round");
        assert_eq!(one.notes().written, [written("b", None, 5)]);
        let both = Fake::new(None, &["a", "b"]);
        let error = go_round(&Lanes::default(), &[&a, &b], &both)
            .await
            .expect_err("nothing was written");
        assert_eq!(error.key(), NOT_STARTED);
    }

    #[test]
    fn a_removed_server_is_forgotten_once_nobody_polls_it() {
        let (lanes, a, b) = (Lanes::default(), server("a"), server("b"));
        lanes.of(&a);
        let polled = lanes.of(&b);
        let left = [a];
        lanes.keep(&left);
        assert_eq!(lanes.held().len(), 2);
        drop(polled);
        lanes.keep(&left);
        assert_eq!(lanes.held().keys().collect::<Vec<_>>(), ["a"]);
    }
}
