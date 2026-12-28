use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use keel_link::message::{Apply, EnrolRefusal, Hidden, Kept};
use keel_link::pki::{Fingerprint, NodeKey};
use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::{Endpoint, SecretCipher};
use keel_sdk::types::ErrorCode;
use keel_sdk::{NodeHeld, NodeHold, NodeProduct};
use keel_system::cluster::api::{
    ClusterNodes, Doubt, ERROR_DOUBT, ERROR_NAME, ERROR_PENDING, ERROR_REPLACED, ERROR_REVOKED,
    ERROR_UNKNOWN, NodeKind, NodeMode, NodeState,
};
use keel_system::cluster::{
    APPROVE, Applied, Authorities, BACKUP, BACKUP_FILE, CONFIRM, ClusterConfig, Current,
    ERROR_ADDRESS, ERROR_AUTHORITY, ERROR_COPIED, ERROR_DUPLICATE, ERROR_FINGERPRINT, ERROR_HELD,
    ERROR_INSTALLATION, ERROR_KEY, ERROR_LOCAL, ERROR_NAME_FORM, ERROR_NOT_REPLACED, ERROR_ONE,
    ERROR_PRODUCT, ERROR_REQUEST, ERROR_TRANSACTION, ERROR_TYPED, EVENT_APPROVED, EVENT_REJECTED,
    EVENT_REMOVED, EVENT_REPLACED, EVENT_REVOKED, EVENT_TAKEN_OVER, GET, HELD_UNKNOWN, INVITE,
    LIST, MODULE, PORT, PROBLEM_LOST, PROBLEM_REPLACED, REJECT, REMOVE, RENAME, REPLACE, REVOKE,
    Registry, RolledBack, SKEW, TAKE_OVER, TOLD, TTL, Verdict, apply, approve, confirm, create,
    held, revoke, rolled_back, standing,
};
use keel_system::notify::api::{ProblemSource, Raise, Severity};
use keel_testkit::{Builder, Harness, Key, Reply, Who, tokio};

pub(crate) const PANEL: &str = "panel.example.com";
const FUNCTIONS: [&str; 12] = [
    LIST, GET, INVITE, APPROVE, REJECT, REVOKE, REMOVE, CONFIRM, RENAME, REPLACE, TAKE_OVER, TOLD,
];
const HELD: Duration = Duration::from_millis(100);
pub(crate) const PATIENCE: Duration = Duration::from_secs(10);
const STATE_FREE: &str = "SELECT 1 FROM cluster_state FOR UPDATE NOWAIT";

static DNS: ProductManifest = product("dns");
static KUBE: ProductManifest = product("kube");
static MAIL: ProductManifest = product("mail");
static VM: ProductManifest = product("vm");
static YARD: ModuleDef = placing("yard", |r| {
    for product in ["dns", "mail", "vm"] {
        r.contribute(NodeProduct::new(product));
    }
    Ok(())
});
static STORE: ModuleDef = placing("store", |r| {
    r.contribute(NodeHold::new("store.boxes", |db, node| async move {
        let sql = format!("SELECT name FROM cluster_node WHERE id = '{node}'");
        let row = db
            .query_one(Statement::from_string(DbBackend::Postgres, sql))
            .await?
            .expect("the node that is asked about");
        let held = |key: &str, blocks| NodeHeld {
            key: key.to_owned(),
            count: 2,
            blocks,
        };
        match row.try_get::<String>("", "name")?.as_str() {
            "full" => Ok(vec![held("store.boxes", true), held("store.labels", false)]),
            "silent" => Err(KeelError::unavailable("store.error.silent")),
            "stuck" => std::future::pending().await,
            _ => Ok(vec![held("store.labels", false)]),
        }
    }));
    Ok(())
});
static DOCK: ModuleDef = placing("dock", |r| {
    r.contribute(NodeProduct::new("vm"));
    Ok(())
});

const fn placing(id: &'static str, init: fn(&mut Registrar) -> Result<()>) -> ModuleDef {
    ModuleDef {
        id,
        version: "0.1.0",
        sdk: VERSION,
        requires: &[],
        migrations: None,
        init,
    }
}

const fn product(id: &'static str) -> ProductManifest {
    ProductManifest {
        id,
        name: "cluster.node.products",
        version: "0.1.0",
        api: keel_sdk::types::DESCRIPTOR_VERSION,
        brand: Brand {
            logo: id,
            hue: 200,
            chroma: 0.1,
        },
        modules: &[],
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &["user"],
        i18n: &[],
        assets: &[],
        setup: None,
    }
}

pub(crate) fn composed(builder: Builder) -> Builder {
    builder
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&MODULE)
}

async fn installation() -> Harness {
    composed(Harness::new()).boot().await
}

fn addressed(builder: Builder) -> Builder {
    composed(builder).section(
        "cluster",
        json!({ "address": format!("{PANEL}:1501"), "listen": "127.0.0.1:0" }),
    )
}

pub(crate) async fn reachable() -> Harness {
    addressed(Harness::new()).boot().await
}

fn lined(builder: Builder) -> Builder {
    addressed(builder)
        .product(&DNS)
        .product(&KUBE)
        .product(&MAIL)
        .product(&VM)
        .enabled(["dns", "kube", "vm"])
}

pub(crate) async fn answered(harness: &Harness, func: &str, params: Value) -> Value {
    let reply = harness.call(Who::Admin, func, params).await;
    reply
        .data()
        .unwrap_or_else(|| panic!("{func}: {reply:?}"))
        .clone()
}

fn refusal(reply: &Reply) -> (u16, String) {
    let error = reply.error().unwrap_or_else(|| panic!("{reply:?}"));
    let key = match error.fields.first() {
        Some(field) => field.key.clone().expect("the key of a field"),
        None => error.key.clone(),
    };
    (reply.status(), key)
}

async fn refused(harness: &Harness, func: &str, params: Value) -> (u16, String) {
    refusal(&harness.call(Who::Admin, func, params).await)
}

struct Guest {
    id: Id,
    asked: Apply,
}

impl Guest {
    async fn of(harness: &Harness, invitation: Value) -> Self {
        let invited = answered(harness, INVITE, invitation).await;
        Self {
            id: invited["id"].as_str().unwrap().parse().unwrap(),
            asked: Apply {
                key: Hidden::new(invited["key"].as_str().unwrap()),
                public_key: NodeKey::generate().unwrap().public_key().clone(),
                name: "server\n1".to_owned(),
                os: "Debian 13".to_owned(),
                version: "1.4.0".to_owned(),
                arch: "x86_64".to_owned(),
                boot: "b1".to_owned(),
                time: harness.clock().now().timestamp_millis(),
                keep: None,
            },
        }
    }

    async fn new(harness: &Harness, name: &str) -> Self {
        Self::of(harness, json!({ "name": name })).await
    }

    async fn enrolled(harness: &Harness, name: &str) -> Self {
        let guest = Self::new(harness, name).await;
        assert!(waits(&guest.applies(harness).await));
        answered(harness, APPROVE, guest.seen()).await;
        guest
    }

    fn seen(&self) -> Value {
        json!({ "id": self.id, "fingerprint": self.asked.public_key.fingerprint().to_string() })
    }

    async fn applies(&self, harness: &Harness) -> Applied {
        asks(harness, &self.asked).await
    }
}

async fn asks(harness: &Harness, asked: &Apply) -> Applied {
    let tx = begin(harness).await;
    let applied = asks_within(&tx, harness, asked).await;
    commit(tx).await;
    applied
}

async fn asks_within(tx: &Db, harness: &Harness, asked: &Apply) -> Applied {
    let from = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 14));
    apply(tx, &harness.instance(), asked, from, harness.clock().now())
        .await
        .expect("an answer")
}

fn waits(applied: &Applied) -> bool {
    matches!(applied.verdict, Verdict::Waiting)
}

fn reason(applied: &Applied) -> EnrolRefusal {
    match &applied.verdict {
        Verdict::Refused(reason) => {
            assert!(!applied.changed);
            *reason
        }
        other => panic!("{other:?}"),
    }
}

fn certificate(applied: &Applied) -> String {
    match &applied.verdict {
        Verdict::Approved(approved) => approved.certificate.expose().to_owned(),
        other => panic!("{other:?}"),
    }
}

async fn is_rejected(harness: &Harness, applied: &Applied) -> bool {
    let admission = applied.admission.expect("the admission");
    let now = harness.clock().now();
    let verdict = standing(&pool(harness), &harness.instance(), &admission, now)
        .await
        .unwrap();
    matches!(verdict, Verdict::Refused(EnrolRefusal::Rejected))
}

async fn told(harness: &Harness, event: &str) -> Vec<Value> {
    let sql = format!("SELECT data_json::text FROM keel_outbox WHERE type = '{event}'");
    rows(harness, &sql)
        .await
        .iter()
        .map(|text| serde_json::from_str(text).expect("the data of an event"))
        .collect()
}

async fn heard(harness: &Harness, func: &str, params: Value, event: &str) -> (Value, Vec<Value>) {
    let mut changes = nodes(harness).changes();
    let answer = answered(harness, func, params).await;
    tokio::time::timeout(PATIENCE, changes.changed())
        .await
        .unwrap_or_else(|_| panic!("{func} woke nobody"))
        .unwrap();
    (answer, told(harness, event).await)
}

