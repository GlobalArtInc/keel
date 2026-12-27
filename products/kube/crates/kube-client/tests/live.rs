use std::collections::BTreeMap;
use std::env;
use std::net::Ipv4Addr;
use std::time::Duration;

use futures::StreamExt;
use keel_kube_client::account::{self, CustomKind};
use keel_kube_client::catalog::{self, Change, Entry, KINDS};
use keel_kube_client::ownership::{self, Tool};
use keel_kube_client::status::{self, Status};
use keel_kube_client::yaml;
use keel_kube_client::{
    Access, Authority, Client, Credential, Discovery, Ending, Error, FIELD_MANAGER, Kind, LogQuery,
    Name, Namespace, NewObject, Object, ObjectKind, Scope, SecretText, Server, Shell, Size,
    Subject, TableQuery, Terminal, owners,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, timeout};

const WORKLOAD: &str = "storefront";
const FLUX: &str = "kustomize-controller";
const NOTE: &str = "example.com/note";
const SEE: [&str; 3] = ["get", "list", "watch"];
const CHANGE: [&str; 4] = ["create", "delete", "patch", "update"];
const WRITE: [&str; 3] = ["create", "patch", "update"];
const COLUMNS: &str = include_str!("columns.txt");
const DEVICES: &str = "resource.k8s.io";
const FIRST_VERSION: &str = "1.31.";
const POURED: usize = 5_000_000;
const TYPED: &str = "until [ \"$(stty size)\" = '50 120' ]; do sleep 1; done; head -c 5000000 /dev/zero | tr '\\0' x; exit 7\n";
const YOUNG: [&str; 2] = [
    "mutating_admission_policy",
    "mutating_admission_policy_binding",
];
const ABSENT: [&str; 8] = [
    "autoscaling.k8s.io",
    "gateway.networking.k8s.io",
    "helm.toolkit.fluxcd.io",
    "image.toolkit.fluxcd.io",
    "keda.sh",
    "kustomize.toolkit.fluxcd.io",
    "notification.toolkit.fluxcd.io",
    "source.toolkit.fluxcd.io",
];
const NEVER: [(&str, &str, &str); 5] = [
    ("create", "pods", "exec"),
    ("create", "pods", "attach"),
    ("create", "pods", "portforward"),
    ("get", "nodes", "proxy"),
    ("create", "serviceaccounts", "token"),
];

fn client() -> Client {
    let read = |key: &str| env::var(key).unwrap_or_else(|_| panic!("{key} is not set"));
    Client::new(
        Server::parse(&read("KEEL_TEST_KUBE_SERVER"))
            .unwrap()
            .pinned(vec![Ipv4Addr::LOCALHOST.into()])
            .unwrap(),
        &Authority::from_pem(&read("KEEL_TEST_KUBE_AUTHORITY")).unwrap(),
        Credential::Token(SecretText::new(read("KEEL_TEST_KUBE_TOKEN"))),
    )
    .unwrap()
}

fn namespace(text: &str) -> Namespace {
    Namespace::parse(text).unwrap()
}

fn workload() -> Name {
    Name::parse(WORKLOAD).unwrap()
}

fn is_forbidden<T>(answer: &Result<T, Error>) -> bool {
    matches!(answer, Err(Error::Forbidden { .. }))
}

async fn granted(client: &Client, access: Access) {
    for _ in 0..60 {
        if client.can_i(std::slice::from_ref(&access)).await == Ok(vec![true]) {
            return;
        }
        sleep(Duration::from_millis(500)).await;
    }
    panic!("the cluster never granted {access:?}");
}

async fn withdrawn(client: &Client, access: Access) {
    for _ in 0..60 {
        if client.can_i(std::slice::from_ref(&access)).await == Ok(vec![false]) {
            return;
        }
        sleep(Duration::from_millis(500)).await;
    }
    panic!("the cluster never took back {access:?}");
}

async fn answers(
    client: &Client,
    expected: bool,
    verbs: &[&str],
    place: Option<&Namespace>,
    kinds: impl Fn(&Entry) -> bool,
) {
    let asked: Vec<Access> = KINDS
        .iter()
        .filter(|entry| kinds(entry))
        .flat_map(|entry| verbs.iter().map(move |verb| (*verb, entry)))
        .map(|(verb, entry)| {
            let access = Access::new(verb, entry.group, entry.plural);
            match place {
                Some(namespace) => access.within(namespace),
                None => access,
            }
        })
        .collect();
    let found = client.can_i(&asked).await.unwrap();
    let other: Vec<_> = asked
        .iter()
        .zip(found)
        .filter(|(_, allowed)| *allowed != expected)
        .collect();
    assert!(!asked.is_empty() && other.is_empty(), "{other:?}");
}

