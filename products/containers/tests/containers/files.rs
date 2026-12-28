use keel::prelude::*;
use keel::sdk::sea_orm::ConnectionTrait;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, tokio};

use crate::create::{CREATE, MAKE, SEALED, booted, ended, new_digest, nowhere, ready, reason};
use crate::publications::{IN_PROGRESS, OPERATIONS, PORTS_CHANGED, at, on_field};
use crate::support::{
    Agent, Answer, container, done, hex, id_of, listing, own, refused, rows, running,
};
use crate::{data, run};

const LIST: &str = "containers.container.file.list";
const GET: &str = "containers.container.file.get";
const ADD: &str = "containers.container.file.add";
const EDIT: &str = "containers.container.file.edit";
const REMOVE: &str = "containers.container.file.remove";
const PAGE: &str = "containers.container.get";
const READ: &str = "containers.container.read";
const MANAGE: &str = "containers.container.manage";
const OP_CHANGE: &str = "containers.change";
const OP_GET: &str = "containers.get";
const OP_READ: &str = "containers.file.read";
const STATE: &str = "containers.update.state";
const ERROR_NAME: &str = "containers.container.file.error.name";
const SAME: &str = "containers.container.file.error.same";
const LARGE: &str = "containers.container.file.error.large";
const NOT_TEXT: &str = "containers.container.file.error.not_text";
const IN_STACK: &str = "containers.container.file.error.in_stack";
const TARGET_TWICE: &str = "containers.refusal.target_twice";
const CONF: &str = "app.conf";
const CONF_TARGET: &str = "/etc/app/app.conf";
const KEY: &str = "tls.key";
const KEY_TARGET: &str = "/etc/app/tls.key";
const TEXT: &str = "listen-on-the-long-road";
const OTHER_TEXT: &str = "listen-on-the-short-road";
const SECRET: &str = "key-of-the-glass-door";
const SIZE: u64 = 1704;
const FILE_LIMIT: usize = 256 << 10;

#[derive(Clone)]
struct File {
    name: String,
    target: String,
    secret: bool,
}

fn file(name: &str, target: &str, secret: bool) -> File {
    File {
        name: name.to_owned(),
        target: target.to_owned(),
        secret,
    }
}

fn conf() -> File {
    file(CONF, CONF_TARGET, false)
}

fn key() -> File {
    file(KEY, KEY_TARGET, true)
}

fn docker() -> Agent {
    let agent = Agent::start();
    runs(&agent, 'a');
    knows(&agent, 'a', &[conf(), key()]);
    let told = json!({ "name": CONF, "size": SIZE, "content": TEXT });
    agent.answers(OP_READ, Answer::Gives(told));
    agent
}

fn runs(agent: &Agent, digit: char) {
    let mut service = own("site-web", 'e', true, 3);
    service["record"]["stack"] = json!("site");
    service["record"]["service"] = json!("web");
    let stranger = container("stranger", 'f', "foreign", true);
    let all = vec![own("api", digit, true, 1), service, stranger];
    agent.answers("containers.list", Answer::Gives(listing(all, Vec::new())));
}

fn knows(agent: &Agent, digit: char, files: &[File]) {
    let mut api = own("api", digit, true, 1);
    let mounted = |secret: bool| -> Value {
        let files = files.iter().filter(|file| file.secret == secret);
        files
            .map(|file| json!({ "name": file.name, "target": file.target }))
            .collect()
    };
    api["spec"] = json!({
        "name": "api", "image": { "reference": api["image"] }, "restart": "always",
        "volumes": [{ "name": "data", "target": "/data" }],
        "files": mounted(false), "secrets": mounted(true),
    });
    api["previous"] = Value::Null;
    api["mounts"] = json!([]);
    let files = files.iter();
    api["files"] = files
        .map(|file| json!({ "name": file.name, "size": SIZE, "secret": file.secret }))
        .collect();
    agent.answers(OP_GET, Answer::Gives(api));
}

