use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Who, tokio};
use keel_vm_agent::testing::HypervisorCall;

use crate::create::{Site, error};
use crate::power::START;
use crate::run::RUNNING;
use crate::support::{data, eventually, execute, rows};
use crate::undo::held_at;

const SUSPEND: &str = "keel.account.suspend";
const RESUME: &str = "keel.account.resume";
const HELD: &str = "vm.machine.error.held";
const OUT_OF_SERVICE: &str = "vm.machine.error.out_of_service";
const ON_HOLD: &str = "SELECT name FROM vm_machine WHERE hold ORDER BY name";

pub fn untold_suspension(account: Id) -> String {
    format!("UPDATE keel_account SET state = 'suspended' WHERE id = '{account}'")
}

impl Site {
    async fn switches(&self, function: &str, account: Id) {
        let params = json!({ "id": account });
        let reply = self.stand.panel.call(Who::Admin, function, params).await;
        assert_eq!(data(&reply)["changed"], json!(true), "{function}");
    }

    async fn on_hold(&self, names: &[&str]) {
        let is_so = async || rows(&self.stand.panel, ON_HOLD).await == names;
        eventually(&format!("{names:?} on hold"), is_so).await;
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
    site.comes_to(banned, "stopped stopped | create done net - | created")
        .await;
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
    let banned_off = "stopped stopped | create done net -, stop done off - | created,stopped";
    site.comes_to(banned, banned_off).await;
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
        assert!(!site.is_on(machine));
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
