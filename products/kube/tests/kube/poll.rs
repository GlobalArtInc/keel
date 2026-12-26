use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::GzEncoder;
use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel_system::audit::api::Flush;
use keel_system::cron::ERROR_RUNNING;
use keel_system::cron::api::Scheduler;
use keel_testkit::{Harness, Who, tokio};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::ring::default_provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::reads::{except, only};
use crate::support::{PRODUCTION, boot, data, execute, kinds, sealed_token};

const CLUSTERS: &str = "kube.cluster.poll";
const RELEASES: &str = "kube.release.poll";
const FLUX_RELEASES: &str = "/apis/helm.toolkit.fluxcd.io/v2/helmreleases";
const INGRESS_SECRETS: &str = "/api/v1/namespaces/ingress/secrets";
const RECHECK: &str = "kube.cluster.recheck";
const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.c2VjcmV0LWtleQ.signature_of-the.key";
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(500);

const CLUSTER: &str =
    "SELECT concat_ws('|', state, coalesce(error, '-'), version, nodes, nodes_ready,
    cpu_total, cpu_used, memory_total, memory_used, problems) FROM kube_cluster";
const WORKLOADS: &str = "SELECT concat_ws('|', kind, name, status, ready, wanted, image)
    FROM kube_workload ORDER BY kind, name";
const STATE: &str = "SELECT state FROM kube_cluster";
const SEEN: &str = "SELECT coalesce(seen_at::text, '-') FROM kube_cluster";
const RELEASED: &str = "SELECT concat_ws('|', namespace, name, status) FROM kube_release";
const COUNTED: &str = "SELECT coalesce(workloads_read::text, '-') FROM kube_cluster";
const CHARTS: &str = "SELECT concat_ws('|', name, revision, chart, chart_version, app_version)
    FROM kube_release ORDER BY name";
const CHARTED: &str = "SELECT name FROM kube_release WHERE chart <> ''";
const RELEASE_SECRETS: &str = "/api/v1/namespaces/ingress/secrets/sh.helm.release.v1.";
const SECOND: &str = "/api/v1/namespaces/ingress/secrets/sh.helm.release.v1.traefik.v2";
const THIRD: &str = "/api/v1/namespaces/ingress/secrets/sh.helm.release.v1.traefik.v3";
const PLACES: &str = "SELECT concat(namespaces_read, ' of ', namespaces_total) FROM kube_cluster";
const HIDE_BLOG: &str =
    r#"UPDATE kube_cluster SET reads = '{"mode":"except","namespaces":["blog"]}'"#;
const NOTED: &str = "SELECT coalesce(error, '-') FROM kube_cluster";
const LOAD: &str = "SELECT concat_ws('|', cpu_used, memory_used) FROM kube_cluster";
const HISTORY: &str = "SELECT concat_ws('|', count(*), bool_and(cpu_samples > 1),
    bool_and(cpu > 0.125 AND cpu < 0.375), bool_and(memory > 0.25 AND memory < 0.375))
    FROM kube_cluster_load";
const KEPT: &str = "SELECT at::text FROM kube_cluster_load ORDER BY at";
const EVENTS: &str = "SELECT type FROM keel_outbox WHERE type LIKE 'kube.%' ORDER BY type";
const ANNOUNCED: &str = "SELECT count(*)::text FROM keel_outbox WHERE type = 'kube.cluster.polled'";
const AUDITED: &str = "SELECT function FROM audit_call WHERE module = 'kube' ORDER BY at, id";

#[derive(Clone, Copy, Default, PartialEq)]
enum Mood {
    #[default]
    Well,
    Changed,
    Busier,
    Silent,
    Unauthorized,
    Stuck,
    NoSecrets,
    NoPods,
    NoNamespaces,
    Gated,
    ShopRefused,
    Crowded,
    NoReleases,
    NoCharts,
    Upgraded,
    Fleet,
    Flux,
    FarFlux,
    NoFlux,
    Named,
    NamedMore,
    NamedWithoutPods,
    NamedLate,
}

enum Answer {
    Json(u16, Value),
    Close,
    Hold,
}

struct Fake {
    address: String,
    authority: String,
    mood: Arc<Mutex<Mood>>,
    seen: Arc<Mutex<Vec<String>>>,
    gate: Arc<AtomicBool>,
}

impl Fake {
    fn start() -> Self {
        let mut params = CertificateParams::new(Vec::new()).expect("parameters");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().expect("a key"))
            .expect("an authority");
        let key = KeyPair::generate().expect("a key");
        let certificate = CertificateParams::new(vec!["127.0.0.1".to_owned()])
            .expect("parameters")
            .signed_by(&key, &ca)
            .expect("a certificate");
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(default_provider()))
                .with_safe_default_protocol_versions()
                .expect("the versions")
                .with_no_client_auth()
                .with_single_cert(
                    vec![
                        CertificateDer::from_pem_slice(certificate.pem().as_bytes())
                            .expect("the certificate"),
                    ],
                    PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).expect("the key"),
                )
                .expect("a server"),
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("https://{}", listener.local_addr().expect("an address"));
        let mood = Arc::new(Mutex::new(Mood::Well));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(AtomicBool::new(false));
        let (shared, log, open) = (Arc::clone(&mood), Arc::clone(&seen), Arc::clone(&gate));
        thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, mood) = (config.clone(), shared.clone());
                let (log, open) = (log.clone(), open.clone());
                thread::spawn(move || serve(socket, config, &mood, &log, &open));
            }
        });
        Self {
            address,
            authority: ca.pem(),
            mood,
            seen,
            gate,
        }
    }

    fn lets_through(&self, open: bool) {
        self.gate.store(open, Ordering::SeqCst);
    }

    fn becomes(&self, mood: Mood) {
        *self.mood.lock().unwrap_or_else(PoisonError::into_inner) = mood;
    }

    fn asked(&self, path: &str) -> usize {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.iter().filter(|seen| seen.as_str() == path).count()
    }

    fn listings(&self) -> usize {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.iter()
            .filter(|seen| seen.ends_with("/secrets"))
            .count()
    }
}

