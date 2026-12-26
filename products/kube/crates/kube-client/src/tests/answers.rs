use serde_json::{Value, json};

use super::server::{Cluster, Reply, TOKEN, client, hasty_to_connect, name, patient, shop, token};
use crate::address::Scope;
use crate::client::Client;
use crate::error::{Error, Outcome};
use crate::model::Kind;

async fn restart(client: Client) -> Error {
    client
        .restart(Kind::Deployment, &shop(), &name("checkout"))
        .await
        .unwrap_err()
}

#[tokio::test]
async fn a_change_that_was_not_sent_differs_from_one_whose_answer_was_lost() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("https://{}", closed.local_addr().unwrap());
    drop(closed);
    let cluster = Cluster::start(|_| Reply::Raw(Vec::new()));
    let refused = restart(client(&address, &cluster.ca, token(), patient())).await;
    assert!(matches!(refused, Error::Unreachable { sent: false, .. }));
    assert_eq!(refused.outcome(), Outcome::NotSent);

    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("https://{}", silent.local_addr().unwrap());
    let unanswered = restart(client(&address, &cluster.ca, token(), hasty_to_connect())).await;
    assert_eq!(unanswered.outcome(), Outcome::NotSent, "{unanswered:?}");

    let dropped = restart(cluster.client()).await;
    assert!(matches!(dropped, Error::Unreachable { sent: true, .. }));
    assert_eq!(dropped.outcome(), Outcome::Lost);
    assert_eq!(cluster.seen().len(), 1);

    let slow = Cluster::start(|_| Reply::Hold(Vec::new()));
    let late = restart(slow.hasty_client()).await;
    assert_eq!(late, Error::Timeout { sent: true });
    assert_eq!(late.outcome(), Outcome::Lost);
}

#[tokio::test]
async fn a_change_that_stops_before_its_request_was_never_sent() {
    let version = |number: &str| {
        json!({
            "metadata": {
                "name": "checkout-a", "annotations": { "deployment.kubernetes.io/revision": number },
                "ownerReferences": [{ "uid": "u-1", "controller": true }],
            },
            "spec": { "template": {} },
        })
    };
    let found = json!({
        "metadata": { "name": "checkout", "uid": "u-1" },
        "spec": { "selector": { "matchLabels": { "app": "checkout" } } },
    });
    let answers = move |workload: u16, versions: u16| {
        let (found, kept) = (found.clone(), json!({ "items": [version("1")] }));
        Cluster::start(move |seen| match seen.method.as_str() {
            "GET" if seen.target.contains("replicasets") => Reply::Json(versions, kept.clone()),
            "GET" => Reply::Json(workload, found.clone()),
            _ => Reply::Json(500, json!({})),
        })
    };
    for (workload, versions, number, expected) in [
        (403, 200, 1, Outcome::NotSent),
        (500, 200, 1, Outcome::NotSent),
        (200, 500, 1, Outcome::NotSent),
        (200, 200, 2, Outcome::NotSent),
        (200, 200, 1, Outcome::Lost),
    ] {
        let cluster = answers(workload, versions);
        let (kind, checkout) = (Kind::Deployment, name("checkout"));
        let client = cluster.client();
        let rolled = client.rollback(kind, &shop(), &checkout, number).await;
        let error = rolled.unwrap_err();
        assert_eq!(error.outcome(), expected, "{error:?}");
        assert_eq!(error.to_string(), error.cause().to_string());
        let sent = cluster.seen().iter().any(|seen| seen.method == "PATCH");
        assert_eq!(sent, expected == Outcome::Lost);
    }
    let cluster = Cluster::start(|_| Reply::Json(200, json!({})));
    let (client, backup) = (cluster.client(), name("backup"));
    for refused in [
        client.restart(Kind::CronJob, &shop(), &backup).await,
        client.scale(Kind::DaemonSet, &shop(), &backup, 2).await,
        client.delete_pod(&shop(), &backup, "").await,
        client.rollback(Kind::Job, &shop(), &backup, 1).await,
    ] {
        assert_eq!(refused.unwrap_err().outcome(), Outcome::NotSent);
    }
    assert!(cluster.seen().is_empty());
}

