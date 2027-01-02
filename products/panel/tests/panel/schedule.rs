use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_host::api::{HostExecutor, Origin};
use keel_hosting_schedule::{Keeper, stamped};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::restored::forget_the_marks_of;
use crate::support::{
    PATIENCE, Site, composed, create, data, eventually, panel, rows, state_becomes,
};

const LIST: &str = "hosting.schedule.list";
const CREATE: &str = "hosting.schedule.create";
const EDIT: &str = "hosting.schedule.edit";
const SWITCH: &str = "hosting.schedule.switch";
const DELETE: &str = "hosting.schedule.delete";
const CONFIRM: &str = "hosting.schedule.confirm";
const TOLD: &str = "SELECT command || ' ' || state || ' ' || coalesce(error, '') FROM hosting_schedule_task ORDER BY command";
const TOO_LONG: &str =
    r#"long error {"key":"hosting.schedule.refused.run_time","params":{"max":10}}"#;
const TOO_LONG_TWO: &str =
    r#"two error {"key":"hosting.schedule.refused.run_time","params":{"max":10}}"#;
const MARKS: &str =
    "SELECT command || ' ' || confirmed::text FROM hosting_schedule_task ORDER BY command";

#[derive(Default)]
struct Kept {
    closed: bool,
    tasks: Vec<Value>,
}

impl Kept {
    fn stamped(&self) -> (String, Vec<Value>) {
        let (whole, each) =
            stamped(self.closed, Value::Array(self.tasks.clone())).expect("a list the agent takes");
        let each = each
            .into_iter()
            .map(|(id, print)| json!({ "id": id, "fingerprint": print }))
            .collect();
        (whole, each)
    }

    fn over_the_limit(&self, longest: u64, current: Option<&Kept>) -> Option<String> {
        let standing = current.map(|kept| kept.stamped().1).unwrap_or_default();
        self.stamped()
            .1
            .into_iter()
            .filter(|stamp| !standing.contains(stamp))
            .find_map(|stamp| {
                self.tasks
                    .iter()
                    .find(|task| {
                        task["id"] == stamp["id"]
                            && task["enabled"] == json!(true)
                            && task["runSeconds"].as_u64() > Some(longest)
                    })
                    .and_then(|task| task["id"].as_str().map(str::to_owned))
            })
    }
}

#[derive(Default)]
struct Lists {
    held: BTreeMap<String, Kept>,
    is_down: bool,
    loses_an_answer: bool,
    is_broken: bool,
    longest: Option<u64>,
    quiet: u32,
    moved_under: Option<Value>,
    written: u32,
}

#[derive(Default)]
struct Agent(Mutex<Lists>);

impl Agent {
    fn lists(&self) -> MutexGuard<'_, Lists> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn commands(&self, account: &str) -> Vec<String> {
        let lists = self.lists();
        let mut commands: Vec<String> = lists
            .held
            .get(account)
            .map(|kept| &kept.tasks)
            .into_iter()
            .flatten()
            .filter_map(|task| task["command"].as_str().map(str::to_owned))
            .collect();
        commands.sort();
        commands
    }

    fn is_closed(&self, account: &str) -> Option<bool> {
        self.lists().held.get(account).map(|kept| kept.closed)
    }
}

