use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::futures::future::pending;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};
use keel_vm_agent::names::HOST_PROBE;
use keel_vm_agent::testing::FakeNode;
use keel_vm_nodes::api::{AfterPoll, NodeDirectory, Nodes, Refusal, RoomFault};

use crate::advance::calls;
use crate::support::{MAIN, data, eventually, online, panel, problems, rows, vm};

const STATE: &str = "SELECT state || ' ' || failures FROM vm_node";
const NEWS: &str = "SELECT type FROM keel_outbox WHERE type IN ('vm.node.online', 'vm.node.unreachable') ORDER BY seq";
const KEPT: &str = "SELECT count(*)::text FROM audit_call WHERE function = 'vm.node.observe'";
const FREE: &str = "SELECT free_mib::text FROM vm_node_storage_state";
const WAITING: &str = "SELECT count(*)::text FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE '%vm_node_storage_state%'";
const TOTAL_MIB: u64 = 1_048_576;
const SOON: Duration = Duration::from_secs(10);
const SETTLED: Duration = Duration::from_millis(200);

fn main_id() -> Id {
    MAIN.parse().expect("the id of the first node")
}

fn service<T: ?Sized + Send + Sync + 'static>(harness: &Harness) -> Arc<T> {
    let services = harness.registry().services();
    services.get::<T>().expect("a service of the node module")
}

async fn answered(harness: &Harness) -> bool {
    let reply = harness
        .call(Who::Admin, "vm.node.check", json!({ "id": MAIN }))
        .await;
    data(&reply)["answered"] == json!(true)
}

async fn add_local(harness: &Harness) -> String {
    let params = json!({ "cluster": MAIN, "name": "local" });
    let reply = harness
        .call(Who::Admin, "vm.node.storage.create", params)
        .await;
    let id = data(&reply)["id"].as_str().expect("the id of a storage");
    id.to_owned()
}

fn fill(node: &FakeNode, percent: u64) {
    node.facts()
        .change(|facts| facts.storage.free_mib = TOTAL_MIB - TOTAL_MIB * percent / 100);
}

fn hold(node: &Arc<FakeNode>) -> (mpsc::Sender<()>, JoinHandle<()>) {
    let (release, held) = mpsc::channel::<()>();
    let (taken, ready) = mpsc::channel();
    let node = Arc::clone(node);
    let holder = std::thread::spawn(move || {
        node.facts().change(|_| {
            taken.send(()).expect("the test waits");
            let _ = held.recv();
        });
    });
    ready.recv().expect("the node is held");
    (release, holder)
}

fn probes(node: &FakeNode) -> usize {
    calls(node, HOST_PROBE)
}

async fn asked_again(node: &FakeNode, before: usize) {
    eventually("a question to the node", async || probes(node) > before).await;
}

#[tokio::test]
async fn polls_that_change_nothing_but_numbers_leave_no_event_and_no_line_in_the_audit() {
    let node = FakeNode::new();
    let harness = panel(&node)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    online(&harness).await;
    add_local(&harness).await;
    for percent in [10, 20, 30] {
        fill(&node, percent);
        assert!(answered(&harness).await);
    }
    let free = TOTAL_MIB - TOTAL_MIB * 30 / 100;
    assert_eq!(rows(&harness, FREE).await, [free.to_string()]);
    assert_eq!(rows(&harness, NEWS).await, ["vm.node.online"]);
    eventually("the first answer in the audit", async || {
        rows(&harness, KEPT).await == ["1"]
    })
    .await;
    node.facts()
        .change(|facts| facts.boot_id = Some("another-boot".to_owned()));
    assert!(answered(&harness).await);
    eventually("the restart of the node in the audit", async || {
        rows(&harness, KEPT).await == ["2"]
    })
    .await;
    assert_eq!(rows(&harness, NEWS).await, ["vm.node.online"]);
}

