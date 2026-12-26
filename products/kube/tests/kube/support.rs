use std::sync::{LazyLock, Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::sdk::system::{AuditEvent, AuditSink, SecretCipher};
use keel_testkit::{Harness, Reply, Who};

use crate::fake::{Fake, TOKEN};

pub(crate) const PRODUCTION: &str = "00000000000000000000000001";
pub(crate) const STAGING: &str = "00000000000000000000000002";
pub(crate) const CREDENTIAL: &str = "sealed-credential-of-production";

static JOURNAL: LazyLock<Arc<Journal>> = LazyLock::new(Arc::default);

pub(crate) static JOURNALIST: ModuleDef = ModuleDef {
    id: "journalist",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn AuditSink>(JOURNAL.clone());
        Ok(())
    },
};

#[derive(Default)]
struct Journal(Mutex<Vec<AuditEvent>>);

impl AuditSink for Journal {
    fn record(&self, event: AuditEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub(crate) fn journal() -> Vec<AuditEvent> {
    JOURNAL
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) async fn boot() -> Harness {
    booted(Some(&JOURNALIST)).await
}

pub(crate) async fn booted(audit: Option<&'static ModuleDef>) -> Harness {
    booted_with(audit).await
}

pub(crate) async fn booted_with(modules: impl IntoIterator<Item = &'static ModuleDef>) -> Harness {
    modules
        .into_iter()
        .fold(
            Harness::new()
                .product(&keel_kube::MANIFEST)
                .module(&keel_system::cron::MODULE),
            |harness, module| harness.module(module),
        )
        .boot()
        .await
}

pub(crate) fn sealed_token(harness: &Harness, token: &str) -> String {
    harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel provides the cipher")
        .seal(
            json!({ "kind": "token", "token": token })
                .to_string()
                .as_bytes(),
        )
        .expect("a seal")
}

pub(crate) async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

pub(crate) async fn kinds(harness: &Harness) -> Vec<String> {
    let kinds = "SELECT coalesce(kinds::text, '-') FROM kube_cluster ORDER BY id";
    harness.database().rows(kinds).await
}

pub(crate) async fn seeded() -> Harness {
    planted(boot().await).await
}

pub(crate) async fn planted(harness: Harness) -> Harness {
    execute(
        &harness,
        &format!(
            "INSERT INTO kube_cluster (id, name, server, authority, credential_sealed, access, state, version,
                                       nodes, nodes_ready, cpu_total, cpu_used, memory_total, memory_used,
                                       created_at, updated_at)
             VALUES
               ('{PRODUCTION}', 'production', 'https://198.51.100.50:6443', 'PEM', '{CREDENTIAL}', 'view',
                'connected', '1.34.2', 4, 3, 16, 4, 1000, 570, now(), now()),
               ('{STAGING}', 'staging', 'https://198.51.100.51:6443', 'PEM', NULL, 'view',
                'new', NULL, NULL, NULL, NULL, NULL, NULL, NULL, now(), now());
             INSERT INTO kube_workload (id, cluster_id, namespace, kind, name, uid, ready, wanted, status,
                                        image, manager, system, seen_at)
             VALUES
               ('00000000000000000000000011', '{PRODUCTION}', 'shop', 'Deployment', 'checkout', 'u1', 2, 3,
                'progress', 'registry.example.com/shop/checkout:3.8.1', 'flux', false, now()),
               ('00000000000000000000000012', '{STAGING}', 'default', 'Deployment', 'collector', 'u2', 0, 0,
                'stopped', 'otel/collector:1', NULL, false, now()),
               ('00000000000000000000000013', '{PRODUCTION}', 'kube-system', 'DaemonSet', 'kube-proxy', 'u3', 4, 4,
                'ready', 'kube-proxy:1', NULL, true, now());
             INSERT INTO kube_release (id, cluster_id, namespace, name, chart, chart_version, revision, status,
                                       seen_at)
             VALUES ('00000000000000000000000021', '{PRODUCTION}', 'ingress', 'traefik', 'traefik', '37.1.0', 4,
                     'deployed', now());"
        ),
    )
    .await;
    harness
}

pub(crate) async fn attach(harness: &Harness, fake: &Fake, access: &str, namespaces: &str) {
    execute(
        harness,
        &format!(
            "UPDATE kube_cluster SET server = '{}', authority = '{}', credential_sealed = '{}',
                                     access = '{access}', namespaces = '{namespaces}'
             WHERE id = '{PRODUCTION}'",
            fake.address,
            fake.authority.pem(),
            sealed_token(harness, TOKEN)
        ),
    )
    .await;
}

pub(crate) fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("a result was expected, got {:?}", reply.error()))
}

pub(crate) async fn rows(harness: &Harness, function: &str, params: Value) -> Vec<Value> {
    let reply = harness.call(Who::Admin, function, params).await;
    data(&reply)["data"].as_array().expect("the rows").clone()
}

pub(crate) fn names(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["name"].as_str().expect("a name"))
        .collect()
}
