use std::fs;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{AssistantRight, ErrorCode, TaskState, Via};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};

use crate::support::{
    FAILED, NAMESERVER, PATIENCE, Site, audited, create, data, dns, eventually, names, rows,
    run_poll, state_becomes, traced, unmarked,
};

#[tokio::test]
async fn a_new_zone_is_offered_the_main_address_of_the_server() {
    let site = Site::new();
    let harness = dns(&site).await;
    let defaults = harness.call(Who::A1, "dns.zone.defaults", json!({})).await;
    let options = harness
        .call(Who::A1, "host.address.options", json!({}))
        .await;
    let main = data(&defaults)["ip"].clone();
    assert!(main.is_string(), "{main:?}");
    assert_eq!(main, data(&options)["data"][0]["value"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_created_by_a_user_renders_its_file_and_include_after_commit_and_lists_under_its_account()
 {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;

    let reply = harness
        .call(Who::A1, "dns.zone.create", json!({ "name": "Example.ORG" }))
        .await;
    let created = data(&reply).clone();
    assert_eq!(created["name"], json!("example.org"));
    assert_eq!(created["accountId"], json!(a1.to_string()));
    assert_eq!(created["kind"], json!("primary"));
    assert_eq!(created["state"], json!("pending"));
    assert_eq!(created["served"], json!(false));
    let id = created["id"].as_str().expect("an id").to_owned();
    let serial = created["serial"].as_i64().expect("a serial");

    state_becomes(&harness, &id, "active").await;
    let zone = fs::read_to_string(site.zone_file("example.org")).expect("the zone file");
    assert!(zone.starts_with("$ORIGIN example.org.\n"), "{zone}");
    assert!(
        zone.contains(&format!(
            "@ IN SOA {NAMESERVER}. hostmaster.example.net. ( {serial} 10800 3600 604800 3600 )"
        )),
        "{zone}"
    );
    assert!(zone.contains(&format!("@ IN NS {NAMESERVER}.")), "{zone}");
    let include = fs::read_to_string(site.include("example.org")).expect("the include");
    assert!(include.contains("zone \"example.org\" {"), "{include}");
    assert!(
        include.contains(&format!(
            "file \"{}\";",
            site.zone_file("example.org").display()
        )),
        "{include}"
    );
    assert_eq!(site.index(), site.index_of(&[], &["example.org"]));
    assert!(site.read("systemctl.calls").contains("reload named"));
    assert!(site.read("named-checkconf.calls").contains("-z"));
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT served::text FROM dns_zone WHERE id = '{id}'")
        )
        .await,
        ["true"]
    );

    let own = harness.call(Who::A1, "dns.zone.list", json!({})).await;
    assert_eq!(names(&own), ["example.org"]);
    assert_eq!(data(&own)["data"][0]["state"], json!("active"));
    let above = harness
        .call(Who::Reseller, "dns.zone.list", json!({}))
        .await;
    assert_eq!(names(&above), ["example.org"]);
    let other = harness.call(Who::A2, "dns.zone.list", json!({})).await;
    assert!(names(&other).is_empty());
    let hidden = harness
        .call(Who::A2, "dns.zone.get", json!({ "id": id }))
        .await;
    assert_eq!(
        hidden.error().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );
    let taken = harness
        .call(Who::A2, "dns.zone.create", json!({ "name": "example.org" }))
        .await;
    let error = taken.error().expect("the name is taken");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("dns.zone.error.exists")
    );

    let edited = harness
        .call(
            Who::A1,
            "dns.zone.edit",
            json!({ "id": id, "refresh": 7200, "retry": 1800, "expire": 1209600, "minimum": 300 }),
        )
        .await;
    assert_eq!(data(&edited)["serial"], json!(serial + 1));
    eventually("the edit reaches the zone file", async || {
        fs::read_to_string(site.zone_file("example.org"))
            .is_ok_and(|zone| zone.contains(&format!("( {} 7200 1800 1209600 300 )", serial + 1)))
    })
    .await;
    state_becomes(&harness, &id, "active").await;

    let backup = tempfile::tempdir().expect("a backup directory");
    let source = harness
        .registry()
        .contributions()
        .of::<BackupSource>()
        .find(|source| source.name() == "dns.zonefiles")
        .expect("the zone files are a backup source")
        .write_hook();
    source(BackupDir::new(
        "dns.zonefiles",
        backup.path().to_owned(),
        Db::from_connection(harness.db().clone()),
        harness.data_dir(),
        harness.registry().services().clone(),
    ))
    .await
    .expect("the zone files are copied");
    assert_eq!(
        fs::read_to_string(backup.path().join("keel-dns-example.org.zone")).expect("the copy"),
        fs::read_to_string(site.zone_file("example.org")).expect("the zone file")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_over_the_account_limit_is_refused_before_the_transaction() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'dns.zones', '1'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of one zone");

    let first = create(&harness, Who::A1, "first.example").await;
    state_becomes(&harness, &first, "active").await;
    let refused = harness
        .call(
            Who::A1,
            "dns.zone.create",
            json!({ "name": "second.example" }),
        )
        .await;
    let error = refused.error().expect("the second zone is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(error.key, "keel.error.limit_exceeded");
    assert_eq!(error.params["limit"], json!("dns.zones"));
    assert_eq!(error.params["max"], json!(1));
    let theirs = create(&harness, Who::A2, "second.example").await;
    state_becomes(&harness, &theirs, "active").await;

    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || account_id FROM dns_zone ORDER BY name"
        )
        .await,
        [
            format!("first.example {a1}"),
            format!("second.example {}", harness.fixtures().accounts.a2),
        ]
    );
    let requests = site.read("named-checkconf.calls").lines().count();
    assert_eq!(
        requests, 7,
        "the first empty index and three checked applies for each of the two zones"
    );
    harness.finish().await;
}

