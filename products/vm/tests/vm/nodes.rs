use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::without_agent;

const MAIN: &str = "00000000000000000000000001";

async fn booted() -> Harness {
    without_agent().boot().await
}

fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("an answer was expected, got {:?}", reply.error()))
}

#[tokio::test]
async fn an_installation_starts_with_one_cluster_and_one_node() {
    let harness = booted().await;
    let reply = harness.call(Who::Admin, "vm.node.list", json!({})).await;
    let rows = data(&reply)["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], json!("node-1"));
    assert_eq!(rows[0]["state"], json!("unknown"));
    assert_eq!(rows[0]["clusterName"], json!("main"));
    assert!(rows[0].get("probe").is_none(), "{rows:?}");
}

#[tokio::test]
async fn a_customer_and_a_reseller_do_not_see_the_nodes() {
    let harness = booted().await;
    for (function, params) in [
        ("vm.node.list", json!({})),
        ("vm.node.get", json!({ "id": MAIN })),
        ("vm.node.check", json!({ "id": MAIN })),
        ("vm.node.storage.list", json!({})),
        ("vm.node.storage.offered", json!({})),
        (
            "vm.node.storage.create",
            json!({ "cluster": MAIN, "name": "local" }),
        ),
        ("vm.node.storage.delete", json!({ "ids": [MAIN] })),
        ("vm.network.check", json!({ "id": MAIN })),
    ] {
        for who in [Who::A1, Who::Reseller] {
            let reply = harness.call(who, function, params.clone()).await;
            assert_eq!(
                reply.error().map(|error| error.code),
                Some(ErrorCode::Forbidden),
                "{who:?} {function}"
            );
        }
    }
}

#[tokio::test]
async fn a_cluster_is_edited_and_its_name_stays_unique() {
    let harness = booted().await;
    harness
        .db()
        .execute_unprepared(
            "INSERT INTO vm_node_cluster (id, name, created_at, updated_at) \
             VALUES ('00000000000000000000000002', 'spare', now(), now())",
        )
        .await
        .expect("a second cluster");

    let taken = harness
        .call(
            Who::Admin,
            "vm.node.cluster.edit",
            json!({ "id": MAIN, "name": "spare", "cpuLevel": "x86-64-v2", "reserveMemoryMib": 4096 }),
        )
        .await;
    let error = taken.error().expect("a refusal");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("vm.node.error.cluster_name")
    );

    let edited = harness
        .call(
            Who::Admin,
            "vm.node.cluster.edit",
            json!({ "id": MAIN, "name": "fra", "cpuLevel": "x86-64-v3", "reserveMemoryMib": 8192 }),
        )
        .await;
    data(&edited);
    let read = harness
        .call(Who::Admin, "vm.node.cluster.get", json!({ "id": MAIN }))
        .await;
    assert_eq!(data(&read)["name"], json!("fra"));
    assert_eq!(data(&read)["cpuLevel"], json!("x86-64-v3"));
    assert_eq!(data(&read)["reserveMemoryMib"], json!(8192));
    assert_eq!(data(&read)["nodes"], json!(1));
}

#[tokio::test]
async fn the_product_tells_the_agent_what_holds_a_node() {
    let harness = booted().await;
    let holds = harness.registry().contributions().of::<AgentHold>();
    let products: Vec<&str> = holds.map(AgentHold::product).collect();
    assert_eq!(products, ["vm"]);
}
