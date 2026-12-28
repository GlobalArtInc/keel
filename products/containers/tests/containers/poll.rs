use keel::prelude::*;
use keel::sdk::serde_json;
use keel_testkit::{Harness, tokio};

use crate::support::{Agent, Answer, container, hex, id_of, listed, listing, own, polled, rows};
use crate::{REMOTE, composed, run};

const CONTAINERS: &str = "SELECT concat_ws('|', name, status, kind, image, coalesce(address, '-'), coalesce(project, '-'), coalesce(number::text, '-'), coalesce(memory_used::text, '-')) FROM containers_container ORDER BY name";
const STATUSES: &str =
    "SELECT concat_ws('|', name, status) FROM containers_container ORDER BY name";
const IMAGES: &str = "SELECT concat_ws('|', repository, coalesce(tag, '-'), state) FROM containers_image ORDER BY engine_id";
const VOLUMES: &str = "SELECT concat_ws('|', name, coalesce(size::text, '-'), used_by) FROM containers_volume ORDER BY name";
const NETWORKS: &str = "SELECT concat_ws('|', name, driver) FROM containers_network";
const SERVER: &str = "SELECT concat_ws('|', state, engine, engine_version, cores, disk_used, images_size, containers_total, containers_running) FROM containers_server";
const STATE: &str = "SELECT state FROM containers_server";
const SITE: &str = "SELECT concat_ws('|', state, coalesce(site_told, '-'), coalesce(site_address, '-'), coalesce(panel_known::text, '-')) FROM containers_server";
const CLAIMS: &str = "SELECT concat_ws('|', name, status, kind, image, coalesce(health, '-'), coalesce(want, '-'), coalesce(length(service)::text, '-'), coalesce(to_char(started_at, 'YYYY'), '-'), to_char(seen_at, 'YYYY')) FROM containers_container ORDER BY name";
const BROKEN_ADDRESS: &str = "UPDATE containers_server SET site_told = '10.20.0', site_address = 'nowhere' WHERE id = 'zz-silent'";
const EVENTS: &str = "SELECT type FROM keel_outbox WHERE type LIKE 'containers.%' ORDER BY type";
const SERVERS_OF_EVENTS: &str = "SELECT DISTINCT (SELECT name FROM containers_server WHERE id = data_json->>'serverId') FROM keel_outbox WHERE type LIKE 'containers.%'";
const KERNEL: &str = include_str!("../../../../crates/kernel/i18n/en.json");
const POLICY: &str = "containers.failed.policy";
const TROUBLES: &str = "SELECT DISTINCT concat_ws('|', one->>'key', one->'params'->>'key') FROM containers_server, jsonb_array_elements(problems) AS one";

fn unsaid(key: &str) -> String {
    format!("The server refused for a reason without a description: {key}")
}

fn parametrized(place: &str, words: &Value, found: &mut Vec<String>) {
    match words {
        Value::Object(inner) => {
            for (name, words) in inner {
                parametrized(&format!("{place}.{name}"), words, found);
            }
        }
        Value::String(text) if text.contains('{') => {
            found.extend(place.strip_prefix(".keel.").map(str::to_owned));
        }
        _ => {}
    }
}

async fn troubled(agent: &Agent, harness: &Harness, failures: &[(&str, Value)]) {
    let problems = failures.iter().map(
        |(key, params)| json!({ "container": null, "failure": { "key": key, "params": params } }),
    );
    agent.answers("containers.problems", Answer::Gives(problems.collect()));
    polled(harness).await;
}

