use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::backup::{DOMAIN, created, hosted};
use crate::backup_rules::{
    CONNECTED, DELETE, SCHEDULE_CREATE, STORAGE, arrived, neighbour, refused, ruled, started, taken,
};
use crate::remote::execute;
use crate::support::{Site, data, eventually, rows};

const OVERVIEW: &str = "hosting.backup.overview";
const LIST: &str = "hosting.backup.list";
const SEND: &str = "hosting.backup.send";
const RULES: &str = "hosting.backup.rules";
const DELETE_PREVIEW: &str = "hosting.backup.delete.preview";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const FAILED: &str =
    "UPDATE backup_copy SET state = 'error', attempts = 1, error = 'backup.copy.error.missing'";

async fn seen(harness: &Harness, who: Who, function: &str, query: Value) -> Value {
    let reply = harness.call(who, function, query).await;
    data(&reply).clone()
}

fn filtered(value: &str) -> Value {
    json!({ "filters": [{ "key": "state", "value": value }] })
}

fn domains(page: &Value) -> Vec<&str> {
    let rows = page["data"].as_array().expect("rows");
    rows.iter()
        .filter_map(|row| row["domain"].as_str())
        .collect()
}

#[tokio::test]
async fn the_overview_tells_the_reason_and_the_storage_to_the_administrator_alone() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let other = neighbour(&harness, "blog.example.org").await;

    let asleep = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    assert_eq!(asleep["footer"], "Sites: 2, none of them is backed up");
    assert_eq!(asleep["notice"]["title"], "Sites are not backed up");
    let opened = &asleep["notice"]["open"]["screen"];
    assert_eq!(opened, "hosting.backup.rule.edit");
    let asleep = seen(&harness, Who::A1, OVERVIEW, json!({})).await;
    assert_eq!(asleep["notice"], Value::Null);

    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let id = taken(&harness, &site_id).await;
    execute(&harness, FAILED).await;

    let whole = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    assert_eq!(domains(&whole), [DOMAIN, "blog.example.org"]);
    assert_eq!(
        whole["footer"],
        "Sites: 2. In order: 1, need attention: 1, not backed up: 0"
    );
    assert_eq!(whole["notice"], Value::Null);
    let row = &whole["data"][0];
    let told = json!([
        row["id"],
        row["kind"],
        row["state"],
        row["places"],
        row["copies"]
    ]);
    assert_eq!(told, json!([site_id, "site", "unsent", ["Server"], 1]));
    assert_eq!(row["reason"], "The archive is no longer on this server");
    assert!(row["size"].as_i64().is_some_and(|size| size > 0), "{row}");
    let row = &whole["data"][1];
    assert_eq!(
        json!([row["state"], row["lastAt"], row["copies"], row["size"]]),
        json!(["ok", null, 0, null])
    );

    let general = "The copy did not reach the storage and is only on this server";
    for who in [Who::A1, Who::Reseller] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        assert_eq!(page["total"], 2);
        assert_eq!(page["data"][0]["reason"], general);
        let page = seen(&harness, who, LIST, json!({ "scope": { "site": site_id } })).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["id"], row["sending"], row["places"], row["reason"]]),
            json!([id, "failed", ["Server"], general])
        );
        assert_eq!(row.get("storageId"), None);
    }
    for who in [Who::A2, Who::Unrelated] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        assert_eq!(
            json!([page["total"], page["footer"]]),
            json!([0, null]),
            "{who:?}"
        );
        let page = seen(&harness, who, LIST, json!({ "scope": { "site": site_id } })).await;
        assert_eq!(page["total"], 0, "{who:?}");
    }

    arrived(&harness, &id).await;
    for (who, storage) in [(Who::Admin, "Cellar"), (Who::A1, "Storage")] {
        for function in [OVERVIEW, LIST] {
            let page = seen(&harness, who, function, json!({ "search": "shop" })).await;
            let row = &page["data"][0];
            assert_eq!(
                json!([row["places"], row["reason"]]),
                json!([["Server", storage], null]),
                "{function}"
            );
        }
    }
    let elsewhere = json!({ "scope": { "site": other } });
    let elsewhere = seen(&harness, Who::Admin, LIST, elsewhere).await;
    assert_eq!(elsewhere["total"], 0);
    harness.finish().await;
}

