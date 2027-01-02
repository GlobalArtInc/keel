use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_kernel::http::Projection;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Who, tokio};

use crate::backup::{DOMAIN, created, hosted};
use crate::backup_rules::{
    CONNECTED, DELETE, SCHEDULE_CREATE, STORAGE, arrived, neighbour, refused, ruled, started, taken,
};
use crate::remote::execute;
use crate::support::{Site, chosen_by, data, eventually, rows, without_sites};

const OVERVIEW: &str = "hosting.backup.overview";
const LIST: &str = "hosting.backup.list";
const SITE_COPIES: &str = "hosting.backup.site.list";
const SITES: &str = "hosting.backup.sites";
const SEND: &str = "hosting.backup.send";
const RULES: &str = "hosting.backup.rules";
const RULE_EDIT: &str = "hosting.backup.rule.edit";
const RULES_RUN: &str = "hosting.backup.rules.run";
const PREVIEW: &str = "hosting.backup.preview";
const DELETE_PREVIEW: &str = "hosting.backup.delete.preview";
const ATTIC: &str = "01K5ZCM3RJ5X0V0H2Q9W8E7R6T";
const COPIES: &str = "SELECT source_id || ' ' || state FROM backup_copy ORDER BY created_at, id";
const FAILED: &str =
    "UPDATE backup_copy SET state = 'error', attempts = 1, error = 'backup.copy.error.missing'";
const CHANGED: &str =
    "UPDATE backup_copy SET state = 'error', attempts = 1, error = 'backup.copy.error.changed'";

async fn second_storage(harness: &Harness) {
    let connected = CONNECTED.replace(STORAGE, ATTIC).replace("Cellar", "Attic");
    execute(harness, &connected).await;
}

async fn seen(harness: &Harness, who: Who, function: &str, query: Value) -> Value {
    let reply = harness.call(who, function, query).await;
    data(&reply).clone()
}

