use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseConnection};
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::Notify;

use crate::components::REMOTE;
use crate::db_drops::{LOGINS, delete_login, gone_from, opens, turn};
use crate::db_live::{Scene, postgres, refused};
use crate::db_network::state_of;
use crate::remote::{PASSWORD, can_log_in};
use crate::servers::tables_holding;
use crate::stops::{preview, switch};
use crate::support::{
    Site, composed, composed_data, create, data, eventually, panel, rows, run_job, state_becomes,
};

const DEFAULTS: &str = "hosting.database.postgresql.defaults";
const INSTALL: &str = "hosting.database.postgresql.install";
const REMOVE: &str = "hosting.database.postgresql.remove";
const CHECK: &str = "hosting.database.server.check";
const LIST: &str = "hosting.database.server.list";
const SERVICE: &str = "postgresql@17-clients";
const SIZES: &str = "hosting_database.sizes";
const ENGINE: &str = "hosting.database:postgresql";
const PANEL_SERVICE: &str = "postgresql@17-main";
const OPTIONS: &str = "hosting.database.server.options";
const DOWN: &str = "SELECT subject FROM notify_problem WHERE key = 'hosting.database.server.down'";
const LOCAL: &str = "SELECT cluster || ' ' || host || ' ' || state || ' ' || login FROM hosting_database_server WHERE cluster IS NOT NULL";
const LOCAL_ID: &str = "SELECT id FROM hosting_database_server WHERE cluster IS NOT NULL";
const STORED: &str = "SELECT state || ' ' || coalesce(error, '-') FROM hosting_database_server WHERE cluster IS NOT NULL";
const LEAVING: &str = "hosting.database.postgresql.error.leaving";

struct Machine {
    db: DatabaseConnection,
    role: String,
    port: u16,
    cluster: Option<u16>,
    running: bool,
    panel_cluster: bool,
    pgsql: bool,
    allowed: bool,
    failing: Option<String>,
    halfway: bool,
    partial: bool,
    foreign: bool,
    loose: bool,
    lasting: bool,
    unfinished: Option<(String, Option<u16>)>,
    held: Option<(usize, Arc<Notify>)>,
    jobs: BTreeMap<String, Value>,
    calls: Vec<String>,
    passwords: Vec<String>,
}

#[derive(Clone)]
struct Fake {
    machine: Arc<Mutex<Machine>>,
    real: PathBuf,
    run: PathBuf,
    dialed: Arc<AtomicUsize>,
}

async fn impostor() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    let dialed = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&dialed);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    (port, dialed)
}

fn behind_a_socket(run: &Path, port: u16) {
    fs::create_dir(run).expect("the directory of the socket");
    let listener =
        UnixListener::bind(run.join(format!(".s.PGSQL.{port}"))).expect("the socket of the server");
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(mut server) = TcpStream::connect(("127.0.0.1", postgres().port)).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                }
            });
        }
    });
}