#[async_trait]
impl HostExecutor for Agent {
    async fn execute(&self, _: &Origin, op: &str, args: Value) -> Result<Value> {
        let mut lists = self.lists();
        if lists.is_down {
            return Err(KeelError::unavailable("host.error.unreachable"));
        }
        if op == "hosting.schedule.look" {
            let after = args["after"].as_str().unwrap_or_default();
            let accounts: Vec<Value> = lists
                .held
                .iter()
                .filter(|(name, _)| name.as_str() > after)
                .map(|(name, kept)| {
                    let (whole, each) = kept.stamped();
                    json!({ "account": name, "fingerprint": whole, "tasks": each })
                })
                .collect();
            return Ok(json!({ "accounts": accounts, "next": null }));
        }
        assert_eq!(op, "hosting.schedule.put");
        if lists.is_broken {
            return Err(KeelError::internal("host.error.io")
                .param("detail", "/var/lib/keel-schedule: denied"));
        }
        let account = args["account"].as_str().expect("an account").to_owned();
        if lists.quiet > 0 {
            lists.quiet -= 1;
        } else if let Some(task) = lists.moved_under.take() {
            let kept = lists.held.entry(account.clone()).or_default();
            kept.tasks.push(task);
        }
        let current = lists.held.get(&account).map(|kept| kept.stamped().0);
        if current.as_deref() != args["over"].as_str() {
            return Err(KeelError::conflict("host.error.conflict"));
        }
        let kept = Kept {
            closed: args["closed"].as_bool().expect("closed or not"),
            tasks: args["tasks"].as_array().expect("the tasks").clone(),
        };
        let refused = lists.longest.and_then(|longest| {
            let id = kept.over_the_limit(longest, lists.held.get(&account))?;
            Some((id, longest))
        });
        if let Some((id, longest)) = refused {
            return Err(KeelError::validation("host.error.args").param(
                "detail",
                format!("the task {id} is refused: runSeconds is not between 1 and {longest}"),
            ));
        }
        lists.written += 1;
        if kept.tasks.is_empty() {
            lists.held.remove(&account);
        } else {
            lists.held.insert(account, kept);
        }
        if std::mem::take(&mut lists.loses_an_answer) {
            return Err(KeelError::unavailable("host.error.timeout"));
        }
        Ok(json!({ "fingerprint": null }))
    }
}

fn reach(harness: &Harness, agent: &Arc<Agent>) {
    harness
        .registry()
        .services()
        .get::<Keeper>()
        .expect("the keeper of the schedule module")
        .reach(agent.clone());
}

async fn started(site: &Site) -> (Harness, Arc<Agent>) {
    let harness = panel(site).await;
    let agent = Arc::new(Agent::default());
    reach(&harness, &agent);
    (harness, agent)
}

async fn user(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

fn wanted(user: &str, command: &str) -> Value {
    json!({
        "user": user,
        "name": command,
        "command": command,
        "schedule": "*/5 * * * *",
        "timezone": "Europe/Budapest",
    })
}

async fn task(harness: &Harness, who: Who, user: &str, command: &str) -> String {
    let reply = harness.call(who, CREATE, wanted(user, command)).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    state_is(harness, &id, "active").await;
    id
}

async fn state_is(harness: &Harness, id: &str, state: &str) {
    let sql = format!("SELECT state FROM hosting_schedule_task WHERE id = '{id}'");
    eventually(&format!("the task {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

async fn list(harness: &Harness, who: Who) -> Value {
    data(&harness.call(who, LIST, json!({})).await).clone()
}

async fn names(harness: &Harness, who: Who) -> Vec<String> {
    let mut names: Vec<String> = list(harness, who).await["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect();
    names.sort();
    names
}

fn not_found(reply: &Reply, what: &str) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{what} was allowed"));
    assert_eq!(error.code, ErrorCode::NotFound, "{what}: {error:?}");
}

fn refused_at(reply: &Reply, field: &str, key: &str) {
    let error = reply.error().unwrap_or_else(|| panic!("{key} was allowed"));
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, field, "{error:?}");
    assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
}

#[tokio::test]
async fn a_task_is_kept_by_the_panel_and_handed_to_the_agent_in_the_list_of_its_user() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = task(&harness, Who::A1, &alice, "php artisan schedule:run").await;
    assert_eq!(agent.commands("hp_alice"), ["php artisan schedule:run"]);

    let told = list(&harness, Who::A1).await;
    let row = &told["data"][0];
    assert_eq!(row["command"], json!("php artisan schedule:run"));
    assert_eq!(row["when"], json!("Every 5 minutes"));
    assert_eq!(row["user"], json!("hp_alice"));
    assert_eq!(row["status"], Value::Null);
    assert!(row["next"].is_string(), "{row}");
    assert_eq!(told["totals"], json!({ "kept": 1, "limit": 20 }));
    assert_eq!(told["notice"], Value::Null);

    let reply = harness
        .call(Who::A1, SWITCH, json!({ "id": id, "to": "off" }))
        .await;
    assert_eq!(data(&reply)["next"], Value::Null);
    eventually("the task turned off at the agent", async || {
        agent.lists().held["hp_alice"].tasks[0]["enabled"] == json!(false)
    })
    .await;

    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": id, "command": "date" }))
        .await;
    assert_eq!(data(&reply)["command"], Value::Null);
    eventually("the new command at the agent", async || {
        agent.commands("hp_alice") == ["date"]
    })
    .await;

    let reply = harness.call(Who::A1, DELETE, json!({ "ids": [id] })).await;
    assert_eq!(data(&reply)["changed"], json!(1));
    eventually("the empty list removed at the agent", async || {
        agent.is_closed("hp_alice").is_none()
    })
    .await;
}

#[tokio::test]
async fn the_tasks_and_runs_of_another_account_are_not_found() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let id = task(&harness, Who::A1, &alice, "date").await;
    let run = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_schedule_run (id, task_id, account_id, planned_at, outcome, manual, overlapped, output, output_cut) VALUES ($1, $2, $3, now(), 'done', false, false, 'said', false)",
            [
                run.as_str().into(),
                id.as_str().into(),
                harness.fixtures().accounts.a1.to_string().into(),
            ],
        ))
        .await
        .expect("the row of a run");

    assert!(names(&harness, Who::A2).await.is_empty());
    for (function, params) in [
        ("hosting.schedule.get", json!({ "id": id })),
        ("hosting.schedule.run.get", json!({ "id": run })),
        (EDIT, json!({ "id": id, "command": "id" })),
        (SWITCH, json!({ "id": id, "to": "off" })),
        (DELETE, json!({ "ids": [id] })),
        (CONFIRM, json!({ "id": id })),
    ] {
        not_found(&harness.call(Who::A2, function, params).await, function);
    }
    let reply = harness.call(Who::A2, CREATE, wanted(&alice, "id")).await;
    refused_at(&reply, "user", "keel.error.not_found");
    let scoped = json!({ "scope": { "task": id } });
    let reply = harness
        .call(Who::A2, "hosting.schedule.run.list", scoped.clone())
        .await;
    assert_eq!(data(&reply)["total"], json!(0));
    assert_eq!(agent.commands("hp_alice"), ["date"]);

    let reply = harness
        .call(Who::A1, "hosting.schedule.run.list", scoped)
        .await;
    assert_eq!(data(&reply)["total"], json!(1));
    assert_eq!(data(&reply)["data"][0]["output"], Value::Null);
    let reply = harness
        .call(Who::A1, "hosting.schedule.run.get", json!({ "id": run }))
        .await;
    assert_eq!(data(&reply)["output"], json!("said"));
}

