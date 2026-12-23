use std::path::Path;
use std::time::Duration as Wait;

use keel::prelude::*;
use keel::sdk::chrono::Duration;
use keel::sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel::types::{Scope, TaskState, Via};
use keel_testkit::tokio::sync::broadcast::error::TryRecvError;
use keel_testkit::{Harness, PRINCIPAL_HEADER, Who, tokio};

use crate::support::{Source, add, data, execute, put, refusal, rows, wait};

const SECRETS: &str = "import.run.secrets";
const PRUNE: &str = "import.secret.prune";
const TAKE: &str = "import.secret.take";
const ISSUE: &str = "probe.issue";
const ISSUE_TASK: &str = "probe.issue.task";
const TAKEN: &str = "import.error.secrets_taken";
const COUNT: &str = "SELECT count(*) AS count FROM import_secret";
const WAITERS: &str = "SELECT count(*) AS count FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
    WHERE a.datname = current_database() AND NOT l.granted";
const HEADER: &str = "kind,subject,login,password";
const WAIT: Wait = Wait::from_secs(30);
const PROBE_TEXTS: &str = r#"{ "probe": { "issue": { "title": "Issue", "run": "Run", "items": "Items", "fail": "Fail" } } }"#;

static PROBE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.1.0",
    sdk: VERSION,
    requires: &["import"],
    migrations: None,
    init: probe,
};

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Item {
    object: String,
    subject: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Issue {
    run: String,
    items: Vec<Item>,
    #[serde(default)]
    fail: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct Issued {
    issued: usize,
}

async fn issued(call: Call<Issue>) -> Result<Issued> {
    let params = call.params();
    for item in &params.items {
        let password =
            keel_import::secret::issue(&call, &params.run, &item.object, "login", &item.subject)
                .await?;
        if let Some(task) = call.task() {
            task.log(&format!("issued a password for {}", item.subject))
                .await?;
        }
        drop(password);
    }
    if params.fail {
        return Err(KeelError::conflict("probe.error.failed"));
    }
    Ok(Issued {
        issued: params.items.len(),
    })
}

fn probe(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Issue, Issued>(ISSUE)
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(issued),
    )
    .function(
        function::<Issue, Issued>(ISSUE_TASK)
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .ui(ActionScreen::new("probe.issue.title").result(ScreenResult::Task))
            .handler(issued),
    )
    .i18n("en", PROBE_TEXTS);
    Ok(())
}

async fn boot() -> Harness {
    Harness::new()
        .module(&keel_import::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::audit::MODULE)
        .module(&PROBE)
        .boot()
        .await
}

struct Seeded {
    source: String,
    run: String,
    users: Vec<String>,
}

fn text(value: &Value) -> String {
    value.as_str().expect("a text").to_owned()
}

async fn seeded(harness: &Harness) -> Seeded {
    put(harness, "old-panel.tar", &Source::hosting().archive()).await;
    let (state, detail) = add(
        harness,
        json!({ "name": "old-panel.tar", "parts": ["dns"] }),
    )
    .await;
    assert_eq!(state, TaskState::Done, "{detail}");
    let run = Id::generate().to_string();
    execute(
        harness,
        &format!(
            "INSERT INTO import_run \
             (id, source_id, snapshot_id, started_by, kind, options, state, started_at) \
             SELECT '{run}', source_id, id, 'admin', 'import', '{{}}', 'running', now() \
             FROM import_snapshot WHERE state = 'ready'"
        ),
    )
    .await;
    execute(
        harness,
        "UPDATE import_object SET planned_name = name WHERE kind = 'user' AND planned_name IS NULL",
    )
    .await;
    let users = rows(
        harness,
        "SELECT id FROM import_object WHERE kind = 'user' ORDER BY source_key",
    )
    .await
    .iter()
    .map(|row| text(&row["id"]))
    .collect::<Vec<_>>();
    assert_eq!(users.len(), 3, "{users:?}");
    let source = text(&rows(harness, "SELECT id FROM import_source").await[0]["id"]);
    Seeded { source, run, users }
}

fn items(seeded: &Seeded, objects: &[usize]) -> Vec<Value> {
    objects
        .iter()
        .map(|index| json!({ "object": seeded.users[*index], "subject": format!("user-{index}") }))
        .collect()
}

async fn issue(harness: &Harness, seeded: &Seeded, objects: &[usize]) {
    let reply = harness
        .call(
            Who::Admin,
            ISSUE,
            json!({ "run": seeded.run, "items": items(seeded, objects) }),
        )
        .await;
    assert_eq!(data(&reply)["issued"], json!(objects.len()));
}

async fn count(harness: &Harness) -> Value {
    rows(harness, COUNT).await[0]["count"].clone()
}

async fn download(
    harness: &Harness,
    principal: &Principal,
    source: &str,
) -> std::result::Result<String, String> {
    let mut reply = harness
        .call_as_principal(principal, SECRETS, json!({ "source": source }))
        .await;
    match reply.download.take() {
        Some(body) => {
            Ok(String::from_utf8(body.collect().await.expect("the body")).expect("utf-8"))
        }
        None => Err(refusal(&reply).0),
    }
}

fn passwords(csv: &str) -> Vec<String> {
    let mut lines = csv.split_terminator("\r\n");
    assert_eq!(lines.next(), Some(HEADER), "{csv}");
    lines
        .map(|line| {
            let password = line.rsplit(',').next().expect("a password").to_owned();
            assert_eq!(password.len(), 20, "{line}");
            assert!(
                password.chars().all(|c| c.is_ascii_alphanumeric()),
                "{line}"
            );
            password
        })
        .collect()
}

fn files_holding(dir: &Path, needle: &str, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("the directory is read") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            files_holding(&path, needle, found);
        } else if let Ok(bytes) = std::fs::read(&path)
            && String::from_utf8_lossy(&bytes).contains(needle)
        {
            found.push(path.display().to_string());
        }
    }
}