async fn never(client: &Client) {
    let asked = NEVER.map(|(verb, resource, part)| {
        Access::new(verb, "", resource)
            .subresource(part)
            .within(&namespace("shop"))
    });
    assert_eq!(client.can_i(&asked).await, Ok(vec![false; NEVER.len()]));
}

async fn known(client: &Client) {
    let Discovery::Known(found) = client.discovery().await.unwrap() else {
        panic!("the cluster did not list its kinds");
    };
    assert_eq!(found.silent, Vec::<String>::new());
    let served = |group: &str, plural: &str| {
        found
            .resources
            .iter()
            .find(|served| served.group == group && served.plural == plural)
    };
    let is_first = client
        .version()
        .await
        .unwrap()
        .text
        .starts_with(FIRST_VERSION);
    let is_absent = |entry: &Entry| {
        ABSENT.contains(&entry.group)
            || (is_first && (entry.group == DEVICES || YOUNG.contains(&entry.id)))
    };
    for entry in KINDS.iter().filter(|entry| !entry.group.is_empty()) {
        let served = served(entry.group, entry.plural);
        assert_eq!(served.is_none(), is_absent(entry), "{entry:?}");
        let Some(served) = served else {
            continue;
        };
        assert_eq!(served.kind, entry.kind);
        assert_eq!(served.namespaced, entry.namespaced, "{served:?}");
        let newest = entry.versions[0];
        assert!(served.versions.iter().any(|version| version == newest));
    }
    drawn(client, is_absent).await;
    let backup = served("example.com", "backups").unwrap();
    assert_eq!((backup.kind.as_str(), backup.namespaced), ("Backup", true));
    assert_eq!(backup.versions, ["v1"]);
    let custom = CustomKind::new("example.com", "backups").unwrap();
    assert_eq!(account::custom(&found).kinds, [custom]);

    let Discovery::Known(whole) = client.whole_discovery().await.unwrap() else {
        panic!("the cluster did not list its built-in kinds");
    };
    let (core, groups): (Vec<_>, Vec<_>) = whole
        .resources
        .into_iter()
        .partition(|served| served.group.is_empty());
    assert_eq!(groups, found.resources);
    for entry in KINDS.iter().filter(|entry| entry.group.is_empty()) {
        assert!(core.iter().any(|served| served.plural == entry.plural));
    }
}

async fn drawn(client: &Client, is_absent: impl Fn(&Entry) -> bool) {
    let mut wanted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for line in COLUMNS.lines() {
        let (id, column) = line.split_once(": ").unwrap();
        wanted.entry(id).or_default().push(column);
    }
    for (id, columns) in wanted {
        let entry = catalog::by_id(id).unwrap();
        if is_absent(entry) {
            continue;
        }
        let kind = ObjectKind::new(
            entry.group,
            entry.versions[0],
            entry.plural,
            entry.kind,
            entry.namespaced,
        );
        let query = TableQuery {
            rows: 1,
            labels: &[],
        };
        let table = client.table(&kind, &Scope::All, query).await.unwrap();
        for column in columns {
            let is_sent = table.columns.iter().any(|sent| sent.name == column);
            assert!(is_sent, "{id} has no {column}: {:?}", table.columns);
        }
    }
}

async fn settled(client: &Client) {
    for _ in 0..120 {
        let found = client
            .workload(Kind::Deployment, &namespace("shop"), &workload())
            .await
            .unwrap();
        if status::of(&found, &[], chrono::Utc::now()) == Status::Ready {
            return;
        }
        sleep(Duration::from_secs(1)).await;
    }
    panic!("the workload never became ready");
}

