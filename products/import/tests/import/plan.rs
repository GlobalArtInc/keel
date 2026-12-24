use keel::prelude::*;
use keel::types::TaskState;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{
    NAMESERVER, Source, Tar, add, boot, boot_dns, boot_without_secondary, data, execute, put,
    refusal, rows, table, wait,
};

const ARCHIVE: &str = "old.tar";
const SECOND: &str = "new.tar";

pub(crate) async fn planned(harness: &Harness, source: &Source, parts: Value) -> Vec<Value> {
    put(harness, ARCHIVE, &source.archive()).await;
    let (state, detail) = add(harness, json!({ "name": ARCHIVE, "parts": parts })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    plan(harness).await
}

pub(crate) async fn plan(harness: &Harness) -> Vec<Value> {
    rows(
        harness,
        "SELECT id, object_id, kind, name, planned_name, action, severity, changes, position \
         FROM import_plan ORDER BY position",
    )
    .await
}

pub(crate) async fn refreshed(harness: &Harness) {
    let source = rows(harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned();
    let again = harness
        .call(
            Who::Admin,
            "import.plan.refresh",
            json!({ "source": source }),
        )
        .await;
    let task: Id = data(&again)["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid");
    assert_eq!(wait(harness, task).await, TaskState::Done);
}

pub(crate) fn row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["name"] == json!(name))
        .unwrap_or_else(|| panic!("no row {name} in {rows:?}"))
}

