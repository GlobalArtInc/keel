use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use keel_host_agent::{Node, NodeError, journal};
use keel_link::message::Refusal;
use keel_link::node::{
    Address, Agent, AgentSocket, Change, Config, Credentials, Linked, NodeSide, Timing, pause,
};
use keel_link::tls::Now;
use keel_types::Id;
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::time::sleep;

use super::identity::{IdentityError, Keeper, Lasting, place};
use crate::VERSION;
use crate::cli::{LinkArgs, signals};
use crate::error::{Error, describe};
use crate::notify::Notifier;

pub(crate) const DEFAULT_STATE: &str = "/var/lib/keel-link";
pub(super) const STATE: &str = "state.json";
const NODE: &str = "node.yaml";
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const STATE_VERSION: u32 = 1;
const PRODUCT: &str = "host";
const LOGIN: &str = "link";
const LEVEL: &str = "service";
const FACTS: &str = "host.node.facts";
const SEEN: &str = "host.panel.seen";
const AGAIN: Duration = Duration::from_secs(1);
const STARTING: &str = "the service has started and has not reached the panel yet";

#[derive(Debug, thiserror::Error)]
enum LinkError {
    #[error(transparent)]
    Node(#[from] NodeError),
    #[error("there is no {}, so this host is not a node of a cluster", .0.display())]
    NoNode(PathBuf),
    #[error("this node has no identity yet; keel agent enroll gives it one")]
    NoIdentity,
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("{BOOT_ID} could not be read: {0}")]
    Boot(io::Error),
}

struct Site {
    credentials: PathBuf,
    state: PathBuf,
    boot: PathBuf,
    agent: Arc<dyn Agent>,
    now: Now,
}

pub(crate) fn run(args: &LinkArgs) -> Result<ExitCode, Error> {
    if geteuid().is_root() {
        eprintln!(
            "error: keel link needs none of the rights of root and does not run with them; keel-link.service runs it as the user keel"
        );
        return Ok(ExitCode::FAILURE);
    }
    if let Err(error) = journal::init() {
        eprintln!("error: {}", describe(&error));
        return Ok(ExitCode::FAILURE);
    }
    let executor = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(Error::Executor)?;
    let site = Site {
        credentials: args.credentials.clone(),
        state: args.state.clone(),
        boot: PathBuf::from(BOOT_ID),
        agent: Arc::new(AgentSocket::at(&args.socket)),
        now: Arc::new(SystemTime::now),
    };
    Ok(match executor.block_on(hold(site)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", describe(&error));
            ExitCode::FAILURE
        }
    })
}

async fn hold(site: Site) -> Result<(), LinkError> {
    let service = Service::open(site)?;
    let notifier = Notifier::from_env();
    if let Some(notifier) = &notifier {
        notifier.ready().await;
    }
    let _watchdog = notifier.as_ref().and_then(Notifier::watchdog);
    let stop = async {
        signals().await;
        if let Some(notifier) = &notifier {
            notifier.stopping().await;
        }
    };
    service.serve(stop).await
}

struct Service {
    panel: Address,
    boot: String,
    run: String,
    agent: Arc<dyn Agent>,
    now: Now,
    side: Arc<Side>,
}

impl Service {
    fn open(site: Site) -> Result<Self, LinkError> {
        let board = Board::open(&site.state, site.now.clone());
        let read = || {
            let path = site.credentials.join(NODE);
            let node = Node::load(&path)?.ok_or(LinkError::NoNode(path))?;
            let keeper = Keeper::open(&site.state)?;
            let identity = keeper.identity().ok_or(LinkError::NoIdentity)?;
            identity.check(&node)?;
            identity.credentials().map_err(IdentityError::from)?;
            let boot = fs::read_to_string(&site.boot).map_err(LinkError::Boot)?;
            Ok((node, identity.node, boot.trim().to_owned(), keeper))
        };
        let (node, number, boot, keeper) =
            read().inspect_err(|error: &LinkError| board.off(&error.to_string()))?;
        board.off(STARTING);
        let host = Host {
            agent: site.agent.clone(),
            node: number,
            asked: AtomicU64::new(0),
            faults: Mutex::default(),
        };
        Ok(Self {
            panel: Address::new(node.panel),
            boot,
            run: Id::generate().to_string(),
            agent: site.agent,
            now: site.now,
            side: Arc::new(Side {
                keeper: Mutex::new(keeper),
                board,
                host,
                round: Mutex::default(),
                turn: Notify::new(),
            }),
        })
    }

