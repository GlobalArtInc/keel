use std::collections::BTreeMap;
use std::panic::resume_unwind;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{CONTENT_LENGTH, ETAG};
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel_age::{Identity, Opener, description_key};
use keel_sdk::chrono::Duration as Span;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::{Caller, CallerOptions, SecretCipher, TaskRunner};
use keel_sdk::types::TaskState;
use keel_system::backup::MODULE;
use keel_system::backup::api::{
    Checked, Copies, CopyKind, Fault, Keys, Parcel, Place, StorageProbe, Style,
};
use keel_system::backup::storage::copy::{CLEAN, PASS, SEND};
use keel_system::backup::storage::{CHECK, CREATE, DELETE, PREVIEW, UPDATE};
use keel_system::cron::api::{Scheduler, owner};
use keel_system::notify::POLL_JOB;
use keel_system::tasks::api::Drain;
use keel_testkit::{Builder, Harness, tokio};
use ring::digest::{SHA256, digest};
use tokio::net::TcpListener;

use crate::backup_storages::{data, given, lock, refused, with};

const PASSWORD: &str = "correct horse battery";
const DOMAIN: &str = "shop.example.com";
const SOURCE: &str = "site.copy";
const FOLDER: &str = "server1";
const UPLOAD: &str = "upload-nobody-may-see";
const PAUSE: Duration = Duration::from_millis(50);
const TRIES: usize = 600;
const LIMIT: Duration = Duration::from_secs(120);
const LONG: usize = 17 << 20;
const STATES: &str = "SELECT concat_ws('|', source_id, state, split_part(error, ' ', 2)) FROM backup_copy ORDER BY source_id";
const BEGUN: &str = "SELECT (upload IS NOT NULL)::text FROM backup_copy WHERE state = 'sending'";
const STORAGE: &str = "SELECT state FROM backup_storage";
const TRIED: &str = "SELECT sum(attempts)::text FROM backup_copy";
const WAITING: &str = "SELECT concat_ws('|', function, count(*)) FROM task_job WHERE state = 'queued' GROUP BY function ORDER BY function";
const BLOCKED: &str = "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Errand {
    Copy,
    Description,
    Abort,
    Uploads,
}

#[derive(Default)]
struct Shelf {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    uploads: Mutex<BTreeMap<String, Upload>>,
    begun: Mutex<usize>,
    is_holding: AtomicBool,
    refused: Mutex<Option<Errand>>,
}

#[derive(Default)]
struct Upload {
    key: String,
    parts: BTreeMap<u32, Bytes>,
}

impl Shelf {
    fn holds(&self, is_holding: bool) {
        self.is_holding.store(is_holding, Ordering::Relaxed);
    }

    fn refuses(&self, refused: Option<Errand>) {
        *lock(&self.refused) = refused;
    }

    fn names(&self, within: &str) -> Vec<String> {
        lock(&self.objects)
            .keys()
            .filter(|name| name.starts_with(within))
            .cloned()
            .collect()
    }

    fn object(&self, name: &str) -> Vec<u8> {
        lock(&self.objects)[name].clone()
    }

    fn begin(&self, id: &str, key: &str) {
        let upload = Upload {
            key: key.to_owned(),
            ..Upload::default()
        };
        lock(&self.uploads).insert(id.to_owned(), upload);
    }

    fn listed(&self, within: &str) -> String {
        let uploads: String = lock(&self.uploads)
            .iter()
            .filter(|(_, upload)| upload.key.starts_with(within))
            .map(|(id, upload)| {
                let key = &upload.key;
                format!("<Upload><Key>{key}</Key><UploadId>{id}</UploadId></Upload>")
            })
            .collect();
        format!("<ListMultipartUploadsResult>{uploads}</ListMultipartUploadsResult>")
    }

    async fn served(self: &Arc<Self>) -> String {
        let router = Router::new()
            .fallback(answered)
            .layer(DefaultBodyLimit::disable())
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port is free");
        let address = listener.local_addr().expect("an address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{address}")
    }
}

fn failed(status: StatusCode, code: &str) -> Response {
    let body = format!("<Error><Code>{code}</Code><UploadId>{UPLOAD}</UploadId></Error>");
    (status, body).into_response()
}

