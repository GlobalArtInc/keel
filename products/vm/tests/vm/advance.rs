use std::collections::BTreeSet;
use std::fs;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::TaskStop;
use keel::sdk::serde_json;
use keel_host::api::{HostExecutor, Origin};
use keel_testkit::{Builder, Harness, Who, tokio};
use keel_vm_agent::images::{WorkEnd, WorkState, WorksFound};
use keel_vm_agent::names::{
    IMAGE_DROP, IMAGE_LIST, IMAGE_PUBLISH, JOB_CANCEL, JOB_LIST, JOB_START, JOB_STATUS,
};
use keel_vm_agent::ops::job::{JobCancelArgs, JobListArgs};
use keel_vm_agent::testing::{Break, FakeImage, FakeNode};
use keel_vm_images::api::{Delivered, Delivery, Hop, Outside, Watch};
use keel_vm_nodes::api::AfterPoll;

use crate::support::{MAIN, PATIENCE, data, eventually, execute, panel, rows};
use crate::tending::TASKS;

const STORAGE: &str = "00000000000000000000000009";
const SPARE: &str = "0000000000000000000000000A";
const FOREIGN: &str = "0000000000000000000000000B";
const LINK: &str = "https://images.example.org/";
const SIGNED: &str = "signature=hunter2";
pub const DISK_MIB: u64 = 10_240;
const PAUSE: Duration = Duration::from_millis(5);
pub const IMAGES: &str =
    "SELECT name || ' ' || state || ' ' || min_disk_mib FROM vm_image ORDER BY 1";
const COPIES: &str = "SELECT to_json(copy)::text FROM vm_image_copy copy";
const INTERRUPTED: &str = "vm.image.error.interrupted";
pub const NO_LOOK_AFTER_A_POLL: &str = "UPDATE vm_node SET answered = asked + 1000000";
const ASKED: &str = "SELECT asked::text FROM vm_node";

static MIRRORS: ModuleDef = ModuleDef {
    id: "vm_test_mirrors",
    version: "0.0.1",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        let mirrors = Arc::new(Mirrors::default());
        r.provide::<Mirrors>(Arc::clone(&mirrors))
            .provide::<dyn Outside>(mirrors);
        Ok(())
    },
};

static LOOKS: ModuleDef = ModuleDef {
    id: "vm_test_looks",
    version: "0.0.1",
    sdk: VERSION,
    requires: &["vm"],
    migrations: None,
    init: |r| {
        let looks = Arc::new(Looks::default());
        r.provide::<Looks>(Arc::clone(&looks))
            .contribute(AfterPoll::new("vm.test.looks", move |_| {
                looks.0.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            }));
        Ok(())
    },
};

#[derive(Default)]
struct Looks(AtomicUsize);

#[derive(Default)]
struct Mirrors {
    asked: AtomicUsize,
    list: Mutex<Option<String>>,
}

#[async_trait]
impl Outside for Mirrors {
    async fn resolve(&self, _: &str) -> Result<Vec<IpAddr>> {
        Ok(vec![IpAddr::from([151, 101, 2, 132])])
    }

    async fn ask(&self, url: &str, _: &[IpAddr]) -> Result<Hop> {
        let Some(file) = url.strip_prefix(LINK) else {
            return Ok(Hop {
                status: 200,
                location: None,
            });
        };
        let mirror = self.asked.fetch_add(1, Ordering::Relaxed);
        let next = format!("https://mirror-{mirror}.example.org/{file}?{SIGNED}");
        Ok(Hop {
            status: 302,
            location: Some(next.into()),
        })
    }

    async fn read(&self, _: &str, _: &[IpAddr], _: usize) -> Result<String> {
        let list = self.list.lock().expect("the list of sums").clone();
        list.ok_or_else(|| KeelError::unavailable("vm.image.error.fetch"))
    }
}

struct Until<F> {
    done: F,
    stop: TaskStop,
    patience: Duration,
    written: AtomicU64,
}