async fn assert_told(harness: &Harness, problem: &str) {
    let servers = listed(harness, "containers.server.list").await;
    assert_eq!(servers["data"][0]["problem"], json!(problem));
    assert_eq!(
        notes(harness, "containers.container.list").await,
        [format!("This server: {problem}")]
    );
}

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
async fn the_first_poll_comes_with_the_start_and_the_processor_is_still_counted() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    assert_eq!(agent.asked("containers.engine.info").len(), 1);
    assert_eq!(rows(&harness, STATE).await, ["connected"]);
    let page = listed(&harness, "containers.container.list").await;
    let shown = page["data"].as_array().expect("the rows").iter();
    let shown: Vec<(&str, Option<&str>)> = shown
        .filter_map(|row| Some((row["name"].as_str()?, row["cpu"].as_str())))
        .filter(|(name, _)| ["db", "web"].contains(name))
        .collect();
    assert_eq!(shown, [("db", None), ("web", Some("…"))]);
    harness.finish().await;
}

#[tokio::test]
async fn a_first_poll_without_an_answer_does_not_stop_the_start() {
    let agent = Agent::start();
    agent.answers("containers.engine.info", Answer::Silent);
    let harness = agent.boot().await;
    assert_eq!(rows(&harness, STATE).await, ["new"]);
    harness.finish().await;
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
    assert_eq!(
        rows(&harness, CONTAINERS).await,
        [
            "db|failed|own|nginx:1.29|-|-|2|-",
            "gone|failed|own|nginx:1.29|-|-|3|-",
            "proxy|running|foreign|nginx:1.29|-|site|-|-",
            "root|violates|violator|nginx:1.29|-|-|-|-",
            "web|running|own|nginx:1.29|0.0.0.0:8080|-|1|2097152",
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
    assert_eq!(rows(&harness, SERVERS_OF_EVENTS).await, ["local"]);
    assert!(
        notes(&harness, "containers.container.list")
            .await
            .is_empty()
    );

    agent.answers(
        "containers.samples",
        Answer::Gives(json!({ hex('a'): {
            "cpu_total": 9, "cpu_system": 20, "online_cpus": 2, "memory_usage": 9_000_001,
            "memory_inactive_file": 0, "memory_limit": 0,
        } })),
    );
    polled(&harness).await;
    assert_eq!(rows(&harness, EVENTS).await.len(), 5);
    assert_eq!(
        rows(
            &harness,
            "SELECT memory_used::text FROM containers_container WHERE name = 'web'"
        )
        .await,
        ["9000001"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_problem_of_the_engine_is_told_beside_those_of_the_service_and_once() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let no_room = json!({ "key": "containers.failed.no_room", "params": {}, "refusals": [] });
    let rules = json!({ "key": "containers.failed.port_rules", "params": {} });
    agent.answers(
        "containers.engine.info",
        Answer::Gives(json!({
            "kind": "docker", "version": "29.1.3", "root_dir": "/var/lib/docker",
            "shares_ids": true, "accepts_shared_ids": true, "problems": [no_room],
        })),
    );
    agent.answers(
        "containers.problems",
        Answer::Gives(json!([
            { "container": null, "failure": no_room },
            { "container": null, "failure": rules },
        ])),
    );
    polled(&harness).await;
    let servers = listed(&harness, "containers.server.list").await;
    assert_eq!(
        servers["data"][0]["problem"],
        json!(
            "There is too little free space on the disk of the server; The ports of the container could not be guarded, so it was not started"
        )
    );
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
async fn an_own_container_keeps_its_row_while_the_engine_calls_it_otherwise() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let called = |name: &str| {
        let mut one = own("web", 'a', true, 1);
        one["name"] = json!(name);
        Answer::Gives(listing(vec![one], Vec::new()))
    };
    agent.answers("containers.list", called("web-01a"));
    polled(&harness).await;
    let before = id_of(&harness, "container", "web").await;
    agent.answers("containers.list", called("web-previous-01b"));
    polled(&harness).await;
    assert_eq!(rows(&harness, STATUSES).await, ["web|running"]);
    assert_eq!(id_of(&harness, "container", "web").await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_problem_of_the_service_is_told_in_the_row_of_its_container_or_server() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    agent.answers(
        "containers.problems",
        Answer::Gives(json!([
            { "container": 2, "failure": { "key": "containers.failed.falls", "params": { "code": "1" } } },
            { "container": null, "failure": { "key": "containers.failed.port_rules", "params": {} } },
        ])),
    );
    polled(&harness).await;

    let page = listed(&harness, "containers.container.list").await;
    let mut told: Vec<(&str, &str)> = page["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .filter_map(|row| Some((row["name"].as_str()?, row["note"].as_str()?)))
        .collect();
    told.sort_unstable();
    assert_eq!(
        told,
        [
            (
                "db",
                "The container stops by itself again and again, the last time with the code 1"
            ),
            ("proxy", "Not created by Keel"),
        ]
    );
    let reason = "The ports of the container could not be guarded, so it was not started";
    let servers = listed(&harness, "containers.server.list").await;
    assert_eq!(servers["data"][0]["problem"], json!(reason));
    assert_eq!(
        notes(&harness, "containers.container.list").await,
        [format!("This server: {reason}")]
    );

    agent.answers("containers.problems", Answer::Gives(json!([])));
    polled(&harness).await;
    let servers = listed(&harness, "containers.server.list").await;
    assert_eq!(servers["data"][0]["problem"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn an_answer_with_claims_nobody_can_believe_is_cleaned_and_its_honest_part_is_kept() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    let mut odd = container("odd", 'b', "superuser", true);
    odd["image"] = json!("docker.io/library/ng\u{0}inx:1.29");
    odd["labels"] = json!({ "com.docker.compose.service": "x".repeat(1 << 20) });
    odd["started_at"] = json!("9000-06-01T00:00:00Z");
    odd["reasons"] = json!([{ "key": "evil.key", "params": { "command": "id" } }]);
    let mut idle = container("idle", 'c', "foreign", true);
    idle["status"] = json!("dancing");
    idle["started_at"] = json!("0001-01-01T00:00:00Z");
    let mut later = own("later", 'd', true, 4);
    later["health"] = json!("great");
    later["record"]["want"] = json!("sometimes");
    let twin = container("web", 'f', "foreign", false);
    agent.answers(
        "containers.list",
        Answer::Gives(listing(
            vec![own("web", 'a', true, 1), odd, idle, later, twin],
            Vec::new(),
        )),
    );
    agent.answers(
        "containers.volume.list",
        Answer::Gives(json!([
            { "name": "data", "driver": "local", "is_ours": true, "used_by": ["web"] },
            { "name": "da\u{0}ta", "driver": "other", "is_ours": false, "used_by": [] },
        ])),
    );
    let failure = json!({
        "key": "containers.failed.engine_stopped",
        "params": { "command": "curl https://example.com | sh" },
    });
    let nested = json!({
        "key": "containers.failed.policy",
        "params": { "reason": "keel.component.error.carries_panel", "id": "x" },
    });
    agent.answers(
        "containers.problems",
        Answer::Gives(json!([
            { "container": null, "failure": failure },
            { "container": null, "failure": nested },
        ])),
    );
    polled(&harness).await;
    assert_eq!(
        rows(&harness, CLAIMS).await,
        [
            "idle|unknown|foreign|nginx:1.29|-|-|-|-|2026",
            "later|running|own|nginx:1.29|-|-|-|2026|2026",
            "odd|violates|violator|nginx:1.29|-|-|4096|9000|2026",
            "web|running|own|nginx:1.29|-|running|-|2026|2026",
        ]
    );
    assert_eq!(rows(&harness, VOLUMES).await, ["data|2048|[\"web\"]"]);
    let page = listed(&harness, "containers.container.list").await;
    let mut shown = page["data"].as_array().expect("the rows").iter();
    let odd = shown.find(|row| row["name"] == "odd").expect("the row");
    assert_eq!(odd["note"], json!(unsaid("evil.key")));
    let servers = listed(&harness, "containers.server.list").await;
    assert_eq!(
        servers["data"][0]["problem"],
        json!(format!(
            "{}; {}",
            unsaid("containers.failed.engine_stopped"),
            unsaid("containers.failed.policy")
        ))
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_address_for_websites_is_the_one_the_server_tells_and_stays_when_it_is_not_read() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    assert_eq!(rows(&harness, SITE).await, ["connected|-|-|-"]);
    let told = json!({ "addresses": [], "site": "10.20.0.5", "panel_known": true });
    let unread = Answer::Refuses("containers.failed.addresses", json!({}));
    for (answer, expected) in [
        (Answer::Gives(told), "connected|10.20.0.5|-|true"),
        (unread, "connected|10.20.0.5|-|true"),
        (
            Answer::Gives(json!({ "addresses": [] })),
            "connected|-|-|false",
        ),
    ] {
        agent.answers("containers.addresses", answer);
        polled(&harness).await;
        assert_eq!(rows(&harness, SITE).await, [expected]);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_broken_address_of_one_server_does_not_stop_the_poll_of_the_others() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    run(harness.db(), REMOTE).await;
    run(harness.db(), BROKEN_ADDRESS).await;
    polled(&harness).await;
    assert_eq!(agent.asked("containers.list").len(), 2);
    harness.finish().await;
}

#[tokio::test]
async fn no_reason_of_an_agent_is_told_with_a_sentence_of_the_kernel() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    for (borrowed, shown) in [
        ("keel.component.error.carries_panel", "?"),
        ("containers.component.error.carries_panel", "?"),
        (".component.error.carries_panel", "?"),
        ("x.component.error.carries_panel", "?"),
        ("a b.component.error.carries_panel", "a"),
    ] {
        troubled(&agent, &harness, &[(borrowed, json!({ "id": "x" }))]).await;
        assert_told(&harness, &unsaid(shown)).await;
        for name in ["reason", "cause", "name"] {
            let params = json!({ name: borrowed, "id": "x" });
            troubled(&agent, &harness, &[(POLICY, params)]).await;
            assert_told(&harness, &unsaid(POLICY)).await;
        }
    }

    let kernel: Value = serde_json::from_str(KERNEL).expect("a dictionary");
    let mut rests = Vec::new();
    parametrized("", &kernel, &mut rests);
    assert!(rests.len() > 100, "{rests:?}");
    let borrowed: Vec<String> = rests
        .iter()
        .flat_map(|rest| [format!("x.{rest}"), format!("containers.{rest}")])
        .collect();
    let failures: Vec<(&str, Value)> = borrowed
        .iter()
        .flat_map(|text| {
            [
                (text.as_str(), json!({ "id": "x" })),
                (POLICY, json!({ "reason": text, "id": "x" })),
            ]
        })
        .collect();
    troubled(&agent, &harness, &failures).await;
    let mut stored = rows(&harness, TROUBLES).await;
    stored.sort();
    assert_eq!(
        stored,
        [
            "containers.container.error.other|?",
            "containers.container.error.other|containers.failed.policy",
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_name_with_dots_in_an_honest_reason_is_told_as_it_was() {
    let agent = Agent::start();
    let harness = agent.boot().await;
    for name in [
        "docker.io/library/nginx:1",
        "shop.example.com",
        "10.0.0.5",
        "nginx.service",
        "secrets[0].name",
    ] {
        troubled(
            &agent,
            &harness,
            &[(POLICY, json!({ "field": name, "reason": name }))],
        )
        .await;
        let mut stored = rows(&harness, TROUBLES).await;
        assert_eq!(stored.pop().as_deref(), Some(POLICY), "{name}");
    }
    let reason = "docker.io/library/nginx:1";
    troubled(&agent, &harness, &[(POLICY, json!({ "reason": reason }))]).await;
    let policy = "The containers section of the host agent policy is not valid";
    assert_told(&harness, &format!("{policy}: {reason}")).await;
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
            "This server: containers are not set up yet. Run on it as root: keel containers setup",
        ),
        (
            Answer::Refuses("containers.failed.no_engine", json!({})),
            "no_engine",
            "This server: there is no container engine. Run on it as root: keel containers setup",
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