#[tokio::test]
async fn check_answers_the_refusals_of_create_for_the_caller_and_creates_nothing() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let a2 = harness.fixtures().accounts.a2;
    let check = async |who: Who, params: Value| harness.call(who, "dns.zone.check", params).await;

    let free = check(Who::A1, json!({ "name": "Free.Example" })).await;
    assert_eq!(data(&free), &json!({ "name": "free.example" }));

    let theirs = create(&harness, Who::A2, "taken.example").await;
    state_becomes(&harness, &theirs, "active").await;
    let taken = check(Who::A1, json!({ "name": "Taken.Example" })).await;
    let error = taken.error().expect("the name is taken");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields.len(), 1, "{error:?}");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("dns.zone.error.exists")
    );
    assert_eq!(error.fields[0].params["name"], json!("taken.example"));

    let malformed = check(Who::A1, json!({ "name": "not a domain" })).await;
    let error = malformed.error().expect("the name is no domain");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(error.fields[0].key.as_deref(), Some("keel.check.domain"));

    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'dns.zones', '1'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of one zone");
    data(&check(Who::A1, json!({ "name": "first.example" })).await);
    let first = create(&harness, Who::A1, "first.example").await;
    state_becomes(&harness, &first, "active").await;
    let over = check(Who::A1, json!({ "name": "second.example" })).await;
    let error = over.error().expect("the account is at its limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded, "{error:?}");
    assert_eq!(error.params["limit"], json!("dns.zones"));
    assert_eq!(error.params["max"], json!(1));
    let for_a2 = check(
        Who::Admin,
        json!({ "name": "second.example", "account": a2.to_string() }),
    )
    .await;
    assert_eq!(data(&for_a2), &json!({ "name": "second.example" }));
    let foreign_account = check(
        Who::A1,
        json!({ "name": "second.example", "account": a2.to_string() }),
    )
    .await;
    assert!(foreign_account.error().is_some(), "{foreign_account:?}");

    assert_eq!(
        rows(&harness, "SELECT name FROM dns_zone ORDER BY name").await,
        ["first.example", "taken.example"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_failing_check_leaves_the_row_but_marks_the_zone_with_the_error_and_the_problem() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let kept = create(&harness, Who::A1, "kept.example").await;
    state_becomes(&harness, &kept, "active").await;

    site.fail_checks(true);
    let broken = create(&harness, Who::A1, "broken.example").await;
    state_becomes(&harness, &broken, "error").await;
    let marked = rows(
        &harness,
        &format!("SELECT served::text || ' ' || error FROM dns_zone WHERE id = '{broken}'"),
    )
    .await;
    assert!(
        marked[0].starts_with("false ") && marked[0].contains("the zone of the test is broken"),
        "{marked:?}"
    );
    assert!(!marked[0].contains("kept.example"), "{marked:?}");
    assert_eq!(site.index(), site.index_of(&[], &["kept.example"]));
    assert!(!site.zone_file("broken.example").exists());
    let listed = harness.call(Who::A1, "dns.zone.list", json!({})).await;
    assert_eq!(names(&listed), ["broken.example", "kept.example"]);

    run_poll(&harness).await;
    assert_eq!(
        rows(
            &harness,
            "SELECT key || ' ' || subject || ' ' || severity || ' ' || (params_json->>'name') || ' ' || coalesce(account_id, '-') FROM notify_problem WHERE cleared_at IS NULL"
        )
        .await,
        [format!("{FAILED} {broken} critical broken.example {a1}")]
    );

    site.fail_checks(false);
    let fixed = harness
        .call(
            Who::A1,
            "dns.zone.edit",
            json!({ "id": broken, "refresh": 10800, "retry": 3600, "expire": 604800, "minimum": 3600 }),
        )
        .await;
    assert!(fixed.data().is_some(), "{:?}", fixed.error());
    state_becomes(&harness, &broken, "active").await;
    assert!(site.index().contains("keel-dns-broken.example.conf"));
    run_poll(&harness).await;
    assert!(
        rows(
            &harness,
            "SELECT subject FROM notify_problem WHERE cleared_at IS NULL"
        )
        .await
        .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn deleting_the_account_removes_its_zones_and_their_files() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let mine = [
        create(&harness, Who::A1, "one.example").await,
        create(&harness, Who::A1, "two.example").await,
    ];
    let theirs = create(&harness, Who::A2, "three.example").await;
    for id in mine.iter().chain([&theirs]) {
        state_becomes(&harness, id, "active").await;
    }

    let queued = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    let task: Id = data(&queued)["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    let detail = harness
        .call(Who::Reseller, "task.get", json!({ "id": task }))
        .await;
    assert_eq!(state, TaskState::Done, "{}", data(&detail));
    assert!(
        data(&detail)["logTail"]
            .to_string()
            .contains(&format!("dropped 2 zone(s) of account {a1}"))
    );

    eventually("the files of the deleted account are removed", async || {
        ["one.example", "two.example"]
            .iter()
            .all(|zone| !site.zone_file(zone).exists() && !site.include(zone).exists())
    })
    .await;
    assert_eq!(site.index(), site.index_of(&[], &["three.example"]));
    assert!(site.zone_file("three.example").exists());
    assert_eq!(
        rows(&harness, "SELECT name FROM dns_zone").await,
        ["three.example"]
    );
    assert!(
        rows(
            &harness,
            &format!("SELECT id FROM keel_account WHERE id = '{a1}'")
        )
        .await
        .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_zone_inside_a_zone_of_another_account_is_refused() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::A1, "example.com").await;

    let refused = harness
        .call(
            Who::A2,
            "dns.zone.create",
            json!({ "name": "a.b.Example.com" }),
        )
        .await;
    let error = refused.error().expect("the parent zone is foreign");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("dns.zone.error.inside_foreign_zone")
    );
    assert_eq!(error.fields[0].params["name"], json!("a.b.example.com"));
    let checked = harness
        .call(
            Who::A2,
            "dns.zone.check",
            json!({ "name": "a.example.com" }),
        )
        .await;
    assert_eq!(
        checked
            .error()
            .and_then(|error| error.fields[0].key.as_deref()),
        Some("dns.zone.error.inside_foreign_zone")
    );

    create(&harness, Who::A2, "notexample.com").await;
    create(&harness, Who::A1, "deep.shop.example").await;
    create(&harness, Who::A2, "shop.example").await;
    assert_eq!(
        rows(&harness, "SELECT name FROM dns_zone ORDER BY name").await,
        [
            "deep.shop.example",
            "example.com",
            "notexample.com",
            "shop.example"
        ]
    );
}

#[tokio::test]
async fn a_zone_inside_the_zone_of_an_ancestor_account_is_admitted() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    create(&harness, Who::Reseller, "example.com").await;
    create(&harness, Who::A1, "example.org").await;

    let handed = create(&harness, Who::A1, "shop.example.com").await;
    let own = create(&harness, Who::A1, "www.example.org").await;
    let on_behalf = harness
        .call(
            Who::Reseller,
            "dns.zone.create",
            json!({ "name": "mail.example.com", "account": a1 }),
        )
        .await;
    data(&on_behalf);
    for id in [handed, own] {
        assert_eq!(
            rows(
                &harness,
                &format!("SELECT account_id FROM dns_zone WHERE id = '{id}'")
            )
            .await,
            [a1.to_string()]
        );
    }
}

#[tokio::test]
async fn a_zone_inside_a_zone_of_a_descendant_account_is_refused() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::A1, "customer.example").await;

    let refused = harness
        .call(
            Who::Reseller,
            "dns.zone.create",
            json!({ "name": "www.customer.example" }),
        )
        .await;
    assert_eq!(
        refused
            .error()
            .and_then(|error| error.fields[0].key.as_deref()),
        Some("dns.zone.error.inside_foreign_zone")
    );
}

