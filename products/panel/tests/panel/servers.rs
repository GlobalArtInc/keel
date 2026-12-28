use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::sdk::serde_json;
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};
use tracing_subscriber::fmt::MakeWriter;

use crate::remote::execute;
use crate::support::{
    Site, composed, create, data, eventually, panel, rows, run_job, state_becomes,
};

const LIST: &str = "hosting.database.server.list";
const GET: &str = "hosting.database.server.get";
const CREATE: &str = "hosting.database.server.create";
const EDIT: &str = "hosting.database.server.edit";
const CHECK: &str = "hosting.database.server.check";
const DELETE: &str = "hosting.database.server.delete";
const OPTIONS: &str = "hosting.database.server.options";
const POLL_JOB: &str = "notify.problems.poll";
const OPEN_DOWN: &str = "SELECT subject || ' ' || severity || ' ' || (params_json->>'name') FROM notify_problem WHERE key = 'hosting.database.server.down' AND open";
const WAITING: &str = "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
const MIGRATION: &str = "1798156800000";
const DOWN_SQL: &str = include_str!(
    "../../crates/hosting-db/migrations/1798156800000-add-hosting-database-server.down.sql"
);
const COUNT_MIGRATION: &str = "1798333200000";
const COUNT_DOWN_SQL: &str = include_str!(
    "../../crates/hosting-db/migrations/1798333200000-add-hosting-database-server-unassigned-count.down.sql"
);
const BEHIND_MIGRATION: &str = "1798336800000";
const BEHIND_DOWN_SQL: &str = include_str!(
    "../../crates/hosting-db/migrations/1798336800000-add-hosting-database-user-behind.down.sql"
);

const CLUSTER_MIGRATION: &str = "1798347600000";
const CLUSTER_DOWN_SQL: &str = include_str!(
    "../../crates/hosting-db/migrations/1798347600000-add-hosting-database-server-cluster.down.sql"
);

struct Target {
    host: String,
    port: u16,
    login: String,
    password: String,
}

fn target(variable: &str) -> Option<Target> {
    let url = std::env::var(variable).ok()?;
    let (_, rest) = url.split_once("://")?;
    let (credentials, rest) = rest.rsplit_once('@')?;
    let (login, password) = credentials.split_once(':')?;
    let address = rest.split('/').next()?;
    let (host, port) = address.rsplit_once(':')?;
    Some(Target {
        host: host.to_owned(),
        port: port.parse().ok()?,
        login: login.to_owned(),
        password: password.to_owned(),
    })
}

fn postgres() -> Target {
    target("KEEL_TEST_DATABASE_URL").expect("KEEL_TEST_DATABASE_URL names the test PostgreSQL")
}

struct Role {
    name: String,
    password: String,
}

async fn role(harness: &Harness) -> Role {
    let suffix = Id::generate().to_string().to_ascii_lowercase();
    let role = Role {
        name: format!("keel7a_{suffix}"),
        password: format!("Pw7a{suffix}Zx"),
    };
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            format!(
                "CREATE ROLE \"{}\" LOGIN CREATEDB CREATEROLE PASSWORD '{}'",
                role.name, role.password
            ),
        ))
        .await
        .expect("a login for the panel on the test server");
    role
}

async fn alter(harness: &Harness, role: &Role, change: &str) {
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            format!("ALTER ROLE \"{}\" {change}", role.name),
        ))
        .await
        .expect("the login is altered");
}

async fn drop_role(harness: &Harness, role: &Role) {
    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            format!("DROP ROLE IF EXISTS \"{}\"", role.name),
        ))
        .await
        .expect("the login is dropped");
}

fn on_postgres(name: &str, host: &str, role: &Role) -> Value {
    let server = postgres();
    json!({
        "name": name,
        "kind": "postgresql",
        "host": host,
        "port": server.port,
        "login": role.name,
        "password": role.password,
        "maintenanceDb": "postgres",
        "tls": "off",
    })
}

fn id_of(reply: &Reply) -> String {
    data(reply)["id"].as_str().expect("an id").to_owned()
}

fn refused(reply: &Reply) -> (ErrorCode, String, Option<String>) {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("a refusal was expected, got {:?}", reply.data()));
    match error.fields.first() {
        Some(field) => (
            error.code,
            field.key.clone().unwrap_or_default(),
            Some(field.path.clone()),
        ),
        None => (error.code, error.key.clone(), None),
    }
}

