use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Reply, Who, tokio};
use keel_vm_agent::hypervisor::{DomainState, Hypervisor, HypervisorError};
use keel_vm_agent::names::{MACHINE_START, NET_APPLY};
use keel_vm_agent::testing::{Break, FakeHypervisor, HypervisorCall};

use crate::advance::calls;
use crate::create::{Site, error};
use crate::delete::PROTECTED;
use crate::power::{LIST, START, STOP};
use crate::run::RUNNING;
use crate::support::{PATIENCE, data, eventually, execute, rows};
use crate::undo::{GET, held_at, meet_at_the_operation, meet_at_the_protection};

pub const SUSPEND: &str = "keel.account.suspend";
const RESUME: &str = "keel.account.resume";
const DELETE: &str = "keel.account.delete";
const ACCOUNT_DELETING: &str = "keel.account.error.deleting";
const HELD: &str = "vm.machine.error.held";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const SECRETS: &str = "SELECT count(*)::text FROM vm_machine_secret";
const ADDRESSES: &str = "SELECT string_agg(state, ',' ORDER BY state) FROM vm_address";
const ON_HOLD: &str = "SELECT name FROM vm_machine WHERE hold ORDER BY name";

pub fn untold_suspension(account: Id) -> String {
    format!("UPDATE keel_account SET state = 'suspended' WHERE id = '{account}'")
}

impl Site {
    pub async fn switches(&self, function: &str, account: Id) {
        let params = json!({ "id": account });
        let reply = self.stand.panel.call(Who::Admin, function, params).await;
        assert_eq!(data(&reply)["changed"], json!(true), "{function}");
    }

    async fn on_hold(&self, names: &[&str]) {
        let is_so = async || rows(&self.stand.panel, ON_HOLD).await == names;
        eventually(&format!("{names:?} on hold"), is_so).await;
    }

    async fn loses_the_account(&self) {
        data(&self.asks_to_lose_the_account().await);
        self.has_no_account().await;
    }

    async fn asks_to_lose_the_account(&self) -> Reply {
        let account = self.stand.panel.fixtures().accounts.a1;
        let params = json!({ "id": account });
        self.stand.panel.call(Who::Reseller, DELETE, params).await
    }

    async fn is_kept(&self, reply: &Reply) {
        let refusal = error(reply);
        let told = (refusal.code, refusal.key.as_str());
        assert_eq!(told, (ErrorCode::Conflict, PROTECTED));
        assert_eq!(refusal.params["name"], json!("web"));
        let account = self.stand.panel.fixtures().accounts.a1;
        let state = format!("SELECT state FROM keel_account WHERE id = '{account}'");
        assert_eq!(self.row(&state).await, "active");
    }

    async fn has_no_account(&self) {
        let account = self.stand.panel.fixtures().accounts.a1;
        let left = format!("SELECT id FROM keel_account WHERE id = '{account}'");
        let is_gone = async || rows(&self.stand.panel, &left).await.is_empty();
        eventually("the end of the account", is_gone).await;
    }

    async fn is_out_of_service(&self, machine: Id) {
        for who in [Who::A1, Who::Admin] {
            let reply = self.asks(who, START, machine).await;
            let refusal = error(&reply);
            assert_eq!(
                (refusal.code, refusal.key.as_str()),
                (ErrorCode::Conflict, OUT_OF_SERVICE)
            );
        }
    }
}

#[tokio::test]
async fn the_machines_at_or_below_a_suspended_account_go_off_and_start_by_hand_once_all_is_back() {
    let site = Site::roomy().await;
    let accounts = site.stand.panel.fixtures().accounts.clone();
    let machine = site.machine("web", json!({})).await;
    site.becomes(machine, RUNNING).await;
    let banned = site.machine("banned", json!({ "start": false })).await;
    let banned_off = "stopped stopped | create done net - | created";
    site.comes_to(banned, banned_off).await;
    let ban = format!("UPDATE vm_machine SET hold = TRUE WHERE id = '{banned}'");
    execute(&site.stand.panel, &ban).await;
    let own = json!({ "name": "own", "memoryMib": 512, "pool6": null });
    let own = site.create(Who::Admin, own).await;
    let own = data(&own)["id"].as_str().expect("the id of a machine");
    let own: Id = own.parse().expect("an id");
    site.becomes(own, RUNNING).await;

    site.switches(SUSPEND, accounts.reseller).await;
    let off = "stopped stopped | create done start -, stop done off - | \
               created,started,suspended,stopped";
    site.comes_to(machine, off).await;
    site.on_hold(&["banned", "web"]).await;
    assert!(!site.is_on(machine));
    assert!(site.is_on(own));
    site.is_out_of_service(machine).await;

    site.switches(SUSPEND, accounts.a1).await;
    site.switches(RESUME, accounts.reseller).await;
    site.is_out_of_service(machine).await;
    site.on_hold(&["banned", "web"]).await;

    site.switches(RESUME, accounts.a1).await;
    site.on_hold(&["banned"]).await;
    site.stand.looked().await;
    assert_eq!(site.power(machine).await, format!("{off},released"));
    assert_eq!(site.power(banned).await, banned_off);
    site.is_refused(START, banned, HELD).await;
    site.obeys(START, machine).await;
    let on = "running running | create done start -, stop done off -, start done start - | \
              created,started,suspended,stopped,released,started";
    site.comes_to(machine, on).await;
}

