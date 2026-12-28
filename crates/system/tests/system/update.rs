use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel_sdk::db::Db;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::serde_json;
use keel_sdk::types::{ScreenResult, TaskState};
use keel_system::tasks::api::Drain;
use keel_system::update::{
    ABOUT, APPLY, BACKUPS_DIRECTORY, BADGE, CHANNEL_KEY, CHECK, DUMP_EXTENSION, DUMP_MANIFEST,
    ERROR_AHEAD, ERROR_CHANNEL, ERROR_CONTRACT, ERROR_CONTRACT_UNKNOWN, ERROR_HEAD_EXPIRED,
    ERROR_HEAD_NO_EXPIRY, ERROR_MIN_UPGRADE_FROM, ERROR_NO_PREVIOUS, ERROR_UP_TO_DATE, MODULE,
    NOTES, REQUEST_FILE, ROLLBACK, SECTION,
};
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::net::TcpListener;

const RUNNING: &str = keel_system::VERSION;
static NEXT: LazyLock<String> = LazyLock::new(|| above(1));
static LATER: LazyLock<String> = LazyLock::new(|| above(2));
static BETA: LazyLock<String> = LazyLock::new(|| format!("{}-beta.1", *LATER));
const WAIT: Duration = Duration::from_secs(30);
const SLOW: &str = "probe.slow";
const QUICK: &str = "probe.quick";
const PROBE_CLASS: &str = "probe";

static CHANNELS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Ended {
    ended: bool,
}

async fn database_name(db: &Db) -> Result<String> {
    let row = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_database() AS name",
        ))
        .await?
        .ok_or_else(|| KeelError::internal("probe.error.no_database"))?;
    Ok(row.try_get::<String>("", "name")?)
}

fn choose_channel(harness: &Harness, channel: &str) {
    CHANNELS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(harness.database().name().to_owned(), channel.to_owned());
}

struct Chosen;

#[async_trait]
impl SettingsSource for Chosen {
    async fn resolve(&self, key: &str, _: Id, db: &Db) -> Result<Option<Value>> {
        if key != CHANNEL_KEY {
            return Ok(None);
        }
        let name = database_name(db).await?;
        let channel = CHANNELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|map| map.get(&name).cloned())
            .unwrap_or_else(|| "stable".to_owned());
        Ok(Some(json!(channel)))
    }
}