fn makes(agent: &Agent, digit: char) {
    let made = json!({ "container": 1, "id": hex(digit), "image": new_digest() });
    let state = json!({ "step": "commit", "outcome": { "done": made.clone() } });
    agent.answers(OP_CHANGE, done(made));
    agent.answers(STATE, Answer::Gives(state));
    runs(agent, digit);
}

fn sent(file: &File, content: Option<&str>) -> Value {
    json!({
        "name": file.name, "target": file.target, "content": content, "secret": file.secret,
    })
}

fn all_sent(agent: &Agent) -> Vec<Value> {
    let asked = agent.asked(OP_CHANGE);
    asked.iter().map(|change| change["files"].clone()).collect()
}

async fn api(harness: &Harness) -> String {
    id_of(harness, "container", "api").await
}

fn line(id: &str, digit: char, name: &str) -> String {
    format!("{id}/{}/{name}", &hex(digit)[..12])
}

async fn listed(harness: &Harness, id: &str) -> Value {
    let page = data(harness, LIST, json!({ "scope": { "container": id } })).await;
    page["data"].clone()
}

async fn nothing_is_ordered(harness: &Harness, agent: &Agent) {
    assert!(agent.asked(OP_CHANGE).is_empty());
    assert!(rows(harness, OPERATIONS).await.is_empty());
}

