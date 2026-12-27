use std::sync::{LazyLock, Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditSink, SecretCipher};
use keel::types::{CallError, ErrorCode, Scope};
use keel_containers::MANIFEST;
use keel_testkit::{CallOptions, Harness, Who, tokio};

use super::support::eventually;
use super::{OFF, PANEL_SERVER, REMOTE, data, run};

const CHECK: &str = "containers.stack.check";
const SAVE: &str = "containers.stack.save";
const GET: &str = "containers.stack.get";
const DELETE: &str = "containers.stack.delete";
const PLAN: &str = "containers.stack.plan";
const WEB: &str = "INSERT INTO containers_container (id, server_id, engine_id, number, name, project, service, image, kind, shared_ids, status, running, want, created_at, updated_at) SELECT 'web', id, 'placed', 1, 'shop-web', 'shop', 'web', 'nginx:1.29.2', 'own', false, 'running', true, 'running', now(), now() FROM containers_server WHERE node IS NULL";
const PASSWORD: &str = "hunter2-of-the-shop";
const TOKEN: &str = "token-of-the-shop";
const NEXT: &str = "hunter3-of-the-shop";
const NGINX_SHA256: &str = "9853170246fc88228dfdba0fb80e858c7eab07070a919823e0e34a5837992dfa";
const TOKEN_SHA256: &str = "b6e83809fc052f90087cfab90e6a73067d1192d631b2e31ce2588a3bac569705";
const FILE: &str = "services:
  web:
    image: nginx:1.29.2
    ports: ['127.0.0.1:8080:80']
    environment:
      URL: ${URL}
      DB_PASSWORD: ${DB_PASSWORD}
    volumes:
      - ./nginx.conf:/etc/nginx/nginx.conf:ro
      - ./token:/run/token:ro
      - data:/data
volumes:
  data:
";
const STORED: &str = "SELECT line FROM (
        SELECT concat_ws('|', name, value, sealed) AS line FROM containers_stack_variable
        UNION ALL
        SELECT concat_ws('|', name, encode(content, 'escape'), size, mark, secret)
        FROM containers_stack_file
    ) AS stored ORDER BY line COLLATE \"C\"";

static JOURNAL: LazyLock<Arc<Journal>> = LazyLock::new(Arc::default);

pub(super) static JOURNALIST: ModuleDef = ModuleDef {
    id: "journalist",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn AuditSink>(JOURNAL.clone());
        Ok(())
    },
};

#[derive(Default)]
struct Journal(Mutex<Vec<AuditEvent>>);

