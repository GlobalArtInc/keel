use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use futures::stream;
use keel_kernel::components::{ComponentState, Switches};
use keel_kernel::dispatcher::{CallOptions, MULTI_FIELD_KEY};
use keel_sdk::prelude::*;
use keel_sdk::system::{Caller, CallerOptions, TaskSink};
use keel_sdk::{Registrar, TaskHandle};
use keel_testkit::{Harness, Who, tokio};
use keel_types::{Boot, CallError, ErrorCode, PeerScope, Scope, Via};
use serde_json::json;

const EN: &str = r#"{
    "yard": {
        "brand": "Yard",
        "component": { "site": "Web server", "ftp": "FTP server", "mail": "Mail server" },
        "list": { "title": "People" }, "edit": { "title": "Person" },
        "page": { "main": "Main" }, "site": { "sites": "Sites" },
        "person": { "sites": "Sites", "column": { "sites": "Sites" }, "action": { "drop": "Drop" } }
    },
    "menu": { "yard": "Yard" }
}"#;
const RU: &str = r#"{ "yard": { "component": { "site": "Веб-сервер" } } }"#;
const STORED: &str = "SELECT value::text FROM keel_kv WHERE key = 'components'";
const OFF: &str = "keel.error.component_off";
const META: &str = "x-keel-meta-version";

static PEOPLE: Mutex<BTreeMap<String, Person>> = Mutex::new(BTreeMap::new());

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Turn {
    ids: Vec<String>,
    off: bool,
    #[serde(default)]
    fail: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Turned {
    changed: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Relay {
    func: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pick {
    id: String,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
struct Person {
    id: String,
    title: String,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "component": "yard.site" })))]
    sites: Option<u32>,
}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: yard_init,
};

fn person(id: &str) -> Result<Person> {
    PEOPLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .cloned()
        .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
}

fn yard_init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Nothing, Nothing>("yard.site.touch")
            .kind(Kind::Action)
            .mode(Mode::Read)
            .access(Level::User, "yard.site.manage")
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .function(
        function::<Nothing, Nothing>("yard.ftp.touch")
            .kind(Kind::Action)
            .mode(Mode::Read)
            .level(Level::Admin)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .function(
        function::<ListQuery, Page<Person>>("yard.site.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("yard.list.title").column(Column::new("title", ColumnType::Text)))
            .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
    )
    .function(
        function::<Person, Person>("yard.site.edit")
            .kind(Kind::Form)
            .level(Level::User)
            .unowned()
            .key("id")
            .ui(Form::new("yard.edit.title")
                .read("yard.person.get")
                .page("main", ["title", "sites"])
                .multi(["title"]))
            .handler(|call: Call<Person>| async move { person(&call.params().id) }),
    )
    .function(
        function::<Nothing, DownloadFile>("yard.site.fetch")
            .level(Level::User)
            .unowned()
            .download(|_: Call<Nothing>| async {
                Ok(keel_sdk::Download::bytes("a.txt", "text/plain", "a").into())
            }),
    )
    .stream(
        function::<Nothing, LogLine>("yard.site.watch")
            .level(Level::User)
            .unowned(),
        |_: Call<Nothing>| async { Ok(Lines::new(stream::empty())) },
    )
    .function(
        function::<Nothing, ConfirmPreview>("yard.site.preview")
            .kind(Kind::Get)
            .level(Level::User)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(ConfirmPreview::default()) }),
    )
    .function(
        function::<Pick, Person>("yard.person.get")
            .kind(Kind::Get)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Pick>| async move { person(&call.params().id) }),
    )
    .function(
        function::<ListQuery, Page<Person>>("yard.person.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("yard.list.title")
                .column(Column::new("title", ColumnType::Text))
                .column(Column::new("sites", ColumnType::Number).component("yard.site"))
                .action(
                    Action::new("drop", ActionRole::Button)
                        .function("yard.relay")
                        .confirm_with(ConfirmDetails {
                            from: Some("yard.site.preview".into()),
                            ..ConfirmDetails::default()
                        }),
                ))
            .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
    )
    .function(
        function::<Person, Person>("yard.person.edit")
            .kind(Kind::Form)
            .level(Level::User)
            .unowned()
            .key("id")
            .ui(Form::new("yard.edit.title")
                .read("yard.person.get")
                .page("main", ["title", "sites"])
                .multi(["title", "sites"]))
            .handler(|call: Call<Person>| async move {
                let mut people = PEOPLE.lock().unwrap_or_else(PoisonError::into_inner);
                let mut saved = call.params().clone();
                let known = people.get(&saved.id).and_then(|person| person.sites);
                saved.sites = saved.sites.or(known);
                people.insert(saved.id.clone(), saved.clone());
                Ok(saved)
            }),
    )
    .function(
        function::<Relay, Value>("yard.relay")
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Relay>| async move {
                let Relay { func, params } = call.params();
                call.invoke(func, params.clone()).await
            }),
    )
    .function(
        function::<Turn, Turned>("yard.turn")
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(|call: Call<Turn>| async move {
                let switches = call.require::<Switches>()?;
                let params = call.params();
                let changed = if params.off {
                    switches.turn_off(&call, &params.ids).await
                } else {
                    switches.turn_on(&call, &params.ids).await
                }
                .map_err(|error| {
                    KeelError::conflict("yard.refused").param("reason", error.to_string())
                })?;
                if params.fail {
                    return Err(KeelError::conflict("yard.failed"));
                }
                Ok(Turned { changed })
            }),
    )
    .view("yard.site.map", ViewSpec::new(Level::Reseller))
    .view("yard.mail.map", ViewSpec::new(Level::Reseller))
    .menu(MenuNode::new("yard/sites", "yard.site.list"))
    .menu(MenuNode::new("yard/people", "yard.person.list"))
    .permission("yard.site.manage", &[Level::User])
    .contribute(ComponentDef::new("yard.site", "yard.component.site"))
    .contribute(ComponentDef::new("yard.ftp", "yard.component.ftp").needs(["yard.site"]))
    .contribute(ComponentDef::new("yard.mail", "yard.component.mail"))
    .i18n("en", EN)
    .i18n("ru", RU);
    Ok(())
}

