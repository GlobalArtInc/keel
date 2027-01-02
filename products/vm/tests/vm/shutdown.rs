use std::sync::atomic::{AtomicBool, Ordering};

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel_testkit::{Who, tokio};
use keel_vm_agent::hypervisor::DomainReason;
use keel_vm_agent::names::{
    MACHINE_REBOOT, MACHINE_RESET, MACHINE_SHUTDOWN, MACHINE_START, MACHINE_STOP,
};
use keel_vm_agent::testing::{Break, FakeHypervisor, HypervisorCall};

use crate::advance::calls;
use crate::autostart::WORK_AGAIN;
use crate::create::Site;
use crate::lifecycle::{SUSPEND, untold_suspension};
use crate::observe::{DOUBT, ON};
use crate::power::{START, STOP};
use crate::support::{data, eventually, execute};

pub const SHUTDOWN: &str = "vm.machine.shutdown";
pub const RESTART: &str = "vm.machine.restart";
const PREVIEW: &str = "vm.machine.restart.preview";
const GUEST_SILENT: &str = "vm.machine.error.guest_silent";
const OFF: &str = "vm.machine.error.off";
const HELD: &str = "vm.machine.error.held";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const HOLD: &str = "UPDATE vm_machine SET hold = TRUE";
const OTHER_SIZE: &str = "UPDATE vm_machine SET restart_needed = TRUE";
const NEEDS_IT: &str = "SELECT restart_needed::text FROM vm_machine";
const STARTED: &str = "SELECT started_at::text FROM vm_machine";
const ASKED: &str = "SELECT (numbers ->> 'askedAt' IS NOT NULL)::text FROM vm_operation \
    WHERE ended_at IS NULL";
const PATIENCE: i64 = 90;
const POWER: [&str; 5] = [
    MACHINE_SHUTDOWN,
    MACHINE_REBOOT,
    MACHINE_RESET,
    MACHINE_STOP,
    MACHINE_START,
];

impl Site {
    async fn runs_in_state(&self, change: &str) -> Id {
        let machine = self.seen_running().await;
        execute(&self.stand.panel, change).await;
        machine
    }

    async fn waits_for_the_guest(&self, function: &str, machine: Id) {
        self.obeys(function, machine).await;
        let is_asked = async || self.row(ASKED).await == "true";
        eventually("the question to the guest", is_asked).await;
    }

    async fn restarts_at_once(&self, machine: Id) {
        let params = json!({ "id": machine, "force": true });
        let reply = self.stand.panel.call(Who::A1, RESTART, params).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
    }

    fn told_about_the_power(&self) -> [usize; 5] {
        POWER.map(|op| calls(&self.stand.node, op))
    }

    fn reboots_twice(&self) -> Arc<AtomicBool> {
        let is_done = Arc::<AtomicBool>::default();
        let done = Arc::clone(&is_done);
        let act = move |_: &FakeHypervisor| done.store(true, Ordering::SeqCst);
        let hypervisor = self.stand.node.hypervisor();
        hypervisor.before_call(HypervisorCall::Reboot, 2, act);
        is_done
    }
}

#[tokio::test]
async fn a_guest_that_shuts_down_leaves_a_machine_that_is_meant_to_be_off() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.waits_for_the_guest(SHUTDOWN, machine).await;
    for function in [START, SHUTDOWN, RESTART] {
        let key = "vm.machine.error.busy.shutdown";
        site.is_refused(function, machine, key).await;
    }
    let card = site.card(Who::A1, machine).await;
    assert_eq!(card["operation"]["willStop"], json!(false));
    let waits = "running running | create done start -, shutdown running shutdown - | \
                 created,started";
    assert_eq!(site.power(machine).await, waits);

    let site = site.restarted().await;
    site.goes_off(machine, DomainReason::Guest);
    let off = "stopped stopped | create done start -, shutdown done shutdown - | \
               created,started,stopped";
    site.comes_to(machine, off).await;
    assert_eq!(site.told_about_the_power(), [1, 0, 0, 0, 1]);
    site.is_refused(RESTART, machine, OFF).await;
}