async fn answered(
    State(shelf): State<Arc<Shelf>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().trim_start_matches('/');
    let key = path.split_once('/').map_or("", |(_, key)| key).to_owned();
    let query = uri.query().unwrap_or_default().replace("%2F", "/");
    let asked = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(found, _)| *found == name)
            .map(|(_, value)| value.to_owned())
    };
    let is_copy = method == Method::PUT && key.contains("/site/");
    while is_copy && shelf.is_holding.load(Ordering::Relaxed) {
        tokio::time::sleep(PAUSE).await;
    }
    let errand = match method.as_str() {
        "PUT" if is_copy && key.ends_with(".json") => Some(Errand::Description),
        "PUT" if is_copy => Some(Errand::Copy),
        "DELETE" if asked("uploadId").is_some() => Some(Errand::Abort),
        "GET" if asked("uploads").is_some() => Some(Errand::Uploads),
        _ => None,
    };
    if errand.is_some() && *lock(&shelf.refused) == errand {
        return match errand {
            Some(Errand::Copy) => failed(StatusCode::INSUFFICIENT_STORAGE, "QuotaExceeded"),
            _ => failed(StatusCode::FORBIDDEN, "AccessDenied"),
        };
    }
    let lost = || failed(StatusCode::NOT_FOUND, "NoSuchKey");
    let within = asked("prefix").unwrap_or_default();
    match (method.as_str(), asked("uploadId")) {
        ("GET", None) if key.is_empty() && asked("uploads").is_some() => {
            shelf.listed(&within).into_response()
        }
        ("GET", None) if key.is_empty() => "<ListBucketResult/>".into_response(),
        ("GET", None) => lock(&shelf.objects)
            .get(&key)
            .map_or_else(lost, |object| object.clone().into_response()),
        ("HEAD", None) => lock(&shelf.objects).get(&key).map_or_else(lost, |object| {
            [(CONTENT_LENGTH, object.len().to_string())].into_response()
        }),
        ("PUT", None) => {
            lock(&shelf.objects).insert(key, body.to_vec());
            StatusCode::OK.into_response()
        }
        ("DELETE", None) => {
            lock(&shelf.objects).remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        ("POST", None) => {
            let number = {
                let mut begun = lock(&shelf.begun);
                *begun += 1;
                *begun
            };
            let id = format!("{UPLOAD}-{number}");
            shelf.begin(&id, &key);
            format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>")
                .into_response()
        }
        ("PUT", Some(id)) => {
            let number: Option<u32> = asked("partNumber").and_then(|number| number.parse().ok());
            let mut uploads = lock(&shelf.uploads);
            let (Some(number), Some(upload)) = (number, uploads.get_mut(&id)) else {
                return failed(StatusCode::NOT_FOUND, "NoSuchUpload");
            };
            upload.parts.insert(number, body);
            [(ETAG, format!("\"{number}\""))].into_response()
        }
        ("POST", Some(id)) => {
            let Some(upload) = lock(&shelf.uploads).remove(&id) else {
                return failed(StatusCode::NOT_FOUND, "NoSuchUpload");
            };
            let whole = upload.parts.into_values().flatten().collect();
            lock(&shelf.objects).insert(key, whole);
            "<CompleteMultipartUploadResult/>".into_response()
        }
        ("DELETE", Some(id)) => match lock(&shelf.uploads).remove(&id) {
            Some(_) => StatusCode::NO_CONTENT.into_response(),
            None => failed(StatusCode::NOT_FOUND, "NoSuchUpload"),
        },
        _ => failed(StatusCode::BAD_REQUEST, "InvalidRequest"),
    }
}

static IS_SILENT: AtomicBool = AtomicBool::new(false);

struct Quiet;

#[async_trait]
impl StorageProbe for Quiet {
    async fn check(&self, place: &Place, _: &Keys, _: Option<&str>) -> Checked {
        Checked {
            failed: None,
            region: place.region().to_owned(),
            style: Style::Path,
            left: false,
        }
    }

    async fn head(&self, _: &Place, _: &Keys, _: &str) -> Result<Option<u64>, Fault> {
        if IS_SILENT.load(Ordering::Relaxed) {
            Err(Fault::Unreachable)
        } else {
            Ok(None)
        }
    }

    async fn put(
        &self,
        _: &Place,
        _: &Keys,
        _: Option<&str>,
        _: &str,
        _: &[u8],
    ) -> Result<(), Fault> {
        Ok(())
    }
}

