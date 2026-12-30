use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions};
use keel_system::cron::api::owner;
use keel_testkit::{Harness, tokio};

use crate::support::{MAIN, execute, rows, without_agent};

const STORAGE: &str = "00000000000000000000000009";
const SPARE: &str = "0000000000000000000000000A";
const FOREIGN: &str = "0000000000000000000000000B";
const NEWS: &str = "SELECT count(*)::text FROM keel_outbox WHERE type = 'vm.image.copy.changed'";
const IMAGES: &str = "SELECT name || ' ' || state || ' ' || min_disk_mib FROM vm_image ORDER BY 1";
const STEPS: [&str; 6] = ["work", "digest", "inspect", "convert", "publish", "cancel"];

struct Stand(Harness);

impl Stand {
    async fn new() -> Self {
        let harness = without_agent().boot().await;
        execute(
            &harness,
            &format!(
                "INSERT INTO vm_node_cluster (id, name, created_at, updated_at) \
                     VALUES ('{SPARE}', 'spare', now(), now()); \
                 INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
                     VALUES ('{STORAGE}', '{MAIN}', 'local', now()), ('{FOREIGN}', '{SPARE}', 'far', now()); \
                 INSERT INTO vm_node_storage_state (storage_id, node_id, total_mib, free_mib, clones, seen_at) \
                     VALUES ('{STORAGE}', '{MAIN}', 1000, 1000, TRUE, now())"
            ),
        )
        .await;
        Self(harness)
    }

    async fn image(&self, name: &str) -> Id {
        let id = Id::generate();
        let digest = "a".repeat(64);
        let sql = format!(
            "INSERT INTO vm_image (id, name, family, arch, url, digest, min_disk_mib, login, firmware, \
                                   audience, created_at, updated_at) \
             VALUES ('{id}', '{name}', 'debian', 'x86_64', 'https://images.example.org/a', '{digest}', \
                     4096, 'debian', 'uefi', 'everyone', now(), now())"
        );
        execute(&self.0, &sql).await;
        id
    }

    async fn ask(&self, image: Id, storage: &str, change: Value) -> Result<Value> {
        let params = json!({ "image": image, "node": MAIN, "storage": storage, "change": change });
        self.call("vm.image.copy.change", params).await
    }

    async fn call(&self, func: &str, params: Value) -> Result<Value> {
        let caller = self.0.registry().services().get::<dyn Caller>();
        caller
            .expect("the kernel provides the caller")
            .call(owner(), func, params, CallerOptions::default())
            .await
    }

    async fn told_of_a_stray(&self, digest: &str, change: Value) -> String {
        let params =
            json!({ "node": MAIN, "storage": STORAGE, "digest": digest, "change": change });
        let answer = self.call("vm.image.stray.change", params).await;
        let answer = answer.expect("a verdict");
        answer["verdict"].as_str().expect("a word").to_owned()
    }

    async fn told(&self, image: Id, change: Value) -> String {
        let answer = self.ask(image, STORAGE, change).await.expect("a verdict");
        answer["verdict"].as_str().expect("a word").to_owned()
    }

    async fn copy(&self, image: Id) -> Option<Value> {
        let sql = format!(
            "SELECT to_json(copy)::text FROM vm_image_copy copy WHERE image_id = '{image}'"
        );
        let found = rows(&self.0, &sql).await.pop();
        found.map(|copy| serde_json::from_str(&copy).expect("a row"))
    }

    async fn claimed(&self, image: Id) -> Value {
        assert_eq!(self.told(image, json!("claim")).await, "changed");
        self.copy(image).await.expect("a copy")["numbers"].clone()
    }

    async fn ready(&self, image: Id) {
        let work = self.claimed(image).await["work"].clone();
        let ready = json!({ "ready": { "work": work, "digest": "a".repeat(64), "disk": 10240 } });
        assert_eq!(self.told(image, ready).await, "changed");
    }

    async fn drop_images(&self) {
        let sql = "UPDATE vm_image SET state = 'deleting' WHERE name LIKE 'old%'; \
             UPDATE vm_image_copy SET state = 'dropping' \
             WHERE image_id IN (SELECT id FROM vm_image WHERE state = 'deleting')";
        execute(&self.0, sql).await;
    }

    async fn news(&self) -> Vec<String> {
        rows(&self.0, NEWS).await
    }
}

