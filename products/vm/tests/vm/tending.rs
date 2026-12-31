use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Builder, Who, tokio};
use keel_vm_agent::images::WorkEnd;
use keel_vm_agent::names::{JOB_START, STORAGE_PREPARE};
use keel_vm_agent::testing::{FakeImage, FakeNode};

use crate::advance::{
    DISK_MIB, IMAGES, NO_LOOK_AFTER_A_POLL, Stand, calls, cancels, configured, end_the_jobs,
    file_of, published, running,
};
use crate::images::{image, offered, sees};
use crate::support::{MAIN, data, eventually, execute, online, rows};

pub const STATES: &str = "SELECT storage.name || ' ' || copy.state || ' ' || coalesce(copy.error, '-') \
    FROM vm_image_copy copy JOIN vm_node_storage storage ON storage.id = copy.storage_id ORDER BY 1";
pub const TASKS: &str =
    "SELECT state FROM task_job WHERE function = 'vm.image.distribute' ORDER BY id";
const TASK: &str = "SELECT id FROM task_job WHERE function = 'vm.image.distribute'";
const TENDED: &str = "SELECT count(*)::text FROM audit_call WHERE function = 'vm.image.copy.tend'";
const SHUT: &str = "SELECT count(*)::text FROM vm_node_storage_state WHERE NOT prepared";
const CANCELLED: &str = "local failed vm.image.error.cancelled";
const AWAY: &str = "local failed vm.image.error.storage";
pub const LOOKS: usize = 2;
const LOOK_AFTER_A_POLL: &str = "UPDATE vm_node SET answered = asked WHERE answered > asked";

impl Stand {
    pub async fn tended() -> Self {
        let node = FakeNode::new();
        let panel = configured(&node);
        Self::tended_by(node, panel).await
    }

    async fn tended_by(node: Arc<FakeNode>, panel: Builder) -> Self {
        let panel = panel.boot().await;
        online(&panel).await;
        let stand = Self { node, panel };
        stand.add_storage("local").await;
        stand.poll().await;
        stand
    }

    pub async fn add_storage(&self, name: &str) {
        let params = json!({ "cluster": MAIN, "name": name });
        let reply = self
            .panel
            .call(Who::Admin, "vm.node.storage.create", params)
            .await;
        data(&reply);
    }

    pub async fn poll(&self) {
        let before = self.looks();
        let opened = self.panel.db().execute_unprepared(LOOK_AFTER_A_POLL).await;
        let is_by_hand = opened.expect("a node").rows_affected() > 0;
        let params = json!({ "id": MAIN });
        let reply = self.panel.call(Who::Admin, "vm.node.check", params).await;
        assert_eq!(data(&reply)["answered"], json!(true));
        if is_by_hand {
            execute(&self.panel, NO_LOOK_AFTER_A_POLL).await;
            self.has_looked_since(before).await;
        }
    }

    async fn has_looked_since(&self, before: usize) {
        eventually("a look at the node", async || self.looks() > before).await;
    }

    pub async fn looked(&self) {
        for _ in 0..LOOKS {
            let before = self.looks();
            self.poll().await;
            self.has_looked_since(before).await;
        }
    }

    pub fn offers(&self, names: &[&str]) {
        let path = |name: &&str| {
            let path = self.node.storage().with_file_name(name);
            ((*name).to_owned(), json!(path))
        };
        let storages = Value::Object(names.iter().map(path).collect());
        self.node
            .change_policy(|policy| policy["storages"] = storages);
    }

    pub fn mounts_a_spare_one(&self) {
        empty(&self.node.storage().with_file_name("spare"));
        self.offers(&["local", "spare"]);
    }

    async fn offers_a_spare_one(&self) {
        self.mounts_a_spare_one();
        let host = self.panel.registry().services().get::<dyn HostExecutor>();
        host.expect("a host module")
            .on(Origin::installation("vm", "test"))
            .op::<_, ()>(STORAGE_PREPARE, &json!({ "storage": "spare" }))
            .await
            .expect("the volume is prepared");
        self.poll().await;
    }

