use std::fs;

use keel::prelude::*;
use keel::sdk::chrono::{SecondsFormat, TimeDelta};
use keel::types::{CallError, ErrorCode};
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::hypervisor::{Hypervisor, HypervisorError};
use keel_vm_agent::names::{DISK_TRASH, MACHINE_FORGET, MACHINE_STOP, NET_DROP};
use keel_vm_agent::testing::{Break, HypervisorCall};
use keel_vm_machines::limits::DISK;

use crate::advance::{DISK_MIB, calls};
use crate::create::{Site, error};
use crate::images::refused;
use crate::machines::limit;
use crate::power::{START, STOP};
use crate::run::{BACK, RUNNING};
use crate::support::{data, eventually, execute, rows};
use crate::undo::{LEFT, held_at};

const DELETE: &str = "vm.machine.delete";
const PREVIEW: &str = "vm.machine.delete.preview";
const PROTECT: &str = "vm.machine.protect";
pub const PROTECTED: &str = "vm.machine.error.protected";
const GET: &str = "vm.machine.get";
const MADE: &str = "create done start -";
const GONE: &str = "delete done drop -";
const DELETING: &str = "vm.machine.error.busy.delete";
const HALF_DELETED: &str = "vm.machine.error.half_deleted";
const STILL_ON: &str = "vm.machine.error.still_on";
const EPOCH: &str = "vm.machine.error.epoch";
const TRASH_FULL: &str = "vm.disk.error.trash";
const TRASHED: &str = "SELECT concat_ws(' ', trash.account_id, trash.node_id = machine.node_id, \
    storage.name, trash.written_mib) FROM vm_trash trash \
    JOIN vm_machine machine ON machine.id = trash.machine_id \
    JOIN vm_node_storage storage ON storage.id = trash.storage_id";
const UNTIL: &str = "SELECT until::text FROM vm_trash";
const ADDRESS: &str = "SELECT address.state FROM vm_address_lease lease \
    JOIN vm_address address ON address.id = lease.address_id WHERE lease.holder = ";

impl Site {
    async fn address(&self, machine: Id) -> String {
        self.row(&format!("{ADDRESS}'{machine}'")).await
    }

    pub async fn protects(&self, who: Who, machine: Id, to: &str) -> Reply {
        let params = json!({ "id": machine, "to": to });
        self.stand.panel.call(who, PROTECT, params).await
    }

    pub async fn is_protected(&self, who: Who, machine: Id, to: &str) {
        let reply = self.protects(who, machine, to).await;
        assert!(reply.error().is_none(), "{to}: {:?}", reply.error());
        let card = self.card(Who::A1, machine).await;
        assert_eq!(card["protected"], json!(to == "on"));
    }

    async fn is_deleted(&self, machine: Id) {
        self.obeys(DELETE, machine).await;
        let gone = format!("stopped deleted | {MADE}, {GONE} | created,started,deleted");
        self.comes_to(machine, &gone).await;
    }

    async fn deletes_all(&self, function: &str, found: &str) {
        let ids = rows(&self.stand.panel, &format!("SELECT id FROM {found}")).await;
        let params = json!({ "ids": ids });
        let reply = self.stand.panel.call(Who::Admin, function, params).await;
        assert_eq!(data(&reply)["deleted"], json!(ids.len()), "{function}");
    }
}

