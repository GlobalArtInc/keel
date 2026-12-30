use std::collections::BTreeSet;
use std::fs;
use std::sync::mpsc;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_system::audit::api::Flush;
use keel_testkit::{Harness, Who, tokio};
use keel_vm_agent::MachineId;
use keel_vm_agent::hypervisor::HypervisorError;
use keel_vm_agent::names::{
    DISK_CREATE, DISK_TRASH, MACHINE_FORGET, MACHINE_PUT, MACHINE_START, MACHINE_STOP, NET_APPLY,
    NET_CHECK, NET_DROP, SEED_WRITE,
};
use keel_vm_agent::testing::{Break, FakeHypervisor, FakeImage, FakeNode, HypervisorCall};
use keel_vm_machines::limits::MACHINES;
use rustix::io::Errno;
use tempfile::TempDir;
use tokio::runtime::{self, Runtime};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::addresses::merge;
use crate::advance::{DISK_MIB, Stand, calls, cancels, configured, file_of, running};
use crate::create::{KEY, Site, USER_DATA, error, pool_of};
use crate::machines::limit;
use crate::support::{PATIENCE, data, eventually, execute, rows};

const STEPS: [&str; 6] = [
    MACHINE_PUT,
    DISK_CREATE,
    SEED_WRITE,
    NET_CHECK,
    NET_APPLY,
    MACHINE_START,
];
pub const BACK: [&str; 4] = [MACHINE_STOP, DISK_TRASH, MACHINE_FORGET, NET_DROP];
pub const RUNNING: &str = "running t t done start - 0 created,started bound";
const SILENT: &str = "unknown f f running start - 1 created reserved";
const UNAVAILABLE: &str = "host.error.unavailable";
pub const REFUSED: &str = "vm.machine.error.refused";
pub const UNDONE: &str = "stopped f f cancelled drop - 0 created,deleted resting";
const STOPPED: &str = "stopped f f done net - 0 created bound";
const STORY: &str = "SELECT concat_ws(' ', machine.state, machine.started_at IS NOT NULL, \
    machine.machine_type IS NOT NULL, operation.state, coalesce(operation.step, '-'), \
    coalesce(operation.error, '-'), \
    (SELECT count(*) FROM vm_machine_secret secret WHERE secret.machine_id = machine.id), \
    (SELECT string_agg(event.kind, ',' ORDER BY event.id) FROM vm_machine_event event \
        WHERE event.machine_id = machine.id), \
    (SELECT string_agg(address.state, ',') FROM vm_address_lease lease \
        JOIN vm_address address ON address.id = lease.address_id WHERE lease.holder = machine.id)) \
    FROM vm_machine machine JOIN vm_operation operation ON operation.machine_id = machine.id \
    WHERE machine.id = ";
const TOLD: &str = "SELECT coalesce(string_agg(data_json ->> 'state', ',' ORDER BY seq), '') \
    FROM keel_outbox WHERE type = 'vm.machine.changed' AND data_json ->> 'id' = ";
const NUMBERS: &str = "SELECT numbers::text FROM vm_operation";
const DIRECTION: &str =
    "SELECT concat_ws(' ', state, step, coalesce(error, '-'), cancel_requested) FROM vm_operation";
pub const TASKS: &str = "SELECT state FROM task_job WHERE function = 'vm.machine.run' ORDER BY id";
const TASK: &str = "SELECT id FROM task_job WHERE function = 'vm.machine.run'";
const ENDS: &str = "SELECT concat_ws(' ', state, error_json) FROM task_job \
    WHERE function = 'vm.machine.run' ORDER BY id";
const TEND: &str = "vm.machine.tend";
pub const PUT_AGAIN: &str = "DROP TRIGGER vm_test_refuse ON vm_operation";
const BURY: &str = "SELECT pg_terminate_backend(pid)::text FROM pg_stat_activity \
    WHERE datname = current_database() AND pid <> pg_backend_pid()";

