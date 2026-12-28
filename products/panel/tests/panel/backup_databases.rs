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
const SAID: &str = "SELECT t::text FROM hosting_backup_rule t UNION ALL SELECT t::text FROM notify_problem t UNION ALL SELECT t::text FROM hosting_backup_database t UNION ALL SELECT t::text FROM task_job t UNION ALL SELECT t::text FROM task_step t UNION ALL SELECT t::text FROM backup_copy t UNION ALL SELECT t::text FROM keel_outbox t";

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