static PROBE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["task"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn SettingsSource>(Arc::new(Chosen))
        .i18n(
            "en",
            r#"{ "probe": { "slow": { "title": "Slow" }, "quick": { "title": "Quick" } } }"#,
        )
        .i18n(
            "ru",
            r#"{ "probe": { "slow": { "title": "Медленная" }, "quick": { "title": "Быстрая" } } }"#,
        )
        .function(
            function::<Nothing, Ended>(SLOW)
                .kind(Kind::Action)
                .level(Level::Admin)
                .unowned()
                .class(PROBE_CLASS)
                .ui(ActionScreen::new("probe.slow.title").result(ScreenResult::Task))
                .handler(|call: Call<Nothing>| async move {
                    let task = call
                        .task()
                        .ok_or_else(|| KeelError::internal("probe.error.inline"))?;
                    for step in 0..1200u64 {
                        if let Some(stop) = task.stop() {
                            return Err(task.stopped(stop));
                        }
                        task.progress(step, None, None).await?;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Ok(Ended { ended: true })
                }),
        )
        .function(
            function::<Nothing, Ended>(QUICK)
                .kind(Kind::Action)
                .level(Level::Admin)
                .unowned()
                .class(PROBE_CLASS)
                .ui(ActionScreen::new("probe.quick.title").result(ScreenResult::Task))
                .handler(|_: Call<Nothing>| async move { Ok(Ended { ended: true }) }),
        );
    Ok(())
}

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;
type Served = (Files, Arc<AtomicUsize>);

struct Channel {
    port: u16,
    files: Files,
    hits: Arc<AtomicUsize>,
}

async fn serve_file(
    UrlPath(path): UrlPath<String>,
    State((files, hits)): State<Served>,
) -> impl IntoResponse {
    hits.fetch_add(1, Ordering::SeqCst);
    let found = files
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&path)
        .cloned();
    match found {
        Some(bytes) => (StatusCode::OK, bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn fresh() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after the epoch")
        .as_secs()
        + 3_600
}

fn signed(
    version: &str,
    min_upgrade_from: &str,
    contract: u32,
    notes: &str,
    expires_at: Option<u64>,
) -> Vec<u8> {
    let mut manifest = json!({
        "version": version,
        "sha256": "00",
        "min_upgrade_from": min_upgrade_from,
        "contract": contract,
        "notes": notes,
    });
    if let Some(expires_at) = expires_at {
        manifest["expires_at"] = json!(expires_at);
    }
    json!({
        "payload": STANDARD.encode(manifest.to_string()),
        "signature": STANDARD.encode([7u8; 64]),
    })
    .to_string()
    .into_bytes()
}

impl Channel {
    async fn serve() -> Self {
        let files: Files = Arc::new(Mutex::new(HashMap::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route("/channel/{*path}", get(serve_file))
            .with_state((files.clone(), hits.clone()));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port is free");
        let port = listener.local_addr().expect("an address").port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self { port, files, hits }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/channel/", self.port)
    }

    fn head(&self, channel: &str, version: &str, min_upgrade_from: &str, contract: u32) {
        self.publish(
            &format!("{channel}/manifest.json"),
            signed(
                version,
                min_upgrade_from,
                contract,
                &format!("Release {version} on {channel}"),
                Some(fresh()),
            ),
        );
    }

    fn head_with_notes(&self, channel: &str, version: &str, notes: &str) {
        self.publish(
            &format!("{channel}/manifest.json"),
            signed(version, RUNNING, 1, notes, Some(fresh())),
        );
    }

    fn version(&self, version: &str, min_upgrade_from: &str, contract: u32) {
        self.publish(
            &format!("versions/{version}/manifest.json"),
            signed(
                version,
                min_upgrade_from,
                contract,
                &format!("Release {version}"),
                None,
            ),
        );
    }

    fn publish(&self, path: &str, bytes: Vec<u8>) {
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned(), bytes);
    }

    fn remove(&self, path: &str) {
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(path);
    }
}

async fn boot(channel: &Channel) -> Harness {
    Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&MODULE)
        .module(&PROBE)
        .section(
            SECTION,
            json!({ "channel_url": channel.url(), "insecure_rehearsal_channel": true }),
        )
        .boot()
        .await
}

fn drain(harness: &Harness) -> Arc<Drain> {
    harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain")
}

fn data(reply: &Reply) -> &Value {
    reply
        .data()
        .unwrap_or_else(|| panic!("the call failed: {:?}", reply.error()))
}

fn task_of(reply: &Reply) -> Id {
    data(reply)["task"]["id"]
        .as_str()
        .expect("a task id")
        .parse()
        .expect("a ulid")
}

async fn wait_final(harness: &Harness, id: Id) -> TaskState {
    tokio::time::timeout(WAIT, drain(harness).wait(id))
        .await
        .expect("the job ends in time")
        .expect("the state is read")
}

async fn wait_state(harness: &Harness, id: Id, state: &str) {
    let sql = format!("SELECT state FROM task_job WHERE id = '{id}'");
    for _ in 0..600 {
        if harness.database().rows(&sql).await == [state] {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job {id} did not reach {state}");
}

async fn task_error(harness: &Harness, id: Id) -> Value {
    let reply = harness
        .call(Who::Admin, "task.get", json!({ "id": id }))
        .await;
    data(&reply)["error"].clone()
}

async fn run_task(harness: &Harness, func: &str) -> (Id, TaskState) {
    let reply = harness.call(Who::Admin, func, json!({})).await;
    let id = task_of(&reply);
    let state = wait_final(harness, id).await;
    (id, state)
}

async fn apply_refused(harness: &Harness) -> Value {
    let reply = harness.call(Who::Admin, APPLY, json!({})).await;
    json!(reply.error().expect("refused before a task is queued"))
}

async fn tables_of(harness: &Harness) -> BTreeSet<String> {
    harness
        .database()
        .rows("SELECT table_name FROM information_schema.tables WHERE table_schema = 'keel' AND table_type = 'BASE TABLE' ORDER BY table_name")
        .await
        .into_iter()
        .collect()
}

fn dumps_of(harness: &Harness) -> Vec<std::path::PathBuf> {
    let backups = harness.data_dir().join(BACKUPS_DIRECTORY);
    let mut dumps: Vec<_> = std::fs::read_dir(&backups)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .collect()
        })
        .unwrap_or_default();
    dumps.sort();
    dumps
}

async fn record_run(harness: &Harness, from: &str, to: &str) {
    let sql = format!(
        "INSERT INTO update_run (id, kind, from_version, to_version, channel, requested_by, principal_id, request_id, dump_dir, tables, requested_at) VALUES ('{}', 'apply', '{from}', '{to}', 'stable', 'root', '{}', 'req-seed', '/nowhere', 0, '2020-01-01T00:00:00Z')",
        Id::generate(),
        Id::ROOT_ACCOUNT
    );
    harness
        .db()
        .execute_unprepared(&sql)
        .await
        .expect("the run is recorded");
}

#[tokio::test]
async fn check_compares_the_running_version_with_the_channel_head_and_reads_min_upgrade_from() {
    let channel = Channel::serve().await;
    channel.head("stable", &NEXT, RUNNING, 1);
    channel.head("beta", &BETA, &NEXT, 1);
    channel.version(RUNNING, "0.0.1", 1);
    let harness = boot(&channel).await;

    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["running"], json!(RUNNING));
    assert_eq!(status["runningContract"], json!(1));
    assert_eq!(status["channel"], json!("stable"));
    assert_eq!(status["channelUrl"], json!(channel.url()));
    assert_eq!(status["available"], json!(NEXT.as_str()));
    assert_eq!(
        status["notes"],
        json!(format!("Release {} on stable", *NEXT))
    );
    assert_eq!(status["minUpgradeFrom"], json!(RUNNING));
    assert_eq!(status["contract"], json!(1));
    assert_eq!(status["upToDate"], json!(false));
    assert_eq!(status["allowed"], json!(true));
    assert_eq!(status["blockedBy"], Value::Null);
    assert_eq!(status["previous"], Value::Null);

    channel.head("stable", &LATER, &NEXT, 1);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["available"], json!(LATER.as_str()));
    assert_eq!(status["minUpgradeFrom"], json!(NEXT.as_str()));
    assert_eq!(status["allowed"], json!(false));
    assert_eq!(status["blockedBy"], json!("min_upgrade_from"));

    channel.head("stable", "1.0.0", "0.1.0", 2);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["allowed"], json!(false));
    assert_eq!(status["blockedBy"], json!("contract"));
    assert_eq!(status["contract"], json!(2));

    channel.head("stable", RUNNING, "0.0.1", 1);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["upToDate"], json!(true));
    assert_eq!(status["allowed"], json!(false));
    assert_eq!(status["blockedBy"], Value::Null);

    choose_channel(&harness, "beta");
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["channel"], json!("beta"));
    assert_eq!(status["available"], json!(BETA.as_str()));
    assert_eq!(status["notes"], json!(format!("Release {} on beta", *BETA)));
    assert_eq!(status["blockedBy"], json!("min_upgrade_from"));
    choose_channel(&harness, "stable");

    channel.remove(&format!("versions/{RUNNING}/manifest.json"));
    channel.head("stable", &NEXT, RUNNING, 2);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(status["runningContract"], Value::Null);
    assert_eq!(status["allowed"], json!(true));

    channel.remove("stable/manifest.json");
    let unreachable = harness.call(Who::Admin, CHECK, json!({})).await;
    let error = unreachable.error().expect("the head is gone");
    assert_eq!(error.key, ERROR_CHANNEL);
    assert_eq!(
        error.params["url"],
        json!(format!("{}stable/manifest.json", channel.url()))
    );
    channel.publish("stable/manifest.json", b"not a manifest".to_vec());
    let broken = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(
        broken.error().expect("the head is broken").key,
        keel_system::update::ERROR_MANIFEST
    );

    let refused = harness.call(Who::Reseller, CHECK, json!({})).await;
    assert_eq!(refused.status(), 403);
    harness.finish().await;
}

