mod write;

use std::collections::HashMap;
use std::io;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use futures::stream;
use keel_kernel::http::HttpOptions;
use keel_sdk::prelude::*;
use keel_sdk::system::{
    ASSISTANT_ENABLED, AuditEvent, AuditOutcome, AuditSink, Authenticated, Authenticator, Client,
    Credential,
};
use keel_testkit::http::{Answer, TestHttp};
use keel_testkit::{Harness, Who, tokio};
use keel_types::{AssistantScope, Scope, Via};
use tower::ServiceExt;

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
const PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER: &str = "io.modelcontextprotocol/serverInfo";
const UNAVAILABLE: &str = "keel.error.assistant.unavailable";
const RATE: &str = "keel.error.assistant.rate";
const ITEMS: &str = "shelf.item.list";
const LONG: &str = "shelf.long.list";
const CARD: &str = "shelf.card.get";
const OFFICE: &str = "shelf.office.get";
const CLOSED: &str = "shelf.closed.get";
const STUCK: &str = "shelf.stuck.get";
const TOKENS: &str = "auth.token.list";
const EN: &str = r#"{ "shelf": {
    "item": { "list": { "title": "Books" }, "column": { "name": "Name" } },
    "long": { "list": { "title": "Scrolls" }, "column": { "name": "Name" } }
} }"#;

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Clone, Serialize, JsonSchema)]
struct Item {
    name: String,
}

#[derive(Serialize, JsonSchema)]
struct Card {
    name: String,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    key: String,
    side: Side,
    open: Value,
    #[schemars(skip)]
    undeclared: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum Side {
    Plain {
        id: u32,
    },
    Keyed {
        id: u32,
        #[schemars(extend("x-keel" = json!({ "secret": true })))]
        password: String,
    },
}

#[derive(Default)]
struct Trail(Mutex<Vec<AuditEvent>>);

impl AuditSink for Trail {
    fn record(&self, event: AuditEvent) {
        locked(&self.0).push(event);
    }
}

static TRAIL: LazyLock<Arc<Trail>> = LazyLock::new(Arc::default);
static HOLDERS: LazyLock<Mutex<HashMap<String, Principal>>> = LazyLock::new(Mutex::default);
static BOOKS: LazyLock<Mutex<Vec<(Id, String)>>> = LazyLock::new(Mutex::default);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refusals(token: &str) -> Vec<String> {
    let scope = locked(&HOLDERS)[token].scope.clone();
    locked(&TRAIL.0)
        .iter()
        .filter(|event| event.principal.scope == scope)
        .filter(|event| matches!(event.outcome, AuditOutcome::Failed { .. }))
        .map(|event| event.function.clone())
        .collect()
}

struct Holders;

#[async_trait]
impl Authenticator for Holders {
    async fn authenticate(
        &self,
        credential: &Credential,
        _: &Client,
        _: &Db,
    ) -> Result<Option<Authenticated>> {
        let Credential::Assistant(token) = credential else {
            return Ok(None);
        };
        let principal = locked(&HOLDERS).get(token.expose()).cloned();
        Ok(principal.map(|principal| Authenticated {
            principal,
            session: None,
            token: None,
        }))
    }
}

struct Books;

#[async_trait]
impl ListSource for Books {
    type Row = Item;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Item>> {
        let books = locked(&BOOKS).clone();
        let mut rows = Vec::new();
        for (account, name) in books {
            if call.account_scope().includes(call.db(), account).await? {
                rows.push(Item { name });
            }
        }
        let total = rows.len() as u64;
        Ok(Page::new(rows, total))
    }
}

struct Scrolls;

#[async_trait]
impl ListSource for Scrolls {
    type Row = Item;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<Item>> {
        let row = Item {
            name: "x".repeat(1000),
        };
        let size = call.params().page_size as usize;
        Ok(Page::new(vec![row; size], 500).heading("Every scroll"))
    }
}

static SHELF: ModuleDef = ModuleDef {
    id: "shelf",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: shelf,
};

fn getting(name: &str, level: Level) -> FunctionDef {
    function::<Nothing, Nothing>(name)
        .kind(Kind::Get)
        .level(level)
        .unowned()
        .handler(|_: Call<Nothing>| async { Ok(Nothing {}) })
}

fn shelf(r: &mut Registrar) -> Result<()> {
    let holders: Arc<dyn Authenticator> = Arc::new(Holders);
    r.contribute(holders)
        .provide::<dyn AuditSink>(TRAIL.clone())
        .function(
            function::<ListQuery, Page<Item>>(ITEMS)
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("shelf.item.list.title")
                    .column(Column::new("name", ColumnType::Text).sortable()))
                .source(Books),
        )
        .function(
            function::<ListQuery, Page<Item>>(LONG)
                .kind(Kind::List)
                .level(Level::User)
                .unowned()
                .ui(List::new("shelf.long.list.title")
                    .column(Column::new("name", ColumnType::Text)))
                .source(Scrolls),
        )
        .function(
            function::<Nothing, Card>(CARD)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| async {
                    Ok(Card {
                        name: "a\u{1b}[31m\u{202e}b\u{e0041}\nc".to_owned(),
                        key: "hunter2".to_owned(),
                        side: Side::Keyed {
                            id: 7,
                            password: "hunter2".to_owned(),
                        },
                        open: json!({ "password": "hunter2" }),
                        undeclared: "hunter2".to_owned(),
                    })
                }),
        )
        .function(
            function::<Nothing, Nothing>(STUCK)
                .kind(Kind::Get)
                .level(Level::User)
                .unowned()
                .handler(|_: Call<Nothing>| std::future::pending::<Result<Nothing>>()),
        )
        .function(getting(OFFICE, Level::Admin))
        .function(getting(CLOSED, Level::User))
        .for_assistants(AssistantRight::Read, &[ITEMS, LONG, CARD, STUCK, OFFICE])
        .i18n("en", EN);
    Ok(())
}