static QUIET: ModuleDef = ModuleDef {
    id: "quiet",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn StorageProbe>(Arc::new(Quiet));
        Ok(())
    },
};

fn modules() -> Builder {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::tasks::MODULE)
        .module(&MODULE)
}

struct Stand {
    harness: Harness,
    shelf: Arc<Shelf>,
    form: Value,
    id: Value,
}

impl Stand {
    async fn of(builder: Builder, changes: Value) -> Self {
        let harness = builder.boot().await;
        let shelf = Arc::<Shelf>::default();
        let place = json!({
            "endpoint": shelf.served().await, "folder": FOLDER, "addressing": "path",
            "limitGib": null,
        });
        let form = with(with(given("copies"), place), changes);
        let id = data(&harness, CREATE, form.clone()).await["id"].clone();
        Self {
            harness,
            shelf,
            form,
            id,
        }
    }

    fn service<T: ?Sized + Send + Sync + 'static>(&self) -> Arc<T> {
        self.harness
            .registry()
            .services()
            .get::<T>()
            .expect("the service")
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn run(&self, sql: &str) {
        self.harness
            .db()
            .execute_unprepared(sql)
            .await
            .expect("the statement runs");
    }

    async fn until(&self, sql: &str, wanted: &[&str]) {
        let mut found = Vec::new();
        for _ in 0..TRIES {
            found = self.rows(sql).await;
            if found == wanted {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
        panic!("{wanted:?} did not come, there is {found:?}");
    }

    async fn begin(&self) -> Db {
        Db::from_transaction(self.harness.db().begin().await.expect("a transaction"))
    }

    async fn queue(&self, parcel: Parcel) -> Result<Id> {
        let storage = self.id.as_str().expect("the id of the storage");
        let tx = self.begin().await;
        let id = self
            .service::<dyn Copies>()
            .queue(&tx, storage, parcel)
            .await?;
        commit(tx).await;
        Ok(id)
    }

    async fn queue_all(&self, names: &[&str]) {
        for name in names {
            let parcel = parcel(self.harness.data_dir(), name, b"the archive of a shop");
            self.queue(parcel).await.expect("is queued");
        }
    }

    async fn forget(&self, name: &str) {
        let tx = self.begin().await;
        let copies = self.service::<dyn Copies>();
        let forgotten = copies.forget(&tx, SOURCE, &[name.to_owned()]).await;
        forgotten.expect("forgets");
        commit(tx).await;
    }

    async fn pass(&self, is_daily: bool) {
        let passed = self.call(PASS, json!({ "daily": is_daily })).await;
        passed.expect("the pass ends");
    }

    async fn paused(&self) -> Arc<Drain> {
        let drain = self.service::<Drain>();
        let paused = drain.quiesce(Id::generate()).await.expect("pauses");
        assert!(paused.still_running.is_empty());
        drain
    }

    async fn call(&self, func: &str, params: Value) -> Result<Value> {
        self.service::<dyn Caller>()
            .call(owner(), func, params, CallerOptions::default())
            .await
    }

    fn within(&self) -> String {
        format!("{FOLDER}/v1/{}/", self.harness.instance())
    }

    fn copies(&self) -> Vec<String> {
        self.shelf.names(&self.within())
    }

    async fn left(&self, copies: usize, uploads: &[&str]) {
        for _ in 0..TRIES {
            let found: Vec<String> = lock(&self.shelf.uploads).keys().cloned().collect();
            if self.copies().len() == copies && found == uploads {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
        panic!("{:?} stays in the storage", self.copies());
    }

    async fn problems(&self, wanted: &[&str]) {
        let scheduler = self.service::<Scheduler>();
        for _ in 0..TRIES {
            if let Ok(started) = scheduler.run_now(POLL_JOB).await {
                scheduler.wait(started.run).await.expect("an outcome");
            }
            let open = "SELECT concat_ws('|', key, params_json->>'name', params_json->>'waiting') FROM notify_problem WHERE cleared_at IS NULL";
            if self.rows(open).await == wanted {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
        panic!("the problems are not {wanted:?}");
    }

    async fn told_nothing(&self) {
        let copies = self.service::<dyn Copies>();
        let ids = ["first".to_owned()];
        let db = self.begin().await;
        let views = copies.of(&db, SOURCE, &ids).await.expect("the copies");
        assert_eq!(views.len(), 1);
        let mut texts = vec![format!("{views:?}")];
        for table in ["task_job", "backup_copy", "keel_outbox"] {
            let rows = format!("SELECT row_to_json(kept)::text FROM {table} AS kept");
            texts.extend(self.rows(&rows).await);
        }
        let logs = self.harness.data_dir().join("tasks");
        for log in std::fs::read_dir(logs).into_iter().flatten() {
            let log = log.expect("a file").path();
            texts.push(std::fs::read_to_string(log).expect("a log"));
        }
        let secret = self.form["secretKey"].as_str().expect("a secret");
        for text in texts {
            for secret in [secret, PASSWORD, UPLOAD, "AGE-SECRET-KEY"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }
}

async fn commit(tx: Db) {
    tx.into_transaction()
        .expect("nobody else holds it")
        .expect("a transaction")
        .commit()
        .await
        .expect("commits");
}

fn limited(test: impl AsyncFnOnce() + Send + 'static) {
    let (ended, end) = channel::<()>();
    let name = thread::current().name().unwrap_or_default().to_owned();
    let running = thread::Builder::new()
        .name(name)
        .spawn(move || {
            let _ended = ended;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime")
                .block_on(test());
        })
        .expect("a thread");
    if end.recv_timeout(LIMIT) == Err(RecvTimeoutError::Timeout) {
        panic!("the test has not ended in {LIMIT:?}: it waits for what never comes");
    }
    if let Err(failed) = running.join() {
        resume_unwind(failed);
    }
}

fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_u32;
    let next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()[0]
    };
    std::iter::repeat_with(next).take(length).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parcel(folder: &Path, name: &str, text: &[u8]) -> Parcel {
    let path = folder.join(format!("{name}.tar.zst"));
    std::fs::write(&path, text).expect("an archive");
    Parcel {
        kind: CopyKind::Site,
        source: SOURCE.to_owned(),
        source_id: name.to_owned(),
        account_id: None,
        label: DOMAIN.to_owned(),
        path,
        size: text.len() as u64,
        digest: hex(digest(&SHA256, text).as_ref()),
        details: json!({ "domain": DOMAIN }),
    }
}

fn opened(identity: &Identity, sealed: &[u8]) -> Vec<u8> {
    let (mut opener, mut text) = (Opener::with(identity), Vec::new());
    opener.update(sealed, &mut text).expect("opens");
    opener.finish(&mut text).expect("ends");
    text
}

#[test]
fn a_copy_is_sealed_on_its_way_and_described_beside_it() {
    limited(async || {
        let locked = json!({ "encrypt": true, "password": PASSWORD, "saved": true });
        let stand = Stand::of(modules(), locked).await;
        let keys = format!("{FOLDER}/v1/keys/");
        let files = stand.shelf.names(&keys);
        assert_eq!(files.len(), 2);
        lock(&stand.shelf.objects).remove(&files[0]);

        let text = noise(LONG);
        let parcel = parcel(stand.harness.data_dir(), "first", &text);
        let digest = parcel.digest.clone();
        let id = stand.queue(parcel).await.expect("is queued");
        stand.until(STATES, &["first|stored"]).await;
        let jobs = format!("SELECT DISTINCT state FROM task_job WHERE function = '{SEND}'");
        stand.until(&jobs, &["done"]).await;
        assert_eq!(stand.shelf.names(&keys), files);
        let name = format!("{}site/{id}", stand.within());
        assert_eq!(
            stand.copies(),
            [format!("{name}.age"), format!("{name}.json")]
        );

        let sealed = stand
            .rows("SELECT identity_sealed FROM backup_storage_key")
            .await;
        let identity = stand
            .service::<dyn SecretCipher>()
            .open(&sealed[0])
            .expect("opens");
        let identity: Identity = str::from_utf8(&identity)
            .expect("a text")
            .parse()
            .expect("a key");
        let object = stand.shelf.object(&format!("{name}.age"));
        assert!(opened(&identity, &object) == text);

        let description = stand.shelf.object(&format!("{name}.json"));
        let description: Value = serde_json::from_slice(&description).expect("a description");
        let body = description["body"].as_str().expect("a body");
        let mac = hex(&description_key(&identity).sign(body.as_bytes()));
        assert_eq!(description["mac"], json!(mac));
        assert!(!body.contains(DOMAIN), "{body}");
        let body: Value = serde_json::from_str(body).expect("a document");
        assert_eq!(body["id"], json!(id));
        assert_eq!(body["bytes"], json!(object.len()));
        let sealed = STANDARD
            .decode(body["sealed"].as_str().expect("a sealed part"))
            .expect("base64");
        let sealed: Value =
            serde_json::from_slice(&opened(&identity, &sealed)).expect("a document");
        assert_eq!(sealed["label"], json!(DOMAIN));
        assert_eq!(sealed["digest"], json!(digest));
        stand.told_nothing().await;
        stand.harness.finish().await;
    });
}

#[test]
fn an_archive_replaced_after_it_was_queued_is_not_sent() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let text = b"the archive of a shop";
        let parcel = parcel(stand.harness.data_dir(), "first", text);
        std::fs::write(&parcel.path, text.to_ascii_uppercase()).expect("another archive");
        let id = stand.queue(parcel.clone()).await.expect("is queued");
        stand
            .until(STATES, &["first|error|backup.copy.error.changed"])
            .await;
        assert!(stand.copies().is_empty());

        std::fs::write(&parcel.path, text).expect("the archive");
        assert_eq!(stand.queue(parcel.clone()).await.expect("again"), id);
        stand.until(STATES, &["first|stored"]).await;
        let name = format!("{}site/{id}.tar.zst", stand.within());
        assert_eq!(stand.shelf.object(&name), text);

        let twice = stand.queue(parcel.clone()).await.expect_err("is there");
        assert_eq!(twice.key(), "backup.copy.error.exists");
        let panel = Parcel {
            kind: CopyKind::Panel,
            source_id: "panel".to_owned(),
            ..parcel
        };
        let open = stand.queue(panel).await.expect_err("holds keys");
        assert_eq!(open.key(), "backup.copy.error.open");
        stand.harness.finish().await;
    });
}

#[test]
fn a_sending_cut_off_in_the_middle_is_aborted_after_the_start_and_goes_again() {
    limited(async || {
        for is_crash in [false, true] {
            let folder = tempfile::tempdir().expect("a folder");
            let stand = Stand::of(modules().data_dir(folder.path()), json!({})).await;
            stand.shelf.holds(true);
            stand.shelf.refuses(Some(Errand::Abort));
            let text = noise(LONG);
            let parcel = parcel(folder.path(), "first", &text);
            stand.queue(parcel).await.expect("is queued");
            stand.until(BEGUN, &["true"]).await;
            stand.told_nothing().await;

            let (instance, key) = (stand.harness.instance(), stand.harness.key().clone());
            let Stand {
                harness,
                shelf,
                form,
                id,
            } = stand;
            let database = harness.stop().await;
            assert_eq!(
                database.rows(STATES).await,
                ["first|queued|backup.copy.error.stopped"]
            );
            let ended = format!("SELECT state FROM task_job WHERE function = '{SEND}'");
            assert_eq!(database.rows(&ended).await, ["interrupted"]);
            assert_eq!(lock(&shelf.uploads).len(), 1);
            if is_crash {
                let left = "UPDATE backup_copy SET state = 'sending', error = NULL";
                let storage = database.storage().await;
                let crashed = storage.db().execute_unprepared(left).await;
                crashed.expect("as after a crash");
            }
            shelf.holds(false);
            shelf.refuses(None);

            let harness = modules()
                .database(database)
                .data_dir(folder.path())
                .instance(instance)
                .key(key)
                .boot()
                .await;
            let stand = Stand {
                harness,
                shelf,
                form,
                id,
            };
            stand.until(STATES, &["first|stored"]).await;
            stand.left(2, &[]).await;
            assert!(stand.shelf.object(&stand.copies()[1]) == text);
            stand.harness.finish().await;
        }
    });
}

#[test]
fn a_copy_over_the_limit_waits_and_two_sendings_never_share_the_same_room() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        stand
            .run("UPDATE backup_storage SET limit_bytes = 1500")
            .await;
        stand.shelf.holds(true);
        let text = noise(1000);
        for name in ["first", "second"] {
            let parcel = parcel(stand.harness.data_dir(), name, &text);
            stand.queue(parcel).await.expect("is queued");
        }
        let states = "SELECT concat_ws('|', state, split_part(error, ' ', 2)) FROM backup_copy ORDER BY state";
        let waits = "queued|backup.storage.error.full";
        let params = json!({ "storage": stand.id });
        let send = || stand.call(SEND, params.clone());
        let (first, second, ()) = tokio::join!(send(), send(), async {
            stand.until(states, &[waits, "sending"]).await;
            stand.shelf.holds(false);
        });
        first.and(second).expect("both end");
        stand.until(states, &[waits, "stored"]).await;
        assert_eq!(stand.rows(STORAGE).await, ["full"]);
        assert_eq!(stand.copies().len(), 2);
        assert!(stand.shelf.object(&stand.copies()[1]) == text);

        let raised = with(stand.form.clone(), json!({ "id": stand.id }));
        data(&stand.harness, UPDATE, raised).await;
        stand.until(states, &["stored", "stored"]).await;
        assert_eq!(stand.rows(STORAGE).await, ["works"]);
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_without_room_is_tried_with_one_copy_and_not_with_all_of_them() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        stand.shelf.refuses(Some(Errand::Copy));
        let drain = stand.paused().await;
        stand.queue_all(&["first", "second", "third"]).await;
        drain.resume().expect("goes on");
        stand.until(STORAGE, &["full"]).await;
        drain.drain().await.expect("the tasks end");
        let sent = stand.call(SEND, json!({ "storage": stand.id })).await;
        assert_eq!(sent.expect("takes nothing"), json!({ "sent": 0 }));
        stand.queue_all(&["fourth"]).await;
        let asked = format!("SELECT count(*)::text FROM task_job WHERE function = '{SEND}'");
        assert_eq!(stand.rows(&asked).await, ["1"]);
        assert_eq!(stand.rows(TRIED).await, ["1"]);
        assert!(stand.copies().is_empty());
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_that_does_not_answer_is_tried_at_the_next_pass_and_is_a_problem_until_then() {
    limited(async || {
        let locked = json!({ "encrypt": true, "password": PASSWORD, "saved": true });
        let stand = Stand::of(modules().module(&QUIET), locked).await;
        IS_SILENT.store(true, Ordering::Relaxed);
        let parcel = parcel(stand.harness.data_dir(), "first", b"the archive of a shop");
        stand.queue(parcel).await.expect("is queued");
        stand
            .until(STATES, &["first|queued|backup.storage.error.unreachable"])
            .await;
        assert_eq!(stand.rows(STORAGE).await, ["down"]);
        let later = stand.harness.clock().now() + Span::minutes(45);
        let waiting = format!(
            "SELECT (next_at = '{}'::timestamptz)::text FROM backup_copy",
            later.to_rfc3339()
        );
        assert_eq!(stand.rows(&waiting).await, ["true"]);
        stand
            .problems(&["backup.storage.problem.down|copies|1"])
            .await;

        IS_SILENT.store(false, Ordering::Relaxed);
        stand.harness.clock().advance(Span::minutes(59));
        stand.pass(false).await;
        stand.until(STATES, &["first|stored"]).await;
        assert_eq!(stand.rows(STORAGE).await, ["works"]);
        stand.problems(&[]).await;

        IS_SILENT.store(true, Ordering::Relaxed);
        stand.queue_all(&["second"]).await;
        let silent = "second|queued|backup.storage.error.unreachable";
        stand.until(STATES, &["first|stored", silent]).await;
        IS_SILENT.store(false, Ordering::Relaxed);
        let storage = json!({ "scope": { "storage": stand.id } });
        data(&stand.harness, CHECK, storage).await;
        stand
            .until(STATES, &["first|stored", "second|stored"])
            .await;
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_with_nothing_to_send_is_checked_by_the_pass_until_it_works() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let found = "SELECT concat_ws('|', state, split_part(error, ' ', 2)) FROM backup_storage";
        for state in ["down", "full"] {
            stand
                .run(&format!("UPDATE backup_storage SET state = '{state}'"))
                .await;
            stand.shelf.refuses(Some(Errand::Abort));
            stand.pass(false).await;
            stand
                .until(found, &["down|backup.storage.error.denied"])
                .await;
            stand.shelf.refuses(None);
            stand.pass(false).await;
            stand.until(found, &["works"]).await;
        }
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_has_one_waiting_task_and_a_copy_never_counts_on_one_that_has_started() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let drain = stand.paused().await;
        stand.queue_all(&["first", "second"]).await;
        let one = format!("{SEND}|1");
        assert_eq!(stand.rows(WAITING).await, [one.as_str()]);

        let started = stand.begin().await;
        started
            .execute_unprepared("SELECT id FROM backup_storage FOR UPDATE")
            .await
            .expect("holds the row of the storage");
        tokio::join!(stand.queue_all(&["third"]), async {
            stand.until(BLOCKED, &["1"]).await;
            stand
                .run("UPDATE task_job SET state = 'running' WHERE state = 'queued'")
                .await;
            commit(started).await;
        });
        assert_eq!(stand.rows(WAITING).await, [one.as_str()]);

        stand.run("UPDATE backup_copy SET attempts = 1").await;
        stand.forget("first").await;
        stand.forget("second").await;
        assert_eq!(stand.rows(WAITING).await, [format!("{CLEAN}|1"), one]);
        for _ in 0..2 {
            stand.pass(true).await;
            assert_eq!(
                stand.rows(WAITING).await,
                [format!("{CLEAN}|2"), format!("{SEND}|2")]
            );
        }
        drain.resume().expect("goes on");
        stand.until(STATES, &["third|stored"]).await;
        stand.harness.finish().await;
    });
}

#[test]
fn a_copy_without_its_description_is_taken_back_and_nothing_secret_is_told() {
    limited(async || {
        let locked = json!({ "encrypt": true, "password": PASSWORD, "saved": true });
        let stand = Stand::of(modules(), locked).await;
        stand.shelf.refuses(Some(Errand::Description));
        let parcel = parcel(stand.harness.data_dir(), "first", &noise(LONG));
        stand.queue(parcel).await.expect("is queued");
        stand
            .until(STATES, &["first|queued|backup.storage.error.denied"])
            .await;
        stand.left(0, &[]).await;
        let drained = stand.service::<Drain>().drain().await;
        drained.expect("the tasks end");
        stand.told_nothing().await;
        stand.harness.finish().await;
    });
}

#[test]
fn a_copy_nobody_wants_any_more_is_taken_back_while_it_is_being_sent() {
    limited(async || {
        for is_forgotten in [true, false] {
            let stand = Stand::of(modules(), json!({})).await;
            let stored = parcel(stand.harness.data_dir(), "first", b"the archive of a shop");
            stand.queue(stored).await.expect("is queued");
            stand.until(STATES, &["first|stored"]).await;
            stand.shelf.holds(true);
            let sent = parcel(stand.harness.data_dir(), "second", &noise(LONG));
            stand.queue(sent).await.expect("is queued");
            stand.until(BEGUN, &["true"]).await;
            if is_forgotten {
                let ids = ["first", "second"].map(str::to_owned);
                let tx = stand.begin().await;
                let copies = stand.service::<dyn Copies>();
                copies.forget(&tx, SOURCE, &ids).await.expect("forgets");
                commit(tx).await;
            } else {
                let batch = json!({ "ids": [stand.id] });
                let preview = data(&stand.harness, PREVIEW, batch.clone()).await;
                let banner = preview["banner"].as_str().expect("a banner");
                assert!(banner.contains("copies: 1."), "{banner}");
                data(&stand.harness, DELETE, batch).await;
            }
            stand.until("SELECT id FROM backup_copy", &[]).await;
            let kept = if is_forgotten { 0 } else { 2 };
            stand.left(kept, &[]).await;
            stand.harness.finish().await;
        }
    });
}

#[test]
fn a_removal_never_waits_for_what_is_not_there_or_cannot_be_cancelled() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let drain = stand.paused().await;
        stand.queue_all(&["first", "second"]).await;
        let copies = stand.service::<dyn Copies>();
        let tx = stand.begin().await;
        let released = copies
            .release(
                &tx,
                SOURCE,
                &["second".to_owned()],
                stand.harness.clock().now(),
            )
            .await;
        released.expect("releases");
        commit(tx).await;
        stand.forget("first").await;
        assert_eq!(stand.rows(STATES).await, ["second|queued"]);
        stand.pass(false).await;
        assert!(stand.rows(STATES).await.is_empty());
        assert_eq!(stand.rows(WAITING).await, [format!("{SEND}|1")]);
        drain.resume().expect("goes on");
        drain.drain().await.expect("the tasks end");

        stand.shelf.holds(true);
        stand.shelf.refuses(Some(Errand::Abort));
        let parcel = parcel(stand.harness.data_dir(), "third", &noise(LONG));
        stand.queue(parcel).await.expect("is queued");
        stand.until(BEGUN, &["true"]).await;
        let running = "SELECT id FROM task_job WHERE state = 'running'";
        let task: Id = stand.rows(running).await[0].parse().expect("an id");
        let cancelled = stand.service::<dyn TaskRunner>().cancel(task).await;
        cancelled.expect("stops");
        stand
            .until(STATES, &["third|queued|backup.copy.error.stopped"])
            .await;
        let ended = drain.wait(task).await.expect("the task ends");
        assert_eq!(ended, TaskState::Cancelled);
        stand.forget("third").await;
        stand.until("SELECT id FROM backup_copy", &[]).await;
        assert_eq!(lock(&stand.shelf.uploads).len(), 1);
        stand.shelf.refuses(None);
        stand.pass(true).await;
        stand.left(0, &[]).await;
        stand.harness.finish().await;
    });
}

#[test]
fn a_storage_moves_only_to_a_place_that_has_its_copies_and_not_during_a_sending() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let mut again = parcel(stand.harness.data_dir(), "first", b"the archive of a shop");
        stand.queue(again.clone()).await.expect("is queued");
        stand.until(STATES, &["first|stored"]).await;
        let form = with(stand.form.clone(), json!({ "id": stand.id }));
        let refusal = |key: &str| (String::new(), format!("backup.storage.error.{key}"));
        let folder = with(form.clone(), json!({ "folder": "server2" }));
        assert_eq!(
            refused(&stand.harness, UPDATE, folder).await,
            refusal("elsewhere")
        );