async fn tables_holding(harness: &Harness, needle: &str) -> Vec<String> {
    let tables = rows(
        harness,
        "SELECT table_name FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .await;
    let mut found = Vec::new();
    for table in tables {
        let name = text(&table["table_name"]);
        let hits = rows(
            harness,
            &format!("SELECT count(*) AS count FROM \"{name}\" t WHERE position('{needle}' in t::text) > 0"),
        )
        .await;
        if hits[0]["count"] != json!(0) {
            found.push(name);
        }
    }
    found
}

#[tokio::test]
async fn new_passwords_are_answered_once() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0, 1, 2]).await;
    let http = harness.http().await;
    let path = "/api/v1/x/import/run.secrets";
    let linked = format!("{path}?source={}", seeded.source);
    let login = Who::Admin.login();
    for method in ["GET", "HEAD"] {
        let refused = http
            .request(method, &linked, &[(PRINCIPAL_HEADER, login)], None)
            .await;
        assert_eq!(refused.status, 422, "{method} {}", refused.body);
        assert_eq!(refused.header("allow"), Some("POST"), "{method}");
        if method == "GET" {
            assert_eq!(
                refused.json()["error"]["key"],
                json!("keel.error.method_not_allowed")
            );
        }
    }
    assert_eq!(count(&harness).await, json!(3));
    let body = json!({ "source": seeded.source });
    let first = http.post(Who::Admin, path, &body).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let header = |name: &str| {
        first
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    assert_eq!(header("cache-control").as_deref(), Some("no-store"));
    assert!(
        header("content-disposition")
            .is_some_and(|value| value.contains("old-panel-passwords.csv")),
        "{:?}",
        first.headers
    );
    assert_eq!(passwords(&first.body).len(), 3);
    let second = http.post(Who::Admin, path, &body).await;
    assert_eq!(second.status, 409, "{}", second.body);
    assert!(second.body.contains(TAKEN), "{}", second.body);
    assert_eq!(count(&harness).await, json!(0));
    http.stop().await.expect("the server stops");

    issue(&harness, &seeded, &[0, 1]).await;
    let gate = harness.db().begin().await.expect("a transaction");
    gate.execute_unprepared("SELECT id FROM import_secret FOR UPDATE")
        .await
        .expect("the secrets are held");
    let admin = harness.principal(Who::Admin).clone();
    let release = async {
        tokio::time::timeout(WAIT, async {
            while rows(&harness, WAITERS).await[0]["count"]
                .as_i64()
                .unwrap_or(0)
                < 2
            {
                tokio::time::sleep(Wait::from_millis(20)).await;
            }
        })
        .await
        .expect("both calls wait for the secrets");
        gate.commit().await.expect("the secrets are released");
    };
    let (one, other, ()) = tokio::join!(
        download(&harness, &admin, &seeded.source),
        download(&harness, &admin, &seeded.source),
        release
    );
    let (answered, refused): (Vec<_>, Vec<_>) = [one, other].into_iter().partition(Result::is_ok);
    assert_eq!(answered.len(), 1, "{answered:?} {refused:?}");
    let csv = answered[0].as_ref().expect("an answer");
    assert_eq!(passwords(csv).len(), 2);
    assert_eq!(refused[0].as_ref().expect_err("a refusal"), TAKEN);
    assert_eq!(count(&harness).await, json!(0));
    harness.finish().await;
}

