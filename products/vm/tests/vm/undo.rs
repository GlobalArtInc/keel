use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::sync::mpsc;
use std::thread;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::{CallError, ErrorCode};
use keel_testkit::{Harness, Reply, Who, tokio};
use keel_vm_agent::MachineId;
use keel_vm_agent::hypervisor::{Domain, DomainReason, DomainState, Hypervisor, HypervisorError};
use keel_vm_agent::names::{
    DISK_CREATE, DISK_TRASH, MACHINE_FORGET, MACHINE_PUT, MACHINE_START, MACHINE_STOP, NET_APPLY,
    NET_CHECK, NET_DROP, SEED_WRITE,
};
use keel_vm_agent::testing::{Break, FakeHypervisor, FakeNode, HypervisorCall};
use keel_vm_machines::limits::MACHINES;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::advance::{calls, running};
use crate::create::{Site, error};
use crate::machines::limit;
use crate::power::STOP;
use crate::run::{BACK, PUT_AGAIN, REFUSED, RUNNING, TASKS, UNDONE, base, given_up};
use crate::support::{PATIENCE, data, eventually, execute, rows};

const CANCEL: &str = "vm.machine.cancel";
pub const GET: &str = "vm.machine.get";
const EVENTS: &str = "vm.machine.events";
const LIST: &str = "vm.machine.list";
const COMMITTED: &str = "vm.machine.error.committed";
const NOTHING: &str = "vm.machine.error.nothing_to_cancel";
const SECRET: &str = "vm.machine.error.secret";
const BUSY: &str = "vm.address.error.busy";
const EPOCH: &str = "vm.machine.error.epoch";
const NO_ROOM: &str = "vm.image.error.room";
const NEIGHBOUR: &str = "02:00:00:00:be:ef";
const ADDRESSES: &str = "SELECT concat_ws(' ', ip, state, coalesce(reason, '-')) \
    FROM vm_address ORDER BY ip";
const SET_ASIDE: &str =
    "SELECT data_json ->> 'ip' FROM keel_outbox WHERE type = 'vm.address.blocked'";
pub const LEFT: &str = "SELECT concat_ws(' ', (SELECT count(*) FROM vm_disk), \
    (SELECT count(*) FROM vm_interface), (SELECT count(*) FROM vm_interface_address), \
    (SELECT count(*) FROM vm_trash), (SELECT count(*) FROM vm_machine WHERE want = 'deleted'))";

impl Site {
    async fn cancel(&self, who: Who, machine: Id) -> Reply {
        let params = json!({ "id": machine });
        self.stand.panel.call(who, CANCEL, params).await
    }

    async fn is_cancelled(&self, machine: Id) {
        let reply = self.cancel(Who::A1, machine).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
    }

    pub async fn card(&self, who: Who, machine: Id) -> Value {
        let params = json!({ "id": machine });
        data(&self.stand.panel.call(who, GET, params).await).clone()
    }

    async fn nobody_else_sees(&self, machine: Id) {
        let panel = &self.stand.panel;
        let refusal = |reply: Reply| CallError {
            request_id: None,
            ..error(&reply).clone()
        };
        let ask = async |who, id: Id| {
            let mut refusals = Vec::new();
            for (function, params) in [
                (GET, json!({ "id": id })),
                (CANCEL, json!({ "id": id })),
                (EVENTS, json!({ "scope": { "machine_id": id } })),
            ] {
                refusals.push(refusal(panel.call(who, function, params).await));
            }
            refusals
        };
        for who in [Who::A2, Who::Unrelated] {
            let hidden = ask(who, machine).await;
            assert_eq!(hidden, ask(who, Id::generate()).await, "{who:?}");
            let is_unknown = |error: &CallError| error.code == ErrorCode::NotFound;
            assert!(hidden.iter().all(is_unknown), "{who:?}: {hidden:?}");
        }
    }

    pub async fn only_one_fits(&self) {
        let panel = &self.stand.panel;
        limit(panel, panel.fixtures().accounts.a1, MACHINES, 1).await;
    }

    pub async fn is_full(&self) {
        let reply = self.create(Who::A1, json!({ "name": "mail" })).await;
        assert_eq!(error(&reply).code, ErrorCode::LimitExceeded);
    }

