use keel::prelude::*;
use keel::sdk::serde_json;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, tokio};

use crate::create::{SEALED, ended, new_digest, nowhere, reason};
use crate::publications::error;
use crate::support::{
    Agent, Answer, container, done, eventually, failed, hex, listed, listing, own, polled, record,
    refused, rows, running,
};
use crate::{PANEL_SERVER, data, run};

const SAVE: &str = "containers.stack.save";
const GET: &str = "containers.stack.get";
const PLAN: &str = "containers.stack.plan";
const APPLY: &str = "containers.stack.apply";
const START: &str = "containers.stack.start";
const STOP: &str = "containers.stack.stop";
const RESTART: &str = "containers.stack.restart";
const REMOVE: &str = "containers.stack.remove";
const DELETE: &str = "containers.stack.delete";
const LIST: &str = "containers.stack.list";
const OP_PULL: &str = "containers.image.pull";
const OP_VOLUME: &str = "containers.volume.create";
const OP_NETWORK: &str = "containers.network.create";
const OP_FOLDER: &str = "containers.folder.create";
const OP_MAKE: &str = "containers.create";
const OP_REMAKE: &str = "containers.recreate";
const OP_START: &str = "containers.start";
const OP_STOP: &str = "containers.stop";
const OP_RESTART: &str = "containers.restart";
const OP_REMOVE: &str = "containers.remove";
const OP_UNLINK: &str = "containers.network.remove";
const OP_GET: &str = "containers.get";
const OP_WAIT: &str = "containers.op.wait";
const OP_ADDRESSES: &str = "containers.addresses";
const OP_STATE: &str = "containers.update.state";
const CONTAINERS: &str = "containers.list";
const OPS: [&str; 13] = [
    OP_PULL,
    OP_VOLUME,
    OP_NETWORK,
    OP_FOLDER,
    OP_MAKE,
    OP_REMAKE,
    OP_START,
    OP_STOP,
    OP_RESTART,
    OP_REMOVE,
    OP_UNLINK,
    OP_GET,
    "containers.volume.remove",
];
const PASSWORD: &str = "correct-horse-of-the-shop";
const TOKEN: &str = "token-battery-of-the-shop";
const ARGS: &str = "SELECT args::text FROM containers_operation";
const LEFT: &str = "SELECT coalesce(applying_sealed, '-') FROM containers_stack";
const STATES: &str = "SELECT state FROM containers_operation";
const NUMBERS: &str = "SELECT id || ' ' || engine_id FROM containers_container";
const APPLIED: &str = "SELECT after::text FROM audit_call WHERE function = 'containers.stack.apply' AND status = 'committed'";
const FILE: &str = "services:
  web:
    image: nginx:1.29
    user: 1000:100
    ports: ['8080:80']
    volumes: ['./media:/media', './token:/run/token:ro']
    depends_on:
      db: { condition: service_healthy }
  db:
    image: postgres:17
    environment:
      PASSWORD: ${PASSWORD}
    volumes: ['data:/var/lib/postgresql/data']
    healthcheck: { test: [CMD, pg_isready] }
    stop_grace_period: 20s
volumes:
  data:
";

struct Shop {
    agent: Agent,
    harness: Harness,
    id: String,
    revision: i64,
}

impl Shop {
    async fn saved(file: &str) -> Self {
        let agent = Agent::start();
        agent.answers(OP_PULL, done(json!({ "image": new_digest() })));
        for op in [OP_VOLUME, OP_NETWORK, OP_FOLDER, OP_UNLINK] {
            agent.answers(op, Answer::Gives(json!({ "container": null })));
        }
        for op in [OP_START, OP_STOP, OP_RESTART, OP_REMOVE] {
            agent.answers(op, done(json!({ "container": 1 })));
        }
        let mut healthy = container("shop-db", '1', "own", true);
        healthy["health"] = json!("healthy");
        healthy["previous"] = Value::Null;
        healthy["mounts"] = json!([]);
        healthy["spec"] = json!({
            "name": "shop-db", "image": { "reference": "docker.io/library/postgres:17" },
            "restart": "always",
        });
        agent.answers(OP_GET, Answer::Gives(healthy));
        let harness = agent.boot().await;
        polled(&harness).await;
        let mut shop = Self {
            agent,
            harness,
            id: String::new(),
            revision: 0,
        };
        shop.save(file).await;
        shop
    }