fn serve_redirecting_channel(head: Vec<u8>) -> std::net::SocketAddr {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port is free");
    let addr = listener.local_addr().expect("an address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let head = head.clone();
            std::thread::spawn(move || {
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let redirect = |host: &str, to: &str| {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{host}:{}/{to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        addr.port()
                    )
                    .into_bytes()
                };
                let response = match path.as_str() {
                    "/ch/stable/manifest.json" => {
                        redirect("127.0.0.1", "real/stable/manifest.json")
                    }
                    "/ch/beta/manifest.json" => redirect("localhost", "real/beta/manifest.json"),
                    "/real/stable/manifest.json" | "/real/beta/manifest.json" => {
                        let mut answer = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            head.len()
                        )
                        .into_bytes();
                        answer.extend_from_slice(&head);
                        answer
                    }
                    _ => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = stream.write_all(&response);
            });
        }
    });
    addr
}

#[tokio::test]
async fn a_redirect_of_a_rehearsal_channel_is_followed_on_the_same_host_and_refused_to_another() {
    let addr = serve_redirecting_channel(signed(
        &NEXT,
        RUNNING,
        1,
        "behind a redirect",
        Some(fresh()),
    ));
    let harness = Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&MODULE)
        .module(&PROBE)
        .section(
            SECTION,
            json!({ "channel_url": format!("http://{addr}/ch/"), "insecure_rehearsal_channel": true }),
        )
        .boot()
        .await;

    let followed = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&followed)["available"], json!(NEXT.as_str()));

    choose_channel(&harness, "beta");
    let refused = harness.call(Who::Admin, CHECK, json!({})).await;
    let error = refused
        .error()
        .expect("a redirect to another host is refused");
    assert_eq!(error.key, ERROR_CHANNEL);
    let reason = error.params["reason"].as_str().expect("a reason");
    assert!(reason.contains("the redirect changes the host"), "{reason}");
    harness.finish().await;
}

#[tokio::test]
async fn apply_leaves_a_channel_that_does_not_answer_in_time_to_the_task() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("a port is free");
    let addr = silent.local_addr().expect("an address");
    let harness = Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&MODULE)
        .module(&PROBE)
        .section(
            SECTION,
            json!({ "channel_url": format!("http://{addr}/ch/"), "insecure_rehearsal_channel": true }),
        )
        .boot()
        .await;

    let accepted = harness.call(Who::Admin, APPLY, json!({})).await;
    let task = task_of(&accepted);
    drop(silent);

    assert_eq!(wait_final(&harness, task).await, TaskState::Failed);
    assert_eq!(
        task_error(&harness, task).await["key"],
        json!(ERROR_CHANNEL)
    );
    harness.finish().await;
}

