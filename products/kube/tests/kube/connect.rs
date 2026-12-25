use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::AuditEvent;
use keel_kube_clusters::api::{Clusters, Scope};
use keel_testkit::{Harness, Who, tokio};

use crate::fake::{Answer, Authority, Fake, TOKEN, packed, well};
use crate::support::{PRODUCTION, boot, data, execute, journal, sealed_token, seeded};

const CREATE: &str = "kube.cluster.create";
const CHECK: &str = "kube.cluster.check";
const ACCESS: &str = "kube.cluster.access";
const DELETE: &str = "kube.cluster.delete";
const EXPORT: &str = "/api/v1/x/keel/export";
const PAUSE: Duration = Duration::from_millis(100);
const CLEANUP: &str = "kubectl delete clusterrolebindings.rbac.authorization.k8s.io";

fn pasted(name: &str, server: &str, answer: &str) -> Value {
    json!({
        "name": name,
        "server": server,
        "way": "account",
        "answer": answer,
        "access": "work",
        "namespaces": ["shop", "blog"],
        "secrets": true,
    })
}

fn with(mut params: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().expect("an object") {
        params[name] = value.clone();
    }
    params
}

fn without(mut params: Value, name: &str) -> Value {
    params.as_object_mut().expect("an object").remove(name);
    params
}

async fn refused(harness: &Harness, function: &str, params: Value) -> (String, String) {
    let reply = harness.call(Who::Admin, function, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{function} answered {:?}", reply.data()));
    let said = format!("{error:?}");
    assert!(!said.contains(TOKEN), "{said}");
    match error.fields.as_slice() {
        [field] => (field.path.clone(), field.key.clone().unwrap_or_default()),
        fields => panic!("{function} refused {fields:?} with {}", error.key),
    }
}

fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), format!("kube.cluster.error.{key}"))
}

async fn stored(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows(
            "SELECT concat_ws('|', name, server, access, namespaces::text, secrets, state, version,
                              seen_at IS NOT NULL) FROM kube_cluster ORDER BY name",
        )
        .await
}

async fn sealed(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT credential_sealed FROM kube_cluster ORDER BY name")
        .await
}

async fn journaled(function: &str, name: &str) -> AuditEvent {
    for _ in 0..100 {
        let found = journal()
            .into_iter()
            .find(|event| event.function == function && event.params["name"] == name);
        match found {
            Some(event) => return event,
            None => tokio::time::sleep(PAUSE).await,
        }
    }
    panic!("the audit of {function} does not name {name}");
}

#[tokio::test]
async fn a_cluster_is_connected_by_a_pasted_answer_and_its_key_leaves_nowhere() {
    let fake = Fake::start(well);
    let harness = boot().await;
    let answer = fake.authority.pasted();
    let params = pasted("journaled", &fake.address, &answer);

    let created = harness.call(Who::Admin, CREATE, params).await;
    let created = data(&created);
    assert_eq!(created["state"], json!("connected"));
    assert_eq!(created["version"], json!("1.33.6"));
    assert_eq!(
        stored(&harness).await,
        [format!(
            "journaled|{}|work|[\"blog\", \"shop\"]|t|connected|1.33.6|t",
            fake.address
        )]
    );
    assert!(fake.seen().iter().all(|seen| seen.bearer));

    let sealed = sealed(&harness).await.remove(0);
    let http = harness.http().await;
    let mut told = vec![created.to_string(), sealed.clone()];
    for format in ["csv", "json"] {
        let func = "kube.cluster.list";
        let body = json!({ "func": func, "format": format });
        let exported = http.post(Who::Admin, EXPORT, &body).await;
        assert!(exported.body.contains("journaled"), "{exported:?}");
        told.push(exported.body);
    }
    http.stop().await.expect("the server stops");
    let event = journaled(CREATE, "journaled").await;
    assert_eq!(event.params["server"], json!(fake.address));
    assert_eq!(event.params["access"], json!("work"));
    assert_eq!(event.params["namespaces"], json!(["shop", "blog"]));
    let audited = format!("{:?}", journal());
    assert!(!audited.contains(&sealed));
    told.push(audited);
    for text in told {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(!text.contains(&packed(TOKEN)), "{text}");
    }

    let clusters = harness
        .registry()
        .services()
        .get::<dyn Clusters>()
        .expect("the module provides the clusters");
    let db = Db::from_connection(harness.db().clone());
    let connected = clusters.connected(&db).await.expect("the clusters");
    assert_eq!(connected.len(), 1);
    assert!(connected[0].reachable);
    assert!(matches!(&connected[0].secrets, Some(Scope::Named(names)) if names.len() == 2));
    let client = clusters
        .open(&db, &connected[0].id)
        .await
        .expect("a client");
    assert_eq!(client.version().await.expect("a version").text, "1.33.6");
    execute(
        &harness,
        "UPDATE kube_cluster SET server = 'https://169.254.169.254:6443'",
    )
    .await;
    let refused = clusters
        .open(&db, &connected[0].id)
        .await
        .expect_err("a refusal");
    assert_eq!(refused.key(), "kube.cluster.error.server_forbidden");
    harness.finish().await;
}