struct Switch(Option<bool>);

#[async_trait]
impl SettingsSource for Switch {
    async fn resolve(&self, key: &str, _: Id, _: &Db) -> Result<Option<Value>> {
        match self.0 {
            _ if key != ASSISTANT_ENABLED => Ok(None),
            Some(on) => Ok(Some(json!(on))),
            None => Err(KeelError::internal("keel.error.internal")),
        }
    }
}

macro_rules! switch {
    ($name:ident, $value:expr) => {
        static $name: ModuleDef = ModuleDef {
            id: "switch",
            version: "0.1.0",
            sdk: keel_sdk::VERSION,
            requires: &[],
            migrations: None,
            init: |r| {
                r.provide::<dyn SettingsSource>(Arc::new(Switch($value)));
                Ok(())
            },
        };
    };
}

switch!(ON, Some(true));
switch!(OFF, Some(false));
switch!(UNREAD, None);

async fn boot() -> Harness {
    Harness::new().module(&SHELF).module(&ON).boot().await
}

fn hold(harness: &Harness, who: Who, scope: Scope) -> String {
    let token = format!("kmt_{}", Id::generate());
    let mut principal = harness.principal(who).clone();
    principal.assistant = match &scope {
        Scope::Assistant(scope) => Some(*scope),
        _ => None,
    };
    principal.scope = scope;
    principal.via = Via::Http;
    locked(&HOLDERS).insert(token.clone(), principal);
    token
}

fn remark(token: &str, mark: impl FnOnce(AssistantScope) -> Option<AssistantScope>) {
    let mut holders = locked(&HOLDERS);
    let principal = holders.get_mut(token).expect("a holder");
    principal.assistant = principal.assistant.and_then(mark);
}

fn token(harness: &Harness, who: Who) -> String {
    let scope = Scope::Assistant(AssistantScope {
        token: Id::generate(),
        change: false,
        remove: false,
    });
    hold(harness, who, scope)
}

fn message(method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
}

fn with_meta(mut params: Value) -> Value {
    params["_meta"] = json!({ PROTOCOL: MODERN, CAPABILITIES: {} });
    params
}

async fn post(http: &TestHttp, token: &str, headers: &[(&str, &str)], body: &str) -> Answer {
    let bearer = format!("Bearer {token}");
    let mut all = vec![
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
    ];
    all.extend(headers);
    let answer = http.request("POST", "/mcp", &all, Some(body)).await;
    assert_eq!(answer.set_cookie(), None);
    assert_eq!(answer.header("x-keel-meta-version"), None);
    answer
}

async fn ask(http: &TestHttp, token: &str, method: &str, params: Value) -> Answer {
    let name = params["name"].as_str().unwrap_or_default().to_owned();
    let body = message(method, &with_meta(params)).to_string();
    let headers = [
        ("mcp-protocol-version", MODERN),
        ("mcp-method", method),
        ("mcp-name", name.as_str()),
    ];
    post(http, token, &headers, &body).await
}