    async fn applied(file: &str, services: &[(&str, char)]) -> Self {
        let shop = Self::saved(file).await;
        for (_, digit) in services {
            shop.agent.answers_next(OP_MAKE, made(*digit));
        }
        let accepted = shop.apply().await;
        assert_eq!(accepted["name"], json!("shop"));
        shop.ended(APPLY, "done").await;
        let up = services.iter();
        let up = up.map(|(service, digit)| placed(service, *digit, true));
        shop.sees(up.collect()).await;
        shop
    }

    async fn save(&mut self, file: &str) -> Value {
        let server = rows(&self.harness, PANEL_SERVER).await.remove(0);
        let is_new = self.revision == 0;
        let given = json!({
            "server": server, "name": "shop", "file": file,
            "variables": [{ "name": "PASSWORD", "value": PASSWORD, "secret": true }],
            "files": [{ "name": "token", "content": TOKEN, "secret": true }],
            "stack": (!is_new).then_some(&self.id),
            "revision": (!is_new).then_some(self.revision),
        });
        let saved = data(&self.harness, SAVE, given).await;
        saved["id"]
            .as_str()
            .expect("an id")
            .clone_into(&mut self.id);
        self.revision = saved["revision"].as_i64().expect("a revision");
        saved
    }

    fn pick(&self) -> Value {
        json!({ "id": self.id })
    }

    async fn shown(&self) -> Value {
        data(&self.harness, GET, self.pick()).await
    }

    async fn plan(&self) -> Value {
        data(&self.harness, PLAN, self.pick()).await
    }

    async fn deeds(&self) -> Vec<Value> {
        let plan = self.plan().await;
        let changes = plan["checked"]["changes"].as_array().expect("changes");
        let changes = changes.iter();
        changes
            .map(|change| json!([change["action"], change["name"], change["why"]]))
            .collect()
    }

    async fn asked(&self) -> Value {
        let plan = self.plan().await;
        assert!(plan["plan"].is_string(), "{plan}");
        json!({ "id": self.id, "revision": plan["revision"], "plan": plan["plan"] })
    }

    async fn apply(&self) -> Value {
        data(&self.harness, APPLY, self.asked().await).await
    }

    async fn ended(&self, function: &str, state: &str) {
        ended(&self.harness, function, state).await;
        assert_eq!(
            rows(&self.harness, SEALED).await.last(),
            Some(&"-".to_owned())
        );
        assert!(
            rows(&self.harness, LEFT)
                .await
                .iter()
                .all(|left| left == "-")
        );
    }

    async fn sees(&self, containers: Vec<Value>) {
        let world = listing(containers, vec![]);
        self.agent.answers(CONTAINERS, Answer::Gives(world));
        let volume =
            json!({ "name": "shop_data", "driver": "local", "is_ours": true, "used_by": [] });
        let volumes = Answer::Gives(json!([volume]));
        self.agent.answers("containers.volume.list", volumes);
        let network = json!({
            "id": hex('f'), "name": "shop_default", "driver": "bridge", "is_ours": true,
            "used_by": [],
        });
        let networks = Answer::Gives(json!([network]));
        self.agent.answers("containers.network.list", networks);
        polled(&self.harness).await;
    }

    fn done_since(&self, before: usize) -> Vec<String> {
        self.agent.order(&OPS).split_off(before)
    }

    fn looks_beside_polls(&self) -> Option<usize> {
        let polls = self.agent.asked("containers.problems").len();
        self.agent.asked(OP_ADDRESSES).len().checked_sub(polls)
    }

    fn done_by_now(&self) -> usize {
        self.agent.order(&OPS).len()
    }

    async fn refused(&self, function: &str, params: Value) -> String {
        refused(&self.harness, function, params).await
    }
}

fn made(digit: char) -> Answer {
    done(json!({ "container": 4, "id": hex(digit), "image": new_digest() }))
}

