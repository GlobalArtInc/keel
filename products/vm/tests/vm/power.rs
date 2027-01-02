use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::types::{CallError, ErrorCode};
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::hypervisor::{DomainState, Hypervisor};
use keel_vm_agent::names::{MACHINE_START, MACHINE_STOP, NET_APPLY, NET_CHECK};
use keel_vm_agent::testing::{Break, FakeHypervisor, HypervisorCall};
use tokio::time::timeout;

use crate::advance::calls;
use crate::autostart::WORK_AGAIN;
use crate::create::{Site, error};
use crate::lifecycle::untold_suspension;
use crate::run::{BACK, PUT_AGAIN, REFUSED, RUNNING, STOPPED};
use crate::shutdown::{RESTART, SHUTDOWN};
use crate::support::{PATIENCE, data, eventually, execute};
use crate::undo::{LEFT, held_at, held_at_the_facts, meet_at_the_operation};

pub const START: &str = "vm.machine.start";
pub const STOP: &str = "vm.machine.stop";
pub const LIST: &str = "vm.machine.list";
const HELD: &str = "vm.machine.error.held";
pub const HOLD: &str = "UPDATE vm_machine SET hold = TRUE";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const UNMADE: &str = "vm.machine.error.unmade";
const STARTING: &str = "vm.machine.error.busy.start";
const EPOCH: &str = "vm.machine.error.epoch";
const POWER: &str = "SELECT concat_ws(' | ', concat_ws(' ', machine.state, machine.want), \
    (SELECT string_agg(concat_ws(' ', operation.kind, operation.state, \
        coalesce(operation.step, '-'), coalesce(operation.error, '-')), ', ' \
        ORDER BY operation.id) FROM vm_operation operation \
        WHERE operation.machine_id = machine.id), \
    (SELECT string_agg(event.kind, ',' ORDER BY event.id) FROM vm_machine_event event \
        WHERE event.machine_id = machine.id)) FROM vm_machine machine WHERE machine.id = ";
const STARTED: &str = "SELECT started_at::text FROM vm_machine";
const ADDRESSES: &str = "SELECT string_agg(state, ',') FROM vm_address";

impl Site {
    pub async fn asks(&self, who: Who, function: &str, machine: Id) -> Reply {
        let params = json!({ "id": machine });
        self.stand.panel.call(who, function, params).await
    }

    pub async fn obeys(&self, function: &str, machine: Id) {
        let reply = self.asks(Who::A1, function, machine).await;
        assert!(reply.error().is_none(), "{function}: {:?}", reply.error());
    }

    pub async fn is_refused(&self, function: &str, machine: Id, key: &str) {
        let reply = self.asks(Who::A1, function, machine).await;
        let refusal = error(&reply);
        assert_eq!(
            (refusal.code, refusal.key.as_str()),
            (ErrorCode::Conflict, key)
        );
    }

    pub async fn power(&self, machine: Id) -> String {
        self.row(&format!("{POWER}'{machine}'")).await
    }

    pub async fn comes_to(&self, machine: Id, power: &str) {
        let is_so = async || self.power(machine).await == power;
        let in_time = timeout(PATIENCE / 2, eventually("the end", is_so)).await;
        if in_time.is_err() {
            assert_eq!(self.power(machine).await, power);
        }
    }

    pub async fn made_powered_off(&self) -> Id {
        let machine = self.machine("web", json!({ "start": false })).await;
        self.becomes(machine, STOPPED).await;
        machine
    }

    pub fn is_on(&self, machine: Id) -> bool {
        let domain = self.stand.node.hypervisor().domain(machine.into());
        domain.expect("a domain").state == DomainState::Running
    }

    pub fn starts(&self, machine: Id) -> usize {
        self.stand.node.hypervisor().starts(machine.into())
    }
}

#[tokio::test]
async fn a_machine_is_powered_off_and_started_again_and_each_start_is_counted_from_its_own_time() {
    let site = Site::roomy().await;
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, RUNNING).await;
    let first = site.row(STARTED).await;

    site.obeys(STOP, machine).await;
    let off = "stopped stopped | create done start -, stop done off - | created,started,stopped";
    site.comes_to(machine, off).await;
    assert!(!site.is_on(machine));

    site.stand.panel.clock().advance(TimeDelta::seconds(60));
    site.obeys(START, machine).await;
    let on = "running running | create done start -, stop done off -, start done start - | \
              created,started,stopped,started";
    site.comes_to(machine, on).await;
    assert!(site.is_on(machine));
    assert_eq!(site.starts(machine), 2);
    assert_ne!(site.row(STARTED).await, first);
    assert_eq!(site.told(machine).await, "running,stopped,running");
}

