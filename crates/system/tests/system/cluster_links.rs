use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use keel_link::message::{
    AgentState, Apply, Approved, Beat, EnrolRefusal, EnrolReply, Hello, Hidden, Kept, REVISION,
    Refusal,
};
use keel_link::node::{
    self, Address, AgentSocket, Change, Config, Credentials, Linked, NodeSide, Timing,
};
use keel_link::panel::{Applied, Beaten, Gate, Greeting, Limits, Session, Shown, listen};
use keel_link::pki::{Authority, Fingerprint, NodeKey, PublicKey};
use keel_link::testing::Net;
use keel_link::tls::{Identity, NodeTls, Now, PanelTls};
use keel_sdk::chrono::TimeDelta;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_system::cluster::api::{ClusterNodes, ERROR_DOUBT, ERROR_PENDING, ERROR_REPLACED};
use keel_system::cluster::{
    APPROVE, GET, INVITE, Keeper, Keeping, PROBLEM_LISTEN, REJECT, RENAME, REVOKE, Registry,
    TAKE_OVER, TTL, confirm, revoke, rolled_back,
};
use keel_testkit::{Harness, tokio};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use crate::cluster::{
    PANEL, PATIENCE, answered, approved, authorities, authority, backend, begin, commit, composed,
    execute, invited, nodes, polled, pool, reachable, rows, service, until_somebody_waits_for,
    usable,
};

const PANEL_AT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 1501);
const NODE_AT: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
const ASKED: Duration = Duration::from_millis(150);
const NO_AGENT: &str = "/nonexistent/agent.sock";
const OFTEN: Duration = Duration::from_millis(20);
const ONCE: Duration = Duration::from_secs(60 * 60);
pub(crate) const VERSION: &str = "0.9.1";
pub(crate) const OPERATIONS: [&str; 4] = ["host.node.facts", "yard.look", "yard.pull", "yard.tail"];
const NUMBERS: &str = "SELECT concat_ws(' ', session_issued, session_proven) FROM cluster_link";
const DOUBTS: &str = "SELECT concat_ws(' ', name, doubt) FROM cluster_node ORDER BY name";
const STATE: &str = "SELECT concat_ws(' ', term, restored_at IS NOT NULL, \
    coalesce(replaced_by::text, 'none')) FROM cluster_state";

#[derive(Clone)]
pub(crate) struct Disk {
    pub(crate) id: Id,
    instance: Id,
    root: String,
    certificate: String,
    key: String,
    term: i64,
    session: i64,
    proof: Option<Hidden>,
    agent: PathBuf,
    beat: Duration,
}

impl Disk {
    pub(crate) async fn new(harness: &Harness, name: &str) -> Self {
        let id = invited(harness, name).await;
        Self::of(harness, id).await
    }

    async fn of(harness: &Harness, id: Id) -> Self {
        let key = NodeKey::generate().unwrap();
        let certificate = approved(harness, &id, &key).await.expect("a certificate");
        let root = authority(harness).await.authority;
        Self {
            id,
            instance: harness.instance(),
            root: root.certificate_pem().to_owned(),
            certificate,
            key: key.pem(),
            term: 0,
            session: 0,
            proof: None,
            agent: PathBuf::from(NO_AGENT),
            beat: OFTEN,
        }
    }

    async fn unlisted(harness: &Harness, id: Id) -> Self {
        let key = NodeKey::generate().unwrap();
        let root = authority(harness).await.authority;
        let now = harness.clock().now().into();
        let issued = root.node(&id.to_string(), key.public_key(), now).unwrap();
        Self {
            id,
            instance: harness.instance(),
            root: root.certificate_pem().to_owned(),
            certificate: issued.certificate,
            key: key.pem(),
            term: 0,
            session: 0,
            proof: None,
            agent: PathBuf::from(NO_AGENT),
            beat: OFTEN,
        }
    }

    fn enrolled(approved: Approved, key: &NodeKey) -> Self {
        Self {
            id: approved.node.parse().unwrap(),
            instance: approved.instance.parse().unwrap(),
            root: approved.authority.expose().to_owned(),
            certificate: approved.certificate.expose().to_owned(),
            key: key.pem(),
            term: 0,
            session: 0,
            proof: None,
            agent: PathBuf::from(NO_AGENT),
            beat: OFTEN,
        }
    }

    pub(crate) fn beside(&self, agent: &Path) -> Self {
        Self {
            agent: agent.to_owned(),
            ..self.clone()
        }
    }

    pub(crate) fn beating_once(&self) -> Self {
        Self {
            beat: ONCE,
            ..self.clone()
        }
    }

    fn showing(&self, session: i64, proof: Option<Hidden>) -> Self {
        Self {
            session,
            proof,
            ..self.clone()
        }
    }

    fn key(&self) -> NodeKey {
        NodeKey::from_pem(&self.key).unwrap()
    }

    fn tls(&self) -> NodeTls {
        NodeTls::new(&Identity {
            instance: self.instance.to_string(),
            node: self.id.to_string(),
            root: self.root.clone(),
            certificate: self.certificate.clone(),
            key: self.key(),
        })
        .unwrap()
    }

    fn shown(&self) -> Shown {
        Shown {
            node: self.id.to_string(),
            public_key: self.key().public_key().clone(),
            fingerprint: self.key().fingerprint(),
            authority: Fingerprint::of_certificate(&self.root).unwrap(),
            address: NODE_AT,
        }
    }