#[tokio::test]
async fn a_zone_created_for_a_customer_is_judged_by_the_customer_account() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    create(&harness, Who::Reseller, "reseller.example").await;
    create(&harness, Who::A2, "other.example").await;

    let refused = harness
        .call(
            Who::Reseller,
            "dns.zone.create",
            json!({ "name": "www.other.example", "account": a1 }),
        )
        .await;
    assert_eq!(
        refused
            .error()
            .and_then(|error| error.fields[0].key.as_deref()),
        Some("dns.zone.error.inside_foreign_zone")
    );
    let handed = harness
        .call(
            Who::Admin,
            "dns.zone.create",
            json!({ "name": "www.reseller.example", "account": a1 }),
        )
        .await;
    assert_eq!(data(&handed)["accountId"], json!(a1.to_string()));
    let on_behalf = harness
        .call(
            Who::Reseller,
            "dns.zone.create",
            json!({ "name": "mail.reseller.example", "account": a1 }),
        )
        .await;
    assert_eq!(data(&on_behalf)["accountId"], json!(a1.to_string()));
}

#[tokio::test]
async fn a_customer_cannot_create_a_zone_inside_a_zone_of_the_root_account() {
    let site = Site::new();
    let harness = dns(&site).await;
    let root = harness.fixtures().accounts.root;
    let operator = create(&harness, Who::Admin, "operator.example").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT account_id FROM dns_zone WHERE id = '{operator}'")
        )
        .await,
        [root.to_string()]
    );

    for who in [Who::Reseller, Who::A1, Who::Unrelated] {
        let refused = harness
            .call(
                who,
                "dns.zone.create",
                json!({ "name": "shop.operator.example" }),
            )
            .await;
        assert_eq!(
            refused
                .error()
                .and_then(|error| error.fields[0].key.as_deref()),
            Some("dns.zone.error.inside_foreign_zone")
        );
    }
    create(&harness, Who::Admin, "shop.operator.example").await;
}