impl AuditSink for Journal {
    fn record(&self, event: AuditEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub(super) fn recorded(is_wanted: impl Fn(&AuditEvent) -> bool) -> Vec<AuditEvent> {
    let events = JOURNAL.0.lock().unwrap_or_else(PoisonError::into_inner);
    let wanted = events.iter().filter(|event| is_wanted(event));
    wanted.cloned().collect()
}

fn journal(name: &str) -> Vec<AuditEvent> {
    recorded(|event| event.params["name"] == name)
}

fn changed_names(events: &[AuditEvent]) -> Vec<Value> {
    let mut named: Vec<Value> = events
        .iter()
        .map(|event| &event.params)
        .filter(|params| params["variables"].is_object())
        .map(|params| json!([params["revision"], params["variables"], params["files"]]))
        .collect();
    named.sort_by_key(|named| named[0].as_i64());
    named
}

async fn apply(harness: &Harness, file: &str, extra: &[Value]) {
    let mut files = vec![
        json!({ "name": "nginx.conf", "sha256": NGINX_SHA256, "secret": false }),
        json!({ "name": "token", "sha256": TOKEN_SHA256, "secret": true }),
    ];
    files.extend_from_slice(extra);
    let snapshot = json!({
        "file": file,
        "variables": [
            { "name": "DB_PASSWORD", "value": PASSWORD, "secret": true },
            { "name": "URL", "value": "https://shop.example.com", "secret": false },
        ],
        "files": files,
        "services": { "web": { "mark": "former", "engine_id": "placed" } },
    });
    let sealed = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel provides the cipher")
        .seal(snapshot.to_string().as_bytes())
        .expect("a seal");
    let sql = format!("UPDATE containers_stack SET applied_sealed = '{sealed}', state = 'running'");
    run(harness.db(), &sql).await;
}

async fn boot() -> (Harness, String) {
    let harness = Harness::new()
        .product(&MANIFEST)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&JOURNALIST)
        .boot()
        .await;
    let server = harness.database().rows(PANEL_SERVER).await.remove(0);
    (harness, server)
}

fn draft(server: &str, name: &str) -> Value {
    json!({
        "server": server,
        "name": name,
        "file": FILE,
        "variables": [
            { "name": "DB_PASSWORD", "value": PASSWORD, "secret": true },
            { "name": "URL", "value": "https://shop.example.com", "secret": false },
        ],
        "files": [
            { "name": "nginx.conf", "content": "events {}", "secret": false },
            { "name": "token", "content": TOKEN, "secret": true },
        ],
    })
}

fn with(mut params: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().expect("an object") {
        params[name] = value.clone();
    }
    params
}

async fn refused(harness: &Harness, function: &str, params: Value) -> CallError {
    let reply = harness.call(Who::Admin, function, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{function} answered {:?}", reply.data()))
        .clone();
    unspoken(&format!("{error:?}"));
    error
}

fn unspoken(text: &str) {
    for secret in [PASSWORD, TOKEN, NEXT] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[tokio::test]
async fn a_draft_is_checked_saved_and_read_back_and_its_secrets_leave_nowhere() {
    let (harness, server) = boot().await;
    let given = draft(&server, "journaled");

    let bare = with(given.clone(), json!({ "variables": [], "files": [] }));
    let checked = data(&harness, CHECK, bare).await;
    assert_eq!(checked["applicable"], json!(false));
    assert_eq!(checked["missingVariables"], json!(["DB_PASSWORD", "URL"]));
    assert_eq!(checked["missingFiles"], json!(["nginx.conf", "token"]));
    let leaking = FILE.replace("nginx:1.29.2", "${DB_PASSWORD}");
    let checked = data(
        &harness,
        CHECK,
        with(given.clone(), json!({ "file": leaking })),
    )
    .await;
    assert_eq!(
        checked["refusals"][0]["key"],
        json!("containers.compose.secret_not_allowed")
    );
    unspoken(&checked.to_string());
    let checked = data(&harness, CHECK, given.clone()).await;
    assert_eq!(checked["applicable"], json!(true));
    let service = &checked["services"][0];
    assert_eq!(service["image"], json!("nginx:1.29.2"));
    assert_eq!(
        service["ports"],
        json!([{ "address": "127.0.0.1", "published": 8080, "target": 80, "protocol": "tcp" }])
    );
    assert_eq!(service["volumes"][2]["kind"], json!("volume"));
    let changes = checked["changes"].as_array().expect("changes").iter();
    let changes: Vec<Value> = changes
        .map(|change| json!([change["thing"], change["action"], change["name"]]))
        .collect();
    assert_eq!(
        changes,
        [
            json!(["container", "create", "journaled-web"]),
            json!(["volume", "create", "journaled_data"]),
            json!(["network", "create", "journaled_default"]),
        ]
    );
    assert_eq!(
        checked["blocked"],
        json!([{ "key": "containers.server.error.not_connected", "params": {} }])
    );
    let listed = data(&harness, "containers.stack.list", json!({})).await;
    assert_eq!(listed["total"], json!(0));

    let mut told = Vec::new();
    for _ in 0..2 {
        let options = CallOptions {
            idempotency_key: Some("save-once".to_owned()),
            ..CallOptions::default()
        };
        let admin = harness.principal(Who::Admin);
        let reply = harness.call_with(admin, SAVE, given.clone(), options).await;
        told.push(reply.data().expect("a saved draft").clone());
    }
    assert_eq!(told[0], told[1]);
    assert_eq!(told[0]["revision"], json!(1));
    let id = told[0]["id"].clone();
    run(
        harness.db(),
        "UPDATE containers_stack_file SET mark = 'placed'",
    )
    .await;
    let before = harness.database().rows(STORED).await;
    assert_eq!(before.len(), 4);

    let guess = |variables: Value| {
        let files = json!([
            { "name": "nginx.conf", "secret": false },
            { "name": "token", "secret": true },
        ]);
        let changes = json!({ "stack": id, "variables": variables, "files": files });
        with(given.clone(), changes)
    };
    let guessed = guess(json!([
        { "name": "DB_PASSWORD", "value": NEXT, "secret": true },
        { "name": "URL", "value": "https://shop.example.org", "secret": false },
    ]));
    let quiet = guess(json!([
        { "name": "DB_PASSWORD", "secret": true },
        { "name": "URL", "value": "https://shop.example.org", "secret": false },
    ]));
    for params in [guessed, quiet] {
        told.push(data(&harness, CHECK, params).await);
    }
    let tried: Vec<AuditEvent> = journal("journaled")
        .into_iter()
        .filter(|event| event.function == CHECK && event.params["variables"].is_array())
        .collect();
    assert_eq!(tried.len(), 1, "{tried:?}");
    assert_eq!(tried[0].subject.as_deref(), id.as_str());
    assert_eq!(
        tried[0].params,
        json!({
            "name": "journaled", "server": server, "variables": ["DB_PASSWORD"], "files": [],
        })
    );

    let kept = with(
        given.clone(),
        json!({
            "stack": id,
            "revision": 1,
            "variables": [
                { "name": "DB_PASSWORD", "secret": true },
                { "name": "URL", "value": "https://shop.example.org", "secret": false },
            ],
            "files": [
                { "name": "nginx.conf", "content": "events { }", "secret": false },
                { "name": "token", "secret": true },
            ],
        }),
    );
    let saved = data(&harness, SAVE, kept).await;
    assert_eq!(saved["revision"], json!(2));
    assert_eq!(saved["checked"]["applicable"], json!(true));
    let after = harness.database().rows(STORED).await;
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1], "URL|https://shop.example.org");
    assert_eq!(after[2], "nginx.conf|events { }|10|f");
    assert_eq!(after[3], before[3]);
    assert!(after[3].ends_with("|placed|t"));

    let shown = data(&harness, GET, json!({ "id": id })).await;
    assert_eq!(shown["file"], json!(FILE));
    assert_eq!(shown["applied"], json!(false));
    assert_eq!(
        shown["variables"],
        json!([
            { "name": "DB_PASSWORD", "value": null, "secret": true, "set": true },
            { "name": "URL", "value": "https://shop.example.org", "secret": false, "set": true },
        ])
    );
    assert_eq!(shown["files"][0]["content"], json!("events { }"));
    assert_eq!(
        shown["files"][1],
        json!({ "name": "token", "content": null, "size": TOKEN.len(), "secret": true, "set": true })
    );

    let fewer = with(
        given.clone(),
        json!({
            "stack": id,
            "revision": 2,
            "variables": [{ "name": "URL", "secret": false }],
            "files": [{ "name": "nginx.conf", "secret": false }],
        }),
    );
    data(&harness, SAVE, fewer).await;
    let misspelt = with(
        given,
        json!({ "variables": [{ "name": "DB_PASSWORD", "valeu": PASSWORD, "secret": true }] }),
    );
    refused(&harness, SAVE, misspelt).await;
    let mut events = journal("journaled");
    for _ in 0..200 {
        if events.len() == 8 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        events = journal("journaled");
    }
    assert_eq!(events.len(), 8);
    assert_eq!(
        changed_names(&events),
        [
            json!([
                1,
                { "added": ["DB_PASSWORD", "URL"], "changed": [], "removed": [] },
                { "added": ["nginx.conf", "token"], "changed": [], "removed": [] },
            ]),
            json!([
                2,
                { "added": [], "changed": ["URL"], "removed": [] },
                { "added": [], "changed": ["nginx.conf"], "removed": [] },
            ]),
            json!([
                3,
                { "added": [], "changed": [], "removed": ["DB_PASSWORD"] },
                { "added": [], "changed": [], "removed": ["token"] },
            ]),
        ]
    );
    let named = events
        .iter()
        .filter(|event| event.params["files"].is_object());
    for event in named {
        assert_eq!(event.subject.as_deref(), id.as_str());
    }
    told.extend([checked, listed, saved, shown]);
    unspoken(&format!("{told:?} {events:?} {before:?} {after:?}"));
    let answers = "SELECT response_json::text FROM keel_idempotency";
    unspoken(&harness.database().rows(answers).await.concat());
    harness.finish().await;
}

#[tokio::test]
async fn an_old_revision_a_revealed_secret_and_foreign_input_are_refused() {
    let (harness, server) = boot().await;
    run(harness.db(), REMOTE).await;
    let given = draft(&server, "shop");
    let saved = data(&harness, SAVE, given.clone()).await;
    let edit = with(
        given.clone(),
        json!({ "stack": saved["id"], "revision": 1 }),
    );
    data(&harness, SAVE, edit.clone()).await;
    let error = refused(&harness, SAVE, edit.clone()).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.key, "containers.stack.error.changed");