fn until<F: Fn() -> bool>(stop: TaskStop, done: F) -> Until<F> {
    Until {
        done,
        stop,
        patience: PATIENCE,
        written: AtomicU64::new(0),
    }
}

fn to_the_end() -> Until<fn() -> bool> {
    until::<fn() -> bool>(TaskStop::Interrupted, || false)
}

#[async_trait]
impl<F: Fn() -> bool + Send + Sync> Watch for Until<F> {
    async fn stop(&self) -> Result<Option<TaskStop>> {
        Ok((self.done)().then_some(self.stop))
    }

    fn patience(&self) -> Option<Duration> {
        Some(self.patience)
    }

    async fn written(&self, bytes: u64) {
        self.written.fetch_max(bytes, Ordering::Relaxed);
    }
}

pub struct Stand {
    pub node: Arc<FakeNode>,
    pub panel: Harness,
}

impl Stand {
    async fn new() -> Self {
        let node = FakeNode::new();
        node.unplug();
        let panel = configured(&node).boot().await;
        execute(&panel, NO_LOOK_AFTER_A_POLL).await;
        node.plug();
        let sql = format!(
            "INSERT INTO vm_node_cluster (id, name, created_at, updated_at) \
                 VALUES ('{SPARE}', 'spare', now(), now()); \
             INSERT INTO vm_node_storage (id, cluster_id, name, created_at) \
                 VALUES ('{STORAGE}', '{MAIN}', 'local', now()), ('{FOREIGN}', '{SPARE}', 'far', now()); \
             INSERT INTO vm_node_storage_state (storage_id, node_id, total_mib, free_mib, clones, seen_at) \
                 VALUES ('{STORAGE}', '{MAIN}', 1000, 1000, TRUE, now())"
        );
        execute(&panel, &sql).await;
        Self { node, panel }
    }

    pub async fn restarted(self) -> Self {
        self.handed_over(|panel| panel).await
    }

    pub async fn handed_over(self, change: impl FnOnce(Builder) -> Builder) -> Self {
        let Self { node, panel } = self;
        let key = panel.key().clone();
        let database = panel.stop().await;
        let asked = database.rows(ASKED).await;
        let next = configured(&node).database(database).key(key);
        let panel = change(next).boot().await;
        let is_begun = async || rows(&panel, ASKED).await != asked;
        eventually("the first poll of the panel", is_begun).await;
        Self { node, panel }
    }

    pub async fn polled_by_hand(self) -> Self {
        execute(&self.panel, NO_LOOK_AFTER_A_POLL).await;
        self.restarted().await
    }

    pub fn looks(&self) -> usize {
        let looks = self.panel.registry().services().get::<Looks>();
        let looks = looks.expect("a module that counts the looks");
        looks.0.load(Ordering::SeqCst)
    }

    pub fn lists(&self, text: Option<String>) {
        let mirrors = self.panel.registry().services().get::<Mirrors>();
        let mirrors = mirrors.expect("a module with the servers of the images");
        *mirrors.list.lock().expect("the list of sums") = text;
    }

    pub async fn image(&self, name: &str, image: &FakeImage) -> Id {
        let params = json!({
            "from": "link", "name": name, "url": format!("{LINK}{name}.qcow2"), "digest": image.digest(),
            "arch": "x86_64", "login": "debian", "minDiskMib": 4096, "audience": "everyone",
        });
        let reply = self.panel.call(Who::Admin, "vm.image.add", params).await;
        let id = data(&reply)["id"].as_str().expect("the id of an image");
        id.parse().expect("an id")
    }

    pub async fn delete(&self, image: Id) {
        let ids = json!({ "ids": [image] });
        let reply = self.panel.call(Who::Admin, "vm.image.delete", ids).await;
        assert_eq!(data(&reply)["deleted"], json!(1));
    }