#[tokio::test]
async fn no_password_reaches_the_audit_the_task_log_or_the_event_stream() {
    let harness = boot().await;
    let mut live = harness.live_events();
    let seeded = seeded(&harness).await;
    let reply = harness
        .call(
            Who::Admin,
            ISSUE_TASK,
            json!({ "run": seeded.run, "items": items(&seeded, &[0, 1, 2]) }),
        )
        .await;
    let task: Id = text(&data(&reply)["task"]["id"]).parse().expect("a task");
    assert_eq!(wait(&harness, task).await, TaskState::Done);
    let csv = download(&harness, harness.principal(Who::Admin), &seeded.source)
        .await
        .expect("the passwords");
    let passwords = passwords(&csv);
    assert_eq!(passwords.len(), 3);
    harness
        .registry()
        .services()
        .get::<keel_system::audit::api::Flush>()
        .expect("the audit module provides Flush")
        .flush()
        .await
        .expect("the audit rows are written");
    let audited = rows(
        &harness,
        "SELECT function, principal_login, subject, params_redacted FROM audit_call \
         WHERE function IN ('import.run.secrets', 'import.secret.take') ORDER BY function",
    )
    .await;
    assert_eq!(audited.len(), 2, "{audited:?}");
    let login = json!(harness.principal(Who::Admin).login);
    for row in &audited {
        assert_eq!(row["principal_login"], login, "{row}");
        assert_eq!(row["subject"], json!(seeded.source), "{row}");
    }
    assert_eq!(audited[1]["function"], json!("import.secret.take"));
    assert_eq!(
        audited[1]["params_redacted"]["secrets"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    let mut frames = Vec::new();
    loop {
        match live.try_recv() {
            Ok(frame) => frames.push(format!("{frame:?}")),
            Err(TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    for password in &passwords {
        assert_eq!(
            tables_holding(&harness, password).await,
            Vec::<String>::new()
        );
        let mut files = Vec::new();
        files_holding(harness.data_dir(), password, &mut files);
        assert_eq!(files, Vec::<String>::new());
        assert!(!frames.iter().any(|frame| frame.contains(password.as_str())));
    }
    harness.finish().await;
}

#[tokio::test]
async fn unread_secrets_expire_after_seven_days() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0]).await;
    harness.clock().advance(Duration::days(6));
    issue(&harness, &seeded, &[1]).await;
    harness.clock().advance(Duration::days(1));
    let mut internal = harness.principal(Who::Admin).clone();
    internal.via = Via::Internal;
    let pruned = harness.call_as_principal(&internal, PRUNE, json!({})).await;
    assert!(data(&pruned)["pruned"].as_u64() <= Some(1), "{pruned:?}");
    let left = rows(&harness, "SELECT subject FROM import_secret").await;
    assert_eq!(left, [json!({ "subject": "user-1" })]);
    let csv = download(&harness, harness.principal(Who::Admin), &seeded.source)
        .await
        .expect("the fresh password");
    assert_eq!(passwords(&csv).len(), 1);
    assert!(csv.contains("login,user-1,"), "{csv}");

    issue(&harness, &seeded, &[2]).await;
    harness.clock().advance(Duration::days(7));
    assert_eq!(
        download(&harness, harness.principal(Who::Admin), &seeded.source).await,
        Err(TAKEN.to_owned())
    );
    let outside = harness.call(Who::Admin, PRUNE, json!({})).await;
    assert_eq!(refusal(&outside).0, "keel.error.internal_only");
    let jobs = harness
        .call(
            Who::Admin,
            "cron.job.list",
            json!({ "page": 1, "pageSize": 100 }),
        )
        .await;
    let job = data(&jobs)["data"]
        .as_array()
        .expect("jobs")
        .iter()
        .find(|job| job["id"] == json!(PRUNE))
        .cloned();
    assert_eq!(
        job.map(|job| (job["module"].clone(), job["schedule"].clone())),
        Some((json!("import"), json!("35 * * * *")))
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_rolled_back_object_leaves_no_secret() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    let failed = harness
        .call(
            Who::Admin,
            ISSUE,
            json!({ "run": seeded.run, "items": items(&seeded, &[0, 1]), "fail": true }),
        )
        .await;
    assert_eq!(refusal(&failed).0, "probe.error.failed");
    assert_eq!(count(&harness).await, json!(0));
    let stranger = harness
        .call(
            Who::Admin,
            ISSUE,
            json!({ "run": seeded.run, "items": [{ "object": Id::generate().to_string(), "subject": "x" }] }),
        )
        .await;
    assert_eq!(refusal(&stranger).0, "import.error.secret_object");
    assert_eq!(count(&harness).await, json!(0));
    assert_eq!(
        download(&harness, harness.principal(Who::Admin), &seeded.source).await,
        Err(TAKEN.to_owned())
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_read_only_token_is_refused() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0]).await;
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    assert_eq!(
        download(&harness, &reader, &seeded.source).await,
        Err("keel.error.token_read_only".to_owned())
    );
    assert_eq!(count(&harness).await, json!(1));
    let csv = download(&harness, harness.principal(Who::Admin), &seeded.source)
        .await
        .expect("the password");
    assert_eq!(passwords(&csv).len(), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_token_that_cannot_take_the_passwords_is_refused_before_they_are_read() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0]).await;
    let mut narrow = harness.principal(Who::Admin).clone();
    narrow.scope = Scope::Functions(vec![SECRETS.to_owned()]);
    let mut reply = harness
        .call_as_principal(&narrow, SECRETS, json!({ "source": seeded.source }))
        .await;
    assert!(reply.download.take().is_none());
    let (key, params, _) = refusal(&reply);
    assert_eq!(key, "keel.error.token_scope");
    assert_eq!(params["function"], json!(SECRETS));
    assert_eq!(count(&harness).await, json!(1));
    harness.finish().await;
}

#[tokio::test]
async fn a_take_of_an_id_of_another_source_or_of_one_id_twice_takes_nothing() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0, 1]).await;
    let ids: Vec<String> = rows(&harness, "SELECT id FROM import_secret ORDER BY id")
        .await
        .iter()
        .map(|row| text(&row["id"]))
        .collect();
    let mut internal = harness.principal(Who::Admin).clone();
    internal.via = Via::Internal;
    let other = Id::generate().to_string();
    for (source, secrets) in [
        (other.as_str(), json!([ids[0]])),
        (seeded.source.as_str(), json!([ids[0], ids[0]])),
    ] {
        let reply = harness
            .call_as_principal(
                &internal,
                TAKE,
                json!({ "source": source, "secrets": secrets }),
            )
            .await;
        assert_eq!(refusal(&reply).0, TAKEN, "{source} {secrets}");
        assert_eq!(count(&harness).await, json!(2), "{source} {secrets}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_formula_in_a_name_is_defused() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    execute(
        &harness,
        &format!(
            "UPDATE import_object SET planned_name = CASE id WHEN '{}' THEN '@SUM(1+1)' ELSE '+cmd' END \
             WHERE id IN ('{}', '{}')",
            seeded.users[0], seeded.users[0], seeded.users[1]
        ),
    )
    .await;
    let reply = harness
        .call(
            Who::Admin,
            ISSUE,
            json!({ "run": seeded.run, "items": [
                { "object": seeded.users[0], "subject": "=HYPERLINK(\"http://example.org\",\"x\")" },
                { "object": seeded.users[1], "subject": "-2+3,4" },
            ] }),
        )
        .await;
    data(&reply);
    let csv = download(&harness, harness.principal(Who::Admin), &seeded.source)
        .await
        .expect("the passwords");
    assert_eq!(passwords(&csv).len(), 2);
    let line = |start: &str| {
        csv.split_terminator("\r\n")
            .find(|line| line.starts_with(start))
            .unwrap_or_else(|| panic!("no line {start} in {csv}"))
            .to_owned()
    };
    let link = line("login,\"'=HYPERLINK(\"\"http://example.org\"\",\"\"x\"\")\",'@SUM(1+1),");
    let sum = line("login,\"'-2+3,4\",'+cmd,");
    assert_eq!(link.matches(',').count(), 4, "{link}");
    assert_eq!(sum.matches(',').count(), 4, "{sum}");
    harness.finish().await;
}

