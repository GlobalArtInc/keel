use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::system::{AuditEvent, AuditSink};
use keel_sdk::types::{ErrorCode, Scope};
use keel_system::backup::MODULE;
use keel_system::backup::api::{
    Checked, Fault, Held, HeldCopies, Keys, Place, Step, StorageProbe, Style,
};
use keel_system::backup::storage::{
    CHANGED, CHECK, CHECKED, CONNECTED, CREATE, DELETE, GET, KEY, LIST, OPTIONS, PASSWORD, PREVIEW,
    REKEYED, UPDATE,
};
use keel_testkit::{Harness, Who, tokio};
use tokio::sync::Semaphore;

const SECRET: &str = "hunter2-of-the-storage";
const ACCESS: &str = "AKEXAMPLE0000000";
const REGION: &str = "eu-central-1";
const HELD: &str = "held";
const PAUSE: Duration = Duration::from_millis(20);

pub static WATCH: LazyLock<Arc<Watch>> = LazyLock::new(Arc::default);
static GATE: Semaphore = Semaphore::const_new(0);

static WATCHER: ModuleDef = ModuleDef {
    id: "watcher",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn AuditSink>(WATCH.clone())
            .provide::<dyn StorageProbe>(WATCH.clone());
        Ok(())
    },
};

static SHELVES: ModuleDef = ModuleDef {
    id: "shelves",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.contribute(HeldCopies::new(
            "shelves.second",
            |_| Ok("/srv/second".to_owned()),
            |_| async { Ok(shelved(2, 100, "2100-01-01T00:00:00Z")) },
        ))
        .contribute(HeldCopies::new(
            "shelves.broken",
            |_| Ok("/srv/broken".to_owned()),
            |_| async { Err(KeelError::unavailable("keel.error.unavailable")) },
        ))
        .contribute(HeldCopies::new(
            "shelves.first",
            |_| Ok("/srv/first".to_owned()),
            |_| async { Ok(shelved(1, 7, "2099-01-01T00:00:00Z")) },
        ));
        Ok(())
    },
};

fn shelved(copies: u64, bytes: u64, last_at: &str) -> Held {
    Held {
        copies,
        bytes,
        last_at: last_at.parse().ok(),
    }
}

#[derive(Default)]
pub struct Watch {
    faults: Mutex<BTreeMap<String, (Step, Fault)>>,
    asked: Mutex<Vec<String>>,
    events: Mutex<Vec<AuditEvent>>,
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    pub puts: Mutex<Vec<String>>,
    pub refusals: Mutex<BTreeMap<String, Refusals>>,
}