#[tokio::test]
async fn an_answer_is_read_up_to_the_limit_and_never_in_part() {
    let announced = Cluster::start(|_| {
        Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n{".to_vec())
    });
    let endless = Cluster::start(|_| {
        let chunk = format!("4000\r\n{}\r\n", " ".repeat(0x4000));
        Reply::Raw(
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{}",
                chunk.repeat(9)
            )
            .into_bytes(),
        )
    });
    let dense =
        Cluster::start(|_| Reply::Json(200, json!({ "gitVersion": "v1", "x": vec![0; 10_000] })));
    for cluster in [&announced, &endless, &dense] {
        assert_eq!(cluster.client().version().await, Err(Error::TooLarge));
    }
    let torn = Cluster::start(|_| {
        Reply::Raw(
            b"HTTP/1.1 200 OK\r\nContent-Length: 40\r\n\r\n{\"gitVersion\":\"v1.33.6\"}".to_vec(),
        )
    });
    assert!(matches!(
        torn.client().version().await,
        Err(Error::Unreachable { sent: true, .. })
    ));
    let foreign = Cluster::start(|_| Reply::Json(200, json!({ "version": 1 })));
    assert!(matches!(
        foreign.client().version().await,
        Err(Error::Broken { status: None, .. })
    ));
}

fn page(names: &[&str], next: &str) -> Reply {
    let items: Vec<Value> = names
        .iter()
        .map(|name| json!({ "metadata": { "name": name } }))
        .collect();
    Reply::Json(
        200,
        json!({ "metadata": { "continue": next }, "items": items }),
    )
}

#[tokio::test]
async fn a_list_that_expires_midway_starts_again_once() {
    const NEXT: &str = "a/b+c==&limit=1";
    let gone = || Reply::Json(410, json!({ "reason": "Expired", "message": "too old" }));
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let recovering = Cluster::start(move |seen| {
        let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match (seen.target.contains("continue="), call) {
            (false, _) => page(&["shop", "data"], NEXT),
            (true, 1) => gone(),
            (true, _) => page(&["ingress"], ""),
        }
    });
    let names: Vec<String> = recovering
        .client()
        .namespaces()
        .await
        .unwrap()
        .into_iter()
        .map(|namespace| namespace.name)
        .collect();
    assert_eq!(names, ["shop", "data", "ingress"]);
    let targets: Vec<String> = recovering
        .seen()
        .into_iter()
        .map(|seen| seen.target)
        .collect();
    let first = "/api/v1/namespaces?limit=500";
    let second = "/api/v1/namespaces?limit=500&continue=a%2Fb%2Bc%3D%3D%26limit%3D1";
    assert_eq!(targets, [first, second, first, second]);

    let hopeless = Cluster::start(move |seen| {
        if seen.target.contains("continue=") {
            gone()
        } else {
            page(&["shop"], NEXT)
        }
    });
    assert!(matches!(
        hopeless.client().namespaces().await,
        Err(Error::Broken {
            status: Some(410),
            ..
        })
    ));
    assert_eq!(hopeless.seen().len(), 4);
}

#[tokio::test]
async fn a_list_that_starts_again_is_counted_again() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let long = ["a"; 15];
    let cluster =
        Cluster::start(
            move |_| match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 | 2 => page(&long, "more"),
                1 => Reply::Json(410, json!({})),
                _ => page(&["b"], ""),
            },
        );
    assert_eq!(cluster.client().namespaces().await.unwrap().len(), 16);
}