#[tokio::test]
async fn deleting_the_source_deletes_its_secrets() {
    let harness = boot().await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0, 1]).await;
    assert_eq!(count(&harness).await, json!(2));
    let deleted = harness
        .call(
            Who::Admin,
            "import.source.delete",
            json!({ "ids": [seeded.source] }),
        )
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert_eq!(count(&harness).await, json!(0));
    harness.finish().await;
}

#[tokio::test]
async fn an_issued_password_passes_the_policy_of_auth_password_set() {
    let harness = Harness::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_system::settings::MODULE)
        .module(&keel_import::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&keel_system::cron::MODULE)
        .module(&PROBE)
        .boot()
        .await;
    let seeded = seeded(&harness).await;
    issue(&harness, &seeded, &[0]).await;
    let csv = download(&harness, harness.principal(Who::Admin), &seeded.source)
        .await
        .expect("the password");
    let password = passwords(&csv).remove(0);
    let reply = harness
        .call(
            Who::Admin,
            "auth.password.set",
            json!({ "principal": harness.principal(Who::A1).id, "password": password }),
        )
        .await;
    data(&reply);
    let short = harness
        .call(
            Who::Admin,
            "auth.password.set",
            json!({ "principal": harness.principal(Who::A1).id, "password": &password[..11] }),
        )
        .await;
    assert_eq!(refusal(&short).0, "auth.error.password_short");
    harness.finish().await;
}
