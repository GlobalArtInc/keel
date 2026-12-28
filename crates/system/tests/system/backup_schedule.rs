use std::collections::BTreeMap;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use keel_sdk::chrono::Duration as Span;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::serde_json;
use keel_sdk::system::{Backups, SecretCipher, TaskRunner};
use keel_sdk::types::{ErrorCode, TaskState};
use keel_system::backup::schedule::{DUE, EDIT, GET, RUN, STORAGES, TAKE, TEND};
use keel_system::backup::storage::{DELETE, PREVIEW};
use keel_system::backup::{APPLY, LIST, RESTORE};
use keel_system::tasks::api::Drain;
use keel_testkit::{Key, Passphrase, Restore, SEALED_KEY_FILE, SealedKey, Who, tokio};

use crate::backup_copies::{BLOCKED, PASSWORD, Stand, commit, limited, modules, sealing};
use crate::backup_storages::{data, refused, with};

const COPIES: &str = "SELECT state FROM backup_copy";
const ARCHIVES: &str = "SELECT count(*)::text FROM backup_archive";
const FILES: &str = "SELECT file FROM backup_archive ORDER BY created_at";
const ERROR: &str = "SELECT COALESCE(error, '') FROM backup_schedule";
const LAST: &str = "SELECT concat_ws('|', last_at, error, error_params) FROM backup_schedule";
const STOPPED: &str = "backup.schedule.error.stopped";
const NOON: &str = "2026-09-21T12:10:00Z";

async fn standing(changes: Value) -> Stand {
    let builder = modules().clock(NOON.parse().expect("an instant"));
    let stand = Stand::of(builder, changes).await;
    let key = format!("{}\n", stand.harness.key().to_hex());
    std::fs::write(stand.harness.data_dir().join("secret.key"), key).expect("the key is written");
    stand
}

fn form(storage: &Value) -> Value {
    json!({
        "enabled": true, "schedule": " 0  2 * * * ", "customerData": false,
        "keepLocal": 1, "storage": storage, "keepRemote": 1,
    })
}

fn at_home() -> Value {
    with(form(&Value::Null), json!({ "keepRemote": 0 }))
}

async fn taken(stand: &Stand, times: usize) {
    let done =
        format!("SELECT count(*)::text FROM task_job WHERE function = '{TAKE}' AND state = 'done'");
    stand.until(&done, &[&times.to_string()]).await;
}

async fn asked(stand: &Stand) -> Id {
    let task = data(&stand.harness, RUN, json!({})).await;
    let id = task["task"]["id"].as_str().expect("a task");
    id.parse().expect("an id")
}

async fn held_up(stand: &Stand) -> (Db, Id) {
    let held = stand.begin().await;
    held.execute_unprepared("LOCK TABLE backup_archive IN ACCESS EXCLUSIVE MODE")
        .await
        .expect("holds the table");
    let task = asked(stand).await;
    stand.until(BLOCKED, &["1"]).await;
    (held, task)
}

fn files_of(archive: &Path) -> BTreeMap<String, Vec<u8>> {
    let file = std::fs::File::open(archive).expect("the archive opens");
    let mut tar = tar::Archive::new(zstd::Decoder::new(file).expect("zstd"));
    let mut files = BTreeMap::new();
    for entry in tar.entries().expect("entries") {
        let mut entry = entry.expect("an entry");
        let name = entry.path().expect("a path").display().to_string();
        let mut text = Vec::new();
        entry.read_to_end(&mut text).expect("a file reads");
        files.insert(name, text);
    }
    files
}

fn holds(text: &[u8], secret: &str) -> bool {
    text.windows(secret.len())
        .any(|part| part == secret.as_bytes())
}

