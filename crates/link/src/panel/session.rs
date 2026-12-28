use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::pace::Pace;
use super::places::{Guest, Place, guest};
use super::records::{Record, Recorded, Records};
use super::tunnels::{LinkError, Pipe, Room, Tunnel};
use super::{Beaten, Gate, Greeting, Panel, Shown, foreign};
use crate::channel::Channel;
use crate::http2::{self, Alive, Requests, SESSION, TunnelError};
use crate::message::{
    Hello, Hidden, LineError, NodeMessage, PanelMessage, REVISION, Welcome, tidy,
};
use crate::talk::{Talk, millis};
use crate::tls::NodeStream;

const PROBE: &str = "probe";
const ORDERS: usize = 16;

const LOST: &str = "lost";
const SILENT: &str = "silent";
const FREQUENT: &str = "frequent";
const MALFORMED: &str = "malformed";
const RENEWAL: &str = "renewal";
const ABANDONED: &str = "abandoned";
const OF_NODE: &str = "node: ";

#[derive(Clone)]
pub struct Session(Arc<Inner>);

struct Inner {
    node: String,
    run: String,
    number: i64,
    requests: Requests,
    room: Room,
    orders: mpsc::Sender<Order>,
    renewing: Mutex<Option<Renewing>>,
    renewal: Duration,
    opening: Duration,
    beats: watch::Sender<u64>,
    closing: watch::Sender<Option<String>>,
    over: watch::Sender<bool>,
}

enum Order {
    Ask,
    Renew(String),
}

struct Renewing {
    id: String,
    until: Instant,
}

impl Session {
    pub fn node(&self) -> &str {
        &self.0.node
    }

    pub fn run(&self) -> &str {
        &self.0.run
    }

    pub fn number(&self) -> i64 {
        self.0.number
    }

    pub async fn open(&self, tunnel: Tunnel) -> Result<Pipe, LinkError> {
        let place = self.0.room.enter(tunnel)?;
        let opening = http2::tunnel(&self.0.requests, tunnel.kind(), Some(place));
        let channel = tokio::select! {
            biased;
            reason = self.closing() => return Err(LinkError::over(&reason)),
            opened = timeout(self.0.opening, opening) => {
                opened.map_err(|_| LinkError::silent())??
            }
        };
        Ok(Pipe::new(channel))
    }

    pub async fn ask(&self, within: Duration) -> bool {
        let mut beats = self.0.beats.subscribe();
        let answered = async {
            self.0.orders.send(Order::Ask).await.ok()?;
            beats.changed().await.ok()?;
            http2::connect(&self.0.requests, PROBE).await.ok()
        };
        tokio::select! {
            biased;
            answered = timeout(within, answered) => matches!(answered, Ok(Some(_))),
            () = self.ended() => false,
        }
    }

    pub fn renew(&self, id: &str) -> bool {
        let mut renewing = self.renewing();
        let now = Instant::now();
        if renewing.as_ref().is_some_and(|other| now < other.until) {
            return false;
        }
        let ordered = self.0.orders.try_send(Order::Renew(id.to_owned())).is_ok();
        if ordered {
            *renewing = Some(Renewing {
                id: id.to_owned(),
                until: now + self.0.renewal,
            });
        }
        ordered
    }

    pub fn close(&self, reason: &str) {
        self.0.closing.send_if_modified(|closing| {
            let first = closing.is_none();
            if first {
                *closing = Some(reason.to_owned());
            }
            first
        });
    }

    pub async fn ended(&self) {
        let _ = self.0.over.subscribe().wait_for(|over| *over).await;
    }

    async fn closing(&self) -> String {
        let mut closing = self.0.closing.subscribe();
        let _ = closing.wait_for(Option::is_some).await;
        let reason = closing.borrow().clone();
        reason.unwrap_or_default()
    }

    fn is_answered_with(&self, id: &str) -> bool {
        self.renewing().take().is_some_and(|asked| asked.id == id)
    }

