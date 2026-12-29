use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use keel_vm_agent::facts::BridgeFacts;
use keel_vm_agent::testing::FakeNode;
use keel_vm_networks::api::Networks;

use crate::support::{online, problems, vm, without_agent};

const MAIN: &str = "00000000000000000000000001";
const WAIT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(10);
const WAITING: &str = "SELECT count(*) AS count FROM pg_stat_activity \
    WHERE datname = current_database() AND wait_event_type = 'Lock' \
    AND query LIKE '%vm_network%'";

async fn booted() -> Harness {
    without_agent().boot().await
}

async fn create(harness: &Harness, changes: Value) -> Reply {
    let mut params = json!({
        "cluster": MAIN,
        "name": "public",
        "bridge": "br0",
        "vlan": 120,
        "audience": "everyone",
    });
    for (field, value) in changes.as_object().expect("changes by field") {
        params[field] = value.clone();
    }
    harness.call(Who::Admin, "vm.network.create", params).await
}

fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("an answer was expected, got {:?}", reply.error()))
}

fn id(reply: &Reply) -> Id {
    data(reply)["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("the id of a network")
}

fn refused(reply: &Reply, path: &str) -> Option<String> {
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, path, "{error:?}");
    error.fields[0].key.clone()
}

fn networks(harness: &Harness) -> Arc<dyn Networks> {
    harness
        .registry()
        .services()
        .get::<dyn Networks>()
        .expect("the network module provides the networks")
}

async fn transaction(harness: &Harness) -> Db {
    Db::from_transaction(harness.db().begin().await.expect("a transaction"))
}

async fn commit(db: Db) {
    db.into_transaction()
        .expect("nobody else holds the transaction")
        .expect("a transaction")
        .commit()
        .await
        .expect("the transaction is committed");
}

async fn waiting(harness: &Harness, sessions: i64) {
    tokio::time::timeout(WAIT, async {
        loop {
            let row = harness
                .db()
                .query_one(Statement::from_string(DbBackend::Postgres, WAITING))
                .await
                .expect("the sessions of the database")
                .expect("a count");
            if row.try_get::<i64>("", "count").expect("a number") >= sessions {
                break;
            }
            tokio::time::sleep(PAUSE).await;
        }
    })
    .await
    .expect("the sessions wait for a lock");
}

async fn show_only_to(harness: &Harness, network: Id, account: Id) -> Reply {
    harness
        .call(
            Who::Admin,
            "vm.network.edit",
            json!({ "id": network, "name": "public", "audience": "accounts", "accounts": [account] }),
        )
        .await
}

async fn sees(harness: &Harness, account: Id, network: Id) -> bool {
    let db = Db::from_connection(harness.db().clone());
    let networks = networks(harness);
    let listed = networks
        .usable_by(&db, &account)
        .await
        .expect("the networks of an account")
        .iter()
        .any(|usable| usable.id == network);
    let direct = networks
        .one_usable_by(&db, &network, &account)
        .await
        .expect("one network of an account");
    assert_eq!(listed, direct.is_some(), "the two answers agree");
    listed
}