#[tokio::test]
async fn check_refuses_a_head_without_an_expiry_and_one_that_expired() {
    let channel = Channel::serve().await;
    channel.version(RUNNING, "0.0.1", 1);
    let harness = boot(&channel).await;
    let url = format!("{}stable/manifest.json", channel.url());
    let head = |expires_at| signed(&NEXT, RUNNING, 1, "head", expires_at);

    channel.publish("stable/manifest.json", head(None));
    let missing = harness.call(Who::Admin, CHECK, json!({})).await;
    let error = missing
        .error()
        .expect("a head without an expiry is refused");
    assert_eq!(error.key, ERROR_HEAD_NO_EXPIRY);
    assert_eq!(error.params["url"], json!(url));

    channel.publish("stable/manifest.json", head(Some(1)));
    let expired = harness.call(Who::Admin, CHECK, json!({})).await;
    let error = expired.error().expect("an expired head is refused");
    assert_eq!(error.key, ERROR_HEAD_EXPIRED);
    assert_eq!(error.params["url"], json!(url));
    assert_eq!(
        error.params["expiresAt"],
        json!("1970-01-01T00:00:01+00:00")
    );

    channel.publish("stable/manifest.json", head(Some(fresh())));
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["available"], json!(NEXT.as_str()));
    harness.finish().await;
}

#[tokio::test]
async fn apply_drains_dumps_every_loaded_table_and_writes_the_request_with_the_principal() {
    let channel = Channel::serve().await;
    channel.head("stable", &NEXT, RUNNING, 1);
    channel.version(RUNNING, "0.0.1", 1);
    let harness = boot(&channel).await;
    let drain = drain(&harness);
    let older = format!("pre-update-{RUNNING}-20200101T000000Z");
    let older_dir = harness.data_dir().join(BACKUPS_DIRECTORY).join(&older);
    std::fs::create_dir_all(&older_dir).expect("an older dump");
    std::fs::write(older_dir.join(DUMP_MANIFEST), "{}").expect("its manifest");

    let slow = task_of(&harness.call(Who::Admin, SLOW, json!({})).await);
    let quick = task_of(&harness.call(Who::Admin, QUICK, json!({})).await);
    wait_state(&harness, slow, "running").await;
    assert!(!drain.is_quiesced().expect("the runner started"));

    let (id, state) = run_task(&harness, APPLY).await;
    assert_eq!(
        state,
        TaskState::Done,
        "{:?}",
        task_error(&harness, id).await
    );
    assert_eq!(wait_final(&harness, slow).await, TaskState::Interrupted);
    assert_eq!(
        harness
            .database()
            .rows(&format!("SELECT state FROM task_job WHERE id = '{quick}'"))
            .await,
        ["queued"]
    );
    assert!(drain.is_quiesced().expect("the runner started"));

    let admin = harness.principal(Who::Admin).clone();
    let request = std::fs::read_to_string(harness.data_dir().join(REQUEST_FILE))
        .expect("the request is written");
    assert_eq!(
        serde_json::from_str::<Value>(&request).expect("json"),
        json!({ "version": NEXT.as_str(), "channel": "stable", "requested_by": admin.login })
    );

    let dumps = dumps_of(&harness);
    assert_eq!(dumps.len(), 1, "{dumps:?}");
    let dump = &dumps[0];
    let name = dump.file_name().and_then(|name| name.to_str()).unwrap();
    assert!(
        name.starts_with(&format!("pre-update-{RUNNING}-")),
        "{name}"
    );
    let tables = tables_of(&harness).await;
    assert!(tables.contains("task_job"));
    assert!(tables.contains("update_run"));
    assert!(tables.contains("keel_kv"));
    let mut dumped: BTreeSet<String> = BTreeSet::new();
    for entry in std::fs::read_dir(dump).expect("the dump directory") {
        let path = entry.expect("an entry").path();
        let file = path.file_name().and_then(|name| name.to_str()).unwrap();
        if file == DUMP_MANIFEST {
            continue;
        }
        let table = file
            .strip_suffix(&format!(".{DUMP_EXTENSION}"))
            .unwrap_or_else(|| panic!("{file} is not a table dump"));
        dumped.insert(table.to_owned());
    }
    assert_eq!(dumped, tables);
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dump.join(DUMP_MANIFEST)).expect("the manifest"))
            .expect("json");
    assert_eq!(manifest["keel"], json!(RUNNING));
    assert_eq!(manifest["schema"], json!("keel"));
    assert_eq!(
        manifest["tables"].as_array().map(Vec::len),
        Some(tables.len())
    );
    let jobs = std::fs::read_to_string(dump.join(format!("task_job.{DUMP_EXTENSION}")))
        .expect("the task table is dumped");
    assert!(jobs.contains(&slow.to_string()), "{jobs}");
    assert!(jobs.contains(APPLY), "{jobs}");

    let runs = harness
        .database()
        .rows("SELECT kind || ' ' || from_version || ' ' || to_version || ' ' || channel || ' ' || requested_by || ' ' || tables::text FROM update_run")
        .await;
    assert_eq!(
        runs,
        [format!(
            "apply {RUNNING} {} stable {} {}",
            *NEXT,
            admin.login,
            tables.len()
        )]
    );

    let detail = harness
        .call(Who::Admin, "task.get", json!({ "id": id }))
        .await;
    let detail = data(&detail);
    assert_eq!(detail["result"]["kind"], json!("apply"));
    assert_eq!(detail["result"]["from"], json!(RUNNING));
    assert_eq!(detail["result"]["to"], json!(NEXT.as_str()));
    assert_eq!(detail["result"]["requestedBy"], json!(admin.login));
    assert_eq!(detail["result"]["tables"], json!(tables.len()));
    assert_eq!(detail["result"]["leftRunning"], json!(0));
    assert_eq!(detail["result"]["restart"], json!(true));
    assert_eq!(detail["progress"], json!("3/3"));
    let log = detail["logTail"].to_string();
    assert!(log.contains("the root unit takes over"), "{log}");
    assert!(log.contains("the task queue is drained"), "{log}");
    assert!(
        log.contains(&format!("removed 1 older dump(s): {older}")),
        "{log}"
    );
    assert!(!older_dir.exists());

    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["previous"], Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn apply_refuses_a_version_below_min_upgrade_from_and_across_a_contract() {
    let channel = Channel::serve().await;
    channel.version(RUNNING, "0.0.1", 1);
    let harness = boot(&channel).await;
    let drain = drain(&harness);

    channel.head("stable", &LATER, &NEXT, 1);
    let error = apply_refused(&harness).await;
    assert_eq!(error["key"], json!(ERROR_MIN_UPGRADE_FROM));
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["params"]["running"], json!(RUNNING));
    assert_eq!(error["params"]["target"], json!(LATER.as_str()));
    assert_eq!(error["params"]["minUpgradeFrom"], json!(NEXT.as_str()));

    channel.head("stable", "1.0.0", RUNNING, 2);
    let error = apply_refused(&harness).await;
    assert_eq!(error["key"], json!(ERROR_CONTRACT));
    assert_eq!(error["params"]["runningContract"], json!(1));
    assert_eq!(error["params"]["targetContract"], json!(2));
    assert_eq!(error["params"]["target"], json!("1.0.0"));

    channel.head("stable", RUNNING, "0.0.1", 1);
    assert_eq!(
        apply_refused(&harness).await["key"],
        json!(ERROR_UP_TO_DATE)
    );

    channel.head("stable", "0.0.1", "0.0.1", 1);
    let error = apply_refused(&harness).await;
    assert_eq!(error["key"], json!(ERROR_AHEAD));
    assert_eq!(error["params"]["running"], json!(RUNNING));
    assert_eq!(error["params"]["available"], json!("0.0.1"));
    assert_eq!(error["params"]["channel"], json!("stable"));

    channel.remove("stable/manifest.json");
    assert_eq!(apply_refused(&harness).await["key"], json!(ERROR_CHANNEL));

    assert_eq!(
        harness
            .database()
            .rows(&format!(
                "SELECT count(*)::text FROM task_job WHERE function = '{APPLY}'"
            ))
            .await,
        ["0"]
    );
    assert!(!harness.data_dir().join(REQUEST_FILE).exists());
    assert!(dumps_of(&harness).is_empty());
    assert_eq!(
        harness
            .database()
            .rows("SELECT count(*)::text FROM update_run")
            .await,
        ["0"]
    );
    assert!(!drain.is_quiesced().expect("the runner started"));
    let (_, state) = run_task(&harness, QUICK).await;
    assert_eq!(state, TaskState::Done);
    harness.finish().await;
}