#[tokio::test]
async fn the_confirmation_of_a_deletion_is_told_to_those_the_machine_belongs_to_and_names_limits_only_where_there_are_any()
 {
    let site = Site::new().await;
    let panel = &site.stand.panel;
    let mut machines = Vec::new();
    for (who, name) in [(Who::A1, "web"), (Who::Admin, "own")] {
        let reply = site.create(who, json!({ "name": name })).await;
        let id = data(&reply)["id"].as_str().expect("an id");
        machines.push(id.parse::<Id>().expect("an id"));
    }
    let (held, own) = (machines[0], machines[1]);
    for (who, machine, told) in [
        (Who::A1, held, 3),
        (Who::Reseller, held, 3),
        (Who::Admin, held, 3),
        (Who::Admin, own, 2),
    ] {
        let reply = site.asks(who, PREVIEW, machine).await;
        let preview = data(&reply);
        assert!(preview["title"].is_string() && preview["banner"].is_string());
        assert_eq!(preview["items"].as_array().expect("lines").len(), told);
    }
    for (who, machine) in [(Who::A2, held), (Who::A1, own)] {
        let reply = panel.call(who, PREVIEW, json!({ "id": machine })).await;
        assert_eq!(error(&reply).code, ErrorCode::NotFound, "{who:?}");
    }
}

#[tokio::test]
async fn a_machine_on_or_off_is_deleted_and_leaves_the_node_and_the_limits_free() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    let node = &site.stand.node;
    for (gone, is_on) in [true, false].into_iter().enumerate() {
        let machine = if is_on {
            site.made_and_started().await
        } else {
            site.made_powered_off().await
        };
        site.is_full().await;
        site.obeys(DELETE, machine).await;
        let (made, told) = if is_on {
            (MADE, "created,started")
        } else {
            ("create done net -", "created")
        };
        let end = format!("stopped deleted | {made}, {GONE} | {told},deleted");
        site.comes_to(machine, &end).await;
        site.is_off_the_node(machine);
        site.only_the_trash_is_left(gone + 1, gone + 1).await;
        assert_eq!(site.address(machine).await, "resting");
        assert_eq!(site.stand.files("trash").len(), gone + 1);
        for op in BACK {
            assert_eq!(calls(node, op), gone + 1, "{op}");
        }
        for (who, function) in [
            (Who::A1, GET),
            (Who::A1, DELETE),
            (Who::Admin, GET),
            (Who::Admin, DELETE),
        ] {
            let reply = site.asks(who, function, machine).await;
            assert_eq!(error(&reply).code, ErrorCode::NotFound, "{function}");
        }
    }
}

#[tokio::test]
async fn nothing_is_let_go_until_the_node_confirms_it_though_the_panel_stops_and_the_node_falls_silent()
 {
    let mut site = Site::roomy().await;
    site.only_one_fits().await;
    for (gone, (op, step)) in [
        (MACHINE_STOP, "stop"),
        (DISK_TRASH, "trash"),
        (MACHINE_FORGET, "forget"),
        (NET_DROP, "drop"),
    ]
    .into_iter()
    .enumerate()
    {
        site = site.made_slow().await;
        let node = Arc::clone(&site.stand.node);
        let machine = site.made_and_started().await;
        let asked = calls(&node, op);
        node.break_at(op, 1, Break::After);
        site.obeys(DELETE, machine).await;
        eventually(op, async || calls(&node, op) > asked).await;
        node.unplug();
        site = site.restarted().await;
        let waits = format!("running deleted | {MADE}, delete running {step} - | created,started");
        site.comes_to(machine, &waits).await;
        site.is_full().await;
        assert_eq!(site.address(machine).await, "bound", "{op}");
        let trashed = gone + usize::from([MACHINE_FORGET, NET_DROP].contains(&op));
        let left = format!("1 1 1 {trashed} {}", gone + 1);
        assert_eq!(site.row(LEFT).await, left, "{op}");

        node.plug();
        let end = format!("stopped deleted | {MADE}, {GONE} | created,started,deleted");
        site.comes_to(machine, &end).await;
        assert_eq!(calls(&node, op) - asked, 2, "{op}");
        assert_eq!(site.address(machine).await, "resting", "{op}");
        site.is_off_the_node(machine);
        site.only_the_trash_is_left(gone + 1, gone + 1).await;
    }
}

