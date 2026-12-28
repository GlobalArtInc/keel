use keel::prelude::*;
use keel::types::ErrorCode;
use keel_testkit::{Harness, tokio};

use crate::create::{ended, new_digest, reason, stopped_halfway};
use crate::publications::{
    CREATE, DOMAIN, IN_PROGRESS, OP_REVERT, OPERATIONS, PANEL_UNKNOWN, PORT_PUBLISHED,
    PORTS_CHANGED, REVERT, SERVER_PORT_TAKEN, SITES, asked, at, booted, error, hosted, leads_to,
    on_field, port, tried, with_panel,
};
use crate::support::{
    Agent, Answer, container, done, eventually, failed, hex, id_of, listing, own, polled, refused,
    rows, running,
};
use crate::{data, run};

const LIST: &str = "containers.container.port.list";
const GET: &str = "containers.container.port.get";
const ADD: &str = "containers.container.port.add";
const EDIT: &str = "containers.container.port.edit";
const OPEN: &str = "containers.container.port.open";
const CLOSE: &str = "containers.container.port.close";
const REMOVE: &str = "containers.container.port.remove";
const ADDRESSES: &str = "containers.container.port.addresses";
const FILE_ADD: &str = "containers.container.file.add";
const UPDATE: &str = "containers.container.update";
const PAGE: &str = "containers.container.get";
const REVERT_PREVIEW: &str = "containers.container.revert.preview";
const OP_CHANGE: &str = "containers.change";
const OP_GET: &str = "containers.get";
const OP_PULL: &str = "containers.image.pull";
const OP_UPDATE: &str = "containers.update.start";
const OP_WAIT: &str = "containers.op.wait";
const STATE: &str = "containers.update.state";
const EXTRA_FIELD: &str = "keel.schema.additionalProperties";
const BARE: &str = "";
const HERE: &str = "127.0.0.1";
const PUBLIC: &str = "192.0.2.1";
const PRIVATE: &str = "10.0.0.5";
const NEXT: &str = "10.0.0.6";
const LAST: &str = "10.0.0.7";
const PORTS: [Place; 3] = [(HERE, 8081, 80), (HERE, 8082, 81), (PUBLIC, 9000, 9000)];