    pub fn unmount(&self) {
        let mounted = self.node.storage();
        fs::rename(&mounted, mounted.with_extension("absent")).expect("a volume that goes");
        empty(&mounted);
    }

    pub fn mount(&self) {
        let mounted = self.node.storage();
        fs::remove_dir(&mounted).expect("nothing was written beside the volume");
        fs::rename(mounted.with_extension("absent"), &mounted).expect("a volume that is back");
    }

    async fn is_shut(&self, is_shut: bool) {
        let expected = [u8::from(is_shut).to_string()];
        eventually("the news of the storage", async || {
            self.poll().await;
            rows(&self.panel, SHUT).await == expected
        })
        .await;
    }

    pub async fn arrives(&self, file: &FakeImage, states: &[&str]) {
        eventually("the delivery", async || {
            self.poll().await;
            file.deliver(self.node.jobs());
            rows(&self.panel, STATES).await == states
        })
        .await;
    }

    async fn is_at_a_job(&self) {
        let is_running = async || !running(&self.node).is_empty();
        eventually("a job of the delivery", is_running).await;
    }

    pub async fn tasks_are(&self, states: &[&str]) {
        let is_so = async || rows(&self.panel, TASKS).await == states;
        eventually(&format!("{states:?} of the tasks"), is_so).await;
    }
}

fn empty(place: &Path) {
    fs::create_dir(place).expect("a directory with nothing in it");
    fs::set_permissions(place, Permissions::from_mode(0o755)).expect("its mode");
}

#[tokio::test]
async fn an_added_image_arrives_by_itself_and_a_deleted_one_goes_by_itself() {
    let stand = Stand::tended().await;
    let account = stand.panel.fixtures().accounts.a1;
    let file = FakeImage::new("base", DISK_MIB);
    image(
        &stand.panel,
        json!({ "name": "foreign", "arch": "aarch64" }),
    )
    .await;
    let base = stand.image("base", &file).await;
    assert!(offered(&stand.panel, Who::A1).await.is_empty());
    eventually("the delivery", async || {
        file.deliver(stand.node.jobs());
        rows(&stand.panel, STATES).await == ["local ready -"]
    })
    .await;
    assert!(sees(&stand.panel, Who::A1, account, base).await);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
    assert_eq!(
        rows(&stand.panel, IMAGES).await,
        ["base active 10240", "foreign active 4096"]
    );

    stand.tasks_are(&["done"]).await;
    let is_written_down = async || rows(&stand.panel, TENDED).await == ["1"];
    eventually("the look that found the image", is_written_down).await;
    stand.looked().await;
    assert_eq!(rows(&stand.panel, TENDED).await, ["1"]);

    stand.delete(base).await;
    eventually("the end of the image", async || {
        rows(&stand.panel, IMAGES).await == ["foreign active 4096"]
    })
    .await;
    assert_eq!(rows(&stand.panel, STATES).await, Vec::<String>::new());
    assert_eq!(stand.files("images"), BTreeSet::new());
    stand.tasks_are(&["done", "done"]).await;
}

#[tokio::test]
async fn a_panel_stopped_in_the_middle_of_a_step_leaves_its_work_to_the_next_one() {
    let mut stand = Stand::tended().await;
    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    let mut works = BTreeSet::new();
    for state in ["fetching", "checking", "checking", "converting"] {
        stand.is_at_a_job().await;
        stand = stand.restarted().await;
        let expected = [format!("local {state} -")];
        let is_known = async || rows(&stand.panel, STATES).await == expected;
        eventually("the step of the work", is_known).await;
        let copy = stand.copies().await.pop().expect("a copy");
        works.insert(copy["numbers"]["work"].to_string());
        assert_eq!(file.deliver(stand.node.jobs()), 1);
    }
    stand.arrives(&file, &["local ready -"]).await;
    assert_eq!((works.len(), cancels(&stand.node)), (1, 0));
    assert_eq!(published(&stand.works().await, &file), 1);
    stand.tasks_are(&["done"]).await;
}

