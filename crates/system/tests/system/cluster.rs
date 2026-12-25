use std::time::Duration;

use keel_link::pki::{Fingerprint, NodeKey};
use keel_sdk::chrono::{DateTime, TimeDelta, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::{Endpoint, SecretCipher};
use keel_sdk::types::ErrorCode;
use keel_system::cluster::api::{
    ClusterNodes, Doubt, ERROR_DOUBT, ERROR_NAME, ERROR_PENDING, ERROR_REVOKED, ERROR_UNKNOWN,
    NodeKind, NodeMode, NodeState,
};
use keel_system::cluster::{
    Authorities, BACKUP, BACKUP_FILE, ClusterConfig, Current, ERROR_AUTHORITY, ERROR_COPIED,
    ERROR_KEY, ERROR_LOCAL, ERROR_TRANSACTION, MODULE, PORT, PROBLEM_LOST, Registry, RolledBack,
    approve, confirm, create, revoke, rolled_back,
};
use keel_system::notify::api::{ProblemSource, Raise, Severity};
use keel_testkit::{Builder, Harness, Key, tokio};

const HELD: Duration = Duration::from_millis(100);

fn composed(builder: Builder) -> Builder {
    builder
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&MODULE)
}

async fn installation() -> Harness {
    composed(Harness::new()).boot().await
}

async fn started_again(harness: Harness, key: Option<Key>) -> Harness {
    let (own, instance) = (harness.key().clone(), harness.instance());
    composed(Harness::new().database(harness.stop().await))
        .key(key.unwrap_or(own))
        .instance(instance)
        .boot()
        .await
}

fn service<T: ?Sized + Send + Sync + 'static>(harness: &Harness) -> Arc<T> {
    harness.registry().services().get::<T>().expect("a service")
}

fn nodes(harness: &Harness) -> Arc<dyn ClusterNodes> {
    service::<dyn ClusterNodes>(harness)
}

fn authorities(harness: &Harness) -> Authorities {
    Authorities::new(service::<dyn SecretCipher>(harness), harness.instance())
}

fn pool(harness: &Harness) -> Db {
    Db::from_connection(harness.db().clone())
}

async fn begin(harness: &Harness) -> Db {
    Db::from_transaction(harness.db().begin().await.expect("a transaction"))
}

async fn commit(tx: Db) {
    tx.into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the commit");
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn rows(harness: &Harness, sql: &str) -> Vec<String> {
    harness.database().rows(sql).await
}

async fn authority(harness: &Harness) -> Current {
    let tx = begin(harness).await;
    let current = authorities(harness)
        .ensure(&tx, harness.clock().now())
        .await
        .expect("an authority");
    commit(tx).await;
    current
}

async fn invited(harness: &Harness, name: &str) -> Id {
    let tx = begin(harness).await;
    let id = create(&tx, name, &Id::ROOT_ACCOUNT, harness.clock().now())
        .await
        .expect("a node");
    commit(tx).await;
    id
}

async fn approved(harness: &Harness, id: &Id, key: &NodeKey) -> Result<String> {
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

async fn usable(harness: &Harness, id: &Id) -> Result<(), String> {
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
    let source = harness
        .registry()
        .contributions()
        .of::<ProblemSource>()
        .find(|source| source.id() == PROBLEM_LOST)
        .expect("the source of the lost authority")
        .clone();
    source.poll(pool(harness)).await.expect("the poll")
}

#[tokio::test]
async fn a_panel_without_nodes_offers_no_function_no_endpoint_and_no_authority() {
    let harness = installation().await;
    let registry = harness.registry();
    assert!(
        !registry
            .functions()
            .any(|function| function.name().starts_with("cluster."))
    );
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
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM cluster_authority").await,
        ["0"]
    );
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
        if counted {
            nodes(&harness)
                .local(&pool(&harness), "panel")
                .await
                .unwrap();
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
async fn a_restore_cut_off_before_its_hook_is_finished_by_the_next_start_and_only_once() {
    let harness = installation().await;
    let panel = nodes(&harness)
        .local(&pool(&harness), "panel")
        .await
        .unwrap();
    let restored =
        async |harness: &Harness| nodes(harness).restored_at(&pool(harness)).await.unwrap();
    let term = async |harness: &Harness| written(harness).await["term"].as_i64().unwrap();
    let harness = started_again(harness, None).await;
    assert_eq!(restored(&harness).await, None);
    let harness = loaded_and_cut_off(harness).await;
    assert!(restored(&harness).await.is_some());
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