    async fn advance_on(&self, image: Id, storage: &str, watch: &dyn Watch) -> Result<Delivered> {
        let delivery = self.panel.registry().services().get::<dyn Delivery>();
        let [node, storage] = [MAIN, storage].map(|id| id.parse().expect("an id"));
        delivery
            .expect("the module of the images delivers them")
            .advance(&image, &node, &storage, watch)
            .await
    }

    async fn advance(&self, image: Id, watch: &dyn Watch) -> Delivered {
        let delivered = self.advance_on(image, STORAGE, watch).await;
        delivered.expect("an end of the delivery")
    }

    async fn with_the_node_at_work<T>(&self, file: &FakeImage, work: impl Future<Output = T>) -> T {
        let mut work = pin!(work);
        loop {
            tokio::select! {
                biased;
                done = &mut work => return done,
                () = tokio::time::sleep(PAUSE) => {
                    file.deliver(self.node.jobs());
                }
            }
        }
    }

    async fn deliver(&self, image: Id, file: &FakeImage) -> Delivered {
        self.with_the_node_at_work(file, self.advance(image, &to_the_end()))
            .await
    }

    async fn leave_at_a_job(&self, image: Id, stop: TaskStop) {
        let watch = until(stop, || !running(&self.node).is_empty());
        assert_eq!(self.advance(image, &watch).await, Delivered::Stopped(stop));
    }

    async fn obey_the_cancel(&self) {
        eventually("the cancel", async || cancels(&self.node) > 0).await;
        end_the_jobs(&self.node);
    }

    pub async fn works(&self) -> Vec<WorkState> {
        let host = self.panel.registry().services().get::<dyn HostExecutor>();
        let found: WorksFound = host
            .expect("a host module")
            .on(Origin::installation("vm", "test"))
            .op(JOB_LIST, &JobListArgs {})
            .await
            .expect("the works of the node");
        found.works
    }

    pub async fn copies(&self) -> Vec<Value> {
        let found = rows(&self.panel, COPIES).await;
        let read = |copy: &String| serde_json::from_str(copy).expect("a row");
        found.iter().map(read).collect()
    }

    pub fn files(&self, folder: &str) -> BTreeSet<String> {
        fs::read_dir(self.node.storage().join(folder))
            .expect("a folder of the storage")
            .map(|entry| entry.expect("an entry").file_name())
            .map(|name| name.into_string().expect("a name"))
            .collect()
    }
}

pub fn configured(node: &Arc<FakeNode>) -> Builder {
    let quick = json!({ "retry_ms": [10, 20], "poll_ms": 10, "patience_seconds": 1 });
    panel(node)
        .module(&keel_system::audit::MODULE)
        .module(&MIRRORS)
        .module(&LOOKS)
        .section("vm_image", quick)
        .section("vm", json!({ "retry_ms": [10, 20] }))
}

pub fn cancels(node: &FakeNode) -> usize {
    calls(node, JOB_CANCEL)
}

pub fn calls(node: &FakeNode, op: &str) -> usize {
    node.calls().iter().filter(|call| *call == op).count()
}

pub fn running(node: &FakeNode) -> Vec<AgentJob> {
    let runs = |job: &AgentJob| {
        let state = node.jobs().state(&job.id);
        state.is_ok_and(|state| state.phase == JobPhase::Running)
    };
    node.jobs().started().into_iter().filter(runs).collect()
}

pub fn end_the_jobs(node: &FakeNode) {
    for AgentJob { id, .. } in running(node) {
        node.jobs().cancel(&id).expect("a job that runs");
        node.jobs().finish(&id, JobPhase::Cancelled);
    }
}

pub fn reboot(node: &FakeNode, round: usize) {
    node.facts()
        .change(|facts| facts.boot_id = Some(format!("boot-{round}")));
    end_the_jobs(node);
}

pub fn file_of(image: &FakeImage) -> String {
    format!("{}.qcow2", image.digest())
}

fn ready(image: &FakeImage) -> Delivered {
    Delivered::Ready {
        digest: image.digest(),
    }
}