    async fn serve(self, stop: impl Future<Output = ()> + Send) -> Result<(), LinkError> {
        let mut stop = pin!(stop);
        let mut former = false;
        loop {
            let (config, tls) = self.begin(former)?;
            let mut stopped = false;
            let over = async {
                tokio::select! {
                    biased;
                    () = &mut stop => stopped = true,
                    () = self.side.turn.notified() => {}
                }
                locked(&self.side.round).is_leaving = true;
            };
            keel_link::node::run(config, tls, self.side.clone(), over).await;
            if stopped {
                return Ok(());
            }
            let refusal = {
                let round = locked(&self.side.round);
                former = !round.shows_former;
                round.refusal
            };
            if !former {
                tokio::select! {
                    biased;
                    () = &mut stop => return Ok(()),
                    () = sleep(pause(0, refusal)) => {}
                }
            }
        }
    }

    fn begin(&self, former: bool) -> Result<(Config, Credentials), LinkError> {
        let keeper = locked(&self.side.keeper);
        let identity = keeper.identity().ok_or(LinkError::NoIdentity)?;
        let mut tls = identity.credentials().map_err(IdentityError::from)?;
        if former {
            tls.next = None;
        }
        {
            let mut round = locked(&self.side.round);
            round.shows_former = former;
            round.has_successor = identity.has_successor();
            round.is_leaving = false;
        }
        let config = Config {
            panel: self.panel.clone(),
            agent: self.agent.clone(),
            service: VERSION.to_owned(),
            boot: self.boot.clone(),
            run: self.run.clone(),
            term: identity.term,
            session: identity.session,
            proof: identity.proof.clone(),
            now: self.now.clone(),
            timing: Timing::default(),
        };
        Ok((config, tls))
    }
}

#[derive(Default)]
struct Round {
    shows_former: bool,
    has_successor: bool,
    is_leaving: bool,
    refusal: Option<Refusal>,
    is_refusal_new: bool,
}

struct Side {
    keeper: Mutex<Keeper>,
    board: Board,
    host: Host,
    round: Mutex<Round>,
    turn: Notify,
}

#[async_trait]
impl NodeSide for Side {
    async fn facts(&self) -> Option<Value> {
        self.host.facts().await
    }

    async fn seen(&self, recorded_at: i64, term: i64) -> bool {
        let told = json!({ "recordedAt": recorded_at, "term": term });
        self.host.told(told).await
    }

    async fn refused(&self, reason: Refusal) {
        let turns = {
            let mut round = locked(&self.round);
            round.refusal = Some(reason);
            round.is_refusal_new = true;
            if round.shows_former {
                reason != Refusal::Waiting
            } else {
                reason == Refusal::Waiting && round.has_successor
            }
        };
        self.board.off(words(reason));
        if turns {
            self.turn.notify_one();
        }
        if reason == Refusal::Revoked {
            while !self.host.told(json!({ "revoked": true })).await {
                sleep(AGAIN).await;
            }
        }
    }

    fn keep(&self, change: Change) -> io::Result<()> {
        let settles = matches!(
            change,
            Change::Renewing(_) | Change::Switched | Change::Reverted
        );
        let mut keeper = locked(&self.keeper);
        keeper.change(change)?;
        let mut round = locked(&self.round);
        round.has_successor = keeper
            .identity()
            .is_some_and(super::identity::Identity::has_successor);
        if settles {
            round.shows_former = false;
        }
        Ok(())
    }

    fn linked(&self, state: &Linked) {
        match state {
            Linked::On => {
                let former = {
                    let mut round = locked(&self.round);
                    round.refusal = None;
                    round.shows_former
                };
                self.board.on();
                if former && let Err(error) = self.keep(Change::Reverted) {
                    tracing::error!(%error, "the certificate the panel does not know could not be forgotten");
                }
            }
            Linked::Off(reason) => {
                let is_told = {
                    let mut round = locked(&self.round);
                    let is_new = std::mem::take(&mut round.is_refusal_new);
                    let is_told = is_new || (round.is_leaving && round.refusal.is_some());
                    if !is_told {
                        round.refusal = None;
                    }
                    is_told
                };
                if !is_told {
                    self.board.off(reason);
                }
            }
        }
    }
}