static PRODUCT: ProductManifest = ProductManifest {
    id: "yard",
    name: "yard.brand",
    version: "0.1.0",
    api: keel_types::DESCRIPTOR_VERSION,
    brand: Brand {
        logo: "yard.logo",
        hue: 200,
        chroma: 0.1,
    },
    modules: &[&YARD],
    bridges: &[],
    menu: &[MenuGroup {
        id: "yard",
        label: "menu.yard",
        icon: "globe",
        order: 10,
    }],
    levels: LevelLabels {
        labels: &[],
        disabled: &[],
    },
    account_kinds: &["user"],
    i18n: &[],
    assets: &[],
};

struct Sink(Id);

#[async_trait]
impl TaskSink for Sink {
    fn id(&self) -> Id {
        self.0
    }

    async fn progress(&self, _: u64, _: Option<u64>, _: Option<&str>) -> Result<()> {
        Ok(())
    }

    async fn log(&self, _: &str) -> Result<()> {
        Ok(())
    }

    async fn checkpoint(&self, _: Value) -> Result<()> {
        Ok(())
    }

    fn resume_from(&self) -> Option<Value> {
        None
    }

    fn is_cancelled(&self) -> bool {
        false
    }

    fn output_path(&self) -> PathBuf {
        PathBuf::from("/nonexistent")
    }

    fn stored(&self, _: DownloadFile) {}
}

async fn boot() -> Harness {
    Harness::new().product(&PRODUCT).boot().await
}

fn off(harness: &Harness) -> Vec<String> {
    harness.registry().components().off().into_iter().collect()
}

fn site(off: bool) -> Value {
    json!({ "ids": ["yard.site"], "off": off })
}

async fn turn(harness: &Harness, params: Value) -> std::result::Result<Value, Box<CallError>> {
    let reply = harness.call(Who::Admin, "yard.turn", params).await;
    match reply.error() {
        Some(error) => Err(Box::new(error.clone())),
        None => Ok(reply.data().expect("the data")["changed"].clone()),
    }
}