#[tokio::test]
async fn the_overview_is_searched_sorted_and_narrowed_to_what_needs_attention() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    neighbour(&harness, "blog.example.org").await;
    let off = neighbour(&harness, "off.example.org").await;
    let off = json!({ "site": off, "schedule": "0 3 * * *", "mode": "off" });
    data(&harness.call(Who::Admin, SCHEDULE_CREATE, off).await);
    ruled(&harness, 5, 0).await;
    taken(&harness, &site_id).await;
    let last = taken(&harness, &site_id).await;
    let failed = format!("UPDATE hosting_backup SET state = 'error' WHERE id = '{last}'");
    execute(&harness, &failed).await;

    let sorted = |key: &str, dir: &str| json!({ "sort": { "key": key, "dir": dir } });
    for (query, shown) in [
        (
            json!({}),
            vec![DOMAIN, "blog.example.org", "off.example.org"],
        ),
        (filtered("attention"), vec![DOMAIN]),
        (filtered("off"), vec!["off.example.org"]),
        (
            filtered("all"),
            vec![DOMAIN, "blog.example.org", "off.example.org"],
        ),
        (json!({ "search": "BLOG" }), vec!["blog.example.org"]),
        (
            sorted("domain", "desc"),
            vec![DOMAIN, "off.example.org", "blog.example.org"],
        ),
        (
            sorted("copies", "desc"),
            vec![DOMAIN, "blog.example.org", "off.example.org"],
        ),
        (json!({ "page": 2, "pageSize": 2 }), vec!["off.example.org"]),
    ] {
        let page = seen(&harness, Who::A1, OVERVIEW, query.clone()).await;
        assert_eq!(domains(&page), shown, "{query}");
        assert_eq!(
            page["footer"], "Sites: 3. In order: 1, need attention: 1, not backed up: 1",
            "{query}"
        );
    }
    let unknown = harness.call(Who::A1, OVERVIEW, filtered("active")).await;
    let error = unknown.error().expect("an unknown state is refused");
    let key = error.fields[0].key.as_deref();
    assert_eq!(key, Some("keel.error.list.filter_value"));
    harness.finish().await;
}

#[tokio::test]
async fn a_copy_that_did_not_arrive_is_sent_at_once_to_the_storage_of_its_rule() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 0).await;
    let id = taken(&harness, &site_id).await;
    let ids = json!({ "ids": [id] });
    let queued = [format!("{id} queued")];
    let refusal = async |who: Who| refused(&harness, who, SEND, ids.clone()).await;
    let conflict = |name: &str| (ErrorCode::Conflict, format!("hosting.backup.error.{name}"));

    assert_eq!(refusal(Who::A1).await.0, ErrorCode::Forbidden);
    assert_eq!(refusal(Who::Admin).await, conflict("plan_without_storage"));

    ruled(&harness, 5, 5).await;
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 1);
    eventually("the copy is queued", async || {
        rows(&harness, COPIES).await == queued
    })
    .await;
    assert_eq!(refusal(Who::Admin).await, conflict("nothing_to_send"));

    execute(&harness, FAILED).await;
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 1);
    assert_eq!(rows(&harness, COPIES).await, queued);
    arrived(&harness, &id).await;
    assert_eq!(refusal(Who::Admin).await, conflict("nothing_to_send"));
    harness.finish().await;
}