    fn hello(&self, run: &str) -> Hello {
        Hello {
            node: self.id.to_string(),
            instance: self.instance.to_string(),
            revision: REVISION,
            service: "0.9.0".to_owned(),
            term: self.term,
            session: self.session,
            proof: self.proof.clone(),
            boot: "boot 1".to_owned(),
            run: run.to_owned(),
            time: 1,
            agent: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Writes {
    Always,
    Never,
    BeforeTheWireBreaks,
}

struct Side {
    disk: Mutex<Disk>,
    writes: Writes,
    net: Net,
    told: watch::Sender<Vec<String>>,
}

impl Side {
    fn disk(&self) -> MutexGuard<'_, Disk> {
        self.disk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, line: String) {
        self.told.send_modify(|told| told.push(line));
    }
}

#[async_trait]
impl NodeSide for Side {
    async fn facts(&self) -> Option<Value> {
        Some(json!({ "run": "agent 1", "version": VERSION, "ops": OPERATIONS }))
    }

    async fn seen(&self, _: i64, _: i64) -> bool {
        true
    }

    async fn refused(&self, reason: Refusal) {
        self.tell(format!("refused {reason:?}"));
    }

    fn keep(&self, change: Change) -> io::Result<()> {
        if self.writes == Writes::Never {
            return Err(io::ErrorKind::StorageFull.into());
        }
        match change {
            Change::Session { number, proof } => {
                let mut disk = self.disk();
                (disk.session, disk.proof) = (number, Some(proof));
            }
            Change::Term(term) => self.disk().term = term,
            _ => {}
        }
        if self.writes == Writes::BeforeTheWireBreaks {
            self.net.cables().last().expect("a wire").cut();
        }
        Ok(())
    }

    fn linked(&self, state: &Linked) {
        self.tell(format!("{state:?}"));
    }
}

pub(crate) struct Machine {
    side: Arc<Side>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Machine {
    pub(crate) fn start(disk: &Disk, run: &str, panel: Address, net: &Net, writes: Writes) -> Self {
        let side = Arc::new(Side {
            disk: Mutex::new(disk.clone()),
            writes,
            net: net.clone(),
            told: watch::Sender::new(Vec::new()),
        });
        let config = Config {
            panel,
            agent: Arc::new(AgentSocket::at(&disk.agent)),
            service: "0.9.0".to_owned(),
            boot: run.to_owned(),
            run: run.to_owned(),
            term: disk.term,
            session: disk.session,
            proof: disk.proof.clone(),
            now: Arc::new(std::time::SystemTime::now),
            timing: Timing {
                beat: disk.beat,
                ..Timing::default()
            },
        };
        let tls = Credentials {
            current: disk.tls(),
            next: None,
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(node::run(config, tls, side.clone(), async {
            let _ = stopped.await;
        }));
        Self {
            side,
            stop: Some(stop),
            task,
        }
    }

    pub(crate) async fn hears(&self, word: &str) {
        let mut told = self.side.told.subscribe();
        let heard = told.wait_for(|told| told.iter().any(|line| line.contains(word)));
        if !matches!(timeout(PATIENCE, heard).await, Ok(Ok(_))) {
            panic!("{word:?} was not heard: {:?}", self.side.told.borrow());
        }
    }

    pub(crate) fn heard(&self, word: &str) -> bool {
        self.side
            .told
            .borrow()
            .iter()
            .any(|line| line.contains(word))
    }

    pub(crate) fn disk(&self) -> Disk {
        self.side.disk().clone()
    }

    pub(crate) async fn stops(mut self) -> Disk {
        drop(self.stop.take());
        (&mut self.task).await.expect("the service ends");
        self.disk()
    }
}

pub(crate) struct Panel {
    pub(crate) harness: Harness,
    pub(crate) keeper: Arc<Keeper>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) net: Net,
    listening: JoinHandle<()>,
}

impl Panel {
    pub(crate) async fn open() -> Self {
        let harness = reachable().await;
        let clock = service::<dyn Clock>(&harness);
        let registry = Arc::new(Registry::default());
        let keeper = Arc::new(Keeper::new(Keeping {
            db: pool(&harness),
            clock: clock.clone(),
            registry: registry.clone(),
            authorities: authorities(&harness),
            instance: harness.instance(),
            keel: "0.9.0".to_owned(),
            patience: ASKED,
        }));
        let now: Now = Arc::new(move || clock.now().into());
        let net = Net::default();
        let current = authority(&harness).await;
        let limits = Limits {
            between_beats: Duration::ZERO,
            ..Limits::default()
        };
        let listening = tokio::spawn(listen(
            net.listen(PANEL_AT),
            PanelTls::new(&current.authority, now).unwrap(),
            keeper.clone(),
            limits,
        ));
        Self {
            harness,
            keeper,
            registry,
            net,
            listening,
        }
    }

    pub(crate) fn start(&self, disk: &Disk, run: &str) -> Machine {
        self.start_writing(disk, run, Writes::Always)
    }

    fn start_writing(&self, disk: &Disk, run: &str, writes: Writes) -> Machine {
        let address = Address::through(PANEL, self.net.from(NODE_AT));
        Machine::start(disk, run, address, &self.net, writes)
    }

    pub(crate) async fn stands_still(&self, disk: &Disk) -> (Machine, Session) {
        let node = self.start(disk, "run 1");
        node.hears("On").await;
        self.net.cables().last().unwrap().freeze();
        let session = self.keeper.session(&disk.id.to_string()).unwrap();
        (node, session)
    }

    async fn greets(&self, disk: &Disk) -> Greeting {
        self.keeper.greet(disk.shown(), &disk.hello("run 1")).await
    }

    async fn refuses(&self, disk: &Disk) -> Refusal {
        match self.greets(disk).await {
            Greeting::Refused(reason) => reason,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) async fn welcomes(&self, disk: &Disk) -> (i64, i64) {
        match self.greets(disk).await {
            Greeting::Welcome {
                term,
                session,
                proof,
                ..
            } => {
                let authority = authority(&self.harness).await.authority;
                let node = disk.id.to_string();
                assert_eq!(authority.proves(&node, session, proof.expose()), Some(term));
                (term, session)
            }
            other => panic!("{other:?}"),
        }
    }

    async fn proof(&self, disk: &Disk, term: i64, session: i64) -> Option<Hidden> {
        let authority = authority(&self.harness).await.authority;
        let node = disk.id.to_string();
        Some(authority.session_proof(&node, term, session).unwrap())
    }

    async fn counts(&self, disk: &Disk, issued: i64, proven: i64) {
        let sql = format!(
            "INSERT INTO cluster_link (node_id, session_issued, session_proven) \
             VALUES ('{}', {issued}, {proven}) ON CONFLICT (node_id) DO UPDATE \
             SET session_issued = {issued}, session_proven = {proven}",
            disk.id
        );
        execute(&self.harness, &sql).await;
    }

    async fn term(&self) -> i64 {
        let term = rows(&self.harness, "SELECT term::text FROM cluster_state").await;
        term[0].parse().unwrap()
    }

    async fn doubts(&self) -> Vec<String> {
        rows(&self.harness, DOUBTS).await
    }

    pub(crate) async fn finish(self) {
        self.listening.abort();
        self.harness.finish().await;
    }
}

pub(crate) fn beat() -> Beat {
    Beat {
        seq: 1,
        time: 1,
        boot: "boot 1".to_owned(),
        agent: AgentState::Up,
    }
}

#[tokio::test]
async fn a_copy_is_refused_while_the_original_answers_and_the_original_stays() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let original = panel.start(&disk, "run 1");
    original.hears("On").await;
    let mut changes = panel.registry.changes();
    changes.borrow_and_update();
    let copy = panel.start(&original.disk(), "run 2");
    copy.hears("refused Copied").await;
    assert_eq!(panel.doubts().await, ["alpha copied"]);
    assert!(changes.has_changed().unwrap());
    assert!(!original.heard("Off"));
    assert_eq!(rows(&panel.harness, NUMBERS).await, ["1 1"]);
    assert_eq!(
        usable(&panel.harness, &disk.id).await,
        Err(ERROR_DOUBT.to_owned())
    );
    panel.finish().await;
}

#[tokio::test]
async fn an_original_that_returns_after_its_copy_shows_a_smaller_number_and_is_refused() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let original = panel.start(&disk, "run 1");
    original.hears("On").await;
    let disk = original.stops().await;
    let copy = panel.start(&disk, "run 2");
    copy.hears("On").await;
    assert_eq!(copy.stops().await.session, 2);
    assert_eq!(panel.doubts().await, ["alpha"]);
    let original = panel.start(&disk, "run 3");
    original.hears("refused Copied").await;
    assert_eq!(panel.doubts().await, ["alpha copied"]);
    panel.finish().await;
}

#[tokio::test]
async fn a_certificate_that_was_replaced_betrays_a_copy_and_one_that_was_revoked_says_nothing() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let [alpha, beta, gamma] = [
        Disk::new(harness, "alpha").await,
        Disk::new(harness, "beta").await,
        Disk::new(harness, "gamma").await,
    ];
    for (disk, ended) in [(&alpha, "superseded"), (&beta, "revoked")] {
        let sql = format!(
            "UPDATE cluster_certificate SET ended_as = '{ended}', ended_at = now() \
             WHERE node_id = '{}'",
            disk.id
        );
        execute(harness, &sql).await;
    }
    let expired = format!(
        "UPDATE cluster_certificate SET not_after = issued_at WHERE node_id = '{}'",
        gamma.id
    );
    execute(harness, &expired).await;
    assert_eq!(panel.refuses(&alpha).await, Refusal::Superseded);
    assert_eq!(panel.refuses(&beta).await, Refusal::Revoked);
    assert_eq!(panel.refuses(&gamma).await, Refusal::Unknown);
    assert_eq!(panel.doubts().await, ["alpha copied", "beta", "gamma"]);
    assert!(rows(harness, NUMBERS).await.is_empty());
    panel.finish().await;
}

#[tokio::test]
async fn a_break_at_any_moment_of_the_first_session_puts_nobody_in_doubt() {
    let panel = Panel::open().await;
    let mut names = Vec::new();
    for (moment, writes, kept) in [
        ("before the number", Writes::Never, 0),
        ("after the number", Writes::BeforeTheWireBreaks, 1),
        ("then after the beat", Writes::Always, 1),
    ] {
        for run in ["run 1", "run 2"] {
            let name = format!("{moment}, {run}");
            let disk = Disk::new(&panel.harness, &name).await;
            let node = panel.start_writing(&disk, "run 1", writes);
            if writes == Writes::Always {
                node.hears("On").await;
                panel.net.cables().last().unwrap().cut();
            }
            node.hears("Off").await;
            let disk = node.disk();
            drop(node);
            assert_eq!(disk.session, kept, "{name}");
            let node = panel.start(&disk, run);
            node.hears("On").await;
            assert_eq!(node.disk().session, 2, "{name}");
            names.push(name);
        }
    }
    names.sort();
    assert_eq!(panel.doubts().await, names);
    panel.finish().await;
}

#[tokio::test]
async fn a_node_that_started_again_replaces_its_frozen_connection() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let before = panel.start(&disk, "run 1");
    before.hears("On").await;
    let disk = before.disk();
    panel.net.cables().last().unwrap().freeze();
    drop(before);
    let after = panel.start(&disk, "run 2");
    after.hears("On").await;
    assert_eq!(after.disk().session, 2);
    assert_eq!(panel.doubts().await, ["alpha"]);
    let live = panel.keeper.session(&disk.id.to_string()).unwrap();
    assert_eq!((live.run(), live.number()), ("run 2", 2));
    panel.finish().await;
}