#[tokio::test]
async fn a_reseller_keeps_the_tasks_of_its_own_accounts_and_no_others() {
    let site = Site::new();
    let (harness, _agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    let eve = user(&harness, Who::Unrelated, "eve").await;
    task(&harness, Who::Reseller, &alice, "one").await;
    task(&harness, Who::A2, &carol, "two").await;
    let foreign = task(&harness, Who::Unrelated, &eve, "three").await;

    assert_eq!(names(&harness, Who::Reseller).await, ["one", "two"]);
    assert_eq!(names(&harness, Who::Admin).await, ["one", "three", "two"]);
    let reply = harness
        .call(Who::Reseller, SWITCH, json!({ "id": foreign, "to": "off" }))
        .await;
    not_found(&reply, "switching a task of a foreign account");
    let reply = harness
        .call(Who::Reseller, CREATE, wanted(&eve, "id"))
        .await;
    refused_at(&reply, "user", "keel.error.not_found");
}

#[tokio::test]
async fn a_lost_answer_is_told_by_the_fingerprint_and_a_list_that_moved_is_written_over() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    agent.lists().loses_an_answer = true;
    task(&harness, Who::A1, &alice, "one").await;
    assert_eq!(agent.lists().written, 1);

    let mut stranger = agent.lists().held["hp_alice"].tasks[0].clone();
    stranger["id"] = json!(Id::generate());
    stranger["command"] = json!("stranger");
    agent.lists().moved_under = Some(stranger);
    task(&harness, Who::A1, &alice, "two").await;
    assert_eq!(agent.commands("hp_alice"), ["one", "two"]);
    assert_eq!(agent.lists().written, 2);
}

