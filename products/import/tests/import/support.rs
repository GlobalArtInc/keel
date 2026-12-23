use std::path::PathBuf;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::sdk::serde_json;
use keel::types::TaskState;
use keel_system::tasks::api::Drain;
use keel_testkit::{Builder, Harness, Reply, Who, tokio};
use sha2::{Digest as _, Sha256};
use tar::{EntryType, Header};

pub(crate) const SOURCE: &str = "0123456789abcdef";
pub(crate) const SECRET: &str = "SECRET-";
const WAIT: Duration = Duration::from_secs(30);

pub(crate) async fn boot() -> Harness {
    Harness::new()
        .module(&keel_import::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .boot()
        .await
}

pub(crate) const NAMESERVER: &str = "ns1.example.net";

static WITHOUT_SECONDARY: ProductManifest = ProductManifest {
    id: "dns",
    name: "product.dns.brand",
    version: env!("CARGO_PKG_VERSION"),
    api: keel::types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "product.dns.logo",
        hue: 264,
        chroma: 0.18,
    },
    modules: keel_dns::MANIFEST.modules,
    bridges: &[],
    menu: keel_dns::MANIFEST.menu,
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    editions: &[Edition {
        id: "lite",
        features: &["dns.zones"],
    }],
    i18n: keel_dns::MANIFEST.i18n,
    assets: keel_dns::MANIFEST.assets,
};

fn dns_builder(manifest: &'static ProductManifest, nameserver: &str) -> Builder {
    Harness::new()
        .product(manifest)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::stats::MODULE)
        .section(
            "dns",
            json!({ "nameserver": nameserver, "hostmaster": "hostmaster.example.net" }),
        )
}

pub(crate) async fn boot_dns(nameserver: &str) -> Harness {
    dns_builder(&keel_dns::MANIFEST, nameserver).boot().await
}

pub(crate) fn run_builder() -> Builder {
    dns_builder(&keel_dns::MANIFEST, NAMESERVER)
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_system::audit::MODULE)
}

pub(crate) async fn boot_run() -> Harness {
    run_builder().boot().await
}

pub(crate) async fn boot_without_secondary() -> Harness {
    dns_builder(&WITHOUT_SECONDARY, NAMESERVER).boot().await
}

pub(crate) async fn boot_audited() -> Harness {
    Harness::new()
        .module(&keel_import::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await
}

const WAITING: &str = "SELECT count(*) FROM pg_locks WHERE relation = 'import_object'::regclass \
    AND mode = 'RowExclusiveLock' AND NOT granted";

pub(crate) async fn add_cancelled(harness: &Harness, params: Value) -> TaskState {
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared("LOCK TABLE import_object IN SHARE MODE")
        .await
        .expect("the objects are held");
    let reply = harness.call(Who::Admin, "import.source.add", params).await;
    let task: Id = data(&reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid");
    tokio::time::timeout(WAIT, async {
        while rows(harness, WAITING).await[0]["count"] == json!(0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job waits for the objects");
    data(
        &harness
            .call(Who::Admin, "task.cancel", json!({ "id": task }))
            .await,
    );
    gate.commit().await.expect("the objects are released");
    wait(harness, task).await
}

pub(crate) fn drop_dir(harness: &Harness) -> PathBuf {
    harness.data_dir().join(keel_import::DIRECTORY)
}

pub(crate) async fn files(harness: &Harness) -> Vec<String> {
    let reply = harness
        .call(Who::Admin, "import.file.options", json!({ "limit": 100 }))
        .await;
    data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| choice["value"].as_str().expect("a value").to_owned())
        .collect()
}

pub(crate) fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("the call failed: {:?}", reply.error()))
}

pub(crate) fn refusal(reply: &Reply) -> (String, Value, String) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("the call succeeded: {:?}", reply.data()));
    let whole = serde_json::to_string(error).expect("an error serialises");
    if let Some(field) = error.fields.first()
        && let Some(key) = &field.key
    {
        return (key.clone(), Value::Object(field.params.clone()), whole);
    }
    (
        error.key.clone(),
        Value::Object(error.params.clone()),
        whole,
    )
}