pub fn published(works: &[WorkState], image: &FakeImage) -> usize {
    let of_the_image = works.iter().filter(|work| work.digest == image.digest());
    let ends: Vec<_> = of_the_image.map(|work| work.end.clone()).collect();
    assert!(
        ends.iter().all(|end| *end == Some(WorkEnd::Published)),
        "{ends:?}"
    );
    ends.len()
}

#[tokio::test]
async fn a_call_that_breaks_or_finds_the_node_busy_is_repeated_and_the_image_is_fetched_once() {
    let stand = Stand::new().await;
    let node = &stand.node;
    for side in ["before", "after", "busy"] {
        for (op, nth) in [
            (IMAGE_LIST, 1),
            (JOB_STATUS, 1),
            (JOB_STATUS, 2),
            (JOB_START, 1),
            (JOB_START, 2),
            (JOB_START, 3),
            (JOB_START, 4),
            (IMAGE_PUBLISH, 1),
        ] {
            let name = format!("{side}-{op}-{nth}");
            let file = FakeImage::new(&name, DISK_MIB);
            let image = stand.image(&name, &file).await;
            match side {
                "before" => node.break_at(op, nth, Break::Before),
                "after" => node.break_at(op, nth, Break::After),
                _ => node.busy_next(op),
            }
            assert_eq!(stand.deliver(image, &file).await, ready(&file), "{name}");
            assert_eq!(published(&stand.works().await, &file), 1, "{name}");
            assert!(stand.files("images").contains(&file_of(&file)), "{name}");
        }
    }
    assert_eq!(stand.files("work"), BTreeSet::new());
    assert_eq!(cancels(&stand.node), 0);
    let raised = rows(&stand.panel, IMAGES).await;
    assert!(
        raised.iter().all(|row| row.ends_with(" active 10240")),
        "{raised:?}"
    );
}

#[tokio::test]
async fn a_delivery_stopped_at_any_step_is_left_as_it_is_and_the_next_panel_ends_the_same_work() {
    let mut stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    let mut works = BTreeSet::new();
    for (state, stop) in [
        ("fetching", TaskStop::Interrupted),
        ("checking", TaskStop::Cancelled),
        ("checking", TaskStop::Interrupted),
        ("converting", TaskStop::Cancelled),
    ] {
        stand.leave_at_a_job(image, stop).await;
        stand = stand.restarted().await;
        let job = running(&stand.node).pop().expect("a job that runs");
        let output = &job.files.last().expect("the output of the job").path;
        fs::write(output, "half").expect("what the job has written so far");
        let polls = calls(&stand.node, JOB_STATUS) + 2;
        let watch = until(stop, || calls(&stand.node, JOB_STATUS) >= polls);
        assert_eq!(stand.advance(image, &watch).await, Delivered::Stopped(stop));
        assert_eq!(watch.written.load(Ordering::Relaxed), 4, "{state}");
        let copy = stand.copies().await.pop().expect("a copy");
        assert_eq!(copy["state"], json!(state), "{copy}");
        works.insert(copy["numbers"]["work"].to_string());
        assert_eq!(file.deliver(stand.node.jobs()), 1);
    }
    assert_eq!(stand.advance(image, &to_the_end()).await, ready(&file));
    assert_eq!((works.len(), cancels(&stand.node)), (1, 0));
    assert_eq!(published(&stand.works().await, &file), 1);
}

#[tokio::test]
async fn a_node_silent_for_longer_than_the_patience_changes_nothing_and_goes_on_when_it_is_back() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    stand.leave_at_a_job(image, TaskStop::Interrupted).await;
    let known = stand.copies().await;
    stand.node.unplug();
    let watch = Until {
        patience: Duration::from_millis(100),
        ..to_the_end()
    };
    assert_eq!(stand.advance(image, &watch).await, Delivered::Silent);
    let stopped = until(TaskStop::Cancelled, {
        let asked = AtomicUsize::new(0);
        move || asked.fetch_add(1, Ordering::Relaxed) > 5
    });
    assert_eq!(
        stand.advance(image, &stopped).await,
        Delivered::Stopped(TaskStop::Cancelled)
    );
    let numbers = |copies: &[Value]| copies[0]["numbers"].clone();
    assert_eq!(numbers(&stand.copies().await), numbers(&known));
    stand.node.plug();
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
    assert_eq!(published(&stand.works().await, &file), 1);
}