fn serve(
    socket: TcpStream,
    config: Arc<ServerConfig>,
    mood: &Mutex<Mood>,
    log: &Mutex<Vec<String>>,
    gate: &AtomicBool,
) {
    socket
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("a timeout");
    let connection = ServerConnection::new(config).expect("a connection");
    let mut stream = StreamOwned::new(connection, socket);
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => return,
            Ok(_) => head.push(byte[0]),
        }
    }
    let head = String::from_utf8_lossy(&head);
    let target = head.split(' ').nth(1).unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.clone());
    let mood = *mood.lock().unwrap_or_else(PoisonError::into_inner);
    if mood == Mood::Gated && (path == "/api/v1/secrets" || path == "/apis/apps/v1/deployments") {
        while !gate.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    if mood == Mood::NamedLate && path == "/apis" {
        while !gate.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    match answer(&path, mood) {
        Answer::Json(status, body) => {
            let body = body.to_string();
            let head = format!(
                "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if stream.write_all(format!("{head}{body}").as_bytes()).is_ok() {
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        }
        Answer::Close => {}
        Answer::Hold => {
            let _ = stream.read(&mut byte);
        }
    }
}

fn answer(path: &str, mood: Mood) -> Answer {
    let list = |items: Value| Answer::Json(200, json!({ "items": items }));
    let names = |items: Value| {
        Answer::Json(
            200,
            json!({ "kind": "PartialObjectMetadataList", "items": items }),
        )
    };
    let refused =
        |status: u16| Answer::Json(status, json!({ "message": format!("refused for {TOKEN}") }));
    match (mood, path) {
        (Mood::Silent, _) => return Answer::Close,
        (Mood::Unauthorized, _) => return refused(401),
        (Mood::Stuck, _) => return Answer::Hold,
        (Mood::Changed, "/apis/apps/v1/statefulsets" | "/api/v1/namespaces") => {
            return refused(403);
        }
        (Mood::NoNamespaces, "/api/v1/namespaces") => return Answer::Close,
        (Mood::NoSecrets, "/api/v1/secrets") => return refused(403),
        (Mood::NoPods, "/api/v1/namespaces/shop/pods") => return refused(500),
        (Mood::ShopRefused, "/apis/apps/v1/namespaces/shop/deployments") => return refused(403),
        (Mood::NoReleases, "/api/v1/secrets") => return refused(500),
        (Mood::NoCharts, SECOND) => return refused(403),
        (Mood::Upgraded, "/api/v1/secrets") => {
            return names(json!([
                release("traefik", "2", "superseded"),
                release("traefik", "3", "deployed"),
            ]));
        }
        (Mood::Upgraded, THIRD) => return release_secret("hunter2"),
        (Mood::Fleet, "/api/v1/secrets") => {
            return names(
                (0..25)
                    .map(|number| release(&format!("app-{number}"), "1", "deployed"))
                    .collect(),
            );
        }
        (Mood::Named | Mood::NamedMore | Mood::NamedLate, "/api") => {
            return summary("", &["pods", "services"]);
        }
        (Mood::NamedWithoutPods, "/api") => return summary("", &["services"]),
        (Mood::Named | Mood::NamedWithoutPods | Mood::NamedLate, "/apis") => {
            return summary("apps", &["deployments"]);
        }
        (Mood::NamedMore, "/apis") => return summary("networking.k8s.io", &["ingresses"]),
        _ => {}
    }
    match path {
        "/version" => Answer::Json(200, json!({ "gitVersion": "v1.34.2" })),
        "/api/v1/namespaces" => list(json!([
            { "metadata": { "name": "blog" } },
            { "metadata": { "name": "ingress" } },
            { "metadata": { "name": "shop" } },
        ])),
        "/api/v1/nodes" => list(json!([node("one", "True"), node("two", "False")])),
        "/apis/metrics.k8s.io/v1beta1/nodes" if mood == Mood::Busier => list(json!([
            { "metadata": { "name": "one" }, "usage": { "cpu": "3", "memory": "6Gi" } },
        ])),
        "/apis/metrics.k8s.io/v1beta1/nodes" => list(json!([
            { "metadata": { "name": "one" }, "usage": { "cpu": "1", "memory": "4Gi" } },
        ])),
        "/apis/apps/v1/deployments" if mood == Mood::Changed => list(json!([checkout()])),
        "/apis/apps/v1/deployments" if mood == Mood::Crowded => list(crowd()),
        "/apis/apps/v1/deployments" => list(json!([checkout(), broken()])),
        "/apis/apps/v1/statefulsets" | "/apis/apps/v1/namespaces/shop/statefulsets" => {
            list(json!([database()]))
        }
        "/apis/apps/v1/daemonsets" | "/apis/batch/v1/jobs" | "/apis/batch/v1/cronjobs" => {
            list(json!([]))
        }
        "/apis/apps/v1/namespaces/shop/deployments" => list(json!([checkout(), broken()])),
        "/apis/apps/v1/namespaces/blog/deployments" if mood == Mood::ShopRefused => {
            list(json!([wiki("wiki:2")]))
        }
        "/apis/apps/v1/namespaces/blog/deployments" => list(json!([wiki("wiki:1")])),
        "/apis/apps/v1/namespaces/blog/statefulsets"
        | "/apis/apps/v1/namespaces/blog/daemonsets"
        | "/apis/apps/v1/namespaces/shop/daemonsets"
        | "/apis/batch/v1/namespaces/blog/jobs"
        | "/apis/batch/v1/namespaces/shop/jobs"
        | "/apis/batch/v1/namespaces/blog/cronjobs"
        | "/apis/batch/v1/namespaces/shop/cronjobs" => list(json!([])),
        "/apis/apps/v1/namespaces/shop/deployments/broken" => Answer::Json(200, broken()),
        "/apis/apps/v1/namespaces/shop/replicasets" => names(json!([{ "metadata": {
            "name": "broken-2", "namespace": "shop", "uid": "r-2",
            "annotations": { "deployment.kubernetes.io/revision": "2" },
            "ownerReferences": [{ "uid": "d-2", "controller": true }],
        } }])),
        "/api/v1/namespaces/shop/pods" => list(json!([{
            "metadata": {
                "name": "broken-2-a", "namespace": "shop",
                "ownerReferences": [{ "uid": "r-2", "controller": true }],
            },
            "status": { "containerStatuses": [
                { "name": "app", "state": { "waiting": { "reason": "ImagePullBackOff" } } },
            ] },
        }])),
        "/api/v1/secrets" | INGRESS_SECRETS => names(json!([
            release("traefik", "1", "superseded"),
            release("traefik", "2", "deployed")
        ])),
        FLUX_RELEASES if mood == Mood::Flux => list(json!([{
            "metadata": { "name": "edge", "namespace": "ingress" },
            "spec": { "releaseName": "traefik" },
        }])),
        FLUX_RELEASES if mood == Mood::FarFlux => list(json!([{
            "metadata": { "name": "edge", "namespace": "flux-system" },
            "spec": { "releaseName": "traefik", "storageNamespace": "ingress" },
        }])),
        FLUX_RELEASES if mood == Mood::NoFlux => refused(500),
        path if path.starts_with(RELEASE_SECRETS) => release_secret(&packed_release()),
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

fn summary(group: &str, plurals: &[&str]) -> Answer {
    let resources: Vec<Value> = plurals
        .iter()
        .map(|plural| {
            json!({
                "resource": plural,
                "responseKind": { "kind": "Any" },
                "scope": "Namespaced",
                "verbs": ["get", "list"],
            })
        })
        .collect();
    let versions = json!([{ "version": "v1", "freshness": "Current", "resources": resources }]);
    Answer::Json(
        200,
        json!({
            "kind": "APIGroupDiscoveryList",
            "items": [{ "metadata": { "name": group }, "versions": versions }],
        }),
    )
}

fn node(name: &str, ready: &str) -> Value {
    json!({
        "metadata": { "name": name },
        "status": {
            "allocatable": { "cpu": "4", "memory": "8Gi" },
            "conditions": [{ "type": "Ready", "status": ready }],
        },
    })
}

fn checkout() -> Value {
    json!({
        "metadata": { "name": "checkout", "namespace": "shop", "uid": "d-1", "generation": 1 },
        "spec": { "replicas": 3, "template": { "spec": { "containers": [{ "image": "shop/checkout:3" }] } } },
        "status": { "observedGeneration": 1, "replicas": 3, "readyReplicas": 3, "updatedReplicas": 3 },
    })
}

fn broken() -> Value {
    json!({
        "metadata": {
            "name": "broken", "namespace": "shop", "uid": "d-2", "generation": 1,
            "annotations": { "deployment.kubernetes.io/revision": "2" },
        },
        "spec": {
            "replicas": 1,
            "selector": { "matchLabels": { "app": "broken" } },
            "template": { "spec": { "containers": [{ "image": "shop/broken:2" }] } },
        },
        "status": {
            "observedGeneration": 1, "replicas": 1, "updatedReplicas": 1,
            "conditions": [{ "type": "Progressing", "status": "True", "reason": "ReplicaSetUpdated" }],
        },
    })
}

fn database() -> Value {
    json!({
        "metadata": { "name": "db", "namespace": "shop", "uid": "s-1", "generation": 1 },
        "spec": { "replicas": 1, "template": { "spec": { "containers": [{ "image": "db:1" }] } } },
        "status": { "observedGeneration": 1, "replicas": 1, "readyReplicas": 1, "updatedReplicas": 1 },
    })
}

fn wiki(image: &str) -> Value {
    json!({
        "metadata": { "name": "wiki", "namespace": "blog", "uid": "d-3", "generation": 1 },
        "spec": { "replicas": 1, "template": { "spec": { "containers": [{ "image": image }] } } },
        "status": { "observedGeneration": 1, "replicas": 1, "readyReplicas": 1, "updatedReplicas": 1 },
    })
}

fn crowd() -> Value {
    (0..=20_000)
        .map(|number| json!({ "metadata": { "name": format!("w{number}"), "namespace": "shop" } }))
        .collect()
}

fn release(name: &str, revision: &str, status: &str) -> Value {
    json!({ "metadata": {
        "name": format!("sh.helm.release.v1.{name}.v{revision}"),
        "namespace": "ingress",
        "labels": { "owner": "helm", "name": name, "version": revision, "status": status },
    } })
}

fn packed_release() -> String {
    let metadata = json!({ "name": "traefik", "version": "37.1.0", "appVersion": "v3.5.0" });
    let release = json!({
        "chart": { "metadata": metadata, "values": { "password": "hunter2" } },
        "manifest": "hunter2",
    });
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed
        .write_all(release.to_string().as_bytes())
        .expect("the release is packed");
    STANDARD.encode(packed.finish().expect("the release is packed"))
}

fn release_secret(release: &str) -> Answer {
    Answer::Json(
        200,
        json!({
            "kind": "Secret",
            "type": "helm.sh/release.v1",
            "metadata": { "labels": { "owner": "helm" } },
            "data": { "release": STANDARD.encode(release) },
        }),
    )
}

async fn connected(state: &str) -> (Harness, Fake) {
    seeded_cluster(boot().await, state).await
}

async fn seeded_cluster(harness: Harness, state: &str) -> (Harness, Fake) {
    let fake = Fake::start();
    let sealed = sealed_token(&harness, TOKEN);
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_cluster (id, name, server, authority, credential_sealed, access, secrets,
                                       state, created_at, updated_at)
             VALUES ('{PRODUCTION}', 'production', '{}', '{}', '{sealed}', 'view', true, '{state}', now(), now())",
            fake.address, fake.authority
        ),
    )
    .await;
    (harness, fake)
}

pub(crate) async fn run(harness: &Harness, job: &str) {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    eventually("the leader takes the lock", async || scheduler.is_leader()).await;
    let started = loop {
        match scheduler.run_now(job).await {
            Ok(started) => break started,
            Err(error) if error.key() == ERROR_RUNNING => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("{job} did not start: {error:?}"),
        }
    };
    tokio::time::timeout(PATIENCE, scheduler.wait(started.run))
        .await
        .expect("the job ends in time")
        .expect("the outcome is read");
}

pub(crate) async fn eventually<F>(what: &str, mut done: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} did not happen within {PATIENCE:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

async fn shows(harness: &Harness, sql: &str, expected: &[&str]) {
    eventually(&format!("{expected:?} from {sql}"), async || {
        rows(harness, sql).await == expected
    })
    .await;
}

async fn attempted(harness: &Harness) {
    run(harness, RELEASES).await;
    tokio::time::sleep(PAUSE).await;
}

async fn released(harness: &Harness, fake: &Fake) {
    let before = fake.listings();
    eventually("the releases are asked for", async || {
        if fake.listings() == before {
            attempted(harness).await;
        }
        fake.listings() > before
    })
    .await;
}

async fn released_until<F>(harness: &Harness, what: &str, mut done: F)
where
    F: AsyncFnMut() -> bool,
{
    eventually(what, async || {
        attempted(harness).await;
        done().await
    })
    .await;
}

async fn polled_again(harness: &Harness) {
    let before = rows(harness, SEEN).await;
    harness.clock().advance(TimeDelta::seconds(1));
    eventually("the next poll is stored", async || {
        run(harness, CLUSTERS).await;
        rows(harness, SEEN).await != before
    })
    .await;
    tokio::time::sleep(PAUSE).await;
}

async fn filled(harness: &Harness) {
    run(harness, CLUSTERS).await;
    eventually("the first poll is announced", async || {
        rows(harness, EVENTS).await.len() == 2
    })
    .await;
    tokio::time::sleep(PAUSE).await;
}

#[tokio::test]
async fn a_poll_fills_the_cluster_its_workloads_and_releases_and_announces_only_changes() {
    let (harness, fake) = connected("new").await;

    assert_eq!(rows(&harness, COUNTED).await, ["-"]);
    filled(&harness).await;
    assert_eq!(rows(&harness, COUNTED).await, ["true"]);
    assert_eq!(
        rows(&harness, CLUSTER).await,
        ["connected|-|1.34.2|2|1|8|1|17179869184|4294967296|2"]
    );
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|broken|failed|0|1|shop/broken:2",
            "Deployment|checkout|ready|3|3|shop/checkout:3",
            "StatefulSet|db|ready|1|1|db:1",
        ]
    );
    assert_eq!(
        rows(&harness, EVENTS).await,
        ["kube.cluster.polled", "kube.workload.polled"]
    );

    released(&harness, &fake).await;
    eventually("the releases are announced", async || {
        rows(&harness, EVENTS).await.len() == 3
    })
    .await;
    assert_eq!(
        rows(
            &harness,
            "SELECT concat_ws('|', namespace, name, revision, status) FROM kube_release"
        )
        .await,
        ["ingress|traefik|2|deployed"]
    );

    polled_again(&harness).await;
    assert_eq!(
        rows(&harness, EVENTS).await,
        [
            "kube.cluster.polled",
            "kube.release.polled",
            "kube.workload.polled",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_kinds_are_asked_for_every_ten_minutes_and_only_a_new_set_is_announced() {
    let (harness, fake) = connected("new").await;
    fake.becomes(Mood::Named);
    filled(&harness).await;
    let first = [r#"["deployment", "pod", "service"]"#];
    assert_eq!(kinds(&harness).await, first);
    assert_eq!(rows(&harness, ANNOUNCED).await, ["1"]);

    polled_again(&harness).await;
    assert_eq!(fake.asked("/apis"), 1);

    for (mood, asked) in [
        (Mood::Named, 2),
        (Mood::NamedWithoutPods, 3),
        (Mood::Well, 4),
    ] {
        fake.becomes(mood);
        harness.clock().advance(TimeDelta::minutes(10));
        polled_again(&harness).await;
        polled_again(&harness).await;
        assert_eq!(fake.asked("/api"), asked);
        assert_eq!(kinds(&harness).await, first);
        assert_eq!(rows(&harness, STATE).await, ["connected"]);
        assert_eq!(rows(&harness, ANNOUNCED).await, ["1"]);
    }

    fake.becomes(Mood::NamedMore);
    execute(
        &harness,
        "UPDATE kube_cluster SET authority = authority || E'\\n'",
    )
    .await;
    polled_again(&harness).await;
    assert_eq!(kinds(&harness).await, [r#"["ingress", "pod", "service"]"#]);
    shows(&harness, ANNOUNCED, &["2"]).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_kinds_of_a_cluster_that_moved_or_left_meanwhile_are_not_written() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::NamedLate);
    for (asked, change) in [
        (
            1,
            "UPDATE kube_cluster SET server = replace(server, '127.0.0.1', 'localhost')",
        ),
        (2, "DELETE FROM kube_cluster"),
    ] {
        execute(
            &harness,
            "UPDATE kube_cluster SET server = replace(server, 'localhost', '127.0.0.1')",
        )
        .await;
        fake.lets_through(false);
        eventually("the kinds are asked for", async || {
            run(&harness, CLUSTERS).await;
            fake.asked("/apis") == asked
        })
        .await;
        execute(&harness, change).await;
        fake.lets_through(true);
        tokio::time::sleep(PAUSE).await;
        let written = kinds(&harness).await;
        assert!(written.iter().all(|kinds| kinds == "-"), "{change}");
        assert_eq!(
            rows(&harness, EVENTS).await,
            Vec::<String>::new(),
            "{change}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_new_load_alone_is_stored_without_an_audit_record() {
    let harness = Harness::new()
        .product(&keel_kube::MANIFEST)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let (harness, fake) = seeded_cluster(harness, "new").await;
    let trail = harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush");
    filled(&harness).await;
    eventually("the first poll is audited", async || {
        trail.flush().await.expect("the trail is written");
        rows(&harness, AUDITED).await == ["kube.cluster.polled"]
    })
    .await;

    fake.becomes(Mood::Busier);
    eventually("the new load is stored", async || {
        run(&harness, CLUSTERS).await;
        rows(&harness, CLUSTER).await == ["connected|-|1.34.2|2|1|8|3|17179869184|6442450944|2"]
    })
    .await;
    tokio::time::sleep(PAUSE).await;
    trail.flush().await.expect("the trail is written");
    assert_eq!(rows(&harness, AUDITED).await, ["kube.cluster.polled"]);
    assert_eq!(rows(&harness, EVENTS).await.len(), 2);
    harness.finish().await;
}

#[tokio::test]
async fn polls_of_the_same_five_minutes_make_one_mean_and_a_month_old_load_leaves() {
    let (harness, fake) = connected("new").await;
    let left = 300 - harness.clock().now().timestamp() % 300;
    harness.clock().advance(TimeDelta::seconds(left));
    let ago = |days: i64| (harness.clock().now() - TimeDelta::days(days)).to_rfc3339();
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_cluster_load (cluster_id, at, cpu, cpu_samples)
             VALUES ('{PRODUCTION}', '{}', 0.5, 5), ('{PRODUCTION}', '{}', 0.5, 5)",
            ago(32),
            ago(30)
        ),
    )
    .await;
    filled(&harness).await;
    assert_eq!(rows(&harness, KEPT).await.len(), 2);

    execute(
        &harness,
        "DELETE FROM kube_cluster_load WHERE cpu_samples = 5",
    )
    .await;
    fake.becomes(Mood::Busier);
    polled_again(&harness).await;
    assert_eq!(rows(&harness, HISTORY).await, ["1|t|t|t"]);

    execute(&harness, "DELETE FROM kube_cluster").await;
    assert!(rows(&harness, KEPT).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_poll_without_an_answer_leaves_a_gap_in_the_load() {
    let (harness, fake) = connected("new").await;
    fake.becomes(Mood::Silent);
    run(&harness, CLUSTERS).await;
    eventually("the failure is noted", async || {
        rows(&harness, NOTED).await != ["-"]
    })
    .await;
    assert!(rows(&harness, KEPT).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_gone_workload_is_removed_and_a_refused_kind_keeps_its_rows_as_unknown() {
    let (harness, fake) = connected("new").await;
    filled(&harness).await;

    fake.becomes(Mood::Changed);
    eventually("the gone workload leaves", async || {
        run(&harness, CLUSTERS).await;
        rows(&harness, WORKLOADS).await.len() == 2
    })
    .await;
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|checkout|ready|3|3|shop/checkout:3",
            "StatefulSet|db|unknown|1|1|db:1",
        ]
    );
    assert_eq!(rows(&harness, STATE).await, ["connected"]);
    harness.finish().await;
}

#[tokio::test]
async fn one_silent_poll_changes_no_state_and_the_second_keeps_the_rows_as_unknown() {
    let (harness, fake) = connected("new").await;
    filled(&harness).await;
    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;
    let seen = rows(&harness, SEEN).await;
    let workloads = rows(&harness, WORKLOADS).await;

    fake.becomes(Mood::Silent);
    run(&harness, CLUSTERS).await;
    eventually("the failure is noted", async || {
        rows(&harness, NOTED).await != ["-"]
    })
    .await;
    tokio::time::sleep(PAUSE).await;
    released(&harness, &fake).await;
    assert_eq!(rows(&harness, STATE).await, ["connected"]);
    assert_eq!(rows(&harness, WORKLOADS).await, workloads);
    assert_eq!(rows(&harness, LOAD).await, ["1|4294967296"]);
    assert_eq!(rows(&harness, RELEASED).await, ["ingress|traefik|deployed"]);

    eventually("the cluster is silent", async || {
        run(&harness, CLUSTERS).await;
        rows(&harness, STATE).await == ["silent"]
    })
    .await;
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|broken|unknown|0|1|shop/broken:2",
            "Deployment|checkout|unknown|3|3|shop/checkout:3",
            "StatefulSet|db|unknown|1|1|db:1",
        ]
    );
    assert_eq!(rows(&harness, SEEN).await, seen);
    assert_eq!(rows(&harness, LOAD).await, [""]);
    released_until(&harness, "the releases are unknown", async || {
        rows(&harness, RELEASED).await == ["ingress|traefik|unknown"]
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_rejects_the_key_is_refused_and_the_key_is_not_in_its_error() {
    let (harness, fake) = connected("new").await;
    filled(&harness).await;
    fake.becomes(Mood::Unauthorized);

    eventually("the cluster is refused", async || {
        run(&harness, CLUSTERS).await;
        rows(&harness, STATE).await == ["refused"]
    })
    .await;
    let error = rows(&harness, "SELECT error FROM kube_cluster").await;
    assert_eq!(error, ["kube.cluster.error.unauthorized: refused for ***"]);
    assert_eq!(rows(&harness, LOAD).await, [""]);
    harness.finish().await;
}

#[tokio::test]
async fn an_address_or_a_certificate_that_does_not_pass_is_named_by_its_key() {
    let other = Fake::start();
    for (change, state, key) in [
        (
            "server = 'https://cluster.invalid:6443'".to_owned(),
            "silent",
            "kube.cluster.error.server_unresolved",
        ),
        (
            "server = 'https://169.254.169.254:6443'".to_owned(),
            "error",
            "kube.cluster.error.server_forbidden",
        ),
        (
            format!("authority = '{}'", other.authority),
            "error",
            "kube.cluster.error.certificate.",
        ),
    ] {
        let (harness, _fake) = connected("connected").await;
        execute(&harness, &format!("UPDATE kube_cluster SET {change}")).await;

        eventually("the state changes", async || {
            run(&harness, CLUSTERS).await;
            rows(&harness, STATE).await == [state]
        })
        .await;
        let error = rows(&harness, NOTED).await;
        assert!(error[0].starts_with(key), "{change}: {error:?}");
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_cluster_whose_poll_is_still_going_is_not_asked_again() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::Stuck);

    run(&harness, CLUSTERS).await;
    eventually("the cluster is asked", async || fake.asked("/version") == 1).await;
    run(&harness, CLUSTERS).await;
    tokio::time::sleep(PAUSE).await;
    assert_eq!(fake.asked("/version"), 1);
    harness.finish().await;
}

#[tokio::test]
async fn the_chart_of_a_revision_is_read_once_and_a_failed_reading_waits_ten_minutes() {
    let (harness, fake) = connected("connected").await;
    released(&harness, &fake).await;
    shows(&harness, CHARTS, &["traefik|2|traefik|37.1.0|v3.5.0"]).await;
    released(&harness, &fake).await;
    assert_eq!(
        rows(&harness, CHARTS).await,
        ["traefik|2|traefik|37.1.0|v3.5.0"]
    );
    assert_eq!(fake.asked(SECOND), 1);

    fake.becomes(Mood::Upgraded);
    released(&harness, &fake).await;
    shows(&harness, CHARTS, &["traefik|3||"]).await;
    released(&harness, &fake).await;
    assert_eq!(rows(&harness, CHARTS).await, ["traefik|3||"]);
    assert_eq!(fake.asked(THIRD), 1);

    harness.clock().advance(TimeDelta::minutes(10));
    released(&harness, &fake).await;
    eventually("the chart is asked for again", async || {
        fake.asked(THIRD) > 1
    })
    .await;
    assert_eq!(fake.asked(THIRD), 2);

    fake.becomes(Mood::Well);
    released(&harness, &fake).await;
    shows(&harness, CHARTS, &["traefik|2|traefik|37.1.0|v3.5.0"]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_release_whose_secret_may_not_be_read_stays_without_a_chart() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::NoCharts);
    released(&harness, &fake).await;
    shows(&harness, CHARTS, &["traefik|2||"]).await;
    assert_eq!(rows(&harness, RELEASED).await, ["ingress|traefik|deployed"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_release_of_flux_is_marked_and_a_failed_reading_keeps_the_mark() {
    let (harness, fake) = connected("connected").await;
    let managed = "SELECT concat_ws('|', name, coalesce(managed_by, '-')) FROM kube_release";
    for (mood, marked) in [
        (Mood::NoFlux, "traefik|-"),
        (Mood::Flux, "traefik|flux"),
        (Mood::NoFlux, "traefik|flux"),
        (Mood::Well, "traefik|-"),
    ] {
        fake.becomes(mood);
        released(&harness, &fake).await;
        shows(&harness, managed, &[marked]).await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_mark_of_flux_stays_when_only_some_namespaces_are_read() {
    let (harness, fake) = connected("connected").await;
    let managed = "SELECT concat_ws('|', status, coalesce(managed_by, '-')) FROM kube_release";
    fake.becomes(Mood::Flux);
    released(&harness, &fake).await;
    shows(&harness, managed, &["deployed|flux"]).await;

    fake.becomes(Mood::Well);
    execute(
        &harness,
        r#"UPDATE kube_cluster SET namespaces = '["ingress"]'; UPDATE kube_release SET status = 'unknown'"#,
    )
    .await;
    released(&harness, &fake).await;
    shows(&harness, managed, &["deployed|flux"]).await;
    assert_eq!(fake.asked(INGRESS_SECRETS), 1);
    harness.finish().await;
}

#[tokio::test]
async fn one_poll_reads_twenty_charts_and_the_next_one_the_rest() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::Fleet);
    run(&harness, RELEASES).await;
    eventually("the first charts are stored", async || {
        !rows(&harness, CHARTED).await.is_empty()
    })
    .await;
    assert_eq!(rows(&harness, CHARTED).await.len(), 20);
    assert_eq!(rows(&harness, CHARTS).await.len(), 25);

    eventually("the rest is stored", async || {
        run(&harness, RELEASES).await;
        rows(&harness, CHARTED).await.len() == 25
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn without_a_right_to_secrets_the_releases_are_empty_and_the_list_says_why() {
    let (harness, fake) = connected("connected").await;
    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;

    fake.becomes(Mood::NoSecrets);
    released(&harness, &fake).await;
    eventually("the refusal is told", async || {
        let reply = harness
            .call(Who::Admin, "kube.release.list", json!({}))
            .await;
        data(&reply)["notes"]
            == json!([
                "Keel may not see Secrets on production, so it does not read the releases there"
            ])
    })
    .await;
    let reply = harness
        .call(Who::Admin, "kube.release.list", json!({}))
        .await;
    assert_eq!(data(&reply)["data"], json!([]));
    assert_eq!(
        data(&reply)["notes"],
        json!(["Keel may not see Secrets on production, so it does not read the releases there"])
    );

    fake.becomes(Mood::Silent);
    released(&harness, &fake).await;
    let reply = harness
        .call(Who::Admin, "kube.release.list", json!({}))
        .await;
    assert_eq!(
        data(&reply)["notes"],
        json!(["Keel may not see Secrets on production, so it does not read the releases there"])
    );
    harness.finish().await;
}

#[tokio::test]
async fn with_secrets_switched_off_they_are_not_asked_for_at_any_level() {
    let (harness, fake) = connected("connected").await;
    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;
    execute(
        &harness,
        "UPDATE kube_cluster SET secrets = false, access = 'full', state = 'silent'",
    )
    .await;

    released_until(&harness, "the releases leave", async || {
        rows(&harness, RELEASED).await.is_empty()
    })
    .await;
    let reply = harness
        .call(Who::Admin, "kube.release.list", json!({}))
        .await;
    assert_eq!(data(&reply)["data"], json!([]));
    assert_eq!(
        data(&reply)["notes"],
        json!(["Keel may not see Secrets on production, so it does not read the releases there"])
    );
    assert_eq!(fake.asked("/api/v1/secrets"), 1);
    assert_eq!(fake.asked(SECOND), 1);
    harness.finish().await;
}

#[tokio::test]
async fn rows_outside_the_listed_namespaces_leave_even_when_the_cluster_does_not_answer() {
    for (access, namespaces, workloads, releases) in [
        ("view", r#"["elsewhere"]"#, 0, 0),
        ("work", r#"["elsewhere"]"#, 3, 0),
        ("view", r#"["Not a name"]"#, 3, 1),
    ] {
        let (harness, fake) = connected("new").await;
        filled(&harness).await;
        released(&harness, &fake).await;
        shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;

        fake.becomes(Mood::Silent);
        execute(
            &harness,
            &format!("UPDATE kube_cluster SET access = '{access}', namespaces = '{namespaces}'"),
        )
        .await;
        eventually("the failure is noted", async || {
            run(&harness, CLUSTERS).await;
            rows(&harness, NOTED).await != ["-"]
        })
        .await;
        let what = format!("{access} {namespaces} leaves {workloads} and {releases}");
        released_until(&harness, &what, async || {
            let left = (
                rows(&harness, WORKLOADS).await.len(),
                rows(&harness, RELEASED).await.len(),
            );
            left == (workloads, releases)
        })
        .await;
        harness.finish().await;
    }
}

#[tokio::test]
async fn what_was_read_under_a_former_access_or_of_a_deleted_cluster_is_not_written() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::Gated);

    for (asked, change) in [
        (1, "UPDATE kube_cluster SET access = 'work'"),
        (2, HIDE_BLOG),
        (3, "DELETE FROM kube_cluster"),
    ] {
        fake.lets_through(false);
        eventually("the releases are asked for", async || {
            run(&harness, RELEASES).await;
            fake.asked("/api/v1/secrets") == asked
        })
        .await;
        execute(&harness, change).await;
        fake.lets_through(true);
        tokio::time::sleep(PAUSE).await;
        assert_eq!(
            rows(&harness, RELEASED).await,
            Vec::<String>::new(),
            "{change}"
        );
        assert_eq!(
            rows(&harness, EVENTS).await,
            Vec::<String>::new(),
            "{change}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_failed_workload_whose_pods_are_not_read_stays_failed() {
    let (harness, fake) = connected("new").await;
    filled(&harness).await;
    let workloads = rows(&harness, WORKLOADS).await;

    fake.becomes(Mood::NoPods);
    let before = rows(&harness, SEEN).await;
    harness.clock().advance(TimeDelta::seconds(1));
    eventually("the second poll is stored", async || {
        run(&harness, CLUSTERS).await;
        rows(&harness, SEEN).await != before
    })
    .await;
    assert!(fake.asked("/api/v1/namespaces/shop/pods") > 1);
    assert_eq!(rows(&harness, WORKLOADS).await, workloads);
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_poll_that_waited_through_a_change_of_access_or_a_deletion_writes_nothing() {
    let (harness, fake) = connected("new").await;
    fake.becomes(Mood::Gated);

    for (asked, change) in [
        (1, "UPDATE kube_cluster SET access = 'work'"),
        (2, HIDE_BLOG),
        (3, "DELETE FROM kube_cluster"),
    ] {
        fake.lets_through(false);
        eventually("the workloads are asked for", async || {
            run(&harness, CLUSTERS).await;
            fake.asked("/apis/apps/v1/deployments") == asked
        })
        .await;
        execute(&harness, change).await;
        fake.lets_through(true);
        eventually("the poll goes on", async || {
            fake.asked("/api/v1/namespaces/shop/pods") == asked
        })
        .await;
        tokio::time::sleep(PAUSE).await;
        assert_eq!(
            rows(&harness, WORKLOADS).await,
            Vec::<String>::new(),
            "{change}"
        );
        assert_eq!(
            rows(&harness, EVENTS).await,
            Vec::<String>::new(),
            "{change}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_refusal_in_one_namespace_leaves_its_rows_as_unknown_and_updates_the_others() {
    let (harness, fake) = connected("new").await;
    execute(
        &harness,
        r#"UPDATE kube_cluster SET namespaces = '["blog", "shop"]'"#,
    )
    .await;
    filled(&harness).await;
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|broken|failed|0|1|shop/broken:2",
            "Deployment|checkout|ready|3|3|shop/checkout:3",
            "Deployment|wiki|ready|1|1|wiki:1",
            "StatefulSet|db|ready|1|1|db:1",
        ]
    );

    fake.becomes(Mood::ShopRefused);
    polled_again(&harness).await;
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|broken|unknown|0|1|shop/broken:2",
            "Deployment|checkout|unknown|3|3|shop/checkout:3",
            "Deployment|wiki|ready|1|1|wiki:2",
            "StatefulSet|db|ready|1|1|db:1",
        ]
    );
    assert_eq!(rows(&harness, COUNTED).await, [r#"["blog"]"#]);
    harness.finish().await;
}

#[tokio::test]
async fn a_kind_that_does_not_fit_into_one_poll_keeps_its_rows_as_unknown() {
    let (harness, fake) = connected("new").await;
    filled(&harness).await;

    fake.becomes(Mood::Crowded);
    polled_again(&harness).await;
    assert_eq!(
        rows(&harness, WORKLOADS).await,
        [
            "Deployment|broken|unknown|0|1|shop/broken:2",
            "Deployment|checkout|unknown|3|3|shop/checkout:3",
            "StatefulSet|db|ready|1|1|db:1",
        ]
    );
    assert_eq!(rows(&harness, COUNTED).await, ["-"]);
    harness.finish().await;
}

#[tokio::test]
async fn releases_that_fail_twice_in_a_row_are_unknown_and_the_list_says_so() {
    let (harness, fake) = connected("connected").await;
    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;

    fake.becomes(Mood::NoReleases);
    released(&harness, &fake).await;
    assert_eq!(rows(&harness, RELEASED).await, ["ingress|traefik|deployed"]);

    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|unknown"]).await;
    eventually("the unread releases are told", async || {
        let reply = harness
            .call(Who::Admin, "kube.release.list", json!({}))
            .await;
        data(&reply)["notes"]
            == json!(["The releases on production could not be read, so their state is unknown"])
    })
    .await;
    let reply = harness
        .call(Who::Admin, "kube.release.list", json!({}))
        .await;
    assert_eq!(
        data(&reply)["notes"],
        json!(["The releases on production could not be read, so their state is unknown"])
    );
    let scope = json!({ "cluster": PRODUCTION, "namespaces": "shop" });
    let narrow = harness
        .call(Who::Admin, "kube.release.list", json!({ "scope": scope }))
        .await;
    assert_eq!(data(&narrow)["notice"], Value::Null);
    assert_eq!(data(&narrow)["notes"][0], data(&reply)["notes"][0]);

    fake.becomes(Mood::Well);
    released(&harness, &fake).await;
    shows(&harness, RELEASED, &["ingress|traefik|deployed"]).await;
    harness.finish().await;
}

#[tokio::test]
async fn no_releases_in_a_chosen_namespace_are_told_only_after_they_were_read() {
    let (harness, fake) = connected("connected").await;
    let scope = json!({ "cluster": PRODUCTION, "namespaces": "shop" });
    let unread = "The releases on production could not be read, so their state is unknown";
    let nothing = "Nothing in shop";
    let told = async || {
        let params = json!({ "scope": scope });
        let page = harness.call(Who::Admin, "kube.release.list", params).await;
        data(&page)["notes"][0].clone()
    };
    assert_eq!(told().await, json!(unread), "before the first poll");
    for (mood, expected) in [
        (Mood::NoReleases, unread),
        (Mood::Well, nothing),
        (Mood::NoReleases, nothing),
        (Mood::NoReleases, unread),
        (Mood::Well, nothing),
    ] {
        fake.becomes(mood);
        released(&harness, &fake).await;
        eventually(expected, async || told().await == json!(expected)).await;
    }
    execute(&harness, "UPDATE kube_cluster SET state = 'silent'").await;
    released_until(&harness, "a silent cluster is told as unread", async || {
        told().await == json!(unread)
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_turned_off_part_is_not_polled() {
    let (harness, fake) = connected("connected").await;
    data(
        &harness
            .call(
                Who::Admin,
                "keel.component.off",
                json!({ "ids": ["kube.cluster"] }),
            )
            .await,
    );

    run(&harness, CLUSTERS).await;
    attempted(&harness).await;
    assert_eq!(fake.asked("/version"), 0);
    assert_eq!(fake.asked("/api/v1/secrets"), 0);
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_is_checked_again_at_once_and_the_answer_says_what_came_of_it() {
    let (harness, fake) = connected("new").await;
    let asked = json!({ "id": PRODUCTION });

    let well = harness.call(Who::Admin, RECHECK, asked.clone()).await;
    let well = data(&well);
    assert_eq!(well["answered"], json!(true));
    assert_eq!(well["reason"], Value::Null);
    assert_eq!(well["state"], json!("connected"));
    assert_eq!(well["version"], json!("1.34.2"));
    assert_eq!(well["notices"], json!([]));
    assert_eq!(rows(&harness, WORKLOADS).await.len(), 3);
    assert_eq!(
        rows(&harness, EVENTS).await,
        ["kube.cluster.polled", "kube.workload.polled"]
    );

    fake.becomes(Mood::Unauthorized);
    for state in ["connected", "refused"] {
        let poor = harness.call(Who::Admin, RECHECK, asked.clone()).await;
        let poor = data(&poor);
        assert_eq!(poor["answered"], json!(false));
        assert_eq!(poor["reason"], json!("kube.cluster.error.unauthorized"));
        assert_eq!(poor["state"], json!(state));
        assert_eq!(
            poor["notices"],
            json!(["The cluster does not accept the key"])
        );
        assert!(!poor.to_string().contains(TOKEN), "{poor}");
    }

    execute(&harness, "UPDATE kube_cluster SET credential_sealed = NULL").await;
    let keyless = harness.call(Who::Admin, RECHECK, asked).await;
    let error = keyless.error().expect("a refusal");
    assert_eq!(error.key, "kube.cluster.error.credential");
    let absent = harness
        .call(Who::Admin, RECHECK, json!({ "id": "absent" }))
        .await;
    let error = absent.error().expect("a refusal");
    assert_eq!(error.key, "keel.error.not_found");
    harness.finish().await;
}

#[tokio::test]
async fn one_cluster_is_never_polled_twice_at_the_same_time() {
    let (harness, fake) = connected("new").await;
    fake.becomes(Mood::Gated);
    let asked = json!({ "id": PRODUCTION });

    let first = harness.call(Who::Admin, RECHECK, asked.clone());
    let others = async {
        eventually("the workloads are asked for", async || {
            fake.asked("/apis/apps/v1/deployments") == 1
        })
        .await;
        let second = harness.call(Who::Admin, RECHECK, asked).await;
        run(&harness, CLUSTERS).await;
        tokio::time::sleep(PAUSE).await;
        let versions = fake.asked("/version");
        fake.lets_through(true);
        (second, versions)
    };
    let (first, (second, versions)) = tokio::join!(first, others);

    let error = second.error().expect("a refusal");
    assert_eq!(error.key, "kube.cluster.error.polling");
    assert_eq!(versions, 1);
    assert_eq!(data(&first)["answered"], json!(true));
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_waits_for_its_turn_is_not_said_to_be_checked() {
    let (harness, fake) = connected("new").await;
    fake.becomes(Mood::Gated);
    execute(
        &harness,
        "INSERT INTO kube_cluster (id, name, server, authority, credential_sealed, access, secrets,
                                   state, created_at, updated_at)
         SELECT lpad(number::text, 26, '0'), 'office-' || number, server, authority,
                credential_sealed, access, secrets, state, created_at, updated_at
         FROM kube_cluster, generate_series(11, 18) AS number",
    )
    .await;
    run(&harness, CLUSTERS).await;
    eventually("eight clusters are being polled", async || {
        fake.asked("/apis/apps/v1/deployments") == 8
    })
    .await;

    let mut said = Vec::new();
    for id in rows(&harness, "SELECT id FROM kube_cluster").await {
        let reply = harness.call(Who::Admin, RECHECK, json!({ "id": id })).await;
        said.push(reply.error().expect("a refusal").key.clone());
    }
    said.sort();
    let mut expected = vec!["kube.cluster.error.polling"; 8];
    expected.insert(0, "kube.cluster.error.busy");
    assert_eq!(said, expected);
    fake.lets_through(true);
    harness.finish().await;
}

#[tokio::test]
async fn a_poll_keeps_only_what_is_chosen_to_read_and_counts_the_namespaces_of_the_cluster() {
    let (harness, fake) = connected("new").await;
    let shop: &[&str] = &["broken", "checkout", "db"];
    let mut many: Vec<String> = (0..20).map(|place| format!("n{place}")).collect();
    many.push("shop".to_owned());
    for (chosen, expected, at_once, read) in [
        (only(&["shop"]), shop, 0, "1 of 3"),
        (only(&["blog"]), &["wiki"], 0, "1 of 3"),
        (except(&["shop"]), &[], 1, "2 of 3"),
        (except(&["blog"]), shop, 1, "2 of 3"),
        (
            json!({ "mode": "only", "namespaces": many }),
            shop,
            1,
            "1 of 3",
        ),
    ] {
        let asked = fake.asked("/apis/apps/v1/deployments");
        let sql = format!("UPDATE kube_cluster SET reads = '{chosen}'");
        execute(&harness, &sql).await;
        polled_again(&harness).await;
        let found = rows(&harness, "SELECT name FROM kube_workload ORDER BY name").await;
        assert_eq!(found, expected, "{chosen}");
        let asked = fake.asked("/apis/apps/v1/deployments") - asked;
        assert_eq!(asked > 0, at_once == 1, "{chosen}");
        assert_eq!(rows(&harness, PLACES).await, [read], "{chosen}");
    }
    for (mood, counted) in [(Mood::NoNamespaces, "1 of 3"), (Mood::Changed, "21 of ")] {
        fake.becomes(mood);
        polled_again(&harness).await;
        assert_eq!(rows(&harness, PLACES).await, [counted]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn releases_are_kept_only_where_keel_reads_even_when_the_cluster_sends_more() {
    let (harness, fake) = connected("connected").await;
    let mut many: Vec<String> = (0..21).map(|place| format!("n{place}")).collect();
    let apart = json!({ "mode": "only", "namespaces": many });
    let without = json!({ "mode": "except", "namespaces": ["ingress"] });
    many.push("ingress".to_owned());
    let with = json!({ "mode": "only", "namespaces": many });
    for (asked, (chosen, expected, charts)) in
        [(1, (apart, 0, 0)), (2, (with, 1, 1)), (3, (without, 0, 1))]
    {
        let sql = format!("UPDATE kube_cluster SET reads = '{chosen}'");
        execute(&harness, &sql).await;
        released(&harness, &fake).await;
        eventually(&format!("{expected} releases of {chosen}"), async || {
            rows(&harness, RELEASED).await.len() == expected
        })
        .await;
        assert_eq!(fake.asked("/api/v1/secrets"), asked, "{chosen}");
        assert_eq!(fake.asked(SECOND), charts, "{chosen}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn flux_marks_a_release_from_any_namespace_and_its_own_object_is_named_nowhere() {
    let (harness, fake) = connected("connected").await;
    fake.becomes(Mood::FarFlux);
    let managed = "SELECT coalesce(managed_by, '-') FROM kube_release";
    let mut many: Vec<String> = (0..20).map(|place| format!("n{place}")).collect();
    many.push("ingress".to_owned());
    let many = json!({ "mode": "only", "namespaces": many });
    let hidden = json!({ "mode": "except", "namespaces": ["flux-system"] });
    for (chosen, mood, marked) in [
        (many, Mood::FarFlux, "flux"),
        (hidden.clone(), Mood::Well, "-"),
        (hidden, Mood::FarFlux, "flux"),
    ] {
        fake.becomes(mood);
        let sql = format!("UPDATE kube_cluster SET reads = '{chosen}'");
        execute(&harness, &sql).await;
        released(&harness, &fake).await;
        shows(&harness, managed, &[marked]).await;
        let reply = harness
            .call(Who::Admin, "kube.release.list", json!({}))
            .await;
        let shown = data(&reply).to_string();
        assert!(!shown.contains("flux-system"), "{shown}");
        assert!(!shown.contains("edge"), "{shown}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_has_no_helm_releases_is_not_asked_for_them() {
    let (harness, fake) = connected("connected").await;
    let managed = "SELECT coalesce(managed_by, '-') FROM kube_release";
    fake.becomes(Mood::Flux);
    for (kinds, asked, marked) in [
        (r#"["pod", "helm_release"]"#, 1, "flux"),
        (r#"["pod"]"#, 1, "-"),
        ("null", 2, "flux"),
    ] {
        let sql = format!("UPDATE kube_cluster SET kinds = nullif('{kinds}', 'null')::jsonb");
        execute(&harness, &sql).await;
        released(&harness, &fake).await;
        shows(&harness, managed, &[marked]).await;
        assert_eq!(fake.asked(FLUX_RELEASES), asked, "{kinds}");
    }
    harness.finish().await;
}
