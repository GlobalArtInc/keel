use std::env;
use std::time::Duration;

use futures::StreamExt;
use keel_kube_client::ownership::Tool;
use keel_kube_client::status::{self, Status};
use keel_kube_client::{
    Access, Authority, Client, Credential, Error, Kind, LogQuery, Name, Namespace, Object, Scope,
    SecretText, Server, Subject,
};
use serde_json::{Value, json};
use tokio::time::sleep;

const WORKLOAD: &str = "storefront";
const FLUX: &str = "kustomize-controller";

fn client() -> Client {
    let read = |key: &str| env::var(key).unwrap_or_else(|_| panic!("{key} is not set"));
    Client::new(
        Server::parse(&read("KEEL_TEST_KUBE_SERVER")).unwrap(),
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

async fn settled(client: &Client) {
    for _ in 0..120 {
        let found = client
            .workload(Kind::Deployment, &namespace("shop"), &workload())
            .await
            .unwrap();
        if status::of(&found) == Status::Ready {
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
    granted(&client, Access::new("list", "apps", "deployments")).await;
    assert!(client.version().await.unwrap().text.starts_with("1."));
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
    let owner = found.owner.clone().unwrap();
    assert_eq!(owner.tool, Tool::FluxKustomization);
    assert_eq!((found.ready, found.wanted), (1, 1));
    assert_eq!(client.managed_by(&owner).await, Ok(None));
    let pods = client
        .pods(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    assert!(pods[0].ready && status::trouble(&pods[0]).is_none());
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

    let pod = Name::parse(&pods[0].name).unwrap();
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
        &client.delete_pod(&shop, &pod, &pods[0].uid).await
    ));
    let object = client
        .get(Kind::Deployment, &shop, &workload())
        .await
        .unwrap();
    assert!(is_forbidden(&client.dry_run(&object, false).await));
    assert!(is_forbidden(&client.secrets(&shop).await));
    assert!(is_forbidden(&client.releases(&Scope::All).await));
}

fn edited(object: &Object, change: impl Fn(&mut Value)) -> Object {
    let mut value = object.value().clone();
    change(&mut value);
    Object::new(value).unwrap()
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
    let grown = edited(&object, |value| value["spec"]["replicas"] = json!(2));
    match client.dry_run(&grown, false).await {
        Err(Error::Conflict { managers, .. }) => {
            assert!(managers.iter().any(|owner| owner.manager == FLUX));
        }
        other => panic!("the owner of the field was not named: {other:?}"),
    }
    let checked = client.dry_run(&grown, true).await.unwrap();
    assert_eq!(checked.value()["spec"]["replicas"], 2);
    let unknown = edited(&object, |value| value["spec"]["replicaz"] = json!(2));
    assert!(matches!(
        client.dry_run(&unknown, true).await,
        Err(Error::Invalid { .. })
    ));
    let before = client.workload(kind, &shop, &workload()).await.unwrap();
    assert_eq!(before.wanted, 1);

    client.apply(&grown, true).await.unwrap();
    match client.apply(&grown, true).await {
        Err(Error::Conflict { managers, .. }) => assert!(managers.is_empty()),
        other => panic!("an edit of an old version was accepted: {other:?}"),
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
