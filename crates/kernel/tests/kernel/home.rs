use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use keel_kernel::HttpOptions;
use keel_sdk::limit::Unit;
use keel_sdk::prelude::*;
use keel_sdk::system::{PreferenceSource, Preferences};
use keel_sdk::{Registrar, StatCollector};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};
use keel_types::{DashboardLayout, StatValue};
use tokio::sync::Semaphore;

#[derive(Deserialize, Serialize, JsonSchema)]
struct Row {
    title: String,
    owner: String,
}

struct OneHidden;

#[async_trait]
impl PreferenceSource for OneHidden {
    async fn dashboard(&self, _: Id, _: &Db) -> Result<Option<DashboardLayout>> {
        Ok(Some(DashboardLayout {
            order: vec!["cards.rows".into()],
            hidden: vec!["cards.about".into()],
            shortcuts_hidden: vec!["cards.about".into()],
            ..DashboardLayout::default()
        }))
    }

    async fn preferences(&self, _: Id, _: &Db) -> Result<Preferences> {
        Ok(Preferences::default())
    }
}

fn get<F, Fut>(name: &str, level: Level, answer: F) -> FunctionDef
where
    F: Fn(Call<Value>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    function::<Value, Value>(name)
        .kind(Kind::Get)
        .level(level)
        .unowned()
        .handler(answer)
}

fn load(key: &str) -> StatCollector {
    StatCollector::new(key, Unit::Count, Duration::from_secs(60), |_| async {
        Ok(0.0)
    })
}

static STATS: ModuleDef = ModuleDef {
    id: "stats",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: stats_init,
};

fn stats_init(r: &mut Registrar) -> Result<()> {
    r.function(get("stats.series", Level::User, |call: Call<Value>| async move {
        let query = call.params();
        if query["key"] == json!("slow.load") {
            behind_the_gate().await;
        }
        if query["key"] == json!("cards.refused") {
            return Err(KeelError::not_found("stats.error.key"));
        }
        let instant = |name: &str| -> chrono::DateTime<chrono::Utc> {
            serde_json::from_value(query[name].clone()).expect("an instant")
        };
        let days = (instant("to") - instant("from")).num_days();
        let subject = if query.get("subject").is_some() { 100 } else { 0 };
        Ok(json!({
            "key": query["key"],
            "unit": query["resolution"],
            "points": [{ "at": query["from"], "value": days, "min": 0 }, { "at": query["to"], "value": subject }]
        }))
    }))
    .contribute(load("stats.a"))
    .contribute(load("stats.b"))
    .contribute(
        DashboardWidget::chart("stats.series")
            .title("stats.chart")
            .series("stats.a", "stats.label.a")
            .series("stats.b", "stats.label.b"),
    );
    Ok(())
}

static CARDS: ModuleDef = ModuleDef {
    id: "cards",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: cards_init,
};

fn stat(name: &str, series: &'static str) -> FunctionDef {
    function::<Value, StatValue>(name)
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .handler(move |call: Call<Value>| async move {
            Ok(StatValue {
                value: 3.0,
                unit: "count".into(),
                series: Some(series.into()),
                subject: Some(call.principal().account_id),
                note: None,
            })
        })
}

