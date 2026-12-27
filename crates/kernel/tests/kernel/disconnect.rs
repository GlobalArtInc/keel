use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use futures::future::join_all;
use futures::{FutureExt, poll};
use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_sdk::system::{AuditEvent, AuditSink, Caller, CallerOptions};
use keel_testkit::{Harness, Reply, Who};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement, TransactionTrait};
use tokio::sync::Semaphore;

const SEND: &str = "parcel.send";
const RUSH: &str = "parcel.rush";
const TRACK: &str = "parcel.track";
const CARRY: &str = "parcel.carry";
const BREAK: &str = "parcel.break";
const FORWARD: &str = "parcel.forward";
const DOOR: &str = "door";
const PATIENCE: Duration = Duration::from_secs(15);
const LIMIT: Duration = Duration::from_secs(5);
const LONG: Duration = Duration::from_secs(60);
const COMMIT_LOCK: i64 = 4711;
const PLACES: usize = 128;

#[derive(Deserialize, Serialize, JsonSchema)]
struct Parcel {
    label: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Default)]
struct Seen {
    entered: usize,
    left: usize,
    delivered: usize,
    audited: Vec<bool>,
}

static SEEN: LazyLock<Mutex<BTreeMap<String, Seen>>> = LazyLock::new(Mutex::default);
static GATES: LazyLock<Mutex<BTreeMap<String, Arc<Semaphore>>>> = LazyLock::new(Mutex::default);

fn seen<T>(label: &str, look: impl FnOnce(&mut Seen) -> T) -> T {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    look(seen.entry(label.to_owned()).or_default())
}

fn entered(label: &str) -> usize {
    seen(label, |seen| seen.entered)
}

fn audited(label: &str) -> Vec<bool> {
    seen(label, |seen| seen.audited.clone())
}

fn gate(label: &str) -> Arc<Semaphore> {
    let gate = Arc::new(Semaphore::new(0));
    GATES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(label.to_owned(), gate.clone());
    gate
}

async fn pass(label: &str) {
    let gate = GATES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(label)
        .cloned();
    if let Some(gate) = gate {
        let _ = gate.acquire().await;
    }
}

struct Inside(String);

impl Inside {
    fn enter(label: &str) -> Self {
        seen(label, |seen| seen.entered += 1);
        Self(label.to_owned())
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        seen(&self.0, |seen| seen.left += 1);
    }
}

struct Trail;

impl AuditSink for Trail {
    fn record(&self, event: AuditEvent) {
        if let Some(label) = event.params["label"].as_str() {
            seen(label, |seen| {
                seen.audited.push(event.outcome.is_committed())
            });
        }
    }
}

struct Door;

#[async_trait]
impl Guard for Door {
    async fn check(&self, _function: &str, call: &Call<Value>) -> Result<()> {
        if call.params()["label"] == DOOR {
            let _inside = Inside::enter(DOOR);
            pass(DOOR).await;
        }
        Ok(())
    }
}

async fn send(call: Call<Parcel>) -> Result<Nothing> {
    let label = call.params().label.clone();
    let _inside = Inside::enter(&label);
    pass(&label).await;
    call.tx()?
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO parcel_note (label) VALUES ($1)",
            [label.clone().into()],
        ))
        .await?;
    call.after_commit(move |_| async move {
        seen(&label, |seen| seen.delivered += 1);
        Ok(())
    });
    Ok(Nothing {})
}

async fn carry(call: Call<Parcel>) -> Result<Nothing> {
    let label = call.params().label.clone();
    let _inside = Inside::enter(&label);
    pass(&label).await;
    seen(&label, |seen| seen.delivered += 1);
    Ok(Nothing {})
}

async fn forward(call: Call<Parcel>) -> Result<Nothing> {
    let params = json!({ "label": call.params().label });
    let caller = call.require::<dyn Caller>()?;
    caller
        .call(
            call.principal().clone(),
            SEND,
            params,
            CallerOptions::default(),
        )
        .await?;
    Ok(Nothing {})
}