#[tokio::test]
async fn the_third_miss_in_a_row_makes_a_node_unreachable_and_is_told_once() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    node.unplug();
    for state in ["online 1", "online 2"] {
        assert!(!answered(&harness).await);
        assert_eq!(rows(&harness, STATE).await, [state]);
    }
    node.plug();
    assert!(answered(&harness).await);
    assert_eq!(rows(&harness, STATE).await, ["online 0"]);
    node.unplug();
    for state in ["online 1", "online 2", "unreachable 3", "unreachable 4"] {
        assert!(!answered(&harness).await);
        assert_eq!(rows(&harness, STATE).await, [state]);
    }
    let news = ["vm.node.online", "vm.node.unreachable"];
    assert_eq!(rows(&harness, NEWS).await, news);
    assert_eq!(
        problems(&harness).await,
        ["vm.node.unreachable critical node-1"]
    );
    node.plug();
    assert!(answered(&harness).await);
    assert_eq!(rows(&harness, STATE).await, ["online 0"]);
    assert!(problems(&harness).await.is_empty());
}

#[tokio::test]
async fn a_storage_warns_from_eighty_percent_closes_from_ninety_and_comes_back_two_percent_below() {
    const LOW: &str = "vm.node.storage.space warning node-1";
    const FULL: &str = "vm.node.storage.full critical node-1";
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let db = Db::from_connection(harness.db().clone());
    let directory = service::<dyn NodeDirectory>(&harness);
    let use_of_thousand = async |used: u64| {
        node.facts().change(|facts| {
            facts.storage.total_mib = 1000;
            facts.storage.free_mib = 1000 - used;
        });
        assert!(answered(&harness).await);
    };
    let seen = async || {
        let room = directory.room(&db, &main_id()).await.expect("the room");
        let listed = harness
            .call(Who::Admin, "vm.node.storage.list", json!({}))
            .await;
        let state = data(&listed)["data"][0]["state"].clone();
        (room[0].closed(0), state, problems(&harness).await)
    };
    use_of_thousand(900).await;
    add_local(&harness).await;
    assert_eq!(seen().await, (true, json!("filled"), vec![FULL.to_owned()]));
    for (used, closed, state, raised) in [
        (779, false, "works", &[][..]),
        (799, false, "works", &[][..]),
        (800, false, "low", &[LOW][..]),
        (780, false, "low", &[LOW][..]),
        (779, false, "works", &[][..]),
        (899, false, "low", &[LOW][..]),
        (900, true, "filled", &[FULL][..]),
        (880, true, "filled", &[FULL][..]),
        (879, false, "low", &[LOW][..]),
    ] {
        use_of_thousand(used).await;
        let raised = raised.iter().map(ToString::to_string).collect();
        assert_eq!(seen().await, (closed, json!(state), raised), "{used}");
    }
}

#[tokio::test]
async fn an_unprepared_storage_is_shown_so_and_takes_no_disk() {
    let node = FakeNode::new();
    let spare = node.storage().with_file_name("spare");
    node.change_policy(|policy| policy["storages"]["spare"] = json!(spare));
    let harness = vm(&node).await;
    online(&harness).await;
    for name in ["local", "spare"] {
        let params = json!({ "cluster": MAIN, "name": name });
        let reply = harness
            .call(Who::Admin, "vm.node.storage.create", params)
            .await;
        data(&reply);
    }
    let shown = async || {
        let reply = harness
            .call(Who::Admin, "vm.node.storage.list", json!({}))
            .await;
        let mut shown: Vec<Value> = data(&reply)["data"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| json!([row["name"], row["state"]]))
            .collect();
        shown.sort_by_key(ToString::to_string);
        shown
    };
    assert_eq!(
        shown().await,
        [json!(["local", "works"]), json!(["spare", "unprepared"])]
    );
    let db = Db::from_connection(harness.db().clone());
    let directory = service::<dyn NodeDirectory>(&harness);
    let room = directory.room(&db, &main_id()).await.expect("the room");
    let mut faults: Vec<(&str, Vec<RoomFault>)> = room
        .iter()
        .map(|room| (room.name.as_str(), room.faults(0)))
        .collect();
    faults.sort_by_key(|(name, _)| *name);
    assert_eq!(
        faults,
        [("local", vec![]), ("spare", vec![RoomFault::Unprepared])]
    );
    node.facts().change(|facts| facts.storage.present = false);
    assert!(answered(&harness).await);
    assert_eq!(
        shown().await,
        [json!(["local", "missing"]), json!(["spare", "missing"])]
    );
}

