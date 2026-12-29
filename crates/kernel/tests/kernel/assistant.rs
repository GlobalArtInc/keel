use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_sdk::system::{AuditEvent, AuditOutcome, AuditSink};
use keel_testkit::{CallOptions, Harness, Who};
use keel_types::{AssistantScope, ErrorCode, Scope};

const LOOK: &str = "den.item.look";
const PEEK: &str = "den.item.peek";
const WRITE: &str = "den.item.write";
const DOOR: &str = "den.door.look";
const VAULT: &str = "den.vault.look";
const SETUP: &str = "keel.setup.admin";
const TOKEN_SCOPE: &str = "keel.error.token_scope";

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Way {
    inside: bool,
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

fn init(r: &mut Registrar) -> Result<()> {
    r.function(reading(LOOK))
        .function(reading(PEEK))
        .function(
            function::<Nothing, Nothing>(WRITE)
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Nothing, Nothing>(VAULT)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .internal()
                .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
        )
        .function(
            function::<Way, Value>(DOOR)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|call: Call<Way>| async move {
                    if call.params().inside {
                        call.invoke_internal(VAULT, json!({})).await
                    } else {
                        call.invoke(PEEK, json!({})).await
                    }
                }),
        )
        .for_assistants(AssistantRight::Read, &[LOOK, DOOR])
        .provide::<dyn AuditSink>(TRAIL.clone());
    Ok(())
}

#[tokio::test]
async fn an_assistant_reads_what_was_given_to_it_alone_and_every_call_of_it_is_audited() {
    let harness = Harness::new().module(&DEN).boot().await;
    let person = harness.principal(Who::Owner).clone();
    let mut assistant = person.clone();
    assistant.scope = Scope::Assistant(AssistantScope {
        token: Id::generate(),
        change: false,
        remove: false,
    });
    for (n, (func, params, refused)) in [
        (LOOK, json!({}), None),
        (DOOR, json!({ "inside": false }), None),
        (DOOR, json!({ "inside": true }), Some(VAULT)),
        (PEEK, json!({}), Some(PEEK)),
        (WRITE, json!({}), Some(WRITE)),
        (SETUP, json!({}), Some(SETUP)),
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
            Some(name) => {
                let error = reply.error().expect("the call is refused");
                assert_eq!(error.code, ErrorCode::Forbidden, "{func}");
                assert_eq!(error.key, TOKEN_SCOPE, "{func}");
                assert_eq!(error.params["function"], json!(name), "{func}");
            }
        }
        let trail = TRAIL.of(&request_id);
        assert_eq!(trail.len(), 1, "{func}");
        assert_eq!(trail[0].function, func);
        assert_eq!(trail[0].principal.scope, assistant.scope);
        assert_eq!(
            matches!(trail[0].outcome, AuditOutcome::Failed { .. }),
            refused.is_some(),
            "{func}"
        );
    }
    for (func, params) in [
        (LOOK, json!({})),
        (PEEK, json!({})),
        (DOOR, json!({ "inside": true })),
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
