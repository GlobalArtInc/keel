use keel::prelude::*;
use keel::types::Context;
use keel_testkit::{Who, tokio};
use keel_vm_agent::hypervisor::{DomainReason, Hypervisor};
use keel_vm_agent::names::MACHINE_START;
use keel_vm_agent::testing::Break;

use crate::create::Site;
use crate::lifecycle::untold_suspension;
use crate::observe::{DOUBT, OFF, ON, WANTED};
use crate::power::{LIST, START, STOP};
use crate::run::REFUSED;
use crate::seal::TERM;
use crate::support::{data, eventually, execute};
use crate::undo::GET;

pub const AGAIN: &str = "running running | create done start -, start done start - | \
    created,started,stopped,started";
const OPEN: &str = "SELECT count(*)::text FROM vm_operation \
    WHERE kind = 'start' AND ended_at IS NULL";
pub const WORK_AGAIN: &str = "DROP TRIGGER vm_test_hold ON task_job";
const STARTED: &str = "SELECT concat_ws(' ', reason, principal IS NULL, operation_id IS NOT NULL) \
    FROM vm_machine_event WHERE kind = 'started' ORDER BY id DESC LIMIT 1";

impl Site {
    async fn runs(&self, name: &str) -> Id {
        let machine = self.machine(name, json!({})).await;
        self.comes_to(machine, ON).await;
        machine
    }

    pub fn is_offered(&self, action: &str, screen: &str, shown: &Value) -> bool {
        let registry = self.stand.panel.registry();
        let screen = registry.function(screen).expect("a screen").descriptor();
        let actions = &screen.ui.as_ref().expect("the look of the screen").actions;
        let action = actions.iter().find(|offered| offered.id == action);
        let hidden_if = action.and_then(|action| action.hidden_if.as_ref());
        let seen = Context {
            fields: shown.as_object().expect("an object").clone(),
            ..Context::default()
        };
        let is_hidden = hidden_if.expect("a condition").eval(&seen);
        !is_hidden.expect("a condition that is read")
    }

    async fn may_be_stopped(&self, machine: Id, left_off: Value) -> bool {
        let list = self.stand.panel.call(Who::A1, LIST, json!({})).await;
        let row = &data(&list)["data"][0];
        let card = self.card(Who::A1, machine).await;
        let [in_the_list, on_the_card] = [(LIST, row), (GET, &card)].map(|(screen, shown)| {
            assert_eq!(shown["leftOff"], left_off, "{screen}");
            self.is_offered("stop", screen, shown)
        });
        assert_eq!(in_the_list, on_the_card);
        on_the_card
    }

    pub fn node_is_started_again(&self, boot: &str) {
        let node = &self.stand.node;
        node.facts()
            .change(|facts| facts.boot_id = Some(boot.to_owned()));
        node.firewall().flush();
        let hypervisor = node.hypervisor();
        for domain in hypervisor.domains().expect("the machines of the node") {
            if domain.state.active() {
                hypervisor.power_off(domain.id, DomainReason::Unknown);
            }
        }
    }
}

#[tokio::test]
async fn the_machines_of_a_node_that_was_started_again_run_again_and_four_at_most_start_at_once() {
    let site = Site::roomy().await;
    let mut machines = Vec::new();
    for number in 0..6 {
        machines.push(site.runs(&format!("web-{number}")).await);
    }
    let off = site.runs("off").await;
    site.obeys(STOP, off).await;
    let stays_off =
        "stopped stopped | create done start -, stop done off - | created,started,stopped";
    site.comes_to(off, stays_off).await;
    let held = site.runs("held").await;
    let hold = format!("UPDATE vm_machine SET hold = true WHERE id = '{held}'");
    site.stand.looked().await;

    site.without_work().await;
    execute(&site.stand.panel, &hold).await;
    site.node_is_started_again("boot-1");
    for _ in 0..2 {
        site.stand.looked().await;
        assert_eq!(site.row(OPEN).await, "4");
    }

    execute(&site.stand.panel, WORK_AGAIN).await;
    let site = site.restarted().await;
    eventually("machines that all run again", async || {
        site.stand.poll().await;
        let open: usize = site.row(OPEN).await.parse().expect("a count");
        assert!(open <= 4, "{open} starts are open");
        for machine in &machines {
            if site.power(*machine).await != AGAIN {
                return false;
            }
        }
        true
    })
    .await;
    assert!(machines.iter().all(|machine| site.is_on(*machine)));
    assert_eq!(site.row(STARTED).await, "vm.machine.autostarted t t");
    site.stand.looked().await;
    assert_eq!(site.power(off).await, stays_off);
    assert_eq!(site.power(held).await, WANTED);
}

#[tokio::test]
async fn a_node_on_its_way_down_starts_nothing_and_its_machines_run_again_after_the_next_boot() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    let node = &site.stand.node;
    site.node_is_started_again("boot-1");
    node.facts().change(|facts| facts.stopping = true);
    for _ in 0..3 {
        site.stand.runs_for(DOUBT).await;
        assert_eq!(site.power(machine).await, WANTED);
    }

    node.facts().change(|facts| facts.stopping = false);
    site.node_is_started_again("boot-2");
    site.stand.poll().await;
    site.comes_to(machine, AGAIN).await;
}

#[tokio::test]
async fn starts_without_an_end_hold_the_others_up_for_a_quarter_of_an_hour_until_eight_are_open() {
    let site = Site::roomy().await;
    for number in 0..9 {
        site.runs(&format!("web-{number}")).await;
    }
    site.stand.looked().await;
    site.without_work().await;
    site.node_is_started_again("boot-1");
    for (seconds, open) in [(0, "4"), (TERM, "4"), (1, "8"), (TERM + 1, "8")] {
        site.stand.runs_for(seconds).await;
        assert_eq!(site.row(OPEN).await, open, "{seconds}");
    }
}

