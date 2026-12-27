use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::db_drops::gone_from;
use crate::db_network::{made, refused, state_of};
use crate::remote::{PASSWORD, WAITING_ROWS, count};
use crate::stops::switch;
use crate::support::{Site, composed_data, create, data, eventually, rows, run_job, state_becomes};

const DEFAULTS: &str = "hosting.database.mariadb.defaults";
const INSTALL: &str = "hosting.database.mariadb.install";
const REMOVAL: &str = "hosting.database.mariadb.removal";
const REMOVE: &str = "hosting.database.mariadb.remove";
const LEAVING: &str = "hosting.database.mariadb.error.leaving";
const IN_USE: &str = "hosting.database.mariadb.error.in_use";
const CREATE: &str = "hosting.database.create";
const ENGINE_ABSENT: &str = "hosting.database.error.engine_absent";
const ENGINE: &str = "hosting.database:mariadb";
const SIZES: &str = "hosting_database.sizes";
const STORED: &str = "SELECT name || ' ' || kind || ' ' || via || ' ' || state || ' ' || coalesce(error, '-') FROM hosting_database_server WHERE id = 'local'";
const STANDING: &str = "This server mariadb agent connected -";
const DROPPED: &str = "DELETE FROM hosting_database_server WHERE id = 'local' RETURNING id";

struct Break {
    program: &'static str,
    key: &'static str,
    stage: &'static str,
    leaves: &'static str,
}

struct Machine {
    state: &'static str,
    mysql: bool,
    allowed: bool,
    able: bool,
    silent: bool,
    busy: bool,
    holds: bool,
    next: Option<Break>,
    jobs: BTreeMap<String, Value>,
    calls: Vec<String>,
}

#[derive(Clone)]
struct Fake {
    machine: Arc<Mutex<Machine>>,
    real: PathBuf,
}

impl Fake {
    fn before(harness: &Harness, state: &'static str) -> Self {
        let socket = harness.agent_socket().expect("the socket of the agent");
        let real = socket.with_extension("real");
        fs::rename(&socket, &real).expect("the agent moves aside");
        let listener = UnixListener::bind(&socket).expect("the socket of the fake");
        let fake = Self {
            machine: Arc::new(Mutex::new(Machine {
                state,
                mysql: false,
                allowed: true,
                able: true,
                silent: false,
                busy: false,
                holds: false,
                next: None,
                jobs: BTreeMap::new(),
                calls: Vec::new(),
            })),
            real,
        };
        let serving = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let serving = serving.clone();
                tokio::spawn(async move { serving.serve(stream).await });
            }
        });
        fake
    }

    fn machine(&self) -> MutexGuard<'_, Machine> {
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn breaks(
        &self,
        program: &'static str,
        key: &'static str,
        stage: &'static str,
        leaves: &'static str,
    ) {
        self.machine().next = Some(Break {
            program,
            key,
            stage,
            leaves,
        });
    }

    fn lets_go(&self, state: &'static str) {
        let mut machine = self.machine();
        machine.holds = false;
        machine.state = state;
        for job in machine.jobs.values_mut() {
            job["state"] = json!("done");
        }
    }

    fn calls(&self, call: &str) -> usize {
        let machine = self.machine();
        machine.calls.iter().filter(|made| *made == call).count()
    }

    async fn serve(&self, stream: UnixStream) {
        let (read, mut write) = stream.into_split();
        let mut line = String::new();
        if BufReader::new(read).read_line(&mut line).await.is_err() {
            return;
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            return;
        };
        let op = request["op"].as_str().unwrap_or_default();
        let answer = match op.strip_prefix("host.software.") {
            Some(op) => {
                let answer = match self.machine().answer(op, &request["args"]) {
                    Ok(data) => json!({ "id": request["id"], "ok": true, "data": data }),
                    Err(key) => {
                        json!({ "id": request["id"], "ok": false, "error": { "key": key, "detail": "the fake" } })
                    }
                };
                format!("{answer}\n").into_bytes()
            }
            None => self.passed_on(&line).await,
        };
        let _ = write.write_all(&answer).await;
    }

    async fn passed_on(&self, line: &str) -> Vec<u8> {
        let mut real = UnixStream::connect(&self.real)
            .await
            .expect("the real agent");
        real.write_all(line.as_bytes())
            .await
            .expect("the request is passed on");
        let mut answer = Vec::new();
        BufReader::new(real)
            .read_until(b'\n', &mut answer)
            .await
            .expect("the answer of the real agent");
        answer
    }
}