#[tokio::test]
async fn a_file_is_added_beside_the_former_ones_and_its_text_is_kept_nowhere() {
    let agent = docker();
    let harness = agent.boot().await;
    let extra = file("extra.conf", "/etc/app/extra.conf", false);
    let id = api(&harness).await;
    let wanted = json!({
        "id": id, "name": extra.name, "target": extra.target, "content": OTHER_TEXT,
    });
    makes(&agent, 'c');
    let accepted = data(&harness, ADD, wanted).await;
    ended(&harness, ADD, "done").await;
    let files = [
        sent(&conf(), None),
        sent(&key(), None),
        sent(&extra, Some(OTHER_TEXT)),
    ];
    assert_eq!(
        agent.asked(OP_CHANGE),
        [json!({
            "op": accepted["operation"], "id": hex('a'), "ports": null, "files": files,
        })]
    );
    assert!(!accepted.to_string().contains(OTHER_TEXT));

    knows(&agent, 'c', &[conf(), key(), extra.clone()]);
    makes(&agent, 'd');
    let hidden = file("hidden.key", "/etc/app/hidden.key", true);
    let wanted = json!({
        "id": id, "name": hidden.name, "target": hidden.target, "content": SECRET, "secret": true,
    });
    let accepted = data(&harness, ADD, wanted).await;
    ended(&harness, ADD, "done").await;
    let files = [
        sent(&conf(), None),
        sent(&extra, None),
        sent(&key(), None),
        sent(&hidden, Some(SECRET)),
    ];
    assert_eq!(all_sent(&agent)[1..], [json!(files)]);
    assert!(!accepted.to_string().contains(SECRET));
    assert_eq!(rows(&harness, SEALED).await, ["-", "-"]);
    nowhere(&harness, &[OTHER_TEXT, SECRET]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_wrong_file_is_refused_on_its_field_and_the_files_of_a_stack_stay() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let usual = json!({ "id": id, "name": "new.conf", "target": "/etc/new.conf" });
    let changed = |field: &str, value: Value| {
        let mut wanted = usual.clone();
        wanted[field] = value;
        wanted
    };
    let large = "я".repeat(FILE_LIMIT / 2) + "!";
    let not_text = "\u{1}".repeat(140 << 10);
    for (field, value, key) in [
        ("name", json!("etc/new"), ERROR_NAME),
        (
            "name",
            json!(KEY),
            "containers.container.file.error.repeated",
        ),
        ("target", json!(KEY_TARGET), TARGET_TWICE),
        ("target", json!("/data"), TARGET_TWICE),
        ("content", json!(large), LARGE),
        ("content", json!(not_text), NOT_TEXT),
    ] {
        let told = on_field(&harness, ADD, changed(field, value)).await;
        assert_eq!(told, at(field, key));
    }
    let forged = json!({ "engine_id": hex('a'), "files": [], "targets": [] });
    let (_, told) = on_field(&harness, ADD, changed("recorded", forged)).await;
    assert_eq!(told, "keel.schema.additionalProperties");

    let service = id_of(&harness, "container", "site-web").await;
    for (id, expected) in [(&id, true), (&service, false)] {
        let page = data(&harness, PAGE, json!({ "id": id })).await;
        assert_eq!(page["canChangeFiles"], json!(expected));
    }
    let opened = line(&service, 'e', CONF);
    let edited = json!({ "id": opened, "target": CONF_TARGET, "content": OTHER_TEXT });
    for (function, wanted) in [
        (ADD, changed("id", json!(service))),
        (GET, json!({ "id": opened })),
        (EDIT, edited),
        (REMOVE, json!({ "id": opened })),
    ] {
        let told = refused(&harness, function, wanted).await;
        assert_eq!(told, IN_STACK, "{function}");
    }

    let full: Vec<File> = (0..64)
        .map(|number| file(&format!("{number}.conf"), &format!("/etc/{number}"), false))
        .collect();
    knows(&agent, 'a', &full);
    assert_eq!(
        on_field(&harness, ADD, usual.clone()).await,
        at("name", "containers.container.file.error.many")
    );
    knows(&agent, 'c', &[conf(), key()]);
    assert_eq!(refused(&harness, ADD, usual.clone()).await, PORTS_CHANGED);
    nothing_is_ordered(&harness, &agent).await;
    harness.finish().await;
}

#[tokio::test]
async fn who_reads_is_told_of_the_files_and_only_who_manages_opens_one() {
    let agent = docker();
    let harness = agent.boot().await;
    let stranger = id_of(&harness, "container", "stranger").await;
    assert_eq!(listed(&harness, &stranger).await, json!([]));
    assert!(agent.asked(OP_GET).is_empty());

    let id = api(&harness).await;
    let row = |file: File| {
        json!({
            "id": line(&id, 'a', &file.name), "container": id, "name": file.name,
            "target": file.target, "size": SIZE, "secret": file.secret, "canChange": true,
        })
    };
    assert_eq!(
        listed(&harness, &id).await,
        json!([row(conf()), row(key())])
    );
    run(
        harness.db(),
        "UPDATE containers_server SET state = 'silent'",
    )
    .await;
    assert_eq!(listed(&harness, &id).await[0]["canChange"], json!(false));
    assert!(agent.asked(OP_READ).is_empty());
    for (function, permission) in [
        (LIST, READ),
        (GET, MANAGE),
        (ADD, MANAGE),
        (EDIT, MANAGE),
        (REMOVE, MANAGE),
    ] {
        let known = harness.registry().function(function).expect("a function");
        let access = known.def().access();
        assert_eq!(access.level, Level::Admin, "{function}");
        assert_eq!(access.permission.as_deref(), Some(permission), "{function}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_open_file_is_shown_and_changed_only_in_the_version_that_was_opened() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let opened = line(&id, 'a', CONF);
    assert_eq!(
        data(&harness, GET, json!({ "id": opened })).await,
        json!({
            "id": opened, "name": CONF, "target": CONF_TARGET, "secret": false, "content": TEXT,
            "contentHelp": "Up to 256 KiB. The app can read the file but not change it",
        })
    );
    let read = json!({ "id": hex('a'), "name": CONF });
    assert_eq!(agent.asked(OP_READ), [read]);
    for lost in [line(&id, 'c', CONF), line(&id, 'a', "gone.conf")] {
        let edited = json!({ "id": lost, "target": CONF_TARGET, "content": OTHER_TEXT });
        for (function, wanted) in [
            (GET, json!({ "id": lost })),
            (EDIT, edited),
            (REMOVE, json!({ "id": lost })),
        ] {
            let told = refused(&harness, function, wanted).await;
            assert_eq!(told, PORTS_CHANGED, "{function} {lost}");
        }
    }
    for (target, content, field, key) in [
        (CONF_TARGET, TEXT, "content", SAME),
        (KEY_TARGET, TEXT, "target", TARGET_TWICE),
    ] {
        let wanted = json!({ "id": opened, "target": target, "content": content });
        assert_eq!(on_field(&harness, EDIT, wanted).await, at(field, key));
    }
    nothing_is_ordered(&harness, &agent).await;

    makes(&agent, 'c');
    let wanted = json!({ "id": opened, "target": CONF_TARGET, "content": OTHER_TEXT });
    data(&harness, EDIT, wanted).await;
    ended(&harness, EDIT, "done").await;
    knows(&agent, 'c', &[conf(), key()]);
    makes(&agent, 'd');
    agent.answers(OP_READ, Answer::Silent);
    let emptied = json!({ "id": line(&id, 'c', CONF), "target": CONF_TARGET });
    data(&harness, EDIT, emptied).await;
    ended(&harness, EDIT, "done").await;
    assert_eq!(
        all_sent(&agent),
        [
            json!([sent(&conf(), Some(OTHER_TEXT)), sent(&key(), None)]),
            json!([sent(&conf(), Some("")), sent(&key(), None)]),
        ]
    );
    nowhere(&harness, &[TEXT, OTHER_TEXT]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_secret_file_is_not_shown_and_stays_when_its_field_is_left_empty() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let opened = line(&id, 'a', KEY);
    let kept = "The content is secret and is not shown. Leave the field empty to keep it";
    assert_eq!(
        data(&harness, GET, json!({ "id": opened })).await,
        json!({
            "id": opened, "name": KEY, "target": KEY_TARGET, "secret": true, "content": "",
            "contentHelp": kept,
        })
    );
    assert!(agent.asked(OP_READ).is_empty());
    let secret = Answer::Refuses("containers.denied.file_secret", json!({ "file": KEY }));
    agent.answers(OP_READ, secret);
    let same = json!({ "id": opened, "target": KEY_TARGET, "content": "" });
    assert_eq!(on_field(&harness, EDIT, same).await, at("content", SAME));
    nothing_is_ordered(&harness, &agent).await;

    let moved = file(KEY, "/run/tls.key", true);
    makes(&agent, 'c');
    let wanted = json!({ "id": opened, "target": moved.target, "content": "" });
    data(&harness, EDIT, wanted).await;
    ended(&harness, EDIT, "done").await;
    knows(&agent, 'c', &[conf(), moved.clone()]);
    makes(&agent, 'd');
    let opened = line(&id, 'c', KEY);
    let wanted = json!({ "id": opened, "target": moved.target, "content": SECRET });
    data(&harness, EDIT, wanted).await;
    ended(&harness, EDIT, "done").await;
    assert_eq!(
        all_sent(&agent),
        [
            json!([sent(&conf(), None), sent(&moved, None)]),
            json!([sent(&conf(), None), sent(&moved, Some(SECRET))]),
        ]
    );
    nowhere(&harness, &[SECRET]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_removed_file_is_gone_unless_the_former_container_returns() {
    let agent = docker();
    let harness = agent.boot().await;
    let id = api(&harness).await;
    let chosen = json!({ "id": line(&id, 'a', CONF) });
    agent.answers(OP_CHANGE, running());
    let undone = json!({ "key": "containers.failed.not_healthy", "params": {} });
    let undone = json!({ "step": "undo-start", "outcome": { "failed": undone } });
    agent.answers(STATE, Answer::Gives(undone));
    data(&harness, REMOVE, chosen.clone()).await;
    ended(&harness, REMOVE, "failed").await;
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.container.error.rolled_back")
    );

    makes(&agent, 'c');
    data(&harness, REMOVE, chosen).await;
    ended(&harness, REMOVE, "done").await;
    knows(&agent, 'c', &[key()]);
    makes(&agent, 'd');
    let last = json!({ "id": line(&id, 'c', KEY) });
    data(&harness, REMOVE, last).await;
    ended(&harness, REMOVE, "done").await;
    let left = json!([sent(&key(), None)]);
    assert_eq!(all_sent(&agent), [left.clone(), left, json!([])]);
    harness.finish().await;
}

#[tokio::test]
async fn a_waiting_change_lets_no_other_in_and_is_not_sent_once_its_content_is_forgotten() {
    let agent = docker();
    let harness = agent.boot().await;
    let unknown = Answer::Refuses("containers.failed.not_a_change", json!({}));
    agent.answers(STATE, unknown);
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    drain.quiesce(Id::generate()).await.expect("a quiet panel");
    let opened = line(&api(&harness).await, 'a', CONF);
    let wanted = json!({ "id": opened, "target": CONF_TARGET, "content": OTHER_TEXT });
    data(&harness, EDIT, wanted.clone()).await;
    for (function, wanted) in [(EDIT, wanted), (REMOVE, json!({ "id": opened }))] {
        let told = refused(&harness, function, wanted).await;
        assert_eq!(told, IN_PROGRESS, "{function}");
    }
    assert_eq!(rows(&harness, OPERATIONS).await.len(), 1);
    assert_ne!(rows(&harness, SEALED).await, ["-"]);
    harness
        .db()
        .execute_unprepared("UPDATE containers_operation SET values_sealed = NULL")
        .await
        .expect("a forgotten content");
    drain.resume().expect("the queue goes on");
    ended(&harness, EDIT, "failed").await;
    assert_eq!(
        reason(&harness).await["key"],
        json!("containers.container.error.no_content")
    );
    assert!(agent.asked(OP_CHANGE).is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_container_is_made_with_its_files_and_their_text_is_forgotten() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    ready(&agent);
    let wanted = json!({
        "image": "nginx", "name": "magazine",
        "files": [
            { "name": CONF, "target": CONF_TARGET, "content": TEXT },
            { "name": KEY, "target": KEY_TARGET, "content": SECRET, "secret": true },
        ],
    });
    data(&harness, CREATE, wanted).await;
    ended(&harness, CREATE, "done").await;
    let made = agent.asked(MAKE).remove(0);
    let mounted = |name: &str, target: &str| json!([{ "name": name, "target": target }]);
    assert_eq!(made["spec"]["files"], mounted(CONF, CONF_TARGET));
    assert_eq!(made["spec"]["secrets"], mounted(KEY, KEY_TARGET));
    assert_eq!(
        made["files"],
        json!([
            { "name": CONF, "content": TEXT, "secret": false },
            { "name": KEY, "content": SECRET, "secret": true },
        ])
    );
    assert_eq!(rows(&harness, SEALED).await, ["-"]);
    nowhere(&harness, &[TEXT, SECRET]).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_new_container_with_a_wrong_file_is_refused_on_the_field_of_the_file() {
    let agent = Agent::start();
    let harness = booted(&agent).await;
    let one = |name: &str, target: &str, size: usize| {
        let content = "a".repeat(size);
        json!({ "name": name, "target": target, "content": content })
    };
    let twice = json!([one(CONF, CONF_TARGET, 1), one(CONF, KEY_TARGET, 1)]);
    let heavy: Value = (0..4)
        .map(|number| one(&number.to_string(), &format!("/etc/{number}"), 200 << 10))
        .collect();
    for (files, field, key) in [
        (
            json!([one("etc/app", CONF_TARGET, 1)]),
            "files[0].name",
            ERROR_NAME,
        ),
        (
            twice,
            "files[1].name",
            "containers.container.error.repeated",
        ),
        (
            json!([one(CONF, "/data", 1)]),
            "files[0].target",
            TARGET_TWICE,
        ),
        (
            json!([one(CONF, CONF_TARGET, FILE_LIMIT + 1)]),
            "files[0].content",
            LARGE,
        ),
        (heavy, "files", "containers.container.file.error.total"),
    ] {
        let wanted = json!({
            "image": "nginx", "name": "fresh", "files": files,
            "volumes": [{ "name": "data", "target": "/data" }],
        });
        assert_eq!(on_field(&harness, CREATE, wanted).await, at(field, key));
    }
    assert!(rows(&harness, OPERATIONS).await.is_empty());
    harness.finish().await;
}