fn screen(harness: &Harness, who: Who, function: &str) -> Value {
    let projection = Projection::new(harness.registry(), harness.principal(who));
    let function = harness.registry().function(function).expect("registered");
    let descriptor = projection.project(function);
    serde_json::to_value(descriptor).expect("a descriptor")["ui"].clone()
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
    assert_eq!(
        asleep["footer"],
        "Sites: 2, none of them is backed up on a schedule"
    );
    assert_eq!(asleep["notice"]["title"], "Sites are not backed up");
    let opened = &asleep["notice"]["open"]["screen"];
    assert_eq!(opened, "hosting.backup.rule.edit");
    let asleep = seen(&harness, Who::A1, OVERVIEW, json!({})).await;
    assert_eq!(asleep["notice"], Value::Null);

    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    let id = taken(&harness, &site_id).await;
    let by_site = json!({ "scope": { "site": site_id } });
    let down = "The storage “Cellar” is not available";
    let waits = "The copy waits to be sent and is only on this server for now";
    let only_here = "The backup of 2026-09-26 02:30 is only on the server";
    for (who, reason) in [(Who::Admin, down), (Who::A1, waits)] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["state"], row["reason"]]),
            json!(["waiting", reason])
        );
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["stage"], row["sending"], row["reason"]]),
            json!(["waiting", "waiting", reason])
        );
        assert_eq!(page["heading"], format!("Backups of {DOMAIN}"));
        assert_eq!(
            page["notice"],
            json!({ "tone": "warning", "title": only_here, "text": reason })
        );
    }
    execute(&harness, "UPDATE backup_storage SET state = 'full'").await;
    let page = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    assert_eq!(page["data"][0]["reason"], "The storage “Cellar” is full");
    execute(&harness, "UPDATE backup_storage SET state = 'works'").await;
    let page = seen(&harness, Who::Admin, SITE_COPIES, by_site.clone()).await;
    let row = &page["data"][0];
    assert_eq!(
        json!([row["stage"], row["sending"], row["reason"], page["notice"]]),
        json!(["sending", "queued", null, null])
    );
    execute(&harness, "UPDATE backup_storage SET state = 'down'").await;
    execute(&harness, CHANGED).await;
    let general = "The copy did not reach the storage and is only on this server";
    let advised = "The archive on this server is not the one this copy was made of, so it is not sent. Choose the backup and press “Send to the storage”.";
    for (who, text) in [(Who::Admin, advised), (Who::A1, general)] {
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        assert_eq!(
            json!([page["notice"]["title"], page["notice"]["text"]]),
            json!([only_here, text])
        );
    }
    ruled(&harness, 5, 0).await;
    for who in [Who::Admin, Who::A1] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        let states = json!([page["data"][0]["state"], page["data"][1]["state"]]);
        assert_eq!(states, json!(["first", "ok"]));
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["stage"], row["sending"], row["reason"], page["notice"]]),
            json!(["ready", null, null, null])
        );
    }
    ruled(&harness, 5, 5).await;
    execute(&harness, FAILED).await;
    let page = seen(&harness, Who::Admin, SITE_COPIES, by_site.clone()).await;
    assert_eq!(
        json!([page["data"][0]["stage"], page["notice"]]),
        json!(["unsent", null])
    );

    let whole = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    assert_eq!(domains(&whole), [DOMAIN, "blog.example.org"]);
    assert_eq!(
        whole["footer"],
        "Sites: 2. In order: 0, need attention: 1, not backed up yet: 1, not backed up: 0"
    );
    assert_eq!(whole["notice"], Value::Null);
    let row = &whole["data"][0];
    let told = json!([
        row["id"],
        row["kind"],
        row["state"],
        row["places"],
        row["copies"],
        row["icon"]
    ]);
    assert_eq!(
        told,
        json!([site_id, "site", "unsent", ["Server"], 1, "globe"])
    );
    assert_eq!(row["reason"], "The archive is no longer on this server");
    assert!(row["size"].as_i64().is_some_and(|size| size > 0), "{row}");
    let row = &whole["data"][1];
    assert_eq!(
        json!([row["state"], row["lastAt"], row["copies"], row["size"]]),
        json!(["first", null, 0, null])
    );

    let gone =
        "The file of this backup is no longer on the server, and it never reached the storage";
    for who in [Who::A1, Who::Reseller] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        assert_eq!(page["total"], 2);
        assert_eq!(page["data"][0]["reason"], gone);
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        assert_eq!(page["notice"], Value::Null);
        let row = &page["data"][0];
        assert_eq!(
            json!([
                row["id"],
                row["stage"],
                row["sending"],
                row["places"],
                row["reason"]
            ]),
            json!([id, "unsent", "failed", ["Server"], gone])
        );
        assert_eq!(
            json!([row["available"], row["sendable"]]),
            json!([false, false])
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
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        assert_eq!(
            json!([page["total"], page["heading"], page["notice"]]),
            json!([0, null, null]),
            "{who:?}"
        );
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
        let page = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        assert_eq!(page["data"][0]["available"], true);
    }
    let elsewhere = json!({ "scope": { "site": other } });
    let elsewhere = seen(&harness, Who::Admin, SITE_COPIES, elsewhere).await;
    assert_eq!(
        json!([
            elsewhere["total"],
            elsewhere["heading"],
            elsewhere["notice"]
        ]),
        json!([0, "Backups of blog.example.org", null])
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_copies_of_a_site_say_that_the_folders_beside_its_root_are_not_in_them() {
    let site = Site::new();
    let harness = started(&site).await;
    hosted(&harness, &site).await;
    let blog = neighbour(&harness, "blog.example.org").await;
    for (root, is_told) in [
        ("blog.example.org/public", true),
        ("www/blog.example.org", false),
    ] {
        let moved = format!("UPDATE hosting_site SET root = '{root}' WHERE id = '{blog}'");
        execute(&harness, &moved).await;
        for (target, field) in [("NULL", "title"), ("'http://127.0.0.1:3000'", "text")] {
            let target = format!(
                "UPDATE hosting_site SET php = NULL, target = {target}, origin = CASE WHEN {target} IS NULL THEN NULL ELSE 'containers:blog' END WHERE id = '{blog}'"
            );
            execute(&harness, &target).await;
            let scope = json!({ "scope": { "site": blog } });
            let page = seen(&harness, Who::A1, SITE_COPIES, scope).await;
            let told = page["notice"][field].as_str().unwrap_or_default();
            assert_eq!(told.contains(root), is_told, "{root}: {}", page["notice"]);
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_without_the_files_of_another_user_is_incomplete_for_everyone() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    ruled(&harness, 5, 0).await;
    let id = taken(&harness, &site_id).await;
    let counted =
        "SELECT left_out::text || ' ' || coalesce(left_out_first, '-') FROM hosting_backup";
    assert_eq!(rows(&harness, counted).await, ["0 -"]);
    execute(
        &harness,
        "UPDATE hosting_backup SET left_out = 214, left_out_first = 'wp-content/a.jpg'",
    )
    .await;

    let everyone = [Who::Admin, Who::Reseller, Who::A1];
    let by_site = json!({ "scope": { "site": site_id } });
    let lacking = "Files of another user of the system or links among the letters are not in the backup: 214, for example wp-content/a.jpg. Make the user of the site the owner of the files (vmail for letters) and delete the links, or ask the administrator of the server, then back the site up again";
    for who in everyone {
        let page = seen(&harness, who, OVERVIEW, filtered("attention")).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["state"], row["reason"], page["footer"]]),
            json!([
                "incomplete",
                lacking,
                "Sites: 1. In order: 0, need attention: 1, not backed up: 0"
            ]),
            "{who:?}"
        );
        for (function, query) in [(LIST, json!({})), (SITE_COPIES, by_site.clone())] {
            let page = seen(&harness, who, function, query).await;
            let row = &page["data"][0];
            assert_eq!(
                json!([row["stage"], row["reason"], row["available"]]),
                json!(["incomplete", lacking, true]),
                "{who:?} {function}"
            );
        }
        let asked = seen(&harness, who, PREVIEW, json!({ "id": id })).await;
        let text = asked["text"].as_str().expect("a text");
        assert!(text.contains("This backup is incomplete"), "{text}");
    }

    execute(
        &harness,
        "UPDATE hosting_backup SET state = 'error', error = 'hosting.backup.error.strangers', left_out = NULL",
    )
    .await;
    let strange = "All files of the site belong to another user of the system, so no backup was made. Make the user of the site their owner and back the site up again";
    for who in everyone {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        let row = &page["data"][0];
        assert_eq!(
            json!([row["state"], row["reason"]]),
            json!(["failed", strange]),
            "{who:?}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_site_served_by_a_container_is_not_in_order_while_its_volumes_are_not_backed_up() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let plain = neighbour(&harness, "blog.example.org").await;
    let fresh = neighbour(&harness, "new.example.org").await;
    ruled(&harness, 5, 0).await;
    taken(&harness, &site_id).await;
    taken(&harness, &plain).await;
    let forwarded = format!(
        "UPDATE hosting_site SET php = NULL, target = 'http://127.0.0.1:3000', origin = 'containers:' || domain WHERE id IN ('{site_id}', '{fresh}')"
    );
    execute(&harness, &forwarded).await;

    let by_site = json!({ "scope": { "site": site_id } });
    let by_plain = json!({ "scope": { "site": plain } });
    let mut told = Vec::new();
    for who in [Who::Admin, Who::A1] {
        let page = seen(&harness, who, OVERVIEW, json!({})).await;
        assert_eq!(
            domains(&page),
            [DOMAIN, "new.example.org", "blog.example.org"],
            "{who:?}"
        );
        let rows = &page["data"];
        assert_eq!(
            json!([rows[0]["state"], rows[1]["state"], rows[2]["state"]]),
            json!(["incomplete", "first", "ok"]),
            "{who:?}"
        );
        assert_eq!(
            json!([rows[0]["copies"], rows[2]["reason"], page["footer"]]),
            json!([
                1,
                null,
                "Sites: 3. In order: 1, need attention: 1, not backed up yet: 1, not backed up: 0"
            ]),
            "{who:?}"
        );
        let attention = seen(&harness, who, OVERVIEW, filtered("attention")).await;
        assert_eq!(domains(&attention), [DOMAIN], "{who:?}");
        let copies = seen(&harness, who, SITE_COPIES, by_site.clone()).await;
        assert_eq!(copies["data"][0]["stage"], "ready", "{who:?}");
        let other = seen(&harness, who, SITE_COPIES, by_plain.clone()).await;
        assert_eq!(other["notice"], Value::Null, "{who:?}");
        told.push(json!([
            rows[0]["reason"],
            rows[1]["reason"],
            copies["notice"]
        ]));
    }
    let hidden = seen(&harness, Who::A2, SITE_COPIES, by_site).await;
    assert_eq!(
        json!([hidden["total"], hidden["heading"], hidden["notice"]]),
        json!([0, null, null])
    );

    execute(&harness, CONNECTED).await;
    ruled(&harness, 5, 5).await;
    taken(&harness, &fresh).await;
    let by_fresh = json!({ "scope": { "site": fresh } });
    let mut kept_here = Vec::new();
    for change in ["SELECT 1", CHANGED] {
        execute(&harness, change).await;
        for who in [Who::Admin, Who::A1] {
            let page = seen(&harness, who, SITE_COPIES, by_fresh.clone()).await;
            assert_eq!(
                page["notice"]["title"], "The backup of 2026-09-26 02:32 is only on the server",
                "{who:?}"
            );
            kept_here.push(page["notice"]["text"].clone());
        }
    }

    let volumes = "The data in the volumes of the container that serves the site is not backed up";
    let warned =
        json!({ "tone": "warning", "title": "Container data is not backed up", "text": volumes });
    let expected = json!([volumes, volumes, warned]);
    assert_eq!(told, [expected.clone(), expected]);
    let whys = [
        "The storage “Cellar” is not available.",
        "The copy waits to be sent and is only on this server for now.",
        "The archive on this server is not the one this copy was made of, so it is not sent. Choose the backup and press “Send to the storage”.",
        "The copy did not reach the storage and is only on this server.",
    ];
    assert_eq!(
        kept_here,
        whys.map(|why| Value::from(format!("{why} {volumes}")))
    );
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
    let interrupted = "hosting.backup.error.interrupted";
    let failed = format!(
        "UPDATE hosting_backup SET state = 'error', error = '{interrupted}' WHERE id = '{last}'"
    );
    execute(&harness, &failed).await;
    let told = "The panel stopped while this backup was being made; make it again";
    let general = "The backup could not be made";
    for (who, error, reason) in [
        (Who::Admin, Some(json!(interrupted)), told),
        (Who::Reseller, None, general),
        (Who::A1, None, general),
    ] {
        let page = seen(&harness, who, LIST, json!({})).await;
        let row = &page["data"][0];
        assert_eq!(row.get("error"), error.as_ref(), "{who:?}");
        assert_eq!(
            json!([row["stage"], row["reason"], page.get("heading")]),
            json!(["failed", reason, null]),
            "{who:?}"
        );
        assert_eq!(row["available"], false, "{who:?}");
    }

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
            page["footer"],
            "Sites: 3. In order: 0, need attention: 1, not backed up yet: 1, not backed up: 1",
            "{query}"
        );
    }
    let unknown = harness.call(Who::A1, OVERVIEW, filtered("active")).await;
    let error = unknown.error().expect("an unknown state is refused");
    let key = error.fields[0].key.as_deref();
    assert_eq!(key, Some("keel.error.list.filter_value"));
    let pending = format!(
        "UPDATE hosting_backup SET state = 'pending', error = NULL, local = true WHERE id = '{last}'"
    );
    execute(&harness, &pending).await;
    let page = seen(&harness, Who::A1, LIST, json!({})).await;
    let row = &page["data"][0];
    assert_eq!(
        json!([row["stage"], row["available"], row["sendable"]]),
        json!(["pending", false, false])
    );
    execute(&harness, "UPDATE hosting_backup_rule SET enabled = false").await;
    let asleep = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    let opened = &asleep["notice"]["open"]["screen"];
    assert_eq!(opened, "hosting.backup.rule.edit");
    assert_ne!(asleep["notice"]["title"], "Sites are not backed up");
    harness.finish().await;
}