#[tokio::test]
async fn a_task_waits_while_the_agent_is_away_and_is_handed_over_when_it_is_back() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    agent.lists().is_down = true;
    let reply = harness.call(Who::A1, CREATE, wanted(&alice, "date")).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    let sql = format!(
        "SELECT state || ' ' || coalesce(error, '') FROM hosting_schedule_task WHERE id = '{id}'"
    );
    eventually("the failure on the task", async || {
        rows(&harness, &sql).await == ["pending host.error.unreachable"]
    })
    .await;

    agent.lists().is_down = false;
    state_is(&harness, &id, "active").await;
    assert_eq!(rows(&harness, &sql).await, ["active "]);
    assert_eq!(agent.commands("hp_alice"), ["date"]);

    agent.lists().is_broken = true;
    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": id, "command": "uptime" }))
        .await;
    data(&reply);
    eventually("the key of the failure alone on the task", async || {
        rows(&harness, &sql).await == ["error host.error.io"]
    })
    .await;
    assert_eq!(
        list(&harness, Who::A1).await["data"][0]["next"],
        Value::Null
    );
    agent.lists().is_broken = false;
    state_is(&harness, &id, "active").await;
    assert_eq!(agent.commands("hp_alice"), ["uptime"]);
}

#[tokio::test]
async fn a_task_the_agent_does_not_take_stays_out_and_holds_back_no_other() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let one = task(&harness, Who::A1, &alice, "one").await;
    agent.lists().longest = Some(600);
    let mut params = wanted(&alice, "long");
    params["runMinutes"] = json!(30);
    let reply = harness.call(Who::A1, CREATE, params).await;
    let long = data(&reply)["id"].as_str().expect("an id").to_owned();
    state_is(&harness, &long, "error").await;

    let mut stranger = agent.lists().held["hp_alice"].tasks[0].clone();
    stranger["id"] = json!(Id::generate());
    stranger["command"] = json!("stranger");
    {
        let mut lists = agent.lists();
        lists.quiet = 1;
        lists.moved_under = Some(stranger);
    }
    let two = task(&harness, Who::A1, &alice, "two").await;
    assert!(agent.lists().moved_under.is_none());
    assert_eq!(agent.commands("hp_alice"), ["one", "two"]);
    assert_eq!(
        rows(&harness, TOLD).await,
        [TOO_LONG, "one active ", "two active "]
    );
    let told = list(&harness, Who::A1).await;
    assert_eq!(told["data"][0]["next"], Value::Null);
    let refusal = "hosting.schedule.refused.run_time";
    assert_eq!(told["data"][0]["problem"], json!(refusal));
    assert_eq!(
        told["data"][0]["problemWords"],
        json!({ "key": refusal, "params": { "max": 10 } })
    );
    assert_eq!(told["data"][1]["problemWords"], Value::Null);
    assert!(told["data"][1]["next"].is_string(), "{told}");

    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": two, "runMinutes": 20 }))
        .await;
    data(&reply);
    state_is(&harness, &two, "error").await;
    assert_eq!(agent.commands("hp_alice"), ["one"]);

    task(&harness, Who::A1, &alice, "three").await;
    let reply = harness.call(Who::A1, DELETE, json!({ "ids": [one] })).await;
    data(&reply);
    eventually("the deleted task gone from the agent", async || {
        agent.commands("hp_alice") == ["three"]
    })
    .await;

    let reply = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    data(&reply);
    eventually("the list closed beside the refused tasks", async || {
        rows(&harness, TOLD).await == [TOO_LONG, "three suspended ", TOO_LONG_TWO]
    })
    .await;
    assert_eq!(agent.is_closed("hp_alice"), Some(true));
    assert_eq!(agent.commands("hp_alice"), ["three"]);

    let reply = harness
        .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
        .await;
    data(&reply);
    eventually("the list open again", async || {
        rows(&harness, TOLD).await == [TOO_LONG, "three active ", TOO_LONG_TWO]
    })
    .await;
    assert_eq!(agent.is_closed("hp_alice"), Some(false));
    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": long, "runMinutes": 5 }))
        .await;
    data(&reply);
    state_is(&harness, &long, "active").await;
    assert_eq!(agent.commands("hp_alice"), ["long", "three"]);
}

