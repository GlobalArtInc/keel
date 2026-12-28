use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel::types::{ErrorCode, Scope, TaskState};
use keel_testkit::{Harness, Who, tokio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::backup::{SCHEDULED_JOB, panel_of};
use crate::backup_rules::{CONNECTED, STORAGE, arrived, instant, refused, started};
use crate::components::REMOTE;
use crate::db_adopt::adopt;
use crate::db_network::{made, state_of};
use crate::db_remote::ready;
use crate::publish::account_deleted;
use crate::remote::{Remote, clean, databases, execute, execute_inside, inside};
use crate::support::{Site, composed, data, eventually, rows, run_job};

const LIST: &str = "hosting.backup.database.list";
const RUN: &str = "hosting.backup.database.run";
const DELETE: &str = "hosting.backup.database.delete";
const PREVIEW: &str = "hosting.backup.database.delete.preview";
const DOWNLOAD: &str = "hosting.backup.database.download";
const RESTORE: &str = "hosting.backup.database.restore";
const RESTORE_PREVIEW: &str = "hosting.backup.database.restore.preview";
const RESTORE_APPLY: &str = "hosting.backup.database.restore.apply";
const ADOPT: &str = "hosting.database.adopt";
const CREATE: &str = "hosting.database.create";
const RULE_GET: &str = "hosting.backup.database.rule.get";
const RULE_EDIT: &str = "hosting.backup.database.rule.edit";
const RULE_RUN: &str = "hosting.backup.database.rule.run";
const RULE_FORM: &str = "hosting.backup.database.rule.form";
const RULE_OPTIONS: &str = "hosting.backup.database.rule.options";
const RULE_RECOMPUTE: &str = "hosting.backup.database.rule.recompute";
const RULES: &str = "hosting.backup.rules";
const OVERVIEW: &str = "hosting.backup.overview";
const CHECK: &str = "hosting.backup.database.check";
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
const TAKEN: &str =
    "SELECT params_json->>'database' FROM task_job WHERE function = 'hosting.backup.database.take'";
const PLANNED: &str = "SELECT to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24') || ' ' || (error IS NOT NULL)::text FROM hosting_backup_rule";
const RULED: &str = "SELECT server_id FROM hosting_backup_rule";
const UNREACHED: &str = "SELECT subject FROM notify_problem WHERE key = 'hosting.backup.database.problem.unreached' AND cleared_at IS NULL";
const SAID: &str = "SELECT t::text FROM hosting_backup_rule t UNION ALL SELECT t::text FROM notify_problem t UNION ALL SELECT t::text FROM hosting_backup_database t UNION ALL SELECT t::text FROM hosting_backup_return t UNION ALL SELECT t::text FROM task_job t UNION ALL SELECT t::text FROM task_step t UNION ALL SELECT t::text FROM backup_copy t UNION ALL SELECT t::text FROM keel_outbox t";

const RETURNS: &str = "SELECT restored || ' ' || state || ' ' || coalesce(split_part(error, ' ', 1), '-') || ' ' || cleared::text FROM hosting_backup_return ORDER BY restored";
const RETURNING: &str = "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.database.restore.apply' AND state IN ('queued', 'running')";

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

async fn returned(
    harness: &Harness,
    server: &str,
    restored: &str,
    state: &str,
    at: &str,
    more: &[&str],
) -> String {
    let id = Id::generate().to_string();
    let finished = if state == "running" {
        "NULL".to_owned()
    } else {
        format!("'{at}T00:00:00Z'")
    };
    execute(harness, &format!("INSERT INTO hosting_backup_return (id, backup_id, server_id, server_name, database, restored, state, created_at, finished_at) VALUES ('{id}', 'copy', '{server}', 'Remote', 'shop', '{restored}', '{state}', '{at}T00:00:00Z', {finished})")).await;
    for set in more {
        let set = format!("UPDATE hosting_backup_return SET {set} WHERE id = '{id}'");
        execute(harness, &set).await;
    }
    id
}

async fn put_back(harness: &Harness, copy: &str) {
    let reply = harness
        .call(Who::Admin, RESTORE, json!({ "id": copy }))
        .await;
    data(&reply);
    nothing_returns(harness).await;
}

async fn nothing_returns(harness: &Harness) {
    eventually("the returns of the databases end", async || {
        rows(harness, RETURNING).await == ["0"]
    })
    .await;
}

async fn copied(harness: &Harness, remote: &Remote, names: &[&String]) -> Vec<String> {
    let wanted = json!({ "server": remote.server, "databases": names });
    let reply = harness.call(Who::Admin, RUN, wanted).await;
    assert_eq!(data(&reply)["started"], names.len());
    ended(harness).await;
    rows(harness, OUTCOMES).await
}

async fn ended(harness: &Harness) {
    eventually("the copies of the databases end", async || {
        rows(harness, UNDER_WAY).await == ["0"]
    })
    .await;
}

async fn port_of(harness: &Harness, server: &str) -> String {
    let port = format!("SELECT port::text FROM hosting_database_server WHERE id = '{server}'");
    rows(harness, &port).await.concat()
}

async fn reach_at(harness: &Harness, server: &str, port: &str) {
    let moved = format!("UPDATE hosting_database_server SET port = {port} WHERE id = '{server}'");
    execute(harness, &moved).await;
}

async fn checked(harness: &Harness, remote: &Remote, database: &str) -> (Value, Vec<String>) {
    let wanted = json!({ "server": remote.server });
    let reply = harness.call(Who::Admin, CHECK, wanted).await;
    let listed = |field: &str| data(&reply)[field].as_array().expect("a list").clone();
    let state = listed("databases")
        .into_iter()
        .find(|one| one["name"] == database)
        .expect("the database")["state"]
        .clone();
    let commands = listed("commands")
        .iter()
        .filter(|command| command["databases"].to_string().contains(database))
        .map(|command| command["sql"].as_str().expect("a command").to_owned())
        .collect();
    (state, commands)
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
    let half = returned(&harness, SERVER, "shop_half", "running", "2026-09-26", &[]).await;
    draft(&harness, &half);
    returned(&harness, SERVER, "shop_wait", "waiting", "2026-09-26", &[]).await;
    let database = harness.stop().await;

    let base = composed(&site).data_dir(&place).database(database);
    let harness = panel_of(&site, base, at).await;
    let mut left = files_of(&[&whole, &cut]);
    left.extend(["notes.txt".to_owned(), unknown]);
    assert_eq!(files(&harness), left);
    let returns = [
        "shop_half error hosting.backup.database.error.cut_short false",
        "shop_wait waiting - false",
    ];
    assert_eq!(rows(&harness, RETURNS).await, returns);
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
async fn this_server_counts_the_copies_of_databases_that_are_ready_and_still_here() {
    let site = Site::new();
    let harness = started(&site).await;
    kept(&harness, SERVER, "shop", 0, "active").await;
    let sent = kept(&harness, SERVER, "shop", 1, "active").await;
    kept(&harness, SERVER, "shop", 2, "running").await;
    let gone = format!("UPDATE hosting_backup_database SET local = false WHERE id = '{sent}'");
    execute(&harness, &gone).await;
    let page = harness
        .call(Who::Admin, "backup.storage.list", json!({}))
        .await;
    let row = data(&page)["data"][0].clone();
    assert_eq!(
        json!([row["copies"], row["used"]]),
        json!([1, DUMP.len()]),
        "{row}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn copies_are_counted_apart_on_the_server_and_in_the_storage() {
    let site = Site::new();
    let harness = started(&site).await;
    execute(&harness, REMOTE).await;
    execute(&harness, CONNECTED).await;
    ruled(&harness, SERVER, 1, 2).await;
    ruled(&harness, "gone", 1, 2).await;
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
    assert_eq!(rows(&harness, RULED).await, [SERVER]);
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
    let preview = harness
        .call(Who::Admin, "backup.storage.preview", ids.clone())
        .await;
    assert_eq!(data(&preview)["items"], json!(["Remote"]));
    let gone = harness.call(Who::Admin, "backup.storage.delete", ids).await;
    assert_eq!(data(&gone)["deleted"], 1);
    let rule = "SELECT keep_local::text || ' ' || keep_remote::text || ' ' || coalesce(storage_id, '-') FROM hosting_backup_rule";
    assert_eq!(rows(&harness, rule).await, ["1 0 -"]);
    run_job(&harness, SCHEDULED_JOB).await;
    let named = "SELECT id FROM hosting_backup_database WHERE storage_id IS NOT NULL";
    assert!(rows(&harness, named).await.is_empty());
    let of = json!({ "id": SERVER });
    let forgotten = harness
        .call(Who::Admin, "hosting.database.server.forget", of)
        .await;
    assert_eq!(data(&forgotten)["deleted"], 1);
    assert!(rows(&harness, RULED).await.is_empty());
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
    let of = json!({ "server": Id::generate() });
    let rule = json!({ "server": Id::generate(), "enabled": true, "schedule": "0 3 * * *", "which": "all", "keepLocal": 3 });
    let offered = json!({ "scope": { "server": Id::generate() } });
    let changed = json!({ "values": { "server": Id::generate() }, "changed": "storage" });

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
            (RESTORE, json!({ "id": one })),
            (RESTORE_PREVIEW, json!({ "id": one })),
            (RESTORE_APPLY, json!({ "id": one, "stem": "shop" })),
            (RULE_GET, of.clone()),
            (RULE_EDIT, rule.clone()),
            (RULE_RUN, of.clone()),
            (CHECK, of.clone()),
            (RULE_FORM, of.clone()),
            (RULE_OPTIONS, offered.clone()),
            (RULE_RECOMPUTE, changed.clone()),
        ] {
            let (code, _) = refused(&harness, who, function, params).await;
            assert_eq!(code, ErrorCode::Forbidden, "{function}");
        }
    }

    let inner = json!({ "id": one, "stem": "shop" });
    let refusal = refused(&harness, Who::Admin, RESTORE_APPLY, inner).await;
    let internal = "keel.error.internal_only".to_owned();
    assert_eq!(refusal, (ErrorCode::Forbidden, internal));

    let listed = harness.call(Who::Admin, LIST, json!({})).await;
    let newest = &data(&listed)["data"][0];
    assert_eq!(newest["id"], json!(two));
    assert_eq!(newest["available"], true);
    for hidden in ["file", "digest", "error", "unsent", "shape"] {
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
    let port = port_of(&harness, server).await;
    reach_at(&harness, server, "1").await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(left().await, all_bound);
    reach_at(&harness, server, &port).await;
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
    assert!(rows(&harness, RULED).await.is_empty());
    let last = kept(&harness, server, "wiki", 4, "active").await;
    execute(
        &harness,
        &format!("UPDATE hosting_backup_database SET database_id = '{shop}' WHERE id = '{last}'"),
    )
    .await;
    run_job(&harness, SCHEDULED_JOB).await;
    let expected = [leaving, bound(&other), bound(&released)];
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

#[tokio::test]
async fn a_server_has_one_rule_and_what_it_cannot_keep_is_refused_by_field() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let of = json!({ "server": remote.server });
    let unset = harness.call(Who::Admin, RULE_GET, of.clone()).await;
    let shown = [
        "enabled",
        "schedule",
        "at",
        "which",
        "keepLocal",
        "keepRemote",
        "nextAt",
    ]
    .map(|field| data(&unset)[field].clone());
    let expected = json!([false, "0 1 * * *", "01:00", "all", 3, 30, null]);
    assert_eq!(json!(shown), expected);

    let rule = |which: &str, local: u32| json!({ "server": remote.server, "enabled": true, "schedule": "30 4 * * *", "which": which, "databases": [], "keepLocal": local });
    for (which, local, field, key) in [
        (
            "chosen",
            3,
            "databases",
            "hosting.backup.database.rule.error.names",
        ),
        ("all", 0, "keepLocal", "hosting.backup.rule.error.no_place"),
    ] {
        let reply = harness
            .call(Who::Admin, RULE_EDIT, rule(which, local))
            .await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.fields[0].path, field);
        assert_eq!(error.fields[0].key.as_deref(), Some(key));
    }
    assert!(rows(&harness, RULED).await.is_empty());

    let (one, two) = tokio::join!(
        harness.call(Who::Admin, RULE_EDIT, rule("all", 1)),
        harness.call(Who::Admin, RULE_EDIT, rule("all", 2)),
    );
    for reply in [one, two] {
        assert_eq!(data(&reply)["schedule"], "30 4 * * *");
    }
    assert_eq!(
        rows(&harness, RULED).await,
        std::slice::from_ref(&remote.server)
    );

    execute(&harness, CONNECTED).await;
    for (changes, wanted) in [
        (
            json!({ "storage": STORAGE, "keepRemote": 5 }),
            json!([STORAGE, 5]),
        ),
        (json!({}), json!([STORAGE, 5])),
        (json!({ "storage": null }), json!([null, 0])),
    ] {
        let mut named = rule("all", 1);
        let changes = changes.as_object().expect("an object").clone();
        named.as_object_mut().expect("an object").extend(changes);
        let reply = harness.call(Who::Admin, RULE_EDIT, named).await;
        let saved = data(&reply);
        assert_eq!(json!([saved["storage"], saved["keepRemote"]]), wanted);
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_rule_takes_what_the_server_has_and_asks_a_silent_one_again_in_an_hour() {
    let site = Site::new();
    let base = composed(&site).module(&keel_system::audit::MODULE);
    let harness = panel_of(&site, base, Some(instant("2026-09-26T02:30:00Z"))).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    let port = port_of(&harness, server).await;
    let rule = json!({ "server": server, "enabled": true, "every": "day", "at": "03:00", "which": "all", "keepLocal": 3 });
    data(&harness.call(Who::Admin, RULE_EDIT, rule).await);
    let (fresh, absent) = (remote.name("fresh"), remote.name("absent"));
    execute(&harness, &format!("CREATE DATABASE \"{fresh}\"")).await;
    let copy = kept(&harness, server, &fresh, 0, "active").await;
    let times = async |database: &str| {
        let taken = rows(&harness, TAKEN).await;
        taken.iter().filter(|name| *name == database).count()
    };

    harness.clock().set(instant("2026-09-26T03:00:00Z"));
    run_job(&harness, SCHEDULED_JOB).await;
    let by_the_rule = format!(
        "SELECT scheduled::text FROM hosting_backup_database WHERE database = '{fresh}' AND id <> '{copy}'"
    );
    eventually("the copy the rule asked for begins", async || {
        rows(&harness, &by_the_rule).await == ["true"]
    })
    .await;
    reach_at(&harness, server, "1").await;
    assert_eq!((times(&fresh).await, times("postgres").await), (1, 0));
    assert_eq!(rows(&harness, PLANNED).await, ["2026-09-27 03 false"]);
    ended(&harness).await;

    let taken = rows(&harness, TAKEN).await.len();
    harness.clock().set(instant("2026-09-27T03:00:00Z"));
    run_job(&harness, SCHEDULED_JOB).await;
    assert_eq!(rows(&harness, TAKEN).await.len(), taken);
    assert_eq!(rows(&harness, PLANNED).await, ["2026-09-27 04 true"]);
    assert_eq!(rows(&harness, UNREACHED).await, [server]);
    let of = json!({ "server": server });
    let told = harness.call(Who::Admin, RULE_GET, of.clone()).await;
    assert!(data(&told)["error"].is_string(), "{:?}", told.data());
    assert!(files(&harness).is_superset(&files_of(&[&copy])));

    reach_at(&harness, server, &port).await;
    harness.clock().set(instant("2026-09-27T04:00:00Z"));
    run_job(&harness, SCHEDULED_JOB).await;
    reach_at(&harness, server, "1").await;
    assert_eq!(times(&fresh).await, 2);
    assert_eq!(rows(&harness, PLANNED).await, ["2026-09-28 03 false"]);
    assert!(rows(&harness, UNREACHED).await.is_empty());
    ended(&harness).await;

    reach_at(&harness, server, &port).await;
    let off = json!({ "server": server, "enabled": false, "schedule": "0 3 * * *", "which": "chosen", "databases": [{ "database": absent, "copy": true }, { "database": fresh, "copy": true }], "keepLocal": 3 });
    data(&harness.call(Who::Admin, RULE_EDIT, off).await);
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    let reply = harness
        .call_as_principal(&reader, RULE_RUN, of.clone())
        .await;
    let error = reply.error().expect("a refusal");
    assert_eq!(error.key, "keel.error.token_read_only");
    let begun = harness.call(Who::Admin, RULE_RUN, of).await;
    assert_eq!(data(&begun)["started"], 2);
    let audited = format!(
        "SELECT count(*)::text FROM audit_call WHERE function = '{RULE_RUN}' AND status = 'committed'"
    );
    eventually("the run of the rule is audited", async || {
        rows(&harness, &audited).await == ["1"]
    })
    .await;
    ended(&harness).await;
    assert_eq!(times(&fresh).await, 3);
    let missing = format!(
        "SELECT split_part(error, ' ', 1) || ' ' || scheduled::text FROM hosting_backup_database WHERE database = '{absent}'"
    );
    let not_there = "hosting.backup.database.error.not_there true";
    assert_eq!(rows(&harness, &missing).await, [not_there]);
    nothing_says(&harness, remote.password()).await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_form_of_a_rule_marks_what_cannot_be_read_and_keeps_the_choice_while_a_server_is_silent()
 {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let silent = unreachable(&harness).await;
    let (closed, open) = (remote.name("closed"), remote.name("open"));
    let absent = remote.name("absent");
    for name in [&closed, &open] {
        execute(&harness, &format!("CREATE DATABASE \"{name}\"")).await;
    }
    execute_inside(&closed, "CREATE TABLE ledger (id int)").await;
    execute_inside(&closed, "SELECT lo_create(0)").await;
    let chosen = |server: &str| json!({ "server": server, "enabled": true, "every": "day", "at": "03:00", "which": "chosen", "databases": [{ "database": closed, "copy": true }, { "database": absent, "copy": true }, { "database": open, "copy": false }], "keepLocal": 3 });
    let saved = json!([{ "database": absent, "copy": true }, { "database": closed, "copy": true }]);
    let offered = async |server: &str| {
        let wanted = json!({ "scope": { "server": server } });
        let reply = harness.call(Who::Admin, RULE_OPTIONS, wanted).await;
        data(&reply)["data"].as_array().expect("choices").clone()
    };
    let hinted = |choices: &[Value], name: &str| {
        let choice = choices.iter().find(|choice| choice["value"] == name);
        choice.expect("a choice")["hint"]
            .as_str()
            .map(str::to_owned)
    };

    data(
        &harness
            .call(Who::Admin, RULE_EDIT, chosen(&remote.server))
            .await,
    );
    let choices = offered(&remote.server).await;
    let unread = hinted(&choices, &closed).expect("a hint");
    assert!(unread.ends_with(" · no right to read"), "{unread}");
    let read = hinted(&choices, &open).expect("a hint");
    assert!(!read.contains("no right"), "{read}");
    assert_eq!(
        hinted(&choices, &absent).as_deref(),
        Some("not on the server")
    );
    let of = json!({ "server": remote.server });
    let form = harness.call(Who::Admin, RULE_FORM, of).await;
    let form = data(&form);
    assert_eq!(
        json!([form["which"], form["databases"]]),
        json!(["chosen", saved])
    );
    let advised = form["notes"].as_array().expect("notes");
    assert!(
        advised.iter().any(|note| {
            note["command"].to_string().contains("pg_read_all_data")
                && note["text"].to_string().contains(remote.login())
        }),
        "{advised:?}"
    );
    assert!(
        advised.iter().any(|note| {
            let text = note["text"].to_string();
            note.get("command").is_none()
                && text.contains("Large objects")
                && text.contains(&closed)
        }),
        "{advised:?}"
    );

    data(&harness.call(Who::Admin, RULE_EDIT, chosen(&silent)).await);
    let of = json!({ "server": silent });
    let form = harness.call(Who::Admin, RULE_FORM, of).await;
    let form = data(&form);
    assert_eq!(form["databases"], saved);
    assert_eq!(
        form["notes"],
        json!([{ "tone": "warning", "title": "", "text": "The list of databases cannot be shown, and the saved choice stays as it is. The sealed value does not open under the data key" }])
    );
    let held: Vec<Value> = offered(&silent)
        .await
        .iter()
        .map(|choice| json!([choice["value"], choice["hint"]]))
        .collect();
    assert_eq!(held, [json!([absent, null]), json!([closed, null])]);
    let all = json!({ "server": silent, "enabled": true, "every": "day", "at": "03:00", "which": "all", "keepLocal": 3 });
    let kept = harness.call(Who::Admin, RULE_EDIT, all).await;
    assert_eq!(data(&kept)["databases"], saved);

    let unknown = json!({ "scope": { "server": Id::generate() } });
    let refusal = refused(&harness, Who::Admin, RULE_OPTIONS, unknown).await;
    let gone = "hosting.backup.database.error.server".to_owned();
    assert_eq!(refusal, (ErrorCode::NotFound, gone));
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_form_of_a_new_rule_keeps_fewer_copies_beside_a_storage_and_says_what_is_at_risk() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let shut = format!("0_{}", remote.name("shut"));
    execute(
        &harness,
        &format!("CREATE DATABASE \"{shut}\" CONNECTION LIMIT 0"),
    )
    .await;
    let of = json!({ "server": remote.server });
    let opened = async || {
        let form = harness.call(Who::Admin, RULE_FORM, of.clone()).await;
        let form = data(&form);
        let listed = |member: &str| form[member].as_array().expect("notes").clone();
        let kept = json!([form["keepLocal"], form["storage"]]);
        let hint = form["storageHint"].clone();
        (kept, listed("notes"), listed("keepingNotes"), hint)
    };
    let said = |notes: &[Value], words: &str| {
        let found = notes
            .iter()
            .find(|note| note["text"].as_str().unwrap_or_default().contains(words));
        found.map(|note| (note["tone"].clone(), note["text"].to_string()))
    };

    let (kept, notes, keeping, _) = opened().await;
    assert_eq!(kept, json!([3, null]));
    let (_, room) = said(&keeping, "The databases to copy take").expect("the room");
    assert!(room.contains("free for copies"), "{room}");
    let (tone, unread) = said(&notes, "The rights were not checked").expect("the unchecked");
    assert_eq!(tone, "warning");
    assert!(unread.contains(&shut), "{unread}");

    execute(&harness, CONNECTED).await;
    execute(&harness, "UPDATE backup_storage SET state = 'works'").await;
    let (kept, _, _, hint) = opened().await;
    assert_eq!(kept, json!([3, null]));
    assert_eq!(hint, Value::Null);
    execute(
        &harness,
        "UPDATE backup_storage SET encrypt = true, key_id = 'one'",
    )
    .await;
    assert_eq!(opened().await.0, json!([1, STORAGE]));
    execute(&harness, "UPDATE backup_storage SET encrypt = false").await;

    let rule = json!({ "server": remote.server, "enabled": true, "every": "day", "at": "03:00", "which": "chosen", "databases": [{ "database": shut, "copy": true }], "keepLocal": 3, "keepRemote": 30, "storage": STORAGE });
    data(&harness.call(Who::Admin, RULE_EDIT, rule).await);
    let (kept, notes, _, hint) = opened().await;
    assert_eq!(kept, json!([3, STORAGE]));
    let bare = hint.as_str().expect("the bare storage");
    assert!(
        bare.contains("Cellar") && bare.contains("has no password"),
        "{bare}"
    );
    assert_eq!(said(&notes, "has no password"), None);
    assert!(said(&notes, "The rights were not checked").is_some());

    let recounted = async |values: Value| {
        let wanted = json!({ "values": values, "changed": "storage" });
        let reply = harness.call(Who::Admin, RULE_RECOMPUTE, wanted).await;
        data(&reply)["values"].clone()
    };
    let filled =
        json!({ "server": remote.server, "which": "all", "keepLocal": 0, "storage": STORAGE });
    let told = recounted(filled.clone()).await;
    assert_eq!(told["storageHint"], hint);
    let room = told["keepingNotes"][0]["text"].to_string();
    assert!(room.contains("The databases to copy take"), "{told}");
    execute(&harness, "UPDATE backup_storage SET encrypt = true").await;
    assert_eq!(recounted(filled).await["storageHint"], Value::Null);
    let nothing = json!({ "keepingNotes": [], "storageHint": null });
    for unfinished in [
        json!({ "server": remote.server }),
        json!({ "server": remote.server, "which": null, "keepLocal": 3, "storage": "gone" }),
        json!({ "server": remote.server, "which": "chosen", "databases": null, "keepLocal": 3 }),
        json!({ "server": remote.server, "which": "all", "keepLocal": "" }),
    ] {
        assert_eq!(recounted(unfinished.clone()).await, nothing, "{unfinished}");
    }
    execute(&harness, &format!("DROP DATABASE \"{shut}\" WITH (FORCE)")).await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn databases_stand_in_the_rules_and_in_the_copies_of_the_administrator_alone() {
    let site = Site::new();
    let harness = started(&site).await;
    let silent = unreachable(&harness).await;
    execute(&harness, CONNECTED).await;
    let of_server = async || {
        let listed = harness.call(Who::Admin, RULES, json!({})).await;
        let rows = data(&listed)["data"].as_array().expect("rows");
        let row = rows.iter().find(|row| row["kind"] == "server");
        row.expect("the server").clone()
    };
    let unset = of_server().await;
    assert_eq!(
        json!([
            unset["id"],
            unset["subject"],
            unset["scope"],
            unset["mode"],
            unset["icon"]
        ]),
        json!([
            silent,
            "Databases on Remote",
            "turned off",
            "off",
            "database"
        ])
    );
    ruled(&harness, &silent, 5, 5).await;
    assert_eq!(of_server().await["scope"], "all databases");
    execute(&harness, "UPDATE hosting_backup_rule SET error = 'hosting.backup.database.rule.error.slow', error_params = '{\"server\": \"Remote\", \"seconds\": 4}'").await;
    let failed = of_server().await["scope"].to_string();
    assert!(failed.contains("within 4 seconds"), "{failed}");
    execute(&harness, "UPDATE hosting_backup_rule SET error = NULL, error_params = NULL, every = false, names = '[\"blog\", \"shop\"]'").await;
    assert_eq!(of_server().await["scope"], "Databases: 2");

    kept(&harness, &silent, "shop", 0, "active").await;
    kept(&harness, "gone", "shop", 1, "active").await;
    kept(&harness, "lost", "wiki", 2, "active").await;
    let nameless = "UPDATE hosting_backup_database SET server_name = '' WHERE server_id = 'lost'";
    execute(&harness, nameless).await;
    let listed = harness.call(Who::Admin, OVERVIEW, json!({})).await;
    let listed = data(&listed);
    let mut rows: Vec<Value> = listed["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            json!([
                row["id"],
                row["domain"],
                row["kind"],
                row["copies"],
                row["copyable"]
            ])
        })
        .collect();
    rows.sort_by_key(Value::to_string);
    assert_eq!(
        rows,
        [
            json!([format!("{silent}/blog"), "blog", "database", 0, true]),
            json!([
                format!("{silent}/shop"),
                "shop (Remote)",
                "database",
                1,
                true
            ]),
            json!(["gone/shop", "shop (Remote, removed)", "database", 1, null]),
            json!(["lost/wiki", "wiki (server removed)", "database", 1, null]),
        ]
    );
    let footer = listed["footer"].as_str().expect("a footer");
    assert!(footer.starts_with("Sites: 0, databases: 4."), "{footer}");
    assert_eq!(listed["notice"], Value::Null);
    for who in [Who::Reseller, Who::A1] {
        let page = harness.call(who, OVERVIEW, json!({})).await;
        assert_eq!(data(&page)["data"], json!([]), "{who:?}");
        assert_eq!(data(&page).get("footer"), None, "{who:?}");
        assert!(data(&page)["notice"].is_object(), "{who:?}");
    }

    let of = json!({ "scope": { "server": silent, "database": "shop" } });
    let page = harness.call(Who::Admin, LIST, of).await;
    let page = data(&page);
    assert_eq!(page["total"], 1);
    assert_eq!(page["heading"], "Backups of the database shop");
    let nothing = json!({ "server": silent });
    let reply = harness.call(Who::Admin, RUN, nothing).await;
    let unnamed = &reply.error().expect("a refusal").fields[0];
    assert_eq!(
        (unnamed.path.as_str(), unnamed.key.as_deref()),
        ("databases", Some("hosting.backup.database.error.none"))
    );
    let one = json!({ "server": silent, "database": "shop" });
    let begun = harness.call(Who::Admin, RUN, one).await;
    assert_eq!(data(&begun)["started"], 1);
    ended(&harness).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_that_is_being_put_back_is_not_copied_until_it_is_whole_or_gone() {
    let site = Site::new();
    let harness = started(&site).await;
    let silent = unreachable(&harness).await;
    for (restored, state, more) in [
        ("half", "running", "cleared = false"),
        ("idle", "waiting", "cleared = false"),
        ("stuck", "error", "cleared = false"),
        ("back", "done", "cleared = false"),
        ("gone", "error", "cleared = true"),
    ] {
        returned(&harness, &silent, restored, state, "2026-09-25", &[more]).await;
    }
    let wanted =
        json!({ "server": silent, "databases": ["half", "idle", "stuck", "back", "gone", "shop"] });
    let reply = harness.call(Who::Admin, RUN, wanted).await;
    assert_eq!(data(&reply)["started"], 3);
    ended(&harness).await;
    let taken: BTreeSet<String> = rows(&harness, TAKEN).await.into_iter().collect();
    let expected = ["back", "gone", "shop"].map(str::to_owned);
    assert_eq!(taken, BTreeSet::from(expected));
    harness.finish().await;
}

#[tokio::test]
async fn every_hour_clears_what_returns_left_and_forgets_the_old_ones() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    let silent = unreachable(&harness).await;
    let name = |tail: &str| remote.name(tail);
    let (absent, held, taken, whole) = (name("absent"), name("held"), name("taken"), name("whole"));
    let strange = name("strange");
    let client = json!({ "name": held, "server": server });
    let client = made(&harness, Who::A1, "hosting.database.create", client).await;
    state_of(&harness, "hosting_database", &client, "active").await;
    for database in [&strange, &taken, &whole] {
        execute(&harness, &format!("CREATE ROLE \"{database}_owner\"")).await;
        let create = format!("CREATE DATABASE \"{database}\" OWNER \"{database}_owner\"");
        execute(&harness, &create).await;
    }
    let cut = "error = 'hosting.backup.database.error.cut_short'";
    let exists = "error = 'dbclient.error.exists {\"detail\": \"it\"}'";
    for (restored, error) in [
        (&absent, cut),
        (&held, cut),
        (&strange, cut),
        (&taken, exists),
    ] {
        returned(&harness, server, restored, "error", "2026-09-25", &[error]).await;
    }
    let ours = returned(&harness, server, &whole, "error", "2026-09-25", &[cut]).await;
    let ours = ours.to_ascii_lowercase();
    let mark = format!(
        "COMMENT ON ROLE \"{whole}_owner\" IS 'keel-dbclient returns the copy {ours} into the database {whole}; finished'"
    );
    execute(&harness, &mark).await;
    for (restored, state, at) in [
        ("a_patient", "waiting", "2026-09-20"),
        ("b_late", "waiting", "2026-09-18"),
        ("c_old", "done", "2026-08-01"),
        ("d_old", "error", "2026-08-01"),
    ] {
        returned(&harness, &silent, restored, state, at, &[]).await;
    }
    returned(&harness, "gone", "e_gone", "waiting", "2026-09-25", &[]).await;

    run_job(&harness, SCHEDULED_JOB).await;
    let short = "hosting.backup.database.error.cut_short";
    let expected = [
        "a_patient waiting - false".to_owned(),
        "b_late error hosting.backup.database.error.expired false".to_owned(),
        format!("{absent} error {short} true"),
        format!("{held} error {short} true"),
        format!("{strange} error {short} true"),
        format!("{taken} error dbclient.error.exists true"),
        format!("{whole} done - false"),
    ];
    assert_eq!(rows(&harness, RETURNS).await, expected);
    let standing = databases(&harness, &remote).await;
    assert_eq!(standing, [held, strange, taken, whole]);

    let of = json!({ "id": silent });
    let forgotten = harness
        .call(Who::Admin, "hosting.database.server.forget", of)
        .await;
    assert_eq!(data(&forgotten)["deleted"], 1);
    assert_eq!(rows(&harness, RETURNS).await, expected[2..]);
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_database_goes_to_a_client_only_when_its_return_is_over() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    let alice = rows(&harness, "SELECT id FROM hosting_user").await.concat();
    let names = ["free", "half", "idle", "stuck"].map(|tail| remote.name(tail));
    for database in &names {
        execute(&harness, &format!("CREATE DATABASE \"{database}\"")).await;
    }
    let [free, half, idle, stuck] = names.each_ref().map(String::as_str);
    for (restored, state) in [(half, "running"), (idle, "waiting"), (stuck, "error")] {
        returned(&harness, server, restored, state, "2026-09-25", &[]).await;
    }
    for restored in [half, idle, stuck] {
        let wanted = json!({ "names": [format!("{server}/{free}"), format!("{server}/{restored}")], "owner": alice });
        let new = json!({ "name": restored, "server": server });
        for (who, function, params) in [(Who::Admin, ADOPT, wanted), (Who::A1, CREATE, new)] {
            let reply = harness.call(who, function, params).await;
            let error = reply.error().expect("a refusal");
            assert_eq!(error.code, ErrorCode::Conflict);
            assert_eq!(error.key, "hosting.backup.database.error.unfinished");
            assert_eq!(error.params["databases"], restored);
        }
    }
    let given = "SELECT name FROM hosting_database ORDER BY name";
    assert!(rows(&harness, given).await.is_empty());
    for (restored, over) in [
        (half, "state = 'done'"),
        (idle, "state = 'done'"),
        (stuck, "cleared = true"),
    ] {
        let end = format!("UPDATE hosting_backup_return SET {over} WHERE restored = '{restored}'");
        execute(&harness, &end).await;
    }
    let taken = adopt(&harness, server, &alice, &[free, half, idle, stuck], false).await;
    assert_eq!(taken["adopted"], json!(names));
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn the_question_before_a_return_says_what_will_be_made_and_one_copy_returns_once_at_a_time() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    execute(&harness, CONNECTED).await;
    ruled(&harness, server, 5, 5).await;
    let (shop, absent) = (remote.name("shop"), remote.name("absent"));
    execute(&harness, &format!("CREATE DATABASE \"{shop}\"")).await;
    let here = kept(&harness, server, &shop, 0, "active").await;
    let away = kept(&harness, server, &absent, 1, "active").await;
    let newer = kept(&harness, server, &shop, 2, "active").await;
    let majors = format!(
        "UPDATE hosting_backup_database SET major = CASE id WHEN '{newer}' THEN 99 ELSE 14 END"
    );
    execute(&harness, &majors).await;
    let shapes = format!(
        "UPDATE hosting_backup_database SET shape = CASE id WHEN '{here}' THEN '{{\"encoding\": \"UTF8\", \"provider\": \"libc\", \"collate\": \"C\", \"ctype\": \"C\", \"locale\": null, \"rules\": null, \"sizeBytes\": 3221225472}}'::jsonb ELSE '{{\"encoding\": 1}}'::jsonb END"
    );
    execute(&harness, &shapes).await;
    run_job(&harness, SCHEDULED_JOB).await;
    arrived(&harness, &away).await;
    let gone = format!("UPDATE hosting_backup_database SET local = false WHERE id = '{away}'");
    execute(&harness, &gone).await;
    let asked = async |id: &str| {
        let reply = harness
            .call(Who::Admin, RESTORE_PREVIEW, json!({ "id": id }))
            .await;
        data(&reply).clone()
    };

    let question = asked(&here).await;
    assert_eq!(question["title"], format!("Restore the database {shop}?"));
    assert_eq!(question["banner_status"], "info");
    let banner = format!("The present database {shop} does not change.");
    assert_eq!(question["banner"], banner);
    let text = question["text"].as_str().expect("a text");
    for said in [format!("{shop}_restored_202609").as_str(), "took 3.0 GiB"] {
        assert!(text.contains(said), "{text}");
    }
    assert!(!text.contains("fetched from the storage"), "{text}");
    let item = question["items"][0].as_str().expect("the copy");
    assert!(item.starts_with(&shop), "{item}");

    let question = asked(&away).await;
    let banner = question["banner"].as_str().expect("a banner");
    assert!(banner.contains("has no database"), "{banner}");
    let text = question["text"].as_str().expect("a text");
    for said in ["fetched from the storage first", "The packed copy takes"] {
        assert!(text.contains(said), "{text}");
    }

    let of = format!("backup_id = '{here}'");
    returned(
        &harness,
        server,
        "shop_idle",
        "waiting",
        "2026-09-25",
        &[&of],
    )
    .await;
    let question = asked(&here).await;
    let text = question["text"].as_str().expect("a text");
    assert!(text.contains("The return into shop_idle"), "{text}");
    execute(&harness, "DELETE FROM hosting_backup_return").await;

    let refusal = refused(
        &harness,
        Who::Admin,
        RESTORE_PREVIEW,
        json!({ "id": newer }),
    )
    .await;
    let older = "hosting.backup.database.error.older".to_owned();
    assert_eq!(refusal, (ErrorCode::Conflict, older));
    let lesser = format!("ALTER ROLE \"{}\" NOCREATEDB", remote.login());
    execute(&harness, &lesser).await;
    let refusal = refused(&harness, Who::Admin, RESTORE_PREVIEW, json!({ "id": here })).await;
    let rights = "hosting.backup.database.error.rights".to_owned();
    assert_eq!(refusal, (ErrorCode::Conflict, rights));

    let mute = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = mute.local_addr().expect("an address");
    reach_at(&harness, server, &address.port().to_string()).await;
    let begun = harness
        .call(Who::Admin, RESTORE, json!({ "id": here }))
        .await;
    data(&begun);
    let refusal = refused(&harness, Who::Admin, RESTORE, json!({ "id": here })).await;
    let returning = "hosting.backup.database.error.returning".to_owned();
    assert_eq!(refusal, (ErrorCode::Conflict, returning));
    nothing_returns(&harness).await;
    let failed = "SELECT error_json::text FROM task_job WHERE function = 'hosting.backup.database.restore.apply'";
    let failed = rows(&harness, failed).await.concat();
    assert!(failed.contains("rule.error.slow"), "{failed}");
    assert!(rows(&harness, RETURNS).await.is_empty());
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_return_goes_on_waiting_when_its_copy_does_not_arrive_from_the_storage() {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    let server = remote.server.as_str();
    execute(&harness, CONNECTED).await;
    ruled(&harness, server, 5, 5).await;
    let copy = kept(&harness, server, &remote.name("shop"), 0, "active").await;
    run_job(&harness, SCHEDULED_JOB).await;
    arrived(&harness, &copy).await;
    execute(
        &harness,
        "UPDATE hosting_backup_database SET local = false, major = 14",
    )
    .await;
    fs::remove_file(dumps(&harness).join(format!("{copy}.dump"))).expect("the dump leaves");
    let restored = remote.name("idle");
    execute(&harness, &format!("CREATE ROLE \"{restored}_owner\"")).await;
    let create = format!("CREATE DATABASE \"{restored}\" OWNER \"{restored}_owner\"");
    execute(&harness, &create).await;
    let of = format!("backup_id = '{copy}', commands = 'CREATE EXTENSION x;'");
    returned(&harness, server, &restored, "waiting", "2026-09-25", &[&of]).await;

    put_back(&harness, &copy).await;
    let failed = "SELECT state || ' ' || (error_json->>'key') FROM task_job WHERE function = 'hosting.backup.database.restore.apply'";
    let unfetched = "failed backup.storage.error.sealed";
    assert_eq!(rows(&harness, failed).await, [unfetched]);
    let standing = "SELECT restored || ' ' || state || ' ' || commands || ' ' || (finished_at = '2026-09-25T00:00:00Z')::text FROM hosting_backup_return";
    let expected = format!("{restored} waiting CREATE EXTENSION x; true");
    assert_eq!(rows(&harness, standing).await, [expected]);
    assert_eq!(databases(&harness, &remote).await, [restored]);
    assert!(files(&harness).is_empty());
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_waiting_return_and_then_the_newest_one_stand_above_the_copies() {
    let site = Site::new();
    let harness = started(&site).await;
    let silent = unreachable(&harness).await;
    let above = async |scope: Value| {
        let page = harness
            .call(Who::Admin, LIST, json!({ "scope": scope }))
            .await;
        data(&page)["notice"].clone()
    };
    let of = json!({ "server": silent, "database": "shop" });
    let ending = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'shop_4'";
    let whole = "commands = E'GRANT x;\\nSELECT 1;', owner = 'app', left_out = 'EXTENSION - plv8', login_left = 'keel_restore_x'";
    let stuck =
        "error = 'hosting.backup.database.error.expired', remains = 'the role shop_5_owner'";
    let cleared = "error = 'hosting.backup.database.error.expired', cleared = true";
    let whole_with_a_login = "error = 'dbclient.error.lost', remains = 'keel_restore_y could not be dropped: x; the database shop_8 is whole and belongs to shop_8_owner', whole = true";
    let cases = [
        (
            "shop_1",
            "running",
            "2026-09-09",
            "cleared = false",
            "is being put back into shop_1",
            Value::Null,
        ),
        (
            "shop_3",
            "done",
            "2026-09-21",
            whole,
            "is back in shop_3|signs in as app|the last command|EXTENSION - plv8|keel_restore_x",
            json!("GRANT x;\nSELECT 1;"),
        ),
        (
            "shop_4",
            "done",
            "2026-09-22",
            "owner = 'app'",
            "already on Remote in the database shop_4",
            json!(format!("{ending} AND pid <> pg_backend_pid();")),
        ),
        (
            "shop_5",
            "error",
            "2026-09-23",
            stuck,
            "not created in 7 days. The unfinished|still holds: the role shop_5_owner.",
            Value::Null,
        ),
        (
            "shop_6",
            "error",
            "2026-09-24",
            cleared,
            "did not come back",
            Value::Null,
        ),
        (
            "shop_7",
            "running",
            "2026-09-25",
            "cleared = false",
            "shop_7",
            Value::Null,
        ),
        (
            "shop_8",
            "error",
            "2026-09-26",
            whole_with_a_login,
            "already whole on Remote in the database shop_8|keel_restore_y could not be dropped",
            Value::Null,
        ),
        (
            "shop_2",
            "waiting",
            "2026-09-10",
            "commands = 'CREATE EXTENSION x;'",
            "waits for extensions",
            json!("CREATE EXTENSION x;"),
        ),
    ];
    for (restored, state, at, more, said, command) in cases {
        returned(&harness, &silent, restored, state, at, &[more]).await;
        let notice = above(of.clone()).await;
        let is_grave = matches!(state, "waiting" | "error");
        let tone = if is_grave { "warning" } else { "info" };
        assert_eq!(
            json!([notice["tone"], notice["command"]]),
            json!([tone, command]),
            "{notice}"
        );
        let text = notice["text"].as_str().expect("a text");
        for said in said.split('|') {
            assert!(text.contains(said), "{text}");
        }
        assert_eq!(text.contains("unfinished"), restored == "shop_5", "{text}");
    }
    for scope in [json!({ "server": silent }), json!({})] {
        assert_eq!(above(scope).await["command"], "CREATE EXTENSION x;");
    }
    let other = json!({ "server": silent, "database": "blog" });
    assert_eq!(above(other).await, Value::Null);
    execute(
        &harness,
        "DELETE FROM hosting_backup_return WHERE restored <> 'shop_3'",
    )
    .await;
    assert_eq!(above(json!({})).await, Value::Null);
    harness.clock().set(instant("2026-09-28T01:00:00Z"));
    assert_eq!(above(of).await, Value::Null);
    harness.finish().await;
}

async fn unreachable(harness: &Harness) -> String {
    let id = Id::generate().to_string();
    let server = REMOTE.replace("'remote'", &format!("'{id}'"));
    execute(harness, &server).await;
    id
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

    let grant = format!("GRANT pg_read_all_data TO \"{}\";", remote.login());
    let shut = (json!("closed"), vec![grant.clone()]);
    let readable = (json!("readable"), Vec::new());
    assert_eq!(checked(&harness, &remote, &closed).await, shut);
    assert_eq!(checked(&harness, &remote, &open).await, readable);
    execute(&harness, &grant).await;
    assert_eq!(checked(&harness, &remote, &closed).await, readable);
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
#[ignore = "runs pg_dump and pg_restore against a live server"]
async fn a_copy_from_the_storage_comes_back_beside_its_database_and_a_stopped_return_leaves_nothing()
 {
    let site = Site::new();
    let harness = started(&site).await;
    let remote = ready(&harness).await;
    reached(&harness).await;
    ruled(&harness, &remote.server, 0, 5).await;
    let (app, shop, slow) = (remote.name("app"), remote.name("shop"), remote.name("slow"));
    execute(&harness, &format!("CREATE ROLE \"{app}\" LOGIN")).await;
    for database in [&shop, &slow] {
        let create = format!("CREATE DATABASE \"{database}\" OWNER \"{app}\"");
        execute(&harness, &create).await;
        execute_inside(
            database,
            "CREATE TABLE ledger AS SELECT generate_series(1, 3) AS id",
        )
        .await;
    }
    execute_inside(
        &slow,
        "CREATE FUNCTION nap() RETURNS int LANGUAGE plpgsql AS $body$ BEGIN \
        IF session_user LIKE 'keel\\_restore\\_%' THEN PERFORM pg_sleep(120); END IF; \
        RETURN 1; END $body$; \
        CREATE MATERIALIZED VIEW counted AS SELECT public.nap() AS n",
    )
    .await;
    let grant = format!(
        "GRANT SELECT ON ALL TABLES IN SCHEMA public TO \"{}\"",
        remote.login()
    );
    for database in [&shop, &slow] {
        execute_inside(database, &grant).await;
    }
    let outcomes = copied(&harness, &remote, &[&shop, &slow]).await;
    assert_eq!(outcomes, ["active -", "active -"]);
    eventually("both copies arrive", async || {
        rows(&harness, "SELECT state FROM backup_copy").await == ["stored", "stored"]
    })
    .await;
    run_job(&harness, SCHEDULED_JOB).await;
    assert!(files(&harness).is_empty());
    let ids = "SELECT id FROM hosting_backup_database ORDER BY database";
    let ids = rows(&harness, ids).await;
    let restored = async || {
        let sql = "SELECT restored FROM hosting_backup_return ORDER BY restored";
        rows(&harness, sql).await
    };

    put_back(&harness, &ids[0]).await;
    put_back(&harness, &ids[0]).await;
    let names = restored().await;
    let [first, second] = names.as_slice() else {
        panic!("{names:?}");
    };
    assert!(first.starts_with(&format!("{shop}_restored_")), "{first}");
    assert_eq!(second, &format!("{first}_2"));
    let done = [first, second].map(|name| format!("{name} done - false"));
    assert_eq!(rows(&harness, RETURNS).await, done);
    let told = "SELECT result_json->>'restored' FROM task_job WHERE function = 'hosting.backup.database.restore.apply' ORDER BY 1";
    assert_eq!(rows(&harness, told).await, names);
    for database in [&shop, first, second] {
        let ledger = inside(
            database,
            "SELECT string_agg(id::text, ' ' ORDER BY id) FROM ledger",
        );
        assert_eq!(ledger.await, "1 2 3", "{database}");
    }
    let commands = "SELECT commands FROM hosting_backup_return ORDER BY restored";
    let commands = rows(&harness, commands).await.swap_remove(0);
    assert!(commands.contains(&app), "{commands}");
    let ending = format!("datname = '{first}' AND pid <> pg_backend_pid();");
    assert!(commands.ends_with(&ending), "{commands}");

    let standing = databases(&harness, &remote).await;
    let begun = harness
        .call(Who::Admin, RESTORE, json!({ "id": ids[1] }))
        .await;
    data(&begun);
    let napping = "SELECT count(*)::text FROM pg_stat_activity WHERE usename LIKE 'keel\\_restore\\_%' AND wait_event = 'PgSleep'";
    eventually("the return of the slow database is under way", async || {
        rows(&harness, napping).await == ["1"]
    })
    .await;
    let task = "SELECT id FROM task_job WHERE function = 'hosting.backup.database.restore.apply' AND state = 'running'";
    let task = rows(&harness, task).await.concat();
    let stop = harness
        .call(Who::Admin, "task.cancel", json!({ "id": task }))
        .await;
    data(&stop);
    nothing_returns(&harness).await;
    let outcome = rows(&harness, RETURNS).await.swap_remove(2);
    assert!(outcome.starts_with(&slow), "{outcome}");
    assert!(
        outcome.ends_with(" error task.error.cancelled true"),
        "{outcome}"
    );
    assert_eq!(databases(&harness, &remote).await, standing);
    let roles = format!(
        "SELECT rolname FROM pg_roles WHERE rolname LIKE 'keel\\_restore\\_%' OR rolname LIKE '{slow}\\_restored%'"
    );
    assert!(rows(&harness, &roles).await.is_empty());
    assert!(files(&harness).is_empty());
    nothing_says(&harness, remote.password()).await;
    clean(&harness, &remote).await;
    harness.finish().await;
}