#[tokio::test]
async fn a_start_of_a_machine_that_runs_changes_nothing_and_its_count_goes_on() {
    let site = Site::roomy().await;
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, RUNNING).await;
    let counted = site.row(STARTED).await;

    site.stand.panel.clock().advance(TimeDelta::seconds(60));
    site.obeys(START, machine).await;
    let on = "running running | create done start - | created,started";
    assert_eq!(site.power(machine).await, on);
    assert_eq!(site.row(STARTED).await, counted);
    assert_eq!(site.starts(machine), 1);
}

#[tokio::test]
async fn a_stop_before_the_start_is_sent_leaves_a_whole_machine_that_never_ran() {
    let site = Site::roomy().await;
    let node = &site.stand.node;
    let mut held = held_at(node.hypervisor(), HypervisorCall::Domain);
    let machine = site.machine("web", json!({})).await;
    held.is_reached().await;
    for _ in 0..2 {
        site.obeys(STOP, machine).await;
    }
    held.let_go();
    site.becomes(machine, STOPPED).await;
    assert_eq!((site.starts(machine), calls(node, MACHINE_STOP)), (0, 0));

    site.obeys(START, machine).await;
    let on = "running running | create done net -, start done start - | created,started";
    site.comes_to(machine, on).await;
}

#[tokio::test]
async fn a_stop_that_meets_the_end_of_an_operation_powers_the_machine_off_whichever_is_first() {
    for is_stop_first in [true, false] {
        let site = Site::roomy().await;
        let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Start);
        let machine = site.machine("web", json!({})).await;
        held.is_reached().await;
        let stop = site.asks(Who::A1, STOP, machine);
        let reply = meet_at_the_operation(&site.stand.panel, &held, is_stop_first, stop).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
        let operations = if is_stop_first {
            "create done off -"
        } else {
            "create done start -, stop done off -"
        };
        let off = format!("stopped stopped | {operations} | created,started,stopped");
        site.comes_to(machine, &off).await;
        assert!(!site.is_on(machine));
        assert_eq!(site.starts(machine), 1);
    }
}

#[tokio::test]
async fn a_start_whose_answer_is_lost_comes_to_its_end_before_the_power_goes_off() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let node = Arc::clone(&site.stand.node);
    let act = move |_: &FakeHypervisor| node.unplug();
    let hypervisor = site.stand.node.hypervisor();
    hypervisor.before_call(HypervisorCall::Start, 1, act);
    site.obeys(START, machine).await;
    let silent = "unknown running | create done net -, start running start - | created";
    site.comes_to(machine, silent).await;
    site.is_refused(START, machine, STARTING).await;
    for _ in 0..2 {
        site.obeys(STOP, machine).await;
    }
    let silent = silent.replacen("running", "stopped", 1);
    assert_eq!(site.power(machine).await, silent);
    let list = site.stand.panel.call(Who::A1, LIST, json!({})).await;
    let going = json!({ "kind": "start", "willStop": true });
    assert_eq!(data(&list)["data"][0]["operation"], going);
    let card = site.card(Who::A1, machine).await;
    assert_eq!(card["operation"]["willStop"], json!(true));
    assert_eq!(calls(&site.stand.node, MACHINE_STOP), 0);

    site.stand.node.plug();
    let off = "stopped stopped | create done net -, start done off - | created,started,stopped";
    site.comes_to(machine, off).await;
    assert!(!site.is_on(machine));
    assert_eq!(site.starts(machine), 1);
}

