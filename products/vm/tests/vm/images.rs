use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use keel_vm_agent::testing::FakeNode;
use keel_vm_images::api::{CopyState, Images};

use crate::support::{MAIN, data, online, rows, vm, without_agent};

const STORAGE: &str = "00000000000000000000000009";
const SPARE: &str = "0000000000000000000000000A";
const SECOND: &str = "00000000000000000000000002";
const BLOCKED: Duration = Duration::from_millis(500);

fn digest() -> String {
    "a".repeat(64)
}

async fn booted() -> Harness {
    let harness = without_agent().boot().await;
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
             VALUES ('{STORAGE}', '{MAIN}', 'local', now())"
        ))
        .await
        .expect("a storage of the node");
    harness
}

async fn add(harness: &Harness, changes: Value) -> Reply {
    let mut params = json!({
        "from": "link",
        "name": "base",
        "url": "https://images.example.org/base.qcow2",
        "digest": digest(),
        "arch": "x86_64",
        "login": "debian",
        "minDiskMib": 4096,
        "audience": "everyone",
    });
    for (field, value) in changes.as_object().expect("changes by field") {
        params[field] = value.clone();
    }
    harness.call(Who::Admin, "vm.image.add", params).await
}

pub async fn image(harness: &Harness, changes: Value) -> Id {
    data(&add(harness, changes).await)["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("the id of an image")
}

async fn deliver(harness: &Harness, image: Id) {
    copy_on(harness, image, STORAGE, "ready").await;
}

async fn copy_on(harness: &Harness, image: Id, storage: &str, state: &str) {
    let digest = digest();
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO vm_image_copy (image_id, node_id, storage_id, digest, state) \
             VALUES ('{image}', '{MAIN}', '{storage}', '{digest}', '{state}')"
        ))
        .await
        .expect("a copy of an image");
}

pub fn refused(reply: &Reply, path: &str) -> Option<String> {
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, path, "{error:?}");
    error.fields[0].key.clone()
}

fn images(harness: &Harness) -> Arc<dyn Images> {
    harness
        .registry()
        .services()
        .get::<dyn Images>()
        .expect("the image module provides the images")
}

async fn listed(harness: &Harness, who: Who) -> Vec<Value> {
    let reply = harness.call(who, "vm.image.list", json!({})).await;
    data(&reply)["data"].as_array().expect("rows").clone()
}

pub async fn offered(harness: &Harness, who: Who) -> Vec<String> {
    let reply = harness.call(who, "vm.image.options", json!({})).await;
    data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| choice["value"].as_str().expect("a value").to_owned())
        .collect()
}

pub async fn sees(harness: &Harness, who: Who, account: Id, image: Id) -> bool {
    let db = Db::from_connection(harness.db().clone());
    let images = images(harness);
    let usable = images
        .usable_by(&db, &account)
        .await
        .expect("the images of an account")
        .iter()
        .any(|usable| usable.id == image);
    let direct = images
        .one_usable_by(&db, &image, &account)
        .await
        .expect("one image of an account");
    let listed = listed(harness, who)
        .await
        .iter()
        .any(|row| row["id"] == json!(image));
    let offered = offered(harness, who).await.contains(&image.to_string());
    assert_eq!(usable, direct.is_some(), "the trait agrees with itself");
    assert_eq!(listed, usable, "the list agrees with the trait");
    assert_eq!(offered, usable, "the options agree with the trait");
    listed
}

#[tokio::test]
async fn a_linked_image_needs_its_digest_and_an_https_address() {
    let harness = booted().await;
    for (field, value) in [
        ("digest", Value::Null),
        ("digest", json!("abc")),
        ("digest", json!("a".repeat(96))),
        ("digest", json!("a".repeat(129))),
        ("digest", json!("g".repeat(128))),
        ("url", json!("http://images.example.org/base.qcow2")),
        (
            "url",
            json!("https://root:secret@images.example.org/base.qcow2"),
        ),
        ("name", Value::Null),
        ("name", json!("base\u{a0}")),
        ("name", json!("ba\u{202e}se")),
        ("name", json!("base\u{85}x")),
        ("version", json!("13\u{200b}")),
        ("url", json!("https://[2001:db8::1]/base.qcow2")),
        ("arch", Value::Null),
        ("login", json!("Root")),
        ("minDiskMib", Value::Null),
    ] {
        refused(&add(&harness, json!({ field: value })).await, field);
    }
    assert!(rows(&harness, "SELECT id FROM vm_image").await.is_empty());
    let shouted = json!({
        "digest": "A".repeat(64),
        "url": "HTTPS://images.example.org/base.qcow2",
    });
    data(&add(&harness, shouted).await);
    let long = json!({ "name": "long", "digest": "C".repeat(128) });
    data(&add(&harness, long).await);
    assert_eq!(
        rows(
            &harness,
            "SELECT digest || ' ' || url FROM vm_image ORDER BY name"
        )
        .await,
        [digest(), "c".repeat(128)]
            .map(|digest| format!("{digest} https://images.example.org/base.qcow2"))
    );
}