#[tokio::test]
async fn a_guest_that_does_not_answer_in_time_keeps_its_power_and_what_its_machine_is_meant_to_be()
{
    for (function, kind) in [(SHUTDOWN, "shutdown"), (RESTART, "restart")] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        site.waits_for_the_guest(function, machine).await;
        site.stand.runs_for(PATIENCE - 1).await;
        let waits = format!(
            "running running | create done start -, {kind} running shutdown - | created,started"
        );
        assert_eq!(site.power(machine).await, waits);

        site.stand.panel.clock().advance(TimeDelta::seconds(1));
        let failed = format!(
            "running running | create done start -, {kind} failed shutdown {GUEST_SILENT} | \
             created,started,failed"
        );
        site.comes_to(machine, &failed).await;
        assert!(site.is_on(machine));
        assert_eq!(site.told_about_the_power(), [1, 0, 0, 0, 1]);
        assert_eq!(site.row(NEEDS_IT).await, "true");
    }
}

#[tokio::test]
async fn a_guest_that_goes_off_too_late_for_its_restart_leaves_a_machine_that_is_meant_to_run() {
    for (function, kind, want) in [
        (SHUTDOWN, "shutdown", "stopped"),
        (RESTART, "restart", "running"),
    ] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        site.waits_for_the_guest(function, machine).await;
        let clock = site.stand.panel.clock();
        clock.advance(TimeDelta::seconds(PATIENCE));
        let operations =
            format!("create done start -, {kind} failed shutdown {GUEST_SILENT} | created,started");
        site.comes_to(machine, &format!("running running | {operations},failed"))
            .await;

        site.goes_off(machine, DomainReason::Guest);
        site.stand.looked().await;
        assert_eq!(site.row(NEEDS_IT).await, "false");
        site.stand.runs_for(DOUBT).await;
        let off = format!("stopped {want} | {operations},failed,stopped");
        assert_eq!(site.power(machine).await, off);
    }
}

#[tokio::test]
async fn a_node_silent_past_the_time_of_the_guest_is_waited_for_and_then_believed() {
    for is_off in [true, false] {
        let site = Site::roomy().await;
        let machine = site.seen_running().await;
        site.waits_for_the_guest(SHUTDOWN, machine).await;
        site.stand.node.unplug();
        let silent = "unknown running | create done start -, shutdown running shutdown - | \
                      created,started";
        site.comes_to(machine, silent).await;
        let clock = site.stand.panel.clock();
        clock.advance(TimeDelta::seconds(PATIENCE));
        if is_off {
            site.goes_off(machine, DomainReason::Guest);
        }
        site.stand.node.plug();
        let (power, end, event) = if is_off {
            ("stopped stopped", "done shutdown -".to_owned(), "stopped")
        } else {
            let failed = format!("failed shutdown {GUEST_SILENT}");
            ("running running", failed, "failed")
        };
        let told =
            format!("{power} | create done start -, shutdown {end} | created,started,{event}");
        site.comes_to(machine, &told).await;
    }
}

#[tokio::test]
async fn a_stop_while_the_guest_is_waited_for_takes_the_power_at_once() {
    for (function, kind) in [(SHUTDOWN, "shutdown"), (RESTART, "restart")] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        site.waits_for_the_guest(function, machine).await;
        site.obeys(STOP, machine).await;
        let off = format!(
            "stopped stopped | create done start -, {kind} done off - | created,started,stopped"
        );
        site.comes_to(machine, &off).await;
        assert!(!site.is_on(machine));
        assert_eq!(site.told_about_the_power(), [1, 0, 0, 1, 1]);
    }
}

