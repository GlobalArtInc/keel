use std::env;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use keel_system::audit::api::Flush;
use keel_testkit::tokio::io::copy_bidirectional;
use keel_testkit::tokio::net::{TcpListener, TcpStream};
use keel_testkit::tokio::sync::broadcast::error::TryRecvError;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::connect::{ACCESS, CHECK, CREATE, rows_of, with};
use crate::fake::packed;
use crate::object_create::{self, parts};
use crate::object_yaml::key;
use crate::objects::{rows, words};
use crate::pod_terminal::{OPEN, TYPED, entered, rest, send, typed, until, window};
use crate::secrets::{Captured, GET, LARGE, LIST, REVEAL, VALUE, repeats, tables_holding};
use crate::support::{booted, data};

const MANIFEST: &str = "kube.cluster.manifest";
const CLUSTER: &str = "throwaway";
const VAULT: &str = "vault";
const SECRETS_OFF: &str = "kube.object.refusal.secrets_off";
const READABLE: &str = r#"["secrets",null,"yes",null]"#;
const ENTERABLE: &str = r#"["terminal",null,"yes",null]"#;
const CHANGEABLE: &str = r#"["change",null,"yes",null]"#;
const YARD: &str = "yard";
const GUARDED: &str = "yard-guarded";
const COUNTED: &str = "yard-counted";
const FRESH: &str = "yard-fresh";
const NOT_SERVED: [&str; 4] = ["gateway", "grpc_route", "http_route", "tls_route"];
const PODS: &str = "kube.pod.list";
const WATCHED: &str = "the capture of this test is live";
const ATTEMPTS: usize = 60;
const PAUSE: Duration = Duration::from_millis(500);

struct Road {
    address: String,
    opened: Arc<AtomicUsize>,
}

impl Road {
    async fn to(server: &str) -> Self {
        let place = server.strip_prefix("https://").expect("an https address");
        let place = place.to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = format!("https://{}", listener.local_addr().expect("an address"));
        let opened = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&opened);
        tokio::spawn(async move {
            loop {
                let (mut near, _) = listener.accept().await.expect("a connection");
                counted.fetch_add(1, Ordering::SeqCst);
                let place = place.clone();
                tokio::spawn(async move {
                    let mut far = TcpStream::connect(place).await.expect("the cluster");
                    if let Err(error) = copy_bidirectional(&mut near, &mut far).await {
                        tracing::debug!(error = %error, "a connection to the cluster broke");
                    }
                });
            }
        });
        Self { address, opened }
    }

    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
}

fn given(name: &str) -> String {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| panic!("{name} is set by live.sh and is not set here"))
}

fn shell(harness: &Harness, command: &str) -> String {
    let done = Command::new("sh")
        .args(["-euc", command])
        .current_dir(harness.data_dir())
        .env("KUBECONFIG", given("KEEL_TEST_KUBE_CONFIG"))
        .output()
        .expect("a shell");
    let said = String::from_utf8_lossy(&done.stderr);
    let said = if repeats(&said) {
        "what it said holds a value"
    } else {
        said.as_ref()
    };
    assert!(done.status.success(), "{command}: {said}");
    String::from_utf8_lossy(&done.stdout).into_owned()
}

fn written(harness: &Harness, file: &str, text: &str) {
    fs::write(harness.data_dir().join(file), text).expect("a file");
}

fn secret(name: &str, values: Value) -> String {
    json!({
        "apiVersion": "v1", "kind": "Secret", "type": "Opaque",
        "metadata": { "name": name, "namespace": VAULT },
        "data": values,
    })
    .to_string()
}

async fn call(harness: &Harness, function: &str, params: Value) -> Reply {
    harness.call(Who::Admin, function, params).await
}

fn watched() -> (Captured, tracing::subscriber::DefaultGuard) {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!("{WATCHED}");
    (captured, logging)
}

pub(crate) async fn flushed(harness: &Harness) {
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides its flush")
        .flush()
        .await
        .expect("the audit is written");
}