#[tokio::test]
async fn an_image_of_the_catalogue_takes_its_facts_from_it_and_waits_for_its_digest() {
    let harness = booted().await;
    let unknown = json!({ "from": "catalog", "catalog": "nothing-x86_64" });
    refused(&add(&harness, unknown).await, "catalog");
    let chosen = json!({ "from": "catalog", "catalog": "debian-13-aarch64", "name": null });
    let added = add(&harness, chosen).await;
    let added = data(&added);
    assert_eq!(added["name"], json!("Debian 13 (aarch64)"));
    assert_eq!(added["arch"], json!("aarch64"));
    assert_eq!(added["login"], json!("debian"));
    assert_eq!(added["digest"], Value::Null);
    let url = added["url"].as_str().expect("an address");
    assert!(url.starts_with("https://cloud.debian.org/"), "{url}");

    let catalog = harness
        .call(
            Who::Admin,
            "vm.image.catalog.list",
            json!({ "search": "debian 13" }),
        )
        .await;
    let marks: Vec<(&Value, &Value)> = data(&catalog)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| (&row["name"], &row["added"]))
        .collect();
    assert_eq!(
        marks,
        [
            (&json!("Debian 13"), &json!(false)),
            (&json!("Debian 13 (aarch64)"), &json!(true)),
        ]
    );
    let filtered = json!({ "filters": [{ "key": "arch", "op": "eq", "value": "aarch64" }] });
    let reply = harness
        .call(Who::Admin, "vm.image.catalog.list", filtered)
        .await;
    refused(&reply, "filters[0].key");
}

#[tokio::test]
async fn an_entry_a_form_already_holds_is_found_by_its_id() {
    let harness = booted().await;
    for held in ["debian-13-x86_64", "debian-13-aarch64"] {
        let reply = harness
            .call(
                Who::Admin,
                "vm.image.catalog.options",
                json!({ "search": held }),
            )
            .await;
        let found: Vec<&Value> = data(&reply)["data"]
            .as_array()
            .expect("choices")
            .iter()
            .map(|choice| &choice["value"])
            .collect();
        assert_eq!(found, [held]);
    }
}

#[tokio::test]
async fn an_entry_no_node_can_run_says_so_and_stands_below_the_others() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let reply = harness
        .call(
            Who::Admin,
            "vm.image.catalog.options",
            json!({ "search": "debian 1" }),
        )
        .await;
    let offered: Vec<Value> = data(&reply)["data"]
        .as_array()
        .expect("choices")
        .iter()
        .map(|choice| json!([choice["label"], choice["hint"]]))
        .collect();
    assert_eq!(
        offered,
        [
            json!(["Debian 12", null]),
            json!(["Debian 13", null]),
            json!(["Debian 12 (aarch64)", "no node of this architecture"]),
            json!(["Debian 13 (aarch64)", "no node of this architecture"]),
        ]
    );
}

#[tokio::test]
async fn the_digest_of_an_image_and_of_its_copy_is_a_sha256_or_a_sha512() {
    let harness = booted().await;
    let id = image(&harness, json!({})).await;
    deliver(&harness, id).await;
    for table in ["vm_image", "vm_image_copy"] {
        for (sum, fits) in [
            ("b".repeat(64), true),
            ("b".repeat(128), true),
            ("b".repeat(63), false),
            ("b".repeat(96), false),
            ("b".repeat(129), false),
            ("B".repeat(128), false),
        ] {
            let kept = harness
                .db()
                .execute_unprepared(&format!("UPDATE {table} SET digest = '{sum}'"))
                .await;
            assert_eq!(kept.is_ok(), fits, "{table} {sum}");
        }
    }
}