        let address = stand.shelf.served().await;
        let moved = with(form, json!({ "endpoint": address }));
        stand.shelf.holds(true);
        again.source_id = "second".to_owned();
        stand.queue(again).await.expect("is queued");
        stand
            .until(STATES, &["first|stored", "second|sending"])
            .await;
        assert_eq!(
            refused(&stand.harness, UPDATE, moved.clone()).await,
            refusal("busy")
        );
        stand.shelf.holds(false);
        stand
            .until(STATES, &["first|stored", "second|stored"])
            .await;
        data(&stand.harness, UPDATE, moved).await;
        let kept = stand.rows("SELECT endpoint FROM backup_storage").await;
        assert_eq!(kept, [format!("{address}/")]);
        stand.harness.finish().await;
    });
}

#[test]
fn the_daily_pass_removes_what_expired_and_aborts_what_nobody_sends() {
    limited(async || {
        let stand = Stand::of(modules(), json!({})).await;
        let parcel = parcel(stand.harness.data_dir(), "first", b"the archive of a shop");
        stand.queue(parcel).await.expect("is queued");
        stand.until(STATES, &["first|stored"]).await;
        let until = stand.harness.clock().now() + Span::hours(1);
        let ids = ["first".to_owned()];
        let tx = stand.begin().await;
        let copies = stand.service::<dyn Copies>();
        let released = copies.release(&tx, SOURCE, &ids, until).await;
        released.expect("releases");
        commit(tx).await;

        let other = format!("{FOLDER}/v1/{}/site/other.age", Id::generate());
        let own = format!("{}site/{}.age", stand.within(), Id::generate());
        for (id, key) in [("other", other), ("own", own)] {
            stand.shelf.begin(id, &key);
        }
        stand.shelf.refuses(Some(Errand::Uploads));
        stand.pass(true).await;
        let ended = format!("SELECT state FROM task_job WHERE function = '{CLEAN}'");
        stand.until(&ended, &["done"]).await;
        stand.left(2, &["other", "own"]).await;
        stand.shelf.refuses(None);
        stand.pass(true).await;
        stand.left(2, &["other"]).await;
        stand.harness.clock().advance(Span::hours(2));
        stand.pass(true).await;
        stand.until("SELECT id FROM backup_copy", &[]).await;
        stand.left(0, &["other"]).await;
        stand.harness.finish().await;
    });
}