#[tokio::test]
async fn two_that_deliver_one_image_at_once_do_one_work_and_both_get_it() {
    let stand = Stand::new().await;
    for round in 0..8 {
        let name = format!("base-{round}");
        let file = FakeImage::new(&name, DISK_MIB);
        let image = stand.image(&name, &file).await;
        if round % 2 == 1 {
            stand.node.break_at(JOB_START, 1, Break::After);
        }
        let watches = [to_the_end(), to_the_end(), to_the_end()];
        let [one, two, three] = watches.each_ref().map(|watch| stand.advance(image, watch));
        let all = async { tokio::join!(one, two, three) };
        let (one, two, three) = stand.with_the_node_at_work(&file, all).await;
        for delivered in [one, two, three] {
            assert_eq!(delivered, ready(&file), "{round}");
        }
        assert_eq!(published(&stand.works().await, &file), 1, "{round}");
    }
}

#[tokio::test]
async fn a_task_and_a_caller_that_deliver_one_image_at_once_do_one_work_and_both_get_it() {
    let stand = Stand::tended().await;
    let storage = "SELECT id FROM vm_node_storage";
    let storage = rows(&stand.panel, storage).await.remove(0);
    for round in 0..4 {
        let name = format!("base-{round}");
        let file = FakeImage::new(&name, DISK_MIB);
        let image = stand.image(&name, &file).await;
        let mut tasks = vec!["done"; round];
        tasks.push("running");
        stand.tasks_are(&tasks).await;
        let watch = to_the_end();
        let advancing = stand.advance_on(image, &storage, &watch);
        let delivered = stand.with_the_node_at_work(&file, advancing).await;
        assert_eq!(delivered.expect("an end"), ready(&file), "{round}");
        stand.tasks_are(&vec!["done"; round + 1]).await;
        assert_eq!(published(&stand.works().await, &file), 1, "{round}");
    }
    assert_eq!(cancels(&stand.node), 0);
    assert_eq!(rows(&stand.panel, TASKS).await, ["done"; 4]);
}

#[tokio::test]
async fn a_work_that_was_interrupted_begins_anew_by_itself_until_the_sixth_time_in_a_row() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    for round in 0..6 {
        stand.leave_at_a_job(image, TaskStop::Interrupted).await;
        let copy = stand.copies().await.pop().expect("a copy");
        assert_eq!(copy["numbers"]["attempts"], json!(round), "{copy}");
        if round > 0 {
            reboot(&stand.node, round);
            continue;
        }
        let number = |step: &str| {
            let number = copy["numbers"][step].as_str().expect("a number");
            number.parse().expect("an id")
        };
        let args = JobCancelArgs {
            operation: number("cancel"),
            work: number("work"),
        };
        end_the_jobs(&stand.node);
        let host = stand.panel.registry().services().get::<dyn HostExecutor>();
        let host = host.expect("a host module");
        let cancelled = host
            .on(Origin::installation("vm", "test"))
            .op::<_, ()>(JOB_CANCEL, &args)
            .await;
        cancelled.expect("a cancel whose panel died before it wrote it down");
    }
    let failed = Delivered::Failed {
        error: INTERRUPTED.to_owned(),
        detail: None,
    };
    assert_eq!(stand.advance(image, &to_the_end()).await, failed);
    let works = stand.works().await;
    assert_eq!(works.len(), 6);
    assert!(works.iter().all(|work| work.end.is_some()), "{works:?}");
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
}