fn cards_init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn PreferenceSource>(Arc::new(OneHidden))
        .function(stat("cards.count", "cards.load"))
        .function(stat("cards.flat", "cards.refused"))
        .function(get("cards.about", Level::User, |_| async {
            Ok(json!({ "text": "hidden" }))
        }))
        .function(get("cards.broken", Level::User, |_| async {
            Err(KeelError::conflict("cards.error.broken"))
        }))
        .function(get("cards.secret", Level::Admin, |_| async { Ok(json!({})) }))
        .function(
            function::<Value, Value>("cards.private")
                .kind(Kind::Get)
                .access(Level::User, "cards.private.read")
                .unowned()
                .handler(|_: Call<Value>| async { Ok(json!({})) }),
        )
        .permission("cards.private.read", &[Level::Reseller])
        .contribute(DashboardWidget::props("cards.private"))
        .function(get("cards.badge", Level::User, |_| async {
            Ok(json!({ "text": "7" }))
        }))
        .function(get("cards.silent", Level::User, |_| async {
            Ok(json!({ "text": null }))
        }))
        .function(
            function::<ListQuery, Page<Row>>("cards.rows")
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("cards.rows.title")
                    .column(Column::new("title", ColumnType::Text))
                    .column(
                        Column::new("owner", ColumnType::Text).filter_remote("cards.owners"),
                    ))
                .handler(|call: Call<ListQuery>| async move {
                    let query = call.params();
                    let title = serde_json::to_string(&query.filters)?;
                    let rows = (0..query.page_size)
                        .map(|index| Row {
                            title: title.clone(),
                            owner: ["a", "b", "", "nameless", "a"][index as usize % 5].into(),
                        })
                        .collect();
                    Ok(Page::new(rows, 40))
                }),
        )
        .function(
            function::<OptionsQuery, Choices>("cards.owners")
                .kind(Kind::Options)
                .level(Level::User)
                .unowned()
                .handler(|call: Call<OptionsQuery>| async move {
                    let named = |value: &String| match value.as_str() {
                        "nameless" => Choice::new(value, ""),
                        _ => Choice::new(value, format!("Owner {value}")),
                    };
                    let mut data: Vec<Choice> = call.params().values.iter().map(named).collect();
                    data.push(Choice::new("unasked", "Unasked"));
                    Ok(Choices {
                        data,
                        more: false,
                        total: None,
                    })
                }),
        )
        .contribute(DashboardWidget::new(WidgetKind::Stat, "cards.count").screen("cards.rows"))
        .contribute(DashboardWidget::new(WidgetKind::Stat, "cards.flat"))
        .contribute(DashboardWidget::props("cards.about"))
        .contribute(DashboardWidget::props("cards.broken"))
        .contribute(DashboardWidget::props("cards.secret"))
        .contribute(DashboardWidget::new(WidgetKind::List, "cards.rows").filter("title", "x"))
        .contribute(DashboardShortcut::new("cards.rows", "cards.a", "plus").badge("cards.badge"))
        .contribute(DashboardShortcut::new("cards.flat", "cards.b", "plus").badge("cards.silent"))
        .contribute(DashboardShortcut::new("cards.count", "cards.c", "plus").badge("cards.broken"))
        .contribute(DashboardShortcut::new("cards.about", "cards.d", "plus").badge("cards.badge"))
        .i18n(
            "en",
            r#"{ "cards": { "rows": { "title": "Rows" }, "column": { "title": "T", "owner": "O" } } }"#,
        );
    Ok(())
}

fn path(query: &Value) -> String {
    let encoded: String = query
        .to_string()
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect();
    format!("/api/v1/home?q={encoded}")
}

async fn home(http: &TestHttp, who: Who, query: Value) -> Value {
    let answer = http.get(who, &path(&query)).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()
}

fn card(home: &Value, func: &str) -> Value {
    home["cards"]
        .as_array()
        .expect("the cards")
        .iter()
        .find(|card| card["func"] == json!(func))
        .unwrap_or_else(|| panic!("no card {func}: {home}"))
        .clone()
}

fn names(cards: &Value, member: &str) -> Vec<String> {
    cards
        .as_array()
        .expect("an array")
        .iter()
        .map(|card| card[member].as_str().expect("a name").to_owned())
        .collect()
}

fn paths(answer: &Answer) -> Vec<String> {
    assert_eq!(answer.status, 422, "{}", answer.body);
    names(&answer.json()["error"]["fields"], "path")
}