pub(crate) fn keys(row: &Value) -> Vec<String> {
    row["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .map(|change| change["key"].as_str().expect("a key").to_owned())
        .collect()
}

pub(crate) fn param_of(row: &Value, key: &str, name: &str) -> Value {
    row["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|change| change["key"] == json!(key))
        .unwrap_or_else(|| panic!("no change {key} in {row}"))["params"][name]
        .clone()
}

pub(crate) fn has(row: &Value, key: &str) -> bool {
    keys(row).iter().any(|found| found == key)
}

pub(crate) fn severity_of(row: &Value, key: &str) -> String {
    row["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|change| change["key"] == json!(key))
        .unwrap_or_else(|| panic!("no change {key} in {row}"))["severity"]
        .as_str()
        .expect("a severity")
        .to_owned()
}

pub(crate) fn outline(rows: &[Value]) -> Vec<(String, String, String)> {
    rows.iter()
        .map(|row| {
            (
                row["kind"].as_str().expect("a kind").to_owned(),
                row["name"].as_str().expect("a name").to_owned(),
                row["action"].as_str().expect("an action").to_owned(),
            )
        })
        .collect()
}

pub(crate) fn triple(kind: &str, name: &str, action: &str) -> (String, String, String) {
    (kind.to_owned(), name.to_owned(), action.to_owned())
}

pub(crate) async fn zone_row(harness: &Harness, name: &str) -> String {
    let id = Id::generate().to_string();
    let account = harness.fixtures().accounts.a1;
    execute(
        harness,
        &format!(
            "INSERT INTO dns_zone (id, account_id, name, serial, refresh, retry, expire, minimum, \
             state, created_at, updated_at) VALUES ('{id}', '{account}', '{name}', 1, 10800, 3600, \
             604800, 3600, 'active', now(), now())"
        ),
    )
    .await;
    id
}

pub(crate) async fn replica_row(harness: &Harness, name: &str) -> String {
    let primary = Id::generate().to_string();
    let id = Id::generate().to_string();
    execute(
        harness,
        &format!(
            "INSERT INTO dns_primary (id, label, addresses, created_at, updated_at) \
             VALUES ('{primary}', 'manual', ARRAY['198.51.100.1'], now(), now())"
        ),
    )
    .await;
    execute(
        harness,
        &format!(
            "INSERT INTO dns_replica (id, primary_id, name, state, created_at, updated_at) \
             VALUES ('{id}', '{primary}', '{name}', 'active', now(), now())"
        ),
    )
    .await;
    id
}

pub(crate) async fn principal_row(harness: &Harness, login: &str) -> String {
    let created = harness
        .call(
            Who::Admin,
            "keel.principal.create",
            json!({ "login": login, "level": "user", "account": harness.fixtures().accounts.a1 }),
        )
        .await;
    data(&created)["id"].as_str().expect("an id").to_owned()
}

pub(crate) fn full() -> Source {
    let mut source = Source::hosting();
    source.parts = vec!["dns", "users"];
    source
}

pub(crate) fn users_only(users: Value, domains: Value) -> Source {
    let mut source = full();
    source.users = users.as_array().expect("users").clone();
    source.domains = domains.as_array().expect("domains").clone();
    source.pdns_domains = source
        .domains
        .iter()
        .map(|domain| json!([domain[0], domain[1], "MASTER", null]))
        .collect();
    source.records = Vec::new();
    source
}

#[tokio::test]
async fn each_flavour_plans_every_zone_with_its_owner() {
    for flavour in ["hosting", "dns"] {
        let harness = boot_dns(NAMESERVER).await;
        let mut source = full();
        source.flavour = flavour;
        let found = planned(&harness, &source, json!(["dns"])).await;
        assert_eq!(
            outline(&found),
            [
                triple("zone", "example.net", "create"),
                triple("zone", "example.org", "create"),
                triple("record", "ptr.example.org PTR", "not_carried"),
                triple("replica", "replica.example", "create"),
                triple("user", "admin", "not_carried"),
                triple("user", "alice", "create"),
                triple("user", "bob", "create"),
            ],
            "{flavour}"
        );
        let zone = row(&found, "example.org");
        assert_eq!(zone["planned_name"], json!("example.org"));
        assert!(!has(zone, "import.plan.zone.root_owner"), "{zone}");
        assert!(has(zone, "import.plan.zone.nameservers"), "{zone}");
        assert!(!has(zone, "import.zone.apex_ns_replaced"), "{zone}");
        assert_eq!(
            param_of(zone, "import.plan.zone.nameservers", "old"),
            json!("ns1.example.org")
        );
        assert_eq!(
            param_of(zone, "import.plan.zone.nameservers", "new"),
            json!("ns1.example.net")
        );
        assert!(!has(
            row(&found, "example.net"),
            "import.plan.zone.owner_refused"
        ));
        assert_eq!(row(&found, "alice")["planned_name"], json!("alice"));
        assert!(has(row(&found, "alice"), "import.plan.password.new"));
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_zone_that_exists_is_blocked_until_skipped() {
    let harness = boot_dns(NAMESERVER).await;
    zone_row(&harness, "example.org").await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let zone = row(&found, "example.org");
    assert_eq!(zone["action"], json!("blocked"));
    assert_eq!(zone["planned_name"], Value::Null);
    assert_eq!(severity_of(zone, "import.plan.zone.exists"), "blocker");
    assert_eq!(row(&found, "example.net")["action"], json!("create"));

    let id = zone["object_id"].as_str().expect("an id");
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [id], "choice": "skip" }),
            )
            .await,
    );
    let found = plan(&harness).await;
    let zone = row(&found, "example.org");
    assert_eq!(zone["action"], json!("skipped"));
    assert_eq!(zone["severity"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn a_taken_login_gets_the_first_free_suffix_and_keeps_it() {
    let harness = boot_dns(NAMESERVER).await;
    principal_row(&harness, "a1-1").await;
    let source = users_only(
        json!([
            [1, "a1", "on", 16, "One", "x"],
            [2, "other", "on", 16, "Two", "x"]
        ]),
        json!([]),
    );
    let first = planned(&harness, &source, json!(["users"])).await;
    let user = row(&first, "a1");
    assert_eq!(user["planned_name"], json!("a1-2"));
    assert_eq!(severity_of(user, "import.plan.login.taken"), "warning");
    assert_eq!(row(&first, "other")["planned_name"], json!("other"));

    refreshed(&harness).await;
    assert_eq!(plan(&harness).await, first);
    harness.finish().await;
}

#[tokio::test]
async fn a_chosen_login_that_is_taken_is_refused() {
    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;
    let bob = row(&found, "bob")["object_id"]
        .as_str()
        .expect("an id")
        .to_owned();

    let refused = harness
        .call(
            Who::Admin,
            "import.object.rename",
            json!({ "id": bob, "login": "A1" }),
        )
        .await;
    let (key, params, _) = refusal(&refused);
    assert_eq!(key, "import.plan.login.chosen_taken");
    assert_eq!(params["login"], json!("A1"));
    assert_eq!(
        rows(
            &harness,
            "SELECT choice, target_name FROM import_object WHERE kind = 'user' AND name = 'bob'"
        )
        .await,
        [json!({ "choice": "import", "target_name": null })]
    );

    data(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": bob, "login": "robert" }),
            )
            .await,
    );
    let found = plan(&harness).await;
    assert_eq!(row(&found, "bob")["planned_name"], json!("robert"));
    assert_eq!(row(&found, "bob")["action"], json!("create"));
    assert!(!has(row(&found, "bob"), "import.plan.login.taken"));

    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [bob], "choice": "import" }),
            )
            .await,
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT choice, target_name FROM import_object WHERE kind = 'user' AND name = 'bob'"
        )
        .await,
        [json!({ "choice": "import", "target_name": null })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn two_users_that_differ_by_case_get_two_logins() {
    let harness = boot_dns(NAMESERVER).await;
    let source = users_only(
        json!([
            [1, "Zed", "on", 16, "One", "x"],
            [2, "zed", "on", 16, "Two", "x"]
        ]),
        json!([]),
    );
    let found = planned(&harness, &source, json!(["users"])).await;
    assert_eq!(row(&found, "Zed")["planned_name"], json!("Zed"));
    assert_eq!(row(&found, "zed")["planned_name"], json!("zed-1"));
    assert!(has(row(&found, "zed"), "import.plan.login.taken"));
    harness.finish().await;
}

#[tokio::test]
async fn zones_of_a_skipped_user_are_blocked() {
    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let alice = row(&found, "alice")["object_id"]
        .as_str()
        .expect("an id")
        .to_owned();
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [alice], "choice": "skip" }),
            )
            .await,
    );
    let found = plan(&harness).await;
    assert_eq!(row(&found, "alice")["action"], json!("skipped"));
    let zone = row(&found, "example.org");
    assert_eq!(zone["action"], json!("blocked"));
    assert_eq!(
        severity_of(zone, "import.plan.zone.owner_refused"),
        "blocker"
    );
    assert_eq!(
        param_of(zone, "import.plan.zone.owner_refused", "owner"),
        json!("alice")
    );
    assert_eq!(row(&found, "example.net")["action"], json!("create"));
    assert_eq!(row(&found, "replica.example")["action"], json!("create"));
    harness.finish().await;
}

