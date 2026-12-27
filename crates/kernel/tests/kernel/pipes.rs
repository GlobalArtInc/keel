mod envoy;
mod http2;

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Method, Request};
use axum::serve::Listener;
use futures::{SinkExt, StreamExt, stream};
use keel_kernel::dispatcher::{PIPE_CLOSE, PIPE_ROUTE_KEY, PipeClosed};
use keel_kernel::http::{
    ON_BEHALF_OF, PIPE_PATH, PIPE_SHUTDOWN_GRACE, PipeOptions, REQUEST_ID, SESSION_COOKIE, Served,
};
use keel_kernel::tls::{Names, TlsMaterial};
use keel_kernel::{CallOptions, Http, HttpOptions, Log, LogFormat, Reply, logging};
use keel_sdk::chrono::Utc;
use keel_sdk::prelude::*;
use keel_sdk::runtime::Db;
use keel_sdk::system::{
    AuditEvent, AuditSink, Authenticated, Authenticator, Client, Credential, ExternalHook, OnBehalf,
};
use keel_sdk::{Guard, Registrar, migrator};
use keel_testkit::{
    Answer, Harness, PIPE_PROTOCOL, PRINCIPAL_HEADER, PipeFrame, TestHttp, TestHttp2, TestPipe, Who,
};
use keel_types::{Envelope, ErrorCode, Principal, Scope};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use sea_orm::{ActiveModelTrait, ConnectionTrait, Set, TransactionTrait};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tower::ServiceExt;
use tracing::Dispatch;
use tracing::instrument::WithSubscriber;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const OPEN: &str = "desk.card.open";
const TRANSACT: &str = "desk.card.transact";
const LINGER: &str = "desk.card.linger";
const CRASH: &str = "desk.card.crash";
const GATED: &str = "desk.card.gated";
const THROUGH: &str = "desk.card.through";
const SOON: Duration = Duration::from_secs(5);
const HELD: &str = "hold-";
const BRIEF: &str = "brief";
const UNREAD: &str = "unread";
const TORN: &str = "torn";
const DEAF: &str = "deaf";
const SITE: &str = "keel.test";
const ORIGIN: &str = "https://keel.test";
const URL: &str = "https://keel.test/api/v1/pipe";
const BEARER: (&str, &str) = ("authorization", "Bearer a1");
const FRAME: usize = 64 * 1024;
const MEGABYTE: usize = 1024 * 1024;

mod card {
    use keel_sdk::Owned;
    use keel_sdk::schemars::JsonSchema;
    use keel_sdk::sea_orm::entity::prelude::*;
    use keel_sdk::serde::Serialize;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, JsonSchema)]
    #[sea_orm(table_name = "desk_card")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub account_id: String,
        pub title: String,
        pub color: String,
        pub priority: i32,
        pub pin: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pick {
    id: Id,
    view: Option<String>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    rank: Option<String>,
}

#[derive(Default)]
struct Recorder(Mutex<Vec<AuditEvent>>);

impl AuditSink for Recorder {
    fn record(&self, event: AuditEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

impl Recorder {
    fn of(&self, request_id: &str) -> Vec<AuditEvent> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|event| event.request_id == request_id)
            .cloned()
            .collect()
    }
}

static RECORDER: LazyLock<Arc<Recorder>> = LazyLock::new(Arc::default);
static MACHINES: LazyLock<Mutex<HashMap<Id, DuplexStream>>> = LazyLock::new(Mutex::default);
static SESSIONS: LazyLock<Mutex<HashMap<String, Principal>>> = LazyLock::new(Mutex::default);
static CHECKED: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
static BRIEFLY: AtomicUsize = AtomicUsize::new(0);
static HOLDING: Notify = Notify::const_new();
static GATE: Notify = Notify::const_new();
static UNHEARD: Notify = Notify::const_new();

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/tests/kernel/modules/desk/migrations")
        .table("keel_migration_desk");