type Place = (&'static str, u16, u16);

fn docker() -> Agent {
    let agent = Agent::start();
    runs(&agent, 'a', &PORTS);
    knows(&agent, 'a', &PORTS, None);
    agent.answers(
        "containers.addresses",
        Answer::Gives(json!({ "addresses": [PUBLIC, PRIVATE] })),
    );
    agent
}

fn tells(agent: &Agent, site: &str, panel_known: bool) {
    let told = json!({ "addresses": [PUBLIC, PRIVATE], "site": site, "panel_known": panel_known });
    agent.answers("containers.addresses", Answer::Gives(told));
}

fn runs(agent: &Agent, digit: char, ports: &[Place]) {
    runs_beside(agent, digit, ports, (HERE, 8083, 80));
}

fn runs_beside(agent: &Agent, digit: char, ports: &[Place], of_jobs: Place) {
    let mut api = own("api", digit, true, 1);
    api["record"]["has_previous"] = json!(true);
    let seen = ports.iter();
    let seen =
        seen.map(|(address, number, inside)| port(address, *number, &format!("{inside}/tcp")));
    api["ports"] = seen.collect();
    let mut jobs = own("jobs", 'b', true, 2);
    let (address, number, inside) = of_jobs;
    jobs["ports"] = json!([port(address, number, &format!("{inside}/tcp"))]);
    let mut service = own("site-web", 'e', true, 3);
    service["record"]["stack"] = json!("site");
    service["record"]["service"] = json!("web");
    let mut stranger = container("stranger", 'f', "foreign", true);
    stranger["ports"] = json!([port(HERE, 8085, "80/tcp")]);
    let all = listing(vec![api, jobs, service, stranger], Vec::new());
    agent.answers("containers.list", Answer::Gives(all));
}

fn knows(agent: &Agent, digit: char, ports: &[Place], previous: Option<&[Place]>) {
    let mut api = own("api", digit, true, 1);
    let image = api["image"].clone();
    let spec = |ports: &[Place]| {
        json!({
            "name": "api", "image": { "reference": image }, "restart": "always",
            "ports": described(ports),
        })
    };
    api["previous"] = previous.map(spec).into();
    api["spec"] = spec(ports);
    api["mounts"] = json!([]);
    agent.answers(OP_GET, Answer::Gives(api));
}

fn makes(agent: &Agent, digit: char, ports: &[Place]) {
    let made = json!({ "container": 1, "id": hex(digit), "image": new_digest() });
    let state = json!({ "step": "commit", "outcome": { "done": made.clone() } });
    agent.answers(OP_CHANGE, done(made.clone()));
    agent.answers(OP_UPDATE, done(made.clone()));
    agent.answers(OP_REVERT, done(made));
    agent.answers(STATE, Answer::Gives(state));
    runs(agent, digit, ports);
}

fn described(ports: &[Place]) -> Value {
    let ports = ports.iter();
    ports
        .map(|(address, number, inside)| {
            json!({
                "address": (*address != BARE).then_some(address), "server_port": number,
                "container_port": inside, "protocol": "tcp",
            })
        })
        .collect()
}

async fn api(harness: &Harness) -> String {
    id_of(harness, "container", "api").await
}

async fn published(harness: &Harness, name: &str) {
    let user = hosted(harness, "alice", 30001).await;
    let wanted = asked(harness, name, &user, "80/tcp", DOMAIN).await;
    data(harness, CREATE, wanted).await;
    tried(harness).await;
}

async fn listed(harness: &Harness, name: &str) -> Vec<(String, [bool; 4])> {
    let id = id_of(harness, "container", name).await;
    let page = data(harness, LIST, json!({ "scope": { "container": id } })).await;
    let found = page["data"].as_array().expect("rows").iter();
    let found = found.map(|row| {
        let flags = ["canChange", "canRemove", "canOpen", "canClose"];
        let line = row["id"].as_str().expect("a key");
        let line = line.strip_prefix(&format!("{id}/")).expect("the container");
        (
            line.to_owned(),
            flags.map(|flag| row[flag].as_bool().expect("a flag")),
        )
    });
    found.collect()
}

async fn nothing_is_ordered(harness: &Harness, agent: &Agent) {
    assert!(agent.order(&[OP_CHANGE, OP_REVERT]).is_empty());
    assert!(rows(harness, OPERATIONS).await.is_empty());
}

#[tokio::test]
async fn a_port_is_added_beside_the_former_ones_and_never_to_a_service_of_a_stack() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let service = id_of(&harness, "container", "site-web").await;
    for (id, expected) in [(&id, true), (&service, false)] {
        let page = data(&harness, PAGE, json!({ "id": id })).await;
        assert_eq!(page["canChangePorts"], json!(expected));
    }
    let before = listed(&harness, "api").await;
    assert!(before.iter().any(|(_, flags)| flags.contains(&true)));
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'silent'",
    )
    .await;
    let closed = listed(&harness, "api").await;
    assert!(closed.iter().all(|(_, flags)| *flags == [false; 4]));
    let page = data(&harness, PAGE, json!({ "id": id })).await;
    assert_eq!(page["canChangePorts"], json!(false));
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'connected'",
    )
    .await;
    assert_eq!(listed(&harness, "api").await, before);
    assert_eq!(
        refused(&harness, ADD, json!({ "id": service, "port": 82 })).await,
        "containers.container.port.error.in_stack"
    );
    let twice = json!({ "id": id, "port": 82, "serverPort": 8081 });
    assert_eq!(
        on_field(&harness, ADD, twice).await,
        at("serverPort", "containers.container.port.error.repeated")
    );
    nothing_is_ordered(&harness, &agent).await;

    let after = [PORTS.as_slice(), &[(HERE, 8443, 443)]].concat();
    makes(&agent, 'c', &after);
    let accepted = data(&harness, ADD, json!({ "id": id, "port": 443 })).await;
    ended(&harness, ADD, "done").await;
    assert_eq!(
        agent.asked(OP_CHANGE),
        [json!({
            "op": accepted["operation"], "id": hex('a'), "ports": described(&after), "files": null,
        })]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_port_another_domain_leads_to_is_refused_before_the_agent_is_asked() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "jobs").await;
    let wanted = json!({ "id": api(&harness).await, "port": 82, "serverPort": 8083 });
    let refused = error(&harness, ADD, wanted).await;
    let field = refused.fields.first().expect("a field");
    assert_eq!(field.path, "serverPort");
    assert_eq!(field.key.as_deref(), Some(SERVER_PORT_TAKEN));
    assert_eq!(field.params["domain"], json!(DOMAIN));
    nothing_is_ordered(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_change_does_not_bring_a_stopped_container_up_on_a_port_of_another_domain() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "jobs").await;
    knows(&agent, 'a', &[(HERE, 8083, 80), (HERE, 8082, 81)], None);
    let there = json!([port(HERE, 8083, "80/tcp"), port(HERE, 8082, "81/tcp")]);
    let down = format!(
        "UPDATE containers_container SET running = false, status = 'stopped', ports = '{there}' WHERE name = 'api'"
    );
    run(harness.db(), &down).await;
    let id = api(&harness).await;
    let of = |number: u16| format!("{id}/{HERE}:{number}/tcp");
    let file = json!({ "id": id, "name": "app.conf", "target": "/etc/app.conf", "content": "a" });
    for (function, wanted) in [
        (ADD, json!({ "id": id, "port": 443, "serverPort": 8443 })),
        (
            EDIT,
            json!({ "id": of(8082), "port": 81, "serverPort": 8090 }),
        ),
        (REMOVE, json!({ "id": of(8082) })),
        ("containers.container.file.add", file),
    ] {
        let refused = error(&harness, function, wanted).await;
        assert_eq!(refused.key, SERVER_PORT_TAKEN, "{function}");
        assert!(refused.fields.is_empty(), "{refused:?}");
        assert_eq!(refused.params["domain"], json!(DOMAIN));
    }
    let same_place = json!({ "id": of(8083), "port": 82, "serverPort": 8083 });
    assert_eq!(
        on_field(&harness, EDIT, same_place).await,
        at("serverPort", SERVER_PORT_TAKEN)
    );
    nothing_is_ordered(&harness, &agent).await;

    makes(&agent, 'c', &[(HERE, 8082, 81)]);
    data(&harness, REMOVE, json!({ "id": of(8083) })).await;
    ended(&harness, REMOVE, "done").await;
    harness.finish().await;
}