#[tokio::test]
async fn a_right_that_was_taken_away_in_the_database_ends_the_session_at_the_next_beat() {
    let panel = Panel::open().await;
    for (name, taken) in [
        (
            "alpha",
            "UPDATE cluster_certificate SET ended_as = 'revoked'",
        ),
        ("beta", "UPDATE cluster_node SET state = 'revoked'"),
        ("gamma", "UPDATE cluster_authority SET state = 'retired'"),
    ] {
        let disk = Disk::new(&panel.harness, name).await;
        let node = panel.start(&disk, "run 1");
        node.hears("On").await;
        execute(&panel.harness, taken).await;
        node.hears("closed the session: revoked").await;
        if name != "gamma" {
            assert_eq!(panel.refuses(&disk).await, Refusal::Revoked);
        }
    }
    assert_eq!(panel.doubts().await, ["alpha", "beta", "gamma"]);
    panel.finish().await;
}

#[tokio::test]
async fn a_database_that_fails_leaves_the_session_alive_and_records_it_again_later() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let node = panel.start(&disk, "run 1");
    node.hears("On").await;
    let another = Disk::new(&panel.harness, "beta").await;
    let name = disk.id.to_string();
    let session = panel.keeper.session(&name).unwrap();
    execute(&panel.harness, "ALTER TABLE cluster_link RENAME TO away").await;
    let unrecorded = panel.keeper.beat(&name, &session, &beat()).await;
    assert_eq!(unrecorded, Beaten::NotRecorded);
    assert!(matches!(panel.greets(&another).await, Greeting::Ask));
    assert!(session.ask(PATIENCE).await);
    execute(&panel.harness, "ALTER TABLE away RENAME TO cluster_link").await;
    let recorded = panel.keeper.beat(&name, &session, &beat()).await;
    assert_eq!(recorded, Beaten::Recorded);
    assert!(!node.heard("Off"));
    panel.finish().await;
}