#[tokio::test]
async fn zones_of_an_administrator_go_to_the_main_account() {
    let harness = boot_dns(NAMESERVER).await;
    let mut source = full();
    source
        .domains
        .push(json!([4, "admin.example", "admin.example", 1, "master"]));
    source
        .pdns_domains
        .push(json!([5, "admin.example", "MASTER", null]));
    let found = planned(&harness, &source, json!(["dns"])).await;
    let zone = row(&found, "admin.example");
    assert_eq!(zone["action"], json!("create"));
    assert_eq!(severity_of(zone, "import.plan.zone.root_owner"), "info");
    assert_eq!(row(&found, "admin")["action"], json!("not_carried"));
    assert!(has(row(&found, "admin"), "import.plan.user.administrator"));
    harness.finish().await;
}

#[tokio::test]
async fn zones_of_a_user_row_that_was_left_out_go_to_the_main_account() {
    let harness = boot_dns(NAMESERVER).await;
    let mut source = full();
    source
        .users
        .push(json!([4, null, "on", 16, "Nobody", "SECRET-passwd-x"]));
    source
        .domains
        .push(json!([4, "nobody.example", "nobody.example", 4, "master"]));
    source
        .pdns_domains
        .push(json!([5, "nobody.example", "MASTER", null]));
    let found = planned(&harness, &source, json!(["dns", "users"])).await;
    let zone = row(&found, "nobody.example");
    assert_eq!(zone["action"], json!("create"));
    assert_eq!(severity_of(zone, "import.plan.zone.root_owner"), "info");
    harness.finish().await;
}

