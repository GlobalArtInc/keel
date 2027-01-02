use std::fs;

use keel::prelude::*;
use keel_testkit::tokio;
use keel_vm_agent::hypervisor::{Domain, DomainReason, DomainState, Hypervisor, HypervisorError};
use keel_vm_agent::names::{HOST_INVENTORY, MACHINE_START, MACHINE_STOP};
use keel_vm_agent::testing::{Break, HypervisorCall};

use crate::advance::calls;
use crate::autostart::AGAIN;
use crate::create::Site;
use crate::lifecycle::{SUSPEND, untold_suspension};
use crate::power::{HOLD, START, STOP};
use crate::run::times_called;
use crate::seal::TERM;
use crate::support::execute;
use crate::undo::held_at;

const OBSERVE: &str = "vm.machine.observe";
const PAGE: usize = 200;
const AGAIN_AFTER: i64 = 15 * 60;
pub const ON: &str = "running running | create done start - | created,started";
pub const OFF: &str = "stopped stopped | create done start - | created,started,stopped";
pub const WANTED: &str = "stopped running | create done start - | created,started,stopped";
pub const DOUBT: i64 = 120;
const LAST: &str = "SELECT concat_ws(' ', kind, reason, node_id = (SELECT id FROM vm_node), \
    operation_id IS NULL, principal IS NULL) FROM vm_machine_event ORDER BY id DESC LIMIT 1";

impl Site {
    pub async fn seen_running(&self) -> Id {
        let machine = self.made_and_started().await;
        self.stand.looked().await;
        assert_eq!(self.power(machine).await, ON);
        machine
    }

    pub fn goes_off(&self, machine: Id, reason: DomainReason) {
        let hypervisor = self.stand.node.hypervisor();
        hypervisor.power_off(machine.into(), reason);
    }

    async fn is_seen_off_for_long(&self) {
        self.stand.looked().await;
        self.stand.runs_for(DOUBT).await;
    }

    fn is_started_by_hand(&self, machine: Id) {
        let started = self.stand.node.hypervisor().start(machine.into());
        started.expect("a machine that was off");
    }

    fn runs_others(&self, count: usize) {
        for _ in 0..count {
            let id = Id::generate();
            let domain = Domain {
                id: id.into(),
                name: format!("other-{id}"),
                state: DomainState::Running,
                reason: DomainReason::Unknown,
                autostart: false,
            };
            self.stand.node.hypervisor().insert(domain, &[]);
        }
    }
}

#[tokio::test]
async fn a_machine_its_guest_switched_off_is_shown_so_once_and_starts_again() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    site.goes_off(machine, DomainReason::Guest);
    site.stand.looked().await;
    site.stand.runs_for(DOUBT - 1).await;
    assert_eq!(site.power(machine).await, WANTED);
    site.stand.runs_for(1).await;
    site.stand.runs_for(DOUBT).await;
    assert_eq!(site.power(machine).await, OFF);
    assert_eq!(site.told(machine).await, "running,stopped");
    let last = "stopped vm.machine.seen.stopped t t t";
    assert_eq!(site.row(LAST).await, last);
    assert_eq!(times_called(&site.stand.panel, OBSERVE).await, "2");
    assert_eq!(
        (calls(node, MACHINE_START), calls(node, MACHINE_STOP)),
        (1, 0)
    );

    site.obeys(START, machine).await;
    let on = "running running | create done start -, start done start - | \
              created,started,stopped,started";
    site.comes_to(machine, on).await;
    assert!(site.is_on(machine));
    assert_eq!(site.starts(machine), 2);
}

#[tokio::test]
async fn a_machine_started_past_the_panel_is_shown_so_and_sealed_after_a_quarter_of_an_hour() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    site.stand.runs_for(TERM).await;
    site.stand.runs_for(TERM).await;
    assert_eq!(site.power(machine).await, OFF);
    site.stand.seals_are(&[]).await;

    site.is_started_by_hand(machine);
    site.stand.looked().await;
    let on = "running running | create done start - | created,started,stopped,started";
    assert_eq!(site.power(machine).await, on);
    assert_eq!(
        site.row(LAST).await,
        "started vm.machine.seen.running t t t"
    );
    site.stand.runs_for(TERM - 1).await;
    site.stand.seals_are(&[]).await;
    site.stand.runs_for(1).await;
    site.stand.seals_are(&["done"]).await;
    assert_eq!(site.power(machine).await, on);
}

#[tokio::test]
async fn a_machine_whose_state_is_not_known_gets_the_one_the_node_sees() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    let unknown = "UPDATE vm_machine SET state = 'unknown'";
    execute(&site.stand.panel, unknown).await;
    site.stand.looked().await;
    let on = "running running | create done start - | created,started,started";
    assert_eq!(site.power(machine).await, on);

    execute(&site.stand.panel, unknown).await;
    site.goes_off(machine, DomainReason::Guest);
    site.is_seen_off_for_long().await;
    let off = "stopped stopped | create done start - | created,started,started,stopped";
    assert_eq!(site.power(machine).await, off);
}