#[tokio::test]
async fn the_home_carries_the_cards_of_the_boot_with_their_descriptors_and_refuses_any_other_name()
{
    let harness = Harness::new().module(&STATS).module(&CARDS).boot().await;
    let http = harness.http().await;
    let answer = http.get(Who::A1, "/api/v1/home").await;
    assert_eq!(answer.header("cache-control"), Some("private, no-store"));
    let boot = http.get(Who::A1, "/api/v1/boot").await.json();
    assert_eq!(
        answer.header("x-keel-meta-version"),
        boot["meta"].as_str(),
        "{}",
        answer.body
    );
    let all = answer.json();
    let funcs = names(&boot["dashboard"], "func");
    assert_eq!(names(&all["cards"], "func"), funcs);
    assert_eq!(funcs[0], "cards.rows");
    for denied in ["cards.secret", "cards.private"] {
        assert!(!funcs.contains(&denied.to_owned()), "{denied}");
    }
    assert_eq!(names(&all["descriptors"], "name"), funcs);
    for (index, func) in funcs.iter().enumerate() {
        let one = http
            .get(Who::A1, &format!("/api/v1/functions/{func}"))
            .await;
        assert_eq!(all["descriptors"][index], one.json());
    }
    assert_eq!(all["badges"], json!({ "cards.rows": "7" }));
    assert_eq!(
        card(&all, "cards.about"),
        json!({ "func": "cards.about", "title": "cards.about", "target": "cards.about", "state": { "phase": "hidden" } })
    );

    let picked = home(
        &http,
        Who::A1,
        json!({ "only": ["cards.about", "cards.rows"], "descriptors": false }),
    )
    .await;
    assert_eq!(
        names(&picked["cards"], "func"),
        ["cards.rows", "cards.about"]
    );
    assert_eq!(picked["badges"], json!({ "cards.rows": "7" }));
    assert_eq!(picked["descriptors"], json!([]));

    let refused = json!({
        "only": ["cards.rows", "cards.secret", "cards.badge", "gone.card", "cards.private"],
        "ranges": { "cards.rows": "week" }
    });
    let refused = http.get(Who::A1, &path(&refused)).await;
    assert_eq!(
        paths(&refused),
        [
            "only[1]",
            "only[2]",
            "only[3]",
            "only[4]",
            "ranges.cards.rows"
        ]
    );
    assert_eq!(
        refused.json()["error"]["fields"][0]["key"],
        json!("keel.error.function_not_found")
    );
    let year = http
        .get(
            Who::A1,
            &path(&json!({ "ranges": { "stats.series": "year" } })),
        )
        .await;
    assert_eq!(paths(&year), ["ranges.stats.series"]);
    let many = http
        .get(Who::Guest, &path(&json!({ "only": vec!["a"; 101] })))
        .await;
    assert_eq!(paths(&many), ["only"]);
    let wide: std::collections::BTreeMap<String, &str> =
        (0..101).map(|index| (index.to_string(), "week")).collect();
    let wide = http.get(Who::A1, &path(&json!({ "ranges": wide }))).await;
    assert_eq!(paths(&wide), ["ranges"]);
    let unknown = http.get(Who::A1, &path(&json!({ "card": 1 }))).await;
    assert_eq!(
        unknown.json()["error"]["fields"][0]["key"],
        json!("keel.schema.additionalProperties"),
        "{}",
        unknown.body
    );
    let admin = home(
        &http,
        Who::Admin,
        json!({ "only": ["cards.secret", "cards.private"] }),
    )
    .await;
    assert_eq!(
        card(&admin, "cards.private")["state"]["phase"],
        json!("ready")
    );
    assert_eq!(
        card(&admin, "cards.secret")["state"]["phase"],
        json!("ready")
    );

    let guest = http.get(Who::Guest, "/api/v1/home").await;
    assert_eq!(guest.status, 200, "{}", guest.body);
    assert_eq!(
        guest.json(),
        json!({ "cards": [], "badges": {}, "descriptors": [] })
    );
    let named = http
        .get(Who::Guest, &path(&json!({ "only": ["cards.rows"] })))
        .await;
    assert_eq!(paths(&named), ["only[0]"]);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn every_kind_of_card_is_read_as_the_page_shows_it_and_a_failed_one_leaves_the_others_alone()
{
    let harness = Harness::new().module(&STATS).module(&CARDS).boot().await;
    let http = harness.http().await;
    let all = home(
        &http,
        Who::A1,
        json!({ "ranges": { "stats.series": "month" } }),
    )
    .await;
    let failed = &card(&all, "cards.broken")["state"];
    assert_eq!(failed["phase"], json!("failed"));
    assert_eq!(failed["error"]["code"], json!("conflict"));
    assert_eq!(failed["error"]["key"], json!("cards.error.broken"));
    assert!(failed["error"]["requestId"].is_string(), "{failed}");

    let count = card(&all, "cards.count");
    assert_eq!(count["title"], json!("cards.count"));
    assert_eq!(count["target"], json!("cards.rows.title"));
    let body = &count["state"]["body"];
    assert_eq!(body["kind"], json!("stat"));
    assert_eq!(body["stat"]["value"], json!(3.0));
    assert_eq!(body["points"], json!([7.0, 100.0]));
    let flat = &card(&all, "cards.flat")["state"];
    assert_eq!(flat["phase"], json!("ready"));
    assert_eq!(flat["body"]["points"], json!([]));

    let body = &card(&all, "cards.rows")["state"]["body"];
    assert_eq!(body["kind"], json!("list"));
    assert_eq!(body["page"]["total"], json!(40));
    assert_eq!(body["page"]["data"].as_array().map(Vec::len), Some(5));
    assert_eq!(
        body["page"]["data"][0]["title"],
        json!(r#"[{"key":"title","value":"x"}]"#)
    );
    assert_eq!(
        body["labels"],
        json!({ "cards.owners": [{ "value": "a", "label": "Owner a" }, { "value": "b", "label": "Owner b" }] })
    );

    let chart = card(&all, "stats.series");
    assert_eq!(chart["title"], json!("stats.chart"));
    let body = &chart["state"]["body"];
    assert_eq!(body["range"], json!("month"));
    assert_eq!(names(&body["lines"], "key"), ["stats.a", "stats.b"]);
    assert_eq!(body["lines"][1]["label"], json!("stats.label.b"));
    assert_eq!(body["lines"][1]["unit"], json!("hour"));
    assert_eq!(body["lines"][1]["points"][0]["value"], json!(30.0));
    let today = home(&http, Who::A1, json!({ "only": ["stats.series"] })).await;
    let body = &card(&today, "stats.series")["state"]["body"];
    assert_eq!(body["range"], json!("today"));
    assert_eq!(body["lines"][0]["unit"], json!("raw"));
    assert_eq!(body["lines"][0]["points"][0]["value"], json!(1.0));
    assert_eq!(today["badges"], json!({}));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

const PATIENCE: Duration = Duration::from_millis(400);

fn hurried() -> HttpOptions {
    HttpOptions {
        home_patience: PATIENCE,
        ..HttpOptions::default()
    }
}

static GATE: Semaphore = Semaphore::const_new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

async fn behind_the_gate() {
    let opened = GATE.acquire().await.expect("the gate is never closed");
    drop(opened);
}

static SLOW: ModuleDef = ModuleDef {
    id: "slow",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: slow_init,
};

fn slow_init(r: &mut Registrar) -> Result<()> {
    r.function(get("slow.card", Level::User, |_| async {
        behind_the_gate().await;
        FINISHED.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "text": "slow" }))
    }))
    .function(get("slow.badge", Level::User, |_| async {
        behind_the_gate().await;
        Ok(json!({ "text": "slow" }))
    }))
    .function(get("slow.quick", Level::User, |_| async { Ok(json!({})) }))
    .function(stat("slow.count", "slow.load"))
    .function(
        function::<ListQuery, Page<Row>>("slow.rows")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("slow.rows.title")
                .column(Column::new("title", ColumnType::Text))
                .column(Column::new("owner", ColumnType::Text).filter_remote("slow.owners")))
            .handler(|_: Call<ListQuery>| async {
                let row = Row {
                    title: "t".into(),
                    owner: "a".into(),
                };
                Ok(Page::new(vec![row], 1))
            }),
    )
    .function(
        function::<OptionsQuery, Choices>("slow.owners")
            .kind(Kind::Options)
            .level(Level::User)
            .unowned()
            .handler(|_: Call<OptionsQuery>| async {
                behind_the_gate().await;
                Ok(Choices {
                    data: vec![Choice::new("a", "Owner a")],
                    more: false,
                    total: None,
                })
            }),
    )
    .contribute(DashboardWidget::props("slow.card"))
    .contribute(DashboardWidget::props("slow.quick"))
    .contribute(DashboardWidget::new(WidgetKind::Stat, "slow.count"))
    .contribute(DashboardWidget::new(WidgetKind::List, "slow.rows"))
    .contribute(DashboardShortcut::new("slow.quick", "slow.a", "plus").badge("slow.badge"))
    .i18n(
        "en",
        r#"{ "slow": { "rows": { "title": "Rows" }, "column": { "title": "T", "owner": "O" } } }"#,
    );
    Ok(())
}

