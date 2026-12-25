use keel::prelude::*;
use keel_testkit::{Harness, tokio};

use crate::composed;
use crate::support::{Agent, Answer, hex, listed, listing, own, polled, rows};

const CONTAINERS: &str = "SELECT concat_ws('|', name, status, kind, image, coalesce(address, '-'), coalesce(project, '-'), coalesce(number::text, '-'), coalesce(memory_used::text, '-')) FROM containers_container ORDER BY name";
const STATUSES: &str =
    "SELECT concat_ws('|', name, status) FROM containers_container ORDER BY name";
const IMAGES: &str = "SELECT concat_ws('|', repository, coalesce(tag, '-'), state) FROM containers_image ORDER BY engine_id";
const VOLUMES: &str = "SELECT concat_ws('|', name, coalesce(size::text, '-'), used_by) FROM containers_volume ORDER BY name";
const NETWORKS: &str = "SELECT concat_ws('|', name, driver) FROM containers_network";
const SERVER: &str = "SELECT concat_ws('|', state, engine, engine_version, cores, disk_used, images_size, containers_total, containers_running) FROM containers_server";
const STATE: &str = "SELECT state FROM containers_server";
const EVENTS: &str = "SELECT type FROM keel_outbox WHERE type LIKE 'containers.%' ORDER BY type";

async fn notes(harness: &Harness, function: &str) -> Vec<String> {
    listed(harness, function).await["notes"]
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .map(|note| note.as_str().expect("a note").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_poll_fills_the_lists_and_announces_only_what_changed() {
    let agent = Agent::start();
    let harness = agent.boot().await;

    polled(&harness).await;
    assert_eq!(
        rows(&harness, SERVER).await,
        ["connected|docker|29.1.3|4|400|5000|4|3"]
    );
    let gone = format!("gone|failed|own|sha256:{}|-|-|3|-", hex('e'));
    assert_eq!(
        rows(&harness, CONTAINERS).await,
        [
            "db|failed|own|nginx:1.29|-|-|2|-",
            gone.as_str(),
            "proxy|running|foreign|nginx:1.29|-|-|-|-",
            "root|violates|violator|nginx:1.29|-|-|-|-",
            "web|running|own|nginx:1.29|0.0.0.0:8080|site|1|2097152",
        ]
    );
    assert_eq!(
        rows(&harness, IMAGES).await,
        [
            "nginx|1.29|used",
            "nginx|-|kept",
            "registry.example.com:5000/shop|3|unused"
        ]
    );
    assert_eq!(
        rows(&harness, VOLUMES).await,
        ["data|2048|[]", "kept|-|[\"web\"]"]
    );
    assert_eq!(rows(&harness, NETWORKS).await, ["site|bridge"]);
    assert_eq!(
        rows(&harness, EVENTS).await,
        [
            "containers.container.polled",
            "containers.image.polled",
            "containers.network.polled",
            "containers.server.polled",
            "containers.volume.polled",
        ]
    );
    assert!(
        notes(&harness, "containers.container.list")
            .await
            .is_empty()
    );

    polled(&harness).await;
    assert_eq!(rows(&harness, EVENTS).await.len(), 5);
    harness.finish().await;
}

#[tokio::test]
async fn a_vanished_container_is_forgotten_and_what_was_not_read_stays() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let images = rows(&harness, IMAGES).await;

    agent.answers(
        "containers.list",
        Answer::Gives(listing(vec![own("web", 'a', true, 1)], Vec::new())),
    );
    agent.answers(
        "containers.image.list",
        Answer::Refuses("containers.failed.engine_broken", json!({})),
    );
    polled(&harness).await;
    assert_eq!(rows(&harness, STATUSES).await, ["web|running"]);
    assert_eq!(rows(&harness, IMAGES).await, images);
    harness.finish().await;
}

#[tokio::test]
async fn a_silent_agent_changes_the_state_only_the_second_time_and_keeps_the_rows() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    polled(&harness).await;
    let before = rows(&harness, STATUSES).await;

    agent.answers("containers.engine.info", Answer::Silent);
    polled(&harness).await;
    assert_eq!(rows(&harness, STATE).await, ["connected"]);
    assert_eq!(rows(&harness, STATUSES).await, before);
    assert_eq!(rows(&harness, EVENTS).await.len(), 5);

    polled(&harness).await;
    assert_eq!(rows(&harness, STATE).await, ["silent"]);
    assert_eq!(
        rows(&harness, STATUSES).await,
        [
            "db|unknown",
            "gone|unknown",
            "proxy|unknown",
            "root|unknown",
            "web|unknown"
        ]
    );
    assert_eq!(rows(&harness, EVENTS).await.len(), 7);
    assert_eq!(
        notes(&harness, "containers.container.list").await,
        ["This server has not answered since 03:04. What is shown may be out of date."]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_server_without_a_policy_or_an_engine_says_what_to_run_at_once() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    for (answer, state, note) in [
        (
            Answer::Fails("host.error.policy"),
            "no_policy",
            "Containers are not set up on This server. Run on it as root: keel containers setup",
        ),
        (
            Answer::Refuses("containers.failed.no_engine", json!({})),
            "no_engine",
            "There is no container engine on This server. Run on it as root: keel containers setup",
        ),
        (
            Answer::Refuses(
                "containers.failed.other_engine",
                json!({ "expected": "Podman", "found": "Docker" }),
            ),
            "error",
            "This server: The policy expects Podman, and the server runs Docker",
        ),
    ] {
        agent.answers("containers.engine.info", answer);
        polled(&harness).await;
        assert_eq!(rows(&harness, STATE).await, [state]);
        assert_eq!(notes(&harness, "containers.server.list").await, [note]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_operations_reach_the_agent_which_refuses_them_without_a_section_of_its_policy() {
    let harness = composed().agent("policy: {}\n").boot().await;
    polled(&harness).await;
    assert_eq!(rows(&harness, STATE).await, ["no_policy"]);
    harness.finish().await;
}