#[tokio::test]
async fn what_comes_late_from_a_session_whose_number_was_overtaken_changes_nothing() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let (_node, session) = panel.stands_still(&disk).await;
    let name = disk.id.to_string();
    let link = "SELECT concat_ws(' ', session_issued, session_proven, agent, lost_at IS NOT NULL, \
        reason) FROM cluster_link";
    for (issued, proven) in [(2, 1), (2, 2)] {
        panel.counts(&disk, issued, proven).await;
        let late = panel.keeper.beat(&name, &session, &beat()).await;
        assert_eq!(late, Beaten::Close("replaced".to_owned()));
        let facts = json!({ "version": "0.9.7", "ops": [] });
        panel.keeper.facts(&name, &session, facts).await;
        let stands = format!("{issued} {proven} 0.9.1 f");
        assert_eq!(rows(&panel.harness, link).await, [stands]);
    }
    panel.keeper.closed(&name, &session, "lost");
    assert!(panel.keeper.note_losses().await);
    assert_eq!(rows(&panel.harness, link).await, ["2 2 0.9.1 f"]);
    panel.counts(&disk, 1, 1).await;
    panel.keeper.closed(&name, &session, "lost");
    assert!(panel.keeper.note_losses().await);
    assert_eq!(rows(&panel.harness, link).await, ["1 1 0.9.1 t lost"]);
    panel.finish().await;
}

#[tokio::test]
async fn a_signal_that_reaches_the_database_after_the_end_of_its_session_does_not_undo_it() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let (_node, session) = panel.stands_still(&disk).await;
    let ended = "UPDATE cluster_link SET lost_at = now(), reason = 'stopped', agent_up = false";
    execute(&panel.harness, ended).await;
    let late = panel
        .keeper
        .beat(&disk.id.to_string(), &session, &beat())
        .await;
    assert_eq!(late, Beaten::Close("replaced".to_owned()));
    let link = "SELECT concat_ws(' ', agent_up, lost_at IS NOT NULL, reason) FROM cluster_link";
    assert_eq!(rows(&panel.harness, link).await, ["f t stopped"]);
    panel.finish().await;
}

#[tokio::test]
async fn facts_the_database_did_not_take_are_kept_and_only_a_difference_wakes_the_readers() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let (_node, session) = panel.stands_still(&disk).await;
    let name = disk.id.to_string();
    let mut changes = panel.registry.changes();
    let facts = |version: &str, uptime: i64| {
        let agent = json!({ "version": version, "uptimeMs": uptime, "ops": ["host.node.facts"] });
        panel.keeper.facts(&name, &session, agent)
    };
    let told = "SELECT concat_ws(' ', agent, facts_json->>'uptimeMs') FROM cluster_link";
    execute(&panel.harness, "ALTER TABLE cluster_link RENAME TO away").await;
    changes.borrow_and_update();
    facts("0.9.2", 5).await;
    assert!(!changes.has_changed().unwrap());
    execute(&panel.harness, "ALTER TABLE away RENAME TO cluster_link").await;
    assert_eq!(rows(&panel.harness, told).await, ["0.9.1"]);
    let recorded = panel.keeper.beat(&name, &session, &beat()).await;
    assert_eq!(recorded, Beaten::Recorded);
    assert_eq!(rows(&panel.harness, told).await, ["0.9.2 5"]);
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    facts("0.9.2", 6).await;
    assert_eq!(rows(&panel.harness, told).await, ["0.9.2 6"]);
    assert!(!changes.has_changed().unwrap());
    panel.finish().await;
}

#[tokio::test]
async fn an_answer_of_the_original_is_good_for_the_next_copy_that_calls_right_after() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let original = panel.start(&disk, "run 1");
    original.hears("On").await;
    let copy = original.disk();
    let greets = |run: &str| {
        let (keeper, shown, hello) = (panel.keeper.clone(), copy.shown(), copy.hello(run));
        async move { keeper.greet(shown, &hello).await }
    };
    for run in ["run 2", "run 3"] {
        let refused = greets(run).await;
        assert!(
            matches!(refused, Greeting::Refused(Refusal::Copied)),
            "{refused:?}"
        );
        panel.net.cables().last().unwrap().freeze();
    }
    assert!(!original.heard("Off"));
    panel.finish().await;
}