static PARCEL: ModuleDef = ModuleDef {
    id: "parcel",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn AuditSink>(Arc::new(Trail))
        .guard(Arc::new(Door))
        .function(
            function::<Parcel, Nothing>(SEND)
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(send),
        )
        .function(
            function::<Parcel, Nothing>(RUSH)
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .timeout(LIMIT)
                .handler(send),
        )
        .function(
            function::<Parcel, Nothing>(TRACK)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(carry),
        )
        .function(
            function::<Parcel, Nothing>(CARRY)
                .kind(Kind::Action)
                .mode(Mode::Read)
                .level(Level::Guest)
                .unowned()
                .handler(carry),
        )
        .function(
            function::<Parcel, Nothing>(FORWARD)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(forward),
        )
        .function(
            function::<Parcel, Nothing>(BREAK)
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(|call: Call<Parcel>| async move {
                    if call.params().label == "broken" {
                        panic!("the parcel broke");
                    }
                    Ok(Nothing {})
                }),
        );
    Ok(())
}

async fn boot() -> Harness {
    let harness = Harness::new().module(&PARCEL).boot().await;
    harness
        .db()
        .execute_unprepared(&format!(
            "CREATE TABLE parcel_note (label text PRIMARY KEY); \
             CREATE FUNCTION parcel_commit() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock({COMMIT_LOCK}); RETURN NULL; END $$; \
             CREATE CONSTRAINT TRIGGER parcel_commit AFTER INSERT ON parcel_note \
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION parcel_commit()"
        ))
        .await
        .expect("a table whose commit a test can hold");
    harness
}

async fn hold_commits(harness: &Harness) -> DatabaseTransaction {
    let held = harness.db().begin().await.expect("a transaction");
    held.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({COMMIT_LOCK})"))
        .await
        .expect("the commits are held");
    held
}