async fn applied(harness: &Harness, wanted: &Value) -> String {
    let told = call(harness, MANIFEST, wanted.clone()).await;
    let told = |part: &str| data(&told)[part].as_str().expect("a text").to_owned();
    written(harness, "keel-access.yaml", &told("manifest"));
    shell(harness, &told("applyCommand"));
    told("tokenCommand")
}

async fn connected(harness: &Harness, road: &Road, wanted: &Value, ready: &str) -> String {
    let token = applied(harness, wanted).await;
    let mut found = String::new();
    for _ in 0..ATTEMPTS {
        let answer = shell(harness, &token);
        let place = json!({ "server": road.address, "way": "account", "answer": answer });
        let params = with(wanted.clone(), place);
        let checked = call(harness, CHECK, params.clone()).await;
        found = match checked.data() {
            Some(checked) => json!(rows_of(checked)).to_string(),
            None => key(&checked),
        };
        if found.contains(ready) {
            let params = with(params, json!({ "name": CLUSTER }));
            let created = call(harness, CREATE, params).await;
            return data(&created)["id"].as_str().expect("an id").to_owned();
        }
        tokio::time::sleep(PAUSE).await;
    }
    panic!("the account of the manifest never came to {ready}: {found}");
}

async fn page(harness: &Harness, address: &str) -> Value {
    let found = call(harness, GET, json!({ "id": address })).await;
    let found = data(&found).clone();
    assert!(!repeats(&found.to_string()), "{address} shows a value");
    found
}

fn id(page: &Value) -> &str {
    assert_eq!(page["refusal"], Value::Null);
    page["id"].as_str().expect("an id")
}

async fn shown(harness: &Harness, id: &str, name: &str) -> (Option<String>, Value) {
    let reply = call(harness, REVEAL, json!({ "id": id, "key": name })).await;
    let mut shown = data(&reply).clone();
    let value = shown["value"].take().as_str().map(str::to_owned);
    (value, shown)
}

async fn refused(harness: &Harness, id: &str, name: &str) -> String {
    let reply = call(harness, REVEAL, json!({ "id": id, "key": name })).await;
    assert!(reply.data().is_none(), "{name} of {id} was given");
    let error = format!("{:?}", reply.error());
    assert!(!repeats(&error), "the refusal of {name} holds a value");
    key(&reply)
}