#[tokio::test]
async fn a_name_is_taken_once_for_an_architecture() {
    let harness = booted().await;
    image(&harness, json!({})).await;
    assert_eq!(
        refused(&add(&harness, json!({})).await, "name").as_deref(),
        Some("vm.image.error.name")
    );
    image(&harness, json!({ "arch": "aarch64" })).await;
    let other = image(&harness, json!({ "name": "other" })).await;
    let renamed = harness
        .call(
            Who::Admin,
            "vm.image.edit",
            json!({ "id": other, "name": "base", "audience": "everyone" }),
        )
        .await;
    assert_eq!(
        refused(&renamed, "name").as_deref(),
        Some("vm.image.error.name")
    );
}

#[tokio::test]
async fn an_image_not_delivered_yet_is_said_so_to_the_operator_and_not_offered_to_a_customer() {
    let harness = booted().await;
    let id = image(&harness, json!({})).await;
    let row = listed(&harness, Who::Admin).await.remove(0);
    assert_eq!(row["delivery"], json!("waiting"));
    assert_eq!(row["onNodes"], json!("0 of 1"));
    assert_eq!(offered(&harness, Who::Admin).await, [id.to_string()]);
    assert!(listed(&harness, Who::A1).await.is_empty());
    assert!(offered(&harness, Who::A1).await.is_empty());

    deliver(&harness, id).await;
    let row = listed(&harness, Who::Admin).await.remove(0);
    assert_eq!(row["delivery"], json!("ready"));
    assert_eq!(row["onNodes"], json!("1 of 1"));
    assert_eq!(listed(&harness, Who::A1).await.len(), 1);
}

#[tokio::test]
async fn a_copy_that_is_not_ready_shows_the_image_to_no_customer() {
    let harness = booted().await;
    let id = image(&harness, json!({})).await;
    deliver(&harness, id).await;
    let node: Id = MAIN.parse().expect("the id of the first node");
    let storage: Id = STORAGE.parse().expect("the id of the storage");
    let db = Db::from_connection(harness.db().clone());
    for (state, told) in [
        ("waiting", "delivering"),
        ("fetching", "delivering"),
        ("checking", "delivering"),
        ("converting", "delivering"),
        ("failed", "failed"),
        ("dropping", "waiting"),
    ] {
        harness
            .db()
            .execute_unprepared(&format!("UPDATE vm_image_copy SET state = '{state}'"))
            .await
            .expect("a copy on its way");
        assert!(listed(&harness, Who::A1).await.is_empty(), "{state}");
        assert!(offered(&harness, Who::A1).await.is_empty(), "{state}");
        let row = listed(&harness, Who::Admin).await.remove(0);
        assert_eq!(row["delivery"], json!(told), "{state}");
        assert_eq!(row["onNodes"], json!("0 of 1"), "{state}");
        let known = images(&harness)
            .by_id(&db, &id)
            .await
            .expect("an answer")
            .expect("it");
        assert_eq!(known.ready_on(&node, &storage), None, "{state}");
    }
}

#[tokio::test]
async fn an_image_for_an_architecture_no_node_has_is_marked() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    image(&harness, json!({})).await;
    image(&harness, json!({ "name": "foreign", "arch": "aarch64" })).await;
    let marks: Vec<Value> = listed(&harness, Who::Admin)
        .await
        .iter()
        .map(|row| json!([row["name"], row["delivery"], row["onNodes"]]))
        .collect();
    assert_eq!(
        marks,
        [
            json!(["base", "waiting", "0 of 1"]),
            json!(["foreign", "unsupported", "0 of 0"])
        ]
    );
}

#[tokio::test]
async fn an_account_taken_off_an_image_no_longer_sees_it() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let chosen = json!({ "audience": "accounts", "accounts": [accounts.reseller] });
    let id = image(&harness, chosen).await;
    deliver(&harness, id).await;
    assert!(sees(&harness, Who::A1, accounts.a1, id).await);

    let moved = harness
        .call(
            Who::Admin,
            "vm.image.edit",
            json!({
                "id": id,
                "name": "base",
                "audience": "accounts",
                "accounts": [accounts.unrelated],
            }),
        )
        .await;
    data(&moved);
    assert!(!sees(&harness, Who::Reseller, accounts.reseller, id).await);
    assert!(!sees(&harness, Who::A1, accounts.a1, id).await);
    assert!(sees(&harness, Who::Unrelated, accounts.unrelated, id).await);
}