#[tokio::test]
async fn a_slow_card_is_late_and_dropped_while_a_slow_sparkline_and_labels_leave_their_cards_ready()
{
    let harness = Harness::new().module(&STATS).module(&SLOW).boot().await;
    let http = harness.http_with(hurried()).await;
    let first = home(&http, Who::A1, json!({})).await;
    assert_eq!(
        card(&first, "slow.card")["state"],
        json!({ "phase": "late" })
    );
    assert_eq!(card(&first, "slow.quick")["state"]["phase"], json!("ready"));
    assert_eq!(first["badges"], json!({}));
    let count = &card(&first, "slow.count")["state"]["body"];
    assert_eq!(count["stat"]["value"], json!(3.0), "{first}");
    assert_eq!(count["points"], json!([]));
    let rows = &card(&first, "slow.rows")["state"]["body"];
    assert_eq!(rows["page"]["total"], json!(1), "{first}");
    assert_eq!(rows["labels"], json!({ "slow.owners": [] }));

    GATE.add_permits(1);
    let second = home(&http, Who::A1, json!({ "wait": true })).await;
    assert_eq!(
        card(&second, "slow.card")["state"]["body"]["data"],
        json!({ "text": "slow" })
    );
    assert_eq!(second["badges"], json!({ "slow.quick": "slow" }));
    let count = &card(&second, "slow.count")["state"]["body"];
    assert_eq!(count["points"], json!([7.0, 100.0]));
    let rows = &card(&second, "slow.rows")["state"]["body"];
    assert_eq!(rows["labels"]["slow.owners"][0]["label"], json!("Owner a"));
    assert_eq!(FINISHED.load(Ordering::SeqCst), 1);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

static QUEUED: AtomicUsize = AtomicUsize::new(0);

static QUEUE: ModuleDef = ModuleDef {
    id: "queue",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: queue_init,
};

fn queue_init(r: &mut Registrar) -> Result<()> {
    for index in 0..6 {
        let name = format!("queue.stuck_{index}");
        r.function(get(&name, Level::User, |_| std::future::pending()))
            .contribute(DashboardWidget::props(&name));
    }
    r.function(get("queue.waiting", Level::User, |_| async {
        QUEUED.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }))
    .contribute(DashboardWidget::props("queue.waiting"))
    .function(get("queue.badge", Level::User, |_| async {
        Ok(json!({ "text": "1" }))
    }))
    .contribute(DashboardShortcut::new("queue.waiting", "queue.a", "plus").badge("queue.badge"));
    Ok(())
}

#[tokio::test]
async fn the_badges_go_first_and_a_card_still_in_the_queue_at_the_deadline_is_late_and_never_starts()
 {
    let harness = Harness::new().module(&QUEUE).boot().await;
    let http = harness.http_with(hurried()).await;
    let all = home(&http, Who::A1, json!({})).await;
    assert_eq!(all["badges"], json!({ "queue.waiting": "1" }));
    let cards = all["cards"].as_array().expect("the cards");
    assert_eq!(cards.len(), 7);
    for card in cards {
        assert_eq!(card["state"], json!({ "phase": "late" }), "{card}");
    }
    assert_eq!(QUEUED.load(Ordering::SeqCst), 0);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

static WRITTEN: AtomicUsize = AtomicUsize::new(0);

static BOOM: ModuleDef = ModuleDef {
    id: "boom",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: boom_init,
};

async fn explode(call: Call<Value>) -> Result<Value> {
    if call.params().is_object() {
        panic!("the reason of the panic");
    }
    Ok(json!({}))
}

fn boom_init(r: &mut Registrar) -> Result<()> {
    r.function(get("boom.card", Level::User, explode))
        .function(get("boom.badge", Level::User, explode))
        .function(get("boom.quick", Level::User, |_| async { Ok(json!({})) }))
        .function(
            function::<Value, Value>("boom.write")
                .kind(Kind::Get)
                .mode(Mode::Write)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Value>| async {
                    WRITTEN.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({ "text": "written" }))
                }),
        )
        .contribute(DashboardWidget::props("boom.card"))
        .contribute(DashboardWidget::props("boom.quick"))
        .contribute(DashboardWidget::props("boom.write"))
        .contribute(DashboardShortcut::new("boom.card", "boom.a", "plus").badge("boom.badge"))
        .contribute(DashboardShortcut::new("boom.quick", "boom.b", "plus").badge("boom.write"));
    Ok(())
}