async fn refusal(harness: &Harness, who: Principal, func: &str, params: Value) -> CallError {
    let reply = harness
        .call_with(&who, func, params, CallOptions::default())
        .await;
    reply
        .error()
        .unwrap_or_else(|| panic!("{func} is refused"))
        .clone()
}

#[tokio::test]
async fn a_commit_replaces_the_state_before_the_reply_and_the_next_start_reads_it() {
    let harness = boot().await;
    assert!(off(&harness).is_empty());

    let ids = json!(["yard.site"]);
    assert_eq!(turn(&harness, site(true)).await, Ok(ids.clone()));
    assert_eq!(off(&harness), ["yard.ftp", "yard.site"]);
    let stored: Value =
        serde_json::from_str(&harness.database().rows(STORED).await[0]).expect("a document");
    let record = &stored["yard.site"];
    assert_eq!(
        record["by"],
        json!(harness.principal(Who::Admin).login),
        "{stored}"
    );
    assert!(record["at"].is_string(), "{stored}");
    assert_eq!(stored.as_object().map(|stored| stored.len()), Some(1));

    let failing = json!({ "ids": ids, "off": false, "fail": true });
    let failed = turn(&harness, failing).await.unwrap_err();
    assert_eq!(failed.key, "yard.failed");
    assert_eq!(off(&harness), ["yard.ftp", "yard.site"]);

    let nested = json!({ "func": "yard.turn", "params": { "ids": ["yard.mail"], "off": true } });
    let reply = harness.call(Who::Admin, "yard.relay", nested).await;
    assert_eq!(reply.data(), Some(&json!({ "changed": ["yard.mail"] })));
    assert_eq!(off(&harness), ["yard.ftp", "yard.mail", "yard.site"]);

    for (id, reason) in [
        (
            "yard.ftp",
            "the component yard.ftp needs yard.site, which is turned off",
        ),
        ("yard.gone", "no module declares the component yard.gone"),
    ] {
        let refused = turn(&harness, json!({ "ids": [id], "off": false }))
            .await
            .unwrap_err();
        assert_eq!(refused.params["reason"], reason);
    }

    let database = harness.stop().await;
    let harness = Harness::new()
        .product(&PRODUCT)
        .database(database)
        .boot()
        .await;
    assert_eq!(off(&harness), ["yard.ftp", "yard.mail", "yard.site"]);
    let states = harness
        .registry()
        .components()
        .states(harness.db())
        .await
        .expect("the states");
    assert_eq!(states["yard.mail"], ComponentState::Off);
    assert_eq!(
        states["yard.ftp"],
        ComponentState::OffWith("yard.site".to_owned())
    );
    assert_eq!(turn(&harness, site(false)).await, Ok(ids));
    assert_eq!(off(&harness), ["yard.mail"]);
    harness.finish().await;
}