    let edit = with(edit, json!({ "revision": 2 }));
    let (one, other) = tokio::join!(
        harness.call(Who::Admin, SAVE, edit.clone()),
        harness.call(Who::Admin, SAVE, edit.clone()),
    );
    let refusals: Vec<&str> = [&one, &other]
        .into_iter()
        .filter_map(|reply| reply.error().map(|error| error.key.as_str()))
        .collect();
    assert_eq!(refusals, ["containers.stack.error.changed"]);

    let edit = with(edit, json!({ "revision": 3 }));
    let long = "x".repeat(32 * 1024 + 1);
    let large = "#".repeat(256 * 1024 + 1);
    let variable = |name: &str, value: Value, secret: bool| json!([{ "name": name, "value": value, "secret": secret }]);
    let file = |name: &str, content: Value, secret: bool| json!([{ "name": name, "content": content, "secret": secret }]);
    for (changes, field, key) in [
        (json!({ "revision": null }), "revision", "revision"),
        (
            json!({ "variables": variable("DB_PASSWORD", Value::Null, false) }),
            "variables[0].value",
            "reveal",
        ),
        (
            json!({ "files": file("token", Value::Null, false) }),
            "files[0].content",
            "reveal",
        ),
        (
            json!({ "variables": variable("NEW", Value::Null, true) }),
            "variables[0].value",
            "missing",
        ),
        (
            json!({ "variables": variable("1ST", json!(""), false) }),
            "variables[0].name",
            "variable",
        ),
        (
            json!({ "variables": variable("LONG", json!(long), false) }),
            "variables[0].value",
            "large",
        ),
        (
            json!({ "files": file("../token", json!(""), false) }),
            "files[0].name",
            "file",
        ),
        (
            json!({ "files": file("..", json!(""), false) }),
            "files[0].name",
            "file",
        ),
        (
            json!({ "files": file("token", json!(large), false) }),
            "files[0].content",
            "large",
        ),
        (json!({ "file": large }), "file", "large"),
        (json!({ "name": "Shop" }), "name", "name"),
        (json!({ "server": "nowhere" }), "server", "server"),
        (json!({ "server": "zz-silent" }), "server", "moved"),
        (
            json!({ "variables": [
                { "name": "URL", "value": "a", "secret": false },
                { "name": "URL", "value": "b", "secret": false },
            ] }),
            "variables[1].name",
            "twice",
        ),
        (json!({ "stack": null }), "name", "exists"),
    ] {
        let error = refused(&harness, SAVE, with(edit.clone(), changes)).await;
        assert_eq!(error.fields.len(), 1, "{error:?}");
        assert_eq!(error.fields[0].path, field);
        let key = format!("containers.stack.error.{key}");
        assert_eq!(error.fields[0].key.as_deref(), Some(key.as_str()));
    }
    let many: Vec<Value> = (0..65)
        .map(|index| json!({ "name": format!("f{index}"), "content": "", "secret": false }))
        .collect();
    let error = refused(&harness, SAVE, with(edit, json!({ "files": many }))).await;
    assert_eq!(error.fields[0].path, "files");

