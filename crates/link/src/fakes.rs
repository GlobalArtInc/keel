use std::fmt::Display;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use http::StatusCode;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
    ReadBuf, duplex,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use crate::channel::Channel;
use crate::http2::{self, Alive, Offer, Tasks};
use crate::message::{
    AgentState, Apply, Beat, EnrolRefusal, Hello, Hidden, NodeMessage, PanelMessage, Refusal,
    Welcome,
};
use crate::node::{
    Address, Agent, AgentWire, Answer, Change, Config, Credentials, Linked, NodeSide, Timing, Wire,
    run,
};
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

pub(crate) async fn patiently<T>(work: impl Future<Output = T>) -> T {
    timeout(PATIENCE, work).await.expect("it never ends")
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
    pub(crate) opened: Hook<Session, ()>,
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
            opened: Mutex::new(Box::new(|_| ())),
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
        self.opened.lock().unwrap()(session.clone());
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
        let mut answer = match self.keep.try_lock() {
            Err(TryLockError::WouldBlock) => {
                self.log.note("keep before the last one has ended");
                self.keep.lock().unwrap()
            }
            free => free.unwrap(),
        };
        self.log.note(match &change {
            Change::Session { number, proof } => format!("keep {number}, {}", proof.expose()),
            change => format!("keep {change:?}"),
        });
        answer(change)
    }

    fn linked(&self, state: &Linked) {
        self.log.note(format!("linked {state:?}"));
    }
}

type Handed = Arc<Mutex<Option<Box<dyn Wire>>>>;

pub(crate) struct Called {
    pub(crate) wire: BufReader<DuplexStream>,
    handed: Handed,
}

impl Called {
    pub(crate) async fn request(&mut self) -> String {
        let mut line = String::new();
        patiently(self.wire.read_line(&mut line)).await.unwrap();
        line
    }

    pub(crate) async fn answer(&mut self, line: &str) {
        let line = format!("{line}\n");
        patiently(self.wire.write_all(line.as_bytes()))
            .await
            .unwrap();
    }

    pub(crate) async fn hand_over(&mut self) -> DuplexStream {
        let (kernel, product) = duplex(4096);
        self.hand(kernel).await;
        product
    }

    pub(crate) async fn hand(&mut self, descriptor: impl Wire + 'static) {
        self.request().await;
        *lock(&self.handed) = Some(Box::new(descriptor));
        self.answer(r#"{"ok":true}"#).await;
    }

    pub(crate) async fn closed(&mut self) {
        let _ = patiently(self.wire.read_to_end(&mut Vec::new())).await;
    }
}

struct Calling {
    wire: Box<dyn Wire>,
    handed: Handed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mood {
    Answers,
    Refuses,
    Hangs,
    IsDeaf,
}

pub(crate) struct Device {
    pub(crate) drips: usize,
    pub(crate) is_deaf: bool,
}

impl AsyncRead for Device {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.drips == 0 {
            return Poll::Pending;
        }
        self.drips -= 1;
        buffer.put_slice(&[7]);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Device {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(if self.is_deaf {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(bytes.len())
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

pub(crate) struct Shop {
    pub(crate) mood: Mutex<Mood>,
    calls: mpsc::UnboundedSender<Called>,
}

#[async_trait]
impl Agent for Shop {
    async fn connect(&self) -> io::Result<Box<dyn AgentWire>> {
        let mood = *lock(&self.mood);
        match mood {
            Mood::Answers => {}
            Mood::IsDeaf => {
                return Ok(Box::new(Calling {
                    wire: Box::new(Device {
                        drips: 0,
                        is_deaf: true,
                    }),
                    handed: Handed::default(),
                }));
            }
            Mood::Refuses => return Err(io::ErrorKind::ConnectionRefused.into()),
            Mood::Hangs => std::future::pending().await,
        }
        let (wire, far) = duplex(4096);
        let handed = Handed::default();
        let called = Called {
            wire: BufReader::new(far),
            handed: handed.clone(),
        };
        self.calls.send(called).map_err(io::Error::other)?;
        Ok(Box::new(Calling {
            wire: Box::new(wire),
            handed,
        }))
    }
}

impl AsyncRead for Calling {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Calling {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.wire).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_shutdown(cx)
    }
}

#[async_trait]
impl AgentWire for Calling {
    async fn answer(self: Box<Self>) -> io::Result<Answer> {
        let mut line = Vec::new();
        BufReader::new(self.wire)
            .read_until(b'\n', &mut line)
            .await?;
        let stream = lock(&self.handed).take();
        Ok(Answer { line, stream })
    }
}

pub(crate) struct Office {
    pub(crate) net: Net,
    pub(crate) authority: Authority,
    pub(crate) desk: Arc<Desk>,
    pub(crate) site: Arc<Site>,
    pub(crate) shop: Arc<Shop>,
    called: tokio::sync::Mutex<mpsc::UnboundedReceiver<Called>>,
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
        Self::open_with(Limits::default())
    }

    pub(crate) fn open_with(limits: Limits) -> Self {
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
            limits,
        ));
        let (calls, called) = mpsc::unbounded_channel();
        let shop = Arc::new(Shop {
            mood: Mutex::new(Mood::Answers),
            calls,
        });
        Self {
            net,
            authority,
            desk,
            site,
            shop,
            called: tokio::sync::Mutex::new(called),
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
            agent: self.shop.clone(),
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

    pub(crate) fn node(&self) -> Running {
        self.node_with(self.config())
    }

    pub(crate) fn node_with(&self, config: Config) -> Running {
        let tls = Credentials {
            current: self.tls(NODE),
            next: None,
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let side = self.site.clone();
        let task = tokio::spawn(run(config, tls, side, async {
            let _ = stopped.await;
        }));
        Running {
            stop: Some(stop),
            task,
        }
    }

    pub(crate) async fn linked(&self) -> Session {
        self.log.first("linked On").await;
        self.desk.session()
    }

    pub(crate) async fn called(&self) -> Called {
        let mut called = self.called.lock().await;
        patiently(called.recv()).await.unwrap()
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
        let (offered, mut offers) = mpsc::unbounded_channel();
        tasks.spawn(async move {
            let _ = http2::serve(stream, |offer| drop(offered.send(offer))).await;
        });
        let session = patiently(offers.recv()).await.unwrap();
        Puppet {
            talk: Talk::new(session.accept().unwrap()),
            offers,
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

pub(crate) struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Running {
    pub(crate) async fn stop(mut self) {
        drop(self.stop.take());
        (&mut self.task).await.unwrap();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) struct Puppet {
    pub(crate) talk: Talk<Channel>,
    pub(crate) offers: mpsc::UnboundedReceiver<Offer>,
    _alive: Alive,
}

impl Puppet {
    pub(crate) async fn answer(&mut self, seq: i64) {
        while !matches!(self.talk.next().await.unwrap(), Some(PanelMessage::Ask)) {}
        self.talk.say(&beat(seq)).await.unwrap();
        let probe = patiently(self.offers.recv()).await.unwrap();
        probe.refuse(StatusCode::NOT_FOUND);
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
