use std::time::Duration;

use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_sdk::system::{Caller, CallerOptions, TaskRunner, TaskSpec};
use keel_sdk::types::{CallError, ErrorCode, PeerScope, Scope, Via};
use keel_system::audit::STATUS_COMMITTED;
use keel_system::audit::api::Flush;
use keel_system::tasks::api::Drain;
use keel_system::{audit, tasks};
use keel_testkit::{Builder, CallOptions, Harness, Reply, Who, tokio};

const OPEN: &str = "relay.order.open";
const RUN: &str = "relay.order.run";
const LOOSE: &str = "relay.order.loose";
const REACT: &str = "relay.order.react";
const REQUEST: &str = "req-relay";
const TOKEN_SCOPE: &str = "keel.error.token_scope";
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Order {
    reacts: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Orders {
    functions: Vec<String>,
    reacts: bool,
}

static RELAY: ModuleDef = ModuleDef {
    id: "relay",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["task"],
    migrations: None,
    init,
};

fn task(function: &str, principal: Principal, reacts: bool) -> TaskSpec {
    TaskSpec {
        function: function.to_owned(),
        params: json!({ "reacts": reacts }),
        principal,
        class: "relay".to_owned(),
        sequence: Vec::new(),
        resumable: true,
        request_id: Some(REQUEST.to_owned()),
    }
}

fn open_orders() -> FunctionDef {
    function::<Orders, Nothing>(OPEN)
        .kind(Kind::Action)
        .level(Level::User)
        .unowned()
        .internal()
        .handler(|call: Call<Orders>| async move {
            let runner = call.require::<dyn TaskRunner>()?;
            let mut principal = call.principal().clone();
            principal.scope = Scope::Functions(vec![RUN.to_owned(), LOOSE.to_owned()]);
            let Orders { functions, reacts } = call.params();
            for function in functions {
                let spec = task(function, principal.clone(), *reacts);
                runner.enqueue(call.tx()?, spec).await?;
            }
            Ok(Nothing {})
        })
}

fn order(name: &str) -> FunctionDef {
    function::<Order, Nothing>(name)
        .kind(Kind::Action)
        .level(Level::User)
        .unowned()
        .internal()
        .handler(|call: Call<Order>| async move {
            if call.params().reacts {
                let panel = Principal {
                    scope: Scope::Full,
                    assistant: None,
                    ..call.principal().clone()
                };
                let options = CallerOptions {
                    request_id: Some(call.request_id().to_owned()),
                    task: None,
                };
                call.require::<dyn Caller>()?
                    .call(panel, REACT, json!({ "reacts": false }), options)
                    .await?;
            }
            Ok(Nothing {})
        })
}

fn init(r: &mut Registrar) -> Result<()> {
    r.function(open_orders())
        .function(order(RUN))
        .function(order(LOOSE))
        .function(order(REACT))
        .steps_for_assistants(&[OPEN, RUN]);
    Ok(())
}

fn composed() -> Builder {
    Harness::new()
        .module(&tasks::MODULE)
        .module(&audit::MODULE)
        .module(&RELAY)
}

async fn open(harness: &Harness, caller: &Principal, functions: &[&str], reacts: bool) -> Reply {
    let caller = Principal {
        scope: Scope::Functions(vec![OPEN.to_owned()]),
        via: Via::Internal,
        ..caller.clone()
    };
    let params = json!({ "functions": functions, "reacts": reacts });
    let options = CallOptions {
        request_id: Some(REQUEST.to_owned()),
        ..CallOptions::default()
    };
    harness.call_with(&caller, OPEN, params, options).await
}

async fn settled(harness: &Harness) {
    let services = harness.registry().services();
    let drain = services
        .get::<Drain>()
        .expect("the tasks module provides it");
    tokio::time::timeout(PATIENCE, drain.drain())
        .await
        .expect("the tasks end in time")
        .expect("the queue is read");
    services
        .get::<Flush>()
        .expect("the audit module provides it")
        .flush()
        .await
        .expect("the worker answers the flush");
}

fn runner(harness: &Harness) -> Arc<dyn TaskRunner> {
    harness
        .registry()
        .services()
        .get::<dyn TaskRunner>()
        .expect("the tasks module provides it")
}

fn name_of(assistant: &Principal) -> String {
    let token = assistant.assistant_token().expect("a token");
    format!("assistant:{token}")
}

fn refused(error: Option<&CallError>, code: ErrorCode, key: &str, function: &str) {
    let error = error.expect("a refusal");
    assert_eq!((error.code, error.key.as_str()), (code, key));
    assert_eq!(error.params["function"], json!(function));
}

#[tokio::test]
async fn what_grows_from_a_call_of_an_assistant_stays_its_own_and_what_does_not_is_named() {
    let harness = composed().boot().await;
    let assistant = harness.assistant(Who::A1, &[AssistantRight::Change]);
    let reply = open(&harness, &assistant, &[RUN], false).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    settled(&harness).await;
    let via = name_of(&assistant);
    assert_eq!(
        harness
            .database()
            .rows("SELECT function || ' ' || via || ' ' || status FROM audit_call WHERE module = 'relay' ORDER BY function")
            .await,
        [
            format!("{OPEN} {via} {STATUS_COMMITTED}"),
            format!("{RUN} {via} {STATUS_COMMITTED}"),
        ]
    );
    assert_eq!(harness.unmarked(REQUEST).await, Vec::<String>::new());

    let reply = open(&harness, &assistant, &[RUN], true).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    settled(&harness).await;
    assert_eq!(harness.unmarked(REQUEST).await, [format!("call {REACT}")]);

    let person = harness.principal(Who::A1);
    let reply = open(&harness, person, &[LOOSE], false).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    settled(&harness).await;
    assert_eq!(
        harness.unmarked(REQUEST).await,
        [
            format!("call {LOOSE}"),
            format!("call {OPEN}"),
            format!("call {REACT}"),
            format!("task {LOOSE}"),
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_task_an_assistant_may_not_run_is_never_stored_and_takes_the_call_with_it() {
    let harness = composed().boot().await;
    let assistant = harness.assistant(Who::A1, &[AssistantRight::Change]);
    let forbidden = ErrorCode::Forbidden;
    let reply = open(&harness, &assistant, &[RUN, LOOSE], false).await;
    refused(reply.error(), forbidden, TOKEN_SCOPE, LOOSE);
    let outside = harness
        .call_as_principal(&assistant, RUN, json!({ "reacts": false }))
        .await;
    refused(outside.error(), forbidden, "keel.error.internal_only", RUN);

    let runner = runner(&harness);
    let every = || vec!["relay.*".to_owned()];
    let peer = PeerScope {
        functions: every(),
        level: Level::Admin,
        on_behalf: true,
    };
    let within = |scope: Scope| Principal {
        scope,
        ..assistant.clone()
    };
    for caller in [
        within(Scope::Full),
        within(Scope::ReadOnly),
        within(Scope::Peer(peer)),
        within(Scope::Functions(every())),
        within(Scope::Functions(vec![OPEN.to_owned()])),
        Principal {
            assistant: None,
            ..assistant.clone()
        },
    ] {
        let told = format!("{caller:?}");
        let error = runner
            .spawn(task(RUN, caller, false))
            .await
            .expect_err(&told)
            .to_call_error();
        refused(Some(&error), forbidden, TOKEN_SCOPE, RUN);
    }
    assert_eq!(
        harness
            .database()
            .rows("SELECT function FROM task_job")
            .await,
        Vec::<String>::new()
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_queued_task_of_an_assistant_keeps_its_mark_over_a_restart() {
    let first = composed().boot().await;
    let still = runner(&first)
        .quiesce(Id::generate())
        .await
        .expect("the runner started");
    assert_eq!(still, Vec::<Id>::new());
    let assistant = first.assistant(Who::A1, &[AssistantRight::Remove]);
    let reply = open(&first, &assistant, &[RUN], false).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    let database = first.stop().await;
    assert_eq!(
        database.rows("SELECT state FROM task_job").await,
        ["queued"]
    );

    let second = composed().database(database).boot().await;
    settled(&second).await;
    assert_eq!(
        second
            .database()
            .rows("SELECT via || ' ' || status FROM audit_call WHERE function = 'relay.order.run'")
            .await,
        [format!("{} {STATUS_COMMITTED}", name_of(&assistant))]
    );
    assert_eq!(second.unmarked(REQUEST).await, Vec::<String>::new());
    second.finish().await;
}