impl Machine {
    fn answer(&mut self, op: &str, args: &Value) -> std::result::Result<Value, &'static str> {
        match op {
            "list" if self.silent => Err("host.error.exec_failed"),
            "list" => Ok(self.software()),
            "progress" => {
                let job = args["job"].as_str().unwrap_or_default();
                self.calls.push(format!("progress {job}"));
                self.jobs.get(job).cloned().ok_or("host.error.not_found")
            }
            _ => Ok(self.change(op, args["program"].as_str().unwrap_or_default())),
        }
    }

    fn software(&self) -> Value {
        let missing =
            (!self.allowed).then(|| json!({ "key": "software.allow", "add": ["mariadb"] }));
        let mysql = json!([{
            "id": "mysql", "installed": self.mysql, "version": null, "installable": true,
            "removable": true, "allowed": true, "missing": null,
        }]);
        let held = self.jobs.last_key_value().filter(|_| self.holds);
        let another = self.busy.then_some("job-of-another");
        json!({
            "job": held.map(|(job, _)| job.as_str()).or(another),
            "programs": [
                {
                    "id": "mariadb", "title": "MariaDB", "release": "11.8", "state": self.state,
                    "reason": null, "version": null, "packages": [], "services": ["mariadb"],
                    "installable": self.able, "removable": self.able, "allowed": self.allowed,
                    "missing": missing, "modules": [],
                },
                {
                    "id": "php", "title": "PHP", "release": "8.4", "state": "installed",
                    "reason": null, "version": null, "packages": [], "services": [],
                    "installable": true, "removable": false, "allowed": true,
                    "missing": null, "modules": mysql,
                },
            ],
        })
    }

    fn change(&mut self, action: &str, program: &str) -> Value {
        self.calls.push(format!("{action} {program}"));
        let job = format!("job-{}", self.jobs.len());
        let broken = self.next.take_if(|next| next.program == program);
        match (&broken, action, program) {
            _ if self.holds => {}
            (Some(broken), _, "mariadb") => self.state = broken.leaves,
            (Some(_), _, _) => {}
            (None, "install", "php") => self.mysql = true,
            (None, "install", _) => self.state = "installed",
            (None, _, _) => self.state = "absent",
        }
        let step = |stage: &str| match &broken {
            Some(broken) if broken.stage == stage => "failed",
            _ => "done",
        };
        let phase = match &broken {
            _ if self.holds => "running",
            Some(_) => "failed",
            None => "done",
        };
        let error = broken
            .as_ref()
            .map(|broken| json!({ "key": broken.key, "detail": "no luck" }));
        self.jobs.insert(
            job.clone(),
            json!({
                "job": job, "action": action, "program": program, "modules": [],
                "state": phase,
                "started": 0, "elapsed": 1, "waiting": null, "space": null,
                "steps": [
                    { "step": "check", "state": step("check") },
                    { "step": "packages", "state": step("packages") },
                ],
                "error": error, "log": { "lines": ["one"], "next": 4, "more": false },
            }),
        );
        json!({ "job": job })
    }
}

async fn ended(harness: &Harness, reply: &Reply) -> String {
    let task = data(reply)["task"]["id"].as_str().expect("a task");
    let sql = format!(
        "SELECT state || coalesce(' ' || (error_json->>'key'), '') FROM task_job WHERE id = '{task}'"
    );
    eventually(&format!("the end of the task {task}"), async || {
        let state = rows(harness, &sql).await.concat();
        state != "queued" && state != "running"
    })
    .await;
    rows(harness, &sql).await.concat()
}

async fn cut_by_a_drain(harness: &Harness, removal: &Reply) {
    let task = data(removal)["task"]["id"].as_str().expect("a task");
    let state = format!("SELECT state FROM task_job WHERE id = '{task}'");
    let becomes = async |wanted: &str| {
        eventually(&format!("the removal is {wanted}"), async || {
            rows(harness, &state).await == [wanted]
        })
        .await;
    };
    let drain = harness.registry().services().get::<Drain>();
    let drain = drain.expect("the tasks module provides the drain");
    let quiesced = drain.quiesce(Id::generate()).await.expect("a quiet panel");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    becomes("interrupted").await;
    let marked = format!("This server mariadb agent error {LEAVING}");
    assert_eq!(rows(harness, STORED).await, [marked]);
    drain.resume().expect("the runner is up");
    becomes("running").await;
}