#[tokio::test]
#[ignore = "needs the throwaway cluster of live.sh"]
async fn secrets() {
    let (captured, _logging) = watched();
    let harness = booted(Some(&keel_system::audit::MODULE)).await;
    let mut live = harness.live_events();
    let road = Road::to(&given("KEEL_TEST_KUBE_SERVER")).await;

    let binary = [VALUE.as_bytes(), b"\xff\x00"].concat();
    let larger: String = VALUE.chars().cycle().take(LARGE).collect();
    let largest = &larger[..LARGE - 1];
    let small = json!({ "password": packed(VALUE), "store.p12": STANDARD.encode(&binary) });
    let large = json!({ "larger": packed(&larger), "largest": packed(largest) });
    written(&harness, "db.json", &secret("db", small));
    written(&harness, "bulk.json", &secret("bulk", large));
    shell(&harness, &format!("kubectl create namespace {VAULT}"));
    shell(&harness, "kubectl apply -f db.json");
    shell(&harness, "kubectl create -f bulk.json");

    let wanted = json!({ "access": "view", "namespaces": [], "secrets": true });
    let cluster = connected(&harness, &road, &wanted, READABLE).await;
    let address = |rest: &str| format!("{cluster}/secret/{rest}");
    let (db, bulk, own) = (
        address("vault/db"),
        address("vault/bulk"),
        address("keel-access/keel"),
    );
    let scope = json!({ "scope": { "cluster": cluster } });

    let listed = call(&harness, LIST, scope.clone()).await;
    let listed = data(&listed);
    assert!(!repeats(&listed.to_string()), "the list shows a value");
    let named: Vec<Value> = rows(listed)
        .iter()
        .filter(|row| row["namespace"] == VAULT)
        .map(|row| json!([row["object"], row["name"], row["type"], row["keys"]]))
        .collect();
    assert_eq!(
        named,
        [
            json!([bulk, "bulk", "Opaque", 2]),
            json!([db, "db", "Opaque", 2]),
        ]
    );

    let small = page(&harness, &db).await;
    assert_eq!(
        small["keys"],
        json!([
            { "name": "password", "bytes": VALUE.len(), "binary": false },
            { "name": "store.p12", "bytes": binary.len(), "binary": true },
        ])
    );
    let large = page(&harness, &bulk).await;
    assert_eq!(
        large["keys"],
        json!([
            { "name": "larger", "bytes": LARGE, "binary": false },
            { "name": "largest", "bytes": LARGE - 1, "binary": false },
        ])
    );
    let (small, large) = (id(&small), id(&large));
    for (secret, name, expected, bytes) in [
        (small, "password", Some(VALUE), VALUE.len()),
        (small, "store.p12", None, binary.len()),
        (large, "largest", Some(largest), LARGE - 1),
    ] {
        let (value, rest) = shown(&harness, secret, name).await;
        assert!(value.as_deref() == expected, "{name} has another value");
        let is_binary = expected.is_none();
        assert_eq!(
            rest,
            json!({ "key": name, "value": null, "binary": is_binary, "bytes": bytes })
        );
    }
    assert_eq!(
        refused(&harness, large, "larger").await,
        "kube.secret.error.too_large"
    );

    let keel = page(&harness, &own).await;
    assert_eq!(
        keel["actions"]["reveal"],
        json!({ "allowed": false, "reason": "kube.secret.error.own" })
    );
    let opened = road.opened();
    assert!(opened > 0);
    assert_eq!(
        refused(&harness, id(&keel), "token").await,
        "kube.secret.error.own"
    );
    assert_eq!(road.opened(), opened);

    shell(&harness, "kubectl delete -f db.json");
    assert_eq!(
        refused(&harness, small, "password").await,
        "kube.object.error.gone"
    );
    let gone = page(&harness, &db).await;
    assert_eq!(gone["refusal"]["reason"], json!("absent"));
    shell(&harness, "kubectl apply -f db.json");
    assert_eq!(
        refused(&harness, small, "password").await,
        "kube.secret.error.replaced"
    );
    let again = page(&harness, &db).await;

    let closed = json!({ "id": cluster, "access": "view", "scope": "all", "secrets": false });
    data(&call(&harness, ACCESS, closed).await);
    let may = "kubectl --as=system:serviceaccount:keel-access:keel -n vault auth can-i get secrets";
    assert_eq!(shell(&harness, may).trim(), "yes");
    let opened = road.opened();
    let listed = call(&harness, LIST, scope).await;
    let told =
        ["title", "text"].map(|part| words(&harness, &format!("{SECRETS_OFF}.{part}"), &json!({})));
    assert!(rows(data(&listed)).is_empty());
    let notice = ["title", "text"].map(|part| &data(&listed)["notice"][part]);
    assert_eq!(json!(notice), json!(told));
    let shut = page(&harness, &db).await;
    assert_eq!(shut["refusal"]["reason"], json!("secrets_off"));
    assert_eq!(shut["keys"], json!([]));
    assert_eq!(
        refused(&harness, id(&again), "password").await,
        format!("{SECRETS_OFF}.text")
    );
    assert_eq!(road.opened(), opened);

    flushed(&harness).await;
    let log = captured.text();
    assert!(log.contains(WATCHED));
    assert!(!repeats(&log), "the log holds a value");
    loop {
        match live.try_recv() {
            Ok(frame) => assert!(!repeats(&frame.data.to_string()), "{} tells", frame.kind),
            Err(TryRecvError::Empty) => break,
            Err(error) => panic!("the events were not all seen: {error}"),
        }
    }
    let trail = format!(
        "SELECT concat_ws(' ', status, error_key, principal_id, subject,
                params_redacted->>'cluster', params_redacted->>'clusterId',
                params_redacted->>'namespace', params_redacted->>'name', params_redacted->>'key',
                (SELECT count(*) FROM jsonb_object_keys(params_redacted)), after::text)
         FROM audit_call WHERE function = '{REVEAL}'"
    );
    let mut audited = harness.database().rows(&trail).await;
    audited.sort();
    assert!(!repeats(&audited.join("\n")), "the audit holds a value");
    let admin = harness.principal(Who::Admin).id;
    let named = [
        ("committed", &bulk, "vault bulk largest"),
        ("committed", &db, "vault db password"),
        ("committed", &db, "vault db store.p12"),
        (
            "failed kube.secret.error.own",
            &own,
            "keel-access keel token",
        ),
    ]
    .map(|(outcome, subject, key)| {
        format!("{outcome} {admin} {subject} {CLUSTER} {cluster} {key} 5")
    });
    assert_eq!(audited, named);
    for value in [VALUE.to_owned(), packed(VALUE)] {
        assert_eq!(tables_holding(&harness, &value).await, Vec::<String>::new());
    }
    harness.finish().await;
}

