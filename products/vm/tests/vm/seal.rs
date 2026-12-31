use std::fs;

use keel::prelude::*;
use keel::sdk::chrono::{SecondsFormat, TimeDelta};
use keel::sdk::system::{Caller, CallerOptions};
use keel_system::cron::api::owner;
use keel_testkit::{Who, tokio};
use keel_vm_agent::hypervisor::{DomainReason, Hypervisor};
use keel_vm_agent::names::{HOST_INVENTORY, SEED_WRITE};
use keel_vm_agent::testing::Break;
use keel_vm_machines::api::Machines;

use crate::addresses::merge;
use crate::advance::{Stand, calls};
use crate::create::{KEY, Site};
use crate::power::START;
use crate::run::{RUNNING, STOPPED, times_called};
use crate::support::{Machine, data, eventually, execute, machine, rows};

const TERM: i64 = 15 * 60;
const HOUR: i64 = 60 * 60;
const TEND: &str = "vm.machine.seal.tend";
const DONE: &str = "vm.machine.seal.done";
const OPENED: &str = "INSERT INTO vm_operation (id, machine_id, account_id, kind, state, created_at) \
    SELECT 'other', id, account_id, 'stop', 'running', now() FROM vm_machine";
const CLOSED: &str = "UPDATE vm_operation SET state = 'done', ended_at = now() WHERE id = 'other'";
const SEALS: &str = "SELECT state FROM task_job WHERE function = 'vm.machine.seal' ORDER BY id";
const SEAL_NUMBERS: &str = "SELECT count(DISTINCT params_json ->> 'operation')::text FROM task_job \
    WHERE function = 'vm.machine.seal'";
const KEPT: &str = "SELECT concat_ws(' ', seed_sealed, started_at IS NOT NULL) FROM vm_machine";
const COUNTED: &str = "SELECT count(*)::text FROM vm_machine WHERE started_at IS NOT NULL";

impl Stand {
    async fn runs_for(&self, seconds: i64) {
        self.panel.clock().advance(TimeDelta::seconds(seconds));
        self.looked().await;
    }

    async fn counts_from_now(&self) {
        let now = self.panel.clock().now();
        let now = now.to_rfc3339_opts(SecondsFormat::Micros, true);
        let counted = format!("UPDATE vm_machine SET started_at = '{now}'");
        execute(&self.panel, &counted).await;
    }

    async fn seals_are(&self, states: &[&str]) {
        let is_so = async || rows(&self.panel, SEALS).await == states;
        eventually(&format!("{states:?} of the seals"), is_so).await;
    }
}

impl Site {
    async fn made_and_started(&self) -> Id {
        let machine = self.machine("web", json!({})).await;
        self.becomes(machine, RUNNING).await;
        machine
    }

    fn settings_disk(&self, machine: Id) -> String {
        let id = machine.to_string();
        let folder = self.stand.node.storage().join("machines").join(&id);
        let image = fs::read(folder.join(&id).join("seed.iso")).expect("the settings disk");
        String::from_utf8_lossy(&image).into_owned()
    }

    async fn is_told(&self, sealed: &Value) {
        let services = self.stand.panel.registry().services();
        let caller = services.get::<dyn Caller>().expect("the caller");
        let options = CallerOptions::default();
        let told = caller.call(owner(), DONE, sealed.clone(), options).await;
        told.expect("the result of a seal");
    }

    async fn card_line(&self, who: Who, machine: Id) -> Value {
        let params = json!({ "id": machine });
        let reply = self.stand.panel.call(who, "vm.machine.get", params).await;
        data(&reply)["seed"].clone()
    }

    async fn is_sealed(&self, machine: Id) -> bool {
        let panel = &self.stand.panel;
        let machines = panel.registry().services().get::<dyn Machines>();
        let machines = machines.expect("the module of the machines");
        let db = Db::from_connection(panel.db().clone());
        let told = machines.is_sealed(&db, &machine).await;
        told.expect("whether the settings disk is sealed")
    }
}

fn holds_secrets(settings_disk: &str) -> bool {
    let key = KEY.split(' ').nth(1).expect("the key itself");
    settings_disk.contains(key)
}

#[tokio::test]
async fn the_secrets_go_after_a_quarter_of_an_hour_and_the_guest_stays_the_same_to_cloud_init() {
    let site = Site::at_work().await;
    let machine = site.made_and_started().await;
    let node = &site.stand.node;
    let open = site.settings_disk(machine);
    assert!(holds_secrets(&open));

    site.stand.runs_for(TERM - 1).await;
    assert_eq!(calls(node, HOST_INVENTORY), 0);
    site.stand.seals_are(&[]).await;
    assert_eq!(site.settings_disk(machine), open);

    site.stand.runs_for(1).await;
    site.stand.seals_are(&["done"]).await;
    let sealed = site.settings_disk(machine);
    assert!(!holds_secrets(&sealed));
    let instance = site.row("SELECT instance FROM vm_machine").await;
    let ip = site.row("SELECT ip FROM vm_interface_address").await;
    for kept in ["web", instance.as_str(), ip.as_str()] {
        assert!(open.contains(kept) && sealed.contains(kept), "{kept}");
    }

    let asked = calls(node, HOST_INVENTORY);
    site.stand.runs_for(HOUR).await;
    assert_eq!(calls(node, HOST_INVENTORY), asked);
    assert_eq!(calls(node, SEED_WRITE), 2);
    site.stand.seals_are(&["done"]).await;
}

