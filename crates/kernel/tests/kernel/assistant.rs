use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_sdk::system::{AuditEvent, AuditOutcome, AuditSink};
use keel_testkit::{CallOptions, Harness, Who};
use keel_types::ErrorCode;

const LOOK: &str = "den.item.look";
const PEEK: &str = "den.item.peek";
const WRITE: &str = "den.item.write";
const DROP: &str = "den.item.drop";
const DOOR: &str = "den.door.look";
const VAULT: &str = "den.vault.look";
const STEP: &str = "den.vault.step";
const INTERNAL_ONLY: &str = "keel.error.internal_only";
const ONE: &str = "keel.error.assistant.one";
const SETUP: &str = "keel.setup.admin";
const TOKEN_SCOPE: &str = "keel.error.token_scope";

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Way {
    to: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Several {
    ids: Vec<String>,
}

#[derive(Default)]
struct Trail(Mutex<Vec<AuditEvent>>);

impl Trail {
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

impl AuditSink for Trail {
    fn record(&self, event: AuditEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

static TRAIL: LazyLock<Arc<Trail>> = LazyLock::new(Arc::default);

static DEN: ModuleDef = ModuleDef {
    id: "den",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn reading(name: &str) -> FunctionDef {
    function::<Nothing, Nothing>(name)
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
}

fn inner(name: &str) -> FunctionDef {
    function::<Nothing, Nothing>(name)
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .internal()
        .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
}

fn init(r: &mut Registrar) -> Result<()> {
    r.function(reading(LOOK))
        .function(reading(PEEK))
        .function(inner(VAULT))
        .function(inner(STEP))
        .function(
            function::<Nothing, Nothing>(WRITE)
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Way, Value>(DOOR)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|call: Call<Way>| async move {
                    let to = call.params().to.clone();
                    match to.as_str() {
                        PEEK => call.invoke(PEEK, json!({})).await,
                        STEP => call.invoke_internal(STEP, json!({})).await,
                        _ => call.invoke_internal(VAULT, json!({})).await,
                    }
                }),
        )
        .function(
            function::<Several, Nothing>(DROP)
                .kind(Kind::Action)
                .key("ids")
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Several>| async { Ok(Nothing {}) }),
        )
        .for_assistants(AssistantRight::Read, &[LOOK, DOOR])
        .for_assistants(AssistantRight::Remove, &[DROP])
        .steps_for_assistants(&[STEP])
        .provide::<dyn AuditSink>(TRAIL.clone());
    Ok(())
}

#[tokio::test]
async fn an_assistant_reads_what_was_given_to_it_alone_and_every_call_of_it_is_audited() {
    let harness = Harness::new().module(&DEN).boot().await;
    let person = harness.principal(Who::Owner).clone();
    let assistant = harness.assistant(Who::Owner, &[]);
    for (n, (func, params, refused)) in [
        (LOOK, json!({}), None),
        (DOOR, json!({ "to": PEEK }), None),
        (DOOR, json!({ "to": STEP }), None),
        (DOOR, json!({ "to": VAULT }), Some((VAULT, TOKEN_SCOPE))),
        (STEP, json!({}), Some((STEP, INTERNAL_ONLY))),
        (PEEK, json!({}), Some((PEEK, TOKEN_SCOPE))),
        (WRITE, json!({}), Some((WRITE, TOKEN_SCOPE))),
        (SETUP, json!({}), Some((SETUP, TOKEN_SCOPE))),
    ]
    .into_iter()
    .enumerate()
    {
        let request_id = format!("req-den-{n}");
        let options = || CallOptions {
            request_id: Some(request_id.clone()),
            ..CallOptions::default()
        };
        let reply = harness
            .call_with(&assistant, func, params.clone(), options())
            .await;
        match refused {
            None => assert!(reply.data().is_some(), "{func}: {:?}", reply.error()),
            Some((name, key)) => {
                let error = reply.error().expect("the call is refused");
                assert_eq!(error.code, ErrorCode::Forbidden, "{func}");
                assert_eq!(error.key, key, "{func}");
                assert_eq!(error.params["function"], json!(name), "{func}");
            }
        }
        let trail = TRAIL.of(&request_id);
        assert_eq!(trail.len(), 1, "{func}");
        assert_eq!(trail[0].function, func);
        assert_eq!(trail[0].principal.scope, assistant.scope);
        assert_eq!(trail[0].principal.assistant, assistant.assistant);
        assert_eq!(
            matches!(trail[0].outcome, AuditOutcome::Failed { .. }),
            refused.is_some(),
            "{func}"
        );
    }
    for (func, params) in [
        (LOOK, json!({})),
        (PEEK, json!({})),
        (DOOR, json!({ "to": VAULT })),
    ] {
        let reply = harness
            .call_with(
                &person,
                func,
                params,
                CallOptions {
                    request_id: Some("req-den-person".to_owned()),
                    ..CallOptions::default()
                },
            )
            .await;
        assert!(reply.data().is_some(), "{func}: {:?}", reply.error());
    }
    assert!(TRAIL.of("req-den-person").is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_call_of_an_assistant_names_one_object_and_a_call_of_a_person_any_number() {
    let harness = Harness::new().module(&DEN).boot().await;
    let person = harness.principal(Who::A1).clone();
    let assistant = harness.assistant(Who::A1, &[AssistantRight::Remove]);
    for (caller, ids, refused) in [
        (&assistant, json!(["a"]), None),
        (&assistant, json!(["a", "b"]), Some(ONE)),
        (&assistant, json!(["a", "a"]), Some(ONE)),
        (&person, json!(["a", "b"]), None),
    ] {
        let reply = harness
            .call_as_principal(caller, DROP, json!({ "ids": ids }))
            .await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, refused, "{ids}");
    }
    harness.finish().await;
}