#[tokio::test]
async fn a_panic_fails_its_card_alone_and_a_function_that_writes_is_never_called() {
    let harness = Harness::new().module(&BOOM).boot().await;
    let http = harness.http().await;
    let answer = http.get(Who::A1, "/api/v1/home?wait=true").await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(!answer.body.contains("the reason of the panic"));
    let all = answer.json();
    let panicked = &card(&all, "boom.card")["state"];
    assert_eq!(panicked["phase"], json!("failed"));
    assert_eq!(panicked["error"]["code"], json!("internal"));
    assert!(panicked["error"]["requestId"].is_string(), "{panicked}");
    assert_eq!(card(&all, "boom.quick")["state"]["phase"], json!("ready"));
    let written = &card(&all, "boom.write")["state"];
    assert_eq!(
        written["error"]["key"],
        json!("keel.error.method_not_allowed"),
        "{written}"
    );
    assert_eq!(WRITTEN.load(Ordering::SeqCst), 0);
    assert_eq!(all["badges"], json!({}));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

static RUNNING: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicUsize = AtomicUsize::new(0);

static BUSY: ModuleDef = ModuleDef {
    id: "busy",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: busy_init,
};

fn busy_init(r: &mut Registrar) -> Result<()> {
    for index in 0..10 {
        let name = format!("busy.card_{index}");
        r.function(get(&name, Level::User, |_| async {
            let running = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
            PEAK.fetch_max(running, Ordering::SeqCst);
            ASKED.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            Ok(json!({ "text": "1" }))
        }))
        .contribute(DashboardWidget::props(&name))
        .contribute(DashboardShortcut::new(&name, "busy.a", "plus").badge(&name));
    }
    Ok(())
}

#[tokio::test]
async fn at_most_six_calls_of_one_request_run_at_once_the_badges_among_them() {
    let harness = Harness::new().module(&BUSY).boot().await;
    let http = harness.http().await;
    let all = home(&http, Who::A1, json!({ "wait": true })).await;
    assert_eq!(
        all["badges"].as_object().map(|badges| badges.len()),
        Some(10)
    );
    assert_eq!(ASKED.load(Ordering::SeqCst), 20);
    assert_eq!(PEAK.load(Ordering::SeqCst), 6);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

struct Dismissed;

#[async_trait]
impl PreferenceSource for Dismissed {
    async fn dashboard(&self, _: Id, _: &Db) -> Result<Option<DashboardLayout>> {
        Ok(Some(DashboardLayout {
            hidden: vec!["offers.gone".into()],
            ..DashboardLayout::default()
        }))
    }

    async fn preferences(&self, _: Id, _: &Db) -> Result<Preferences> {
        Ok(Preferences::default())
    }
}

static OFFERS: ModuleDef = ModuleDef {
    id: "offers",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: offers_init,
};

fn offered() -> Value {
    json!({
        "text": "Pick one",
        "items": [{ "id": "one", "name": "One", "note": "Files", "icon": "cloud", "hue": 200,
            "action": "Install", "screen": "offers.new", "params": { "app": "one" },
            "main": true, "disabled": false }]
    })
}

fn offers_init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn PreferenceSource>(Arc::new(Dismissed))
        .function(get("offers.new", Level::Admin, |_| async { Ok(offered()) }))
        .function(get("offers.gone", Level::Admin, |_| async {
            Ok(offered())
        }))
        .function(get("offers.broken", Level::Admin, |_| async {
            Ok(json!({ "items": 1 }))
        }))
        .contribute(
            DashboardWidget::new(WidgetKind::Offer, "offers.new")
                .title("offers.title")
                .level(Level::Admin),
        )
        .contribute(DashboardWidget::new(WidgetKind::Offer, "offers.gone").level(Level::Admin))
        .contribute(DashboardWidget::new(WidgetKind::Offer, "offers.broken").level(Level::Admin))
        .i18n("en", r#"{ "offers": { "title": "Start" } }"#);
    Ok(())
}

#[tokio::test]
async fn an_offer_card_carries_its_items_is_hidden_by_the_layout_and_fails_on_a_wrong_answer() {
    let harness = Harness::new().module(&OFFERS).boot().await;
    let http = harness.http().await;
    let answered = home(&http, Who::Admin, json!({ "wait": true })).await;
    assert_eq!(
        card(&answered, "offers.new")["state"],
        json!({ "phase": "ready", "body": { "kind": "offer", "offer": offered() } })
    );
    assert_eq!(
        card(&answered, "offers.gone")["state"],
        json!({ "phase": "hidden" })
    );
    assert_eq!(
        card(&answered, "offers.broken")["state"]["phase"],
        json!("failed")
    );
    let user = home(&http, Who::A1, json!({ "wait": true })).await;
    assert_eq!(user["cards"], json!([]));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

static MISOFFERED: ModuleDef = ModuleDef {
    id: "misoffered",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.function(
            function::<ListQuery, Page<Row>>("misoffered.rows")
                .kind(Kind::List)
                .level(Level::Admin)
                .unowned()
                .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
        )
        .contribute(DashboardWidget::new(WidgetKind::Offer, "misoffered.rows"));
        Ok(())
    },
};

#[tokio::test]
async fn an_offer_card_over_a_list_function_stops_the_boot() {
    let refused = match Harness::new().module(&MISOFFERED).try_boot().await {
        Ok(_) => panic!("an offer over a list booted"),
        Err(error) => error.to_string(),
    };
    assert!(
        refused.contains(
            "offer dashboard widget points at misoffered.rows, which is not a get function"
        ),
        "{refused}"
    );
}