#[tokio::test]
async fn a_machine_created_powered_off_is_sealed_a_quarter_of_an_hour_after_its_first_start() {
    let site = Site::at_work().await;
    let machine = site.machine("web", json!({ "start": false })).await;
    site.becomes(machine, STOPPED).await;
    site.stand.runs_for(TERM).await;
    assert_eq!(site.row(KEPT).await, "f f");
    site.obeys(START, machine).await;
    let is_started = async || site.row(KEPT).await == "f t";
    eventually("the first start", is_started).await;

    site.stand.runs_for(TERM - 1).await;
    site.stand.seals_are(&[]).await;
    assert!(holds_secrets(&site.settings_disk(machine)));
    site.stand.runs_for(1).await;
    site.stand.seals_are(&["done"]).await;
    assert!(!holds_secrets(&site.settings_disk(machine)));
}

#[tokio::test]
async fn a_machine_that_did_not_run_is_not_sealed_and_counts_anew_once_the_node_sees_it_run() {
    for is_paused in [false, true] {
        let site = Site::at_work().await;
        let machine = site.made_and_started().await;
        let panel = &site.stand.panel;
        let hypervisor = site.stand.node.hypervisor();
        let open = site.settings_disk(machine);
        if is_paused {
            hypervisor.pause(machine.into(), DomainReason::NoSpace);
        } else {
            hypervisor.power_off(machine.into(), DomainReason::Guest);
        }
        site.stand.runs_for(TERM).await;
        assert_eq!(site.row(KEPT).await, "f f");
        site.stand.runs_for(TERM).await;
        assert_eq!(site.row(KEPT).await, "f f");
        assert_eq!(times_called(panel, TEND).await, "1");

        let again = if is_paused {
            hypervisor.resume(machine.into())
        } else {
            hypervisor.start(machine.into())
        };
        again.expect("a machine that runs again");
        site.stand.looked().await;
        assert_eq!(site.row(KEPT).await, "f t");
        assert_eq!(times_called(panel, TEND).await, "2");
        site.stand.runs_for(TERM - 1).await;
        site.stand.seals_are(&[]).await;
        assert_eq!(site.settings_disk(machine), open);

        site.stand.runs_for(1).await;
        site.stand.seals_are(&["done"]).await;
        assert_eq!(site.row(KEPT).await, "t t");
        assert!(!holds_secrets(&site.settings_disk(machine)));
    }
}

#[tokio::test]
async fn a_machine_that_changed_since_the_task_was_queued_keeps_its_settings_disk() {
    for (changed, back) in [
        (
            "UPDATE vm_machine SET epoch = epoch + 1",
            "UPDATE vm_machine SET epoch = epoch - 1",
        ),
        (
            "UPDATE vm_machine SET instance = reverse(instance)",
            "UPDATE vm_machine SET instance = reverse(instance)",
        ),
        (OPENED, CLOSED),
    ] {
        let site = Site::at_work().await.made_slow().await;
        let machine = site.made_and_started().await;
        let node = &site.stand.node;
        let open = site.settings_disk(machine);
        node.busy_next(SEED_WRITE);
        site.stand.runs_for(TERM).await;
        eventually("a node that is busy", async || calls(node, SEED_WRITE) == 2).await;

        execute(&site.stand.panel, changed).await;
        site.stand.seals_are(&["done"]).await;
        assert_eq!(site.row(KEPT).await, "f t", "{changed}");
        assert_eq!(site.settings_disk(machine), open, "{changed}");
        assert_eq!(calls(node, SEED_WRITE), 2, "{changed}");

        execute(&site.stand.panel, back).await;
        site.stand.looked().await;
        site.stand.seals_are(&["done", "done"]).await;
        assert!(site.is_sealed(machine).await, "{changed}");
    }
}