#[tokio::test]
async fn a_refused_start_is_not_tried_again_before_the_node_is_started_once_more() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.node_is_started_again("boot-1");
    site.refuses_to_start();
    site.stand.poll().await;
    let refused = format!("create done start -, start failed start {REFUSED}");
    let off = format!("stopped running | {refused} | created,started,stopped,failed");
    site.comes_to(machine, &off).await;
    site.stand.runs_for(DOUBT).await;
    assert_eq!(site.power(machine).await, off);

    site.node_is_started_again("boot-2");
    site.stand.poll().await;
    let on = format!(
        "running running | {refused}, start done start - | created,started,stopped,failed,started"
    );
    site.comes_to(machine, &on).await;
}

#[tokio::test]
async fn a_machine_the_panel_means_to_start_is_told_to_stay_off_and_no_boot_starts_it() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    assert!(site.may_be_stopped(machine, Value::Null).await);
    site.node_is_started_again("boot-1");
    site.refuses_to_start();
    site.stand.poll().await;
    let refused = format!("create done start -, start failed start {REFUSED}");
    let left_off = format!("stopped running | {refused} | created,started,stopped,failed");
    site.comes_to(machine, &left_off).await;
    let meant_to_run = json!({ "meantToRun": true });
    assert!(site.may_be_stopped(machine, meant_to_run).await);

    site.obeys(STOP, machine).await;
    let off = format!(
        "stopped stopped | {refused}, stop done off - | created,started,stopped,failed,stopped"
    );
    site.comes_to(machine, &off).await;
    assert!(!site.may_be_stopped(machine, Value::Null).await);
    site.node_is_started_again("boot-2");
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, off);
}

#[tokio::test]
async fn a_machine_that_may_not_run_or_has_no_storage_is_left_off_until_nothing_is_in_the_way() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let machine = site.seen_running().await;
    site.node_is_started_again("boot-1");
    site.stand.unmount();
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, WANTED);
    site.stand.mount();

    let above = panel.fixtures().accounts.reseller;
    execute(panel, &untold_suspension(above)).await;
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, WANTED);
    let back = format!("UPDATE keel_account SET state = 'active' WHERE id = '{above}'");
    execute(panel, &back).await;

    for (change, back) in [
        ("hold = true", "hold = false"),
        ("state = 'error'", "state = 'stopped'"),
        ("want = 'deleted'", "want = 'running'"),
        ("seen_boot = NULL", "seen_boot = 'before'"),
    ] {
        execute(panel, &format!("UPDATE vm_machine SET {change}")).await;
        let before = site.power(machine).await;
        site.stand.looked().await;
        assert_eq!(site.power(machine).await, before, "{change}");
        execute(panel, &format!("UPDATE vm_machine SET {back}")).await;
    }
    site.stand.poll().await;
    site.comes_to(machine, AGAIN).await;
}

#[tokio::test]
async fn a_start_that_was_open_when_the_node_went_down_ends_first_and_is_not_doubled() {
    let site = Site::roomy().await.made_slow().await;
    let machine = site.made_powered_off().await;
    site.stand.node.break_at(MACHINE_START, 1, Break::After);
    site.obeys(START, machine).await;
    let waits = "unknown running | create done net -, start running start - | created";
    site.comes_to(machine, waits).await;
    site.node_is_started_again("boot-1");
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, waits);

    let site = site.restarted().await;
    let ended = "create done net -, start done start -";
    let on = format!("running running | {ended} | created,started");
    site.comes_to(machine, &on).await;
    assert!(!site.is_on(machine));

    site.stand.poll().await;
    let ended = format!("{ended}, start done start -");
    let on = format!("running running | {ended} | created,started,stopped,started");
    site.comes_to(machine, &on).await;
    assert!(site.is_on(machine));
}

#[tokio::test]
async fn a_machine_that_went_off_just_before_its_node_runs_again_and_one_off_for_long_does_not() {
    for (seconds, power) in [(DOUBT - 1, AGAIN), (DOUBT, OFF)] {
        let site = Site::roomy().await;
        let machine = site.seen_running().await;
        site.goes_off(machine, DomainReason::Host);
        site.stand.looked().await;
        site.stand.runs_for(seconds).await;
        site.node_is_started_again("boot-1");
        site.stand.looked().await;
        site.comes_to(machine, power).await;
    }
}

#[tokio::test]
async fn a_machine_its_guest_switches_off_before_a_look_saw_it_run_stays_off() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.obeys(STOP, machine).await;
    let ended = "create done start -, stop done off -";
    let off = format!("stopped stopped | {ended} | created,started,stopped");
    site.comes_to(machine, &off).await;
    site.node_is_started_again("boot-1");
    site.stand.looked().await;
    site.obeys(START, machine).await;
    let ended = format!("{ended}, start done start -");
    let on = format!("running running | {ended} | created,started,stopped,started");
    site.comes_to(machine, &on).await;

    site.goes_off(machine, DomainReason::Guest);
    site.stand.looked().await;
    let off = format!("{ended} | created,started,stopped,started,stopped");
    let power = site.power(machine).await;
    assert_eq!(power, format!("stopped running | {off}"));
    site.stand.runs_for(DOUBT).await;
    let power = site.power(machine).await;
    assert_eq!(power, format!("stopped stopped | {off}"));
}