fn placed(service: &str, digit: char, is_running: bool) -> Value {
    let number = digit.to_digit(16).expect("a digit");
    let name = format!("shop-{service}");
    let mut one = own(&name, digit, is_running, number);
    let want = if is_running { "running" } else { "stopped" };
    one["record"] = record(number, &name, want);
    one["record"]["stack"] = json!("shop");
    one["record"]["service"] = json!(service);
    one
}

fn three() -> String {
    let service = |name: &str| format!("  {name}:\n    image: nginx:1.29\n");
    format!(
        "services:\n{}",
        ["one", "two", "three"].map(service).concat()
    )
}

#[tokio::test]
async fn a_stack_is_applied_as_it_was_looked_at_and_a_later_edit_waits_its_turn() {
    let mut shop = Shop::saved(FILE).await;
    let plan = shop.plan().await;
    assert_eq!(
        shop.deeds().await,
        [
            json!(["create", "shop-web", null]),
            json!(["create", "shop-db", null]),
            json!(["create", "shop_data", null]),
            json!(["create", "shop_default", null]),
        ]
    );
    assert_eq!(
        plan["checked"]["folders"],
        json!([{ "name": "media", "uid": 1000, "gid": 100 }])
    );
    let asked = shop.asked().await;
    let before = shop.done_by_now();
    shop.agent.answers(OP_MAKE, running());
    shop.agent.answers(OP_WAIT, running());
    data(&shop.harness, APPLY, asked.clone()).await;
    eventually("a container is being made", async || {
        !shop.agent.asked(OP_WAIT).is_empty()
    })
    .await;
    let args = rows(&shop.harness, ARGS).await.concat();
    assert!(!args.contains(PASSWORD) && !args.contains(TOKEN), "{args}");
    shop.save(&FILE.replace("nginx:1.29", "nginx:1.30")).await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("working"));
    assert_eq!(shown["operation"]["function"], json!(APPLY));
    assert_eq!(shown["canStop"], json!(false));
    for (function, params) in [
        (DELETE, shop.pick()),
        (REMOVE, shop.pick()),
        (APPLY, asked.clone()),
    ] {
        let key = shop.refused(function, params).await;
        assert_eq!(key, "containers.failed.in_progress");
    }

    shop.agent.answers(OP_MAKE, made('2'));
    shop.agent.answers(OP_WAIT, made('1'));
    shop.ended(APPLY, "done").await;
    assert_eq!(
        shop.done_since(before),
        [
            OP_PULL, OP_PULL, OP_VOLUME, OP_NETWORK, OP_FOLDER, OP_MAKE, OP_GET, OP_MAKE, OP_GET,
            OP_GET,
        ]
    );
    let make = shop.agent.asked(OP_MAKE);
    assert_eq!(make[0]["service"], json!("db"));
    assert_eq!(make[0]["spec"]["variables"][0]["value"], json!(PASSWORD));
    assert_eq!(make[1]["files"][0]["content"], json!(TOKEN));
    assert_eq!(make[1]["files"][0]["secret"], json!(true));

    shop.sees(vec![placed("db", '1', true), placed("web", '2', true)])
        .await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("running"));
    assert_eq!(shown["appliedFile"], json!(FILE));
    assert_eq!(shown["volumes"], json!(["shop_data"]));
    assert_eq!(shown["containers"][0]["service"], json!("db"));
    assert_eq!(shown["operation"], Value::Null);
    assert_eq!(shown["canRemove"], json!(true));
    let next = shop.plan().await;
    let web = &next["checked"]["changes"][0];
    assert_eq!(web["action"], json!("recreate"));
    assert_eq!(web["reasons"][0]["now"], json!("nginx:1.30"));
    assert_eq!(next["checked"]["changes"][1]["action"], json!("keep"));

    let old = shop.asked().await;
    shop.save(FILE).await;
    let key = shop.refused(APPLY, old).await;
    assert_eq!(key, "containers.stack.error.changed");
    let kept = shop.plan().await;
    let changes = kept["checked"]["changes"].as_array().expect("changes");
    assert!(changes.iter().all(|one| one["action"] == json!("keep")));
    let key = shop.refused(APPLY, shop.asked().await).await;
    assert_eq!(key, "containers.stack.error.nothing_to_do");
    let told = format!("{plan} {shown} {next} {kept}");
    assert!(!told.contains(PASSWORD) && !told.contains(TOKEN), "{told}");
    nowhere(&shop.harness, &[PASSWORD, TOKEN]).await;
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_failed_apply_leaves_the_rest_to_the_next_one() {
    let shop = Shop::saved(&three()).await;
    for digit in ['1', '2'] {
        shop.agent.answers_next(OP_MAKE, made(digit));
    }
    let exited = failed("containers.failed.exited", json!({ "code": 1 }));
    shop.agent.answers_next(OP_MAKE, exited);
    shop.apply().await;
    shop.ended(APPLY, "failed").await;
    let mut fallen = placed("three", '3', false);
    fallen["exit_code"] = json!(1);
    fallen["record"]["want"] = json!("running");
    let up = |service: &str, digit: char| placed(service, digit, true);
    shop.sees(vec![up("one", '1'), up("two", '2'), fallen])
        .await;

    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("partial"));
    let error = shown["error"].as_str().expect("the words");
    assert!(error.contains("shop-three"), "{error}");
    let list = listed(&shop.harness, LIST).await;
    assert_eq!(list["data"][0]["note"], shown["error"]);
    assert_eq!(list["data"][0]["state"], json!("partial"));
    assert_eq!(
        shop.deeds().await[..3],
        [
            json!(["keep", "shop-one", null]),
            json!(["keep", "shop-two", null]),
            json!(["recreate", "shop-three", "again"]),
        ]
    );

    shop.agent.answers(OP_REMAKE, running());
    shop.agent.answers(OP_WAIT, made('4'));
    let new = json!({ "container": 3, "id": hex('4'), "image": new_digest() });
    let view = json!({ "step": "commit", "outcome": { "done": new } });
    shop.agent.answers(OP_STATE, Answer::Gives(view));
    shop.apply().await;
    shop.ended(APPLY, "done").await;
    assert_eq!(shop.agent.asked(OP_REMAKE)[0]["id"], json!(hex('3')));
    let up = vec![up("one", '1'), up("two", '2'), up("three", '4')];
    shop.sees(up).await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("running"));
    assert_eq!(shown["error"], Value::Null);
    let deeds = shop.deeds().await;
    assert!(
        deeds.iter().all(|deed| deed[0] == json!("keep")),
        "{deeds:?}"
    );
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_server_that_moved_refuses_the_plan_and_foreign_things_stand_in_the_way() {
    let mut shop = Shop::applied(FILE, &[("db", '1'), ("web", '2')]).await;
    shop.save(&FILE.replace("nginx:1.29", "nginx:1.30")).await;
    let old = shop.asked().await;
    let web = placed("web", '7', true);
    shop.sees(vec![placed("db", '1', true), web.clone()]).await;
    let key = shop.refused(APPLY, old).await;
    assert_eq!(key, "containers.stack.error.plan_changed");
    let deeds = shop.deeds().await;
    assert_eq!(deeds[0], json!(["recreate", "shop-web", "apart"]));

    let mut foreign = container("other", 'd', "foreign", true);
    foreign["labels"] = json!({ "com.docker.compose.project": "shop" });
    let holder = own("shop-db", '8', true, 8);
    shop.sees(vec![web, foreign, holder]).await;
    let plan = shop.plan().await;
    assert_eq!(plan["plan"], Value::Null);
    assert_eq!(plan["checked"]["applicable"], json!(true));
    assert_eq!(
        plan["checked"]["blocked"],
        json!([
            { "key": "containers.stack.error.foreign", "params": { "name": "shop" } },
            { "key": "containers.container.error.taken", "params": { "name": "shop-db" } },
        ])
    );
    let asked = json!({ "id": shop.id, "revision": shop.revision, "plan": "0" });
    let key = shop.refused(APPLY, asked).await;
    assert_eq!(key, "containers.stack.error.not_applicable");
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_service_that_holds_a_port_goes_before_the_one_that_takes_it() {
    let port = |name: &str, port: u16| {
        format!("  {name}:\n    image: nginx:1.29\n    ports: ['{port}:80']\n")
    };
    let old = format!("services:\n{}{}", port("old", 8080), port("late", 8081));
    let mut shop = Shop::applied(&old, &[("old", '1'), ("late", '2')]).await;
    shop.save(&format!("services:\n{}", port("new", 8080)))
        .await;
    shop.agent.answers(OP_MAKE, made('3'));
    let before = shop.done_by_now();
    shop.apply().await;
    shop.ended(APPLY, "done").await;
    assert_eq!(
        shop.done_since(before),
        [OP_PULL, OP_REMOVE, OP_MAKE, OP_GET, OP_REMOVE]
    );
    let removed = shop.agent.asked(OP_REMOVE);
    assert_eq!(removed[0]["container"], json!({ "id": hex('1') }));
    assert_eq!(removed[1]["container"], json!({ "id": hex('2') }));
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_port_that_two_services_would_hold_at_once_is_told_before_the_apply() {
    let two = |first: u16, second: u16| {
        let service = |name: &str, port: u16| {
            format!("  {name}:\n    image: nginx:1.29\n    ports: ['{port}:80']\n")
        };
        let services = [service("first", first), service("second", second)];
        format!("services:\n{}", services.concat())
    };
    let mut shop = Shop::applied(&two(8080, 8081), &[("first", '1'), ("second", '2')]).await;
    shop.save(&two(8081, 8080)).await;
    let plan = shop.plan().await;
    assert_eq!(plan["plan"], Value::Null);
    assert_eq!(
        plan["checked"]["blocked"],
        json!([{
            "key": "containers.stack.error.port_moves",
            "params": { "port": "8081", "from": "second", "to": "first" },
        }])
    );
    shop.save(&two(8082, 8080)).await;
    assert_eq!(shop.plan().await["checked"]["blocked"], json!([]));
    shop.harness.finish().await;
}

#[tokio::test]
async fn one_port_on_two_addresses_belongs_to_one_service_only() {
    let service = |name: &str, ports: &str| {
        format!("  {name}:\n    image: nginx:1.29\n    ports: [{ports}]\n")
    };
    let both = service("both", "'127.0.0.1:8080:80', '[::1]:8080:80'");
    let one = format!("services:\n{both}");
    let mut shop = Shop::applied(&one, &[("both", '1')]).await;
    shop.save(&one.replace("nginx:1.29", "nginx:1.30")).await;
    let plan = shop.plan().await;
    assert_eq!(plan["checked"]["blocked"], json!([]));
    assert_eq!(plan["checked"]["unrecorded"], json!(false));

    let four = service("four", "'127.0.0.1:8081:80'");
    let six = service("six", "'[::1]:8081:80'");
    shop.save(&format!("services:\n{four}{six}")).await;
    let plan = shop.plan().await;
    let refusals = plan["checked"]["refusals"]
        .as_array()
        .expect("the refusals");
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0]["key"], json!("containers.compose.port_taken"));
    assert_eq!(refusals[0]["line"], json!(7));
    assert_eq!(
        refusals[0]["params"],
        json!({ "port": "8081", "first": "4" })
    );
    shop.harness.finish().await;
}