    fn renewing(&self) -> MutexGuard<'_, Option<Renewing>> {
        self.0
            .renewing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Session {}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("node", &self.0.node)
            .field("run", &self.0.run)
            .field("number", &self.0.number)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
enum Unwelcome {
    #[error("it did not say hello in time")]
    Late,
    #[error(transparent)]
    Http(#[from] h2::Error),
    #[error("it opened no session: {0}")]
    Tunnel(#[from] TunnelError),
    #[error(transparent)]
    Line(#[from] LineError),
    #[error("its first message is not a hello of the node and installation of its certificate")]
    Hello,
    #[error("it is being greeted on another connection with the same certificate")]
    Greeted,
    #[error("there was no decision about it")]
    Undecided,
}

pub(super) async fn serve<IO>(panel: &Panel, connected: NodeStream<IO>, address: IpAddr)
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let shown = Shown {
        node: connected.node,
        public_key: connected.public_key,
        fingerprint: connected.fingerprint,
        authority: panel.tls.authority(),
        address,
    };
    let entered = panel
        .guests
        .enter(|crowd| Some(guest(crowd, &shown, &panel.limits)));
    let Some((place, evicted)) = entered else {
        return;
    };
    let received = tokio::select! {
        received = receive(panel, connected.stream, &shown, &place) => received,
        _ = evicted => {
            tracing::info!(node = shown.node, %address, "a connection gave its place to a newer one of the same certificate");
            return;
        }
    };
    match received {
        Ok(Some(welcomed)) => open(panel, shown.node, welcomed, place).await,
        Ok(None) => {}
        Err(error) => tracing::warn!(node = shown.node, %address, %error, "a node was not let in"),
    }
}

struct Entered {
    talk: Talk<Channel>,
    requests: Requests,
    alive: Alive,
    hello: Hello,
}

async fn enter<IO>(stream: IO, shown: &Shown, instance: &str) -> Result<Entered, Unwelcome>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (alive, requests) = http2::client(stream).await?;
    let mut talk = Talk::new(http2::tunnel(&requests, SESSION, None).await?);
    let mut unknown = Pace::of_unknown();
    let mut hello = loop {
        match talk.next::<NodeMessage>().await? {
            Some(NodeMessage::Hello(hello)) => break hello,
            Some(NodeMessage::Unknown) if unknown.allows() => {}
            _ => return Err(Unwelcome::Hello),
        }
    };
    let told = [&hello.service, &hello.boot, &hello.run];
    if hello.node != shown.node
        || hello.instance != instance
        || !told.into_iter().all(|text| foreign::is_plain(text))
    {
        return Err(Unwelcome::Hello);
    }
    hello.agent = hello.agent.take().and_then(foreign::facts);
    Ok(Entered {
        talk,
        requests,
        alive,
        hello,
    })
}

struct Welcomed {
    entered: Entered,
    term: i64,
    number: i64,
    proof: Hidden,
    keel: String,
}

async fn receive<IO>(
    panel: &Panel,
    stream: IO,
    shown: &Shown,
    place: &Place<Guest>,
) -> Result<Option<Welcomed>, Unwelcome>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let entering = timeout(
        panel.limits.hello,
        enter(stream, shown, panel.tls.instance()),
    );
    let mut entered = entering.await.unwrap_or(Err(Unwelcome::Late))?;
    if !place.takes_turn(shown) {
        return Err(Unwelcome::Greeted);
    }
    let decided = timeout(panel.limits.greeting, async {
        loop {
            match panel.gate.greet(shown.clone(), &entered.hello).await {
                Greeting::Ask => sleep(panel.limits.greeting_again).await,
                decided => break decided,
            }
        }
    });
    match decided.await {
        Ok(Greeting::Welcome {
            term,
            session,
            proof,
            keel,
        }) => Ok(Some(Welcomed {
            entered,
            term,
            number: session,
            proof,
            keel,
        })),
        Ok(Greeting::Refused(reason)) => {
            place.gives_turn_up();
            tracing::info!(node = shown.node, ?reason, "a node was refused");
            let refused = PanelMessage::Refused { reason };
            part(&mut entered.talk, &refused, panel.limits.farewell).await;
            Ok(None)
        }
        Ok(Greeting::Ask) | Err(_) => Err(Unwelcome::Undecided),
    }
}

async fn open(panel: &Panel, node: String, welcomed: Welcomed, place: Place<Guest>) {
    let Welcomed {
        entered:
            Entered {
                mut talk,
                requests,
                alive: _alive,
                hello,
            },
        term,
        number,
        proof,
        keel,
    } = welcomed;
    let (orders, ordered) = mpsc::channel(ORDERS);
    let session = Session(Arc::new(Inner {
        node,
        run: hello.run,
        number,
        requests,
        room: Room::new(&panel.limits),
        orders,
        renewing: Mutex::new(None),
        renewal: panel.limits.renewal,
        opening: panel.limits.opening,
        beats: watch::Sender::new(0),
        closing: watch::Sender::new(None),
        over: watch::Sender::new(false),
    }));
    let over = Over(session.clone());
    panel.gate.opened(&session.0.node, session.clone());
    let mut opened = Opened {
        gate: &*panel.gate,
        session: session.clone(),
        reason: ABANDONED.to_owned(),
    };
    drop(place);
    let welcome = PanelMessage::Welcome(Welcome {
        term,
        revision: REVISION,
        keel,
        time: millis(panel.tls.now()),
        session: number,
        proof,
    });
    opened.reason = match talk.say(&welcome).await {
        Ok(()) => hold(panel, &session, &mut talk, ordered).await,
        Err(error) => lost(&error),
    };
    let reason = opened.reason.clone();
    session.close(&reason);
    drop(opened);
    part(
        &mut talk,
        &PanelMessage::Bye { reason },
        panel.limits.farewell,
    )
    .await;
    drop(over);
}

async fn part(talk: &mut Talk<Channel>, last: &PanelMessage, patience: Duration) {
    match timeout(patience, talk.say(last)).await {
        Ok(Ok(())) => talk.farewell(patience).await,
        Ok(Err(error)) => tracing::debug!(%error, "the last word did not reach the node"),
        Err(_) => tracing::debug!("the node does not read the last word"),
    }
}

struct Opened<'a> {
    gate: &'a dyn Gate,
    session: Session,
    reason: String,
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        let node = &self.session.0.node;
        self.gate.closed(node, &self.session, &self.reason);
    }
}