#[tokio::test]
async fn a_certificate_the_database_does_not_know_asks_the_administrator_and_lets_nobody_in() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let alpha = invited(harness, "alpha").await;
    Disk::of(harness, alpha).await;
    let [alpha, stranger] = [
        Disk::unlisted(harness, alpha).await,
        Disk::unlisted(harness, Id::generate()).await,
    ];
    let states = "SELECT concat_ws(' ', node.name, node.state, request.keep, request.expires_at \
        > request.created_at, request.fingerprint) FROM cluster_node node \
        LEFT JOIN cluster_admission request ON request.node_id = node.id \
        AND request.decided_at IS NULL ORDER BY node.name DESC";
    let asked =
        |name: &str, disk: &Disk| format!("{name} pending t t {}", disk.key().fingerprint());
    let mut changes = panel.registry.changes();
    for is_first in [true, false] {
        changes.borrow_and_update();
        assert_eq!(panel.refuses(&alpha).await, Refusal::Waiting);
        assert_eq!(changes.has_changed().unwrap(), is_first);
        assert_eq!(panel.refuses(&stranger).await, Refusal::Waiting);
    }
    let named = stranger.id.to_string().to_lowercase();
    assert_eq!(
        rows(harness, states).await,
        [asked("alpha", &alpha), asked(&named, &stranger)]
    );
    assert_eq!(
        usable(harness, &alpha.id).await,
        Err(ERROR_PENDING.to_owned())
    );
    let card = answered(harness, GET, json!({ "id": alpha.id })).await;
    assert_eq!(
        (&card["waits"], &card["request"]["keep"]),
        (&json!(true), &json!(true))
    );

    answered(harness, REJECT, json!({ "id": alpha.id })).await;
    assert_eq!(usable(harness, &alpha.id).await, Ok(()));
    assert_eq!(panel.refuses(&alpha).await, Refusal::Unknown);
    assert_eq!(usable(harness, &alpha.id).await, Ok(()));
    let fingerprint = stranger.key().fingerprint().to_string();
    let seen = json!({ "id": stranger.id, "fingerprint": fingerprint });
    answered(harness, APPROVE, seen).await;
    assert_eq!(panel.welcomes(&stranger).await.1, 1);
    assert_eq!(panel.doubts().await, [named, "alpha".to_owned()]);
    panel.finish().await;
}

#[tokio::test]
async fn a_revoked_a_removed_and_a_foreign_node_and_one_a_newer_panel_knows_ask_nobody() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let mut nodes = Vec::new();
    for name in ["alpha", "beta", "gamma", "delta"] {
        nodes.push(Disk::new(harness, name).await.id);
    }
    for (id, gone) in [
        (nodes[0], "state = 'revoked'"),
        (nodes[1], "removed_at = now()"),
    ] {
        let sql = format!("UPDATE cluster_node SET {gone} WHERE id = '{id}'");
        execute(harness, &sql).await;
    }
    for id in &nodes[..2] {
        let gone = Disk::unlisted(harness, *id).await;
        assert_eq!(panel.refuses(&gone).await, Refusal::Revoked);
    }
    let foreign = Disk {
        root: Authority::create(
            &harness.instance().to_string(),
            harness.clock().now().into(),
        )
        .unwrap()
        .certificate_pem()
        .to_owned(),
        ..Disk::unlisted(harness, nodes[2]).await
    };
    assert_eq!(panel.refuses(&foreign).await, Refusal::Unknown);
    let newer = panel.term().await + 5;
    let renewed = Disk::unlisted(harness, nodes[3]).await;
    let shown = renewed.showing(7, panel.proof(&renewed, newer, 7).await);
    assert_eq!(panel.refuses(&shown).await, Refusal::Panel);
    assert_eq!(panel.refuses(&renewed).await, Refusal::Panel);
    let asked = "SELECT count(*)::text FROM cluster_admission WHERE decided_at IS NULL";
    assert_eq!(rows(harness, asked).await, ["0"]);
    panel.finish().await;
}

#[tokio::test]
async fn a_session_with_the_certificate_the_database_knows_takes_the_request_back() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let known = Disk::new(harness, "alpha").await;
    let next = Disk::unlisted(harness, known.id).await;
    let requests = "SELECT count(*)::text FROM cluster_admission WHERE decided_at IS NULL";
    assert_eq!(panel.refuses(&next).await, Refusal::Waiting);
    assert_eq!(rows(harness, requests).await, ["1"]);
    let node = panel.start(&known, "run 2");
    node.hears("On").await;
    assert_eq!(rows(harness, requests).await, ["0"]);
    assert_eq!(usable(harness, &known.id).await, Ok(()));
    assert_eq!(panel.doubts().await, ["alpha"]);
    assert_eq!(panel.refuses(&next).await, Refusal::Copied);
    assert!(!node.heard("Off"));
    panel.finish().await;
}

#[tokio::test]
async fn an_unused_certificate_keeps_the_way_in_open_for_a_day_and_not_for_its_year() {
    let panel = Panel::open().await;
    Disk::new(&panel.harness, "alpha").await;
    for (hours, is_open) in [(0, true), (23, true), (2, false)] {
        panel.harness.clock().advance(TimeDelta::hours(hours));
        assert!(panel.keeper.look().await.unwrap().is_some());
        assert_eq!(panel.keeper.enrolling(), is_open, "{hours}");
    }
    panel.finish().await;
}