#[tokio::test]
async fn a_machine_that_was_unknown_runs_and_is_meant_to_be_what_it_was() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    site.is_seen_off_for_long().await;
    assert_eq!(site.power(machine).await, OFF);
    let unknown = "UPDATE vm_machine SET state = 'unknown'";
    execute(&site.stand.panel, unknown).await;
    site.is_started_by_hand(machine);
    site.stand.looked().await;
    let on = "running stopped | create done start - | created,started,stopped,started";
    assert_eq!(site.power(machine).await, on);
}

#[tokio::test]
async fn a_machine_that_may_not_run_and_runs_is_powered_off_however_it_came_to_that() {
    let ends = |kinds: &str| {
        format!("stopped stopped | create done start -, stop done off - | {kinds},stopped")
    };
    for is_above in [None, Some(false), Some(true)] {
        let site = Site::roomy().await;
        let machine = site.seen_running().await;
        let panel = &site.stand.panel;
        let accounts = &panel.fixtures().accounts;
        let ban = match is_above {
            None => HOLD.to_owned(),
            Some(true) => untold_suspension(accounts.reseller),
            Some(false) => untold_suspension(accounts.a1),
        };
        execute(panel, &ban).await;
        site.stand.looked().await;
        site.comes_to(machine, &ends("created,started")).await;
        assert!(!site.is_on(machine), "{is_above:?}");
        assert_eq!(site.row(LAST).await, "stopped t f t");
    }

    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    site.is_seen_off_for_long().await;
    execute(&site.stand.panel, HOLD).await;
    site.is_started_by_hand(machine);
    site.stand.looked().await;
    site.comes_to(machine, &ends("created,started,stopped,started"))
        .await;
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn a_node_that_does_not_power_a_suspended_machine_off_is_told_again_after_a_while() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    let refused = HypervisorError::Refused("the power stays on".to_owned());
    let hypervisor = node.hypervisor();
    hypervisor.fail_next(HypervisorCall::Destroy, refused, Break::Before);
    let account = site.stand.panel.fixtures().accounts.a1;
    site.switches(SUSPEND, account).await;
    let ended = "create done start -, stop failed off host.error.io";
    let told = "created,started,suspended,failed";
    let unsure = format!("unknown stopped | {ended} | {told}");
    site.comes_to(machine, &unsure).await;

    site.stand.looked().await;
    site.stand.runs_for(AGAIN_AFTER - 1).await;
    let on = format!("running stopped | {ended} | {told},started");
    assert_eq!(site.power(machine).await, on);
    site.stand.runs_for(1).await;
    let off = format!("stopped stopped | {ended}, stop done off - | {told},started,stopped");
    site.comes_to(machine, &off).await;
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn a_machine_that_went_off_on_a_node_that_does_not_tell_its_boot_is_still_meant_to_run() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    node.facts().change(|facts| facts.boot_id = None);
    site.goes_off(machine, DomainReason::Guest);
    site.is_seen_off_for_long().await;
    assert_eq!(site.power(machine).await, WANTED);
    assert_eq!(calls(node, MACHINE_START), 1);
}

#[tokio::test]
async fn machines_a_node_switches_off_on_its_way_down_are_meant_to_run_and_run_again_after_it() {
    let site = Site::roomy().await;
    let before = site.seen_running().await;
    let after = site.machine("mail", json!({})).await;
    site.comes_to(after, ON).await;
    site.stand.looked().await;
    let node = &site.stand.node;
    site.goes_off(before, DomainReason::Guest);
    site.stand.looked().await;
    site.stand.runs_for(DOUBT - 1).await;

    node.facts().change(|facts| facts.stopping = true);
    site.goes_off(after, DomainReason::Host);
    for _ in 0..3 {
        site.stand.runs_for(DOUBT).await;
        for machine in [before, after] {
            assert_eq!(site.power(machine).await, WANTED);
        }
    }

    node.facts().change(|facts| facts.stopping = false);
    site.stand.runs_for(DOUBT).await;
    for machine in [before, after] {
        assert_eq!(site.power(machine).await, WANTED);
    }
    site.node_is_started_again("after-the-stop");
    site.stand.poll().await;
    for machine in [before, after] {
        site.comes_to(machine, AGAIN).await;
    }
}

#[tokio::test]
async fn a_machine_started_past_the_panel_on_a_node_that_goes_down_is_meant_to_be_what_it_was() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    site.is_seen_off_for_long().await;
    assert_eq!(site.power(machine).await, OFF);
    let node = &site.stand.node;
    node.facts().change(|facts| facts.stopping = true);
    site.is_started_by_hand(machine);
    site.stand.looked().await;
    let on = "running stopped | create done start - | created,started,stopped,started";
    assert_eq!(site.power(machine).await, on);
}

