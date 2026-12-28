use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::system::SecretCipher;
use keel::types::ErrorCode;
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::backup::{
    DATABASE, DOWNLOAD_ROUTE, SCHEDULED_JOB, archive, created, hosted, leftovers, panel_of,
    state_is,
};
use crate::backup_rules::{
    CONNECTED, STORAGE, arrived, instant, neighbour, refused, ruled, started, taken,
};
use crate::rebuild::{LOST, REBUILD, STATES};
use crate::remote::execute;
use crate::restored::lose;
use crate::stops::switch;
use crate::support::{Site, composed_data, data, eventually, rows, run_job};

const PREVIEW: &str = "hosting.backup.preview";
const RESTORE: &str = "hosting.backup.restore";
const DOWNLOAD: &str = "hosting.backup.download";
const UNFETCHED: &str = "hosting.backup.error.unfetched";
const INDEX: &str = "<?php echo 'shop';";
const DETAILS: [&str; 4] = ["127.0.0.1", "Cellar", "copies", "backup.storage"];
const RESTORES: &str =
    "SELECT count(*)::text FROM task_job WHERE function = 'hosting.backup.apply'";

#[derive(Default)]
struct Storage {
    object: Mutex<Option<Vec<u8>>>,
    is_held: AtomicBool,
    asked: AtomicUsize,
}

impl Storage {
    fn put(&self, object: Option<Vec<u8>>) -> Option<Vec<u8>> {
        let mut held = self.object.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *held, object)
    }

    fn object(&self) -> Option<Vec<u8>> {
        let held = self.object.lock().unwrap_or_else(PoisonError::into_inner);
        held.clone()
    }

    fn hold(&self, is_held: bool) {
        self.is_held.store(is_held, Ordering::SeqCst);
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    async fn answer(&self, mut socket: TcpStream) -> io::Result<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await?);
        }
        self.asked.fetch_add(1, Ordering::SeqCst);
        let (status, object) = match self.object() {
            Some(object) => ("200 OK", object),
            None => (
                "404 Not Found",
                b"<Error><Code>NoSuchBucket</Code></Error>".to_vec(),
            ),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"one\"\r\nContent-Length: {}\r\n\r\n",
            object.len()
        );
        let (first, rest) = object.split_at(object.len() / 2);
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(first).await?;
        while self.is_held.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        socket.write_all(rest).await
    }
}

async fn only_stored(harness: &Harness, site: &Site, site_id: &str) -> (Arc<Storage>, String) {
    execute(harness, CONNECTED).await;
    ruled(harness, 0, 5).await;
    let id = taken(harness, site_id).await;
    let storage = Arc::new(Storage::default());
    storage.put(Some(fs::read(archive(site, &id)).expect("the archive")));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let address = listener.local_addr().expect("an address");
    let serving = Arc::clone(&storage);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let storage = Arc::clone(&serving);
            tokio::spawn(async move { storage.answer(socket).await });
        }
    });
    let secret = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the kernel seals with the data key")
        .seal(b"hunter2-hunter2")
        .expect("a sealed secret");
    let reached = format!(
        "UPDATE backup_storage SET endpoint = 'http://{address}', prefix = 'panel', secret_sealed = '{secret}'"
    );
    execute(harness, &reached).await;

    arrived(harness, &id).await;
    run_job(harness, SCHEDULED_JOB).await;
    assert!(!archive(site, &id).exists());
    (storage, id)
}

fn task_of(reply: &Reply) -> String {
    let task = data(reply)["task"]["id"].as_str().expect("a task");
    task.to_owned()
}

async fn ended(harness: &Harness, reply: &Reply) -> String {
    let sql = format!(
        "SELECT state || ' ' || coalesce(error_json->>'key', '-') FROM task_job WHERE id = '{}' AND state NOT IN ('queued', 'running')",
        task_of(reply)
    );
    let mut seen = String::new();
    eventually("the restore ends", async || {
        seen = rows(harness, &sql).await.concat();
        !seen.is_empty()
    })
    .await;
    seen
}

