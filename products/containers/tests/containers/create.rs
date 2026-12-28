use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel::types::{CallError, Scope};
use keel_containers_core::api::{Fault, Host, Login, Refused, RegistryProbe};
use keel_system::audit::api::Flush;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, TestDatabase, Who, tokio};

use crate::support::{
    Agent, Answer, done, eventually, failed, hex, id_of, listing, own, polled, refused, rows,
    running,
};
use crate::{REMOTE, run};

pub(crate) const CREATE: &str = "containers.container.create";
pub(crate) const PULL: &str = "containers.image.pull";
pub(crate) const VOLUME: &str = "containers.volume.create";
const NETWORK: &str = "containers.network.create";
const NETWORKS: &str = "containers.network.list";
pub(crate) const MAKE: &str = "containers.create";
pub(crate) const WAIT: &str = "containers.op.wait";
const CANCEL: &str = "containers.op.cancel";
const STEPS: [&str; 4] = [PULL, VOLUME, NETWORK, MAKE];
const PASSWORD: &str = "hunter2-of-the-registry";
const OPEN_VALUE: &str = "https-of-the-magazine";
const SECRET: &str = "correct-horse-battery";
const FAR: &str = "zz-silent";
const DEFAULTS: &str = "containers.server.defaults";
pub(crate) const NO_ANSWER: &str = "containers.server.error.no_answer";
const LOGIN_HOST: &str = "auth.example.net";
pub(crate) const SEALED: &str = "SELECT coalesce(values_sealed, '-') FROM containers_operation";
const LAST: &str =
    "SELECT concat_ws('|', function, state) FROM containers_operation ORDER BY id DESC LIMIT 1";
const TASKS: &str = "SELECT state FROM task_job";
const REASON: &str = "SELECT error FROM containers_operation ORDER BY id DESC LIMIT 1";
const WRITTEN: [&str; 5] = [
    "containers_operation",
    "task_job",
    "audit_call",
    "keel_outbox",
    "keel_idempotency",
];

struct Gate;

pub(crate) static PROBER: ModuleDef = ModuleDef {
    id: "prober",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn RegistryProbe>(Arc::new(Gate));
        Ok(())
    },
};

#[async_trait]
impl RegistryProbe for Gate {
    async fn check(
        &self,
        host: &Host,
        _: Option<&Host>,
        login: Option<&Login>,
    ) -> Result<(), Fault> {
        assert!(login.is_some_and(|login| login.password().starts_with(PASSWORD)));
        if host.as_str().starts_with("silent.") {
            return Err(Fault::Unreachable);
        }
        if host.as_str().starts_with("foreign.") {
            let place = Host::parse(LOGIN_HOST).expect("a host");
            return Err(Fault::LoginRefused(Refused::Elsewhere(place)));
        }
        Ok(())
    }
}

pub(crate) async fn booted(agent: &Agent) -> Harness {
    let harness = agent.boot_with(&PROBER).await;
    polled(&harness).await;
    harness
}

async fn keep_login(harness: &Harness, host: &str) {
    keep_password(harness, host, PASSWORD).await;
}

pub(crate) async fn keep_password(harness: &Harness, host: &str, password: &str) {
    let cipher = harness.registry().services().get::<dyn SecretCipher>();
    let cipher = cipher.expect("the kernel provides the cipher");
    let sealed = cipher.seal(password.as_bytes()).expect("a sealed password");
    harness
        .db()
        .execute_unprepared(&format!(
            "INSERT INTO containers_registry (id, name, host, login, password_sealed, created_at, updated_at) VALUES ('{host}', 'Own', '{host}', 'ci', '{sealed}', now(), now())"
        ))
        .await
        .expect("the registry");
}

pub(crate) async fn ended(harness: &Harness, function: &str, state: &str) {
    eventually("the operation ends", async || {
        let tasks = rows(harness, TASKS).await;
        !tasks.is_empty()
            && tasks
                .iter()
                .all(|state| ["done", "failed", "cancelled"].contains(&state.as_str()))
    })
    .await;
    assert_eq!(
        rows(harness, LAST).await,
        [format!("{function}|{state}")],
        "{:?}",
        rows(harness, REASON).await
    );
}

