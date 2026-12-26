use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::ConnectionTrait;
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_containers_core::api::{
    Accepted, StackEnd, StackLedger, StackOrder, StackOutcome, StackStep, StackValues, known,
    stacks_underway, start_stack,
};
use keel_containers_servers::api::{Server, Servers};
use keel_testkit::{Harness, Who, tokio};

use crate::create::{SEALED, ended, new_digest, nowhere, reason, stopped_halfway};
use crate::support::{
    Agent, Answer, container, done, eventually, failed, hex, id_of, listed, polled, refused, rows,
    running,
};

const APPLY: &str = "trial.stack.apply";
const LOOK: &str = "trial.stack.look";
const PULL: &str = "containers.image.pull";
const VOLUME: &str = "containers.volume.create";
const NETWORK: &str = "containers.network.create";
const FOLDER: &str = "containers.folder.create";
const MAKE: &str = "containers.create";
const REMAKE: &str = "containers.recreate";
const REMOVE: &str = "containers.remove";
const NETWORK_REMOVE: &str = "containers.network.remove";
const GET: &str = "containers.get";
const WAIT: &str = "containers.op.wait";
const OPS: [&str; 7] = [PULL, VOLUME, NETWORK, FOLDER, MAKE, REMAKE, GET];
const NGINX: &str = "docker.io/library/nginx:1.29";
const OPEN_VALUE: &str = "open-value-of-the-shop";
const SECRET: &str = "correct-horse-of-the-shop";
const SETTINGS: &str = "listen-on-port-of-the-shop";
const TOKEN: &str = "token-battery-of-the-shop";
const HIDDEN: [&str; 4] = [OPEN_VALUE, SECRET, SETTINGS, TOKEN];
const ARGS: &str = "SELECT args::text FROM containers_operation";
const MESSAGE: &str = "SELECT coalesce(message, '') FROM task_job ORDER BY id DESC LIMIT 1";

static ENDS: Mutex<Vec<StackEnd>> = Mutex::new(Vec::new());

static TRIAL: ModuleDef = ModuleDef {
    id: "trial",
    version: "0.1.0",
    sdk: VERSION,
    requires: &["containers"],
    migrations: None,
    init: |r| {
        r.provide::<dyn StackLedger>(Arc::new(Ledger))
            .function(apply())
            .function(look());
        Ok(())
    },
};

struct Ledger;

#[async_trait]
impl StackLedger for Ledger {
    async fn closed(&self, tx: &Db, end: &StackEnd) -> Result<()> {
        assert!(tx.is_transaction());
        let mut ends = ENDS.lock().unwrap_or_else(PoisonError::into_inner);
        ends.push(end.clone());
        Ok(())
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "TrialApply")]
struct Asked {
    stack: String,
    steps: String,
    #[serde(default)]
    containers: Vec<String>,
    #[serde(default)]
    volumes: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "TrialLook")]
struct Looked {
    stack: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "TrialSeen")]
struct Seen {
    busy: Vec<String>,
    containers: Vec<String>,
    underway: Option<String>,
}

fn apply() -> FunctionDef {
    function::<Asked, Accepted>(APPLY)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Asked>| async move {
            let asked = call.params();
            let steps: Vec<StackStep> = serde_json::from_str(&asked.steps)?;
            let order = StackOrder {
                server: here(&call).await?,
                stack: asked.stack.clone(),
                name: "shop".to_owned(),
                function: APPLY,
                steps,
                values: values()?,
                containers: asked.containers.clone(),
                new_containers: Vec::new(),
                volumes: asked.volumes.clone(),
                networks: Vec::new(),
            };
            assert!(
                HIDDEN
                    .iter()
                    .all(|value| !format!("{order:?}").contains(value))
            );
            start_stack(&call, order).await
        })
}