#[tokio::test]
async fn a_result_that_comes_to_a_machine_that_has_changed_is_not_written() {
    let site = Site::at_work().await;
    let machine = site.made_and_started().await;
    let epoch = site.row("SELECT epoch::text FROM vm_machine").await;
    let epoch: i64 = epoch.parse().expect("an epoch");
    let instance = site.row("SELECT instance FROM vm_machine").await;
    let known = json!({ "machine": machine, "epoch": epoch, "instance": instance });
    for changed in [
        json!({ "epoch": epoch - 1 }),
        json!({ "instance": Id::generate() }),
    ] {
        let mut told = known.clone();
        merge(&mut told, changed);
        site.is_told(&told).await;
        assert!(!site.is_sealed(machine).await, "{told}");
    }
    execute(&site.stand.panel, OPENED).await;
    site.is_told(&known).await;
    assert!(!site.is_sealed(machine).await);
    execute(&site.stand.panel, CLOSED).await;
    site.is_told(&known).await;
    assert!(site.is_sealed(machine).await);
}

#[tokio::test]
async fn an_answer_that_is_lost_is_asked_for_again_with_the_same_number() {
    for is_restarted in [false, true] {
        let mut site = Site::at_work().await;
        if is_restarted {
            site = site.made_slow().await;
        }
        let machine = site.made_and_started().await;
        let node = Arc::clone(&site.stand.node);
        node.break_at(SEED_WRITE, 1, Break::After);
        site.stand.runs_for(TERM).await;
        if is_restarted {
            eventually("the first call", async || calls(&node, SEED_WRITE) == 2).await;
            site = site.restarted().await;
        }
        site.stand.seals_are(&["done"]).await;
        assert_eq!(calls(&node, SEED_WRITE), 3);
        assert_eq!(site.row(SEAL_NUMBERS).await, "1");
        assert!(site.is_sealed(machine).await);
        assert!(!holds_secrets(&site.settings_disk(machine)));
    }
}

#[tokio::test]
async fn a_node_that_refuses_is_asked_once_an_hour_with_another_number() {
    let site = Site::at_work().await;
    let machine = site.made_and_started().await;
    site.stand.offers(&[]);
    site.stand.runs_for(TERM).await;
    site.stand.seals_are(&["failed"]).await;
    site.stand.runs_for(HOUR - 1).await;
    site.stand.seals_are(&["failed"]).await;
    site.stand.runs_for(1).await;
    site.stand.seals_are(&["failed", "failed"]).await;
    assert_eq!(site.row(KEPT).await, "f t");

    site.stand.offers(&["local"]);
    site.stand.looked().await;
    site.stand.seals_are(&["failed", "failed"]).await;
    site.stand.runs_for(HOUR).await;
    site.stand.seals_are(&["failed", "failed", "done"]).await;
    assert_eq!(site.row(SEAL_NUMBERS).await, "3");
    assert!(site.is_sealed(machine).await);
}

#[tokio::test]
async fn a_settings_disk_that_holds_secrets_is_told_to_an_administrator_and_to_other_modules() {
    let (site, machine) = Site::at_work().await.left_before_the_disk().await;
    assert_eq!(site.card_line(Who::Admin, machine).await, Value::Null);
    let site = site.restarted().await;
    site.becomes(machine, RUNNING).await;
    let line = json!("still holds secrets");
    assert_eq!(site.card_line(Who::Admin, machine).await, line);
    assert_eq!(site.card_line(Who::A1, machine).await, Value::Null);
    assert!(!site.is_sealed(machine).await);
    assert!(!site.is_sealed(Id::generate()).await);

    site.stand.runs_for(TERM).await;
    site.stand.seals_are(&["done"]).await;
    assert_eq!(site.card_line(Who::Admin, machine).await, Value::Null);
    assert!(site.is_sealed(machine).await);
}

#[tokio::test]
async fn a_creation_the_look_cannot_deal_with_keeps_no_machine_from_its_seal() {
    let site = Site::at_work().await;
    let machine = site.made_and_started().await;
    site.without_work().await;
    site.machine("mail", json!({})).await;
    let unreadable = "UPDATE task_job SET state = 'unreadable' \
        WHERE function = 'vm.machine.run' AND state = 'interrupted'";
    execute(&site.stand.panel, unreadable).await;
    site.stand.runs_for(TERM).await;
    site.stand.seals_are(&["done"]).await;
    assert!(site.is_sealed(machine).await);
}

#[tokio::test]
async fn a_look_deals_with_twenty_machines_at_most_and_those_that_stay_off_are_not_counted() {
    let stand = Stand::tended().await.polled_by_hand().await;
    let account = stand.panel.fixtures().accounts.a1;
    for number in 0..25 {
        let name = format!("web-{number}");
        let absent = Machine {
            name: &name,
            ..Machine::default()
        };
        machine(&stand.panel, account, absent).await;
    }
    stand.counts_from_now().await;
    stand.panel.clock().advance(TimeDelta::seconds(TERM));
    for left in ["5", "0"] {
        stand.poll().await;
        assert_eq!(rows(&stand.panel, COUNTED).await, [left]);
    }
    stand.looked().await;
    assert_eq!(times_called(&stand.panel, TEND).await, "25");
    stand.seals_are(&[]).await;
}