impl Fake {
    async fn before(harness: &Harness, scene: &Scene) -> Self {
        let socket = harness.agent_socket().expect("the socket of the agent");
        let real = socket.with_extension("real");
        fs::rename(&socket, &real).expect("the agent moves aside");
        let listener = UnixListener::bind(&socket).expect("the socket of the fake");
        let (port, dialed) = impostor().await;
        let run = socket.with_extension("pg");
        behind_a_socket(&run, port);
        let fake = Self {
            machine: Arc::new(Mutex::new(Machine {
                db: harness.db().clone(),
                role: scene.prefix.clone(),
                port,
                cluster: None,
                running: true,
                panel_cluster: false,
                pgsql: false,
                allowed: true,
                failing: None,
                halfway: false,
                partial: false,
                foreign: false,
                loose: false,
                lasting: false,
                unfinished: None,
                held: None,
                jobs: BTreeMap::new(),
                calls: Vec::new(),
                passwords: Vec::new(),
            })),
            real,
            run,
            dialed,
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

    fn port(&self) -> u16 {
        self.machine().port
    }

    fn over_tcp(&self) -> usize {
        self.dialed.load(Ordering::SeqCst)
    }

    fn breaks(&self, program: &str, halfway: bool) {
        let mut machine = self.machine();
        machine.failing = Some(program.to_owned());
        machine.halfway = halfway;
    }

    fn calls(&self, call: &str) -> usize {
        self.machine()
            .calls
            .iter()
            .filter(|made| made.as_str() == call)
            .count()
    }

    fn holds_after(&self, passed: usize) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.machine().held = Some((passed, Arc::clone(&gate)));
        gate
    }

    fn finishes(&self) {
        let mut machine = self.machine();
        let (job, port) = machine.unfinished.take().expect("a job that lasts");
        machine.partial = false;
        machine.cluster = port;
        machine.jobs.get_mut(&job).expect("the job")["state"] = json!("done");
    }

    async fn holding(&self) {
        eventually("the panel asks for the programs", async || {
            self.calls("held") == 1
        })
        .await;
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
        let answer = if op.starts_with("host.software.") || op.starts_with("host.postgres.") {
            let answer = match self.answer(op, &request["args"]).await {
                Ok(data) => json!({ "id": request["id"], "ok": true, "data": data }),
                Err(key) => {
                    json!({ "id": request["id"], "ok": false, "error": { "key": key, "detail": "the fake" } })
                }
            };
            format!("{answer}\n").into_bytes()
        } else if op == "host.service.status" {
            self.with_the_cluster(&self.passed_on(&line).await)
        } else if request["args"]["name"] == SERVICE {
            self.turned(op);
            let answer = json!({ "id": request["id"], "ok": true, "data": { "name": SERVICE } });
            format!("{answer}\n").into_bytes()
        } else if request["args"]["name"] == PANEL_SERVICE {
            self.machine().calls.push(format!("{op} {PANEL_SERVICE}"));
            let answer =
                json!({ "id": request["id"], "ok": true, "data": { "name": PANEL_SERVICE } });
            format!("{answer}\n").into_bytes()
        } else {
            self.passed_on(&line).await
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

    fn with_the_cluster(&self, answer: &[u8]) -> Vec<u8> {
        let mut answer: Value = serde_json::from_slice(answer).expect("the answer of the agent");
        let machine = self.machine();
        if machine.cluster.is_some()
            && let Some(services) = answer["data"]["services"].as_array_mut()
        {
            services.push(json!({
                "name": SERVICE, "installed": true, "memory": null, "since": null,
                "state": if machine.running { "active" } else { "inactive" },
                "enabled": machine.running,
            }));
            if machine.panel_cluster {
                services.push(json!({
                    "name": PANEL_SERVICE, "installed": true, "memory": null, "since": null,
                    "state": "active", "enabled": true,
                }));
            }
        }
        format!("{answer}\n").into_bytes()
    }

    fn turned(&self, op: &str) {
        let mut machine = self.machine();
        machine.calls.push(op.to_owned());
        machine.running = op == "host.service.start";
    }

    async fn answer(&self, op: &str, args: &Value) -> std::result::Result<Value, &'static str> {
        if op.ends_with(".login") {
            return self.renew().await;
        }
        if op == "host.software.list" {
            let held = self.machine().hold();
            if let Some(held) = held {
                held.notified().await;
            }
        }
        let mut machine = self.machine();
        match op {
            "host.software.list" => Ok(machine.software()),
            "host.software.progress" => {
                let job = args["job"].as_str().unwrap_or_default();
                machine.jobs.get(job).cloned().ok_or("host.error.not_found")
            }
            "host.software.install" | "host.software.remove" => Ok(machine.change(op, args)),
            _ => {
                let cluster = machine.cluster.map(|port| {
                    json!({
                        "version": "17", "name": "clients", "port": port, "running": machine.running,
                        "enabled": machine.running, "service": SERVICE, "data_bytes": null,
                    })
                });
                Ok(json!({ "cluster": cluster }))
            }
        }
    }

    async fn renew(&self) -> std::result::Result<Value, &'static str> {
        let password = format!("Fresh{}Pw", Id::generate());
        let (db, role, port) = {
            let mut machine = self.machine();
            machine.calls.push("login".to_owned());
            if !machine.running {
                return Err("host.error.stopped");
            }
            machine.passwords.push(password.clone());
            (machine.db.clone(), machine.role.clone(), machine.port)
        };
        db.execute_unprepared(&format!("ALTER ROLE \"{role}\" PASSWORD '{password}'"))
            .await
            .map_err(|_| "host.error.exec_failed")?;
        Ok(json!({
            "host": "127.0.0.1", "port": port, "socket": self.run.display().to_string(),
            "user": role, "password": password,
        }))
    }
}

impl Machine {
    fn hold(&mut self) -> Option<Arc<Notify>> {
        let (passed, gate) = self.held.take()?;
        if passed > 0 {
            self.held = Some((passed - 1, gate));
            return None;
        }
        self.calls.push("held".to_owned());
        Some(gate)
    }