#[tokio::test]
async fn a_port_is_not_opened_at_a_former_address_while_a_website_leads_to_it_there() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    runs_beside(&agent, 'a', &PORTS, (PRIVATE, 8082, 80));
    tells(&agent, PRIVATE, true);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "jobs").await;
    tells(&agent, NEXT, true);
    polled(&harness).await;
    let line = format!("{}/127.0.0.1:8082/tcp", api(&harness).await);
    assert_eq!(
        on_field(&harness, OPEN, json!({ "id": line, "address": PRIVATE })).await,
        at("address", SERVER_PORT_TAKEN)
    );
    nothing_is_ordered(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_port_does_not_move_to_a_new_address_of_the_server_while_another_domain_leads_there() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    runs_beside(&agent, 'a', &[(PRIVATE, 8081, 80)], (HERE, 8081, 80));
    knows(&agent, 'a', &[(BARE, 8081, 80)], None);
    tells(&agent, PRIVATE, true);
    let refusal = failed("containers.failed.no_container", json!({}));
    agent.answers(OP_PULL, refusal);
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "jobs").await;
    let id = api(&harness).await;
    let one = json!({ "id": id });
    data(&harness, UPDATE, one.clone()).await;
    ended(&harness, UPDATE, "failed").await;
    assert!(agent.asked(OP_GET).is_empty());

    tells(&agent, NEXT, true);
    polled(&harness).await;
    let before = rows(&harness, OPERATIONS).await;
    let file = json!({ "id": id, "name": "app.conf", "target": "/etc/app.conf", "content": "a" });
    for (function, wanted) in [
        (UPDATE, one.clone()),
        (FILE_ADD, file),
        (ADD, json!({ "id": id, "port": 443, "serverPort": 8443 })),
    ] {
        let told = error(&harness, function, wanted).await;
        assert_eq!(told.key, SERVER_PORT_TAKEN, "{function}");
        assert!(told.fields.is_empty(), "{told:?}");
        assert_eq!(told.params["domain"], json!(DOMAIN));
    }
    agent.answers(OP_GET, Answer::Silent);
    assert_eq!(
        refused(&harness, UPDATE, one.clone()).await,
        "containers.server.error.no_answer"
    );

    let there = json!([port(NEXT, 8081, "80/tcp")]);
    let down = format!(
        "UPDATE containers_container SET running = false, status = 'stopped', ports = '{there}' WHERE name = 'api'"
    );
    run(harness.db(), &down).await;
    assert_eq!(refused(&harness, UPDATE, one).await, SERVER_PORT_TAKEN);
    assert_eq!(rows(&harness, OPERATIONS).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn a_website_follows_a_container_made_again_at_a_new_address_of_the_server() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    runs(&agent, 'a', &[(PRIVATE, 8081, 80)]);
    knows(&agent, 'a', &[(BARE, 8081, 80)], None);
    tells(&agent, PRIVATE, true);
    agent.answers(OP_PULL, done(json!({ "image": new_digest() })));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "api").await;
    let id = api(&harness).await;
    let file = json!({ "id": id, "name": "app.conf", "target": "/etc/app.conf", "content": "a" });
    let leads = |address: &str| format!("{DOMAIN} http://{address}:8081");
    for (function, wanted, from, to, digit) in [
        (UPDATE, json!({ "id": id }), PRIVATE, NEXT, 'c'),
        (FILE_ADD, file, NEXT, LAST, 'd'),
    ] {
        tells(&agent, to, true);
        polled(&harness).await;
        assert_eq!(rows(&harness, SITES).await, [leads(from)]);
        makes(&agent, digit, &[(to, 8081, 80)]);
        data(&harness, function, wanted).await;
        ended(&harness, function, "done").await;
        eventually("the website leads to the new address", async || {
            rows(&harness, SITES).await == [leads(to)]
        })
        .await;
        knows(&agent, digit, &[(BARE, 8081, 80)], None);
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_container_does_not_leave_its_website_behind_at_a_former_address_of_the_server() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let there = [(PRIVATE, 8081, 80), (PUBLIC, 9000, 9000)];
    let recorded = [(BARE, 8081, 80), (PUBLIC, 9000, 9000)];
    runs(&agent, 'a', &there);
    knows(&agent, 'a', &recorded, None);
    tells(&agent, PRIVATE, true);
    agent.answers(OP_PULL, done(json!({ "image": new_digest() })));
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "api").await;
    let id = api(&harness).await;
    let one = json!({ "id": id });
    tells(&agent, PRIVATE, false);
    polled(&harness).await;
    makes(&agent, 'c', &there);
    data(&harness, UPDATE, one.clone()).await;
    ended(&harness, UPDATE, "done").await;
    assert_eq!(agent.asked(OP_UPDATE).len(), 1);
    assert_eq!(agent.asked(OP_GET).len(), 1);

    knows(&agent, 'c', &recorded, None);
    tells(&agent, NEXT, false);
    polled(&harness).await;
    let before = rows(&harness, OPERATIONS).await;
    let file = json!({ "id": id, "name": "app.conf", "target": "/etc/app.conf", "content": "a" });
    for (function, wanted) in [(UPDATE, one), (FILE_ADD, file)] {
        let told = error(&harness, function, wanted).await;
        assert_eq!(told.key, PANEL_UNKNOWN, "{function}");
        assert_eq!(told.params["domain"], json!(DOMAIN));
    }
    assert_eq!(rows(&harness, OPERATIONS).await, before);
    assert_eq!(agent.asked(OP_UPDATE).len(), 1);
    assert!(agent.asked(OP_CHANGE).is_empty());
    assert_eq!(
        rows(&harness, SITES).await,
        [format!("{DOMAIN} http://{PRIVATE}:8081")]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_published_port_stays_where_it_is_and_its_website_follows_another_number() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "api").await;
    assert_eq!(
        listed(&harness, "api").await,
        [
            ("127.0.0.1:8081/tcp".to_owned(), [true, false, false, false]),
            ("127.0.0.1:8082/tcp".to_owned(), [true, true, true, false]),
            ("192.0.2.1:9000/tcp".to_owned(), [true, true, false, true]),
        ]
    );
    let line = format!("{}/127.0.0.1:8081/tcp", api(&harness).await);
    for (function, wanted) in [
        (REMOVE, json!({ "id": line })),
        (OPEN, json!({ "id": line, "address": PUBLIC })),
        (
            EDIT,
            json!({ "id": line, "port": 8000, "serverPort": 8081 }),
        ),
    ] {
        let refused = error(&harness, function, wanted).await;
        assert_eq!(refused.key, PORT_PUBLISHED, "{function}");
        assert_eq!(refused.params["domain"], json!(DOMAIN));
    }
    nothing_is_ordered(&harness, &agent).await;

    makes(&agent, 'c', &[(HERE, 8090, 80), PORTS[1], PORTS[2]]);
    let wanted = json!({ "id": line, "port": 80, "serverPort": 8090 });
    data(&harness, EDIT, wanted).await;
    ended(&harness, EDIT, "done").await;
    leads_to(&harness, 8090).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_port_is_opened_only_on_an_address_of_the_server_and_closed_again() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let line = format!("{id}/127.0.0.1:8082/tcp");
    for address in ["0.0.0.0", "::", HERE, "192.0.2.9"] {
        assert_eq!(
            on_field(&harness, OPEN, json!({ "id": line, "address": address })).await,
            at("address", "containers.container.port.error.address"),
            "{address}"
        );
    }
    let recorded = json!({ "engine_id": hex('a'), "ports": [], "previous": null });
    for (field, value) in [("addresses", json!([PUBLIC])), ("recorded", recorded)] {
        let mut forged = json!({ "id": line, "address": PUBLIC });
        forged[field] = value;
        let (_, refused) = on_field(&harness, OPEN, forged).await;
        assert_eq!(refused, EXTRA_FIELD, "{field}");
    }
    nothing_is_ordered(&harness, &agent).await;
    let offered = data(&harness, ADDRESSES, json!({ "scope": { "id": line } })).await;
    let offered = offered["data"].as_array().expect("the choices").iter();
    let (offered, labels): (Vec<&Value>, Vec<&Value>) = offered
        .map(|choice| (&choice["value"], &choice["label"]))
        .unzip();
    assert_eq!(offered, [PUBLIC, PRIVATE]);
    assert_eq!(labels, ["192.0.2.1:8082", "10.0.0.5:8082"]);

    let opened = [PORTS[0], (PUBLIC, 8082, 81), PORTS[2]];
    makes(&agent, 'c', &opened);
    data(&harness, OPEN, json!({ "id": line, "address": PUBLIC })).await;
    ended(&harness, OPEN, "done").await;

    knows(&agent, 'c', &opened, None);
    makes(&agent, 'd', &PORTS);
    let line = format!("{id}/192.0.2.1:8082/tcp");
    data(&harness, CLOSE, json!({ "id": line })).await;
    ended(&harness, CLOSE, "done").await;
    let ordered = agent.asked(OP_CHANGE);
    let ordered: Vec<&Value> = ordered.iter().map(|asked| &asked["ports"]).collect();
    assert_eq!(ordered, [&described(&opened), &described(&PORTS)]);
    harness.finish().await;
}

