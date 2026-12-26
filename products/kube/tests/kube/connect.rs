use std::net::TcpListener;
use std::sync::OnceLock;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::AuditEvent;
use keel::types::Scope as Reach;
use keel_kube_clusters::api::{Clusters, Scope};
use keel_testkit::{ErrorCode, Harness, Who, tokio};

use crate::fake::{Answer, Authority, Fake, Seen, TOKEN, packed, well};
use crate::objects::{row, table};
use crate::reads::{except, only};
use crate::support::{
    PRODUCTION, STAGING, boot, data, execute, journal, kinds, sealed_token, seeded,
};

pub(crate) const CREATE: &str = "kube.cluster.create";
pub(crate) const CHECK: &str = "kube.cluster.check";
pub(crate) const GET: &str = "kube.cluster.get";
pub(crate) const ACCESS: &str = "kube.cluster.access";
const DELETE: &str = "kube.cluster.delete";
const EXPORT: &str = "/api/v1/x/keel/export";
pub(crate) const PAUSE: Duration = Duration::from_millis(100);
pub(crate) const CLEANUP: &str = "kubectl delete clusterrolebindings.rbac.authorization.k8s.io";
pub(crate) const CLEANUP_ACCOUNT: &str = "kubectl delete namespace keel-access";

static SHELL_URL: OnceLock<String> = OnceLock::new();

static HOUSE: ModuleDef = ModuleDef {
    id: "house",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn SettingsSource>(Arc::new(House));
        Ok(())
    },
};

struct House;

#[async_trait]
impl SettingsSource for House {
    async fn resolve(&self, key: &str, _: Id, _: &Db) -> Result<Option<Value>> {
        let known = SHELL_URL.get().filter(|_| key == "auth.shell_url");
        Ok(known.map(|url| json!(url)))
    }
}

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

fn filed(name: &str, file: &str) -> Value {
    json!({
        "name": name,
        "way": "kubeconfig",
        "kubeconfig": file,
        "access": "work",
        "namespaces": ["shop", "blog"],
        "secrets": true,
    })
}

pub(crate) fn with(mut params: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().expect("an object") {
        params[name] = value.clone();
    }
    params
}

pub(crate) fn without(mut params: Value, name: &str) -> Value {
    params.as_object_mut().expect("an object").remove(name);
    params
}

pub(crate) async fn refused(harness: &Harness, function: &str, params: Value) -> (String, String) {
    let reply = harness.call(Who::Admin, function, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{function} answered {:?}", reply.data()));
    let said = format!("{error:?}");
    for key in [TOKEN.to_owned(), packed(TOKEN)] {
        assert!(!said.contains(&key), "{said}");
    }
    match error.fields.as_slice() {
        [field] => (field.path.clone(), field.key.clone().unwrap_or_default()),
        fields => panic!("{function} refused {fields:?} with {}", error.key),
    }
}

pub(crate) fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), format!("kube.cluster.error.{key}"))
}

pub(crate) fn rows_of(checked: &Value) -> Vec<Value> {
    checked["checks"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| json!([row["check"], row["namespace"], row["result"], row["reason"]]))
        .collect()
}

pub(crate) fn told(answer: &Value) -> Option<(&str, &str)> {
    let lines = |name: &str| answer[name].as_array().expect("the lines");
    match (
        lines("notices").as_slice(),
        lines("cleanupCommand").as_slice(),
    ) {
        ([], []) => None,
        ([notice], [command]) => Some((
            notice.as_str().expect("a notice"),
            command.as_str().expect("a command"),
        )),
        other => panic!("{other:?}"),
    }
}

pub(crate) async fn stored(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows(
            "SELECT concat_ws('|', name, server, access, namespaces::text, secrets, state, version,
                              seen_at IS NOT NULL) FROM kube_cluster ORDER BY name",
        )
        .await
}

pub(crate) async fn sealed(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT credential_sealed FROM kube_cluster ORDER BY name")
        .await
}