#[tokio::test]
async fn an_unreadable_state_counts_as_everything_turned_on_and_the_next_turn_writes_over_it() {
    let database = boot().await.stop().await;
    database
        .rows("INSERT INTO keel_kv (key, value) VALUES ('components', '[]') RETURNING key")
        .await;
    let harness = Harness::new()
        .product(&PRODUCT)
        .database(database)
        .boot()
        .await;
    assert!(off(&harness).is_empty());
    turn(&harness, site(true)).await.expect("turned off");
    assert_eq!(off(&harness), ["yard.ftp", "yard.site"]);
    let stored = &harness.database().rows(STORED).await[0];
    assert!(stored.contains(r#""yard.site""#), "{stored}");
    harness.finish().await;
}

#[tokio::test]
async fn a_call_from_outside_to_a_component_that_is_off_is_refused_after_level_and_permission() {
    let harness = boot().await;
    turn(&harness, site(true)).await.expect("turned off");
    let user = harness.principal(Who::A1).clone();

    let mut russian = user.clone();
    russian.lang = "ru".to_owned();
    let mut socket = user.clone();
    socket.via = Via::Socket;
    for (who, name) in [
        (user.clone(), "Web server"),
        (russian, "Веб-сервер"),
        (socket, "Web server"),
    ] {
        let refused = refusal(&harness, who, "yard.site.touch", json!({})).await;
        assert_eq!(refused.code, ErrorCode::Forbidden);
        assert_eq!(refused.key, OFF);
        assert_eq!(
            Value::Object(refused.params),
            json!({ "component": "yard.site", "name": name })
        );
    }
    let admin = harness.principal(Who::Admin).clone();
    let with = refusal(&harness, admin, "yard.ftp.touch", json!({})).await;
    assert_eq!(with.params["component"], "yard.ftp");

    let group = json!({ "ids": ["a", "b"], "fields": { "title": "a" }, "mask": ["title"] });
    for (func, params) in [
        ("yard.site.edit", group),
        ("yard.site.fetch", json!({})),
        ("yard.site.watch", json!({})),
        ("keel.export", json!({ "func": "yard.site.list" })),
    ] {
        let refused = refusal(&harness, user.clone(), func, params).await;
        assert_eq!(refused.key, OFF, "{func}");
    }

    for (who, func, key) in [
        (Who::Reseller, "yard.site.touch", "keel.error.permission"),
        (Who::A1, "yard.ftp.touch", "keel.error.level"),
        (Who::A1, "yard.site.gone", "keel.error.function_not_found"),
    ] {
        let refused = refusal(&harness, harness.principal(who).clone(), func, json!({})).await;
        assert_eq!(refused.key, key, "{func}");
    }

    turn(&harness, site(false)).await.expect("turned on");
    let reply = harness.call(Who::A1, "yard.site.touch", json!({})).await;
    assert!(reply.error().is_none(), "{:?}", reply.error());
    harness.finish().await;
}

#[tokio::test]
async fn nested_internal_task_and_peer_calls_pass_while_the_component_is_off() {
    let harness = boot().await;
    turn(&harness, site(true)).await.expect("turned off");
    let user = harness.principal(Who::A1).clone();

    let nested = json!({ "func": "yard.site.touch", "params": {} });
    let reply = harness.call(Who::A1, "yard.relay", nested).await;
    assert!(reply.error().is_none(), "{:?}", reply.error());

    let caller = harness
        .registry()
        .services()
        .get::<dyn Caller>()
        .expect("the caller");
    caller
        .call(
            user.clone(),
            "yard.site.touch",
            json!({}),
            CallerOptions::default(),
        )
        .await
        .expect("an internal call passes");

    let task = CallOptions {
        task: Some(TaskHandle::new(Arc::new(Sink(Id::generate())))),
        ..CallOptions::default()
    };
    let mut peer = user.clone();
    peer.scope = Scope::Peer(PeerScope {
        functions: vec!["yard.*".to_owned()],
        level: Level::User,
        on_behalf: true,
    });
    for (who, options) in [(user, task), (peer, CallOptions::default())] {
        let reply = harness
            .call_with(&who, "yard.site.touch", json!({}), options)
            .await;
        assert!(reply.error().is_none(), "{:?}", reply.error());
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_boot_the_descriptors_and_the_meta_version_follow_in_the_same_reply() {
    let harness = boot().await;
    let http = harness.http().await;
    let shell = async || -> Boot {
        serde_json::from_value(http.get(Who::Admin, "/api/v1/boot").await.json()).expect("a boot")
    };
    let funcs = |boot: &Boot| -> Vec<String> {
        let items = boot.menu.iter().filter(|group| group.id == "yard");
        items
            .flat_map(|group| group.items.iter().map(|item| item.func.clone()))
            .collect()
    };
    let before = shell().await;
    assert_eq!(funcs(&before), ["yard.person.list", "yard.site.list"]);
    assert_eq!(before.views, ["yard.mail.map", "yard.site.map"]);

    let turned = http
        .post(Who::Admin, "/api/v1/call/yard.turn", &site(true))
        .await;
    assert_eq!(turned.status, 200, "{}", turned.body);
    let after = shell().await;
    assert_ne!(after.meta, before.meta);
    assert_eq!(turned.header(META), Some(after.meta.as_str()));
    assert_eq!(funcs(&after), ["yard.person.list"]);
    assert_eq!(after.views, ["yard.mail.map"]);

    let listed = http.get(Who::Admin, "/api/v1/functions").await.json();
    let names: Vec<&str> = listed
        .as_array()
        .expect("descriptors")
        .iter()
        .filter_map(|descriptor| descriptor["name"].as_str())
        .collect();
    assert!(names.contains(&"yard.person.list"));
    assert!(!names.iter().any(|name| name.starts_with("yard.site.")));
    for (who, name, status, key) in [
        (Who::A1, "yard.site.list", 403, OFF),
        (Who::Admin, "yard.site.map", 403, OFF),
        (
            Who::A1,
            "yard.site.map",
            404,
            "keel.error.function_not_found",
        ),
        (
            Who::Admin,
            "yard.mail.map",
            404,
            "keel.error.function_not_found",
        ),
        (
            Who::Admin,
            "yard.site.gone",
            404,
            "keel.error.function_not_found",
        ),
    ] {
        let answer = http.get(who, &format!("/api/v1/functions/{name}")).await;
        assert_eq!(answer.status, status, "{name}: {}", answer.body);
        assert_eq!(answer.json()["error"]["key"], key, "{name}");
    }
    let raw = http.get(Who::A1, "/api/v1/x/yard/site.fetch").await;
    assert_eq!(raw.status, 403, "{}", raw.body);
    assert_eq!(raw.json()["error"]["key"], OFF);

    turn(&harness, site(false)).await.expect("turned on");
    let again = shell().await;
    assert_eq!(again.meta, before.meta);
    assert_eq!(funcs(&again), funcs(&before));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_field_and_a_column_of_a_component_leave_with_it_and_a_saved_form_keeps_the_value() {
    let harness = boot().await;
    let http = harness.http().await;
    let describe = async |name: &str| {
        http.get(Who::A1, &format!("/api/v1/functions/{name}"))
            .await
            .json()
    };
    let edit = async |params: Value| harness.call(Who::A1, "yard.person.edit", params).await;
    let id = Id::generate().to_string();
    let saved = edit(json!({ "id": id, "title": "a", "sites": 3 })).await;
    assert_eq!(saved.data().expect("saved")["sites"], 3);
    let whole = describe("yard.person.edit").await;
    assert!(whole["params"]["properties"]["sites"].is_object());
    let listed = describe("yard.person.list").await;
    assert_eq!(listed["ui"]["columns"][1]["key"], "sites");
    assert_eq!(
        listed["ui"]["actions"][0]["confirm"]["from"],
        "yard.site.preview"
    );

    turn(&harness, site(true)).await.expect("turned off");
    let cut = describe("yard.person.edit").await;
    for part in ["params", "result"] {
        let properties = cut[part]["properties"].as_object().expect("properties");
        assert!(properties.contains_key("title") && !properties.contains_key("sites"));
    }
    assert_eq!(cut["ui"]["pages"][0]["fields"], json!(["title"]));
    assert_eq!(cut["ui"]["multi"], json!(["title"]));
    let listed = describe("yard.person.list").await;
    assert_eq!(listed["ui"]["columns"].as_array().map(Vec::len), Some(1));
    let action = &listed["ui"]["actions"][0];
    assert_eq!(action["id"], "drop");
    assert!(action["confirm"].get("from").is_none(), "{action}");

    let sent = edit(json!({ "id": id, "title": "b", "sites": 9 })).await;
    let refused = sent.error().expect("refused");
    assert_eq!(refused.code, ErrorCode::ForbiddenField);
    assert_eq!(refused.fields[0].path, "sites");
    let group = |name: &str, value: Value| json!({ "ids": [id], "fields": { name: value }, "mask": [name] });
    let masked = edit(group("sites", json!(9))).await;
    let refused = masked.error().expect("refused");
    assert_eq!(refused.fields[0].key.as_deref(), Some(MULTI_FIELD_KEY));

    let saved = edit(json!({ "id": id, "title": "b", "sites": null })).await;
    assert_eq!(saved.data(), Some(&json!({ "id": id, "title": "b" })));
    let grouped = edit(group("title", json!("c"))).await;
    assert_eq!(grouped.data(), Some(&json!({ "updated": 1 })));

    turn(&harness, site(false)).await.expect("turned on");
    let read = harness
        .call(Who::A1, "yard.person.get", json!({ "id": id }))
        .await;
    assert_eq!(
        read.data(),
        Some(&json!({ "id": id, "title": "c", "sites": 3 }))
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
