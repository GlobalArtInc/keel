use std::collections::BTreeMap;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use keel_sdk::chrono::Duration as Span;
use keel_sdk::prelude::*;
use keel_sdk::serde_json;
use keel_sdk::system::{Backups, SecretCipher};
use keel_sdk::types::ErrorCode;
use keel_system::backup::LIST;
use keel_system::backup::schedule::{DUE, EDIT, GET, RUN, STORAGES, TAKE, TEND};
use keel_system::backup::storage::PREVIEW;
use keel_testkit::{Key, Passphrase, SEALED_KEY_FILE, SealedKey, Who};

use crate::backup_copies::{PASSWORD, Stand, limited, modules, sealing};
use crate::backup_storages::{data, refused, with};

const COPIES: &str = "SELECT state FROM backup_copy";
const ARCHIVES: &str = "SELECT count(*)::text FROM backup_archive";
const ERROR: &str = "SELECT COALESCE(error, '') FROM backup_schedule";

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
        let stand = Stand::of(modules(), sealing()).await;
        let backups = stand.service::<dyn Backups>();
        let by_hand = backups.directory().join("by-hand.tar.zst");
        backups.create(&by_hand).await.expect("an archive");
        let form = form(&stand.id);
        let edited = data(&stand.harness, EDIT, form.clone()).await;
        assert_eq!(edited["schedule"], json!("0 2 * * *"));
        let choices = data(&stand.harness, STORAGES, json!({})).await;
        assert_eq!(choices["data"][0]["value"], stand.id);
        let batch = json!({ "ids": [stand.id] });
        let preview = data(&stand.harness, PREVIEW, batch).await;
        assert_eq!(preview["items"], json!(["Scheduled copies of the panel"]));

        let task = data(&stand.harness, RUN, json!({})).await;
        assert!(task["task"]["id"].is_string(), "{task}");
        stand.until(COPIES, &["stored"]).await;
        taken(&stand, 1).await;
        let file = stand
            .rows("SELECT file FROM backup_archive")
            .await
            .remove(0);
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
                json!([["copies"], null, true, false, "ready", true]),
            ),
            (
                "by-hand.tar.zst",
                json!([["here"], null, false, true, "ready", false]),
            ),
        ] {
            let row = rows.iter().find(|row| row["file"] == json!(name));
            let row = row.unwrap_or_else(|| panic!("{name} is not in {listed}"));
            let fields = [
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
        let stand = Stand::of(modules(), json!({})).await;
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
        assert_eq!(told["data"][0]["places"], json!(["here"]));
        stand.harness.finish().await;
    });
}

#[test]
fn a_schedule_without_a_place_a_password_or_an_administrator_is_refused() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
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
                json!({ "keepLocal": 0, "keepRemote": 0 }),
                "keepLocal",
                "backup.schedule.error.no_place",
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
fn a_copy_that_failed_or_did_not_arrive_is_a_problem_until_the_next_one() {
    limited(async || {
        let stand = Stand::of(modules(), sealing()).await;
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