#[tokio::test]
async fn a_network_is_created_and_read() {
    let harness = booted().await;
    data(&create(&harness, json!({})).await);
    let reply = harness.call(Who::Admin, "vm.network.list", json!({})).await;
    let rows = data(&reply)["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["vlan"], json!(120));
    assert_eq!(rows[0]["clusterName"], json!("main"));
    assert_eq!(rows[0]["state"], json!("silent"));
}

#[tokio::test]
async fn the_options_a_form_holds_a_value_of_find_it_by_its_id_and_by_its_name() {
    let harness = booted().await;
    let network = id(&create(&harness, json!({})).await);
    data(&create(&harness, json!({ "name": "other", "bridge": "br1" })).await);
    for (function, held, name) in [
        ("vm.network.options", network.to_string(), "public"),
        ("vm.node.cluster.options", MAIN.to_owned(), "main"),
    ] {
        for search in [held.as_str(), name] {
            let reply = harness
                .call(Who::Admin, function, json!({ "search": search }))
                .await;
            let found: Vec<Value> = data(&reply)["data"]
                .as_array()
                .expect("choices")
                .iter()
                .map(|choice| json!([choice["value"], choice["label"]]))
                .collect();
            assert_eq!(found, [json!([held, name])], "{function} {search}");
        }
    }
}

#[tokio::test]
async fn an_edit_keeps_the_cluster_the_bridge_and_the_vlan_of_a_network() {
    let harness = booted().await;
    let network = id(&create(&harness, json!({})).await);
    let edit = async |changes: Value| {
        let mut params = json!({ "id": network, "name": "public", "audience": "everyone" });
        for (field, value) in changes.as_object().expect("changes by field") {
            params[field] = value.clone();
        }
        harness.call(Who::Admin, "vm.network.edit", params).await
    };
    for (field, value) in [
        ("cluster", json!(Id::generate())),
        ("bridge", json!("br1")),
        ("vlan", json!(121)),
        ("vlan", Value::Null),
    ] {
        let reply = edit(json!({ field: value })).await;
        assert_eq!(
            refused(&reply, field).as_deref(),
            Some("vm.network.error.fixed")
        );
    }
    data(&edit(json!({ "cluster": MAIN, "bridge": "br0", "vlan": 120 })).await);
}

#[tokio::test]
async fn a_form_wants_the_accounts_exactly_when_it_shows_them() {
    let harness = booted().await;
    for name in [
        "vm.network.create",
        "vm.network.edit",
        "vm.address.pool.create",
        "vm.address.pool.edit",
        "vm.image.add",
        "vm.image.edit",
    ] {
        let function = harness.registry().function(name).expect("a function");
        let ui = function.descriptor().ui.as_ref().expect("a form");
        let accounts = &ui.fields["accounts"];
        assert!(accounts.show_if.is_some(), "{name}");
        assert_eq!(accounts.required_if, accounts.show_if, "{name}");
    }
}

#[tokio::test]
async fn one_bridge_with_one_vlan_is_one_network_and_without_a_vlan_too() {
    let harness = booted().await;
    data(&create(&harness, json!({})).await);
    let repeated = create(&harness, json!({ "name": "other" })).await;
    assert_eq!(
        refused(&repeated, "bridge").as_deref(),
        Some("vm.network.error.bridge")
    );
    let plain = json!({ "name": "plain", "bridge": "br1", "vlan": null });
    data(&create(&harness, plain).await);
    let second = json!({ "name": "second", "bridge": "br1", "vlan": null });
    assert_eq!(
        refused(&create(&harness, second).await, "bridge").as_deref(),
        Some("vm.network.error.bridge")
    );
}

#[tokio::test]
async fn a_name_is_taken_once_in_a_cluster_on_create_and_on_edit() {
    let harness = booted().await;
    data(&create(&harness, json!({})).await);
    let repeated = create(&harness, json!({ "bridge": "br1" })).await;
    assert_eq!(
        refused(&repeated, "name").as_deref(),
        Some("vm.network.error.name")
    );
    let other = id(&create(&harness, json!({ "name": "other", "bridge": "br1" })).await);
    let renamed = harness
        .call(
            Who::Admin,
            "vm.network.edit",
            json!({ "id": other, "name": "public", "audience": "everyone" }),
        )
        .await;
    assert_eq!(
        refused(&renamed, "name").as_deref(),
        Some("vm.network.error.name")
    );
}

#[tokio::test]
async fn unfit_values_are_refused_on_their_fields() {
    let harness = booted().await;
    let missing = Id::generate();
    for (field, value) in [
        ("vlan", json!(0)),
        ("vlan", json!(4095)),
        ("bridge", json!("br0;x")),
        ("bridge", json!("br0\n")),
        ("name", json!("Public")),
        ("cluster", json!(missing)),
    ] {
        refused(&create(&harness, json!({ field: value })).await, field);
    }
    for accounts in [json!([]), json!([missing])] {
        let chosen = json!({ "audience": "accounts", "accounts": accounts });
        refused(&create(&harness, chosen).await, "accounts");
    }
}

#[tokio::test]
async fn a_network_of_a_reseller_is_seen_by_its_customers_and_nobody_else() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(
        &harness,
        json!({ "audience": "accounts", "accounts": [accounts.reseller] }),
    )
    .await);
    assert!(sees(&harness, accounts.reseller, network).await);
    assert!(sees(&harness, accounts.a1, network).await);
    assert!(!sees(&harness, accounts.unrelated, network).await);
    assert!(!sees(&harness, accounts.root, network).await);
}

#[tokio::test]
async fn a_network_of_a_customer_is_not_seen_by_its_reseller() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(
        &harness,
        json!({ "audience": "accounts", "accounts": [accounts.a1] }),
    )
    .await);
    assert!(sees(&harness, accounts.a1, network).await);
    assert!(!sees(&harness, accounts.reseller, network).await);
}

#[tokio::test]
async fn a_network_taken_in_a_transaction_is_not_hidden_before_it_ends() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(
        &harness,
        json!({ "audience": "accounts", "accounts": [accounts.a1] }),
    )
    .await);
    let machine = transaction(&harness).await;
    let taken = networks(&harness)
        .one_usable_by(&machine, &network, &accounts.a1)
        .await
        .expect("the network of the machine");
    assert!(taken.is_some());

    let hide = show_only_to(&harness, network, accounts.unrelated);
    tokio::pin!(hide);
    tokio::select! {
        reply = &mut hide => panic!("the edit did not wait: {:?}", reply.error()),
        () = waiting(&harness, 1) => {}
    }
    assert!(sees(&harness, accounts.a1, network).await);
    commit(machine).await;
    data(&hide.await);
    assert!(!sees(&harness, accounts.a1, network).await);
}