#[tokio::test]
async fn an_interruption_the_node_cannot_clear_yet_changes_nothing_and_begins_anew_once_it_can() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    stand.leave_at_a_job(image, TaskStop::Interrupted).await;
    let known = stand.copies().await.pop().expect("a copy");
    let mounted = stand.node.storage();
    let absent = mounted.with_extension("absent");
    fs::rename(&mounted, &absent).expect("a volume that is not mounted yet");
    reboot(&stand.node, 1);
    for _ in 0..2 {
        let refused = stand.advance_on(image, STORAGE, &to_the_end()).await;
        assert_eq!(refused.unwrap_err().key(), "host.error.io");
        let copy = stand.copies().await.pop().expect("a copy");
        assert_eq!(
            (&copy["state"], &copy["numbers"], &copy["error"]),
            (&json!("fetching"), &known["numbers"], &Value::Null)
        );
    }
    fs::rename(&absent, &mounted).expect("the volume is mounted");
    stand.leave_at_a_job(image, TaskStop::Interrupted).await;
    let copy = stand.copies().await.pop().expect("a copy");
    assert_eq!(copy["numbers"]["attempts"], json!(1), "{copy}");
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
}

#[tokio::test]
async fn the_fifth_image_at_once_waits_for_a_place_and_one_who_takes_the_wait_over_begins_anew() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let mut images = Vec::new();
    for at in 0..5 {
        images.push(stand.image(&format!("base-{at}"), &file).await);
    }
    let last = images.pop().expect("the fifth image");
    for (at, image) in images.iter().enumerate() {
        let watch = until(TaskStop::Interrupted, || running(&stand.node).len() > at);
        let stopped = Delivered::Stopped(TaskStop::Interrupted);
        assert_eq!(stand.advance(*image, &watch).await, stopped);
    }
    let began = calls(&stand.node, JOB_START);
    let watch = until(TaskStop::Interrupted, || {
        calls(&stand.node, JOB_START) > began
    });
    let stopped = Delivered::Stopped(TaskStop::Interrupted);
    assert_eq!(stand.advance(last, &watch).await, stopped);
    let others = async {
        let is_turned_away = async || calls(&stand.node, JOB_START) >= began + 5;
        eventually("the queue", is_turned_away).await;
        let waits = format!("{COPIES} WHERE image_id = '{last}' AND state = 'waiting'");
        let waiting = rows(&stand.panel, &waits).await;
        assert_eq!(waiting.len(), 1);
        let copy: Value = serde_json::from_str(&waiting[0]).expect("a row");
        assert_eq!(copy["numbers"]["attempts"], json!(0), "{copy}");
        for image in &images {
            assert_eq!(stand.advance(*image, &to_the_end()).await, ready(&file));
        }
    };
    let watch = to_the_end();
    let all = async { tokio::join!(stand.advance(last, &watch), others) };
    let (delivered, ()) = stand.with_the_node_at_work(&file, all).await;
    assert_eq!(delivered, ready(&file));
    assert_eq!(published(&stand.works().await, &file), 5);
    assert_eq!(cancels(&stand.node), 1);
}

#[tokio::test]
async fn a_file_of_another_sum_fails_the_copy_with_the_reason_and_without_the_address() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let other = FakeImage::new("another file", DISK_MIB);
    let image = stand.image("base", &file).await;
    let refused = stand.deliver(image, &other).await;
    let Delivered::Failed {
        error,
        detail: Some(detail),
    } = refused.clone()
    else {
        panic!("a failure was expected, got {refused:?}");
    };
    assert_eq!(error, "vm.image.error.digest");
    let copy = stand.copies().await.pop().expect("a copy");
    assert_eq!(
        (&copy["state"], &copy["error"], &copy["error_detail"]),
        (&json!("failed"), &json!(error), &json!(detail))
    );
    let news = "SELECT to_json(event)::text FROM keel_outbox event";
    for text in [copy.to_string(), rows(&stand.panel, news).await.concat()] {
        assert!(!text.contains("mirror-"), "{text}");
        assert!(!text.contains(SIGNED), "{text}");
    }

    stand.leave_at_a_job(image, TaskStop::Interrupted).await;
    let sql = format!(
        "UPDATE vm_image_copy SET numbers = jsonb_set(numbers, '{{target}}', to_jsonb('{}'::text))",
        other.digest()
    );
    execute(&stand.panel, &sql).await;
    let refused = stand.deliver(image, &file).await;
    let is_refused =
        matches!(&refused, Delivered::Failed { error, .. } if error == "vm.image.error.digest");
    assert!(is_refused, "{refused:?}");
    assert_eq!(stand.copies().await[0]["digest"], Value::Null);
}