#[tokio::test]
async fn a_container_that_does_not_come_up_returns_with_its_ports_and_its_website() {
    let transfer = tempfile::tempdir().expect("a directory");
    let agent = docker();
    let harness = booted(&agent, with_panel(transfer.path())).await;
    published(&harness, "api").await;
    let before = listed(&harness, "api").await;
    agent.answers(OP_CHANGE, running());
    let undone = json!({ "key": "containers.failed.not_healthy", "params": {} });
    let undone = json!({ "step": "undo-start", "outcome": { "failed": undone } });
    agent.answers(STATE, Answer::Gives(undone));
    let line = format!("{}/127.0.0.1:8081/tcp", api(&harness).await);
    let wanted = json!({ "id": line, "port": 80, "serverPort": 8090 });
    data(&harness, EDIT, wanted).await;
    ended(&harness, EDIT, "failed").await;
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.container.error.rolled_back")
    );
    assert_eq!(listed(&harness, "api").await, before);
    leads_to(&harness, 8081).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_change_cut_short_goes_on_without_a_second_order_and_lets_no_other_in() {
    let agent = docker();
    let harness = agent.boot().await;
    agent.answers(OP_CHANGE, running());
    agent.answers(OP_WAIT, running());
    let line = format!("{}/127.0.0.1:8082/tcp", api(&harness).await);
    data(&harness, REMOVE, json!({ "id": line })).await;
    eventually("the server is asked how the change goes", async || {
        !agent.asked(OP_WAIT).is_empty()
    })
    .await;
    let wanted = json!({ "id": line, "port": 81, "serverPort": 8090 });
    assert_eq!(refused(&harness, EDIT, wanted).await, IN_PROGRESS);
    let database = stopped_halfway(harness).await;

    let left = [PORTS[0], PORTS[2]];
    makes(&agent, 'c', &left);
    agent.answers(OP_WAIT, done(json!({ "container": 1 })));
    let harness = agent.boot_on(database).await;
    ended(&harness, REMOVE, "done").await;
    let ordered = agent.asked(OP_CHANGE);
    assert_eq!(ordered.len(), 1);
    assert_eq!(ordered[0]["ports"], described(&left));
    harness.finish().await;
}

