use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::replicas::{CREATE, MANUAL, replica_by_hand};
use crate::support::{Site, create, data, dns, names, rows};

const BROWSE: &str = "dns.zone.browse";
const LIST: &str = "dns.zone.list";

pub(crate) async fn primary(harness: &Harness, label: &str) -> String {
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({ "label": label, "addresses": [MANUAL] }),
        )
        .await;
    data(&created)["id"].as_str().expect("an id").to_owned()
}

async fn held(harness: &Harness, primary: &str, name: &str) -> String {
    let id = Id::generate().to_string();
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO dns_replica (id, primary_id, name, state, error, created_at, updated_at) \
             VALUES ('{id}', '{primary}', '{name}', 'held', 'dns.replica.error.taken', now(), now())"
        ))
        .await
        .expect("a held replica");
    id
}

fn ids(reply: &Reply) -> Vec<String> {
    data(reply)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| row["id"].as_str().expect("an id").to_owned())
        .collect()
}

fn rooted(harness: &Harness) -> Principal {
    let mut principal = harness.principal(Who::Admin).clone();
    principal.level = Level::User;
    principal
}

#[tokio::test]
async fn an_administrator_browses_zones_and_replicas_in_one_page_sorted_by_name() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::A1, "b.example").await;
    create(&harness, Who::Admin, "d.example").await;
    let source = primary(&harness, "legacy").await;
    replica_by_hand(&harness, &source, "a.example").await;
    replica_by_hand(&harness, &source, "c.example").await;

    let page = harness.call(Who::Admin, BROWSE, json!({})).await;

    assert_eq!(
        names(&page),
        ["a.example", "b.example", "c.example", "d.example"]
    );
    assert_eq!(data(&page)["total"], json!(4));
    let shown: Vec<(bool, String)> = data(&page)["data"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|row| {
            (
                row["received"].as_bool().expect("a flag"),
                row["source"].as_str().expect("a source").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (true, "legacy".to_owned()),
            (false, "This server".to_owned()),
            (true, "legacy".to_owned()),
            (false, "This server".to_owned()),
        ]
    );
    assert!(data(&page)["data"][0]["accountId"].is_null());
    assert!(data(&page)["data"][1]["accountId"].is_string());
    harness.finish().await;
}

#[tokio::test]
async fn a_user_of_the_root_account_sees_no_replica() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::Admin, "root.example").await;
    create(&harness, Who::A1, "customer.example").await;
    let source = primary(&harness, "legacy").await;
    replica_by_hand(&harness, &source, "received.example").await;

    let page = harness
        .call_as_principal(&rooted(&harness), BROWSE, json!({}))
        .await;

    assert_eq!(names(&page), ["root.example"]);
    assert_eq!(data(&page)["total"], json!(1));
    harness.finish().await;
}

#[tokio::test]
async fn a_reseller_sees_no_replica() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::Admin, "root.example").await;
    create(&harness, Who::A1, "customer.example").await;
    let source = primary(&harness, "legacy").await;
    replica_by_hand(&harness, &source, "received.example").await;

    let page = harness.call(Who::Reseller, BROWSE, json!({})).await;

    assert_eq!(names(&page), ["customer.example"]);
    assert_eq!(data(&page)["data"][0]["received"], json!(false));
    harness.finish().await;
}

