use std::collections::BTreeSet;
use std::fs;

use keel::prelude::*;
use keel_testkit::{Who, tokio};
use keel_vm_agent::testing::FakeImage;

use crate::advance::{DISK_MIB, Stand, file_of};
use crate::images::offered;
use crate::refresh::versions;
use crate::storages::NAMES;
use crate::support::{data, eventually, execute, problems, rows};
use crate::tending::STATES;

const READY: &str = "local ready -";
const NO_ATTEMPT: &str = "CREATE FUNCTION vm_test_refuse() RETURNS trigger LANGUAGE plpgsql AS \
        $$ BEGIN RAISE EXCEPTION 'the test refuses the attempt'; END $$; \
    CREATE TRIGGER vm_test_refuse BEFORE UPDATE ON vm_image_copy FOR EACH ROW \
        WHEN (NEW.numbers ->> 'work' IS NOT NULL) EXECUTE FUNCTION vm_test_refuse()";
const ATTEMPTS_AGAIN: &str = "DROP TRIGGER vm_test_refuse ON vm_image_copy";
const ENDS: &str = "SELECT state || ' ' || count(*) FROM task_job \
    WHERE function = 'vm.image.distribute' GROUP BY state ORDER BY 1";

impl Stand {
    pub async fn settles(&self, state: &str) {
        eventually(&format!("{state} of the copy"), async || {
            self.poll().await;
            rows(&self.panel, STATES).await == [state]
        })
        .await;
        for _ in 0..3 {
            self.looked().await;
        }
        assert_eq!(rows(&self.panel, STATES).await, [state]);
    }
}

#[tokio::test]
async fn the_tenth_task_in_a_row_that_fails_ends_a_delivery_with_the_reason() {
    let stand = Stand::tended().await;
    execute(&stand.panel, NO_ATTEMPT).await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    stand.settles("local failed keel.error.internal").await;
    assert_eq!(rows(&stand.panel, ENDS).await, ["failed 10"]);
    let raised = ["vm.image.copy.failed warning base"];
    assert_eq!(problems(&stand.panel).await, raised);

    execute(&stand.panel, ATTEMPTS_AGAIN).await;
    assert_eq!(stand.retried(image).await, json!(1));
    stand.arrives(&file, &[READY]).await;
}

#[tokio::test]
async fn the_tenth_task_in_a_row_that_fails_ends_a_refresh_and_the_old_file_stays() {
    let [old, new] = versions();
    let (stand, image) = Stand::with(&old).await;
    stand.arrives(&old, &[READY]).await;
    stand.tasks_are(&["done"]).await;
    execute(&stand.panel, NO_ATTEMPT).await;
    stand.publishes(&new);
    assert_eq!(stand.refreshed(image).await, json!(1));
    stand.settles("local ready keel.error.internal").await;
    assert_eq!(rows(&stand.panel, ENDS).await, ["done 1", "failed 10"]);
    assert_eq!(offered(&stand.panel, Who::A1).await, [image.to_string()]);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&old)]));

    execute(&stand.panel, ATTEMPTS_AGAIN).await;
    assert_eq!(stand.retried(image).await, json!(1));
    stand.never_lacks(image, &new).await;
}

#[tokio::test]
async fn a_file_ten_tasks_in_a_row_did_not_erase_is_a_problem_and_keeps_its_storage() {
    for is_the_storage_deleted in [true, false] {
        let stand = Stand::tended().await;
        let file = FakeImage::new("base", DISK_MIB);
        let image = stand.image("base", &file).await;
        stand.arrives(&file, &[READY]).await;
        stand.tasks_are(&["done"]).await;
        let path = stand.node.storage().join("images").join(file_of(&file));
        let aside = path.with_extension("aside");
        fs::rename(&path, &aside).expect("the file of the image");
        fs::create_dir(&path).expect("what no node erases as a file");
        if is_the_storage_deleted {
            let deleted = stand.delete_storages("'local'").await;
            assert_eq!(data(&deleted)["deleted"], json!(1));
        } else {
            stand.delete(image).await;
        }
        stand.settles("local dropping host.error.io").await;
        assert_eq!(rows(&stand.panel, ENDS).await, ["done 1", "failed 10"]);
        let raised = ["vm.image.copy.stuck warning base"];
        assert_eq!(problems(&stand.panel).await, raised);
        assert_eq!(rows(&stand.panel, NAMES).await, ["local"]);

        fs::remove_dir(&path).expect("a directory with nothing in it");
        fs::rename(&aside, &path).expect("the file of the image");
        assert_eq!(stand.retried(image).await, json!(1));
        let left: &[&str] = if is_the_storage_deleted {
            &[]
        } else {
            &["local"]
        };
        eventually("the end of the copy", async || {
            stand.poll().await;
            let is_erased = rows(&stand.panel, STATES).await.is_empty();
            is_erased && rows(&stand.panel, NAMES).await == left
        })
        .await;
        assert_eq!(stand.files("images"), BTreeSet::new());
        assert!(problems(&stand.panel).await.is_empty());
    }
}