    pub fn is_off_the_node(&self, machine: Id) {
        let node = &self.stand.node;
        let id = MachineId::from(machine);
        let found = node.hypervisor().domain(id);
        assert_eq!(found, Err(HypervisorError::Missing));
        assert!(node.firewall().rules(id).is_none(), "the rules stay");
        assert_eq!(self.stand.files("machines"), BTreeSet::new());
        let records = match fs::read_dir(node.state().join("machines")) {
            Ok(records) => records.count(),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
                0
            }
        };
        assert_eq!(records, 0, "a record stays");
    }

    pub async fn nothing_is_left(&self, machines: usize) {
        self.only_the_trash_is_left(machines, 0).await;
    }

    pub async fn only_the_trash_is_left(&self, machines: usize, disks: usize) {
        assert_eq!(self.row(LEFT).await, format!("0 0 0 {disks} {machines}"));
    }

    pub async fn reasons(&self, who: Who, machine: Id) -> [Value; 2] {
        let scope = json!({ "scope": { "machine_id": machine } });
        let history = self.stand.panel.call(who, EVENTS, scope).await;
        let last = &data(&history)["data"][0];
        assert_eq!(last["kind"], json!("failed"));
        let card = self.card(who, machine).await;
        [card["previousError"].clone(), last["reason"].clone()]
    }

    pub fn refuses_the_rules_once_it_started(&self) {
        let node = Arc::clone(&self.stand.node);
        node.break_at(MACHINE_START, 1, Break::After);
        let act = move |_: &FakeHypervisor| {
            let refused = AgentOpError::new(EPOCH, "the test refuses the rules");
            node.firewall().fail_next(refused);
        };
        let hypervisor = self.stand.node.hypervisor();
        hypervisor.before_call(HypervisorCall::Start, 1, act);
    }

    pub fn refuses_to_start(&self) {
        let hypervisor = self.stand.node.hypervisor();
        let refused = HypervisorError::Refused("no such model".to_owned());
        hypervisor.fail_next(HypervisorCall::Start, refused, Break::Before);
    }

    async fn becomes_in_time(&self, machine: Id, story: &str) {
        eventually(story, async || {
            self.stand.poll().await;
            self.story(machine).await == story
        })
        .await;
    }
}

async fn waits_at(panel: &Harness, table: &str, count: &str) {
    let waiting = format!(
        "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() \
         AND wait_event_type = 'Lock' AND query LIKE '%{table}%'"
    );
    let is_so = async || rows(panel, &waiting).await == [count];
    eventually(&format!("{count} at {table}"), is_so).await;
}

pub struct Held {
    reached: oneshot::Receiver<()>,
    let_go: mpsc::Sender<()>,
}

impl Held {
    pub async fn is_reached(&mut self) {
        let reached = timeout(PATIENCE, &mut self.reached).await;
        reached.expect("a call in time").expect("a call");
    }

    pub fn let_go(&self) {
        self.let_go.send(()).expect("a node that waits");
    }
}

fn hold() -> (Held, impl FnOnce() + Send + 'static) {
    let (tell, reached) = oneshot::channel();
    let (let_go, held) = mpsc::channel();
    let wait = move || {
        tell.send(()).expect("a test that waits for the node");
        held.recv().expect("a test that lets the node go on");
    };
    (Held { reached, let_go }, wait)
}

pub fn held_at(hypervisor: &FakeHypervisor, call: HypervisorCall) -> Held {
    let (held, wait) = hold();
    hypervisor.before_call(call, 1, move |_| wait());
    held
}

pub fn held_at_the_facts(node: &FakeNode) -> Held {
    let (held, wait) = hold();
    let facts = node.facts().clone();
    thread::spawn(move || facts.change(|_| wait()));
    held
}

pub async fn meet_at_the_protection(
    panel: &Harness,
    account: Id,
    first: impl Future<Output = Reply>,
    second: impl Future<Output = Reply>,
) -> (Reply, Reply) {
    let holder = panel.db().begin().await.expect("a transaction");
    let lock =
        format!("SELECT pg_advisory_xact_lock(hashtextextended('vm:protection:{account}', 0))");
    holder.execute_unprepared(&lock).await.expect("the lock");
    let (now, turn) = oneshot::channel();
    let second = async {
        turn.await.expect("the turn of the call");
        second.await
    };
    let meet = async {
        waits_at(panel, "vm:protection", "1").await;
        now.send(()).expect("a call");
        waits_at(panel, "vm:protection", "2").await;
        holder.commit().await.expect("the end of the lock");
    };
    let (first, second, ()) = tokio::join!(first, second, meet);
    (first, second)
}