#[tokio::test]
async fn the_screens_of_the_copies_lead_on_and_offer_a_send_to_the_administrator_alone() {
    let site = Site::new();
    let harness = started(&site).await;

    let bare = seen(&harness, Who::Admin, OVERVIEW, json!({})).await;
    assert_eq!(bare["notice"]["open"]["screen"], "hosting.site.create");

    let settled = json!("backup.copy.settled");
    for (who, is_offered) in [(Who::Admin, true), (Who::Reseller, false), (Who::A1, false)] {
        let overview = screen(&harness, who, OVERVIEW);
        let opened = &overview["columns"][0]["to"];
        assert_eq!(
            opened,
            &json!({ "screen": SITE_COPIES, "params": { "site": "$id" } }),
            "{who:?}"
        );
        let actions = overview["actions"].as_array().expect("actions");
        let copies = actions.iter().find(|action| action["id"] == "copies");
        assert_eq!(copies.expect("copies")["screen"], SITE_COPIES, "{who:?}");
        for function in [OVERVIEW, LIST, SITE_COPIES] {
            let events = screen(&harness, who, function)["invalidate_on"].clone();
            let events = events.as_array().expect("events");
            assert!(events.contains(&settled), "{function}");
        }
        for function in [LIST, SITE_COPIES] {
            let list = screen(&harness, who, function);
            let actions = list["actions"].as_array().expect("actions");
            let has_send = actions.iter().any(|action| action["id"] == "send");
            assert_eq!(has_send, is_offered, "{who:?} {function}");
        }
    }
    let of_site = screen(&harness, Who::Admin, SITE_COPIES);
    let columns = of_site["columns"].as_array().expect("columns");
    let keys: Vec<&str> = columns
        .iter()
        .filter_map(|column| column["key"].as_str())
        .collect();
    assert_eq!(
        keys,
        [
            "createdAt",
            "stage",
            "bytes",
            "places",
            "reason",
            "scheduled"
        ]
    );
    assert_eq!(columns[0]["primary"], true);
    let unscoped = refused(&harness, Who::Admin, SITE_COPIES, json!({})).await;
    let missing = "keel.error.not_found".to_owned();
    assert_eq!(unscoped, (ErrorCode::NotFound, missing));
    harness.finish().await;
}