#[tokio::test]
async fn a_machine_that_went_off_without_somebody_doing_it_is_still_meant_to_run() {
    for reason in [DomainReason::Unknown, DomainReason::Failed] {
        let site = Site::at_work().await;
        let machine = site.seen_running().await;
        site.goes_off(machine, reason);
        site.is_seen_off_for_long().await;
        assert_eq!(site.power(machine).await, WANTED, "{reason:?}");
    }
}

#[tokio::test]
async fn what_a_node_says_after_it_was_started_again_in_the_middle_of_a_poll_is_not_used() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    site.goes_off(machine, DomainReason::Guest);
    let mut held = held_at(node.hypervisor(), HypervisorCall::Description);
    let in_between = async {
        held.is_reached().await;
        let boot = Some("another-boot".to_owned());
        node.facts().change(|facts| facts.boot_id = boot);
        held.let_go();
    };
    tokio::join!(site.stand.poll(), in_between);
    assert_eq!(site.power(machine).await, ON);
    site.stand.poll().await;
    site.comes_to(machine, AGAIN).await;
}

#[tokio::test]
async fn what_the_node_does_not_say_for_sure_changes_nothing() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    let (node, panel) = (&site.stand.node, &site.stand.panel);
    let hypervisor = node.hypervisor();
    hypervisor.pause(machine.into(), DomainReason::NoSpace);
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, ON);

    site.goes_off(machine, DomainReason::Guest);
    let refused = HypervisorError::Refused("the test describes nothing".to_owned());
    hypervisor.fail_next(HypervisorCall::Description, refused, Break::Before);
    site.stand.poll().await;
    assert_eq!(site.power(machine).await, ON);

    node.break_at(HOST_INVENTORY, 1, Break::Before);
    site.stand.poll().await;
    assert_eq!(site.power(machine).await, ON);

    for (change, back) in [
        ("epoch = epoch + 1", "epoch = epoch - 1"),
        ("want = 'deleted'", "want = 'running'"),
        ("state = 'error'", "state = 'running'"),
    ] {
        execute(panel, &format!("UPDATE vm_machine SET {change}")).await;
        let before = site.power(machine).await;
        site.stand.looked().await;
        assert_eq!(site.power(machine).await, before, "{change}");
        execute(panel, &format!("UPDATE vm_machine SET {back}")).await;
    }
    site.stand.poll().await;
    assert_eq!(site.power(machine).await, WANTED);
}

#[tokio::test]
async fn a_machine_the_node_does_not_name_stays_as_it_is_to_the_panel() {
    let site = Site::at_work().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    site.goes_off(machine, DomainReason::Guest);
    let gone = node.hypervisor().undefine(machine.into());
    gone.expect("a machine that is off");
    let record = format!("{machine}.json");
    fs::remove_file(node.state().join("machines").join(record)).expect("the record");
    let files = node.storage().join("machines").join(machine.to_string());
    fs::remove_dir_all(files).expect("the files of the machine");
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, ON);
}

#[tokio::test]
async fn a_machine_with_an_open_operation_is_left_to_it() {
    let site = Site::at_work().await.made_slow().await;
    let machine = site.made_powered_off().await;
    site.stand.node.break_at(MACHINE_START, 1, Break::After);
    site.obeys(START, machine).await;
    let waits = "unknown running | create done net -, start running start - | created";
    site.comes_to(machine, waits).await;
    assert!(site.is_on(machine));
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, waits);
}

#[tokio::test]
async fn what_the_node_said_before_an_operation_began_is_not_used_after_its_end() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Description);
    let on = "running running | create done start -, stop done off -, start done start - | \
              created,started,stopped,started";
    let in_between = async {
        held.is_reached().await;
        site.obeys(STOP, machine).await;
        let off = "stopped stopped | create done start -, stop done off - | \
                   created,started,stopped";
        site.comes_to(machine, off).await;
        site.obeys(START, machine).await;
        site.comes_to(machine, on).await;
        held.let_go();
    };
    tokio::join!(site.stand.poll(), in_between);
    assert_eq!(site.power(machine).await, on);
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, on);
}

#[tokio::test]
async fn a_page_that_does_not_come_leaves_the_machines_of_the_others_as_they_are_too() {
    let site = Site::roomy().await;
    let first = site.seen_running().await;
    site.runs_others(PAGE);
    let last = site.machine("mail", json!({})).await;
    site.comes_to(last, ON).await;
    site.stand.looked().await;
    for machine in [first, last] {
        site.goes_off(machine, DomainReason::Guest);
    }
    let asked = calls(&site.stand.node, HOST_INVENTORY);
    site.stand.node.break_at(HOST_INVENTORY, 2, Break::Before);
    site.stand.poll().await;
    assert_eq!(calls(&site.stand.node, HOST_INVENTORY), asked + 1);
    for machine in [first, last] {
        assert_eq!(site.power(machine).await, ON);
    }

    site.stand.poll().await;
    for machine in [first, last] {
        assert_eq!(site.power(machine).await, WANTED);
    }
}