#[tokio::test]
async fn a_suspension_while_the_guest_is_waited_for_takes_the_power_at_once() {
    for (function, kind) in [(SHUTDOWN, "shutdown"), (RESTART, "restart")] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        site.waits_for_the_guest(function, machine).await;
        let account = site.stand.panel.fixtures().accounts.a1;
        site.switches(SUSPEND, account).await;
        let off = format!(
            "stopped stopped | create done start -, {kind} done off - | \
             created,started,suspended,stopped"
        );
        site.comes_to(machine, &off).await;
        assert!(!site.is_on(machine));
        assert_eq!(site.told_about_the_power(), [1, 0, 0, 1, 1]);
    }
}

#[tokio::test]
async fn a_restart_banned_while_the_guest_is_waited_for_does_not_start_a_machine_that_went_off() {
    for is_held in [true, false] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        site.waits_for_the_guest(RESTART, machine).await;
        let account = site.stand.panel.fixtures().accounts.a1;
        let (ban, key) = if is_held {
            (HOLD.to_owned(), HELD)
        } else {
            (untold_suspension(account), OUT_OF_SERVICE)
        };
        execute(&site.stand.panel, &ban).await;
        site.goes_off(machine, DomainReason::Guest);
        let off = format!(
            "stopped running | create done start -, restart failed shutdown {key} | \
             created,started,failed"
        );
        site.comes_to(machine, &off).await;
        assert_eq!(site.row(NEEDS_IT).await, "false");
        assert_eq!(site.told_about_the_power(), [1, 0, 0, 0, 1]);
    }
}

#[tokio::test]
async fn a_restart_banned_after_its_guest_was_asked_does_not_say_whether_the_machine_runs() {
    let site = Site::roomy().await.made_slow().await;
    let machine = site.runs_in_state(OTHER_SIZE).await;
    site.waits_for_the_guest(RESTART, machine).await;
    execute(&site.stand.panel, HOLD).await;

    let site = site.restarted().await;
    let doubted = format!(
        "unknown running | create done start -, restart failed shutdown {HELD} | \
         created,started,failed"
    );
    site.comes_to(machine, &doubted).await;
    assert_eq!(site.row(NEEDS_IT).await, "true");
    assert_eq!(site.told_about_the_power(), [1, 0, 0, 0, 1]);
}

#[tokio::test]
async fn a_restart_asks_the_guest_or_resets_the_machine_and_leaves_what_it_is_meant_to_be() {
    for want in ["running", "stopped"] {
        for is_forced in [false, true] {
            let site = Site::roomy().await;
            let change =
                format!("UPDATE vm_machine SET want = '{want}', restart_needed = {is_forced}");
            let machine = site.runs_in_state(&change).await;
            let counted = site.row(STARTED).await;
            site.stand.panel.clock().advance(TimeDelta::seconds(60));
            let (step, told) = if is_forced {
                site.restarts_at_once(machine).await;
                ("reset", [0, 0, 1, 0, 1])
            } else {
                site.obeys(RESTART, machine).await;
                ("reboot", [0, 1, 0, 0, 1])
            };
            let on = format!(
                "running {want} | create done start -, restart done {step} - | \
                 created,started,restarted"
            );
            site.comes_to(machine, &on).await;
            site.stand.runs_for(DOUBT).await;
            assert_eq!(site.power(machine).await, on);
            assert_eq!(site.told_about_the_power(), told);
            assert_eq!(site.row(STARTED).await, counted);
            assert_eq!(site.row(NEEDS_IT).await, is_forced.to_string());
        }
    }
}