#[tokio::test]
async fn localhost_as_nameserver_blocks_every_zone() {
    let harness = boot_dns("localhost").await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    for name in ["example.org", "example.net"] {
        let zone = row(&found, name);
        assert_eq!(zone["action"], json!("blocked"), "{name}");
        assert_eq!(
            severity_of(zone, "import.plan.zone.nameserver_unset"),
            "blocker"
        );
    }
    assert_eq!(row(&found, "replica.example")["action"], json!("create"));
    let texts = harness
        .registry()
        .services()
        .get::<dyn keel::sdk::system::Texts>()
        .expect("the kernel provides the texts");
    assert_eq!(
        texts
            .text("en", "import.plan.zone.nameserver_unset", &json!({}))
            .as_deref(),
        Some("Set the name servers of the zones first: Zones → Settings.")
    );
    harness.finish().await;
}

#[tokio::test]
async fn dns_alone_carries_only_the_users_it_needs() {
    let harness = boot_dns(NAMESERVER).await;
    let mut tar = Tar::default();
    tar.file(
        "panel/users.json",
        &table(
            &["id", "name", "level", "parent"],
            json!([
                [1, "boss", 16, null],
                [2, "worker", 16, 1],
                [3, "idle", 16, null]
            ]),
        ),
    );
    tar.file(
        "panel/domain.json",
        &table(
            &["id", "name", "name_idn", "users", "dtype"],
            json!([[1, "work.example", "work.example", 2, "master"]]),
        ),
    );
    tar.file(
        "dns/pdns/domains.json",
        &table(
            &["id", "name", "type", "master"],
            json!([[1, "work.example", "MASTER", null]]),
        ),
    );
    tar.file(
        "dns/pdns/records.json",
        &table(&["domain_id", "name", "type", "content"], json!([])),
    );
    put(&harness, ARCHIVE, &tar.finish(&["dns", "users"])).await;
    let (state, detail) = add(&harness, json!({ "name": ARCHIVE, "parts": ["dns"] })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let found = plan(&harness).await;
    assert_eq!(row(&found, "boss")["action"], json!("create"));
    assert_eq!(row(&found, "worker")["action"], json!("create"));
    assert_eq!(row(&found, "idle")["action"], json!("not_carried"));
    assert!(has(row(&found, "idle"), "import.plan.user.owns_nothing"));

    execute(
        &harness,
        "UPDATE import_snapshot SET options = '{\"parts\":[\"dns\",\"users\"],\"logins\":\"new_password\"}'",
    )
    .await;
    refreshed(&harness).await;
    assert_eq!(
        row(&plan(&harness).await, "idle")["action"],
        json!("create")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_second_archive_marks_unchanged_updated_and_gone() {
    let harness = boot_dns(NAMESERVER).await;
    let first = planned(&harness, &full(), json!(["dns"])).await;
    let org = zone_row(&harness, "example.org").await;
    let net = zone_row(&harness, "example.net").await;
    execute(
        &harness,
        &format!(
            "UPDATE import_object SET target_id = '{org}', applied_digest = digest \
             WHERE kind = 'zone' AND name = 'example.org'"
        ),
    )
    .await;
    execute(
        &harness,
        &format!(
            "UPDATE import_object SET target_id = '{net}', applied_digest = 'older' \
             WHERE kind = 'zone' AND name = 'example.net'"
        ),
    )
    .await;
    assert_eq!(row(&first, "example.org")["action"], json!("create"));

    let mut second = full();
    second.domains.truncate(2);
    second.pdns_domains.remove(2);
    put(&harness, SECOND, &second.archive()).await;
    let (state, detail) = add(&harness, json!({ "name": SECOND, "parts": ["dns"] })).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let found = plan(&harness).await;
    assert_eq!(row(&found, "example.org")["action"], json!("unchanged"));
    assert_eq!(
        row(&found, "example.org")["planned_name"],
        json!("example.org")
    );
    assert_eq!(row(&found, "example.net")["action"], json!("update"));
    assert_eq!(row(&found, "replica.example")["action"], json!("gone"));

    refreshed(&harness).await;
    assert_eq!(plan(&harness).await, found);
    harness.finish().await;
}

#[tokio::test]
async fn an_installation_without_dns_carries_no_zones() {
    let harness = boot().await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    for name in ["example.org", "example.net"] {
        assert_eq!(row(&found, name)["action"], json!("not_carried"), "{name}");
        assert!(has(row(&found, name), "import.plan.no_dns"));
    }
    assert_eq!(
        row(&found, "replica.example")["action"],
        json!("not_carried")
    );
    assert_eq!(row(&found, "alice")["action"], json!("not_carried"));
    harness.finish().await;
}

#[tokio::test]
async fn without_the_secondary_feature_replicas_are_not_carried() {
    let harness = boot_without_secondary().await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let replica = row(&found, "replica.example");
    assert_eq!(replica["action"], json!("not_carried"));
    assert!(has(replica, "import.plan.no_secondary"));
    assert_eq!(row(&found, "example.org")["action"], json!("create"));
    harness.finish().await;

    let harness = boot_dns(NAMESERVER).await;
    replica_row(&harness, "replica.example").await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let replica = row(&found, "replica.example");
    assert_eq!(replica["action"], json!("blocked"));
    assert!(has(replica, "import.plan.replica.exists"));
    assert!(has(replica, "import.plan.replica.root_owner"));
    harness.finish().await;
}

#[tokio::test]
async fn a_record_that_is_not_carried_has_a_row_of_its_own() {
    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let zone = row(&found, "example.org");
    let record = row(&found, "ptr.example.org PTR");
    let id = zone["object_id"].as_str().expect("an id");
    assert_eq!(record["kind"], json!("record"));
    assert_eq!(record["action"], json!("not_carried"));
    assert_eq!(record["severity"], json!("warning"));
    assert_eq!(record["object_id"], json!(id));
    assert!(
        record["id"]
            .as_str()
            .expect("an id")
            .starts_with(&format!("{id}."))
    );
    assert_eq!(record["changes"][0]["record"]["type"], json!("PTR"));
    assert_eq!(
        record["changes"][0]["record"]["value"],
        json!("www.example.org")
    );
    assert!(!has(zone, "import.zone.record_type_unsupported"));
    let at = found
        .iter()
        .position(|row| row["id"] == zone["id"])
        .expect("the zone");
    assert_eq!(found[at + 1]["id"], record["id"]);

    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [id], "choice": "skip" }),
            )
            .await,
    );
    let found = plan(&harness).await;
    let record = row(&found, "ptr.example.org PTR");
    assert_eq!(record["action"], json!("skipped"));
    assert_eq!(record["severity"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn the_plan_writes_nothing_outside_its_own_tables() {
    let harness = boot_dns(NAMESERVER).await;
    zone_row(&harness, "example.net").await;
    principal_row(&harness, "alice").await;
    let counts = || async {
        rows(
            &harness,
            "SELECT relname, (xpath('/row/c/text()', query_to_xml('SELECT count(*) AS c FROM ' \
             || quote_ident(relname), false, true, '')))[1]::text AS count \
             FROM pg_class WHERE relkind = 'r' AND relnamespace = current_schema()::regnamespace \
             AND relname NOT LIKE 'import\\_%' AND relname !~ '(audit|task|outbox|event|idempotency)' \
             ORDER BY relname",
        )
        .await
    };
    let before = counts().await;
    assert!(before.len() > 10, "{before:?}");
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;
    let alice = row(&found, "alice")["object_id"]
        .as_str()
        .expect("an id")
        .to_owned();
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": alice, "login": "alice-new" }),
            )
            .await,
    );
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [alice], "choice": "skip" }),
            )
            .await,
    );
    assert_eq!(counts().await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_signed_zone_carries_the_warning() {
    let harness = boot_dns(NAMESERVER).await;
    let mut source = full();
    source.extra.push((
        "dns/pdns/signed.json".to_owned(),
        table(
            &["domain_id", "cryptokeys", "domainmetadata"],
            json!([[1, 2, 0], [2, 0, 3]]),
        ),
    ));
    source.extra.push((
        "panel/core_dnssec_domain.json".to_owned(),
        table(&["name"], json!([["replica.example"], ["EXAMPLE.net"]])),
    ));
    let found = planned(&harness, &source, json!(["dns"])).await;
    assert_eq!(
        severity_of(row(&found, "example.org"), "import.zone.signed"),
        "warning"
    );
    assert_eq!(
        severity_of(row(&found, "example.net"), "import.zone.signed"),
        "warning"
    );
    assert!(!has(row(&found, "replica.example"), "import.zone.signed"));
    harness.finish().await;

    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    assert!(!has(row(&found, "example.org"), "import.zone.signed"));
    harness.finish().await;
}

#[tokio::test]
async fn choose_and_rename_are_refused_for_gone_rows_and_records() {
    let harness = boot_dns(NAMESERVER).await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let mut second = full();
    second.domains.truncate(2);
    second.pdns_domains.remove(2);
    put(&harness, SECOND, &second.archive()).await;
    let (state, detail) = add(
        &harness,
        json!({ "name": SECOND, "parts": ["dns", "users"] }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let found = plan(&harness).await;
    let gone = row(&found, "replica.example");
    assert_eq!(gone["action"], json!("gone"));
    let record = row(&found, "ptr.example.org PTR");
    let zone = row(&found, "example.org");
    let admin = row(&found, "admin");
    let skipped = row(&found, "bob");
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [skipped["object_id"]], "choice": "skip" }),
            )
            .await,
    );
    let cases = [
        (
            "import.object.choose",
            json!({ "ids": [gone["id"]], "choice": "skip" }),
            "import.error.row_is_gone",
        ),
        (
            "import.object.choose",
            json!({ "ids": [record["id"]], "choice": "skip" }),
            "import.error.row_is_record",
        ),
        (
            "import.object.rename",
            json!({ "id": gone["id"], "login": "x" }),
            "import.error.row_is_gone",
        ),
        (
            "import.object.rename",
            json!({ "id": record["id"], "login": "x" }),
            "import.error.row_is_record",
        ),
        (
            "import.object.rename",
            json!({ "id": zone["id"], "login": "x" }),
            "import.error.rename_users_only",
        ),
        (
            "import.object.rename",
            json!({ "id": admin["id"], "login": "x" }),
            "import.error.rename_not_carried",
        ),
        (
            "import.object.rename",
            json!({ "id": skipped["object_id"], "login": "x" }),
            "import.error.rename_skipped",
        ),
    ];
    for (function, params, expected) in cases {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let (key, _, whole) = refusal(&reply);
        assert_eq!(key, expected, "{function} {params}: {whole}");
    }
    harness.finish().await;
}

