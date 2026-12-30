use std::collections::BTreeSet;

use keel::prelude::*;
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::names::{IMAGE_DROP, JOB_START};
use keel_vm_agent::testing::{Break, FakeImage};

use crate::advance::{
    DISK_MIB, IMAGES, Stand, calls, cancels, end_the_jobs, file_of, reboot, running,
};
use crate::images::{image, offered};
use crate::support::{data, eventually, problems, rows};
use crate::tending::{STATES, TASKS};

const FILE: &str = "debian-13-genericcloud-amd64.qcow2";
const SUMS: &str = "SELECT concat_ws(' ', digest, version) FROM vm_image";
const READY: &str = "local ready -";
const ANOTHER_SUM: &str = "vm.image.error.digest";

impl Stand {
    pub async fn with(list: &FakeImage) -> (Self, Id) {
        let stand = Self::tended().await;
        stand.publishes(list);
        let image = stand.of_the_catalogue().await;
        (stand, image)
    }

    async fn of_the_catalogue(&self) -> Id {
        let chosen = json!({ "from": "catalog", "catalog": "debian-13-x86_64" });
        image(&self.panel, chosen).await
    }

    pub fn publishes(&self, file: &FakeImage) {
        self.lists(Some(format!("{}  {FILE}\n", file.digest())));
    }

    async fn refresh(&self, image: Id) -> Reply {
        let id = json!({ "id": image });
        self.panel.call(Who::Admin, "vm.image.refresh", id).await
    }

    pub async fn refreshed(&self, image: Id) -> Value {
        data(&self.refresh(image).await)["refreshed"].clone()
    }

    pub async fn retried(&self, image: Id) -> Value {
        let ids = json!({ "ids": [image] });
        let reply = self.panel.call(Who::Admin, "vm.image.retry", ids).await;
        data(&reply)["retried"].clone()
    }

    pub async fn never_lacks(&self, image: Id, file: &FakeImage) {
        eventually("the new file alone", async || {
            self.poll().await;
            file.deliver(self.node.jobs());
            assert_eq!(offered(&self.panel, Who::A1).await, [image.to_string()]);
            let copy = self.copies().await.remove(0);
            copy["digest"] == json!(file.digest()) && copy["numbers"]["old"].is_null()
        })
        .await;
        assert_eq!(rows(&self.panel, STATES).await, [READY]);
        assert_eq!(self.files("images"), BTreeSet::from([file_of(file)]));
    }
}

pub fn versions() -> [FakeImage; 2] {
    ["one", "two"].map(|text| FakeImage::new(text, DISK_MIB).known_by_sha512())
}

fn refusal(reply: &Reply) -> &str {
    &reply.error().expect("a refusal").key
}

#[tokio::test]
async fn an_image_of_the_catalogue_takes_its_sum_from_the_list_and_its_version_from_the_day() {
    let [file, _] = versions();
    let (stand, image) = Stand::with(&file).await;
    stand.arrives(&file, &[READY]).await;
    let day = stand.panel.clock().now().date_naive();
    let known = [format!("{} {day}", file.digest())];
    assert_eq!(rows(&stand.panel, SUMS).await, known);
    stand.tasks_are(&["done"]).await;

    let copies = stand.copies().await;
    assert_eq!(stand.refreshed(image).await, json!(0));
    stand.looked().await;
    assert_eq!(rows(&stand.panel, SUMS).await, known);
    assert_eq!(stand.copies().await, copies);
    assert_eq!(rows(&stand.panel, TASKS).await, ["done"]);
}

#[tokio::test]
async fn a_file_replaced_after_its_list_was_read_is_fetched_once_more_with_a_new_list() {
    for (is_listed, state) in [(true, READY), (false, "local failed vm.image.error.digest")] {
        let [listed, replaced] = versions();
        let (stand, _) = Stand::with(&listed).await;
        let is_asked = async || calls(&stand.node, JOB_START) > 0;
        eventually("the first fetch", is_asked).await;
        if is_listed {
            stand.publishes(&replaced);
        }
        stand.arrives(&replaced, &[state]).await;
        assert_eq!(stand.works().await.len(), 2, "{state}");
    }
}

#[tokio::test]
async fn an_image_stays_with_the_customers_while_a_new_file_takes_the_place_of_the_old_one() {
    let [old, new] = versions();
    let (stand, image) = Stand::with(&old).await;
    stand.arrives(&old, &[READY]).await;
    stand.publishes(&new);
    assert_eq!(stand.refreshed(image).await, json!(1));
    assert_eq!(stand.refreshed(image).await, json!(1));
    stand.never_lacks(image, &new).await;
    assert_eq!(calls(&stand.node, IMAGE_DROP), 1);
    assert_eq!(stand.works().await.len(), 2);
}

#[tokio::test]
async fn a_panel_stopped_between_the_new_file_and_the_end_of_the_old_one_erases_it_later() {
    for side in [Break::Before, Break::After] {
        let [old, new] = versions();
        let (stand, image) = Stand::with(&old).await;
        stand.arrives(&old, &[READY]).await;
        for nth in 1..=100 {
            stand.node.break_at(IMAGE_DROP, nth, side);
        }
        stand.publishes(&new);
        assert_eq!(stand.refreshed(image).await, json!(1));
        eventually("the new file", async || {
            new.deliver(stand.node.jobs());
            stand.copies().await[0]["numbers"]["old"]["digest"] == json!(old.digest())
        })
        .await;
        assert_eq!(stand.copies().await[0]["digest"], json!(new.digest()));
        let stand = stand.restarted().await;
        stand.publishes(&new);
        stand.never_lacks(image, &new).await;
    }
}