#[tokio::test]
async fn a_machine_whose_account_is_suspended_while_it_is_made_or_started_ends_off_and_whole() {
    for (call, end) in [
        (
            HypervisorCall::Domain,
            "create done net - | created,suspended",
        ),
        (
            HypervisorCall::Start,
            "create done off - | created,suspended,started,stopped",
        ),
    ] {
        let site = Site::roomy().await;
        let mut held = held_at(site.stand.node.hypervisor(), call);
        let machine = site.machine("web", json!({})).await;
        held.is_reached().await;
        site.switches(SUSPEND, site.stand.panel.fixtures().accounts.a1)
            .await;
        site.on_hold(&["web"]).await;
        held.let_go();
        site.comes_to(machine, &format!("stopped stopped | {end}"))
            .await;
        let found = site.stand.node.hypervisor().domain(machine.into());
        let state = found.map(|domain| domain.state);
        assert_ne!(state, Ok(DomainState::Running));
    }

    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Start);
    site.obeys(START, machine).await;
    held.is_reached().await;
    site.switches(SUSPEND, site.stand.panel.fixtures().accounts.a1)
        .await;
    site.on_hold(&["web"]).await;
    held.let_go();
    let off = "stopped stopped | create done net -, start done off - | \
               created,suspended,started,stopped";
    site.comes_to(machine, off).await;
    assert!(!site.is_on(machine));
}

#[tokio::test]
async fn an_account_goes_while_the_node_is_silent_and_its_machines_go_when_the_node_is_back() {
    let site = Site::roomy().await;
    let machine = site.made_and_started().await;
    let node = Arc::clone(&site.stand.node);
    let act = move |_: &FakeHypervisor| node.unplug();
    let hypervisor = site.stand.node.hypervisor();
    hypervisor.before_call(HypervisorCall::Domain, 1, act);
    let half = site.machine("half", json!({})).await;
    site.comes_to(half, "creating running | create running net - | created")
        .await;

    site.loses_the_account().await;
    let waits = "running deleted | create done start -, delete running stop - | created,started";
    site.comes_to(machine, waits).await;
    let goes_back = "creating deleted | create running trash - | created";
    site.comes_to(half, goes_back).await;
    assert_eq!(site.row(SECRETS).await, "0");
    assert_eq!(site.row(ADDRESSES).await, "bound,reserved");
    let list = site.stand.panel.call(Who::Admin, LIST, json!({})).await;
    let listed = data(&list)["data"].as_array().expect("machines");
    assert!(listed.iter().all(|row| row["ownerGone"] == json!(true)));
    for state in ["running", "stopped", "suspended", "unknown", "error"] {
        for action in ["start", "shutdown", "restart", "stop", "delete"] {
            let mut row = listed[0].clone();
            row["state"] = json!(state);
            row["operation"] = Value::Null;
            assert!(!site.is_offered(action, LIST, &row), "{action} {state}");
        }
    }
    let card = site.asks(Who::Admin, GET, machine).await;
    assert_eq!(error(&card).code, ErrorCode::NotFound);
    let listed: BTreeSet<&str> = listed
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(listed, BTreeSet::from(["half", "web"]));

    site.stand.node.plug();
    let end = "create done start -, delete done drop - | created,started,deleted";
    site.comes_to(machine, &format!("stopped deleted | {end}"))
        .await;
    let end = "stopped deleted | create cancelled drop - | created,deleted";
    site.comes_to(half, end).await;
    assert_eq!(site.row(ADDRESSES).await, "resting,resting");
    for gone in [machine, half] {
        site.is_off_the_node(gone);
    }
    site.only_the_trash_is_left(2, 1).await;
}