async fn detail(harness: &Harness, who: Who, reply: &Reply) -> String {
    let task = json!({ "id": task_of(reply) });
    let task = harness.call(who, "task.get", task).await;
    data(&task).to_string()
}

async fn landing(site: &Site) -> String {
    eventually("the copy begins to arrive", async || {
        leftovers(site, "transfer").len() == 1
    })
    .await;
    leftovers(site, "transfer").concat()
}

#[tokio::test]
async fn a_backup_that_is_only_in_the_storage_is_downloaded_and_put_back_from_there() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let (storage, id) = only_stored(&harness, &site, &site_id).await;
    let pick = json!({ "id": id });

    let preview = harness.call(Who::A1, PREVIEW, pick.clone()).await;
    let text = data(&preview)["text"].as_str().expect("a text");
    assert!(
        text.contains("fetched from the storage first, 1 MiB"),
        "{text}"
    );

    let http = harness.http().await;
    let route = format!("{DOWNLOAD_ROUTE}?id={id}");
    let unrelated = http.get(Who::Unrelated, &route).await;
    assert_eq!(unrelated.status, 404, "{}", unrelated.body);
    assert_eq!(storage.asked(), 0);
    let answer = http.get(Who::A1, &route).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let packed = storage.object().expect("the copy");
    let size = packed.len().to_string();
    assert_eq!(answer.header("content-length"), Some(size.as_str()));
    let reply = harness.call(Who::A1, DOWNLOAD, pick.clone()).await;
    let body = reply.download.expect("a body").collect().await;
    assert!(body.expect("the whole archive") == packed);

    execute(&harness, "UPDATE hosting_backup SET local = true").await;
    fs::write(root.join("index.php"), "defaced").expect("a changed index");
    storage.hold(true);
    let reply = harness.call(Who::A1, RESTORE, pick).await;
    let name = landing(&site).await;
    assert!(
        name.starts_with("keel-panel-") && name.ends_with(".tar.zst") && !name.contains(&id),
        "{name}"
    );
    storage.hold(false);
    assert_eq!(ended(&harness, &reply).await, "done -");
    let index = fs::read_to_string(root.join("index.php")).expect("the index");
    assert_eq!(index, INDEX);
    assert!(leftovers(&site, "transfer").is_empty());
    let journal = detail(&harness, Who::A1, &reply).await;
    for line in ["is taken from the storage", "has arrived from the storage"] {
        assert!(journal.contains(line), "{journal}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_copy_that_does_not_come_back_or_is_not_the_one_recorded_changes_nothing() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let (storage, id) = only_stored(&harness, &site, &site_id).await;
    let pick = json!({ "id": id });
    fs::write(root.join("index.php"), "defaced").expect("a changed index");
    let restored = async |who: Who| {
        let reply = harness.call(who, RESTORE, pick.clone()).await;
        let end = ended(&harness, &reply).await;
        assert!(leftovers(&site, "transfer").is_empty(), "{end}");
        let index = fs::read_to_string(root.join("index.php")).expect("the index");
        assert_eq!(index, "defaced", "{end}");
        (end, detail(&harness, who, &reply).await)
    };

    let packed = storage.put(None);
    let (end, task) = restored(Who::A1).await;
    assert_eq!(end, format!("failed {UNFETCHED}"));
    let download = harness.call(Who::A1, DOWNLOAD, pick.clone()).await;
    let error = download.error().expect("a storage without the copy");
    assert_eq!(error.key, UNFETCHED);
    for told in [task, format!("{error:?}")] {
        for detail in DETAILS {
            assert!(!told.contains(detail), "{detail}: {told}");
        }
    }
    let (end, task) = restored(Who::Admin).await;
    assert_eq!(end, "failed backup.storage.error.no_bucket");
    assert!(task.contains("copies"), "{task}");

    storage.put(packed);
    let huge = "UPDATE backup_copy SET size = bytes + 1125899906842624";
    execute(&harness, huge).await;
    let (end, _) = restored(Who::A1).await;
    assert_eq!(end, "failed backup.copy.error.space");
    execute(&harness, "UPDATE backup_copy SET size = bytes").await;
    execute(&harness, "UPDATE hosting_backup SET digest = tag").await;
    let (end, _) = restored(Who::A1).await;
    assert_eq!(end, "failed host.error.policy");

    storage.hold(true);
    let reply = harness.call(Who::A1, RESTORE, pick.clone()).await;
    landing(&site).await;
    let everywhere = json!({ "ids": [id], "everywhere": true });
    let deleted = harness.call(Who::A1, "hosting.backup.delete", everywhere);
    assert_eq!(data(&deleted.await)["deleted"], 1);
    storage.hold(false);
    let end = ended(&harness, &reply).await;
    assert_eq!(end, "failed hosting.backup.error.id");
    assert!(leftovers(&site, "transfer").is_empty());
    let index = fs::read_to_string(root.join("index.php")).expect("the index");
    assert_eq!(index, "defaced");
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_of_another_server_comes_back_with_its_database_and_the_journal_says_so() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let (_, id) = only_stored(&harness, &site, &site_id).await;
    let foreign = "the copy was made by another server";
    let dumped = format!("-- dump of {DATABASE}");

    for (tag, is_foreign) in [("tag", false), ("digest", true), ("NULL", true)] {
        execute(&harness, &format!("UPDATE hosting_backup SET tag = {tag}")).await;
        fs::write(root.join("index.php"), "defaced").expect("a changed index");
        let before = site.calls().len();
        let reply = harness.call(Who::A1, RESTORE, json!({ "id": id })).await;
        assert_eq!(ended(&harness, &reply).await, "done -", "{tag}");
        let index = fs::read_to_string(root.join("index.php")).expect("the index");
        assert_eq!(index, INDEX, "{tag}");
        let calls = &site.calls()[before..];
        assert!(calls.contains(&dumped), "{calls:?}");
        let journal = detail(&harness, Who::A1, &reply).await;
        assert_eq!(journal.contains(foreign), is_foreign, "{journal}");
        assert!(leftovers(&site, "dumps").is_empty(), "{tag}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_backup_without_a_digest_and_one_that_is_nowhere_are_refused_before_a_task() {
    let site = Site::new();
    let harness = started(&site).await;
    let (site_id, _) = hosted(&harness, &site).await;
    let (storage, id) = only_stored(&harness, &site, &site_id).await;
    let refusals = async |functions: &[&str], key: &str| {
        for function in functions {
            let refusal = refused(&harness, Who::A1, function, json!({ "id": id })).await;
            assert_eq!(refusal, (ErrorCode::Conflict, key.to_owned()), "{function}");
        }
    };

    execute(&harness, "UPDATE hosting_backup SET digest = NULL").await;
    let untagged = "hosting.backup.error.untagged";
    refusals(&[PREVIEW, RESTORE], untagged).await;
    assert_eq!(storage.asked(), 0);
    let reply = harness.call(Who::A1, DOWNLOAD, json!({ "id": id })).await;
    let body = reply.download.expect("a body").collect().await;
    assert!(body.ok() == storage.object());
    let asked = storage.asked();

    let ids = json!({ "ids": [STORAGE] });
    let gone = harness.call(Who::Admin, "backup.storage.delete", ids).await;
    assert_eq!(data(&gone)["deleted"], 1);
    let nowhere = "hosting.backup.error.not_here";
    refusals(&[PREVIEW, RESTORE, DOWNLOAD], nowhere).await;
    assert_eq!(storage.asked(), asked);
    assert_eq!(rows(&harness, RESTORES).await, ["0"]);
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_cancelled_stopped_or_paused_while_its_copy_arrives_leaves_no_file() {
    let site = Site::new();
    let at = Some(instant("2026-09-26T02:30:00Z"));
    let harness = panel_of(&site, composed_data(&site), at).await;
    let (site_id, root) = hosted(&harness, &site).await;
    let database = json!({ "name": DATABASE });
    let database = created(&harness, "hosting.database.create", database).await;
    state_is(&harness, "hosting_database", &database, "active").await;
    let (storage, id) = only_stored(&harness, &site, &site_id).await;
    let pick = json!({ "id": id });
    fs::write(root.join("index.php"), "defaced").expect("a changed index");

    storage.hold(true);
    let cancelled = harness.call(Who::A1, RESTORE, pick.clone()).await;
    landing(&site).await;
    let task = json!({ "id": task_of(&cancelled) });
    data(&harness.call(Who::A1, "task.cancel", task).await);
    let end = ended(&harness, &cancelled).await;
    assert!(end.starts_with("cancelled "), "{end}");
    assert!(leftovers(&site, "transfer").is_empty());

    let stopped = harness.call(Who::A1, RESTORE, pick.clone()).await;
    landing(&site).await;
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let quiesced = drain.quiesce(Id::generate()).await.expect("a drain");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    let interrupted = "interrupted task.error.interrupted";
    assert_eq!(ended(&harness, &stopped).await, interrupted);
    assert!(leftovers(&site, "transfer").is_empty());
    drain.resume().expect("the queue goes on");

    let paused = harness.call(Who::A1, RESTORE, pick).await;
    landing(&site).await;
    switch(&harness, "off", "hosting.database").await;
    storage.hold(false);
    let off = "failed hosting.backup.error.databases_off";
    assert_eq!(ended(&harness, &paused).await, off);
    assert!(leftovers(&site, "transfer").is_empty());
    let index = fs::read_to_string(root.join("index.php")).expect("the index");
    assert_eq!(index, "defaced");
    harness.finish().await;
}

#[tokio::test]
async fn a_restore_of_all_sites_goes_on_after_a_stop_and_a_cancel_fails_only_the_site_it_fetches() {
    let site = Site::new();
    let harness = started(&site).await;
    let (shop, _) = hosted(&harness, &site).await;
    let old = neighbour(&harness, "old.example.org").await;
    taken(&harness, &old).await;
    let (storage, _) = only_stored(&harness, &site, &shop).await;
    execute(&harness, "UPDATE backup_storage SET state = 'works'").await;
    execute(&harness, LOST).await;
    lose(&site, "shop");

    storage.hold(true);
    let press = async || harness.call(Who::Admin, REBUILD, json!({})).await;
    let first = press().await;
    landing(&site).await;
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let quiesced = drain.quiesce(Id::generate()).await.expect("a drain");
    assert!(quiesced.still_running.is_empty(), "{quiesced:?}");
    assert!(leftovers(&site, "transfer").is_empty());
    let middle = ["old.example.org queued", "shop.example.org running"];
    assert_eq!(rows(&harness, STATES).await, middle);

    drain.resume().expect("the queue goes on");
    landing(&site).await;
    assert_eq!(rows(&harness, STATES).await, middle);
    let task = json!({ "id": task_of(&first) });
    data(&harness.call(Who::Admin, "task.cancel", task).await);
    let end = ended(&harness, &first).await;
    assert!(end.starts_with("cancelled "), "{end}");
    assert!(leftovers(&site, "transfer").is_empty());
    assert_eq!(
        rows(&harness, STATES).await,
        [
            "old.example.org waiting",
            "shop.example.org failed hosting.backup.rebuild.error.stopped"
        ]
    );

    storage.hold(false);
    let second = press().await;
    assert_eq!(ended(&harness, &second).await, "done -");
    assert_eq!(
        rows(&harness, STATES).await,
        ["old.example.org done", "shop.example.org done"]
    );
    harness.finish().await;
}