fn words(reason: Refusal) -> &'static str {
    match reason {
        Refusal::Revoked => "the panel revoked this node",
        Refusal::Superseded => {
            "the certificate of this node was replaced by a newer one, which this server does not have"
        }
        Refusal::Unknown => "the panel does not know the certificate of this node",
        Refusal::Waiting => "the panel waits for an administrator to approve this node",
        Refusal::Copied => "the panel takes this server for a copy of the node",
        Refusal::Panel => "another panel manages this installation",
        Refusal::Unfamiliar => {
            "the panel refused this node for a reason this version of Keel does not know"
        }
    }
}

struct Host {
    agent: Arc<dyn Agent>,
    node: Id,
    asked: AtomicU64,
    faults: Mutex<BTreeMap<&'static str, String>>,
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    ok: bool,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    error: Value,
}

impl Host {
    async fn facts(&self) -> Option<Value> {
        self.ask(FACTS, json!({})).await?.ok()
    }

    async fn told(&self, contact: Value) -> bool {
        self.ask(SEEN, contact).await.is_some()
    }

    async fn ask(&self, op: &'static str, args: Value) -> Option<Result<Value, ()>> {
        let (answer, fault) = match self.exchange(op, args).await {
            Ok(Reply { ok: true, data, .. }) => (Some(Ok(data)), None),
            Ok(Reply { error, .. }) => (Some(Err(())), Some(format!("it refused: {error}"))),
            Err(error) => (None, Some(error.to_string())),
        };
        self.note(op, fault);
        answer
    }

    fn note(&self, op: &'static str, fault: Option<String>) {
        let mut faults = locked(&self.faults);
        match fault {
            Some(fault) if faults.get(op) != Some(&fault) => {
                tracing::warn!(
                    op,
                    fault,
                    "the agent of this node did not do what it was asked"
                );
                faults.insert(op, fault);
            }
            Some(_) => {}
            None => {
                if faults.remove(op).is_some() {
                    tracing::info!(op, "the agent of this node answers again");
                }
            }
        }
    }