#[tokio::test]
async fn a_server_that_applies_again_from_its_port_is_asked_for_its_clock_and_its_node_again() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let from = SocketAddr::new(NODE_AT, 40_000);
    let invited = answered(harness, INVITE, json!({ "name": "alpha" })).await;
    let asked = applying(harness, &invited, NodeKey::generate().unwrap().public_key());
    let kept = |instance: Id| Kept {
        node: invited["id"].as_str().unwrap().to_owned(),
        instance: instance.to_string(),
    };
    let late = asked.time - 90_000;
    for (asked, refusal) in [
        (asked.clone(), None),
        (asked.clone(), None),
        (
            Apply {
                time: late,
                ..asked.clone()
            },
            Some(EnrolRefusal::Clock),
        ),
        (asked.clone(), None),
        (
            Apply {
                keep: Some(kept(Id::generate())),
                ..asked.clone()
            },
            Some(EnrolRefusal::Instance),
        ),
        (
            Apply {
                keep: Some(kept(harness.instance())),
                ..asked
            },
            None,
        ),
    ] {
        let told = match panel.keeper.apply(asked, from).await {
            Applied::Waiting => None,
            Applied::Refused(reason) => Some(reason),
            Applied::Approved(approved) => panic!("{approved:?}"),
        };
        assert_eq!(told, refusal);
    }
    panel.finish().await;
}

#[tokio::test]
async fn greetings_do_not_wait_for_each_other_at_the_authority() {
    let panel = Panel::open().await;
    let disk = Disk::new(&panel.harness, "alpha").await;
    let other = begin(&panel.harness).await;
    let read = "SELECT 1 FROM cluster_authority WHERE state = 'current' FOR SHARE";
    other
        .execute(Statement::from_string(DbBackend::Postgres, read))
        .await
        .unwrap();
    let greeting = timeout(PATIENCE, panel.greets(&disk)).await;
    let greeting = greeting.expect("nobody waits");
    assert!(matches!(greeting, Greeting::Welcome { .. }), "{greeting:?}");
    commit(other).await;
    panel.finish().await;
}

#[tokio::test]
async fn a_number_the_database_has_forgotten_doubts_every_node_and_raises_the_term() {
    let panel = Panel::open().await;
    let alpha = Disk::new(&panel.harness, "alpha").await;
    let beta = Disk::new(&panel.harness, "beta").await;
    panel.counts(&alpha, 500, 500).await;
    let term = panel.term().await;
    let shown = alpha.showing(501, panel.proof(&alpha, term, 501).await);
    let (raised, number) = panel.welcomes(&shown).await;
    assert!(raised > term);
    assert_eq!(number, 502);
    assert_eq!(panel.doubts().await, ["alpha restored", "beta restored"]);
    assert_eq!(
        rows(&panel.harness, STATE).await,
        [format!("{raised} t none")]
    );
    assert_eq!(panel.welcomes(&beta).await, (raised, 1));
    panel.finish().await;
}

#[tokio::test]
async fn a_number_nobody_gave_doubts_only_the_node_that_shows_it() {
    let panel = Panel::open().await;
    let alpha = Disk::new(&panel.harness, "alpha").await;
    let beta = Disk::new(&panel.harness, "beta").await;
    panel.counts(&alpha, 500, 500).await;
    let before = rows(&panel.harness, STATE).await;
    let term = panel.term().await;
    for (case, number, proof) in [
        ("no proof", 900, None),
        ("no proof of a real number", 500, None),
        ("another node", 900, panel.proof(&beta, term, 900).await),
        ("another number", 900, panel.proof(&alpha, term, 500).await),
        ("no form", 900, Some(Hidden::new("900"))),
        ("a former one", 499, panel.proof(&alpha, term, 499).await),
        ("no number", 0, None),
    ] {
        let refused = panel.refuses(&alpha.showing(number, proof)).await;
        assert_eq!(refused, Refusal::Copied, "{case}");
        assert_eq!(panel.doubts().await, ["alpha copied", "beta"], "{case}");
        execute(&panel.harness, "UPDATE cluster_node SET doubt = NULL").await;
    }
    assert_eq!(rows(&panel.harness, STATE).await, before);
    assert_eq!(rows(&panel.harness, NUMBERS).await, ["500 500"]);
    assert_eq!(usable(&panel.harness, &beta.id).await, Ok(()));
    panel.finish().await;
}

#[tokio::test]
async fn a_proof_from_before_a_new_enrolment_doubts_only_its_node() {
    let panel = Panel::open().await;
    let alpha = Disk::new(&panel.harness, "alpha").await;
    Disk::new(&panel.harness, "beta").await;
    panel.counts(&alpha, 500, 500).await;
    let before = rows(&panel.harness, STATE).await;
    let term = panel.term().await;
    let former = panel.proof(&alpha, term, 500).await;
    let again = Disk::of(&panel.harness, alpha.id).await;
    assert_eq!(rows(&panel.harness, NUMBERS).await, ["500 0"]);
    assert_eq!(panel.welcomes(&again).await, (term, 501));
    panel.counts(&again, 501, 501).await;
    let refused = panel.refuses(&again.showing(500, former)).await;
    assert_eq!(refused, Refusal::Copied);
    assert_eq!(panel.refuses(&alpha).await, Refusal::Revoked);
    assert_eq!(panel.doubts().await, ["alpha copied", "beta"]);
    assert_eq!(rows(&panel.harness, STATE).await, before);
    panel.finish().await;
}

