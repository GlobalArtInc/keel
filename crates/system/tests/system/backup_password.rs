use std::collections::BTreeMap;

use keel_age::{Identity, open_with_passphrase};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::system::SecretCipher;
use keel_system::backup::MODULE;
use keel_system::backup::api::{Fault, Step};
use keel_system::backup::storage::{
    CHANGED, CONNECTED, CREATE, GET, KEY, LIST, OPTIONS, PASSWORD, PREVIEW, REKEYED, UPDATE,
};
use keel_testkit::{Harness, Who, tokio};

use crate::backup_storages::{
    Refusals, WATCH, asked, at, boot, breaks, data, given, journaled, kept, lock, refused, stored,
    with,
};

const FIRST: &str = "correct horse battery";
const SECOND: &str = "staple of the second kind";
const THIRD: &str = "the third and last one";
const FOLDER: &str = "server1";

fn locked(bucket: &str) -> Value {
    with(
        given(bucket),
        json!({ "encrypt": true, "password": FIRST, "saved": true }),
    )
}

fn renewed(id: &Value, mode: &str, password: &str) -> Value {
    json!({ "id": id, "mode": mode, "password": password, "saved": true })
}

fn refuses(bucket: &str, after: usize, times: usize, fault: Fault) {
    let refusals = Refusals {
        after,
        times,
        fault,
    };
    lock(&WATCH.refusals).insert(bucket.to_owned(), refusals);
}

fn puts(bucket: &str) -> Vec<String> {
    let start = format!("{bucket}/");
    lock(&WATCH.puts)
        .iter()
        .filter_map(|put| put.strip_prefix(&start).map(str::to_owned))
        .collect()
}

fn files(bucket: &str) -> BTreeMap<String, Vec<u8>> {
    let start = format!("{bucket}/");
    lock(&WATCH.files)
        .iter()
        .filter_map(|(name, file)| Some((name.strip_prefix(&start)?.to_owned(), file.clone())))
        .collect()
}