#[tokio::test]
async fn a_machine_the_node_does_not_let_go_keeps_all_it_holds_until_it_is_deleted_again() {
    let site = Site::roomy().await;
    site.only_one_fits().await;
    let node = &site.stand.node;
    let hypervisor = node.hypervisor();
    for (gone, (step, reason)) in [("stop", STILL_ON), ("trash", STILL_ON), ("drop", EPOCH)]
        .into_iter()
        .enumerate()
    {
        let machine = site.made_and_started().await;
        match step {
            "stop" => {
                for _ in 0..3 {
                    let refused = HypervisorError::Refused("the power stays on".to_owned());
                    hypervisor.fail_next(HypervisorCall::Destroy, refused, Break::Before);
                }
            }
            "trash" => hypervisor.before_call(HypervisorCall::Domain, 2, move |hypervisor| {
                let started = hypervisor.start(machine.into());
                started.expect("a machine that was powered off");
            }),
            _ => {
                let refused = AgentOpError::new(EPOCH, "the test refuses the rules");
                node.firewall().fail_next(refused);
            }
        }
        site.obeys(DELETE, machine).await;
        let failed = format!("{MADE}, delete failed {step} {reason}");
        let kept = format!("error deleted | {failed} | created,started,failed");
        site.comes_to(machine, &kept).await;
        assert_eq!(site.address(machine).await, "bound", "{step}");
        let trashed = gone + usize::from(step == "drop");
        let left = format!("1 1 1 {trashed} {}", gone + 1);
        assert_eq!(site.row(LEFT).await, left);
        site.is_full().await;
        for function in [START, STOP] {
            site.is_refused(function, machine, HALF_DELETED).await;
        }
        assert_eq!(site.power(machine).await, kept);

        site.obeys(DELETE, machine).await;
        let end = format!("stopped deleted | {failed}, {GONE} | created,started,failed,deleted");
        site.comes_to(machine, &end).await;
        assert_eq!(site.address(machine).await, "resting", "{step}");
        site.is_off_the_node(machine);
        site.only_the_trash_is_left(gone + 1, gone + 1).await;
    }
}

#[tokio::test]
async fn a_machine_the_hypervisor_has_and_the_node_has_no_record_of_keeps_its_address() {
    let site = Site::roomy().await.made_slow().await;
    let node = Arc::clone(&site.stand.node);
    let machine = site.made_and_started().await;
    node.break_at(MACHINE_FORGET, 1, Break::Before);
    site.obeys(DELETE, machine).await;
    let waits = format!("running deleted | {MADE}, delete running forget - | created,started");
    site.comes_to(machine, &waits).await;
    let record = node.state().join("machines");
    fs::remove_file(record.join(format!("{machine}.json"))).expect("the record of the machine");

    let site = site.restarted().await;
    let failed = format!("{MADE}, delete failed forget host.error.not_found");
    let kept = format!("error deleted | {failed} | created,started,failed");
    site.comes_to(machine, &kept).await;
    assert_eq!(site.address(machine).await, "bound");
    assert_eq!(site.row(LEFT).await, "1 1 1 1 1");
    assert_eq!(calls(&node, NET_DROP), 0);

    let undefined = node.hypervisor().undefine(machine.into());
    undefined.expect("a machine the hypervisor has");
    site.obeys(DELETE, machine).await;
    let end = format!("stopped deleted | {failed}, {GONE} | created,started,failed,deleted");
    site.comes_to(machine, &end).await;
    site.is_off_the_node(machine);
}

