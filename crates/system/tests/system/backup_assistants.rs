use std::path::{Path, PathBuf};

use keel_sdk::chrono::TimeDelta;
use keel_sdk::prelude::*;
use keel_sdk::system::{TaskRunner, TaskSpec};
use keel_sdk::types::{AssistantRight, TaskState};
use keel_system::audit;
use keel_system::audit::api::Flush;
use keel_system::backup::schedule::RUN;
use keel_system::backup::{
    CLASS, CREATE, ERROR_DAILY, ERROR_RECENT, ERROR_SPACE, ERROR_UNMEASURED, MODULE,
};
use keel_testkit::{CallOptions, Harness, Reply, Who, tokio};

use crate::backup::{detail_of, foreign_manifest, run, task_of, wait_final, write_archive};

const EXISTS: &str = "keel.error.backup_exists";
const CREATED: &str = "SELECT state FROM task_job WHERE function = 'backup.create'";

async fn boot() -> Harness {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&audit::MODULE)
        .module(&MODULE)
        .boot()
        .await
}

async fn asked(harness: &Harness, assistant: &Principal, key: &str, request: &str) -> Reply {
    let options = CallOptions {
        request_id: Some(request.to_owned()),
        idempotency_key: Some(key.to_owned()),
        ..CallOptions::default()
    };
    harness
        .call_with(assistant, CREATE, json!({}), options)
        .await
}

fn refusal(reply: &Reply) -> &str {
    match reply.error() {
        Some(error) => &error.key,
        None => panic!("a refusal was expected, got {:?}", reply.data()),
    }
}

async fn created(harness: &Harness) -> Vec<String> {
    harness.database().rows(CREATED).await
}

async fn flush(harness: &Harness) {
    harness
        .registry()
        .services()
        .get::<Flush>()
        .expect("the audit module provides it")
        .flush()
        .await
        .expect("the worker answers the flush");
}

fn backups(harness: &Harness) -> PathBuf {
    harness.data_dir().join("backups")
}

fn taken_before(harness: &Harness, directory: &Path, name: &str, hours: i64) {
    let mut manifest = foreign_manifest(keel_system::VERSION, "demo");
    manifest.at = harness.clock().now() - TimeDelta::hours(hours);
    write_archive(directory, name, &manifest);
}

fn taken(harness: &Harness, directory: &Path) {
    let at = harness.clock().now().format("%Y%m%dT%H%M%SZ");
    let name = format!("keel-{}-{at}.tar.zst", keel_system::VERSION);
    std::fs::create_dir_all(directory.join(name)).expect("the name is taken");
}

async fn queued(harness: &Harness) -> Id {
    harness
        .registry()
        .services()
        .get::<dyn TaskRunner>()
        .expect("the tasks module provides it")
        .spawn(TaskSpec {
            function: CREATE.to_owned(),
            params: json!({}),
            principal: harness.assistant(Who::Admin, &[AssistantRight::Change]),
            class: CLASS.to_owned(),
            sequence: Vec::new(),
            resumable: false,
            request_id: Some("req-queued".to_owned()),
        })
        .await
        .expect("the gate admits the right to change")
}

#[tokio::test]
async fn an_assistant_backs_up_only_over_an_older_archive_and_a_repeat_brings_the_same_task() {
    let harness = boot().await;
    let assistant = harness.assistant(Who::Admin, &[AssistantRight::Change]);
    let first = asked(&harness, &assistant, "first", "req-none").await;
    assert_eq!(refusal(&first), ERROR_UNMEASURED);
    assert_eq!(created(&harness).await, Vec::<String>::new());

    run(&harness, CREATE, json!({})).await;
    let recent = asked(&harness, &assistant, "first", "req-recent").await;
    assert_eq!(refusal(&recent), ERROR_RECENT);
    assert_eq!(created(&harness).await, ["done"]);

    harness
        .clock()
        .advance(TimeDelta::hours(1) + TimeDelta::seconds(1));
    let started = asked(&harness, &assistant, "first", "req-backup").await;
    let task = task_of(&started);
    assert_eq!(wait_final(&harness, task).await, TaskState::Done);
    let repeated = asked(&harness, &assistant, "first", "req-repeat").await;
    assert_eq!(task_of(&repeated), task);
    let second = asked(&harness, &assistant, "second", "req-second").await;
    assert_eq!(refusal(&second), ERROR_RECENT);
    assert_eq!(created(&harness).await, ["done", "done"]);
    flush(&harness).await;
    assert_eq!(harness.unmarked("req-backup").await, Vec::<String>::new());

    harness.clock().advance(TimeDelta::seconds(1));
    run(&harness, CREATE, json!({})).await;
    harness.finish().await;
}