pub async fn meet_at_the_operation(
    panel: &Harness,
    held: &Held,
    is_call_first: bool,
    call: impl Future<Output = Reply>,
) -> Reply {
    let holder = panel.db().begin().await.expect("a transaction");
    let lock = "SELECT id FROM vm_operation FOR UPDATE";
    holder.execute_unprepared(lock).await.expect("the lock");
    let (now, turn) = oneshot::channel();
    let call = async {
        turn.await.expect("the turn of the call");
        call.await
    };
    let wait = async |count: &str| waits_at(panel, "vm_operation", count).await;
    let meet = async {
        if is_call_first {
            now.send(()).expect("a call");
            wait("1").await;
            held.let_go();
        } else {
            held.let_go();
            wait("1").await;
            now.send(()).expect("a call");
        }
        wait("2").await;
        holder.commit().await.expect("the lock is released");
    };
    let (reply, ()) = tokio::join!(call, meet);
    reply
}

#[tokio::test]
async fn a_creation_cancelled_in_any_step_before_the_start_leaves_an_empty_node_and_no_debt() {
    let site = Site::roomy().await.made_slow().await;
    site.only_one_fits().await;
    let node = &site.stand.node;
    for (made, (op, side, step)) in [
        (MACHINE_PUT, Break::Before, "put"),
        (MACHINE_PUT, Break::After, "put"),
        (DISK_CREATE, Break::Before, "disk"),
        (DISK_CREATE, Break::After, "disk"),
        (SEED_WRITE, Break::After, "seed"),
        (NET_CHECK, Break::Before, "net"),
        (NET_APPLY, Break::After, "net"),
    ]
    .into_iter()
    .enumerate()
    {
        let asked = calls(node, op);
        node.break_at(op, 1, side);
        let machine = site.machine("web", json!({})).await;
        site.becomes(
            machine,
            &format!("creating f f running {step} - 1 created reserved"),
        )
        .await;
        if side == Break::After {
            eventually(op, async || calls(node, op) > asked).await;
        }
        site.is_cancelled(machine).await;
        site.becomes(machine, UNDONE).await;
        site.is_off_the_node(machine);
        site.nothing_is_left(made + 1).await;
        assert_eq!(node.hypervisor().starts(machine.into()), 0, "{op}");
        assert_eq!(site.told(machine).await, "stopped", "{op}");
    }
    assert_eq!(calls(node, MACHINE_STOP), 0);
}

#[tokio::test]
async fn a_creation_cancelled_at_its_image_is_over_at_once_though_the_node_is_silent() {
    let site = Site::at_work().await;
    site.loses(&base());
    let machine = site.machine("web", json!({})).await;
    let is_fetched = async || !running(&site.stand.node).is_empty();
    eventually("the work on the image", is_fetched).await;
    site.stand.node.unplug();
    site.is_cancelled(machine).await;
    let over = "stopped f f cancelled image - 0 created,deleted resting";
    assert_eq!(site.story(machine).await, over);
    site.nothing_is_left(1).await;
    let again = site.cancel(Who::A1, machine).await;
    assert_eq!(error(&again).key, NOTHING);
    site.tasks_are(&["done"]).await;
    assert_eq!(site.story(machine).await, over);
    assert_eq!(calls(&site.stand.node, MACHINE_PUT), 0);
}

#[tokio::test]
async fn of_a_cancel_and_a_start_that_meet_at_the_operation_the_first_one_wins() {
    for is_cancel_first in [true, false] {
        let site = Site::at_work().await;
        let panel = &site.stand.panel;
        let hypervisor = site.stand.node.hypervisor();
        let mut held = held_at(hypervisor, HypervisorCall::Domain);
        let machine = site.machine("web", json!({})).await;
        held.is_reached().await;
        let cancel = site.cancel(Who::A1, machine);
        let reply = meet_at_the_operation(panel, &held, is_cancel_first, cancel).await;
        let refusal = reply.error().map(|error| error.key.as_str());
        let (story, refused) = if is_cancel_first {
            (UNDONE, None)
        } else {
            (RUNNING, Some(COMMITTED))
        };
        assert_eq!(refusal, refused);
        site.becomes(machine, story).await;
        let starts = hypervisor.starts(machine.into());
        assert_eq!(starts, usize::from(!is_cancel_first));
    }
}