#[tokio::test]
async fn a_kubeconfig_connects_by_the_chosen_context_and_exec_is_refused_by_name() {
    let fake = Fake::start(well);
    let harness = boot().await;
    let pair = fake.authority.issue("admin");
    let certificate = json!({
        "client-certificate-data": packed(&pair.cert),
        "client-key-data": packed(&pair.key),
    });
    let file = fake.kubeconfig(&[
        ("laptop", json!({ "exec": { "command": "sh" } })),
        ("office", certificate),
    ]);
    let params = without(
        with(
            pasted("office", &fake.address, ""),
            json!({ "way": "kubeconfig", "kubeconfig": file }),
        ),
        "answer",
    );

    let checked = harness
        .call(Who::Admin, CHECK, without(params.clone(), "name"))
        .await;
    assert_eq!(
        data(&checked),
        &json!({
            "contexts": [
                { "name": "laptop", "current": false, "server": null,
                  "reasons": ["kube.cluster.error.context.exec"] },
                { "name": "office", "current": false, "server": fake.address, "reasons": [] },
            ],
            "checks": [],
            "found": null,
        })
    );
    for (context, expected) in [
        (Value::Null, "choice"),
        (json!("laptop"), "context.exec"),
        (json!("absent"), "context"),
    ] {
        let params = with(params.clone(), json!({ "context": context }));
        assert_eq!(
            refused(&harness, CREATE, params).await,
            at("context", expected)
        );
    }
    assert!(fake.seen().is_empty());

    let params = with(params, json!({ "context": "office" }));
    data(&harness.call(Who::Admin, CREATE, params).await);
    assert!(
        fake.seen()
            .iter()
            .all(|seen| seen.certified && !seen.bearer)
    );
    assert!(!sealed(&harness).await[0].contains(&pair.key));
    assert!(!format!("{:?}", journal()).contains(&packed(&pair.key)));
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_that_does_not_prove_itself_is_not_saved() {
    let harness = boot().await;
    let good = Fake::start(well);
    let strict =
        Fake::start(|_| Answer::Json(401, json!({ "message": format!("{TOKEN} is not known") })));
    let silent = Fake::start(|_| Answer::Hold);
    let odd = Fake::start(|_| Answer::Json(200, json!({ "gitVersion": TOKEN })));
    let foreign = Authority::new().pasted();
    for (fake, answer, expected) in [
        (&good, foreign, at("server", "certificate.unknown_issuer")),
        (
            &strict,
            strict.authority.pasted(),
            at("answer", "unauthorized"),
        ),
        (&silent, silent.authority.pasted(), at("server", "timeout")),
        (&odd, odd.authority.pasted(), at("server", "answer")),
    ] {
        let params = pasted("office", &fake.address, &answer);
        assert_eq!(refused(&harness, CREATE, params).await, expected);
    }
    assert!(good.seen().is_empty());
    assert!(stored(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn foreign_addresses_names_and_parameters_are_refused_before_the_network() {
    let harness = boot().await;
    let answer = Authority::new().pasted();
    let params = |server: &str| pasted("office", server, &answer);
    for (server, expected) in [
        ("https://169.254.169.254", "server_forbidden"),
        ("https://[::ffff:169.254.169.254]:6443", "server_forbidden"),
        ("http://10.0.0.7:6443", "server"),
        ("https://10.0.0.7:6443/k8s", "server"),
        ("", "missing"),
    ] {
        assert_eq!(
            refused(&harness, CREATE, params(server)).await,
            at("server", expected),
            "{server}"
        );
    }
    let office = params("https://10.0.0.7:6443");
    for (changes, expected) in [
        (
            json!({ "namespaces": ["shop", "Shop"] }),
            at("namespaces[1]", "namespace"),
        ),
        (json!({ "namespace": "shop" }), at("namespace", "field")),
        (json!({ "checked": {} }), at("checked", "field")),
        (
            json!({ "answer": "kind: Pod" }),
            at("answer", "pasted.kind"),
        ),
    ] {
        let params = with(office.clone(), changes);
        assert_eq!(refused(&harness, CREATE, params).await, expected);
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_check_answers_row_by_row_and_a_missing_right_does_not_hinder() {
    let fake = Fake::start(well);
    let harness = boot().await;
    let params = with(
        pasted("office", &fake.address, &fake.authority.pasted()),
        json!({ "secrets": false }),
    );

    let checked = harness
        .call(Who::Admin, CHECK, without(params.clone(), "name"))
        .await;
    let checked = data(&checked);
    let rows: Vec<Value> = checked["checks"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| json!([row["check"], row["namespace"], row["result"], row["reason"]]))
        .collect();
    assert_eq!(
        rows,
        [
            json!(["answers", null, "yes", null]),
            json!(["certificate", null, "yes", null]),
            json!(["change", "blog", "no", "kube.cluster.error.right"]),
            json!(["change", "shop", "yes", null]),
            json!(["secrets", null, "as_chosen", null]),
            json!(["metrics", null, "no", "kube.cluster.error.metrics"]),
        ]
    );
    assert_eq!(checked["checks"][0]["version"], json!("1.33.6"));
    assert_eq!(
        checked["found"],
        json!({ "nodes": 1, "workloads": 2, "managers": [{ "manager": "flux", "workloads": 1 }] })
    );
    let asked = fake.seen();
    assert!(!asked.iter().any(|seen| seen.path == "/api/v1/secrets"));
    assert!(
        !asked
            .iter()
            .any(|seen| seen.body["spec"]["resourceAttributes"]["resource"] == "secrets")
    );
    assert!(stored(&harness).await.is_empty());

    data(&harness.call(Who::Admin, CREATE, params).await);
    assert_eq!(stored(&harness).await.len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_changed_access_answers_the_cleanup_and_the_address_moves_only_with_a_key() {
    let (first, second) = (Fake::start(well), Fake::start(well));
    let harness = seeded().await;
    execute(
        &harness,
        &format!(
            "DELETE FROM kube_cluster WHERE id <> '{PRODUCTION}';
             UPDATE kube_cluster SET server = '{}', credential_sealed = '{}'",
            first.address,
            sealed_token(&harness, TOKEN)
        ),
    )
    .await;
    let kept = sealed(&harness).await;
    let params = json!({ "id": PRODUCTION, "access": "work", "namespaces": ["shop"] });

    let changed = harness.call(Who::Admin, ACCESS, params.clone()).await;
    let command = data(&changed)["cleanupCommand"]
        .as_str()
        .expect("a command");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert_eq!(sealed(&harness).await, kept);
    assert!(first.seen().is_empty());

    let moved = with(params, json!({ "server": second.address }));
    assert_eq!(
        refused(&harness, ACCESS, moved.clone()).await,
        at("server", "key")
    );
    let moved = with(moved, json!({ "answer": second.authority.pasted() }));
    data(&harness.call(Who::Admin, ACCESS, moved).await);
    assert_eq!(
        stored(&harness).await,
        [format!(
            "production|{}|work|[\"shop\"]|f|connected|1.33.6|t",
            second.address
        )]
    );
    assert_ne!(sealed(&harness).await, kept);
    let events = journal();
    let audited = events
        .iter()
        .filter(|event| event.function == ACCESS)
        .filter_map(|event| event.result.as_ref())
        .find(|result| result["server"] == json!(second.address))
        .expect("the audit names the new address");
    assert_eq!(audited["name"], json!("production"));
    assert_eq!(audited["access"], json!("work"));
    assert_eq!(audited["namespaces"], json!(["shop"]));
    assert!(!format!("{events:?}").contains(&packed(TOKEN)));
    harness.finish().await;
}

#[tokio::test]
async fn a_disconnected_cluster_takes_its_rows_along_and_the_audit_names_it() {
    let harness = seeded().await;

    let deleted = harness
        .call(Who::Admin, DELETE, json!({ "id": PRODUCTION }))
        .await;
    let deleted = data(&deleted);
    assert_eq!(deleted["name"], json!("production"));
    let command = deleted["cleanupCommand"].as_str().expect("a command");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert!(command.ends_with("kubectl delete namespace keel-access"));
    let left = "SELECT (SELECT count(*) FROM kube_workload WHERE cluster_id = c.id)::text || '|' ||
                       (SELECT count(*) FROM kube_release)::text || '|' || c.name FROM kube_cluster c";
    assert_eq!(harness.database().rows(left).await, ["1|0|staging"]);
    let event = journaled(DELETE, "production").await;
    assert_eq!(event.params["server"], json!("https://198.51.100.50:6443"));
    harness.finish().await;
}

#[tokio::test]
async fn the_manifest_carries_the_chosen_rights_and_the_two_commands() {
    let harness = boot().await;
    let asked = json!({ "access": "work", "namespaces": ["shop"], "secrets": true });
    let answer = harness
        .call(Who::Admin, "kube.cluster.manifest", asked)
        .await;
    let answer = data(&answer);
    let manifest = answer["manifest"].as_str().expect("the text");
    assert!(manifest.contains("namespace: shop"), "{manifest}");
    assert!(manifest.contains("- secrets"), "{manifest}");
    assert_eq!(
        answer["applyCommand"],
        json!("kubectl apply -f keel-access.yaml")
    );
    assert_eq!(
        answer["tokenCommand"],
        json!("kubectl -n keel-access get secret keel -o yaml")
    );
    harness.finish().await;
}