pub(crate) async fn put(harness: &Harness, name: &str, bytes: &[u8]) {
    let dir = drop_dir(harness);
    harness
        .call(Who::Admin, "import.file.options", json!({ "limit": 1 }))
        .await;
    std::fs::write(dir.join(name), bytes).expect("the archive is placed");
}

pub(crate) async fn add(harness: &Harness, params: Value) -> (TaskState, Value) {
    let reply = harness.call(Who::Admin, "import.source.add", params).await;
    let id: Id = data(&reply)["task"]["id"]
        .as_str()
        .expect("a task id")
        .parse()
        .expect("a ulid");
    let state = wait(harness, id).await;
    let detail = harness
        .call(Who::Admin, "task.get", json!({ "id": id }))
        .await;
    (state, data(&detail).clone())
}

pub(crate) async fn wait(harness: &Harness, id: Id) -> TaskState {
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    tokio::time::timeout(WAIT, drain.wait(id))
        .await
        .expect("the job ends in time")
        .expect("the state is read")
}

pub(crate) async fn rows(harness: &Harness, sql: &str) -> Vec<Value> {
    let wrapped = format!("SELECT to_jsonb(t) AS row FROM ({sql}) t");
    harness
        .db()
        .query_all(Statement::from_string(DbBackend::Postgres, wrapped))
        .await
        .expect("the rows are read")
        .into_iter()
        .map(|row| row.try_get::<Value>("", "row").expect("a json row"))
        .collect()
}

pub(crate) async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .expect("the statement runs");
}

pub(crate) fn table(columns: &[&str], rows: Value) -> Vec<u8> {
    json!({ "columns": columns, "rows": rows })
        .to_string()
        .into_bytes()
}

pub(crate) struct Source {
    pub(crate) flavour: &'static str,
    pub(crate) users: Vec<Value>,
    pub(crate) domains: Vec<Value>,
    pub(crate) pdns_domains: Vec<Value>,
    pub(crate) records: Vec<Value>,
    pub(crate) parts: Vec<&'static str>,
    pub(crate) extra: Vec<(String, Vec<u8>)>,
    pub(crate) without: Vec<&'static str>,
}

impl Source {
    pub(crate) fn hosting() -> Self {
        Self {
            flavour: "hosting",
            users: vec![
                json!([
                    1,
                    "admin",
                    "on",
                    30,
                    "Administrator Example",
                    "SECRET-passwd-admin"
                ]),
                json!([2, "alice", "on", 16, "Alice Example", "SECRET-passwd-alice"]),
                json!([3, "bob", "off", 16, "Bob Example", "SECRET-passwd-bob"]),
            ],
            domains: vec![
                json!([1, "example.org", "example.org", 2, "master"]),
                json!([2, "example.net", "example.net", 3, "master"]),
                json!([3, "replica.example", "replica.example", 2, "slave"]),
            ],
            pdns_domains: vec![
                json!([1, "example.org", "MASTER", null]),
                json!([2, "example.net", "NATIVE", null]),
                json!([3, "replica.example", "SLAVE", "198.51.100.7,198.51.100.17"]),
                json!([4, "unlisted.example.net", "MASTER", null]),
            ],
            records: vec![
                json!([
                    1,
                    "example.org",
                    "SOA",
                    "ns1.example.org hostmaster.example.org 2024010101 10800 3600 604800 3600",
                    3600,
                    null,
                    0
                ]),
                json!([1, "example.org", "NS", "ns1.example.org", 3600, null, 0]),
                json!([1, "www.example.org", "A", "192.0.2.10", 300, null, 0]),
                json!([1, "example.org", "MX", "mail.example.org", 3600, 10, 0]),
                json!([
                    1,
                    "ptr.example.org",
                    "PTR",
                    "www.example.org",
                    3600,
                    null,
                    0
                ]),
                json!([2, "example.net", "A", "198.51.100.10", 3600, null, 0]),
                json!([
                    4,
                    "unlisted.example.net",
                    "A",
                    "198.51.100.99",
                    3600,
                    null,
                    0
                ]),
            ],
            parts: vec!["dns"],
            without: Vec::new(),
            extra: vec![
                (
                    "mail/passwd.json".to_owned(),
                    json!([{ "address": "info@example.org", "hash": "SECRET-mail-hash" }])
                        .to_string()
                        .into_bytes(),
                ),
                (
                    "panel/ftp_users.json".to_owned(),
                    table(
                        &["id", "name", "home", "passwd", "hash"],
                        json!([[
                            1,
                            "alice_ftp",
                            "/home/alice",
                            "SECRET-ftp-passwd",
                            "SECRET-ftp-hash"
                        ]]),
                    ),
                ),
            ],
        }
    }