#[tokio::test]
async fn a_transaction_that_waited_for_an_edit_sees_what_the_edit_left() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(
        &harness,
        json!({ "audience": "accounts", "accounts": [accounts.a1] }),
    )
    .await);
    let gate = transaction(&harness).await;
    gate.execute_unprepared(&format!(
        "SELECT 1 FROM keel_account WHERE id = '{}' FOR UPDATE",
        accounts.unrelated
    ))
    .await
    .expect("the edit is held at its new account");
    let machine = transaction(&harness).await;
    let networks = networks(&harness);

    let hide = show_only_to(&harness, network, accounts.unrelated);
    tokio::pin!(hide);
    tokio::select! {
        reply = &mut hide => panic!("the edit did not wait: {:?}", reply.error()),
        () = waiting(&harness, 1) => {}
    }
    let take = networks.one_usable_by(&machine, &network, &accounts.a1);
    tokio::pin!(take);
    tokio::select! {
        taken = &mut take => panic!("the machine did not wait: {taken:?}"),
        () = waiting(&harness, 2) => {}
    }
    commit(gate).await;
    let (reply, taken) = tokio::join!(hide, take);
    data(&reply);
    assert_eq!(taken.expect("an answer"), None);
}

#[tokio::test]
async fn a_network_for_administrators_is_seen_by_the_root_account_alone() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(&harness, json!({ "audience": "admins" })).await);
    assert!(sees(&harness, accounts.root, network).await);
    assert!(!sees(&harness, accounts.reseller, network).await);
    assert!(!sees(&harness, accounts.a1, network).await);
}

#[tokio::test]
async fn an_edit_forgets_the_accounts_a_network_was_shown_to() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let network = id(&create(
        &harness,
        json!({ "audience": "accounts", "accounts": [accounts.a1] }),
    )
    .await);
    assert!(sees(&harness, accounts.a1, network).await);
    let hidden = harness
        .call(
            Who::Admin,
            "vm.network.edit",
            json!({ "id": network, "name": "public", "audience": "admins", "accounts": [accounts.a1] }),
        )
        .await;
    data(&hidden);
    assert!(!sees(&harness, accounts.a1, network).await);
    let read = harness
        .call(Who::Admin, "vm.network.get", json!({ "id": network }))
        .await;
    assert_eq!(data(&read)["accounts"], json!([]));
}

#[tokio::test]
async fn an_edit_that_names_no_accounts_keeps_the_ones_a_network_is_shown_to() {
    let harness = booted().await;
    let accounts = harness.fixtures().accounts.clone();
    let chosen = json!({ "audience": "accounts", "accounts": [accounts.a1] });
    let id = id(&create(&harness, chosen).await);
    let edit = async |changes: Value| {
        let mut params = json!({ "id": id, "name": "public", "audience": "accounts" });
        for (field, value) in changes.as_object().expect("changes by field") {
            params[field] = value.clone();
        }
        harness.call(Who::Admin, "vm.network.edit", params).await
    };
    let shown = async || {
        let read = harness
            .call(Who::Admin, "vm.network.get", json!({ "id": id }))
            .await;
        data(&read)["accounts"].clone()
    };
    data(&edit(json!({})).await);
    assert_eq!(shown().await, json!([accounts.a1]));
    let refusal = Some("vm.network.error.no_accounts");
    let nobody = edit(json!({ "accounts": [] })).await;
    assert_eq!(refused(&nobody, "accounts").as_deref(), refusal);
    assert_eq!(shown().await, json!([accounts.a1]));
    data(&edit(json!({ "audience": "admins" })).await);
    assert_eq!(shown().await, json!([]));
    assert_eq!(
        refused(&edit(json!({})).await, "accounts").as_deref(),
        refusal
    );
}

#[tokio::test]
async fn an_account_that_does_not_exist_sees_no_network() {
    let harness = booted().await;
    let network = id(&create(&harness, json!({})).await);
    assert!(sees(&harness, harness.fixtures().accounts.unrelated, network).await);
    assert!(!sees(&harness, Id::generate(), network).await);
}

