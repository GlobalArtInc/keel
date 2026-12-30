use std::collections::BTreeSet;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::names::STORAGE_PREPARE;
use keel_vm_agent::testing::FakeImage;

use crate::advance::{DISK_MIB, IMAGES, Stand, calls, file_of};
use crate::support::{self, data, eventually, execute, machine, rows};
use crate::tending::{STATES, TASKS};

const PREPARED: &str = "SELECT storage.name || ' ' || state.prepared FROM vm_node_storage_state state \
    JOIN vm_node_storage storage ON storage.id = state.storage_id ORDER BY 1";
const NAMES: &str = "SELECT name FROM vm_node_storage ORDER BY 1";
const DELETING: &str = "SELECT name FROM vm_node_storage WHERE deleting ORDER BY 1";
const FINISHED: &str =
    "SELECT count(*)::text FROM audit_call WHERE function = 'vm.node.storage.finish'";
const READY: &str = "local ready -";

impl Stand {
    async fn storages(&self, names: &str) -> Vec<String> {
        let sql = format!("SELECT id FROM vm_node_storage WHERE name IN ({names})");
        rows(&self.panel, &sql).await
    }

    async fn delete_storages(&self, names: &str) -> Reply {
        let ids = json!({ "ids": self.storages(names).await });
        let function = "vm.node.storage.delete";
        self.panel.call(Who::Admin, function, ids).await
    }

    fn is_mounted(&self, is_mounted: bool) {
        let facts = self.node.facts();
        facts.change(|facts| facts.storage.present = is_mounted);
    }

    async fn is_deleted_while_it_is_away(&self) {
        self.is_mounted(false);
        self.looked().await;
        let deleted = self.delete_storages("'local'").await;
        assert_eq!(data(&deleted)["deleted"], json!(1));
        for _ in 0..3 {
            self.looked().await;
        }
        assert_eq!(rows(&self.panel, DELETING).await, ["local"]);
        assert_eq!(rows(&self.panel, FINISHED).await, ["0"]);
    }

    async fn reason(&self) -> Value {
        let function = "vm.node.storage.list";
        let listed = self.panel.call(Who::Admin, function, json!({})).await;
        let rows = data(&listed)["data"].as_array().expect("rows");
        let mut spare = rows.iter().filter(|row| row["name"] == json!("spare"));
        spare.next().expect("the spare storage")["reason"].clone()
    }
}

#[tokio::test]
async fn a_created_storage_is_prepared_and_takes_images_without_another_look_at_the_node() {
    let stand = Stand::tended().await;
    stand.mounts_a_spare_one();
    stand.looked().await;
    assert_eq!(calls(&stand.node, STORAGE_PREPARE), 0);
    stand.add_storage("spare").await;
    eventually("the storage", async || {
        rows(&stand.panel, PREPARED).await == ["local true", "spare true"]
    })
    .await;
    assert_eq!(calls(&stand.node, STORAGE_PREPARE), 1);
}

#[tokio::test]
async fn a_storage_the_node_refuses_says_why_and_is_asked_for_again_after_a_restart_of_the_node() {
    let stand = Stand::tended().await;
    stand.mounts_a_spare_one();
    stand.node.volumes().are_of_the_system(true);
    stand.looked().await;
    stand.add_storage("spare").await;
    eventually("the reason", async || stand.reason().await.is_string()).await;
    stand.node.volumes().are_of_the_system(false);
    stand.looked().await;
    assert_eq!(calls(&stand.node, STORAGE_PREPARE), 1);
    assert_eq!(
        rows(&stand.panel, PREPARED).await,
        ["local true", "spare false"]
    );

    let rebooted = Some("another-boot".to_owned());
    stand.node.facts().change(|facts| facts.boot_id = rebooted);
    eventually("the storage", async || {
        stand.poll().await;
        rows(&stand.panel, PREPARED).await == ["local true", "spare true"]
    })
    .await;
    assert_eq!(calls(&stand.node, STORAGE_PREPARE), 2);
    assert!(stand.reason().await.is_null());
}

#[tokio::test]
async fn a_storage_with_nothing_but_images_goes_after_them_and_one_with_a_disk_stays() {
    let stand = Stand::tended().await;
    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    stand.arrives(&file, &[READY]).await;
    let customer = stand.panel.fixtures().accounts.a1;
    machine(&stand.panel, customer, support::Machine::default()).await;

    let refused = stand.delete_storages("'local', 'fast-shelf'").await;
    let refused = refused.error().expect("a refusal");
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.key, "vm.node.error.storage_used");
    stand.looked().await;
    assert_eq!(rows(&stand.panel, STATES).await, [READY]);

    let deleted = stand.delete_storages("'local'").await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("the end of the storage", async || {
        stand.poll().await;
        rows(&stand.panel, NAMES).await == ["fast-shelf"]
    })
    .await;
    assert_eq!(stand.files("images"), BTreeSet::new());
    assert_eq!(rows(&stand.panel, STATES).await, Vec::<String>::new());
    assert_eq!(rows(&stand.panel, IMAGES).await, ["base active 10240"]);
}

#[tokio::test]
async fn an_image_deleted_while_its_storage_is_away_waits_for_it_without_a_task_at_every_look() {
    let stand = Stand::tended().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    stand.arrives(&file, &[READY]).await;
    stand.tasks_are(&["done"]).await;
    stand.is_mounted(false);
    stand.poll().await;
    stand.delete(image).await;
    for _ in 0..3 {
        stand.looked().await;
    }
    assert_eq!(rows(&stand.panel, STATES).await, ["local dropping -"]);
    assert_eq!(rows(&stand.panel, TASKS).await, ["done"]);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));

    stand.is_mounted(true);
    eventually("the end of the image", async || {
        stand.poll().await;
        rows(&stand.panel, IMAGES).await.is_empty()
    })
    .await;
    assert_eq!(stand.files("images"), BTreeSet::new());
}

#[tokio::test]
async fn a_storage_deleted_while_it_is_away_goes_once_it_is_back_with_one_record_of_the_end() {
    let stand = Stand::tended().await;
    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    stand.arrives(&file, &[READY]).await;
    stand.is_deleted_while_it_is_away().await;

    stand.is_mounted(true);
    eventually("the end of the storage", async || {
        stand.poll().await;
        rows(&stand.panel, NAMES).await.is_empty()
    })
    .await;
    assert_eq!(stand.files("images"), BTreeSet::new());
    let is_written_down = async || rows(&stand.panel, FINISHED).await == ["1"];
    eventually("the record of the end", is_written_down).await;
}

#[tokio::test]
async fn a_storage_that_got_a_disk_while_it_was_being_deleted_stays() {
    let stand = Stand::tended().await;
    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    stand.arrives(&file, &[READY]).await;
    let customer = stand.panel.fixtures().accounts.a1;
    machine(&stand.panel, customer, support::Machine::default()).await;
    stand.is_deleted_while_it_is_away().await;

    let sql =
        "UPDATE vm_disk SET storage_id = (SELECT id FROM vm_node_storage WHERE name = 'local')";
    execute(&stand.panel, sql).await;
    stand.looked().await;
    assert_eq!(rows(&stand.panel, DELETING).await, Vec::<String>::new());
    assert_eq!(rows(&stand.panel, NAMES).await, ["fast-shelf", "local"]);
}