fn look() -> FunctionDef {
    function::<Looked, Seen>(LOOK)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Looked>| async move {
            let known = known(&call, &here(&call).await?.id).await?;
            let stack = &call.params().stack;
            let mut underway = stacks_underway(&call, std::slice::from_ref(stack)).await?;
            let busy = known.containers.into_iter().filter(|one| one.is_busy);
            Ok(Seen {
                busy: known.busy,
                containers: busy.map(|one| one.name).collect(),
                underway: underway.remove(stack).map(|one| one.function),
            })
        })
}

async fn here<P>(call: &Call<P>) -> Result<Server> {
    let server = call.require::<dyn Servers>()?.local(call.db()).await?;
    server.ok_or_else(|| KeelError::not_found("trial.error.server"))
}

fn values() -> Result<StackValues> {
    Ok(serde_json::from_value(json!({
        "variables": { "web": [
            { "name": "URL", "value": OPEN_VALUE, "secret": false },
            { "name": "PASSWORD", "value": SECRET, "secret": true },
        ] },
        "files": {
            "site.conf": { "content": SETTINGS, "secret": false },
            "token": { "content": TOKEN, "secret": true },
        },
    }))?)
}

fn pull() -> Value {
    json!({ "pull": { "reference": NGINX } })
}

fn spec(service: &str) -> Value {
    json!({
        "name": format!("shop-{service}"), "image": { "reference": NGINX }, "restart": "always",
        "files": [{ "name": "site.conf", "target": "/etc/site.conf" }],
        "secrets": [{ "name": "token", "target": "/run/token" }],
    })
}

fn create(service: &str) -> Value {
    json!({ "create": { "service": service, "spec": spec(service) } })
}

fn wait(service: &str, id: Option<String>, until: &str) -> Value {
    let name = format!("shop-{service}");
    json!({ "wait": { "service": service, "name": name, "id": id, "until": until } })
}

fn asked(stack: &str, steps: &[Value]) -> Value {
    json!({ "stack": stack, "steps": json!(steps).to_string() })
}

fn made(digit: char) -> Answer {
    done(json!({ "container": 4, "id": hex(digit), "image": new_digest() }))
}

fn seen(status: &str, health: Option<&str>, code: i64, restart: &str) -> Answer {
    let mut one = container("shop-web", '9', "own", status == "running");
    one["status"] = json!(status);
    one["health"] = json!(health);
    one["exit_code"] = json!(code);
    one["spec"] = json!({
        "name": "shop-web", "image": { "reference": NGINX }, "restart": restart,
    });
    one["previous"] = Value::Null;
    one["mounts"] = json!([]);
    Answer::Gives(one)
}

fn ends_of(stack: &str) -> Vec<StackEnd> {
    let ends = ENDS.lock().unwrap_or_else(PoisonError::into_inner);
    let named = ends.iter().filter(|end| end.stack == stack);
    named.cloned().collect()
}

fn end_of(stack: &str) -> StackEnd {
    let mut ends = ends_of(stack);
    assert_eq!(ends.len(), 1, "{ends:?}");
    ends.remove(0)
}

fn services(named: &[(&str, char)]) -> BTreeMap<String, String> {
    let named = named.iter();
    named
        .map(|(service, digit)| ((*service).to_owned(), hex(*digit)))
        .collect()
}

async fn booted(agent: &Agent) -> Harness {
    agent.answers(PULL, done(json!({ "image": new_digest() })));
    for op in [VOLUME, NETWORK, FOLDER, NETWORK_REMOVE] {
        agent.answers(op, Answer::Gives(json!({ "container": null })));
    }
    agent.answers(MAKE, made('9'));
    let harness = agent.boot_with(&TRIAL).await;
    polled(&harness).await;
    harness
}

async fn asked_again(agent: &Agent, op: &str) {
    let before = agent.asked(op).len();
    eventually("the agent is asked", async || {
        agent.asked(op).len() > before
    })
    .await;
}

async fn cancel(harness: &Harness, accepted: &Value) {
    let task = json!({ "id": accepted["task"]["id"] });
    crate::data(harness, "task.cancel", task).await;
}

