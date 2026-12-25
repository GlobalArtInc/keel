use std::convert::Infallible;
use std::fmt::Display;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use http_body_util::Empty;
use hyper::body::{Bytes, Incoming};
use hyper::rt::Executor;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use crate::http2::{self, Alive, Tasks, Tunnel};
use crate::message::{
    AgentState, Apply, Beat, EnrolRefusal, Hello, Hidden, NodeMessage, PanelMessage, Refusal,
    Welcome,
};
use crate::node::{Address, Change, Config, Linked, NodeSide, Timing};
use crate::panel::{Applied, Beaten, Gate, Greeting, Limits, Session, Shown, listen};
use crate::pki::{Authority, NodeKey};
use crate::talk::Talk;
use crate::testing::{Cable, Net};
use crate::tls::{Identity, NodeTls, Now, PanelTls};

pub(crate) const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
pub(crate) const NODE: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVW";
pub(crate) const PEER: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVX";
pub(crate) const TERM: i64 = 7;
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

pub(crate) fn panel_at() -> SocketAddr {
    SocketAddr::from(([192, 0, 2, 1], 1501))
}

pub(crate) fn ip(last: u8) -> IpAddr {
    IpAddr::from([198, 51, 100, last])
}

pub(crate) fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[derive(Clone)]
pub(crate) struct Log(Arc<watch::Sender<Vec<(Instant, String)>>>);

impl Log {
    fn new() -> Self {
        Self(Arc::new(watch::Sender::new(Vec::new())))
    }

    fn note(&self, line: impl Display) {
        let line = (Instant::now(), line.to_string());
        self.0.send_modify(|lines| lines.push(line));
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let lines = self.0.borrow();
        lines.iter().map(|(_, line)| line.clone()).collect()
    }

    pub(crate) fn has(&self, start: &str) -> bool {
        self.lines().iter().any(|line| line.starts_with(start))
    }

    pub(crate) async fn first(&self, start: &str) -> (Instant, String) {
        self.nth(1, start).await
    }

    pub(crate) async fn nth(&self, number: usize, start: &str) -> (Instant, String) {
        let mut lines = self.0.subscribe();
        let find = |lines: &Vec<(Instant, String)>| {
            let mut found = lines.iter().filter(|(_, line)| line.starts_with(start));
            found.nth(number - 1).cloned()
        };
        let found = timeout(PATIENCE, lines.wait_for(|lines| find(lines).is_some())).await;
        let Ok(Ok(lines)) = found else {
            panic!("{start:?} was not seen {number} times: {:#?}", self.lines());
        };
        find(&lines).unwrap()
    }
}

type Hook<A, B> = Mutex<Box<dyn FnMut(A) -> B + Send>>;

pub(crate) struct Desk {
    pub(crate) hangs: AtomicBool,
    pub(crate) enrolling: AtomicBool,
    pub(crate) known: Mutex<Vec<IpAddr>>,
    pub(crate) greet: Hook<(Shown, Hello), Greeting>,
    pub(crate) beat: Hook<Beat, Beaten>,
    pub(crate) renew: Hook<Vec<u8>, Option<String>>,
    pub(crate) apply: Hook<Apply, Applied>,
    sessions: Mutex<Vec<Session>>,
    log: Log,
}

pub(crate) fn welcome(hello: &Hello) -> Greeting {
    welcome_at(TERM, hello)
}

pub(crate) fn welcome_at(term: i64, hello: &Hello) -> Greeting {
    let session = hello.session + 1;
    Greeting::Welcome {
        term,
        session,
        proof: Hidden::new(format!("proof of {session}")),
        keel: "0.9.0".to_owned(),
    }
}

impl Desk {
    fn new(log: Log) -> Self {
        Self {
            hangs: AtomicBool::new(false),
            enrolling: AtomicBool::new(false),
            known: Mutex::new(Vec::new()),
            greet: Mutex::new(Box::new(|(_, hello)| welcome(&hello))),
            beat: Mutex::new(Box::new(|_| Beaten::Recorded)),
            renew: Mutex::new(Box::new(|_| None)),
            apply: Mutex::new(Box::new(|_| Applied::Refused(EnrolRefusal::Key))),
            sessions: Mutex::new(Vec::new()),
            log,
        }
    }