#[tokio::test]
async fn a_site_a_form_already_holds_is_named_to_those_who_see_it() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    neighbour(&harness, "blog.example.org").await;

    for query in [json!({ "search": site_id }), json!({ "values": [site_id] })] {
        let shown = seen(&harness, Who::A1, SITES, query.clone()).await;
        assert_eq!(
            json!([
                shown["data"].as_array().map(Vec::len),
                shown["data"][0]["value"],
                shown["data"][0]["label"]
            ]),
            json!([1, site_id, DOMAIN]),
            "{query}"
        );
        let hidden = seen(&harness, Who::A2, SITES, query.clone()).await;
        assert_eq!(hidden["data"], json!([]), "{query}");
    }
    for caller in without_sites(&harness, Who::A1, SITES) {
        let unread = chosen_by(&harness, &caller, SITES, &[&site_id]).await;
        assert!(unread.is_empty(), "{unread:?}");
    }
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
    let sendable = async || {
        let page = seen(&harness, Who::Admin, LIST, json!({})).await;
        page["data"][0]["sendable"].clone()
    };

    assert_eq!(sendable().await, false);
    assert_eq!(refusal(Who::A1).await.0, ErrorCode::Forbidden);
    assert_eq!(refusal(Who::Admin).await, conflict("plan_without_storage"));

    ruled(&harness, 5, 5).await;
    assert_eq!(sendable().await, true);
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 1);
    eventually("the copy is queued", async || {
        rows(&harness, COPIES).await == queued
    })
    .await;
    ruled(&harness, 5, 0).await;
    assert_eq!(sendable().await, true);
    ruled(&harness, 5, 5).await;
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 1);
    let tried =
        "SELECT concat_ws(' ', state, attempts, split_part(error, ' ', 2)) FROM backup_copy";
    eventually(
        "the storage is tried at once although it is down",
        async || rows(&harness, tried).await == ["queued 1 backup.storage.error.sealed"],
    )
    .await;

    execute(&harness, FAILED).await;
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 1);
    eventually("a copy in error is tried at once as well", async || {
        rows(&harness, tried).await == ["queued 2 backup.storage.error.sealed"]
    })
    .await;
    execute(&harness, "UPDATE backup_copy SET state = 'sending'").await;
    let sent = harness.call(Who::Admin, SEND, ids.clone()).await;
    assert_eq!(data(&sent)["sent"], 0);
    arrived(&harness, &id).await;
    assert_eq!(sendable().await, false);
    assert_eq!(refusal(Who::Admin).await, conflict("nothing_to_send"));
    harness.finish().await;
}