async fn moved_back(harness: &Harness, column: &str, minutes: u32) {
    let sql = format!(
        "UPDATE containers_operation SET {column} = {column} - interval '{minutes} minutes'"
    );
    let db = harness.db();
    db.execute_unprepared(&sql).await.expect("an older row");
}

#[tokio::test]
async fn the_steps_go_in_order_and_the_values_reach_the_agent_only() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers(MAKE, running());
    agent.answers(WAIT, running());
    agent.answers(GET, seen("running", Some("healthy"), 0, "always"));
    let steps = [
        pull(),
        json!({ "volume": { "name": "shop_data" } }),
        json!({ "network": { "name": "shop_default" } }),
        json!({ "folder": { "folder": "media", "uid": 1000, "gid": 100 } }),
        create("web"),
        wait("web", None, "up"),
    ];

    let accepted = crate::data(&harness, APPLY, asked("order", &steps)).await;
    eventually("the container is being made", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let sealed = rows(&harness, SEALED).await.remove(0);
    assert_ne!(sealed, "-");
    let args = rows(&harness, ARGS).await.remove(0);
    assert!(HIDDEN.iter().all(|value| !args.contains(value)), "{args}");
    assert!(args.contains("site.conf"), "{args}");

    agent.answers(WAIT, made('9'));
    ended(&harness, APPLY, "done").await;
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    let mut hidden = HIDDEN.to_vec();
    hidden.push(&sealed);
    nowhere(&harness, &hidden).await;
    assert_eq!(
        agent.order(&OPS),
        [PULL, VOLUME, NETWORK, FOLDER, MAKE, GET]
    );
    assert_eq!(agent.asked(NETWORK)[0]["internal"], json!(false));
    let folder = agent.asked(FOLDER).remove(0);
    assert_eq!(folder["stack"], json!("shop"));
    assert_eq!(folder["inside"], json!({ "uid": 1000, "gid": 100 }));
    assert_eq!(agent.asked(GET), [json!({ "id": hex('9') })]);
    let make = agent.asked(MAKE).remove(0);
    assert_ne!(make["op"], accepted["operation"]);
    assert_eq!(
        make,
        json!({
            "op": make["op"], "stack": "shop", "service": "web", "start": true,
            "files": [
                { "name": "site.conf", "content": SETTINGS, "secret": false },
                { "name": "token", "content": TOKEN, "secret": true },
            ],
            "spec": {
                "name": "shop-web", "image": { "reference": NGINX, "digest": new_digest() },
                "variables": [
                    { "name": "URL", "value": OPEN_VALUE, "secret": false },
                    { "name": "PASSWORD", "value": SECRET, "secret": true },
                ],
                "secrets": [{ "name": "token", "target": "/run/token" }],
                "files": [{ "name": "site.conf", "target": "/etc/site.conf" }],
                "init": false, "read_only": false, "restart": "always",
            },
        })
    );
    let end = StackEnd {
        stack: "order".to_owned(),
        function: APPLY.to_owned(),
        outcome: StackOutcome::Done,
        reason: None,
        made: services(&[("web", '9')]),
        removed: Vec::new(),
        touched: true,
    };
    assert_eq!(ends_of("order"), [end]);
    harness.finish().await;
}