#[test]
fn a_scheduled_copy_reaches_the_storage_with_a_sealed_key_and_stays_listed_without_its_file() {
    limited(async || {
        let stand = standing(sealing()).await;
        let backups = stand.service::<dyn Backups>();
        let by_hand = backups.directory().join("by-hand.tar.zst");
        backups.create(&by_hand).await.expect("an archive");
        let form = form(&stand.id);
        let edited = data(&stand.harness, EDIT, form.clone()).await;
        assert_eq!(edited["schedule"], json!("0 2 * * *"));
        assert_eq!(edited["storageName"], json!("copies"));
        let choices = data(&stand.harness, STORAGES, json!({})).await;
        assert_eq!(choices["data"][0]["value"], stand.id);
        let batch = json!({ "ids": [stand.id] });
        let preview = data(&stand.harness, PREVIEW, batch).await;
        assert_eq!(preview["items"], json!(["Scheduled copies of the panel"]));

        asked(&stand).await;
        stand.until(COPIES, &["stored"]).await;
        taken(&stand, 1).await;
        let file = stand.rows(FILES).await.remove(0);
        let path = backups.directory().join(&file);
        let mode = |path: &Path| {
            let found = std::fs::metadata(path).expect("is there");
            found.permissions().mode() & 0o777
        };
        assert_eq!((mode(&path), mode(&backups.directory())), (0o600, 0o700));

        let sealed = stand
            .rows("SELECT identity_sealed FROM backup_storage_key")
            .await;
        let cipher = stand.service::<dyn SecretCipher>();
        let identity = cipher.open(&sealed[0]).expect("opens");
        let identity = String::from_utf8(identity).expect("a text");
        let key = std::fs::read_to_string(stand.harness.data_dir().join("secret.key"))
            .expect("the secret key");
        let files = files_of(&path);
        let kept: SealedKey =
            serde_json::from_slice(&files[&format!("data/{SEALED_KEY_FILE}")]).expect("a key");
        let opened = kept
            .open(&Passphrase::new(identity.as_str()))
            .expect("opens with the identity");
        assert!(opened == Key::parse_hex(&key).expect("a key"));
        for (name, text) in &files {
            for secret in [key.trim(), identity.as_str(), PASSWORD] {
                assert!(!holds(text, secret), "{name}");
            }
        }
        for table in [
            "task_job",
            "backup_schedule",
            "backup_archive",
            "keel_outbox",
        ] {
            let rows = format!("SELECT row_to_json(kept)::text FROM {table} AS kept");
            for row in stand.rows(&rows).await {
                for secret in [key.trim(), identity.as_str(), PASSWORD] {
                    assert!(!row.contains(secret), "{row}");
                }
            }
        }

        let nothing_here = with(form, json!({ "keepLocal": 0 }));
        data(&stand.harness, EDIT, nothing_here).await;
        stand.call(TEND, json!({})).await.expect("tends");
        assert!(!path.exists() && by_hand.exists());
        let listed = data(&stand.harness, LIST, json!({})).await;
        let rows = listed["data"].as_array().expect("rows");
        assert_eq!(rows.len(), 2);
        for (name, wanted) in [
            (
                file.as_str(),
                json!([false, ["copies"], null, true, false, "ready", true]),
            ),
            (
                "by-hand.tar.zst",
                json!([true, ["Server"], null, false, true, "ready", false]),
            ),
        ] {
            let row = rows.iter().find(|row| row["file"] == json!(name));
            let row = row.unwrap_or_else(|| panic!("{name} is not in {listed}"));
            let fields = [
                "here",
                "places",
                "sending",
                "scheduled",
                "customerData",
                "state",
                "secretKey",
            ];
            assert_eq!(json!(fields.map(|field| &row[field])), wanted);
        }
        stand.harness.finish().await;
    });
}

#[test]
fn a_time_missed_more_than_once_gives_one_copy() {
    limited(async || {
        let stand = standing(json!({})).await;
        data(&stand.harness, EDIT, at_home()).await;
        stand
            .run("UPDATE backup_schedule SET next_at = next_at - INTERVAL '3 days'")
            .await;
        for asked in [true, false] {
            let due = stand.call(DUE, json!({})).await.expect("is looked at");
            assert_eq!(due["asked"], json!(asked));
        }
        taken(&stand, 1).await;
        assert_eq!(stand.rows(ARCHIVES).await, ["1"]);
        assert!(stand.rows(COPIES).await.is_empty());
        let told = data(&stand.harness, LIST, json!({})).await;
        assert_eq!(told["data"][0]["secretKey"], json!(false));
        assert_eq!(told["data"][0]["places"], json!(["Server"]));

        let file = stand.rows(FILES).await.remove(0);
        let archive = stand.service::<dyn Backups>().directory().join(file);
        assert!(holds(
            &files_of(&archive)["db/backup_schedule.copy"],
            STOPPED
        ));
        let drain = stand.service::<Drain>();
        drain.quiesce(Id::generate()).await.expect("pauses");
        let harness = &stand.harness;
        let restore = Restore::open(&archive, harness.data_dir()).expect("opens");
        restore
            .database(
                harness.db(),
                Some(harness.key()),
                harness.registry().contributions(),
            )
            .await
            .expect("is restored");
        restore.close().expect("leaves nothing");
        drain.resume().expect("goes on");
        assert_eq!(stand.rows(ARCHIVES).await, ["0"]);
        assert_eq!(stand.rows(ERROR).await, [""]);
        stand.problems(&[]).await;
        stand.harness.finish().await;
    });
}