#[tokio::test]
async fn a_list_without_an_end_stops_at_the_limit() {
    let hollow = Cluster::start(|_| page(&[], "more"));
    assert_eq!(hollow.client().namespaces().await, Err(Error::TooLarge));
    assert_eq!(hollow.seen().len(), 8);
    let endless = Cluster::start(|_| page(&["a", "b", "c"], "more"));
    assert_eq!(endless.client().namespaces().await, Err(Error::TooLarge));
    assert_eq!(endless.seen().len(), 7);
    let nulls = Cluster::start(|_| Reply::Json(200, json!({ "metadata": {}, "items": null })));
    let found = nulls
        .client()
        .workloads(Kind::Deployment, &Scope::All)
        .await;
    assert_eq!(found, Ok(Vec::new()));
}

#[tokio::test]
async fn refusals_of_the_cluster_keep_their_meaning() {
    let causes = json!({ "causes": [
        { "reason": "FieldValueInvalid", "field": "spec.replicas", "message": "must be positive" },
    ] });
    for (status, message, expected, outcome) in [
        (401, "Unauthorized", "Unauthorized", Outcome::Refused),
        (403, "is forbidden", "Forbidden", Outcome::Refused),
        (404, "not found", "NotFound", Outcome::Refused),
        (
            409,
            "please apply your changes to the latest version",
            "Conflict",
            Outcome::Refused,
        ),
        (422, "is invalid", "Invalid", Outcome::Refused),
        (400, "strict decoding error", "Invalid", Outcome::Refused),
        (429, "slow down", "Broken", Outcome::Refused),
        (
            500,
            "etcdserver: request timed out",
            "Broken",
            Outcome::Lost,
        ),
        (503, "try again", "Broken", Outcome::Lost),
        (504, "did not complete", "Timeout", Outcome::Lost),
    ] {
        let body = json!({ "kind": "Status", "message": message, "details": causes });
        let cluster = Cluster::start(move |_| Reply::Json(status, body.clone()));
        let error = restart(cluster.client()).await;
        assert!(
            format!("{error:?}").starts_with(expected),
            "{status} {error:?}"
        );
        assert_eq!(error.outcome(), outcome, "{status} {message}");
        if outcome == Outcome::Refused {
            assert_eq!(error.status(), Some(status), "{message}");
        }
        match &error {
            Error::Forbidden {
                verb,
                resource,
                namespace,
                ..
            } => assert_eq!(
                (*verb, resource.as_str(), namespace.as_deref()),
                ("patch", "deployments.apps", Some("shop"))
            ),
            Error::Invalid { fields, .. } => assert_eq!(fields[0].path, "spec.replicas"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn the_key_never_shows_in_errors_or_debug_even_if_the_cluster_repeats_it() {
    let long = format!("{}{TOKEN}", "x".repeat(490));
    for status in [400, 401, 403, 404, 409, 422, 429, 500] {
        for text in [TOKEN, long.as_str()] {
            let body = json!({ "message": text, "details": { "causes": [
                { "message": format!("not {TOKEN}"), "field": TOKEN },
            ] } });
            let page = format!(
                "HTTP/1.1 {status} {TOKEN}\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            );
            let escaped = body.to_string().replace('.', "\\u002e");
            let escaped = format!(
                "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\n\r\n{escaped}",
                escaped.len()
            );
            let structured = Cluster::start(move |_| Reply::Raw(escaped.clone().into_bytes()));
            let plain = Cluster::start(move |_| Reply::Raw(page.clone().into_bytes()));
            for error in [
                restart(structured.client()).await,
                restart(plain.client()).await,
            ] {
                let shown = format!("{error:?} {error}");
                assert!(!shown.contains(&TOKEN[..8]), "{shown}");
                assert!(shown.chars().count() < 3000);
            }
        }
    }
    let cluster = Cluster::start(|_| Reply::Json(200, json!({})));
    let shown = format!("{:?} {:?}", token(), cluster.client());
    assert!(!shown.contains(&TOKEN[..8]), "{shown}");
}