#[tokio::test]
async fn an_administrator_may_create_a_zone_for_a_customer_inside_a_root_zone() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    create(&harness, Who::Admin, "operator.example").await;
    let params = json!({ "name": "www.operator.example", "account": a1 });

    let free = harness
        .call(Who::Admin, "dns.zone.check", params.clone())
        .await;
    assert_eq!(data(&free), &json!({ "name": "www.operator.example" }));
    let refused = harness
        .call(Who::Reseller, "dns.zone.create", params.clone())
        .await;
    assert_eq!(
        refused
            .error()
            .and_then(|error| error.fields[0].key.as_deref()),
        Some("dns.zone.error.inside_foreign_zone")
    );
    let handed = harness.call(Who::Admin, "dns.zone.create", params).await;
    assert_eq!(data(&handed)["accountId"], json!(a1.to_string()));
}

#[tokio::test]
async fn a_reseller_creates_for_its_customer_inside_the_customers_own_zone() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    create(&harness, Who::A1, "customer.example").await;

    let created = harness
        .call(
            Who::Reseller,
            "dns.zone.create",
            json!({ "name": "www.customer.example", "account": a1 }),
        )
        .await;
    assert_eq!(data(&created)["accountId"], json!(a1.to_string()));
}

async fn offered(harness: &Harness, who: Who, params: Value) -> Vec<(String, String)> {
    let reply = harness.call(who, "dns.zone.options", params).await;
    data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| {
            (
                choice["value"].as_str().expect("a value").to_owned(),
                choice["label"].as_str().expect("a label").to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn zone_options_offer_only_the_zones_inside_the_callers_scope() {
    let site = Site::new();
    let harness = dns(&site).await;
    let mine = create(&harness, Who::A1, "mine.example").await;
    let theirs = create(&harness, Who::A2, "theirs.example").await;
    let foreign = create(&harness, Who::Unrelated, "foreign.example").await;

    assert_eq!(
        offered(&harness, Who::A1, json!({})).await,
        [(mine.clone(), "mine.example".to_owned())]
    );
    let reseller = offered(&harness, Who::Reseller, json!({})).await;
    assert_eq!(
        reseller,
        [
            (mine.clone(), "mine.example".to_owned()),
            (theirs.clone(), "theirs.example".to_owned())
        ]
    );
    assert!(!reseller.iter().any(|(id, _)| *id == foreign));
    assert!(
        offered(&harness, Who::A1, json!({ "search": foreign }))
            .await
            .is_empty()
    );
    assert!(
        offered(&harness, Who::Reseller, json!({ "search": foreign }))
            .await
            .is_empty()
    );
    let named = json!({ "values": [mine, theirs, foreign] });
    assert_eq!(
        offered(&harness, Who::A1, named.clone()).await,
        [(mine, "mine.example".to_owned())]
    );
    assert_eq!(offered(&harness, Who::Reseller, named).await, reseller);
}

#[tokio::test]
async fn zone_options_find_a_zone_by_a_part_of_its_name_and_by_its_exact_id() {
    let site = Site::new();
    let harness = dns(&site).await;
    let shop = create(&harness, Who::A1, "shop.example").await;
    create(&harness, Who::A1, "blog.example").await;

    assert_eq!(
        offered(&harness, Who::A1, json!({ "search": "SHO" })).await,
        [(shop.clone(), "shop.example".to_owned())]
    );
    assert_eq!(
        offered(&harness, Who::A1, json!({ "search": shop })).await,
        [(shop.clone(), "shop.example".to_owned())]
    );
    assert!(
        offered(&harness, Who::A1, json!({ "search": "%" }))
            .await
            .is_empty()
    );
    assert!(
        offered(&harness, Who::A1, json!({ "search": &shop[..10] }))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn zone_options_page_by_limit_and_cursor_and_say_when_more_remain() {
    let site = Site::new();
    let harness = dns(&site).await;
    let mut ids = Vec::new();
    for name in ["a.example", "b.example", "c.example"] {
        ids.push(create(&harness, Who::A1, name).await);
    }
    ids.sort();

    let first = harness
        .call(Who::A1, "dns.zone.options", json!({ "limit": 2 }))
        .await;
    assert_eq!(data(&first)["data"].as_array().expect("choices").len(), 2);
    assert_eq!(data(&first)["more"], json!(true));
    assert_eq!(data(&first)["data"][1]["value"], json!(ids[1]));

    let rest = harness
        .call(
            Who::A1,
            "dns.zone.options",
            json!({ "limit": 2, "cursor": ids[1] }),
        )
        .await;
    assert_eq!(data(&rest)["data"].as_array().expect("choices").len(), 1);
    assert_eq!(data(&rest)["data"][0]["value"], json!(ids[2]));
    assert_eq!(data(&rest)["more"], json!(false));
}

fn internal(harness: &Harness, who: Who) -> Principal {
    let mut principal = harness.principal(who).clone();
    principal.via = Via::Internal;
    principal
}

#[tokio::test]
async fn an_adopted_zone_has_no_template_records() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let template = harness
        .call(
            Who::A1,
            "dns.template.create",
            json!({ "name": "Greeting", "records": [
                { "type": "TXT", "name": "@", "value": "\"hello\"" },
            ] }),
        )
        .await;
    let template = data(&template)["id"].as_str().expect("an id").to_owned();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO dns_account (account_id, template, updated_at) VALUES ($1, $2, now())",
            [a1.to_string().into(), template.as_str().into()],
        ))
        .await
        .expect("a default template for the account");

    let created = create(&harness, Who::A1, "created.example").await;
    let adopted = harness
        .call_as_principal(
            &internal(&harness, Who::A1),
            "dns.zone.adopt",
            json!({ "name": "Adopted.Example", "refresh": 7200 }),
        )
        .await;
    let adopted = data(&adopted).clone();
    assert_eq!(adopted["name"], json!("adopted.example"));
    assert_eq!(adopted["accountId"], json!(a1.to_string()));
    assert_eq!(adopted["template"], Value::Null);
    assert_eq!(adopted["refresh"], json!(7200));
    assert_eq!(adopted["state"], json!("pending"));
    let adopted = adopted["id"].as_str().expect("an id").to_owned();

    assert_eq!(
        rows(
            &harness,
            &format!("SELECT count(*)::text FROM dns_record WHERE zone_id = '{created}'")
        )
        .await,
        ["1"]
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT count(*)::text FROM dns_record WHERE zone_id = '{adopted}'")
        )
        .await,
        ["0"]
    );
    state_becomes(&harness, &adopted, "active").await;
    assert_eq!(
        rows(
            &harness,
            "SELECT count(*)::text FROM keel_outbox WHERE type = 'dns.zone.created'"
        )
        .await,
        ["2"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn adopt_refuses_what_create_refuses() {
    let site = Site::new();
    let harness = dns(&site).await;
    let a2 = harness.fixtures().accounts.a2;
    create(&harness, Who::A1, "taken.example").await;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'dns.zones', '1'::jsonb)",
            [a2.to_string().into()],
        ))
        .await
        .expect("the limit of one zone");
    create(&harness, Who::A2, "only.example").await;

    for (who, name) in [
        (Who::A1, "taken.example"),
        (Who::A1, "not a name"),
        (Who::A2, "second.example"),
    ] {
        let params = json!({ "name": name });
        let by_create = harness.call(who, "dns.zone.create", params.clone()).await;
        let by_adopt = harness
            .call_as_principal(&internal(&harness, who), "dns.zone.adopt", params)
            .await;
        let wanted = by_create
            .error()
            .unwrap_or_else(|| panic!("create admitted {name}"));
        let got = by_adopt
            .error()
            .unwrap_or_else(|| panic!("adopt admitted {name}"));
        assert_eq!(got.code, wanted.code, "{name}");
        assert_eq!(got.key, wanted.key, "{name}");
        assert_eq!(got.params, wanted.params, "{name}");
        assert_eq!(got.fields, wanted.fields, "{name}");
    }
    assert_eq!(
        rows(&harness, "SELECT name FROM dns_zone ORDER BY name").await,
        ["only.example", "taken.example"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn adopt_is_not_callable_over_http() {
    let site = Site::new();
    let harness = dns(&site).await;
    let body = json!({ "name": "adopted.example" });

    let http = harness.http().await;
    let answer = http
        .post(Who::Admin, "/api/v1/call/dns.zone.adopt", &body)
        .await;
    assert_eq!(answer.status, 403, "{}", answer.body);
    let envelope = answer.json();
    assert_eq!(envelope["error"]["key"], json!("keel.error.internal_only"));
    let described = http
        .get(Who::Admin, "/api/v1/functions/dns.zone.adopt")
        .await;
    assert_eq!(described.status, 403, "{}", described.body);
    let index = http.get(Who::Admin, "/api/v1/functions").await;
    assert!(!index.body.contains("dns.zone.adopt"));
    http.stop().await.expect("the server stops");

    let direct = harness.call(Who::Admin, "dns.zone.adopt", body).await;
    assert_eq!(
        direct.error().map(|error| error.key.as_str()),
        Some("keel.error.internal_only")
    );
    assert_eq!(
        rows(&harness, "SELECT count(*)::text FROM dns_zone").await,
        ["0"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_assistant_with_the_right_to_change_creates_and_edits_a_zone_and_leaves_its_mark() {
    let site = Site::new();
    let harness = audited(&site).await;
    let reading = harness.assistant(Who::A1, &[]);
    let changing = harness.assistant(Who::A1, &[AssistantRight::Change]);
    let wanted = json!({ "name": "example.org" });
    let reply = harness
        .call_as_principal(&reading, "dns.zone.create", wanted.clone())
        .await;
    assert_eq!(
        reply.error().expect("a refusal").key,
        "keel.error.token_scope"
    );

    let function = "dns.zone.create";
    let created = traced(&harness, &changing, "req-create", function, wanted).await;
    let id = created["id"].as_str().expect("an id").to_owned();
    state_becomes(&harness, &id, "active").await;
    let edit =
        json!({ "id": id, "refresh": 7200, "retry": 1800, "expire": 1_209_600, "minimum": 300 });
    let edited = traced(&harness, &changing, "req-edit", "dns.zone.edit", edit).await;
    assert_eq!(edited["refresh"], json!(7200));

    for request in ["req-create", "req-edit"] {
        assert_eq!(
            unmarked(&harness, request).await,
            Vec::<String>::new(),
            "{request}"
        );
    }
    harness.finish().await;
}
