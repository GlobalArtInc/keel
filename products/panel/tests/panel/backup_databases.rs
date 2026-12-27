use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel::types::{ErrorCode, TaskState};
use keel_testkit::{Harness, Who, tokio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::backup::{SCHEDULED_JOB, panel_of};
use crate::backup_rules::{CONNECTED, STORAGE, arrived, instant, refused, started};
use crate::components::REMOTE;
use crate::db_network::{made, state_of};
use crate::db_remote::ready;
use crate::publish::account_deleted;
use crate::remote::{Remote, clean, execute, execute_inside};
use crate::support::{Site, composed, data, eventually, rows, run_job};

const LIST: &str = "hosting.backup.database.list";
const RUN: &str = "hosting.backup.database.run";
const DELETE: &str = "hosting.backup.database.delete";
const PREVIEW: &str = "hosting.backup.database.delete.preview";
const DOWNLOAD: &str = "hosting.backup.database.download";
const SERVER: &str = "remote";
const DUMP: &str = "PGDMP";
const KEPT: &str =
    "SELECT id || ' ' || local::text FROM hosting_backup_database ORDER BY database, created_at";
const COPIES: &str =
    "SELECT source_id || ' ' || state FROM backup_copy ORDER BY label, created_at, source_id";
const STATES: &str = "SELECT id || ' ' || state || ' ' || coalesce(split_part(error, ' ', 1), '-') FROM hosting_backup_database ORDER BY created_at";
const LEFT: &str = "SELECT source_id || ' ' || (account_id IS NULL)::text || ' ' || coalesce(to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), '-') FROM backup_copy ORDER BY created_at, source_id";
const OUTCOMES: &str = "SELECT state || ' ' || coalesce(error, '-') FROM hosting_backup_database WHERE state <> 'running' ORDER BY database";
const UNDER_WAY: &str = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.database.take' AND state IN ('queued', 'running')";
const SAID: &str = "SELECT t::text FROM hosting_backup_database t UNION ALL SELECT t::text FROM task_job t UNION ALL SELECT t::text FROM task_step t UNION ALL SELECT t::text FROM backup_copy t UNION ALL SELECT t::text FROM keel_outbox t";

fn dumps(harness: &Harness) -> PathBuf {
    harness.data_dir().join("backups/databases")
}

fn files(harness: &Harness) -> BTreeSet<String> {
    fs::read_dir(dumps(harness))
        .into_iter()
        .flatten()
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect()
}

fn files_of(ids: &[&String]) -> BTreeSet<String> {
    ids.iter().map(|id| format!("{id}.dump")).collect()
}

async fn ruled(harness: &Harness, server: &str, local: u32, remote: u32) {
    execute(harness, &format!("INSERT INTO hosting_backup_rule (id, scope, server_id, enabled, schedule, keep_local, keep_remote, storage_id, next_at, created_at, updated_at) VALUES ('{}', 'databases', '{server}', true, '0 3 * * *', {local}, {remote}, '{STORAGE}', '9999-01-01', now(), now())", Id::generate())).await;
}

async fn kept(harness: &Harness, server: &str, database: &str, hour: u32, state: &str) -> String {
    let id = Id::generate().to_string();
    fs::create_dir_all(dumps(harness)).expect("the directory");
    fs::write(dumps(harness).join(format!("{id}.dump")), DUMP).expect("a dump");
    let digest = "a".repeat(64);
    let made = if state == "active" {
        format!("5, '{digest}', 17")
    } else {
        "NULL, NULL, NULL".to_owned()
    };
    execute(harness, &format!("INSERT INTO hosting_backup_database (id, server_id, server_name, database, file, state, bytes, digest, major, storage_id, keep_remote, created_at) VALUES ('{id}', '{server}', 'Remote', '{database}', '{id}.dump', '{state}', {made}, (SELECT id FROM backup_storage), 5, '2026-09-26T0{hour}:00:00Z')")).await;
    id
}

async fn copied(harness: &Harness, remote: &Remote, names: &[&String]) -> Vec<String> {
    let wanted = json!({ "server": remote.server, "databases": names });
    let reply = harness.call(Who::Admin, RUN, wanted).await;
    assert_eq!(data(&reply)["started"], names.len());
    eventually("the copies of the databases end", async || {
        rows(harness, UNDER_WAY).await == ["0"]
    })
    .await;
    rows(harness, OUTCOMES).await
}

async fn nothing_says(harness: &Harness, password: &str) {
    for said in rows(harness, SAID).await {
        assert!(!said.contains(password), "{said}");
    }
}

#[tokio::test]
async fn what_a_stop_cut_short_is_cleared_at_the_start_and_every_hour() {
    let site = Site::new();
    let place = site.path("data");
    fs::create_dir(&place).expect("the data directory");
    let at = Some(instant("2026-09-26T02:30:00Z"));
    let harness = panel_of(&site, composed(&site).data_dir(&place), at).await;
    let whole = kept(&harness, SERVER, "shop", 0, "active").await;
    let cut = kept(&harness, SERVER, "shop", 1, "running").await;
    fs::write(dumps(&harness).join("notes.txt"), "x").expect("a file of somebody else");
    let unknown = format!("{}.dump", Id::generate());
    fs::write(dumps(&harness).join(&unknown), DUMP).expect("a file without a row");
    let draft = |harness: &Harness, id: &str| {
        fs::write(dumps(harness).join(format!("{id}.part")), DUMP).expect("a draft");
    };
    draft(&harness, &cut);
    draft(&harness, &Id::generate().to_string());
    let database = harness.stop().await;

    let base = composed(&site).data_dir(&place).database(database);
    let harness = panel_of(&site, base, at).await;
    let mut left = files_of(&[&whole, &cut]);
    left.extend(["notes.txt".to_owned(), unknown]);
    assert_eq!(files(&harness), left);
    let interrupted = "hosting.backup.error.interrupted";
    let mut states = vec![
        format!("{whole} active -"),
        format!("{cut} error {interrupted}"),
    ];
    assert_eq!(rows(&harness, STATES).await, states);

    let later = kept(&harness, SERVER, "shop", 2, "running").await;
    draft(&harness, &later);
    left.extend(files_of(&[&later]));
    run_job(&harness, SCHEDULED_JOB).await;
    states.push(format!("{later} error {interrupted}"));
    assert_eq!(rows(&harness, STATES).await, states);
    assert_eq!(files(&harness), left);
    harness.finish().await;
}

#[tokio::test]
async fn copies_are_counted_apart_on_the_server_and_in_the_storage() {
    let site = Site::new();
    let harness = started(&site).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, SERVER, 1, 2).await;
    let blog = kept(&harness, SERVER, "blog", 0, "active").await;
    let before = kept(&harness, SERVER, "shop", 0, "active").await;
    execute(
        &harness,
        "UPDATE hosting_backup_database SET database_id = 'before' WHERE database = 'shop'",
    )
    .await;
    let one = kept(&harness, SERVER, "shop", 0, "active").await;
    let two = kept(&harness, SERVER, "shop", 1, "active").await;
    let three = kept(&harness, SERVER, "shop", 2, "active").await;
    execute(
        &harness,
        "UPDATE hosting_backup_database SET keep_remote = 2, database_id = CASE database WHEN 'shop' THEN coalesce(database_id, 'after') END",
    )
    .await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(
        files(&harness),
        files_of(&[&blog, &before, &one, &two, &three])
    );
    for id in [&blog, &before, &one, &two, &three] {
        arrived(&harness, id).await;
    }

    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(files(&harness), files_of(&[&blog, &before, &three]));
    assert_eq!(
        rows(&harness, KEPT).await,
        [
            format!("{blog} true"),
            format!("{before} true"),
            format!("{two} false"),
            format!("{three} true")
        ]
    );
    let stored: BTreeSet<String> = rows(&harness, COPIES).await.into_iter().collect();
    let expected = [
        format!("{blog} stored"),
        format!("{before} stored"),
        format!("{one} deleting"),
        format!("{two} stored"),
        format!("{three} stored"),
    ];
    assert_eq!(stored, expected.into_iter().collect());

    let ids = json!({ "ids": [STORAGE] });
    let gone = harness.call(Who::Admin, "backup.storage.delete", ids).await;
    assert_eq!(data(&gone)["deleted"], 1);
    let rule = "SELECT keep_local::text || ' ' || keep_remote::text || ' ' || coalesce(storage_id, '-') FROM hosting_backup_rule";
    assert_eq!(rows(&harness, rule).await, ["1 0 -"]);
    run_job(&harness, SCHEDULED_JOB).await;
    let named = "SELECT id FROM hosting_backup_database WHERE storage_id IS NOT NULL";
    assert!(rows(&harness, named).await.is_empty());
    assert_eq!(files(&harness), files_of(&[&blog, &before, &three]));
    harness.finish().await;
}