#[tokio::test]
async fn a_storage_that_copies_slowly_is_named_and_one_missing_or_open_to_others_is_not_offered() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    add_local(&harness).await;
    node.facts()
        .change(|facts| facts.storage.clones = Some(false));
    assert!(answered(&harness).await);
    assert_eq!(
        problems(&harness).await,
        ["vm.node.storage.clones warning node-1"]
    );
    let db = Db::from_connection(harness.db().clone());
    let directory = service::<dyn NodeDirectory>(&harness);
    for (present, private) in [(true, false), (false, true)] {
        node.facts().change(|facts| {
            facts.storage.present = present;
            facts.storage.private = private;
        });
        assert!(answered(&harness).await);
        let room = directory.room(&db, &main_id()).await.expect("the room");
        assert_eq!(room.len(), 1);
        assert_eq!(room[0].faults(0), [RoomFault::Away]);
        assert_eq!(
            problems(&harness).await,
            ["vm.node.storage.missing critical node-1"]
        );
    }
    node.change_policy(|policy| policy["storages"] = json!({}));
    assert!(answered(&harness).await);
    let room = directory.room(&db, &main_id()).await.expect("the room");
    assert!(room.is_empty(), "{room:?}");
}

#[tokio::test]
async fn a_storage_deleted_while_the_problems_are_looked_for_is_not_missed() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    add_local(&harness).await;
    let deleting = harness.db().begin().await.expect("a transaction");
    deleting
        .execute_unprepared("LOCK TABLE vm_node_storage_state; DELETE FROM vm_node_storage")
        .await
        .expect("a storage that is being deleted");
    let (found, ()) = tokio::join!(problems(&harness), async {
        eventually("a question about the states of the storages", async || {
            rows(&harness, WAITING).await != ["0"]
        })
        .await;
        deleting.commit().await.expect("the storage is deleted");
    });
    assert!(found.is_empty(), "{found:?}");
}

#[tokio::test]
async fn a_node_that_cannot_keep_machines_apart_or_run_them_is_online_and_takes_none() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    node.facts().change(|facts| facts.apparmor = false);
    node.hypervisor().disconnect();
    assert!(answered(&harness).await);
    assert_eq!(rows(&harness, STATE).await, ["online 0"]);
    let db = Db::from_connection(harness.db().clone());
    let directory = service::<dyn NodeDirectory>(&harness);
    let nodes = directory.nodes(&db, &main_id()).await.expect("the nodes");
    assert_eq!(nodes[0].refusals, [Refusal::Hypervisor, Refusal::Isolation]);
    assert_eq!(nodes[0].memory.machines_mib, 65_536 - 4096);
    assert_eq!(
        problems(&harness).await,
        [
            "vm.node.hypervisor critical node-1",
            "vm.node.isolation critical node-1"
        ]
    );
    node.hypervisor().reconnect();
    node.facts().change(|facts| {
        facts.apparmor = true;
        facts.kvm = false;
    });
    assert!(answered(&harness).await);
    let nodes = directory.nodes(&db, &main_id()).await.expect("the nodes");
    assert_eq!(nodes[0].refusals, [Refusal::Virtualization]);
    assert_eq!(
        problems(&harness).await,
        ["vm.node.hypervisor critical node-1"]
    );
}