#[tokio::test]
#[ignore = "a measurement; run with --release and --ignored"]
async fn a_plan_of_twenty_thousand_zones_is_fast() {
    let count = |name: &str, default: u32| -> u32 {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let zones = count("PLAN_ZONES", 20_000);
    let users = count("PLAN_USERS", 2_000);
    let existing = count("PLAN_EXISTING", 0);
    let harness = boot_dns(NAMESERVER).await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let big = rows(&harness, "SELECT id FROM import_source").await[0]["id"]
        .as_str()
        .expect("a source")
        .to_owned();
    execute(&harness, "DELETE FROM import_object").await;
    execute(
        &harness,
        &format!(
            "INSERT INTO import_object (id, source_id, snapshot_id, kind, source_key, name, position, payload, digest, updated_at) \
             SELECT md5('u' || n), s.source_id, s.id, 'user', 'user:u' || n, 'u' || n, '3u' || n || chr(1) || md5('u' || n), \
             jsonb_build_object('name', 'u' || n, 'level', 16, 'active', true), md5('d' || n), now() \
             FROM generate_series(1, {users}) n, (SELECT id, source_id FROM import_snapshot LIMIT 1) s"
        ),
    )
    .await;
    execute(
        &harness,
        &format!(
            "INSERT INTO import_object (id, source_id, snapshot_id, kind, source_key, parent_key, name, records, position, payload, digest, updated_at) \
             SELECT md5('z' || n), s.source_id, s.id, 'zone', 'zone:z' || n || '.example', 'user:u' || (n % {users} + 1), \
             'z' || n || '.example', 20, '1z' || n || '.example' || chr(1) || md5('z' || n), \
             jsonb_build_object('name', 'z' || n || '.example', 'nameservers', jsonb_build_array('ns1.old.example'), \
             'records', (SELECT jsonb_agg(jsonb_build_object('name', 'r' || i, 'type', 'A', 'value', '192.0.2.' || i)) \
             FROM generate_series(1, 20) i)), md5('d' || n), now() \
             FROM generate_series(1, {zones}) n, (SELECT id, source_id FROM import_snapshot LIMIT 1) s"
        ),
    )
    .await;
    let account = harness.fixtures().accounts.a1;
    execute(
        &harness,
        &format!(
            "INSERT INTO dns_zone (id, account_id, name, serial, refresh, retry, expire, minimum, \
             state, created_at, updated_at) \
             SELECT md5('e' || n), '{account}', 'e' || n || '.example', 1, 10800, 3600, 604800, 3600, \
             'active', now(), now() FROM generate_series(1, {existing}) n"
        ),
    )
    .await;
    execute(
        &harness,
        "INSERT INTO import_source (id, source_key, flavour, label, created_at) \
         VALUES ('small', '0000000000000001', 'hosting', 'small', now())",
    )
    .await;
    execute(
        &harness,
        "INSERT INTO import_snapshot (id, source_id, file, sha256, size, read_at, parts, options, state, created_at) \
         VALUES ('small-snap', 'small', 'small.tar', repeat('0', 64), 1, now(), ARRAY['dns'], '{}', 'ready', now())",
    )
    .await;
    execute(
        &harness,
        "INSERT INTO import_object (id, source_id, snapshot_id, kind, source_key, name, position, payload, digest, updated_at) \
         SELECT 'small' || n, 'small', 'small-snap', 'zone', 'zone:s' || n, 's' || n, '1s' || n || chr(1) || n, \
         jsonb_build_object('name', 's' || n), 'd', now() FROM generate_series(1, 10) n",
    )
    .await;
    execute(&harness, "ANALYZE import_object").await;
    let started = std::time::Instant::now();
    refreshed(&harness).await;
    let refresh = started.elapsed();
    let timed = |label: &'static str, started: std::time::Instant| {
        println!(
            "PLAN-MEASURE {label} seconds={:.3}",
            started.elapsed().as_secs_f64()
        );
    };
    let started = std::time::Instant::now();
    let small = data(
        &harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "scope": { "source_id": "small" }, "pageSize": 200 }),
            )
            .await,
    )
    .clone();
    timed("list-small-source", started);
    assert_eq!(small["total"], json!(10));
    let started = std::time::Instant::now();
    let first = data(
        &harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "scope": { "source_id": big }, "pageSize": 200 }),
            )
            .await,
    )
    .clone();
    timed("list-big-source-first-page", started);
    let started = std::time::Instant::now();
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.list",
                json!({ "scope": { "source_id": big }, "pageSize": 200, "page": 50 }),
            )
            .await,
    );
    timed("list-big-source-page-50", started);
    let id = first["data"][0]["objectId"]
        .as_str()
        .expect("an id")
        .to_owned();
    let started = std::time::Instant::now();
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [id], "choice": "skip" }),
            )
            .await,
    );
    timed("choose-one-row", started);
    println!(
        "PLAN-MEASURE zones={zones} users={users} existing={existing} refresh seconds={:.3}",
        refresh.as_secs_f64()
    );
    harness.finish().await;
}