fn names(folder: &str, key_id: &str) -> [String; 2] {
    ["copy.age", "age"].map(|end| format!("{folder}/v1/keys/{key_id}.{end}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn agreed(harness: &Harness, bucket: &str, folder: &str) -> Vec<String> {
    let files = files(bucket);
    harness
        .database()
        .rows("SELECT key_id || '|' || encode(file, 'hex') FROM backup_storage_key ORDER BY retired_at NULLS LAST")
        .await
        .iter()
        .map(|row| {
            let (key_id, file) = row.split_once('|').expect("a key and its file");
            for name in names(folder, key_id) {
                assert_eq!(files.get(&name).map(|file| hex(file)).as_deref(), Some(file));
            }
            key_id.to_owned()
        })
        .collect()
}

async fn identity(harness: &Harness, key_id: &str) -> String {
    let sealed = harness
        .database()
        .rows(&format!(
            "SELECT identity_sealed FROM backup_storage_key WHERE key_id = '{key_id}'"
        ))
        .await;
    let cipher = harness
        .registry()
        .services()
        .get::<dyn SecretCipher>()
        .expect("the cipher");
    String::from_utf8(cipher.open(&sealed[0]).expect("opens")).expect("a text")
}

fn opened(bucket: &str, key_id: &str, password: &str) -> Option<String> {
    let files = files(bucket);
    let text = open_with_passphrase(&files[&names(FOLDER, key_id)[1]], password).ok()?;
    Some(String::from_utf8(text.to_vec()).expect("a text"))
}

async fn told_nothing(harness: &Harness, functions: &[&str], id: &Value, said: &[&Value]) {
    let kept = "SELECT unnest(ARRAY[identity_sealed, translate(encode(file, 'base64'), E'\\n', '')]) FROM backup_storage_key";
    let mut secrets = harness.database().rows(kept).await;
    assert!(!secrets.is_empty());
    secrets.extend([FIRST, SECOND, THIRD, "AGE-SECRET-KEY"].map(str::to_owned));
    let outbox = "SELECT data_json::text FROM keel_outbox";
    let mut texts = harness.database().rows(outbox).await;
    texts.extend(said.iter().map(|told| told.to_string()));
    for function in functions {
        let event = journaled(|event| {
            event.function == *function
                && (event.params["id"] == *id || event.params["name"] == *id)
        })
        .await;
        texts.push(format!("{event:?}"));
    }
    for text in texts {
        assert!(
            !secrets.iter().any(|secret| text.contains(secret)),
            "{text}"
        );
    }
}

#[tokio::test]
async fn the_key_file_opens_with_the_password_and_nothing_tells_either() {
    let harness = boot().await;
    let bucket = "sealed-copies";
    let created = data(&harness, CREATE, locked(bucket)).await;
    let key = agreed(&harness, bucket, FOLDER).await.remove(0);
    assert_eq!(puts(bucket), names(FOLDER, &key));
    let identity = identity(&harness, &key).await;
    identity.parse::<Identity>().expect("a key of age");
    assert_eq!(opened(bucket, &key, FIRST), Some(identity));

    let pick = json!({ "id": created["id"] });
    let mut reply = harness.call(Who::Admin, KEY, pick.clone()).await;
    let download = reply.download.take().expect("a file");
    assert_eq!(download.info().filename, format!("keel-copies-{key}.age"));
    let file = download.collect().await.expect("bytes");
    assert_eq!(file, files(bucket)[&names(FOLDER, &key)[0]]);

    let form = data(&harness, GET, pick).await;
    let listed = data(&harness, LIST, json!({})).await;
    assert_eq!(listed["data"][0]["seal"], json!("local"));
    assert_eq!(listed["data"][1]["seal"], json!("on"));
    let said = [&created, &form, &listed];
    told_nothing(&harness, &[CONNECTED], &json!(bucket), &said).await;
    told_nothing(&harness, &[KEY], &created["id"], &said).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_is_not_kept_without_its_password_or_both_key_files() {
    let harness = boot().await;
    let bucket = "unsealed-copies";
    for password in [
        Value::Null,
        json!("eleven sign"),
        json!("a line\nthat breaks"),
    ] {
        let wanted = with(locked(bucket), json!({ "password": password }));
        assert_eq!(refused(&harness, CREATE, wanted).await.0, "password");
    }
    let edged = with(locked(bucket), json!({ "password": "a space at the end " }));
    assert_eq!(
        refused(&harness, CREATE, edged).await,
        at("password", "edges")
    );
    let unsaved = json!({ "saved": false });
    for (func, params) in [
        (CREATE, locked(bucket)),
        (PASSWORD, renewed(&json!("none"), "change", SECOND)),
    ] {
        assert_eq!(
            refused(&harness, func, with(params, unsaved.clone())).await,
            at("saved", "unsaved")
        );
    }
    assert!(asked(bucket).is_empty());

    refuses(bucket, 1, 1, Fault::Denied);
    assert_eq!(
        refused(&harness, CREATE, locked(bucket)).await,
        at("", "denied")
    );
    let puts = puts(bucket);
    assert!(puts[0].ends_with(".copy.age"), "{puts:?}");
    assert_eq!((puts.len(), files(bucket).len()), (2, 1));
    assert!(stored(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn the_last_password_opens_every_key_of_a_storage() {
    let harness = boot().await;
    let bucket = "leaked-copies";
    let created = data(&harness, CREATE, locked(bucket)).await;
    let id = &created["id"];
    let first = agreed(&harness, bucket, FOLDER).await;
    let before = files(bucket);
    let leaked = data(&harness, PASSWORD, renewed(id, "leaked", SECOND)).await;
    let both = agreed(&harness, bucket, FOLDER).await;
    assert_eq!((both.len(), &both[0]), (2, &first[0]));
    for (name, file) in &before {
        assert_ne!(files(bucket).get(name), Some(file));
    }
    let current = "SELECT s.key_id || '|' || (k.retired_at IS NULL)::text FROM backup_storage s JOIN backup_storage_key k ON k.key_id = s.key_id";
    assert_eq!(
        harness.database().rows(current).await,
        [format!("{}|true", both[1])]
    );
    told_nothing(&harness, &[REKEYED], id, &[&leaked]).await;

    let before = files(bucket);
    refuses(bucket, 3, 1, Fault::Denied);
    let wanted = renewed(id, "change", THIRD);
    assert_eq!(
        refused(&harness, PASSWORD, wanted.clone()).await,
        at("", "denied")
    );
    assert_eq!(files(bucket), before);
    assert_eq!(agreed(&harness, bucket, FOLDER).await, both);

    data(&harness, PASSWORD, wanted).await;
    assert_eq!(agreed(&harness, bucket, FOLDER).await, both);
    for key in &both {
        let identity = identity(&harness, key).await;
        assert_eq!(opened(bucket, key, THIRD), Some(identity));
        assert_eq!(opened(bucket, key, SECOND), None);
    }

    let moved = |folder: &str| {
        with(
            kept(id, bucket),
            json!({ "folder": folder, "encrypt": true }),
        )
    };
    data(&harness, UPDATE, moved("server2")).await;
    assert_eq!(agreed(&harness, bucket, "server2").await, both);
    let row = stored(&harness).await;
    refuses(bucket, 3, 1, Fault::NoRoom);
    assert_eq!(
        refused(&harness, UPDATE, moved("server3")).await,
        at("", "no_room")
    );
    assert_eq!(stored(&harness).await, row);
    harness.finish().await;
}

#[tokio::test]
async fn a_password_that_was_not_changed_leaves_the_earlier_key_file() {
    let harness = boot().await;
    let bucket = "restored-copies";
    let created = data(&harness, CREATE, locked(bucket)).await;
    let wanted = renewed(&created["id"], "change", SECOND);
    let first = agreed(&harness, bucket, FOLDER).await;

    breaks(bucket, Some((Step::Read, Fault::Unreachable)));
    let error = refused(&harness, PASSWORD, wanted.clone()).await;
    assert_eq!(error, at("", "unreachable"));
    assert_eq!(puts(bucket).len(), 2);
    breaks(bucket, None);

    refuses(bucket, 1, 2, Fault::Denied);
    let error = refused(&harness, PASSWORD, wanted.clone()).await;
    assert_eq!(error, at("", "denied"));
    assert_eq!(puts(bucket).len(), 6);
    assert_eq!(agreed(&harness, bucket, FOLDER).await, first);

    let frozen =
        "ALTER TABLE backup_storage_key ADD CONSTRAINT frozen CHECK (file IS NULL) NOT VALID";
    harness
        .db()
        .execute_unprepared(frozen)
        .await
        .expect("frozen");
    refused(&harness, PASSWORD, wanted.clone()).await;
    assert_eq!(puts(bucket).len(), 10);
    assert_eq!(agreed(&harness, bucket, FOLDER).await, first);

    refuses(bucket, 1, 2, Fault::Slow);
    let error = refused(&harness, PASSWORD, wanted).await;
    assert_eq!(error, at("", "unrestored"));
    harness.finish().await;
}

#[tokio::test]
async fn only_a_storage_without_a_password_is_marked_where_one_is_chosen() {
    let harness = boot().await;
    let bare = data(&harness, CREATE, given("bare-choice")).await;
    let sealed = data(&harness, CREATE, locked("sealed-choice")).await;
    let options = data(&harness, OPTIONS, json!({})).await;
    let hint = |id: &Value| {
        let choices = options["data"].as_array().expect("choices");
        let choice = choices.iter().find(|choice| choice["value"] == *id);
        choice.expect("a choice")["hint"].clone()
    };
    assert_eq!(
        hint(&bare["id"]),
        json!("without a password: copies lie there unencrypted")
    );
    assert_eq!(hint(&sealed["id"]), Value::Null);
    harness.finish().await;
}

#[tokio::test]
async fn encryption_goes_off_and_on_again_under_the_same_password() {
    let harness = boot().await;
    let bucket = "switched-copies";
    let created = data(&harness, CREATE, given(bucket)).await;
    let id = &created["id"];
    let off = kept(id, bucket);
    let on = with(off.clone(), json!({ "encrypt": true }));
    let typed = with(on.clone(), json!({ "password": FIRST, "saved": true }));
    let chosen = json!({ "ids": [id] });
    let plain = data(&harness, PREVIEW, chosen.clone()).await["text"].clone();
    assert_eq!(
        refused(&harness, UPDATE, on.clone()).await,
        at("password", "password")
    );
    let sealed = data(&harness, UPDATE, typed.clone()).await;
    told_nothing(&harness, &[CHANGED], id, &[&sealed]).await;
    let warned = data(&harness, PREVIEW, chosen).await["text"].clone();
    let [plain, warned] = [&plain, &warned].map(|text| text.as_str().expect("a text"));
    assert!(
        warned.starts_with(plain) && warned.len() > plain.len(),
        "{warned}"
    );
    let key = agreed(&harness, bucket, FOLDER).await;
    assert_eq!(key.len(), 1);
    assert_eq!(
        refused(&harness, UPDATE, typed).await,
        at("password", "keyed")
    );

    data(&harness, UPDATE, off).await;
    let form = data(&harness, GET, json!({ "id": id })).await;
    assert_eq!(
        (&form["encrypt"], &form["keyed"]),
        (&json!(false), &json!(true))
    );
    let listed = data(&harness, LIST, json!({})).await;
    assert_eq!(listed["data"][1]["seal"], json!("off"));

    let lost = &names(FOLDER, &key[0])[1];
    lock(&WATCH.files).remove(&format!("{bucket}/{lost}"));
    data(&harness, UPDATE, on).await;
    assert_eq!(agreed(&harness, bucket, FOLDER).await, key);
    assert_eq!(puts(bucket).len(), 3);
    harness.finish().await;
}

#[tokio::test]
async fn two_changes_at_once_leave_the_bucket_and_the_panel_with_one_file() {
    let harness = boot().await;
    let bucket = "twice-copies";
    let created = data(&harness, CREATE, locked(bucket)).await;
    let first = agreed(&harness, bucket, FOLDER).await;
    let change = |password| {
        data(
            &harness,
            PASSWORD,
            renewed(&created["id"], "change", password),
        )
    };
    tokio::join!(change(SECOND), change("another of twelve"));
    assert_eq!(agreed(&harness, bucket, FOLDER).await, first);
    assert_eq!(puts(bucket).len(), 6);
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_from_before_the_passwords_stays_without_one() {
    let harness = boot().await;
    let migrations = MODULE.migrations.expect("migrations");
    migrations.revert(harness.db(), 2).await.expect("down");
    let row = "INSERT INTO backup_storage (id, name, endpoint, bucket, prefix, region, access_key, secret_sealed, state, checked_at, created_at, updated_at) VALUES ('early', 'Early', 'https://s3.example.com/', 'early-copies', '', 'eu-central-1', 'AKEXAMPLE0000000', 'sealed', 'works', now(), now(), now())";
    harness.db().execute_unprepared(row).await.expect("a row");
    migrations.apply(harness.db()).await.expect("up");

    let form = data(&harness, GET, json!({ "id": "early" })).await;
    assert_eq!(
        (&form["encrypt"], &form["keyed"]),
        (&json!(false), &json!(false))
    );
    for (func, params) in [
        (PASSWORD, renewed(&json!("early"), "change", SECOND)),
        (KEY, json!({ "id": "early" })),
    ] {
        assert_eq!(refused(&harness, func, params).await, at("", "no_key"));
    }
    harness.finish().await;
}