    pub(crate) fn session(&self) -> Session {
        self.sessions.lock().unwrap().last().unwrap().clone()
    }
}

#[async_trait]
impl Gate for Desk {
    fn enrolling(&self) -> bool {
        self.enrolling.load(Ordering::Relaxed)
    }

    fn known(&self, address: IpAddr) -> bool {
        self.known.lock().unwrap().contains(&address)
    }

    async fn greet(&self, shown: Shown, hello: &Hello) -> Greeting {
        assert_eq!(shown.node, hello.node);
        let proof = hello.proof.as_ref().map_or("no proof", Hidden::expose);
        self.log.note(format!(
            "greet {} with {proof} as {}",
            hello.session,
            shown.fingerprint.short()
        ));
        self.greet.lock().unwrap()((shown, hello.clone()))
    }

    async fn beat(&self, _node: &str, session: &Session, beat: &Beat) -> Beaten {
        self.log
            .note(format!("beat {} {:?}", session.number(), beat.agent));
        if self.hangs.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        self.beat.lock().unwrap()(beat.clone())
    }

    async fn facts(&self, _node: &str, _session: &Session, facts: Value) {
        self.log.note(format!("facts {facts}"));
    }

    async fn renewed(&self, _: &str, _: &Session, id: &str, key: &[u8]) -> Option<String> {
        self.log.note(format!("renewed {id}"));
        self.renew.lock().unwrap()(key.to_vec())
    }

    async fn apply(&self, asked: Apply, _from: SocketAddr) -> Applied {
        self.log.note(format!("apply {}", asked.time));
        self.apply.lock().unwrap()(asked)
    }

    fn opened(&self, node: &str, session: Session) {
        self.log.note(format!("opened {node}"));
        self.sessions.lock().unwrap().push(session);
    }

    fn closed(&self, node: &str, session: &Session, reason: &str) {
        assert_eq!(session.node(), node);
        self.log.note(format!("closed {reason}"));
    }
}

pub(crate) struct Site {
    pub(crate) facts: Mutex<Option<Value>>,
    pub(crate) hangs: AtomicBool,
    pub(crate) keep: Hook<Change, io::Result<()>>,
    log: Log,
}

impl Site {
    async fn answers(&self) {
        if self.hangs.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    }
}

#[async_trait]
impl NodeSide for Site {
    async fn facts(&self) -> Option<Value> {
        self.answers().await;
        self.facts.lock().unwrap().clone()
    }

    async fn seen(&self, _recorded_at: i64, term: i64) -> bool {
        self.log.note(format!("seen {term}"));
        self.answers().await;
        self.facts.lock().unwrap().is_some()
    }

    async fn refused(&self, reason: Refusal) {
        self.log.note(format!("refused {reason:?}"));
    }

    fn keep(&self, change: Change) -> io::Result<()> {
        self.log.note(match &change {
            Change::Session { number, proof } => format!("keep {number}, {}", proof.expose()),
            change => format!("keep {change:?}"),
        });
        self.keep.lock().unwrap()(change)
    }

    fn linked(&self, state: &Linked) {
        self.log.note(format!("linked {state:?}"));
    }
}

pub(crate) struct Office {
    pub(crate) net: Net,
    pub(crate) authority: Authority,
    pub(crate) desk: Arc<Desk>,
    pub(crate) site: Arc<Site>,
    pub(crate) log: Log,
    pub(crate) now: Now,
    pub(crate) listening: JoinHandle<()>,
}

impl Drop for Office {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl Office {
    pub(crate) fn open() -> Self {
        let (began, wall) = (Instant::now(), SystemTime::now());
        let now: Now = Arc::new(move || wall + began.elapsed());
        let authority = Authority::create(INSTANCE, now()).unwrap();
        let log = Log::new();
        let desk = Arc::new(Desk::new(log.clone()));
        let site = Arc::new(Site {
            facts: Mutex::new(Some(json!({"run": "agent 1", "ops": ["host.node.facts"]}))),
            hangs: AtomicBool::new(false),
            keep: Mutex::new(Box::new(|_| Ok(()))),
            log: log.clone(),
        });
        let net = Net::default();
        let listening = tokio::spawn(listen(
            net.listen(panel_at()),
            PanelTls::new(&authority, now.clone()).unwrap(),
            desk.clone(),
            Limits::default(),
        ));
        Self {
            net,
            authority,
            desk,
            site,
            log,
            now,
            listening,
        }
    }