#[tokio::test]
async fn search_filter_and_paging_cross_both_tables() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::A1, "same.example").await;
    create(&harness, Who::A1, "other.example").await;
    let first = primary(&harness, "first").await;
    let second = primary(&harness, "second").await;
    replica_by_hand(&harness, &first, "alpha.example").await;
    held(&harness, &first, "same.example").await;
    held(&harness, &second, "same.example").await;

    let found = harness
        .call(Who::Admin, BROWSE, json!({ "search": "alpha" }))
        .await;
    assert_eq!(names(&found), ["alpha.example"]);
    let found = harness
        .call(Who::Admin, BROWSE, json!({ "search": "same" }))
        .await;
    assert_eq!(names(&found), ["same.example"; 3]);

    let waiting = harness
        .call(
            Who::Admin,
            BROWSE,
            json!({ "filters": [{ "key": "state", "value": "held" }] }),
        )
        .await;
    assert_eq!(names(&waiting), ["same.example"; 2]);
    assert!(
        data(&waiting)["data"]
            .as_array()
            .expect("a page")
            .iter()
            .all(|row| row["received"] == json!(true) && row["error"] != json!(null))
    );

    for sort in [
        json!({ "key": "name", "dir": "asc" }),
        json!({ "key": "name", "dir": "desc" }),
        json!({ "key": "updatedAt", "dir": "desc" }),
    ] {
        let whole = harness
            .call(Who::Admin, BROWSE, json!({ "sort": sort, "pageSize": 10 }))
            .await;
        let mut paged = Vec::new();
        for page in 1..=5 {
            let one = harness
                .call(
                    Who::Admin,
                    BROWSE,
                    json!({ "sort": sort, "pageSize": 1, "page": page }),
                )
                .await;
            assert_eq!(data(&one)["total"], json!(5), "{sort}");
            paged.extend(ids(&one));
        }
        assert_eq!(paged, ids(&whole), "{sort}");
        let mut distinct = paged.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), 5, "{sort}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn zone_functions_answer_not_found_for_a_replica_id() {
    let site = Site::new();
    let harness = dns(&site).await;
    let source = primary(&harness, "legacy").await;
    let replica = replica_by_hand(&harness, &source, "received.example").await;
    let before = rows(
        &harness,
        "SELECT id || ' ' || name || ' ' || state || ' ' || updated_at::text FROM dns_replica",
    )
    .await;
    let calls = [
        ("dns.zone.get", json!({ "id": replica })),
        (
            "dns.zone.edit",
            json!({ "id": replica, "refresh": 7200, "retry": 3600, "expire": 604800, "minimum": 3600 }),
        ),
        ("dns.zone.delete", json!({ "ids": [replica] })),
        ("dns.zone.dnssec.get", json!({ "id": replica })),
        ("dns.zone.log", json!({ "id": replica })),
    ];

    for who in [Who::Admin, Who::A1] {
        for (function, params) in &calls {
            let reply = harness.call(who, function, params.clone()).await;
            assert_eq!(
                reply.error().map(|error| error.code),
                Some(ErrorCode::NotFound),
                "{who} {function}"
            );
        }
    }

    let after = rows(
        &harness,
        "SELECT id || ' ' || name || ' ' || state || ' ' || updated_at::text FROM dns_replica",
    )
    .await;
    assert_eq!(after, before);
    harness.finish().await;
}

#[tokio::test]
async fn dns_zone_list_answers_only_zones_as_before() {
    let site = Site::new();
    let harness = dns(&site).await;
    create(&harness, Who::A1, "own.example").await;
    let source = primary(&harness, "legacy").await;
    replica_by_hand(&harness, &source, "received.example").await;

    let listed = harness.call(Who::Admin, LIST, json!({})).await;

    assert_eq!(names(&listed), ["own.example"]);
    assert_eq!(data(&listed)["total"], json!(1));
    let row = data(&listed)["data"][0].as_object().expect("a row");
    let mut keys: Vec<&str> = row.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "accountId",
            "createdAt",
            "error",
            "expire",
            "id",
            "kind",
            "minimum",
            "name",
            "refresh",
            "retry",
            "serial",
            "served",
            "state",
            "suspended",
            "template",
            "updatedAt"
        ]
    );
    harness.finish().await;
}

async fn linked(harness: &Harness, label: &str, synced: &str, failed: Option<&str>) {
    let id = Id::generate().to_string();
    let peer = Id::generate().to_string();
    let failed = failed.map_or_else(|| "NULL".to_owned(), |at| format!("'{at}'"));
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO dns_primary (id, label, peer_id, addresses, synced_at, failed_at, created_at, updated_at) \
             VALUES ('{id}', '{label}', '{peer}', ARRAY['192.0.2.1'], '{synced}', {failed}, now(), now())"
        ))
        .await
        .expect("a linked primary server");
}