#[tokio::test]
async fn an_image_deleted_while_it_is_fetched_is_cancelled_on_the_node_before_its_row_goes() {
    for (is_restarted, side) in [
        (false, None),
        (true, Some(Break::Before)),
        (true, Some(Break::After)),
    ] {
        let mut stand = Stand::new().await;
        let file = FakeImage::new("base", DISK_MIB);
        let image = stand.image("base", &file).await;
        let watch = to_the_end();
        let gone = if is_restarted {
            stand.leave_at_a_job(image, TaskStop::Interrupted).await;
            stand.delete(image).await;
            stand = stand.restarted().await;
            for op in [JOB_CANCEL, IMAGE_DROP] {
                stand.node.break_at(op, 1, side.expect("a break"));
            }
            let (gone, ()) = tokio::join!(stand.advance(image, &watch), stand.obey_the_cancel());
            gone
        } else {
            let deleted = async {
                let is_fetched = async || !running(&stand.node).is_empty();
                eventually("the fetch", is_fetched).await;
                stand.delete(image).await;
                stand.obey_the_cancel().await;
            };
            let (gone, ()) = tokio::join!(stand.advance(image, &watch), deleted);
            gone
        };
        assert_eq!(gone, Delivered::Gone);
        let works = stand.works().await;
        let ends: Vec<_> = works.iter().map(|work| work.end.clone()).collect();
        assert_eq!(ends, [Some(WorkEnd::Cancelled)]);
        let calls = stand.node.calls();
        let at = |op: &str| calls.iter().position(|call| call == op);
        assert!(at(JOB_CANCEL) < at(IMAGE_DROP), "{calls:?}");
        assert_eq!(at(IMAGE_PUBLISH), None);
        for folder in ["images", "work"] {
            assert_eq!(stand.files(folder), BTreeSet::new(), "{folder}");
        }
        assert_eq!(stand.copies().await, Vec::<Value>::new());
        assert_eq!(rows(&stand.panel, IMAGES).await, Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_file_two_images_share_is_fetched_once_stays_for_the_other_and_goes_with_the_last() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let [one, two] = [
        stand.image("one", &file).await,
        stand.image("two", &file).await,
    ];
    assert_eq!(stand.deliver(one, &file).await, ready(&file));
    assert_eq!(stand.advance(two, &to_the_end()).await, ready(&file));
    assert_eq!(published(&stand.works().await, &file), 1);

    stand.delete(one).await;
    assert_eq!(stand.advance(one, &to_the_end()).await, Delivered::Gone);
    assert_eq!(calls(&stand.node, IMAGE_DROP), 0);
    assert_eq!(stand.advance(two, &to_the_end()).await, ready(&file));

    stand.delete(two).await;
    let three = stand.image("three", &file).await;
    let watches = [to_the_end(), to_the_end()];
    let both = async {
        tokio::join!(
            stand.advance(three, &watches[0]),
            stand.advance(two, &watches[1])
        )
    };
    let ends = stand.with_the_node_at_work(&file, both).await;
    assert_eq!(ends, (ready(&file), Delivered::Gone));
    assert_eq!(calls(&stand.node, IMAGE_DROP), 1);
    assert_eq!(published(&stand.works().await, &file), 2);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));

    stand.delete(three).await;
    assert_eq!(stand.advance(three, &to_the_end()).await, Delivered::Gone);
    assert_eq!(stand.files("images"), BTreeSet::new());
    assert_eq!(rows(&stand.panel, IMAGES).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_ready_copy_whose_file_is_gone_is_brought_again_and_one_that_is_there_is_not() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
    let known = stand.copies().await;
    assert_eq!(stand.advance(image, &to_the_end()).await, ready(&file));
    assert_eq!(stand.copies().await, known);
    fs::remove_file(stand.node.storage().join("images").join(file_of(&file)))
        .expect("a file somebody took away");
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
    assert_eq!(published(&stand.works().await, &file), 2);
    assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
}

#[tokio::test]
async fn a_damaged_file_of_the_sum_fails_the_copy_each_time_before_anything_is_fetched() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    assert_eq!(stand.deliver(image, &file).await, ready(&file));
    let path = stand.node.storage().join("images").join(file_of(&file));
    fs::remove_file(&path).expect("the file of the image");
    fs::write(&path, "damaged").expect("a damaged file in its place");
    let began = calls(&stand.node, JOB_START);
    for _ in 0..2 {
        let watch = until(TaskStop::Interrupted, || {
            calls(&stand.node, JOB_START) > began
        });
        let refused = stand.advance(image, &watch).await;
        let is_refused = matches!(&refused, Delivered::Failed { error, .. } if error == "vm.image.error.damaged");
        assert!(is_refused, "{refused:?}");
    }
    assert_eq!(calls(&stand.node, JOB_START), began);
}