async fn tool(http: &TestHttp, token: &str, name: &str, arguments: Value) -> Value {
    let params = json!({ "name": name, "arguments": arguments });
    let answer = ask(http, token, "tools/call", params).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let result = answer.json()["result"].clone();
    let text = result["content"][0]["text"].as_str().expect("a text");
    let told: Value = serde_json::from_str(text).expect("the text is JSON");
    assert_eq!(told, result["structuredContent"]);
    result
}

async fn read(http: &TestHttp, token: &str, function: &str, params: Value) -> Value {
    let arguments = json!({ "function": function, "params": params });
    tool(http, token, "keel_read", arguments).await
}

fn failed(result: &Value) -> &str {
    assert_eq!(result["isError"], json!(true), "{result}");
    result["structuredContent"]["key"].as_str().expect("a key")
}

fn told(result: &Value) -> &Value {
    assert_eq!(result["isError"], json!(false), "{result}");
    let content = &result["structuredContent"];
    assert_eq!(content["untrusted"], json!(true));
    assert!(content["notice"].is_string());
    &content["data"]
}

fn found(result: &Value) -> Vec<&str> {
    told(result)["functions"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["function"].as_str())
        .collect()
}

fn code(answer: &Answer) -> (u16, i64) {
    let code = answer.json()["error"]["code"].as_i64().expect("a code");
    (answer.status, code)
}

#[tokio::test]
async fn a_switch_that_is_off_or_absent_hides_the_route_and_an_unread_one_refuses() {
    for (switch, status, key) in [
        (None, 404, "keel.error.route_not_found"),
        (Some(&OFF), 404, "keel.error.route_not_found"),
        (Some(&UNREAD), 503, "keel.error.unavailable"),
    ] {
        let builder = Harness::new().module(&SHELF);
        let harness = match switch {
            Some(switch) => builder.module(switch).boot().await,
            None => builder.boot().await,
        };
        let http = harness.http().await;
        let token = token(&harness, Who::Admin);
        for answer in [
            ask(&http, &token, "tools/list", json!({})).await,
            http.request("GET", "/mcp", &[], None).await,
        ] {
            assert_eq!(answer.status, status, "{}", answer.body);
            assert_eq!(answer.json()["error"]["key"], json!(key));
        }
        harness.finish().await;
    }
}

#[tokio::test]
async fn the_method_the_origin_an_acting_header_and_the_type_are_refused_before_the_token() {
    let harness = boot().await;
    let http = harness.http_behind(&["127.0.0.0/8"]).await;
    let direct = harness.http().await;
    let json = ("content-type", "application/json");
    for method in ["GET", "DELETE"] {
        let answer = http.request(method, "/mcp", &[json], None).await;
        assert_eq!(answer.status, 405);
        assert_eq!(answer.header("allow"), Some("POST"));
    }
    let forwarded = ("x-forwarded-host", "panel.example");
    let outside = ("origin", "https://panel.example");
    for (http, headers, status) in [
        (&direct, vec![json], 401),
        (&direct, vec![json, ("origin", "https://keel.test")], 401),
        (&direct, vec![json, ("origin", "https://evil.example")], 403),
        (&direct, vec![json, ("origin", "null")], 403),
        (&direct, vec![json, outside, forwarded], 403),
        (&http, vec![json, outside, forwarded], 401),
        (&direct, vec![json, ("x-keel-on-behalf-of", "a1")], 403),
        (&direct, vec![], 415),
        (&direct, vec![("content-type", "text/plain")], 415),
    ] {
        let answer = http.request("POST", "/mcp", &headers, Some("{}")).await;
        assert_eq!(answer.status, status, "{headers:?}");
    }
    let long = Request::post("/mcp")
        .header("content-type", "application/json")
        .header("content-length", 64 * 1024 + 1)
        .body(Body::empty())
        .expect("a request");
    let answer = harness.router().oneshot(long).await.expect("an answer");
    assert_eq!(answer.status(), 413);
    harness.finish().await;
}