#[tokio::test]
async fn a_node_that_returns_long_after_a_restore_is_doubted_alone_and_its_numbers_go_on() {
    let panel = Panel::open().await;
    let alpha = Disk::new(&panel.harness, "alpha").await;
    let beta = Disk::new(&panel.harness, "beta").await;
    panel.counts(&alpha, 400, 400).await;
    let former = panel.term().await;
    let (db, now) = (pool(&panel.harness), panel.harness.clock().now());
    let term = rolled_back(&db, None, now).await.unwrap().term;
    let tx = begin(&panel.harness).await;
    for disk in [&alpha, &beta] {
        confirm(&tx, &disk.id).await.unwrap();
    }
    commit(tx).await;
    let before = rows(&panel.harness, STATE).await;
    let shown = alpha.showing(501, panel.proof(&alpha, former, 501).await);
    assert_eq!(panel.welcomes(&shown).await, (term, 502));
    assert_eq!(panel.doubts().await, ["alpha restored", "beta"]);
    assert_eq!(rows(&panel.harness, STATE).await, before);
    assert_eq!(rows(&panel.harness, NUMBERS).await, ["502 400"]);
    assert_eq!(usable(&panel.harness, &beta.id).await, Ok(()));
    panel.finish().await;
}

#[tokio::test]
async fn a_node_that_met_a_newer_panel_is_refused_and_only_an_administrator_takes_over() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let alpha = Disk::new(harness, "alpha").await;
    let beta = Disk::new(harness, "beta").await;
    panel.counts(&alpha, 10, 10).await;
    let term = panel.term().await;
    let newer = term + 86_400_000;
    let mut changes = panel.registry.changes();
    for (seen, number, stored, told) in [
        (newer, 7, newer, true),
        (newer, 90, newer, false),
        (newer - 5, 7, newer, false),
        (term, 90, newer, false),
        (newer + 5, 7, newer + 5, true),
    ] {
        changes.borrow_and_update();
        let shown = alpha.showing(number, panel.proof(&alpha, seen, number).await);
        assert_eq!(panel.refuses(&shown).await, Refusal::Panel);
        assert_eq!(rows(harness, STATE).await, [format!("{term} f {stored}")]);
        assert_eq!(changes.has_changed().unwrap(), told, "{seen} {number}");
    }
    assert_eq!(panel.doubts().await, ["alpha", "beta"]);
    assert_eq!(rows(harness, NUMBERS).await, ["10 10"]);
    assert_eq!(
        usable(harness, &beta.id).await,
        Err(ERROR_REPLACED.to_owned())
    );
    let taken = answered(harness, TAKE_OVER, json!({ "name": PANEL })).await;
    assert!(taken["term"].as_i64().unwrap() > newer + 5);
    let shown = alpha.showing(10, panel.proof(&alpha, term, 10).await);
    assert_eq!(panel.welcomes(&shown).await.1, 11);
    panel.finish().await;
}

#[tokio::test]
async fn a_greeting_waits_for_a_revocation_and_a_newer_panel_waits_for_work_just_placed() {
    let panel = Panel::open().await;
    let harness = &panel.harness;
    let alpha = Disk::new(harness, "alpha").await;
    let beta = Disk::new(harness, "beta").await;
    let gamma = Disk::new(harness, "gamma").await;
    let newer = panel.term().await + 86_400_000;
    let greets = |disk: &Disk| {
        let (keeper, shown, hello) = (panel.keeper.clone(), disk.shown(), disk.hello("run 1"));
        tokio::spawn(async move { keeper.greet(shown, &hello).await })
    };

    let revoking = begin(harness).await;
    let now = harness.clock().now();
    revoke(&revoking, &alpha.id, &Id::ROOT_ACCOUNT, now)
        .await
        .unwrap();
    let greeting = greets(&alpha);
    until_somebody_waits_for(harness, backend(&revoking).await).await;
    commit(revoking).await;
    assert!(matches!(
        greeting.await.unwrap(),
        Greeting::Refused(Refusal::Revoked)
    ));
    assert!(rows(harness, NUMBERS).await.is_empty());

    let placing = begin(harness).await;
    let nodes = service::<dyn ClusterNodes>(harness);
    nodes.usable(&placing, &gamma.id).await.unwrap();
    let greeting = greets(&beta.showing(1, panel.proof(&beta, newer, 1).await));
    until_somebody_waits_for(harness, backend(&placing).await).await;
    commit(placing).await;
    assert!(matches!(
        greeting.await.unwrap(),
        Greeting::Refused(Refusal::Panel)
    ));
    assert_eq!(
        usable(harness, &gamma.id).await,
        Err(ERROR_REPLACED.to_owned())
    );
    panel.finish().await;
}

fn applying(harness: &Harness, invited: &Value, key: &PublicKey) -> Apply {
    Apply {
        key: Hidden::new(invited["key"].as_str().unwrap()),
        public_key: key.clone(),
        name: "alpha".to_owned(),
        os: "Debian 13".to_owned(),
        version: "0.9.0".to_owned(),
        arch: "x86_64".to_owned(),
        boot: "boot 1".to_owned(),
        time: harness.clock().now().timestamp_millis(),
        keep: None,
    }
}

pub(crate) async fn free_port() -> SocketAddr {
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    taken.local_addr().unwrap()
}

pub(crate) async fn until(harness: &Harness, address: SocketAddr, is_open: bool) {
    let deadline = Instant::now() + PATIENCE;
    while TcpStream::connect(address).await.is_ok() != is_open {
        assert!(Instant::now() < deadline, "the port is not open: {is_open}");
        sleep(Duration::from_millis(20)).await;
    }
    assert!(polled(harness, PROBLEM_LISTEN).await.is_empty());
}

