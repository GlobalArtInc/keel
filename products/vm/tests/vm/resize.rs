use std::fs;
use std::path::PathBuf;

use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::hypervisor::{DomainReason, Hypervisor, HypervisorError};
use keel_vm_agent::names::{DISK_GROW, MACHINE_PUT};
use keel_vm_agent::testing::{Break, HypervisorCall, blank_disk};
use keel_vm_machines::limits::{DISK, VCPU};

use crate::addresses::merge;
use crate::advance::{DISK_MIB, calls};
use crate::create::{Site, error};
use crate::images::refused;
use crate::machines::limit;
use crate::power::{START, STOP};
use crate::shutdown::RESTART;
use crate::support::{data, execute};

const SIZE: &str = "vm.machine.size";
const EDIT: &str = "vm.machine.edit";
const GROW: &str = "vm.disk.grow";
const NOT_BIGGER: &str = "vm.disk.error.not_bigger";
const SHRINK: &str = "vm.disk.error.shrink";
const NO_ROOM: &str = "vm.machine.error.size_no_room";
const CUT_SHORT: &str = "vm.machine.error.cut_short";
const MIB: u64 = 1024 * 1024;
const BIGGER: u64 = DISK_MIB + 1024;
const OFF: &str = "stopped stopped | create done net -";
const ON: &str = "running running | create done start -";
const SIZES: &str = "SELECT concat_ws(' ', vcpu, memory_mib, \
    (SELECT size_mib FROM vm_disk WHERE machine_id = machine.id), spec_rev, restart_needed) \
    FROM vm_machine machine WHERE id = ";

impl Site {
    async fn sizes(&self, who: Who, function: &str, machine: Id, size: Value) -> Reply {
        let mut params = json!({ "id": machine });
        merge(&mut params, size);
        self.stand.panel.call(who, function, params).await
    }

    async fn edits(&self, machine: Id, vcpu: u32, memory_mib: u32) {
        let size = json!({ "vcpu": vcpu, "memoryMib": memory_mib });
        let reply = self.sizes(Who::A1, EDIT, machine, size).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
    }

    async fn grows(&self, machine: Id, size_mib: u64) {
        let size = json!({ "sizeMib": size_mib });
        let reply = self.sizes(Who::A1, GROW, machine, size).await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
    }

    async fn size(&self, machine: Id) -> String {
        self.row(&format!("{SIZES}'{machine}'")).await
    }

    fn disk_file(&self) -> PathBuf {
        let mut folders = vec![self.stand.node.storage().join("machines")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).expect("a folder") {
                let path = entry.expect("an entry").path();
                if path.extension().is_some_and(|name| name == "qcow2") {
                    return path;
                }
                if path.is_dir() {
                    folders.push(path);
                }
            }
        }
        panic!("the node has no disk");
    }

    fn asked_about_sizes(&self) -> Vec<String> {
        let mut asked = self.stand.node.calls();
        asked.retain(|op| [MACHINE_PUT, DISK_GROW].contains(&op.as_str()));
        asked
    }
}

#[tokio::test]
async fn another_size_waits_for_the_restart_of_a_running_machine_and_not_of_one_that_is_off() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    site.edits(machine, 4, 1024).await;
    let edited = format!("{ON}, edit done size -");
    let told = "created,started,changed";
    site.comes_to(machine, &format!("{edited} | {told}")).await;
    assert_eq!(site.size(machine).await, format!("4 1024 {DISK_MIB} 2 t"));
    assert_eq!(calls(&site.stand.node, DISK_GROW), 0);

    site.obeys(RESTART, machine).await;
    site.goes_off(machine, DomainReason::Guest);
    let restarted = format!("{edited}, restart done start - | {told},restarted");
    site.comes_to(machine, &restarted).await;
    assert_eq!(site.size(machine).await, format!("4 1024 {DISK_MIB} 2 f"));
    let hypervisor = site.stand.node.hypervisor();
    let described = hypervisor.description(machine.into(), true);
    let described = described.expect("what the machine runs with");
    assert!(described.contains(">4</vcpu>"), "{described}");

    site.edits(machine, 4, 1024).await;
    assert_eq!(site.power(machine).await, restarted);
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    site.edits(machine, 1, 1024).await;
    let edited = format!("{OFF}, edit done size - | created,changed");
    site.comes_to(machine, &edited).await;
    assert_eq!(site.size(machine).await, format!("1 1024 {DISK_MIB} 2 f"));
}

