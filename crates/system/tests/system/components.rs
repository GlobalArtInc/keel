use std::time::Duration;

use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::limit::{LimitDef, Unit};
use keel_sdk::prelude::*;
use keel_sdk::schemars::schema_for;
use keel_sdk::serde_json;
use keel_sdk::system::Caller;
use keel_system::cron::api::{CronJob, Outcome, Scheduler};
use keel_system::notify::api::{EVENT_PROBLEM_CLEARED, ProblemSource, Problems, Raise, Severity};
use keel_system::notify::{POLL_JOB, PROBLEM_LIST};
use keel_testkit::{CallOptions, Harness, Reply, TestDatabase, Who, tokio};

const BOOTED: &str = "2026-10-04T12:00:00Z";
const PATIENCE: Duration = Duration::from_secs(15);
const HIDDEN_JOB: &str = "yard.dock.sweep";
const EN: &str = r#"{ "yard": { "brand": "Yard", "component": { "title": "Dock" } } }"#;

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: VERSION,
    requires: &["cron", "notify"],
    migrations: None,
    init,
};

static PRODUCT: ProductManifest = ProductManifest {
    id: "yard",
    name: "yard.brand",
    version: "0.1.0",
    api: keel_sdk::types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "yard.logo",
        hue: 200,
        chroma: 0.1,
    },
    modules: &[&YARD, &super::svc::DEPOT],
    companion: false,
    bridges: &[],
    menu: &[],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[],
    assets: &[],
    setup: None,
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

fn init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Nothing, Nothing>("yard.dock.touch")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .contribute(ComponentDef::new("yard.dock", "yard.component.title").covers(["depot.crates"]))
    .contribute(CronJob::new(HIDDEN_JOB, "0 3 * * *", |_| async { Ok(()) }))
    .contribute(ProblemSource::new("yard.dock.problems", |_| async {
        Ok([
            ("yard.dock.broken", "one"),
            ("yard.dock.broken", "two"),
            ("yard.gate.broken", "one"),
        ]
        .map(|(key, subject)| Raise::new(key, subject, Severity::Warning))
        .to_vec())
    }))
    .i18n("en", EN);
    for part in ["yard.dock", "yard.gate"] {
        r.contribute(LimitDef::new(&format!("{part}.max"), Unit::Count))
            .contribute(SettingDef::new(
                &format!("{part}.note"),
                schema_for!(String),
            ));
    }
    Ok(())
}

async fn boot(database: Option<TestDatabase>) -> Harness {
    let builder = Harness::new()
        .product(&PRODUCT)
        .module(&keel_system::svc::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::settings::MODULE)
        .clock(BOOTED.parse::<DateTime<Utc>>().expect("an instant"));
    match database {
        Some(database) => builder.database(database).boot().await,
        None => builder.boot().await,
    }
}

async fn restarted(harness: Harness, off: &[&str]) -> Harness {
    let database = harness.stop().await;
    let record: serde_json::Map<String, Value> = off
        .iter()
        .map(|id| ((*id).to_owned(), json!({ "at": BOOTED, "by": "admin" })))
        .collect();
    database
        .rows(&format!(
            "INSERT INTO keel_kv (key, value) VALUES ('components', '{}') \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value RETURNING key",
            Value::Object(record)
        ))
        .await;
    boot(Some(database)).await
}

async fn call(harness: &Harness, func: &str, params: Value) -> Reply {
    harness
        .call_with(
            harness.principal(Who::Admin),
            func,
            params,
            CallOptions {
                idempotency_key: Some(Id::generate().to_string()),
                ..CallOptions::default()
            },
        )
        .await
}

async fn data(harness: &Harness, func: &str, params: Value) -> Value {
    let reply = call(harness, func, params).await;
    reply
        .data()
        .unwrap_or_else(|| panic!("{func} failed: {:?}", reply.error()))
        .clone()
}

fn named(rows: &Value, key: &str) -> Vec<String> {
    let mut names: Vec<String> = rows
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row[key].as_str())
        .filter(|name| name.starts_with("yard.") || name.starts_with("depot."))
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

async fn listed(harness: &Harness) -> [Vec<String>; 4] {
    let account = harness.fixtures().accounts.a1;
    let all = json!({ "pageSize": 200 });
    let limits = data(harness, "keel.limit.get", json!({ "account": account })).await;
    let settings = data(harness, "settings.list", all.clone()).await;
    let jobs = data(harness, "cron.job.list", all).await;
    let kinds = data(harness, "svc.kinds", json!({})).await;
    [
        named(&limits["limits"], "key"),
        named(&settings["data"], "key"),
        named(&jobs["data"], "id"),
        named(&kinds["data"], "kind"),
    ]
}