#[tokio::test]
#[ignore = "needs the throwaway cluster of live.sh"]
async fn terminal() {
    let (captured, _logging) = watched();
    let harness = booted(Some(&keel_system::audit::MODULE)).await;
    let http = harness.http().await;
    let road = Road::to(&given("KEEL_TEST_KUBE_SERVER")).await;
    let wanted = json!({ "access": "view", "namespaces": [], "secrets": false, "terminal": true });
    let cluster = connected(&harness, &road, &wanted, ENTERABLE).await;

    let scope = json!({ "scope": { "cluster": cluster } });
    let listed = call(&harness, PODS, scope).await;
    let listed = data(&listed);
    let pod = rows(listed)
        .iter()
        .filter(|row| row["namespace"] == "shop" && row["status"] == "running")
        .filter_map(|row| row["object"].as_str())
        .find(|address| address.starts_with(&format!("{cluster}/pod/shop/storefront-")))
        .unwrap_or_else(|| panic!("no pod of storefront runs: {listed}"));
    let auto = window(pod, "storefront", "auto");

    let mut pipe = entered(&http, &auto).await;
    pipe.send(&typed(&format!("echo {TYPED}-$((6*7))\r"))).await;
    until(&mut pipe, &format!("{TYPED}-42")).await;
    pipe.send(&[1, 0, 100, 0, 40]).await;
    let sized = "until stty size | grep -x '40 [1]00'; do sleep 1; done\r";
    pipe.send(&typed(sized)).await;
    until(&mut pipe, "40 100").await;
    pipe.send(&typed("exit 7\r")).await;
    let end = rest(&mut pipe).await;
    let failed = "\r\nThe shell has finished with the code 7\r\n";
    assert!(end.ends_with(failed), "{end:?}");

    let mut pipe = entered(&http, &window(pod, "storefront", "bash")).await;
    let end = rest(&mut pipe).await;
    let absent = words(&harness, "kube.pod.terminal.end.no_shell", &json!({}));
    assert!(end.ends_with(&format!("\r\n{absent}\r\n")), "{end:?}");

    applied(&harness, &with(wanted, json!({ "terminal": false }))).await;
    let may = "kubectl --as=system:serviceaccount:keel-access:keel -n shop \
               auth can-i create pods --subresource=exec || true";
    let mut answer = String::new();
    for _ in 0..ATTEMPTS {
        answer = shell(&harness, may);
        if answer.starts_with("no") {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    assert!(answer.starts_with("no"), "the right stayed: {answer}");
    let told = send(&http, &auto).await;
    let right = "kube.pod.terminal.error.right";
    assert_eq!(told["error"]["key"], json!(right), "{told}");

    http.stop().await.expect("the server stops");
    let closed =
        "SELECT params_redacted->>'reason' FROM audit_call WHERE function = 'keel.pipe.close'";
    let mut ends = Vec::new();
    for _ in 0..ATTEMPTS {
        flushed(&harness).await;
        ends = harness.database().rows(closed).await;
        if ends.len() == 2 {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    assert_eq!(ends, ["done", "done"]);
    let trail = format!(
        "SELECT concat_ws(' ', status, error_key, subject, params_redacted->>'shell')
         FROM audit_call WHERE function = '{OPEN}'"
    );
    let mut audited = harness.database().rows(&trail).await;
    audited.sort();
    let named = [
        format!("committed {pod} auto"),
        format!("committed {pod} bash"),
        format!("failed {right} {pod} auto"),
    ];
    assert_eq!(audited, named);
    let log = captured.text();
    assert!(log.contains(WATCHED));
    assert!(!log.contains(TYPED), "the log holds what was typed");
    let holding = tables_holding(&harness, TYPED).await;
    assert_eq!(holding, Vec::<String>::new());
    harness.finish().await;
}

struct Yard<'h> {
    harness: &'h Harness,
    cluster: String,
}

impl Yard<'_> {
    async fn asked(&self, function: &str, place: &str, text: &str, agreed: bool) -> Reply {
        let mut params = json!({ "cluster": self.cluster, "namespace": place, "text": text });
        if function == object_create::CREATE {
            params["agreed"] = json!(agreed);
        }
        call(self.harness, function, params).await
    }

    async fn check(&self, place: &str, text: &str) -> Reply {
        self.asked(object_create::CHECK, place, text, false).await
    }

    async fn create(&self, place: &str, text: &str) -> Reply {
        self.asked(object_create::CREATE, place, text, false).await
    }

    async fn closed(&self, text: &str) -> Value {
        let reply = self.check(YARD, text).await;
        assert_eq!(parts(&reply, "outcome"), ["closed"]);
        parts(&reply, "error")[0].clone()
    }

    async fn sample(&self, kind: &str) -> Option<String> {
        let params = json!({ "cluster": self.cluster, "kind": kind });
        let page = call(self.harness, object_create::START, params).await;
        let page = data(&page);
        let is_open = page["refusal"].is_null();
        is_open.then(|| page["text"].as_str().expect("a sample").to_owned())
    }

    async fn opened(&self, open: &Value) -> Value {
        let screen = open["screen"].as_str().expect("a screen");
        let page = call(self.harness, screen, open["params"].clone()).await;
        data(&page).clone()
    }
}

fn kinds_with_a_button(harness: &Harness) -> Vec<String> {
    let mut kinds = Vec::new();
    for function in harness.registry().functions() {
        let ui = json!(function.descriptor())["ui"].clone();
        let actions = ui["actions"].as_array().into_iter().flatten();
        let chosen = actions
            .filter(|action| action["screen"] == object_create::CREATE)
            .filter_map(|action| action["params"]["kind"].as_str())
            .filter(|kind| !kind.starts_with('$'));
        kinds.extend(chosen.map(str::to_owned));
    }
    kinds.sort();
    kinds
}

fn joined(objects: &[&Value]) -> String {
    let objects: Vec<String> = objects.iter().map(ToString::to_string).collect();
    objects.join("\n---\n")
}

fn settings(name: &str) -> Value {
    json!({
        "apiVersion": "v1", "kind": "ConfigMap", "metadata": { "name": name },
        "data": { "password": VALUE },
    })
}

fn keyed(name: &str) -> Value {
    json!({
        "apiVersion": "v1", "kind": "Secret", "metadata": { "name": name },
        "data": { "password": packed(VALUE) },
    })
}

fn storefront(name: &str, container: &Value) -> Value {
    let labels = json!({ "app": name });
    json!({
        "apiVersion": "apps/v1", "kind": "Deployment", "metadata": { "name": name },
        "spec": {
            "replicas": 0,
            "selector": { "matchLabels": labels },
            "template": { "metadata": { "labels": labels }, "spec": { "containers": [container] } },
        },
    })
}

#[tokio::test]
#[ignore = "needs the throwaway cluster of live.sh"]
async fn create() {
    let (captured, _logging) = watched();
    let harness = booted(Some(&keel_system::audit::MODULE)).await;
    let road = Road::to(&given("KEEL_TEST_KUBE_SERVER")).await;
    for namespace in [YARD, GUARDED, COUNTED] {
        shell(&harness, &format!("kubectl create namespace {namespace}"));
    }
    let warned = "pod-security.kubernetes.io/warn=baseline";
    shell(
        &harness,
        &format!("kubectl label namespace {GUARDED} {warned}"),
    );
    let wanted = json!({ "access": "work", "namespaces": [], "secrets": false });
    let cluster = connected(&harness, &road, &wanted, CHANGEABLE).await;
    let yard = Yard {
        harness: &harness,
        cluster: cluster.clone(),
    };

    let mut proven = 0;
    for kind in kinds_with_a_button(&harness) {
        let Some(text) = yard.sample(&kind).await else {
            continue;
        };
        proven += 1;
        if !NOT_SERVED.contains(&kind.as_str()) {
            let reply = yard.check(YARD, &text).await;
            assert_eq!(
                parts(&reply, "outcome"),
                ["ready"],
                "{kind}: {}",
                data(&reply)
            );
        }
    }
    assert_eq!(proven, 16, "a kind of the level work has no sample here");
    let own = keyed("own").to_string();
    let reason = yard.closed(&own).await;
    assert_eq!(reason, json!("kube.object.refusal.create_full.text"));

    let image = json!({ "name": "web", "image": "registry.example.com/web:1" });
    let service = json!({
        "apiVersion": "v1", "kind": "Service", "metadata": { "name": "web" },
        "spec": { "selector": { "app": "web" }, "ports": [{ "port": 80 }] },
    });
    let web = storefront("web", &image);
    let three = joined(&[&settings("settings"), &web, &service]);
    let state = format!(
        "kubectl -n {YARD} get configmap/settings deployment/web service/web \
         -o jsonpath='{{range .items[*]}}{{.metadata.uid}} {{.metadata.generation}}{{\"\\n\"}}{{end}}'"
    );
    let reply = yard.create(YARD, &three).await;
    assert_eq!(parts(&reply, "outcome"), ["created"; 3]);
    assert_eq!(data(&reply)["created"], json!(3));
    let made = shell(&harness, &state);
    for open in parts(&reply, "open") {
        assert_eq!(yard.opened(&open).await["refusal"], Value::Null, "{open}");
    }
    let mut is_listed = false;
    for _ in 0..ATTEMPTS {
        let scope = json!({ "scope": { "cluster": cluster } });
        let listed = call(&harness, "kube.workload.list", scope).await;
        is_listed = rows(data(&listed))
            .iter()
            .any(|row| row["namespace"] == YARD && row["name"] == "web");
        if is_listed {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    assert!(is_listed, "the new Deployment is not in the list");
    let reply = yard.create(YARD, &three).await;
    assert_eq!(parts(&reply, "outcome"), ["exists"; 3]);
    assert_eq!(shell(&harness, &state), made);

    let mut mistaken = storefront("mistaken", &image);
    mistaken["spec"]["replicsa"] = json!(1);
    let reply = yard
        .create(YARD, &joined(&[&settings("beside"), &mistaken]))
        .await;
    assert_eq!(parts(&reply, "outcome"), ["ready", "refused"]);
    let path = parts(&reply, "reasons")[1][0]["path"].clone();
    assert_eq!(path, "spec.replicsa", "{}", data(&reply));
    let beside = format!("kubectl -n {YARD} get configmap beside --ignore-not-found -o name");
    assert_eq!(shell(&harness, &beside), "");

    let powers = json!({ "securityContext": { "privileged": true } });
    let agent = joined(&[&storefront("agent", &with(image, powers))]);
    let reply = yard.create(GUARDED, &agent).await;
    assert_eq!(key(&reply), "kube.object.create.error.unagreed");
    let agents = format!("kubectl -n {GUARDED} get deployments -o name");
    assert_eq!(shell(&harness, &agents), "");
    let reply = yard
        .asked(object_create::CREATE, GUARDED, &agent, true)
        .await;
    assert_eq!(parts(&reply, "outcome"), ["created"]);
    let warnings = parts(&reply, "warnings")[0].to_string();
    assert!(warnings.contains("PodSecurity"), "{warnings}");

    let hard = "count/cronjobs.batch=1";
    let counting = format!(
        "kubectl -n {COUNTED} create quota jobs --hard={hard}
         for _ in $(seq 60); do
           kubectl -n {COUNTED} get quota jobs -o jsonpath='{{.status.used}}' | grep -q cronjobs && exit 0
           sleep 1
         done
         exit 1"
    );
    shell(&harness, &counting);
    let nightly = yard.sample("cron_job").await.expect("a sample");
    let [one, two] = ["one", "two"].map(|name| nightly.replace("my-job", name));
    let text = [one, two, settings("after").to_string()].join("\n---\n");
    let reply = yard.create(COUNTED, &text).await;
    assert_eq!(parts(&reply, "outcome"), ["created", "refused", "unsent"]);

    let full = json!({ "id": cluster, "access": "full", "scope": "all", "secrets": false });
    let changed = call(&harness, ACCESS, full.clone()).await;
    let former = data(&changed)["cleanupCommand"][0].as_str();
    shell(&harness, former.expect("a command for the former rights"));
    applied(&harness, &with(wanted, json!({ "access": "full" }))).await;
    let may =
        "kubectl --as=system:serviceaccount:keel-access:keel auth can-i create namespaces || true";
    let mut answer = String::new();
    for _ in 0..ATTEMPTS {
        answer = shell(&harness, may);
        if answer.starts_with("yes") {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    assert!(answer.starts_with("yes"), "the right never came: {answer}");
    let mut inside = settings("settings");
    inside["metadata"]["namespace"] = json!(FRESH);
    let namespace =
        json!({ "apiVersion": "v1", "kind": "Namespace", "metadata": { "name": FRESH } });
    let backup = json!({
        "apiVersion": "example.com/v1", "kind": "Backup", "metadata": { "name": "nightly" },
    });
    let text = joined(&[&inside, &backup, &namespace]);
    let reply = yard.check(YARD, &text).await;
    assert_eq!(parts(&reply, "outcome"), ["ready", "later", "ready"]);
    let reply = yard.create(YARD, &text).await;
    assert_eq!(parts(&reply, "outcome"), ["created"; 3], "{}", data(&reply));
    assert_eq!(parts(&reply, "kind"), ["Namespace", "ConfigMap", "Backup"]);
    let page = yard.opened(&parts(&reply, "open")[2]).await;
    assert_eq!(page["refusal"], Value::Null);

    let reason = yard.closed(&own).await;
    assert_eq!(reason, json!(format!("{SECRETS_OFF}.text")));
    data(&call(&harness, ACCESS, with(full, json!({ "secrets": true }))).await);
    let sample = yard.sample("secret").await.expect("a sample");
    let text = [sample, own].join("\n---\n");
    for outcome in ["created", "exists"] {
        let reply = yard.create(YARD, &text).await;
        assert_eq!(parts(&reply, "outcome"), [outcome; 2], "{}", data(&reply));
        for open in parts(&reply, "open") {
            let page = yard.opened(&open).await;
            assert_eq!(page["refusal"], Value::Null, "{open}");
            assert!(!repeats(&page.to_string()), "{open} shows a value");
        }
    }
    for (name, field, value) in [
        ("my-secret", "greeting", "hello"),
        ("own", "password", VALUE),
    ] {
        let read = format!("kubectl -n {YARD} get secret {name} -o jsonpath='{{.data.{field}}}'");
        assert_eq!(shell(&harness, &read), packed(value), "{name}");
    }

    flushed(&harness).await;
    let trail = "SELECT concat_ws(' ', status, params_redacted->>'name') FROM audit_call
                 WHERE function = 'kube.object.create' AND params_redacted->>'namespace' = 'yard-counted'";
    let mut audited = harness.database().rows(trail).await;
    audited.sort();
    assert_eq!(audited, ["committed one", "failed two"]);
    let log = captured.text();
    assert!(log.contains(WATCHED));
    assert!(!repeats(&log), "the log holds a value");
    for value in [VALUE.to_owned(), packed(VALUE)] {
        assert_eq!(tables_holding(&harness, &value).await, Vec::<String>::new());
    }
    let places = [YARD, GUARDED, COUNTED, FRESH].join(" ");
    shell(
        &harness,
        &format!("kubectl delete namespace {places} --wait=false"),
    );
    harness.finish().await;
}