#[tokio::test]
async fn the_question_before_a_deletion_says_what_is_left_and_where() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let away = taken(&harness, &site_id).await;
    let both = taken(&harness, &site_id).await;
    let here = taken(&harness, &site_id).await;
    arrived(&harness, &away).await;
    arrived(&harness, &both).await;
    let deleted = harness
        .call(Who::A1, DELETE, json!({ "ids": [away] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    let asked = async |who: Who, ids: Value| {
        seen(&harness, who, DELETE_PREVIEW, json!({ "ids": ids })).await
    };

    let whole = asked(Who::Admin, json!([away, both, here])).await;
    assert_eq!(
        whole["text"],
        "Only on this server, deleted for good: 1. Deleted from this server, stays in the storage “Cellar”: 1. Only in the storage “Cellar”, so tick the box or leave it out: 1."
    );
    assert_eq!(whole["items"].as_array().map(Vec::len), Some(3));
    let option = &whole["option"];
    assert_eq!(option["param"], "everywhere");
    assert_eq!(option["label"], "Delete from the storage “Cellar” too");
    assert_eq!(option.get("always"), None);

    let only_there = asked(Who::A1, json!([away])).await;
    assert_eq!(
        only_there["text"],
        "Only in the storage, deleted there for good: 1."
    );
    assert_eq!(only_there["option"]["always"], true);
    assert!(!only_there.to_string().contains("Cellar"), "{only_there}");
    let only_here = asked(Who::A1, json!([here])).await;
    assert_eq!(only_here.get("option"), None);
    let foreign = json!({ "ids": [here] });
    let (code, _) = refused(&harness, Who::A2, DELETE_PREVIEW, foreign).await;
    assert_eq!(code, ErrorCode::NotFound);
    harness.finish().await;
}

#[tokio::test]
async fn the_rules_are_the_one_for_all_sites_and_then_the_exceptions() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let listed = async || seen(&harness, Who::Admin, RULES, json!({})).await;
    let first = |mode: &str, sites: u32, remote: u32, storage: Value, next: Value| {
        json!({
            "id": "sites",
            "subject": "All sites",
            "kind": "rule",
            "mode": mode,
            "sites": sites,
            "schedule": "0 3 * * *",
            "keepLocal": 7,
            "keepRemote": remote,
            "storage": storage,
            "nextAt": next,
        })
    };
    let bare = listed().await;
    assert_eq!(bare["total"], 1);
    assert_eq!(
        bare["data"][0],
        first("off", 1, 0, Value::Null, Value::Null)
    );

    let off = neighbour(&harness, "off.example.org").await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, 7, 14).await;
    let own = json!({ "site": site_id, "schedule": "0 5 * * *", "keep": 2 });
    let own = created(&harness, SCHEDULE_CREATE, own).await;
    let off = json!({ "site": off, "schedule": "0 3 * * *", "mode": "off", "keepRemote": 3, "storage": STORAGE });
    let off = data(&harness.call(Who::Admin, SCHEDULE_CREATE, off).await)["id"].clone();
    let all = listed().await;
    assert_eq!(all["total"], 3);
    assert_eq!(
        all["data"],
        json!([
            first("on", 0, 14, json!("Cellar"), json!("2026-09-26T03:00:00Z")),
            {
                "id": off,
                "subject": "off.example.org",
                "kind": "exception",
                "mode": "off",
                "sites": null,
                "schedule": null,
                "keepLocal": null,
                "keepRemote": null,
                "storage": null,
                "nextAt": null,
            },
            {
                "id": own,
                "subject": DOMAIN,
                "kind": "exception",
                "mode": "own",
                "sites": null,
                "schedule": "0 5 * * *",
                "keepLocal": 2,
                "keepRemote": 14,
                "storage": "Cellar",
                "nextAt": "2026-09-26T05:00:00Z",
            },
        ])
    );
    let (code, _) = refused(&harness, Who::A1, RULES, json!({})).await;
    assert_eq!(code, ErrorCode::Forbidden);
    harness.finish().await;
}