async fn until_raised(harness: &Harness, is_raised: bool) {
    let deadline = Instant::now() + PATIENCE;
    while polled(harness, PROBLEM_LISTEN).await.is_empty() == is_raised {
        assert!(Instant::now() < deadline, "the problem is not: {is_raised}");
        sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) async fn listening(address: SocketAddr, builder: keel_testkit::Builder) -> Harness {
    let section = json!({ "address": format!("{PANEL}:1501"), "listen": address });
    composed(builder).section("cluster", section).boot().await
}

#[tokio::test]
async fn the_port_is_open_for_every_node_that_was_not_removed_and_a_taken_one_stops_nothing() {
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = taken.local_addr().unwrap();
    let harness = listening(address, Harness::new()).await;
    let tx = begin(&harness).await;
    let own = nodes(&harness).local(&tx, "panel").await.unwrap();
    commit(tx).await;
    let looks = |name: &str| answered(&harness, RENAME, json!({ "id": own, "name": name }));
    let removed = "UPDATE cluster_node SET removed_at = now() WHERE kind = 'remote'";
    looks("one").await;
    sleep(Duration::from_millis(100)).await;
    assert!(polled(&harness, PROBLEM_LISTEN).await.is_empty());
    answered(&harness, INVITE, json!({ "name": "alpha" })).await;
    until_raised(&harness, true).await;
    harness.clock().advance(TTL + TimeDelta::seconds(1));
    execute(&harness, removed).await;
    looks("two").await;
    until_raised(&harness, false).await;

    answered(&harness, INVITE, json!({ "name": "beta" })).await;
    until_raised(&harness, true).await;
    drop(taken);
    looks("three").await;
    until(&harness, address, true).await;

    harness.clock().advance(TTL + TimeDelta::seconds(1));
    looks("four").await;
    sleep(Duration::from_millis(100)).await;
    until(&harness, address, true).await;
    execute(&harness, removed).await;
    looks("five").await;
    until(&harness, address, false).await;

    let gamma = Disk::new(&harness, "gamma").await;
    let gone = json!({ "id": gamma.id, "name": "gamma" });
    answered(&harness, REVOKE, gone).await;
    execute(&harness, removed).await;
    looks("six").await;
    until(&harness, address, true).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_node_whose_certificate_an_older_database_lacks_reaches_the_administrator() {
    let address = free_port().await;
    let harness = listening(address, Harness::new()).await;
    let disk = Disk::new(&harness, "alpha").await;
    execute(&harness, "DELETE FROM cluster_certificate").await;
    execute(
        &harness,
        "INSERT INTO cluster_admission \
            (id, node_id, products, keep, created_at, expires_at, decided_at, decided_by) \
            SELECT request.id, node.id, request.products::text[], false, now(), \
                now() + request.lasts, now(), 'admin' \
            FROM cluster_node node, (VALUES ('1', '{vm}', interval '1 hour'), \
                ('2', '{dns}', interval '0')) request (id, products, lasts) \
            WHERE node.kind = 'remote'",
    )
    .await;
    let requests = "SELECT concat_ws(' ', keep, fingerprint) FROM cluster_admission \
        WHERE decided_at IS NULL";
    assert!(rows(&harness, requests).await.is_empty());
    let named = json!({ "id": disk.id, "name": "beta" });
    answered(&harness, RENAME, named).await;
    until(&harness, address, true).await;
    let address = Address::new(address.to_string());
    let node = Machine::start(&disk, "run 1", address, &Net::default(), Writes::Always);
    node.hears("refused Waiting").await;
    let asked = format!("t {}", disk.key().fingerprint());
    assert_eq!(rows(&harness, requests).await, [asked]);
    let products = "SELECT products::text FROM cluster_admission WHERE decided_at IS NULL";
    assert_eq!(rows(&harness, products).await, ["{vm}"]);
    assert!(!node.heard("On"));
    harness.finish().await;
}

#[tokio::test]
async fn a_server_enrols_through_the_port_becomes_a_node_and_hears_the_panel_stop() {
    let address = free_port().await;
    let harness = listening(address, Harness::new()).await;
    let invited = answered(&harness, INVITE, json!({ "name": "alpha" })).await;
    until(&harness, address, true).await;
    let key = NodeKey::generate().unwrap();
    let asked = applying(&harness, &invited, key.public_key());
    let root = authority(&harness).await.authority.fingerprint();
    let mut replies = pin!(node::apply(Address::new(address.to_string()), root, asked));
    let waiting = replies.next().await.unwrap().unwrap();
    assert!(matches!(waiting, EnrolReply::Waiting { .. }), "{waiting:?}");
    let seen = json!({ "id": invited["id"], "fingerprint": key.fingerprint().to_string() });
    answered(&harness, APPROVE, seen).await;
    let disk = match replies.next().await.unwrap().unwrap() {
        EnrolReply::Approved(approved) => Disk::enrolled(approved, &key),
        other => panic!("{other:?}"),
    };
    let address = Address::new(address.to_string());
    let node = Machine::start(
        &disk.beating_once(),
        "run 1",
        address,
        &Net::default(),
        Writes::Always,
    );
    node.hears("On").await;
    let link = "SELECT concat_ws(' ', run, agent, agent_up, addr, session_issued, session_proven, \
        connected_at IS NOT NULL, lost_at IS NOT NULL, reason, \
        (SELECT count(used_at) FROM cluster_certificate)) FROM cluster_link";
    assert_eq!(
        rows(&harness, link).await,
        ["run 1 0.9.1 t 127.0.0.1 1 1 t f 1"]
    );
    let (own, instance) = (harness.key().clone(), harness.instance());
    let database = harness.stop().await;
    node.hears("closed the session: stopped").await;
    assert_eq!(
        database.rows(link).await,
        ["run 1 0.9.1 f 127.0.0.1 1 1 t t stopped 1"]
    );
    drop(node);
    let crashed = "UPDATE cluster_link SET lost_at = NULL, reason = NULL RETURNING 'crashed'";
    assert_eq!(database.rows(crashed).await, ["crashed"]);
    let again = Harness::new()
        .database(database)
        .key(own)
        .instance(instance);
    let harness = listening(free_port().await, again).await;
    assert_eq!(
        rows(&harness, link).await,
        ["run 1 0.9.1 f 127.0.0.1 1 1 t t stopped 1"]
    );
    harness.finish().await;
}
