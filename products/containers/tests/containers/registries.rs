use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::{AuditEvent, AuditSink};
use keel::types::ErrorCode;
use keel_containers::MANIFEST;
use keel_containers_core::api::{Fault, Login, Refused, Registries, RegistryProbe};
use keel_testkit::{CallOptions, Harness, Who, tokio};
use tokio::sync::Semaphore;

use crate::{data, refusal, run};

const LIST: &str = "containers.registry.list";
const GET: &str = "containers.registry.get";
const CREATE: &str = "containers.registry.create";
const UPDATE: &str = "containers.registry.update";
const DELETE: &str = "containers.registry.delete";
const CHECK: &str = "containers.registry.check";
const EXPORT: &str = "/api/v1/x/keel/export";
const PASSWORD: &str = "hunter2-of-the-registry";
const PAUSE: Duration = Duration::from_millis(20);

static WATCH: LazyLock<Arc<Watch>> = LazyLock::new(Arc::default);
static GATE: Semaphore = Semaphore::const_new(0);

static WATCHER: ModuleDef = ModuleDef {
    id: "watcher",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn AuditSink>(WATCH.clone())
            .provide::<dyn RegistryProbe>(WATCH.clone());
        Ok(())
    },
};

type Asked = (String, Option<(String, String)>);

#[derive(Default)]
struct Watch {
    asked: Mutex<Vec<Asked>>,
    events: Mutex<Vec<AuditEvent>>,
}

impl AuditSink for Watch {
    fn record(&self, event: AuditEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

#[async_trait]
impl RegistryProbe for Watch {
    async fn check(&self, host: &str, login: Option<&Login>) -> Result<(), Fault> {
        let told = login.map(|login| (login.user().to_owned(), login.password().to_owned()));
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((host.to_owned(), told));
        if host.starts_with("held.") && login.is_none() {
            GATE.acquire().await.expect("the gate").forget();
        }
        match host.split('.').next() {
            Some("silent") => Err(Fault::Unreachable),
            Some("untrusted") => Err(Fault::Certificate),
            Some("page") => Err(Fault::NotRegistry),
            Some("closed") if login.is_none() => Err(Fault::LoginRefused(Refused::Missing)),
            Some("foreign") => Err(Fault::LoginRefused(Refused::Elsewhere)),
            _ if login.is_some_and(|login| login.password() != PASSWORD) => {
                Err(Fault::LoginRefused(Refused::Wrong))
            }
            _ => Ok(()),
        }
    }
}

fn asked(host: &str) -> Vec<Option<(String, String)>> {
    let asked = WATCH.asked.lock().unwrap_or_else(PoisonError::into_inner);
    asked
        .iter()
        .filter(|(place, _)| place == host)
        .map(|(_, login)| login.clone())
        .collect()
}

fn told(user: &str) -> Option<(String, String)> {
    Some((user.to_owned(), PASSWORD.to_owned()))
}

fn journal() -> Vec<AuditEvent> {
    WATCH
        .events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

async fn boot() -> Harness {
    Harness::new()
        .product(&MANIFEST)
        .module(&WATCHER)
        .boot()
        .await
}

fn given(host: &str) -> Value {
    json!({ "name": "Own", "host": host, "login": "ci", "password": PASSWORD })
}

fn with(mut params: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().expect("an object") {
        params[name] = value.clone();
    }
    params
}

fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), format!("containers.registry.error.{key}"))
}

async fn refused(harness: &Harness, func: &str, params: Value) -> (String, String) {
    let reply = harness.call(Who::Admin, func, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()));
    let said = format!("{error:?}");
    assert!(!said.contains(PASSWORD), "{said}");
    match error.fields.as_slice() {
        [field] => (field.path.clone(), field.key.clone().unwrap_or_default()),
        _ => (String::new(), error.key.clone()),
    }
}

async fn stored(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT concat_ws('|', name, host, login, error) FROM containers_registry ORDER BY host")
        .await
}

async fn sealed(harness: &Harness, host: &str) -> Vec<String> {
    harness
        .database()
        .rows(&format!(
            "SELECT coalesce(password_sealed, '') FROM containers_registry WHERE host = '{host}'"
        ))
        .await
}

fn id(row: &Value) -> Value {
    row["id"].clone()
}