#[tokio::test]
async fn a_machine_in_any_state_is_deleted_by_those_it_belongs_to_once_nothing_else_is_done_to_it()
{
    let (site, first) = Site::roomy().await.left_before_the_disk().await;
    site.is_refused(DELETE, first, "vm.machine.error.busy.create")
        .await;
    let site = site.restarted().await;
    site.becomes(first, RUNNING).await;
    let refusal = |reply: Reply| CallError {
        request_id: None,
        ..error(&reply).clone()
    };
    for who in [Who::A2, Who::Unrelated] {
        let hidden = refusal(site.asks(who, DELETE, first).await);
        let missing = refusal(site.asks(who, DELETE, Id::generate()).await);
        assert_eq!(hidden, missing, "{who:?}");
        assert_eq!(hidden.code, ErrorCode::NotFound, "{who:?}");
    }

    let hold = "UPDATE vm_machine SET hold = TRUE";
    execute(&site.stand.panel, hold).await;
    let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Destroy);
    site.obeys(DELETE, first).await;
    held.is_reached().await;
    for function in [DELETE, START] {
        site.is_refused(function, first, DELETING).await;
    }
    held.let_go();
    let end = format!("stopped deleted | {MADE}, {GONE} | created,started,deleted");
    site.comes_to(first, &end).await;

    for (who, state) in [(Who::Reseller, "error"), (Who::Admin, "unknown")] {
        let machine = site.made_and_started().await;
        let known = format!("UPDATE vm_machine SET state = '{state}' WHERE id = '{machine}'");
        execute(&site.stand.panel, &known).await;
        let reply = site.asks(who, DELETE, machine).await;
        assert!(reply.error().is_none(), "{who:?}: {:?}", reply.error());
        site.comes_to(machine, &end).await;
    }
}

#[tokio::test]
async fn the_address_of_a_deleted_machine_is_given_out_again_after_its_rest_and_nothing_is_in_use()
{
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let asked = json!({ "ip4": "198.51.100.7" });
    for _ in 0..2 {
        let machine = site.machine("web", asked.clone()).await;
        site.becomes(machine, RUNNING).await;
        site.is_deleted(machine).await;
        let early = json!({ "ip4": "198.51.100.7", "memoryMib": 512, "pool6": null });
        let early = site.create(Who::A1, early).await;
        assert_eq!(
            refused(&early, "ip4").as_deref(),
            Some("vm.address.error.taken")
        );
        panel.clock().advance(TimeDelta::days(1));
        site.stand.poll().await;
    }
    site.deletes_all("vm.address.pool.delete", "vm_address_pool")
        .await;
    site.deletes_all("vm.network.delete", "vm_network").await;
    let storage = "vm_node_storage WHERE name = 'local'";
    site.deletes_all("vm.node.storage.delete", storage).await;
}

#[tokio::test]
async fn deleted_disks_count_against_the_disk_limit_for_a_day_and_never_hold_a_deletion() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let account = panel.fixtures().accounts.a1;
    limit(panel, account, DISK, DISK_MIB << 20).await;
    let row = format!("{account} t local {DISK_MIB}");
    for deleted in 1..=2 {
        let machine = site.made_and_started().await;
        site.is_deleted(machine).await;
        assert_eq!(rows(panel, TRASHED).await, vec![row.clone(); deleted]);
    }
    let until = panel.clock().now() + TimeDelta::days(1);
    let early = TimeDelta::days(1) - TimeDelta::seconds(1);
    for wait in [TimeDelta::zero(), early] {
        panel.clock().advance(wait);
        let told = site.fill(Who::A1, "vcpu", json!({})).await;
        let disk = &data(&told)["limits"]["disk"];
        assert_eq!((&disk["max"], &disk["free"]), (&json!(DISK_MIB), &json!(0)));
        assert!(disk["until"].is_string());
        let reply = site.create(Who::A1, json!({})).await;
        let refused = error(&reply);
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(refused.key, TRASH_FULL);
        let until = until.to_rfc3339_opts(SecondsFormat::Secs, true);
        assert_eq!(refused.params["until"], json!(until));
    }
    panel.clock().advance(TimeDelta::seconds(1));
    site.stand.poll().await;
    let told = site.fill(Who::A1, "vcpu", json!({})).await;
    let free = json!({ "max": DISK_MIB, "free": DISK_MIB });
    assert_eq!(data(&told)["limits"]["disk"], free);
    let machine = site.made_and_started().await;
    site.is_deleted(machine).await;
    assert_eq!(rows(panel, TRASHED).await, [row]);
}