fn web_at(ports: &str) -> String {
    format!("services:\n  web:\n    image: nginx:1.29\n    ports: [{ports}]\n")
}

#[tokio::test]
async fn a_port_is_opened_to_the_world_only_with_consent_to_the_plan_that_names_it() {
    let opens = |address: &str, port: u16, target: u16, protocol: &str| {
        json!({
            "service": "web", "container": "shop-web", "address": address, "port": port,
            "target": target, "protocol": protocol,
        })
    };
    let mut shop = Shop::saved(&web_at("'8080:80'")).await;
    assert_eq!(shop.plan().await["checked"]["opens"], json!([]));
    assert_eq!(shop.looks_beside_polls(), Some(0));

    let here = json!({ "addresses": ["203.0.113.10", "2001:db8::10"] });
    shop.agent.answers(OP_ADDRESSES, Answer::Gives(here));
    let open = web_at("'203.0.113.10:8080:80', '[2001:db8::10]:8081:80/udp'");
    shop.save(&open).await;
    let both = json!([
        opens("203.0.113.10", 8080, 80, "tcp"),
        opens("2001:db8::10", 8081, 80, "udp"),
    ]);
    assert_eq!(shop.plan().await["checked"]["opens"], both);
    let mut asked = shop.asked().await;
    let unsaid = error(&shop.harness, APPLY, asked.clone()).await;
    assert_eq!(unsaid.key, "containers.stack.error.opens");
    let places = json!("203.0.113.10:8080, [2001:db8::10]:8081/udp");
    assert_eq!(unsaid.params["address"], places);
    assert!(rows(&shop.harness, STATES).await.is_empty());

    asked["open"] = json!(true);
    let looks = shop.looks_beside_polls();
    shop.agent.answers_next(OP_MAKE, made('1'));
    assert_eq!(data(&shop.harness, APPLY, asked).await["opens"], both);
    shop.ended(APPLY, "done").await;
    eventually(
        "an apply takes no other look at the addresses",
        async || shop.looks_beside_polls() == looks,
    )
    .await;
    nowhere(&shop.harness, &[PASSWORD, TOKEN]).await;
    let written = rows(&shop.harness, APPLIED).await;
    assert_eq!(written.len(), 1, "{written:?}");
    let written: Value = serde_json::from_str(&written[0]).expect("an answer");
    assert_eq!(written["opens"], both);

    let up = |digit: char, is_running: bool, address: &str| {
        let mut web = placed("web", digit, is_running);
        web["ports"] = json!([
            { "address": address, "server_port": 8080, "container_port": "80/tcp" },
            { "address": "2001:db8::10", "server_port": 8081, "container_port": "80/udp" },
        ]);
        web
    };
    shop.sees(vec![up('1', true, "203.0.113.10")]).await;
    shop.save(&open.replace(":8080:80", ":8080:81")).await;
    assert_eq!(
        shop.plan().await["checked"]["opens"],
        json!([opens("203.0.113.10", 8080, 81, "tcp")])
    );
    shop.save(&open.replace("nginx:1.29", "nginx:1.30")).await;
    let renewed = shop.plan().await;
    let action = &renewed["checked"]["changes"][0]["action"];
    assert_eq!(*action, json!("recreate"));
    assert_eq!(renewed["checked"]["opens"], json!([]));

    let mut stale = shop.asked().await;
    stale["open"] = json!(true);
    let numbers = rows(&shop.harness, NUMBERS).await;
    let operations = rows(&shop.harness, STATES).await;
    shop.sees(vec![up('1', false, "203.0.113.10")]).await;
    let mut halted = shop.plan().await;
    assert_eq!(halted["checked"]["opens"], both);
    halted["checked"]["opens"] = json!([]);
    assert_eq!(halted["checked"], renewed["checked"]);
    assert_eq!(halted["revision"], renewed["revision"]);
    assert_eq!(rows(&shop.harness, NUMBERS).await, numbers);
    let key = shop.refused(APPLY, stale).await;
    assert_eq!(key, "containers.stack.error.plan_changed");
    assert_eq!(rows(&shop.harness, STATES).await, operations);

    shop.save(&open).await;
    assert_eq!(shop.shown().await["appliedFile"], json!(open));
    let reopened = json!([opens("203.0.113.10", 8080, 80, "tcp")]);
    for (is_running, address, wanted) in [
        (true, "203.0.113.10", json!([])),
        (true, "127.0.0.1", reopened),
        (false, "203.0.113.10", both),
    ] {
        shop.sees(vec![up('2', is_running, address)]).await;
        let plan = shop.plan().await;
        assert_eq!(plan["checked"]["opens"], wanted, "{address} {is_running}");
    }
    shop.harness.finish().await;
}