#[tokio::test]
async fn an_empty_zone_list_of_a_linked_secondary_says_when_it_last_checked() {
    let site = Site::new();
    let harness = dns(&site).await;
    linked(&harness, "main", "2026-09-25T10:15:00Z", None).await;

    let empty = harness.call(Who::Admin, BROWSE, json!({})).await;
    assert_eq!(
        data(&empty)["notes"],
        json!([
            "Linked to main, last checked at 2026-09-25 10:15.",
            "Zones created there appear here within a minute."
        ])
    );

    harness
        .db()
        .execute_unprepared("UPDATE dns_primary SET failed_at = '2026-09-25T10:20:00Z'")
        .await
        .expect("a failed check");
    let failed = harness.call(Who::Admin, BROWSE, json!({})).await;
    assert_eq!(
        data(&failed)["notes"],
        json!(["Linked to main; the last check failed at 2026-09-25 10:20, see Problems."])
    );

    let searched = harness
        .call(Who::Admin, BROWSE, json!({ "search": "nothing" }))
        .await;
    assert!(data(&searched).get("notes").is_none());
    let reseller = harness.call(Who::Reseller, BROWSE, json!({})).await;
    assert!(data(&reseller).get("notes").is_none());
    create(&harness, Who::A1, "first.example").await;
    let filled = harness.call(Who::Admin, BROWSE, json!({})).await;
    assert!(data(&filled).get("notes").is_none());
    harness.finish().await;
}

#[tokio::test]
async fn the_browse_screen_is_full_width_with_received_names_linked_to_their_records_and_admin_buttons()
 {
    let site = Site::new();
    let harness = dns(&site).await;

    let http = harness.http().await;
    let admin = http
        .get(Who::Admin, &format!("/api/v1/functions/{BROWSE}"))
        .await;
    assert_eq!(admin.status, 200, "{}", admin.body);
    let ui = &admin.json()["ui"];
    assert_eq!(ui["layout"], Value::Null);
    assert_eq!(ui["fixed_if"], json!({ "truthy": "received" }));
    let name = ui["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .find(|column| column["key"] == json!("name"))
        .expect("the name column");
    assert_eq!(
        name["to"],
        json!({ "screen": "dns.record.list", "params": { "zone_id": "$id", "nameservers": "1" } })
    );
    assert_eq!(
        name["links"],
        json!([{
            "when": { "truthy": "received" },
            "screen": "dns.replica.records",
            "params": { "id": "$id" }
        }])
    );
    let keys: Vec<&str> = ui["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .map(|column| column["key"].as_str().expect("a key"))
        .collect();
    assert_eq!(
        keys,
        [
            "name",
            "accountId",
            "state",
            "source",
            "serial",
            "updatedAt"
        ]
    );
    let buttons = |ui: &Value| -> Vec<(String, String)> {
        ui["actions"]
            .as_array()
            .expect("actions")
            .iter()
            .filter(|action| action["role"] == json!("button"))
            .map(|action| {
                (
                    action["id"].as_str().expect("an id").to_owned(),
                    action["screen"].as_str().expect("a screen").to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(
        buttons(ui),
        [
            ("settings".to_owned(), "dns.settings.edit".to_owned()),
            ("secondaries".to_owned(), "dns.secondary.list".to_owned()),
            ("primaries".to_owned(), "dns.primary.list".to_owned()),
            ("move".to_owned(), "dns.zone.move".to_owned()),
        ]
    );
    let user = http
        .get(Who::A1, &format!("/api/v1/functions/{BROWSE}"))
        .await;
    assert_eq!(user.status, 200, "{}", user.body);
    assert!(buttons(&user.json()["ui"]).is_empty());
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