#[tokio::test]
async fn a_copy_is_deleted_here_or_everywhere_and_only_by_an_administrator() {
    let site = Site::new();
    let harness = started(&site).await;
    execute(&harness, REMOTE).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, SERVER, 5, 5).await;
    let one = kept(&harness, SERVER, "shop", 0, "active").await;
    let two = kept(&harness, SERVER, "shop", 1, "active").await;
    run_job(&harness, SCHEDULED_JOB).await;
    arrived(&harness, &one).await;
    let chosen = json!({ "ids": [one, two] });

    for who in [Who::Reseller, Who::A1] {
        for (function, params) in [
            (LIST, json!({})),
            (
                RUN,
                json!({ "server": Id::generate(), "databases": ["shop"] }),
            ),
            (PREVIEW, chosen.clone()),
            (DELETE, chosen.clone()),
            (DOWNLOAD, json!({ "id": one })),
        ] {
            let (code, _) = refused(&harness, who, function, params).await;
            assert_eq!(code, ErrorCode::Forbidden, "{function}");
        }
    }

    let listed = harness.call(Who::Admin, LIST, json!({})).await;
    let newest = &data(&listed)["data"][0];
    assert_eq!(newest["id"], json!(two));
    assert_eq!(newest["available"], true);
    for hidden in ["file", "digest", "error", "unsent"] {
        assert!(newest.get(hidden).is_none(), "{newest}");
    }
    let preview = harness.call(Who::Admin, PREVIEW, chosen.clone()).await;
    let items = data(&preview)["items"].as_array().expect("the copies");
    assert_eq!(items.len(), 2);
    let named = items[0].as_str().expect("a copy");
    assert!(named.starts_with("shop (Remote), "), "{named}");

    let deleted = harness.call(Who::Admin, DELETE, chosen).await;
    assert_eq!(data(&deleted)["deleted"], 2);
    eventually("both files leave the server", async || {
        files(&harness).is_empty()
    })
    .await;
    assert_eq!(rows(&harness, KEPT).await, [format!("{one} false")]);
    assert_eq!(rows(&harness, COPIES).await, [format!("{one} stored")]);

    let pick = json!({ "ids": [one] });
    let refusal = refused(&harness, Who::Admin, DELETE, pick).await;
    let only_there = "hosting.backup.database.error.only_there".to_owned();
    assert_eq!(refusal, (ErrorCode::Conflict, only_there));
    let everywhere = json!({ "ids": [one], "everywhere": true });
    let deleted = harness.call(Who::Admin, DELETE, everywhere).await;
    assert_eq!(data(&deleted)["deleted"], 1);
    assert!(rows(&harness, KEPT).await.is_empty());
    assert_eq!(rows(&harness, COPIES).await, [format!("{one} deleting")]);
    harness.finish().await;
}