#[tokio::test]
async fn a_network_in_use_is_not_deleted() {
    let harness = booted().await;
    let network = id(&create(&harness, json!({})).await);
    harness
        .db()
        .execute_unprepared(&format!(
            "CREATE TABLE holder (network_id TEXT NOT NULL REFERENCES vm_network(id)); \
             INSERT INTO holder VALUES ('{network}')"
        ))
        .await
        .expect("a row that holds the network");
    let reply = harness
        .call(Who::Admin, "vm.network.delete", json!({ "ids": [network] }))
        .await;
    let error = reply.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    assert_eq!(error.key, "vm.network.error.in_use");
    harness
        .db()
        .execute_unprepared("DROP TABLE holder")
        .await
        .expect("the network is released");
    let released = harness
        .call(Who::Admin, "vm.network.delete", json!({ "ids": [network] }))
        .await;
    assert_eq!(data(&released)["deleted"], json!(1));
}

#[tokio::test]
async fn a_customer_and_a_reseller_do_not_open_the_networks() {
    let harness = booted().await;
    let network = id(&create(&harness, json!({})).await);
    let edit = json!({ "id": network, "name": "mine", "audience": "everyone" });
    for who in [Who::A1, Who::Reseller] {
        for (function, params) in [
            ("vm.network.list", json!({})),
            ("vm.network.edit", edit.clone()),
        ] {
            let reply = harness.call(who, function, params).await;
            assert_eq!(
                reply.error().map(|error| error.code),
                Some(ErrorCode::Forbidden),
                "{who:?} {function}"
            );
        }
    }
}

#[tokio::test]
async fn a_check_asks_the_nodes_and_names_those_that_do_not_carry_the_network() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let granted = id(&create(&harness, json!({})).await);
    let other = id(&create(&harness, json!({ "name": "other", "vlan": 121 })).await);
    let check = async |network: Id| {
        let reply = harness
            .call(Who::Admin, "vm.network.check", json!({ "id": network }))
            .await;
        let report = data(&reply).as_object().expect("a report").clone();
        let named = report
            .into_iter()
            .filter(|(_, nodes)| *nodes == json!(["node-1"]));
        named.map(|(verdict, _)| verdict).collect::<Vec<_>>()
    };
    let states = async || {
        let reply = harness.call(Who::Admin, "vm.network.list", json!({})).await;
        data(&reply)["data"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| json!([row["name"], row["state"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(check(granted).await, ["ready"]);
    assert_eq!(check(other).await, ["refused"]);
    assert_eq!(
        states().await,
        [json!(["other", "absent"]), json!(["public", "ready"])]
    );
    let change = |change: fn(&mut BridgeFacts)| {
        node.facts()
            .change(|facts| change(facts.bridges.get_mut("br0").expect("the bridge")));
    };
    change(|bridge| bridge.vlan_filtering = false);
    assert_eq!(check(granted).await, ["unfiltered"]);
    assert!(problems(&harness).await.is_empty());
    change(|bridge| bridge.present = false);
    assert_eq!(check(other).await, ["missing", "refused"]);
    assert_eq!(
        problems(&harness).await,
        [
            "vm.network.missing critical other",
            "vm.network.missing critical public"
        ]
    );
    node.unplug();
    for _ in 0..3 {
        assert_eq!(check(granted).await, ["silent"]);
    }
    assert_eq!(
        states().await,
        [json!(["other", "silent"]), json!(["public", "silent"])]
    );
}

#[tokio::test]
async fn a_bridge_whose_ports_begin_in_another_vlan_is_named_with_the_command_that_mends_it() {
    let node = FakeNode::new();
    let harness = vm(&node).await;
    online(&harness).await;
    let tagged = id(&create(&harness, json!({})).await);
    let flat = id(&create(&harness, json!({ "name": "flat", "vlan": null })).await);
    node.facts().change(|facts| {
        let bridge = facts.bridges.get_mut("br0").expect("the bridge");
        bridge.default_vlan = Some(10);
    });
    let asked = async |function: &str, id: &str| {
        let reply = harness
            .call(Who::Admin, function, json!({ "id": id }))
            .await;
        data(&reply).clone()
    };
    let report = asked("vm.network.check", &tagged.to_string()).await;
    assert_eq!(report["state"], json!("absent"));
    assert_eq!(report["defaultVlan"], json!(["node-1"]));
    assert_eq!(
        report["advice"],
        json!(
            "Let the ports of the bridge br0 on node-1 begin in VLAN 1: \
             ip link set br0 type bridge vlan_default_pvid 1"
        )
    );
    let report = asked("vm.network.check", &flat.to_string()).await;
    assert_eq!(report["state"], json!("ready"));
    let screen = asked("vm.node.get", MAIN).await;
    let shown = "br0: present, ports begin in VLAN 10 and not in 1 \
        (ip link set br0 type bridge vlan_default_pvid 1), untagged, VLAN 120";
    assert_eq!(screen["bridges"], json!([shown]));
}
