use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::FutureExt;
use keel::sdk::sea_orm::{EntityTrait, QuerySelect};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, ContextExt};
use keel::sdk::tokio;
use keel::sdk::tokio::sync::{Notify, watch};
use keel::sdk::tokio::task::{AbortHandle, JoinSet};
use keel::sdk::tokio::time::{Instant, sleep_until, timeout};
use keel_host::api::{HostExecutor, Origin};
use keel_system::cron::api::owner;
use keel_vm_agent::names::HOST_PROBE;
use keel_vm_agent::ops::host::ProbeArgs;

use crate::answer::Answer;
use crate::api::{AfterPoll, Checked, Nodes, Polled, Remote, StorageHold};
use crate::record::{self, Miss, OBSERVE, Observation, Observed, Verdict};
use crate::{deletion, node, preparation};

const PRODUCT: &str = "vm";
const LOCAL: &str = "00000000000000000000000001";
const EVERY: Duration = Duration::from_secs(30);
const GAP: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(10);
const HANDLER: Duration = Duration::from_secs(20);
const DETACHED: &str = "vm.node.error.detached";
const NO_ROUTE: &str = "vm.node.error.no_route";
const TIMEOUT: &str = "host.error.timeout";

#[derive(Default)]
pub(crate) struct Station {
    links: OnceLock<Links>,
    lines: Mutex<HashMap<Id, Arc<Line>>>,
    roster: Notify,
    holds: OnceLock<Vec<StorageHold>>,
}

pub(crate) struct Links {
    host: Arc<dyn HostExecutor>,
    clock: Arc<dyn Clock>,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) db: Db,
}

struct Line {
    bell: Notify,
    news: watch::Sender<News>,
}

#[derive(Clone, Default)]
struct News {
    ticket: i64,
    polled: Option<Polled>,
}

impl Station {
    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        let links = Links {
            host: ctx.require::<dyn HostExecutor>()?,
            clock: ctx.require::<dyn Clock>()?,
            caller: ctx.require::<dyn Caller>()?,
            db: ctx.db(),
        };
        self.links
            .set(links)
            .map_err(|_| KeelError::internal(DETACHED))
    }

    pub(crate) fn links(&self) -> Result<&Links> {
        self.links
            .get()
            .ok_or_else(|| KeelError::unavailable(DETACHED))
    }

    pub(crate) fn hold_with(&self, holds: Vec<StorageHold>) -> Result<()> {
        self.holds
            .set(holds)
            .map_err(|_| KeelError::internal(DETACHED))
    }

    pub(crate) fn holds(&self) -> &[StorageHold] {
        self.holds.get().map_or(&[], Vec::as_slice)
    }

    pub(crate) async fn tend(&self, node: &Id) -> Result<()> {
        if preparation::prepare(self, node).await? {
            self.poke(node);
        }
        deletion::go_on(self, node).await
    }

    fn lines(&self) -> MutexGuard<'_, HashMap<Id, Arc<Line>>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn line(&self, node: Id) -> Arc<Line> {
        Arc::clone(self.lines().entry(node).or_default())
    }

    fn hang_up(&self, known: &HashSet<Id>) {
        self.lines().retain(|node, _| known.contains(node));
    }

    async fn ask(&self, node: &Id) -> Result<Option<Checked>> {
        let links = self.links()?;
        let request = Id::generate().to_string();
        let Some(ticket) = record::ask(&links.db, node).await? else {
            return Ok(None);
        };
        let told = self.probe(node, &request).await;
        let at = links.clock.now();
        let miss = told.as_ref().err().map(Miss::of);
        let kept = match (&told, &miss) {
            (Ok(answer), _) => record::stamp(&links.db, node, ticket, at, answer).await?,
            (Err(_), Some(miss)) => record::miss(&links.db, node, ticket, miss).await?,
            (Err(_), None) => false,
        };
        let answer = told.as_ref().ok();
        let verdict = if kept {
            Verdict::Kept
        } else {
            let observation = Observation {
                node: *node,
                ticket,
                at,
                answer: answer.cloned(),
                miss,
            };
            self.observe(&observation, &request).await?
        };
        match verdict {
            Verdict::Gone => return Ok(None),
            Verdict::Late => {}
            Verdict::Kept => {
                let polled = answer.map(|answer| Polled {
                    node: *node,
                    boot_id: answer.boot_id.clone(),
                    at,
                });
                self.publish(node, ticket, polled);
            }
        }
        Ok(Some(
            told.map_or_else(Checked::Silent, |_| Checked::Answered),
        ))
    }

    async fn probe(&self, node: &Id, request: &str) -> Result<Answer> {
        let remote = self.host(node, request)?;
        let told: Value = timeout(ANSWER, remote.op(HOST_PROBE, &ProbeArgs {}))
            .await
            .map_err(|_| {
                KeelError::unavailable(TIMEOUT).param(
                    "detail",
                    format!("{HOST_PROBE} took longer than {ANSWER:?}"),
                )
            })??;
        Answer::read(told)
    }

    async fn observe(&self, observation: &Observation, request: &str) -> Result<Verdict> {
        let observed = self
            .links()?
            .caller
            .call(
                owner(),
                OBSERVE,
                serde_json::to_value(observation)?,
                CallerOptions {
                    request_id: Some(request.to_owned()),
                    task: None,
                },
            )
            .await?;
        let Observed { verdict } = serde_json::from_value(observed)?;
        Ok(verdict)
    }

    fn publish(&self, node: &Id, ticket: i64, polled: Option<Polled>) {
        let line = self.lines().get(node).cloned();
        if let Some(line) = line {
            line.news.send_if_modified(|news| {
                let newer = ticket > news.ticket;
                if newer {
                    *news = News { ticket, polled };
                }
                newer
            });
        }
    }
}