#[test]
fn numbers_chosen_during_a_copy_count_and_a_stop_by_hand_is_no_problem() {
    limited(async || {
        let stand = standing(json!({})).await;
        let two = with(at_home(), json!({ "keepLocal": 2 }));
        data(&stand.harness, EDIT, two).await;
        asked(&stand).await;
        taken(&stand, 1).await;

        stand.harness.clock().advance(Span::seconds(1));
        let (held, _) = held_up(&stand).await;
        data(&stand.harness, EDIT, at_home()).await;
        commit(held).await;
        taken(&stand, 2).await;
        assert_eq!(stand.rows(ARCHIVES).await, ["1"]);

        let drain = stand.service::<Drain>();
        let before = stand.rows(LAST).await;
        stand.harness.clock().advance(Span::seconds(1));
        let (held, task) = held_up(&stand).await;
        let cancelled = stand.service::<dyn TaskRunner>().cancel(task).await;
        cancelled.expect("is stopped");
        commit(held).await;
        let end = drain.wait(task).await.expect("the task ends");
        assert_eq!(end, TaskState::Cancelled);
        assert_eq!(stand.rows(LAST).await, before);

        let (held, task) = held_up(&stand).await;
        let (paused, ()) = tokio::join!(drain.quiesce(Id::generate()), commit(held));
        paused.expect("pauses");
        let end = drain.wait(task).await.expect("the task ends");
        assert_eq!(end, TaskState::Interrupted);
        assert_eq!(stand.rows(ERROR).await, [STOPPED]);
        drain.resume().expect("goes on");
        stand.problems(&["backup.schedule.problem.failed"]).await;
        assert_eq!(stand.rows(ARCHIVES).await, ["1"]);
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_changed_during_a_copy_leaves_the_copies_in_the_earlier_one() {
    limited(async || {
        let stand = standing(sealing()).await;
        let other = stand.another("others").await;
        let many = with(form(&stand.id), json!({ "keepRemote": 30 }));
        data(&stand.harness, EDIT, many).await;
        asked(&stand).await;
        stand.until(COPIES, &["stored"]).await;
        taken(&stand, 1).await;

        stand.harness.clock().advance(Span::seconds(1));
        let (held, _) = held_up(&stand).await;
        data(&stand.harness, EDIT, form(&other)).await;
        commit(held).await;
        stand.until(COPIES, &["stored", "stored"]).await;
        taken(&stand, 2).await;
        stand.call(TEND, json!({})).await.expect("tends");
        assert_eq!(stand.rows(COPIES).await, ["stored", "stored"]);
        let agreed = "SELECT concat_ws('|', storage_id, keep_remote) FROM backup_archive";
        let wanted = format!("{}|30", stand.id.as_str().expect("an id"));
        assert_eq!(stand.rows(agreed).await, [wanted.as_str(), &wanted]);
        stand.harness.finish().await;
    });
}

#[test]
fn an_archive_that_waits_for_its_restore_stays_and_a_disconnected_storage_leaves_the_schedule() {
    limited(async || {
        let stand = standing(sealing()).await;
        let two = with(form(&stand.id), json!({ "keepLocal": 2 }));
        data(&stand.harness, EDIT, two.clone()).await;
        asked(&stand).await;
        stand.until(COPIES, &["stored"]).await;
        taken(&stand, 1).await;
        stand.harness.clock().advance(Span::minutes(1));
        asked(&stand).await;
        stand.until(COPIES, &["stored", "stored"]).await;
        taken(&stand, 2).await;

        stand.call(TEND, json!({})).await.expect("tends");
        stand.until(COPIES, &["stored"]).await;
        let sent = "SELECT (storage_id IS NOT NULL)::text FROM backup_archive ORDER BY created_at";
        assert_eq!(stand.rows(sent).await, ["false", "true"]);
        let directory = stand.service::<dyn Backups>().directory();
        let files = stand.rows(FILES).await;
        let there = || {
            files
                .iter()
                .map(|file| directory.join(file).exists())
                .collect::<Vec<_>>()
        };
        assert_eq!(there(), [true, true]);

        let pick = json!({ "archive": files[1] });
        data(&stand.harness, RESTORE, pick).await;
        let restored = format!("SELECT state FROM task_job WHERE function = '{APPLY}'");
        stand.until(&restored, &["done"]).await;
        let nothing_here = with(two, json!({ "keepLocal": 0 }));
        data(&stand.harness, EDIT, nothing_here).await;
        stand.call(TEND, json!({})).await.expect("tends");
        assert_eq!(there(), [true, true]);
        let request = stand.harness.data_dir().join("restore.request");
        std::fs::remove_file(request).expect("is taken back");
        stand.call(TEND, json!({})).await.expect("tends");
        assert_eq!(there(), [true, false]);

        let batch = json!({ "ids": [stand.id] });
        data(&stand.harness, DELETE, batch).await;
        let left = data(&stand.harness, GET, json!({})).await;
        let fields = ["storage", "storageName", "keepLocal", "keepRemote"];
        let wanted = json!([null, null, 1, 30]);
        assert_eq!(json!(fields.map(|field| &left[field])), wanted);
        stand.harness.finish().await;
    });
}

#[test]
fn a_schedule_without_a_place_a_password_or_an_administrator_is_refused() {
    limited(async || {
        let stand = standing(json!({})).await;
        let harness = &stand.harness;
        for (changes, field, key) in [
            (json!({}), "storage", "backup.copy.error.open"),
            (
                json!({ "storage": null }),
                "storage",
                "backup.schedule.error.no_storage",
            ),
            (
                json!({ "storage": "gone" }),
                "storage",
                "backup.schedule.error.storage_gone",
            ),
            (
                json!({ "storage": null, "keepLocal": 0, "keepRemote": 0 }),
                "keepLocal",
                "backup.schedule.error.no_place",
            ),
            (
                json!({ "keepRemote": 0 }),
                "keepRemote",
                "backup.schedule.error.no_number",
            ),
            (
                json!({ "schedule": "every night" }),
                "schedule",
                "backup.schedule.error.expression",
            ),
        ] {
            let refusal = refused(harness, EDIT, with(form(&stand.id), changes)).await;
            assert_eq!(refusal, (field.to_owned(), key.to_owned()));
        }
        let choices = data(harness, STORAGES, json!({})).await;
        assert_eq!(choices["data"], json!([]));
        for (function, params) in [
            (GET, json!({})),
            (EDIT, at_home()),
            (RUN, json!({})),
            (STORAGES, json!({})),
        ] {
            let reply = harness.call(Who::Reseller, function, params).await;
            let code = reply.error().map(|error| error.code);
            assert_eq!(code, Some(ErrorCode::Forbidden), "{function}");
        }
        assert!(
            stand
                .rows("SELECT id FROM backup_schedule")
                .await
                .is_empty()
        );
        stand.harness.finish().await;
    });
}

#[test]
fn an_edit_of_the_schedule_keeps_the_storage_and_the_numbers_it_does_not_name() {
    limited(async || {
        let stand = standing(sealing()).await;
        let whole = json!({ "customerData": true, "keepRemote": 5 });
        data(&stand.harness, EDIT, with(form(&stand.id), whole)).await;
        let named = |changes: Value| {
            let least = json!({ "enabled": true, "schedule": "0 4 * * *", "keepLocal": 0 });
            with(least, changes)
        };
        let refusal = refused(&stand.harness, EDIT, named(json!({ "keepRemote": 0 }))).await;
        let no_number = "backup.schedule.error.no_number";
        assert_eq!(refusal, ("keepRemote".to_owned(), no_number.to_owned()));
        let refusal = refused(&stand.harness, EDIT, named(json!({ "storage": null }))).await;
        let no_place = "backup.schedule.error.no_place";
        assert_eq!(refusal, ("keepLocal".to_owned(), no_place.to_owned()));
        for (changes, wanted) in [
            (json!({}), json!([true, stand.id, 5])),
            (json!({ "keepRemote": 7 }), json!([true, stand.id, 7])),
            (
                json!({ "customerData": false }),
                json!([false, stand.id, 7]),
            ),
            (
                json!({ "storage": null, "keepLocal": 1 }),
                json!([false, null, 0]),
            ),
        ] {
            let edited = data(&stand.harness, EDIT, named(changes)).await;
            let fields = ["customerData", "storage", "keepRemote"];
            assert_eq!(json!(fields.map(|field| &edited[field])), wanted);
        }
        let refusal = refused(
            &stand.harness,
            EDIT,
            named(json!({ "storage": stand.id, "keepLocal": 1 })),
        )
        .await;
        assert_eq!(refusal, ("keepRemote".to_owned(), no_number.to_owned()));
        stand.harness.finish().await;
    });
}

#[test]
fn the_form_reads_the_pace_and_suggests_numbers_and_a_storage() {
    limited(async || {
        let stand = standing(json!({})).await;
        let harness = &stand.harness;
        let unset = data(harness, GET, json!({})).await;
        let fields = [
            "enabled",
            "every",
            "at",
            "customerData",
            "keepLocal",
            "keepRemote",
        ];
        let wanted = json!([false, "day", "02:00", false, 3, 30]);
        assert_eq!(json!(fields.map(|field| &unset[field])), wanted);
        assert!(unset["storageHint"].is_string(), "{unset}");

        let weekly = json!({
            "enabled": true, "every": "week", "at": "23:00", "weekday": "sunday", "keepLocal": 1,
        });
        let edited = data(harness, EDIT, weekly).await;
        let fields = ["schedule", "every", "at", "weekday"];
        let wanted = json!(["0 23 * * 0", "week", "23:00", "sunday"]);
        assert_eq!(json!(fields.map(|field| &edited[field])), wanted);
        stand.harness.finish().await;
    });
}

#[test]
fn the_form_names_the_command_for_a_new_server_beside_the_storage() {
    limited(async || {
        let stand = standing(json!({})).await;
        let harness = &stand.harness;
        let edit = harness
            .http()
            .await
            .get(Who::Admin, &format!("/api/v1/functions/{EDIT}"))
            .await
            .json();
        let pages = edit["ui"]["pages"].as_array().expect("pages");
        let keeping = pages
            .iter()
            .find(|page| page["id"] == "keeping")
            .expect("keeping");
        let note = &keeping["note_after"][0];
        assert_eq!(note["text"], json!("backup.schedule.note.return"));
        assert_eq!(
            note["command"],
            json!("runuser -u keel -- keel backup fetch")
        );
        stand.harness.finish().await;
    });
}

#[test]
fn the_notice_of_the_list_tells_what_the_schedule_does() {
    limited(async || {
        let stand = standing(sealing()).await;
        let harness = &stand.harness;
        let off = data(harness, LIST, json!({})).await;
        assert_eq!(off["notice"]["tone"], json!("warning"));
        assert_eq!(off["notice"]["open"]["screen"], json!(EDIT));
        let read = data(harness, GET, json!({})).await;
        assert_eq!(read["storageHint"], Value::Null);

        let changes = json!({ "keepLocal": 3, "keepRemote": 30 });
        data(harness, EDIT, with(form(&stand.id), changes)).await;
        let on = data(harness, LIST, json!({})).await;
        assert_eq!(on["notice"]["tone"], json!("info"));
        assert_eq!(
            on["notice"]["title"],
            json!(
                "Every day at 02:00 UTC. Copies kept on this server: 3, in the storage “copies”: 30. Next: 2026-09-22 02:00."
            )
        );

        stand
            .run("UPDATE backup_schedule SET error = 'backup.schedule.error.no_room'")
            .await;
        let failed = data(harness, LIST, json!({})).await;
        assert_eq!(failed["notice"]["tone"], json!("warning"));
        assert_eq!(
            failed["notice"]["text"],
            json!("There is no room left on the disk for the archive")
        );
        stand.harness.finish().await;
    });
}

#[test]
fn a_copy_that_failed_or_did_not_arrive_is_a_problem_until_the_next_one() {
    limited(async || {
        let stand = standing(sealing()).await;
        data(&stand.harness, EDIT, form(&stand.id)).await;
        let directory = stand.harness.data_dir().join("backups");
        std::fs::write(&directory, "not a directory").expect("a file");
        data(&stand.harness, RUN, json!({})).await;
        stand.until(ERROR, &["backup.schedule.error.failed"]).await;
        stand.problems(&["backup.schedule.problem.failed"]).await;

        std::fs::remove_file(&directory).expect("goes");
        stand
            .run("UPDATE backup_storage SET state = 'down', error = 'unavailable: backup.storage.error.unreachable'")
            .await;
        stand.harness.clock().advance(Span::minutes(1));
        data(&stand.harness, RUN, json!({})).await;
        taken(&stand, 1).await;
        assert_eq!(stand.rows(ERROR).await, [""]);
        stand
            .problems(&[
                "backup.schedule.problem.unsent|1",
                "backup.storage.problem.down|copies|1",
            ])
            .await;

        stand
            .run("UPDATE backup_storage SET state = 'works', error = NULL")
            .await;
        stand.pass(false).await;
        stand.until(COPIES, &["stored"]).await;
        stand.problems(&[]).await;
        stand.harness.finish().await;
    });
}