#[tokio::test]
async fn a_node_whose_libvirt_starts_no_machine_takes_none_and_says_which_one_it_needs() {
    const OLD: &str =
        "UPDATE vm_node SET probe = jsonb_set(probe, '{hypervisor,libvirt}', '\"11.3.0\"')";
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    node.unplug();
    let db = harness.db();
    db.execute_unprepared(OLD).await.expect("an old libvirt");
    let screen = harness
        .call(Who::Admin, "vm.node.get", json!({ "id": MAIN }))
        .await;
    let screen = data(&screen);
    assert_eq!(screen["takesMachines"], json!(false));
    assert_eq!(
        screen["refusals"],
        json!([
            "The hypervisor cannot run machines: the node has libvirt 11.3.0 and needs 12.8.0 or newer, \
             which Debian 13 has in trixie-backports"
        ])
    );
    assert_eq!(
        problems(&harness).await,
        ["vm.node.hypervisor critical node-1"]
    );
}

#[tokio::test]
async fn an_answer_overtaken_by_a_later_question_changes_nothing() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    add_local(&harness).await;
    let before = rows(&harness, FREE).await;
    let overtake = "UPDATE vm_node SET answered = asked + 3";
    let db = harness.db();
    db.execute_unprepared(overtake)
        .await
        .expect("later answers");
    fill(&node, 91);
    answered(&harness).await;
    node.unplug();
    answered(&harness).await;
    assert_eq!(rows(&harness, FREE).await, before);
    assert_eq!(rows(&harness, STATE).await, ["online 0"]);
    node.plug();
    answered(&harness).await;
    answered(&harness).await;
    assert_ne!(rows(&harness, FREE).await, before);
}

#[tokio::test]
async fn a_node_or_a_storage_deleted_while_the_node_thinks_does_not_come_back() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let storage = add_local(&harness).await;
    let (release, holder) = hold(&node);
    let before = probes(&node);
    let nodes = service::<dyn Nodes>(&harness);
    let checking = tokio::spawn(async move { nodes.check(&main_id()).await });
    asked_again(&node, before).await;
    let gone = harness
        .call(
            Who::Admin,
            "vm.node.storage.delete",
            json!({ "ids": [storage] }),
        )
        .await;
    assert_eq!(data(&gone)["deleted"], json!(1));
    release.send(()).expect("the node is held");
    holder.join().expect("the holder");
    checking.await.expect("a check").expect("an answer");
    assert!(rows(&harness, FREE).await.is_empty());

    let (release, holder) = hold(&node);
    let before = probes(&node);
    let nodes = service::<dyn Nodes>(&harness);
    let checking = tokio::spawn(async move { nodes.check(&main_id()).await });
    asked_again(&node, before).await;
    let db = harness.db();
    db.execute_unprepared("DELETE FROM vm_node")
        .await
        .expect("the node is deleted");
    release.send(()).expect("the node is held");
    holder.join().expect("the holder");
    let missing = checking.await.expect("a check").expect_err("no such node");
    assert_eq!(missing.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn the_panel_stops_in_the_middle_of_a_poll() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let (release, holder) = hold(&node);
    let before = probes(&node);
    service::<dyn Nodes>(&harness).poke(&main_id());
    asked_again(&node, before).await;
    let database = tokio::time::timeout(SOON, harness.stop())
        .await
        .expect("the panel stops while the node thinks");
    release.send(()).expect("the node is held");
    holder.join().expect("the holder");
    let harness = panel(&node).database(database).boot().await;
    assert!(answered(&harness).await);
}

static HUNG: AtomicUsize = AtomicUsize::new(0);

static HANGS: ModuleDef = ModuleDef {
    id: "vm_hangs",
    version: "0.0.1",
    sdk: VERSION,
    requires: &["vm_node"],
    migrations: None,
    init: |r| {
        r.contribute(AfterPoll::new("vm.hangs.forever", |_| {
            HUNG.fetch_add(1, Ordering::SeqCst);
            pending()
        }));
        Ok(())
    },
};