#[tokio::test]
async fn only_a_token_of_an_assistant_enters_and_every_other_credential_gets_one_answer() {
    let harness = boot().await;
    let http = harness.http().await;
    let good = token(&harness, Who::A1);
    let wide = hold(&harness, Who::Admin, Scope::Full);
    let [unmarked, mismarked] = [(); 2].map(|()| self::token(&harness, Who::A1));
    remark(&unmarked, |_| None);
    remark(&mismarked, |mark| {
        Some(AssistantScope {
            change: true,
            ..mark
        })
    });
    let listed = ask(&http, &good, "tools/list", json!({})).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let json = ("content-type", "application/json");
    let mut answers = Vec::new();
    for token in [
        "kat_0",
        "kpt_0",
        "kmt_0",
        "a1",
        wide.as_str(),
        unmarked.as_str(),
        mismarked.as_str(),
    ] {
        answers.push(ask(&http, token, "tools/list", json!({})).await);
    }
    let cookie = format!("__Host-Http-keel_session={good}");
    let headers = [json, ("cookie", cookie.as_str())];
    answers.push(http.request("POST", "/mcp", &headers, Some("{}")).await);
    for answer in answers {
        assert_eq!(answer.status, 401);
        assert_eq!(answer.header("www-authenticate"), Some("Bearer"));
        let error = &answer.json()["error"];
        assert_eq!(error["key"], json!("keel.error.unauthenticated"));
    }
    harness.finish().await;
}

#[tokio::test]
async fn every_revision_greets_lists_the_tools_and_calls_one() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = token(&harness, Who::A1);
    let names = |answer: &Answer| -> Vec<String> {
        answer.json()["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect()
    };
    let tools = ["keel_find", "keel_describe", "keel_read"];

    let answer = ask(&http, &token, "server/discover", json!({})).await;
    let result = &answer.json()["result"];
    assert_eq!(
        result["supportedVersions"],
        json!([MODERN, LEGACY[0], LEGACY[1]])
    );
    assert_eq!(result["resultType"], json!("complete"));
    assert_eq!(result["cacheScope"], json!("private"));
    assert!(result["ttlMs"].is_u64());
    assert_eq!(result["_meta"][SERVER]["name"], json!("keel"));
    let answer = ask(&http, &token, "tools/list", json!({})).await;
    assert_eq!(names(&answer), tools);
    assert_eq!(answer.json()["result"]["resultType"], json!("complete"));
    assert!(!found(&tool(&http, &token, "keel_find", json!({})).await).is_empty());

    let greet = |version: &str| {
        let params = json!({ "protocolVersion": version, "capabilities": {}, "clientInfo": {} });
        message("initialize", &params).to_string()
    };
    for version in LEGACY {
        let answer = post(&http, &token, &[], &greet(version)).await;
        let result = &answer.json()["result"];
        assert_eq!(result["protocolVersion"], json!(version));
        assert_eq!(result.get("resultType"), None);
        let header = [("mcp-protocol-version", version)];
        let list = message("tools/list", &json!({})).to_string();
        let answer = post(&http, &token, &header, &list).await;
        assert_eq!(names(&answer), tools);
        assert_eq!(answer.json()["result"].get("ttlMs"), None);
        let call = message("tools/call", &json!({ "name": "keel_find" })).to_string();
        let answer = post(&http, &token, &header, &call).await;
        assert_eq!(answer.json()["result"]["isError"], json!(false));
        let ping = message("ping", &json!({})).to_string();
        let answer = post(&http, &token, &header, &ping).await;
        assert_eq!(answer.json()["result"], json!({}));
    }
    let answer = post(&http, &token, &[], &greet("1999-01-01")).await;
    assert_eq!(answer.json()["result"]["protocolVersion"], json!(LEGACY[0]));
    harness.finish().await;
}