pub(crate) async fn nowhere(harness: &Harness, values: &[&str]) {
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides the flush")
        .flush()
        .await
        .expect("the audit is written");
    let audited = rows(
        harness,
        "SELECT function FROM audit_call WHERE function LIKE 'containers.%'",
    )
    .await;
    assert!(!audited.is_empty());
    for table in WRITTEN {
        let written = rows(harness, &format!("SELECT to_jsonb(t)::text FROM {table} t")).await;
        for value in values {
            assert!(
                written.iter().all(|row| !row.contains(value)),
                "{value} is in {table}"
            );
        }
    }
}

pub(crate) async fn reason(harness: &Harness) -> Value {
    let found = rows(harness, REASON).await;
    serde_json::from_str(&found[0]).expect("a reason")
}

async fn refused_on_the_network(harness: &Harness, params: Value) -> String {
    let reply = harness.call(Who::Admin, CREATE, params).await;
    let error = reply.error().expect("a refusal");
    on_field(error, "network").to_owned()
}

fn on_field<'a>(error: &'a CallError, path: &str) -> &'a str {
    assert_eq!(error.fields.len(), 1, "{error:?}");
    assert_eq!(error.fields[0].path, path);
    error.fields[0].key.as_deref().expect("a key")
}

pub(crate) async fn quieted(harness: &Harness) {
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
}

pub(crate) async fn stopped_halfway(harness: Harness) -> TestDatabase {
    quieted(&harness).await;
    harness.stop().await
}

fn many(prefix: &str, number: usize) -> Value {
    (0..number)
        .map(|place| json!({ "name": format!("{prefix}_{place}"), "value": "a" }))
        .collect()
}

pub(crate) fn new_digest() -> String {
    format!("sha256:{}", hex('9'))
}

fn magazine() -> Value {
    json!({
        "image": "ghost:6", "name": "magazine", "port": 80,
        "variables": [{ "name": "url", "value": OPEN_VALUE }],
        "secrets": [{ "name": "mail__auth__pass", "value": SECRET }],
        "volumes": [
            { "name": "data", "target": "/data", "readOnly": true },
            { "name": "fresh", "target": "/var/lib/ghost" },
        ],
        "memory": 512, "cpu": 0.5,
    })
}

pub(crate) fn ready(agent: &Agent) {
    agent.answers(PULL, done(json!({ "image": new_digest() })));
    agent.answers(VOLUME, Answer::Gives(json!({ "container": null })));
    agent.answers(NETWORK, Answer::Gives(json!({ "container": null })));
    agent.answers(MAKE, running());
}

#[tokio::test]
async fn the_login_of_a_registry_goes_to_the_agent_and_is_written_nowhere() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    keep_login(&harness, "docker.io").await;
    ready(&agent);
    agent.answers("containers.update.start", running());
    agent.answers(
        "containers.update.state",
        Answer::Gives(json!({ "step": "commit", "outcome": { "done": { "container": 1 } } })),
    );

    crate::data(&harness, PULL, json!({ "reference": "nginx:1.29" })).await;
    ended(&harness, PULL, "done").await;
    let id = id_of(&harness, "container", "web").await;
    let update = "containers.container.update";
    crate::data(&harness, update, json!({ "id": id })).await;
    ended(&harness, update, "done").await;

    let asked = agent.asked(PULL);
    assert_eq!(asked.len(), 2);
    for pull in asked {
        assert_eq!(
            pull["credentials"],
            json!({ "username": "ci", "password": PASSWORD })
        );
    }
    nowhere(&harness, &[PASSWORD]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_registry_that_sends_logins_elsewhere_gets_no_password_and_no_pull() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    keep_login(&harness, "foreign.example.com").await;
    ready(&agent);

    let reference = json!({ "reference": "foreign.example.com/shop:3" });
    crate::data(&harness, PULL, reference).await;
    ended(&harness, PULL, "failed").await;
    assert!(agent.asked(PULL).is_empty());
    assert_eq!(
        reason(&harness).await,
        json!({ "key": "containers.registry.error.login_host", "params": { "host": LOGIN_HOST } })
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_registry_the_panel_cannot_reach_is_asked_without_the_login() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    keep_login(&harness, "silent.example.com").await;
    ready(&agent);
    let reference = json!({ "reference": "silent.example.com/shop:3" });

    crate::data(&harness, PULL, reference.clone()).await;
    ended(&harness, PULL, "done").await;
    agent.answers(PULL, failed("containers.failed.engine_refused", json!({})));
    crate::data(&harness, PULL, reference).await;
    ended(&harness, PULL, "failed").await;
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.registry.error.unreachable")
    );
    let asked = agent.asked(PULL);
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|pull| pull["credentials"].is_null()));
    harness.finish().await;
}