impl Default for Line {
    fn default() -> Self {
        Self {
            bell: Notify::new(),
            news: watch::Sender::new(News::default()),
        }
    }
}

#[async_trait]
impl Nodes for Station {
    fn host(&self, node: &Id, request_id: &str) -> Result<Remote> {
        if node.to_string() != LOCAL {
            return Err(KeelError::unavailable(NO_ROUTE));
        }
        let host = Arc::clone(&self.links()?.host);
        Ok(Remote::new(host, Origin::installation(PRODUCT, request_id)))
    }

    async fn check(&self, node: &Id) -> Result<Checked> {
        self.ask(node)
            .await?
            .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
    }

    fn poke(&self, node: &Id) {
        let line = self.lines().get(node).cloned();
        match line {
            Some(line) => line.bell.notify_one(),
            None => self.roster.notify_one(),
        }
    }
}

pub(crate) async fn run(station: Arc<Station>, subscribers: Vec<AfterPoll>) {
    let subscribers: Arc<[AfterPoll]> = subscribers.into();
    let mut asking: HashMap<Id, AbortHandle> = HashMap::new();
    let mut rounds = JoinSet::new();
    loop {
        let next = Instant::now() + EVERY;
        match roster(&station).await {
            Ok(known) => {
                asking.retain(|node, round| {
                    let kept = known.contains(node) && !round.is_finished();
                    if !kept {
                        round.abort();
                    }
                    kept
                });
                station.hang_up(&known);
                for node in known {
                    asking.entry(node).or_insert_with(|| {
                        rounds.spawn(keep_asking(
                            Arc::clone(&station),
                            node,
                            Arc::clone(&subscribers),
                        ))
                    });
                }
            }
            Err(error) => tracing::error!(error = %error, "the nodes could not be read"),
        }
        while let Some(ended) = rounds.try_join_next() {
            if ended.is_err_and(|error| error.is_panic()) {
                tracing::error!("the poll of a node panicked; it starts again");
            }
        }
        tokio::select! {
            () = sleep_until(next) => {}
            () = station.roster.notified() => sleep_until(next - EVERY + GAP).await,
        }
    }
}

async fn roster(station: &Station) -> Result<HashSet<Id>> {
    let rows: Vec<String> = node::Entity::find()
        .select_only()
        .column(node::Column::Id)
        .into_tuple()
        .all(&station.links()?.db)
        .await?;
    rows.iter().map(|id| node::parsed(id, "id", id)).collect()
}

async fn keep_asking(station: Arc<Station>, node: Id, subscribers: Arc<[AfterPoll]>) {
    let line = station.line(node);
    let mut telling = JoinSet::new();
    telling.spawn(tell(line.news.subscribe(), subscribers));
    loop {
        let asked = Instant::now();
        match station.ask(&node).await {
            Ok(Some(Checked::Answered)) => {}
            Ok(Some(Checked::Silent(error))) => {
                let Miss { error, detail } = Miss::of(&error);
                tracing::warn!(node = %node, error, detail, "a node did not answer a poll");
            }
            Ok(None) => return,
            Err(error) => {
                tracing::error!(node = %node, error = %error, "a poll of a node was not kept");
            }
        }
        tokio::select! {
            () = sleep_until(asked + EVERY) => {}
            () = line.bell.notified() => sleep_until(asked + GAP).await,
        }
    }
}

async fn tell(mut news: watch::Receiver<News>, subscribers: Arc<[AfterPoll]>) {
    while news.changed().await.is_ok() {
        let polled = news.borrow_and_update().polled.clone();
        let Some(polled) = polled else {
            continue;
        };
        for subscriber in subscribers.iter() {
            if news.borrow().polled.is_none() {
                break;
            }
            let handled = async { subscriber.call(polled.clone()).await };
            let handled = timeout(HANDLER, AssertUnwindSafe(handled).catch_unwind()).await;
            let node = polled.node;
            let handler = subscriber.id();
            match handled {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(error))) => {
                    tracing::error!(%node, handler, error = %error, "a handler of a poll failed");
                }
                Ok(Err(_)) => tracing::error!(%node, handler, "a handler of a poll panicked"),
                Err(_) => tracing::error!(
                    %node,
                    handler,
                    "a handler of a poll did not end within {HANDLER:?}"
                ),
            }
        }
    }
}