    fn software(&self) -> Value {
        let missing =
            (!self.allowed).then(|| json!({ "key": "software.allow", "add": ["postgresql"] }));
        let program = |id: &str, state: &str, modules: Value| {
            let missing = missing.as_ref().filter(|_| id == "postgresql");
            json!({
                "id": id, "title": id, "release": "8.4", "state": state, "version": null,
                "packages": [], "services": [], "installable": true, "removable": true,
                "allowed": missing.is_none(), "missing": missing, "modules": modules,
            })
        };
        let state = if self.foreign {
            "foreign"
        } else if self.partial || self.loose {
            "partial"
        } else if self.cluster.is_some() {
            "installed"
        } else {
            "absent"
        };
        let pgsql = json!([{
            "id": "pgsql", "installed": self.pgsql, "version": null, "installable": true,
            "removable": true, "allowed": true, "missing": null,
        }]);
        let mut postgresql = program("postgresql", state, json!([]));
        postgresql["reason"] = json!(self.foreign.then_some("17/clients is spoiled"));
        json!({
            "job": self.unfinished.as_ref().map(|(job, _)| job),
            "programs": [postgresql, program("php", "installed", pgsql)],
        })
    }

    fn change(&mut self, op: &str, args: &Value) -> Value {
        let action = op.rsplit('.').next().unwrap_or_default();
        let program = args["program"].as_str().unwrap_or_default();
        self.calls.push(format!("{action} {program}"));
        let port = args["port"]
            .as_u64()
            .and_then(|port| u16::try_from(port).ok());
        let job = format!("job-{}", self.jobs.len());
        let lasts = std::mem::take(&mut self.lasting);
        let refused = self.loose && action == "remove";
        let failed = refused
            || self
                .failing
                .take_if(|failing| failing.as_str() == program)
                .is_some();
        if program == "postgresql" {
            self.partial = lasts || (failed && self.halfway);
        }
        if failed && self.partial {
            self.cluster = None;
        }
        if lasts {
            self.unfinished = Some((job.clone(), port));
        } else if !failed {
            match (action, program) {
                ("install", "php") => self.pgsql = true,
                ("install", _) => self.cluster = port,
                _ => self.cluster = None,
            }
        }
        let key = if refused {
            "host.error.interrupted"
        } else {
            "host.error.exec_failed"
        };
        let error = failed.then(|| json!({ "key": key, "detail": "no luck" }));
        let check = if refused { "failed" } else { "done" };
        self.jobs.insert(
            job.clone(),
            json!({
                "job": job, "action": action, "program": program, "modules": [],
                "state": if lasts { "running" } else if failed { "failed" } else { "done" },
                "started": 0, "elapsed": 1, "waiting": null, "space": null,
                "steps": [{ "step": "check", "state": check }],
                "error": error, "log": { "lines": ["one"], "next": 4, "more": false },
            }),
        );
        json!({ "job": job })
    }
}

async fn ended(harness: &Harness, reply: &Reply) -> String {
    let task = data(reply)["task"]["id"]
        .as_str()
        .expect("a task")
        .to_owned();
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

async fn installed(harness: &Harness) -> String {
    let reply = harness
        .call(Who::Admin, INSTALL, json!({ "port": 5490, "php": true }))
        .await;
    assert_eq!(ended(harness, &reply).await, "done");
    rows(harness, LOCAL_ID).await.concat()
}

async fn program_row(harness: &Harness) -> Value {
    let page = json!({ "page": 1, "pageSize": 50 });
    let listed = harness.call(Who::Admin, "keel.component.list", page).await;
    data(&listed)["data"]
        .as_array()
        .expect("the components")
        .iter()
        .find(|row| row["id"] == "hosting.database:postgresql")
        .expect("the row of PostgreSQL")
        .clone()
}

#[tokio::test]
async fn two_installations_leave_one_cluster_and_one_server_and_the_password_nowhere() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;

    let offered = harness.call(Who::Admin, DEFAULTS, json!({})).await;
    assert_eq!(data(&offered)["php"], json!(true));
    assert_eq!(data(&offered)["phpOffered"], json!(true));
    let params = json!({ "port": 5490, "php": true });
    let (first, second) = tokio::join!(
        harness.call(Who::Admin, INSTALL, params.clone()),
        harness.call(Who::Admin, INSTALL, params),
    );
    assert_eq!(ended(&harness, &first).await, "done");
    assert_eq!(ended(&harness, &second).await, "done");

    assert_eq!(fake.calls("install postgresql"), 2);
    assert_eq!(fake.calls("install php"), 1);
    assert_eq!(
        rows(&harness, LOCAL).await,
        [format!("17/clients 127.0.0.1 connected {}", scene.prefix)]
    );
    let listed = harness.call(Who::Admin, LIST, json!({})).await;
    let row = data(&listed)["data"]
        .as_array()
        .expect("the servers")
        .iter()
        .find(|row| row["cluster"] == json!("17/clients"))
        .expect("the server of the cluster")
        .clone();
    assert_eq!(row["name"], "PostgreSQL on this server");
    assert_eq!(row["encryption"], "machine");
    let address = format!("host={} port={}", fake.run.display(), fake.port());
    assert_eq!(row["address"], json!(address));
    let passwords = fake.machine().passwords.clone();
    assert!(!passwords.is_empty());
    for password in passwords {
        assert_eq!(
            tables_holding(&harness, &password).await,
            Vec::<String>::new()
        );
    }
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_installation_repeated_after_a_failed_step_goes_on_from_what_is_there() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let params = json!({ "port": 5490, "php": true });
    let broken = "failed host.error.exec_failed";
    let half = async || {
        fake.breaks("postgresql", true);
        let reply = harness.call(Who::Admin, INSTALL, params.clone()).await;
        assert_eq!(ended(&harness, &reply).await, broken);
        assert!(rows(&harness, LOCAL_ID).await.is_empty());
        let row = program_row(&harness).await;
        assert_eq!(row["state"], "partial");
        assert_eq!(row["openScreen"], INSTALL);
        assert_eq!(row["removeId"], "postgresql");
    };

    half().await;
    let remove = json!({ "id": "postgresql" });
    let reply = harness.call(Who::Admin, REMOVE, remove).await;
    assert_eq!(ended(&harness, &reply).await, "done");
    assert_eq!(program_row(&harness).await["state"], "absent");

    half().await;
    fake.breaks("php", false);
    let reply = harness.call(Who::Admin, INSTALL, params.clone()).await;
    assert_eq!(ended(&harness, &reply).await, broken);
    let id = rows(&harness, LOCAL_ID).await.concat();
    assert_eq!(program_row(&harness).await["removeId"], json!(id));
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(data(&checked)["state"], "connected");

    assert_eq!(installed(&harness).await, id);
    assert_eq!(fake.calls("install postgresql"), 4);
    assert_eq!(fake.calls("install php"), 2);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_sign_in_takes_a_new_password_once_in_a_check_and_in_the_hourly_job() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    let state = "SELECT state FROM hosting_database_server WHERE cluster IS NOT NULL";
    let spoil = format!("ALTER ROLE \"{}\" PASSWORD 'spoiled'", scene.prefix);

    scene.run(&harness, &spoil).await;
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(data(&checked)["state"], "connected");
    assert_eq!(fake.calls("login"), 2);

    scene.run(&harness, &spoil).await;
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, state).await, ["connected"]);
    assert_eq!(fake.calls("login"), 3);

    let closed = format!("ALTER ROLE \"{}\" NOLOGIN", scene.prefix);
    scene.run(&harness, &closed).await;
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(data(&checked)["state"], "error");
    assert_eq!(fake.calls("login"), 4);
    assert_eq!(fake.over_tcp(), 0);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_installation_is_refused_to_others_by_the_policy_on_the_port_of_the_panel_and_when_off()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let params = json!({ "port": 5490, "php": false });
    for who in [Who::Reseller, Who::A1] {
        for function in [DEFAULTS, INSTALL] {
            let reply = harness.call(who, function, params.clone()).await;
            assert_eq!(refused(&reply).0, ErrorCode::Forbidden, "{function}");
        }
    }
    let own = json!({ "port": 5432 });
    let reply = harness.call(Who::Admin, INSTALL, own).await;
    assert_eq!(
        refused(&reply).1,
        "hosting.database.postgresql.error.panel_port"
    );

    fake.machine().allowed = false;
    for function in [DEFAULTS, INSTALL] {
        let reply = harness.call(Who::Admin, function, params.clone()).await;
        let error = reply.error().expect("a refusal by the policy");
        assert_eq!(error.key, "hosting.database.postgresql.error.not_allowed");
        assert_eq!(error.params["setting"], "software.allow");
        assert_eq!(error.params["add"], "postgresql");
    }
    fake.machine().allowed = true;

    let off = json!({ "ids": ["hosting.database"] });
    data(&harness.call(Who::Admin, "keel.component.off", off).await);
    let reply = harness.call(Who::Admin, INSTALL, params).await;
    assert!(reply.error().is_some(), "{:?}", reply.data());
    assert_eq!(fake.calls("install postgresql"), 0);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_server_leaves_only_with_the_program_and_never_while_it_holds_a_database() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let absent = program_row(&harness).await;
    assert_eq!(absent["openScreen"], INSTALL);
    assert_eq!(absent["removeId"], Value::Null);
    let id = installed(&harness).await;
    let present = program_row(&harness).await;
    assert_eq!(present["openScreen"], Value::Null);
    assert_eq!(present["removeId"], json!(id));

    let mut edited = scene.server("mine", postgres().port);
    edited["id"] = json!(id);
    for (function, params) in [
        ("hosting.database.server.edit", edited),
        ("hosting.database.server.delete", json!({ "ids": [id] })),
        ("hosting.database.server.forget", json!({ "id": id })),
    ] {
        let reply = harness.call(Who::Admin, function, params).await;
        assert_eq!(
            refused(&reply),
            (
                ErrorCode::Forbidden,
                "hosting.database.server.error.cluster".to_owned()
            ),
            "{function}"
        );
    }

    let made = harness
        .call(
            Who::A1,
            "hosting.database.create",
            json!({ "name": scene.name("shop"), "server": id }),
        )
        .await;
    let base = data(&made)["id"].as_str().expect("an id").to_owned();
    state_of(&harness, "hosting_database", &base, "active").await;
    let remove = json!({ "id": id });
    let reply = harness.call(Who::Admin, REMOVE, remove.clone()).await;
    assert_eq!(refused(&reply).1, "hosting.database.server.error.in_use");
    assert_eq!(fake.calls("remove postgresql"), 0);

    let gone = json!({ "ids": [base] });
    data(&harness.call(Who::A1, "hosting.database.delete", gone).await);
    eventually("the database leaves the panel", async || {
        rows(&harness, "SELECT id FROM hosting_database")
            .await
            .is_empty()
    })
    .await;
    fake.breaks("postgresql", false);
    let reply = harness.call(Who::Admin, REMOVE, remove.clone()).await;
    assert_eq!(
        ended(&harness, &reply).await,
        "failed host.error.exec_failed"
    );
    assert_eq!(
        rows(&harness, LOCAL).await,
        [format!("17/clients 127.0.0.1 connected {}", scene.prefix)]
    );

    let reply = harness.call(Who::Admin, REMOVE, remove).await;
    assert_eq!(ended(&harness, &reply).await, "done");
    assert!(rows(&harness, LOCAL_ID).await.is_empty());
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_second_removal_finishes_an_interrupted_one_and_until_then_nothing_new_is_made() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    let remove = json!({ "id": id });

    fake.breaks("postgresql", true);
    let reply = harness.call(Who::Admin, REMOVE, remove.clone()).await;
    assert_eq!(
        ended(&harness, &reply).await,
        "failed host.error.exec_failed"
    );
    let row = program_row(&harness).await;
    assert_eq!(row["state"], "partial");
    assert_eq!(row["openScreen"], INSTALL);
    assert_eq!(row["removeId"], json!(id));
    for (function, params) in [
        (
            "hosting.database.create",
            json!({ "name": scene.name("late"), "server": id }),
        ),
        (
            "hosting.database.user.create",
            json!({ "name": scene.name("late"), "server": id, "password": PASSWORD }),
        ),
    ] {
        let reply = harness.call(Who::A1, function, params).await;
        assert_eq!(refused(&reply).1, LEAVING, "{function}");
    }

    let reply = harness.call(Who::Admin, REMOVE, remove).await;
    assert_eq!(ended(&harness, &reply).await, "done");
    assert_eq!(fake.calls("remove postgresql"), 2);
    assert!(rows(&harness, LOCAL_ID).await.is_empty());
    assert_eq!(program_row(&harness).await["state"], "absent");
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_that_meets_the_databases_turned_off_touches_nothing_and_raises_nothing() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    let logins = fake.calls("login");
    let remove = json!({ "id": id });

    let gate = fake.holds_after(1);
    let reply = harness.call(Who::Admin, REMOVE, remove.clone()).await;
    fake.holding().await;
    switch(&harness, "off", "hosting.database").await;
    gate.notify_one();
    assert_eq!(
        ended(&harness, &reply).await,
        "failed hosting.database.postgresql.error.remove_off"
    );
    assert_eq!(rows(&harness, STORED).await, ["connected -"]);
    assert_eq!(fake.calls("remove postgresql"), 0);
    assert_eq!(fake.calls("login"), logins);

    switch(&harness, "on", "hosting.database").await;
    let reply = harness.call(Who::Admin, REMOVE, remove).await;
    assert_eq!(ended(&harness, &reply).await, "done");
    assert!(rows(&harness, LOCAL_ID).await.is_empty());
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_installation_that_runs_offers_nothing_and_a_removal_asked_for_meanwhile_leaves_its_server()
 {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    fake.machine().lasting = true;
    let params = json!({ "port": 5490, "php": false });
    let installing = harness.call(Who::Admin, INSTALL, params).await;
    eventually("the installation is at work", async || {
        fake.calls("install postgresql") == 1
    })
    .await;
    let row = program_row(&harness).await;
    assert_eq!(row["state"], Value::Null);
    assert_eq!(row["facts"], "being installed");
    assert_eq!(row["openScreen"], Value::Null);
    assert_eq!(row["removeId"], Value::Null);

    let remove = json!({ "id": "postgresql" });
    let removing = harness.call(Who::Admin, REMOVE, remove.clone()).await;
    fake.finishes();
    assert_eq!(ended(&harness, &installing).await, "done");
    let changed = "hosting.database.postgresql.error.changed";
    assert_eq!(
        ended(&harness, &removing).await,
        format!("failed {changed}")
    );
    let late = harness.call(Who::Admin, REMOVE, remove).await;
    assert_eq!(refused(&late).1, changed);
    let id = rows(&harness, LOCAL_ID).await.concat();
    assert_eq!(rows(&harness, STORED).await, ["connected -"]);
    let row = program_row(&harness).await;
    assert_eq!(row["removeId"], json!(id));
    let forged = json!({ "id": id, "seen": "installed" });
    let reply = harness.call(Who::Admin, REMOVE, forged).await;
    assert_eq!(refused(&reply).1, "keel.schema.additionalProperties");
    assert_eq!(fake.calls("remove postgresql"), 0);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_server_spoiled_by_hand_is_not_removed_and_its_row_and_its_mark_stay_as_they_are() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    fake.machine().foreign = true;

    let row = program_row(&harness).await;
    assert_eq!(row["state"], Value::Null);
    let facts = row["facts"].as_str().expect("what is said of the server");
    assert!(facts.contains("17/clients is spoiled"), "{facts}");
    assert_eq!(row["openScreen"], Value::Null);
    assert_eq!(row["removeId"], Value::Null);

    let marked = format!("error {LEAVING}");
    for stored in ["connected -", marked.as_str()] {
        assert_eq!(rows(&harness, STORED).await, [stored]);
        let reply = harness.call(Who::Admin, REMOVE, json!({ "id": id })).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "host.error.foreign");
        assert_eq!(error.params["detail"], "17/clients is spoiled");
        assert_eq!(rows(&harness, STORED).await, [stored]);
        leaves(&harness).await;
    }
    assert_eq!(fake.calls("remove postgresql"), 0);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_removal_refused_before_it_begins_takes_back_its_own_mark_and_not_an_older_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    fake.machine().loose = true;

    let marked = format!("error {LEAVING}");
    for stored in ["connected -", marked.as_str()] {
        assert_eq!(rows(&harness, STORED).await, [stored]);
        let reply = harness.call(Who::Admin, REMOVE, json!({ "id": id })).await;
        assert_eq!(
            ended(&harness, &reply).await,
            "failed host.error.interrupted"
        );
        assert_eq!(rows(&harness, STORED).await, [stored]);
        leaves(&harness).await;
    }
    assert_eq!(fake.calls("remove postgresql"), 2);
    scene.clean(&harness).await;
    harness.finish().await;
}