#[tokio::test]
async fn a_machine_the_node_does_not_start_again_keeps_all_it_holds_and_its_owner_reads_why() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    site.refuses_to_start();
    site.obeys(START, machine).await;
    let refused = format!("create done net -, start failed start {REFUSED}");
    let off = format!("stopped stopped | {refused} | created,failed");
    site.comes_to(machine, &off).await;
    let why = json!("The server could not start the machine");
    assert_eq!(site.reasons(Who::A1, machine).await, [why.clone(), why]);

    site.refuses_the_rules_once_it_started();
    site.obeys(START, machine).await;
    let refused = format!("{refused}, start failed start {EPOCH}");
    let doubted = format!("unknown stopped | {refused} | created,failed,failed");
    site.comes_to(machine, &doubted).await;
    assert!(site.is_on(machine));
    assert_eq!(site.row(LEFT).await, "1 1 1 0 0");
    assert_eq!(site.row(ADDRESSES).await, "bound");
    for op in BACK {
        assert_eq!(calls(&site.stand.node, op), 0, "{op}");
    }

    site.obeys(STOP, machine).await;
    let off =
        format!("stopped stopped | {refused}, stop done off - | created,failed,failed,stopped");
    site.comes_to(machine, &off).await;
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn a_machine_starts_for_those_it_belongs_to_unless_it_is_held_or_was_never_finished() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let refusal = |reply: Reply| CallError {
        request_id: None,
        ..error(&reply).clone()
    };
    for who in [Who::A2, Who::Unrelated] {
        for function in [START, STOP, SHUTDOWN, RESTART] {
            let hidden = refusal(site.asks(who, function, machine).await);
            let missing = refusal(site.asks(who, function, Id::generate()).await);
            assert_eq!(hidden, missing, "{who:?} {function}");
            assert_eq!(hidden.code, ErrorCode::NotFound, "{who:?} {function}");
        }
    }
    for (change, back, key) in [
        (HOLD, "UPDATE vm_machine SET hold = FALSE", HELD),
        (
            "UPDATE vm_operation SET state = 'failed'",
            "UPDATE vm_operation SET state = 'done'",
            UNMADE,
        ),
    ] {
        execute(&site.stand.panel, change).await;
        for function in [START, RESTART] {
            site.is_refused(function, machine, key).await;
        }
        execute(&site.stand.panel, back).await;
    }
    let untouched = "stopped stopped | create done net - | created";
    assert_eq!(site.power(machine).await, untouched);

    let on = "running running | create done net -, start done start - | created,started";
    let off = "stopped stopped | create done net -, start done start -, stop done off - | \
               created,started,stopped";
    for (who, function, power) in [(Who::Reseller, START, on), (Who::Admin, STOP, off)] {
        let reply = site.asks(who, function, machine).await;
        assert!(reply.error().is_none(), "{who:?}: {:?}", reply.error());
        site.comes_to(machine, power).await;
    }
}

#[tokio::test]
async fn a_start_that_waited_while_its_machine_was_banned_is_closed_and_the_node_is_told_nothing() {
    for (is_held, is_above, key) in [
        (true, false, HELD),
        (false, false, OUT_OF_SERVICE),
        (false, true, OUT_OF_SERVICE),
    ] {
        let site = Site::roomy().await;
        let machine = site.made_powered_off().await;
        let sent = |site: &Site| {
            let ops = [NET_CHECK, NET_APPLY, MACHINE_START, MACHINE_STOP];
            ops.map(|op| calls(&site.stand.node, op))
        };
        let before = sent(&site);
        site.without_work().await;
        site.obeys(START, machine).await;
        let panel = &site.stand.panel;
        if is_held {
            execute(panel, HOLD).await;
        } else {
            let accounts = &panel.fixtures().accounts;
            let id = if is_above {
                accounts.reseller
            } else {
                accounts.a1
            };
            execute(panel, &untold_suspension(id)).await;
        }
        execute(panel, WORK_AGAIN).await;

        let site = site.restarted().await;
        let closed =
            format!("stopped running | create done net -, start failed - {key} | created,failed");
        site.comes_to(machine, &closed).await;
        assert_eq!(sent(&site), before);
        assert_eq!(site.starts(machine), 0);
    }
}