pub struct Refusals {
    pub after: usize,
    pub times: usize,
    pub fault: Fault,
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn object(place: &Place, name: &str) -> String {
    format!("{}/{}/{name}", place.bucket(), place.prefix())
}

impl AuditSink for Watch {
    fn record(&self, event: AuditEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

#[async_trait]
impl StorageProbe for Watch {
    async fn check(&self, place: &Place, keys: &Keys, class: Option<&str>) -> Checked {
        let bucket = place.bucket();
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!(
                "{}{bucket}/{} {} {}",
                place.endpoint(),
                place.prefix(),
                keys.access(),
                class.unwrap_or("-")
            ));
        if bucket.starts_with(HELD) {
            GATE.acquire().await.expect("the gate").forget();
        }
        let failed = self
            .faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(bucket)
            .cloned();
        Checked {
            left: failed
                .as_ref()
                .is_some_and(|(step, _)| *step == Step::Delete),
            failed,
            region: REGION.to_owned(),
            style: Style::Host,
        }
    }

    async fn head(&self, place: &Place, _: &Keys, name: &str) -> Result<Option<u64>, Fault> {
        if let Some((_, fault)) = lock(&self.faults).get(place.bucket()) {
            return Err(fault.clone());
        }
        let files = lock(&self.files);
        Ok(files
            .get(&object(place, name))
            .map(|file| file.len() as u64))
    }

    async fn put(
        &self,
        place: &Place,
        _: &Keys,
        _: Option<&str>,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), Fault> {
        let object = object(place, name);
        lock(&self.puts).push(object.clone());
        if let Some(refusals) = lock(&self.refusals).get_mut(place.bucket()) {
            if refusals.after > 0 {
                refusals.after -= 1;
            } else if refusals.times > 0 {
                refusals.times -= 1;
                return Err(refusals.fault.clone());
            }
        }
        lock(&self.files).insert(object, bytes.to_vec());
        Ok(())
    }
}

pub fn breaks(bucket: &str, fault: Option<(Step, Fault)>) {
    let mut faults = WATCH.faults.lock().unwrap_or_else(PoisonError::into_inner);
    match fault {
        Some(fault) => faults.insert(bucket.to_owned(), fault),
        None => faults.remove(bucket),
    };
}

pub fn asked(bucket: &str) -> Vec<String> {
    let asked = WATCH.asked.lock().unwrap_or_else(PoisonError::into_inner);
    asked
        .iter()
        .filter(|line| line.contains(&format!("/{bucket}/")))
        .cloned()
        .collect()
}

pub async fn boot() -> Harness {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&MODULE)
        .module(&WATCHER)
        .boot()
        .await
}

pub fn given(bucket: &str) -> Value {
    json!({
        "name": bucket, "endpoint": "s3.example.com", "bucket": bucket, "folder": "/server1/",
        "accessKey": ACCESS, "secretKey": SECRET, "limitGib": 1024, "encrypt": false,
    })
}

pub fn with(mut params: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().expect("an object") {
        params[name] = value.clone();
    }
    params
}

pub fn kept(id: &Value, bucket: &str) -> Value {
    with(
        given(bucket),
        json!({ "id": id, "secretKey": null, "region": REGION, "addressing": "subdomain" }),
    )
}

pub async fn data(harness: &Harness, func: &str, params: Value) -> Value {
    let reply = harness.call(Who::Admin, func, params).await;
    assert!(reply.error().is_none(), "{func}: {:?}", reply.error());
    reply.data().expect("data").clone()
}

pub async fn refused(harness: &Harness, func: &str, params: Value) -> (String, String) {
    let password = params["password"].as_str().unwrap_or(SECRET).to_owned();
    let reply = harness.call(Who::Admin, func, params).await;
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{func} answered {:?}", reply.data()));
    let said = format!("{error:?}");
    for secret in [SECRET, password.as_str()] {
        assert!(!said.contains(secret), "{said}");
    }
    match error.fields.as_slice() {
        [field] => (field.path.clone(), field.key.clone().unwrap_or_default()),
        _ => (String::new(), error.key.clone()),
    }
}

pub fn at(field: &str, key: &str) -> (String, String) {
    (field.to_owned(), format!("backup.storage.error.{key}"))
}

pub async fn journaled(is_wanted: impl Fn(&AuditEvent) -> bool) -> AuditEvent {
    for _ in 0..200 {
        let found = WATCH
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|event| is_wanted(event))
            .cloned();
        if let Some(event) = found {
            return event;
        }
        tokio::time::sleep(PAUSE).await;
    }
    panic!("the journal has no such event");
}

async fn sealed(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT secret_sealed FROM backup_storage ORDER BY name")
        .await
}

pub async fn stored(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT concat_ws('|', name, endpoint, bucket, prefix, region, style, storage_class, access_key, limit_bytes, state, error) FROM backup_storage ORDER BY name")
        .await
}