#[tokio::test]
async fn a_copy_the_rule_would_delete_is_not_sent_and_another_storage_takes_one_that_failed() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    execute(&harness, CONNECTED).await;
    second_storage(&harness).await;
    ruled(&harness, 5, 1).await;
    let old = taken(&harness, &site_id).await;
    let new = taken(&harness, &site_id).await;
    arrived(&harness, &new).await;
    execute(&harness, &format!("{FAILED} WHERE source_id = '{old}'")).await;
    let ids = json!({ "ids": [old] });
    let kept = "SELECT source_id || ' ' || s.name || ' ' || c.state FROM backup_copy c JOIN backup_storage s ON s.id = c.storage_id ORDER BY s.name, c.created_at, c.id";

    let reply = harness.call(Who::Admin, SEND, ids.clone()).await;
    let error = reply.error().expect("a surplus copy is refused");
    assert_eq!(error.key, "hosting.backup.error.surplus");
    assert_eq!(
        json!([error.params["site"], error.params["count"]]),
        json!([DOMAIN, 1])
    );
    let before = [
        format!("{old} Cellar error"),
        format!("{new} Cellar stored"),
    ];
    assert_eq!(rows(&harness, kept).await, before);

    let moved = json!({
        "enabled": true,
        "schedule": "0 3 * * *",
        "keepLocal": 5,
        "keepRemote": 2,
        "storage": ATTIC,
    });
    data(&harness.call(Who::Admin, RULE_EDIT, moved).await);
    let sent = harness.call(Who::Admin, SEND, ids).await;
    assert_eq!(data(&sent)["sent"], 1);
    let [error, stored] = before;
    let after = [format!("{old} Attic queued"), error, stored];
    eventually("the other storage takes the copy", async || {
        rows(&harness, kept).await == after
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn the_sites_of_a_rule_are_backed_up_at_once_and_none_of_them_twice() {
    let site = Site::new();
    let harness = started(&site).await;
    let (common, _) = hosted(&harness, &site).await;
    let off = neighbour(&harness, "off.example.org").await;
    let never = json!({ "site": off, "schedule": "0 3 * * *", "mode": "off" });
    let never = harness.call(Who::Admin, SCHEDULE_CREATE, never).await;
    let never = data(&never)["id"].clone();
    ruled(&harness, 5, 0).await;
    let next = "SELECT next_at::text FROM hosting_backup_rule UNION ALL SELECT next_at::text FROM hosting_backup_schedule ORDER BY 1";
    let planned = rows(&harness, next).await;
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("pauses");

    let run = async |ids: Value| {
        let reply = harness
            .call(Who::Admin, RULES_RUN, json!({ "ids": ids }))
            .await;
        data(&reply).clone()
    };
    let one = json!({ "started": 1, "notices": [] });
    let none = json!({
        "started": 0,
        "notices": ["No new copies started: there is nothing to copy, or the copies are already being made"],
    });
    assert_eq!(run(json!(["sites"])).await, one);
    assert_eq!(run(json!(["sites", never])).await, one);
    assert_eq!(run(json!(["sites", never])).await, none);
    assert_eq!(rows(&harness, next).await, planned);
    drain.resume().expect("goes on");
    let made = "SELECT site_id FROM hosting_backup WHERE state = 'active' ORDER BY 1";
    let mut both = [common, off];
    both.sort();
    eventually("both sites are backed up", async || {
        rows(&harness, made).await == both
    })
    .await;
    execute(&harness, "UPDATE hosting_backup SET state = 'pending'").await;
    assert_eq!(run(json!(["sites", never])).await, none);

    let sites = json!({ "ids": ["sites"] });
    let (code, _) = refused(&harness, Who::A1, RULES_RUN, sites).await;
    assert_eq!(code, ErrorCode::Forbidden);
    let unknown = json!({ "ids": ["sites", "unknown"] });
    let refusal = refused(&harness, Who::Admin, RULES_RUN, unknown).await;
    let missing = "hosting.backup.schedule.error.id".to_owned();
    assert_eq!(refusal, (ErrorCode::NotFound, missing));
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
    second_storage(&harness).await;
    let moved = format!("UPDATE backup_copy SET storage_id = '{ATTIC}' WHERE source_id = '{away}'");
    execute(&harness, &moved).await;
    let asked = async |who: Who, ids: Value| {
        seen(&harness, who, DELETE_PREVIEW, json!({ "ids": ids })).await
    };

    let whole = asked(Who::Admin, json!([away, both, here])).await;
    assert_eq!(
        whole["text"],
        "Only on this server, deleted for good: 1. Deleted from this server, stays in the storage “Cellar”: 1. Only in the storage “Attic”, so tick the box or leave it out: 1."
    );
    assert_eq!(whole["items"].as_array().map(Vec::len), Some(3));
    let option = &whole["option"];
    assert_eq!(option["param"], "everywhere");
    assert_eq!(
        option["label"],
        "Delete from the storage “Attic, Cellar” too"
    );
    assert_eq!(option.get("always"), None);

    let only_there = asked(Who::A1, json!([away])).await;
    assert_eq!(
        only_there["text"],
        "Only in the storage, deleted there for good: 1."
    );
    assert_eq!(only_there["option"]["always"], true);
    assert!(!only_there.to_string().contains("Attic"), "{only_there}");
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
            "scope": if mode == "on" { format!("Sites: {sites}") } else { "turned off".to_owned() },
            "when": "Every day at 03:00 UTC",
            "keeps": if remote > 0 { "7 on the server, 14 in “Cellar”" } else { "7 on the server" },
            "nested": false,
            "icon": "globe",
        })
    };
    let bare = listed().await;
    assert_eq!(bare["total"], 1);
    assert_eq!(
        bare["data"][0],
        first("off", 1, 0, Value::Null, Value::Null)
    );
    let asleep = &bare["notice"];
    assert_eq!(
        json!([asleep["tone"], asleep["open"]["screen"]]),
        json!(["warning", "hosting.backup.rule.edit"])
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
    assert_eq!(all["notice"]["tone"], "info");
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
                "scope": "not backed up",
                "when": null,
                "keeps": null,
                "nested": true,
                "icon": null,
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
                "scope": "own settings",
                "when": "Every day at 05:00 UTC",
                "keeps": "2 on the server, 14 in “Cellar”",
                "nested": true,
                "icon": null,
            },
        ])
    );
    let found = seen(&harness, Who::Admin, RULES, json!({ "search": "SHOP" })).await;
    assert_eq!(
        json!([found["total"], found["data"][0]["id"]]),
        json!([1, own])
    );
    let (code, _) = refused(&harness, Who::A1, RULES, json!({})).await;
    assert_eq!(code, ErrorCode::Forbidden);
    harness.finish().await;
}