    let content = "x".repeat(256 * 1024);
    let filled: Vec<Value> = (0..15)
        .map(|index| json!({ "name": format!("f{index}"), "content": content, "secret": false }))
        .collect();
    let big = with(draft(&server, "large"), json!({ "files": filled }));
    let saved = data(&harness, SAVE, big.clone()).await;
    let mut files: Vec<Value> = (0..15)
        .map(|index| json!({ "name": format!("f{index}"), "secret": false }))
        .collect();
    files.push(json!({ "name": "f15", "content": content, "secret": false }));
    let bigger = with(
        big,
        json!({ "stack": saved["id"], "revision": 1, "files": files }),
    );
    let error = refused(&harness, SAVE, bigger).await;
    assert_eq!(error.fields[0].path, "files[15].content");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("containers.stack.error.total")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_draft_with_refusals_is_saved_and_only_a_draft_is_deleted() {
    let (harness, server) = boot().await;
    let written = with(
        draft(&server, "written"),
        json!({ "file": format!("{FILE}secrets:\n  key:\n    content: {NEXT}\n") }),
    );
    let checked = data(&harness, CHECK, written.clone()).await;
    assert_eq!(
        checked["refusals"][0]["key"],
        json!("containers.compose.secret_in_text")
    );
    unspoken(&checked.to_string());
    let error = refused(&harness, SAVE, written).await;
    assert_eq!(error.fields[0].path, "file");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("containers.compose.secret_in_text")
    );
    assert_eq!(error.fields[0].params["line"], json!(16));
    let stacks = "SELECT id FROM containers_stack";
    assert!(harness.database().rows(stacks).await.is_empty());
    let events = journal("written");
    assert_eq!(events.len(), 1);
    unspoken(&format!("{events:?}"));