impl Site {
    pub async fn roomy() -> Self {
        let mut site = Self::at_work().await;
        let accounts = site.stand.panel.fixtures().accounts.clone();
        for account in [accounts.reseller, accounts.a1] {
            limit(&site.stand.panel, account, MACHINES, 100).await;
        }
        let at_will = json!({ "at_once": 64, "pause_seconds": 0 });
        let node = &site.stand.node;
        node.change_policy(|policy| policy["starts"] = at_will);
        site.pool = pool_of(&site.stand, site.network, "198.51.100.0/24").await;
        site
    }

    pub async fn machine(&self, name: &str, changes: Value) -> Id {
        let mut asked = json!({ "name": name, "memoryMib": 512, "pool6": null });
        merge(&mut asked, changes);
        let reply = self.create(Who::A1, asked).await;
        let id = data(&reply)["id"].as_str().expect("the id of a machine");
        id.parse().expect("an id")
    }

    pub async fn story(&self, machine: Id) -> String {
        self.row(&format!("{STORY}'{machine}'")).await
    }

    pub async fn told(&self, machine: Id) -> String {
        self.row(&format!("{TOLD}'{machine}'")).await
    }

    pub async fn becomes(&self, machine: Id, story: &str) {
        let is_so = async || self.story(machine).await == story;
        let in_time = timeout(PATIENCE / 2, eventually("the end", is_so)).await;
        if in_time.is_err() {
            let ends = rows(&self.stand.panel, ENDS).await;
            assert_eq!(self.story(machine).await, story, "{ends:?}");
        }
    }

    pub async fn is_at(&self, direction: &str) {
        let is_so = async || rows(&self.stand.panel, DIRECTION).await == [direction];
        eventually(&format!("{direction} of the operation"), is_so).await;
    }

    pub async fn tasks_are(&self, states: &[&str]) {
        let is_so = async || rows(&self.stand.panel, TASKS).await == states;
        eventually(&format!("{states:?} of the tasks"), is_so).await;
    }

    pub async fn restarted(self) -> Self {
        Self {
            stand: self.stand.restarted().await,
            ..self
        }
    }

    pub async fn made_slow(self) -> Self {
        let slow = json!({ "retry_ms": [600_000] });
        let stand = self.stand.handed_over(|panel| panel.section("vm", slow));
        Self {
            stand: stand.await,
            ..self
        }
    }

    pub async fn left_before_the_disk(self) -> (Self, Id) {
        let site = self.made_slow().await;
        site.stand.node.break_at(DISK_CREATE, 1, Break::Before);
        let machine = site.machine("web", json!({})).await;
        site.is_at("running disk - f").await;
        (site, machine)
    }

    pub async fn refuses(&self, change: &str) {
        let refuse = format!(
            "CREATE FUNCTION vm_test_refuse() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'the test refuses the change'; END $$; \
             CREATE TRIGGER vm_test_refuse BEFORE UPDATE ON vm_operation FOR EACH ROW \
                 WHEN ({change}) EXECUTE FUNCTION vm_test_refuse()"
        );
        execute(&self.stand.panel, &refuse).await;
    }

    fn stands_on_the_node(&self, machines: &[Id]) {
        self.stand_alone_on_the_node(machines);
        self.nothing_is_undone();
    }

    fn stand_alone_on_the_node(&self, machines: &[Id]) {
        let node = &self.stand.node;
        for machine in machines {
            let id = MachineId::from(*machine);
            assert_eq!(node.hypervisor().starts(id), 1, "{machine}");
            assert!(node.firewall().rules(id).is_some(), "{machine}");
        }
        let named = machines.iter().map(ToString::to_string);
        assert_eq!(self.stand.files("machines"), named.collect());
    }

    fn nothing_is_undone(&self) {
        for op in BACK {
            assert_eq!(calls(&self.stand.node, op), 0, "{op}");
        }
        for folder in ["trash", "work"] {
            assert_eq!(self.stand.files(folder), BTreeSet::new(), "{folder}");
        }
    }

    pub fn loses(&self, file: &FakeImage) {
        let images = self.stand.node.storage().join("images");
        fs::remove_file(images.join(file_of(file))).expect("the image on the node");
    }