#[tokio::test]
async fn a_wrong_message_gets_the_code_of_its_fault_and_a_notification_gets_no_body() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = token(&harness, Who::A1);
    let modern = ("mcp-protocol-version", MODERN);
    let legacy = ("mcp-protocol-version", LEGACY[0]);
    let list = ("mcp-method", "tools/list");
    let call = ("mcp-method", "tools/call");
    let full = message("tools/list", &with_meta(json!({}))).to_string();
    let bare = message("tools/list", &json!({})).to_string();
    let mut poor = with_meta(json!({}));
    poor["_meta"] = json!({ PROTOCOL: MODERN });
    let poor = message("tools/list", &poor).to_string();
    let find = message("tools/call", &with_meta(json!({ "name": "keel_find" }))).to_string();
    let gone = message("tools/call", &with_meta(json!({ "name": "keel_gone" }))).to_string();
    let array = format!("[{full}]");
    let unknown = message("resources/list", &with_meta(json!({}))).to_string();
    let unknown_legacy = message("resources/list", &json!({})).to_string();
    for (headers, body, expected) in [
        (vec![modern, list], "{", (400, -32700)),
        (vec![modern, list], array.as_str(), (400, -32600)),
        (vec![list], full.as_str(), (400, -32020)),
        (vec![modern], full.as_str(), (400, -32020)),
        (vec![modern, call], full.as_str(), (400, -32020)),
        (vec![modern, call], find.as_str(), (400, -32020)),
        (vec![], bare.as_str(), (400, -32020)),
        (vec![modern, list], bare.as_str(), (400, -32602)),
        (vec![modern, list], poor.as_str(), (400, -32602)),
        (
            vec![modern, call, ("mcp-name", "keel_gone")],
            gone.as_str(),
            (200, -32602),
        ),
        (
            vec![modern, ("mcp-method", "resources/list")],
            unknown.as_str(),
            (404, -32601),
        ),
        (vec![legacy], unknown_legacy.as_str(), (200, -32601)),
    ] {
        let answer = post(&http, &token, &headers, body).await;
        assert_eq!(code(&answer), expected, "{headers:?} {body}");
    }
    let header = [("mcp-protocol-version", "2024-11-05")];
    let answer = post(&http, &token, &header, &bare).await;
    assert_eq!(code(&answer), (400, -32022));
    assert_eq!(
        answer.json()["error"]["data"],
        json!({ "supported": [MODERN, LEGACY[0], LEGACY[1]], "requested": "2024-11-05" })
    );
    let encoded = [modern, call, ("mcp-name", "=?base64?a2VlbF9maW5k?=")];
    assert_eq!(post(&http, &token, &encoded, &find).await.status, 200);
    let notice = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string();
    let answer = post(&http, &token, &[legacy], &notice).await;
    assert_eq!((answer.status, answer.body.as_str()), (202, ""));
    harness.finish().await;
}