static DESK: ModuleDef = ModuleDef {
    id: "desk",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

static DOORMAN: ModuleDef = ModuleDef {
    id: "doorman",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["desk"],
    migrations: None,
    init: doorman_init,
};

static WARDEN: ModuleDef = ModuleDef {
    id: "warden",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["desk"],
    migrations: None,
    init: warden_init,
};

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Warden;

#[async_trait]
impl Guard for Warden {
    async fn check(&self, function: &str, call: &Call<Value>) -> Result<()> {
        if function != OPEN {
            return Ok(());
        }
        let request_id = call.request_id();
        locked(&CHECKED).push((request_id.to_owned(), call.params().clone()));
        if request_id.starts_with(HELD) && checked(request_id).len() > 1 {
            HOLDING.notify_one();
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[async_trait]
impl Authenticator for Warden {
    async fn authenticate(
        &self,
        credential: &Credential,
        _: &Client,
        _: &Db,
    ) -> Result<Option<Authenticated>> {
        let Credential::Session(secret) = credential else {
            return Ok(None);
        };
        if secret.expose() == UNREAD {
            std::future::pending::<()>().await;
        }
        let principal = locked(&SESSIONS).get(secret.expose()).cloned();
        if secret.expose() == BRIEF && BRIEFLY.fetch_add(1, Ordering::SeqCst) == 1 {
            locked(&SESSIONS).remove(BRIEF);
        }
        Ok(principal.map(|principal| Authenticated {
            principal,
            session: None,
            token: None,
        }))
    }
}

#[async_trait]
impl OnBehalf for Warden {
    async fn act_for(&self, caller: &Principal, _: &str, _: &Db) -> Result<Option<Principal>> {
        Ok(Some(caller.clone()))
    }
}

fn warden_init(r: &mut Registrar) -> Result<()> {
    let authenticator: Arc<dyn Authenticator> = Arc::new(Warden);
    let delegate: Arc<dyn OnBehalf> = Arc::new(Warden);
    r.guard(Arc::new(Warden))
        .contribute(authenticator)
        .contribute(delegate);
    Ok(())
}

fn checked(request_id: &str) -> Vec<Value> {
    locked(&CHECKED)
        .iter()
        .filter(|(checked, _)| checked == request_id)
        .map(|(_, params)| params.clone())
        .collect()
}

fn init(r: &mut Registrar) -> Result<()> {
    let pipe = |name: &str| {
        function::<Pick, PipeTicket>(name)
            .level(Level::User)
            .owned::<card::Entity>()
    };
    r.pipe(pipe(OPEN), |call: Call<Pick>| async move {
        let Pick { id, view, .. } = call.params();
        call.on_node(*id);
        if view.as_deref() == Some(TORN) {
            return Ok(ByteStream::new(tokio::io::join(Torn, tokio::io::sink())));
        }
        let mut stream = connect(*id);
        if view.as_deref() == Some(DEAF) {
            return Ok(ByteStream::new(tokio::io::join(stream, Deaf)));
        }
        if let Some(view) = view {
            stream.write_all(view.as_bytes()).await.expect("a greeting");
        }
        Ok(stream)
    })
    .pipe(pipe(TRANSACT), |call: Call<Pick>| async move {
        let stream = connect(call.params().id);
        call.tx()?;
        Ok(stream)
    })
    .pipe(
        pipe(LINGER).timeout(Duration::from_millis(500)),
        |call: Call<Pick>| async move {
            let stream = connect(call.params().id);
            std::future::pending::<()>().await;
            Ok(stream)
        },
    )
    .pipe(pipe(CRASH), |call: Call<Pick>| async move {
        let stream = connect(call.params().id);
        assert!(call.params().view.is_some(), "the handler breaks");
        Ok(stream)
    })
    .pipe(pipe(GATED), |call: Call<Pick>| async move {
        let stream = connect(call.params().id);
        GATE.notified().await;
        Ok(stream)
    })
    .function(
        function::<Pick, Value>(THROUGH)
            .kind(Kind::Get)
            .level(Level::User)
            .owned::<card::Entity>()
            .handler(|call: Call<Pick>| async move {
                call.invoke(OPEN, json!({ "id": call.params().id })).await
            }),
    )
    .provide::<dyn AuditSink>(RECORDER.clone());
    Ok(())
}

fn doorman_init(r: &mut Registrar) -> Result<()> {
    r.before(OPEN, |call: Call<Value>| async move {
        verdict("before", call.request_id())
    })
    .contribute(ExternalHook::new(OPEN, |call: Call<Value>| async move {
        verdict("external", call.request_id())
    }));
    Ok(())
}

fn verdict(stage: &str, request_id: &str) -> Result<Before> {
    let order = request_id
        .strip_prefix(stage)
        .and_then(|rest| rest.strip_prefix('-'));
    match order.map(|order| order.split_once('-').unwrap_or((order, ""))) {
        None => Ok(Before::Proceed),
        Some(("to", card)) => Ok(Before::Enrich(json!({ "id": card }))),
        Some(("view", view)) => Ok(Before::Enrich(json!({ "view": view }))),
        Some(("rank", rank)) => Ok(Before::Enrich(json!({ "rank": rank }))),
        Some(_) => Err(KeelError::conflict(format!("doorman.error.{stage}"))),
    }
}

struct Torn;

impl AsyncRead for Torn {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
    }
}

struct Deaf;

impl AsyncWrite for Deaf {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<io::Result<usize>> {
        UNHEARD.notify_one();
        Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn connect(card: Id) -> ByteStream {
    let (near, far) = tokio::io::duplex(FRAME);
    MACHINES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(card, far);
    ByteStream::new(near)
}

fn machine(card: Id) -> Option<DuplexStream> {
    MACHINES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&card)
}

async fn reached(card: Id) -> DuplexStream {
    loop {
        if let Some(machine) = machine(card) {
            break machine;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn hangs_up(mut machine: DuplexStream) {
    let mut rest = Vec::new();
    tokio::time::timeout(SOON, machine.read_to_end(&mut rest))
        .await
        .expect("the stream is closed")
        .expect("the stream ends cleanly");
    assert!(rest.is_empty());
}

fn piped(request_id: &str) -> CallOptions {
    CallOptions {
        request_id: Some(request_id.to_owned()),
        pipe: true,
        ..CallOptions::default()
    }
}

async fn open(harness: &Harness, who: Who, func: &str, card: Id, request_id: &str) -> Reply {
    harness
        .call_with(
            harness.principal(who),
            func,
            json!({ "id": card }),
            piped(request_id),
        )
        .await
}

fn refused(reply: &Reply) -> (ErrorCode, &str) {
    assert!(reply.pipe.is_none());
    let error = reply.error().expect("the call is refused");
    (error.code, error.key.as_str())
}

async fn card_of(harness: &Harness, who: Who) -> Id {
    let id = Id::generate();
    card::ActiveModel {
        id: Set(id.to_string()),
        account_id: Set(harness.principal(who).account_id.to_string()),
        title: Set("inbox".to_owned()),
        color: Set("white".to_owned()),
        priority: Set(0),
        pin: Set(String::new()),
    }
    .insert(harness.db())
    .await
    .expect("a card");
    id
}

async fn give(harness: &Harness, card: Id, to: Who) {
    card::ActiveModel {
        id: Set(card.to_string()),
        account_id: Set(harness.principal(to).account_id.to_string()),
        ..Default::default()
    }
    .update(harness.db())
    .await
    .expect("the card changes hands");
}

#[keel_testkit::tokio::test]
async fn a_pipe_hands_its_owner_an_open_stream_and_audits_the_opening_once() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;

    let reply = open(&harness, Who::A1, OPEN, card, "pipe-open").await;
    assert_eq!(reply.data(), Some(&Value::Null), "{:?}", reply.error());
    let mut pipe = reply.pipe.expect("the stream");
    assert_eq!(pipe.passage.function(), OPEN);
    assert_eq!(pipe.passage.request_id(), "pipe-open");
    let shown = format!("{pipe:?}");
    assert!(!shown.contains(&card.to_string()), "{shown}");

    let mut machine = machine(card).expect("the handler ran");
    pipe.stream.write_all(b"ping").await.expect("a write");
    let mut heard = [0_u8; 4];
    machine.read_exact(&mut heard).await.expect("a read");
    assert_eq!(&heard, b"ping");

    let audited = RECORDER.of("pipe-open");
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].function, OPEN);
    assert_eq!(audited[0].mode, Mode::Write);
    assert_eq!(audited[0].principal.login, "a1");
    assert_eq!(audited[0].params, json!({ "id": card }));
    assert!(audited[0].outcome.is_committed());

    drop(pipe);
    hangs_up(machine).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_pipe_is_refused_before_its_handler_runs() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;

    let foreign = open(&harness, Who::A2, OPEN, card, "pipe-foreign").await;
    assert_eq!(refused(&foreign).0, ErrorCode::NotFound);
    let audited = RECORDER.of("pipe-foreign");
    assert_eq!(audited.len(), 1);
    assert!(!audited[0].outcome.is_committed());

    let mut reader = harness.principal(Who::A1).clone();
    reader.scope = Scope::ReadOnly;
    let read_only = harness
        .call_with(&reader, OPEN, json!({ "id": card }), piped("pipe-reader"))
        .await;
    assert_eq!(
        refused(&read_only),
        (ErrorCode::Forbidden, "keel.error.token_read_only")
    );

    let route = (ErrorCode::Validation, PIPE_ROUTE_KEY);
    let plain = harness.call(Who::A1, OPEN, json!({ "id": card })).await;
    assert_eq!(refused(&plain), route);
    let nested = open(&harness, Who::A1, THROUGH, card, "pipe-nested").await;
    assert_eq!(refused(&nested), route);
    let socket = harness.socket().await;
    match socket.call(OPEN, json!({ "id": card })).await {
        Envelope::Err { error } => assert_eq!((error.code, error.key.as_str()), route),
        Envelope::Ok { data, .. } => panic!("the socket opened a pipe: {data}"),
    }
    socket.stop().await.expect("the socket stops");

    assert!(machine(card).is_none(), "no refused call reached a handler");
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_hook_may_veto_a_pipe_or_change_its_parameters_as_far_as_its_caller_may() {
    let harness = Harness::new().module(&DESK).module(&DOORMAN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let other = card_of(&harness, Who::A1).await;
    let theirs = card_of(&harness, Who::A2).await;

    for stage in ["before", "external"] {
        let veto = format!("doorman.error.{stage}");
        let moved = "keel.error.pipe_moved";
        for (order, expected) in [
            (
                format!("{stage}-veto"),
                (ErrorCode::Conflict, veto.as_str()),
            ),
            (format!("{stage}-to-{other}"), (ErrorCode::Internal, moved)),
            (format!("{stage}-to-{theirs}"), (ErrorCode::Internal, moved)),
            (
                format!("{stage}-rank-first"),
                (ErrorCode::ForbiddenField, "keel.error.forbidden_field"),
            ),
        ] {
            let reply = open(&harness, Who::A1, OPEN, card, &order).await;
            assert_eq!(refused(&reply), expected, "{order}");
            let audited = RECORDER.of(&order);
            assert_eq!(audited.len(), 1, "{order}");
            assert!(!audited[0].outcome.is_committed(), "{order}");
            assert_eq!(audited[0].subject, Some(card.to_string()), "{order}");
            for untouched in [card, other, theirs] {
                assert!(machine(untouched).is_none(), "{order} ran the handler");
            }
        }

        let order = format!("{stage}-view-serial");
        let reply = open(&harness, Who::A1, OPEN, card, &order).await;
        assert!(reply.pipe.is_some(), "{order}: {:?}", reply.error());
        let mut greeted = [0_u8; 6];
        let mut machine = machine(card).expect("the handler ran");
        machine.read_exact(&mut greeted).await.expect("a greeting");
        assert_eq!(&greeted, b"serial", "{order}");
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_pipe_refused_before_its_handler_leaves_its_params_cut_in_the_trail_and_a_handled_one_whole()
 {
    let harness = Harness::new().module(&DESK).module(&DOORMAN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    for (order, who, func, kept) in [
        ("pipe-trail-foreign", Who::A2, OPEN, 256),
        ("external-veto-trail", Who::A1, OPEN, 256),
        ("pipe-trail-handled", Who::A1, TRANSACT, 9000),
    ] {
        let params = json!({ "id": card, "view": "x".repeat(9000) });
        let reply = harness
            .call_with(harness.principal(who), func, params, piped(order))
            .await;
        refused(&reply);
        let audited = RECORDER.of(order);
        assert_eq!(audited.len(), 1, "{order}");
        let view = audited[0].params["view"].as_str().expect("a view");
        assert_eq!(view.trim_end_matches('…').len(), kept, "{order}");
        assert_eq!(audited[0].subject, Some(card.to_string()), "{order}");
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_does_not_outlive_a_call_that_fails_runs_out_of_time_or_is_dropped() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;

    let transact = open(&harness, Who::A1, TRANSACT, card, "pipe-transact").await;
    assert_eq!(
        refused(&transact).1,
        "keel.error.read_call_has_no_transaction"
    );
    hangs_up(machine(card).expect("the handler ran")).await;

    let late = open(&harness, Who::A1, LINGER, card, "pipe-late").await;
    assert_eq!(refused(&late).1, "keel.error.timeout");
    hangs_up(machine(card).expect("the handler ran")).await;

    let machine = tokio::select! {
        reply = open(&harness, Who::A1, LINGER, card, "pipe-dropped") => {
            panic!("the call ended by itself: {reply:?}")
        }
        machine = reached(card) => machine,
    };
    hangs_up(machine).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn an_open_pipe_is_admitted_again_by_the_owner_of_the_moment_and_its_end_is_audited() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let reply = open(&harness, Who::A1, OPEN, card, "pipe-again").await;
    let passage = reply.pipe.expect("the stream").passage;
    let client = Client::default();
    let (a1, a2) = (harness.principal(Who::A1), harness.principal(Who::A2));

    let dispatcher = harness.dispatcher();
    dispatcher
        .readmit(&passage, a1, &client)
        .await
        .expect("the card is still theirs");
    give(&harness, card, Who::A2).await;
    let lost = dispatcher
        .readmit(&passage, a1, &client)
        .await
        .expect_err("the card is gone");
    assert_eq!(lost.code(), ErrorCode::NotFound);
    dispatcher
        .readmit(&passage, a2, &client)
        .await
        .expect("the new owner holds the card");

    dispatcher.pipe_closed(
        &passage,
        PipeClosed {
            reason: "done",
            sent: 7,
            received: 3,
            elapsed: Duration::from_secs(2),
        },
    );
    let audited = RECORDER.of("pipe-again");
    assert_eq!(audited.len(), 2, "the opening and the end");
    let end = &audited[1];
    assert_eq!(end.function, PIPE_CLOSE);
    assert_eq!(end.module, "keel");
    assert_eq!(end.mode, Mode::Write);
    assert_eq!(end.principal.login, "a1");
    assert_eq!(end.subject, Some(card.to_string()));
    assert_eq!(end.subject, audited[0].subject);
    assert_eq!(audited[0].nodes, [card]);
    assert_eq!(end.nodes, [card]);
    assert_eq!(
        end.params,
        json!({ "function": OPEN, "reason": "done", "sent": 7, "received": 3 })
    );
    assert!(end.outcome.is_committed());
    assert_eq!(end.elapsed, Duration::from_secs(2));
    harness.finish().await;
}

async fn serving(harness: &Harness, pipes: PipeOptions) -> TestHttp {
    harness.http_with(with_pipes(pipes)).await
}

fn with_pipes(pipes: PipeOptions) -> HttpOptions {
    HttpOptions {
        pipes,
        ..HttpOptions::default()
    }
}

fn route(func: &str) -> String {
    format!("/api/v1/call/{func}")
}

async fn ask(http: &TestHttp, who: Who, card: Id, request_id: &str) -> Answer {
    ask_for(http, who, &json!({ "id": card }), request_id).await
}

async fn ask_for(http: &TestHttp, who: Who, params: &Value, request_id: &str) -> Answer {
    let id_header = REQUEST_ID;
    let headers = [
        (PRINCIPAL_HEADER, who.login()),
        (id_header.as_str(), request_id),
    ];
    http.request("POST", &route(OPEN), &headers, Some(&params.to_string()))
        .await
}

fn declined(answer: &Answer) -> (u16, String) {
    let key = answer.json()["error"]["key"].as_str().map(str::to_owned);
    (answer.status, key.expect("an error"))
}

fn posted(func: &str, body: impl Into<Body>, request_id: &str) -> Request<Body> {
    Request::post(route(func))
        .header(PRINCIPAL_HEADER, Who::A1.login())
        .header(REQUEST_ID, request_id)
        .body(body.into())
        .expect("a request")
}

async fn trail(request_id: &str) -> Vec<AuditEvent> {
    tokio::time::timeout(SOON, async {
        loop {
            let audited = RECORDER.of(request_id);
            if audited.len() > 1 {
                break audited;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the end of the stream is audited")
}

async fn ends(card: Id, request_id: &str, reason: &str, sent: usize, received: usize) {
    let audited = trail(request_id).await;
    assert_eq!(audited.len(), 2, "the opening and the end");
    let end = &audited[1];
    assert_eq!(end.function, PIPE_CLOSE);
    assert_eq!(end.subject, Some(card.to_string()));
    assert_eq!(end.subject, audited[0].subject);
    assert_eq!(
        end.params,
        json!({ "function": OPEN, "reason": reason, "sent": sent, "received": received })
    );
}

async fn ends_unused(card: Id, request_id: &str, reason: &str) {
    hangs_up(machine(card).expect("the handler ran")).await;
    ends(card, request_id, reason, 0, 0).await;
}

async fn ends_unclaimed(card: Id, request_id: &str) {
    ends_unused(card, request_id, "unclaimed").await;
}

#[keel_testkit::tokio::test]
async fn a_pipe_called_over_http_answers_a_ticket_that_reaches_neither_a_cache_nor_the_trail() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;

    let asked = Utc::now();
    let answer = ask(&http, Who::A1, card, "ticket-issued").await;
    let answered = Utc::now();
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    let ticket: PipeTicket =
        serde_json::from_value(answer.json()["data"].clone()).expect("a ticket");
    assert_eq!(ticket.ticket.len(), 64);
    assert!(ticket.ticket.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(ticket.path, PIPE_PATH);
    let life = Duration::from_secs(30);
    assert!((asked + life..=answered + life).contains(&ticket.expires_at));

    harness.readiness().draining();
    let audited = trail("ticket-issued").await;
    assert!(!format!("{audited:?}").contains(&ticket.ticket));
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn an_unclaimed_ticket_closes_its_stream_in_time_audits_the_end_and_frees_the_place() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        ticket_life: Duration::from_millis(50),
        per_principal: 1,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    assert_eq!(ask(&http, Who::A1, card, "ticket-late").await.status, 200);
    ends_unclaimed(card, "ticket-late").await;
    let again = ask(&http, Who::A1, card, "ticket-late-again").await;
    assert_eq!(again.status, 200, "the place is free again");
    harness.finish().await;
}

async fn answering(harness: &Harness) {
    let waiting = "SELECT pid::text FROM pg_stat_activity WHERE datname = current_database() \
                   AND wait_event_type = 'Lock' AND query LIKE 'SELECT acl_gen %'";
    tokio::time::timeout(SOON, async {
        while harness.database().rows(waiting).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the answer waits for the principals");
}

#[keel_testkit::tokio::test]
async fn a_client_gone_before_its_answer_leaves_the_stream_to_the_deadline_of_its_ticket() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let life = Duration::from_secs(1);
    let router = harness.router_with(with_pipes(PipeOptions {
        ticket_life: life,
        total: 1,
        reserved: 0,
        ..PipeOptions::default()
    }));
    let ask = |who: Who, request_id: &str| {
        let body = json!({ "id": card }).to_string();
        let mut request = posted(OPEN, body, request_id);
        let login = HeaderValue::from_static(who.login());
        request.headers_mut().insert(PRINCIPAL_HEADER, login);
        router.clone().oneshot(request)
    };

    let held = harness.db().begin().await.expect("a transaction");
    held.execute_unprepared("LOCK TABLE keel_principal IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the principals are held");
    tokio::select! {
        _ = ask(Who::Owner, "ticket-gone") => panic!("the answer left before the client did"),
        () = answering(&harness) => {}
    }
    held.rollback().await.expect("the principals are let go");

    ends_unclaimed(card, "ticket-gone").await;
    let waited = trail("ticket-gone").await[1].elapsed;
    assert!(waited >= life, "the ticket still waited: {waited:?}");
    let again = ask(Who::A1, "ticket-gone-again").await.expect("an answer");
    assert_eq!(again.status().as_u16(), 200);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_call_that_opens_no_stream_holds_no_place() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let theirs = card_of(&harness, Who::A2).await;
    let router = harness.router_with(with_pipes(PipeOptions {
        per_principal: 1,
        ..PipeOptions::default()
    }));
    let send = |func: &str, body: String| router.clone().oneshot(posted(func, body, "ticket-none"));
    let pick = |card: Id| json!({ "id": card }).to_string();

    for (func, body, status) in [
        (OPEN, "{".to_owned(), 422),
        (OPEN, pick(theirs), 404),
        (TRANSACT, pick(card), 500),
        (LINGER, pick(card), 503),
    ] {
        let answer = send(func, body).await.expect("an answer");
        assert_eq!(answer.status().as_u16(), status, "{func}");
    }
    let crashed = tokio::spawn(send(CRASH, pick(card))).await;
    assert!(crashed.expect_err("the handler breaks").is_panic());
    machine(card).expect("the handler ran");
    let opened = send(OPEN, pick(card)).await.expect("an answer");
    assert_eq!(opened.status().as_u16(), 200);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_gone_while_its_stream_opens_frees_the_place_when_the_opening_ends_and_no_sooner()
{
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let router = harness.router_with(with_pipes(PipeOptions {
        per_principal: 1,
        ..PipeOptions::default()
    }));
    let send = |func: &str, order: &str| {
        let body = json!({ "id": card }).to_string();
        router.clone().oneshot(posted(func, body, order))
    };
    let machine = tokio::select! {
        _ = send(GATED, "ticket-left") => panic!("the call ended by itself"),
        machine = reached(card) => machine,
    };
    let over = send(OPEN, "ticket-left-over").await.expect("an answer");
    assert_eq!(over.status().as_u16(), 409, "the opening goes on");

    GATE.notify_one();
    hangs_up(machine).await;
    let audited = trail("ticket-left").await;
    assert_eq!(audited.len(), 2, "the opening and the end");
    assert_eq!(audited[0].function, GATED);
    assert!(audited[0].outcome.is_committed());
    assert_eq!(audited[1].function, PIPE_CLOSE);
    assert_eq!(
        audited[1].params,
        json!({ "function": GATED, "reason": "unclaimed", "sent": 0, "received": 0 })
    );
    let opened = send(OPEN, "ticket-left-again").await.expect("an answer");
    assert_eq!(opened.status().as_u16(), 200, "the place is free again");
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_that_never_finishes_its_body_holds_no_place() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let router = harness.router_with(with_pipes(PipeOptions {
        per_principal: 1,
        ..PipeOptions::default()
    }));
    let reading = Arc::new(Notify::new());
    let started = reading.clone();
    let endless = Body::from_stream(stream::poll_fn(
        move |_| -> Poll<Option<Result<String, Infallible>>> {
            started.notify_one();
            Poll::Pending
        },
    ));
    let slow = router.clone().oneshot(posted(OPEN, endless, "ticket-slow"));
    let quick = async {
        reading.notified().await;
        let body = json!({ "id": card }).to_string();
        router.oneshot(posted(OPEN, body, "ticket-quick")).await
    };
    let opened = tokio::select! {
        _ = slow => panic!("the call ended without its body"),
        opened = quick => opened.expect("an answer"),
    };
    assert_eq!(opened.status().as_u16(), 200);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn open_streams_are_capped_for_a_principal_and_for_the_installation() {
    let harness = Harness::new().module(&DESK).boot().await;
    let ours = card_of(&harness, Who::A1).await;
    let theirs = card_of(&harness, Who::A2).await;

    let pipes = PipeOptions {
        per_principal: 1,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    assert_eq!(ask(&http, Who::A1, ours, "ticket-cap").await.status, 200);
    let over = ask(&http, Who::A1, ours, "ticket-over").await;
    assert_eq!(declined(&over), (409, "keel.error.pipe_limit".to_owned()));
    assert_eq!(over.json()["error"]["params"], json!({ "limit": 1 }));
    assert_eq!(ask(&http, Who::A2, theirs, "ticket-cap").await.status, 200);

    let pipes = PipeOptions {
        total: 2,
        reserved: 1,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let no_room = (503, "keel.error.pipe_full".to_owned());
    assert_eq!(ask(&http, Who::A1, ours, "ticket-cap").await.status, 200);
    let full = ask(&http, Who::A2, theirs, "ticket-full").await;
    assert_eq!(declined(&full), no_room, "the last place is not for a user");
    let spared = ask(&http, Who::Admin, theirs, "ticket-spared").await;
    assert_eq!(spared.status, 200);
    let over = ask(&http, Who::Admin, theirs, "ticket-spared").await;
    assert_eq!(declined(&over), no_room);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stopping_server_closes_the_streams_that_wait_and_opens_no_more() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    assert_eq!(ask(&http, Who::A1, card, "ticket-drain").await.status, 200);
    harness.readiness().draining();
    ends_unclaimed(card, "ticket-drain").await;

    let refused = ask(&http, Who::A1, card, "ticket-drained").await;
    let draining = (503, "keel.error.pipe_draining".to_owned());
    assert_eq!(declined(&refused), draining);
    let late = json!({ "path": PIPE_PATH, "ticket": "0".repeat(64) });
    let refused = http.pipe(Who::A1, &late).await.expect_err("no stream");
    assert_eq!(declined(&refused), draining);
    assert!(machine(card).is_none(), "the handler did not run");
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_ticket_is_given_to_a_signed_in_caller_of_a_post_alone() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let guest = ask(&http, Who::Guest, card, "ticket-guest").await;
    let unauthenticated = (401, "keel.error.unauthenticated".to_owned());
    assert_eq!(declined(&guest), unauthenticated);
    let read = http
        .get(Who::A1, &format!("{}?id={card}", route(OPEN)))
        .await;
    let not_allowed = (422, "keel.error.method_not_allowed".to_owned());
    assert_eq!(declined(&read), not_allowed);
    assert!(machine(card).is_none(), "the handler did not run");
    harness.finish().await;
}

async fn ticket(http: &TestHttp, who: Who, card: Id, request_id: &str) -> Value {
    let answer = ask(http, who, card, request_id).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()["data"].clone()
}

async fn opened(http: &TestHttp, card: Id, request_id: &str) -> (TestPipe, DuplexStream) {
    let ticket = ticket(http, Who::A1, card, request_id).await;
    let pipe = http.pipe(Who::A1, &ticket).await.expect("a stream");
    (pipe, machine(card).expect("the handler ran"))
}

fn closed(code: u16, reason: &str) -> PipeFrame {
    PipeFrame::Closed {
        code,
        reason: reason.to_owned(),
    }
}

fn session_of(harness: &Harness, who: Who, session: &str) -> String {
    let principal = harness.principal(who).clone();
    locked(&SESSIONS).insert(session.to_owned(), principal);
    format!("{SESSION_COOKIE}={session}")
}

fn login(who: Who) -> (&'static str, String) {
    (PRINCIPAL_HEADER, who.login().to_owned())
}

async fn offer(
    http: &TestHttp,
    card: Id,
    request_id: &str,
    holder: &[(&'static str, String)],
) -> String {
    let id_header = REQUEST_ID;
    let mut headers = vec![(id_header.as_str(), request_id)];
    headers.extend(holder.iter().map(|(name, value)| (*name, value.as_str())));
    let body = json!({ "id": card }).to_string();
    let answer = http
        .request("POST", &route(OPEN), &headers, Some(&body))
        .await;
    offer_in(&answer)
}

fn offer_in(answer: &Answer) -> String {
    assert_eq!(answer.status, 200, "{}", answer.body);
    let ticket = answer.json()["data"]["ticket"].clone();
    format!("{PIPE_PROTOCOL}, {}", ticket.as_str().expect("a ticket"))
}

async fn present(
    http: &TestHttp,
    offered: &str,
    holder: &[(&'static str, String)],
) -> std::result::Result<TestPipe, Answer> {
    let mut headers = vec![
        ("host", SITE),
        ("origin", ORIGIN),
        ("sec-websocket-protocol", offered),
    ];
    headers.extend(holder.iter().map(|(name, value)| (*name, value.as_str())));
    http.pipe_with(PIPE_PATH, &headers).await
}

fn handshake(offered: &str) -> String {
    let who = Who::A1.login();
    format!(
        "GET {PIPE_PATH} HTTP/1.1\r\nHost: {SITE}\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: a2V5\r\n\
         Sec-WebSocket-Protocol: {offered}\r\n{PRINCIPAL_HEADER}: {who}\r\n\r\n"
    )
}

fn invalid() -> (u16, String) {
    (403, "keel.error.pipe_ticket".to_owned())
}

async fn echoes(pipe: &mut TestPipe, machine: &mut DuplexStream) {
    let echo = async {
        let mut frame = vec![0; FRAME];
        for _ in 0..MEGABYTE / FRAME {
            machine.read_exact(&mut frame).await.expect("a frame");
            machine.write_all(&frame).await.expect("its echo");
        }
    };
    let said: Vec<u8> = (0..MEGABYTE).map(|at| (at % 251) as u8).collect();
    let mut heard = Vec::with_capacity(MEGABYTE);
    let talk = async {
        for frame in said.chunks(FRAME) {
            pipe.send(frame).await;
            let due = heard.len() + frame.len();
            while heard.len() < due {
                match pipe.next().await {
                    PipeFrame::Bytes(bytes) => heard.extend(bytes),
                    other => panic!("the stream broke: {other:?}"),
                }
            }
        }
    };
    tokio::join!(echo, talk);
    assert!(heard == said, "the echo differs");
}

struct Panel {
    served: Served,
    http: TestHttp2,
    certificate: String,
}

impl Panel {
    async fn start(harness: &Harness, options: HttpOptions) -> Self {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let material = TlsMaterial::generate(&Names::for_host(Some(SITE), addr)).expect("a pair");
        let http = Http::new(harness.db().clone(), harness.readiness().clone(), options);
        let dispatcher = harness.dispatcher().clone();
        http.attach(dispatcher).expect("the kernel attaches once");
        let served = http.bind_tls(addr, &material).await.expect("a server");

        let wire = TcpStream::connect(served.addr()).await.expect("connected");
        let name = ServerName::try_from(SITE).expect("a name");
        let wire = TlsConnector::from(trusting(&material)).connect(name, wire);
        let wire = wire.await.expect("a TLS handshake");
        assert_eq!(wire.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        let http = TestHttp2::over(wire).await;
        let certificate = material.certificate_pem().to_owned();
        Self {
            served,
            http,
            certificate,
        }
    }

    async fn offer(&self, card: Id, request_id: &str, holder: (&str, &str)) -> String {
        let id_header = REQUEST_ID;
        let headers = [(id_header.as_str(), request_id), holder];
        let url = format!("{ORIGIN}{}", route(OPEN));
        let body = json!({ "id": card }).to_string();
        let asked = self
            .http
            .request(Method::POST, &url, &headers, Some(&body))
            .await;
        offer_in(&asked)
    }

    async fn connect(
        &self,
        url: &str,
        offered: &str,
        headers: &[(&str, &str)],
    ) -> std::result::Result<TestPipe, Answer> {
        let headers = [&[("sec-websocket-protocol", offered)][..], headers].concat();
        self.http.pipe_with(url, "websocket", &headers).await
    }

    async fn opened(&self, card: Id, request_id: &str) -> (TestPipe, DuplexStream) {
        let offered = self.offer(card, request_id, BEARER).await;
        let pipe = self.connect(URL, &offered, &[BEARER]).await;
        let pipe = pipe.expect("a stream");
        (pipe, machine(card).expect("the handler ran"))
    }
}

fn trusting(material: &TlsMaterial) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(material.certificate_pem().as_bytes()) {
        let certificate = certificate.expect("a certificate");
        roots.add(certificate).expect("a trust anchor");
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Arc::new(config)
}

fn refusal(status: u16, key: &str) -> (u16, String) {
    (status, format!("keel.error.{key}"))
}

#[keel_testkit::tokio::test]
async fn a_ticket_turns_into_a_stream_that_carries_every_byte_both_ways_until_the_module_ends_it() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let (mut pipe, mut machine) = opened(&http, card, "pipe-echo").await;
    assert_eq!(pipe.protocol(), Some(PIPE_PROTOCOL));

    echoes(&mut pipe, &mut machine).await;
    drop(machine);
    assert_eq!(pipe.next().await, closed(1000, "done"));
    ends(card, "pipe-echo", "done", MEGABYTE, MEGABYTE).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_ticket_works_once_even_when_it_is_presented_twice_at_the_same_time() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let issued = ticket(&http, Who::A1, card, "pipe-twice").await;
    let (one, other) = tokio::join!(http.pipe(Who::A1, &issued), http.pipe(Who::A1, &issued));
    let (pipe, refused) = match (one, other) {
        (Ok(pipe), Err(refused)) | (Err(refused), Ok(pipe)) => (pipe, refused),
        other => panic!("one of the two opens the stream: {other:?}"),
    };
    assert_eq!(declined(&refused), invalid());
    let spent = http.pipe(Who::A1, &issued).await.expect_err("spent");
    assert_eq!(declined(&spent), invalid());
    let unknown = json!({ "path": PIPE_PATH, "ticket": "0".repeat(64) });
    let unknown = http.pipe(Who::A1, &unknown).await.expect_err("unknown");
    assert_eq!(declined(&unknown), invalid());
    pipe.close().await;
    ends(card, "pipe-twice", "left", 0, 0).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_ticket_presented_by_another_caller_is_burnt_and_tells_nothing() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let session = ("cookie", session_of(&harness, Who::A1, "another"));
    let behalf = |name: &str| ("x-keel-on-behalf-of", name.to_owned());
    assert_eq!(behalf("").0, ON_BEHALF_OF);
    let (a1, a2) = (login(Who::A1), login(Who::A2));
    let own = vec![a1.clone()];
    let delegated = vec![a1.clone(), behalf("one")];
    let (journal, logging) = journalled("warn");
    let mut tickets = Vec::new();
    for (order, holder, thief) in [
        ("pipe-stolen-principal", &own, vec![a2]),
        ("pipe-stolen-session", &own, vec![session]),
        ("pipe-stolen-behalf", &delegated, vec![a1, behalf("other")]),
        ("pipe-stolen-nobody", &delegated, own.clone()),
    ] {
        let offered = offer(&http, card, order, holder).await;
        for caller in [&thief, holder] {
            let refused = present(&http, &offered, caller).await;
            assert_eq!(declined(&refused.expect_err(order)), invalid(), "{order}");
        }
        ends_unused(card, order, "refused").await;
        tickets.push(offered.rsplit(' ').next().expect("a ticket").to_owned());
    }
    drop(logging);
    let journal = journal.text();
    let warned: Vec<&str> = journal
        .lines()
        .filter(|line| line.contains("presented by another caller"))
        .collect();
    assert_eq!(warned.len(), 4, "{journal}");
    let thief = harness.principal(Who::A2).id;
    assert!(
        warned[0].contains(&format!("principal={thief}")),
        "{journal}"
    );
    assert!(warned[0].contains("ip=127.0.0.1"), "{journal}");
    assert!(warned[0].contains("pipe-stolen-principal"), "{journal}");
    for ticket in tickets {
        assert!(!journal.contains(&ticket), "the ticket is logged");
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_ticket_is_burnt_by_the_same_session_once_it_stands_at_another_level() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let holder = [("cookie", session_of(&harness, Who::A1, "promoted"))];
    let offered = offer(&http, card, "pipe-promoted", &holder).await;
    for level in [Level::Reseller, Level::User] {
        locked(&SESSIONS)
            .get_mut("promoted")
            .expect("a session")
            .level = level;
        let refused = present(&http, &offered, &holder).await;
        assert_eq!(declined(&refused.expect_err("burnt")), invalid());
    }
    ends_unused(card, "pipe-promoted", "refused").await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_cookie_opens_a_stream_only_from_a_page_that_names_this_installation_as_its_origin() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let cookie = session_of(&harness, Who::A1, "browser");
    let holder = [("cookie", cookie.clone())];
    let offered = offer(&http, card, "pipe-cookie", &holder).await;
    let connect = |origin: Option<&'static str>, site: Option<&'static str>| {
        let mut headers = vec![
            ("host", SITE),
            ("cookie", cookie.as_str()),
            ("sec-websocket-protocol", offered.as_str()),
        ];
        headers.extend(origin.map(|origin| ("origin", origin)));
        headers.extend(site.map(|site| ("sec-fetch-site", site)));
        let http = &http;
        async move { http.pipe_with(PIPE_PATH, &headers).await }
    };
    for (origin, site) in [
        (None, None),
        (None, Some("same-origin")),
        (Some("https://shop.keel.test"), None),
        (Some("null"), None),
        (Some(ORIGIN), Some("same-site")),
        (Some(ORIGIN), Some("cross-site")),
    ] {
        let refused = connect(origin, site).await.expect_err("another origin");
        let cross_site = (403, "keel.error.cross_site".to_owned());
        assert_eq!(declined(&refused), cross_site, "{origin:?} {site:?}");
    }
    let pipe = connect(Some(ORIGIN), Some("same-origin")).await;
    pipe.expect("the ticket still works").close().await;
    ends(card, "pipe-cookie", "left", 0, 0).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_ticket_outlives_a_request_that_presents_nothing_and_not_the_right_to_its_object() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let issued = ticket(&http, Who::A1, card, "pipe-given").await;
    let offered = format!("{PIPE_PROTOCOL}, {}", issued["ticket"].as_str().unwrap());
    let headers = [
        (PRINCIPAL_HEADER, Who::A1.login()),
        ("sec-websocket-protocol", offered.as_str()),
    ];
    let plain = http.request("GET", PIPE_PATH, &headers, None).await;
    let upgrade = (422, "keel.error.pipe_upgrade".to_owned());
    assert_eq!(declined(&plain), upgrade);
    let guest = http.pipe(Who::Guest, &issued).await.expect_err("a guest");
    let unauthenticated = (401, "keel.error.unauthenticated".to_owned());
    assert_eq!(declined(&guest), unauthenticated);

    give(&harness, card, Who::A2).await;
    let lost = http.pipe(Who::A1, &issued).await.expect_err("given away");
    assert_eq!(lost.status, 404, "the ticket was still there to refuse");
    ends_unused(card, "pipe-given", "refused").await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_text_frame_or_one_above_the_limit_ends_the_stream_and_never_reaches_the_module() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;

    let (mut pipe, machine) = opened(&http, card, "pipe-text").await;
    pipe.send_text("ls").await;
    assert_eq!(pipe.next().await, closed(1003, "misused"));
    hangs_up(machine).await;
    ends(card, "pipe-text", "misused", 0, 0).await;

    let (mut pipe, machine) = opened(&http, card, "pipe-large").await;
    pipe.send(&vec![7; FRAME + 1024]).await;
    let end = pipe.next().await;
    assert!(end == closed(1003, "misused") || end == PipeFrame::Gone);
    hangs_up(machine).await;
    ends(card, "pipe-large", "misused", 0, 0).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_the_module_breaks_off_is_failed_and_not_done() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let torn = json!({ "id": card, "view": TORN });
    let answer = ask_for(&http, Who::A1, &torn, "pipe-broken").await;
    let pipe = http.pipe(Who::A1, &answer.json()["data"]).await;
    assert_eq!(pipe.expect("a stream").next().await, closed(1011, "failed"));
    ends(card, "pipe-broken", "failed", 0, 0).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_message_that_breaks_the_rules_in_its_frames_ends_the_stream_as_misused() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let frame = |kind, length, last| Frame::message(vec![0xff; length], OpCode::Data(kind), last);
    let part = 40 * 1024;
    for (order, frames) in [
        ("pipe-not-utf8", vec![frame(Data::Text, 2, true)]),
        (
            "pipe-fragments",
            vec![
                frame(Data::Binary, part, false),
                frame(Data::Continue, part, true),
            ],
        ),
        ("pipe-astray", vec![frame(Data::Continue, 1, true)]),
    ] {
        let offered = offer(&http, card, order, &[login(Who::A1)]).await;
        let mut wire = TcpStream::connect(http.addr()).await.expect("connected");
        let request = handshake(&offered);
        wire.write_all(request.as_bytes()).await.expect("sent");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(wire.read_u8().await.expect("an answer"));
        }
        assert!(head.starts_with(b"HTTP/1.1 101"));
        let mut socket = WebSocketStream::from_raw_socket(wire, Role::Client, None).await;
        for frame in frames {
            socket.send(Message::Frame(frame)).await.expect("a frame");
        }
        let told = match tokio::time::timeout(SOON, socket.next()).await {
            Ok(Some(Ok(Message::Close(Some(told))))) => told,
            other => panic!("{order}: {other:?}"),
        };
        assert_eq!(u16::from(told.code), 1003, "{order}");
        assert_eq!(told.reason.as_str(), "misused", "{order}");
        ends_unused(card, order, "misused").await;
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_module_that_takes_no_more_input_is_still_read_to_its_end_while_the_client_stays() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    for (order, reason, code) in [
        ("pipe-deaf-done", "done", 1000),
        ("pipe-deaf-failed", "failed", 1011),
        ("pipe-deaf-misused", "misused", 1003),
        ("pipe-deaf-left", "left", 0),
        ("pipe-deaf-draining", "draining", 1012),
    ] {
        let deaf = json!({ "id": card, "view": DEAF });
        let answer = ask_for(&http, Who::A1, &deaf, order).await;
        let pipe = http.pipe(Who::A1, &answer.json()["data"]).await;
        let mut pipe = pipe.expect("a stream");
        let mut machine = machine(card).expect("the handler ran");
        pipe.send(b"key").await;
        tokio::time::timeout(SOON, UNHEARD.notified())
            .await
            .expect("the module refused the input");
        machine.write_all(b"halted").await.expect("the last words");
        assert_eq!(pipe.next().await, PipeFrame::Bytes(b"halted".to_vec()));
        match reason {
            "done" => drop(machine),
            "misused" => pipe.send_text("ls").await,
            "draining" => harness.readiness().draining(),
            _ => {}
        }
        if reason == "left" {
            pipe.close().await;
        } else {
            assert_eq!(pipe.next().await, closed(code, reason), "{order}");
        }
        ends(card, order, reason, 6, 0).await;
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_that_reads_nothing_stops_the_module_and_not_its_own_input() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let (mut pipe, machine) = opened(&http, card, "pipe-slow").await;
    let (mut keyboard, mut screen) = tokio::io::split(machine);
    let whole = 64 * MEGABYTE;
    let written = Arc::new(AtomicUsize::new(0));
    let progress = written.clone();
    let painting = tokio::spawn(async move {
        let frame = vec![7; FRAME];
        for _ in 0..whole / FRAME {
            screen.write_all(&frame).await.expect("a frame");
            progress.fetch_add(FRAME, Ordering::SeqCst);
        }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let accepted = written.load(Ordering::SeqCst);
    assert!(accepted < 16 * MEGABYTE, "{accepted} bytes piled up");

    pipe.send(b"key").await;
    let mut pressed = [0; 3];
    tokio::time::timeout(SOON, keyboard.read_exact(&mut pressed))
        .await
        .expect("the input does not wait for the screen")
        .expect("a key");
    assert_eq!(&pressed, b"key");
    assert!(!painting.is_finished());

    let mut shown = 0;
    while shown < whole {
        match pipe.next().await {
            PipeFrame::Bytes(bytes) => shown += bytes.len(),
            other => panic!("the stream broke after {shown} bytes: {other:?}"),
        }
    }
    painting.await.expect("everything was written");
    drop(keyboard);
    assert_eq!(pipe.next().await, closed(1000, "done"));
    ends(card, "pipe-slow", "done", whole, 3).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_that_closes_or_vanishes_ends_its_stream_and_frees_the_place() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        per_principal: 1,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    for order in ["pipe-closes", "pipe-vanishes"] {
        let (mut pipe, mut machine) = opened(&http, card, order).await;
        pipe.send(b"bye").await;
        let mut heard = [0; 3];
        machine.read_exact(&mut heard).await.expect("the last word");
        if order == "pipe-closes" {
            pipe.close().await;
        } else {
            drop(pipe);
        }
        hangs_up(machine).await;
        ends(card, order, "left", 0, 3).await;
    }
    ticket(&http, Who::A1, card, "pipe-after").await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_claimed_ends_when_its_request_is_given_up_or_the_server_stops_meanwhile() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let order = "hold-claimed";
    let issued = ticket(&http, Who::A1, card, order).await;
    tokio::select! {
        answer = http.pipe(Who::A1, &issued) => panic!("the guard let it by: {answer:?}"),
        () = HOLDING.notified() => {}
    }
    ends_unused(card, order, "failed").await;
    let burnt = http.pipe(Who::A1, &issued).await.expect_err("burnt");
    assert_eq!(declined(&burnt), invalid());

    let order = "hold-stopped";
    let issued = ticket(&http, Who::A1, card, order).await;
    let (answer, ()) = tokio::join!(http.pipe(Who::A1, &issued), async {
        HOLDING.notified().await;
        harness.readiness().draining();
    });
    let draining = (503, "keel.error.pipe_draining".to_owned());
    assert_eq!(declined(&answer.expect_err("the server stops")), draining);
    ends_unused(card, order, "draining").await;
    harness.finish().await;
}

struct Wire(Option<DuplexStream>);

impl Listener for Wire {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (DuplexStream, ()) {
        match self.0.take() {
            Some(wire) => (wire, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<()> {
        Ok(())
    }
}

#[keel_testkit::tokio::test]
async fn a_handshake_left_unread_or_broken_off_or_met_by_a_stop_ends_the_stream_it_claimed() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let long = Duration::from_secs(30);
    for (order, waits, life, reason) in [
        ("pipe-unread", true, Duration::from_secs(2), "failed"),
        ("pipe-torn", false, long, "failed"),
        ("pipe-unread-stopped", true, long, "draining"),
    ] {
        let router = harness.router_with(with_pipes(PipeOptions {
            ticket_life: life,
            ..PipeOptions::default()
        }));
        let http = TestHttp::bind(router.clone()).await.expect("a server");
        let offered = offer(&http, card, order, &[login(Who::A1)]).await;
        let (near, mut wire) = tokio::io::duplex(64);
        let serving = tokio::spawn(async move { axum::serve(Wire(Some(near)), router).await });
        let request = handshake(&offered);
        wire.write_all(request.as_bytes()).await.expect("sent");
        let mut begun = [0; 12];
        wire.read_exact(&mut begun).await.expect("an answer");
        assert_eq!(&begun, b"HTTP/1.1 101");
        let kept = waits.then_some(wire);
        if reason == "draining" {
            harness.readiness().draining();
        }
        ends_unused(card, order, reason).await;
        drop(kept);
        serving.abort();
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_ends_soon_after_its_holder_may_no_longer_open_it() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let pipes = PipeOptions {
        recheck: Duration::from_millis(50),
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    for order in ["pipe-lost-card", "pipe-lost-level", "pipe-lost-session"] {
        let card = card_of(&harness, Who::A1).await;
        let holder = [("cookie", session_of(&harness, Who::A1, order))];
        let offered = offer(&http, card, order, &holder).await;
        let mut pipe = present(&http, &offered, &holder).await.expect("a stream");
        match order {
            "pipe-lost-card" => give(&harness, card, Who::A2).await,
            "pipe-lost-level" => {
                let mut sessions = locked(&SESSIONS);
                sessions.get_mut(order).expect("a session").level = Level::Reseller;
            }
            _ => drop(locked(&SESSIONS).remove(order)),
        }
        assert_eq!(pipe.next().await, closed(4001, "expired"), "{order}");
        ends_unused(card, order, "expired").await;
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn checks_and_pings_in_the_middle_of_the_bytes_neither_lose_nor_repeat_one() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        recheck: Duration::from_millis(2),
        ping: Duration::from_millis(1),
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let (mut pipe, mut machine) = opened(&http, card, "pipe-checked").await;
    let mut carried = 0;
    while carried == 0 || checked("pipe-checked").len() < 12 {
        echoes(&mut pipe, &mut machine).await;
        carried += MEGABYTE;
    }
    drop(machine);
    assert_eq!(pipe.next().await, closed(1000, "done"));
    ends(card, "pipe-checked", "done", carried, carried).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_session_that_ended_while_the_handshake_was_let_in_opens_nothing() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let holder = [("cookie", session_of(&harness, Who::A1, BRIEF))];
    let offered = offer(&http, card, "pipe-brief", &holder).await;
    let ended = present(&http, &offered, &holder).await;
    let unauthenticated = (401, "keel.error.unauthenticated".to_owned());
    assert_eq!(declined(&ended.expect_err("no session")), unauthenticated);
    ends_unused(card, "pipe-brief", "refused").await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_is_silent_once_it_answers_no_ping_and_not_while_it_has_nothing_to_say() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        ping: Duration::from_millis(50),
        silence: Duration::from_millis(500),
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let (mut pipe, mut machine) = opened(&http, card, "pipe-listens").await;
    tokio::select! {
        frame = pipe.next() => panic!("the stream did not last: {frame:?}"),
        () = tokio::time::sleep(Duration::from_millis(1500)) => {}
    }
    machine.write_all(b"login:").await.expect("a prompt");
    assert_eq!(pipe.next().await, PipeFrame::Bytes(b"login:".to_vec()));
    pipe.close().await;
    ends(card, "pipe-listens", "left", 6, 0).await;

    let (unread, _machine) = opened(&http, card, "pipe-silent").await;
    ends(card, "pipe-silent", "silent", 0, 0).await;
    drop(unread);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_that_vanishes_is_missed_even_when_the_machine_neither_reads_nor_speaks() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        ping: Duration::from_millis(50),
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let (mut pipe, _machine) = opened(&http, card, "pipe-stuck").await;
    for _ in 0..3 {
        pipe.send(&[7; FRAME]).await;
    }
    drop(pipe);
    ends(card, "pipe-stuck", "left", 0, FRAME).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_client_is_heard_while_the_machine_reads_nothing() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let silence = Duration::from_secs(2);
    let longer = silence + Duration::from_secs(1);
    let pipes = PipeOptions {
        ping: Duration::from_millis(50),
        silence,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let (mut pipe, mut machine) = opened(&http, card, "pipe-patient").await;
    pipe.send(&[7; FRAME]).await;
    pipe.send(b"key").await;
    tokio::select! {
        frame = pipe.next() => panic!("the stream did not last: {frame:?}"),
        () = tokio::time::sleep(longer) => {}
    }
    let mut taken = vec![0; FRAME + 3];
    machine.read_exact(&mut taken).await.expect("the input");
    assert!(taken.ends_with(b"\x07key"));
    pipe.close().await;
    ends(card, "pipe-patient", "left", 0, FRAME + 3).await;

    let (mut pipe, _machine) = opened(&http, card, "pipe-asleep").await;
    pipe.send(&[7; FRAME]).await;
    pipe.send(b"key").await;
    tokio::time::sleep(longer).await;
    drop(pipe);
    ends(card, "pipe-asleep", "silent", 0, FRAME).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn what_a_client_sent_before_it_left_still_reaches_a_machine_that_was_busy() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let (mut pipe, mut machine) = opened(&http, card, "pipe-parting").await;
    pipe.send(&[7; FRAME]).await;
    pipe.send(b"exit").await;
    let busy = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let output = vec![7; 4 * FRAME];
        machine.write_all(&output).await.expect("output for nobody");
        let mut taken = Vec::new();
        machine.read_to_end(&mut taken).await.expect("the input");
        taken
    };
    let ((), taken) = tokio::join!(pipe.close(), busy);
    assert_eq!(taken.len(), FRAME + 4);
    assert!(taken.ends_with(b"exit"));
    let end = trail("pipe-parting").await.remove(1).params;
    assert_eq!(end["reason"], "left");
    assert_eq!(end["received"], FRAME + 4);
    harness.finish().await;
}

fn tight() -> PipeOptions {
    PipeOptions {
        backlog: 2 * FRAME,
        ..PipeOptions::default()
    }
}

async fn overruns(pipe: &mut TestPipe, card: Id, order: &str) {
    for _ in 0..4 {
        pipe.send(&[7; FRAME]).await;
    }
    assert_eq!(pipe.next().await, closed(1011, "failed"));
    ends(card, order, "failed", 0, FRAME).await;
}

#[keel_testkit::tokio::test]
async fn a_stream_fails_once_more_input_waits_than_it_may_hold() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = serving(&harness, tight()).await;
    let (mut pipe, _machine) = opened(&http, card, "pipe-overrun").await;
    overruns(&mut pipe, card, "pipe-overrun").await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_lasts_no_longer_than_its_lifetime() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let pipes = PipeOptions {
        lifetime: Duration::from_millis(100),
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    let (mut pipe, _machine) = opened(&http, card, "pipe-aged").await;
    assert_eq!(pipe.next().await, closed(4002, "limit"));
    ends(card, "pipe-aged", "limit", 0, 0).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_server_that_stops_ends_every_stream_and_audits_it_once_before_it_is_down() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = Http::new(
        harness.db().clone(),
        harness.readiness().clone(),
        HttpOptions::default(),
    );
    let dispatcher = harness.dispatcher().clone();
    http.attach(dispatcher).expect("the kernel attaches once");
    let router = http.router();
    let served = http.bind_local().await.expect("a server");
    let addr = served.addr();
    let bearer = ("authorization", "Bearer a1");
    let issue = async |order: &str| {
        let request = Request::post(route(OPEN))
            .header(bearer.0, bearer.1)
            .header(REQUEST_ID, order)
            .body(Body::from(json!({ "id": card }).to_string()));
        let answer = router.clone().oneshot(request.expect("a request")).await;
        let body = to_bytes(answer.expect("an answer").into_body(), MEGABYTE).await;
        let answer: Value = serde_json::from_slice(&body.expect("a body")).expect("JSON");
        let ticket = answer["data"]["ticket"].as_str().expect("a ticket");
        format!("{PIPE_PROTOCOL}, {ticket}")
    };
    let dial = async |order: &str| {
        let offered = issue(order).await;
        let wire = TcpStream::connect(addr).await.expect("connected");
        let headers = [bearer, ("sec-websocket-protocol", offered.as_str())];
        let pipe = TestPipe::connect_over(wire, PIPE_PATH, &headers).await;
        (pipe.expect("a stream"), machine(card).expect("a machine"))
    };
    let (mut told, _idle) = dial("stop-told").await;
    let (mut stuck, _full) = dial("stop-stuck").await;
    for _ in 0..3 {
        stuck.send(&[7; FRAME]).await;
    }
    issue("stop-unclaimed").await;

    let started = Instant::now();
    let stop = async {
        served.stop().await.expect("the server stops");
        let took = started.elapsed();
        let ends = ["stop-told", "stop-stuck", "stop-unclaimed"].map(|order| {
            let audited = RECORDER.of(order);
            assert_eq!(audited.len(), 2, "{order}: the opening and the end");
            audited[1].params["reason"].clone()
        });
        (took, ends)
    };
    let ((took, ends), last) = tokio::join!(stop, told.next());
    assert_eq!(ends, ["draining", "draining", "unclaimed"]);
    assert_eq!(last, closed(1012, "draining"));
    assert!(took < PIPE_SHUTDOWN_GRACE, "{took:?}");
    drop(stuck);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_field_the_function_does_not_declare_opens_no_less_and_is_not_kept_with_the_stream() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let sent = json!({ "id": card, "junk": "x".repeat(1000) });
    let answer = ask_for(&http, Who::A1, &sent, "pipe-junk").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let pipe = http.pipe(Who::A1, &answer.json()["data"]).await;
    pipe.expect("admitted again").close().await;
    assert_eq!(checked("pipe-junk"), [sent, json!({ "id": card })]);
    ends(card, "pipe-junk", "left", 0, 0).await;
    harness.finish().await;
}

#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<u8>>>);

impl io::Write for Journal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        locked(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Journal {
    fn text(&self) -> String {
        String::from_utf8_lossy(&locked(&self.0)).into_owned()
    }
}

fn journalled(level: &str) -> (Journal, DefaultGuard) {
    let journal = Journal::default();
    let writer = journal.clone();
    let log = Log {
        level: level.to_owned(),
        format: LogFormat::Text,
    };
    let lines = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(move || writer.clone());
    let filtered = logging::filtered(&log).expect("a filter");
    (journal, filtered.with(lines).set_default())
}

async fn logged(level: &str, order: &str) -> String {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let http = harness.http().await;
    let (journal, logging) = journalled(level);
    let secret = async {
        let issued = ticket(&http, Who::A1, card, order).await;
        let mut pipe = http.pipe(Who::A1, &issued).await.expect("a stream");
        let mut machine = machine(card).expect("the handler ran");
        pipe.send(b"typed-by-hand").await;
        let mut typed = [0; 13];
        machine.read_exact(&mut typed).await.expect("the input");
        machine.write_all(b"shown-on-screen").await.expect("output");
        pipe.next().await;
        pipe.send_text("pasted-as-text").await;
        assert_eq!(pipe.next().await, closed(1003, "misused"));
        ends(card, order, "misused", 15, 13).await;
        issued["ticket"].as_str().expect("a ticket").to_owned()
    }
    .with_subscriber(Dispatch::none())
    .await;
    drop(logging);
    harness.finish().await;

    let journal = journal.text();
    let hex = |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02x}")).collect() };
    for content in ["typed-by-hand", "shown-on-screen", "pasted-as-text"] {
        assert!(!journal.contains(content), "{content}");
        assert!(!journal.contains(&hex(content)), "{content}");
    }
    assert!(!journal.contains(&secret), "the ticket is logged");
    journal
}

#[keel_testkit::tokio::test]
async fn what_a_stream_carries_and_its_ticket_reach_no_log_at_the_level_of_everything() {
    let journal = logged("trace", "pipe-hushed").await;
    assert!(journal.contains("a byte stream ended"), "{journal}");
}

#[keel_testkit::tokio::test]
async fn a_level_asked_for_the_library_of_the_connection_lets_nothing_out() {
    assert_eq!(logged("tungstenite=trace", "pipe-hushed-library").await, "");
}
