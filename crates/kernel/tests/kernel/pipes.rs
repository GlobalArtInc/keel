use std::collections::HashMap;
use std::convert::Infallible;
use std::future::poll_fn;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use futures::stream;
use keel_kernel::dispatcher::{PIPE_CLOSE, PIPE_ROUTE_KEY, PipeClosed};
use keel_kernel::http::{PIPE_PATH, PipeOptions, REQUEST_ID};
use keel_kernel::{CallOptions, HttpOptions, Reply};
use keel_sdk::chrono::Utc;
use keel_sdk::prelude::*;
use keel_sdk::system::{AuditEvent, AuditSink, Client, ExternalHook};
use keel_sdk::{Registrar, migrator};
use keel_testkit::{Answer, Harness, PRINCIPAL_HEADER, TestHttp, Who};
use keel_types::{Envelope, ErrorCode, Scope};
use sea_orm::{ActiveModelTrait, Set};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::Notify;
use tower::ServiceExt;

const OPEN: &str = "desk.card.open";
const TRANSACT: &str = "desk.card.transact";
const LINGER: &str = "desk.card.linger";
const CRASH: &str = "desk.card.crash";
const THROUGH: &str = "desk.card.through";
const SOON: Duration = Duration::from_secs(5);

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

fn init(r: &mut Registrar) -> Result<()> {
    let pipe = |name: &str| {
        function::<Pick, PipeTicket>(name)
            .level(Level::User)
            .owned::<card::Entity>()
    };
    r.pipe(pipe(OPEN), |call: Call<Pick>| async move {
        let Pick { id, view } = call.params();
        let mut stream = connect(*id);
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
        Some(_) => Err(KeelError::conflict(format!("doorman.error.{stage}"))),
    }
}

fn connect(card: Id) -> ByteStream {
    let (near, far) = tokio::io::duplex(64);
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
async fn a_hook_may_veto_a_pipe_or_change_its_parameters_but_never_the_object_it_opens() {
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
        machine = async {
            loop {
                if let Some(machine) = machine(card) {
                    break machine;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => machine,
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
    let id_header = REQUEST_ID;
    let headers = [
        (PRINCIPAL_HEADER, who.login()),
        (id_header.as_str(), request_id),
    ];
    let body = json!({ "id": card }).to_string();
    http.request("POST", &route(OPEN), &headers, Some(&body))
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

async fn ends_unclaimed(card: Id, request_id: &str) {
    hangs_up(machine(card).expect("the handler ran")).await;
    let audited = trail(request_id).await;
    assert_eq!(audited.len(), 2, "the opening and the end");
    let end = &audited[1];
    assert_eq!(end.function, PIPE_CLOSE);
    assert_eq!(end.subject, Some(card.to_string()));
    assert_eq!(end.subject, audited[0].subject);
    assert_eq!(
        end.params,
        json!({ "function": OPEN, "reason": "unclaimed", "sent": 0, "received": 0 })
    );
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

#[keel_testkit::tokio::test]
async fn a_client_gone_before_its_answer_leaves_the_stream_to_the_deadline_of_its_ticket() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let router = harness.router_with(with_pipes(PipeOptions {
        ticket_life: Duration::from_millis(50),
        total: 1,
        ..PipeOptions::default()
    }));
    let ask = |request_id: &str| {
        let body = json!({ "id": card }).to_string();
        router.clone().oneshot(posted(OPEN, body, request_id))
    };

    let mut call = Box::pin(ask("ticket-gone"));
    poll_fn(|cx| match call.as_mut().poll(cx) {
        Poll::Ready(_) => panic!("the answer left before the client did"),
        Poll::Pending if RECORDER.of("ticket-gone").is_empty() => Poll::Pending,
        Poll::Pending => Poll::Ready(()),
    })
    .await;
    drop(call);
    assert_eq!(
        RECORDER.of("ticket-gone").len(),
        1,
        "the ticket still waits"
    );

    ends_unclaimed(card, "ticket-gone").await;
    let again = ask("ticket-gone-again").await.expect("an answer");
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
    tokio::select! {
        _ = send(LINGER, pick(card)) => panic!("the call ended by itself"),
        () = async {
            while machine(card).is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    let opened = send(OPEN, pick(card)).await.expect("an answer");
    assert_eq!(opened.status().as_u16(), 200);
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
        total: 1,
        ..PipeOptions::default()
    };
    let http = serving(&harness, pipes).await;
    assert_eq!(ask(&http, Who::A1, ours, "ticket-cap").await.status, 200);
    let full = ask(&http, Who::A2, theirs, "ticket-full").await;
    assert_eq!(declined(&full), (503, "keel.error.pipe_full".to_owned()));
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
