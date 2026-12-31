use std::collections::BTreeSet;
use std::fs;

use keel::sdk::chrono::TimeDelta;
use keel_testkit::tokio;
use keel_vm_agent::names::{IMAGE_DROP, IMAGE_LIST, JOB_START};
use keel_vm_agent::testing::{Break, FakeImage};

use crate::advance::{DISK_MIB, IMAGES, Stand, calls, file_of, published};
use crate::support::{MAIN, eventually, rows};

const ERASED: &str = "SELECT concat_ws(' ', params_redacted ->> 'node', params_redacted ->> 'storage', \
    params_redacted ->> 'digest', after ->> 'verdict') \
    FROM audit_call WHERE function = 'vm.image.stray.change' AND params_redacted ->> 'change' = 'erase'";
const MARKS: &str = "SELECT count(*)::text FROM vm_image_stray";
const OFFERED: &str = "SELECT count(*)::text FROM vm_node_storage_state";
const STORAGE: &str = "SELECT id FROM vm_node_storage";
const LISTED_EVERY: TimeDelta = TimeDelta::minutes(5);
const STEP: TimeDelta = TimeDelta::minutes(30);

impl Stand {
    async fn left_behind(&self, name: &str) -> FakeImage {
        let file = FakeImage::new(name, DISK_MIB);
        let image = self.image(name, &file).await;
        self.arrives(&file, &["local ready -", "local ready -"])
            .await;
        self.is_there(false).await;
        self.delete(image).await;
        eventually("the end of the image", async || {
            self.poll().await;
            rows(&self.panel, IMAGES).await == ["kept active 10240"]
        })
        .await;
        self.is_there(true).await;
        self.watched_for(LISTED_EVERY).await;
        file
    }

    async fn watched_for(&self, time: TimeDelta) {
        let clock = self.panel.clock();
        let end = clock.now() + time;
        while clock.now() < end {
            clock.advance(STEP.min(end - clock.now()));
            self.looked().await;
        }
    }

    async fn is_there(&self, is_there: bool) {
        self.offers(if is_there { &["local"] } else { &[] });
        let expected = [u8::from(is_there).to_string()];
        eventually("the news of the storage", async || {
            self.poll().await;
            rows(&self.panel, OFFERED).await == expected
        })
        .await;
    }
}

#[tokio::test]
async fn a_file_a_deleted_image_left_in_a_storage_that_was_not_offered_goes_after_a_day_with_a_record()
 {
    let stand = Stand::tended().await.polled_by_hand().await;
    let kept = FakeImage::new("kept", DISK_MIB);
    stand.image("kept", &kept).await;
    stand.arrives(&kept, &["local ready -"]).await;
    let left = stand.left_behind("left").await;
    let [kept, both] = [
        BTreeSet::from([file_of(&kept)]),
        BTreeSet::from([file_of(&kept), file_of(&left)]),
    ];
    stand.watched_for(TimeDelta::days(1) - LISTED_EVERY).await;
    assert_eq!(stand.files("images"), both);
    assert_eq!(rows(&stand.panel, ERASED).await, Vec::<String>::new());

    stand.watched_for(LISTED_EVERY).await;
    assert_eq!(stand.files("images"), kept);
    let storage = rows(&stand.panel, STORAGE).await.remove(0);
    let record = format!("{MAIN} {storage} {} changed", left.digest());
    let is_written_down = async || rows(&stand.panel, ERASED).await == [record.as_str()];
    eventually("the record of it", is_written_down).await;
    stand.watched_for(TimeDelta::hours(1)).await;
    assert_eq!(rows(&stand.panel, MARKS).await, ["0"]);
    assert_eq!(calls(&stand.node, IMAGE_DROP), 1);
    assert_eq!(stand.files("images"), kept);
}

#[tokio::test]
async fn a_silence_of_more_than_half_an_hour_begins_the_day_of_a_file_left_behind_again() {
    let stand = Stand::tended().await.polled_by_hand().await;
    stand.looked().await;
    let file = FakeImage::new("base", DISK_MIB);
    let path = stand.node.storage().join("images").join(file_of(&file));
    fs::write(&path, "left behind").expect("a file of nobody");
    stand.watched_for(LISTED_EVERY).await;
    for silence in [STEP + TimeDelta::seconds(1), TimeDelta::days(2)] {
        stand.watched_for(TimeDelta::days(1) - LISTED_EVERY).await;
        stand.panel.clock().advance(silence);
        stand.looked().await;
        assert!(path.exists(), "{silence}");
    }
    stand.watched_for(TimeDelta::days(1) - LISTED_EVERY).await;
    assert!(path.exists());
    stand.watched_for(LISTED_EVERY).await;
    assert!(!path.exists());
}

#[tokio::test]
async fn a_storage_is_asked_for_its_images_once_in_five_minutes_however_often_the_node_is_polled() {
    let stand = Stand::tended().await.polled_by_hand().await;
    stand.looked().await;
    let asked = calls(&stand.node, IMAGE_LIST);
    let second = TimeDelta::seconds(1);
    for (passed, times) in [(LISTED_EVERY - second, 0), (second, 1), (second, 1)] {
        stand.panel.clock().advance(passed);
        stand.looked().await;
        assert_eq!(calls(&stand.node, IMAGE_LIST), asked + times);
    }
}

#[tokio::test]
async fn a_file_left_behind_stays_when_an_image_needs_it_again_before_the_day_is_over() {
    let stand = Stand::tended().await.polled_by_hand().await;
    let kept = FakeImage::new("kept", DISK_MIB);
    stand.image("kept", &kept).await;
    stand.arrives(&kept, &["local ready -"]).await;
    let left = stand.left_behind("left").await;
    let began = calls(&stand.node, JOB_START);
    stand.image("again", &left).await;
    stand
        .arrives(&left, &["local ready -", "local ready -"])
        .await;
    assert_eq!(calls(&stand.node, JOB_START), began);
    stand.watched_for(TimeDelta::days(1)).await;
    assert_eq!(calls(&stand.node, IMAGE_DROP), 0);
    assert_eq!(rows(&stand.panel, ERASED).await, Vec::<String>::new());
}

#[tokio::test]
async fn an_image_added_while_a_file_of_its_sum_goes_is_brought_after_it_and_stays() {
    for side in [Break::Before, Break::After] {
        let stand = Stand::tended().await.polled_by_hand().await;
        stand.looked().await;
        let file = FakeImage::new("base", DISK_MIB);
        let path = stand.node.storage().join("images").join(file_of(&file));
        fs::write(&path, "left behind").expect("a file of nobody");
        stand.watched_for(LISTED_EVERY).await;
        stand.watched_for(TimeDelta::days(1) - LISTED_EVERY).await;
        stand.node.break_at(IMAGE_DROP, 1, side);
        stand.panel.clock().advance(LISTED_EVERY);
        stand.poll().await;
        let is_marked = async || rows(&stand.panel, MARKS).await == ["1"];
        eventually("the first try", is_marked).await;

        stand.image("base", &file).await;
        stand.arrives(&file, &["local ready -"]).await;
        assert_eq!(published(&stand.works().await, &file), 1, "{side:?}");
        stand.watched_for(TimeDelta::days(1)).await;
        assert_eq!(rows(&stand.panel, MARKS).await, ["0"], "{side:?}");
        assert_eq!(rows(&stand.panel, ERASED).await.len(), 1, "{side:?}");
        assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
    }
}