#[tokio::test]
async fn after_a_break_the_closed_steps_are_not_repeated_and_the_values_are_still_there() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers(MAKE, running());
    agent.answers(WAIT, running());
    let steps = [
        pull(),
        json!({ "volume": { "name": "shop_data" } }),
        create("web"),
        create("db"),
    ];
    crate::data(&harness, APPLY, asked("break", &steps)).await;
    eventually("the container is being made", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    let database = stopped_halfway(harness).await;

    let unknown = Answer::Refuses("containers.failed.not_found", json!({}));
    agent.answers_next(WAIT, unknown);
    agent.answers(WAIT, made('9'));
    let harness = agent.boot_on_with(database, &TRIAL).await;
    ended(&harness, APPLY, "done").await;
    assert_eq!(agent.order(&OPS), [PULL, VOLUME, MAKE, MAKE, MAKE]);
    let made = agent.asked(MAKE);
    assert_eq!(made[0], made[1]);
    assert_eq!(
        made[1]["spec"]["image"]["digest"],
        json!(new_digest()),
        "{made:?}"
    );
    assert_eq!(made[1]["spec"]["variables"][1]["value"], json!(SECRET));
    assert_eq!(made[2]["service"], json!("db"));
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_first_failure_stops_the_plan_and_names_what_is_changed() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers_next(MAKE, made('1'));
    agent.answers_next(MAKE, made('2'));
    let exited = failed("containers.failed.exited", json!({ "code": 1 }));
    agent.answers_next(MAKE, exited);
    let mut steps = vec![pull(), json!({ "volume": { "name": "shop_data" } })];
    steps.extend(["one", "two", "three", "four", "five"].map(create));

    crate::data(&harness, APPLY, asked("third", &steps)).await;
    ended(&harness, APPLY, "failed").await;
    assert_eq!(agent.asked(MAKE).len(), 3);
    let end = end_of("third");
    assert_eq!(end.outcome, StackOutcome::Failed);
    assert_eq!(end.made, services(&[("one", '1'), ("two", '2')]));
    assert!(end.touched);
    let cause = "shop-three: The container stopped right after the start with the code 1. Already changed: shop-one, shop-two, shop-three. The others work as before";
    let reason = reason(&harness).await;
    assert_eq!(
        reason,
        json!({
            "key": "containers.container.error.left",
            "params": { "left": "volume shop_data", "cause": cause },
        })
    );
    assert_eq!(serde_json::to_value(end.reason).expect("a reason"), reason);
    nowhere(&harness, &HIDDEN).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_recreated_container_is_told_by_its_new_number_or_as_put_back() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let recreate = json!({ "service": "web", "id": hex('a'), "spec": spec("web") });
    let steps = [pull(), json!({ "recreate": recreate })];
    agent.answers(REMAKE, running());
    agent.answers(WAIT, made('9'));
    let new = json!({ "container": 1, "id": hex('9'), "image": new_digest() });
    let sick = json!({ "key": "containers.failed.not_healthy", "params": {} });
    for (stack, outcome, state, numbers) in [
        ("new", json!({ "done": new }), "done", vec![("web", '9')]),
        ("former", json!({ "failed": sick }), "failed", Vec::new()),
    ] {
        let view = json!({ "step": "commit", "outcome": outcome });
        agent.answers("containers.update.state", Answer::Gives(view));
        crate::data(&harness, APPLY, asked(stack, &steps)).await;
        ended(&harness, APPLY, state).await;
        let end = end_of(stack);
        assert!(end.touched);
        assert_eq!(end.made, services(&numbers));
    }
    let asked = agent.asked(REMAKE).remove(0);
    assert_eq!(asked["id"], json!(hex('a')));
    assert_eq!(asked["files"][1]["content"], json!(TOKEN));
    assert_eq!(asked["spec"]["variables"][1]["value"], json!(SECRET));
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.container.error.stack_untouched")
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_image_that_is_not_downloaded_leaves_the_containers_alone() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers(PULL, failed("containers.failed.engine_refused", json!({})));

    let steps = [pull(), create("web")];
    crate::data(&harness, APPLY, asked("image", &steps)).await;
    ended(&harness, APPLY, "failed").await;
    assert!(agent.asked(MAKE).is_empty());
    let end = end_of("image");
    assert!(!end.touched && end.made.is_empty());
    let reason = reason(&harness).await;
    assert_eq!(
        reason["key"],
        json!("containers.container.error.stack_untouched")
    );
    assert_eq!(reason["params"]["name"], json!(NGINX));
    harness.finish().await;
}