#[tokio::test]
async fn a_restored_panel_takes_up_what_still_stands_and_leaves_the_rest_to_a_person() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    task(&harness, Who::A1, &alice, "stays").await;
    task(&harness, Who::A1, &alice, "left").await;
    {
        let mut lists = agent.lists();
        lists.is_down = true;
        let tasks = &mut lists.held.get_mut("hp_alice").expect("the list").tasks;
        tasks.retain(|task| task["command"] == json!("stays"));
        let mut stranger = tasks[0].clone();
        stranger["id"] = json!(Id::generate());
        stranger["command"] = json!("stranger");
        tasks.push(stranger);
    }
    forget_the_marks_of(&harness, "hosting_schedule.confirmed").await;
    let database = harness.stop().await;
    let harness = composed(&site).database(database).boot().await;
    reach(&harness, &agent);
    agent.lists().is_down = false;

    eventually(
        "the standing task confirmed and the other list trimmed",
        async || {
            rows(&harness, MARKS).await == ["left false", "stays true"]
                && agent.commands("hp_alice") == ["stays"]
        },
    )
    .await;
    let told = list(&harness, Who::A1).await;
    assert_eq!(
        told["notice"]["title"],
        json!("Tasks from the backup wait to be turned on: 1")
    );
    assert_eq!(told["data"][0]["name"], json!("left"));
    assert_eq!(told["data"][0]["status"], json!("waiting"));
    assert_eq!(told["data"][0]["next"], Value::Null);
    assert_eq!(told["data"][0]["state"], Value::Null);
    assert_eq!(told["data"][0]["problem"], Value::Null);

    let reply = harness.call(Who::A1, CONFIRM, json!({})).await;
    assert_eq!(data(&reply)["changed"], json!(1));
    eventually("both tasks at the agent", async || {
        agent.commands("hp_alice") == ["left", "stays"]
    })
    .await;
}

#[tokio::test]
async fn a_restored_task_is_turned_on_by_nobody_but_a_confirm_of_its_own_account() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    let eve = user(&harness, Who::Unrelated, "eve").await;
    let mine = task(&harness, Who::A1, &alice, "mine").await;
    task(&harness, Who::A2, &carol, "theirs").await;
    task(&harness, Who::Unrelated, &eve, "foreign").await;
    {
        let mut lists = agent.lists();
        lists.is_down = true;
        lists.held.clear();
    }
    forget_the_marks_of(&harness, "hosting_schedule.confirmed").await;
    let database = harness.stop().await;
    let harness = composed(&site).database(database).boot().await;
    reach(&harness, &agent);
    agent.lists().is_down = false;
    let written = agent.lists().written;

    let asked = json!({ "schedule": "*/5 * * * *", "timezone": "Europe/Budapest" });
    let reply = harness
        .call(Who::A1, "hosting.schedule.preview", asked)
        .await;
    assert_eq!(data(&reply)["when"], json!("Every 5 minutes"));
    assert_eq!(data(&reply)["next"].as_array().map(Vec::len), Some(3));
    for (who, expected) in [
        (Who::A1, vec![alice.as_str()]),
        (Who::Reseller, vec![alice.as_str(), carol.as_str()]),
    ] {
        let reply = harness.call(who, "hosting.schedule.users", json!({})).await;
        let mut offered: Vec<&str> = data(&reply)["data"]
            .as_array()
            .expect("choices")
            .iter()
            .filter_map(|choice| choice["value"].as_str())
            .collect();
        offered.sort_unstable();
        let mut expected = expected;
        expected.sort_unstable();
        assert_eq!(offered, expected);
    }

    let state = format!("SELECT state FROM hosting_schedule_task WHERE id = '{mine}'");
    for verb in ["suspend", "resume"] {
        let function = format!("keel.account.{verb}");
        let reply = harness
            .call(Who::Reseller, &function, json!({ "id": a1 }))
            .await;
        data(&reply);
        assert_eq!(rows(&harness, &state).await, ["active"], "{verb}");
    }
    for (function, params) in [
        (EDIT, json!({ "id": mine, "command": "edited" })),
        (SWITCH, json!({ "id": mine, "to": "off" })),
        (SWITCH, json!({ "id": mine, "to": "on" })),
    ] {
        data(&harness.call(Who::A1, function, params).await);
    }
    assert_eq!(
        rows(&harness, MARKS).await,
        ["edited false", "foreign false", "theirs false"]
    );
    assert_eq!(agent.lists().written, written);

    let reply = harness.call(Who::A1, CONFIRM, json!({})).await;
    assert_eq!(data(&reply)["changed"], json!(1));
    assert_eq!(
        rows(&harness, MARKS).await,
        ["edited true", "foreign false", "theirs false"]
    );
    eventually("the confirmed task at the agent", async || {
        agent.commands("hp_alice") == ["edited"]
    })
    .await;

    let reply = harness.call(Who::Reseller, CONFIRM, json!({})).await;
    assert_eq!(data(&reply)["changed"], json!(1));
    assert_eq!(
        rows(&harness, MARKS).await,
        ["edited true", "foreign false", "theirs true"]
    );
    eventually("the task of the second account at the agent", async || {
        agent.commands("hp_carol") == ["theirs"]
    })
    .await;
    assert!(agent.commands("hp_eve").is_empty());
    assert_eq!(agent.lists().written, written + 2);
}