async fn state(harness: &Harness, id: &Id) -> NodeState {
    let node = nodes(harness).node(&pool(harness), id).await.unwrap();
    node.expect("the node").state
}

async fn listed(harness: &Harness, field: &str) -> Vec<String> {
    answered(harness, LIST, json!({})).await["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node[field].as_str().unwrap().to_owned())
        .collect()
}

async fn waiting(harness: &Harness) -> Vec<String> {
    answered(harness, LIST, json!({})).await["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["waits"] == true)
        .map(|node| format!("{} {}", node["name"], node["state"]).replace('"', ""))
        .collect()
}

async fn registry(harness: &Harness) -> Vec<String> {
    let mut held = Vec::new();
    for table in [
        "cluster_state",
        "cluster_authority",
        "cluster_node",
        "cluster_admission",
        "cluster_certificate",
    ] {
        let sql = format!("SELECT held::text FROM {table} held ORDER BY held::text");
        held.extend(rows(harness, &sql).await);
    }
    held
}

async fn started_again(harness: Harness, key: Option<Key>) -> Harness {
    let (own, instance) = (harness.key().clone(), harness.instance());
    addressed(Harness::new().database(harness.stop().await))
        .key(key.unwrap_or(own))
        .instance(instance)
        .boot()
        .await
}

pub(crate) fn service<T: ?Sized + Send + Sync + 'static>(harness: &Harness) -> Arc<T> {
    harness.registry().services().get::<T>().expect("a service")
}

pub(crate) fn nodes(harness: &Harness) -> Arc<dyn ClusterNodes> {
    service::<dyn ClusterNodes>(harness)
}

pub(crate) fn authorities(harness: &Harness) -> Authorities {
    Authorities::new(service::<dyn SecretCipher>(harness), harness.instance())
}

pub(crate) fn pool(harness: &Harness) -> Db {
    Db::from_connection(harness.db().clone())
}

pub(crate) async fn begin(harness: &Harness) -> Db {
    Db::from_transaction(harness.db().begin().await.expect("a transaction"))
}

pub(crate) async fn commit(tx: Db) {
    tx.into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the commit");
}

pub(crate) async fn backend(tx: &Db) -> i32 {
    let asked = Statement::from_string(DbBackend::Postgres, "SELECT pg_backend_pid()");
    let row = tx.query_one(asked).await.unwrap().expect("a row");
    row.try_get_by_index(0).unwrap()
}

pub(crate) async fn until_somebody_waits_for(harness: &Harness, backend: i32) {
    let waiting = format!(
        "SELECT pid::text FROM pg_stat_activity \
         WHERE datname = current_database() AND {backend} = ANY(pg_blocking_pids(pid))"
    );
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while rows(harness, &waiting).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "nobody waits for the transaction"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

pub(crate) async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

pub(crate) async fn authority(harness: &Harness) -> Current {
    let tx = begin(harness).await;
    let current = authorities(harness)
        .ensure(&tx, harness.clock().now())
        .await
        .expect("an authority");
    commit(tx).await;
    current
}

pub(crate) async fn invited(harness: &Harness, name: &str) -> Id {
    let tx = begin(harness).await;
    let id = create(&tx, name, &Id::ROOT_ACCOUNT, harness.clock().now())
        .await
        .expect("a node");
    commit(tx).await;
    id
}

pub(crate) async fn approved(harness: &Harness, id: &Id, key: &NodeKey) -> Result<String> {
    authority(harness).await;
    let tx = begin(harness).await;
    let issued = approve(
        &tx,
        &authorities(harness),
        id,
        key.public_key(),
        &Id::ROOT_ACCOUNT,
        harness.clock().now(),
    )
    .await?;
    commit(tx).await;
    Ok(issued.certificate)
}

async fn active(harness: &Harness, name: &str) -> Id {
    let id = invited(harness, name).await;
    let key = NodeKey::generate().expect("a key");
    approved(harness, &id, &key).await.expect("a certificate");
    id
}

pub(crate) async fn usable(harness: &Harness, id: &Id) -> Result<(), String> {
    let tx = begin(harness).await;
    match nodes(harness).usable(&tx, id).await {
        Ok(node) => {
            assert_eq!(node.id, *id);
            Ok(())
        }
        Err(refusal) => Err(refusal.key().to_owned()),
    }
}

fn source(harness: &Harness) -> &BackupSource {
    harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == BACKUP)
        .expect("the source of the cluster")
}

fn directory(harness: &Harness, kept: &tempfile::TempDir) -> BackupDir {
    BackupDir::new(
        BACKUP,
        kept.path().to_owned(),
        pool(harness),
        harness.data_dir(),
        harness.registry().services().clone(),
    )
}

async fn written(harness: &Harness) -> Value {
    let kept = tempfile::tempdir().expect("a directory");
    source(harness).write_hook()(directory(harness, &kept))
        .await
        .expect("the write hook");
    let text = std::fs::read(kept.path().join(BACKUP_FILE)).expect("the file of the source");
    serde_json::from_slice(&text).expect("a JSON file")
}

async fn loaded_and_cut_off(harness: Harness) -> Harness {
    for (table, column) in source(&harness).forgotten() {
        execute(&harness, &format!("UPDATE {table} SET {column} = DEFAULT")).await;
    }
    started_again(harness, None).await
}

async fn lost(harness: &Harness) -> Vec<Raise> {
    polled(harness, PROBLEM_LOST).await
}

pub(crate) async fn polled(harness: &Harness, problem: &str) -> Vec<Raise> {
    let source = harness
        .registry()
        .contributions()
        .of::<ProblemSource>()
        .find(|source| source.id() == problem)
        .expect("the source of the problem")
        .clone();
    source.poll(pool(harness)).await.expect("the poll")
}

#[tokio::test]
async fn a_panel_without_nodes_has_no_menu_entry_no_endpoint_and_no_authority() {
    let harness = installation().await;
    let registry = harness.registry();
    assert!(
        !registry
            .menu()
            .iter()
            .any(|node| node.func().starts_with("cluster."))
    );
    assert!(
        !registry
            .contributions()
            .of::<Endpoint>()
            .any(|endpoint| endpoint.module() == "cluster")
    );
    let kept = "SELECT concat_ws(' ', (SELECT count(*) FROM cluster_state), \
        (SELECT count(*) FROM cluster_authority), (SELECT count(*) FROM cluster_node), \
        (SELECT count(*) FROM cluster_admission), (SELECT count(*) FROM cluster_certificate), \
        (SELECT count(*) FROM cluster_link))";
    assert_eq!(rows(&harness, kept).await, ["1 0 0 0 0 0"]);
    assert!(lost(&harness).await.is_empty());
    let db = pool(&harness);
    assert!(nodes(&harness).list(&db).await.unwrap().is_empty());
    assert!(nodes(&harness).restored_at(&db).await.unwrap().is_none());
    let config = service::<ClusterConfig>(&harness);
    assert!(config.listen.ip().is_unspecified() && config.listen.is_ipv6());
    assert_eq!((config.listen.port(), config.address.as_str()), (PORT, ""));
    harness.finish().await;
}

#[tokio::test]
async fn the_address_of_the_panel_is_a_name_and_a_port_and_nothing_a_shell_would_read() {
    for (address, taken) in [
        ("panel.example.com:1501", true),
        ("Panel.Example.com:1501", true),
        ("[2001:DB8::1]:1501", true),
        ("", true),
        ("panel.example.com", false),
        ("panel.example.com:0", false),
        ("panel.example.com:1501; id", false),
        ("$(id):1501", false),
        ("panel.example.com:1501\n", false),
    ] {
        let booted = composed(Harness::new())
            .section("cluster", json!({ "address": address }))
            .try_boot()
            .await;
        assert_eq!(booted.is_ok(), taken, "{address}");
        if let Ok(harness) = booted {
            harness.finish().await;
        }
    }
}

#[tokio::test]
async fn two_first_invitations_make_one_authority_whether_or_not_the_term_was_there_before_them() {
    for counted in [false, true] {
        let harness = installation().await;
        let now = harness.clock().now();
        if !counted {
            execute(&harness, "DELETE FROM cluster_state").await;
        }
        let terms = rows(&harness, "SELECT term::text FROM cluster_state").await;
        assert_eq!(terms.len(), usize::from(counted));
        let first = begin(&harness).await;
        let made = authorities(&harness).ensure(&first, now).await.unwrap();
        let second = begin(&harness).await;
        let maker = authorities(&harness);
        let waiting = tokio::spawn(async move {
            let made = maker.ensure(&second, now).await?.id;
            commit(second).await;
            Ok::<_, KeelError>(made)
        });
        tokio::time::sleep(HELD).await;
        assert!(!waiting.is_finished());
        commit(first).await;
        assert_eq!(waiting.await.unwrap().unwrap(), made.id);
        let stored = "SELECT state || ' ' || fingerprint FROM cluster_authority";
        assert_eq!(
            rows(&harness, stored).await,
            [format!("current {}", made.authority.fingerprint())]
        );
        assert_eq!(
            rows(&harness, "SELECT term::text FROM cluster_state").await,
            [now.timestamp_millis().to_string()]
        );
        let key = rows(&harness, "SELECT key_enc FROM cluster_authority").await;
        assert!(!key[0].contains("PRIVATE KEY"));
        let refused = authorities(&harness).ensure(&pool(&harness), now).await;
        assert_eq!(refused.err().unwrap().key(), ERROR_TRANSACTION);
        harness.finish().await;
    }
}

#[tokio::test]
async fn whoever_waited_while_the_authority_was_replaced_finds_the_new_one() {
    let harness = installation().await;
    authority(&harness).await;
    let now = harness.clock().now();
    let replacing = begin(&harness).await;
    let made = authorities(&harness)
        .replace(&replacing, now)
        .await
        .unwrap();
    let (asker, asking) = (authorities(&harness), begin(&harness).await);
    let waiting = tokio::spawn(async move {
        let found = asker.current(&asking, now).await?;
        Ok::<_, KeelError>(found.map(|current| current.id))
    });
    tokio::time::sleep(HELD).await;
    assert!(!waiting.is_finished());
    commit(replacing).await;
    assert_eq!(waiting.await.unwrap().unwrap(), Some(made.id));
    harness.finish().await;
}

#[tokio::test]
async fn an_authority_outlives_a_restart_and_is_lost_with_the_key_that_sealed_it() {
    let harness = installation().await;
    let made = authority(&harness).await;
    let again = started_again(harness, None).await;
    assert_eq!(authority(&again).await.id, made.id);
    assert!(lost(&again).await.is_empty());

    let copied = started_again(again, Some(Key::generate().unwrap())).await;
    let states = "SELECT state FROM cluster_authority ORDER BY created_at, id";
    assert_eq!(rows(&copied, states).await, ["lost"]);
    let problems = lost(&copied).await;
    assert_eq!(problems.len(), 1);
    assert_eq!(
        (&problems[0].key, &problems[0].subject, problems[0].severity),
        (&PROBLEM_LOST.to_owned(), &made.id, Severity::Critical)
    );
    let id = invited(&copied, "alpha").await;
    let tx = begin(&copied).await;
    let refused = approve(
        &tx,
        &authorities(&copied),
        &id,
        NodeKey::generate().unwrap().public_key(),
        &Id::ROOT_ACCOUNT,
        copied.clock().now(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (refused.code(), refused.key()),
        (ErrorCode::Conflict, ERROR_AUTHORITY)
    );
    drop(tx);
    answered(&copied, INVITE, json!({ "name": "beta" })).await;
    let fresh = authority(&copied).await;
    assert_ne!(fresh.authority.fingerprint(), made.authority.fingerprint());
    assert!(lost(&copied).await.is_empty());
    let mut kept = rows(&copied, "SELECT state FROM cluster_authority").await;
    kept.sort();
    assert_eq!(kept, ["current", "lost"]);
    copied.finish().await;
}

#[tokio::test]
async fn a_name_belongs_to_one_living_node_and_is_free_after_its_removal() {
    let harness = installation().await;
    let first = invited(&harness, "alpha").await;
    let tx = begin(&harness).await;
    let now = harness.clock().now();
    let refused = create(&tx, "alpha", &Id::ROOT_ACCOUNT, now)
        .await
        .unwrap_err();
    assert_eq!(
        (refused.code(), refused.key()),
        (ErrorCode::Conflict, ERROR_NAME)
    );
    drop(tx);
    assert_eq!(
        usable(&harness, &first).await,
        Err(ERROR_PENDING.to_owned())
    );
    execute(
        &harness,
        "UPDATE cluster_node SET removed_at = now(), removed_as = 'left'",
    )
    .await;
    let second = invited(&harness, "alpha").await;
    assert_ne!(first, second);
    let listed = nodes(&harness).list(&pool(&harness)).await.unwrap();
    let mut listed: Vec<(Id, bool)> = listed.iter().map(|node| (node.id, node.removed)).collect();
    listed.sort_by_key(|(_, removed)| *removed);
    assert_eq!(listed, [(second, false), (first, true)]);
    assert_eq!(
        usable(&harness, &first).await,
        Err(ERROR_UNKNOWN.to_owned())
    );
    let key = NodeKey::generate().unwrap();
    let approving = approved(&harness, &first, &key).await.unwrap_err();
    assert_eq!(approving.key(), ERROR_UNKNOWN);
    let tx = begin(&harness).await;
    let revoking = revoke(&tx, &first, &Id::ROOT_ACCOUNT, now).await;
    assert_eq!(revoking.unwrap_err().key(), ERROR_UNKNOWN);
    drop(tx);
    assert_eq!(
        usable(&harness, &Id::generate()).await,
        Err(ERROR_UNKNOWN.to_owned())
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_node_enrolled_again_keeps_its_count_of_sessions_and_loses_every_older_certificate() {
    let harness = installation().await;
    let id = invited(&harness, "alpha").await;
    let first = NodeKey::generate().unwrap();
    let certificate = approved(&harness, &id, &first).await.unwrap();
    assert_eq!(
        Fingerprint::of_certificate(&certificate).unwrap(),
        first.fingerprint()
    );
    assert_eq!(approved(&harness, &id, &first).await.unwrap(), certificate);
    let renewed = NodeKey::generate().unwrap();
    execute(
        &harness,
        &format!(
            "UPDATE cluster_certificate SET ended_as = 'superseded', ended_at = now(); \
             INSERT INTO cluster_certificate (fingerprint, node_id, authority_id, certificate, not_after, issued_at) \
             SELECT '{}', node_id, authority_id, certificate, not_after, issued_at FROM cluster_certificate; \
             INSERT INTO cluster_link (node_id, run, session_issued, session_proven) VALUES ('{id}', 'r1', 500, 499); \
             UPDATE cluster_node SET doubt = 'copied', doubt_at = now()",
            renewed.fingerprint()
        ),
    )
    .await;
    assert_eq!(usable(&harness, &id).await, Err(ERROR_DOUBT.to_owned()));

    let returned = NodeKey::generate().unwrap();
    approved(&harness, &id, &returned).await.unwrap();
    assert_eq!(usable(&harness, &id).await, Ok(()));
    assert_eq!(
        rows(
            &harness,
            "SELECT run || ' ' || session_issued || ' ' || session_proven FROM cluster_link"
        )
        .await,
        ["r1 500 0"]
    );
    let ended = "SELECT fingerprint || ' ' || COALESCE(ended_as, 'valid') || ' ' || (ended_at IS NULL) FROM cluster_certificate";
    let mut expected = [
        format!("{} revoked false", first.fingerprint()),
        format!("{} revoked false", renewed.fingerprint()),
        format!("{} valid true", returned.fingerprint()),
    ];
    expected.sort();
    let mut certificates = rows(&harness, ended).await;
    certificates.sort();
    assert_eq!(certificates, expected);
    harness.finish().await;
}

#[tokio::test]
async fn a_key_of_another_node_a_used_one_and_a_revoked_one_get_no_certificate() {
    let harness = installation().await;
    let (alpha, beta) = (
        invited(&harness, "alpha").await,
        invited(&harness, "beta").await,
    );
    let key = NodeKey::generate().unwrap();
    approved(&harness, &alpha, &key).await.unwrap();
    let stolen = approved(&harness, &beta, &key).await.unwrap_err();
    assert_eq!(
        (stolen.code(), stolen.key()),
        (ErrorCode::Conflict, ERROR_KEY)
    );
    assert_eq!(usable(&harness, &alpha).await, Ok(()));
    assert_eq!(usable(&harness, &beta).await, Err(ERROR_PENDING.to_owned()));

    execute(
        &harness,
        &format!(
            "UPDATE cluster_certificate SET used_at = now(); \
             UPDATE cluster_node SET doubt = 'copied', doubt_at = now() WHERE id = '{alpha}'"
        ),
    )
    .await;
    let copied = approved(&harness, &alpha, &key).await.unwrap_err();
    assert_eq!(copied.key(), ERROR_KEY);
    assert_eq!(usable(&harness, &alpha).await, Err(ERROR_DOUBT.to_owned()));

    let tx = begin(&harness).await;
    let now = harness.clock().now();
    revoke(&tx, &alpha, &Id::ROOT_ACCOUNT, now).await.unwrap();
    commit(tx).await;
    let returned = approved(&harness, &alpha, &key).await.unwrap_err();
    assert_eq!(returned.key(), ERROR_KEY);
    assert_eq!(
        usable(&harness, &alpha).await,
        Err(ERROR_REVOKED.to_owned())
    );
    assert_eq!(
        rows(&harness, "SELECT ended_as FROM cluster_certificate").await,
        ["revoked"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_key_gets_its_certificate_again_only_while_it_lasts_and_its_authority_is_the_present_one()
{
    let harness = installation().await;
    for (name, spoiled) in [
        (
            "alpha",
            "UPDATE cluster_certificate SET not_after = issued_at",
        ),
        ("beta", "UPDATE cluster_authority SET state = 'lost'"),
    ] {
        let id = invited(&harness, name).await;
        let key = NodeKey::generate().unwrap();
        let certificate = approved(&harness, &id, &key).await.unwrap();
        assert_eq!(approved(&harness, &id, &key).await.unwrap(), certificate);
        execute(&harness, spoiled).await;
        let refused = approved(&harness, &id, &key).await.unwrap_err();
        assert_eq!(
            (refused.code(), refused.key()),
            (ErrorCode::Conflict, ERROR_KEY),
            "{name}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_revocation_waits_for_the_work_that_found_the_node_usable() {
    let harness = installation().await;
    let id = active(&harness, "alpha").await;
    let now = harness.clock().now();
    let placing = begin(&harness).await;
    nodes(&harness).usable(&placing, &id).await.unwrap();
    assert!(harness.db().execute_unprepared(STATE_FREE).await.is_err());
    let revoking = begin(&harness).await;
    let waiting = tokio::spawn(async move {
        revoke(&revoking, &id, &Id::ROOT_ACCOUNT, now).await?;
        commit(revoking).await;
        Ok::<_, KeelError>(())
    });
    tokio::time::sleep(HELD).await;
    assert!(!waiting.is_finished());
    commit(placing).await;
    waiting.await.unwrap().unwrap();
    execute(&harness, STATE_FREE).await;
    assert_eq!(usable(&harness, &id).await, Err(ERROR_REVOKED.to_owned()));
    let unheld = nodes(&harness).usable(&pool(&harness), &id).await;
    assert_eq!(unheld.unwrap_err().key(), ERROR_TRANSACTION);
    harness.finish().await;
}

#[tokio::test]
async fn the_server_of_the_panel_is_one_node_found_by_its_kind() {
    let harness = installation().await;
    let cluster = nodes(&harness);
    invited(&harness, "beta").await;
    let taken = cluster.local(&pool(&harness), "beta").await.unwrap_err();
    assert_eq!(taken.key(), ERROR_NAME);
    let first = begin(&harness).await;
    let id = cluster.local(&first, "alpha").await.unwrap();
    let (other, second) = (nodes(&harness), pool(&harness));
    let waiting = tokio::spawn(async move { other.local(&second, "gamma").await });
    tokio::time::sleep(HELD).await;
    assert!(!waiting.is_finished());
    commit(first).await;
    assert_eq!(waiting.await.unwrap().unwrap(), id);
    let node = cluster.node(&pool(&harness), &id).await.unwrap().unwrap();
    assert_eq!(
        (node.name.as_str(), node.kind, node.state, node.mode),
        (
            "alpha",
            NodeKind::Local,
            NodeState::Active,
            NodeMode::Active
        )
    );
    assert_eq!(usable(&harness, &id).await, Ok(()));
    let tx = begin(&harness).await;
    let now = harness.clock().now();
    let kept = revoke(&tx, &id, &Id::ROOT_ACCOUNT, now).await.unwrap_err();
    assert_eq!(kept.key(), ERROR_LOCAL);
    drop(tx);
    harness.finish().await;
}

#[test]
fn a_reader_is_woken_by_every_change_that_was_counted() {
    let registry = Registry::default();
    let mut changes = registry.changes();
    assert!(!changes.has_changed().unwrap());
    registry.changed();
    registry.changed();
    assert!(changes.has_changed().unwrap());
    assert_eq!(*changes.borrow_and_update(), 2);
    assert!(!changes.has_changed().unwrap());
}

#[tokio::test]
async fn a_restore_puts_every_node_in_doubt_but_the_server_of_the_panel() {
    let harness = installation().await;
    let (alpha, beta) = (
        active(&harness, "alpha").await,
        active(&harness, "beta").await,
    );
    let gone = active(&harness, "gone").await;
    let local = nodes(&harness)
        .local(&pool(&harness), "panel")
        .await
        .unwrap();
    execute(
        &harness,
        &format!(
            "UPDATE cluster_node SET doubt = 'copied', doubt_at = now() WHERE id = '{beta}'; \
             UPDATE cluster_node SET removed_at = now(), removed_as = 'left' WHERE id = '{gone}'"
        ),
    )
    .await;
    let before = written(&harness).await["term"].as_i64().expect("the term");
    assert_eq!(before, harness.clock().now().timestamp_millis());

    let started = Utc::now();
    let kept = tempfile::tempdir().unwrap();
    source(&harness).restore_hook().expect("a restore hook")(directory(&harness, &kept))
        .await
        .unwrap();
    let term = rows(&harness, "SELECT term::text FROM cluster_state").await;
    assert!(term[0].parse::<i64>().unwrap() > before);
    let db = pool(&harness);
    let restored = nodes(&harness).restored_at(&db).await.unwrap().unwrap();
    assert!(restored >= started - TimeDelta::milliseconds(1));
    let cluster = nodes(&harness);
    for (id, doubt) in [
        (alpha, Some(Doubt::Restored)),
        (beta, Some(Doubt::Copied)),
        (gone, None),
        (local, None),
    ] {
        let node = cluster.node(&db, &id).await.unwrap().unwrap();
        assert_eq!(node.doubt, doubt, "{}", node.name);
    }

    let tx = begin(&harness).await;
    confirm(&tx, &alpha).await.unwrap();
    let copied = confirm(&tx, &beta).await.unwrap_err();
    assert_eq!(
        (copied.code(), copied.key()),
        (ErrorCode::Conflict, ERROR_COPIED)
    );
    commit(tx).await;
    assert_eq!(usable(&harness, &alpha).await, Ok(()));
    assert_eq!(usable(&harness, &beta).await, Err(ERROR_DOUBT.to_owned()));
    let again = rolled_back(&db, None, Utc::now()).await.unwrap();
    assert_eq!(again.doubted, 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_closes_every_request_that_was_open_in_the_copy() {
    let harness = reachable().await;
    let waiting = Guest::new(&harness, "alpha").await;
    assert!(waits(&waiting.applies(&harness).await));
    let unasked = Guest::new(&harness, "beta").await;
    rolled_back(&pool(&harness), None, harness.clock().now())
        .await
        .unwrap();
    for guest in [&waiting, &unasked] {
        assert_eq!(state(&harness, &guest.id).await, NodeState::Invited);
        assert_eq!(
            reason(&guest.applies(&harness).await),
            EnrolRefusal::Rejected
        );
        assert_eq!(
            refused(&harness, APPROVE, guest.seen()).await,
            (409, ERROR_REQUEST.to_owned())
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_cut_off_before_its_hook_is_finished_by_the_next_start_and_only_once() {
    let harness = installation().await;
    let restored =
        async |harness: &Harness| nodes(harness).restored_at(&pool(harness)).await.unwrap();
    let term = async |harness: &Harness| written(harness).await["term"].as_i64().unwrap();
    let harness = started_again(harness, None).await;
    assert_eq!(restored(&harness).await, None);
    let harness = loaded_and_cut_off(harness).await;
    assert!(restored(&harness).await.is_some());
    let panel = nodes(&harness)
        .local(&pool(&harness), "panel")
        .await
        .unwrap();
    assert_eq!(usable(&harness, &panel).await, Ok(()));

    let alpha = active(&harness, "alpha").await;
    let before = term(&harness).await;
    let harness = loaded_and_cut_off(harness).await;
    assert!(term(&harness).await > before);
    assert_eq!(usable(&harness, &alpha).await, Err(ERROR_DOUBT.to_owned()));
    let tx = begin(&harness).await;
    confirm(&tx, &alpha).await.unwrap();
    commit(tx).await;
    let after = (term(&harness).await, restored(&harness).await);
    let harness = started_again(harness, None).await;
    assert_eq!(usable(&harness, &alpha).await, Ok(()));
    assert_eq!((term(&harness).await, restored(&harness).await), after);
    harness.finish().await;
}

#[tokio::test]
async fn a_database_this_binary_has_not_migrated_yet_is_still_backed_up() {
    let harness = installation().await;
    execute(
        &harness,
        "DROP TABLE cluster_link, cluster_certificate, cluster_admission, cluster_node, \
         cluster_authority, cluster_state",
    )
    .await;
    assert_eq!(written(&harness).await, json!({ "term": null }));
    harness.finish().await;
}

#[tokio::test]
async fn the_term_after_a_restore_is_above_the_stored_one_the_seen_one_and_the_clock() {
    let harness = installation().await;
    let db = pool(&harness);
    let at = |ms: i64| DateTime::<Utc>::from_timestamp_millis(ms).unwrap();
    execute(&harness, "DELETE FROM cluster_state").await;
    for (seen, now, term) in [
        (None, 1_000, 1_000),
        (None, 5_000, 5_000),
        (None, 10, 5_001),
        (Some(9_000), 6_000, 9_001),
        (Some(7), 6_000, 9_002),
        (Some(9_002), 9_003, 9_003),
    ] {
        assert_eq!(
            rolled_back(&db, seen, at(now)).await.unwrap(),
            RolledBack { term, doubted: 0 },
            "{seen:?} {now}"
        );
        assert_eq!(
            nodes(&harness).restored_at(&db).await.unwrap(),
            Some(at(now))
        );
    }
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM cluster_state").await,
        ["1"]
    );
    harness.finish().await;
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn a_key_is_shown_once_and_no_stored_copy_of_the_call_holds_it() {
    use keel_testkit::CallOptions;

    let harness = addressed(Harness::new())
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let options = || CallOptions {
        idempotency_key: Some("01J".to_owned()),
        ..CallOptions::default()
    };
    let admin = harness.principal(Who::Admin);
    let params = json!({ "name": "alpha" });
    let invited = harness
        .call_with(admin, INVITE, params.clone(), options())
        .await;
    let invited = invited.data().expect("an invitation").clone();
    let key = invited["key"].as_str().unwrap();
    assert!(key.starts_with("NODE-") && key.len() == 24, "{key}");
    let expires: DateTime<Utc> = invited["expiresAt"].as_str().unwrap().parse().unwrap();
    assert_eq!(expires, harness.clock().now() + TTL);
    let command = invited["command"].as_str().unwrap();
    let ca = authority(&harness).await.authority.fingerprint();
    assert!(command.ends_with(&format!("--panel {PANEL}:1501 --ca sha256:{ca}")));
    assert!(!command.contains(key));

    let again = harness.call_with(admin, INVITE, params, options()).await;
    for once in ["key", "command"] {
        assert_eq!(again.data().unwrap()[once], "***");
    }
    let card = answered(&harness, GET, json!({ "id": invited["id"] })).await;
    assert!(card["request"]["fingerprint"].is_null());
    assert!(!card.to_string().contains(key));
    service::<keel_system::audit::api::Flush>(&harness)
        .flush()
        .await
        .unwrap();
    let mut seen = 0;
    for table in [
        "audit_call",
        "keel_outbox",
        "keel_idempotency",
        "cluster_node",
        "cluster_admission",
    ] {
        for row in rows(&harness, &format!("SELECT held::text FROM {table} held")).await {
            assert!(!row.contains(key), "{table}: {row}");
            seen += 1;
        }
    }
    assert!(seen >= 5, "{seen}");
    let trail = "SELECT nodes::text FROM audit_call WHERE function = 'cluster.node.invite' LIMIT 1";
    assert_eq!(
        rows(&harness, trail).await,
        [format!("{{{}}}", invited["id"].as_str().unwrap())]
    );
    harness.finish().await;
}

#[tokio::test]
async fn nobody_is_invited_to_an_address_that_cannot_be_reached() {
    for address in ["", "panel.example.com:70000"] {
        let harness = composed(Harness::new())
            .section("cluster", json!({ "address": address }))
            .boot()
            .await;
        assert_eq!(
            refused(&harness, INVITE, json!({ "name": "alpha" })).await,
            (409, ERROR_ADDRESS.to_owned())
        );
        let made = "SELECT (SELECT count(*) FROM cluster_node) || ' ' || (SELECT count(*) FROM cluster_authority)";
        assert_eq!(rows(&harness, made).await, ["0 0"]);
        execute(&harness, "UPDATE cluster_state SET replaced_by = term + 1").await;
        for (func, params) in [
            (INVITE, json!({ "name": "alpha" })),
            (REPLACE, json!({ "name": PANEL })),
        ] {
            assert_eq!(
                refused(&harness, func, params).await,
                (409, ERROR_REPLACED.to_owned()),
                "{func}"
            );
        }
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_node_is_installed_with_the_products_it_was_invited_with_and_later_with_the_same() {
    let harness = lined(Harness::new()).module(&YARD).boot().await;
    let invited = async |params: Value| {
        let told = params.to_string();
        let invited = answered(&harness, INVITE, params).await;
        let (_, rest) = invited["command"]
            .as_str()
            .and_then(|command| command.split_once("--node --product "))
            .unwrap_or_else(|| panic!("{told}: {invited}"));
        let products = rest.split(' ').next().unwrap_or_default().to_owned();
        (invited["id"].clone(), products)
    };
    let (_, every) = invited(json!({ "name": "alpha" })).await;
    assert_eq!(every, "dns,vm");
    let (beta, chosen) = invited(json!({ "name": "beta", "products": ["vm", "vm"] })).await;
    assert_eq!(chosen, "vm");
    for (params, products) in [
        (json!({ "id": beta }), "vm"),
        (json!({ "id": beta, "products": ["vm", "dns"] }), "dns,vm"),
        (json!({ "id": beta }), "dns,vm"),
    ] {
        assert_eq!(invited(params).await, (beta.clone(), products.to_owned()));
    }

    for stranger in ["kube", "mail", "vm; reboot"] {
        let params = json!({ "name": "gamma", "products": ["vm", stranger] });
        assert_eq!(
            refused(&harness, INVITE, params).await,
            (422, ERROR_PRODUCT.to_owned()),
            "{stranger}"
        );
    }
    let none = json!({ "name": "gamma", "products": [] });
    assert_eq!(refused(&harness, INVITE, none).await.0, 422);
    assert_eq!(listed(&harness, "name").await, ["alpha", "beta"]);
    let installed = async || {
        let shown = answered(&harness, LIST, json!({})).await["data"].clone();
        let card = answered(&harness, GET, json!({ "id": beta })).await;
        assert_eq!(card.get("products"), shown[1].get("products"));
        [shown[0].clone(), shown[1].clone()].map(|node| node.get("products").cloned())
    };
    assert_eq!(installed().await, [None, None]);
    let asked = json!({ "id": beta, "products": ["vm"] });
    let guest = Guest::of(&harness, asked).await;
    assert!(waits(&guest.applies(&harness).await));
    assert_eq!(installed().await, [None, None]);
    answered(&harness, APPROVE, guest.seen()).await;
    let more = json!({ "id": beta, "products": ["dns", "vm"] });
    assert_eq!(invited(more).await.1, "dns,vm");
    assert_eq!(installed().await, [None, Some(json!(["vm"]))]);
    execute(&harness, "UPDATE cluster_admission SET products = '{mail}'").await;
    assert_eq!(
        refused(&harness, INVITE, json!({ "id": beta })).await,
        (422, ERROR_PRODUCT.to_owned())
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_node_gets_no_product_that_does_not_say_it_works_on_other_servers_and_all_once_they_say_so()
 {
    let harness = lined(Harness::new()).module(&YARD).boot().await;
    let alpha = json!({ "name": "alpha", "products": ["vm"] });
    let alpha = answered(&harness, INVITE, alpha).await["id"].clone();
    let (key, instance) = (harness.key().clone(), harness.instance());
    let harness = lined(Harness::new().database(harness.stop().await))
        .key(key.clone())
        .instance(instance)
        .boot()
        .await;
    for params in [
        json!({ "id": alpha }),
        json!({ "id": alpha, "products": ["vm"] }),
        json!({ "name": "beta", "products": ["dns"] }),
    ] {
        let told = params.to_string();
        assert_eq!(
            refused(&harness, INVITE, params).await,
            (422, ERROR_PRODUCT.to_owned()),
            "{told}"
        );
    }
    let beta = answered(&harness, INVITE, json!({ "name": "beta" })).await;
    let known = json!({ "id": beta["id"] });
    for invited in [answered(&harness, INVITE, known.clone()).await, beta] {
        let command = invited["command"].as_str().unwrap();
        assert!(command.contains(" --node --version "), "{command}");
    }
    let harness = lined(Harness::new().database(harness.stop().await))
        .module(&YARD)
        .key(key)
        .instance(instance)
        .boot()
        .await;
    let invited = answered(&harness, INVITE, known).await;
    let command = invited["command"].as_str().unwrap();
    assert!(command.contains(" --node --product dns,vm "), "{command}");
    harness.finish().await;
}

#[tokio::test]
async fn a_product_is_offered_to_the_nodes_by_one_module() {
    let booted = lined(Harness::new())
        .module(&YARD)
        .module(&DOCK)
        .try_boot()
        .await;
    let error = booted.expect_err("a refused start").to_string();
    assert!(error.contains(ERROR_DUPLICATE), "{error}");
}

#[tokio::test]
async fn an_invitation_is_for_one_new_name_or_one_known_node() {
    let harness = reachable().await;
    let alpha = Guest::new(&harness, "alpha").await;
    let beta = Guest::new(&harness, " beta ").await;
    let local = nodes(&harness)
        .local(&pool(&harness), "panel")
        .await
        .unwrap();
    for (func, params, status, key) in [
        (INVITE, json!({ "name": "alpha" }), 409, ERROR_NAME),
        (INVITE, json!({}), 422, ERROR_ONE),
        (
            INVITE,
            json!({ "name": "gamma", "id": beta.id }),
            422,
            ERROR_ONE,
        ),
        (INVITE, json!({ "name": " \u{7} " }), 422, ERROR_NAME_FORM),
        (INVITE, json!({ "id": local }), 409, ERROR_LOCAL),
        (INVITE, json!({ "id": Id::generate() }), 404, ERROR_UNKNOWN),
        (
            RENAME,
            json!({ "id": beta.id, "name": "alpha" }),
            409,
            ERROR_NAME,
        ),
    ] {
        let told = params.to_string();
        assert_eq!(
            refused(&harness, func, params).await,
            (status, key.to_owned()),
            "{func} {told}"
        );
    }
    let renamed = json!({ "id": alpha.id, "name": "gamma" });
    assert_eq!(answered(&harness, RENAME, renamed).await["name"], "gamma");
    let renamed = json!({ "id": local, "name": "host" });
    assert_eq!(answered(&harness, RENAME, renamed).await["name"], "host");
    answered(&harness, INVITE, json!({ "name": "alpha" })).await;
    assert_eq!(
        listed(&harness, "name").await,
        ["alpha", "beta", "gamma", "host"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_key_serves_the_first_server_that_shows_it_and_only_while_it_lasts() {
    let harness = reachable().await;
    let guest = Guest::new(&harness, "alpha").await;
    let with = |change: fn(&mut Apply)| {
        let mut asked = guest.asked.clone();
        change(&mut asked);
        asked
    };
    for (change, expected) in [
        (
            (|asked| asked.key = Hidden::new("NODE-0000-0000-0000-0000")) as fn(&mut Apply),
            EnrolRefusal::Key,
        ),
        (
            |asked| asked.time -= SKEW.num_milliseconds() + 1,
            EnrolRefusal::Clock,
        ),
        (
            |asked| asked.time += SKEW.num_milliseconds() + 1,
            EnrolRefusal::Clock,
        ),
        (|asked| asked.time = i64::MIN, EnrolRefusal::Clock),
        (|asked| asked.time = i64::MAX, EnrolRefusal::Clock),
    ] {
        assert_eq!(reason(&asks(&harness, &with(change)).await), expected);
    }
    assert_eq!(state(&harness, &guest.id).await, NodeState::Invited);

    let first = asks(
        &harness,
        &with(|asked| asked.time -= SKEW.num_milliseconds()),
    )
    .await;
    assert!(waits(&first) && first.changed);
    let again = guest.applies(&harness).await;
    assert!(waits(&again) && !again.changed);
    assert_eq!(again.admission, first.admission);
    let other = with(|asked| asked.public_key = NodeKey::generate().unwrap().public_key().clone());
    assert_eq!(reason(&asks(&harness, &other).await), EnrolRefusal::Used);
    let card = answered(&harness, GET, json!({ "id": guest.id })).await;
    assert_eq!(card["state"], NodeState::Pending.as_str());
    assert_eq!(
        listed(&harness, "state").await,
        [NodeState::Pending.as_str()]
    );
    let fingerprint = guest.asked.public_key.fingerprint();
    assert_eq!(card["request"]["fingerprint"], fingerprint.to_string());
    assert_eq!(card["request"]["fingerprintShown"], fingerprint.short());
    assert_eq!(card["request"]["address"], "192.0.2.14");
    assert_eq!(card["request"]["server"]["name"], "server?1");

    let unasked = Guest::new(&harness, "beta").await;
    assert_eq!(waiting(&harness).await, ["alpha pending"]);
    harness.clock().advance(TTL);
    assert!(waiting(&harness).await.is_empty());
    for late in [&guest, &unasked] {
        assert_eq!(reason(&late.applies(&harness).await), EnrolRefusal::Expired);
        assert_eq!(
            refused(&harness, APPROVE, late.seen()).await,
            (409, ERROR_REQUEST.to_owned())
        );
        let card = answered(&harness, GET, json!({ "id": late.id })).await;
        assert_eq!(card["state"], NodeState::Invited.as_str());
    }
    assert_eq!(
        listed(&harness, "state").await,
        [NodeState::Invited.as_str(); 2]
    );
    assert_eq!(reason(&asks(&harness, &other).await), EnrolRefusal::Used);
    harness.finish().await;
}

#[tokio::test]
async fn an_approval_is_for_the_server_that_was_looked_at() {
    let harness = reachable().await;
    let first = Guest::new(&harness, "alpha").await;
    first.applies(&harness).await;
    let second = Guest::of(&harness, json!({ "id": first.id })).await;
    assert_eq!(state(&harness, &first.id).await, NodeState::Invited);
    assert_eq!(
        reason(&first.applies(&harness).await),
        EnrolRefusal::Rejected
    );
    let waiting = second.applies(&harness).await;
    for seen in [first.seen()["fingerprint"].clone(), json!("7c2e 91d4")] {
        assert_eq!(
            refused(
                &harness,
                APPROVE,
                json!({ "id": first.id, "fingerprint": seen })
            )
            .await,
            (409, ERROR_FINGERPRINT.to_owned())
        );
    }
    let issued = "SELECT count(*)::text FROM cluster_certificate";
    assert_eq!(rows(&harness, issued).await, ["0"]);

    let (card, told) = heard(&harness, APPROVE, second.seen(), EVENT_APPROVED).await;
    assert_eq!(card["state"], NodeState::Active.as_str());
    assert!(card["request"].is_null());
    assert_eq!(told, [second.seen()]);
    assert_eq!(usable(&harness, &first.id).await, Ok(()));
    assert_eq!(
        refused(&harness, APPROVE, second.seen()).await,
        (409, ERROR_REQUEST.to_owned())
    );

    harness.clock().advance(TTL);
    let (db, now) = (pool(&harness), harness.clock().now());
    let admission = waiting.admission.expect("the admission");
    let standing = standing(&db, &harness.instance(), &admission, now)
        .await
        .unwrap();
    let returned = second.applies(&harness).await.verdict;
    for verdict in [standing, returned] {
        let Verdict::Approved(approved) = verdict else {
            panic!("{verdict:?}");
        };
        assert_eq!(approved.node, first.id.to_string());
        assert_eq!(approved.instance, harness.instance().to_string());
        assert_eq!(
            Fingerprint::of_certificate(approved.certificate.expose()).unwrap(),
            second.asked.public_key.fingerprint()
        );
        assert_eq!(
            Fingerprint::of_certificate(approved.authority.expose()).unwrap(),
            authority(&harness).await.authority.fingerprint()
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn of_two_servers_with_one_key_the_later_waits_for_the_earlier_and_is_refused() {
    let harness = reachable().await;
    let guest = Guest::new(&harness, "alpha").await;
    let mut other = guest.asked.clone();
    other.public_key = NodeKey::generate().unwrap().public_key().clone();
    let first = begin(&harness).await;
    let holder = backend(&first).await;
    assert!(waits(&asks_within(&first, &harness, &guest.asked).await));
    let released = async {
        until_somebody_waits_for(&harness, holder).await;
        commit(first).await;
    };
    let (second, ()) = tokio::join!(asks(&harness, &other), released);
    assert_eq!(reason(&second), EnrolRefusal::Used);
    assert_eq!(
        rows(&harness, "SELECT fingerprint FROM cluster_admission").await,
        [guest.asked.public_key.fingerprint().to_string()]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_approval_that_waited_for_a_revocation_lets_nobody_in() {
    let harness = reachable().await;
    let guest = Guest::new(&harness, "alpha").await;
    assert!(waits(&guest.applies(&harness).await));
    let revoking = begin(&harness).await;
    let holder = backend(&revoking).await;
    let now = harness.clock().now();
    revoke(&revoking, &guest.id, &Id::ROOT_ACCOUNT, now)
        .await
        .unwrap();
    let released = async {
        until_somebody_waits_for(&harness, holder).await;
        commit(revoking).await;
    };
    let approving = harness.call(Who::Admin, APPROVE, guest.seen());
    let (approved, ()) = tokio::join!(approving, released);
    assert_eq!(refusal(&approved), (409, ERROR_REQUEST.to_owned()));
    assert_eq!(state(&harness, &guest.id).await, NodeState::Revoked);
    let issued = "SELECT count(*)::text FROM cluster_certificate";
    assert_eq!(rows(&harness, issued).await, ["0"]);
    assert!(told(&harness, EVENT_APPROVED).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_request_that_ran_out_or_never_was_cannot_be_rejected() {
    let harness = reachable().await;
    let late = Guest::new(&harness, "alpha").await;
    assert!(waits(&late.applies(&harness).await));
    harness.clock().advance(TTL);
    let uninvited = invited(&harness, "beta").await;
    let before = registry(&harness).await;
    for id in [late.id, uninvited] {
        assert_eq!(
            refused(&harness, REJECT, json!({ "id": id })).await,
            (409, ERROR_REQUEST.to_owned())
        );
    }
    assert_eq!(registry(&harness).await, before);
    assert!(told(&harness, EVENT_REJECTED).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_server_of_a_removed_node_is_refused_whether_it_was_approved_or_still_waits() {
    let harness = reachable().await;
    let alpha = Guest::enrolled(&harness, "alpha").await;
    let approved = alpha.applies(&harness).await;
    certificate(&approved);
    let beta = Guest::new(&harness, "beta").await;
    let waiting = beta.applies(&harness).await;
    assert!(waits(&waiting));
    for applied in [&approved, &waiting] {
        assert!(!is_rejected(&harness, applied).await);
    }
    let removed = "UPDATE cluster_node SET removed_at = now(), removed_as = 'left'";
    execute(&harness, removed).await;
    for applied in [&approved, &waiting] {
        assert!(is_rejected(&harness, applied).await, "{applied:?}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_approved_server_gets_nothing_once_its_certificate_or_its_authority_has_ended() {
    let harness = reachable().await;
    for (name, spoiled) in [
        (
            "alpha",
            Some("UPDATE cluster_certificate SET not_after = issued_at"),
        ),
        ("beta", Some("UPDATE cluster_authority SET state = 'lost'")),
        ("gamma", None),
    ] {
        let guest = Guest::enrolled(&harness, name).await;
        let approved = guest.applies(&harness).await;
        certificate(&approved);
        match spoiled {
            Some(sql) => execute(&harness, sql).await,
            None => {
                answered(&harness, REPLACE, json!({ "name": PANEL })).await;
            }
        }
        assert!(is_rejected(&harness, &approved).await, "{name}");
        assert_eq!(
            reason(&guest.applies(&harness).await),
            EnrolRefusal::Rejected,
            "{name}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_approved_server_gets_the_same_certificate_after_a_restore_and_a_new_invitation() {
    let harness = reachable().await;
    let guest = Guest::enrolled(&harness, "alpha").await;
    let issued = certificate(&guest.applies(&harness).await);
    rolled_back(&pool(&harness), None, harness.clock().now())
        .await
        .unwrap();
    assert_eq!(certificate(&guest.applies(&harness).await), issued);
    answered(&harness, INVITE, json!({ "id": guest.id })).await;
    assert_eq!(certificate(&guest.applies(&harness).await), issued);
    assert_eq!(
        usable(&harness, &guest.id).await,
        Err(ERROR_DOUBT.to_owned())
    );
    let count = "SELECT count(*)::text FROM cluster_certificate";
    assert_eq!(rows(&harness, count).await, ["1"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_revocation_a_new_authority_and_a_take_over_wake_the_readers_and_tell_of_themselves() {
    let harness = reachable().await;
    let guest = Guest::enrolled(&harness, "alpha").await;
    let named = json!({ "id": guest.id, "name": "alpha" });
    let (_, told) = heard(&harness, REVOKE, named, EVENT_REVOKED).await;
    assert_eq!(told, [json!({ "id": guest.id })]);
    let panel = json!({ "name": PANEL });
    let (replaced, told) = heard(&harness, REPLACE, panel.clone(), EVENT_REPLACED).await;
    assert_eq!(told, [replaced]);
    execute(&harness, "UPDATE cluster_state SET replaced_by = term + 1").await;
    let (taken, told) = heard(&harness, TAKE_OVER, panel, EVENT_TAKEN_OVER).await;
    assert_eq!(told, [taken]);
    harness.finish().await;
}

#[tokio::test]
async fn a_node_comes_back_under_its_own_number_and_never_under_that_of_another() {
    let harness = reachable().await;
    let first = Guest::enrolled(&harness, "alpha").await;
    execute(
        &harness,
        &format!(
            "INSERT INTO cluster_link (node_id, session_issued, session_proven) VALUES ('{}', 500, 499)",
            first.id
        ),
    )
    .await;
    let mut back = Guest::of(&harness, json!({ "id": first.id })).await;
    let (own, instance) = (first.id.to_string(), harness.instance().to_string());
    let kept = |node: &str, instance: &str| {
        Some(Kept {
            node: node.to_owned(),
            instance: instance.to_owned(),
        })
    };
    let other = Id::generate().to_string();
    for (keep, expected) in [
        (kept(&other, &instance), EnrolRefusal::Node),
        (kept(&own, &other), EnrolRefusal::Instance),
    ] {
        back.asked.keep = keep;
        assert_eq!(reason(&back.applies(&harness).await), expected);
    }
    back.asked.keep = kept(&own, &instance);
    assert!(waits(&back.applies(&harness).await));
    assert_eq!(usable(&harness, &first.id).await, Ok(()));
    answered(&harness, APPROVE, back.seen()).await;
    let mut certificates = rows(
        &harness,
        "SELECT fingerprint || ' ' || COALESCE(ended_as, 'valid') FROM cluster_certificate",
    )
    .await;
    certificates.sort();
    let mut expected = [(&first, "revoked"), (&back, "valid")]
        .map(|(guest, end)| format!("{} {end}", guest.asked.public_key.fingerprint()));
    expected.sort();
    assert_eq!(certificates, expected);
    let sessions = "SELECT session_issued || ' ' || session_proven FROM cluster_link";
    assert_eq!(rows(&harness, sessions).await, ["500 0"]);
    assert_eq!(
        reason(&first.applies(&harness).await),
        EnrolRefusal::Rejected
    );

    let mut fresh = Guest::new(&harness, "beta").await;
    fresh.asked.keep = kept(&own, &instance);
    assert_eq!(reason(&fresh.applies(&harness).await), EnrolRefusal::Node);
    harness.finish().await;
}

#[tokio::test]
async fn a_node_installed_anew_comes_back_too_and_the_request_tells_that_it_did_not_name_itself() {
    let harness = reachable().await;
    let first = Guest::enrolled(&harness, "alpha").await;
    let pick = json!({ "id": first.id });
    for keep in [
        Some(Kept {
            node: first.id.to_string(),
            instance: harness.instance().to_string(),
        }),
        None,
    ] {
        let named = keep.is_some();
        let mut back = Guest::of(&harness, pick.clone()).await;
        back.asked.keep = keep;
        assert!(waits(&back.applies(&harness).await));
        let card = answered(&harness, GET, pick.clone()).await;
        assert_eq!(card["request"]["keep"], named);
        answered(&harness, APPROVE, back.seen()).await;
        let valid = "SELECT fingerprint FROM cluster_certificate WHERE ended_as IS NULL";
        let fingerprint = back.asked.public_key.fingerprint().to_string();
        assert_eq!(rows(&harness, valid).await, [fingerprint]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_waits_for_its_node_holds_up_nobody_who_needs_the_request() {
    let harness = reachable().await;
    let guest = Guest::new(&harness, "alpha").await;
    let deciding = begin(&harness).await;
    held(&deciding, &guest.id).await.unwrap();
    let decided = async {
        tokio::time::sleep(HELD).await;
        let free = "SELECT (fingerprint IS NULL)::text FROM cluster_admission FOR UPDATE NOWAIT";
        assert_eq!(rows(&harness, free).await, ["true"]);
        commit(deciding).await;
    };
    let (applied, ()) = tokio::join!(guest.applies(&harness), decided);
    assert!(waits(&applied));
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_or_revoked_node_leaves_no_request_that_could_bring_it_back() {
    let harness = reachable().await;
    let guest = Guest::new(&harness, "alpha").await;
    guest.applies(&harness).await;
    let pick = json!({ "id": guest.id });
    let card = answered(&harness, REJECT, pick.clone()).await;
    assert_eq!(card["state"], NodeState::Invited.as_str());
    assert_eq!(
        refused(&harness, REJECT, pick.clone()).await,
        (409, ERROR_REQUEST.to_owned())
    );

    let again = Guest::of(&harness, pick).await;
    let applying = begin(&harness).await;
    assert!(waits(&asks_within(&applying, &harness, &again.asked).await));
    assert!(harness.db().execute_unprepared(STATE_FREE).await.is_err());
    let revoking = harness.call(
        Who::Admin,
        REVOKE,
        json!({ "id": guest.id, "name": "alpha" }),
    );
    let applied = async {
        tokio::time::sleep(HELD).await;
        commit(applying).await;
    };
    let (revoked, ()) = tokio::join!(revoking, applied);
    assert_eq!(revoked.status(), 200, "{revoked:?}");
    for late in [&guest, &again] {
        assert_eq!(
            reason(&late.applies(&harness).await),
            EnrolRefusal::Rejected
        );
        assert_eq!(
            refused(&harness, APPROVE, late.seen()).await,
            (409, ERROR_REQUEST.to_owned())
        );
    }
    assert_eq!(state(&harness, &guest.id).await, NodeState::Revoked);

    let active = Guest::enrolled(&harness, "beta").await;
    let mistyped = json!({ "id": active.id, "name": "alpha" });
    assert_eq!(
        refused(&harness, REVOKE, mistyped).await,
        (422, ERROR_TYPED.to_owned())
    );
    let pick = json!({ "id": active.id });
    let mut certified = Guest::of(&harness, pick.clone()).await;
    certified.asked.public_key = active.asked.public_key.clone();
    assert!(waits(&certified.applies(&harness).await));
    assert_eq!(waiting(&harness).await, ["beta active"]);
    let card = answered(&harness, REJECT, pick.clone()).await;
    assert_eq!(card["state"], NodeState::Active.as_str());
    assert!(waiting(&harness).await.is_empty());
    assert_eq!(
        reason(&certified.applies(&harness).await),
        EnrolRefusal::Rejected
    );
    assert_eq!(usable(&harness, &active.id).await, Ok(()));
    let named = json!({ "id": active.id, "name": "beta" });
    answered(&harness, REVOKE, named).await;
    assert_eq!(
        usable(&harness, &active.id).await,
        Err(ERROR_REVOKED.to_owned())
    );
    assert_eq!(
        reason(&active.applies(&harness).await),
        EnrolRefusal::Rejected
    );
    let mut spent = Guest::of(&harness, pick.clone()).await;
    spent.asked.public_key = active.asked.public_key.clone();
    assert_eq!(
        reason(&spent.applies(&harness).await),
        EnrolRefusal::Rejected
    );
    spent.asked.public_key = NodeKey::generate().unwrap().public_key().clone();
    assert!(waits(&spent.applies(&harness).await));
    let returning = Guest::of(&harness, pick.clone()).await;
    assert!(waits(&returning.applies(&harness).await));
    assert_eq!(waiting(&harness).await, ["beta revoked"]);
    let card = answered(&harness, REJECT, pick).await;
    assert_eq!(card["state"], NodeState::Revoked.as_str());
    assert!(waiting(&harness).await.is_empty());

    let removed = Guest::new(&harness, "gamma").await;
    execute(
        &harness,
        &format!(
            "UPDATE cluster_node SET removed_at = now(), removed_as = 'left' WHERE id = '{}'",
            removed.id
        ),
    )
    .await;
    assert_eq!(
        reason(&removed.applies(&harness).await),
        EnrolRefusal::Rejected
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_node_leaves_the_list_once_no_product_holds_it_and_its_number_never_comes_back() {
    let harness = addressed(Harness::new()).module(&STORE).boot().await;
    let held = |key: &str, count: Option<u64>, blocks: bool| json!({ "id": "store.boxes", "key": key, "count": count, "blocks": blocks });
    let (boxes, labels) = (
        held("store.boxes", Some(2), true),
        held("store.labels", Some(2), false),
    );
    let unknown = held(HELD_UNKNOWN, None, true);
    for (name, shown, blocks) in [
        ("full", json!([boxes, labels]), json!([boxes])),
        ("silent", json!([unknown]), json!([unknown])),
        ("stuck", json!([unknown]), json!([unknown])),
    ] {
        let id = active(&harness, name).await;
        let card = answered(&harness, GET, json!({ "id": id })).await;
        assert_eq!(card["held"], shown);
        let named = json!({ "id": id, "name": name });
        let reply = harness.call(Who::Admin, REMOVE, named.clone()).await;
        assert_eq!(refusal(&reply), (409, ERROR_HELD.to_owned()));
        assert_eq!(reply.error().unwrap().params["held"], blocks);
        assert_eq!(usable(&harness, &id).await, Ok(()));
        answered(&harness, REVOKE, named).await;
    }

    let tx = begin(&harness).await;
    let own = nodes(&harness).local(&tx, "panel").await.unwrap();
    commit(tx).await;
    let card = answered(&harness, GET, json!({ "id": own })).await;
    assert_eq!(card["held"], json!([]));
    let local = json!({ "id": own, "name": "panel" });
    assert_eq!(
        refused(&harness, REMOVE, local).await,
        (409, ERROR_LOCAL.to_owned())
    );

    let guest = Guest::enrolled(&harness, "alpha").await;
    let again = Guest::of(&harness, json!({ "id": guest.id })).await;
    assert!(waits(&again.applies(&harness).await));
    let pick = json!({ "id": guest.id });
    let card = answered(&harness, GET, pick.clone()).await;
    assert_eq!(card["held"], json!([labels]));
    let mistyped = json!({ "id": guest.id, "name": "beta" });
    assert_eq!(
        refused(&harness, REMOVE, mistyped).await,
        (422, ERROR_TYPED.to_owned())
    );
    let named = json!({ "id": guest.id, "name": "alpha" });
    let (_, told) = heard(&harness, REMOVE, named.clone(), EVENT_REMOVED).await;
    assert_eq!(told, std::slice::from_ref(&pick));
    for late in [&guest, &again] {
        assert_eq!(
            reason(&late.applies(&harness).await),
            EnrolRefusal::Rejected
        );
    }
    let gone = (404, ERROR_UNKNOWN.to_owned());
    for (func, params) in [(GET, pick.clone()), (INVITE, pick), (REMOVE, named)] {
        assert_eq!(refused(&harness, func, params).await, gone, "{func}");
    }
    let kept = "SELECT concat_ws(' ', node.state, removed_as, held.ended_as) \
        FROM cluster_node node JOIN cluster_certificate held ON held.node_id = node.id \
        WHERE node.name = 'alpha'";
    assert_eq!(rows(&harness, kept).await, ["revoked revoked revoked"]);
    let next = Guest::new(&harness, "alpha").await;
    assert_ne!(next.id, guest.id);
    harness.finish().await;
}

#[tokio::test]
async fn a_replaced_authority_ends_every_certificate_and_every_request_of_the_former_one() {
    let harness = reachable().await;
    let named = json!({ "name": PANEL });
    assert_eq!(
        refused(&harness, REPLACE, named.clone()).await,
        (409, ERROR_AUTHORITY.to_owned())
    );
    let active = Guest::enrolled(&harness, "alpha").await;
    let waiting = Guest::new(&harness, "beta").await;
    waiting.applies(&harness).await;
    let former = authority(&harness).await;
    assert_eq!(
        refused(&harness, REPLACE, json!({ "name": "alpha" })).await,
        (422, ERROR_INSTALLATION.to_owned())
    );
    assert_eq!(authority(&harness).await.id, former.id);

    let replaced = answered(&harness, REPLACE, named).await;
    let present = authority(&harness).await;
    assert_ne!(present.id, former.id);
    assert_eq!(
        replaced["fingerprint"],
        present.authority.fingerprint().to_string()
    );
    let states =
        "SELECT state || ' ' || (retired_at IS NULL) FROM cluster_authority ORDER BY state";
    assert_eq!(
        rows(&harness, states).await,
        ["current true", "retired false"]
    );
    assert_eq!(
        rows(&harness, "SELECT ended_as FROM cluster_certificate").await,
        ["revoked"]
    );
    for guest in [&active, &waiting] {
        assert_eq!(
            reason(&guest.applies(&harness).await),
            EnrolRefusal::Rejected
        );
    }
    assert_eq!(state(&harness, &waiting.id).await, NodeState::Invited);
    assert!(lost(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_panel_that_was_replaced_places_nothing_and_lets_nobody_in_until_it_takes_over() {
    let harness = reachable().await;
    let alpha = Guest::enrolled(&harness, "alpha").await;
    let gone = Guest::enrolled(&harness, "gone").await;
    let beta = Guest::new(&harness, "beta").await;
    let asked = beta.applies(&harness).await;
    assert!(waits(&asked));
    let gamma = Guest::new(&harness, "gamma").await;
    let local = nodes(&harness)
        .local(&pool(&harness), "panel")
        .await
        .unwrap();
    let named = json!({ "name": "Panel.Example.com" });
    assert_eq!(
        refused(&harness, TAKE_OVER, named.clone()).await,
        (409, ERROR_NOT_REPLACED.to_owned())
    );
    assert!(polled(&harness, PROBLEM_REPLACED).await.is_empty());

    let newer = harness.clock().now().timestamp_millis() + 86_400_000;
    execute(
        &harness,
        &format!("UPDATE cluster_state SET replaced_by = {newer}"),
    )
    .await;
    assert_eq!(
        usable(&harness, &alpha.id).await,
        Err(ERROR_REPLACED.to_owned())
    );
    assert_eq!(usable(&harness, &local).await, Ok(()));
    let raised = polled(&harness, PROBLEM_REPLACED).await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].severity, Severity::Critical);
    assert_eq!(
        refused(&harness, TAKE_OVER, json!({ "name": "alpha" })).await,
        (422, ERROR_INSTALLATION.to_owned())
    );

    let before = registry(&harness).await;
    for (func, params) in [
        (INVITE, json!({ "name": "delta" })),
        (INVITE, json!({ "id": alpha.id })),
        (APPROVE, beta.seen()),
        (REPLACE, named.clone()),
        (REPLACE, json!({ "name": "alpha" })),
    ] {
        let reply = refused(&harness, func, params).await;
        assert_eq!(reply, (409, ERROR_REPLACED.to_owned()), "{func}");
    }
    for guest in [&alpha, &beta, &gamma] {
        assert_eq!(
            reason(&guest.applies(&harness).await),
            EnrolRefusal::Rejected
        );
    }
    let (db, now) = (pool(&harness), harness.clock().now());
    let admission = asked.admission.expect("the admission");
    let stands = standing(&db, &harness.instance(), &admission, now).await;
    assert!(matches!(
        stands.unwrap(),
        Verdict::Refused(EnrolRefusal::Rejected)
    ));
    assert_eq!(registry(&harness).await, before);
    assert_eq!(waiting(&harness).await, ["beta pending"]);
    let card = answered(&harness, REJECT, json!({ "id": beta.id })).await;
    assert_eq!(card["state"], NodeState::Invited.as_str());
    let revoked = json!({ "id": gone.id, "name": "gone" });
    let card = answered(&harness, REVOKE, revoked).await;
    assert_eq!(card["state"], NodeState::Revoked.as_str());

    let taken = answered(&harness, TAKE_OVER, named).await;
    assert_eq!(taken, json!({ "term": newer + 1, "doubted": 4 }));
    assert!(polled(&harness, PROBLEM_REPLACED).await.is_empty());
    assert!(nodes(&harness).restored_at(&db).await.unwrap().is_some());
    assert_eq!(
        usable(&harness, &alpha.id).await,
        Err(ERROR_DOUBT.to_owned())
    );
    answered(&harness, CONFIRM, json!({ "id": alpha.id })).await;
    assert_eq!(usable(&harness, &alpha.id).await, Ok(()));
    let gamma = Guest::of(&harness, json!({ "id": gamma.id })).await;
    assert!(waits(&gamma.applies(&harness).await));
    answered(&harness, APPROVE, gamma.seen()).await;
    assert_eq!(usable(&harness, &gamma.id).await, Ok(()));
    harness.finish().await;
}

#[tokio::test]
async fn the_nodes_are_an_affair_of_administrators_alone() {
    let harness = reachable().await;
    let guest = Guest::enrolled(&harness, "alpha").await;
    let names: Vec<&str> = harness
        .registry()
        .functions()
        .map(|function| function.name())
        .filter(|name| name.starts_with("cluster."))
        .collect();
    assert_eq!(names.len(), FUNCTIONS.len());
    let params = json!({
        "id": guest.id,
        "name": "alpha",
        "fingerprint": guest.asked.public_key.fingerprint().to_string(),
    });
    for name in FUNCTIONS {
        assert!(names.contains(&name), "{name}");
        for who in [Who::Guest, Who::A1, Who::Reseller] {
            let reply = harness.call(who, name, params.clone()).await;
            assert!(
                matches!(reply.status(), 401 | 403 | 404),
                "{who} {name}: {reply:?}"
            );
        }
    }
    assert_eq!(usable(&harness, &guest.id).await, Ok(()));
    harness.finish().await;
}