#[tokio::test]
async fn a_machine_that_is_busy_when_its_account_is_deleted_ends_that_first_and_is_deleted_then() {
    let begins = "create done start -";
    for (function, call, is_refused, end) in [
        (
            None,
            HypervisorCall::Start,
            false,
            "create done off -, delete done drop - | created,started,stopped,deleted".to_owned(),
        ),
        (
            Some(START),
            HypervisorCall::Start,
            false,
            "create done net -, start done off -, delete done drop - | \
             created,started,stopped,deleted"
                .to_owned(),
        ),
        (
            Some(STOP),
            HypervisorCall::Destroy,
            false,
            format!(
                "{begins}, stop done off -, delete done drop - | created,started,stopped,deleted"
            ),
        ),
        (
            Some(STOP),
            HypervisorCall::Destroy,
            true,
            format!(
                "{begins}, stop failed off host.error.io, delete done drop - | \
                 created,started,failed,deleted"
            ),
        ),
    ] {
        let site = Site::roomy().await;
        let hypervisor = site.stand.node.hypervisor();
        let made = match function {
            None => None,
            Some(START) => Some(site.made_powered_off().await),
            Some(_) => Some(site.made_and_started().await),
        };
        if is_refused {
            let refused = HypervisorError::Refused("the power stays on".to_owned());
            hypervisor.fail_next(call, refused, Break::Before);
        }
        let mut held = held_at(hypervisor, call);
        let machine = match (made, function) {
            (Some(machine), Some(function)) => {
                site.obeys(function, machine).await;
                machine
            }
            _ => site.machine("web", json!({})).await,
        };
        held.is_reached().await;
        site.loses_the_account().await;
        held.let_go();
        site.comes_to(machine, &format!("stopped deleted | {end}"))
            .await;
        assert_eq!(site.row(ADDRESSES).await, "resting");
        assert_eq!(site.row(SECRETS).await, "0");
        site.is_off_the_node(machine);
        site.only_the_trash_is_left(1, 1).await;
    }
}

#[tokio::test]
async fn a_creation_the_node_does_not_take_back_is_followed_by_one_deletion_and_no_more() {
    let kept = "create failed stop vm.machine.error.epoch";
    for (refusals, end) in [
        (
            3,
            format!("stopped deleted | {kept}, delete done drop - | created,failed,deleted"),
        ),
        (
            6,
            format!(
                "error deleted | {kept}, delete failed stop vm.machine.error.still_on | \
                 created,failed,failed"
            ),
        ),
    ] {
        let site = Site::roomy().await;
        let hypervisor = site.stand.node.hypervisor();
        site.refuses_the_rules_once_it_started();
        for _ in 0..refusals {
            let refused = HypervisorError::Refused("the power stays on".to_owned());
            hypervisor.fail_next(HypervisorCall::Destroy, refused, Break::Before);
        }
        let mut held = held_at(hypervisor, HypervisorCall::Destroy);
        let machine = site.machine("web", json!({})).await;
        held.is_reached().await;
        site.loses_the_account().await;
        held.let_go();
        site.comes_to(machine, &end).await;
        site.stand.looked().await;
        assert_eq!(site.power(machine).await, end);
        if refusals == 3 {
            assert_eq!(site.row(ADDRESSES).await, "resting");
            site.is_off_the_node(machine);
            site.only_the_trash_is_left(1, 1).await;
        }
    }

    let site = Site::roomy().await;
    let node = Arc::clone(&site.stand.node);
    let act = move |_: &FakeHypervisor| node.unplug();
    let hypervisor = site.stand.node.hypervisor();
    hypervisor.before_call(HypervisorCall::Domain, 1, act);
    let machine = site.machine("web", json!({})).await;
    site.comes_to(machine, "creating running | create running net - | created")
        .await;
    site.loses_the_account().await;
    let goes_back = "creating deleted | create running trash - | created";
    site.comes_to(machine, goes_back).await;
    for _ in 0..3 {
        let failed = HypervisorError::Refused("the disk of the node fails".to_owned());
        hypervisor.fail_next(HypervisorCall::Domain, failed, Break::Before);
    }
    site.stand.node.plug();
    let end = "stopped deleted | create failed trash host.error.io, delete done drop - | \
               created,failed,deleted";
    site.comes_to(machine, end).await;
    assert_eq!(site.row(ADDRESSES).await, "resting");
    site.is_off_the_node(machine);
    site.only_the_trash_is_left(1, 1).await;
}