#[tokio::test]
async fn a_password_is_checked_sealed_and_told_only_to_the_agent() {
    let harness = boot().await;
    let host = "told.example.com:5000";
    let created = data(&harness, CREATE, given(" Told.Example.com:5000 ")).await;
    assert_eq!(created["host"], json!(host));
    assert_eq!(created["error"], Value::Null);
    assert!(created["checkedAt"].is_string());
    assert_eq!(asked(host), [told("ci")]);

    let sealed = sealed(&harness, host).await.remove(0);
    let http = harness.http().await;
    let mut said = vec![created.to_string(), sealed.clone()];
    said.push(
        data(&harness, GET, json!({ "id": id(&created) }))
            .await
            .to_string(),
    );
    for format in ["csv", "json"] {
        let body = json!({ "func": LIST, "format": format });
        let exported = http.post(Who::Admin, EXPORT, &body).await;
        assert!(exported.body.contains(host), "{exported:?}");
        said.push(exported.body);
    }
    http.stop().await.expect("the server stops");
    let written = harness
        .call_with(
            harness.principal(Who::Admin),
            CREATE,
            given("keyed.example.com"),
            CallOptions {
                idempotency_key: Some("registry-keyed".to_owned()),
                ..CallOptions::default()
            },
        )
        .await;
    assert!(written.error().is_none(), "{:?}", written.error());
    said.extend(
        harness
            .database()
            .rows("SELECT response_json::text FROM keel_idempotency")
            .await,
    );
    let mut events = Vec::new();
    for _ in 0..200 {
        events = journal();
        if events
            .iter()
            .any(|event| event.params["host"] == "keyed.example.com")
        {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    assert!(events.iter().any(|event| event.function == CREATE));
    said.push(format!("{events:?}"));
    for text in &said {
        assert!(!text.contains(PASSWORD), "{text}");
    }
    assert!(said.iter().filter(|text| text.contains(&sealed)).count() == 1);

    let registries = harness
        .registry()
        .services()
        .get::<dyn Registries>()
        .expect("the module provides the registries");
    let db = Db::from_connection(harness.db().clone());
    let login = registries
        .login_for(&db, host)
        .await
        .expect("the registry")
        .expect("a login");
    assert_eq!((login.user(), login.password()), ("ci", PASSWORD));
    assert!(!format!("{login:?}").contains(PASSWORD));
    let absent = registries.login_for(&db, "absent.example.com").await;
    assert!(absent.expect("an answer").is_none());
    harness.finish().await;
}

#[tokio::test]
async fn the_names_of_docker_hub_are_one_registry() {
    let harness = boot().await;
    let created = data(&harness, CREATE, given("index.docker.io")).await;
    assert_eq!(created["host"], json!("docker.io"));
    for host in ["docker.io", "registry-1.docker.io"] {
        assert_eq!(
            refused(&harness, CREATE, given(host)).await,
            at("host", "exists")
        );
    }
    let registries = harness
        .registry()
        .services()
        .get::<dyn Registries>()
        .expect("the module provides the registries");
    let db = Db::from_connection(harness.db().clone());
    let login = registries.login_for(&db, "registry-1.docker.io").await;
    assert!(login.expect("the registry").is_some());
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_registry_is_kept_and_a_refused_one_is_not() {
    let harness = boot().await;
    for (host, error) in [
        ("silent.example.com", "unreachable"),
        ("untrusted.example.com", "certificate"),
    ] {
        let created = data(&harness, CREATE, given(host)).await;
        assert_eq!(created["error"], json!(at("", error).1));
    }
    let open = |host: &str| json!({ "name": "Open", "host": host });
    for (params, expected) in [
        (
            with(given("wrong.example.com"), json!({ "password": "other" })),
            at("password", "login_refused"),
        ),
        (open("closed.example.com"), at("login", "login_required")),
        (given("foreign.example.com"), at("host", "login_elsewhere")),
        (given("page.example.com"), at("host", "not_registry")),
        (given("https://a.example.com"), at("host", "host")),
        (given("registry"), at("host", "host")),
        (
            with(open("a.example.com"), json!({ "login": "ci" })),
            at("password", "password"),
        ),
        (
            with(open("a.example.com"), json!({ "password": PASSWORD })),
            at("login", "login"),
        ),
        (
            with(given("a.example.com"), json!({ "login": "c:i" })),
            at("login", "login"),
        ),
        (
            with(given("a.example.com"), json!({ "name": " " })),
            at("name", "name"),
        ),
    ] {
        assert_eq!(refused(&harness, CREATE, params).await, expected);
    }
    let forged = json!({ "host": "a.example.com", "login": "ci", "seen": null, "error": null });
    let forged = with(given("a.example.com"), json!({ "checked": forged }));
    refused(&harness, CREATE, forged).await;
    assert!(asked("a.example.com").is_empty());
    assert_eq!(
        stored(&harness).await,
        [
            "Own|silent.example.com|ci|containers.registry.error.unreachable",
            "Own|untrusted.example.com|ci|containers.registry.error.certificate",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn addresses_of_the_server_itself_are_refused_by_the_real_probe() {
    let harness = Harness::new().product(&MANIFEST).boot().await;
    for host in ["127.0.0.1:5000", "169.254.169.254", "localhost:5000"] {
        assert_eq!(
            refused(&harness, CREATE, given(host)).await,
            at("host", "forbidden"),
            "{host}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_password_never_follows_the_registry_to_a_new_address() {
    let harness = boot().await;
    let (old, new) = ("old.example.com", "new.example.com");
    let created = data(&harness, CREATE, given(old)).await;
    let kept = sealed(&harness, old).await;
    let change = |host: &str, login: Value| json!({ "id": id(&created), "name": "Renamed", "host": host, "login": login });

    let renamed = data(&harness, UPDATE, change(old, json!("ci"))).await;
    assert_eq!(renamed["name"], json!("Renamed"));
    assert_eq!(asked(old).len(), 1);

    for login in ["ci", "other"] {
        assert_eq!(
            refused(&harness, UPDATE, change(new, json!(login))).await,
            at("password", "retype")
        );
    }
    assert!(asked(new).is_empty());
    assert_eq!(stored(&harness).await, ["Renamed|old.example.com|ci"]);

    data(&harness, UPDATE, change(old, json!("robot"))).await;
    assert_eq!(asked(old).last(), Some(&told("robot")));
    assert_eq!(sealed(&harness, old).await, kept);

    let typed = with(change(new, json!("ci")), json!({ "password": PASSWORD }));
    data(&harness, UPDATE, typed).await;
    assert_eq!(asked(new), [told("ci")]);
    assert_ne!(sealed(&harness, new).await, kept);

    data(&harness, UPDATE, change(old, json!(""))).await;
    assert_eq!(asked(old).last(), Some(&None));
    assert_eq!(sealed(&harness, old).await, [""]);
    assert_eq!(stored(&harness).await, ["Renamed|old.example.com"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_check_records_its_outcome_unless_the_registry_changed_meanwhile() {
    let harness = boot().await;
    let created = data(&harness, CREATE, given("later.example.com")).await;
    let pick = json!({ "id": id(&created) });
    run(
        harness.db(),
        "UPDATE containers_registry SET host = 'silent.later.example.com'",
    )
    .await;
    let checked = data(&harness, CHECK, pick.clone()).await;
    assert_eq!(checked["error"], json!(at("", "unreachable").1));

    run(
        harness.db(),
        "UPDATE containers_registry SET host = 'held.example.com', login = NULL, password_sealed = NULL",
    )
    .await;
    let (key, ()) = tokio::join!(refused(&harness, CHECK, pick.clone()), async {
        while asked("held.example.com").is_empty() {
            tokio::time::sleep(PAUSE).await;
        }
        run(
            harness.db(),
            "UPDATE containers_registry SET host = 'moved.example.com', updated_at = updated_at + interval '1 second'",
        )
        .await;
        GATE.add_permits(1);
    });
    assert_eq!(key, at("", "changed"));
    let checked = data(&harness, CHECK, pick).await;
    assert_eq!(checked["error"], Value::Null);

    let deleted = data(&harness, DELETE, json!({ "ids": [id(&created)] })).await;
    assert_eq!(deleted, json!({ "deleted": 1 }));
    assert!(stored(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn only_an_administrator_touches_the_registries() {
    let harness = boot().await;
    for who in [Who::Reseller, Who::A1] {
        for func in [GET, CREATE, UPDATE, DELETE, CHECK] {
            let error = refusal(&harness, who, func).await;
            assert_eq!(error.code, ErrorCode::Forbidden, "{func}: {error:?}");
        }
    }
    harness.finish().await;
}
