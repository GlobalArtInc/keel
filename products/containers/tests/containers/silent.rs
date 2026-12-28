use keel::prelude::*;
use keel_testkit::{Harness, tokio};

use crate::support::{Agent, Answer, id_of, listed, listing, own, polled, refused, rows};
use crate::{REMOTE, data, run};

const INFO: &str = "containers.engine.info";
const NOT_CONNECTED: &str = "containers.server.error.not_connected";
const IMAGES: &str = "containers.image.list";
const VOLUMES: &str = "containers.volume.list";
const NETWORKS: &str = "containers.network.list";
const STATE: &str = "SELECT state FROM containers_server";
const UNUSED: &str = "SELECT id FROM containers_image WHERE engine_id = 'sha256:3'";
const STACKS: &str = "INSERT INTO containers_stack (id, server_id, name, file, state, created_at, updated_at) SELECT told.name, server.id, told.name, 'services: {}', told.state, now(), now() FROM containers_server AS server, (VALUES ('site', 'running'), ('later', 'draft')) AS told (name, state)";
const FAR: [&str; 3] = [
    "INSERT INTO containers_image (id, server_id, engine_id, repository, tag, size, state, used_by, seen_at) VALUES ('far-image', 'zz-silent', 'sha256:9', 'nginx', '1.0', 10, 'unused', '[]', now())",
    "INSERT INTO containers_volume (id, server_id, name, driver, own, seen_at) VALUES ('far-volume', 'zz-silent', 'far', 'local', true, now())",
    "INSERT INTO containers_network (id, server_id, engine_id, name, driver, own, seen_at) VALUES ('far-network', 'zz-silent', 'abc', 'far', 'bridge', true, now())",
];

fn may(shown: &Value) -> Vec<String> {
    let fields = shown.as_object().expect("an object").iter();
    let mut may: Vec<String> = fields
        .filter(|(name, value)| name.starts_with("can") && **value == json!(true))
        .map(|(name, _)| name.clone())
        .collect();
    may.sort();
    may
}

async fn of_row(harness: &Harness, list: &str, id: &str) -> Vec<String> {
    let page = listed(harness, list).await;
    let mut found = page["data"].as_array().expect("the rows").iter();
    let row = found.find(|row| row["id"] == json!(id));
    may(row.expect("the row"))
}

async fn of_page(harness: &Harness, function: &str, id: &str) -> Vec<String> {
    may(&data(harness, function, json!({ "id": id })).await)
}

#[tokio::test]
async fn a_server_that_is_not_connected_offers_nothing_until_it_answers_again() {
    let agent = Agent::start();
    let mut web = own("web", 'a', true, 1);
    web["record"]["stack"] = json!("site");
    let all = listing(vec![web, own("db", 'b', false, 2)], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
    let harness = agent.boot().await;
    polled(&harness).await;
    run(harness.db(), STACKS).await;
    let image = rows(&harness, UNUSED).await.remove(0);
    let volume = id_of(&harness, "volume", "data").await;
    let network = id_of(&harness, "network", "site").await;
    let web = id_of(&harness, "container", "web").await;
    let db = id_of(&harness, "container", "db").await;
    let offered = async || {
        [
            of_row(&harness, IMAGES, &image).await,
            of_row(&harness, VOLUMES, &volume).await,
            of_row(&harness, NETWORKS, &network).await,
            of_row(&harness, "containers.container.list", &web).await,
            of_page(&harness, "containers.container.get", &db).await,
            of_page(&harness, "containers.stack.get", "site").await,
            of_page(&harness, "containers.stack.get", "later").await,
        ]
    };
    let nothing = || {
        let mut nothing: [Vec<String>; 7] = Default::default();
        nothing[6] = vec!["canDelete".to_owned()];
        nothing
    };
    let before = offered().await;
    assert!(before.iter().all(|one| !one.is_empty()), "{before:?}");
    assert_eq!(before[5], ["canRemove", "canRestart", "canStop"]);

    for state in ["new", "silent", "no_engine", "no_policy", "error"] {
        let sql = format!("UPDATE containers_server SET state = '{state}'");
        run(harness.db(), &sql).await;
        assert_eq!(offered().await, nothing(), "{state}");
    }
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'connected'",
    )
    .await;
    assert_eq!(offered().await, before);

    for _ in 0..2 {
        agent.answers_next(INFO, Answer::Silent);
        polled(&harness).await;
    }
    assert_eq!(rows(&harness, STATE).await, ["silent"]);
    assert_eq!(offered().await, nothing());
    for (function, id) in [
        ("containers.image.remove", image.as_str()),
        ("containers.volume.remove", volume.as_str()),
        ("containers.network.remove", network.as_str()),
        ("containers.stack.stop", "site"),
    ] {
        let told = refused(&harness, function, json!({ "id": id })).await;
        assert_eq!(told, NOT_CONNECTED, "{function}");
    }
    assert_eq!(
        listed(&harness, "containers.stack.list").await["notes"],
        json!(["This server has not answered since 03:04. What is shown may be out of date."])
    );

    polled(&harness).await;
    assert_eq!(offered().await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_server_closes_nothing_on_the_rows_of_another() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    run(harness.db(), REMOTE).await;
    for sql in FAR {
        run(harness.db(), sql).await;
    }
    let image = rows(&harness, UNUSED).await.remove(0);
    let volume = id_of(&harness, "volume", "data").await;
    let network = id_of(&harness, "network", "site").await;
    for (list, here, far) in [
        (IMAGES, image.as_str(), "far-image"),
        (VOLUMES, volume.as_str(), "far-volume"),
        (NETWORKS, network.as_str(), "far-network"),
    ] {
        assert_eq!(of_row(&harness, list, here).await, ["canRemove"], "{list}");
        assert!(of_row(&harness, list, far).await.is_empty(), "{list}");
    }
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'connected' WHERE id = 'zz-silent'",
    )
    .await;
    assert_eq!(of_row(&harness, IMAGES, "far-image").await, ["canRemove"]);
    harness.finish().await;
}