#[tokio::test]
async fn a_start_without_an_answer_is_not_sent_again_once_its_machine_is_banned() {
    let refused = format!("start failed start {HELD} | created,failed");
    for (side, is_stopped, power, end) in [
        (Break::Before, false, "stopped running", refused.as_str()),
        (Break::After, false, "unknown running", refused.as_str()),
        (
            Break::Before,
            true,
            "stopped stopped",
            "start done off - | created,stopped",
        ),
    ] {
        let site = Site::roomy().await.made_slow().await;
        let machine = site.made_powered_off().await;
        site.stand.node.break_at(MACHINE_START, 1, side);
        site.obeys(START, machine).await;
        let waits = "unknown running | create done net -, start running start - | created";
        site.comes_to(machine, waits).await;
        if is_stopped {
            site.obeys(STOP, machine).await;
        }
        execute(&site.stand.panel, HOLD).await;
        let sent = calls(&site.stand.node, MACHINE_START);

        let site = site.restarted().await;
        let closed = format!("{power} | create done net -, {end}");
        site.comes_to(machine, &closed).await;
        assert_eq!(calls(&site.stand.node, MACHINE_START), sent);
    }
}

#[tokio::test]
async fn a_machine_banned_while_its_rules_go_up_is_not_started_after_them() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let node = Arc::clone(&site.stand.node);
    let act = move |_: &FakeHypervisor| node.unplug();
    let node = &site.stand.node;
    node.hypervisor().before_call(HypervisorCall::Start, 1, act);
    site.obeys(START, machine).await;
    let silent = "unknown running | create done net -, start running start - | created";
    site.comes_to(machine, silent).await;

    let mut held = held_at_the_facts(node);
    held.is_reached().await;
    let sent = [NET_APPLY, MACHINE_START].map(|op| calls(node, op));
    node.plug();
    let goes_up = async || calls(node, NET_APPLY) > sent[0];
    eventually("the rules on their way", goes_up).await;
    execute(&site.stand.panel, HOLD).await;
    held.let_go();

    let closed =
        format!("unknown running | create done net -, start failed start {HELD} | created,failed");
    site.comes_to(machine, &closed).await;
    let now = [NET_APPLY, MACHINE_START].map(|op| calls(node, op));
    assert_eq!(now, [sent[0] + 1, sent[1]]);
}

#[tokio::test]
async fn a_panel_stopped_in_the_middle_of_a_start_or_a_stop_leaves_the_rest_to_the_next_one() {
    let mut site = Site::roomy().await.made_slow().await;
    let machine = site.made_powered_off().await;
    let on = "create done net -, start done start -";
    for (function, op, waits, end) in [
        (
            START,
            MACHINE_START,
            "unknown running | create done net -, start running start - | created".to_owned(),
            format!("running running | {on} | created,started"),
        ),
        (
            STOP,
            MACHINE_STOP,
            format!("unknown stopped | {on}, stop running off - | created,started"),
            format!("stopped stopped | {on}, stop done off - | created,started,stopped"),
        ),
    ] {
        site.stand.node.break_at(op, 1, Break::After);
        site.obeys(function, machine).await;
        site.comes_to(machine, &waits).await;
        site = site.made_slow().await;
        site.comes_to(machine, &end).await;
        assert_eq!(calls(&site.stand.node, op), 2, "{op}");
    }
    assert_eq!(site.starts(machine), 1);
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn no_stop_of_a_creation_waits_out_the_pause_after_an_error_of_the_panel() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    site.refuses("NEW.state = 'done'").await;
    let machine = site.machine("web", json!({})).await;
    site.tasks_are(&["failed"]).await;
    site.stand.looked().await;
    site.tasks_are(&["failed"]).await;

    site.obeys(STOP, machine).await;
    site.stand.looked().await;
    site.tasks_are(&["failed", "failed"]).await;
    execute(panel, PUT_AGAIN).await;
    site.stand.looked().await;
    site.tasks_are(&["failed", "failed"]).await;

    site.obeys(STOP, machine).await;
    site.stand.looked().await;
    let off = "stopped stopped | create done off - | created,started,stopped";
    site.comes_to(machine, off).await;
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn another_stop_ends_the_pause_of_a_stop_the_panel_failed_at() {
    let site = Site::roomy().await;
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, RUNNING).await;
    site.refuses("NEW.state = 'done'").await;
    site.obeys(STOP, machine).await;
    site.tasks_are(&["done", "failed"]).await;
    execute(&site.stand.panel, PUT_AGAIN).await;
    site.stand.looked().await;
    site.tasks_are(&["done", "failed"]).await;

    site.obeys(STOP, machine).await;
    site.stand.looked().await;
    let off = "stopped stopped | create done start -, stop done off - | created,started,stopped";
    site.comes_to(machine, off).await;
    assert!(!site.is_on(machine));
}