#[tokio::test]
async fn a_node_silent_for_longer_than_the_patience_is_gone_on_with_once_it_answers() {
    for is_rebooted in [false, true] {
        let stand = Stand::tended().await;
        let file = FakeImage::new("base", DISK_MIB);
        stand.image("base", &file).await;
        stand.is_at_a_job().await;
        let is_known = async || rows(&stand.panel, STATES).await == ["local fetching -"];
        eventually("the step of the work", is_known).await;
        let known = stand.copies().await;
        stand.node.unplug();
        stand.tasks_are(&["done"]).await;
        assert_eq!(stand.copies().await, known);
        if is_rebooted {
            let rebooted = Some("another-boot".to_owned());
            stand.node.facts().change(|facts| facts.boot_id = rebooted);
            end_the_jobs(&stand.node);
        }
        stand.node.plug();
        stand.arrives(&file, &["local ready -"]).await;
        let works = stand.works().await;
        let is_published = |end: &&Option<WorkEnd>| **end == Some(WorkEnd::Published);
        let published = works.iter().map(|work| &work.end).filter(is_published);
        assert_eq!(published.count(), 1);
        assert_eq!(works.len(), 1 + usize::from(is_rebooted));
        assert_eq!(cancels(&stand.node), usize::from(is_rebooted));
        stand.tasks_are(&["done", "done"]).await;
    }
}

#[tokio::test]
async fn a_cancelled_delivery_leaves_nothing_on_the_node_and_is_not_repeated() {
    for is_silent in [false, true] {
        let stand = Stand::tended().await;
        let file = FakeImage::new("base", DISK_MIB);
        stand.image("base", &file).await;
        stand.is_at_a_job().await;
        if is_silent {
            stand.node.unplug();
        }
        let task = json!({ "id": rows(&stand.panel, TASK).await[0] });
        data(&stand.panel.call(Who::Admin, "task.cancel", task).await);
        let mut ends = vec!["cancelled"];
        if is_silent {
            stand.tasks_are(&ends).await;
            assert_eq!(rows(&stand.panel, STATES).await, [CANCELLED]);
            assert!(stand.copies().await[0]["numbers"]["work"].is_string());
            ends.push("done");
            stand.node.plug();
            stand.poll().await;
        }
        eventually("the cancel", async || cancels(&stand.node) > 0).await;
        end_the_jobs(&stand.node);
        stand.tasks_are(&ends).await;
        let copy = stand.copies().await.pop().expect("a copy");
        assert_eq!(copy["numbers"]["work"], Value::Null, "{copy}");
        let works = stand.works().await;
        let of_works: Vec<_> = works.iter().map(|work| work.end.clone()).collect();
        assert_eq!(of_works, [Some(WorkEnd::Cancelled)]);
        for folder in ["images", "work"] {
            assert_eq!(stand.files(folder), BTreeSet::new(), "{folder}");
        }
        stand.looked().await;
        assert_eq!(rows(&stand.panel, STATES).await, [CANCELLED]);
        assert_eq!(rows(&stand.panel, TASKS).await, ends);
    }
}

#[tokio::test]
async fn a_delivery_cancelled_while_it_waits_for_its_turn_never_begins_and_is_not_repeated() {
    let node = FakeNode::new();
    let panel = configured(&node).section("task", json!({ "max_running": 4 }));
    let stand = Stand::tended_by(node, panel).await;
    let file = FakeImage::new("base", DISK_MIB);
    for (name, tasks) in [
        ("one", &["running"][..]),
        ("two", &["running", "running"]),
        ("three", &["running", "running", "queued"]),
    ] {
        stand.image(name, &file).await;
        stand.tasks_are(tasks).await;
    }
    let queued = format!("{TASK} AND state = 'queued'");
    let task = json!({ "id": rows(&stand.panel, &queued).await[0] });
    data(&stand.panel.call(Who::Admin, "task.cancel", task).await);
    stand.tasks_are(&["running", "running", "cancelled"]).await;
    let are_both_begun = async || running(&stand.node).len() == 2;
    eventually("the jobs of the others", are_both_begun).await;
    let ready = "local ready -";
    stand.arrives(&file, &[CANCELLED, ready, ready]).await;
    stand.tasks_are(&["done", "done", "cancelled"]).await;
    stand.looked().await;
    assert_eq!(rows(&stand.panel, STATES).await, [CANCELLED, ready, ready]);
    assert_eq!(
        rows(&stand.panel, TASKS).await,
        ["done", "done", "cancelled"]
    );
    assert_eq!(stand.works().await.len(), 2);
    assert_eq!(cancels(&stand.node), 0);
}

