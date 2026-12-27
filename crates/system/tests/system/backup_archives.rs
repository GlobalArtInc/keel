use std::path::{Path, PathBuf};

use keel_sdk::chrono::Duration as Span;
use keel_sdk::prelude::*;
use keel_sdk::system::{Backups, TaskRunner};
use keel_sdk::types::{ErrorCode, Scope, TaskState};
use keel_system::backup::schedule::{EDIT, RUN, TAKE, TEND};
use keel_system::backup::{APPLY, DELETE, DOWNLOAD, ERROR_NOT_FOUND, LIST, PREVIEW, RESTORE};
use keel_system::tasks::api::Drain;
use keel_testkit::{Reply, Who};

use crate::backup_copies::{Stand, limited, modules, sealing};
use crate::backup_storages::{data, refused};

const COPIES: &str = "SELECT state FROM backup_copy";
const FILES: &str = "SELECT file FROM backup_archive ORDER BY created_at";
const ROWS: &str = "SELECT concat_ws('|', (SELECT count(*) FROM backup_archive), (SELECT count(*) FROM backup_copy))";
const BY_HAND: &str = "by-hand.tar.zst";
const USED: &str = "backup.delete.error.used";
const AWAITED: &str = "backup.delete.error.awaited";
const NOON: &str = "2026-09-21T12:10:00Z";

async fn standing() -> Stand {
    let builder = modules().clock(NOON.parse().expect("an instant"));
    let stand = Stand::of(builder, sealing()).await;
    let key = format!("{}\n", stand.harness.key().to_hex());
    std::fs::write(stand.harness.data_dir().join("secret.key"), key).expect("the key is written");
    keeps(&stand, 1).await;
    stand
}

async fn keeps(stand: &Stand, here: u32) {
    let form = json!({
        "enabled": true, "schedule": "0 2 * * *", "customerData": false,
        "keepLocal": here, "storage": stand.id, "keepRemote": 5,
    });
    data(&stand.harness, EDIT, form).await;
}

async fn sent(stand: &Stand) -> PathBuf {
    data(&stand.harness, RUN, json!({})).await;
    stand.until(COPIES, &["stored"]).await;
    let taken = format!("SELECT state FROM task_job WHERE function = '{TAKE}'");
    stand.until(&taken, &["done"]).await;
    directory(stand).join(stand.rows(FILES).await.remove(0))
}

async fn away(stand: &Stand, path: &Path) -> Vec<u8> {
    let text = std::fs::read(path).expect("the archive");
    keeps(stand, 0).await;
    stand.call(TEND, json!({})).await.expect("tends");
    assert!(!path.exists());
    text
}

async fn by_hand(stand: &Stand) -> PathBuf {
    let backups = stand.service::<dyn Backups>();
    let path = backups.directory().join(BY_HAND);
    backups.create(&path).await.expect("an archive");
    path
}

fn directory(stand: &Stand) -> PathBuf {
    stand.service::<dyn Backups>().directory()
}

fn left(stand: &Stand) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory(stand))
        .expect("the directory")
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.to_str().expect("a name").to_owned())
        .collect();
    names.sort();
    names
}

fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .expect("a name")
}

fn request(stand: &Stand) -> PathBuf {
    stand.harness.data_dir().join("restore.request")
}

fn pick(path: &Path) -> Value {
    json!({ "archive": name(path) })
}

async fn restoring(stand: &Stand, path: &Path) -> Id {
    let answer = data(&stand.harness, RESTORE, pick(path)).await;
    let id = answer["task"]["id"].as_str().expect("a task");
    id.parse().expect("an id")
}

async fn ended(stand: &Stand, task: Id) -> TaskState {
    let drain = stand.service::<Drain>();
    drain.wait(task).await.expect("the task ends")
}

async fn asked(stand: &Stand, path: &Path) -> Reply {
    let harness = &stand.harness;
    harness.call(Who::Admin, DOWNLOAD, pick(path)).await
}

async fn read(mut reply: Reply) -> Vec<u8> {
    let download = reply.download.take().expect("a file");
    download.collect().await.expect("bytes")
}

async fn deleted(stand: &Stand, paths: &[&Path]) -> Value {
    let names: Vec<&str> = paths.iter().map(|path| name(path)).collect();
    let answer = data(&stand.harness, DELETE, json!({ "ids": names })).await;
    data(&stand.harness, LIST, json!({})).await;
    answer
}

async fn kept(stand: &Stand, paths: &[&Path], why: &str) {
    let names: Vec<&str> = paths.iter().map(|path| name(path)).collect();
    let (files, rows, copies) = (left(stand), stand.rows(ROWS).await, stand.copies());
    for function in [PREVIEW, DELETE] {
        let refusal = refused(&stand.harness, function, json!({ "ids": names })).await;
        assert_eq!(refusal, (String::new(), why.to_owned()), "{function}");
    }
    let now = (left(stand), stand.rows(ROWS).await, stand.copies());
    assert_eq!(now, (files, rows, copies));
}