    async fn becomes_with(&self, file: &FakeImage, machine: Id, story: &str) {
        eventually("the machine from its image", async || {
            file.deliver(self.stand.node.jobs());
            self.story(machine).await == story
        })
        .await;
    }

    async fn is_taken_back(&self, machine: Id) {
        eventually("the way back", async || {
            self.stand.poll().await;
            self.story(machine).await == UNDONE
        })
        .await;
        self.tasks_are(&["cancelled", "done"]).await;
        assert_eq!(self.stand.files("machines"), BTreeSet::new());
    }

    pub async fn numbers(&self) -> Value {
        serde_json::from_str(&self.row(NUMBERS).await).expect("the numbers")
    }
}

pub fn given_up(step: &str, reason: &str) -> String {
    format!("error f f failed {step} {reason} 0 created,failed resting")
}

pub fn base() -> FakeImage {
    FakeImage::new("base", DISK_MIB)
}

fn life() -> Runtime {
    let runtime = runtime::Builder::new_current_thread().enable_all().build();
    runtime.expect("a runtime")
}

pub async fn times_called(panel: &Harness, function: &str) -> String {
    let flush = panel.registry().services().get::<Flush>();
    flush.expect("the audit").flush().await.expect("a flush");
    let count = format!("SELECT count(*)::text FROM audit_call WHERE function = '{function}'");
    rows(panel, &count).await.remove(0)
}

#[tokio::test]
async fn a_machine_is_made_whole_and_started_once_wherever_a_call_breaks() {
    let site = Site::roomy().await;
    let node = &site.stand.node;
    let mut machines = Vec::new();
    for side in ["before", "after", "busy"] {
        for op in STEPS {
            match side {
                "before" => node.break_at(op, 1, Break::Before),
                "after" => node.break_at(op, 1, Break::After),
                _ => node.busy_next(op),
            }
            let name = format!("{side}-{op}").replace('.', "-");
            let asked = calls(node, op);
            let machine = site.machine(&name, json!({})).await;
            site.becomes(machine, RUNNING).await;
            let repeats = if side == "before" { 1 } else { 2 };
            let at_the_start = usize::from(op == NET_APPLY);
            assert_eq!(calls(node, op) - asked, repeats + at_the_start, "{name}");
            let told = if op == MACHINE_START && side != "busy" {
                "unknown,running"
            } else {
                "running"
            };
            assert_eq!(site.told(machine).await, told, "{name}");
            machines.push(machine);
        }
    }
    site.stands_on_the_node(&machines);
}

#[test]
fn a_panel_that_dies_in_a_step_leaves_the_machine_to_the_next_one() {
    let folder = TempDir::new().expect("a folder for the panels");
    let first = life();
    let (node, key, places, database) = first.block_on(async {
        let site = Site::roomy().await;
        let Site {
            stand: Stand { node, panel },
            image,
            network,
            pool,
            pool6,
        } = site;
        let key = panel.key().clone();
        let database = panel.stop().await;
        (node, key, [image, network, pool, pool6], database)
    });
    let panel = async |node: &Arc<FakeNode>, retry_ms: u64| {
        let [image, network, pool, pool6] = places;
        let panel = configured(node)
            .section("vm", json!({ "retry_ms": [retry_ms] }))
            .database(database.handle())
            .data_dir(folder.path())
            .key(key.clone());
        Site {
            stand: Stand {
                node: Arc::clone(node),
                panel: panel.boot().await,
            },
            image,
            network,
            pool,
            pool6,
        }
    };
    let mut machines: Vec<Id> = Vec::new();
    let end = |made: usize| {
        if made < STEPS.len() {
            RUNNING.to_owned()
        } else {
            given_up("drop", REFUSED)
        }
    };
    let steps = STEPS.into_iter().chain(BACK);
    for (made, op) in steps.enumerate() {
        let dying = life();
        let machine = dying.block_on(async {
            let site = panel(&node, 600_000).await;
            for (made, machine) in machines.iter().enumerate() {
                site.becomes(*machine, &end(made)).await;
            }
            if made >= STEPS.len() {
                let refused = HypervisorError::Refused("no such model".to_owned());
                let hypervisor = node.hypervisor();
                hypervisor.fail_next(HypervisorCall::Start, refused, Break::Before);
            }
            node.break_at(op, 1, Break::After);
            let asked = calls(&node, op);
            let machine = site.machine(&op.replace('.', "-"), json!({})).await;
            eventually(op, async || calls(&node, op) > asked).await;
            machine
        });
        dying.shutdown_background();
        let left = life().block_on(async {
            database.rows(BURY).await;
            database.rows(TASKS).await
        });
        assert_eq!(left.last().map(String::as_str), Some("running"), "{op}");
        machines.push(machine);
    }
    life().block_on(async {
        let site = panel(&node, 10).await;
        for (made, machine) in machines.iter().enumerate() {
            site.becomes(*machine, &end(made)).await;
        }
        site.stand_alone_on_the_node(&machines[..STEPS.len()]);
        let ends = [vec!["done"; STEPS.len()], vec!["failed"; BACK.len()]].concat();
        site.tasks_are(&ends).await;
        site.stand.panel.release().await;
    });
}

