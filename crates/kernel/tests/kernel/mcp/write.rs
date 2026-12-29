use std::collections::BTreeMap;

use keel_sdk::system::{TaskRunner, TaskSpec};
use keel_testkit::tokio::{self, sync::Semaphore};
use keel_types::TaskState;

use super::*;

const FIND: &str = "keel_find";
const READ: &str = "keel_read";
const CHANGE: &str = "keel_change";
const REMOVE: &str = "keel_remove";
const ADD: &str = "yard.item.add";
const DROP: &str = "yard.item.drop";
const EDIT: &str = "yard.item.edit";
const LOOK: &str = "yard.item.get";
const PACK: &str = "yard.item.pack";
const TASKS: &str = "task.list";
const TOOL: &str = "keel.error.assistant.tool";
const UNFINISHED: &str = "keel.error.assistant.unfinished";
const KEY: &str = "key-0001";
const YARD_EN: &str = r#"{ "yard": { "item": {
    "edit": { "title": "Edit an item" }, "pack": { "title": "Pack an item" }, "label": "Label"
} } }"#;
const TASKS_EN: &str =
    r#"{ "task": { "list": { "title": "Tasks" }, "column": { "name": "Name" } } }"#;

static RUNS: LazyLock<Mutex<BTreeMap<String, usize>>> = LazyLock::new(Mutex::default);
static GATES: LazyLock<Mutex<BTreeMap<String, Arc<Semaphore>>>> = LazyLock::new(Mutex::default);

#[derive(Deserialize, JsonSchema)]
struct Labelled {
    label: String,
}

#[derive(Deserialize, JsonSchema)]
struct Edited {
    id: String,
    label: String,
}

#[derive(Deserialize, JsonSchema)]
struct Picked {
    id: String,
}

#[derive(Deserialize, JsonSchema)]
struct Several {
    ids: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct Done {
    label: String,
    runs: usize,
}

fn runs(label: &str) -> usize {
    locked(&RUNS).get(label).copied().unwrap_or_default()
}

fn ran(label: &str) -> Done {
    let mut runs = locked(&RUNS);
    let count = runs.entry(label.to_owned()).or_default();
    *count += 1;
    Done {
        label: label.to_owned(),
        runs: *count,
    }
}

fn gate(label: &str) -> Arc<Semaphore> {
    let gate = Arc::new(Semaphore::new(0));
    locked(&GATES).insert(label.to_owned(), gate.clone());
    gate
}

async fn add(call: Call<Labelled>) -> Result<Done> {
    let label = &call.params().label;
    let done = ran(label);
    let gate = locked(&GATES).get(label).cloned();
    if let Some(gate) = gate {
        let _ = gate.acquire().await;
    }
    Ok(done)
}

struct Queue;

#[async_trait]
impl TaskRunner for Queue {
    async fn spawn(&self, spec: TaskSpec) -> Result<Id> {
        ran(spec.params["label"].as_str().unwrap_or_default());
        Ok(Id::generate())
    }

    async fn enqueue(&self, _: &Db, spec: TaskSpec) -> Result<Id> {
        self.spawn(spec).await
    }

    async fn wake(&self, _: Id) -> Result<()> {
        Ok(())
    }

    async fn progress(&self, _: Id, _: u64, _: Option<u64>, _: Option<&str>) -> Result<()> {
        Ok(())
    }

    async fn log(&self, _: Id, _: &str) -> Result<()> {
        Ok(())
    }

    async fn checkpoint(&self, _: Id, _: Value) -> Result<()> {
        Ok(())
    }

    async fn cancel(&self, _: Id) -> Result<()> {
        Ok(())
    }

    async fn cancel_queued(&self, _: &Db, _: Id, _: Id) -> Result<u64> {
        Ok(0)
    }

    async fn state(&self, _: Id) -> Result<TaskState> {
        Ok(TaskState::Queued)
    }

    async fn quiesce(&self, _: Id) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }

    fn resume(&self) -> Result<()> {
        Ok(())
    }
}

static YARD: ModuleDef = ModuleDef {
    id: "yard",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: yard,
};

static QUEUE: ModuleDef = ModuleDef {
    id: "task",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: queue,
};