    pub(crate) fn identity(&self, node: &str) -> Identity {
        let key = NodeKey::generate().unwrap();
        let issued = self.authority.node(node, key.public_key(), (self.now)());
        Identity {
            instance: INSTANCE.to_owned(),
            node: node.to_owned(),
            root: self.authority.certificate_pem().to_owned(),
            certificate: issued.unwrap().certificate,
            key,
        }
    }

    pub(crate) fn tls(&self, node: &str) -> NodeTls {
        NodeTls::new(&self.identity(node)).unwrap()
    }

    pub(crate) fn config(&self) -> Config {
        Config {
            panel: Address::through("panel.example.com:1501", self.net.from(ip(1))),
            service: "0.9.0".to_owned(),
            boot: "boot 1".to_owned(),
            run: "run 1".to_owned(),
            term: TERM,
            session: 0,
            proof: None,
            now: self.now.clone(),
            timing: Timing::default(),
        }
    }

    pub(crate) fn last_cable(&self) -> Cable {
        self.net.cables().last().unwrap().clone()
    }

    pub(crate) async fn puppet(&self, node: &str) -> Puppet {
        self.puppet_with(&self.tls(node)).await
    }

    pub(crate) async fn puppet_with(&self, tls: &NodeTls) -> Puppet {
        let wire = self.net.connect(ip(1), panel_at()).unwrap();
        let stream = tls.connect(wire).await.unwrap();
        let (alive, tasks) = Tasks::new();
        let (opened, mut tunnels) = mpsc::unbounded_channel::<OnUpgrade>();
        let service = service_fn(move |mut request: Request<Incoming>| {
            let _ = opened.send(hyper::upgrade::on(&mut request));
            async { Ok::<_, Infallible>(Response::new(Empty::<Bytes>::new())) }
        });
        let serving = http2::server(tasks.clone()).serve_connection(TokioIo::new(stream), service);
        tasks.execute(async move {
            let _ = serving.await;
        });
        let tunnel = tunnels.recv().await.unwrap().await.unwrap();
        Puppet {
            talk: Talk::new(TokioIo::new(tunnel)),
            _alive: alive,
        }
    }

    pub(crate) async fn welcomed(&self) -> Puppet {
        let mut puppet = self.puppet(NODE).await;
        puppet.talk.say(&hello(NODE)).await.unwrap();
        let welcome: Option<PanelMessage> = puppet.talk.next().await.unwrap();
        assert!(matches!(
            welcome,
            Some(PanelMessage::Welcome(Welcome { .. }))
        ));
        puppet
    }
}

pub(crate) struct Puppet {
    pub(crate) talk: Talk<Tunnel>,
    _alive: Alive,
}

impl Puppet {
    pub(crate) async fn answer(&mut self, seq: i64) {
        while !matches!(self.talk.next().await.unwrap(), Some(PanelMessage::Ask)) {}
        self.talk.say(&beat(seq)).await.unwrap();
    }

    pub(crate) async fn last_word(&mut self) -> Option<PanelMessage> {
        let mut last = None;
        while let Ok(Some(message)) = self.talk.next::<PanelMessage>().await {
            last = Some(message);
        }
        last
    }
}

pub(crate) fn hello(node: &str) -> NodeMessage {
    NodeMessage::Hello(Hello {
        node: node.to_owned(),
        instance: INSTANCE.to_owned(),
        revision: 1,
        service: "0.9.0".to_owned(),
        term: TERM,
        session: 0,
        proof: None,
        boot: "boot 1".to_owned(),
        run: "run 1".to_owned(),
        time: 1,
        agent: None,
    })
}

pub(crate) fn beat(seq: i64) -> NodeMessage {
    NodeMessage::Beat(Beat {
        seq,
        time: 1,
        boot: "boot 1".to_owned(),
        agent: AgentState::Up,
    })
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}