#[tokio::test]
async fn a_panel_stopped_in_the_middle_of_a_step_takes_nothing_back_and_the_next_one_goes_on() {
    let site = Site::at_work().await;
    site.loses(&base());
    let machine = site.machine("web", json!({})).await;
    let is_fetched = async || !running(&site.stand.node).is_empty();
    eventually("the work on the image", is_fetched).await;
    let site = site.restarted().await;
    site.is_at("running image - f").await;
    assert_eq!(cancels(&site.stand.node), 0);
    site.becomes_with(&base(), machine, RUNNING).await;
    site.stands_on_the_node(&[machine]);
    site.tasks_are(&["done"]).await;

    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    let site = site.restarted().await;
    site.becomes(machine, RUNNING).await;
    site.stands_on_the_node(&[machine]);
    site.tasks_are(&["done"]).await;
}

#[tokio::test]
async fn a_machine_whose_start_went_unanswered_is_unknown_until_the_node_tells_and_starts_once() {
    for is_cancelled in [false, true] {
        let site = Site::at_work().await;
        let panel = &site.stand.panel;
        limit(panel, panel.fixtures().accounts.a1, MACHINES, 1).await;
        let node = Arc::clone(&site.stand.node);
        let act = move |_: &FakeHypervisor| node.unplug();
        let hypervisor = site.stand.node.hypervisor();
        hypervisor.before_call(HypervisorCall::Start, 1, act);
        let machine = site.machine("web", json!({})).await;
        site.becomes(machine, SILENT).await;
        let above = site.create(Who::A1, json!({ "name": "mail" })).await;
        assert_eq!(error(&above).code, ErrorCode::LimitExceeded);
        if is_cancelled {
            let task = json!({ "id": site.row(TASK).await });
            data(&panel.call(Who::Admin, "task.cancel", task).await);
            site.tasks_are(&["cancelled"]).await;
            site.is_at("running start - f").await;
        }
        assert_eq!(site.story(machine).await, SILENT);

        site.stand.node.plug();
        if is_cancelled {
            site.stand.poll().await;
        }
        site.becomes(machine, RUNNING).await;
        site.stands_on_the_node(&[machine]);
        assert_eq!(site.told(machine).await, "unknown,running");
        let tasks: &[&str] = if is_cancelled {
            &["cancelled", "done"]
        } else {
            &["done"]
        };
        site.tasks_are(tasks).await;
    }
}

