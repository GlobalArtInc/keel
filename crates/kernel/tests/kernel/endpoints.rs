use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::Request;
use futures::future::join_all;
use futures::stream;
use keel_kernel::http::HttpOptions;
use keel_sdk::Registrar;
use keel_sdk::prelude::*;
use keel_sdk::system::{Endpoint, EndpointRequest};
use keel_testkit::{Harness, PRINCIPAL_HEADER, Who};
use tokio::sync::{Barrier, mpsc};
use tokio::time::timeout;
use tower::ServiceExt;

const ECHO: &str = "/api/v1/x/relay/echo";
const STATUS: &str = "/api/v1/x/relay/status";
const GATHER: &str = "/api/v1/x/relay/gather";
const GATHERING: usize = 5;
const NEIGHBOUR: &str = "203.0.113.9:40001";
const ANOTHER: &str = "203.0.113.10:40001";

static GATHERED: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(GATHERING));

static RELAY: ModuleDef = ModuleDef {
    id: "relay",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.contribute(Endpoint::post(
        "echo",
        |request: EndpointRequest| async move {
            Ok(json!({
                "level": request.principal.level,
                "login": request.principal.login,
                "body": String::from_utf8_lossy(&request.body),
                "probe": request.header("X-Probe"),
                "credential": request.header("authorization").or(request.header("cookie")),
                "q": request.param("q").collect::<Vec<_>>(),
                "requestId": request.request_id,
            }))
        },
    ))
    .contribute(Endpoint::get(
        "status",
        |request: EndpointRequest| async move {
            if request.param("fail").next().is_some() {
                return Err(KeelError::conflict("relay.error.refused").param("why", "asked"));
            }
            Ok(json!({ "data": [], "next": 7 }))
        },
    ))
    .contribute(Endpoint::post("gather", |_: EndpointRequest| async {
        GATHERED.wait().await;
        Ok(json!({}))
    }));
    Ok(())
}

async fn boot() -> Harness {
    Harness::new().module(&RELAY).boot().await
}

#[tokio::test]
async fn an_endpoint_receives_the_raw_body_headers_and_query_and_answers_its_own_json() {
    let harness = boot().await;
    let http = harness.http().await;
    let body = "{\"a\":  1,\n \"b\": [2]}";
    let answer = http
        .request(
            "POST",
            &format!("{ECHO}?q=one&q=two%2Cthree"),
            &[
                ("x-probe", "probed"),
                ("cookie", "theme=dark"),
                ("x-keel-request-id", "req-endpoint-1"),
                ("content-type", "application/json"),
            ],
            Some(body),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(
        answer.json(),
        json!({
            "level": "guest",
            "login": "guest",
            "body": body,
            "probe": "probed",
            "credential": null,
            "q": ["one", "two,three"],
            "requestId": "req-endpoint-1",
        })
    );
    let read = http.get(Who::Guest, STATUS).await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(read.json(), json!({ "data": [], "next": 7 }));
    http.stop().await.unwrap();
    harness.finish().await;
}

#[tokio::test]
async fn an_endpoint_answers_its_own_method_alone_and_its_errors_in_the_envelope() {
    let harness = boot().await;
    let http = harness.http().await;
    let wrong = http.get(Who::Guest, ECHO).await;
    assert_eq!(wrong.status, 422, "{}", wrong.body);
    assert_eq!(wrong.header("allow"), Some("POST"));
    assert_eq!(
        wrong.json()["error"]["key"],
        json!("keel.error.method_not_allowed")
    );
    assert_eq!(
        wrong.json()["error"]["params"]["function"],
        json!("relay.echo")
    );
    let wrong = http.post(Who::Guest, STATUS, &json!({})).await;
    assert_eq!(wrong.status, 422, "{}", wrong.body);
    assert_eq!(wrong.header("allow"), Some("GET"));
    let refused = http.get(Who::Guest, &format!("{STATUS}?fail=1")).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(refused.json()["error"]["key"], json!("relay.error.refused"));
    assert_eq!(refused.json()["error"]["params"]["why"], json!("asked"));
    assert!(refused.header("x-keel-request-id").is_some());
    let elsewhere = http
        .post(Who::Guest, "/api/v1/x/other/echo", &json!({}))
        .await;
    assert_eq!(elsewhere.status, 404, "{}", elsewhere.body);
    assert_eq!(
        elsewhere.json()["error"]["key"],
        json!("keel.error.route_not_found")
    );
    let unknown = http
        .post(Who::Guest, "/api/v1/x/relay/nothing", &json!({}))
        .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    http.stop().await.unwrap();
    harness.finish().await;
}

#[tokio::test]
async fn an_endpoint_sees_the_authenticated_caller_and_its_body_is_capped() {
    let harness = boot().await;
    let http = harness
        .http_with(HttpOptions {
            body_limit: 32,
            ..HttpOptions::default()
        })
        .await;
    let answer = http.post(Who::Admin, ECHO, &json!({ "x": 1 })).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.json()["level"], json!("admin"));
    assert_eq!(answer.json()["credential"], json!(null));
    assert_eq!(
        answer.json()["login"],
        json!(harness.principal(Who::Admin).login)
    );
    let large = http
        .post(Who::Guest, ECHO, &json!({ "padding": "x".repeat(64) }))
        .await;
    assert_eq!(large.status, 422, "{}", large.body);
    assert_eq!(
        large.json()["error"]["key"],
        json!("keel.error.body_too_large")
    );
    assert_eq!(large.json()["error"]["params"]["limit"], json!(32));
    let forged = http
        .request(
            "POST",
            ECHO,
            &[("authorization", "Bearer nobody-knows-this")],
            Some("{}"),
        )
        .await;
    assert_eq!(forged.status, 401, "{}", forged.body);
    http.stop().await.unwrap();
    harness.finish().await;
}