#[tokio::test]
async fn an_attempt_has_all_its_numbers_at_once_and_a_foreign_work_changes_nothing() {
    let stand = Stand::new().await;
    let image = stand.image("base").await;
    let numbers = stand.claimed(image).await;
    for step in STEPS {
        assert!(numbers[step].is_string(), "{step}: {numbers}");
    }
    assert_eq!(numbers["target"], json!("a".repeat(64)));
    let work = numbers["work"].clone();
    let step = |work: &Value| json!({ "step": { "work": work, "state": "fetching" } });
    assert_eq!(stand.told(image, step(&work)).await, "changed");
    assert_eq!(stand.news().await, ["2"]);

    let other = json!(Id::generate());
    let ready =
        |work: &Value| json!({ "ready": { "work": work, "digest": "b".repeat(64), "disk": 1 } });
    for change in [
        json!("claim"),
        step(&work),
        step(&other),
        ready(&other),
        json!({ "renew": { "work": other, "queued": false } }),
        json!({ "failed": { "work": other, "error": "vm.image.error.digest", "held": false } }),
        json!({ "lost": { "digest": "a".repeat(64) } }),
        json!("drop"),
        json!({ "gone": { "drop": other } }),
    ] {
        assert_eq!(stand.told(image, change.clone()).await, "kept", "{change}");
    }
    let copy = stand.copy(image).await.expect("a copy");
    assert_eq!(
        (&copy["state"], &copy["numbers"]),
        (&json!("fetching"), &numbers)
    );
    assert_eq!(stand.news().await, ["2"]);
}

#[tokio::test]
async fn a_ready_copy_raises_the_smallest_disk_and_a_lost_one_begins_again() {
    let stand = Stand::new().await;
    let image = stand.image("base").await;
    stand.ready(image).await;
    assert_eq!(rows(&stand.0, IMAGES).await, ["base active 10240"]);
    assert_eq!(stand.told(image, json!("claim")).await, "kept");
    let lost = |digest: &str| json!({ "lost": { "digest": digest.repeat(64) } });
    assert_eq!(stand.told(image, lost("b")).await, "kept");
    assert_eq!(stand.told(image, lost("a")).await, "changed");
    let copy = stand.copy(image).await.expect("a copy");
    assert_eq!(
        (&copy["state"], &copy["digest"]),
        (&json!("waiting"), &Value::Null)
    );
    assert!(stand.claimed(image).await["work"].is_string());
}

#[tokio::test]
async fn the_sixth_interruption_in_a_row_fails_and_a_queue_is_no_interruption() {
    let stand = Stand::new().await;
    let image = stand.image("base").await;
    let mut work = stand.claimed(image).await["work"].clone();
    for (round, queued) in [false, false, true, false, true, false, false]
        .into_iter()
        .enumerate()
    {
        let renew = json!({ "renew": { "work": work, "queued": queued } });
        assert_eq!(stand.told(image, renew).await, "changed", "{round}");
        let copy = stand.copy(image).await.expect("a copy");
        assert_eq!(copy["state"], json!("waiting"), "{round}");
        assert_ne!(copy["numbers"]["work"], work, "{round}");
        work = copy["numbers"]["work"].clone();
    }
    let renew = json!({ "renew": { "work": work, "queued": false } });
    assert_eq!(stand.told(image, renew).await, "changed");
    let copy = stand.copy(image).await.expect("a copy");
    assert_eq!(copy["state"], json!("failed"));
    assert_eq!(copy["error"], json!("vm.image.error.interrupted"));
    assert_eq!(stand.claimed(image).await["attempts"], json!(0));
}

#[tokio::test]
async fn a_failure_keeps_its_reason_and_the_work_the_node_has_not_cancelled_yet() {
    let stand = Stand::new().await;
    let image = stand.image("base").await;
    let work = stand.claimed(image).await["work"].clone();
    let failed = |held: bool| {
        json!({ "failed": {
            "work": work, "error": "vm.image.error.digest", "detail": "another sum", "held": held,
        } })
    };
    for held in [true, false] {
        assert_eq!(stand.told(image, failed(held)).await, "changed");
        let copy = stand.copy(image).await.expect("a copy");
        assert_eq!(copy["state"], json!("failed"));
        assert_eq!(copy["error"], json!("vm.image.error.digest"));
        assert_eq!(copy["error_detail"], json!("another sum"));
        assert_eq!(copy["numbers"]["work"] == work, held, "{copy}");
        if held {
            assert_eq!(stand.told(image, json!("claim")).await, "kept");
        }
        assert_eq!(copy["numbers"]["target"], json!("a".repeat(64)));
    }
    stand.claimed(image).await;
    assert_eq!(
        stand.copy(image).await.expect("a copy")["error"],
        Value::Null
    );
}

#[tokio::test]
async fn a_file_two_images_share_goes_with_the_last_of_them_and_a_new_copy_waits_for_that() {
    let stand = Stand::new().await;
    let [old, older, base] = [
        stand.image("old").await,
        stand.image("older").await,
        stand.image("base").await,
    ];
    for image in [old, older] {
        stand.ready(image).await;
    }
    execute(
        &stand.0,
        &format!(
            "UPDATE vm_image SET state = 'deleting' WHERE id = '{old}'; \
             UPDATE vm_image_copy SET state = 'dropping' WHERE image_id = '{old}'"
        ),
    )
    .await;
    assert_eq!(stand.told(old, json!("drop")).await, "changed");
    assert_eq!(stand.copy(old).await, None);
    let left = ["base active 4096", "older active 10240"];
    assert_eq!(rows(&stand.0, IMAGES).await, left);

    stand.drop_images().await;
    assert_eq!(stand.told(base, json!("claim")).await, "wait");
    assert_eq!(stand.copy(base).await, None);
    assert_eq!(stand.told(older, json!("drop")).await, "changed");
    let drop = stand.copy(older).await.expect("a copy")["numbers"]["drop"].clone();
    assert!(drop.is_string());
    assert_eq!(stand.told(older, json!("drop")).await, "kept");
    assert_eq!(stand.told(base, json!("claim")).await, "wait");
    assert_eq!(
        stand.told(older, json!({ "gone": { "drop": drop } })).await,
        "changed"
    );
    assert_eq!(rows(&stand.0, IMAGES).await, ["base active 4096"]);
    stand.claimed(base).await;
}