#[tokio::test]
async fn rollback_writes_a_rollback_request() {
    let channel = Channel::serve().await;
    channel.head("stable", RUNNING, "0.0.9", 1);
    channel.version(RUNNING, "0.0.9", 1);
    channel.version("0.0.9", "0.0.1", 1);
    let harness = boot(&channel).await;
    let drain = drain(&harness);

    let (id, state) = run_task(&harness, ROLLBACK).await;
    assert_eq!(state, TaskState::Failed);
    assert_eq!(
        task_error(&harness, id).await["key"],
        json!(ERROR_NO_PREVIOUS)
    );

    record_run(&harness, "0.0.9", RUNNING).await;
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["previous"], json!("0.0.9"));
    assert_eq!(data(&checked)["upToDate"], json!(true));

    channel.version("0.0.9", "0.0.1", 0);
    let (id, state) = run_task(&harness, ROLLBACK).await;
    assert_eq!(state, TaskState::Failed);
    let error = task_error(&harness, id).await;
    assert_eq!(error["key"], json!(ERROR_CONTRACT));
    assert_eq!(error["params"]["running"], json!(RUNNING));
    assert_eq!(error["params"]["runningContract"], json!(1));
    assert_eq!(error["params"]["target"], json!("0.0.9"));
    assert_eq!(error["params"]["targetContract"], json!(0));

    channel.remove("versions/0.0.9/manifest.json");
    let (id, state) = run_task(&harness, ROLLBACK).await;
    assert_eq!(state, TaskState::Failed);
    let error = task_error(&harness, id).await;
    assert_eq!(error["key"], json!(ERROR_CONTRACT_UNKNOWN));
    assert_eq!(error["params"]["version"], json!("0.0.9"));

    channel.version("0.0.9", "0.0.1", 1);
    channel.head("stable", RUNNING, RUNNING, 1);
    let (id, state) = run_task(&harness, ROLLBACK).await;
    assert_eq!(state, TaskState::Failed);
    let error = task_error(&harness, id).await;
    assert_eq!(error["key"], json!(ERROR_MIN_UPGRADE_FROM));
    assert_eq!(error["params"]["target"], json!("0.0.9"));
    assert!(!harness.data_dir().join(REQUEST_FILE).exists());
    assert!(!drain.is_quiesced().expect("the runner started"));

    channel.publish(
        "stable/manifest.json",
        signed(RUNNING, "0.0.9", 1, "an expired head", Some(1)),
    );
    let (id, state) = run_task(&harness, ROLLBACK).await;
    assert_eq!(
        state,
        TaskState::Done,
        "{:?}",
        task_error(&harness, id).await
    );
    let admin = harness.principal(Who::Admin).clone();
    let request = std::fs::read_to_string(harness.data_dir().join(REQUEST_FILE))
        .expect("the request is written");
    assert_eq!(
        serde_json::from_str::<Value>(&request).expect("json"),
        json!({ "version": "0.0.9", "channel": "stable", "requested_by": admin.login })
    );
    assert_eq!(dumps_of(&harness).len(), 1);
    assert!(drain.is_quiesced().expect("the runner started"));
    let runs = harness
        .database()
        .rows("SELECT kind || ' ' || from_version || ' ' || to_version || ' ' || requested_by FROM update_run ORDER BY requested_at, id")
        .await;
    assert_eq!(
        runs,
        [
            format!("apply 0.0.9 {RUNNING} root"),
            format!("rollback {RUNNING} 0.0.9 {}", admin.login),
        ]
    );
    let detail = harness
        .call(Who::Admin, "task.get", json!({ "id": id }))
        .await;
    assert_eq!(data(&detail)["result"]["kind"], json!("rollback"));
    assert_eq!(data(&detail)["result"]["to"], json!("0.0.9"));
    assert_eq!(data(&detail)["result"]["restart"], json!(true));
    harness.finish().await;
}