async fn posted(router: Router, path: &str, who: Who, from: &str, body: Body) -> (u16, Value) {
    let addr: SocketAddr = from.parse().expect("an address");
    let request = Request::post(path)
        .header(PRINCIPAL_HEADER, who.login())
        .extension(ConnectInfo(addr))
        .body(body)
        .expect("a request");
    let response = router.oneshot(request).await.expect("an answer");
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await;
    let body = serde_json::from_slice(&bytes.expect("a body")).expect("JSON");
    (status, body)
}

#[tokio::test]
async fn an_endpoint_reads_four_guest_bodies_of_an_address_at_once_and_none_of_them_for_long() {
    let harness = boot().await;
    let router = harness.router_with(HttpOptions::default());
    let echoed = |who, from, body| posted(router.clone(), ECHO, who, from, body);
    let (reading, mut begun) = mpsc::unbounded_channel();
    let silent = || {
        let reading = reading.clone();
        Body::from_stream(stream::once(async move {
            reading.send(()).expect("the test listens");
            pending::<io::Result<Vec<u8>>>().await
        }))
    };
    let held = join_all((0..4).map(|_| echoed(Who::Guest, NEIGHBOUR, silent())));
    let meanwhile = async {
        for _ in 0..4 {
            begun.recv().await.expect("a body is being read");
        }
        let (status, refused) = echoed(Who::Guest, NEIGHBOUR, Body::from("{}")).await;
        assert_eq!(status, 503, "{refused}");
        assert_eq!(refused["error"]["key"], json!("keel.error.unavailable"));
        let (status, taken) = echoed(Who::Guest, ANOTHER, Body::from("{}")).await;
        assert_eq!(status, 200, "{taken}");
        let (status, taken) = echoed(Who::Admin, NEIGHBOUR, Body::from("{}")).await;
        assert_eq!(status, 200, "{taken}");
    };
    tokio::select! {
        answers = held => panic!("a silent body was answered: {answers:?}"),
        () = meanwhile => {}
    }
    let (status, taken) = echoed(Who::Guest, NEIGHBOUR, Body::from("{}")).await;
    assert_eq!(status, 200, "{taken}");

    let hurried = harness.router_with(HttpOptions {
        guest_patience: Duration::from_millis(50),
        ..HttpOptions::default()
    });
    let (status, late) = posted(hurried, ECHO, Who::Guest, NEIGHBOUR, silent()).await;
    assert_eq!(status, 503, "{late}");
    assert_eq!(late["error"]["key"], json!("keel.error.timeout"));
    harness.finish().await;
}

#[tokio::test]
async fn an_endpoint_gives_the_place_of_a_guest_back_before_its_handler_runs() {
    let harness = boot().await;
    let router = harness.router_with(HttpOptions::default());
    let gathered = join_all((0..GATHERING).map(|_| {
        posted(
            router.clone(),
            GATHER,
            Who::Guest,
            NEIGHBOUR,
            Body::from("{}"),
        )
    }));
    let answers = timeout(Duration::from_secs(10), gathered).await;
    for (status, answer) in answers.expect("every handler runs at the same time") {
        assert_eq!(status, 200, "{answer}");
    }
    harness.finish().await;
}