#[tokio::test]
async fn an_address_the_server_does_not_have_leaves_the_text_saved_and_without_a_plan() {
    let mut shop = Shop::saved(&web_at("'127.0.0.1:8080:80'")).await;
    let unread = json!({ "message": "the interfaces are not read" });
    for (answer, key, params) in [
        (
            Answer::Gives(json!({ "addresses": ["203.0.113.10", "10.0.0.5"] })),
            "containers.stack.error.address",
            json!({ "address": "203.0.113.11", "addresses": "203.0.113.10, 10.0.0.5" }),
        ),
        (
            Answer::Gives(json!({ "addresses": [] })),
            "containers.stack.error.no_address",
            json!({ "address": "203.0.113.11" }),
        ),
        (
            Answer::Refuses("containers.failed.addresses", unread.clone()),
            "containers.failed.addresses",
            unread,
        ),
    ] {
        shop.agent.answers(OP_ADDRESSES, answer);
        let saved = shop.save(&web_at("'203.0.113.11:8080:80'")).await;
        let plan = shop.plan().await;
        assert_eq!(plan["plan"], Value::Null);
        assert_eq!(plan["revision"], saved["revision"]);
        let blocked = json!([{ "key": key, "params": params }]);
        assert_eq!(saved["checked"]["blocked"], blocked);
        assert_eq!(plan["checked"]["blocked"], blocked);
    }
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_change_without_work_is_written_down_and_only_the_same_text_is_refused() {
    let services = [("one", '1'), ("two", '2'), ("three", '3')];
    let mut shop = Shop::applied(&three(), &services).await;
    let noted = format!("# the shop\n{}", three());
    shop.save(&noted).await;
    let before = shop.done_by_now();
    shop.apply().await;
    shop.ended(APPLY, "done").await;
    assert!(shop.done_since(before).is_empty());
    let shown = shop.shown().await;
    assert_eq!(shown["appliedFile"], json!(noted));
    assert_eq!(shown["state"], json!("running"));
    let key = shop.refused(APPLY, shop.asked().await).await;
    assert_eq!(key, "containers.stack.error.nothing_to_do");

    shop.save(&format!("{noted}volumes:\n  spare:\n")).await;
    let plan = shop.plan().await;
    assert_eq!(plan["checked"]["unrecorded"], json!(true));
    let before = shop.done_by_now();
    shop.apply().await;
    shop.ended(APPLY, "done").await;
    assert_eq!(shop.done_since(before), [OP_VOLUME]);
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_failed_addition_is_a_stack_that_runs_partly_and_a_lost_server_is_unknown() {
    let one = "services:\n  web:\n    image: nginx:1.29\n";
    let mut shop = Shop::applied(one, &[("web", '1')]).await;
    shop.save(&format!("{one}  db:\n    image: nginx:1.29\n"))
        .await;
    let exited = failed("containers.failed.exited", json!({ "code": 1 }));
    shop.agent.answers_next(OP_MAKE, exited);
    shop.apply().await;
    shop.ended(APPLY, "failed").await;
    shop.sees(vec![placed("web", '1', true)]).await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("partial"));
    assert_eq!(shown["canStop"], json!(true));

    shop.save(one).await;
    let plan = shop.plan().await;
    assert_eq!(plan["checked"]["unrecorded"], json!(true));
    let before = shop.done_by_now();
    shop.apply().await;
    shop.ended(APPLY, "done").await;
    assert!(shop.done_since(before).is_empty());
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("running"));
    assert_eq!(shown["error"], Value::Null);
    let plan = shop.plan().await;
    assert_eq!(plan["checked"]["unrecorded"], json!(false));

    let lost = "UPDATE containers_container SET status = 'unknown'";
    run(shop.harness.db(), lost).await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("unknown"));
    assert_eq!(shown["canStop"], json!(false));
    shop.harness.finish().await;
}