#[tokio::test]
async fn a_body_over_the_limit_is_told_apart_from_one_that_breaks_off() {
    let harness = boot().await;
    let bearer = format!("Bearer {}", token(&harness, Who::A1));
    let over: Vec<io::Result<Vec<u8>>> = vec![Ok(vec![b' '; 64 * 1024]), Ok(vec![b' '])];
    let broken = vec![
        Ok(b"{".to_vec()),
        Err(io::Error::from(io::ErrorKind::ConnectionReset)),
    ];
    for (chunks, status, key) in [
        (over, 413, "keel.error.body_too_large"),
        (broken, 400, "keel.error.body_not_json"),
    ] {
        let request = Request::post("/mcp")
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(Body::from_stream(stream::iter(chunks)))
            .expect("a request");
        let answer = harness.router().oneshot(request).await.expect("an answer");
        assert_eq!(answer.status(), status);
        let bytes = to_bytes(answer.into_body(), usize::MAX)
            .await
            .expect("a body");
        let told: Value = serde_json::from_slice(&bytes).expect("the answer is JSON");
        assert_eq!(told["error"]["key"], json!(key));
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_function_that_is_not_open_looks_like_one_that_does_not_exist_and_is_audited() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = token(&harness, Who::A1);
    let existing = [CLOSED, OFFICE, "keel.setup.admin"];
    let nothing = read(&http, &token, "shelf.nothing.get", json!({})).await;
    assert_eq!(failed(&nothing), UNAVAILABLE);
    for name in existing.into_iter().chain([TOKENS, "settings.get"]) {
        assert_eq!(
            read(&http, &token, name, json!({})).await,
            nothing,
            "{name}"
        );
        let described = tool(&http, &token, "keel_describe", json!({ "function": name })).await;
        assert_eq!(described, nothing, "{name}");
    }
    assert_eq!(refusals(&token), existing);
    harness.finish().await;
}

#[tokio::test]
async fn the_level_and_the_account_of_the_person_narrow_what_is_found_and_read() {
    let harness = boot().await;
    let http = harness.http().await;
    let accounts = harness.fixtures().accounts.clone();
    *locked(&BOOKS) = vec![
        (accounts.a1, "own".to_owned()),
        (accounts.unrelated, "foreign".to_owned()),
    ];
    let user = token(&harness, Who::A1);
    let admin = token(&harness, Who::Admin);
    let all = json!({ "module": "shelf" });
    assert_eq!(
        found(&tool(&http, &user, "keel_find", all.clone()).await),
        [CARD, ITEMS, LONG, STUCK]
    );
    assert_eq!(
        found(&tool(&http, &admin, "keel_find", all).await),
        [CARD, ITEMS, LONG, OFFICE, STUCK]
    );
    let books = tool(&http, &user, "keel_find", json!({ "query": "books" })).await;
    assert_eq!(found(&books), [ITEMS]);
    let result = read(&http, &user, ITEMS, json!({})).await;
    assert_eq!(
        told(&result),
        &json!({ "data": [{ "name": "own" }], "total": 1 })
    );
    let result = read(&http, &admin, ITEMS, json!({})).await;
    assert_eq!(told(&result)["total"], json!(2));

    let result = tool(&http, &user, "keel_describe", json!({ "function": ITEMS })).await;
    let described = told(&result);
    assert_eq!(described["title"], json!("Books"));
    assert_eq!(described["right"], json!("read"));
    assert_eq!(
        described["columns"],
        json!([{ "key": "name", "type": "text" }])
    );
    assert_eq!(described["sort"], json!(["name"]));
    assert_eq!(
        described["params"]["properties"]["pageSize"]["maximum"],
        json!(100)
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_answer_is_cleaned_masked_and_cut_and_a_page_above_a_hundred_rows_is_refused() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = token(&harness, Who::A1);
    let result = read(&http, &token, CARD, json!({})).await;
    assert_eq!(
        told(&result),
        &json!({ "name": "a[31mb\nc", "key": "***", "side": { "id": 7, "password": "***" } })
    );
    let rows = |result: &Value| told(result)["data"].as_array().map(Vec::len);
    let result = read(&http, &token, LONG, json!({})).await;
    assert_eq!(rows(&result), Some(25));
    assert_eq!(told(&result).get("heading"), None);
    let result = read(&http, &token, LONG, json!({ "pageSize": 100 })).await;
    let cut = &result["structuredContent"]["truncated"];
    assert!(rows(&result).is_some_and(|rows| rows < 100));
    assert_eq!(cut["returned"], json!(rows(&result)));
    assert_eq!(cut["total"], json!(500));
    let result = read(&http, &token, LONG, json!({ "pageSize": 101 })).await;
    assert_eq!(
        result["structuredContent"]["fields"][0]["key"],
        json!("keel.error.assistant.page_size")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_token_that_asks_too_often_and_an_address_that_guesses_are_told_to_wait() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = token(&harness, Who::A1);
    let mut calls = 0;
    let slowed = loop {
        let result = tool(&http, &token, "keel_find", json!({})).await;
        if result["isError"] == json!(true) {
            break result;
        }
        calls += 1;
        assert!(calls < 60, "a token is never slowed down");
    };
    assert!(calls >= 20, "{calls}");
    assert_eq!(failed(&slowed), RATE);
    assert!(slowed["structuredContent"]["params"]["seconds"].is_u64());
    let mut limited = ask(&http, &token, "tools/list", json!({})).await;
    if limited.status == 200 {
        limited = ask(&http, &token, "tools/list", json!({})).await;
    }
    assert_eq!(limited.status, 429);
    assert!(limited.header("retry-after").is_some());

    let mut guesses = 0;
    let refused = loop {
        let answer = ask(&http, "kmt_0", "tools/list", json!({})).await;
        if answer.status != 401 {
            break answer;
        }
        guesses += 1;
        assert!(guesses < 60, "an address is never slowed down");
    };
    assert!(guesses >= 30, "{guesses}");
    assert_eq!(refused.status, 429);
    assert!(refused.header("retry-after").is_some());
    harness.finish().await;
}

#[tokio::test]
async fn four_calls_of_a_token_run_at_once_and_a_stuck_one_ends_by_time_and_is_audited() {
    let harness = boot().await;
    let http = harness
        .http_with(HttpOptions {
            assistant_patience: Duration::from_secs(2),
            ..HttpOptions::default()
        })
        .await;
    let token = token(&harness, Who::A1);
    let stuck = || read(&http, &token, STUCK, json!({}));
    let fifth = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        read(&http, &token, CARD, json!({})).await
    };
    let (a, b, c, d, fifth) = tokio::join!(stuck(), stuck(), stuck(), stuck(), fifth);
    for result in [a, b, c, d] {
        assert_eq!(failed(&result), "keel.error.assistant.timeout");
    }
    assert_eq!(failed(&fifth), RATE);
    assert_eq!(refusals(&token), [STUCK; 4]);
    told(&read(&http, &token, CARD, json!({})).await);
    harness.finish().await;
}