async fn asked(harness: &Harness, function: &str, params: Value) -> String {
    let reply = harness.call(Who::Admin, function, params).await;
    ended(harness, &reply).await
}

async fn program_row(harness: &Harness) -> Value {
    let page = json!({ "page": 1, "pageSize": 50 });
    let listed = harness.call(Who::Admin, "keel.component.list", page).await;
    data(&listed)["data"]
        .as_array()
        .expect("the components")
        .iter()
        .find(|row| row["id"] == ENGINE)
        .expect("the row of MariaDB")
        .clone()
}

async fn with_alice(site: &Site) -> Harness {
    let harness = composed_data(site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    harness
}

async fn database(harness: &Harness) -> String {
    let id = made(harness, Who::A1, CREATE, json!({ "name": "hp_alice_shop" })).await;
    state_of(harness, "hosting_database", &id, "active").await;
    id
}

#[tokio::test]
async fn an_installation_repeated_after_a_failed_step_goes_on_and_leaves_one_row() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let fake = Fake::before(&harness, "absent");
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    rows(&harness, DROPPED).await;
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "absent");
    assert_eq!(row["openScreen"], INSTALL);
    assert_eq!(row["removeId"], Value::Null);
    let offered = harness.call(Who::Admin, DEFAULTS, json!({})).await;
    assert_eq!(
        *data(&offered),
        json!({
            "php": true, "phpOffered": true,
            "phpHint": "Without it the sites cannot reach MariaDB. PHP 8.4 restarts once.",
        })
    );

    let params = json!({ "php": true });
    let broken = "failed host.error.exec_failed";
    fake.breaks("mariadb", "host.error.exec_failed", "packages", "partial");
    assert_eq!(asked(&harness, INSTALL, params.clone()).await, broken);
    assert!(rows(&harness, STORED).await.is_empty());
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "partial");
    assert_eq!(row["openScreen"], INSTALL);
    assert_eq!(row["removeId"], "mariadb");

    fake.breaks("php", "host.error.exec_failed", "packages", "");
    assert_eq!(asked(&harness, INSTALL, params.clone()).await, broken);
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    assert_eq!(asked(&harness, INSTALL, params).await, "done");
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    assert_eq!(fake.calls("install mariadb"), 3);
    assert_eq!(fake.calls("install php"), 2);
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "running");
    assert_eq!(row["openScreen"], Value::Null);
    assert_eq!(row["removeId"], "local");
    assert_eq!(row["removeWith"], REMOVE);

    let late = json!({ "id": "mariadb" });
    let reply = harness.call(Who::Admin, REMOVE, late).await;
    assert_eq!(refused(&reply).1, "hosting.database.mariadb.error.changed");
    assert_eq!(fake.calls("remove mariadb"), 0);
    harness.finish().await;
}