fn yard(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Picked, Done>(LOOK)
            .kind(Kind::Get)
            .key("id")
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Picked>| async move {
                let label = call.params().id.clone();
                let runs = runs(&label);
                Ok(Done { label, runs })
            }),
    )
    .function(
        function::<Labelled, Done>(ADD)
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(add),
    )
    .function(
        function::<Edited, Done>(EDIT)
            .kind(Kind::Form)
            .key("id")
            .level(Level::User)
            .unowned()
            .ui(Form::new("yard.item.edit.title").read(LOOK))
            .handler(|call: Call<Edited>| async move {
                let Edited { id, label } = call.params();
                Ok(ran(&format!("{id} {label}")))
            }),
    )
    .function(
        function::<Labelled, Done>(PACK)
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .ui(ActionScreen::new("yard.item.pack.title").result(ScreenResult::Task))
            .handler(add),
    )
    .function(
        function::<Several, Nothing>(DROP)
            .kind(Kind::Action)
            .key("ids")
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Several>| async move {
                for id in &call.params().ids {
                    ran(id);
                }
                Ok(Nothing {})
            }),
    )
    .for_assistants(AssistantRight::Read, &[LOOK])
    .for_assistants(AssistantRight::Change, &[ADD, EDIT, PACK])
    .for_assistants(AssistantRight::Remove, &[DROP])
    .i18n("en", YARD_EN);
    Ok(())
}

fn queue(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<ListQuery, Page<Item>>(TASKS)
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("task.list.title").column(Column::new("name", ColumnType::Text)))
            .source(Books),
    )
    .for_assistants(AssistantRight::Read, &[TASKS])
    .provide::<dyn TaskRunner>(Arc::new(Queue))
    .i18n("en", TASKS_EN);
    Ok(())
}

async fn boot() -> Harness {
    Harness::new()
        .module(&SHELF)
        .module(&ON)
        .module(&YARD)
        .module(&QUEUE)
        .boot()
        .await
}

async fn patient(harness: &Harness, seconds: u64) -> TestHttp {
    harness
        .http_with(HttpOptions {
            assistant_patience: Duration::from_secs(seconds),
            ..HttpOptions::default()
        })
        .await
}

fn given(harness: &Harness, change: bool, remove: bool) -> String {
    let scope = Scope::Assistant(AssistantScope {
        token: Id::generate(),
        change,
        remove,
    });
    hold(harness, Who::A1, scope)
}

fn audited(token: &str) -> Vec<String> {
    let scope = locked(&HOLDERS)[token].scope.clone();
    locked(&TRAIL.0)
        .iter()
        .filter(|event| event.principal.scope == scope)
        .map(|event| event.function.clone())
        .collect()
}

async fn act(
    http: &TestHttp,
    token: &str,
    name: &str,
    function: &str,
    key: &str,
    params: Value,
) -> Value {
    let arguments = json!({ "function": function, "params": params, "idempotencyKey": key });
    tool(http, token, name, arguments).await
}

async fn add_with(http: &TestHttp, token: &str, key: &str, label: &str) -> Value {
    act(http, token, CHANGE, ADD, key, json!({ "label": label })).await
}