    async fn exchange(&self, op: &str, args: Value) -> io::Result<Reply> {
        let id = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        let request = json!({
            "id": id,
            "op": op,
            "actor": { "login": LOGIN, "level": LEVEL },
            "request_id": Id::generate(),
            "product": PRODUCT,
            "node": self.node,
            "args": args,
        });
        let mut wire = self.agent.connect().await?;
        wire.write_all(format!("{request}\n").as_bytes()).await?;
        let reply: Reply = serde_json::from_slice(&wire.answer().await?.line)?;
        if reply.id != id {
            return Err(io::Error::other("the agent answered another question"));
        }
        Ok(reply)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct State {
    version: u32,
    connected: bool,
    since: i64,
    reason: Option<String>,
}

#[derive(Default)]
struct Shown {
    state: Option<State>,
    is_written: bool,
}

struct Board {
    dir: PathBuf,
    now: Now,
    shown: Mutex<Shown>,
}

impl Board {
    fn open(dir: &Path, now: Now) -> Self {
        let state = match fs::read(dir.join(STATE)) {
            Ok(content) => serde_json::from_slice(&content)
                .inspect_err(
                    |error| tracing::warn!(%error, "the former state of the link is not understood"),
                )
                .ok(),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%error, "the former state of the link could not be read");
                }
                None
            }
        };
        Self {
            dir: dir.to_owned(),
            now,
            shown: Mutex::new(Shown {
                state,
                is_written: true,
            }),
        }
    }

    fn on(&self) {
        self.show(true, None);
    }

    fn off(&self, reason: &str) {
        self.show(false, Some(reason.to_owned()));
    }

    fn show(&self, connected: bool, reason: Option<String>) {
        let mut shown = locked(&self.shown);
        let since = match &shown.state {
            Some(state) if state.connected == connected => state.since,
            _ => self.millis(),
        };
        let state = State {
            version: STATE_VERSION,
            connected,
            since,
            reason,
        };
        if shown.is_written && shown.state.as_ref() == Some(&state) {
            return;
        }
        let written = serde_json::to_vec(&state)
            .map_err(io::Error::from)
            .and_then(|content| place(&self.dir, STATE, &content, Lasting::Loose));
        if let Err(error) = &written {
            tracing::warn!(%error, "the state of the link could not be written down");
        }
        *shown = Shown {
            state: Some(state),
            is_written: written.is_ok(),
        };
    }

    fn millis(&self) -> i64 {
        let since = (self.now)().duration_since(UNIX_EPOCH).unwrap_or_default();
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, SocketAddr};

    use keel_link::message::{Apply, Beat, EnrolRefusal, Hello, Hidden};
    use keel_link::panel::{Applied, Beaten, Gate, Greeting, Limits, Session, Shown, listen};
    use keel_link::pki::{Authority, Fingerprint, NodeKey, PublicKey};
    use keel_link::testing::Net;
    use keel_link::tls::PanelTls;
    use tempfile::TempDir;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;
    use tokio::time::Instant;

    use super::super::identity::tests::{INSTANCE, NODE, authority, identity, issued, on_disk};
    use super::super::identity::{self, Successor};
    use super::*;

    type Greet = Box<dyn FnMut(&Shown, &Hello) -> Greeting + Send>;

    struct Desk {
        greet: Mutex<Greet>,
        greeted: Mutex<Vec<(Instant, Fingerprint, Hello)>>,
        beaten: Mutex<Vec<Value>>,
        sessions: Mutex<Vec<Session>>,
        authority: Authority,
        state: PathBuf,
    }

    #[async_trait]
    impl Gate for Desk {
        fn enrolling(&self) -> bool {
            false
        }

        fn known(&self, _: IpAddr) -> bool {
            true
        }

        async fn greet(&self, shown: Shown, hello: &Hello) -> Greeting {
            let greeted = (Instant::now(), shown.fingerprint, hello.clone());
            locked(&self.greeted).push(greeted);
            locked(&self.greet)(&shown, hello)
        }

        async fn beat(&self, _: &str, _: &Session, _: &Beat) -> Beaten {
            locked(&self.beaten).push(on_disk(&self.state));
            Beaten::Recorded
        }

        async fn facts(&self, _: &str, _: &Session, _: Value) {}

        async fn renewed(&self, _: &str, _: &Session, _: &str, key: &[u8]) -> Option<String> {
            let key = PublicKey::from_bytes(key).unwrap();
            let issued = self.authority.node(NODE, &key, SystemTime::now());
            Some(issued.unwrap().certificate)
        }

        async fn apply(&self, _: Apply, _: SocketAddr) -> Applied {
            Applied::Refused(EnrolRefusal::Key)
        }

        fn opened(&self, _: &str, session: Session) {
            locked(&self.sessions).push(session);
        }

        fn closed(&self, _: &str, _: &Session, _: &str) {}
    }

    fn welcome(hello: &Hello) -> Greeting {
        let session = hello.session + 1;
        Greeting::Welcome {
            term: hello.term,
            session,
            proof: Hidden::new(format!("proof of {session}")),
            keel: "0.9.0".to_owned(),
        }
    }

    struct Office {
        dir: TempDir,
        net: Net,
        desk: Arc<Desk>,
        listening: JoinHandle<()>,
        now: Now,
    }

    impl Drop for Office {
        fn drop(&mut self) {
            self.listening.abort();
        }
    }

    impl Office {
        fn open() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (began, wall) = (Instant::now(), SystemTime::now());
            let now: Now = Arc::new(move || wall + began.elapsed());
            let authority = authority();
            let yaml = format!(
                "version: 1\npanel: panel.example.net:1501\nca: sha256:{}\ninstance: {INSTANCE}\nnode: {NODE}\n",
                authority.fingerprint()
            );
            fs::write(dir.path().join("node.yaml"), yaml).unwrap();
            fs::write(dir.path().join("boot_id"), "boot 1\n").unwrap();
            let mut keeper = Keeper::open(dir.path()).unwrap();
            keeper.replace(identity(&authority)).unwrap();
            let net = Net::default();
            let tls = PanelTls::new(&authority, now.clone()).unwrap();
            let desk = Arc::new(Desk {
                greet: Mutex::new(Box::new(|_, hello| welcome(hello))),
                greeted: Mutex::default(),
                beaten: Mutex::default(),
                sessions: Mutex::default(),
                authority,
                state: dir.path().to_owned(),
            });
            let listening = tokio::spawn(listen(
                net.listen(SocketAddr::from(([192, 0, 2, 1], 1501))),
                tls,
                desk.clone(),
                Limits::default(),
            ));
            Self {
                dir,
                net,
                desk,
                listening,
                now,
            }
        }

        fn greets(&self, greet: impl FnMut(&Shown, &Hello) -> Greeting + Send + 'static) {
            *locked(&self.desk.greet) = Box::new(greet);
        }

        fn site(&self) -> Site {
            Site {
                credentials: self.dir.path().to_owned(),
                state: self.dir.path().to_owned(),
                boot: self.dir.path().join("boot_id"),
                agent: Arc::new(AgentSocket::at(self.dir.path().join("agent.sock"))),
                now: self.now.clone(),
            }
        }

        fn start(&self) -> Running {
            let mut service = Service::open(self.site()).unwrap();
            let from = self.net.from(IpAddr::from([198, 51, 100, 1]));
            service.panel = Address::through("panel.example.net:1501", from);
            let (stop, stopped) = oneshot::channel::<()>();
            let task = tokio::spawn(service.serve(async {
                let _ = stopped.await;
            }));
            Running { stop, task }
        }

        fn agent(&self) -> Arc<Mutex<Vec<Value>>> {
            let listener = UnixListener::bind(self.dir.path().join("agent.sock")).unwrap();
            let asked = Arc::new(Mutex::new(Vec::new()));
            let heard = asked.clone();
            tokio::spawn(async move {
                loop {
                    let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let answer = match request["op"].as_str().unwrap() {
                        FACTS => json!({ "id": request["id"], "ok": true, "data": { "run": "a" } }),
                        _ => json!({
                            "id": request["id"],
                            "ok": false,
                            "error": { "key": "host.error.io", "detail": "the disk is full" },
                        }),
                    };
                    locked(&heard).push(request);
                    let answer = format!("{answer}\n");
                    stream.get_mut().write_all(answer.as_bytes()).await.unwrap();
                }
            });
            asked
        }

        fn state(&self) -> Value {
            serde_json::from_slice(&fs::read(self.dir.path().join(STATE)).unwrap()).unwrap()
        }

        fn says(&self, connected: bool, reason: &str) -> bool {
            let state = self.state();
            state["connected"] == connected
                && state["reason"].as_str().unwrap_or_default() == reason
        }

        fn shown(&self) -> Vec<Fingerprint> {
            let greeted = locked(&self.desk.greeted);
            greeted.iter().map(|(_, shown, _)| *shown).collect()
        }

        fn succeeded(&self) -> (Fingerprint, Fingerprint) {
            let mut keeper = Keeper::open(self.dir.path()).unwrap();
            let mut identity = keeper.identity().unwrap().clone();
            let (key, certificate) = issued(&self.desk.authority);
            let of = |pem: &str| NodeKey::from_pem(pem).unwrap().fingerprint();
            let shown = (of(identity.current.key.expose()), of(&key));
            identity.next = Some(Successor {
                key: Hidden::new(key),
                certificate: Some(Hidden::new(certificate)),
            });
            keeper.replace(identity).unwrap();
            shown
        }
    }

    struct Running {
        stop: oneshot::Sender<()>,
        task: JoinHandle<Result<(), LinkError>>,
    }

    impl Running {
        async fn stop(self) {
            drop(self.stop);
            self.task.await.unwrap().unwrap();
        }
    }

    async fn until(mut met: impl FnMut() -> bool) {
        for _ in 0..100_000 {
            if met() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("it never came");
    }

    #[tokio::test(start_paused = true)]
    async fn the_service_keeps_the_number_before_its_beat_tells_the_agent_and_renews() {
        let office = Office::open();
        let asked = office.agent();
        let long_ago = json!({ "version": 1, "connected": false, "since": 5, "reason": "x" });
        fs::write(office.dir.path().join(STATE), long_ago.to_string()).unwrap();
        let running = office.start();
        assert!(office.says(false, STARTING));
        assert_eq!(office.state()["since"], 5);
        until(|| office.says(true, "")).await;
        assert!(office.state()["since"].as_i64() > Some(5));
        {
            let greeted = locked(&office.desk.greeted);
            let hello = &greeted[0].2;
            assert_eq!((hello.term, hello.session), (3, 7));
            assert_eq!(hello.proof.as_ref().unwrap().expose(), "3.proof");
            assert_eq!((&*hello.node, &*hello.instance), (NODE, INSTANCE));
            assert_eq!((&*hello.boot, &*hello.service), ("boot 1", VERSION));
            assert_eq!(hello.agent, Some(json!({ "run": "a" })));
            let kept = &locked(&office.desk.beaten)[0];
            assert_eq!(kept["session"], 8);
            assert_eq!(kept["proof"], "proof of 8");
        }
        until(|| locked(&asked).iter().any(|call| call["op"] == SEEN)).await;
        for call in locked(&asked).iter() {
            assert_eq!(
                (&call["node"], &call["product"]),
                (&json!(NODE), &json!("host"))
            );
        }

        let before = on_disk(office.dir.path());
        let session = locked(&office.desk.sessions)[0].clone();
        assert!(session.renew("renewal"));
        until(|| {
            let kept = on_disk(office.dir.path());
            kept["current"] != before["current"] && kept["next"].is_null()
        })
        .await;
        let shown = office.shown();
        assert!(shown.len() == 2 && shown[0] != shown[1]);
        running.stop().await;
        assert!(office.says(false, "the service stopped"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_is_told_in_words_and_outlives_the_stop_of_the_service() {
        for (reason, told, rest) in [
            (
                Refusal::Panel,
                "another panel manages this installation",
                60,
            ),
            (
                Refusal::Copied,
                "the panel takes this server for a copy of the node",
                60,
            ),
            (Refusal::Revoked, "the panel revoked this node", 3600),
        ] {
            let office = Office::open();
            office.greets(move |_, _| Greeting::Refused(reason));
            let running = office.start();
            until(|| office.says(false, told)).await;
            let asked = office.agent();
            until(|| office.shown().len() == 2).await;
            {
                let greeted = locked(&office.desk.greeted);
                let rested = (greeted[1].0 - greeted[0].0).as_secs();
                assert!((rest..rest + 6).contains(&rested), "{rested}");
            }
            let revoked = json!({ "revoked": true });
            assert_eq!(
                locked(&asked).iter().any(|call| call["args"] == revoked),
                reason == Refusal::Revoked
            );
            running.stop().await;
            assert!(office.says(false, told), "{}", office.state());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_certificate_that_has_to_wait_gives_way_to_the_former_one() {
        let office = Office::open();
        let (former, new) = office.succeeded();
        office.greets(move |shown, hello| {
            if shown.fingerprint == new {
                Greeting::Refused(Refusal::Waiting)
            } else {
                welcome(hello)
            }
        });
        let running = office.start();
        until(|| office.says(true, "")).await;
        assert_eq!(office.shown(), [new, former]);
        assert!(on_disk(office.dir.path())["next"].is_null());
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_former_certificate_stays_only_while_it_is_the_one_that_waits() {
        let office = Office::open();
        let (former, new) = office.succeeded();
        office.greets(|_, _| Greeting::Refused(Refusal::Waiting));
        let running = office.start();
        until(|| office.shown().len() == 4).await;
        assert_eq!(office.shown(), [new, former, former, former]);
        running.stop().await;
        assert!(!on_disk(office.dir.path())["next"].is_null());

        locked(&office.desk.greeted).clear();
        let mut calls = 0;
        office.greets(move |shown, hello| {
            calls += 1;
            Greeting::Refused(match shown.fingerprint {
                shown if shown == former => Refusal::Unknown,
                _ if calls < 3 => Refusal::Waiting,
                _ => return welcome(hello),
            })
        });
        let running = office.start();
        until(|| office.says(true, "")).await;
        assert_eq!(office.shown(), [new, former, new]);
        {
            let greeted = locked(&office.desk.greeted);
            assert!((greeted[2].0 - greeted[1].0).as_secs() >= 60);
        }
        until(|| on_disk(office.dir.path())["next"].is_null()).await;
        let kept = Keeper::open(office.dir.path()).unwrap();
        let kept = kept.identity().unwrap().current.key.expose().to_owned();
        assert_eq!(NodeKey::from_pem(&kept).unwrap().fingerprint(), new);
        running.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_cannot_start_says_why_in_its_state() {
        let office = Office::open();
        let yaml = office.dir.path().join("node.yaml");
        let right = fs::read_to_string(&yaml).unwrap();
        let ours = office.desk.authority.fingerprint().to_string();
        let foreign = right.replace(&ours, &authority().fingerprint().to_string());
        let fails = |told: &str| {
            let error = Service::open(office.site()).err().unwrap().to_string();
            assert!(error.contains(told), "{error}");
            assert!(office.says(false, &error), "{}", office.state());
        };
        fs::write(&yaml, foreign).unwrap();
        fails("trusts the authority");
        fs::write(&yaml, "version: 2\n").unwrap();
        fails("version 2");
        fs::remove_file(&yaml).unwrap();
        fails("not a node of a cluster");
        fs::write(&yaml, right).unwrap();
        fs::remove_file(office.dir.path().join(identity::FILE)).unwrap();
        fails("no identity yet");
    }
}
