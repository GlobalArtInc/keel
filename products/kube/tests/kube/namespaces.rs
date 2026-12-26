use keel::prelude::*;
use keel_testkit::{Who, tokio};

use crate::fake::{Answer, Fake, Seen};
use crate::objects::{list, row, rows, searched, table, words};
use crate::support::{PRODUCTION, attach, data, execute, seeded};

const NAMESPACES: &str = "kube.namespace.list";

fn office(seen: &Seen) -> Answer {
    let phases = [
        ("shop", "Active"),
        ("bank", "Terminating"),
        ("kube-system", "Active"),
        ("odd", "Broken"),
    ];
    match seen.path.as_str() {
        "/api/v1/namespaces" => {
            let rows = phases.map(|(name, phase)| row("", name, json!([name, phase, "3d"])));
            table(&["Name", "Status", "Age"], &rows, "")
        }
        "/api/v1/namespaces/shop" | "/api/v1/namespaces/bank" => {
            let name = seen.path.rsplit('/').next().unwrap_or_default();
            Answer::Json(
                200,
                json!({
                    "apiVersion": "v1", "kind": "Namespace",
                    "metadata": { "name": name, "uid": format!("u-{name}") },
                    "status": { "phase": "Active" },
                }),
            )
        }
        _ => Answer::Json(404, json!({ "message": "not found" })),
    }
}

#[tokio::test]
async fn namespaces_show_their_state_and_workloads_and_the_system_ones_too() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    let shown = async || {
        let page = list(&harness, NAMESPACES, json!({})).await;
        rows(&page)
            .iter()
            .map(|row| json!([row["name"], row["status"], row["workloads"]]))
            .collect::<Value>()
    };

    attach(&harness, &fake, "view", "null").await;
    assert_eq!(
        shown().await,
        json!([
            ["bank", "terminating", null],
            ["kube-system", "active", null],
            ["odd", null, null],
            ["shop", "active", null],
        ]),
        "the cluster was never polled"
    );
    for (lang, search) in [("en", "being deleted"), ("ru", "Terminating")] {
        let found = searched(&harness, lang, NAMESPACES, search).await;
        assert_eq!(found, ["bank"], "{lang} {search}");
    }

    execute(&harness, "UPDATE kube_cluster SET seen_at = now()").await;
    let unread = shown().await;
    assert!(
        unread
            .as_array()
            .expect("the rows")
            .iter()
            .all(|row| row[2].is_null()),
        "{unread}"
    );

    execute(&harness, "UPDATE kube_cluster SET workloads_read = 'true'").await;
    assert_eq!(
        shown().await,
        json!([
            ["bank", "terminating", 0],
            ["kube-system", "active", 1],
            ["odd", null, 0],
            ["shop", "active", 1],
        ])
    );

    attach(&harness, &fake, "view", "[\"shop\"]").await;
    assert_eq!(
        shown().await,
        json!([
            ["bank", "terminating", null],
            ["kube-system", "active", null],
            ["odd", null, null],
            ["shop", "active", 1],
        ]),
        "the workloads of other namespaces are not known"
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_page_of_a_namespace_counts_what_is_in_it() {
    let fake = Fake::start(office);
    let harness = seeded().await;
    attach(&harness, &fake, "view", "[\"shop\"]").await;
    execute(&harness, "UPDATE kube_cluster SET workloads_read = 'true'").await;
    let facts = async |name: &str| {
        let id = format!("{PRODUCTION}/namespace//{name}");
        let page = harness
            .call(Who::Admin, "kube.object.get", json!({ "id": id }))
            .await;
        data(&page)["facts"]
            .as_array()
            .expect("the facts")
            .iter()
            .map(|fact| json!([fact["key"], fact["value"]]))
            .collect::<Value>()
    };
    let active = words(&harness, "kube.namespace.status.active", &json!({}));
    assert_eq!(
        facts("shop").await,
        json!([
            ["kube.namespace.fact.status", active],
            ["kube.namespace.fact.workloads", "1"],
            ["kube.namespace.fact.deployments", "1"],
        ])
    );
    assert_eq!(
        facts("bank").await,
        json!([
            ["kube.namespace.fact.status", active],
            ["kube.namespace.fact.workloads", "—"],
        ])
    );
    harness.finish().await;
}