#[tokio::test]
async fn a_stack_stops_backwards_starts_again_and_goes_without_its_volumes() {
    let shop = Shop::applied(FILE, &[("db", '1'), ("web", '2')]).await;
    let ids = |op: &str| -> Vec<Value> {
        let asked = shop.agent.asked(op).into_iter();
        asked.map(|args| args["id"].clone()).collect()
    };
    let both = |is_running: bool| {
        vec![
            placed("web", '2', is_running),
            placed("db", '1', is_running),
        ]
    };
    let nothing = shop.refused(START, shop.pick()).await;
    assert_eq!(nothing, "containers.stack.error.nothing_to_do");

    data(&shop.harness, RESTART, shop.pick()).await;
    shop.ended(RESTART, "done").await;
    assert_eq!(ids(OP_RESTART), [json!(hex('1')), json!(hex('2'))]);

    data(&shop.harness, STOP, shop.pick()).await;
    shop.ended(STOP, "done").await;
    assert_eq!(ids(OP_STOP), [json!(hex('2')), json!(hex('1'))]);
    assert_eq!(shop.agent.asked(OP_STOP)[1]["grace"], json!(20));
    shop.sees(both(false)).await;
    let shown = shop.shown().await;
    assert_eq!(shown["state"], json!("stopped"));
    assert_eq!(shown["canStart"], json!(true));
    assert_eq!(shown["canStop"], json!(false));

    let before = shop.done_by_now();
    data(&shop.harness, START, shop.pick()).await;
    shop.ended(START, "done").await;
    assert_eq!(ids(OP_START), [json!(hex('1')), json!(hex('2'))]);
    assert_eq!(
        shop.done_since(before),
        [OP_START, OP_START, OP_GET, OP_GET]
    );
    shop.sees(both(true)).await;
    assert_eq!(shop.shown().await["state"], json!("running"));

    let key = shop.refused(DELETE, shop.pick()).await;
    assert_eq!(key, "containers.stack.error.applied");
    let before = shop.done_by_now();
    data(&shop.harness, REMOVE, shop.pick()).await;
    shop.ended(REMOVE, "done").await;
    assert_eq!(
        shop.done_since(before),
        [OP_STOP, OP_STOP, OP_REMOVE, OP_REMOVE, OP_UNLINK]
    );
    assert_eq!(shop.agent.asked(OP_UNLINK)[0]["id"], json!(hex('f')));
    assert_eq!(listed(&shop.harness, LIST).await["total"], json!(0));
    shop.harness.finish().await;
}