#[tokio::test]
async fn a_disk_grows_after_the_node_has_taken_its_new_size_and_never_gets_smaller() {
    for is_on in [true, false] {
        let site = Site::roomy().await;
        let (machine, made, told) = if is_on {
            (site.seen_running().await, ON, "created,started")
        } else {
            (site.made_powered_off().await, OFF, "created")
        };
        let before = site.power(machine).await;
        for size in [DISK_MIB - 1, DISK_MIB] {
            let size = json!({ "sizeMib": size });
            let reply = site.sizes(Who::A1, GROW, machine, size).await;
            assert_eq!(refused(&reply, "sizeMib").as_deref(), Some(NOT_BIGGER));
        }
        assert_eq!(site.power(machine).await, before);

        site.grows(machine, BIGGER).await;
        let grown = format!("{made}, grow done grow - | {told},changed");
        site.comes_to(machine, &grown).await;
        assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 2 f"));
        let asked = site.asked_about_sizes();
        assert_eq!(asked, [MACHINE_PUT, MACHINE_PUT, DISK_GROW]);
        let grown = site
            .stand
            .node
            .hypervisor()
            .disk_bytes(machine.into(), "vda");
        assert_eq!(grown, is_on.then_some(BIGGER * MIB));
    }
}

#[tokio::test]
async fn only_what_a_machine_gets_more_of_has_to_fit_the_limits_and_the_node() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let a1 = panel.fixtures().accounts.a1;
    let machine = site.made_powered_off().await;
    let other = site.machine("mail", json!({ "start": false })).await;
    site.comes_to(other, &format!("{OFF} | created")).await;

    let much = json!({ "vcpu": 17, "memoryMib": 512 });
    let reply = site.sizes(Who::A1, EDIT, machine, much.clone()).await;
    let refusal = error(&reply);
    assert_eq!(
        (refusal.code, refusal.key.as_str()),
        (ErrorCode::Conflict, NO_ROOM)
    );
    let reply = site.sizes(Who::Admin, EDIT, machine, much).await;
    let key = refused(&reply, "vcpu");
    assert_eq!(key.as_deref(), Some("vm.machine.error.node"));

    limit(panel, a1, VCPU, 1).await;
    let more = json!({ "vcpu": 3, "memoryMib": 512 });
    let reply = site.sizes(Who::A1, EDIT, machine, more).await;
    assert_eq!(error(&reply).key, "vm.machine.error.limit.vcpu");
    assert_eq!(site.size(machine).await, format!("2 512 {DISK_MIB} 1 f"));
    site.edits(machine, 1, 1024).await;
    let edited = format!("{OFF}, edit done size - | created,changed");
    site.comes_to(machine, &edited).await;

    limit(panel, a1, DISK, (DISK_MIB + BIGGER) * MIB).await;
    let bigger = json!({ "sizeMib": BIGGER });
    let (one, two) = tokio::join!(
        site.sizes(Who::A1, GROW, machine, bigger.clone()),
        site.sizes(Who::A1, GROW, other, bigger.clone())
    );
    let refusals: Vec<_> = [&one, &two].into_iter().filter_map(Reply::error).collect();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0].key, "vm.machine.error.limit.disk");
}

#[tokio::test]
async fn a_growth_that_breaks_at_any_call_goes_on_after_a_restart_of_the_panel() {
    for (op, side, step) in [
        (MACHINE_PUT, Break::Before, "size"),
        (MACHINE_PUT, Break::After, "size"),
        (DISK_GROW, Break::Before, "grow"),
        (DISK_GROW, Break::After, "grow"),
    ] {
        let site = Site::roomy().await;
        let machine = site.made_powered_off().await;
        let site = site.made_slow().await;
        site.stand.node.break_at(op, 1, side);
        site.grows(machine, BIGGER).await;
        let waits = format!("{OFF}, grow running {step} - | created");
        site.comes_to(machine, &waits).await;
        assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 2 f"));
        site.is_refused(START, machine, "vm.machine.error.busy.grow")
            .await;

        let site = site.restarted().await;
        site.stand.looked().await;
        let grown = format!("{OFF}, grow done grow - | created,changed");
        site.comes_to(machine, &grown).await;
        assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 2 f"));
    }
}