#[tokio::test]
async fn a_cancel_lets_the_present_step_end_and_begins_no_other() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers(MAKE, running());
    agent.answers(WAIT, running());
    let steps = [pull(), create("web"), create("db")];
    let accepted = crate::data(&harness, APPLY, asked("between", &steps)).await;
    eventually("the container is being made", async || {
        !agent.asked(WAIT).is_empty()
    })
    .await;
    cancel(&harness, &accepted).await;
    agent.answers(WAIT, made('9'));
    ended(&harness, APPLY, "cancelled").await;
    assert_eq!(agent.asked(MAKE).len(), 1);
    let end = end_of("between");
    assert_eq!(end.outcome, StackOutcome::Cancelled);
    assert_eq!(end.made, services(&[("web", '9')]));
    assert!(end.touched);
    assert_eq!(rows(&harness, SEALED).await, ["-"]);

    agent.answers(GET, seen("running", Some("starting"), 0, "always"));
    let steps = [wait("web", Some(hex('9')), "healthy")];
    let accepted = crate::data(&harness, APPLY, asked("waiting", &steps)).await;
    let shown = "Service 1 of 1: Waiting for the container";
    eventually("the step is shown", async || {
        rows(&harness, MESSAGE).await == [shown]
    })
    .await;
    cancel(&harness, &accepted).await;
    ended(&harness, APPLY, "cancelled").await;
    let end = end_of("waiting");
    assert_eq!(end.outcome, StackOutcome::Cancelled);
    assert!(!end.touched);
    harness.finish().await;
}