#[tokio::test]
async fn each_right_brings_its_own_tool_and_functions_and_the_rest_is_refused_and_audited() {
    let harness = boot().await;
    let http = harness.http().await;
    for (change, remove) in [(false, false), (true, false), (false, true), (true, true)] {
        let token = given(&harness, change, remove);
        let label = format!("closed {change} {remove}");
        let mut tools = vec![FIND, "keel_describe", READ];
        tools.extend(change.then_some(CHANGE));
        tools.extend(remove.then_some(REMOVE));
        let listed = ask(&http, &token, "tools/list", json!({})).await.json();
        let listed = listed["result"]["tools"].as_array().expect("tools");
        let names: Vec<&str> = listed
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, tools);
        for tool in listed {
            let hints = &tool["annotations"];
            let destroys = match tool["name"].as_str() {
                Some(CHANGE) => json!(false),
                Some(REMOVE) => json!(true),
                _ => Value::Null,
            };
            assert_eq!(hints["destructiveHint"], destroys, "{tool}");
            assert_eq!(hints["readOnlyHint"], json!(destroys.is_null()), "{tool}");
            assert_eq!(
                hints["idempotentHint"] == json!(true),
                !destroys.is_null(),
                "{tool}"
            );
        }
        let greeting = ask(&http, &token, "server/discover", json!({}))
            .await
            .json();
        let instructions = greeting["result"]["instructions"].as_str().expect("a text");
        assert_eq!(instructions.contains(CHANGE), change);
        assert_eq!(instructions.contains(REMOVE), remove);

        let mut open = vec![LOOK];
        if change {
            open.extend([ADD, EDIT, PACK]);
        }
        if remove {
            open.push(DROP);
        }
        open.sort_unstable();
        let result = tool(&http, &token, FIND, json!({ "module": "yard" })).await;
        assert_eq!(found(&result), open);

        let params = json!({ "label": label, "ids": [label] });
        let nothing = act(&http, &token, CHANGE, "yard.nothing.add", KEY, json!({})).await;
        assert_eq!(failed(&nothing), UNAVAILABLE);
        let mut closed: Vec<&str> = Vec::new();
        for (function, held) in [(ADD, change), (DROP, remove)] {
            if held {
                continue;
            }
            for name in [CHANGE, REMOVE] {
                let refused = act(&http, &token, name, function, KEY, params.clone()).await;
                assert_eq!(refused, nothing, "{name} {function}");
            }
            assert_eq!(read(&http, &token, function, json!({})).await, nothing);
            closed.extend([function; 3]);
        }
        assert_eq!(refusals(&token), closed);
        assert_eq!(runs(&label), 0);
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_wrong_tool_names_the_right_one_and_runs_nothing() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = given(&harness, true, true);
    let label = "wrong tool";
    let params = json!({ "id": label, "ids": [label], "label": label });
    let mut answers = Vec::new();
    for (name, function, right) in [
        (CHANGE, LOOK, READ),
        (CHANGE, DROP, REMOVE),
        (REMOVE, LOOK, READ),
        (REMOVE, ADD, CHANGE),
    ] {
        let answer = act(&http, &token, name, function, KEY, params.clone()).await;
        answers.push((answer, right));
    }
    for (function, right) in [(ADD, CHANGE), (DROP, REMOVE)] {
        let answer = read(&http, &token, function, params.clone()).await;
        answers.push((answer, right));
    }
    for (answer, right) in answers {
        assert_eq!(failed(&answer), TOOL);
        assert_eq!(
            answer["structuredContent"]["params"],
            json!({ "tool": right })
        );
    }
    assert_eq!(runs(label), 0);
    assert_eq!(audited(&token), Vec::<String>::new());
    harness.finish().await;
}

#[tokio::test]
async fn an_action_needs_a_key_and_runs_once_for_its_key_its_body_and_its_token() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = given(&harness, true, false);
    let label = "keyed";
    let long = "k".repeat(201);
    for key in [
        None,
        Some("key-001"),
        Some(long.as_str()),
        Some("key\t0001"),
        Some("key-000\u{e9}"),
    ] {
        let mut arguments = json!({ "function": ADD, "params": { "label": label } });
        if let Some(key) = key {
            arguments["idempotencyKey"] = json!(key);
        }
        let refused = tool(&http, &token, CHANGE, arguments).await;
        assert_eq!(failed(&refused), "keel.error.validation", "{key:?}");
        assert_eq!(
            refused["structuredContent"]["fields"][0]["path"],
            json!("idempotencyKey"),
            "{key:?}"
        );
    }
    assert_eq!(runs(label), 0);

    let first = add_with(&http, &token, KEY, label).await;
    assert_eq!(told(&first), &json!({ "label": label, "runs": 1 }));
    let repeat = add_with(&http, &token, KEY, label).await;
    assert_eq!(told(&repeat), told(&first));
    let changed = add_with(&http, &token, KEY, "keyed otherwise").await;
    assert_eq!(failed(&changed), "keel.error.idempotency_mismatch");
    assert_eq!((runs(label), runs("keyed otherwise")), (1, 0));

    let other = given(&harness, true, false);
    let second = add_with(&http, &other, KEY, label).await;
    assert_eq!(told(&second), &json!({ "label": label, "runs": 2 }));
    harness.finish().await;
}