#[tokio::test]
async fn copies_outlive_their_database_their_account_and_their_server() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    execute(&harness, CONNECTED).await;
    ruled(&harness, server, 5, 5).await;
    let (name, live) = (remote.name("shop"), remote.name("live"));
    let shop = json!({ "name": name, "server": server });
    let shop = made(&harness, Who::A1, "hosting.database.create", shop).await;
    state_of(&harness, "hosting_database", &shop, "active").await;
    execute(&harness, &format!("CREATE DATABASE \"{live}\"")).await;
    let one = kept(&harness, server, &name, 0, "active").await;
    let two = kept(&harness, server, &name, 1, "active").await;
    let other = kept(&harness, server, "blog", 2, "active").await;
    let released = kept(&harness, server, &live, 3, "active").await;
    let account = harness.fixtures().accounts.a1;
    execute(&harness, &format!("UPDATE hosting_backup_database SET account_id = '{account}', database_id = CASE database WHEN '{name}' THEN '{shop}' WHEN '{live}' THEN 'released' END")).await;
    run_job(&harness, SCHEDULED_JOB).await;
    for id in [&one, &other, &released] {
        arrived(&harness, id).await;
    }

    let bound = |id: &String| format!("{id} false -");
    let all_bound = BTreeSet::from([&one, &two, &other, &released].map(bound));
    let left = async || -> BTreeSet<String> { rows(&harness, LEFT).await.into_iter().collect() };
    execute(&harness, &format!("DROP DATABASE \"{name}\" WITH (FORCE)")).await;
    execute(&harness, "UPDATE hosting_database SET state = 'error'").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(left().await, all_bound);

    execute(&harness, "DELETE FROM hosting_database").await;
    let port = format!("SELECT port::text FROM hosting_database_server WHERE id = '{server}'");
    let port = rows(&harness, &port).await.concat();
    let reached_at = |port: &str| {
        format!("UPDATE hosting_database_server SET port = {port} WHERE id = '{server}'")
    };
    execute(&harness, &reached_at("1")).await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(left().await, all_bound);
    execute(&harness, &reached_at(&port)).await;
    run_job(&harness, SCHEDULED_JOB).await;
    let leaving = format!("{one} true 2026-10-26");
    let expected = [leaving.clone(), bound(&other), bound(&released)];
    assert_eq!(left().await, BTreeSet::from(expected));

    assert_eq!(account_deleted(&harness).await, TaskState::Done);
    let owned = "SELECT id FROM hosting_backup_database WHERE account_id IS NOT NULL";
    assert!(rows(&harness, owned).await.is_empty());
    let ids = json!({ "ids": [server] });
    let deleted = harness
        .call(Who::Admin, "hosting.database.server.delete", ids)
        .await;
    assert_eq!(data(&deleted)["deleted"], 1);
    let last = kept(&harness, server, "wiki", 4, "active").await;
    execute(
        &harness,
        &format!("UPDATE hosting_backup_database SET database_id = '{shop}' WHERE id = '{last}'"),
    )
    .await;
    run_job(&harness, SCHEDULED_JOB).await;
    let unbound = format!("{last} true -");
    let expected = [leaving, bound(&other), bound(&released), unbound];
    assert_eq!(left().await, BTreeSet::from(expected));
    let all = [&other, &released, &one, &two, &last].map(|id| format!("{id} true"));
    assert_eq!(rows(&harness, KEPT).await, all);
    assert_eq!(
        files(&harness),
        files_of(&[&one, &two, &other, &released, &last])
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_that_cannot_be_read_whole_is_refused_by_name_before_the_dump() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let closed = remote.name("closed");
    execute(&harness, &format!("CREATE DATABASE \"{closed}\"")).await;
    execute_inside(&closed, "CREATE TABLE ledger (id int)").await;
    let absent = remote.name("absent");

    let outcomes = copied(&harness, &remote, &[&closed, &absent]).await;
    let [missing, unread] = outcomes.as_slice() else {
        panic!("{outcomes:?}");
    };
    let not_there = "error hosting.backup.database.error.not_there ";
    assert!(missing.starts_with(not_there), "{missing}");
    let unreadable = "error hosting.backup.database.error.unreadable ";
    assert!(unread.starts_with(unreadable), "{unread}");
    for named in ["ledger", closed.as_str(), remote.login()] {
        assert!(unread.contains(named), "{unread}");
    }
    assert!(!dumps(&harness).exists());
    nothing_says(&harness, remote.password()).await;

    let clustered = Id::generate();
    execute(&harness, &format!("INSERT INTO hosting_database_server (id, name, kind, via, host, port, login, password_enc, tls, state, cluster, socket, created_at, updated_at) VALUES ('{clustered}', 'Clients', 'postgresql', 'network', '127.0.0.1', 1, 'keel', 'sealed', 'off', 'connected', '17/clients', '/run/keel-panel-pg', now(), now())")).await;
    for server in [clustered, Id::generate()] {
        let wanted = json!({ "server": server, "databases": ["shop"] });
        let refusal = refused(&harness, Who::Admin, RUN, wanted).await;
        let unknown = "hosting.backup.database.error.server".to_owned();
        assert_eq!(refusal, (ErrorCode::NotFound, unknown));
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[derive(Default)]
struct Bucket(Mutex<BTreeMap<String, Vec<u8>>>);

impl Bucket {
    fn holds(&self, copy: &[u8]) -> bool {
        let objects = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        objects.values().any(|object| object == copy)
    }

    fn settled(&self, method: &str, path: &str, body: Vec<u8>) -> Option<Vec<u8>> {
        let mut objects = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match method {
            "PUT" => {
                objects.insert(path.to_owned(), body);
                Some(Vec::new())
            }
            "DELETE" => objects.remove(path).map(|_| Vec::new()),
            _ => objects.get(path).cloned(),
        }
    }

    async fn answer(&self, mut socket: TcpStream) -> io::Result<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await?);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let length = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await?;
        let mut asked = head.split([' ', '?']);
        let (method, path) = (
            asked.next().unwrap_or_default(),
            asked.next().unwrap_or_default(),
        );
        let (status, mut object) = match self.settled(method, path, body) {
            Some(object) => ("200 OK", object),
            None => (
                "404 Not Found",
                b"<Error><Code>NoSuchKey</Code></Error>".to_vec(),
            ),
        };
        let size = object.len();
        if method == "HEAD" {
            object.clear();
        }
        let head = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"one\"\r\nContent-Length: {size}\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(&object).await
    }
}