#[test]
fn a_download_gives_the_same_bytes_from_the_disk_and_from_the_storage() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        let here = read(asked(&stand, &path).await).await;
        let text = away(&stand, &path).await;
        assert!(here == text);

        let reply = asked(&stand, &path).await;
        kept(&stand, &[&path], USED).await;
        assert!(read(reply).await == text);
        assert!(left(&stand).is_empty());

        let mut reader = stand.harness.principal(Who::Admin).clone();
        reader.scope = Scope::ReadOnly;
        let reply = stand
            .harness
            .call_as_principal(&reader, DOWNLOAD, pick(&path))
            .await;
        let key = reply.error().map(|error| error.key.as_str());
        assert_eq!(key, Some("keel.error.token_read_only"));

        assert_eq!(deleted(&stand, &[&path]).await, json!({ "deleted": 1 }));
        let gone = refused(&stand.harness, DOWNLOAD, pick(&path)).await;
        assert_eq!(gone, (String::new(), ERROR_NOT_FOUND.to_owned()));
        stand.harness.finish().await;
    });
}

#[test]
fn a_copy_from_the_storage_is_an_archive_here_again_and_waits_for_the_next_start() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        let text = away(&stand, &path).await;

        let task = stand.silenced(restoring(&stand, &path)).await;
        kept(&stand, &[&path], USED).await;
        let cancelled = stand.service::<dyn TaskRunner>().cancel(task).await;
        cancelled.expect("is stopped");
        assert_eq!(ended(&stand, task).await, TaskState::Cancelled);
        assert!(left(&stand).is_empty() && !request(&stand).exists());

        let task = restoring(&stand, &path).await;
        assert_eq!(ended(&stand, task).await, TaskState::Done);
        assert!(std::fs::read(&path).expect("the archive") == text);
        assert_eq!(left(&stand), [name(&path)]);
        let asked = std::fs::read_to_string(request(&stand)).expect("a request");
        assert!(asked.contains(name(&path)), "{asked}");
        let listed = data(&stand.harness, LIST, json!({})).await;
        assert_eq!(listed["total"], json!(1));
        assert_eq!(listed["data"][0]["places"], json!(["Server", "copies"]));

        let other = by_hand(&stand).await;
        kept(&stand, &[&other, &path], AWAITED).await;
        stand.harness.finish().await;
    });
}

#[test]
fn a_damaged_copy_leaves_neither_an_archive_nor_a_request() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        away(&stand, &path).await;
        stand.damage();
        let task = restoring(&stand, &path).await;
        assert_eq!(ended(&stand, task).await, TaskState::Failed);
        assert!(left(&stand).is_empty() && !request(&stand).exists());

        std::fs::write(&path, "another file").expect("a file");
        let refusal = refused(&stand.harness, RESTORE, pick(&path)).await;
        assert_eq!(refusal.1, "backup.restore.error.covered");
        assert_eq!(std::fs::read(&path).expect("a file"), b"another file");
        let tasks = format!("SELECT count(*)::text FROM task_job WHERE function = '{APPLY}'");
        assert_eq!(stand.rows(&tasks).await, ["1"]);
        stand.harness.finish().await;
    });
}

#[test]
fn a_deletion_takes_the_file_the_object_and_the_row() {
    limited(async || {
        let stand = standing().await;
        let path = sent(&stand).await;
        stand.harness.clock().advance(Span::seconds(1));
        let other = by_hand(&stand).await;
        assert_eq!(stand.copies().len(), 2);

        let one = json!({ "ids": [name(&other)] });
        let preview = data(&stand.harness, PREVIEW, one).await;
        assert_eq!(
            preview["text"],
            json!("Copies deleted from this server: 1.")
        );
        assert_eq!(preview["banner"], Value::Null);
        assert_eq!(deleted(&stand, &[&other]).await, json!({ "deleted": 1 }));
        assert_eq!(left(&stand), [name(&path)]);
        assert_eq!(stand.rows(ROWS).await, ["1|1"]);

        let last = json!({ "ids": [name(&path), name(&path)] });
        let preview = data(&stand.harness, PREVIEW, last).await;
        assert_eq!(
            preview["text"],
            json!(
                "Copies deleted from this server: 1. Copies deleted from the storages (copies): 1."
            )
        );
        assert_eq!(preview["items"], json!([name(&path)]));
        assert_eq!(preview["banner_status"], json!("warning"));
        assert_eq!(
            preview["banner"],
            json!("No whole copy of the panel is left after this.")
        );
        for function in [DOWNLOAD, RESTORE, PREVIEW, DELETE] {
            let params = json!({ "archive": name(&path), "ids": [name(&path)] });
            let reply = stand.harness.call(Who::Reseller, function, params).await;
            let code = reply.error().map(|error| error.code);
            assert_eq!(code, Some(ErrorCode::Forbidden), "{function}");
        }
        assert_eq!(deleted(&stand, &[&path]).await, json!({ "deleted": 1 }));
        assert!(left(&stand).is_empty());
        stand.until(ROWS, &["0|0"]).await;
        assert!(stand.copies().is_empty());
        stand.harness.finish().await;
    });
}