#[tokio::test]
async fn a_storage_is_checked_kept_sealed_and_told_without_its_secret() {
    let harness = boot().await;
    let bucket = "told-copies";
    let typed = json!({ "storageClass": "glacier_ir", "secretKey": format!(" {SECRET}\n") });
    let wanted = with(given(bucket), typed);
    let created = data(&harness, CREATE, wanted).await;
    let pick = json!({ "id": created["id"] });
    assert_eq!(
        asked(bucket),
        [format!(
            "https://s3.example.com/{bucket}/server1 {ACCESS} GLACIER_IR"
        )]
    );
    assert_eq!(
        stored(&harness).await,
        [format!(
            "{bucket}|https://s3.example.com/|{bucket}|server1|{REGION}|host|GLACIER_IR|{ACCESS}|1099511627776|works"
        )]
    );
    let opened = data(&harness, GET, pick.clone()).await;
    assert_eq!(opened["addressing"], json!("subdomain"));
    assert_eq!(opened["region"], json!(REGION));
    assert_eq!(opened["limitGib"], json!(1024));
    assert!(opened.get("secretKey").is_none());

    let listed = data(&harness, LIST, json!({})).await;
    let checked = data(
        &harness,
        CHECK,
        json!({ "scope": { "storage": created["id"] } }),
    )
    .await;
    let options = data(&harness, OPTIONS, json!({ "search": "TOLD" })).await;
    assert_eq!(options["data"][0]["value"], created["id"]);
    let batch = json!({ "ids": [created["id"]] });
    let preview = data(&harness, PREVIEW, batch.clone()).await;
    assert_eq!(preview["items"], json!([bucket]));
    data(&harness, DELETE, batch).await;
    assert!(stored(&harness).await.is_empty());
    assert_eq!(refused(&harness, GET, pick).await.1, "keel.error.not_found");

    let connected =
        journaled(|event| event.function == CONNECTED && event.params["name"] == json!(bucket))
            .await;
    let deleted =
        journaled(|event| event.function == DELETE && event.params["ids"][0] == created["id"])
            .await;
    let events = [connected, deleted];
    let outbox = harness
        .database()
        .rows("SELECT data_json::text FROM keel_outbox")
        .await;
    let said = [created, opened, listed, checked, options, preview].map(|told| told.to_string());
    for text in said
        .into_iter()
        .chain(outbox)
        .chain([format!("{events:?}")])
    {
        assert!(!text.contains(SECRET), "{text}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_of_a_storage_keeps_what_it_does_not_name_and_an_empty_value_clears() {
    let harness = boot().await;
    let bucket = "unnamed-copies";
    let cold = json!({ "storageClass": "GLACIER_IR" });
    let created = data(&harness, CREATE, with(given(bucket), cold)).await;
    let id = &created["id"];
    let named = |changes: Value| {
        let least = json!({
            "id": id, "name": "Renamed", "endpoint": "s3.example.com", "bucket": bucket,
            "accessKey": ACCESS,
        });
        with(least, changes)
    };
    let sealing = async || {
        let opened = data(&harness, GET, json!({ "id": id })).await;
        json!([opened["encrypt"], opened["keyed"]])
    };
    data(&harness, UPDATE, named(json!({}))).await;
    let place = format!("Renamed|https://s3.example.com/|{bucket}");
    let kept = format!("{place}|server1|{REGION}|host|GLACIER_IR|{ACCESS}|1099511627776|works");
    assert_eq!(stored(&harness).await, [kept]);
    assert_eq!(sealing().await, json!([false, false]));
    assert_eq!(asked(bucket).len(), 1);

    let empty = json!({ "folder": null, "limitGib": null, "storageClass": "" });
    data(&harness, UPDATE, named(empty)).await;
    let cleared = format!("{place}||{REGION}|host|{ACCESS}|works");
    assert_eq!(stored(&harness).await, [cleared]);

    let password = json!({ "password": "correct horse battery", "saved": true });
    data(&harness, UPDATE, named(password)).await;
    assert_eq!(sealing().await, json!([true, true]));
    data(&harness, UPDATE, named(json!({}))).await;
    assert_eq!(sealing().await, json!([true, true]));
    data(&harness, UPDATE, named(json!({ "encrypt": false }))).await;
    assert_eq!(sealing().await, json!([false, true]));
    harness.finish().await;
}

#[tokio::test]
async fn a_secret_never_goes_to_another_address_bucket_or_access_key() {
    let harness = boot().await;
    let bucket = "kept-copies";
    let created = data(&harness, CREATE, given(bucket)).await;
    let kept = kept(&created["id"], bucket);
    let before = sealed(&harness).await;

    data(
        &harness,
        UPDATE,
        with(kept.clone(), json!({ "name": "Renamed", "limitGib": null })),
    )
    .await;
    assert_eq!(asked(bucket).len(), 1);
    let row = stored(&harness).await;
    assert!(
        row[0].starts_with("Renamed|") && row[0].ends_with(&format!("{ACCESS}|works")),
        "{row:?}"
    );

    for moved in [
        json!({ "endpoint": "s3.example.net" }),
        json!({ "endpoint": "http://s3.example.com" }),
        json!({ "bucket": "other-copies" }),
        json!({ "accessKey": "AKEXAMPLE0000001" }),
    ] {
        for empty in [Value::Null, json!(""), json!(" \n")] {
            let params = with(
                with(kept.clone(), moved.clone()),
                json!({ "secretKey": empty }),
            );
            assert_eq!(
                refused(&harness, UPDATE, params).await,
                at("secretKey", "retype"),
                "{moved}"
            );
        }
    }
    assert_eq!(asked(bucket).len(), 1);
    assert!(asked("other-copies").is_empty());

    data(
        &harness,
        UPDATE,
        with(kept.clone(), json!({ "folder": "server2" })),
    )
    .await;
    assert_eq!(asked(bucket).len(), 2);
    assert_eq!(sealed(&harness).await, before);

    let typed = json!({ "bucket": "other-copies", "secretKey": SECRET });
    data(&harness, UPDATE, with(kept, typed)).await;
    assert_eq!(asked("other-copies").len(), 1);
    assert_ne!(sealed(&harness).await, before);
    let event = journaled(|event| {
        event.function == CHANGED && event.params["bucket"] == json!("other-copies")
    })
    .await;
    assert!(!format!("{event:?}").contains(SECRET), "{event:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_that_fails_is_not_kept_but_one_that_only_cannot_delete_is() {
    let harness = boot().await;
    let bucket = "faulty-copies";
    let region = Fault::Region {
        found: Some("eu-north-1".to_owned()),
    };
    for (step, fault, expected) in [
        (Step::Address, Fault::Unknown, at("endpoint", "unknown")),
        (Step::Tls, Fault::Certificate, at("endpoint", "certificate")),
        (Step::List, Fault::AccessKey, at("accessKey", "access_key")),
        (Step::List, Fault::SecretKey, at("secretKey", "secret_key")),
        (Step::List, Fault::Bucket, at("bucket", "no_bucket")),
        (Step::List, region, at("region", "other_region")),
        (Step::List, Fault::Denied, at("", "denied")),
        (Step::Write, Fault::Class, at("storageClass", "other_class")),
        (Step::Read, Fault::Mismatch, at("", "mismatch")),
        (Step::Parts, Fault::NoRoom, at("", "no_room")),
    ] {
        breaks(bucket, Some((step, fault)));
        assert_eq!(refused(&harness, CREATE, given(bucket)).await, expected);
    }
    for (change, expected) in [
        (json!({ "name": " " }), at("name", "name")),
        (
            json!({ "endpoint": "https://a:b@s3.example.com" }),
            at("endpoint", "endpoint"),
        ),
        (json!({ "bucket": "Copies" }), at("bucket", "bucket")),
        (json!({ "folder": "a/../b" }), at("folder", "folder")),
        (json!({ "region": "eu central" }), at("region", "region")),
        (json!({ "accessKey": "A K" }), at("accessKey", "access")),
        (json!({ "secretKey": "a b" }), at("secretKey", "secret")),
        (
            json!({ "storageClass": "COLD-1" }),
            at("storageClass", "class"),
        ),
        (
            json!({ "storageClass": "GLACIER" }),
            at("storageClass", "archive"),
        ),
        (
            json!({ "storageClass": "DEEP_ARCHIVE" }),
            at("storageClass", "archive"),
        ),
    ] {
        let wanted = with(given("unasked-copies"), change);
        assert_eq!(refused(&harness, CREATE, wanted).await, expected);
    }
    assert!(asked("unasked-copies").is_empty());
    assert!(stored(&harness).await.is_empty());

    breaks(bucket, Some((Step::Delete, Fault::Denied)));
    let created = data(&harness, CREATE, given(bucket)).await;
    let row = stored(&harness).await;
    assert!(
        row[0].ends_with(
            r#"|works|unavailable: backup.storage.error.no_delete {"right":"s3:DeleteObject"}"#
        ),
        "{row:?}"
    );
    breaks(bucket, Some((Step::Write, Fault::Denied)));
    let moved = with(kept(&created["id"], bucket), json!({ "folder": "server2" }));
    assert_eq!(refused(&harness, UPDATE, moved).await, at("", "denied"));
    assert_eq!(stored(&harness).await, row);
    let again = with(given("again-copies"), json!({ "name": "FAULTY-copies" }));
    assert_eq!(refused(&harness, CREATE, again).await, at("name", "exists"));
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_that_did_not_work_is_checked_again_when_its_form_is_saved() {
    let harness = boot().await;
    let bucket = "mended-copies";
    let created = data(&harness, CREATE, given(bucket)).await;
    let kept = kept(&created["id"], bucket);
    let scope = json!({ "scope": { "storage": created["id"] } });
    let ends = async |end: &str| {
        let row = stored(&harness).await;
        assert!(
            row[0].starts_with(bucket) && row[0].contains(end),
            "{row:?}"
        );
    };
    for (fault, state) in [
        ((Step::Write, Fault::Denied), "|down|unavailable: "),
        ((Step::Write, Fault::NoRoom), "|full|unavailable: "),
    ] {
        breaks(bucket, Some(fault));
        data(&harness, CHECK, scope.clone()).await;
        ends(state).await;
        let renamed = with(kept.clone(), json!({ "name": "Renamed" }));
        assert_eq!(refused(&harness, UPDATE, renamed).await.0, "");
        ends(state).await;
        breaks(bucket, None);
        data(&harness, UPDATE, kept.clone()).await;
        assert!(stored(&harness).await[0].ends_with("|works"));
    }
    breaks(bucket, Some((Step::Delete, Fault::Denied)));
    data(&harness, CHECK, scope).await;
    ends("|works|unavailable: ").await;
    breaks(bucket, None);
    data(&harness, UPDATE, kept).await;
    assert!(stored(&harness).await[0].ends_with("|works"));
    harness.finish().await;
}

#[tokio::test]
async fn an_address_inside_a_cloud_is_refused_by_the_real_check() {
    let harness = Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&MODULE)
        .boot()
        .await;
    let wanted = with(
        given("inner-copies"),
        json!({ "endpoint": "http://169.254.169.254" }),
    );
    assert_eq!(
        refused(&harness, CREATE, wanted).await,
        at("endpoint", "forbidden")
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_change_made_during_a_check_is_not_lost() {
    let harness = boot().await;
    let bucket = "held-copies";
    GATE.add_permits(1);
    let created = data(&harness, CREATE, given(bucket)).await;
    let kept = kept(&created["id"], bucket);
    let moved = with(kept.clone(), json!({ "folder": "server2" }));
    let renamed = with(kept, json!({ "name": "Renamed" }));
    let (key, ()) = tokio::join!(refused(&harness, UPDATE, moved), async {
        while asked(bucket).len() < 2 {
            tokio::time::sleep(PAUSE).await;
        }
        data(&harness, UPDATE, renamed.clone()).await;
        GATE.add_permits(1);
    });
    assert_eq!(key, at("", "changed"));

    let scope = json!({ "scope": { "storage": created["id"] } });
    tokio::join!(
        async {
            breaks(bucket, Some((Step::List, Fault::Unreachable)));
            data(&harness, CHECK, scope).await;
        },
        async {
            while asked(bucket).len() < 3 {
                tokio::time::sleep(PAUSE).await;
            }
            data(&harness, UPDATE, renamed.clone()).await;
            GATE.add_permits(1);
        }
    );
    let row = stored(&harness).await;
    assert!(
        row[0].starts_with("Renamed|") && row[0].contains("|server1|"),
        "{row:?}"
    );
    assert!(row[0].ends_with("|works"), "{row:?}");
    harness.finish().await;
}

#[tokio::test]
async fn the_list_starts_with_this_server_and_warns_above_the_rows() {
    let harness = boot().await;
    let alone = data(&harness, LIST, json!({})).await;
    assert_eq!(alone["total"], json!(1));
    assert_eq!(alone["data"][0]["kind"], json!("local"));
    assert_eq!(alone["notice"]["open"]["screen"], json!(CREATE));

    let bucket = "listed-copies";
    let created = data(&harness, CREATE, given(bucket)).await;
    data(&harness, CREATE, given("a-copies")).await;
    let quiet = data(&harness, LIST, json!({})).await;
    assert!(quiet.get("notice").is_none(), "{quiet}");

    breaks(bucket, Some((Step::List, Fault::Denied)));
    let scope = json!({ "scope": { "storage": created["id"] } });
    let checked = data(&harness, CHECK, scope.clone()).await;
    let results: Vec<&Value> = checked["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| &row["result"])
        .collect();
    assert_eq!(
        results,
        [
            "ok", "ok", "failed", "skipped", "skipped", "skipped", "skipped"
        ]
    );
    let detail = checked["data"][2]["detail"].as_str().expect("a detail");
    assert!(detail.contains("s3:ListBucket"), "{detail}");

    let listed = data(
        &harness,
        LIST,
        json!({ "sort": { "key": "name", "dir": "desc" } }),
    )
    .await;
    let names: Vec<&Value> = listed["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| &row["name"])
        .collect();
    assert_eq!(names[1..], [bucket, "a-copies"]);
    assert_eq!(listed["data"][0]["id"], json!("local"));
    assert_eq!(listed["data"][1]["state"], json!("down"));
    assert_eq!(
        listed["data"][1]["place"],
        json!(format!("{bucket} · s3.example.com"))
    );
    assert_eq!(listed["notice"]["tone"], json!("danger"));
    assert_eq!(listed["notice"]["open"]["params"]["id"], created["id"]);
    let text = listed["notice"]["text"].as_str().expect("a text");
    assert!(text.contains("s3:ListBucket"), "{text}");
    let second = data(&harness, LIST, json!({ "page": 2, "pageSize": 2 })).await;
    assert_eq!(second["data"][0]["name"], json!(bucket));

    breaks(bucket, Some((Step::Delete, Fault::Slow)));
    let checked = data(&harness, CHECK, scope).await;
    assert_eq!(checked["notes"].as_array().map(Vec::len), Some(1));
    let listed = data(&harness, LIST, json!({})).await;
    assert!(listed.get("notice").is_none(), "{listed}");
    harness.finish().await;
}

#[tokio::test]
async fn a_storage_tells_what_its_copies_take() {
    let harness = boot().await;
    let limited = data(&harness, CREATE, given("a-copies")).await;
    let unlimited = with(given("b-copies"), json!({ "limitGib": null }));
    data(&harness, CREATE, unlimited).await;
    let id = limited["id"].as_str().expect("an id");
    let copies = format!(
        "INSERT INTO backup_copy (id, storage_id, kind, source, source_id, label, path, digest, \
         size, object, bytes, details, state, attempts, next_at, created_at, stored_at, updated_at) \
         SELECT 'copy-' || n, '{id}', 'site', 'test', n::text, 'shop.example.com', \
         '/srv/shop.tar.zst', '', 1, 'object-' || n, bytes, '{{}}', state, 0, '2100-01-01', now(), \
         stored_at::timestamptz, now() \
         FROM (VALUES (1, 100, 'stored', '2026-01-02T03:04:05Z'), \
         (2, 20, 'stored', '2026-01-01T00:00:00Z'), (3, 3, 'deleting', '2026-01-01T00:00:00Z'), \
         (4, 7, 'sending', NULL), (5, 1000, 'queued', NULL), (6, 5000, 'error', NULL)) \
         AS given(n, bytes, state, stored_at)"
    );
    harness
        .db()
        .execute_unprepared(&copies)
        .await
        .expect("the copies are written");

    let listed = data(&harness, LIST, json!({})).await;
    let numbers = |at: usize| {
        ["used", "limit", "copies", "sentAt"].map(|name| listed["data"][at][name].clone())
    };
    assert_eq!(
        numbers(1),
        [
            json!(130),
            json!(1_u64 << 40),
            json!(2),
            json!("2026-01-02T03:04:05Z")
        ]
    );
    assert_eq!(numbers(2), [json!(0), Value::Null, json!(0), Value::Null]);
    harness.finish().await;
}

#[tokio::test]
async fn this_server_sums_the_backups_of_the_panel_and_what_modules_hold() {
    let harness = Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&MODULE)
        .module(&WATCHER)
        .module(&SHELVES)
        .boot()
        .await;
    let made = crate::backup::run(&harness, keel_system::backup::CREATE, json!({})).await;
    let panel = made["result"]["bytes"].as_u64().expect("a size");

    let listed = data(&harness, LIST, json!({})).await;
    let row = &listed["data"][0];
    assert_eq!(
        json!([row["used"], row["copies"], row["sentAt"]]),
        json!([panel + 107, 4, "2100-01-01T00:00:00Z"])
    );
    let directory = harness.data_dir().join("backups");
    let places = format!(
        "{} · /srv/broken · /srv/first · /srv/second",
        directory.display()
    );
    assert_eq!(row["place"], json!(places));
    harness.finish().await;
}

#[tokio::test]
async fn only_an_administrator_who_may_write_reaches_a_storage() {
    let harness = boot().await;
    let bucket = "read-copies";
    let created = data(&harness, CREATE, given(bucket)).await;
    for who in [Who::Reseller, Who::A1] {
        for func in [
            LIST, GET, CREATE, UPDATE, CHECK, PREVIEW, DELETE, OPTIONS, PASSWORD, KEY,
        ] {
            let reply = harness.call(who, func, json!({})).await;
            let error = reply.error().expect("a refusal");
            assert_eq!(error.code, ErrorCode::Forbidden, "{func}: {error:?}");
        }
    }
    let before = stored(&harness).await;
    let kept_row = json!({
        "name": "Forged", "endpoint": "https://s3.example.net/", "bucket": bucket, "prefix": "",
        "accessKey": ACCESS, "secretKey": SECRET, "encrypt": false,
        "proof": { "region": REGION, "style": "path" },
    });
    let seen = json!({ "id": created["id"], "seen": "2026-12-27T10:00:00Z" });
    let outcome = json!({ "state": "down", "region": REGION, "style": "path" });
    let key = json!({ "key": { "keyId": "forged", "identity": "forged", "file": "" } });
    for (func, params) in [
        (CONNECTED, kept_row.clone()),
        (CHANGED, with(kept_row, seen.clone())),
        (REKEYED, with(key, seen.clone())),
        (CHECKED, with(outcome, seen)),
    ] {
        assert_eq!(
            refused(&harness, func, params).await.1,
            "keel.error.internal_only",
            "{func}"
        );
    }
    let mut reader = harness.principal(Who::Admin).clone();
    reader.scope = Scope::ReadOnly;
    for (func, params) in [
        (CREATE, given("unread-copies")),
        (
            UPDATE,
            with(kept(&created["id"], bucket), json!({ "name": "Other" })),
        ),
        (CHECK, json!({ "scope": { "storage": created["id"] } })),
        (
            PASSWORD,
            json!({ "id": created["id"], "password": "a password unread", "saved": true }),
        ),
        (KEY, json!({ "id": created["id"] })),
    ] {
        let reply = harness.call_as_principal(&reader, func, params).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "keel.error.token_read_only", "{func}");
    }
    assert_eq!(asked(bucket).len(), 1);
    assert!(asked("unread-copies").is_empty());
    assert_eq!(stored(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn the_table_comes_to_a_database_that_is_in_use() {
    let harness = Harness::new()
        .module(&keel_system::tasks::MODULE)
        .boot()
        .await;
    let accounts = "SELECT id FROM keel_account ORDER BY id";
    let before = harness.database().rows(accounts).await;
    assert!(!before.is_empty());
    let database = harness.stop().await;
    let harness = Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&MODULE)
        .module(&WATCHER)
        .database(database)
        .boot()
        .await;
    assert_eq!(harness.database().rows(accounts).await, before);
    data(&harness, CREATE, given("late-copies")).await;
    assert_eq!(stored(&harness).await.len(), 1);
    harness.finish().await;
}