#[tokio::test]
async fn a_deleted_image_lets_go_of_a_storage_the_node_offers_no_more_and_its_file_stays_there() {
    for is_known_to_the_panel in [true, false] {
        let stand = Stand::new().await;
        let file = FakeImage::new("base", DISK_MIB);
        let image = stand.image("base", &file).await;
        assert_eq!(stand.deliver(image, &file).await, ready(&file));
        stand
            .node
            .change_policy(|policy| policy["storages"] = json!({}));
        if !is_known_to_the_panel {
            execute(&stand.panel, "DELETE FROM vm_node_storage_state").await;
        }
        stand.delete(image).await;
        assert_eq!(stand.advance(image, &to_the_end()).await, Delivered::Gone);
        assert_eq!(stand.copies().await, Vec::<Value>::new());
        assert_eq!(rows(&stand.panel, IMAGES).await, Vec::<String>::new());
        assert_eq!(stand.files("images"), BTreeSet::from([file_of(&file)]));
    }
}

#[tokio::test]
async fn a_failure_whose_work_the_node_still_has_is_cancelled_before_another_attempt() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    stand.leave_at_a_job(image, TaskStop::Interrupted).await;
    let sql = "UPDATE vm_image_copy SET state = 'failed', error = 'vm.image.error.cancelled'";
    execute(&stand.panel, sql).await;
    let watch = to_the_end();
    let mut advancing = pin!(stand.advance(image, &watch));
    tokio::select! {
        early = &mut advancing => panic!("the work still runs: {early:?}"),
        () = stand.obey_the_cancel() => {}
    }
    let delivered = stand.with_the_node_at_work(&file, advancing).await;
    assert_eq!(delivered, ready(&file));
    let works = stand.works().await;
    let has = |end: WorkEnd| works.iter().any(|work| work.end.as_ref() == Some(&end));
    assert_eq!(works.len(), 2);
    assert!(has(WorkEnd::Cancelled) && has(WorkEnd::Published));
}

#[tokio::test]
async fn a_storage_of_another_cluster_gets_no_row_and_no_call_of_the_node() {
    let stand = Stand::new().await;
    let file = FakeImage::new("base", DISK_MIB);
    let image = stand.image("base", &file).await;
    let refused = stand.advance_on(image, FOREIGN, &to_the_end()).await;
    assert_eq!(refused.unwrap_err().key(), "keel.error.not_found");
    assert_eq!(stand.copies().await, Vec::<Value>::new());
    let calls = stand.node.calls();
    let on_images = |call: &String| call.starts_with("vm.image.") || call.starts_with("vm.job.");
    assert!(!calls.iter().any(on_images), "{calls:?}");
}
