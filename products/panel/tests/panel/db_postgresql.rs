use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DatabaseConnection};
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::db_live::{Scene, postgres, refused};
use crate::db_network::state_of;
use crate::servers::tables_holding;
use crate::support::{
    Site, composed, create, data, eventually, panel, rows, run_job, state_becomes,
};

const DEFAULTS: &str = "hosting.database.postgresql.defaults";
const INSTALL: &str = "hosting.database.postgresql.install";
const REMOVE: &str = "hosting.database.postgresql.remove";
const CHECK: &str = "hosting.database.server.check";
const LIST: &str = "hosting.database.server.list";
const SIZES: &str = "hosting_database.sizes";
const LOCAL: &str = "SELECT cluster || ' ' || host || ' ' || state || ' ' || login FROM hosting_database_server WHERE cluster IS NOT NULL";
const LOCAL_ID: &str = "SELECT id FROM hosting_database_server WHERE cluster IS NOT NULL";

struct Machine {
    db: DatabaseConnection,
    role: String,
    port: u16,
    cluster: Option<u16>,
    pgsql: bool,
    allowed: bool,
    failing: Option<String>,
    jobs: BTreeMap<String, Value>,
    calls: Vec<String>,
    passwords: Vec<String>,
}

#[derive(Clone)]
struct Fake {
    machine: Arc<Mutex<Machine>>,
    real: PathBuf,
}

impl Fake {
    fn before(harness: &Harness, scene: &Scene) -> Self {
        let socket = harness.agent_socket().expect("the socket of the agent");
        let real = socket.with_extension("real");
        fs::rename(&socket, &real).expect("the agent moves aside");
        let listener = UnixListener::bind(&socket).expect("the socket of the fake");
        let fake = Self {
            machine: Arc::new(Mutex::new(Machine {
                db: harness.db().clone(),
                role: scene.prefix.clone(),
                port: postgres().port,
                cluster: None,
                pgsql: false,
                allowed: true,
                failing: None,
                jobs: BTreeMap::new(),
                calls: Vec::new(),
                passwords: Vec::new(),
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

    fn calls(&self, call: &str) -> usize {
        self.machine()
            .calls
            .iter()
            .filter(|made| made.as_str() == call)
            .count()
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
        } else {
            self.passed_on(&line).await
        };
        let _ = write.write_all(&answer).await;
    }

    async fn passed_on(&self, line: &str) -> Vec<u8> {
        let mut answer = Vec::new();
        if let Ok(mut real) = UnixStream::connect(&self.real).await
            && real.write_all(line.as_bytes()).await.is_ok()
        {
            let _ = real.read_to_end(&mut answer).await;
        }
        answer
    }

    async fn answer(&self, op: &str, args: &Value) -> std::result::Result<Value, &'static str> {
        if op.ends_with(".login") {
            return self.renew().await;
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
                        "version": "17", "name": "clients", "port": port, "running": true,
                        "enabled": true, "service": "postgresql@17-clients", "data_bytes": null,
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
            machine.passwords.push(password.clone());
            (machine.db.clone(), machine.role.clone(), machine.port)
        };
        db.execute_unprepared(&format!("ALTER ROLE \"{role}\" PASSWORD '{password}'"))
            .await
            .map_err(|_| "host.error.exec_failed")?;
        Ok(json!({ "host": "127.0.0.1", "port": port, "user": role, "password": password }))
    }
}

impl Machine {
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
        let state = if self.cluster.is_some() {
            "installed"
        } else {
            "absent"
        };
        let pgsql = json!([{
            "id": "pgsql", "installed": self.pgsql, "version": null, "installable": true,
            "removable": true, "allowed": true, "missing": null,
        }]);
        json!({
            "job": null,
            "programs": [program("postgresql", state, json!([])), program("php", "installed", pgsql)],
        })
    }

    fn change(&mut self, op: &str, args: &Value) -> Value {
        let action = op.rsplit('.').next().unwrap_or_default();
        let program = args["program"].as_str().unwrap_or_default();
        self.calls.push(format!("{action} {program}"));
        let failed = self
            .failing
            .take_if(|failing| failing.as_str() == program)
            .is_some();
        if !failed {
            match (action, program) {
                ("install", "php") => self.pgsql = true,
                ("install", _) => {
                    self.cluster = args["port"]
                        .as_u64()
                        .and_then(|port| u16::try_from(port).ok());
                }
                _ => self.cluster = None,
            }
        }
        let job = format!("job-{}", self.jobs.len());
        let error = failed.then(|| json!({ "key": "host.error.exec_failed", "detail": "no luck" }));
        self.jobs.insert(
            job.clone(),
            json!({
                "job": job, "action": action, "program": program, "modules": [],
                "state": if failed { "failed" } else { "done" },
                "started": 0, "elapsed": 1, "steps": [], "waiting": null, "space": null,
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

#[tokio::test]
async fn two_installations_leave_one_cluster_and_one_server_and_the_password_nowhere() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene);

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

    assert_eq!(fake.calls("install postgresql"), 1);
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
    let fake = Fake::before(&harness, &scene);
    fake.machine().failing = Some("php".to_owned());

    let params = json!({ "port": 5490, "php": true });
    let broken = harness.call(Who::Admin, INSTALL, params).await;
    assert_eq!(
        ended(&harness, &broken).await,
        "failed host.error.exec_failed"
    );
    assert!(rows(&harness, LOCAL_ID).await.is_empty());

    installed(&harness).await;
    assert_eq!(fake.calls("install postgresql"), 1);
    assert_eq!(fake.calls("install php"), 2);
    assert_eq!(rows(&harness, LOCAL_ID).await.len(), 1);
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_sign_in_takes_a_new_password_once_in_a_check_and_in_the_hourly_job() {
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene);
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
    scene.clean(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_installation_is_refused_to_others_by_the_policy_on_the_port_of_the_panel_and_when_off()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let scene = Scene::new(&harness).await;
    let fake = Fake::before(&harness, &scene);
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
    let fake = Fake::before(&harness, &scene);
    let id = installed(&harness).await;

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
    fake.machine().failing = Some("postgresql".to_owned());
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