#[tokio::test]
async fn an_operation_ends_even_when_its_stack_cannot_be_written_down() {
    let shop = Shop::saved(&three()).await;
    for spoil in [
        "UPDATE containers_stack SET applying_sealed = 'spoiled'",
        "DELETE FROM containers_stack",
    ] {
        shop.agent.answers(OP_MAKE, running());
        shop.agent.answers(OP_WAIT, running());
        let waited = shop.agent.asked(OP_WAIT).len();
        shop.apply().await;
        eventually("a container is being made", async || {
            shop.agent.asked(OP_WAIT).len() > waited
        })
        .await;
        run(shop.harness.db(), spoil).await;
        shop.agent.answers(OP_WAIT, made('1'));
        shop.ended(APPLY, "done").await;
        shop.sees(Vec::new()).await;
    }
    assert_eq!(listed(&shop.harness, LIST).await["total"], json!(0));
    shop.harness.finish().await;
}

#[tokio::test]
async fn an_apply_cancelled_before_it_begins_is_closed_by_the_poll() {
    let shop = Shop::saved(&three()).await;
    let drain = shop.harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
    let accepted = shop.apply().await;
    let before = shop.done_by_now();
    let task = json!({ "id": accepted["task"]["id"] });
    data(&shop.harness, "task.cancel", task).await;
    assert_eq!(rows(&shop.harness, STATES).await, ["waiting"]);
    assert_ne!(rows(&shop.harness, LEFT).await, ["-"]);

    polled(&shop.harness).await;
    assert_eq!(rows(&shop.harness, STATES).await, ["cancelled"]);
    let key = reason(&shop.harness).await["key"].clone();
    assert_eq!(key, json!("containers.container.error.cancelled"));
    assert_eq!(rows(&shop.harness, LEFT).await, ["-"]);
    assert!(shop.done_since(before).is_empty());
    shop.apply().await;
    shop.harness.finish().await;
}