fn site_with_result(channel: &Channel, result: &std::path::Path) -> keel_testkit::Builder {
    Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&MODULE)
        .module(&PROBE)
        .section(
            SECTION,
            json!({
                "channel_url": channel.url(),
                "insecure_rehearsal_channel": true,
                "result_path": result,
            }),
        )
}

fn root_side_fails(result: &std::path::Path, version: &str, finished_at: &str, error: &str) {
    let told = json!({
        "version": version,
        "requested_by": "root",
        "finished_at": finished_at,
        "ok": false,
        "error": error,
    });
    std::fs::write(result, told.to_string()).expect("the outcome is written");
}

async fn failures_of(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT to_version || ' ' || error FROM update_run WHERE failed_at IS NOT NULL ORDER BY requested_at, id")
        .await
}

#[tokio::test]
async fn a_failed_update_frees_the_queue_and_the_check_names_it_until_a_version_is_installed() {
    let channel = Channel::serve().await;
    channel.head("stable", &NEXT, RUNNING, 1);
    channel.version(RUNNING, "0.0.1", 1);
    let dir = tempfile::tempdir().expect("a directory");
    let result = dir.path().join("result.json");
    let harness = site_with_result(&channel, &result).boot().await;
    let drain = drain(&harness);
    let quiesced = || drain.is_quiesced().expect("the runner started");

    let (id, state) = run_task(&harness, APPLY).await;
    assert_eq!(
        state,
        TaskState::Done,
        "{:?}",
        task_error(&harness, id).await
    );
    let quick = task_of(&harness.call(Who::Admin, QUICK, json!({})).await);
    let now = || keel_sdk::chrono::Utc::now().to_rfc3339();
    root_side_fails(&result, &NEXT, &now(), "before the request was taken");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(quiesced(), "the request still waits for the root side");
    root_side_fails(&result, &NEXT, "2020-01-01T00:00:00Z", "an earlier update");
    std::fs::remove_file(harness.data_dir().join(REQUEST_FILE)).expect("the request is taken");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        quiesced(),
        "an outcome older than the request is not its own"
    );
    let installed = json!({ "version": NEXT.as_str(), "finished_at": now(), "ok": true });
    std::fs::write(&result, installed.to_string()).expect("the outcome is written");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(quiesced(), "a success waits for the restart");
    assert!(failures_of(&harness).await.is_empty());
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["lastFailure"], Value::Null);

    root_side_fails(&result, &NEXT, &now(), "the connection was cut");
    assert_eq!(wait_final(&harness, quick).await, TaskState::Done);
    assert!(!quiesced());
    let recorded = format!("{} the connection was cut", *NEXT);
    for _ in 0..200 {
        if !failures_of(&harness).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(failures_of(&harness).await, [recorded]);

    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    assert_eq!(
        status["lastFailure"],
        json!(format!(
            "{} was not installed: the connection was cut. Version {RUNNING} keeps running, start the update again.",
            *NEXT
        ))
    );
    assert!(status["lastFailureAt"].is_string(), "{status}");
    assert_eq!(status["lastFailureTone"], json!("warning"));
    assert_eq!(status["allowed"], json!(true));

    harness
        .db()
        .execute_unprepared(&format!(
            "UPDATE update_run SET from_version = '0.0.7' WHERE to_version = '{}'",
            *NEXT
        ))
        .await
        .expect("the run is moved");
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["lastFailure"], Value::Null);

    record_run(&harness, "0.0.9", RUNNING).await;
    record_run(&harness, "0.0.8", RUNNING).await;
    for sql in [
        "UPDATE update_run SET requested_at = '2100-01-01T00:00:00Z' WHERE from_version = '0.0.9'",
        "UPDATE update_run SET requested_at = '2100-01-02T00:00:00Z', failed_at = '2100-01-02T00:00:00Z', error = 'cut' WHERE from_version = '0.0.8'",
    ] {
        harness
            .db()
            .execute_unprepared(sql)
            .await
            .expect("the run is moved");
    }
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    let status = data(&checked);
    for field in ["lastFailure", "lastFailureAt", "lastFailureTone"] {
        assert_eq!(status[field], Value::Null, "{field}");
    }
    assert_eq!(status["previous"], json!("0.0.9"));
    harness.finish().await;
}