#[tokio::test]
async fn a_machine_whose_account_goes_right_before_its_first_start_is_whole_and_never_runs() {
    for (who, function, end, address) in [
        (
            Who::Admin,
            SUSPEND,
            "stopped stopped | create done off - | created,suspended,stopped",
            "bound",
        ),
        (
            Who::Reseller,
            DELETE,
            "stopped deleted | create done off -, delete done drop - | created,stopped,deleted",
            "resting",
        ),
    ] {
        let site = Site::roomy().await;
        let panel = &site.stand.panel;
        let mut held = held_at(site.stand.node.hypervisor(), HypervisorCall::Domain);
        let machine = site.machine("web", json!({})).await;
        held.is_reached().await;
        let params = json!({ "id": panel.fixtures().accounts.a1 });
        let call = panel.call(who, function, params);
        let reply = meet_at_the_operation(panel, &held, false, call).await;
        data(&reply);
        site.comes_to(machine, end).await;
        assert_eq!(calls(&site.stand.node, MACHINE_START), 0, "{function}");
        assert_eq!(site.row(ADDRESSES).await, address);
        assert_eq!(site.row(SECRETS).await, "0");
        if function == DELETE {
            site.has_no_account().await;
            site.is_off_the_node(machine);
            site.only_the_trash_is_left(1, 1).await;
        }
    }

    let site = Site::roomy().await.made_slow().await;
    site.stand.node.break_at(NET_APPLY, 2, Break::Before);
    let machine = site.machine("web", json!({})).await;
    let waits = "unknown running | create running start - | created";
    site.comes_to(machine, waits).await;
    let account = site.stand.panel.fixtures().accounts.a1;
    execute(&site.stand.panel, &untold_suspension(account)).await;
    let site = site.restarted().await;
    let end = "stopped stopped | create done off - | created,stopped";
    site.comes_to(machine, end).await;
    assert_eq!(calls(&site.stand.node, MACHINE_START), 0);
    assert_eq!(site.row(ADDRESSES).await, "bound");
    assert_eq!(site.row(SECRETS).await, "0");
}

#[tokio::test]
async fn a_creation_the_node_has_not_heard_of_goes_with_its_account_at_once() {
    let site = Site::roomy().await;
    site.without_work().await;
    let machine = site.machine("web", json!({})).await;
    site.loses_the_account().await;
    let end = "stopped deleted | create cancelled - - | created,deleted";
    assert_eq!(site.power(machine).await, end);
    assert_eq!(site.row(ADDRESSES).await, "resting");
    assert_eq!(site.row(SECRETS).await, "0");
    site.nothing_is_left(1).await;
}

#[tokio::test]
async fn a_protected_machine_keeps_its_account_and_a_suspended_account_is_deleted_as_any_other() {
    let site = Site::roomy().await;
    let account = site.stand.panel.fixtures().accounts.a1;
    let machine = site.made_powered_off().await;
    site.is_protected(Who::A1, machine, "on").await;
    let before = site.power(machine).await;
    site.is_kept(&site.asks_to_lose_the_account().await).await;
    assert_eq!(site.power(machine).await, before);

    site.is_protected(Who::A1, machine, "off").await;
    site.switches(SUSPEND, account).await;
    let off = "create done net -, stop done off -";
    let kept = format!("stopped stopped | {off} | created,suspended,stopped");
    site.comes_to(machine, &kept).await;
    site.loses_the_account().await;
    let end =
        format!("stopped deleted | {off}, delete done drop - | created,suspended,stopped,deleted");
    site.comes_to(machine, &end).await;
    site.is_off_the_node(machine);
}

#[tokio::test]
async fn of_a_protection_and_a_deletion_of_the_account_that_meet_the_first_one_wins() {
    for is_deletion_first in [true, false] {
        let site = Site::roomy().await;
        let panel = &site.stand.panel;
        let account = panel.fixtures().accounts.a1;
        let machine = site.made_powered_off().await;
        let deletion = site.asks_to_lose_the_account();
        let protection = site.protects(Who::A1, machine, "on");
        if is_deletion_first {
            let (deleted, refused) =
                meet_at_the_protection(panel, account, deletion, protection).await;
            data(&deleted);
            let refusal = error(&refused);
            let told = (refusal.code, refusal.key.as_str());
            assert_eq!(told, (ErrorCode::Conflict, ACCOUNT_DELETING));
            site.has_no_account().await;
        } else {
            let (protected, refused) =
                meet_at_the_protection(panel, account, protection, deletion).await;
            assert!(protected.error().is_none(), "{:?}", protected.error());
            site.is_kept(&refused).await;
        }
    }
}

#[tokio::test]
async fn the_deletion_of_an_account_is_accepted_while_something_else_holds_its_machines() {
    let site = Site::roomy().await;
    let machine = site.made_powered_off().await;
    let holder = site.stand.panel.db().begin().await;
    let holder = holder.expect("a transaction");
    let lock = format!("SELECT id FROM vm_machine WHERE id = '{machine}' FOR UPDATE");
    holder.execute_unprepared(&lock).await.expect("the lock");
    let asked = tokio::time::timeout(PATIENCE, site.asks_to_lose_the_account()).await;
    data(&asked.expect("an answer that waits for no machine"));
    holder.commit().await.expect("the end of the lock");
    site.has_no_account().await;
}