async fn journaled(function: &str, name: &str) -> AuditEvent {
    for _ in 0..100 {
        let found = journal().into_iter().find(|event| {
            event.function == function
                && event.params["name"] == name
                && event.params["server"].is_string()
        });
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
async fn a_kubeconfig_connects_by_the_chosen_context_to_the_address_of_the_file() {
    let fake = Fake::start(well);
    let harness = boot().await;
    let pair = fake.authority.issue(&["admin"]);
    let certificate = json!({
        "client-certificate-data": packed(&pair.cert),
        "client-key-data": packed(&pair.key),
    });
    let file = fake.kubeconfig(&[
        ("laptop", json!({ "exec": { "command": "sh" } })),
        ("office", certificate),
    ]);
    let params = filed("filed", &file);

    let checked = harness
        .call(Who::Admin, CHECK, without(params.clone(), "name"))
        .await;
    assert_eq!(
        data(&checked),
        &json!({
            "server": null,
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
    let checked = harness
        .call(Who::Admin, CHECK, without(params.clone(), "name"))
        .await;
    assert_eq!(data(&checked)["server"], json!(fake.address));
    let created = harness.call(Who::Admin, CREATE, params).await;
    assert_eq!(data(&created)["server"], json!(fake.address));
    let event = journaled(CREATE, "filed").await;
    assert_eq!(event.params["server"], json!(fake.address));
    assert!(
        fake.seen()
            .iter()
            .all(|seen| seen.certified && !seen.bearer)
    );
    for text in [
        format!("{:?} {:?}", checked.data(), created.data()),
        sealed(&harness).await.remove(0),
        format!("{:?}", journal()),
    ] {
        assert!(!text.contains("PRIVATE KEY"), "{text}");
        assert!(!text.contains(&packed(&pair.key)), "{text}");
    }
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
        (&silent, silent.authority.pasted(), at("server", "slow")),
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
        (json!({ "anwser": answer }), at("anwser", "field")),
    ] {
        let params = with(office.clone(), changes);
        assert_eq!(refused(&harness, CREATE, params).await, expected);
    }
    let events = journal();
    assert!(events.iter().any(|event| event.function == CREATE));
    assert!(!format!("{events:?}").contains(&packed(TOKEN)));
    harness.finish().await;
}

#[tokio::test]
async fn the_address_of_the_panel_is_read_from_its_setting_and_refused() {
    let fake = Fake::start(well);
    SHELL_URL
        .set(format!("{}/keel/", fake.address))
        .expect("one address");
    let harness = Harness::new()
        .product(&keel_kube::MANIFEST)
        .module(&keel_system::cron::MODULE)
        .module(&HOUSE)
        .boot()
        .await;
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_cluster (id, name, server, authority, credential_sealed, access, state,
                                       created_at, updated_at)
             VALUES ('{PRODUCTION}', 'production', 'https://198.51.100.50:6443', '{}', '{}', 'view',
                     'connected', now(), now())",
            fake.authority.pem().trim(),
            sealed_token(&harness, TOKEN)
        ),
    )
    .await;
    let edited = json!({
        "id": PRODUCTION,
        "name": "production",
        "server": fake.address,
        "access": "view",
        "scope": "all",
        "secrets": false,
    });
    let params = pasted("office", &fake.address, &fake.authority.pasted());
    let checked = without(params.clone(), "name");
    for (function, params) in [
        (CREATE, params),
        (CHECK, checked),
        ("kube.cluster.edit", edited),
    ] {
        assert_eq!(
            refused(&harness, function, params).await,
            at("server", "server_panel")
        );
    }
    assert!(fake.seen().is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_check_says_row_by_row_what_stands_in_the_way() {
    let harness = boot().await;
    let strict = Fake::start(|_| Answer::Json(401, json!({ "message": "no" })));
    let good = Fake::start(well);
    let silent = TcpListener::bind("127.0.0.1:0").expect("a port");
    let silent = format!("https://{}", silent.local_addr().expect("an address"));
    let foreign = Authority::new().pasted();
    for (server, answer, certificate, reason) in [
        (
            &strict.address,
            strict.authority.pasted(),
            json!(["certificate", null, "yes", null]),
            "kube.cluster.error.unauthorized",
        ),
        (
            &silent,
            foreign.clone(),
            json!(["certificate", null, "unknown", "kube.cluster.error.timeout"]),
            "kube.cluster.error.timeout",
        ),
        (
            &good.address,
            foreign,
            json!([
                "certificate",
                null,
                "no",
                "kube.cluster.error.certificate.unknown_issuer"
            ]),
            "kube.cluster.error.certificate.unknown_issuer",
        ),
    ] {
        let params = without(pasted("office", server, &answer), "name");
        let checked = harness.call(Who::Admin, CHECK, params).await;
        let checked = data(&checked);
        assert_eq!(
            rows_of(checked),
            [
                json!(["answers", null, "no", reason]),
                certificate,
                json!(["change", "blog", "unknown", reason]),
                json!(["change", "shop", "unknown", reason]),
                json!(["secrets", null, "unknown", reason]),
                json!(["metrics", null, "unknown", reason]),
            ]
        );
        assert_eq!(checked["server"], json!(server));
        assert_eq!(checked["found"], Value::Null);
    }
    assert!(good.seen().is_empty());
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
    assert_eq!(
        rows_of(checked),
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
        json!({
            "nodes": 1,
            "workloads": 2,
            "managers": [{ "manager": "flux", "workloads": 1 }],
            "namespaces": null,
        })
    );
    let asked = fake.seen();
    assert!(!asked.iter().any(|seen| seen.path == "/api/v1/secrets"));
    assert!(
        !asked
            .iter()
            .any(|seen| seen.body["spec"]["resourceAttributes"]["resource"] == "secrets")
    );
    assert!(stored(&harness).await.is_empty());

    let asked = asked.len();
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Reach::ReadOnly;
    let reply = harness
        .call_as_principal(&reader, CHECK, without(params.clone(), "name"))
        .await;
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.key, "keel.error.token_read_only");
    assert_eq!(fake.seen().len(), asked);

    data(&harness.call(Who::Admin, CREATE, params.clone()).await);
    let asked = fake.seen().len();
    assert_eq!(
        refused(&harness, CREATE, params).await,
        at("name", "exists")
    );
    assert_eq!(fake.seen().len(), asked);
    assert_eq!(stored(&harness).await.len(), 1);
    harness.finish().await;
}

pub(crate) async fn connected(fake: &Fake) -> Harness {
    let harness = seeded().await;
    execute(
        &harness,
        &format!(
            "DELETE FROM kube_cluster WHERE id <> '{PRODUCTION}';
             UPDATE kube_cluster SET server = '{}', credential_sealed = '{}', own_account = true",
            fake.address,
            sealed_token(&harness, TOKEN)
        ),
    )
    .await;
    harness
}

fn work_in_shop() -> Value {
    json!({
        "id": PRODUCTION,
        "access": "work",
        "scope": "named",
        "namespaces": ["shop"],
        "secrets": false,
    })
}

#[tokio::test]
async fn a_changed_access_names_its_scope_and_the_address_moves_only_with_a_key() {
    let (first, second) = (Fake::start(well), Fake::start(well));
    let harness = connected(&first).await;
    let kept = sealed(&harness).await;
    execute(&harness, "UPDATE kube_cluster SET kinds = '[\"pod\"]'").await;
    let params = work_in_shop();
    for name in ["access", "scope", "secrets"] {
        let (path, _) = refused(&harness, ACCESS, without(params.clone(), name)).await;
        assert_eq!(path, name);
    }
    for (changes, expected) in [
        (json!({ "scope": "all" }), "whole"),
        (json!({ "namespaces": [] }), "missing"),
    ] {
        let params = with(params.clone(), changes);
        assert_eq!(
            refused(&harness, ACCESS, params).await,
            at("namespaces", expected)
        );
    }

    let changed = harness.call(Who::Admin, ACCESS, params.clone()).await;
    let (notice, command) = told(data(&changed)).expect("a command");
    assert!(notice.contains(&first.address), "{notice}");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert!(!command.contains(CLEANUP_ACCOUNT), "{command}");
    let repeated = harness.call(Who::Admin, ACCESS, params.clone()).await;
    assert_eq!(told(data(&repeated)), None);
    assert_eq!(sealed(&harness).await, kept);
    assert_eq!(kinds(&harness).await, [r#"["pod"]"#]);
    assert!(first.seen().is_empty());
    let read = harness
        .call(Who::Admin, GET, json!({ "id": PRODUCTION }))
        .await;
    assert_eq!(
        data(&read),
        &json!({
            "id": PRODUCTION,
            "name": "production",
            "server": first.address,
            "authorityUntil": null,
            "ownAccount": true,
            "access": "work",
            "scope": "named",
            "namespaces": ["shop"],
            "secrets": false,
            "reads": { "mode": "all", "namespaces": [] },
            "namespacesRead": null,
            "namespacesTotal": null,
            "state": "connected",
            "version": "1.34.2",
        })
    );
    let guarded = |name: &str| {
        let function = harness.registry().function(name).expect("the function");
        function.def().access().clone()
    };
    assert_eq!(guarded(GET), guarded("kube.cluster.list"));

    let moved = with(params, json!({ "server": second.address }));
    assert_eq!(
        refused(&harness, ACCESS, moved.clone()).await,
        at("server", "key")
    );
    let moved = with(moved, json!({ "answer": second.authority.pasted() }));
    assert_eq!(
        refused(&harness, ACCESS, without(moved.clone(), "server")).await,
        at("server", "missing")
    );
    data(&harness.call(Who::Admin, ACCESS, moved).await);
    assert_eq!(
        stored(&harness).await,
        [format!(
            "production|{}|work|[\"shop\"]|f|connected|1.33.6|t",
            second.address
        )]
    );
    assert_ne!(sealed(&harness).await, kept);
    assert_eq!(kinds(&harness).await, ["-"]);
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
async fn a_new_file_moves_the_cluster_to_its_address_and_another_typed_one_is_refused() {
    let (first, second) = (Fake::start(well), Fake::start(well));
    let harness = connected(&first).await;
    let file = second.kubeconfig(&[("office", json!({ "token": TOKEN }))]);
    let created = filed("moved", &file);
    let accessed = with(
        work_in_shop(),
        json!({ "way": "kubeconfig", "kubeconfig": file }),
    );
    for (function, params) in [
        (CHECK, without(created.clone(), "name")),
        (CREATE, created),
        (ACCESS, accessed.clone()),
    ] {
        let params = with(params, json!({ "server": first.address }));
        assert_eq!(
            refused(&harness, function, params).await,
            at("server", "server_differs"),
            "{function}"
        );
    }
    assert!(second.seen().is_empty());

    let moved = harness.call(Who::Admin, ACCESS, accessed).await;
    let moved = data(&moved);
    assert_eq!(moved["server"], json!(second.address));
    let (notice, command) = told(moved).expect("a command");
    assert!(notice.contains(&first.address), "{notice}");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert!(command.ends_with(CLEANUP_ACCOUNT), "{command}");
    assert!(first.seen().is_empty());

    let deleted = harness
        .call(Who::Admin, DELETE, json!({ "id": PRODUCTION }))
        .await;
    assert_eq!(told(data(&deleted)), None);
    harness.finish().await;
}

#[tokio::test]
async fn a_disconnected_cluster_takes_its_rows_along_and_the_audit_names_it() {
    let harness = seeded().await;
    execute(
        &harness,
        &format!("UPDATE kube_cluster SET own_account = (id = '{PRODUCTION}')"),
    )
    .await;

    let deleted = harness
        .call(Who::Admin, DELETE, json!({ "id": PRODUCTION }))
        .await;
    let deleted = data(&deleted);
    assert_eq!(deleted["name"], json!("production"));
    let (_, command) = told(deleted).expect("a command");
    assert!(command.starts_with(CLEANUP), "{command}");
    assert!(command.ends_with(CLEANUP_ACCOUNT), "{command}");
    let left = "SELECT (SELECT count(*) FROM kube_workload WHERE cluster_id = c.id)::text || '|' ||
                       (SELECT count(*) FROM kube_release)::text || '|' || c.name FROM kube_cluster c";
    assert_eq!(harness.database().rows(left).await, ["1|0|staging"]);
    let event = journaled(DELETE, "production").await;
    assert_eq!(event.params["server"], json!("https://198.51.100.50:6443"));

    let foreign = harness
        .call(Who::Admin, DELETE, json!({ "id": STAGING }))
        .await;
    assert_eq!(told(data(&foreign)), None);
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

#[tokio::test]
async fn a_check_names_the_namespaces_and_counts_pods_where_the_account_may_look() {
    let fake = Fake::start(|seen| match seen.path.as_str() {
        "/api/v1/namespaces" => {
            let found =
                ["shop", "kube-system", "bank"].map(|name| json!({ "metadata": { "name": name } }));
            Answer::Json(200, json!({ "items": found }))
        }
        "/api/v1/pods" => {
            let pods = [("shop", "a"), ("shop", "b"), ("bank", "c")];
            table(
                &["Name"],
                &pods.map(|(home, name)| row(home, name, json!([name]))),
                "",
            )
        }
        "/api/v1/namespaces/shop/pods" => table(
            &["Name"],
            &["a", "b"].map(|name| row("shop", name, json!([name]))),
            "",
        ),
        _ => well(seen),
    });
    let harness = boot().await;
    let params = without(
        pasted("office", &fake.address, &fake.authority.pasted()),
        "name",
    );
    let narrow = json!({ "access": "view", "namespaces": ["shop"] });
    for (params, bank, system) in [
        (params.clone(), json!(1), json!(0)),
        (with(params, narrow), Value::Null, Value::Null),
    ] {
        let checked = harness.call(Who::Admin, CHECK, params).await;
        assert_eq!(
            data(&checked)["found"]["namespaces"],
            json!([
                { "name": "bank", "system": false, "pods": bank },
                { "name": "kube-system", "system": true, "pods": system },
                { "name": "shop", "system": false, "pods": 2 },
            ])
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_new_cluster_is_read_from_the_start_only_where_it_was_chosen() {
    let fake = Fake::start(well);
    let harness = boot().await;
    let params = with(
        pasted("office", &fake.address, &fake.authority.pasted()),
        json!({ "access": "view" }),
    );
    let outside = with(params.clone(), json!({ "reads": only(&["bank"]) }));
    assert_eq!(
        refused(&harness, CREATE, outside).await,
        at("reads", "not_given")
    );
    assert!(fake.seen().is_empty());

    let chosen = with(params, json!({ "reads": except(&["blog"]) }));
    let created = harness.call(Who::Admin, CREATE, chosen).await;
    data(&created);
    let kept = harness
        .database()
        .rows("SELECT concat_ws(' ', reads->>'mode', reads->'namespaces') FROM kube_cluster")
        .await;
    assert_eq!(kept, [r#"except ["blog"]"#]);
    harness.finish().await;
}

#[tokio::test]
async fn a_check_counts_workloads_as_a_poll_does_and_one_closed_namespace_spoils_no_count() {
    let fake = Fake::start(|seen| {
        if seen.path.ends_with("/namespaces/blog/deployments") {
            return Answer::Json(403, json!({ "message": "not for you" }));
        }
        if seen.path.contains("/namespaces/blog/") {
            return Answer::Torn;
        }
        let path = seen.path.replace("/namespaces/shop/", "/");
        well(&Seen {
            path,
            ..seen.clone()
        })
    });
    let harness = boot().await;
    let mut params = pasted("office", &fake.address, &fake.authority.pasted());
    params = with(without(params, "name"), json!({ "access": "view" }));
    let mut many: Vec<String> = (0..59).map(|place| format!("n{place}")).collect();
    many.push("shop".to_owned());
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let wide = with(
        without(params.clone(), "namespaces"),
        json!({ "reads": only(&many) }),
    );

    for (params, requests) in [(wide, 1), (params, 2)] {
        let asked = fake.seen().len();
        let checked = harness.call(Who::Admin, CHECK, params).await;
        let found = &data(&checked)["found"];
        assert_eq!(found["workloads"], json!(2), "{found}");
        assert_eq!(
            found["managers"],
            json!([{ "manager": "flux", "workloads": 1 }])
        );
        let asked = fake.seen().split_off(asked);
        let lists = asked
            .iter()
            .filter(|seen| seen.path.ends_with("/deployments"));
        assert_eq!(lists.count(), requests);
    }
    harness.finish().await;
}