#[tokio::test]
async fn the_rules_go_up_again_before_every_start_since_a_node_loses_them_when_it_boots() {
    let site = Site::roomy().await.made_slow().await;
    let node = Arc::clone(&site.stand.node);
    node.break_at(MACHINE_START, 1, Break::Before);
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, SILENT).await;
    node.firewall().flush();
    node.busy_next(MACHINE_START);
    let site = site.restarted().await;
    site.becomes(machine, RUNNING).await;
    assert_eq!(site.told(machine).await, "unknown,running");

    node.break_at(NET_APPLY, 2, Break::Before);
    let other = site.machine("mail", json!({})).await;
    site.becomes(other, RUNNING).await;
    assert_eq!(site.told(other).await, "unknown,running");
    site.stands_on_the_node(&[machine, other]);
}

#[tokio::test]
async fn a_node_that_lacks_something_is_asked_ten_more_times_and_then_has_refused() {
    let site = Site::roomy().await;
    let node = &site.stand.node;
    for _ in 0..10 {
        let down = AgentOpError::new(UNAVAILABLE, "the bridge br0 is down");
        node.firewall().fail_next(down);
    }
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, RUNNING).await;
    assert_eq!(calls(node, NET_APPLY), 12);

    let act = |hypervisor: &FakeHypervisor| hypervisor.confine(None);
    let hypervisor = node.hypervisor();
    hypervisor.before_call(HypervisorCall::Domain, 1, act);
    let machine = site.machine("mail", json!({})).await;
    site.becomes(machine, &given_up("drop", UNAVAILABLE)).await;
    assert_eq!(calls(node, MACHINE_START), 12);
    site.tasks_are(&["done", "failed"]).await;
}

#[tokio::test]
async fn a_task_that_failed_is_followed_by_one_more_and_a_look_without_work_writes_nothing() {
    let site = Site::at_work().await;
    let panel = &site.stand.panel;
    site.stand.looked().await;
    assert_eq!(times_called(panel, TEND).await, "0");
    site.refuses("NEW.step = 'put'").await;
    let machine = site.machine("web", json!({})).await;
    let is_failed = async || {
        let tasks = rows(panel, TASKS).await;
        tasks.first().is_some_and(|state| state == "failed")
    };
    eventually("a task that failed", is_failed).await;
    site.is_at("running image - f").await;

    execute(panel, PUT_AGAIN).await;
    site.stand.poll().await;
    site.becomes(machine, RUNNING).await;
    site.stands_on_the_node(&[machine]);
    let failed = rows(panel, TASKS).await.len() - 1;
    let tasks = [vec!["failed"; failed], vec!["done"]].concat();
    site.tasks_are(&tasks).await;
    site.stand.looked().await;
    site.tasks_are(&tasks).await;
    assert_eq!(times_called(panel, TEND).await, failed.to_string());
}

#[tokio::test]
async fn a_task_cancelled_before_the_start_is_a_cancel_and_another_task_takes_the_way_back() {
    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    let task = json!({ "id": site.row(TASK).await });
    data(&site.stand.panel.call(Who::Admin, "task.cancel", task).await);
    site.is_taken_back(machine).await;

    let site = Site::at_work().await;
    site.without_work().await;
    let machine = site.machine("web", json!({})).await;
    let never_begun = "UPDATE task_job SET state = 'cancelled' WHERE function = 'vm.machine.run'";
    execute(&site.stand.panel, never_begun).await;
    site.stand.poll().await;
    let over = "stopped f f cancelled - - 0 created,deleted resting";
    site.becomes(machine, over).await;
    site.stand.looked().await;
    site.tasks_are(&["cancelled"]).await;
    assert_eq!(calls(&site.stand.node, MACHINE_PUT), 0);
}

#[tokio::test]
async fn a_cancel_that_comes_in_the_middle_of_a_quick_step_is_not_lost() {
    for starts in [true, false] {
        let site = Site::at_work().await;
        let node = &site.stand.node;
        let (reached, at_the_node) = oneshot::channel();
        let (let_go, held) = mpsc::channel();
        let act = move |_: &FakeHypervisor| {
            reached.send(()).expect("a test that waits for the node");
            held.recv().expect("a test that lets the node go on");
        };
        let hypervisor = node.hypervisor();
        hypervisor.before_call(HypervisorCall::Domain, 1, act);
        let machine = site.machine("web", json!({ "start": starts })).await;
        at_the_node.await.expect("the question about the addresses");
        let task = json!({ "id": site.row(TASK).await });
        data(&site.stand.panel.call(Who::Admin, "task.cancel", task).await);
        let_go.send(()).expect("a node that waits");
        site.is_taken_back(machine).await;
        assert_eq!(calls(node, MACHINE_START), 0);
    }
}