#[tokio::test]
async fn the_lists_follow_a_suspended_and_a_deleted_account_and_a_deleted_user() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let alice = user(&harness, Who::A1, "alice").await;
    let carol = user(&harness, Who::A2, "carol").await;
    let id = task(&harness, Who::A1, &alice, "date").await;
    task(&harness, Who::A2, &carol, "uptime").await;

    for (verb, state, closed) in [("suspend", "suspended", true), ("resume", "active", false)] {
        let function = format!("keel.account.{verb}");
        let reply = harness
            .call(Who::Reseller, &function, json!({ "id": a1 }))
            .await;
        assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
        state_is(&harness, &id, state).await;
        assert_eq!(agent.is_closed("hp_alice"), Some(closed), "{verb}");
    }

    let reply = harness
        .call(Who::A2, "hosting.user.delete", json!({ "ids": [carol] }))
        .await;
    data(&reply);
    eventually("the list of the deleted user removed", async || {
        agent.is_closed("hp_carol").is_none()
    })
    .await;

    let queued = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    let job: Id = data(&queued)["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(job))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    assert_eq!(state, TaskState::Done);
    eventually("nothing left of the account", async || {
        agent.is_closed("hp_alice").is_none()
    })
    .await;
    assert!(
        rows(&harness, "SELECT id FROM hosting_schedule_task")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn what_is_wrong_is_told_at_its_field_and_the_limit_of_the_account_holds() {
    let site = Site::new();
    let (harness, _agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    for (change, field, key) in [
        (
            json!({ "command": "date\nid" }),
            "command",
            "hosting.schedule.error.line",
        ),
        (
            json!({ "schedule": "0 0 */2 * MON" }),
            "schedule",
            "hosting.schedule.error.days",
        ),
        (
            json!({ "timezone": "Mars/Olympus" }),
            "timezone",
            "hosting.schedule.error.timezone",
        ),
        (
            json!({ "kind": "address", "address": "ftp://example.org/" }),
            "address",
            "hosting.schedule.error.address",
        ),
    ] {
        let mut params = wanted(&alice, "date");
        for (name, value) in change.as_object().expect("a change") {
            params[name] = value.clone();
        }
        refused_at(&harness.call(Who::A1, CREATE, params).await, field, key);
    }
    assert!(names(&harness, Who::A1).await.is_empty());

    let id = task(&harness, Who::A1, &alice, "date").await;
    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": id, "kind": "address" }))
        .await;
    refused_at(&reply, "address", "hosting.schedule.error.empty");
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.schedule.max', '1'::jsonb)",
            [harness.fixtures().accounts.a1.to_string().into()],
        ))
        .await
        .expect("the limit of one task");
    let reply = harness.call(Who::A1, CREATE, wanted(&alice, "id")).await;
    let error = reply.error().expect("the second task is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded, "{error:?}");
    assert_eq!(error.params["limit"], json!("hosting.schedule.max"));
}

#[tokio::test]
async fn a_ready_choice_of_the_form_makes_the_cron_line_and_the_row_reads_it_back() {
    let site = Site::new();
    let (harness, agent) = started(&site).await;
    let alice = user(&harness, Who::A1, "alice").await;
    let params = json!({
        "user": alice,
        "name": "nightly",
        "command": "date",
        "every": "day",
        "at": "03:30",
        "timezone": "Europe/Budapest",
    });
    let reply = harness.call(Who::A1, CREATE, params).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    state_is(&harness, &id, "active").await;
    assert_eq!(
        agent.lists().held["hp_alice"].tasks[0]["schedule"],
        json!("30 3 * * *")
    );
    let row = list(&harness, Who::A1).await["data"][0].clone();
    assert_eq!(
        (&row["every"], &row["at"], &row["schedule"]),
        (&json!("day"), &json!("03:30"), &json!("30 3 * * *"))
    );

    let change = json!({ "id": id, "every": "week", "at": "08:00", "weekday": "monday" });
    let reply = harness.call(Who::A1, EDIT, change).await;
    assert_eq!(data(&reply)["schedule"], json!("0 8 * * 1"));
    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": id, "name": "weekly" }))
        .await;
    assert_eq!(data(&reply)["schedule"], json!("0 8 * * 1"));
    let reply = harness
        .call(Who::A1, EDIT, json!({ "id": id, "at": "09:00" }))
        .await;
    refused_at(&reply, "every", "hosting.schedule.error.empty");

    let asked = json!({ "every": "minutes", "minutes": 15, "timezone": "Europe/Budapest" });
    let reply = harness
        .call(Who::A1, "hosting.schedule.preview", asked)
        .await;
    let told = data(&reply);
    assert_eq!(told["schedule"], json!("*/15 * * * *"));
    assert_eq!(told["next"].as_array().map(Vec::len), Some(3));

    for (values, tone, said) in [
        (
            json!({ "every": "day", "at": "03:30", "name": "n" }),
            "info",
            "30 3 * * *",
        ),
        (
            json!({ "every": "minutes", "minutes": 7 }),
            "warning",
            "hour",
        ),
    ] {
        let asked = json!({ "values": values, "changed": "every" });
        let reply = harness
            .call(Who::A1, "hosting.schedule.recompute", asked)
            .await;
        let note = &data(&reply)["values"]["upcoming"][0];
        assert_eq!(note["tone"], json!(tone), "{note}");
        assert!(
            note["text"]
                .as_str()
                .is_some_and(|text| text.contains(said)),
            "{note}"
        );
    }
    let asked = json!({ "values": { "every": "own", "schedule": "" }, "changed": "every" });
    let reply = harness
        .call(Who::A1, "hosting.schedule.recompute", asked)
        .await;
    assert_eq!(data(&reply)["values"]["upcoming"], json!([]));

    let asked = json!({ "search": "europe/buda" });
    let reply = harness
        .call(Who::A1, "hosting.schedule.timezones", asked)
        .await;
    assert_eq!(data(&reply)["data"][0]["value"], json!("Europe/Budapest"));
    assert_eq!(data(&reply)["data"].as_array().map(Vec::len), Some(1));
    assert!(list(&harness, Who::A1).await["footer"].is_string());
}

#[tokio::test]
async fn an_assistant_reads_no_command_and_the_journal_keeps_none() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let agent = Arc::new(Agent::default());
    reach(&harness, &agent);
    let alice = user(&harness, Who::A1, "alice").await;
    let mut params = wanted(&alice, "echo marker-first");
    params["name"] = json!("nightly");
    let reply = harness.call(Who::A1, CREATE, params).await;
    let id = data(&reply)["id"].as_str().expect("an id").to_owned();
    state_is(&harness, &id, "active").await;
    let reply = harness
        .call(
            Who::A1,
            EDIT,
            json!({ "id": id, "command": "echo marker-second" }),
        )
        .await;
    data(&reply);

    let assistant = harness.assistant(Who::A1, &[AssistantRight::Read]);
    let reply = harness.call_as_principal(&assistant, LIST, json!({})).await;
    let row = &data(&reply)["data"][0];
    assert_eq!(row["command"], Value::Null, "{row}");
    assert_eq!(row["runs"], Value::Null, "{row}");
    let reply = harness
        .call_as_principal(&assistant, "hosting.schedule.get", json!({ "id": id }))
        .await;
    let error = reply.error().expect("get is closed to assistants");
    assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");

    let written = "SELECT params_redacted::text || coalesce(after::text, '') FROM audit_call WHERE function IN ('hosting.schedule.create', 'hosting.schedule.edit')";
    eventually("both calls in the journal", async || {
        rows(&harness, written).await.len() == 2
    })
    .await;
    for entry in rows(&harness, written).await {
        assert!(!entry.contains("marker"), "{entry}");
    }
}