#[tokio::test]
#[ignore = "needs a cluster with the view manifest"]
async fn view() {
    let client = client();
    let shop = namespace("shop");
    withdrawn(&client, Access::new("list", "", "secrets")).await;
    withdrawn(&client, Access::new("patch", "apps", "deployments")).await;
    granted(&client, Access::new("list", "apps", "deployments")).await;
    granted(&client, Access::new("list", "", "configmaps")).await;
    let secret = |entry: &Entry| entry.kind == "Secret";
    answers(&client, true, &SEE, None, |entry| !secret(entry)).await;
    answers(&client, false, &SEE, None, secret).await;
    answers(&client, false, &CHANGE, None, |_| true).await;
    never(&client).await;
    known(&client).await;
    assert!(client.version().await.unwrap().text.starts_with("1."));
    let certificate = client.certificate().await.unwrap();
    assert_eq!(certificate.name, "kube-apiserver");
    assert!(certificate.not_after > chrono::Utc::now());
    let namespaces = client.namespaces().await.unwrap();
    assert!(namespaces.iter().any(|namespace| namespace.name == "shop"));
    let nodes = client.nodes().await.unwrap();
    assert!(nodes[0].ready && nodes[0].memory > Some(0) && nodes[0].cpu > Some(0.0));
    assert_eq!(client.node_usage().await, Ok(None));
    for kind in Kind::ALL {
        client.workloads(kind, &Scope::All).await.unwrap();
    }
    settled(&client).await;
    let found = client
        .workload(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    assert_eq!(client.applications(&Scope::All).await, Ok(None));
    let owner = ownership::of(&found, &[]).unwrap();
    assert_eq!(owner.tool, Tool::FluxKustomization);
    assert_eq!((found.ready, found.wanted), (1, 1));
    assert_eq!(client.managed_by(&owner, &Scope::All).await, Ok(None));
    let pods = client
        .pods(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    let current = pods
        .iter()
        .find(|pod| pod.current && !pod.closing)
        .unwrap_or_else(|| panic!("no pod of the current version: {pods:?}"));
    assert!(current.ready, "{current:?}");
    assert_eq!(status::trouble(current, chrono::Utc::now()), None);
    let subject = Subject::Workload(Kind::Deployment, workload());
    let events = client.events(&shop, &subject).await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.reason == "ScalingReplicaSet")
    );
    let history = client
        .history(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    assert!(history.len() >= 2 && history[0].current);

    let pod = Name::parse(&current.name).unwrap();
    let query = LogQuery {
        follow: true,
        timestamps: true,
        ..LogQuery::default()
    };
    let mut log = Box::pin(client.logs(&shop, &pod, &workload(), &query));
    let first = log.next().await.unwrap().unwrap();
    assert!(first.text.starts_with("tick") && first.at.is_some());
    drop(log);

    assert!(is_forbidden(
        &client.restart(Kind::Deployment, &shop, &workload()).await
    ));
    assert!(is_forbidden(
        &client.scale(Kind::Deployment, &shop, &workload(), 2).await
    ));
    assert!(is_forbidden(
        &client.delete_pod(&shop, &pod, &current.uid).await
    ));
    let object = client
        .get(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    assert!(is_forbidden(&client.dry_run(&object).await));
    assert!(is_forbidden(&client.secrets(&shop).await));
    assert!(is_forbidden(&client.releases(&Scope::All).await));
}

fn edited(object: &Object, change: impl Fn(&mut Value)) -> Object {
    let mut value = object.value().clone();
    change(&mut value);
    Object::new(value).unwrap()
}

fn owned(object: &Object, place: &str) -> Vec<String> {
    let owners = owners(object, place);
    owners.into_iter().map(|owner| owner.name).collect()
}

fn planned(namespace: &str, suspend: &str) -> NewObject {
    let object = json!({
        "apiVersion": "batch/v1",
        "kind": "CronJob",
        "metadata": { "name": "planned", "namespace": namespace },
        "spec": {
            "schedule": "0 3 * * *",
            suspend: true,
            "jobTemplate": { "spec": { "template": { "spec": {
                "restartPolicy": "Never",
                "containers": [{ "name": "planned", "image": "registry.k8s.io/pause:3.10" }],
            } } } },
        },
    });
    NewObject::of(&Kind::CronJob.into(), object).unwrap()
}

async fn broken(client: &Client, kind: Kind) {
    let labels = json!({ "app": "broken", "kind": kind.as_str() });
    let mut spec = json!({
        "selector": { "matchLabels": labels },
        "template": {
            "metadata": { "labels": labels },
            "spec": { "containers": [{ "name": "broken", "image": "registry.invalid/none:1" }] },
        },
    });
    if kind == Kind::StatefulSet {
        spec["serviceName"] = json!("broken");
    }
    let object = json!({
        "apiVersion": "apps/v1",
        "kind": kind.as_str(),
        "metadata": { "name": "broken", "namespace": "shop" },
        "spec": spec,
    });
    let object = NewObject::of(&kind.into(), object).unwrap();
    client.create(&object).await.unwrap();
    let (shop, name) = (namespace("shop"), Name::parse("broken").unwrap());
    let mut seen = Status::Ready;
    for _ in 0..120 {
        let found = client.workload(kind, &shop, &name).await.unwrap();
        let pods = client.pods(kind, &shop, &name).await.unwrap();
        seen = status::of(&found, &pods, chrono::Utc::now());
        if seen == Status::Failed {
            return;
        }
        sleep(Duration::from_millis(500)).await;
    }
    panic!("a {kind:?} without an image stayed {seen:?}");
}

#[tokio::test]
#[ignore = "needs a cluster with the work manifest for the namespace shop"]
async fn work() {
    let client = client();
    let (shop, data) = (namespace("shop"), namespace("data"));
    let kind = Kind::Deployment;
    granted(
        &client,
        Access::new("patch", "apps", "deployments").within(&shop),
    )
    .await;
    granted(&client, Access::new("list", "", "configmaps")).await;
    let secret = |entry: &Entry| entry.kind == "Secret";
    let work = |entry: &Entry| entry.change == Change::Work;
    answers(&client, true, &SEE, None, |entry| !secret(entry)).await;
    answers(&client, false, &SEE, Some(&shop), secret).await;
    answers(&client, true, &CHANGE, Some(&shop), work).await;
    answers(&client, false, &WRITE, Some(&shop), |entry| !work(entry)).await;
    answers(&client, false, &CHANGE, Some(&data), |_| true).await;
    answers(&client, false, &CHANGE, None, |_| true).await;
    never(&client).await;
    assert!(is_forbidden(&client.secrets(&shop).await));
    assert!(is_forbidden(
        &client.secret(&shop, &Name::parse("db").unwrap()).await
    ));
    client.workload(kind, &data, &workload()).await.unwrap();
    assert!(is_forbidden(
        &client.restart(kind, &data, &workload()).await
    ));
    settled(&client).await;

    let object = client.get(kind, &shop, &workload()).await.unwrap();
    let (replicas, image) = ("/spec/replicas", "/spec/template/spec/containers/0/image");
    assert_eq!(owned(&object, replicas), [FLUX]);
    let changed = edited(&object, |value| {
        value["spec"]["replicas"] = json!(2);
        value["metadata"]["annotations"]
            .as_object_mut()
            .unwrap()
            .remove(NOTE)
            .unwrap();
    });
    let checked = client.dry_run(&changed).await.unwrap();
    assert_eq!(checked.value()["spec"]["replicas"], 2);
    assert_eq!(checked.value()["metadata"]["annotations"].get(NOTE), None);
    let unknown = edited(&object, |value| value["spec"]["replicaz"] = json!(2));
    assert!(matches!(
        client.dry_run(&unknown).await,
        Err(Error::Invalid { .. })
    ));
    let before = client.get(kind, &shop, &workload()).await.unwrap();
    assert_eq!(before.value()["spec"]["replicas"], 1);

    client.apply(&changed).await.unwrap();
    for late in [client.dry_run(&changed).await, client.apply(&changed).await] {
        assert!(matches!(late, Err(Error::Conflict { .. })), "{late:?}");
    }
    let after = client.get(kind, &shop, &workload()).await.unwrap();
    assert_eq!(after.value()["metadata"]["annotations"].get(NOTE), None);
    assert_eq!(owned(&after, replicas), [FIELD_MANAGER]);
    assert_eq!(owned(&after, image), [FLUX]);

    settled(&client).await;
    let read = client.get(kind, &shop, &workload()).await.unwrap();
    let text = yaml::write(read.value()).unwrap();
    assert!(text.starts_with("apiVersion: apps/v1\nkind: Deployment\nmetadata:\n"));
    let text = text.replace("\n  replicas: 2\n", "\n  replicas: 3\n");
    let typed = Object::new(yaml::read(&text).unwrap()).unwrap();
    let checked = client.dry_run(&typed).await.unwrap();
    assert_eq!(checked.value()["spec"]["replicas"], 3);
    let written = client.apply(&typed).await.unwrap();
    assert_eq!(written.value()["spec"]["replicas"], 3);
    assert_ne!(written.resource_version(), read.resource_version());
    let late = client.apply(&typed).await;
    assert!(matches!(late, Err(Error::Conflict { .. })), "{late:?}");

    let mistyped = planned("shop", "suspended");
    for refused in [
        client.dry_run_create(&mistyped).await,
        client.create(&mistyped).await,
    ] {
        assert!(
            matches!(&refused, Err(Error::Invalid { text, .. }) if text.contains("spec.suspended")),
            "{refused:?}"
        );
    }
    let object = planned("shop", "suspend");
    client.dry_run_create(&object).await.unwrap();
    let taken = client.create(&object).await.unwrap();
    assert!(!taken.uid.is_empty());
    for repeated in [
        client.dry_run_create(&object).await,
        client.create(&object).await,
    ] {
        assert!(
            matches!(repeated, Err(Error::Exists { .. })),
            "{repeated:?}"
        );
    }
    let foreign = planned("data", "suspend");
    assert!(is_forbidden(&client.create(&foreign).await));
    for kind in [Kind::Deployment, Kind::StatefulSet, Kind::DaemonSet] {
        broken(&client, kind).await;
    }
    settled(&client).await;
    client.scale(kind, &shop, &workload(), 1).await.unwrap();
    settled(&client).await;

    let history = client.history(kind, &shop, &workload()).await.unwrap();
    let oldest = history.last().unwrap().clone();
    client
        .rollback(kind, &shop, &workload(), oldest.number)
        .await
        .unwrap();
    settled(&client).await;
    let history = client.history(kind, &shop, &workload()).await.unwrap();
    assert_eq!(history[0].name, oldest.name);

    client.restart(kind, &shop, &workload()).await.unwrap();
    settled(&client).await;
    let pods = client.pods(kind, &shop, &workload()).await.unwrap();
    let pod = pods.iter().find(|pod| !pod.closing).unwrap();
    let pod_name = Name::parse(&pod.name).unwrap();
    assert!(matches!(
        client.delete_pod(&shop, &pod_name, "another-uid").await,
        Err(Error::Conflict { .. })
    ));
    client.delete_pod(&shop, &pod_name, &pod.uid).await.unwrap();
}

#[tokio::test]
#[ignore = "needs a cluster with the full manifest"]
async fn full() {
    let client = client();
    let shop = namespace("shop");
    granted(&client, Access::new("list", "", "secrets")).await;
    let secrets = client.secrets(&shop).await.unwrap();
    assert!(secrets.iter().any(|secret| secret.name == "db"));
    let secret = client
        .secret(&shop, &Name::parse("db").unwrap())
        .await
        .unwrap();
    assert_eq!(secret.data["password"].expose(), b"hunter2");
    let releases = client.releases(&Scope::All).await.unwrap();
    assert_eq!(
        (releases[0].name.as_str(), releases[0].revision),
        ("redis", 1)
    );
    let raw = client
        .release(&shop, &Name::parse(&releases[0].secret).unwrap())
        .await
        .unwrap();
    assert_eq!(raw.expose(), b"SDRzSQ==");
    client
        .restart(Kind::Deployment, &namespace("data"), &workload())
        .await
        .unwrap();
}

async fn poured(terminal: &mut Terminal) -> Vec<u8> {
    let mut output = Vec::new();
    timeout(Duration::from_secs(120), terminal.read_to_end(&mut output))
        .await
        .unwrap()
        .unwrap();
    output
}

#[tokio::test]
#[ignore = "needs a cluster where the account may open a shell in the namespace shop"]
async fn terminal() {
    let client = client();
    let shop = namespace("shop");
    for verb in ["create", "get"] {
        let access = Access::new(verb, "", "pods").subresource("exec");
        granted(&client, access.within(&shop)).await;
    }
    settled(&client).await;
    let pods = client
        .pods(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    let pod = pods.iter().find(|pod| pod.ready && !pod.closing).unwrap();
    let pod = Name::parse(&pod.name).unwrap();
    let small = Size::new(100, 40).unwrap();

    let mut shell = client
        .exec(&shop, &pod, &workload(), Shell::Auto, small)
        .await
        .unwrap();
    shell.write_all(TYPED.as_bytes()).await.unwrap();
    shell.resize(Size::new(120, 50).unwrap());
    let output = poured(&mut shell).await;
    let sent = output.iter().filter(|byte| **byte == b'x').count();
    assert!((POURED..POURED + 100).contains(&sent), "{sent}");
    assert_eq!(shell.ending(), Some(&Ending::Exited(7)));

    let mut absent = client
        .exec(&shop, &pod, &workload(), Shell::Bash, small)
        .await
        .unwrap();
    poured(&mut absent).await;
    assert_eq!(absent.ending(), Some(&Ending::NoShell));
}