async fn leaves(harness: &Harness) {
    let marked = format!(
        "UPDATE hosting_database_server SET state = 'error', error = '{LEAVING}' WHERE cluster IS NOT NULL RETURNING id"
    );
    assert_eq!(rows(harness, &marked).await.len(), 1);
}

async fn answers_at(harness: &Harness, port: u16) {
    let moved = format!(
        "UPDATE hosting_database_server SET port = {port} WHERE cluster IS NOT NULL RETURNING id"
    );
    assert_eq!(rows(harness, &moved).await.len(), 1);
}

#[tokio::test]
async fn while_the_databases_are_off_a_lock_waits_only_for_a_server_that_does_not_answer() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let server = installed(&harness).await;
    let app = scene.name("app");
    let made = harness
        .call(
            Who::A1,
            "hosting.database.user.create",
            json!({ "name": app, "server": server, "password": PASSWORD }),
        )
        .await;
    let login = data(&made)["id"].as_str().expect("an id").to_owned();
    state_of(&harness, LOGINS, &login, "active").await;

    switch(&harness, "off", "hosting.database").await;
    assert_eq!(fake.calls("host.service.stop"), 1);
    answers_at(&harness, 1).await;
    for verb in ["start", "restart", "reload"] {
        let reply = harness
            .call(
                Who::Admin,
                &format!("hosting.service.{verb}"),
                json!({ "name": SERVICE }),
            )
            .await;
        assert_eq!(
            refused(&reply).1,
            "hosting.service.error.component_off",
            "{verb}"
        );
    }
    turn(&harness, "suspend").await;
    run_job(&harness, SIZES).await;
    let owed = format!("SELECT state || ' ' || behind::text FROM {LOGINS} WHERE id = '{login}'");
    assert_eq!(rows(&harness, &owed).await, ["suspended true"]);
    assert_eq!(can_log_in(&harness, &app).await, "true");
    let account = json!({ "id": harness.fixtures().accounts.a1 });
    let deleted = harness
        .call(Who::Reseller, "keel.account.delete", account)
        .await;
    assert_eq!(
        refused(&deleted).1,
        "hosting.database.error.account_turned_off"
    );

    answers_at(&harness, fake.port()).await;
    switch(&harness, "on", "hosting.database").await;
    assert_eq!(fake.calls("host.service.start"), 1);
    assert_eq!(rows(&harness, &owed).await, ["suspended false"]);
    opens(&harness, &app, "false").await;
    turn(&harness, "resume").await;
    opens(&harness, &app, "true").await;

    switch(&harness, "off", "hosting.database").await;
    turn(&harness, "suspend").await;
    opens(&harness, &app, "false").await;
    turn(&harness, "resume").await;
    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, &owed).await, ["active true"]);
    assert_eq!(can_log_in(&harness, &app).await, "false");
    switch(&harness, "on", "hosting.database").await;
    assert_eq!(rows(&harness, &owed).await, ["active false"]);
    opens(&harness, &app, "true").await;

    delete_login(&harness, &login).await;
    gone_from(&harness, LOGINS, &login).await;
    assert_eq!(fake.over_tcp(), 0);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn postgresql_of_the_clients_turns_off_alone_and_the_one_of_the_panel_and_other_servers_stay()
{
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    fake.machine().panel_cluster = true;
    rows(&harness, REMOTE).await;
    let id = installed(&harness).await;

    let base = json!({ "name": scene.name("shop"), "server": id });
    let made = harness
        .call(Who::A1, "hosting.database.create", base.clone())
        .await;
    let held = data(&made)["id"].as_str().expect("an id").to_owned();
    state_of(&harness, "hosting_database", &held, "active").await;
    for function in ["keel.component.preview", "keel.component.off"] {
        let ids = json!({ "ids": [ENGINE] });
        let reply = harness.call(Who::Admin, function, ids).await;
        let error = reply
            .error()
            .expect("the cluster holds a database of a client");
        assert_eq!(error.key, "hosting.database.engine.postgresql.in_use");
        assert_eq!(error.params["databases"], json!(1));
        assert_eq!(error.params["logins"], json!(0));
    }
    let gone = json!({ "ids": [held] });
    data(&harness.call(Who::A1, "hosting.database.delete", gone).await);
    gone_from(&harness, "hosting_database", &held).await;

    let told = preview(&harness, ENGINE).await;
    assert_eq!(told["title"], "Turn off PostgreSQL");
    assert_eq!(
        told["banner"],
        "PostgreSQL 17 stops now and stays stopped after a restart of the server. The data and settings of PostgreSQL are kept. Databases on other servers and the database of the panel keep working."
    );
    assert_eq!(
        told["items"],
        json!([
            "New databases and database users cannot be created on this server",
            "PostgreSQL leaves the list of database servers until it is turned on",
        ])
    );
    assert_eq!(switch(&harness, "off", ENGINE).await, json!([SERVICE]));
    assert_eq!(fake.calls("host.service.stop"), 1);
    assert!(
        fake.machine()
            .calls
            .iter()
            .all(|call| !call.ends_with(PANEL_SERVICE))
    );
    assert!(site.calls().iter().all(|call| !call.contains("--now")));

    let row = program_row(&harness).await;
    assert_eq!(row["state"], "off");
    assert_eq!(row["openScreen"], Value::Null);
    assert_eq!(row["removeId"], Value::Null);
    for (function, field) in [(LIST, "id"), (OPTIONS, "value")] {
        let reply = harness.call(Who::Admin, function, json!({})).await;
        let mut shown: Vec<String> = data(&reply)["data"]
            .as_array()
            .expect("the servers")
            .iter()
            .map(|row| row[field].as_str().expect("an id").to_owned())
            .collect();
        shown.sort();
        assert_eq!(shown, ["local", "remote"], "{function}");
    }
    let login = json!({ "name": scene.name("late"), "server": id, "password": PASSWORD });
    let adopted = json!({ "server": id, "names": [scene.name("loose")], "owner": alice });
    for (who, function, params) in [
        (Who::A1, "hosting.database.create", base),
        (Who::A1, "hosting.database.user.create", login),
        (Who::Admin, "hosting.database.adopt", adopted),
    ] {
        let reply = harness.call(who, function, params).await;
        assert_eq!(
            refused(&reply).1,
            "hosting.database.error.engine_off",
            "{function}"
        );
    }
    for (function, params, key) in [
        (
            INSTALL,
            json!({ "port": 5490, "php": false }),
            "hosting.database.postgresql.error.off",
        ),
        (
            REMOVE,
            json!({ "id": id }),
            "hosting.database.postgresql.error.remove_off",
        ),
    ] {
        let reply = harness.call(Who::Admin, function, params).await;
        assert_eq!(refused(&reply).1, key, "{function}");
    }
    assert_eq!(fake.calls("install postgresql"), 1);
    assert_eq!(fake.calls("remove postgresql"), 0);

    assert_eq!(switch(&harness, "on", ENGINE).await, json!([SERVICE]));
    assert_eq!(fake.calls("host.service.start"), 1);
    let search = json!({ "search": id });
    let reply = harness.call(Who::Admin, OPTIONS, search).await;
    assert_eq!(data(&reply)["data"][0]["value"], json!(id));
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_cluster_turned_off_alone_is_not_checked_given_a_new_password_or_reported() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene).await;
    let id = installed(&harness).await;
    switch(&harness, "off", ENGINE).await;
    let spoil = format!("ALTER ROLE \"{}\" PASSWORD 'spoiled'", scene.prefix);
    scene.run(&harness, &spoil).await;
    let logins = fake.calls("login");

    run_job(&harness, SIZES).await;
    assert_eq!(rows(&harness, STORED).await, ["connected -"]);
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(refused(&checked).1, "hosting.database.error.engine_off");
    assert_eq!(rows(&harness, STORED).await, ["connected -"]);
    assert_eq!(fake.calls("login"), logins);
    let state = |state: &str| {
        format!(
            "UPDATE hosting_database_server SET state = '{state}' WHERE cluster IS NOT NULL RETURNING id"
        )
    };
    rows(&harness, &state("error")).await;
    run_job(&harness, "notify.problems.poll").await;
    assert!(rows(&harness, DOWN).await.is_empty());
    rows(&harness, &state("connected")).await;

    switch(&harness, "on", ENGINE).await;
    run_job(&harness, "notify.problems.poll").await;
    assert!(rows(&harness, DOWN).await.is_empty());
    run_job(&harness, SIZES).await;
    assert_eq!(fake.calls("login"), logins + 1);
    assert_eq!(rows(&harness, STORED).await, ["connected -"]);
    scene.clean(&harness).await;
    harness.finish().await;
}