#[tokio::test]
async fn an_image_deleted_while_it_is_refreshed_leaves_neither_file_behind() {
    let [old, new] = versions();
    let (stand, image) = Stand::with(&old).await;
    stand.arrives(&old, &[READY]).await;
    stand.publishes(&new);
    assert_eq!(stand.refreshed(image).await, json!(1));
    let is_fetched = async || !running(&stand.node).is_empty();
    eventually("the fetch of the new file", is_fetched).await;
    stand.delete(image).await;
    eventually("the cancel", async || cancels(&stand.node) > 0).await;
    end_the_jobs(&stand.node);
    eventually("the end of the image", async || {
        stand.poll().await;
        rows(&stand.panel, IMAGES).await.is_empty()
    })
    .await;
    for folder in ["images", "work"] {
        assert_eq!(stand.files(folder), BTreeSet::new(), "{folder}");
    }
}

#[tokio::test]
async fn a_refresh_that_fails_leaves_the_old_file_and_a_problem_until_it_is_tried_again() {
    let [old, new] = versions();
    let (stand, image) = Stand::with(&old).await;
    stand.arrives(&old, &[READY]).await;
    stand.publishes(&new);
    assert_eq!(stand.refreshed(image).await, json!(1));
    let damaged = FakeImage::new("damaged", DISK_MIB);
    let failed = format!("local ready {ANOTHER_SUM}");
    stand.arrives(&damaged, &[&failed]).await;
    assert_eq!(offered(&stand.panel, Who::A1).await, [image.to_string()]);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&old)]));
    let raised = ["vm.image.copy.failed warning base"];
    assert_eq!(problems(&stand.panel).await, raised);

    assert_eq!(stand.retried(image).await, json!(1));
    stand.never_lacks(image, &new).await;
    assert!(problems(&stand.panel).await.is_empty());
}

#[tokio::test]
async fn a_refresh_in_a_storage_the_node_offers_no_more_ends_with_the_reason_and_gets_no_task() {
    const GONE: &str = "local ready vm.image.error.storage";
    let [old, new] = versions();
    let (stand, image) = Stand::with(&old).await;
    stand.arrives(&old, &[READY]).await;
    stand.tasks_are(&["done"]).await;
    stand.offers(&[]);
    stand.looked().await;
    stand.publishes(&new);
    assert_eq!(stand.refreshed(image).await, json!(1));
    for is_tried_again in [false, true] {
        if is_tried_again {
            assert_eq!(stand.retried(image).await, json!(1));
        }
        stand.settles(GONE).await;
        assert_eq!(rows(&stand.panel, TASKS).await, ["done"]);
    }

    stand.offers(&["local"]);
    stand.looked().await;
    assert_eq!(stand.retried(image).await, json!(1));
    stand.never_lacks(image, &new).await;
}

#[tokio::test]
async fn a_list_nobody_can_read_refuses_a_delivery_that_begins_and_not_one_that_goes_on() {
    let [file, _] = versions();
    let stand = Stand::tended().await;
    let image = stand.of_the_catalogue().await;
    stand.settles("local failed vm.image.error.fetch").await;

    stand.publishes(&file);
    assert_eq!(stand.retried(image).await, json!(1));
    let is_fetched = async || !running(&stand.node).is_empty();
    eventually("the fetch", is_fetched).await;
    stand.lists(None);
    reboot(&stand.node, 1);
    stand.arrives(&file, &[READY]).await;
    assert_eq!(stand.works().await.len(), 2);
}

#[tokio::test]
async fn a_failed_delivery_is_a_problem_until_somebody_asks_for_another_try() {
    let stand = Stand::tended().await;
    let [file, other] = ["base", "another file"].map(|text| FakeImage::new(text, DISK_MIB));
    let image = stand.image("base", &file).await;
    let failed = format!("local failed {ANOTHER_SUM}");
    stand.arrives(&other, &[&failed]).await;
    let raised = ["vm.image.copy.failed warning base"];
    assert_eq!(problems(&stand.panel).await, raised);

    assert_eq!(stand.retried(image).await, json!(1));
    assert_eq!(stand.retried(image).await, json!(0));
    stand.arrives(&file, &[READY]).await;
    assert!(problems(&stand.panel).await.is_empty());
}

#[tokio::test]
async fn a_list_without_the_file_changes_nothing_and_an_image_by_a_link_has_no_list() {
    const NO_SUM: &str = "vm.image.error.sums";
    let [file, _] = versions();
    let (stand, image) = Stand::with(&file).await;
    stand.arrives(&file, &[READY]).await;
    let [images, copies] = [
        rows(&stand.panel, SUMS).await,
        rows(&stand.panel, STATES).await,
    ];
    stand.lists(Some(format!("{}  another.qcow2\n", file.digest())));
    assert_eq!(refusal(&stand.refresh(image).await), NO_SUM);
    assert_eq!(rows(&stand.panel, SUMS).await, images);
    assert_eq!(rows(&stand.panel, STATES).await, copies);

    let linked = stand.image("linked", &file).await;
    let refused = stand.refresh(linked).await;
    assert_eq!(refusal(&refused), "vm.image.error.no_catalog");
}