#[tokio::test]
async fn a_long_action_goes_on_and_a_repeat_with_its_key_brings_the_result() {
    let harness = boot().await;
    let http = patient(&harness, 3).await;
    let token = given(&harness, true, false);
    let label = "long";
    let held = gate(label);
    let first = add_with(&http, &token, KEY, label).await;
    assert_eq!(failed(&first), UNFINISHED);
    let release = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        held.add_permits(1);
    };
    let (repeat, ()) = tokio::join!(add_with(&http, &token, KEY, label), release);
    assert_eq!(told(&repeat), &json!({ "label": label, "runs": 1 }));
    assert_eq!(runs(label), 1);
    harness.finish().await;
}

#[tokio::test]
async fn an_unfinished_action_keeps_its_place_until_it_ends() {
    let harness = boot().await;
    let http = patient(&harness, 2).await;
    let token = given(&harness, true, false);
    let label = "held";
    let held = gate(label);
    let (a, b, c, d) = tokio::join!(
        add_with(&http, &token, "held-0001", label),
        add_with(&http, &token, "held-0002", label),
        add_with(&http, &token, "held-0003", label),
        add_with(&http, &token, "held-0004", label),
    );
    for unfinished in [a, b, c, d] {
        assert_eq!(failed(&unfinished), UNFINISHED);
    }
    assert_eq!(runs(label), 4);
    let look = || tool(&http, &token, FIND, json!({}));
    assert_eq!(failed(&look().await), RATE);
    held.add_permits(1);
    let mut tries = 0;
    while look().await["isError"] == json!(true) {
        tries += 1;
        assert!(tries < 20, "the places are never free again");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_token_that_changes_too_often_waits_while_its_reads_go_on() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = given(&harness, true, false);
    let label = "often";
    for turn in 1..=5 {
        let done = add_with(&http, &token, &format!("often-{turn:04}"), label).await;
        assert_eq!(told(&done)["runs"], json!(turn));
    }
    let slowed = add_with(&http, &token, "often-0006", label).await;
    assert_eq!(failed(&slowed), RATE);
    let seconds = slowed["structuredContent"]["params"]["seconds"].as_u64();
    assert!(seconds.is_some_and(|seconds| (1..=30).contains(&seconds)));
    assert_eq!(runs(label), 5);
    told(&read(&http, &token, LOOK, json!({ "id": label })).await);
    harness.finish().await;
}

#[tokio::test]
async fn an_action_that_goes_on_as_a_task_gives_its_number_and_where_to_look() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = given(&harness, true, false);
    let label = "packed";
    let pack = || act(&http, &token, CHANGE, PACK, KEY, json!({ "label": label }));
    let first = pack().await;
    let task = told(&first)["task"]["id"].as_str().expect("a task");
    assert!(task.parse::<Id>().is_ok(), "{task}");
    assert_eq!(told(&first), &json!({ "task": { "id": task } }));
    let hint = first["structuredContent"]["hint"].as_str().expect("a hint");
    assert!(hint.contains(TASKS), "{hint}");
    assert_eq!(pack().await, first);
    assert_eq!(runs(label), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_described_action_takes_one_object_and_names_the_function_that_reads_it() {
    let harness = boot().await;
    let http = harness.http().await;
    let token = given(&harness, true, true);
    let mut described = Vec::new();
    for function in [ADD, DROP, EDIT] {
        let asked = json!({ "function": function });
        described.push(tool(&http, &token, "keel_describe", asked).await);
    }
    let [add, drop, edit] = described.as_slice() else {
        panic!("three descriptions");
    };
    let ids = &told(drop)["params"]["properties"]["ids"];
    assert_eq!(ids["maxItems"], json!(1), "{ids}");
    let edited = told(edit);
    assert_eq!(edited["right"], json!("change"));
    assert_eq!(edited["read"], json!(LOOK));
    let id = &edited["params"]["properties"]["id"];
    assert_eq!(id.get("maxItems"), None, "{id}");
    assert!(edit["structuredContent"]["hint"].is_string());
    assert_eq!(told(add).get("read"), None);
    assert_eq!(add["structuredContent"].get("hint"), None);
    harness.finish().await;
}