#[tokio::test]
async fn a_poke_asks_before_the_time_and_a_handler_that_hangs_holds_no_poll() {
    let node = FakeNode::new();
    let harness = panel(&node).module(&HANGS).boot().await;
    eventually("a handler that hangs", async || {
        HUNG.load(Ordering::SeqCst) == 1
    })
    .await;
    let nodes = service::<dyn Nodes>(&harness);
    for _ in 0..2 {
        let before = probes(&node);
        nodes.poke(&main_id());
        tokio::time::timeout(SOON, asked_again(&node, before))
            .await
            .expect("a poke is heard long before thirty seconds pass");
    }
    assert_eq!(HUNG.load(Ordering::SeqCst), 1);
    assert_eq!(node.calls(), vec![HOST_PROBE; node.calls().len()]);
}

static TOLD: AtomicUsize = AtomicUsize::new(0);

static TELLS: ModuleDef = ModuleDef {
    id: "vm_tells",
    version: "0.0.1",
    sdk: VERSION,
    requires: &["vm_node"],
    migrations: None,
    init: |r| {
        r.contribute(AfterPoll::new("vm.tells.panic", |_| async {
            panic!("a handler of the test panics")
        }))
        .contribute(AfterPoll::new("vm.tells.error", |_| async {
            Err(KeelError::unavailable("vm.tells.error"))
        }))
        .contribute(AfterPoll::new("vm.tells.count", |polled| async move {
            assert_eq!(polled.node, main_id());
            assert!(polled.boot_id.is_some());
            TOLD.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));
        Ok(())
    },
};

#[tokio::test]
async fn the_handlers_are_told_of_every_answer_after_each_other_and_of_no_miss() {
    let node = FakeNode::new();
    let harness = panel(&node).module(&TELLS).boot().await;
    let told = async |times: usize| {
        eventually("the news of a poll", async || {
            TOLD.load(Ordering::SeqCst) == times
        })
        .await;
    };
    told(1).await;
    assert!(answered(&harness).await);
    told(2).await;
    node.unplug();
    assert!(!answered(&harness).await);
    tokio::time::sleep(SETTLED).await;
    told(2).await;
    node.plug();
    assert!(answered(&harness).await);
    told(3).await;
}

#[tokio::test]
async fn a_storage_is_added_by_a_name_a_node_gave_and_only_once() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let offered = async || {
        let reply = harness
            .call(Who::Admin, "vm.node.storage.offered", json!({}))
            .await;
        data(&reply)["data"].clone()
    };
    assert_eq!(
        offered().await,
        json!([{ "value": "local", "label": "local", "hint": "main" }])
    );
    let create = async |name: &str| {
        let params = json!({ "cluster": MAIN, "name": name });
        harness
            .call(Who::Admin, "vm.node.storage.create", params)
            .await
    };
    for (name, key) in [
        ("backup", Some("vm.node.error.storage_unknown")),
        ("local", None),
        ("local", Some("vm.node.error.storage_taken")),
    ] {
        let refused = create(name).await.error().map(|error| {
            assert_eq!(error.fields[0].path, "name");
            error.fields[0].key.clone().expect("a key")
        });
        assert_eq!(refused.as_deref(), key, "{name}");
    }
    assert_eq!(offered().await, json!([]));
    let listed = harness
        .call(Who::Admin, "vm.node.storage.list", json!({}))
        .await;
    let row = &data(&listed)["data"][0];
    assert_eq!(row["room"], json!("47.4 GiB of 1 TiB in use (4%)"));
    let screen = harness
        .call(Who::Admin, "vm.node.get", json!({ "id": MAIN }))
        .await;
    let screen = data(&screen);
    assert_eq!(screen["state"], json!("online"));
    assert_eq!(
        screen["memory"],
        json!("5.4 GiB of 64 GiB in use, 4 GiB kept for the node")
    );
    assert_eq!(
        screen["storages"],
        json!(["local: 47.4 GiB of 1 TiB in use (4%), instant copies"])
    );
    assert_eq!(
        screen["bridges"],
        json!(["br0: present, untagged, VLAN 120"])
    );
}