#[tokio::test]
async fn an_edit_that_names_no_accounts_keeps_the_ones_an_image_is_shown_to() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let chosen = json!({ "audience": "accounts", "accounts": [accounts.a1] });
    let id = image(&harness, chosen).await;
    let edit = async |changes: Value| {
        let mut params = json!({ "id": id, "name": "base", "audience": "accounts" });
        for (field, value) in changes.as_object().expect("changes by field") {
            params[field] = value.clone();
        }
        harness.call(Who::Admin, "vm.image.edit", params).await
    };
    let shown = async || {
        let read = harness
            .call(Who::Admin, "vm.image.get", json!({ "id": id }))
            .await;
        data(&read)["accounts"].clone()
    };
    data(&edit(json!({})).await);
    assert_eq!(shown().await, json!([accounts.a1]));
    let refusal = Some("vm.image.error.no_accounts");
    let nobody = edit(json!({ "accounts": [] })).await;
    assert_eq!(refused(&nobody, "accounts").as_deref(), refusal);
    assert_eq!(shown().await, json!([accounts.a1]));
    data(&edit(json!({ "audience": "admins" })).await);
    assert_eq!(shown().await, json!([]));
    assert_eq!(
        refused(&edit(json!({})).await, "accounts").as_deref(),
        refusal
    );
}

#[tokio::test]
async fn a_customer_sees_no_address_no_sum_and_nothing_of_the_operator() {
    let harness = booted().await;
    let id = image(&harness, json!({})).await;
    deliver(&harness, id).await;
    for who in [Who::A1, Who::Reseller] {
        let listed = listed(&harness, who).await;
        let text = Value::from(listed.clone()).to_string();
        assert!(!text.contains("images.example.org"), "{text}");
        assert!(!text.contains(&digest()), "{text}");
        for member in ["origin", "audience", "onNodes", "delivery"] {
            assert_eq!(listed[0][member], Value::Null, "{who:?} {member}");
        }
        for (function, params) in [
            ("vm.image.get", json!({ "id": id })),
            (
                "vm.image.edit",
                json!({ "id": id, "name": "mine", "audience": "everyone" }),
            ),
            ("vm.image.delete", json!({ "ids": [id] })),
            ("vm.image.add", json!({ "audience": "everyone" })),
            ("vm.image.catalog.list", json!({})),
            ("vm.image.catalog.options", json!({})),
        ] {
            let reply = harness.call(who, function, params).await;
            assert_eq!(
                reply.error().map(|error| error.code),
                Some(ErrorCode::Forbidden),
                "{who:?} {function}"
            );
        }
        for key in ["url", "audience"] {
            let params = json!({ "filters": [{ "key": key, "op": "eq", "value": "everyone" }] });
            let reply = harness.call(who, "vm.image.list", params).await;
            assert!(reply.error().is_some(), "{who:?} filters by {key}");
        }
    }
}

#[tokio::test]
async fn an_image_of_a_reseller_is_seen_by_its_customers_and_nobody_else() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let chosen = json!({ "audience": "accounts", "accounts": [accounts.reseller] });
    let id = image(&harness, chosen).await;
    deliver(&harness, id).await;
    assert!(sees(&harness, Who::Reseller, accounts.reseller, id).await);
    assert!(sees(&harness, Who::A1, accounts.a1, id).await);
    assert!(!sees(&harness, Who::Unrelated, accounts.unrelated, id).await);

    let hidden = harness
        .call(
            Who::Admin,
            "vm.image.edit",
            json!({ "id": id, "name": "base", "audience": "admins" }),
        )
        .await;
    data(&hidden);
    assert!(!sees(&harness, Who::Reseller, accounts.reseller, id).await);
    let db = Db::from_connection(harness.db().clone());
    let root = images(&harness)
        .one_usable_by(&db, &id, &accounts.root)
        .await
        .expect("the image of the installation");
    assert!(root.is_some());
}

