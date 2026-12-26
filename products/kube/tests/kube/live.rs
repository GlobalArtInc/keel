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
use crate::object_yaml::key;
use crate::objects::{rows, words};
use crate::secrets::{Captured, GET, LARGE, LIST, REVEAL, VALUE, repeats, tables_holding};
use crate::support::{booted, data};

const MANIFEST: &str = "kube.cluster.manifest";
const CLUSTER: &str = "throwaway";
const VAULT: &str = "vault";
const SECRETS_OFF: &str = "kube.object.refusal.secrets_off";
const READABLE: &str = r#"["secrets",null,"yes",null]"#;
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

async fn connected(harness: &Harness, road: &Road) -> String {
    let wanted = json!({ "access": "view", "namespaces": [], "secrets": true });
    let told = call(harness, MANIFEST, wanted.clone()).await;
    let told = |part: &str| data(&told)[part].as_str().expect("a text").to_owned();
    written(harness, "keel-access.yaml", &told("manifest"));
    shell(harness, &told("applyCommand"));
    let mut found = String::new();
    for _ in 0..ATTEMPTS {
        let answer = shell(harness, &told("tokenCommand"));
        let place = json!({ "server": road.address, "way": "account", "answer": answer });
        let params = with(wanted.clone(), place);
        let checked = call(harness, CHECK, params.clone()).await;
        found = match checked.data() {
            Some(checked) => json!(rows_of(checked)).to_string(),
            None => key(&checked),
        };
        if found.contains(READABLE) {
            let params = with(params, json!({ "name": CLUSTER }));
            let created = call(harness, CREATE, params).await;
            return data(&created)["id"].as_str().expect("an id").to_owned();
        }
        tokio::time::sleep(PAUSE).await;
    }
    panic!("the account of the manifest never came to read Secrets: {found}");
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
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!("the capture of this test is live");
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

    let cluster = connected(&harness, &road).await;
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

    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides its flush")
        .flush()
        .await
        .expect("the audit is written");
    let log = captured.text();
    assert!(log.contains("the capture of this test is live"));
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