#[tokio::test]
async fn a_start_records_the_failure_the_kernel_before_it_did_not_see_and_clears_one_of_the_running_version()
 {
    let channel = Channel::serve().await;
    channel.head("stable", &NEXT, RUNNING, 1);
    channel.version(RUNNING, "0.0.1", 1);
    let dir = tempfile::tempdir().expect("a directory");
    let result = dir.path().join("result.json");
    let harness = site_with_result(&channel, &result).boot().await;
    record_run(&harness, RUNNING, &NEXT).await;

    root_side_fails(&result, &NEXT, "2019-12-31T23:59:59Z", "an earlier update");
    let database = harness.stop().await;
    let harness = site_with_result(&channel, &result)
        .database(database)
        .boot()
        .await;
    assert!(failures_of(&harness).await.is_empty());

    root_side_fails(&result, &NEXT, "2020-01-01T00:01:00Z", "cut");
    std::fs::write(dir.path().join(REQUEST_FILE), b"{}").expect("a request waits");
    let database = harness.stop().await;
    let harness = site_with_result(&channel, &result)
        .database(database)
        .data_dir(dir.path())
        .boot()
        .await;
    assert!(failures_of(&harness).await.is_empty());

    let database = harness.stop().await;
    let harness = site_with_result(&channel, &result)
        .database(database)
        .boot()
        .await;
    assert_eq!(failures_of(&harness).await, [format!("{} cut", *NEXT)]);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert!(data(&checked)["lastFailure"].is_string());

    record_run(&harness, "0.0.9", RUNNING).await;
    harness
        .db()
        .execute_unprepared(
            "UPDATE update_run SET requested_at = '2020-01-02T00:00:00Z', failed_at = '2020-01-02T00:01:00Z', error = 'the restart failed' WHERE from_version = '0.0.9'",
        )
        .await
        .expect("the run is marked");
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["previous"], Value::Null);
    let database = harness.stop().await;
    let harness = site_with_result(&channel, &result)
        .database(database)
        .boot()
        .await;
    assert_eq!(failures_of(&harness).await, [format!("{} cut", *NEXT)]);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["previous"], json!("0.0.9"));
    assert_eq!(data(&checked)["lastFailure"], Value::Null);
    harness.finish().await;
}

async fn reads(harness: &Harness, who: Who) -> [Value; 3] {
    let mut answers = Vec::new();
    for function in [ABOUT, NOTES, BADGE] {
        answers.push(data(&harness.call(who, function, json!({})).await).clone());
    }
    answers.try_into().expect("three answers")
}

#[tokio::test]
async fn the_home_cards_read_the_stored_check_and_two_refreshes_never_reach_the_channel() {
    let channel = Channel::serve().await;
    channel.head_with_notes(
        "stable",
        &NEXT,
        "Added things\n\n- Fixed it\n\u{7}bell\n[link](http://x.example)\n<b>bold</b>\n",
    );
    channel.version(RUNNING, "0.0.1", 1);
    let harness = boot(&channel).await;

    let [about, notes, badge] = reads(&harness, Who::Admin).await;
    assert_eq!(
        about,
        json!({ "version": RUNNING, "channel": "stable", "latest": null, "tone": "", "lastCheck": null })
    );
    assert_eq!(notes, json!({ "notes": [] }));
    assert_eq!(badge, json!({ "text": "" }));
    assert_eq!(channel.hits(), 0);

    data(&harness.call(Who::Admin, CHECK, json!({})).await);
    let after_check = channel.hits();
    assert!(after_check > 0);
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(reads(&harness, Who::Admin).await);
    }
    assert_eq!(channel.hits(), after_check);
    assert_eq!(seen[0], seen[1]);
    let [about, notes, badge] = &seen[0];
    assert_eq!(about["latest"], json!(NEXT.as_str()));
    assert_eq!(about["tone"], json!("warning"));
    assert!(about["lastCheck"].is_string(), "{about}");
    assert_eq!(
        notes,
        &json!({ "notes": ["Added things", "Fixed it", "[link](http://x.example)", "<b>bold</b>"] })
    );
    assert_eq!(badge, &json!({ "text": format!("{} available", *NEXT) }));

    choose_channel(&harness, "beta");
    let [about, notes, badge] = reads(&harness, Who::Admin).await;
    assert_eq!(about["channel"], json!("beta"));
    assert_eq!(about["latest"], json!(null));
    assert_eq!(notes, json!({ "notes": [] }));
    assert_eq!(badge, json!({ "text": "" }));
    choose_channel(&harness, "stable");

    channel.head_with_notes("stable", RUNNING, "   \n\t\n");
    data(&harness.call(Who::Admin, CHECK, json!({})).await);
    let [about, notes, badge] = reads(&harness, Who::Admin).await;
    assert_eq!(about["tone"], json!("success"));
    assert_eq!(notes, json!({ "notes": [] }));
    assert_eq!(badge, json!({ "text": "" }));

    channel.head("stable", "0.0.1", "0.0.1", 1);
    let checked = harness.call(Who::Admin, CHECK, json!({})).await;
    assert_eq!(data(&checked)["upToDate"], json!(false));
    assert_eq!(data(&checked)["blockedBy"], json!("ahead"));
    let [about, _, badge] = reads(&harness, Who::Admin).await;
    assert_eq!(about["tone"], json!("neutral"));
    assert_eq!(badge, json!({ "text": "" }));

    for who in [Who::Reseller, Who::A1] {
        for function in [ABOUT, NOTES, BADGE] {
            let refused = harness.call(who, function, json!({})).await;
            assert_eq!(refused.status(), 403, "{who} read {function}");
        }
    }
    harness.finish().await;
}