#[tokio::test]
async fn the_agent_tells_the_ports_of_an_own_container_and_nobody_changes_those_of_another() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let shown = data(
        &harness,
        GET,
        json!({ "id": format!("{id}/192.0.2.1:9000/tcp") }),
    )
    .await;
    assert_eq!(shown["serverPort"], json!(9000));
    assert_eq!(shown["address"], json!(PUBLIC));
    for lost in [id.clone(), format!("{id}/127.0.0.1:9000/tcp")] {
        for function in [GET, REMOVE] {
            let wanted = json!({ "id": lost });
            assert_eq!(refused(&harness, function, wanted).await, PORTS_CHANGED);
        }
    }
    let line = format!("{id}/127.0.0.1:8082/tcp");
    let same = json!({ "id": line, "port": 81, "serverPort": 8082 });
    assert_eq!(
        on_field(&harness, EDIT, same).await,
        at("serverPort", "containers.container.port.error.same")
    );
    knows(&agent, 'c', &PORTS, None);
    let made_again = refused(&harness, REMOVE, json!({ "id": line })).await;
    assert_eq!(made_again, PORTS_CHANGED);
    nothing_is_ordered(&harness, &agent).await;
    assert_eq!(
        listed(&harness, "stranger").await,
        [("127.0.0.1:8085/tcp".to_owned(), [false; 4])]
    );

    agent.answers(OP_GET, Answer::Silent);
    let scope = json!({ "scope": { "container": id } });
    assert_eq!(
        refused(&harness, LIST, scope).await,
        "containers.server.error.no_answer"
    );
    let page = data(&harness, PAGE, json!({ "id": id })).await;
    assert_eq!(page["isStale"], json!(true));
    harness.finish().await;
}

