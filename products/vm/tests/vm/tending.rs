use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;

use keel::prelude::*;
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Who, tokio};
use keel_vm_agent::images::WorkEnd;
use keel_vm_agent::names::{IMAGE_LIST, STORAGE_PREPARE};
use keel_vm_agent::testing::{FakeImage, FakeNode};

use crate::advance::{
    DISK_MIB, IMAGES, Stand, calls, cancels, configured, end_the_jobs, file_of, published, running,
};
use crate::images::{image, offered, sees};
use crate::support::{MAIN, data, eventually, online, rows};

const STATES: &str = "SELECT storage.name || ' ' || copy.state || ' ' || coalesce(copy.error, '-') \
    FROM vm_image_copy copy JOIN vm_node_storage storage ON storage.id = copy.storage_id ORDER BY 1";
const TASKS: &str = "SELECT state FROM task_job WHERE function = 'vm.image.distribute' ORDER BY id";
const TASK: &str = "SELECT id FROM task_job WHERE function = 'vm.image.distribute'";
const TENDED: &str = "SELECT count(*)::text FROM audit_call WHERE function = 'vm.image.copy.tend'";
const CANCELLED: &str = "local failed vm.image.error.cancelled";
const LOOKS: usize = 3;

impl Stand {
    pub async fn tended() -> Self {
        let node = FakeNode::new();
        let panel = configured(&node).boot().await;
        online(&panel).await;
        let stand = Self { node, panel };
        stand.add_storage("local").await;
        stand.poll().await;
        stand
    }

    async fn add_storage(&self, name: &str) {
        let params = json!({ "cluster": MAIN, "name": name });
        let reply = self
            .panel
            .call(Who::Admin, "vm.node.storage.create", params)
            .await;
        data(&reply);
    }

    pub async fn poll(&self) {
        let params = json!({ "id": MAIN });
        let reply = self.panel.call(Who::Admin, "vm.node.check", params).await;
        assert_eq!(data(&reply)["answered"], json!(true));
    }

    pub async fn looked(&self) {
        for _ in 0..LOOKS {
            let before = calls(&self.node, IMAGE_LIST);
            self.poll().await;
            let is_looked_at = async || calls(&self.node, IMAGE_LIST) > before;
            eventually("a look at the storage", is_looked_at).await;
        }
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

    async fn tasks_are(&self, states: &[&str]) {
        let is_so = async || rows(&self.panel, TASKS).await == states;
        eventually("the end of the task", is_so).await;
    }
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
async fn an_image_goes_to_another_storage_when_its_own_is_away_and_back_when_that_one_is() {
    let stand = Stand::tended().await;
    let spare = stand.node.storage().with_file_name("spare");
    fs::create_dir(&spare).expect("a volume");
    fs::set_permissions(&spare, Permissions::from_mode(0o755)).expect("its mode");
    let offer = |names: &[&str]| {
        let paths = names
            .iter()
            .map(|name| ((*name).to_owned(), json!(spare.with_file_name(name))));
        let storages = Value::Object(paths.collect());
        stand
            .node
            .change_policy(|policy| policy["storages"] = storages);
    };
    offer(&["local", "spare"]);
    let host = stand.panel.registry().services().get::<dyn HostExecutor>();
    host.expect("a host module")
        .on(Origin::installation("vm", "test"))
        .op::<_, ()>(STORAGE_PREPARE, &json!({ "storage": "spare" }))
        .await
        .expect("the volume is prepared");
    stand.poll().await;

    let file = FakeImage::new("base", DISK_MIB);
    stand.image("base", &file).await;
    stand.is_at_a_job().await;
    stand.node.unplug();
    stand.tasks_are(&["done"]).await;
    assert_eq!(file.deliver(stand.node.jobs()), 1);
    offer(&["spare"]);
    stand.add_storage("spare").await;
    stand.node.plug();
    let away = "local failed vm.image.error.storage";
    stand.arrives(&file, &[away, "spare ready -"]).await;

    offer(&["local"]);
    let both = ["local ready -", "spare ready -"];
    stand.arrives(&file, &both).await;
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
}