#[tokio::test]
async fn a_machine_the_node_refuses_to_start_is_gone_and_its_owner_alone_still_reads_why() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    site.refuses_to_start();
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, &given_up("drop", REFUSED)).await;
    site.is_off_the_node(machine);
    site.nothing_is_left(1).await;
    site.tasks_are(&["failed"]).await;

    let why = json!("The server could not start the machine");
    assert_eq!(site.reasons(Who::A1, machine).await, [why.clone(), why]);
    let card = site.card(Who::A1, machine).await;
    assert_eq!(
        (&card["state"], &card["operation"]),
        (&json!("error"), &Value::Null)
    );
    assert_eq!(
        (&card["detail"], &card["node"]),
        (&Value::Null, &Value::Null)
    );
    let told = site.card(Who::Admin, machine).await["detail"].to_string();
    assert!(told.contains("no such model"), "{told}");
    let panel = &site.stand.panel;
    let list = panel.call(Who::A1, LIST, json!({})).await;
    assert_eq!(data(&list)["data"], json!([]));
    site.nobody_else_sees(machine).await;
    assert_eq!(error(&site.cancel(Who::A1, machine).await).key, NOTHING);

    let operation = site.row("SELECT id FROM vm_operation").await;
    for (key, to_the_owner) in [
        (
            NO_ROOM,
            "The server could not finish the operation".to_owned(),
        ),
        (
            "vm.machine.error.operation_row",
            format!("The stored operation {operation} has an unreadable -"),
        ),
    ] {
        let other = format!(
            "UPDATE vm_operation SET error = '{key}'; \
             UPDATE vm_machine_event SET reason = '{key}' WHERE kind = 'failed'"
        );
        execute(panel, &other).await;
        let told = json!(to_the_owner);
        assert_eq!(site.reasons(Who::A1, machine).await, [told.clone(), told]);
        if key == NO_ROOM {
            let told = json!("The storage has too little free space for the image");
            assert_eq!(
                site.reasons(Who::Admin, machine).await,
                [told.clone(), told]
            );
        }
    }

    let next = site.machine("web", json!({})).await;
    site.becomes(next, RUNNING).await;
}

#[tokio::test]
async fn a_task_whose_creation_is_closed_while_it_begins_ends_without_a_failure() {
    let site = Site::at_work().await;
    site.without_work().await;
    site.machine("web", json!({})).await;
    let panel = &site.stand.panel;
    let at_work = "DROP TRIGGER vm_test_hold ON task_job; \
        UPDATE task_job SET state = 'done' WHERE function = 'vm.machine.run'";
    execute(panel, at_work).await;
    let holder = panel.db().begin().await.expect("a transaction");
    let lock = "LOCK TABLE vm_disk IN ACCESS EXCLUSIVE MODE";
    holder.execute_unprepared(lock).await.expect("the lock");
    site.stand.poll().await;
    waits_at(panel, "vm_disk", "1").await;
    let closed = "DELETE FROM vm_disk; \
        UPDATE vm_operation SET state = 'cancelled', cancel_requested = TRUE, ended_at = now()";
    holder.execute_unprepared(closed).await.expect("the end");
    holder.commit().await.expect("the lock is released");
    site.tasks_are(&["done", "done"]).await;
    assert_eq!(calls(&site.stand.node, MACHINE_PUT), 0);
}

#[tokio::test]
async fn an_address_somebody_else_answers_for_is_set_aside_and_the_next_machine_gets_another() {
    let site = Site::at_work().await;
    let node = &site.stand.node;
    let taken = "192.0.2.5".parse().expect("an address");
    node.neighbours().occupy("br0", None, taken, NEIGHBOUR);
    site.refuses("NEW.state = 'failed'").await;
    let asked = json!({ "ip4": taken });
    data(&site.create(Who::A1, asked).await);
    site.tasks_are(&["failed"]).await;
    execute(&site.stand.panel, PUT_AGAIN).await;
    site.stand.panel.clock().advance(TimeDelta::seconds(30));
    let after = [
        format!("192.0.2.5 blocked {BUSY}"),
        "2001:db8::5 resting -".to_owned(),
    ];
    let panel = &site.stand.panel;
    eventually("the end of the addresses", async || {
        site.stand.poll().await;
        rows(panel, ADDRESSES).await == after
    })
    .await;
    assert_eq!(rows(panel, SET_ASIDE).await, ["192.0.2.5"]);
    assert_eq!(calls(node, NET_APPLY), 0);

    let next = site.create(Who::A1, json!({ "name": "mail" })).await;
    let next = data(&next)["id"].as_str().expect("the id of a machine");
    let next = next.parse().expect("an id");
    site.becomes(next, &format!("{RUNNING},bound")).await;
    let addresses = rows(panel, ADDRESSES).await;
    assert!(addresses.contains(&after[0]), "{addresses:?}");
}