#[tokio::test]
async fn a_work_in_a_storage_that_lost_its_volume_has_no_task_until_the_volume_is_back() {
    for is_deleted in [false, true] {
        let stand = Stand::tended().await;
        let file = FakeImage::new("base", DISK_MIB);
        let image = stand.image("base", &file).await;
        stand.is_at_a_job().await;
        stand.node.unplug();
        stand.tasks_are(&["done"]).await;
        stand.unmount();
        stand.node.plug();
        stand.is_shut(true).await;
        let is_failed = async || rows(&stand.panel, STATES).await == [AWAY];
        eventually("the look that found the storage shut", is_failed).await;
        if is_deleted {
            stand.delete(image).await;
        }
        let is_written_down = async || rows(&stand.panel, TENDED).await == ["2"];
        eventually("the record of that look", is_written_down).await;
        for _ in 0..3 {
            stand.looked().await;
        }
        let copy = stand.copies().await.pop().expect("a copy");
        assert!(copy["numbers"]["work"].is_string(), "{copy}");
        assert_eq!(rows(&stand.panel, TASKS).await, ["done"]);
        assert_eq!(rows(&stand.panel, TENDED).await, ["2"]);
        assert_eq!(cancels(&stand.node), 0);

        stand.mount();
        stand.is_shut(false).await;
        eventually("the cancel", async || cancels(&stand.node) > 0).await;
        end_the_jobs(&stand.node);
        if is_deleted {
            let is_gone = async || rows(&stand.panel, IMAGES).await.is_empty();
            eventually("the end of the image", is_gone).await;
            assert_eq!(stand.files("images"), BTreeSet::new());
        } else {
            stand.arrives(&file, &["local ready -"]).await;
            assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
        }
        assert_eq!(stand.files("work"), BTreeSet::new());
    }
}

#[tokio::test]
async fn a_failure_keeps_its_reason_and_its_image_while_the_volume_is_away_and_after_it_is_back() {
    const FAILED: &str = "local failed vm.image.error.digest";
    let stand = Stand::tended().await;
    let [file, other] = ["base", "another file"].map(|text| FakeImage::new(text, DISK_MIB));
    stand.image("base", &file).await;
    stand.arrives(&other, &[FAILED]).await;
    stand.tasks_are(&["failed"]).await;
    let began = calls(&stand.node, JOB_START);
    stand.offers_a_spare_one().await;
    stand.unmount();
    stand.is_shut(true).await;
    stand.add_storage("spare").await;
    stand.looked().await;
    assert_eq!(rows(&stand.panel, STATES).await, [FAILED]);

    stand.mount();
    stand.is_shut(false).await;
    stand.looked().await;
    assert_eq!(rows(&stand.panel, STATES).await, [FAILED]);
    assert_eq!(rows(&stand.panel, TASKS).await, ["failed"]);
    assert_eq!(calls(&stand.node, JOB_START), began);
}

#[tokio::test]
async fn an_image_goes_to_another_storage_when_its_own_is_away_and_back_when_that_one_is() {
    let stand = Stand::tended().await;
    stand.offers_a_spare_one().await;

    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    stand.is_at_a_job().await;
    stand.node.unplug();
    stand.tasks_are(&["done"]).await;
    assert_eq!(file.deliver(stand.node.jobs()), 1);
    stand.offers(&["spare"]);
    stand.add_storage("spare").await;
    stand.node.plug();
    stand.arrives(&file, &[AWAY, "spare ready -"]).await;

    stand.offers(&["local"]);
    let both = ["local ready -", "spare ready -"];
    stand.arrives(&file, &both).await;
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
}
