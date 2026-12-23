use std::time::Duration;

use keel::prelude::*;
use keel::types::TaskState;
use keel_testkit::{Harness, Who, tokio};

use crate::plan::{
    full, has, param_of, plan, planned, principal_row, refreshed, row, severity_of, users_only,
};
use crate::support::{
    NAMESERVER, Source, Tar, add, boot_dns, data, execute, put, refusal, rows, table, wait,
};

const ARCHIVE: &str = "rules.tar";
const SECOND: &str = "second.tar";
const KEY: &str = "0123456789abcdef";

fn tree(users: Value, domains: Value) -> Vec<u8> {
    let mut tar = Tar::default();
    tar.file(
        "panel/users.json",
        &table(&["id", "name", "level", "parent"], users),
    );
    let pdns: Vec<Value> = domains
        .as_array()
        .expect("domains")
        .iter()
        .map(|domain| json!([domain[0], domain[1], "MASTER", null]))
        .collect();
    tar.file(
        "panel/domain.json",
        &table(&["id", "name", "name_idn", "users", "dtype"], domains),
    );
    tar.file(
        "dns/pdns/domains.json",
        &table(&["id", "name", "type", "master"], Value::Array(pdns)),
    );
    tar.file(
        "dns/pdns/records.json",
        &table(&["domain_id", "name", "type", "content"], json!([])),
    );
    tar.finish(&["dns", "users"])
}

async fn added(harness: &Harness, bytes: &[u8], params: Value) -> Vec<Value> {
    put(harness, ARCHIVE, bytes).await;
    let mut params = params;
    params["name"] = json!(ARCHIVE);
    let (state, detail) = add(harness, params).await;
    assert_eq!(state, TaskState::Done, "{detail}");
    plan(harness).await
}

fn id_of(found: &[Value], name: &str) -> String {
    row(found, name)["object_id"]
        .as_str()
        .expect("an id")
        .to_owned()
}

async fn choose(harness: &Harness, id: &str, choice: &str) {
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.choose",
                json!({ "ids": [id], "choice": choice }),
            )
            .await,
    );
}

async fn apply(harness: &Harness, name: &str, principal: &str, digest: &str) {
    execute(
        harness,
        &format!(
            "UPDATE import_object SET target_id = '{principal}', applied_digest = {digest}, \
             state = 'applied' WHERE kind = 'user' AND name = '{name}'"
        ),
    )
    .await;
}

async fn stored_action(harness: &Harness, name: &str) -> Value {
    rows(
        harness,
        &format!("SELECT action FROM import_object WHERE kind = 'user' AND name = '{name}'"),
    )
    .await[0]["action"]
        .clone()
}

#[tokio::test]
async fn a_user_whose_parent_is_refused_is_blocked_and_the_name_is_shown_safely() {
    let harness = boot_dns(NAMESERVER).await;
    let found = added(
        &harness,
        &tree(
            json!([[1, "bo\u{202e}ss", 16, null], [2, "worker", 16, 1]]),
            json!([]),
        ),
        json!({ "parts": ["users"] }),
    )
    .await;
    assert_eq!(row(&found, "worker")["action"], json!("create"));
    let boss = id_of(&found, "bo\u{202e}ss");
    choose(&harness, &boss, "skip").await;
    let found = plan(&harness).await;
    let worker = row(&found, "worker");
    assert_eq!(worker["action"], json!("blocked"));
    assert_eq!(severity_of(worker, "import.plan.parent_refused"), "blocker");
    assert_eq!(
        param_of(worker, "import.plan.parent_refused", "parent"),
        json!("bo?ss")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_login_that_does_not_fit_is_a_blocker_and_a_rename_fixes_it() {
    let harness = boot_dns(NAMESERVER).await;
    let long = "x".repeat(65);
    let found = added(
        &harness,
        &users_only(
            json!([
                [1, long, "on", 16, "Long", "x"],
                [2, "  ", "on", 16, "Blank", "x"]
            ]),
            json!([]),
        )
        .archive(),
        json!({ "parts": ["users"] }),
    )
    .await;
    for name in [long.as_str(), "  "] {
        let user = row(&found, name);
        assert_eq!(user["action"], json!("blocked"), "{name}");
        assert_eq!(severity_of(user, "import.plan.login.invalid"), "blocker");
        assert_eq!(
            param_of(user, "import.plan.login.invalid", "limit"),
            json!("64")
        );
    }
    let id = id_of(&found, "  ");
    let (key, _, _) = refusal(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": id, "login": "   " }),
            )
            .await,
    );
    assert_eq!(key, "import.plan.login.invalid");
    data(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": id, "login": "fixed" }),
            )
            .await,
    );
    let found = plan(&harness).await;
    assert_eq!(row(&found, "  ")["action"], json!("create"));
    assert_eq!(row(&found, "  ")["planned_name"], json!("fixed"));
    harness.finish().await;
}