#[tokio::test]
async fn the_way_back_comes_to_the_same_end_wherever_a_call_breaks() {
    let site = Site::roomy().await;
    let node = &site.stand.node;
    for side in ["before", "after", "busy"] {
        for op in BACK {
            match side {
                "before" => node.break_at(op, 1, Break::Before),
                "after" => node.break_at(op, 1, Break::After),
                _ => node.busy_next(op),
            }
            site.refuses_to_start();
            let asked = calls(node, op);
            let machine = site.machine("web", json!({})).await;
            site.becomes(machine, &given_up("drop", REFUSED)).await;
            let repeats = if side == "before" { 1 } else { 2 };
            assert_eq!(calls(node, op) - asked, repeats, "{op} {side}");
            site.is_off_the_node(machine);
        }
    }
}

#[tokio::test]
async fn nothing_is_let_go_while_the_node_is_silent_and_everything_once_it_answers() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    let node = Arc::clone(&site.stand.node);
    let act = move |_: &FakeHypervisor| node.unplug();
    let hypervisor = site.stand.node.hypervisor();
    hypervisor.before_call(HypervisorCall::Domain, 1, act);
    let machine = site.machine("web", json!({})).await;
    let waits = "creating f f running net - 1 created reserved";
    site.becomes(machine, waits).await;
    site.nobody_else_sees(machine).await;
    assert_eq!(site.story(machine).await, waits);
    let operation = async || site.card(Who::A1, machine).await["operation"].clone();
    assert_eq!(operation().await["canCancel"], json!(true));

    for _ in 0..2 {
        site.is_cancelled(machine).await;
    }
    let waits = "creating f f running trash - 1 created reserved";
    site.becomes(machine, waits).await;
    assert_eq!(operation().await["canCancel"], json!(false));
    site.is_full().await;

    site.stand.node.plug();
    site.becomes(machine, UNDONE).await;
    site.is_off_the_node(machine);
    site.tasks_are(&["done"]).await;
    let next = site.machine("web", json!({})).await;
    site.becomes(next, RUNNING).await;
}