#[tokio::test]
async fn a_previous_version_opens_a_port_to_the_internet_only_when_it_is_told_to() {
    let agent = docker();
    let harness = agent.boot().await;
    let one = json!({ "id": api(&harness).await });
    knows(&agent, 'a', &PORTS, Some(&PORTS[..2]));
    let preview = data(&harness, REVERT_PREVIEW, one.clone()).await;
    assert!(preview["text"].is_string());
    assert_eq!(preview["banner"], Value::Null);
    assert_eq!(preview["option"], Value::Null);

    knows(&agent, 'a', &PORTS[..2], Some(&PORTS));
    let preview = data(&harness, REVERT_PREVIEW, one.clone()).await;
    let banner = preview["banner"].as_str().expect("a banner");
    assert!(banner.contains("192.0.2.1:9000"), "{banner}");
    assert!(!banner.contains(HERE), "{banner}");
    assert_eq!(preview["option"]["param"], json!("open"));
    assert_eq!(preview["option"]["always"], json!(true));
    let refused = error(&harness, REVERT, one.clone()).await;
    assert_eq!(refused.key, "containers.container.error.revert_opens");
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.params["address"], json!("192.0.2.1:9000"));
    nothing_is_ordered(&harness, &agent).await;

    makes(&agent, 'c', &PORTS);
    let mut told = one.clone();
    told["open"] = json!(true);
    data(&harness, REVERT, told).await;
    ended(&harness, REVERT, "done").await;
    assert_eq!(agent.asked(OP_REVERT)[0]["id"], json!(hex('a')));

    agent.answers(OP_GET, Answer::Silent);
    let silent = error(&harness, REVERT_PREVIEW, one).await;
    assert_eq!(silent.key, "containers.server.error.no_answer");
    harness.finish().await;
}
