use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use http_body_util::Empty;
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

use super::{Change, Ended, Linked, Next, Node, Wire};
use crate::http2::{self, SESSION, Tasks, Tunnel};
use crate::message::{
    AgentState, Beat, Hello, Hidden, LineError, NodeMessage, PanelMessage, REVISION, Refusal,
    TEXT_LIMIT, Welcome, tidy,
};
use crate::pki::NodeKey;
use crate::talk::{Talk, millis, settled};
use crate::tls::ClientStream;

const LAST_WORDS: Duration = Duration::from_secs(1);
const TERM_AHEAD: i64 = 5 * 60 * 1000;
const RUN: &str = "run";

type Opening = Mutex<Option<oneshot::Sender<OnUpgrade>>>;

struct Left {
    ended: Ended,
    word: Option<&'static str>,
}

impl Left {
    fn saying(word: &'static str, reason: impl Into<String>) -> Self {
        Self {
            ended: Ended::Over(reason.into()),
            word: Some(word),
        }
    }

    fn silently(reason: impl Into<String>) -> Self {
        Self {
            ended: Ended::Over(reason.into()),
            word: None,
        }
    }
}

impl From<LineError> for Left {
    fn from(error: LineError) -> Self {
        Self::silently(format!("the connection to the panel broke: {error}"))
    }
}

impl Node {
    pub(super) async fn converse(
        &mut self,
        stream: ClientStream<Box<dyn Wire>>,
        stop: Pin<&mut (impl Future<Output = ()> + Send)>,
    ) -> Ended {
        let (_alive, tasks) = Tasks::new();
        let (open, opened) = oneshot::channel();
        let opening = Mutex::new(Some(open));
        let service = service_fn(move |request| {
            let answer = answer(request, &opening);
            async move { Ok::<_, Infallible>(answer) }
        });
        let server = http2::server(tasks).serve_connection(TokioIo::new(stream), service);
        let mut session = pin!(self.session(opened, stop));
        let over = tokio::select! {
            biased;
            ended = &mut session => return ended,
            over = server => over,
        };
        let reason = match over {
            Ok(()) => "the panel closed the connection".to_owned(),
            Err(error) => format!("the connection to the panel broke: {error}"),
        };
        timeout(LAST_WORDS, session)
            .await
            .unwrap_or(Ended::Over(reason))
    }

    async fn session(
        &mut self,
        opened: oneshot::Receiver<OnUpgrade>,
        mut stop: Pin<&mut (impl Future<Output = ()> + Send)>,
    ) -> Ended {
        let farewell = self.config.timing.farewell;
        let opening = async { opened.await.ok()?.await.ok() };
        let mut talk = tokio::select! {
            () = &mut stop => return Ended::Stopped,
            tunnel = timeout(self.config.timing.welcome, opening) => match tunnel {
                Ok(Some(tunnel)) => Talk::new(TokioIo::new(tunnel)),
                Ok(None) | Err(_) => {
                    return Ended::Over("the panel opened no session".to_owned());
                }
            },
        };
        let left = tokio::select! {
            () = &mut stop => Left {
                ended: Ended::Stopped,
                word: Some("stopping"),
            },
            left = self.live(&mut talk) => left,
        };
        if let Some(word) = left.word {
            let bye = NodeMessage::Bye {
                reason: word.to_owned(),
            };
            if let Ok(Err(error)) = timeout(farewell, talk.say(&bye)).await {
                tracing::debug!(%error, "the end of the session did not reach the panel");
            }
        }
        talk.farewell(farewell).await;
        left.ended
    }

    async fn live(&mut self, talk: &mut Talk<Tunnel>) -> Left {
        match self.enter(talk).await {
            Ok(told) => match self.hold(talk, told).await {
                Ok(left) | Err(left) => left,
            },
            Err(left) => left,
        }
    }

    async fn enter(&mut self, talk: &mut Talk<Tunnel>) -> Result<Option<Value>, Left> {
        let agent = self.facts().await;
        let told = agent.as_ref().map(run);
        self.hello(talk, agent).await?;
        let welcome = match timeout(self.config.timing.welcome, greeting(talk)).await {
            Ok(greeting) => greeting?,
            Err(_) => return Err(Left::silently("the panel did not answer the hello")),
        };
        if welcome.term < self.config.term {
            let reason = "the panel works on an older database than the one this node last saw";
            return Err(Left::saying("term", reason));
        }
        if welcome.session <= self.config.session {
            let reason = "the panel gave a session number this node has already used";
            return Err(Left::saying("number", reason));
        }
        if welcome.proof.expose().chars().count() > TEXT_LIMIT {
            let reason = "the panel gave a proof longer than this node can show";
            return Err(Left::saying("proof", reason));
        }
        let kept = Change::Session {
            number: welcome.session,
            proof: welcome.proof.clone(),
        };
        self.keep(kept).await.map_err(unkept)?;
        self.config.session = welcome.session;
        self.config.proof = Some(welcome.proof);
        let latest = millis(&self.config.now) + TERM_AHEAD;
        if welcome.term > latest {
            tracing::warn!(
                term = welcome.term,
                "the term of the panel is in the future"
            );
        } else if welcome.term > self.config.term {
            self.keep(Change::Term(welcome.term))
                .await
                .map_err(unkept)?;
            self.config.term = welcome.term;
        }
        self.welcomed = Some(Instant::now());
        Ok(told)
    }