#[tokio::test]
async fn a_lost_copy_of_a_deleted_image_still_takes_its_file_off_the_node() {
    let stand = Stand::new().await;
    let image = stand.image("old").await;
    stand.ready(image).await;
    let lost = json!({ "lost": { "digest": "a".repeat(64) } });
    assert_eq!(stand.told(image, lost).await, "changed");
    stand.drop_images().await;
    assert_eq!(stand.told(image, json!("drop")).await, "changed");
    let copy = stand.copy(image).await.expect("a copy");
    assert!(copy["numbers"]["drop"].is_string(), "{copy}");
    assert_eq!(copy["numbers"]["target"], json!("a".repeat(64)));
}

#[tokio::test]
async fn a_neighbour_on_its_way_keeps_the_shared_file_and_a_failed_one_does_not() {
    let stand = Stand::new().await;
    let [old, older, base] = [
        stand.image("old").await,
        stand.image("older").await,
        stand.image("base").await,
    ];
    for image in [old, older] {
        stand.ready(image).await;
    }
    let work = stand.claimed(base).await["work"].clone();
    let step = json!({ "step": { "work": work, "state": "fetching" } });
    assert_eq!(stand.told(base, step).await, "changed");
    stand.drop_images().await;
    assert_eq!(stand.told(old, json!("drop")).await, "changed");
    assert_eq!(stand.copy(old).await, None);

    let failed = json!({ "failed": {
        "work": work, "error": "vm.image.error.digest", "held": false,
    } });
    assert_eq!(stand.told(base, failed).await, "changed");
    assert_eq!(stand.told(older, json!("drop")).await, "changed");
    let copy = stand.copy(older).await.expect("a copy");
    assert!(copy["numbers"]["drop"].is_string(), "{copy}");
}

#[tokio::test]
async fn a_storage_the_node_does_not_have_or_the_panel_deletes_gets_no_copy() {
    let stand = Stand::new().await;
    let image = stand.image("base").await;
    let refused = stand.ask(image, FOREIGN, json!("claim")).await;
    assert_eq!(refused.unwrap_err().key(), "keel.error.not_found");
    assert_eq!(stand.copy(image).await, None);
    execute(&stand.0, "UPDATE vm_node_storage SET deleting = TRUE").await;
    let refused = stand.ask(image, STORAGE, json!("claim")).await;
    assert_eq!(refused.unwrap_err().key(), "keel.error.not_found");
    assert_eq!(stand.copy(image).await, None);
    execute(&stand.0, "UPDATE vm_node_storage SET deleting = FALSE").await;
    execute(
        &stand.0,
        "UPDATE vm_image SET digest = NULL, catalog = 'debian-13'",
    )
    .await;
    let refused = stand.ask(image, STORAGE, json!("claim")).await;
    assert_eq!(refused.unwrap_err().key(), "vm.image.error.no_digest");
}

#[tokio::test]
async fn only_a_file_of_nobody_is_given_up_and_an_image_that_needs_it_waits_until_it_is_gone() {
    let stand = Stand::new().await;
    let [sum, other] = ["a", "b"].map(|digit| digit.repeat(64));
    let image = stand.image("base").await;
    assert_eq!(stand.told_of_a_stray(&sum, json!("erase")).await, "kept");
    let sql = format!("UPDATE vm_image SET digest = '{other}'");
    stand.claimed(image).await;
    execute(&stand.0, &sql).await;
    for sum in [&sum, &other] {
        let told = stand.told_of_a_stray(sum, json!("erase")).await;
        assert_eq!(told, "kept", "{sum}");
    }

    let sql = format!(
        "DELETE FROM vm_image_copy; UPDATE vm_image SET digest = '{}'",
        "c".repeat(64)
    );
    execute(&stand.0, &sql).await;
    assert_eq!(stand.told_of_a_stray(&sum, json!("erase")).await, "changed");
    assert_eq!(stand.told_of_a_stray(&sum, json!("erase")).await, "kept");
    execute(&stand.0, &format!("UPDATE vm_image SET digest = '{sum}'")).await;
    assert_eq!(stand.told(image, json!("claim")).await, "wait");
    let foreign = json!({ "erased": { "operation": Id::generate() } });
    assert_eq!(stand.told_of_a_stray(&sum, foreign).await, "kept");
    let operation = rows(&stand.0, "SELECT operation FROM vm_image_stray").await;
    let erased = json!({ "erased": { "operation": operation[0] } });
    assert_eq!(stand.told_of_a_stray(&sum, erased).await, "changed");
    assert_eq!(stand.told(image, json!("claim")).await, "changed");
}