#[tokio::test]
async fn mariadb_is_changed_only_by_an_administrator_whom_the_policy_allows_and_while_it_is_on() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let fake = Fake::before(&harness, "installed");
    let local = json!({ "id": "local" });
    let calls = [
        (DEFAULTS, json!({})),
        (INSTALL, json!({})),
        (REMOVE, local.clone()),
        (REMOVAL, local),
    ];
    for who in [Who::Reseller, Who::A1] {
        for (function, params) in &calls {
            let reply = harness.call(who, function, params.clone()).await;
            assert_eq!(refused(&reply).0, ErrorCode::Forbidden, "{function}");
        }
    }

    fake.machine().allowed = false;
    for (function, params) in &calls[..3] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let error = reply.error().expect("a refusal by the policy");
        assert_eq!(error.key, "hosting.database.mariadb.error.not_allowed");
        assert_eq!(error.params["setting"], "software.allow");
        assert_eq!(error.params["add"], "mariadb");
    }
    fake.machine().allowed = true;
    fake.machine().able = false;
    for (function, params) in &calls[..3] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let unknown = "hosting.database.mariadb.error.unknown";
        assert_eq!(refused(&reply).1, unknown, "{function}");
    }
    fake.machine().able = true;

    switch(&harness, "off", ENGINE).await;
    let row = program_row(&harness).await;
    assert_eq!(row["openScreen"], Value::Null);
    assert_eq!(row["removeId"], Value::Null);
    for (function, params) in &calls[1..] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let off = "hosting.database.mariadb.error.off";
        assert_eq!(refused(&reply).1, off, "{function}");
    }
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    assert!(fake.machine().calls.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn the_server_leaves_with_mariadb_and_never_while_it_holds_a_database_of_the_panel() {
    let site = Site::new();
    let harness = with_alice(&site).await;
    let fake = Fake::before(&harness, "installed");
    let local = json!({ "id": "local" });
    let base = database(&harness).await;
    for function in [REMOVAL, REMOVE] {
        let reply = harness.call(Who::Admin, function, local.clone()).await;
        let error = reply.error().expect("MariaDB still holds a database");
        assert_eq!(error.key, IN_USE, "{function}");
        assert_eq!(error.params["databases"], json!(1));
    }
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    assert_eq!(fake.calls("remove mariadb"), 0);

    let gone = json!({ "ids": [base] });
    data(&harness.call(Who::A1, "hosting.database.delete", gone).await);
    gone_from(&harness, "hosting_database", &base).await;
    let window = harness.call(Who::Admin, REMOVAL, local.clone()).await;
    let text = data(&window)["text"].as_str().expect("what is said first");
    assert!(text.contains("/var/lib/mysql"), "{text}");
    assert_eq!(asked(&harness, REMOVE, local).await, "done");
    assert!(rows(&harness, STORED).await.is_empty());
    assert_eq!(program_row(&harness).await["state"], "absent");

    let proposed = harness
        .call(Who::A1, "hosting.database.defaults", json!({}))
        .await;
    assert_eq!(
        *data(&proposed),
        json!({
            "server": null,
            "serverHint": "No database server is available. Turn on or install one in Components, or add one in Servers",
        })
    );
    let login = json!({ "name": "hp_alice_app", "password": PASSWORD });
    for (function, params) in [
        (CREATE, json!({ "name": "hp_alice_late" })),
        ("hosting.database.user.create", login),
    ] {
        let reply = harness.call(Who::A1, function, params).await;
        assert_eq!(
            refused(&reply),
            (
                ErrorCode::Validation,
                ENGINE_ABSENT.to_owned(),
                Some("server".to_owned())
            ),
            "{function}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_removal_takes_back_its_mark_and_a_broken_one_is_finished_or_given_up() {
    let site = Site::new();
    let harness = with_alice(&site).await;
    let fake = Fake::before(&harness, "installed");
    let local = json!({ "id": "local" });
    fake.breaks("mariadb", "host.error.held", "check", "installed");
    assert_eq!(
        asked(&harness, REMOVE, local.clone()).await,
        "failed host.error.held"
    );
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    assert_eq!(program_row(&harness).await["state"], "running");

    let marked = format!("This server mariadb agent error {LEAVING}");
    let broken = async || {
        fake.breaks("mariadb", "host.error.exec_failed", "packages", "partial");
        assert_eq!(
            asked(&harness, REMOVE, local.clone()).await,
            "failed host.error.exec_failed"
        );
        assert_eq!(rows(&harness, STORED).await, [marked.as_str()]);
    };
    broken().await;
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "partial");
    assert_eq!(row["openScreen"], INSTALL);
    assert_eq!(row["removeId"], "local");
    let late = json!({ "name": "hp_alice_late" });
    let reply = harness.call(Who::A1, CREATE, late).await;
    assert_eq!(refused(&reply).1, LEAVING);
    let ids = json!({ "ids": [ENGINE] });
    let reply = harness
        .call(Who::Admin, "keel.component.preview", ids)
        .await;
    assert_eq!(refused(&reply).1, LEAVING);
    fake.breaks("mariadb", "host.error.stopped", "check", "partial");
    assert_eq!(
        asked(&harness, REMOVE, local.clone()).await,
        "failed host.error.stopped"
    );
    assert_eq!(rows(&harness, STORED).await, [marked.as_str()]);

    assert_eq!(asked(&harness, INSTALL, json!({})).await, "done");
    assert_eq!(rows(&harness, STORED).await, [STANDING]);
    broken().await;
    assert_eq!(asked(&harness, REMOVE, local.clone()).await, "done");
    assert!(rows(&harness, STORED).await.is_empty());

    assert_eq!(asked(&harness, INSTALL, json!({})).await, "done");
    fake.breaks("mariadb", "host.error.exec_failed", "packages", "absent");
    assert_eq!(
        asked(&harness, REMOVE, local.clone()).await,
        "failed host.error.exec_failed"
    );
    assert_eq!(rows(&harness, STORED).await, [marked.as_str()]);
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "absent");
    assert_eq!(row["openScreen"], INSTALL);
    assert_eq!(row["removeId"], Value::Null);
    run_job(&harness, SIZES).await;
    assert!(rows(&harness, STORED).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_cut_by_a_drain_keeps_its_mark_and_ends_once_after_it() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let fake = Fake::before(&harness, "installed");
    fake.machine().holds = true;
    let reply = harness
        .call(Who::Admin, REMOVE, json!({ "id": "local" }))
        .await;
    eventually("the agent is asked to remove MariaDB", async || {
        fake.calls("remove mariadb") == 1
    })
    .await;
    cut_by_a_drain(&harness, &reply).await;
    fake.lets_go("absent");
    assert_eq!(ended(&harness, &reply).await, "done");
    assert!(rows(&harness, STORED).await.is_empty());
    assert_eq!(fake.calls("remove mariadb"), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_cut_by_a_drain_before_it_began_goes_on_after_it_and_its_mark_stops_no_other() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let fake = Fake::before(&harness, "installed");
    fake.machine().holds = true;
    fake.machine().change("install", "php");
    let local = json!({ "id": "local" });
    let reply = harness.call(Who::Admin, REMOVE, local.clone()).await;
    eventually("the removal waits for the earlier job", async || {
        fake.calls("progress job-0") > 0
    })
    .await;
    cut_by_a_drain(&harness, &reply).await;
    assert_eq!(fake.calls("remove mariadb"), 0);
    fake.lets_go("installed");
    assert_eq!(ended(&harness, &reply).await, "done");
    assert!(rows(&harness, STORED).await.is_empty());
    assert_eq!(fake.calls("remove mariadb"), 1);

    assert_eq!(asked(&harness, INSTALL, json!({})).await, "done");
    let left = format!(
        "UPDATE hosting_database_server SET state = 'error', error = '{LEAVING}' WHERE id = 'local' RETURNING id"
    );
    assert_eq!(rows(&harness, &left).await, ["local"]);
    assert_eq!(asked(&harness, REMOVE, local).await, "done");
    assert!(rows(&harness, STORED).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn mariadb_whose_removal_took_the_row_first_is_not_turned_off_any_more() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let marked = format!(
        "UPDATE hosting_database_server SET state = 'error', error = '{LEAVING}' WHERE id = 'local'"
    );
    let dropped = "DELETE FROM hosting_database_server WHERE id = 'local'";
    for (change, refusal) in [(marked.as_str(), LEAVING), (dropped, ENGINE_ABSENT)] {
        let standing = "UPDATE hosting_database_server SET state = 'connected', error = NULL WHERE id = 'local' RETURNING id";
        assert_eq!(rows(&harness, standing).await, ["local"]);
        let removal = harness.db().begin().await.expect("a transaction");
        removal
            .execute_unprepared(change)
            .await
            .expect("the removal has the row");
        let ids = json!({ "ids": [ENGINE] });
        let (pressed, ()) =
            tokio::join!(harness.call(Who::Admin, "keel.component.off", ids), async {
                eventually("the press waits for the row", async || {
                    count(&harness, WAITING_ROWS).await == "1"
                })
                .await;
                removal.commit().await.expect("the removal goes on");
            });
        assert_eq!(refused(&pressed).1, refusal);
    }
    assert_eq!(program_row(&harness).await["state"], "partial");
    assert!(!site.path("stopped-mariadb").exists());
    harness.finish().await;
}

#[tokio::test]
async fn the_hourly_job_drops_only_an_empty_row_and_only_when_mariadb_is_surely_absent() {
    let site = Site::new();
    let harness = with_alice(&site).await;
    let fake = Fake::before(&harness, "installed");
    let base = database(&harness).await;
    fake.machine().state = "absent";
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STORED).await, [STANDING], "a database");
    let gone = json!({ "ids": [base] });
    data(&harness.call(Who::A1, "hosting.database.delete", gone).await);
    gone_from(&harness, "hosting_database", &base).await;

    for state in ["installed", "partial", "foreign"] {
        fake.machine().state = state;
        run_job(&harness, SIZES).await;
        assert_eq!(rows(&harness, STORED).await, [STANDING], "{state}");
    }
    fake.machine().state = "absent";
    fake.machine().silent = true;
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STORED).await, [STANDING], "no answer");
    fake.machine().silent = false;
    fake.machine().busy = true;
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STORED).await, [STANDING], "a running job");
    fake.machine().busy = false;
    run_job(&harness, SIZES).await;
    assert!(rows(&harness, STORED).await.is_empty());
    harness.finish().await;
}