#[cfg(feature = "notify")]
#[tokio::test]
async fn the_daily_check_raises_update_available_and_the_running_version_clears_it() {
    use keel_system::cron::api::{Outcome, Scheduler};
    use keel_system::update::{POLL_JOB, PROBLEM_KEY};

    let channel = Channel::serve().await;
    channel.head("stable", &NEXT, RUNNING, 1);
    channel.version(RUNNING, "0.0.1", 1);
    let harness = Harness::new()
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&MODULE)
        .module(&PROBE)
        .section(
            SECTION,
            json!({ "channel_url": channel.url(), "insecure_rehearsal_channel": true }),
        )
        .boot()
        .await;
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    for _ in 0..200 {
        if scheduler.is_leader() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(scheduler.jobs().iter().any(|job| job == POLL_JOB));

    async fn run(harness: &Harness, scheduler: &Scheduler) -> Outcome {
        let started = harness
            .call(
                Who::Admin,
                keel_system::cron::JOB_RUN,
                json!({ "id": POLL_JOB }),
            )
            .await;
        let run: Id = data(&started)["run"]
            .as_str()
            .expect("a run id")
            .parse()
            .expect("a ulid");
        tokio::time::timeout(WAIT, scheduler.wait(run))
            .await
            .expect("the run ends in time")
            .expect("the outcome is read")
    }
    async fn open(harness: &Harness) -> Vec<String> {
        harness
            .database()
            .rows("SELECT key || ' ' || subject || ' ' || severity || ' ' || source || ' ' || count::text FROM notify_problem WHERE cleared_at IS NULL ORDER BY key, subject")
            .await
    }

    assert_eq!(run(&harness, &scheduler).await, Outcome::Ok);
    let about = harness.call(Who::Admin, ABOUT, json!({})).await;
    assert_eq!(data(&about)["latest"], json!(NEXT.as_str()));
    assert_eq!(
        open(&harness).await,
        [format!("{PROBLEM_KEY} stable warning {POLL_JOB} 1")]
    );
    let listed = harness
        .call(Who::Admin, keel_system::notify::PROBLEM_LIST, json!({}))
        .await;
    let problems = data(&listed)["data"].clone();
    assert_eq!(problems.as_array().map(Vec::len), Some(1), "{problems}");
    assert_eq!(problems[0]["key"], json!(PROBLEM_KEY));
    assert_eq!(problems[0]["subject"], json!("stable"));
    assert_eq!(problems[0]["open"], json!(true));
    assert_eq!(problems[0]["params"]["available"], json!(NEXT.as_str()));
    assert_eq!(problems[0]["params"]["running"], json!(RUNNING));
    assert_eq!(problems[0]["params"]["allowed"], json!(true));

    assert_eq!(run(&harness, &scheduler).await, Outcome::Ok);
    assert_eq!(
        open(&harness).await,
        [format!("{PROBLEM_KEY} stable warning {POLL_JOB} 2")]
    );

    channel.head("stable", RUNNING, "0.0.1", 1);
    assert_eq!(run(&harness, &scheduler).await, Outcome::Ok);
    assert!(open(&harness).await.is_empty());
    let listed = harness
        .call(Who::Admin, keel_system::notify::PROBLEM_LIST, json!({}))
        .await;
    assert_eq!(data(&listed)["data"][0]["key"], json!(PROBLEM_KEY));
    assert_eq!(data(&listed)["data"][0]["open"], json!(false));

    channel.remove("stable/manifest.json");
    assert_eq!(run(&harness, &scheduler).await, Outcome::Failed);
    harness.finish().await;
}

fn above(minors: u64) -> String {
    let mut parts = RUNNING.split('.');
    let major: u64 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .expect("the running version has a major number");
    let minor: u64 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .expect("the running version has a minor number");
    format!("{major}.{}.0", minor + minors)
}