    let broken = with(
        draft(&server, "shop"),
        json!({ "file": "name: other\nservices:\n  api:\n    build: ./api\n    privileged: true\n  web:\n    image: nginx:1\nversion: '3'\n" }),
    );
    let saved = data(&harness, SAVE, broken.clone()).await;
    assert_eq!(saved["checked"]["applicable"], json!(false));
    let refusals = saved["checked"]["refusals"].as_array().expect("refusals");
    let told: Vec<Value> = refusals
        .iter()
        .map(|refusal| json!([refusal["line"], refusal["column"], refusal["key"]]))
        .collect();
    assert_eq!(
        told,
        [
            json!([4, 5, "containers.compose.build"]),
            json!([5, 5, "containers.compose.privileged"]),
        ]
    );
    let services = saved["checked"]["services"].as_array().expect("services");
    assert_eq!(services.len(), 1);
    assert_eq!(services[0]["name"], json!("web"));
    assert_eq!(
        saved["checked"]["notes"],
        json!([{ "key": "containers.compose.version_ignored", "line": 8, "column": 1 }])
    );
    let renamed = with(broken, json!({ "file": format!("name: other\n{FILE}") }));
    let checked = data(&harness, CHECK, with(renamed, json!({ "name": "blog" }))).await;
    assert_eq!(
        checked["refusals"][0]["key"],
        json!("containers.stack.refusal.other_name")
    );
    assert_eq!(checked["refusals"][0]["line"], json!(1));
    assert_eq!(checked["refusals"][0]["column"], json!(7));
    assert_eq!(checked["services"][0]["name"], json!("web"));
    data(&harness, DELETE, json!({ "id": saved["id"] })).await;
    assert!(harness.database().rows(STORED).await.is_empty());

    let given = draft(&server, "shop");
    let saved = data(&harness, SAVE, given.clone()).await;
    apply(&harness, FILE, &[]).await;
    run(harness.db(), WEB).await;
    let edit = with(
        given,
        json!({
            "stack": saved["id"],
            "revision": 1,
            "file": FILE.replace("1.29.2", "1.29.4"),
            "variables": [
                { "name": "DB_PASSWORD", "value": NEXT, "secret": true },
                { "name": "URL", "secret": false },
            ],
        }),
    );
    data(&harness, SAVE, edit.clone()).await;
    let edit = with(
        edit,
        json!({
            "variables": [
                { "name": "DB_PASSWORD", "secret": true },
                { "name": "URL", "secret": false },
            ],
        }),
    );
    let checked = data(&harness, CHECK, edit.clone()).await;
    let change = &checked["changes"][0];
    assert_eq!(change["name"], json!("shop-web"));
    assert_eq!(change["action"], json!("recreate"));
    assert_eq!(change["why"], Value::Null);
    assert_eq!(
        change["reasons"],
        json!([
            { "field": "environment", "name": "DB_PASSWORD", "was": null, "now": null, "hidden": true, "line": 7 },
            { "field": "image", "name": null, "was": "nginx:1.29.2", "now": "nginx:1.29.4", "hidden": false, "line": 3 },
        ])
    );
    unspoken(&checked.to_string());