#[tokio::test]
async fn a_size_the_node_refuses_is_taken_back_on_both_sides() {
    let site = Site::roomy().await;
    let node = &site.stand.node;
    let machine = site.seen_running().await;
    let refused = HypervisorError::Refused("the test refuses a growth".to_owned());
    node.hypervisor()
        .fail_next(HypervisorCall::ResizeDisk, refused, Break::Before);
    site.grows(machine, BIGGER).await;
    let failed = format!("{ON}, grow failed restore host.error.io");
    let told = "created,started,failed";
    site.comes_to(machine, &format!("{failed} | {told}")).await;
    assert_eq!(site.size(machine).await, format!("2 512 {DISK_MIB} 3 f"));
    assert_eq!(
        site.asked_about_sizes(),
        [MACHINE_PUT, MACHINE_PUT, DISK_GROW, DISK_GROW, MACHINE_PUT]
    );
    let why = json!("The server could not finish the operation");
    assert_eq!(site.reasons(Who::A1, machine).await, [why.clone(), why]);

    node.change_policy(|policy| policy["limits"] = json!({ "vcpus": 3 }));
    site.edits(machine, 4, 512).await;
    let failed = format!("{failed}, edit failed restore host.error.policy | {told},failed");
    site.comes_to(machine, &failed).await;
    assert_eq!(site.size(machine).await, format!("2 512 {DISK_MIB} 5 f"));
}

#[tokio::test]
async fn a_disk_that_has_grown_in_spite_of_a_refusal_counts_and_may_be_grown_again() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let file = site.disk_file();
    let grown_past = blank_disk(BIGGER + 1024);
    fs::write(&file, grown_past).expect("a disk of another size");
    site.grows(machine, BIGGER).await;
    let failed = format!("{OFF}, grow failed restore {SHRINK}");
    site.comes_to(machine, &format!("{failed} | created,failed"))
        .await;
    assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 3 f"));

    fs::write(&file, blank_disk(DISK_MIB)).expect("the disk as it was");
    site.grows(machine, BIGGER).await;
    let grown = format!("{failed}, grow done grow - | created,failed,changed");
    site.comes_to(machine, &grown).await;
    assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 4 f"));
    let again = json!({ "sizeMib": BIGGER });
    let reply = site.sizes(Who::A1, GROW, machine, again).await;
    assert_eq!(refused(&reply, "sizeMib").as_deref(), Some(NOT_BIGGER));
}

#[tokio::test]
async fn a_growth_cut_short_by_a_stop_keeps_the_new_size_and_says_why() {
    let site = Site::roomy().await;
    let machine = site.seen_running().await;
    let site = site.made_slow().await;
    site.stand.node.break_at(DISK_GROW, 1, Break::Before);
    site.grows(machine, BIGGER).await;
    let waits = format!("{ON}, grow running grow - | created,started");
    site.comes_to(machine, &waits).await;
    site.obeys(STOP, machine).await;
    let off = "stopped stopped | create done start -, grow done off - | \
               created,started,failed,stopped";
    site.comes_to(machine, off).await;
    assert_eq!(site.size(machine).await, format!("2 512 {BIGGER} 2 f"));
    let reason = format!(
        "SELECT reason FROM vm_machine_event WHERE kind = 'failed' AND machine_id = '{machine}'"
    );
    assert_eq!(site.row(&reason).await, CUT_SHORT);
}

#[tokio::test]
async fn nobody_else_changes_a_machine_and_nobody_does_while_it_is_busy_held_or_half_deleted() {
    let site = Site::roomy().await;
    let panel = &site.stand.panel;
    let machine = site.made_powered_off().await;
    let sizes = [
        (EDIT, json!({ "vcpu": 1, "memoryMib": 512 })),
        (GROW, json!({ "sizeMib": BIGGER })),
    ];
    for who in [Who::A2, Who::Unrelated] {
        let reply = site.asks(who, SIZE, machine).await;
        assert_eq!(error(&reply).code, ErrorCode::NotFound, "{who:?}");
        for (function, size) in &sizes {
            let reply = site.sizes(who, function, machine, size.clone()).await;
            assert_eq!(error(&reply).code, ErrorCode::NotFound, "{who:?}");
        }
    }
    let reply = site.asks(Who::A1, SIZE, machine).await;
    let now = json!({ "id": machine, "vcpu": 2, "memoryMib": 512, "sizeMib": DISK_MIB });
    assert_eq!(*data(&reply), now);

    site.without_work().await;
    site.edits(machine, 1, 512).await;
    let ended = "UPDATE vm_operation SET state = 'done', ended_at = now() WHERE ended_at IS NULL";
    for (change, key) in [
        ("SELECT 1", "vm.machine.error.busy.edit"),
        (
            "UPDATE vm_machine SET hold = TRUE",
            "vm.machine.error.size_held",
        ),
        (
            "UPDATE vm_machine SET want = 'deleted'",
            "vm.machine.error.half_deleted",
        ),
    ] {
        execute(panel, change).await;
        for (function, size) in &sizes {
            let reply = site.sizes(Who::A1, function, machine, size.clone()).await;
            assert_eq!(error(&reply).key, key, "{function}");
        }
        execute(panel, ended).await;
    }
}