#[tokio::test]
async fn a_disk_whose_deletion_is_finished_a_day_late_is_not_counted_for_another_day() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let machine = site.made_and_started().await;
    let refused = AgentOpError::new(EPOCH, "the test refuses the rules");
    site.stand.node.firewall().fail_next(refused);
    site.obeys(DELETE, machine).await;
    let failed = format!("{MADE}, delete failed drop {EPOCH}");
    let kept = format!("error deleted | {failed} | created,started,failed");
    site.comes_to(machine, &kept).await;
    let until = rows(panel, UNTIL).await;
    panel.clock().advance(TimeDelta::days(1));
    site.stand.poll().await;
    site.obeys(DELETE, machine).await;
    let end = format!("stopped deleted | {failed}, {GONE} | created,started,failed,deleted");
    site.comes_to(machine, &end).await;
    assert_eq!(rows(panel, UNTIL).await, until);
}

#[tokio::test]
async fn a_protected_machine_is_deleted_only_once_somebody_it_belongs_to_has_lifted_that() {
    let site = Site::roomy().await;
    let machine = site.made_and_started().await;
    for who in [Who::A2, Who::Unrelated] {
        let hidden = site.protects(who, machine, "on").await;
        assert_eq!(error(&hidden).code, ErrorCode::NotFound, "{who:?}");
    }
    for _ in 0..2 {
        site.is_protected(Who::A1, machine, "on").await;
    }
    assert_eq!(site.told(machine).await, "running,running");
    for who in [Who::A1, Who::Reseller, Who::Admin] {
        let reply = site.asks(who, DELETE, machine).await;
        let refusal = error(&reply);
        assert_eq!(
            (refusal.code, refusal.key.as_str()),
            (ErrorCode::Conflict, PROTECTED)
        );
        assert_eq!(refusal.params["name"], json!("web"));
        let reply = site.asks(who, PREVIEW, machine).await;
        assert_eq!(data(&reply)["refused"], json!(true), "{who:?}");
        assert_eq!(data(&reply)["items"], json!([]), "{who:?}");
    }
    let untouched = format!("running running | {MADE} | created,started");
    assert_eq!(site.power(machine).await, untouched);

    site.is_protected(Who::Reseller, machine, "off").await;
    let reply = site.asks(Who::A1, PREVIEW, machine).await;
    assert!(data(&reply)["refused"].is_null());
    let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Destroy);
    site.obeys(DELETE, machine).await;
    held.is_reached().await;
    let late = site.protects(Who::A1, machine, "on").await;
    assert_eq!(error(&late).key, DELETING);
    held.let_go();
    let gone = format!("stopped deleted | {MADE}, {GONE} | created,started,deleted");
    site.comes_to(machine, &gone).await;
}

#[tokio::test]
async fn a_deletion_that_was_left_half_way_goes_on_whatever_the_protection_says() {
    let site = Site::roomy().await;
    let machine = site.made_and_started().await;
    let refused = AgentOpError::new(EPOCH, "the test refuses the rules");
    site.stand.node.firewall().fail_next(refused);
    site.obeys(DELETE, machine).await;
    let failed = format!("{MADE}, delete failed drop {EPOCH}");
    let kept = format!("error deleted | {failed} | created,started,failed");
    site.comes_to(machine, &kept).await;
    let late = site.protects(Who::A1, machine, "on").await;
    assert_eq!(error(&late).key, HALF_DELETED);

    execute(&site.stand.panel, "UPDATE vm_machine SET protected = TRUE").await;
    site.obeys(DELETE, machine).await;
    let end = format!("stopped deleted | {failed}, {GONE} | created,started,failed,deleted");
    site.comes_to(machine, &end).await;
}