#[tokio::test]
async fn a_restart_that_is_needed_shuts_the_machine_down_and_starts_it_as_it_is_described_now() {
    for want in ["running", "stopped"] {
        let site = Site::roomy().await;
        let machine = site.runs_in_state(OTHER_SIZE).await;
        let change = format!("UPDATE vm_machine SET want = '{want}'");
        execute(&site.stand.panel, &change).await;
        site.waits_for_the_guest(RESTART, machine).await;
        site.goes_off(machine, DomainReason::Guest);
        site.stand.looked().await;
        let on = format!(
            "running {want} | create done start -, restart done start - | created,started,restarted"
        );
        site.comes_to(machine, &on).await;
        site.stand.runs_for(DOUBT).await;
        assert_eq!(site.power(machine).await, on);
        assert!(site.is_on(machine));
        assert_eq!(site.starts(machine), 2);
        assert_eq!(site.told(machine).await, "running,stopped,running");
        assert_eq!(site.row(NEEDS_IT).await, "false");
    }
}

#[tokio::test]
async fn a_start_without_an_answer_after_the_guest_went_off_puts_the_machine_in_doubt_again() {
    let site = Site::roomy().await;
    let doubted = "UPDATE vm_machine SET state = 'unknown', restart_needed = TRUE";
    let machine = site.runs_in_state(doubted).await;
    site.waits_for_the_guest(RESTART, machine).await;
    let waits = "running running | create done start -, restart running shutdown - | \
                 created,started";
    site.comes_to(machine, waits).await;
    site.stand.node.break_at(MACHINE_START, 1, Break::After);
    site.goes_off(machine, DomainReason::Guest);
    let on = "running running | create done start -, restart done start - | \
              created,started,restarted";
    site.comes_to(machine, on).await;
    let told = "running,running,stopped,unknown,running";
    assert_eq!(site.told(machine).await, told);
    assert_eq!(site.starts(machine), 2);
}

#[tokio::test]
async fn a_restart_whose_answer_is_lost_is_asked_again_by_the_same_number_and_happens_once() {
    let site = Site::roomy().await.made_slow().await;
    let machine = site.seen_running().await;
    let is_done_twice = site.reboots_twice();
    site.stand.node.break_at(MACHINE_REBOOT, 1, Break::After);
    site.obeys(RESTART, machine).await;
    let silent = "unknown running | create done start -, restart running reboot - | \
                  created,started";
    site.comes_to(machine, silent).await;

    let site = site.restarted().await;
    let on = "running running | create done start -, restart done reboot - | \
              created,started,restarted";
    site.comes_to(machine, on).await;
    assert_eq!(calls(&site.stand.node, MACHINE_REBOOT), 2);
    assert!(!is_done_twice.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_restart_that_waited_while_its_machine_was_held_is_closed_and_the_node_is_told_nothing() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.without_work().await;
    site.obeys(RESTART, machine).await;
    execute(&site.stand.panel, HOLD).await;
    execute(&site.stand.panel, WORK_AGAIN).await;

    let site = site.restarted().await;
    let closed = format!(
        "running running | create done start -, restart failed - {HELD} | created,started,failed"
    );
    site.comes_to(machine, &closed).await;
    assert_eq!(site.told_about_the_power(), [0, 0, 0, 0, 1]);
}

#[tokio::test]
async fn a_restart_of_a_machine_that_went_off_meanwhile_fails_and_says_so() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.goes_off(machine, DomainReason::Guest);
    site.obeys(RESTART, machine).await;
    let off = format!(
        "stopped running | create done start -, restart failed reboot {OFF} | \
         created,started,failed"
    );
    site.comes_to(machine, &off).await;
}

#[tokio::test]
async fn the_question_before_a_restart_offers_to_do_it_without_the_guest() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    let mut texts = Vec::new();
    for change in [None, Some(OTHER_SIZE)] {
        if let Some(change) = change {
            execute(&site.stand.panel, change).await;
        }
        let reply = site.asks(Who::A1, PREVIEW, machine).await;
        let asked = data(&reply);
        assert_eq!(asked["option"]["param"], json!("force"));
        texts.push(asked["text"].clone());
    }
    assert_ne!(texts[0], texts[1]);
    assert_eq!(site.power(machine).await, ON);
}