    let settings = FILE.replace("    ports:", "    env_file: ./shop.env\n    ports:");
    let placed = json!({ "name": "shop.env", "sha256": "0".repeat(64), "secret": true });
    let held = with(
        placed.clone(),
        json!({ "content": format!("KEY={TOKEN}\nMODE=shop") }),
    );
    apply(&harness, &settings, &[held]).await;
    let given = with(
        draft(&server, "shop"),
        json!({
            "stack": saved["id"],
            "file": settings,
            "files": [
                { "name": "nginx.conf", "secret": false },
                { "name": "shop.env", "content": format!("KEY={NEXT}\nMODE=shop"), "secret": true },
                { "name": "token", "secret": true },
            ],
        }),
    );
    let checked = data(&harness, CHECK, given.clone()).await;
    assert_eq!(checked["changes"][0]["action"], json!("recreate"));
    let reasons = checked["changes"][0]["reasons"]
        .as_array()
        .expect("reasons");
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert_eq!(reasons[0]["field"], json!("file_content"));
    assert_eq!(reasons[0]["name"], json!("shop.env"));
    assert_eq!(reasons[0]["hidden"], json!(true));
    unspoken(&checked.to_string());
    apply(&harness, &settings, &[placed]).await;
    let checked = data(&harness, CHECK, given.clone()).await;
    assert_eq!(checked["changes"][0]["action"], json!("recreate"));
    assert_eq!(checked["changes"][0]["reasons"], json!([]));
    assert_eq!(checked["changesUnknown"], json!(true));
    apply(&harness, &"#".repeat(4 * 1024 * 1024), &[]).await;
    let error = refused(&harness, CHECK, given).await;
    assert_eq!(error.code, ErrorCode::Internal);

    let error = refused(&harness, CHECK, with(edit, json!({ "name": "blog" }))).await;
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("containers.stack.error.renamed")
    );
    let error = refused(&harness, DELETE, json!({ "id": saved["id"] })).await;
    assert_eq!(error.key, "containers.stack.error.applied");
    harness.finish().await;
}

#[tokio::test]
async fn a_kept_secret_file_that_first_becomes_an_env_file_is_told_to_the_audit() {
    let (harness, server) = boot().await;
    let bare = "services:\n  app:\n    image: nginx:1.29\n";
    let attached = format!("{bare}    env_file: kept.env\n");
    let files = json!([{ "name": "kept.env", "content": "KEY=a$GUESS\n", "secret": true }]);
    let given = with(
        draft(&server, "attached"),
        json!({ "file": bare, "variables": [], "files": files }),
    );
    let saved = data(&harness, SAVE, given.clone()).await;
    let files = json!([{ "name": "kept.env", "secret": true }]);
    let changes = json!({ "stack": saved["id"], "file": attached, "files": files });
    let given = with(given, changes);
    let guess = json!([{ "name": "GUESS", "value": "b", "secret": false }]);
    let guessed = with(given.clone(), json!({ "variables": guess }));
    let told = || {
        let events = journal("attached").into_iter();
        let events = events.filter(|event| event.function == CHECK);
        let params = events.map(|event| event.params);
        let named = params.filter(|params| params["variables"].is_array());
        named.collect::<Vec<Value>>()
    };
    for (params, refusals) in [(given, 1), (guessed.clone(), 0)] {
        let before = told().len();
        let checked = data(&harness, CHECK, params).await;
        let found = checked["refusals"].as_array().expect("the refusals");
        assert_eq!(found.len(), refusals, "{checked}");
        let named = json!({
            "name": "attached", "server": server, "variables": [], "files": ["kept.env"],
        });
        assert_eq!(told()[before..], [named]);
    }
    let revision = json!({ "revision": saved["revision"] });
    data(&harness, SAVE, with(guessed.clone(), revision)).await;
    let before = told().len();
    data(&harness, CHECK, guessed).await;
    assert_eq!(told().len(), before);

    let saves = || {
        let events = journal("attached").into_iter();
        let events = events.filter(|event| event.params["variables"].is_object());
        let named = events.map(|event| json!([event.params["revision"], event.params["attached"]]));
        let mut named: Vec<Value> = named.collect();
        named.sort_by_key(|named| named[0].as_i64());
        named
    };
    eventually("both saves are told", async || saves().len() == 2).await;
    assert_eq!(saves(), [json!([1, []]), json!([2, ["kept.env"]])]);
    harness.finish().await;
}