    async fn hello(&self, talk: &mut Talk<Tunnel>, agent: Option<Value>) -> Result<(), LineError> {
        let tls = self.presented();
        let mut hello = Hello {
            node: tls.node().to_owned(),
            instance: tls.instance().to_owned(),
            revision: REVISION,
            service: self.config.service.clone(),
            term: self.config.term,
            session: self.config.session,
            proof: self.config.proof.clone(),
            boot: self.config.boot.clone(),
            run: self.config.run.clone(),
            time: millis(&self.config.now),
            agent,
        };
        match talk.say(&NodeMessage::Hello(hello.clone())).await {
            Err(LineError::TooLong) if hello.agent.is_some() => {
                tracing::warn!("the facts of the agent do not fit into a message");
                hello.agent = None;
                talk.say(&NodeMessage::Hello(hello)).await
            }
            said => said,
        }
    }

    async fn hold(
        &mut self,
        talk: &mut Talk<Tunnel>,
        mut told: Option<Value>,
    ) -> Result<Left, Left> {
        let mut agent = state(told.is_some());
        let mut seq = 0;
        let mut beats = interval(self.config.timing.beat);
        beats.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut unrecorded = Instant::now() + self.config.timing.unrecorded;
        let mut confirmed = false;
        let mut asked = None;
        let mut renewing = None;
        let mut polled: Option<BoxFuture<'static, Option<Value>>> = None;
        let mut noted: Option<BoxFuture<'static, bool>> = None;
        loop {
            let message = tokio::select! {
                biased;
                () = sleep_until(unrecorded) => {
                    let reason = "the panel has not recorded this node for too long";
                    return Ok(Left::saying("unrecorded", reason));
                }
                facts = settled(&mut polled) => {
                    agent = state(facts.is_some());
                    if let Some(facts) = facts
                        && told.as_ref() != Some(&run(&facts))
                    {
                        told = Some(run(&facts));
                        self.tell(talk, facts).await?;
                    }
                    continue;
                }
                alive = settled(&mut noted) => {
                    agent = state(alive);
                    continue;
                }
                _ = beats.tick() => {
                    self.beat(talk, &mut seq, agent).await?;
                    polled.get_or_insert_with(|| self.facts());
                    continue;
                }
                message = talk.next::<PanelMessage>() => message?,
            };
            match message {
                Some(PanelMessage::Ack { time, recorded, .. }) => {
                    if !recorded {
                        continue;
                    }
                    unrecorded = Instant::now() + self.config.timing.unrecorded;
                    noted.get_or_insert_with(|| self.seen(time));
                    if !confirmed {
                        confirmed = true;
                        self.side.linked(&Linked::On);
                        self.settle().await;
                    }
                }
                Some(PanelMessage::Ask) => self.beat(talk, &mut seq, agent).await?,
                Some(PanelMessage::Renew { id }) => asked = Some(id),
                Some(PanelMessage::Issued { id, certificate })
                    if renewing.as_ref() == Some(&id) =>
                {
                    renewing = None;
                    if self.issued(certificate).await {
                        return Ok(Left::saying("renewed", "the certificate was renewed"));
                    }
                }
                Some(PanelMessage::Refused { reason }) => return Ok(refused(reason)),
                Some(PanelMessage::Bye { reason }) => return Ok(closed(&reason)),
                None => return Ok(closed("without a reason")),
                Some(
                    message @ (PanelMessage::Welcome(_)
                    | PanelMessage::Issued { .. }
                    | PanelMessage::Unknown),
                ) => tracing::debug!(?message, "a message of the panel was passed over"),
            }
            if confirmed && let Some(id) = asked.take() {
                renewing = self.renew(talk, id).await?;
            }
        }
    }

    async fn beat(
        &self,
        talk: &mut Talk<Tunnel>,
        seq: &mut i64,
        agent: AgentState,
    ) -> Result<(), LineError> {
        *seq += 1;
        let beat = Beat {
            seq: *seq,
            time: millis(&self.config.now),
            boot: self.config.boot.clone(),
            agent,
        };
        talk.say(&NodeMessage::Beat(beat)).await
    }

    async fn tell(&self, talk: &mut Talk<Tunnel>, agent: Value) -> Result<(), LineError> {
        match talk.say(&NodeMessage::Facts { agent }).await {
            Err(LineError::TooLong) => {
                tracing::warn!("the facts of the agent do not fit into a message");
                Ok(())
            }
            said => said,
        }
    }