#[tokio::test]
async fn an_operation_that_is_closed_ends_the_task_that_waits_with_it() {
    let (site, _) = Site::at_work().await.left_before_the_disk().await;
    let closed = "UPDATE vm_operation SET state = 'failed', ended_at = now()";
    execute(&site.stand.panel, closed).await;
    site.tasks_are(&["done"]).await;
    site.is_at("failed disk - f").await;
}

#[tokio::test]
async fn a_storage_the_node_offers_no_more_is_a_refusal() {
    let site = Site::at_work().await;
    site.without_work().await;
    let machine = site.machine("web", json!({})).await;
    let node = &site.stand.node;
    node.change_policy(|policy| policy["storages"] = json!({}));
    site.stand.poll().await;
    let site = site.restarted().await;
    let refused = given_up("image", "vm.image.error.storage");
    site.becomes(machine, &refused).await;
    site.tasks_are(&["failed"]).await;
}

#[tokio::test]
async fn an_image_gone_from_the_node_is_delivered_again_but_not_without_end() {
    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    site.loses(&base());
    let before = site.numbers().await;
    let site = site.restarted().await;
    site.becomes_with(&base(), machine, RUNNING).await;
    site.stands_on_the_node(&[machine]);
    let after = site.numbers().await;
    assert_eq!(after["rounds"], json!(1));
    assert_eq!(after["disk"], before["disk"]);

    let site = Site::at_work().await;
    let node = &site.stand.node;
    node.volumes().refuse_clones(Some(Errno::IO));
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, &given_up("drop", "host.error.io"))
        .await;
    site.tasks_are(&["failed"]).await;
    site.stand.looked().await;
    site.tasks_are(&["failed"]).await;
    assert_eq!(calls(node, DISK_CREATE), 4);
}

#[tokio::test]
async fn an_image_of_another_sum_gets_another_number_for_the_disk() {
    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    site.loses(&base());
    let newer = FakeImage::new("newer", DISK_MIB);
    let changed = format!("UPDATE vm_image SET digest = '{}'", newer.digest());
    execute(&site.stand.panel, &changed).await;
    let before = site.numbers().await;
    assert_eq!(before["digest"], json!(base().digest()));
    let site = site.restarted().await;
    site.becomes_with(&newer, machine, RUNNING).await;
    site.stands_on_the_node(&[machine]);
    let after = site.numbers().await;
    assert_eq!(after["digest"], json!(newer.digest()));
    assert_ne!(after["disk"], before["disk"]);
    assert_eq!(after["put"], before["put"]);
}

#[tokio::test]
async fn a_machine_nobody_asked_to_start_ends_stopped_and_its_secrets_are_nowhere_in_the_panel() {
    let site = Site::at_work().await;
    let changes = json!({ "start": false, "password": true, "userData": USER_DATA });
    let machine = site.machine("web", changes).await;
    site.becomes(machine, STOPPED).await;
    let node = &site.stand.node;
    assert_eq!(calls(node, MACHINE_START), 0);
    assert_eq!(calls(node, SEED_WRITE), 1);
    assert_eq!(site.told(machine).await, "stopped");
    site.tasks_are(&["done"]).await;
    let key = KEY.split(' ').nth(1).expect("the body of the key");
    for table in ["task_job", "vm_operation", "keel_outbox"] {
        let all = format!("SELECT to_jsonb(line)::text FROM {table} line");
        for line in rows(&site.stand.panel, &all).await {
            for hidden in ["$6$", key, "the-hidden-package"] {
                assert!(!line.contains(hidden), "{table} holds {hidden}");
            }
        }
    }
}