#[tokio::test]
async fn a_guess_at_a_kept_secret_file_is_answered_alike() {
    let (harness, server) = boot().await;
    let text = |guess: &str| {
        format!(
            "services:\n  app:\n    image: nginx:1.29\n    volumes: ['./configs.guess:/run/kept:ro']\n    configs: [guess]\nconfigs:\n  guess:\n    content: {guess}\n"
        )
    };
    let files = json!([{ "name": "configs.guess", "content": TOKEN, "secret": true }]);
    let given = with(
        draft(&server, "guessed"),
        json!({ "file": text("other"), "variables": [], "files": files }),
    );
    let id = data(&harness, SAVE, given.clone()).await["id"].clone();
    let files = json!([{ "name": "configs.guess", "secret": true }]);
    let mut told = Vec::new();
    for guess in [TOKEN, "other"] {
        let changes = json!({ "stack": id, "file": text(guess), "files": files });
        let checked = data(&harness, CHECK, with(given.clone(), changes)).await;
        assert_eq!(
            checked["refusals"][0]["key"],
            json!("containers.stack.refusal.file_name")
        );
        told.push(checked.to_string());
    }
    assert_eq!(told[0], told[1]);
    harness.finish().await;
}

#[tokio::test]
async fn other_levels_a_read_only_token_and_a_turned_off_part_are_refused() {
    let (harness, server) = boot().await;
    let given = draft(&server, "shop");
    let pick = json!({ "id": "absent" });
    let apply = json!({ "id": "absent", "revision": 1, "plan": "0" });
    let calls = [
        (CHECK, given.clone()),
        (SAVE, given),
        (GET, pick.clone()),
        (PLAN, pick.clone()),
        ("containers.stack.apply", apply),
        ("containers.stack.start", pick.clone()),
        ("containers.stack.stop", pick.clone()),
        ("containers.stack.restart", pick.clone()),
        ("containers.stack.remove", pick.clone()),
        (DELETE, pick),
    ];
    for (function, params) in &calls {
        for who in [Who::Reseller, Who::A1] {
            let reply = harness.call(who, function, params.clone()).await;
            let code = reply.error().map(|error| error.code);
            assert_eq!(code, Some(ErrorCode::Forbidden), "{function}");
        }
    }
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let writing = || {
        let calls = calls.iter();
        calls.filter(|(function, _)| ![GET, PLAN].contains(function))
    };
    for (function, params) in writing() {
        let reply = harness
            .call_as_principal(&reader, function, params.clone())
            .await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.token_read_only"), "{function}");
    }
    reader.scope = Scope::Functions(vec![GET.to_owned(), "containers.stack.list".to_owned()]);
    for (function, params) in writing() {
        let reply = harness
            .call_as_principal(&reader, function, params.clone())
            .await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.token_scope"), "{function}");
    }

    let part = "containers.stack";
    data(&harness, OFF, json!({ "ids": [part] })).await;
    for _ in 0..200 {
        if harness.registry().components().off().contains(part) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    for (function, params) in calls {
        let reply = harness.call(Who::Admin, function, params).await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.component_off"), "{function}");
    }
    harness.finish().await;
}