async fn reached(harness: &Harness) -> Arc<Bucket> {
    let bucket = Arc::new(Bucket::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address");
    let serving = Arc::clone(&bucket);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let bucket = Arc::clone(&serving);
            tokio::spawn(async move { bucket.answer(socket).await });
        }
    });
    let secret = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel seals with the data key")
        .seal(b"hunter2-hunter2")
        .expect("a sealed secret");
    execute(harness, CONNECTED).await;
    execute(harness, &format!("UPDATE backup_storage SET endpoint = 'http://{address}', prefix = 'panel', secret_sealed = '{secret}', state = 'works'")).await;
    bucket
}

#[tokio::test]
#[ignore = "runs pg_dump against a live server"]
async fn a_copy_reaches_the_storage_and_comes_back_whatever_its_neighbour_lacks() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let bucket = reached(&harness).await;
    ruled(&harness, &remote.server, 0, 5).await;
    let (closed, open) = (remote.name("closed"), remote.name("open"));
    for database in [&closed, &open] {
        execute(&harness, &format!("CREATE DATABASE \"{database}\"")).await;
        execute_inside(database, "CREATE TABLE ledger (id int)").await;
    }
    let grant = format!("GRANT SELECT ON ledger TO \"{}\"", remote.login());
    execute_inside(&open, &grant).await;

    let outcomes = copied(&harness, &remote, &[&closed, &open]).await;
    let [lacking, whole] = outcomes.as_slice() else {
        panic!("{outcomes:?}");
    };
    assert!(lacking.starts_with("error "), "{lacking}");
    assert_eq!(whole, "active -");
    eventually("the copy arrives", async || {
        rows(&harness, "SELECT state FROM backup_copy").await == ["stored"]
    })
    .await;
    let told = "SELECT (details->>'server') || ' ' || (details->>'database') || ' ' || (details->>'owner') FROM backup_copy";
    let owner = "SELECT pg_get_userbyid(datdba)::text FROM pg_database WHERE datname = ";
    let owner = rows(&harness, &format!("{owner}'{open}'")).await.concat();
    let expected = format!("{} {open} {owner}", remote.prefix);
    assert_eq!(rows(&harness, told).await, [expected]);
    nothing_says(&harness, remote.password()).await;

    let id = rows(&harness, "SELECT source_id FROM backup_copy")
        .await
        .concat();
    assert_eq!(files(&harness), files_of(&[&id]));
    let dump = fs::read(dumps(&harness).join(format!("{id}.dump"))).expect("the dump");
    assert!(dump.starts_with(DUMP.as_bytes()));
    assert!(bucket.holds(&dump));
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(files(&harness).is_empty());
    let pick = json!({ "id": id });
    let reply = harness.call(Who::Admin, DOWNLOAD, pick).await;
    let body = reply.download.expect("a body").collect().await;
    assert!(body.expect("the whole copy") == dump);
    clean(&harness, &remote).await;
    harness.finish().await;
}