#[tokio::test]
async fn without_logins_the_name_is_planned_and_no_rename_is_accepted() {
    let harness = boot_dns(NAMESERVER).await;
    let found = added(
        &harness,
        &full().archive(),
        json!({ "parts": ["dns", "users"], "logins": "no_login" }),
    )
    .await;
    let alice = row(&found, "alice");
    assert_eq!(alice["planned_name"], json!("alice"));
    assert!(!has(alice, "import.plan.password.new"));
    assert!(!has(alice, "import.plan.password.none"));
    let (key, _, _) = refusal(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": id_of(&found, "alice"), "login": "other" }),
            )
            .await,
    );
    assert_eq!(key, "import.error.rename_no_login");
    harness.finish().await;
}

#[tokio::test]
async fn without_passwords_the_plan_says_so() {
    let harness = boot_dns(NAMESERVER).await;
    let found = added(
        &harness,
        &full().archive(),
        json!({ "parts": ["dns", "users"], "logins": "no_password" }),
    )
    .await;
    let alice = row(&found, "alice");
    assert_eq!(severity_of(alice, "import.plan.password.none"), "info");
    assert!(!has(alice, "import.plan.password.new"));
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_is_created_with_a_note() {
    let harness = boot_dns(NAMESERVER).await;
    let found = added(
        &harness,
        &users_only(json!([[1, "agency", "on", 20, "Agency", "x"]]), json!([])).archive(),
        json!({ "parts": ["users"] }),
    )
    .await;
    let agency = row(&found, "agency");
    assert_eq!(agency["action"], json!("create"));
    assert_eq!(severity_of(agency, "import.plan.user.reseller"), "info");
    harness.finish().await;
}

#[tokio::test]
async fn a_suffix_keeps_the_login_within_sixty_four_characters() {
    let harness = boot_dns(NAMESERVER).await;
    let name = "x".repeat(64);
    principal_row(&harness, &name).await;
    let found = added(
        &harness,
        &users_only(json!([[1, name, "on", 16, "Long", "x"]]), json!([])).archive(),
        json!({ "parts": ["users"] }),
    )
    .await;
    let user = row(&found, &name);
    let login = format!("{}-1", "x".repeat(62));
    assert_eq!(user["planned_name"], json!(login));
    assert_eq!(login.chars().count(), 64);
    assert_eq!(severity_of(user, "import.plan.login.taken"), "warning");
    harness.finish().await;
}

#[tokio::test]
async fn an_administrator_in_a_chain_stops_the_walk_up_to_the_owner_of_a_zone() {
    let harness = boot_dns(NAMESERVER).await;
    let found = added(
        &harness,
        &tree(
            json!([
                [1, "boss", 20, null],
                [2, "admin", 30, 1],
                [3, "worker", 16, 2]
            ]),
            json!([[1, "work.example", "work.example", 3, "master"]]),
        ),
        json!({ "parts": ["dns"] }),
    )
    .await;
    assert_eq!(row(&found, "worker")["action"], json!("create"));
    assert_eq!(row(&found, "admin")["action"], json!("not_carried"));
    assert!(has(row(&found, "admin"), "import.plan.user.administrator"));
    let boss = row(&found, "boss");
    assert_eq!(boss["action"], json!("not_carried"));
    assert!(has(boss, "import.plan.user.owns_nothing"));
    harness.finish().await;
}

#[tokio::test]
async fn name_servers_that_are_equal_give_no_warning_and_others_name_both_sets() {
    let harness = boot_dns("ns1.example.org").await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    assert!(!has(
        row(&found, "example.org"),
        "import.plan.zone.nameservers"
    ));
    harness.finish().await;

    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns"])).await;
    let zone = row(&found, "example.org");
    assert_eq!(severity_of(zone, "import.plan.zone.nameservers"), "warning");
    assert_eq!(
        param_of(zone, "import.plan.zone.nameservers", "old"),
        json!("ns1.example.org")
    );
    let bare = row(&found, "example.net");
    assert_eq!(severity_of(bare, "import.plan.zone.nameservers"), "warning");
    assert_eq!(
        param_of(bare, "import.plan.zone.nameservers", "old"),
        json!("")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_suspended_user_is_warned_that_its_zones_stop_answering() {
    let harness = boot_dns(NAMESERVER).await;
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;
    let bob = row(&found, "bob");
    assert_eq!(severity_of(bob, "import.plan.user.suspended"), "warning");
    assert!(!has(row(&found, "alice"), "import.plan.user.suspended"));
    harness.finish().await;
}

#[tokio::test]
async fn an_applied_user_changed_at_the_source_stays_as_it_is_with_a_notice() {
    let harness = boot_dns(NAMESERVER).await;
    let present = principal_row(&harness, "bobby").await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    apply(&harness, "bob", &present, "'older'").await;
    refreshed(&harness).await;
    let bob = row(&plan(&harness).await, "bob").clone();
    assert_eq!(bob["planned_name"], json!("bobby"));
    assert_eq!(bob["action"], json!("applied"));
    assert_eq!(stored_action(&harness, "bob").await, json!("unchanged"));
    assert_eq!(severity_of(&bob, "import.plan.user.changed"), "info");
    assert!(!has(
        row(&plan(&harness).await, "alice"),
        "import.plan.user.changed"
    ));
    harness.finish().await;
}

#[tokio::test]
async fn without_logins_another_login_here_does_not_keep_an_applied_user_updated() {
    let harness = boot_dns(NAMESERVER).await;
    let present = principal_row(&harness, "bobby").await;
    added(
        &harness,
        &full().archive(),
        json!({ "parts": ["dns", "users"], "logins": "no_login" }),
    )
    .await;
    apply(&harness, "bob", &present, "digest").await;
    refreshed(&harness).await;
    let bob = row(&plan(&harness).await, "bob").clone();
    assert_eq!(bob["action"], json!("applied"));
    assert_eq!(stored_action(&harness, "bob").await, json!("unchanged"));
    harness.finish().await;
}

#[tokio::test]
async fn an_applied_user_keeps_the_login_it_has_here_and_a_rename_is_refused() {
    let harness = boot_dns(NAMESERVER).await;
    let present = principal_row(&harness, "bobby").await;
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;
    apply(&harness, "bob", &present, "digest").await;
    refreshed(&harness).await;
    let found_again = plan(&harness).await;
    assert_ne!(found, found_again);
    let bob = row(&found_again, "bob");
    assert_eq!(bob["planned_name"], json!("bobby"));
    assert_eq!(bob["action"], json!("applied"));
    assert_eq!(stored_action(&harness, "bob").await, json!("unchanged"));
    assert!(!has(bob, "import.plan.login.taken"));
    let id = id_of(&found_again, "bob");

    let (key, params, _) = refusal(
        &harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": id, "login": "robert" }),
            )
            .await,
    );
    assert_eq!(key, "import.error.rename_login_exists");
    assert_eq!(params["login"], json!("bobby"));
    let bob = row(&plan(&harness).await, "bob").clone();
    assert_eq!(bob["planned_name"], json!("bobby"));
    assert_eq!(stored_action(&harness, "bob").await, json!("unchanged"));
    let choice = rows(
        &harness,
        "SELECT choice FROM import_object WHERE kind = 'user' AND name = 'bob'",
    )
    .await;
    assert_eq!(choice, [json!({ "choice": "import" })]);
    harness.finish().await;
}

#[tokio::test]
async fn a_user_of_an_earlier_import_is_updated_and_keeps_its_login() {
    let harness = boot_dns(NAMESERVER).await;
    let account = harness.fixtures().accounts.a1;
    execute(
        &harness,
        &format!(
            "INSERT INTO keel_principal (id, account_id, login, level, role, state, lang, origin, \
             external_id, acl_gen, created_at, updated_at) VALUES ('{}', '{account}', 'alice-old', \
             'user', 'owner', 'active', 'en', 'import:mgr5:{KEY}', 'alice', 0, now(), now())",
            Id::generate()
        ),
    )
    .await;
    let found = planned(&harness, &full(), json!(["dns", "users"])).await;
    let alice = row(&found, "alice");
    assert_eq!(alice["action"], json!("update"));
    assert_eq!(alice["planned_name"], json!("alice-old"));
    assert_eq!(severity_of(alice, "import.plan.user.earlier"), "info");
    assert!(!has(alice, "import.plan.password.new"));
    assert_eq!(row(&found, "bob")["action"], json!("create"));
    harness.finish().await;
}

#[tokio::test]
async fn principals_that_differ_only_by_case_are_all_known() {
    let harness = boot_dns(NAMESERVER).await;
    principal_row(&harness, "Gil").await;
    principal_row(&harness, "GIL").await;
    principal_row(&harness, "Hal").await;
    principal_row(&harness, "HAL").await;
    let found = added(
        &harness,
        &users_only(
            json!([
                [1, "gil", "on", 16, "Gil", "x"],
                [2, "hal", "on", 16, "Hal", "x"]
            ]),
            json!([]),
        )
        .archive(),
        json!({ "parts": ["users"] }),
    )
    .await;
    for (name, login) in [("gil", "gil-1"), ("hal", "hal-1")] {
        assert_eq!(row(&found, name)["planned_name"], json!(login), "{name}");
    }
    for (name, wanted) in [("gil", "GIL"), ("hal", "Hal"), ("gil", "gIl")] {
        let reply = harness
            .call(
                Who::Admin,
                "import.object.rename",
                json!({ "id": id_of(&found, name), "login": wanted }),
            )
            .await;
        let (key, _, _) = refusal(&reply);
        assert_eq!(key, "import.plan.login.chosen_taken", "{name}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn adding_takes_the_lock_of_the_source_before_it_writes_a_row() {
    let harness = boot_dns(NAMESERVER).await;
    planned(&harness, &full(), json!(["dns", "users"])).await;
    let mut second = Source::hosting();
    second.parts = vec!["dns", "users"];
    second.domains.truncate(2);
    second.pdns_domains.remove(2);
    put(&harness, SECOND, &second.archive()).await;
    let held = {
        use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
        let gate = harness.db().begin().await.expect("a transaction");
        gate.execute_unprepared("SELECT 1 FROM import_source FOR NO KEY UPDATE")
            .await
            .expect("the source is held");
        gate
    };
    let reply = harness
        .call(
            Who::Admin,
            "import.source.add",
            json!({ "name": SECOND, "parts": ["dns", "users"] }),
        )
        .await;
    let task: Id = data(&reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .parse()
        .expect("a ulid");
    tokio::time::timeout(Duration::from_secs(30), async {
        while rows(
            &harness,
            "SELECT count(*) AS count FROM pg_locks WHERE NOT granted",
        )
        .await[0]["count"]
            == json!(0)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job waits for the source");
    let all =
        rows(&harness, "SELECT count(*) AS count FROM import_object").await[0]["count"].clone();
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*) AS count FROM (SELECT 1 FROM import_object FOR UPDATE SKIP LOCKED) t"
        )
        .await[0]["count"],
        all
    );
    held.commit().await.expect("the source is released");
    assert_eq!(wait(&harness, task).await, TaskState::Done);
    harness.finish().await;
}