#[tokio::test]
async fn waiting_ends_by_what_the_container_does() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let steps = [wait("web", Some(hex('9')), "up")];
    for (place, (view, state, cause)) in [
        (seen("running", Some("healthy"), 0, "always"), "done", ""),
        (
            seen("running", Some("unhealthy"), 0, "always"),
            "failed",
            "The container reports that it is unhealthy",
        ),
        (seen("exited", None, 0, "no"), "done", ""),
        (
            seen("exited", None, 1, "no"),
            "failed",
            "The container stopped right after the start with the code 1",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        agent.answers(GET, view);
        let stack = format!("wait-{place}");
        crate::data(&harness, APPLY, asked(&stack, &steps)).await;
        ended(&harness, APPLY, state).await;
        if state == "failed" {
            assert_eq!(reason(&harness).await["params"]["cause"], json!(cause));
        }
        assert!(!end_of(&stack).touched);
    }

    agent.answers(GET, seen("running", None, 0, "always"));
    crate::data(&harness, APPLY, asked("wait-steady", &steps)).await;
    asked_again(&agent, GET).await;
    asked_again(&agent, GET).await;
    assert!(ends_of("wait-steady").is_empty());
    harness.clock().advance(TimeDelta::seconds(10));
    ended(&harness, APPLY, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_stack_holds_its_containers_and_volumes_until_it_ends() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let web = id_of(&harness, "container", "web").await;
    let volume = id_of(&harness, "volume", "data").await;
    agent.answers(GET, seen("running", Some("starting"), 0, "always"));
    let order = |stack: &str, containers: &[&String], volumes: &[&str]| {
        let mut order = asked(stack, &[wait("web", Some(hex('a')), "healthy")]);
        order["containers"] = json!(containers);
        order["volumes"] = json!(volumes);
        order
    };
    let offered = async |list: &str, id: &str, flag: &str| {
        let page = listed(&harness, list).await;
        let rows = page["data"].as_array().expect("the rows");
        let row = rows.iter().find(|row| row["id"] == json!(id));
        row.expect("the row")[flag].clone()
    };
    let (containers, volumes) = ("containers.container.list", "containers.volume.list");

    crate::data(&harness, APPLY, order("held", &[&web], &["data"])).await;
    assert_eq!(offered(containers, &web, "canStop").await, json!(false));
    assert_eq!(offered(volumes, &volume, "canRemove").await, json!(false));
    let look = json!({ "stack": "held" });
    assert_eq!(
        crate::data(&harness, LOOK, look.clone()).await,
        json!({ "busy": ["data"], "containers": ["web"], "underway": APPLY })
    );
    for (function, params) in [
        (APPLY, order("held", &[], &[])),
        (APPLY, order("other", &[&web], &[])),
        (APPLY, order("other", &[], &["data"])),
        ("containers.container.stop", json!({ "id": web })),
        ("containers.volume.remove", json!({ "id": volume })),
    ] {
        assert_eq!(
            refused(&harness, function, params).await,
            "containers.failed.in_progress"
        );
    }

    agent.answers(GET, seen("running", Some("healthy"), 0, "always"));
    ended(&harness, APPLY, "done").await;
    assert_eq!(offered(containers, &web, "canStop").await, json!(true));
    assert_eq!(
        crate::data(&harness, LOOK, look).await,
        json!({ "busy": [], "containers": [], "underway": null })
    );
    harness.finish().await;
}

#[tokio::test]
async fn only_an_operation_that_moved_within_an_hour_goes_on() {
    for (stack, minutes, state, number) in [("fresh", 50, "done", 2), ("stale", 61, "failed", 1)] {
        let agent = Agent::start();
        let harness = booted(&agent).await;
        agent.answers(MAKE, running());
        agent.answers(WAIT, running());
        let steps = [pull(), create("web"), create("db")];
        crate::data(&harness, APPLY, asked(stack, &steps)).await;
        eventually("the container is being made", async || {
            !agent.asked(WAIT).is_empty()
        })
        .await;
        moved_back(&harness, "created_at", 180).await;
        moved_back(&harness, "updated_at", minutes).await;
        let database = stopped_halfway(harness).await;

        agent.answers(WAIT, made('9'));
        let harness = agent.boot_on_with(database, &TRIAL).await;
        ended(&harness, APPLY, state).await;
        assert_eq!(agent.asked(MAKE).len(), number, "{stack}");
        assert_eq!(rows(&harness, SEALED).await, ["-"]);
        assert_eq!(end_of(stack).made["web"], hex('9'));
        if state == "failed" {
            let params = &reason(&harness).await["params"];
            assert_eq!(params["name"], json!("shop-db"));
            assert_eq!(params["changed"], json!("shop-web"));
        }
        harness.finish().await;
    }
}

#[tokio::test]
async fn a_container_already_gone_is_removed_and_a_network_that_stays_fails_nothing() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    agent.answers_next(REMOVE, failed("containers.failed.not_found", json!({})));
    agent.answers_next(REMOVE, failed("containers.failed.no_container", json!({})));
    let used = Answer::Refuses("containers.failed.engine_conflict", json!({}));
    agent.answers(NETWORK_REMOVE, used);
    let steps = [
        json!({ "remove": { "service": "old", "name": "shop-old", "container": { "number": 7 } } }),
        json!({ "remove": { "service": "web", "name": "shop-web", "container": { "id": hex('9') } } }),
        json!({ "remove_network": { "name": "shop_default", "id": hex('f') } }),
    ];

    crate::data(&harness, APPLY, asked("gone", &steps)).await;
    ended(&harness, APPLY, "done").await;
    let removed = agent.asked(REMOVE);
    assert_eq!(removed[0]["container"], json!({ "number": 7 }));
    assert_eq!(removed[1]["container"], json!({ "id": hex('9') }));
    assert_eq!(end_of("gone").removed, ["old", "web"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_plan_with_a_value_in_the_open_or_without_an_image_is_not_written() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let mut open = create("web");
    open["create"]["spec"]["variables"] = json!([{ "name": "A", "value": "b" }]);
    for steps in [vec![pull(), open], vec![create("web")]] {
        let reply = harness.call(Who::Admin, APPLY, asked("open", &steps)).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.code, ErrorCode::Internal, "{error:?}");
    }
    assert!(rows(&harness, ARGS).await.is_empty());
    harness.finish().await;
}