async fn until(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn until_committing(harness: &Harness) {
    until("the commit starts", async || {
        !harness
            .database()
            .rows(
                "SELECT pid::text FROM pg_stat_activity WHERE datname = current_database() \
                 AND wait_event_type = 'Lock' AND query LIKE 'COMMIT%'",
            )
            .await
            .is_empty()
    })
    .await;
}

async fn until_entered(label: &str) {
    until("the handler starts", async || entered(label) == 1).await;
}

async fn dropped_when(call: impl Future<Output = Reply>, ready: impl Future<Output = ()>) {
    tokio::select! {
        reply = call => panic!("the call ended before it was dropped: {:?}", reply.envelope),
        () = ready => {}
    }
}

fn call(harness: &Harness, func: &str, label: &str) -> impl Future<Output = Reply> {
    harness.call(Who::A1, func, json!({ "label": label }))
}

async fn notes(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT label FROM parcel_note ORDER BY label")
        .await
}

fn error_key(reply: &Reply) -> Option<&str> {
    reply.error().map(|error| error.key.as_str())
}

#[tokio::test]
async fn a_write_dropped_while_it_commits_is_audited_and_runs_its_after_commit_hook() {
    let harness = boot().await;
    let held = hold_commits(&harness).await;
    dropped_when(call(&harness, SEND, "commit"), until_committing(&harness)).await;
    assert!(audited("commit").is_empty());
    held.commit().await.expect("the commits go on");
    until("the after-commit hook runs", async || {
        seen("commit", |seen| seen.delivered) == 1
    })
    .await;
    assert_eq!(audited("commit"), [true]);
    assert_eq!(notes(&harness).await, ["commit"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_write_dropped_while_its_handler_waits_finishes_and_the_stop_waits_for_it() {
    let harness = boot().await;
    let gate = gate("handler");
    dropped_when(call(&harness, SEND, "handler"), until_entered("handler")).await;
    let mut drain = Box::pin(harness.dispatcher().drain(LONG));
    assert!(poll!(&mut drain).is_pending(), "the write is in flight");
    gate.add_permits(1);
    drain.await;
    assert_eq!(audited("handler"), [true]);
    assert_eq!(seen("handler", |seen| seen.delivered), 1);
    assert_eq!(notes(&harness).await, ["handler"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_dropped_read_is_cancelled() {
    let harness = boot().await;
    let _gate = gate("read");
    dropped_when(call(&harness, TRACK, "read"), until_entered("read")).await;
    assert_eq!(seen("read", |seen| seen.left), 1, "the handler is gone");
    harness.finish().await;
}

#[tokio::test]
async fn a_dropped_action_of_mode_read_finishes_for_a_signed_in_caller() {
    let harness = boot().await;
    let gate = gate("signed");
    dropped_when(call(&harness, CARRY, "signed"), until_entered("signed")).await;
    assert_eq!(seen("signed", |seen| seen.left), 0, "the handler goes on");
    gate.add_permits(1);
    until("the action finishes", async || {
        seen("signed", |seen| seen.delivered) == 1
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_dropped_action_of_mode_read_is_cancelled_for_a_guest() {
    let harness = boot().await;
    let _gate = gate("guest");
    let call = harness.call(Who::Guest, CARRY, json!({ "label": "guest" }));
    dropped_when(call, until_entered("guest")).await;
    assert_eq!(seen("guest", |seen| seen.left), 1, "the handler is gone");
    harness.finish().await;
}

#[tokio::test]
async fn without_a_free_place_an_action_of_mode_read_runs_in_its_request_and_a_write_goes_on() {
    let harness = boot().await;
    let gates = [gate("crowd"), gate("beyond")];
    let crowd = join_all((0..PLACES).map(|_| call(&harness, CARRY, "crowd")));
    let beside = async {
        until("every place is taken", async || entered("crowd") == PLACES).await;
        dropped_when(call(&harness, CARRY, "beyond"), until_entered("beyond")).await;
        assert_eq!(seen("beyond", |seen| seen.left), 1);
        let write = call(&harness, SEND, "beside").await;
        assert!(write.data().is_some(), "{:?}", write.error());
        gates[0].add_permits(1);
    };
    let (replies, ()) = tokio::join!(crowd, beside);
    assert!(replies.iter().all(|reply| reply.data().is_some()));
    harness.finish().await;
}

#[tokio::test]
async fn a_write_through_the_caller_outlives_its_dropped_parent_without_a_free_place() {
    let harness = boot().await;
    let gates = [gate(DOOR), gate("inner")];
    let crowd = join_all((0..PLACES).map(|_| call(&harness, BREAK, DOOR)));
    let beside = async {
        until("every place is taken", async || entered(DOOR) == PLACES).await;
        dropped_when(call(&harness, FORWARD, "inner"), until_entered("inner")).await;
        gates[1].add_permits(1);
        until("the write finishes", async || {
            seen("inner", |seen| seen.delivered) == 1
        })
        .await;
        gates[0].add_permits(1);
    };
    tokio::join!(crowd, beside);
    assert_eq!(audited("inner"), [true]);
    assert_eq!(notes(&harness).await, ["inner"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_write_that_outlives_the_grace_of_the_stop_is_rolled_back_and_a_later_one_is_refused() {
    let harness = boot().await;
    let _gate = gate("late");
    let stop = async {
        until_entered("late").await;
        harness.dispatcher().drain(Duration::ZERO).await;
    };
    let (cut, ()) = tokio::join!(call(&harness, SEND, "late"), stop);
    assert_eq!(error_key(&cut), Some("keel.error.unavailable"));
    assert_eq!(seen("late", |seen| seen.left), 1);
    assert!(audited("late").is_empty());

    harness.dispatcher().close(Duration::ZERO).await;
    let refused = call(&harness, SEND, "closed").await;
    assert_eq!(error_key(&refused), Some("keel.error.unavailable"));
    assert_eq!(entered("closed"), 0);
    assert!(notes(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn the_limit_of_a_function_does_not_cut_its_commit() {
    let harness = boot().await;
    let held = hold_commits(&harness).await;
    let release = async {
        until_committing(&harness).await;
        tokio::time::sleep(LIMIT).await;
        held.commit().await.expect("the commits go on");
    };
    let (reply, ()) = tokio::join!(call(&harness, RUSH, "limit"), release);
    assert!(reply.data().is_some(), "{:?}", reply.error());
    assert_eq!(audited("limit"), [true]);
    assert_eq!(notes(&harness).await, ["limit"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_panic_of_a_write_reaches_its_caller_unchanged_and_leaves_no_audit() {
    let harness = boot().await;
    let panic = AssertUnwindSafe(call(&harness, BREAK, "broken"))
        .catch_unwind()
        .await
        .expect_err("the panic reaches the caller");
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"the parcel broke"));
    assert!(audited("broken").is_empty());
    let whole = call(&harness, BREAK, "whole").await;
    assert!(whole.data().is_some(), "{:?}", whole.error());
    harness.finish().await;
}