async fn open_service(harness: &Harness, kind: &str, id: &str) -> Reply {
    let params = json!({
        "externalId": id,
        "account": { "origin": "bill", "externalId": id },
        "params": { "quota": 1 },
    });
    call(harness, &format!("svc.{kind}.open"), params).await
}

fn scheduler(harness: &Harness) -> Arc<Scheduler> {
    harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the scheduler")
}

async fn run(harness: &Harness, job: &str) {
    let scheduler = scheduler(harness);
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !scheduler.is_leader() {
        assert!(tokio::time::Instant::now() < deadline, "no leader");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    harness
        .clock()
        .advance(keel_sdk::chrono::Duration::milliseconds(1));
    let started = scheduler.run_now(job).await.expect("the job starts");
    let outcome = tokio::time::timeout(PATIENCE, scheduler.wait(started.run))
        .await
        .expect("the job ends in time")
        .expect("the outcome is read");
    assert_eq!(outcome, Outcome::Ok);
}

async fn open_problems(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT key || ' ' || subject FROM notify_problem WHERE cleared_at IS NULL ORDER BY key, subject")
        .await
}

async fn told(harness: &Harness) -> [String; 2] {
    let messages = harness
        .database()
        .rows("SELECT count(*)::text FROM notify_message")
        .await;
    let cleared = harness
        .database()
        .rows(&format!(
            "SELECT count(*)::text FROM keel_outbox WHERE type = '{EVENT_PROBLEM_CLEARED}'"
        ))
        .await;
    [messages.join(""), cleared.join("")]
}

async fn counted(harness: &Harness) -> (Value, Value) {
    let listed = data(
        harness,
        PROBLEM_LIST,
        json!({ "filters": [{ "key": "open", "value": "true" }] }),
    )
    .await;
    let http = harness.http().await;
    let answer = http.get(Who::Admin, "/api/v1/boot").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let boot = answer.json();
    http.stop().await.expect("the server stops");
    (listed["total"].clone(), boot["problems"]["open"].clone())
}

#[tokio::test]
async fn a_turned_off_component_leaves_the_lists_sells_nothing_and_keeps_its_problems_silent() {
    let everything = [
        vec!["yard.dock.max".to_owned(), "yard.gate.max".to_owned()],
        vec!["yard.dock.note".to_owned(), "yard.gate.note".to_owned()],
        vec![HIDDEN_JOB.to_owned()],
        vec!["depot.boxes".to_owned(), "depot.crates".to_owned()],
    ];
    let all_broken = [
        "yard.dock.broken one",
        "yard.dock.broken two",
        "yard.gate.broken one",
    ];
    let harness = boot(None).await;
    assert_eq!(listed(&harness).await, everything);
    let sold = open_service(&harness, "depot.crates", "sold").await;
    assert_eq!(sold.status(), 200, "{:?}", sold.error());
    run(&harness, POLL_JOB).await;
    assert_eq!(open_problems(&harness).await, all_broken);

    let harness = restarted(harness, &["yard.dock"]).await;
    assert_eq!(
        listed(&harness).await,
        [
            vec!["yard.gate.max".to_owned()],
            vec!["yard.gate.note".to_owned()],
            Vec::new(),
            vec!["depot.boxes".to_owned()],
        ]
    );
    assert_eq!(counted(&harness).await, (json!(1), json!(1)));
    run(&harness, HIDDEN_JOB).await;

    let refused = open_service(&harness, "depot.crates", "unsold").await;
    assert_eq!(refused.status(), 403);
    let error = refused.error().expect("a refusal");
    assert_eq!(error.key, "keel.error.component_off");
    assert_eq!(
        json!(error.params),
        json!({ "component": "yard.dock", "name": "Dock" })
    );
    let other = open_service(&harness, "depot.boxes", "other").await;
    assert_eq!(other.status(), 200, "{:?}", other.error());
    data(
        &harness,
        "svc.depot.crates.suspend",
        json!({ "externalId": "sold" }),
    )
    .await;

    let before = told(&harness).await;
    assert_eq!(before[1], "0");
    let caller = harness
        .registry()
        .services()
        .get::<dyn Caller>()
        .expect("the caller");
    Problems::clear(caller.as_ref(), "yard.dock.broken", "one")
        .await
        .expect("the clear passes");
    let raised = Problems::raise(
        caller.as_ref(),
        Raise::new("yard.dock.broken", "three", Severity::Critical),
    )
    .await
    .expect("the raise passes");
    assert!(!raised.open);
    run(&harness, POLL_JOB).await;
    assert_eq!(open_problems(&harness).await, ["yard.gate.broken one"]);
    assert_eq!(told(&harness).await, before);

    let harness = restarted(harness, &[]).await;
    assert_eq!(listed(&harness).await, everything);
    run(&harness, POLL_JOB).await;
    assert_eq!(open_problems(&harness).await, all_broken);
    assert_ne!(told(&harness).await[0], before[0]);
    harness.finish().await;
}