#[tokio::test]
async fn three_archives_by_hand_in_a_day_end_the_backups_of_an_assistant_and_scheduled_ones_do_not_count()
 {
    let harness = boot().await;
    let assistant = harness.assistant(Who::Admin, &[AssistantRight::Change]);
    run(&harness, RUN, json!({})).await;
    assert_eq!(
        harness
            .database()
            .rows("SELECT count(*)::text FROM backup_archive")
            .await,
        ["1"]
    );
    harness.clock().advance(TimeDelta::hours(2));
    taken_before(&harness, &backups(&harness), "one.tar.zst", 3);
    taken_before(&harness, &backups(&harness), "two.tar.zst", 4);

    let third = asked(&harness, &assistant, "third", "req-third").await;
    assert_eq!(wait_final(&harness, task_of(&third)).await, TaskState::Done);
    harness.clock().advance(TimeDelta::hours(2));
    let fourth = asked(&harness, &assistant, "fourth", "req-fourth").await;
    assert_eq!(refusal(&fourth), ERROR_DAILY);
    assert_eq!(created(&harness).await, ["done"]);

    run(&harness, CREATE, json!({})).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_assistant_needs_room_for_ten_of_the_newest_archive_and_archives_it_can_read() {
    let harness = boot().await;
    let assistant = harness.assistant(Who::Admin, &[AssistantRight::Change]);
    let directory = backups(&harness);
    taken_before(&harness, &directory, "huge.tar.zst", 2);
    std::fs::OpenOptions::new()
        .write(true)
        .open(directory.join("huge.tar.zst"))
        .and_then(|file| file.set_len(1 << 43))
        .expect("a sparse archive");
    let huge = asked(&harness, &assistant, "huge", "req-huge").await;
    assert_eq!(refusal(&huge), ERROR_SPACE);

    std::fs::remove_file(directory.join("huge.tar.zst")).expect("the archive is removed");
    taken_before(&harness, &directory, "sound.tar.zst", 2);
    std::fs::write(directory.join("broken.tar.zst"), "not an archive").expect("a broken file");
    let broken = asked(&harness, &assistant, "broken", "req-broken").await;
    assert_eq!(refusal(&broken), ERROR_UNMEASURED);
    assert_eq!(created(&harness).await, Vec::<String>::new());

    run(&harness, CREATE, json!({})).await;
    harness.finish().await;
}

#[tokio::test]
async fn attempts_that_failed_hold_every_assistant_back_and_no_person() {
    let harness = boot().await;
    let directory = backups(&harness);
    taken_before(&harness, &directory, "old.tar.zst", 48);
    for turn in 1..=3 {
        taken(&harness, &directory);
        let assistant = harness.assistant(Who::Admin, &[AssistantRight::Change]);
        let key = format!("turn-{turn}");
        let started = asked(&harness, &assistant, &key, "req-turn").await;
        let task = task_of(&started);
        assert_eq!(wait_final(&harness, task).await, TaskState::Failed);
        let repeated = asked(&harness, &assistant, &key, "req-repeat").await;
        assert_eq!(task_of(&repeated), task);
        let other = harness.assistant(Who::Admin, &[AssistantRight::Change]);
        let soon = asked(&harness, &other, "soon", "req-soon").await;
        assert_eq!(refusal(&soon), ERROR_RECENT);
        harness
            .clock()
            .advance(TimeDelta::hours(1) + TimeDelta::seconds(1));
    }
    let assistant = harness.assistant(Who::Admin, &[AssistantRight::Change]);
    let fourth = asked(&harness, &assistant, "fourth", "req-fourth").await;
    assert_eq!(refusal(&fourth), ERROR_DAILY);
    assert_eq!(created(&harness).await, ["failed"; 3]);

    run(&harness, CREATE, json!({})).await;
    harness.finish().await;
}

#[tokio::test]
async fn of_two_queued_backups_of_assistants_only_the_first_is_tried() {
    let harness = boot().await;
    let directory = backups(&harness);
    taken_before(&harness, &directory, "old.tar.zst", 48);
    taken(&harness, &directory);
    harness.clock().advance(TimeDelta::seconds(1));
    taken(&harness, &directory);
    harness.clock().advance(TimeDelta::seconds(-1));
    let first = queued(&harness).await;
    harness.clock().advance(TimeDelta::seconds(1));
    let second = queued(&harness).await;
    for (task, key) in [(first, EXISTS), (second, ERROR_RECENT)] {
        assert_eq!(wait_final(&harness, task).await, TaskState::Failed);
        let detail = detail_of(&harness, task).await;
        assert_eq!(detail["error"]["key"], json!(key), "{detail}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_queued_backup_of_an_assistant_is_measured_again_when_it_starts() {
    let harness = boot().await;
    run(&harness, CREATE, json!({})).await;
    let queued = queued(&harness).await;
    assert_eq!(wait_final(&harness, queued).await, TaskState::Failed);
    let detail = detail_of(&harness, queued).await;
    assert_eq!(detail["error"]["key"], json!(ERROR_RECENT), "{detail}");
    let written = std::fs::read_dir(backups(&harness))
        .expect("the backup directory")
        .count();
    assert_eq!(written, 1);
    harness.finish().await;
}