fn text_of(reply: &Reply) -> String {
    match (reply.data(), reply.error()) {
        (Some(data), _) => data.to_string(),
        (None, Some(error)) => serde_json::to_string(error).expect("the error as text"),
        (None, None) => String::new(),
    }
}

struct Listener {
    port: u16,
    accepted: Arc<AtomicUsize>,
}

async fn listener() -> Listener {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a local listener");
    let port = socket.local_addr().expect("its address").port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((stream, _)) = socket.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    Listener { port, accepted }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

pub(crate) async fn tables_holding(harness: &Harness, secret: &str) -> Vec<String> {
    let tables = rows(
        harness,
        "SELECT schemaname || '.' || tablename FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1",
    )
    .await;
    let mut holding = Vec::new();
    for table in tables {
        let (schema, name) = table.split_once('.').expect("a qualified table");
        let found = harness
            .db()
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                format!("SELECT count(*) AS n FROM \"{schema}\".\"{name}\" t WHERE strpos(t::text, $1) > 0"),
                [secret.into()],
            ))
            .await
            .expect("a table is searched")
            .expect("a count");
        let count: i64 = found.try_get("", "n").expect("the count");
        if count > 0 {
            holding.push(table);
        }
    }
    holding
}

#[tokio::test]
async fn a_reseller_and_a_user_reach_no_server_function_and_no_network() {
    let site = Site::new();
    let harness = panel(&site).await;
    let listener = listener().await;
    let probe = json!({
        "name": "inside",
        "kind": "postgresql",
        "host": "127.0.0.1",
        "port": listener.port,
        "login": "scout",
        "password": "scout-password",
        "tls": "off",
    });
    let mut edited = probe.clone();
    edited["id"] = json!("local");
    let calls = [
        (LIST, json!({})),
        (GET, json!({ "id": "local" })),
        (CREATE, probe.clone()),
        (EDIT, edited),
        (CHECK, json!({ "id": "local" })),
        (DELETE, json!({ "ids": ["local"] })),
    ];
    for who in [Who::Reseller, Who::A1] {
        for (function, params) in &calls {
            let reply = harness.call(who, function, params.clone()).await;
            assert_eq!(
                refused(&reply),
                (ErrorCode::Forbidden, "keel.error.level".to_owned(), None),
                "{function} by {who:?}"
            );
        }
        let offered = harness.call(who, OPTIONS, json!({ "limit": 10 })).await;
        let ids: Vec<&str> = data(&offered)["data"]
            .as_array()
            .expect("the choices")
            .iter()
            .map(|choice| choice["value"].as_str().expect("an id"))
            .collect();
        assert_eq!(ids, ["local"], "{who:?}");
    }
    assert_eq!(listener.accepted.load(Ordering::SeqCst), 0);

    let reply = harness.call(Who::Admin, CREATE, probe).await;
    assert_eq!(refused(&reply).2.as_deref(), Some("host"));
    assert!(listener.accepted.load(Ordering::SeqCst) > 0);
    assert_eq!(
        rows(&harness, "SELECT id FROM hosting_database_server").await,
        ["local"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_password_of_the_panel_login_reaches_nothing_but_its_server() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    tracing::warn!(probe = "servers", "the capture of this test is live");
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let role = role(&harness).await;
    let wrong = format!("Wrong{}Pw", Id::generate());
    let mut replies = Vec::new();

    let created = harness
        .call(
            Who::Admin,
            CREATE,
            on_postgres("main-postgres", "127.0.0.1", &role),
        )
        .await;
    let id = id_of(&created);
    assert_eq!(data(&created)["state"], "connected");
    assert_eq!(data(&created)["identified"], true);
    replies.push(created);
    let mut renamed = on_postgres("main-pg", "127.0.0.1", &role);
    renamed["id"] = json!(id);
    renamed["password"] = json!("");
    let edited = harness.call(Who::Admin, EDIT, renamed).await;
    assert_eq!(data(&edited)["name"], "main-pg");
    replies.push(edited);
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(data(&checked)["state"], "connected");
    replies.push(checked);
    replies.push(harness.call(Who::Admin, GET, json!({ "id": id })).await);
    let listed = harness.call(Who::Admin, LIST, json!({})).await;
    let notes = data(&listed)["notes"].to_string();
    assert!(
        notes.contains("keeps the data of the panel itself"),
        "{notes}"
    );
    assert!(notes.contains("TLS is off"), "{notes}");
    replies.push(listed);
    let mut mistyped = on_postgres("mistyped", "127.0.0.1", &role);
    mistyped["password"] = json!(wrong);
    let failed = harness.call(Who::Admin, CREATE, mistyped).await;
    assert_eq!(refused(&failed).2.as_deref(), Some("password"));
    replies.push(failed);
    let mut moved = on_postgres("main-pg", "localhost", &role);
    moved["id"] = json!(id);
    moved["password"] = json!(null);
    let moving = harness.call(Who::Admin, EDIT, moved).await;
    assert_eq!(refused(&moving).2.as_deref(), Some("password"));
    replies.push(moving);

    eventually("the audit trail of the server calls", async || {
        rows(
            &harness,
            "SELECT count(*)::text FROM audit_call WHERE function LIKE 'hosting.database.server.%'",
        )
        .await
            == ["5"]
    })
    .await;
    let sealed = rows(
        &harness,
        &format!("SELECT password_enc FROM hosting_database_server WHERE id = '{id}'"),
    )
    .await;
    assert_eq!(sealed.len(), 1);
    assert!(!sealed[0].is_empty());
    let logs = captured.text();
    assert!(
        logs.contains("the capture of this test is live"),
        "the log is captured"
    );
    for secret in [&role.password, &wrong] {
        for reply in &replies {
            assert!(
                !text_of(reply).contains(secret.as_str()),
                "{}",
                text_of(reply)
            );
        }
        assert_eq!(tables_holding(&harness, secret).await, Vec::<String>::new());
        assert!(!logs.contains(secret.as_str()), "the log holds a password");
    }
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_changed_address_port_login_or_encryption_without_the_password_reaches_no_server() {
    let site = Site::new();
    let harness = panel(&site).await;
    let role = role(&harness).await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            on_postgres("main-postgres", "127.0.0.1", &role),
        )
        .await;
    let id = id_of(&created);
    let listener = listener().await;
    let kept = |field: &str, value: Value| {
        let mut params = on_postgres("main-postgres", "127.0.0.1", &role);
        params["id"] = json!(id);
        params.as_object_mut().expect("params").remove("password");
        params[field] = value;
        params
    };
    let changes = [
        ("port", json!(listener.port)),
        ("host", json!("localhost")),
        ("login", json!("postgres")),
        ("tls", json!("verify")),
    ];
    for (what, value) in changes {
        let reply = harness.call(Who::Admin, EDIT, kept(what, value)).await;
        assert_eq!(
            refused(&reply),
            (
                ErrorCode::Validation,
                "hosting.database.server.error.retype".to_owned(),
                Some("password".to_owned())
            ),
            "{what}"
        );
    }
    let silent = |field: &str, value: Value| {
        let mut params = kept(field, value);
        let fields = params.as_object_mut().expect("params");
        fields.remove("port");
        fields.remove("tls");
        params
    };
    let moved = silent("host", json!("localhost"));
    let reply = harness.call(Who::Admin, EDIT, moved).await;
    assert_eq!(refused(&reply).1, "hosting.database.server.error.retype");
    assert_eq!(listener.accepted.load(Ordering::SeqCst), 0);
    let renamed = harness
        .call(Who::Admin, EDIT, silent("name", json!("renamed")))
        .await;
    assert_eq!(data(&renamed)["name"], "renamed");
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT host || ':' || port || ' ' || login || ' ' || tls FROM hosting_database_server WHERE id = '{id}'"),
        )
        .await,
        [format!("127.0.0.1:{} {} off", postgres().port, role.name)]
    );
    let mut moved = silent("host", json!("localhost"));
    moved["password"] = json!(role.password);
    let reply = harness.call(Who::Admin, EDIT, moved.clone()).await;
    assert_eq!(refused(&reply).2.as_deref(), Some("tls"));
    moved["tls"] = json!("off");
    let reply = harness.call(Who::Admin, EDIT, moved).await;
    let saved = data(&reply);
    assert_eq!(
        json!([saved["host"], saved["tls"]]),
        json!(["localhost", "off"])
    );
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_of_a_server_keeps_the_database_it_signs_in_to_and_null_is_the_usual_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let role = role(&harness).await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            on_postgres("main-postgres", "127.0.0.1", &role),
        )
        .await;
    let id = id_of(&created);
    let nowhere = format!("nowhere_{}", role.name);
    execute(
        &harness,
        &format!(
            "UPDATE hosting_database_server SET maintenance_db = '{nowhere}' WHERE id = '{id}'"
        ),
    )
    .await;
    let mut silent = on_postgres("renamed", "127.0.0.1", &role);
    silent["id"] = json!(id);
    let fields = silent.as_object_mut().expect("params");
    fields.remove("maintenanceDb");
    let reply = harness.call(Who::Admin, EDIT, silent.clone()).await;
    assert_eq!(refused(&reply).2.as_deref(), Some("maintenanceDb"));
    silent["maintenanceDb"] = Value::Null;
    let reply = harness.call(Who::Admin, EDIT, silent.clone()).await;
    assert_eq!(data(&reply)["maintenanceDb"], "postgres");
    let fields = silent.as_object_mut().expect("params");
    fields.remove("maintenanceDb");
    let reply = harness.call(Who::Admin, EDIT, silent).await;
    assert_eq!(data(&reply)["maintenanceDb"], "postgres");
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn two_administrators_adding_one_server_or_one_name_at_once_get_one_row() {
    let site = Site::new();
    let harness = panel(&site).await;
    let role = role(&harness).await;
    let (first, second) = tokio::join!(
        harness.call(Who::Admin, CREATE, on_postgres("alpha", "127.0.0.1", &role)),
        harness.call(Who::Admin, CREATE, on_postgres("beta", "localhost", &role)),
    );
    let (kept, lost) = match (first.data(), second.data()) {
        (Some(_), None) => (first, second),
        (None, Some(_)) => (second, first),
        _ => panic!("one server is kept: {first:?} {second:?}"),
    };
    let winner = data(&kept)["name"].as_str().expect("a name").to_owned();
    assert_eq!(
        refused(&lost),
        (
            ErrorCode::Validation,
            "hosting.database.server.error.same".to_owned(),
            Some("host".to_owned())
        )
    );
    assert_eq!(
        lost.error().expect("the refusal").fields[0].params["existing"],
        json!(winner)
    );
    let deleted = harness
        .call(Who::Admin, DELETE, json!({ "ids": [id_of(&kept)] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);

    let (first, second) = tokio::join!(
        harness.call(Who::Admin, CREATE, on_postgres("twin", "127.0.0.1", &role)),
        harness.call(Who::Admin, CREATE, on_postgres("twin", "localhost", &role)),
    );
    let lost = match (first.data(), second.data()) {
        (Some(_), None) => second,
        (None, Some(_)) => first,
        _ => panic!("one server is kept: {first:?} {second:?}"),
    };
    assert_eq!(
        refused(&lost),
        (
            ErrorCode::Validation,
            "hosting.database.server.error.exists".to_owned(),
            Some("name".to_owned())
        )
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT name FROM hosting_database_server ORDER BY name"
        )
        .await,
        ["This server", "twin"]
    );
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn deleting_a_server_waits_for_a_database_being_created_there_and_counts_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let role = role(&harness).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let server = id_of(
        &harness
            .call(
                Who::Admin,
                CREATE,
                on_postgres("main-postgres", "127.0.0.1", &role),
            )
            .await,
    );
    let local = harness
        .call(Who::Admin, DELETE, json!({ "ids": ["local"] }))
        .await;
    assert_eq!(
        refused(&local),
        (
            ErrorCode::Forbidden,
            "hosting.database.server.error.local".to_owned(),
            None
        )
    );
    let insert = format!(
        "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, state, created_at, updated_at) VALUES ('{}', '{}', '{alice}', '{server}', 'hp_alice_remote', 'pending', now(), now())",
        Id::generate(),
        harness.fixtures().accounts.a1,
    );
    for commits in [true, false] {
        let creating = harness.db().begin().await.expect("a transaction");
        creating
            .execute(Statement::from_string(DbBackend::Postgres, insert.clone()))
            .await
            .expect("a database row being created");
        let deleting = harness.call(Who::Admin, DELETE, json!({ "ids": [server] }));
        tokio::pin!(deleting);
        let blocked = eventually("the deletion waits for the row being created", async || {
            rows(&harness, WAITING).await != ["0"]
        });
        tokio::select! {
            reply = &mut deleting => panic!("the deletion did not wait: {reply:?}"),
            () = blocked => {}
        }
        if commits {
            creating.commit().await.expect("the row is committed");
            let reply = deleting.await;
            assert_eq!(
                refused(&reply).1,
                "hosting.database.server.error.in_use",
                "{reply:?}"
            );
            assert_eq!(reply.error().expect("a refusal").params["databases"], 1);
            harness
                .db()
                .execute(Statement::from_string(
                    DbBackend::Postgres,
                    "DELETE FROM hosting_database WHERE name = 'hp_alice_remote'",
                ))
                .await
                .expect("the row is gone");
        } else {
            creating.rollback().await.expect("the row is rolled back");
            let reply = deleting.await;
            assert_eq!(data(&reply)["deleted"], 1);
        }
    }
    assert_eq!(
        rows(&harness, "SELECT id FROM hosting_database_server").await,
        ["local"]
    );
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_server_that_stops_answering_gets_an_error_and_a_problem_that_clears_itself() {
    let site = Site::new();
    let harness = panel(&site).await;
    let role = role(&harness).await;
    let server = id_of(
        &harness
            .call(
                Who::Admin,
                CREATE,
                on_postgres("main-postgres", "127.0.0.1", &role),
            )
            .await,
    );
    let local = harness
        .call(Who::Admin, CHECK, json!({ "id": "local" }))
        .await;
    assert_eq!(refused(&local).1, "hosting.database.server.error.local");
    alter(&harness, &role, "NOLOGIN").await;
    let failed = harness
        .call(Who::Admin, CHECK, json!({ "id": server }))
        .await;
    assert_eq!(data(&failed)["state"], "error");
    assert!(
        data(&failed)["error"]
            .as_str()
            .is_some_and(|key| key.starts_with("dbclient.error.")),
        "{failed:?}"
    );
    run_job(&harness, POLL_JOB).await;
    assert_eq!(
        rows(&harness, OPEN_DOWN).await,
        [format!("{server} critical main-postgres")]
    );
    alter(&harness, &role, "LOGIN").await;
    let answered = harness
        .call(Who::Admin, CHECK, json!({ "id": server }))
        .await;
    assert_eq!(data(&answered)["state"], "connected");
    assert_eq!(data(&answered)["error"], Value::Null);
    run_job(&harness, POLL_JOB).await;
    assert_eq!(rows(&harness, OPEN_DOWN).await, Vec::<String>::new());
    drop_role(&harness, &role).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_check_result_given_by_the_caller_is_refused() {
    let site = Site::new();
    let harness = panel(&site).await;
    let mut forged = json!({
        "name": "forged",
        "kind": "postgresql",
        "host": "127.0.0.1",
        "login": "nobody",
        "password": "nothing",
        "tls": "off",
    });
    forged["checked"] = json!({
        "place": "",
        "version": "PostgreSQL 17.12",
        "identity": null,
        "superuser": false,
        "rightsMissing": [],
        "publicSchemaOpen": false,
    });
    let reply = harness.call(Who::Admin, CREATE, forged).await;
    assert_eq!(refused(&reply).0, ErrorCode::Validation);
    let reply = harness
        .call(
            Who::Admin,
            CHECK,
            json!({ "id": "local", "probed": { "seen": "2026-12-24T00:00:00Z" } }),
        )
        .await;
    assert_eq!(refused(&reply).0, ErrorCode::Validation);
    assert_eq!(
        rows(
            &harness,
            "SELECT id || ' ' || state FROM hosting_database_server"
        )
        .await,
        ["local connected"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_mariadb_server_shows_what_its_check_found() {
    let Some(server) = target("KEEL_TEST_MARIADB_URL") else {
        eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB server test is skipped");
        return;
    };
    let site = Site::new();
    let harness = panel(&site).await;
    let created = harness
        .call(
            Who::Admin,
            CREATE,
            json!({
                "name": "mariadb-1",
                "kind": "mariadb",
                "host": server.host,
                "port": server.port,
                "login": server.login,
                "password": server.password,
                "tls": "off",
            }),
        )
        .await;
    let id = id_of(&created);
    let version = data(&created)["version"].as_str().expect("a version");
    assert!(version.starts_with("MariaDB "), "{version}");
    assert_eq!(data(&created)["identified"], true);
    assert_eq!(data(&created)["maintenanceDb"], Value::Null);
    let checked = harness.call(Who::Admin, CHECK, json!({ "id": id })).await;
    assert_eq!(data(&checked)["state"], "connected");
    let listed = harness.call(Who::Admin, LIST, json!({})).await;
    let mut rows_of: Vec<String> = data(&listed)["data"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| {
            format!(
                "{} {} {} {} {}",
                row["name"].as_str().expect("a name"),
                row["kind"].as_str().expect("a kind"),
                row["encryption"].as_str().expect("an encryption"),
                row["notice"].as_str().unwrap_or("-"),
                row["databases"]
            )
        })
        .collect();
    rows_of.sort();
    assert_eq!(
        rows_of,
        [
            "MariaDB on this server mariadb agent - 0".to_owned(),
            format!("mariadb-1 mariadb off {} 0", notice_of(&server)),
        ]
    );
    let again = harness
        .call(
            Who::Admin,
            CREATE,
            json!({
                "name": "mariadb-2",
                "kind": "mariadb",
                "host": "localhost",
                "port": server.port,
                "login": server.login,
                "password": server.password,
                "tls": "off",
            }),
        )
        .await;
    assert_eq!(refused(&again).1, "hosting.database.server.error.same");
    harness.finish().await;
}

fn notice_of(server: &Target) -> &'static str {
    if server.login == "root" {
        "superuser"
    } else {
        "-"
    }
}

#[tokio::test]
async fn the_migration_keeps_every_row_at_the_local_server_and_the_previous_binary_still_writes() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let account = harness.fixtures().accounts.a1;
    let previous = |table: &str, name: &str| {
        format!(
            "INSERT INTO {table} (id, account_id, user_id, name, state, on_host, created_at, updated_at) VALUES ('{}', '{account}', '{alice}', '{name}', 'active', true, now(), now())",
            Id::generate()
        )
    };
    let run = async |sql: &str| {
        harness
            .db()
            .execute(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
            .await
    };
    for sql in [CLUSTER_DOWN_SQL, BEHIND_DOWN_SQL, COUNT_DOWN_SQL, DOWN_SQL] {
        harness
            .db()
            .execute_unprepared(sql)
            .await
            .expect("the schema of the previous version");
    }
    for table in [
        "keel_migration_hosting_database",
        "keel_migration_hosting_database_checksum",
    ] {
        let forgotten = run(&format!(
            "DELETE FROM {table} WHERE name LIKE '%{MIGRATION}' OR name LIKE '%{COUNT_MIGRATION}' OR name LIKE '%{BEHIND_MIGRATION}' OR name LIKE '%{CLUSTER_MIGRATION}'"
        ))
        .await
        .expect("the ledger of the previous version");
        assert_eq!(forgotten.rows_affected(), 4, "{table}");
    }
    run(&previous("hosting_database", "hp_alice_wp"))
        .await
        .expect("a database of the previous version");
    run(&previous("hosting_database_user", "hp_alice_app"))
        .await
        .expect("a login of the previous version");
    run("INSERT INTO hosting_database_grant (database_user_id, database_id) SELECT u.id, d.id FROM hosting_database_user u, hosting_database d")
        .await
        .expect("a grant of the previous version");
    let database = harness.stop().await;

    let harness = composed(&site).database(database).boot().await;
    assert_eq!(
        rows(
            &harness,
            "SELECT id || ' ' || name || ' ' || kind || ' ' || via || ' ' || state FROM hosting_database_server"
        )
        .await,
        ["local This server mariadb agent connected"]
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || server_id || ' ' || origin FROM hosting_database"
        )
        .await,
        ["hp_alice_wp local created"]
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || server_id || ' ' || hosts::text || ' ' || origin FROM hosting_database_user"
        )
        .await,
        ["hp_alice_app local {localhost} created"]
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT can_read::text || ' ' || can_write::text || ' ' || can_change::text FROM hosting_database_grant"
        )
        .await,
        ["true true true"]
    );
    let run = async |sql: &str| {
        harness
            .db()
            .execute(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
            .await
    };
    run(&previous("hosting_database", "hp_alice_blog"))
        .await
        .expect("the previous binary still adds a database");
    assert!(
        run(&previous("hosting_database", "hp_alice_wp"))
            .await
            .is_err(),
        "a name stays unique across the panel for the previous binary"
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || server_id FROM hosting_database ORDER BY name"
        )
        .await,
        ["hp_alice_blog local", "hp_alice_wp local"]
    );
    let listed = harness
        .call(Who::A1, "hosting.database.list", json!({}))
        .await;
    assert_eq!(data(&listed)["total"], 2);
    harness.finish().await;
}