#[tokio::test]
async fn an_image_is_ready_on_the_very_node_and_storage_that_hold_its_copy() {
    let harness = booted().await;
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
             VALUES ('{SPARE}', '{MAIN}', 'spare', now()); \
             INSERT INTO vm_node (id, cluster_id, name, created_at, updated_at) \
             VALUES ('{SECOND}', '{MAIN}', 'node-2', now(), now())"
        ))
        .await
        .expect("another storage and another node");
    let id = image(&harness, json!({})).await;
    let node: Id = MAIN.parse().expect("the id of the first node");
    let second: Id = SECOND.parse().expect("the id of the second node");
    let storage: Id = STORAGE.parse().expect("the id of the storage");
    let spare: Id = SPARE.parse().expect("the id of the spare storage");
    let db = Db::from_connection(harness.db().clone());
    let images = images(&harness);
    let waiting = images
        .by_id(&db, &id)
        .await
        .expect("an answer")
        .expect("it");
    assert!(waiting.copies.is_empty());
    assert_eq!(waiting.ready_on(&node, &storage), None);

    deliver(&harness, id).await;
    copy_on(&harness, id, SPARE, "failed").await;
    let half = images
        .by_id(&db, &id)
        .await
        .expect("an answer")
        .expect("it");
    let copy = half.ready_on(&node, &storage).expect("a ready copy");
    assert_eq!(copy.state, CopyState::Ready);
    assert_eq!(copy.digest, Some(digest()));
    assert_eq!(half.ready_on(&node, &spare), None);
    assert_eq!(half.ready_on(&second, &storage), None);
    assert_eq!((half.min_disk_mib, half.login.as_str()), (4096, "debian"));
    let row = listed(&harness, Who::Admin).await.remove(0);
    assert_eq!(row["onNodes"], json!("1 of 2"));
    assert_eq!(row["delivery"], json!("ready"));

    harness
        .db()
        .execute_unprepared("UPDATE vm_image_copy SET state = 'ready'")
        .await
        .expect("both copies are ready");
    let both = images
        .by_id(&db, &id)
        .await
        .expect("an answer")
        .expect("it");
    assert!(both.ready_on(&node, &spare).is_some());
    let row = listed(&harness, Who::Admin).await.remove(0);
    assert_eq!(row["onNodes"], json!("1 of 2"));
}

#[tokio::test]
async fn an_image_on_no_node_is_deleted_and_one_on_a_node_waits_for_the_node() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let nowhere = image(&harness, json!({ "name": "nowhere" })).await;
    let held = image(&harness, json!({})).await;
    deliver(&harness, held).await;
    let deleted = harness
        .call(
            Who::Admin,
            "vm.image.delete",
            json!({ "ids": [nowhere, held] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(2));
    assert_eq!(
        rows(&harness, "SELECT name || ' ' || state FROM vm_image").await,
        ["base deleting"]
    );
    assert_eq!(
        rows(&harness, "SELECT state FROM vm_image_copy").await,
        ["dropping"]
    );
    assert!(!sees(&harness, Who::A1, accounts.a1, held).await);
    assert!(offered(&harness, Who::Admin).await.is_empty());
    assert_eq!(
        listed(&harness, Who::Admin).await[0]["delivery"],
        json!("deleting")
    );
    let edited = harness
        .call(
            Who::Admin,
            "vm.image.edit",
            json!({ "id": held, "name": "base", "audience": "everyone" }),
        )
        .await;
    assert_eq!(
        edited.error().map(|error| error.key.as_str()),
        Some("vm.image.error.deleting")
    );
    image(&harness, json!({})).await;
}

#[tokio::test]
async fn an_image_taken_in_a_transaction_is_not_deleted_before_it_ends() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let id = image(&harness, json!({})).await;
    let hidden = image(&harness, json!({ "name": "hidden", "audience": "admins" })).await;
    let machine = Db::from_transaction(harness.db().begin().await.expect("a transaction"));
    let refused = images(&harness)
        .one_usable_by(&machine, &hidden, &accounts.a1)
        .await
        .expect("an answer about a hidden image");
    assert_eq!(refused, None);
    let taken = images(&harness)
        .one_usable_by(&machine, &id, &accounts.a1)
        .await
        .expect("the image of the machine");
    assert!(taken.is_some());

    let delete = harness.call(Who::Admin, "vm.image.delete", json!({ "ids": [id] }));
    tokio::pin!(delete);
    tokio::select! {
        reply = &mut delete => panic!("the delete did not wait: {:?}", reply.error()),
        () = tokio::time::sleep(BLOCKED) => {}
    }
    machine
        .into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the transaction is committed");
    data(&delete.await);
}