struct Over(Session);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.0.over.send_replace(true);
    }
}

async fn hold(
    panel: &Panel,
    session: &Session,
    talk: &mut Talk<Channel>,
    mut ordered: mpsc::Receiver<Order>,
) -> String {
    let mut beats = Pace::one_in(panel.limits.between_beats);
    let mut facts = Pace::one_in(panel.limits.between_beats);
    let mut unknown = Pace::of_unknown();
    let mut asked = 0_u32;
    let mut silent = Instant::now() + panel.limits.silence;
    let mut records = Records::new(panel, session);
    loop {
        let message = tokio::select! {
            biased;
            reason = session.closing() => return reason,
            () = sleep_until(silent) => return SILENT.to_owned(),
            Some(order) = ordered.recv() => {
                let order = match order {
                    Order::Ask => {
                        asked = asked.saturating_add(1);
                        PanelMessage::Ask
                    }
                    Order::Renew(id) => PanelMessage::Renew { id },
                };
                if let Err(error) = talk.say(&order).await {
                    return lost(&error);
                }
                continue;
            }
            recorded = records.next() => {
                if let Err(reason) = answer(panel, talk, recorded).await {
                    return reason;
                }
                continue;
            }
            message = talk.next::<NodeMessage>() => message,
        };
        match message {
            Ok(Some(NodeMessage::Beat(beat))) => {
                if asked > 0 {
                    asked -= 1;
                } else if !beats.allows() {
                    return FREQUENT.to_owned();
                }
                if !foreign::is_plain(&beat.boot) {
                    return MALFORMED.to_owned();
                }
                silent = Instant::now() + panel.limits.silence;
                session.0.beats.send_modify(|beats| *beats += 1);
                records.add(Record::Beat(beat));
            }
            Ok(Some(NodeMessage::Facts { agent })) => {
                if !facts.allows() {
                    return FREQUENT.to_owned();
                }
                if let Some(agent) = foreign::facts(agent) {
                    records.add(Record::Facts(agent));
                }
            }
            Ok(Some(NodeMessage::Renewed { id, public_key })) => {
                if !session.is_answered_with(&id) {
                    return RENEWAL.to_owned();
                }
                records.add(Record::Renewed { id, public_key });
            }
            Ok(Some(NodeMessage::Bye { reason })) => return format!("{OF_NODE}{}", tidy(&reason)),
            Ok(Some(NodeMessage::Unknown)) => {
                if !unknown.allows() {
                    return FREQUENT.to_owned();
                }
            }
            Ok(Some(NodeMessage::Hello(_))) => return MALFORMED.to_owned(),
            Ok(None) => return LOST.to_owned(),
            Err(error) => return lost(&error),
        }
    }
}

async fn answer(panel: &Panel, talk: &mut Talk<Channel>, recorded: Recorded) -> Result<(), String> {
    let answer = match recorded {
        Recorded::Beat { seq, beaten } => PanelMessage::Ack {
            seq,
            time: millis(panel.tls.now()),
            recorded: match beaten {
                Some(Beaten::Recorded) => true,
                Some(Beaten::NotRecorded) | None => false,
                Some(Beaten::Close(reason)) => return Err(reason),
            },
        },
        Recorded::Renewed { id, certificate } => PanelMessage::Issued { id, certificate },
        Recorded::Nothing => return Ok(()),
    };
    talk.say(&answer).await.map_err(|error| lost(&error))
}

fn lost(error: &LineError) -> String {
    tracing::debug!(%error, "the session of a node broke");
    match error {
        LineError::Io(_) | LineError::Cut => LOST,
        LineError::TooLong | LineError::Malformed { .. } | LineError::Unwritable(_) => MALFORMED,
    }
    .to_owned()
}