    fn facts(&self) -> BoxFuture<'static, Option<Value>> {
        let side = self.side.clone();
        let patience = self.config.timing.agent;
        Box::pin(async move {
            timeout(patience, side.facts()).await.unwrap_or_else(|_| {
                tracing::warn!("the agent does not say its facts in time");
                None
            })
        })
    }

    fn seen(&self, recorded_at: i64) -> BoxFuture<'static, bool> {
        let side = self.side.clone();
        let patience = self.config.timing.agent;
        let term = self.config.term;
        Box::pin(async move {
            timeout(patience, side.seen(recorded_at, term))
                .await
                .unwrap_or_else(|_| {
                    tracing::warn!("the agent does not note the contact in time");
                    false
                })
        })
    }

    async fn settle(&mut self) {
        if !matches!(self.tls.next, Some(Next::Ready(_))) {
            return;
        }
        let change = if self.unknown_next {
            Change::Reverted
        } else {
            Change::Switched
        };
        if let Err(error) = self.keep(change).await {
            tracing::error!(%error, "the certificate in use could not be saved as the only one");
            return;
        }
        if let Some(Next::Ready(next)) = self.tls.next.take()
            && !self.unknown_next
        {
            self.tls.current = next;
        }
        self.unknown_next = false;
    }

    async fn renew(
        &mut self,
        talk: &mut Talk<Tunnel>,
        id: String,
    ) -> Result<Option<String>, LineError> {
        self.settle().await;
        if self.tls.next.is_none() {
            let made = match NodeKey::generate() {
                Ok(key) => {
                    let pem = Hidden::new(key.pem());
                    self.keep(Change::Renewing(pem)).await.map(|()| key)
                }
                Err(error) => Err(io::Error::other(error)),
            };
            match made {
                Ok(key) => self.tls.next = Some(Next::Key(Box::new(key))),
                Err(error) => {
                    tracing::error!(%error, "the key of a new certificate could not be saved");
                    return Ok(None);
                }
            }
        }
        let Some(Next::Key(key)) = &self.tls.next else {
            return Ok(None);
        };
        let public_key = key.public_key().clone();
        let answer = NodeMessage::Renewed {
            id: id.clone(),
            public_key,
        };
        talk.say(&answer).await?;
        Ok(Some(id))
    }

    async fn issued(&mut self, certificate: Hidden) -> bool {
        let Some(Next::Key(key)) = &self.tls.next else {
            return false;
        };
        let next = match self.tls.current.renewed(key, certificate.expose()) {
            Ok(next) => next,
            Err(error) => {
                tracing::error!(%error, "the panel issued a certificate this node cannot use");
                return false;
            }
        };
        if let Err(error) = self.keep(Change::Renewed(certificate)).await {
            tracing::error!(%error, "the new certificate could not be saved");
            return false;
        }
        self.tls.next = Some(Next::Ready(next));
        true
    }
}

async fn greeting(talk: &mut Talk<Tunnel>) -> Result<Welcome, Left> {
    loop {
        match talk.next::<PanelMessage>().await? {
            Some(PanelMessage::Welcome(welcome)) => return Ok(welcome),
            Some(PanelMessage::Refused { reason }) => return Err(refused(reason)),
            Some(PanelMessage::Bye { reason }) => return Err(closed(&reason)),
            Some(PanelMessage::Unknown) => {}
            Some(_) => {
                return Err(Left::silently(
                    "the panel began a session without a welcome",
                ));
            }
            None => return Err(closed("without a reason")),
        }
    }
}

fn refused(reason: Refusal) -> Left {
    Left {
        ended: Ended::Refused(reason),
        word: None,
    }
}

fn closed(reason: &str) -> Left {
    let reason = tidy(reason);
    Left::silently(format!("the panel closed the session: {reason}"))
}

fn unkept(error: io::Error) -> Left {
    Left::saying(
        "disk",
        format!("the number of the session could not be saved: {error}"),
    )
}

fn state(alive: bool) -> AgentState {
    if alive {
        AgentState::Up
    } else {
        AgentState::Down
    }
}

fn run(facts: &Value) -> Value {
    facts.get(RUN).cloned().unwrap_or_default()
}

fn answer(mut request: Request<Incoming>, opening: &Opening) -> Response<Empty<Bytes>> {
    let kind = request.uri().authority().map(|kind| kind.as_str());
    let is_session = request.method() == Method::CONNECT && kind == Some(SESSION);
    let open = is_session
        .then(|| {
            opening
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        })
        .flatten();
    let opened = open.is_some_and(|open| open.send(hyper::upgrade::on(&mut request)).is_ok());
    let mut answer = Response::new(Empty::new());
    *answer.status_mut() = match (opened, is_session) {
        (true, _) => StatusCode::OK,
        (false, true) => StatusCode::TOO_MANY_REQUESTS,
        (false, false) => StatusCode::NOT_FOUND,
    };
    answer
}