#[tokio::test]
async fn a_machine_that_cannot_be_taken_back_keeps_all_it_holds() {
    for is_on in [true, false] {
        let (site, machine) = Site::at_work().await.left_before_the_disk().await;
        site.only_one_fits().await;
        let node = Arc::clone(&site.stand.node);
        let hypervisor = node.hypervisor();
        node.unplug();
        site.is_cancelled(machine).await;
        site.is_at("running trash - t").await;
        if is_on {
            let domain = Domain {
                id: machine.into(),
                name: "web".to_owned(),
                state: DomainState::Running,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            hypervisor.insert(domain, &[]);
        } else {
            for _ in 0..3 {
                let failed = HypervisorError::Refused("the disk of the node fails".to_owned());
                hypervisor.fail_next(HypervisorCall::Domain, failed, Break::Before);
            }
        }
        node.plug();
        let site = site.restarted().await;
        let (story, tries) = if is_on {
            let story =
                "unknown f f failed trash vm.machine.error.still_on 1 created,failed reserved";
            (story, 1)
        } else {
            let story = "error f f failed trash host.error.io 1 created,failed reserved";
            (story, 3)
        };
        site.becomes(machine, story).await;
        assert_eq!(calls(&node, DISK_TRASH), tries);
        assert_eq!(calls(&node, MACHINE_FORGET) + calls(&node, NET_DROP), 0);
        assert_eq!(site.row(LEFT).await, "1 1 1 0 0");
        site.is_full().await;
        if !is_on {
            site.obeys(STOP, machine).await;
        }
        site.stand.looked().await;
        assert_eq!(site.story(machine).await, story);
        let card = site.card(Who::A1, machine).await.to_string();
        assert!(!card.contains("the disk of the node"), "{card}");
    }
}

#[tokio::test]
async fn an_error_of_the_panel_itself_before_the_start_is_a_refusal_after_ten_tasks() {
    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    let broken = "UPDATE vm_machine_secret SET sealed = 'broken'";
    execute(&site.stand.panel, broken).await;
    let site = site.restarted().await;
    site.becomes_in_time(machine, &given_up("drop", SECRET))
        .await;
    site.is_off_the_node(machine);
    site.tasks_are(&["failed"; 11]).await;
    assert_eq!(site.numbers().await["falls"]["until"], Value::Null);
    assert_eq!(calls(&site.stand.node, NET_CHECK), 0);
}

#[tokio::test]
async fn after_the_start_and_on_the_way_back_a_failing_panel_waits_longer_after_every_task() {
    for is_back in [false, true] {
        let site = Site::roomy().await;
        let (refusal, waits, end) = if is_back {
            site.refuses_to_start();
            let waits = format!("creating f f running drop {REFUSED} 1 created reserved");
            ("NEW.state = 'failed'", waits, given_up("drop", REFUSED))
        } else {
            let waits = "creating f f running start - 1 created reserved".to_owned();
            ("NEW.state = 'done'", waits, RUNNING.to_owned())
        };
        site.refuses(refusal).await;
        let machine = site.machine("web", json!({})).await;
        let panel = &site.stand.panel;
        for (tasks, pause) in [30, 60, 120].into_iter().enumerate() {
            let failed = vec!["failed"; tasks + 1];
            site.tasks_are(&failed).await;
            assert_eq!(site.story(machine).await, waits);
            panel.clock().advance(TimeDelta::seconds(pause - 1));
            site.stand.looked().await;
            assert_eq!(rows(panel, TASKS).await, failed, "{pause}");
            panel.clock().advance(TimeDelta::seconds(1));
            if pause < 120 {
                site.stand.poll().await;
            }
        }
        let told = site.card(Who::Admin, machine).await["detail"].to_string();
        assert!(told.contains("keel.error."), "{told}");
        assert_eq!(told.contains("no such model"), is_back, "{told}");
        assert_eq!(site.card(Who::A1, machine).await["detail"], Value::Null);

        execute(panel, PUT_AGAIN).await;
        site.becomes_in_time(machine, &end).await;
        let starts = site.stand.node.hypervisor().starts(machine.into());
        assert_eq!(starts, usize::from(!is_back));
    }
}

#[tokio::test]
async fn a_machine_that_may_run_is_powered_off_before_anything_of_it_is_let_go() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    let hypervisor = site.stand.node.hypervisor();
    site.refuses_the_rules_once_it_started();
    let mut held = held_at(hypervisor, HypervisorCall::Destroy);
    let machine = site.machine("web", json!({})).await;
    held.is_reached().await;
    let id = MachineId::from(machine);
    let state = hypervisor.domain(id).map(|domain| domain.state);
    assert_eq!(state, Ok(DomainState::Running));
    let waits = format!("unknown f f running stop {EPOCH} 1 created reserved");
    assert_eq!(site.story(machine).await, waits);
    site.is_full().await;
    for op in [DISK_TRASH, MACHINE_FORGET, NET_DROP] {
        assert_eq!(calls(&site.stand.node, op), 0, "{op}");
    }

    held.let_go();
    site.becomes(machine, &given_up("drop", EPOCH)).await;
    site.is_off_the_node(machine);
    assert_eq!(hypervisor.starts(id), 1);
    assert_eq!(site.told(machine).await, "unknown,error");
}

#[tokio::test]
async fn a_machine_the_node_does_not_power_off_is_unknown_and_keeps_all_it_holds() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    site.refuses_the_rules_once_it_started();
    for _ in 0..3 {
        let refused = HypervisorError::Refused("the power stays on".to_owned());
        let hypervisor = site.stand.node.hypervisor();
        hypervisor.fail_next(HypervisorCall::Destroy, refused, Break::Before);
    }
    let machine = site.machine("web", json!({})).await;
    let kept = format!("unknown f f failed stop {EPOCH} 1 created,failed reserved");
    site.becomes(machine, &kept).await;
    assert_eq!(calls(&site.stand.node, MACHINE_STOP), 3);
    assert_eq!(calls(&site.stand.node, DISK_TRASH), 0);
    assert_eq!(site.row(LEFT).await, "1 1 1 0 0");
    site.is_full().await;
    let told = site.card(Who::Admin, machine).await["detail"].to_string();
    for words in ["the test refuses the rules", "the power stays on"] {
        assert!(told.contains(words), "{told}");
    }
}