#[tokio::test]
async fn a_volume_that_appeared_meanwhile_is_used() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    let exists = Answer::Refuses("containers.failed.exists", json!({ "name": "fresh" }));
    agent.answers(VOLUME, exists);

    crate::data(&harness, CREATE, magazine()).await;
    ended(&harness, CREATE, "done").await;
    assert_eq!(agent.order(&STEPS), STEPS);
    harness.finish().await;
}

#[tokio::test]
async fn a_login_changed_under_a_repeated_pull_is_told_in_words() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    keep_login(&harness, "docker.io").await;
    agent.answers(
        PULL,
        Answer::Refuses("containers.failed.other_arguments", json!({})),
    );

    crate::data(&harness, PULL, json!({ "reference": "nginx:1.29" })).await;
    ended(&harness, PULL, "failed").await;
    assert_eq!(agent.asked(PULL).len(), 1);
    assert_eq!(
        reason(&harness).await,
        json!({
            "key": "containers.container.error.login_changed",
            "params": { "registry": "docker.io" },
        })
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_container_is_made_step_by_step_and_its_values_are_forgotten() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(WAIT, running());

    let accepted = crate::data(&harness, CREATE, magazine()).await;
    eventually("the container is being made", async || {
        !agent.asked(MAKE).is_empty()
    })
    .await;
    let sealed = rows(&harness, SEALED).await;
    assert_ne!(sealed, ["-"]);
    nowhere(&harness, &[OPEN_VALUE, SECRET]).await;
    for name in ["magazine", "web"] {
        let again = json!({ "image": "nginx", "name": name });
        let reply = harness.call(Who::Admin, CREATE, again).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(on_field(error, "name"), "containers.container.error.taken");
    }

    agent.answers(WAIT, done(json!({ "container": 4, "id": hex('9') })));
    ended(&harness, CREATE, "done").await;
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    nowhere(&harness, &[OPEN_VALUE, SECRET, &sealed[0]]).await;

    assert_eq!(agent.order(&STEPS), STEPS);
    let volume = agent.asked(VOLUME).remove(0);
    let pull = agent.asked(PULL).remove(0);
    assert_eq!(volume["name"], json!("fresh"));
    assert_ne!(volume["op"], pull["op"]);
    let network = agent.asked(NETWORK).remove(0);
    assert_eq!(network["name"], json!("magazine"));
    assert_eq!(network["internal"], json!(false));
    assert!(![&volume["op"], &pull["op"], &accepted["operation"]].contains(&&network["op"]));
    assert_eq!(
        agent.asked(MAKE),
        [json!({
            "op": accepted["operation"], "stack": null, "service": null, "files": [], "start": true,
            "spec": {
                "name": "magazine",
                "image": { "reference": "docker.io/library/ghost:6", "digest": new_digest() },
                "variables": [
                    { "name": "url", "value": OPEN_VALUE, "secret": false },
                    { "name": "mail__auth__pass", "value": SECRET, "secret": true },
                ],
                "volumes": [
                    { "name": "data", "target": "/data", "read_only": true },
                    { "name": "fresh", "target": "/var/lib/ghost", "read_only": false },
                ],
                "ports": [{
                    "address": "127.0.0.1", "server_port": 8080, "container_port": 80,
                    "protocol": "tcp",
                }],
                "networks": [{ "name": "magazine", "aliases": ["magazine"] }],
                "memory": 536_870_912, "cpu_millis": 500,
                "init": false, "read_only": false, "restart": "always",
            },
        })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_network_of_keel_is_joined_and_not_made_again() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    let site = id_of(&harness, "network", "site").await;
    let chosen = json!({ "image": "nginx", "name": "shop", "network": site });

    let remove = "containers.network.remove";
    agent.answers(remove, Answer::Silent);
    agent.answers(WAIT, running());
    crate::data(&harness, remove, json!({ "id": site })).await;
    let refused = refused_on_the_network(&harness, chosen.clone()).await;
    assert_eq!(refused, "containers.failed.in_progress");
    agent.answers(WAIT, done(json!({ "container": 4 })));
    ended(&harness, remove, "done").await;

    crate::data(&harness, CREATE, chosen).await;
    ended(&harness, CREATE, "done").await;
    let same_name = json!({ "image": "nginx", "name": "site" });
    crate::data(&harness, CREATE, same_name).await;
    ended(&harness, CREATE, "done").await;
    assert!(agent.asked(NETWORK).is_empty());
    let made = agent.asked(MAKE);
    assert_eq!(made.len(), 2);
    for (made, name) in made.iter().zip(["shop", "site"]) {
        assert_eq!(
            made["spec"]["networks"],
            json!([{ "name": "site", "aliases": [name] }])
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_name_a_service_of_a_stack_has_in_the_network_is_refused_on_its_field() {
    let agent = Agent::start();
    let mut labelled = own("gateway", 'a', true, 1);
    labelled["labels"] = json!({ "com.docker.compose.service": "api" });
    let mut service = own("blog-db", 'b', true, 2);
    service["name"] = json!("blog-db-01a");
    service["record"]["stack"] = json!("blog");
    service["record"]["service"] = json!("db");
    agent.answers(
        "containers.list",
        Answer::Gives(listing(vec![labelled, service], Vec::new())),
    );
    let network = |digit: char, name: &str, used_by: Value| {
        json!({
            "id": hex(digit), "name": name, "driver": "bridge", "is_ours": true,
            "used_by": used_by,
        })
    };
    let networks = json!([
        network('e', "blog", json!(["blog-db-01a", "gateway"])),
        network('f', "site", json!([])),
    ]);
    agent.answers(NETWORKS, Answer::Gives(networks));
    let harness = booted(&agent).await;
    ready(&agent);

    let chosen = |name: &str, id: &str| json!({ "image": "nginx", "name": name, "network": id });
    let blog = id_of(&harness, "network", "blog").await;
    let site = id_of(&harness, "network", "site").await;
    let taken = chosen("db", &blog);
    let reply = harness.call(Who::Admin, CREATE, taken).await;
    let error = reply.error().expect("a refusal");
    assert_eq!(on_field(error, "name"), "containers.refusal.name_taken");
    for free in [chosen("db", &site), chosen("api", &blog)] {
        crate::data(&harness, CREATE, free).await;
        ended(&harness, CREATE, "done").await;
    }
    assert_eq!(agent.asked(MAKE).len(), 2);
    harness.finish().await;
}

#[tokio::test]
async fn a_network_that_keel_did_not_make_is_neither_offered_nor_joined() {
    let agent = Agent::start();
    let network = |digit: char, name: &str, is_ours: bool| {
        json!({
            "id": hex(digit), "name": name, "driver": "bridge", "is_ours": is_ours, "used_by": [],
        })
    };
    let networks = json!([network('e', "shop", false), network('f', "site", true)]);
    agent.answers(NETWORKS, Answer::Gives(networks));
    let harness = booted(&agent).await;

    let choices = crate::data(&harness, crate::NETWORK_OPTIONS, json!({ "search": "s" })).await;
    let site = id_of(&harness, "network", "site").await;
    assert_eq!(choices["data"], json!([{ "value": site, "label": "site" }]));
    let foreign = id_of(&harness, "network", "shop").await;
    for (params, key) in [
        (
            json!({ "image": "nginx", "name": "shop" }),
            "containers.container.error.network_foreign",
        ),
        (
            json!({ "image": "nginx", "name": "fresh", "network": foreign }),
            "containers.network.error.id",
        ),
    ] {
        assert_eq!(refused_on_the_network(&harness, params).await, key);
    }
    assert!(rows(&harness, LAST).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_that_failed_names_what_stays_and_forgets_the_values() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    for (key, params, left) in [
        (
            "containers.failed.exists",
            json!({ "name": "magazine" }),
            "volume fresh, network magazine",
        ),
        (
            "containers.failed.exited",
            json!({ "code": 1 }),
            "volume fresh, network magazine, possibly the container magazine itself, stopped in the list, with its name taken",
        ),
    ] {
        agent.answers(MAKE, failed(key, params));
        crate::data(&harness, CREATE, magazine()).await;
        ended(&harness, CREATE, "failed").await;
        let reason = reason(&harness).await;
        assert_eq!(reason["key"], json!("containers.container.error.left"));
        assert_eq!(reason["params"]["left"], json!(left));
    }
    assert_eq!(rows(&harness, SEALED).await, ["-", "-"]);
    nowhere(&harness, &[OPEN_VALUE, SECRET]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_cancelled_while_the_image_is_pulled_makes_nothing() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(PULL, running());
    agent.answers(WAIT, running());
    agent.answers(CANCEL, running());

    let accepted = crate::data(&harness, CREATE, magazine()).await;
    eventually("the pull is asked about", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let task = json!({ "id": accepted["task"]["id"] });
    crate::data(&harness, "task.cancel", task).await;
    eventually("the agent is told to stop", async || {
        !agent.asked(CANCEL).is_empty()
    })
    .await;
    agent.answers(WAIT, failed("containers.failed.interrupted", json!({})));
    ended(&harness, CREATE, "cancelled").await;
    assert_eq!(agent.order(&STEPS), [PULL]);
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_cancelled_right_before_the_panel_stops_is_cancelled_after_the_start() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(PULL, running());
    agent.answers(WAIT, running());
    agent.answers(CANCEL, running());

    let accepted = crate::data(&harness, CREATE, magazine()).await;
    eventually("the pull is asked about", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let task = json!({ "id": accepted["task"]["id"] });
    crate::data(&harness, "task.cancel", task).await;
    eventually("the agent is told to stop", async || {
        !agent.asked(CANCEL).is_empty()
    })
    .await;
    let database = stopped_halfway(harness).await;
    assert_eq!(database.rows(TASKS).await, ["interrupted"]);
    assert_eq!(database.rows(LAST).await, [format!("{CREATE}|sent")]);

    agent.answers(WAIT, failed("containers.failed.interrupted", json!({})));
    let harness = agent.boot_on(database).await;
    ended(&harness, CREATE, "cancelled").await;
    assert_eq!(rows(&harness, TASKS).await, ["cancelled"]);
    assert_eq!(agent.order(&STEPS), [PULL]);
    let told = json!({ "op": agent.asked(PULL)[0]["op"] });
    assert_eq!(agent.asked(CANCEL), [told.clone(), told]);
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_cancelled_before_it_is_sent_is_closed_even_while_the_tasks_drain() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
    let accepted = crate::data(&harness, CREATE, magazine()).await;
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared("LOCK TABLE containers_operation IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("the operations are held");
    drain.resume().expect("the runner is up");
    eventually("the task begins", async || {
        rows(&harness, TASKS).await == ["running"]
    })
    .await;

    let task = json!({ "id": accepted["task"]["id"] });
    crate::data(&harness, "task.cancel", task).await;
    let (quiesced, ()) = tokio::join!(drain.quiesce(Id::generate()), async {
        eventually("the tasks drain", async || {
            drain.is_quiesced().expect("the runner is up")
        })
        .await;
        gate.commit().await.expect("the operations are released");
    });
    let quiesced = quiesced.expect("a quiet panel");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    ended(&harness, CREATE, "cancelled").await;
    assert_eq!(rows(&harness, TASKS).await, ["cancelled"]);
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.container.error.cancelled")
    );
    assert!(agent.order(&STEPS).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_cut_short_goes_on_without_doing_anything_twice() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(WAIT, running());
    crate::data(&harness, CREATE, magazine()).await;
    eventually("the container is being made", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let database = stopped_halfway(harness).await;

    agent.answers(WAIT, done(json!({ "image": new_digest() })));
    let harness = agent.boot_on(database).await;
    ended(&harness, CREATE, "done").await;
    assert_eq!(agent.order(&STEPS), STEPS);
    harness.finish().await;
}

#[tokio::test]
async fn a_creation_cut_short_while_the_image_is_pulled_still_gives_its_values() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(PULL, running());
    agent.answers(WAIT, running());
    crate::data(&harness, CREATE, magazine()).await;
    eventually("the pull is asked about", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let database = stopped_halfway(harness).await;
    assert_eq!(agent.order(&STEPS), [PULL]);

    agent.answers_next(WAIT, done(json!({ "image": new_digest() })));
    for _ in [VOLUME, NETWORK, MAKE] {
        let unknown = Answer::Refuses("containers.failed.not_found", json!({}));
        agent.answers_next(WAIT, unknown);
    }
    agent.answers(WAIT, done(json!({ "container": 4 })));
    let harness = agent.boot_on(database).await;
    ended(&harness, CREATE, "done").await;
    assert_eq!(agent.order(&STEPS), STEPS);
    assert_eq!(
        agent.asked(MAKE)[0]["spec"]["variables"],
        json!([
            { "name": "url", "value": OPEN_VALUE, "secret": false },
            { "name": "mail__auth__pass", "value": SECRET, "secret": true },
        ])
    );
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_values_of_a_creation_are_forgotten_an_hour_after_it_last_moved() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    agent.answers(WAIT, running());
    crate::data(&harness, CREATE, magazine()).await;
    eventually("the container is being made", async || {
        !agent.asked(MAKE).is_empty()
    })
    .await;
    polled(&harness).await;
    assert_ne!(rows(&harness, SEALED).await, ["-"]);

    harness
        .db()
        .execute_unprepared(
            "UPDATE containers_operation SET updated_at = updated_at - interval '61 minutes'",
        )
        .await
        .expect("an older operation");
    polled(&harness).await;
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    agent.answers(WAIT, done(json!({ "container": 4 })));
    ended(&harness, CREATE, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_name_stays_taken_until_the_made_container_is_seen() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    harness.clock().advance(TimeDelta::seconds(1));
    agent.answers(
        "containers.list",
        Answer::Fails("containers.failed.engine_off"),
    );
    crate::data(&harness, CREATE, magazine()).await;
    ended(&harness, CREATE, "done").await;

    let reply = harness.call(Who::Admin, CREATE, magazine()).await;
    let error = reply.error().expect("a refusal");
    assert_eq!(on_field(error, "name"), "containers.container.error.taken");
    harness.finish().await;
}

#[tokio::test]
async fn a_wrong_value_is_refused_on_its_field_before_anything_is_asked() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let twice = json!({
        "variables": [{ "name": "TOKEN", "value": "a" }],
        "secrets": [{ "name": "TOKEN", "value": SECRET }],
    });
    for (change, field, key) in [
        (
            json!({ "image": "No such image" }),
            "image",
            "containers.image.error.reference",
        ),
        (
            json!({ "name": "Magazine" }),
            "name",
            "containers.container.error.name",
        ),
        (
            twice,
            "secrets[0].name",
            "containers.container.error.repeated",
        ),
        (
            json!({ "variables": [{ "name": "1st", "value": "a" }] }),
            "variables[0].name",
            "containers.container.error.variable",
        ),
        (
            json!({ "volumes": [{ "name": "Fresh", "target": "/data" }] }),
            "volumes[0].name",
            "containers.volume.error.name",
        ),
        (
            json!({ "volumes": [{ "name": "fresh", "target": "/proc/a" }] }),
            "volumes[0].target",
            "containers.container.error.target",
        ),
        (
            json!({ "port": 80, "serverPort": 2375 }),
            "serverPort",
            "containers.refusal.port_closed",
        ),
        (
            json!({ "name": "host" }),
            "name",
            "containers.container.error.name_reserved",
        ),
        (
            json!({ "variables": many("OPEN", 200), "secrets": many("HIDDEN", 57) }),
            "secrets",
            "containers.container.error.too_many",
        ),
    ] {
        let mut params = json!({ "image": "nginx", "name": "fresh" });
        for (name, value) in change.as_object().expect("an object") {
            params[name] = value.clone();
        }
        let reply = harness.call(Who::Admin, CREATE, params).await;
        let error = reply.error().expect("a refusal");
        let told: Vec<(&str, Option<&str>)> = error
            .fields
            .iter()
            .map(|field| (field.path.as_str(), field.key.as_deref()))
            .collect();
        assert_eq!(told, [(field, Some(key))]);
        assert!(
            !serde_json::to_string(error)
                .expect("the error")
                .contains(SECRET)
        );
    }
    assert!(rows(&harness, LAST).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn nothing_is_left_of_what_is_asked_of_a_server_that_is_unknown_or_does_not_answer() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let here = rows(&harness, "SELECT id FROM containers_server").await;
    for several in [false, true] {
        if several {
            run(harness.db(), REMOTE).await;
        }
        assert_eq!(
            crate::data(&harness, DEFAULTS, json!({})).await,
            json!({ "server": several.then_some(&here[0]), "severalServers": several })
        );
    }
    for (function, mut params) in [
        (PULL, json!({ "reference": "nginx" })),
        (VOLUME, json!({ "name": "fresh" })),
        (NETWORK, json!({ "name": "fresh" })),
        (CREATE, json!({ "image": "nginx", "name": "fresh" })),
    ] {
        params["server"] = json!("nowhere");
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(
            on_field(error, "server"),
            "containers.container.error.server"
        );
        params["server"] = json!(FAR);
        for _ in 0..2 {
            let key = refused(&harness, function, params.clone()).await;
            assert_eq!(key, NO_ANSWER, "{function}");
        }
    }
    assert!(rows(&harness, LAST).await.is_empty());
    assert!(rows(&harness, TASKS).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn whoever_may_not_read_the_servers_is_told_of_none_and_pulls_to_that_of_the_panel() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    run(harness.db(), REMOTE).await;
    ready(&agent);
    let mut narrow = harness.principal(Who::Admin).clone();
    narrow.scope = Scope::Functions(vec![PULL.to_owned(), DEFAULTS.to_owned()]);

    let told = harness
        .call_as_principal(&narrow, DEFAULTS, json!({}))
        .await;
    assert_eq!(
        told.data(),
        Some(&json!({ "server": null, "severalServers": false }))
    );
    let reference = json!({ "reference": "nginx" });
    let pulled = harness.call_as_principal(&narrow, PULL, reference).await;
    assert!(pulled.error().is_none(), "{:?}", pulled.error());
    ended(&harness, PULL, "done").await;
    assert_eq!(agent.asked(PULL).len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_name_is_taken_only_on_the_server_that_has_it() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    run(harness.db(), REMOTE).await;
    run(
        harness.db(),
        "INSERT INTO containers_container (id, server_id, name, image, kind, shared_ids, status, running, created_at, updated_at) VALUES ('far', 'zz-silent', 'next', 'nginx:1.29', 'own', false, 'running', true, now(), now())",
    )
    .await;
    ready(&agent);
    agent.answers(WAIT, running());
    let here = |name: &str| json!({ "image": "nginx", "name": name });
    let there = |name: &str| json!({ "image": "nginx", "name": name, "server": FAR });

    crate::data(&harness, CREATE, here("shop")).await;
    for name in ["shop", "web"] {
        let key = refused(&harness, CREATE, there(name)).await;
        assert_eq!(key, NO_ANSWER, "{name}");
    }
    let reply = harness.call(Who::Admin, CREATE, there("next")).await;
    let error = reply.error().expect("a refusal");
    assert_eq!(on_field(error, "name"), "containers.container.error.taken");
    crate::data(&harness, CREATE, here("next")).await;

    agent.answers(WAIT, done(json!({ "container": 4 })));
    ended(&harness, CREATE, "done").await;
    assert_eq!(agent.asked(MAKE).len(), 2);
    harness.finish().await;
}

#[tokio::test]
async fn a_network_is_offered_and_joined_only_on_its_own_server() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    run(harness.db(), REMOTE).await;
    run(
        harness.db(),
        "INSERT INTO containers_network (id, server_id, engine_id, name, driver, own, seen_at) VALUES ('n1', 'zz-silent', 'abc', 'site', 'bridge', true, now())",
    )
    .await;
    let here = rows(
        &harness,
        "SELECT id FROM containers_network WHERE server_id <> 'zz-silent'",
    )
    .await;
    let here = here[0].as_str();
    for (query, expected) in [
        (json!({}), vec![here]),
        (json!({ "scope": { "server": "" } }), vec![here]),
        (json!({ "scope": { "server": FAR } }), vec!["n1"]),
        (json!({ "scope": { "server": "nowhere" } }), vec![]),
        (json!({ "values": ["n1"] }), vec![]),
    ] {
        let choices = crate::data(&harness, crate::NETWORK_OPTIONS, query.clone()).await;
        let choices = choices["data"].as_array().expect("the choices").iter();
        let choices: Vec<&Value> = choices.map(|one| &one["value"]).collect();
        assert_eq!(choices, expected, "{query}");
    }

    let joining = |network: &str, server: &str| json!({ "image": "nginx", "name": "shop", "network": network, "server": server });
    for foreign in [joining("n1", ""), joining(here, FAR)] {
        assert_eq!(
            refused_on_the_network(&harness, foreign).await,
            "containers.network.error.id"
        );
    }
    let key = refused(&harness, CREATE, joining("n1", FAR)).await;
    assert_eq!(key, NO_ANSWER);
    assert!(rows(&harness, LAST).await.is_empty());
    harness.finish().await;
}