    pub(crate) fn archive(&self) -> Vec<u8> {
        let mut tar = Tar {
            flavour: self.flavour,
            without: self.without.clone(),
            ..Tar::default()
        };
        tar.file(
            "panel/users.json",
            &table(
                &["id", "name", "active", "level", "fullname", "passwd"],
                Value::Array(self.users.clone()),
            ),
        );
        tar.file(
            "panel/userprops.json",
            &table(
                &["users", "name", "value"],
                json!([[2, "email", "alice@example.org"]]),
            ),
        );
        tar.file(
            "panel/domain.json",
            &table(
                &["id", "name", "name_idn", "users", "dtype"],
                Value::Array(self.domains.clone()),
            ),
        );
        tar.file(
            "dns/pdns/domains.json",
            &table(
                &["id", "name", "type", "master"],
                Value::Array(self.pdns_domains.clone()),
            ),
        );
        tar.file(
            "dns/pdns/records.json",
            &table(
                &[
                    "domain_id",
                    "name",
                    "type",
                    "content",
                    "ttl",
                    "prio",
                    "disabled",
                ],
                Value::Array(self.records.clone()),
            ),
        );
        for (name, bytes) in &self.extra {
            tar.file(name, bytes);
        }
        tar.finish(&self.parts)
    }
}

#[derive(Default)]
pub(crate) struct Tar {
    pub(crate) flavour: &'static str,
    bytes: Vec<u8>,
    members: Vec<Value>,
    without: Vec<&'static str>,
}

impl Tar {
    pub(crate) fn file(&mut self, name: &str, data: &[u8]) {
        if self.without.contains(&name) {
            return;
        }
        self.raw(name, data);
        self.members.push(json!({
            "name": name,
            "size": data.len(),
            "sha256": hex(&Sha256::digest(data)),
        }));
    }

    fn raw(&mut self, name: &str, data: &[u8]) {
        let mut header = Header::new_ustar();
        header.set_path(name).expect("a member name");
        header.set_entry_type(EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        header.set_cksum();
        self.bytes.extend_from_slice(header.as_bytes());
        self.bytes.extend_from_slice(data);
        self.bytes
            .extend(std::iter::repeat_n(0, (512 - data.len() % 512) % 512));
    }

    pub(crate) fn finish(mut self, parts: &[&str]) -> Vec<u8> {
        let manifest = json!({
            "format": "keel-import-mgr5",
            "version": 1,
            "reader": "1.0.0",
            "createdAt": "2026-12-23T10:00:00Z",
            "source": { "id": SOURCE, "flavour": if self.flavour.is_empty() { "hosting" } else { self.flavour }, "os": "debian 12" },
            "parts": parts,
            "schema": {},
            "members": self.members,
            "skipped": [],
        })
        .to_string();
        self.raw("keel-import/manifest.json", manifest.as_bytes());
        self.bytes.extend_from_slice(&[0; 1024]);
        self.bytes
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
