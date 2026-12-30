use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keel_kernel::dispatcher::{self, CallOptions, Dispatcher, LiveBus, Reply};
use keel_kernel::secret::Key;
use keel_kernel::{Composition, Kernel, Storage};
use keel_sdk::prelude::*;
use keel_sdk::system::{
    AuditEvent, AuditOutcome, AuditSink, Caller, CallerOptions, Client, ExternalHook, Frame,
    LiveEvents, TaskSink,
};
use keel_sdk::{Registrar, TaskHandle, TaskStop, migrator};
use keel_testkit::{FixedClock, TestDatabase};
use keel_types::{Check, ErrorCode, Scope, Via};
use sea_orm::{ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set};

pub const ROOT: &str = "00000000000000000000000000";
pub const RESELLER: &str = "01J8A0000000000000000000A1";
pub const CUSTOMER: &str = "01J8A0000000000000000000A2";
pub const OTHER: &str = "01J8A0000000000000000000A3";

mod book {
    use keel_sdk::Owned;
    use keel_sdk::schemars::JsonSchema;
    use keel_sdk::sea_orm::entity::prelude::*;
    use keel_sdk::serde::Serialize;
    use keel_sdk::serde_json::json;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, JsonSchema)]
    #[sea_orm(table_name = "shelf_book")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: String,
        pub account_id: String,
        pub title: String,
        pub pages: i32,
        #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
        pub note: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl Owned for Entity {
        fn account_column() -> Self::Column {
            Column::AccountId
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pick {
    id: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct BookEdit {
    id: Option<Id>,
    title: String,
    pages: i32,
    #[schemars(extend("x-keel" = json!({ "level": "reseller" })))]
    account: Option<Id>,
    #[schemars(extend("x-keel" = json!({ "level": "admin" })))]
    note: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "domain" })))]
    site: Option<String>,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    token: Option<Secret>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Saved {
    id: Id,
    #[schemars(extend("x-keel" = json!({ "secret": true })))]
    token: Option<String>,
    #[schemars(extend("x-keel" = json!({ "once": true })))]
    receipt: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Relay {
    title: String,
    token: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Batch {
    ids: Vec<Id>,
    pages: i32,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pair {
    first: String,
    second: String,
    fail: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Probe {
    #[schemars(extend("x-keel" = json!({ "check": "domain" })))]
    domain: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "ip" })))]
    ip: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "cidr" })))]
    cidr: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "email" })))]
    email: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "int" })))]
    int: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "name" })))]
    name: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "port" })))]
    port: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "path" })))]
    path: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "ipv4" })))]
    ipv4: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "ipv6" })))]
    ipv6: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "quoted" })))]
    quoted: Option<String>,
    #[schemars(extend("x-keel" = json!({ "check": "caa" })))]
    caa: Option<String>,
    hosts: Option<Vec<Host>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Host {
    #[schemars(extend("x-keel" = json!({ "check": "ip" })))]
    ip: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Mark {
    id: Id,
    label: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Peek {
    transaction: bool,
    tx_error: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Reported {
    task: Option<Id>,
    resumed: Option<Value>,
    cancelled: bool,
    nested: Option<Id>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Reflected {
    task: Option<Id>,
}

#[derive(Default)]
struct Recorder {
    audit: Mutex<Vec<AuditEvent>>,
    after: Mutex<Vec<(String, String)>>,
    before_saw_transaction: Mutex<Vec<(String, bool)>>,
}

impl AuditSink for Recorder {
    fn record(&self, event: AuditEvent) {
        self.audit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

impl Recorder {
    fn audit_of(&self, request_id: &str) -> Vec<AuditEvent> {
        self.audit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|event| event.request_id == request_id)
            .cloned()
            .collect()
    }

    fn after_of(&self, request_id: &str) -> Vec<String> {
        self.after
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(id, _)| id == request_id)
            .map(|(_, title)| title.clone())
            .collect()
    }
}

static RECORDER: LazyLock<Arc<Recorder>> = LazyLock::new(Arc::default);

struct Limited;

#[async_trait]
impl Guard for Limited {
    async fn check(&self, _: &str, call: &Call<Value>) -> Result<()> {
        if call.principal().login == "limited" {
            return Err(KeelError::rate_limited("shelf.error.limited"));
        }
        Ok(())
    }
}

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/tests/kernel/modules/shelf/migrations")
        .table("keel_migration_shelf");

static SHELF: ModuleDef = ModuleDef {
    id: "shelf",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: Some(&MIGRATIONS),
    init,
};

const EN: &str = r#"{ "shelf": { "book": {
    "list": { "title": "Books" }, "edit": { "title": "Book" }, "empty": "No books",
    "pages": "Pages", "account": "Account", "note": "Note", "site": "Site", "token": "Token",
    "column": { "pages": "Pages", "account_id": "Account", "note": "Note" } } } }"#;

fn init(r: &mut Registrar) -> Result<()> {
    r.function(list())
        .function(ledger())
        .function(get())
        .function(edit())
        .function(batch())
        .function(mark())
        .function(pair())
        .function(relay())
        .function(probe())
        .function(peek())
        .function(report())
        .function(reflect())
        .permission("shelf.book.read", &[Level::User, Level::Reseller])
        .permission("shelf.book.manage", &[Level::User, Level::Reseller])
        .permission("shelf.book.pair", &[Level::Reseller])
        .i18n("en", EN)
        .guard(Arc::new(Limited))
        .provide::<dyn AuditSink>(RECORDER.clone())
        .before("shelf.book.edit", |call: Call<Value>| async move {
            let title = call.params()["title"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            RECORDER
                .before_saw_transaction
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((call.request_id().to_owned(), call.tx().is_ok()));
            match title.as_str() {
                "veto" => Err(KeelError::conflict("shelf.book.error.veto")
                    .field("title")
                    .param("title", title)),
                "enrich" => Ok(Before::Enrich(json!({ "pages": 42 }))),
                "enrich-list" => Ok(Before::Enrich(json!(["pages", 42]))),
                "slow" => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok(Before::Proceed)
                }
                _ => Ok(Before::Proceed),
            }
        })
        .within("shelf.book.edit", |call: Call<Value>| async move {
            call.tx()?;
            if call.params()["title"] == json!("within") {
                return Err(KeelError::conflict("shelf.book.error.within"));
            }
            Ok(())
        });
    Ok(())
}

fn list() -> FunctionDef {
    function::<ListQuery, Page<book::Model>>("shelf.book.list")
        .kind(Kind::List)
        .access(Level::User, "shelf.book.read")
        .owned::<book::Entity>()
        .ui(List::new("shelf.book.list.title")
            .search(["title"])
            .column(Column::new("title", ColumnType::Text).sortable().primary())
            .column(
                Column::new("pages", ColumnType::Number)
                    .sortable()
                    .total(Total::Sum),
            )
            .column(Column::new("account_id", ColumnType::Text).level(Level::Reseller))
            .empty("shelf.book.empty", None))
        .default_sort("title", SortDir::Asc)
        .max_page_size(2)
        .source(entity_source::<book::Entity>())
}

fn ledger() -> FunctionDef {
    function::<ListQuery, Page<book::Model>>("shelf.book.ledger")
        .kind(Kind::List)
        .access(Level::User, "shelf.book.read")
        .owned::<book::Entity>()
        .ui(List::new("shelf.book.list.title")
            .search(["title", "note"])
            .column(Column::new("title", ColumnType::Text).sortable().primary())
            .column(Column::new("note", ColumnType::Text).sortable())
            .column(
                Column::new("pages", ColumnType::Number)
                    .sortable()
                    .total(Total::Sum)
                    .level(Level::Reseller),
            )
            .empty("shelf.book.empty", None))
        .default_sort("note", SortDir::Desc)
        .source(entity_source::<book::Entity>())
}

fn get() -> FunctionDef {
    function::<Pick, book::Model>("shelf.book.get")
        .kind(Kind::Get)
        .access(Level::User, "shelf.book.read")
        .owned::<book::Entity>()
        .handler(|call: Call<Pick>| async move {
            book::Entity::find_by_id(call.params().id.to_string())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))
        })
}

fn edit() -> FunctionDef {
    function::<BookEdit, Saved>("shelf.book.edit")
        .kind(Kind::Form)
        .access(Level::User, "shelf.book.manage")
        .owned::<book::Entity>()
        .ui(Form::new("shelf.book.edit.title")
            .read("shelf.book.get")
            .page(
                "main",
                ["title", "pages", "account", "note", "site", "token"],
            ))
        .handler(|call: Call<BookEdit>| async move {
            let account = call.resolve_account(call.params().account).await?;
            let id = call.params().id.unwrap_or_else(Id::generate);
            let row = book::ActiveModel {
                id: Set(id.to_string()),
                account_id: Set(account.to_string()),
                title: Set(call.params().title.clone()),
                pages: Set(call.params().pages),
                note: Set(call.params().note.clone().unwrap_or_default()),
            };
            let saved = match call.params().id {
                Some(_) => row.update(call.tx()?).await?,
                None => row.insert(call.tx()?).await.map_err(|error| {
                    KeelError::conflict("shelf.book.error.exists")
                        .field("title")
                        .source(error)
                })?,
            };
            call.emit("shelf.book.saved", &saved)?;
            let title = saved.title.clone();
            call.after_commit(move |ctx| async move {
                RECORDER
                    .after
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((ctx.request_id().to_owned(), title));
                Ok(())
            });
            if saved.title == "boom" {
                return Err(KeelError::conflict("shelf.book.error.boom"));
            }
            Ok(Saved {
                id,
                token: call
                    .params()
                    .token
                    .as_ref()
                    .map(|token| token.expose().to_owned()),
                receipt: format!("rcpt-{}", saved.title),
            })
        })
}

fn batch() -> FunctionDef {
    function::<Batch, Nothing>("shelf.book.batch")
        .kind(Kind::Action)
        .access(Level::User, "shelf.book.manage")
        .key("ids")
        .owned::<book::Entity>()
        .handler(|call: Call<Batch>| async move {
            for id in &call.params().ids {
                book::Entity::update_many()
                    .col_expr(book::Column::Pages, call.params().pages.into())
                    .filter(book::Column::Id.eq(id.to_string()))
                    .exec(call.tx()?)
                    .await?;
            }
            Ok(Nothing {})
        })
}

fn mark() -> FunctionDef {
    function::<Mark, Nothing>("shelf.book.mark")
        .kind(Kind::Action)
        .access(Level::User, "shelf.book.manage")
        .owned::<book::Entity>()
        .handler(|call: Call<Mark>| async move {
            let book = book::Entity::find_by_id(call.params().id.to_string())
                .one(call.tx()?)
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let account: Id = book
                .account_id
                .parse()
                .map_err(|_| KeelError::internal("shelf.book.error.account"))?;
            call.emit_about(
                "shelf.label.attached",
                EventSubject {
                    kind: "shelf.label".into(),
                    id: call.params().label,
                    account_id: Some(account),
                },
                &json!({ "book": book.id, "label": call.params().label }),
            )?;
            call.emit("shelf.book.marked", &json!({ "id": book.id }))?;
            Ok(Nothing {})
        })
}

fn pair() -> FunctionDef {
    function::<Pair, Nothing>("shelf.book.pair")
        .kind(Kind::Action)
        .access(Level::User, "shelf.book.pair")
        .unowned()
        .handler(|call: Call<Pair>| async move {
            for title in [&call.params().first, &call.params().second] {
                call.invoke("shelf.book.edit", json!({ "title": title, "pages": 1 }))
                    .await?;
            }
            if call.params().fail {
                return Err(KeelError::conflict("shelf.book.error.pair"));
            }
            Ok(Nothing {})
        })
}

fn relay() -> FunctionDef {
    function::<Relay, Value>("shelf.book.relay")
        .kind(Kind::Action)
        .access(Level::User, "shelf.book.manage")
        .unowned()
        .handler(|call: Call<Relay>| async move {
            let params = call.params();
            call.invoke(
                "shelf.book.edit",
                json!({ "title": params.title, "pages": 1, "token": params.token }),
            )
            .await
        })
}

fn probe() -> FunctionDef {
    function::<Probe, Nothing>("shelf.book.probe")
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .handler(|_: Call<Probe>| async { Ok(Nothing {}) })
}

fn peek() -> FunctionDef {
    function::<Nothing, Peek>("shelf.book.peek")
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            Ok(Peek {
                transaction: call.db().is_transaction(),
                tx_error: call.tx().err().map(|error| error.key().to_owned()),
            })
        })
}

fn report() -> FunctionDef {
    function::<Nothing, Reported>("shelf.book.report")
        .kind(Kind::Action)
        .level(Level::User)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let nested = call.invoke("shelf.book.reflect", json!({})).await?;
            let Some(task) = call.task() else {
                return Ok(Reported {
                    task: None,
                    resumed: None,
                    cancelled: false,
                    nested: serde_json::from_value(nested["task"].clone())?,
                });
            };
            task.progress(1, Some(2), Some("counting")).await?;
            task.log("counted the shelf").await?;
            task.checkpoint(&json!({ "n": 1 })).await?;
            Ok(Reported {
                task: Some(task.id()),
                resumed: task.resume_from::<Value>()?,
                cancelled: task.is_cancelled(),
                nested: serde_json::from_value(nested["task"].clone())?,
            })
        })
}

fn reflect() -> FunctionDef {
    function::<Nothing, Reflected>("shelf.book.reflect")
        .kind(Kind::Get)
        .level(Level::User)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            Ok(Reflected {
                task: call.task().map(TaskHandle::id),
            })
        })
}

struct Bench {
    database: TestDatabase,
    storage: Storage,
    kernel: Kernel,
    dispatcher: Dispatcher,
}

async fn bench() -> Bench {
    bench_with(Composition::new()).await
}

async fn bench_with(composition: Composition) -> Bench {
    let (database, storage, kernel) = booted(composition).await;
    let dispatcher = Dispatcher::new(kernel.registry().clone(), storage.db().clone())
        .expect("every schema compiles")
        .hook_timeout(Duration::from_millis(200));
    Bench {
        database,
        storage,
        kernel,
        dispatcher,
    }
}

async fn booted(composition: Composition) -> (TestDatabase, Storage, Kernel) {
    let database = TestDatabase::create().await;
    let storage = database.storage().await;
    let composition = composition.key(Key::generate().expect("entropy"));
    let kernel = Kernel::boot(composition.module(&SHELF), &storage)
        .await
        .expect("the kernel boots");
    for (id, kind, parent, path) in [
        (RESELLER, "reseller", ROOT, format!("/{RESELLER}/")),
        (
            CUSTOMER,
            "user",
            RESELLER,
            format!("/{RESELLER}/{CUSTOMER}/"),
        ),
        (OTHER, "user", ROOT, format!("/{OTHER}/")),
    ] {
        storage
            .db()
            .execute_unprepared(&format!(
                "INSERT INTO keel_account (id, kind, parent_id, path, created_at, updated_at) VALUES ('{id}', '{kind}', '{parent}', '{path}', now(), now())"
            ))
            .await
            .expect("seed an account");
    }
    (database, storage, kernel)
}

impl Bench {
    async fn call(&self, level: Level, account: &str, func: &str, params: Value) -> Reply {
        self.dispatcher
            .call(
                principal(level, account),
                func,
                params,
                CallOptions::default(),
            )
            .await
    }

    async fn call_with(
        &self,
        principal: Principal,
        func: &str,
        params: Value,
        options: CallOptions,
    ) -> Reply {
        self.dispatcher.call(principal, func, params, options).await
    }

    async fn save(&self, level: Level, account: &str, params: Value) -> Id {
        let reply = self.call(level, account, "shelf.book.edit", params).await;
        let data = reply
            .data()
            .unwrap_or_else(|| panic!("the book saves: {:?}", reply.error()));
        data["id"].as_str().expect("id").parse().expect("ulid")
    }

    async fn count(&self, sql: &str) -> i64 {
        self.database.count(&self.storage, sql).await
    }

    async fn subjects(&self) -> Vec<(String, Option<Value>)> {
        let rows = self
            .storage
            .db()
            .query_all(sea_orm::Statement::from_string(
                sea_orm::DbBackend::Postgres,
                "SELECT type, subject_json::text AS subject FROM keel_outbox ORDER BY seq",
            ))
            .await
            .expect("the outbox rows");
        rows.iter()
            .map(|row| {
                let kind: String = row.try_get("", "type").expect("a type");
                let subject: Option<String> = row.try_get("", "subject").expect("a subject column");
                (
                    kind,
                    subject.map(|text| serde_json::from_str(&text).expect("json")),
                )
            })
            .collect()
    }

    async fn titles(&self) -> Vec<String> {
        book::Entity::find()
            .all(self.storage.db())
            .await
            .expect("books")
            .into_iter()
            .map(|book| book.title)
            .collect()
    }

    async fn finish(self) {
        self.kernel.stop().await.expect("the kernel stops");
        self.storage.close().await.expect("the pool closes");
        self.database.finish().await;
    }
}

fn principal(level: Level, account: &str) -> Principal {
    Principal {
        id: Id::generate(),
        login: format!("{level}-{account}"),
        level,
        account_id: account.parse().expect("account id"),
        role: "owner".into(),
        actor: None,
        scope: Scope::Full,
        assistant: None,
        via: Via::Http,
        external_id: None,
        origin: None,
        lang: "en".into(),
        grants: BTreeMap::new(),
    }
}

fn before_saw_transaction(request_id: &str) -> Vec<bool> {
    RECORDER
        .before_saw_transaction
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(id, _)| id == request_id)
        .map(|(_, transaction)| *transaction)
        .collect()
}

fn request(id: &str) -> CallOptions {
    CallOptions {
        request_id: Some(id.to_owned()),
        ..CallOptions::default()
    }
}

fn code(reply: &Reply) -> ErrorCode {
    reply
        .error()
        .unwrap_or_else(|| panic!("an error was expected, got {:?}", reply.data()))
        .code
}

fn paths(reply: &Reply) -> Vec<String> {
    reply
        .error()
        .expect("an error")
        .fields
        .iter()
        .map(|field| field.path.clone())
        .collect()
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition did not become true in time");
}

#[tokio::test]
async fn guards_run_in_order_and_each_failure_is_observable_by_its_error_code() {
    let bench = bench().await;
    let params = json!({ "first": "a", "second": "b", "fail": false });

    let unknown = bench
        .call(Level::Admin, ROOT, "shelf.book.none", json!({}))
        .await;
    assert_eq!(code(&unknown), ErrorCode::NotFound);
    assert_eq!(unknown.status(), 404);

    let guest = bench
        .call(Level::Guest, ROOT, "shelf.book.pair", params.clone())
        .await;
    assert_eq!(code(&guest), ErrorCode::Unauthenticated);
    assert_eq!(guest.status(), 401);

    let service = bench
        .call(Level::Service, CUSTOMER, "shelf.book.pair", params.clone())
        .await;
    assert_eq!(code(&service), ErrorCode::Forbidden);
    assert_eq!(service.error().unwrap().key, "keel.error.level");

    let user = bench
        .call(Level::User, CUSTOMER, "shelf.book.pair", params.clone())
        .await;
    assert_eq!(code(&user), ErrorCode::Forbidden);
    assert_eq!(user.error().unwrap().key, "keel.error.permission");
    assert_eq!(
        user.error().unwrap().params["permission"],
        "shelf.book.pair"
    );

    let mut limited_user = principal(Level::User, CUSTOMER);
    limited_user.login = "limited".into();
    let permission_first = bench
        .call_with(
            limited_user,
            "shelf.book.pair",
            params.clone(),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&permission_first), ErrorCode::Forbidden);

    let mut limited = principal(Level::Reseller, RESELLER);
    limited.login = "limited".into();
    let limited = bench
        .call_with(
            limited,
            "shelf.book.pair",
            params.clone(),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&limited), ErrorCode::RateLimited);
    assert_eq!(limited.status(), 429);

    let id = bench
        .save(
            Level::User,
            OTHER,
            json!({ "title": "foreign", "pages": 1 }),
        )
        .await;
    let mut limited = principal(Level::Reseller, RESELLER);
    limited.login = "limited".into();
    let guarded_before_owned = bench
        .call_with(
            limited,
            "shelf.book.get",
            json!({ "id": id }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&guarded_before_owned), ErrorCode::RateLimited);
    let owned = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.get",
            json!({ "id": id }),
        )
        .await;
    assert_eq!(code(&owned), ErrorCode::NotFound);

    let admin = bench
        .call(Level::Admin, ROOT, "shelf.book.pair", params)
        .await;
    assert!(admin.data().is_some(), "{:?}", admin.error());
    let reseller = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.pair",
            json!({ "first": "c", "second": "d", "fail": false }),
        )
        .await;
    assert!(reseller.data().is_some(), "{:?}", reseller.error());
    bench.finish().await;
}

#[tokio::test]
async fn the_scope_guard_runs_after_level_and_permission_before_module_guards_and_not_for_nested_invokes()
 {
    let bench = bench().await;
    let scoped = |level: Level, login: &str, masks: &[&str]| {
        let mut principal = principal(level, CUSTOMER);
        principal.login = login.into();
        principal.scope = Scope::Functions(masks.iter().map(|mask| (*mask).to_owned()).collect());
        principal
    };
    let listing = scoped(Level::User, "scoped", &["shelf.book.list"]);
    let admitted = bench
        .call_with(
            listing.clone(),
            "shelf.book.list",
            json!({}),
            CallOptions::default(),
        )
        .await;
    assert!(admitted.data().is_some(), "{:?}", admitted.error());
    let outside = bench
        .call_with(
            listing.clone(),
            "shelf.book.edit",
            json!({ "title": "no", "pages": 1 }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&outside), ErrorCode::Forbidden);
    assert_eq!(outside.error().unwrap().key, "keel.error.token_scope");
    assert_eq!(
        outside.error().unwrap().params["function"],
        "shelf.book.edit"
    );
    assert_eq!(bench.titles().await, Vec::<String>::new());

    let level_first = bench
        .call_with(
            scoped(Level::Service, "scoped", &["shelf.book.list"]),
            "shelf.book.pair",
            json!({ "first": "a", "second": "b", "fail": false }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(level_first.error().unwrap().key, "keel.error.level");
    let permission_first = bench
        .call_with(
            listing,
            "shelf.book.pair",
            json!({ "first": "a", "second": "b", "fail": false }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(
        permission_first.error().unwrap().key,
        "keel.error.permission"
    );
    let scope_before_module_guards = bench
        .call_with(
            scoped(Level::User, "limited", &["shelf.book.list"]),
            "shelf.book.edit",
            json!({ "title": "no", "pages": 1 }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(
        scope_before_module_guards.error().unwrap().key,
        "keel.error.token_scope"
    );

    let mut reader = principal(Level::User, CUSTOMER);
    reader.scope = Scope::ReadOnly;
    let reads = bench
        .call_with(
            reader.clone(),
            "shelf.book.list",
            json!({}),
            CallOptions::default(),
        )
        .await;
    assert!(reads.data().is_some(), "{:?}", reads.error());
    let writes = bench
        .call_with(
            reader,
            "shelf.book.edit",
            json!({ "title": "no", "pages": 1 }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&writes), ErrorCode::Forbidden);
    assert_eq!(writes.error().unwrap().key, "keel.error.token_read_only");
    assert_eq!(bench.titles().await, Vec::<String>::new());

    let relayed = bench
        .call_with(
            scoped(Level::User, "scoped", &["shelf.book.relay"]),
            "shelf.book.relay",
            json!({ "title": "nested", "token": "t" }),
            CallOptions::default(),
        )
        .await;
    assert!(relayed.data().is_some(), "{:?}", relayed.error());
    assert_eq!(bench.titles().await, ["nested"]);
    bench.finish().await;
}

#[tokio::test]
async fn owned_guard_answers_not_found_for_a_foreign_row_and_for_a_batch_with_one_foreign_id() {
    let bench = bench().await;
    let mine = bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "title": "mine", "pages": 1 }),
        )
        .await;
    let theirs = bench
        .save(Level::User, OTHER, json!({ "title": "theirs", "pages": 1 }))
        .await;

    let edit = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "id": theirs, "title": "stolen", "pages": 9 }),
        )
        .await;
    assert_eq!(code(&edit), ErrorCode::NotFound);
    assert_eq!(edit.status(), 404);
    let get = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.get",
            json!({ "id": theirs }),
        )
        .await;
    assert_eq!(code(&get), ErrorCode::NotFound);
    let missing = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.get",
            json!({ "id": Id::generate() }),
        )
        .await;
    assert_eq!(code(&missing), ErrorCode::NotFound);

    let batch = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.batch",
            json!({ "ids": [mine, theirs], "pages": 7 }),
        )
        .await;
    assert_eq!(code(&batch), ErrorCode::NotFound);
    let own_batch = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.batch",
            json!({ "ids": [mine, mine], "pages": 7 }),
        )
        .await;
    assert!(own_batch.data().is_some(), "{:?}", own_batch.error());

    let reseller = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.get",
            json!({ "id": mine }),
        )
        .await;
    assert_eq!(reseller.data().unwrap()["pages"], json!(7));
    let outside = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.get",
            json!({ "id": theirs }),
        )
        .await;
    assert_eq!(code(&outside), ErrorCode::NotFound);
    let admin = bench
        .call(
            Level::Admin,
            ROOT,
            "shelf.book.get",
            json!({ "id": theirs }),
        )
        .await;
    assert_eq!(admin.data().unwrap()["title"], json!("theirs"));
    assert_eq!(bench.titles().await.len(), 2);
    bench.finish().await;
}

#[tokio::test]
async fn strip_removes_fields_above_the_level_from_results_and_refuses_them_on_writes() {
    let bench = bench().await;
    let id = bench
        .save(
            Level::Admin,
            ROOT,
            json!({ "title": "annotated", "pages": 3, "account": CUSTOMER, "note": "private" }),
        )
        .await;

    let user = bench
        .call(Level::User, CUSTOMER, "shelf.book.get", json!({ "id": id }))
        .await;
    let row = user.data().unwrap();
    assert_eq!(row["title"], json!("annotated"));
    assert!(row.get("note").is_none(), "{row}");
    let admin = bench
        .call(Level::Admin, ROOT, "shelf.book.get", json!({ "id": id }))
        .await;
    assert_eq!(admin.data().unwrap()["note"], json!("private"));

    let listed = bench
        .call(Level::User, CUSTOMER, "shelf.book.list", json!({}))
        .await;
    let first = &listed.data().unwrap()["data"][0];
    assert!(first.get("note").is_none(), "{first}");
    assert!(first.get("account_id").is_none(), "{first}");
    let listed = bench
        .call(Level::Reseller, RESELLER, "shelf.book.list", json!({}))
        .await;
    let first = &listed.data().unwrap()["data"][0];
    assert_eq!(first["account_id"], json!(CUSTOMER));
    assert!(first.get("note").is_none(), "{first}");

    let refused = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "x", "pages": 1, "account": OTHER, "note": "n" }),
        )
        .await;
    assert_eq!(code(&refused), ErrorCode::ForbiddenField);
    assert_eq!(refused.status(), 403);
    assert_eq!(paths(&refused), ["account", "note"]);
    let reseller = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.edit",
            json!({ "title": "x", "pages": 1, "account": CUSTOMER, "note": "n" }),
        )
        .await;
    assert_eq!(paths(&reseller), ["note"]);
    assert_eq!(bench.titles().await, ["annotated"]);
    bench.finish().await;
}

#[tokio::test]
async fn validation_answers_422_with_field_paths_and_check_codes_from_the_fixture_cases() {
    #[derive(Deserialize)]
    struct Case {
        check: Check,
        value: String,
        expect: bool,
    }
    let cases: Vec<Case> = serde_json::from_str(include_str!(
        "../../../../contracts/fixtures/check-cases.json"
    ))
    .expect("the fixture parses");
    assert!(cases.len() > 100);
    let bench = bench().await;
    for case in &cases {
        let field = case.check.as_str();
        let reply = bench
            .call(
                Level::User,
                CUSTOMER,
                "shelf.book.probe",
                json!({ field: case.value }),
            )
            .await;
        if case.expect {
            assert!(
                reply.data().is_some(),
                "{field} {:?}: {:?}",
                case.value,
                reply.error()
            );
        } else {
            assert_eq!(
                code(&reply),
                ErrorCode::Validation,
                "{field} {:?}",
                case.value
            );
            assert_eq!(reply.status(), 422);
            let error = reply.error().unwrap();
            assert_eq!(error.fields.len(), 1, "{field} {:?}", case.value);
            assert_eq!(error.fields[0].path, field);
            assert_eq!(
                error.fields[0].code.as_deref(),
                Some(case.check.code().as_str())
            );
            assert_eq!(
                error.fields[0].key.as_deref(),
                Some(case.check.key().as_str())
            );
            assert_eq!(error.fields[0].params["value"], json!(case.value));
        }
    }
    let schema = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "pages": "many", "site": "not a domain" }),
        )
        .await;
    assert_eq!(code(&schema), ErrorCode::Validation);
    let error = schema.error().unwrap();
    assert_eq!(
        error.request_id.as_deref().map(|id| id.starts_with("req-")),
        Some(true)
    );
    let summary: Vec<(&str, &str)> = error
        .fields
        .iter()
        .map(|field| {
            (
                field.path.as_str(),
                field.code.as_deref().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("title", "schema.required"),
            ("pages", "schema.type"),
            ("site", "check.domain"),
        ]
    );
    let nested = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.probe",
            json!({ "hosts": [ { "ip": "10.0.0.1" }, { "ip": "10.0.0" } ] }),
        )
        .await;
    assert_eq!(code(&nested), ErrorCode::Validation);
    assert_eq!(paths(&nested), ["hosts[1].ip"]);
    assert_eq!(
        nested.error().unwrap().fields[0].code.as_deref(),
        Some("check.ip")
    );
    bench.finish().await;
}

#[tokio::test]
async fn idempotency_replays_the_same_body_rejects_a_different_body_and_ignores_reads() {
    let bench = bench().await;
    let alice = principal(Level::User, CUSTOMER);
    let key = || CallOptions {
        idempotency_key: Some("order-1".into()),
        ..CallOptions::default()
    };
    let body = json!({ "title": "once", "pages": 1 });
    let first = bench
        .call_with(alice.clone(), "shelf.book.edit", body.clone(), key())
        .await;
    assert!(!first.replay);
    let id = first.data().unwrap()["id"].clone();

    let again = bench
        .call_with(
            alice.clone(),
            "shelf.book.edit",
            json!({ "pages": 1, "title": "once" }),
            key(),
        )
        .await;
    assert!(again.replay);
    assert_eq!(again.data().unwrap()["id"], id);
    assert_eq!(bench.titles().await, ["once"]);
    assert_eq!(
        bench.count("SELECT count(*) FROM keel_outbox").await,
        1,
        "a replay writes no second event"
    );
    assert_eq!(
        bench.count("SELECT count(*) FROM keel_idempotency").await,
        1
    );

    let changed = bench
        .call_with(
            alice.clone(),
            "shelf.book.edit",
            json!({ "title": "twice", "pages": 1 }),
            key(),
        )
        .await;
    assert_eq!(code(&changed), ErrorCode::IdempotencyMismatch);
    assert_eq!(changed.status(), 409);
    assert_eq!(bench.titles().await, ["once"]);

    let other_function = bench
        .call_with(
            alice.clone(),
            "shelf.book.batch",
            json!({ "ids": [], "pages": 2 }),
            key(),
        )
        .await;
    assert_eq!(code(&other_function), ErrorCode::IdempotencyMismatch);

    let bob = principal(Level::User, CUSTOMER);
    let bobs = bench
        .call_with(
            bob,
            "shelf.book.edit",
            json!({ "title": "bobs", "pages": 1 }),
            key(),
        )
        .await;
    assert!(!bobs.replay, "keys are per principal");
    assert!(bobs.data().is_some());

    let read = bench
        .call_with(alice.clone(), "shelf.book.list", json!({}), key())
        .await;
    assert!(!read.replay);
    let read_again = bench
        .call_with(alice, "shelf.book.list", json!({ "search": "x" }), key())
        .await;
    assert!(!read_again.replay);
    assert!(read_again.data().is_some());
    assert_eq!(
        bench.count("SELECT count(*) FROM keel_idempotency").await,
        2
    );
    bench.finish().await;
}

#[tokio::test]
async fn an_idempotency_record_expires_by_the_kernel_clock_and_not_by_the_database_clock() {
    let clock = Arc::new(FixedClock::at(
        "2026-01-01T00:00:00Z".parse().expect("an instant"),
    ));
    let bench = bench_with(Composition::new().clock(clock.clone())).await;
    let id = bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "title": "dated", "pages": 1 }),
        )
        .await;
    let alice = principal(Level::User, CUSTOMER);
    let key = || CallOptions {
        idempotency_key: Some("order-2".into()),
        ..CallOptions::default()
    };
    let body = json!({ "id": id, "title": "dated", "pages": 2 });
    let first = bench
        .call_with(alice.clone(), "shelf.book.edit", body.clone(), key())
        .await;
    assert!(!first.replay);
    assert_eq!(first.data().unwrap()["receipt"], json!("rcpt-dated"));

    let again = bench
        .call_with(alice.clone(), "shelf.book.edit", body.clone(), key())
        .await;
    assert!(
        again.replay,
        "a record dated by a clock that runs behind wall time is still live"
    );
    assert_eq!(again.data().unwrap()["receipt"], json!("***"));

    clock.advance(chrono::Duration::hours(24));
    let lapsed = bench.call_with(alice, "shelf.book.edit", body, key()).await;
    assert!(
        !lapsed.replay,
        "the record lapses once the kernel clock passes its expiry"
    );
    let lapsed = lapsed
        .data()
        .unwrap_or_else(|| panic!("the call runs again: {:?}", lapsed.error()));
    assert_eq!(lapsed["receipt"], json!("rcpt-dated"));
    assert_eq!(
        bench.count("SELECT count(*) FROM keel_outbox").await,
        3,
        "the create and the two executed updates each wrote an event"
    );
    assert_eq!(
        bench.count("SELECT count(*) FROM keel_idempotency").await,
        1,
        "the lapsed row is taken over by the new response"
    );
    bench.finish().await;
}

#[tokio::test]
async fn a_call_refused_before_its_handler_leaves_8_kib_of_params_in_the_trail_and_a_handled_one_all()
 {
    let bench = bench().await;
    for (title, kept) in [
        ("veto", 256),
        ("within", 256),
        ("boom", 9000),
        ("saved", 9000),
    ] {
        let id = format!("trail-{title}");
        bench
            .call_with(
                principal(Level::Admin, CUSTOMER),
                "shelf.book.edit",
                json!({ "title": title, "pages": 1, "note": "x".repeat(9000), "token": "opensesame" }),
                request(&id),
            )
            .await;
        let events = RECORDER.audit_of(&id);
        assert_eq!(events.len(), 1, "{title}");
        let params = &events[0].params;
        let note = params["note"].as_str().expect("a note");
        assert_eq!(note.trim_end_matches('…').len(), kept, "{title}");
        assert_eq!(note.ends_with('…'), kept == 256, "{title}");
        assert_eq!(params["title"], json!(title));
        assert_eq!(params["token"], json!("***"), "{title}");
    }
    let many = json!(vec!["short"; 1500]);
    bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "veto", "pages": many }),
            request("trail-many"),
        )
        .await;
    assert_eq!(
        RECORDER.audit_of("trail-many")[0].params,
        json!({ "title": "veto", "pages": { "truncated": many.to_string().len() } })
    );
    bench.finish().await;
}

#[tokio::test]
async fn the_trail_leaves_out_the_members_a_function_does_not_declare() {
    let bench = bench().await;
    let extra = json!(vec![0; 33_000]);
    for title in ["saved", "veto"] {
        let id = format!("undeclared-{title}");
        bench
            .call_with(
                principal(Level::User, CUSTOMER),
                "shelf.book.edit",
                json!({ "title": title, "pages": 1, "extra": extra, "ids": ["someone"] }),
                request(&id),
            )
            .await;
        let events = RECORDER.audit_of(&id);
        assert_eq!(events.len(), 1, "{id}");
        assert_eq!(events[0].params, json!({ "title": title, "pages": 1 }));
        assert_eq!(events[0].subject, None, "{id}");
    }
    bench.finish().await;
}

#[tokio::test]
async fn a_before_hook_runs_without_a_transaction_can_enrich_or_veto_and_is_ended_by_its_timeout() {
    let bench = bench().await;
    let enriched = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "enrich", "pages": 1 }),
            request("before-enrich"),
        )
        .await;
    let id = enriched.data().unwrap()["id"].clone();
    let row = bench
        .call(Level::User, CUSTOMER, "shelf.book.get", json!({ "id": id }))
        .await;
    assert_eq!(row.data().unwrap()["pages"], json!(42));
    assert_eq!(before_saw_transaction("before-enrich"), [false]);

    let vetoed = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "veto", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&vetoed), ErrorCode::Validation);
    let error = vetoed.error().unwrap();
    assert_eq!(error.fields[0].path, "title");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("shelf.book.error.veto")
    );
    assert_eq!(error.fields[0].params["title"], json!("veto"));

    let started = std::time::Instant::now();
    let slow = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "slow", "pages": 1 }),
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(code(&slow), ErrorCode::Unavailable);
    assert_eq!(slow.error().unwrap().key, "keel.error.hook_timeout");
    assert_eq!(slow.error().unwrap().params["module"], json!("shelf"));
    let not_an_object = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "enrich-list", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&not_an_object), ErrorCode::Internal);
    assert_eq!(not_an_object.status(), 500);
    assert_eq!(
        not_an_object.error().unwrap().key,
        "keel.error.enrich_not_object"
    );
    assert_eq!(
        not_an_object.error().unwrap().params["module"],
        json!("shelf")
    );
    assert_eq!(bench.titles().await, ["enrich"]);
    bench.finish().await;
}

static PORCH_SEEN: LazyLock<Mutex<Vec<(String, String)>>> = LazyLock::new(Mutex::default);
static PORCH_TARGET: Mutex<Value> = Mutex::new(Value::Null);

static PORCH: ModuleDef = ModuleDef {
    id: "porch",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["shelf"],
    migrations: None,
    init: porch_init,
};

fn porch_init(r: &mut Registrar) -> Result<()> {
    r.contribute(ExternalHook::new(
        "shelf.book.edit",
        |call: Call<Value>| async move {
            let title = call.params()["title"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            PORCH_SEEN
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((call.request_id().to_owned(), title.clone()));
            match title.as_str() {
                "outside" => Err(KeelError::validation("porch.error.outside")
                    .field("title")
                    .param("title", title)),
                "porch" => Ok(Before::Enrich(json!({ "pages": 7 }))),
                "steal" => {
                    let target = PORCH_TARGET
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    Ok(Before::Enrich(json!({ "id": target })))
                }
                "elevate" => Ok(Before::Enrich(json!({ "note": "raised" }))),
                "shrink" => Ok(Before::Enrich(json!({ "pages": "many" }))),
                "patient" => {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    Ok(Before::Proceed)
                }
                _ => Ok(Before::Proceed),
            }
        },
    ));
    Ok(())
}

fn porch_saw(request_id: &str) -> Vec<String> {
    PORCH_SEEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(seen, _)| seen == request_id)
        .map(|(_, title)| title.clone())
        .collect()
}

#[tokio::test]
async fn an_external_hook_runs_on_a_call_with_its_own_timeout_but_never_inside_a_nested_invoke() {
    let bench = bench_with(Composition::new().module(&PORCH)).await;
    let vetoed = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "outside", "pages": 1 }),
            request("porch-veto"),
        )
        .await;
    let error = vetoed.error().expect("the external hook vetoes");
    assert_eq!(error.code, ErrorCode::Validation);
    assert_eq!(error.fields[0].path, "title");
    assert_eq!(error.fields[0].key.as_deref(), Some("porch.error.outside"));
    assert_eq!(porch_saw("porch-veto"), ["outside"]);

    let enriched = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "porch", "pages": 1 }),
        )
        .await;
    let id = enriched.data().expect("the book saves")["id"].clone();
    let row = bench
        .call(Level::User, CUSTOMER, "shelf.book.get", json!({ "id": id }))
        .await;
    assert_eq!(row.data().expect("the book")["pages"], json!(7));

    let patient = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "patient", "pages": 1 }),
        )
        .await;
    assert!(
        patient.data().is_some(),
        "the kernel's hook timeout of 200 ms does not bound an external hook: {:?}",
        patient.error()
    );

    let paired = bench
        .call_with(
            principal(Level::Reseller, RESELLER),
            "shelf.book.pair",
            json!({ "first": "outside", "second": "porch", "fail": false }),
            request("porch-nested"),
        )
        .await;
    assert!(paired.data().is_some(), "{:?}", paired.error());
    assert!(porch_saw("porch-nested").is_empty());
    let mut titles = bench.titles().await;
    titles.sort();
    assert_eq!(titles, ["outside", "patient", "porch", "porch"]);
    bench.finish().await;
}

#[tokio::test]
async fn an_external_enrichment_passes_the_guards_again_and_a_job_runs_no_external_hook() {
    let bench = bench_with(Composition::new().module(&PORCH)).await;
    let theirs = bench
        .save(Level::User, OTHER, json!({ "title": "theirs", "pages": 1 }))
        .await;
    *PORCH_TARGET.lock().unwrap_or_else(PoisonError::into_inner) = json!(theirs);

    let stolen = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "steal", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&stolen), ErrorCode::NotFound);
    let elevated = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "elevate", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&elevated), ErrorCode::ForbiddenField);
    assert_eq!(paths(&elevated), ["note"]);
    let shrunk = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "shrink", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&shrunk), ErrorCode::Validation);
    let mut titles = bench.titles().await;
    titles.sort();
    assert_eq!(titles, ["theirs"]);

    let sink = Arc::new(SinkDouble {
        id: Id::generate(),
        checkpoint: None,
        seen: Mutex::new(Vec::new()),
    });
    let job = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "outside", "pages": 1 }),
            CallOptions {
                request_id: Some("porch-job".to_owned()),
                task: Some(TaskHandle::new(sink)),
                ..CallOptions::default()
            },
        )
        .await;
    assert!(job.data().is_some(), "{:?}", job.error());
    assert!(porch_saw("porch-job").is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn a_within_hook_failure_rolls_back_the_handler_writes() {
    let bench = bench().await;
    let refused = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "within", "pages": 1 }),
        )
        .await;
    assert_eq!(code(&refused), ErrorCode::Conflict);
    assert_eq!(refused.error().unwrap().key, "shelf.book.error.within");
    assert!(bench.titles().await.is_empty());
    assert_eq!(bench.count("SELECT count(*) FROM keel_outbox").await, 0);
    bench.finish().await;
}

#[tokio::test]
async fn a_nested_invoke_shares_the_transaction_so_a_failing_handler_leaves_no_rows() {
    let bench = bench().await;
    let failed = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.pair",
            json!({ "first": "one", "second": "two", "fail": true }),
        )
        .await;
    assert_eq!(code(&failed), ErrorCode::Conflict);
    assert!(bench.titles().await.is_empty());
    assert_eq!(bench.count("SELECT count(*) FROM keel_outbox").await, 0);

    let inner_failed = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.pair",
            json!({ "first": "three", "second": "boom", "fail": false }),
        )
        .await;
    assert_eq!(inner_failed.error().unwrap().key, "shelf.book.error.boom");
    assert!(bench.titles().await.is_empty());

    let inner_refused = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.pair",
            json!({ "first": "four", "second": "veto", "fail": false }),
        )
        .await;
    assert_eq!(code(&inner_refused), ErrorCode::Validation);
    assert!(bench.titles().await.is_empty());

    let done = bench
        .call_with(
            principal(Level::Reseller, RESELLER),
            "shelf.book.pair",
            json!({ "first": "five", "second": "six", "fail": false }),
            request("pair-ok"),
        )
        .await;
    assert!(done.data().is_some(), "{:?}", done.error());
    let mut titles = bench.titles().await;
    titles.sort();
    assert_eq!(titles, ["five", "six"]);
    assert_eq!(bench.count("SELECT count(*) FROM keel_outbox").await, 2);
    wait_for(|| RECORDER.after_of("pair-ok").len() == 2).await;
    assert_eq!(before_saw_transaction("pair-ok"), [false, false]);
    bench.finish().await;
}

#[tokio::test]
async fn an_outbox_row_exists_exactly_when_the_call_committed() {
    let bench = bench().await;
    bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "title": "kept", "pages": 1 }),
        )
        .await;
    let rolled_back = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "boom", "pages": 1 }),
        )
        .await;
    assert_eq!(rolled_back.error().unwrap().key, "shelf.book.error.boom");
    assert_eq!(
        bench
            .count("SELECT count(*) FROM keel_outbox WHERE type = 'shelf.book.saved'")
            .await,
        1
    );
    let row = bench
        .storage
        .db()
        .query_one(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT seq, id, module, actor_json::text AS actor, data_json::text AS data FROM keel_outbox",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "seq").unwrap(), 1);
    assert_eq!(row.try_get::<String>("", "id").unwrap().len(), 26);
    assert_eq!(row.try_get::<String>("", "module").unwrap(), "shelf");
    let actor: Value = serde_json::from_str(&row.try_get::<String>("", "actor").unwrap()).unwrap();
    assert_eq!(actor["kind"], json!("principal"));
    let data: Value = serde_json::from_str(&row.try_get::<String>("", "data").unwrap()).unwrap();
    assert_eq!(data["title"], json!("kept"));
    bench.finish().await;
}

#[tokio::test]
async fn an_emitted_event_carries_the_subject_the_handler_named_or_the_one_the_dispatcher_derives()
{
    let bench = bench().await;
    let created = bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "title": "first", "pages": 1 }),
        )
        .await;
    bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "id": created, "title": "first again", "pages": 2 }),
        )
        .await;
    let label = Id::generate();
    let marked = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.mark",
            json!({ "id": created, "label": label }),
        )
        .await;
    assert!(marked.data().is_some(), "{:?}", marked.error());
    assert_eq!(
        bench.subjects().await,
        [
            ("shelf.book.saved".to_owned(), None),
            (
                "shelf.book.saved".to_owned(),
                Some(json!({ "kind": "shelf.book", "id": created, "accountId": CUSTOMER }))
            ),
            (
                "shelf.label.attached".to_owned(),
                Some(json!({ "kind": "shelf.label", "id": label, "accountId": CUSTOMER }))
            ),
            (
                "shelf.book.marked".to_owned(),
                Some(json!({ "kind": "shelf.book", "id": created, "accountId": CUSTOMER }))
            ),
        ]
    );
    let events = bench
        .storage
        .db()
        .query_all(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT seq, id, type, module, at, actor_json, subject_json, data_json FROM keel_outbox ORDER BY seq",
        ))
        .await
        .expect("the rows");
    assert_eq!(events.len(), 4);
    bench.finish().await;
}

#[tokio::test]
async fn a_derived_subject_names_the_resolved_account_when_an_admin_acts_on_another_accounts_row() {
    let bench = bench().await;
    let book = bench
        .save(
            Level::User,
            CUSTOMER,
            json!({ "title": "alice's", "pages": 1 }),
        )
        .await;
    bench
        .save(
            Level::Admin,
            ROOT,
            json!({ "id": book, "title": "alice's, by the admin", "pages": 2, "account": CUSTOMER }),
        )
        .await;
    bench
        .save(
            Level::Reseller,
            RESELLER,
            json!({ "id": book, "title": "alice's, by the reseller", "pages": 3, "account": CUSTOMER }),
        )
        .await;
    let label = Id::generate();
    let marked = bench
        .call(
            Level::Admin,
            ROOT,
            "shelf.book.mark",
            json!({ "id": book, "label": label }),
        )
        .await;
    assert!(marked.data().is_some(), "{:?}", marked.error());
    let subjects = bench.subjects().await;
    assert_eq!(subjects.len(), 5);
    assert_eq!(subjects[0].1, None);
    assert_eq!(
        subjects[1].1,
        Some(json!({ "kind": "shelf.book", "id": book, "accountId": CUSTOMER }))
    );
    assert_eq!(
        subjects[2].1,
        Some(json!({ "kind": "shelf.book", "id": book, "accountId": CUSTOMER }))
    );
    assert_eq!(
        subjects[3].1,
        Some(json!({ "kind": "shelf.label", "id": label, "accountId": CUSTOMER }))
    );
    assert_eq!(
        subjects[4].1,
        Some(json!({ "kind": "shelf.book", "id": book, "accountId": ROOT })),
        "a handler that resolves no account names the caller's"
    );
    bench.finish().await;
}

#[tokio::test]
async fn the_audit_event_carries_the_client_the_subject_and_the_masked_result_of_a_keyed_form() {
    let bench = bench().await;
    let client = Client {
        ip: Some("10.0.0.9".parse().expect("an address")),
        user_agent: Some("probe/1".into()),
        session: None,
        ..Client::default()
    };
    let with_client = |id: &str| CallOptions {
        client: Some(client.clone()),
        ..request(id)
    };
    let created = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "subject", "pages": 1, "token": "hunter2" }),
            with_client("subject-create"),
        )
        .await;
    let id = created.data().expect("the saved book")["id"]
        .as_str()
        .expect("an id")
        .to_owned();
    let events = RECORDER.audit_of("subject-create");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].client, Some(client.clone()));
    assert_eq!(events[0].subject, None);
    assert_eq!(
        events[0].result,
        Some(json!({ "id": id, "token": dispatcher::MASK, "receipt": dispatcher::MASK }))
    );

    let edited = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "id": id, "title": "subject-2", "pages": 2 }),
            with_client("subject-edit"),
        )
        .await;
    assert!(edited.data().is_some(), "{:?}", edited.error());
    let events = RECORDER.audit_of("subject-edit");
    assert_eq!(events[0].subject.as_deref(), Some(id.as_str()));
    assert_eq!(events[0].params["id"], json!(id));
    assert_eq!(
        events[0].result,
        Some(json!({ "id": id, "token": null, "receipt": dispatcher::MASK }))
    );

    let failed = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "id": id, "title": "boom", "pages": 3 }),
            with_client("subject-boom"),
        )
        .await;
    assert_eq!(code(&failed), ErrorCode::Conflict);
    let events = RECORDER.audit_of("subject-boom");
    assert_eq!(events[0].subject.as_deref(), Some(id.as_str()));
    assert_eq!(events[0].result, None);

    let batched = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.batch",
            json!({ "ids": [id], "pages": 4 }),
            request("subject-batch"),
        )
        .await;
    assert!(batched.data().is_some(), "{:?}", batched.error());
    let events = RECORDER.audit_of("subject-batch");
    assert_eq!(events[0].client, None);
    assert_eq!(events[0].subject, Some(format!("[\"{id}\"]")));
    assert_eq!(events[0].result, None);
    bench.finish().await;
}

#[tokio::test]
async fn the_audit_event_is_raised_after_commit_and_after_rollback_with_the_outcome() {
    let bench = bench().await;
    let committed = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "audited", "pages": 1, "token": "hunter2" }),
            request("audit-ok"),
        )
        .await;
    assert!(committed.data().is_some());
    let events = RECORDER.audit_of("audit-ok");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].function, "shelf.book.edit");
    assert_eq!(events[0].module, "shelf");
    assert_eq!(events[0].mode, Mode::Write);
    assert_eq!(events[0].principal.level, Level::User);
    assert_eq!(events[0].params["title"], json!("audited"));
    assert_eq!(events[0].params["token"], json!(dispatcher::MASK));
    assert!(events[0].outcome.is_committed());

    let rolled_back = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "boom", "pages": 1 }),
            request("audit-boom"),
        )
        .await;
    assert_eq!(code(&rolled_back), ErrorCode::Conflict);
    let events = RECORDER.audit_of("audit-boom");
    assert_eq!(events.len(), 1);
    match &events[0].outcome {
        AuditOutcome::Failed { error } => assert_eq!(error.key, "shelf.book.error.boom"),
        AuditOutcome::Committed => panic!("a rolled back call is not committed"),
    }

    let refused = bench
        .call_with(
            principal(Level::Guest, ROOT),
            "shelf.book.edit",
            json!({ "title": "x", "pages": 1 }),
            request("audit-guest"),
        )
        .await;
    assert_eq!(code(&refused), ErrorCode::Unauthenticated);
    let events = RECORDER.audit_of("audit-guest");
    assert_eq!(events.len(), 1);
    assert!(!events[0].outcome.is_committed());

    let read = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.list",
            json!({}),
            request("audit-read"),
        )
        .await;
    assert!(read.data().is_some());
    assert!(RECORDER.audit_of("audit-read").is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn a_nul_in_the_parameters_is_refused_before_the_row_is_looked_up_and_the_refusal_is_audited()
{
    let bench = bench().await;
    for (id, params, path) in [
        (
            "nul-field",
            json!({ "title": "a\0", "pages": 1 }),
            Some("title"),
        ),
        (
            "nul-key",
            json!({ "id": "\0", "title": "a", "pages": 1 }),
            Some("id"),
        ),
        (
            "nul-group",
            json!({ "ids": ["\0"], "fields": {}, "mask": [] }),
            None,
        ),
    ] {
        let refused = bench
            .call_with(
                principal(Level::User, CUSTOMER),
                "shelf.book.edit",
                params,
                request(id),
            )
            .await;
        assert_eq!(code(&refused), ErrorCode::Validation, "{id}");
        let error = refused.error().expect("a refusal");
        match path {
            Some(path) => {
                assert_eq!(error.fields.len(), 1, "{id}: {error:?}");
                assert_eq!(error.fields[0].path, path);
                assert_eq!(error.fields[0].key.as_deref(), Some(dispatcher::NUL_KEY));
            }
            None => assert_eq!(error.key, dispatcher::NUL_KEY, "{id}: {error:?}"),
        }
        let events = RECORDER.audit_of(id);
        assert_eq!(events.len(), 1, "{id}");
        assert!(!events[0].outcome.is_committed(), "{id}");
    }
    assert!(bench.titles().await.is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn secret_fields_are_masked_in_the_response_in_a_replay_and_in_the_audit_event() {
    let bench = bench().await;
    let alice = principal(Level::User, CUSTOMER);
    let options = || CallOptions {
        request_id: Some("secret-ok".into()),
        idempotency_key: Some("secret-1".into()),
        ..CallOptions::default()
    };
    let body = json!({ "title": "sealed", "pages": 1, "token": "hunter2" });
    let saved = bench
        .call_with(alice.clone(), "shelf.book.edit", body.clone(), options())
        .await;
    let data = saved.data().unwrap();
    assert_eq!(data["token"], json!(dispatcher::MASK), "{data}");
    assert!(data["id"].is_string());
    let events = RECORDER.audit_of("secret-ok");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].params["token"], json!(dispatcher::MASK));
    assert_eq!(
        bench
            .count(
                "SELECT count(*) FROM keel_idempotency WHERE response_json::text LIKE '%hunter2%'"
            )
            .await,
        0,
        "the recorded response holds no secret"
    );

    let replayed = bench
        .call_with(alice, "shelf.book.edit", body, options())
        .await;
    assert!(replayed.replay);
    assert_eq!(replayed.data().unwrap()["token"], json!(dispatcher::MASK));

    let relayed = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.relay",
            json!({ "title": "relayed", "token": "hunter3" }),
        )
        .await;
    let data = relayed.data().unwrap();
    assert_eq!(data["token"], json!(dispatcher::MASK), "{data}");
    assert!(data["id"].is_string());

    let absent = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "plain", "pages": 1 }),
        )
        .await;
    assert_eq!(absent.data().unwrap()["token"], Value::Null);
    bench.finish().await;
}

#[tokio::test]
async fn a_once_field_is_answered_to_the_call_that_produced_it_and_masked_in_the_replay() {
    let bench = bench().await;
    let alice = principal(Level::User, CUSTOMER);
    let key = || CallOptions {
        idempotency_key: Some("once-1".into()),
        ..CallOptions::default()
    };
    let body = json!({ "title": "shown", "pages": 1 });
    let first = bench
        .call_with(alice.clone(), "shelf.book.edit", body.clone(), key())
        .await;
    assert!(!first.replay);
    assert_eq!(first.data().unwrap()["receipt"], json!("rcpt-shown"));
    assert_eq!(
        bench
            .count("SELECT count(*) FROM keel_idempotency WHERE response_json::text LIKE '%rcpt-%'")
            .await,
        0,
        "the recorded response holds no value shown once"
    );
    assert_eq!(
        bench
            .count("SELECT count(*) FROM keel_idempotency WHERE response_json->>'receipt' = '***'")
            .await,
        1
    );
    let replayed = bench
        .call_with(alice.clone(), "shelf.book.edit", body, key())
        .await;
    assert!(replayed.replay);
    assert_eq!(replayed.data().unwrap()["receipt"], json!(dispatcher::MASK));
    assert_eq!(replayed.data().unwrap()["id"], first.data().unwrap()["id"]);

    let without_key = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.edit",
            json!({ "title": "plain", "pages": 1 }),
        )
        .await;
    assert_eq!(without_key.data().unwrap()["receipt"], json!("rcpt-plain"));
    bench.finish().await;
}

#[tokio::test]
async fn after_commit_runs_only_after_a_commit() {
    let bench = bench().await;
    let committed = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "later", "pages": 1 }),
            request("after-ok"),
        )
        .await;
    assert!(committed.data().is_some());
    wait_for(|| RECORDER.after_of("after-ok") == ["later"]).await;

    let rolled_back = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "boom", "pages": 1 }),
            request("after-boom"),
        )
        .await;
    assert!(rolled_back.error().is_some());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(RECORDER.after_of("after-boom").is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn a_read_function_call_has_no_transaction() {
    let bench = bench().await;
    let peek = bench
        .call(Level::User, CUSTOMER, "shelf.book.peek", json!({}))
        .await;
    assert_eq!(
        peek.data().unwrap(),
        &json!({ "transaction": false, "tx_error": "keel.error.read_call_has_no_transaction" })
    );
    let meta = match peek.envelope {
        keel_types::Envelope::Ok { meta, .. } => meta,
        keel_types::Envelope::Err { .. } => panic!("ok"),
    };
    assert_eq!(meta.principal.unwrap().account.to_string(), CUSTOMER);
    bench.finish().await;
}

#[tokio::test]
async fn a_delegated_actor_is_served_in_meta_and_an_undelegated_one_is_a_kernel_error() {
    let bench = bench().await;
    let mut entered = principal(Level::User, CUSTOMER);
    let mut admin = principal(Level::Admin, ROOT);
    admin.via = Via::Su;
    entered.actor = Some(Box::new(admin.clone()));
    let served = bench
        .call_with(
            entered.clone(),
            "shelf.book.peek",
            json!({}),
            CallOptions::default(),
        )
        .await;
    let meta = match served.envelope {
        keel_types::Envelope::Ok { meta, .. } => meta,
        keel_types::Envelope::Err { error } => panic!("{error:?}"),
    };
    let actor = meta.principal.unwrap().actor.unwrap();
    assert_eq!(actor.login, admin.login);
    assert_eq!(serde_json::to_value(actor.via).unwrap(), json!("su"));

    admin.via = Via::Http;
    entered.actor = Some(Box::new(admin));
    let refused = bench
        .call_with(
            entered,
            "shelf.book.edit",
            json!({ "title": "never", "pages": 1 }),
            request("actor-http"),
        )
        .await;
    assert_eq!(code(&refused), ErrorCode::Internal);
    assert_eq!(refused.status(), 500);
    let error = refused.error().unwrap();
    assert_eq!(error.key, "keel.error.actor_not_delegated");
    assert_eq!(error.params["via"], json!("http"));
    assert_eq!(error.request_id.as_deref(), Some("actor-http"));
    assert!(bench.titles().await.is_empty());
    assert!(RECORDER.audit_of("actor-http").is_empty());
    bench.finish().await;
}

#[tokio::test]
async fn list_execution_enforces_sortable_columns_page_size_default_sort_and_totals() {
    let bench = bench().await;
    for (account, title, pages) in [
        (CUSTOMER, "gamma", 30),
        (CUSTOMER, "alpha", 10),
        (CUSTOMER, "beta", 20),
        (OTHER, "delta", 100),
    ] {
        bench
            .save(
                Level::Admin,
                ROOT,
                json!({ "title": title, "pages": pages, "account": account }),
            )
            .await;
    }
    let page = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.list",
            json!({ "pageSize": 50 }),
        )
        .await;
    let page = page.data().unwrap();
    assert_eq!(page["total"], json!(3));
    let titles: Vec<&str> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["alpha", "beta"]);
    assert_eq!(page["totals"], json!({ "pages": 30 }));

    let second = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.list",
            json!({ "page": 2 }),
        )
        .await;
    assert_eq!(second.data().unwrap()["data"][0]["title"], json!("gamma"));

    let unsortable = bench
        .call(
            Level::User,
            CUSTOMER,
            "shelf.book.list",
            json!({ "sort": { "key": "note", "dir": "asc" } }),
        )
        .await;
    assert_eq!(code(&unsortable), ErrorCode::Validation);
    assert_eq!(unsortable.status(), 422);
    assert_eq!(paths(&unsortable), ["sort.key"]);

    let by_pages = bench
        .call(
            Level::Reseller,
            RESELLER,
            "shelf.book.list",
            json!({ "sort": { "key": "pages", "dir": "desc" } }),
        )
        .await;
    let rows = by_pages.data().unwrap();
    assert_eq!(rows["data"][0]["title"], json!("gamma"));
    assert_eq!(rows["data"][0]["account_id"], json!(CUSTOMER));
    assert_eq!(rows["totals"], json!({ "pages": 50 }));

    let all = bench
        .call(
            Level::Admin,
            ROOT,
            "shelf.book.list",
            json!({ "search": "delta" }),
        )
        .await;
    assert_eq!(all.data().unwrap()["total"], json!(1));
    assert_eq!(all.data().unwrap()["totals"], json!({ "pages": 100 }));
    bench.finish().await;
}

#[tokio::test]
async fn a_column_above_the_callers_level_answers_a_list_query_as_one_that_does_not_exist() {
    let bench = bench().await;
    for (title, note) in [("draft", "x"), ("alpha", "z"), ("gamma", "y")] {
        bench
            .save(
                Level::Admin,
                ROOT,
                json!({ "title": title, "pages": 1, "note": note, "account": CUSTOMER }),
            )
            .await;
    }
    book::Entity::update_many()
        .col_expr(book::Column::Title, "beta".into())
        .filter(book::Column::Title.eq("draft"))
        .exec(bench.storage.db())
        .await
        .expect("the first row moves behind the others");
    let ledger = async |level, account, query: Value| {
        bench.call(level, account, "shelf.book.ledger", query).await
    };
    let filter = |key: &str| json!({ "key": key, "op": "gte", "value": "y" });
    let queries: [&dyn Fn(&str) -> Value; 4] = [
        &|key| json!({ "filters": [filter("title"), filter(key)] }),
        &|key| json!({ "filters": [filter("nothing"), filter(key)] }),
        &|key| json!({ "sort": { "key": key, "dir": "asc" } }),
        &|key| json!({ "page": 0, "sort": { "key": key, "dir": "asc" } }),
    ];
    for query in queries {
        let refused = async |key: &str| {
            let reply = ledger(Level::User, CUSTOMER, query(key)).await;
            let mut error = reply.error().expect("a refused query").clone();
            assert_eq!(error.code, ErrorCode::Validation);
            error.request_id = None;
            serde_json::to_string(&error).unwrap().replace(key, "?")
        };
        let unknown = refused("nowhere").await;
        assert_eq!(refused("note").await, unknown);
        assert_eq!(refused("pages").await, unknown);
    }
    let titles = |reply: &Reply| -> Vec<String> {
        let rows = reply.data().expect("a page")["data"].as_array().unwrap();
        rows.iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect()
    };
    let noted = json!({ "filters": [filter("note")], "sort": { "key": "note", "dir": "asc" } });
    let shown = ledger(Level::Admin, ROOT, noted).await;
    assert_eq!(titles(&shown), ["gamma", "alpha"]);

    let opened = ledger(Level::User, CUSTOMER, json!({})).await;
    assert_eq!(titles(&opened), ["beta", "alpha", "gamma"]);
    assert_eq!(opened.data().unwrap()["totals"], json!({}));
    let ordered = ledger(Level::Admin, ROOT, json!({})).await;
    assert_eq!(titles(&ordered), ["alpha", "gamma", "beta"]);

    let search = json!({ "search": "z" });
    let blind = ledger(Level::User, CUSTOMER, search.clone()).await;
    assert_eq!(blind.data().unwrap()["total"], json!(0));
    let found = ledger(Level::Admin, ROOT, search).await;
    assert_eq!(titles(&found), ["alpha"]);
    bench.finish().await;
}

#[tokio::test]
async fn the_caller_runs_as_the_handed_principal_via_internal_and_answers_unavailable_until_filled()
{
    let (database, storage, kernel) = booted(Composition::new()).await;
    let caller = kernel
        .registry()
        .services()
        .get::<dyn Caller>()
        .expect("the kernel provides the caller");
    let params = json!({ "title": "internal", "pages": 3 });
    let early = caller
        .call(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            params.clone(),
            CallerOptions::default(),
        )
        .await
        .expect_err("the dispatcher is not built yet");
    assert_eq!(early.code(), ErrorCode::Unavailable);
    assert_eq!(early.key(), "keel.error.caller_unavailable");
    assert_eq!(early.params()["function"], json!("shelf.book.edit"));

    let dispatcher = Dispatcher::new(kernel.registry().clone(), storage.db().clone())
        .expect("every schema compiles");
    assert!(dispatcher.fill_caller());
    let handed = principal(Level::User, CUSTOMER);
    let saved = caller
        .call(
            handed.clone(),
            "shelf.book.edit",
            params,
            CallerOptions {
                request_id: Some("req-internal".to_owned()),
                task: None,
            },
        )
        .await
        .expect("the call runs through the dispatcher");
    let id: Id = saved["id"].as_str().expect("id").parse().expect("ulid");
    let row = book::Entity::find_by_id(id.to_string())
        .one(storage.db())
        .await
        .expect("query")
        .expect("the book was saved");
    assert_eq!(row.account_id, CUSTOMER);
    assert_eq!(row.title, "internal");
    let audited = RECORDER.audit_of("req-internal");
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].principal.login, handed.login);
    assert_eq!(audited[0].principal.id, handed.id);
    assert_eq!(audited[0].principal.via, Via::Internal);
    assert!(audited[0].outcome.is_committed());

    let vetoed = caller
        .call(
            principal(Level::User, CUSTOMER),
            "shelf.book.edit",
            json!({ "title": "veto", "pages": 1 }),
            CallerOptions::default(),
        )
        .await
        .expect_err("the before hook vetoes");
    assert_eq!(vetoed.code(), ErrorCode::Validation);
    let missing = caller
        .call(
            principal(Level::User, CUSTOMER),
            "shelf.book.nothing",
            json!({}),
            CallerOptions::default(),
        )
        .await
        .expect_err("an unknown function");
    assert_eq!(missing.code(), ErrorCode::NotFound);
    kernel.stop().await.expect("the kernel stops");
    storage.close().await.expect("the pool closes");
    database.finish().await;
}

struct SinkDouble {
    id: Id,
    checkpoint: Option<Value>,
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl TaskSink for SinkDouble {
    fn id(&self) -> Id {
        self.id
    }

    async fn progress(&self, done: u64, total: Option<u64>, message: Option<&str>) -> Result<()> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("progress {done}/{total:?} {message:?}"));
        Ok(())
    }

    async fn log(&self, line: &str) -> Result<()> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("log {line}"));
        Ok(())
    }

    async fn checkpoint(&self, state: Value) -> Result<()> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("checkpoint {state}"));
        Ok(())
    }

    fn resume_from(&self) -> Option<Value> {
        self.checkpoint.clone()
    }

    fn stop(&self) -> Option<TaskStop> {
        None
    }

    fn output_path(&self) -> PathBuf {
        PathBuf::from("/nonexistent")
    }

    fn stored(&self, file: DownloadFile) {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("stored {} {}", file.filename, file.content_type));
    }
}

#[tokio::test]
async fn a_handler_inside_a_job_reports_through_its_task_handle_while_an_inline_call_sees_none() {
    let bench = bench().await;
    let inline = bench
        .call(Level::User, CUSTOMER, "shelf.book.report", json!({}))
        .await;
    assert_eq!(
        inline.data().expect("the inline call answers"),
        &json!({ "task": null, "resumed": null, "cancelled": false, "nested": null })
    );

    let sink = Arc::new(SinkDouble {
        id: Id::generate(),
        checkpoint: Some(json!({ "n": 0 })),
        seen: Mutex::new(Vec::new()),
    });
    let inside = bench
        .call_with(
            principal(Level::User, CUSTOMER),
            "shelf.book.report",
            json!({}),
            CallOptions {
                task: Some(TaskHandle::new(sink.clone())),
                ..CallOptions::default()
            },
        )
        .await;
    let reported = inside.data().expect("the job call answers");
    assert_eq!(reported["task"], json!(sink.id.to_string()));
    assert_eq!(reported["nested"], json!(sink.id.to_string()));
    assert_eq!(reported["resumed"], json!({ "n": 0 }));
    assert_eq!(reported["cancelled"], json!(false));
    assert_eq!(
        *sink.seen.lock().unwrap_or_else(PoisonError::into_inner),
        [
            "progress 1/Some(2) Some(\"counting\")",
            "log counted the shelf",
            "checkpoint {\"n\":1}"
        ]
    );
    bench.finish().await;
}

#[tokio::test]
async fn a_published_frame_reaches_every_live_events_listener_and_is_dropped_without_one() {
    let bench = bench().await;
    let services = bench.kernel.registry().services();
    let live = services
        .get::<dyn LiveEvents>()
        .expect("the kernel provides live events");
    let bus = services
        .get::<LiveBus>()
        .expect("the kernel provides the bus itself");
    let frame = |kind: &str| Frame {
        principal: Id::generate(),
        account: Id::generate(),
        kind: kind.to_owned(),
        data: json!({ "done": 1 }),
    };
    assert_eq!(bus.listeners(), 0);
    live.publish(frame("dropped"));
    let mut first = bus.subscribe();
    let mut second = bus.subscribe();
    assert_eq!(bus.listeners(), 2);
    let published = frame("task.progress");
    live.publish(published.clone());
    let heard = tokio::time::timeout(Duration::from_secs(5), first.recv())
        .await
        .expect("the first listener hears the frame")
        .expect("the channel is open");
    assert_eq!(heard, published);
    let heard = tokio::time::timeout(Duration::from_secs(5), second.recv())
        .await
        .expect("the second listener hears the frame")
        .expect("the channel is open");
    assert_eq!(heard, published);
    assert!(
        first.try_recv().is_err(),
        "the dropped frame was not queued"
    );
    drop(first);
    drop(second);
    assert_eq!(bus.listeners(), 0);
    bench.finish().await;
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Labelled {
    label: String,
}

struct LevelAuthenticator;

#[async_trait]
impl keel_sdk::system::Authenticator for LevelAuthenticator {
    async fn authenticate(
        &self,
        credential: &keel_sdk::system::Credential,
        _: &Client,
        _: &keel_sdk::Db,
    ) -> Result<Option<keel_sdk::system::Authenticated>> {
        let keel_sdk::system::Credential::Bearer(secret) = credential else {
            return Ok(None);
        };
        let Some((level, account)) = secret.expose().split_once(':') else {
            return Ok(None);
        };
        let level: Level = level
            .parse()
            .map_err(|_| KeelError::internal("hidden.error.level"))?;
        Ok(Some(keel_sdk::system::Authenticated {
            principal: principal(level, account),
            session: None,
            token: None,
        }))
    }
}

static NOTICED: ModuleDef = ModuleDef {
    id: "noticed",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: noticed_init,
};

fn noticed_init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Nothing, Nothing>("noticed.item.repair")
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .handler(|_: Call<Nothing>| async { Ok(Nothing {}) }),
    )
    .function(
        function::<ListQuery, Page<Pick>>("noticed.item.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("noticed.item.list.title").column(Column::new("id", ColumnType::Text)))
            .handler(|_: Call<ListQuery>| async {
                Ok(Page::new(Vec::new(), 0)
                    .notice(Notice::new("Broken").open("Repair", "noticed.item.repair", [])))
            }),
    )
    .i18n(
        "en",
        r#"{ "noticed": { "item": { "list": { "title": "Noticed" }, "column": { "id": "Id" } } } }"#,
    );
    Ok(())
}

#[tokio::test]
async fn the_notice_of_a_list_offers_a_screen_only_to_a_caller_who_may_open_it() {
    let bench = bench_with(Composition::new().module(&NOTICED)).await;
    let notice = async |level: Level, account: &str| {
        let reply = bench
            .call(level, account, "noticed.item.list", json!({}))
            .await;
        reply.data().expect("a page")["notice"].clone()
    };
    assert_eq!(
        notice(Level::Admin, ROOT).await,
        json!({
            "tone": "warning", "title": "Broken",
            "open": { "label": "Repair", "screen": "noticed.item.repair" }
        })
    );
    assert_eq!(
        notice(Level::User, CUSTOMER).await,
        json!({ "tone": "warning", "title": "Broken" })
    );
    bench.finish().await;
}

static HIDDEN: ModuleDef = ModuleDef {
    id: "hidden",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init: hidden_init,
};

const HIDDEN_EN: &str = r#"{ "hidden": { "item": { "list": { "title": "Hidden items" }, "raise": { "title": "Raise" }, "column": { "id": "Id" } } }, "menu": { "hidden": "Hidden" } }"#;

fn hidden_init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Labelled, Nothing>("hidden.item.raise")
            .kind(Kind::Action)
            .level(Level::Admin)
            .unowned()
            .internal()
            .handler(|call: Call<Labelled>| async move {
                call.emit(
                    "hidden.item.raised",
                    &json!({ "label": call.params().label }),
                )?;
                Ok(Nothing {})
            }),
    )
    .function(
        function::<ListQuery, Page<Pick>>("hidden.item.list")
            .kind(Kind::List)
            .level(Level::User)
            .unowned()
            .ui(List::new("hidden.item.list.title").column(Column::new("id", ColumnType::Text)))
            .handler(|_: Call<ListQuery>| async { Ok(Page::new(Vec::new(), 0)) }),
    )
    .menu(
        MenuNode::new("system/hidden-raise", "hidden.item.raise").label("hidden.item.raise.title"),
    )
    .menu(MenuNode::new("system/hidden-items", "hidden.item.list"))
    .i18n("en", HIDDEN_EN)
    .contribute::<Arc<dyn keel_sdk::system::Authenticator>>(Arc::new(LevelAuthenticator));
    Ok(())
}

#[tokio::test]
async fn an_internal_function_admits_the_caller_alone_and_is_absent_from_the_index() {
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use keel_kernel::socket::{Client as SocketClient, Socket, owner};
    use keel_kernel::{Http, HttpOptions, Readiness};
    use keel_types::Envelope;
    use tower::ServiceExt;

    let (database, storage, kernel) = booted(Composition::new().module(&HIDDEN)).await;
    let dispatcher = Arc::new(
        Dispatcher::new(kernel.registry().clone(), storage.db().clone())
            .expect("every schema compiles"),
    );
    assert!(dispatcher.fill_caller());
    let readiness = Readiness::new();
    readiness.migrated();
    let http = Http::new(storage.db().clone(), readiness, HttpOptions::default());
    http.attach(dispatcher.clone())
        .expect("the kernel attaches once");
    let router = http.router();
    let token = format!("owner:{ROOT}");
    let get = |path: &str| {
        let request = Request::get(path)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .expect("a request");
        let router = router.clone();
        async move {
            let response = router.oneshot(request).await.expect("the router answers");
            let status = response.status().as_u16();
            let bytes = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("the body is read");
            let body: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
            (status, body)
        }
    };
    let post = Request::post("/api/v1/call/hidden.item.raise")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"label":"over-http"}"#))
        .expect("a request");
    let response = router
        .clone()
        .oneshot(post)
        .await
        .expect("the router answers");
    assert_eq!(response.status().as_u16(), 403);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is read");
    let body: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    assert_eq!(body["ok"], json!(false));
    assert_eq!(body["error"]["key"], json!("keel.error.internal_only"));
    assert_eq!(
        body["error"]["params"]["function"],
        json!("hidden.item.raise")
    );

    let dir = tempfile::tempdir().expect("a temporary directory");
    let serving = Socket::new(dispatcher.clone())
        .start(&dir.path().join("core.sock"))
        .await
        .expect("the socket starts");
    let mut client = SocketClient::connect(serving.path())
        .await
        .expect("the client connects");
    let over_socket = client
        .call(
            "hidden.item.raise",
            json!({ "label": "over-socket" }),
            CallOptions::default(),
        )
        .await
        .expect("the socket answers");
    let Envelope::Err { error } = over_socket else {
        panic!("the socket admitted an internal function: {over_socket:?}");
    };
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.key, "keel.error.internal_only");
    let described = client
        .describe("hidden.item.raise")
        .await
        .expect("the socket answers");
    assert!(
        matches!(described, Envelope::Err { ref error } if error.key == "keel.error.internal_only"),
        "{described:?}"
    );
    serving.stop().await.expect("the socket stops");

    let direct = dispatcher
        .call(
            owner(),
            "hidden.item.raise",
            json!({ "label": "owner-over-socket" }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&direct), ErrorCode::Forbidden);
    let mut su = principal(Level::Owner, ROOT);
    su.via = Via::Su;
    let delegated = dispatcher
        .call(
            su,
            "hidden.item.raise",
            json!({ "label": "su" }),
            CallOptions::default(),
        )
        .await;
    assert_eq!(code(&delegated), ErrorCode::Forbidden);
    assert_eq!(
        database
            .count(
                &storage,
                "SELECT count(*) FROM keel_outbox WHERE type = 'hidden.item.raised'"
            )
            .await,
        0
    );

    let caller = kernel
        .registry()
        .services()
        .get::<dyn Caller>()
        .expect("the kernel provides the caller");
    caller
        .call(
            principal(Level::Admin, ROOT),
            "hidden.item.raise",
            json!({ "label": "through-the-caller" }),
            CallerOptions::default(),
        )
        .await
        .expect("the caller reaches the internal function");
    assert_eq!(
        database
            .count(
                &storage,
                "SELECT count(*) FROM keel_outbox WHERE type = 'hidden.item.raised'"
            )
            .await,
        1
    );
    let below = caller
        .call(
            principal(Level::User, CUSTOMER),
            "hidden.item.raise",
            json!({ "label": "user" }),
            CallerOptions::default(),
        )
        .await
        .expect_err("the level guard still applies to an internal call");
    assert_eq!(below.code(), ErrorCode::Forbidden);
    assert_eq!(below.key(), "keel.error.level");

    let (status, index) = get("/api/v1/functions").await;
    assert_eq!(status, 200, "{index}");
    let names: Vec<&str> = index
        .as_array()
        .expect("descriptors")
        .iter()
        .filter_map(|descriptor| descriptor["name"].as_str())
        .filter(|name| name.starts_with("hidden."))
        .collect();
    assert_eq!(names, ["hidden.item.list"]);
    let (status, one) = get("/api/v1/functions/hidden.item.raise").await;
    assert_eq!(status, 403, "{one}");
    assert_eq!(one["error"]["key"], json!("keel.error.internal_only"));
    let (status, boot) = get("/api/v1/boot").await;
    assert_eq!(status, 200, "{boot}");
    let paths: Vec<&str> = boot["menu"]
        .as_array()
        .expect("groups")
        .iter()
        .flat_map(|group| group["items"].as_array().into_iter().flatten())
        .filter_map(|item| item["path"].as_str())
        .filter(|path| path.starts_with("system/hidden"))
        .collect();
    assert_eq!(paths, ["system/hidden-items"]);

    drop(router);
    kernel.stop().await.expect("the kernel stops");
    storage.close().await.expect("the pool closes");
    database.finish().await;
}

const POUR: &str = "cellar.cask.pour";
const DOOR: &str = "cellar.door.open";
const HOLD: &str = "cellar.door.hold";

static HELD: AtomicBool = AtomicBool::new(false);

static CELLAR: ModuleDef = ModuleDef {
    id: "cellar",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["shelf"],
    migrations: None,
    init: cellar_init,
};

#[derive(Deserialize, Serialize, JsonSchema)]
struct Pour {
    id: Option<Id>,
    #[schemars(length(max = 8))]
    title: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Door {
    way: String,
    id: Option<Id>,
    title: String,
}

fn cellar_init(r: &mut Registrar) -> Result<()> {
    r.function(
        function::<Pour, Value>(POUR)
            .kind(Kind::Action)
            .access(Level::User, "cellar.cask.pour")
            .owned::<book::Entity>()
            .internal()
            .handler(|call: Call<Pour>| async move {
                let title = &call.params().title;
                call.invoke("shelf.book.edit", json!({ "title": title, "pages": 1 }))
                    .await?;
                if title == "spill" {
                    return Err(KeelError::conflict("cellar.cask.error.spill"));
                }
                Ok(json!({ "login": call.principal().login, "via": call.principal().via }))
            }),
    )
    .function(
        function::<Door, Value>(DOOR)
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .handler(|call: Call<Door>| async move {
                let params = call.params();
                let pour = json!({ "id": params.id, "title": params.title });
                match params.way.as_str() {
                    "internal" => call.invoke_internal(POUR, pour).await,
                    "ordinary" => call.invoke(POUR, pour).await,
                    "shut" => {
                        call.invoke_internal(POUR, pour).await?;
                        Err(KeelError::conflict("cellar.door.error.shut"))
                    }
                    _ => call.invoke_internal("shelf.book.probe", json!({})).await,
                }
            }),
    )
    .function(
        function::<Pour, Value>(HOLD)
            .kind(Kind::Action)
            .level(Level::User)
            .unowned()
            .timeout(Duration::from_secs(1))
            .handler(|call: Call<Pour>| async move {
                call.invoke_internal(POUR, json!({ "title": call.params().title }))
                    .await?;
                HELD.store(true, Ordering::SeqCst);
                std::future::pending::<Result<Value>>().await
            }),
    )
    .permission("cellar.cask.pour", &[Level::Reseller]);
    Ok(())
}

#[tokio::test]
async fn an_internal_function_is_invoked_by_name_under_every_other_guard() {
    let bench = bench_with(Composition::new().module(&CELLAR)).await;
    let open = async |principal: Principal, way: &str, id: Option<Id>, title: &str| {
        bench
            .call_with(
                principal,
                DOOR,
                json!({ "way": way, "id": id, "title": title }),
                CallOptions::default(),
            )
            .await
    };
    let reseller = || principal(Level::Reseller, RESELLER);
    let scoped = |masks: &[&str]| {
        let mut principal = reseller();
        principal.scope = Scope::Functions(masks.iter().map(|mask| (*mask).to_owned()).collect());
        principal
    };
    let foreign = bench
        .save(
            Level::User,
            OTHER,
            json!({ "title": "foreign", "pages": 1 }),
        )
        .await;

    let customer = principal(Level::User, CUSTOMER);
    for (who, way, id, title, key) in [
        (
            reseller(),
            "ordinary",
            None,
            "no",
            "keel.error.internal_only",
        ),
        (
            reseller(),
            "not internal",
            None,
            "no",
            "keel.error.invoke_not_internal",
        ),
        (customer, "internal", None, "no", "keel.error.permission"),
        (
            scoped(&[DOOR]),
            "internal",
            None,
            "no",
            "keel.error.token_scope",
        ),
        (
            reseller(),
            "internal",
            Some(foreign),
            "no",
            "keel.error.not_found",
        ),
        (
            reseller(),
            "internal",
            None,
            "spill",
            "cellar.cask.error.spill",
        ),
    ] {
        let refused = open(who, way, id, title).await;
        assert_eq!(refused.error().expect("the call is refused").key, key);
    }
    let long = open(reseller(), "internal", None, "a long title").await;
    assert_eq!(code(&long), ErrorCode::Validation);
    assert_eq!(paths(&long), ["title"]);
    assert_eq!(bench.titles().await, ["foreign"]);

    let admitted = scoped(&[DOOR, POUR]);
    let reply = bench
        .call_with(
            admitted.clone(),
            DOOR,
            json!({ "way": "internal", "title": "poured" }),
            request("poured"),
        )
        .await;
    assert_eq!(
        reply.data(),
        Some(&json!({ "login": admitted.login, "via": "http" })),
        "{:?}",
        reply.error()
    );
    let mut titles = bench.titles().await;
    titles.sort();
    assert_eq!(titles, ["foreign", "poured"]);
    let audited = RECORDER.audit_of("poured");
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].function, DOOR);
    assert_eq!(audited[0].principal.id, admitted.id);
    assert_eq!(audited[0].principal.via, Via::Http);
    wait_for(|| !RECORDER.after_of("poured").is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(RECORDER.after_of("poured"), ["poured"]);
    bench.finish().await;
}

#[tokio::test]
async fn an_internal_function_that_succeeded_leaves_nothing_when_its_caller_fails_or_times_out() {
    let bench = bench_with(Composition::new().module(&CELLAR)).await;
    bench
        .save(
            Level::User,
            OTHER,
            json!({ "title": "foreign", "pages": 1 }),
        )
        .await;
    for (func, params, id, key) in [
        (
            DOOR,
            json!({ "way": "shut", "title": "shut" }),
            "cellar-shut",
            "cellar.door.error.shut",
        ),
        (
            HOLD,
            json!({ "title": "held" }),
            "cellar-held",
            "keel.error.timeout",
        ),
    ] {
        let failed = bench
            .call_with(
                principal(Level::Reseller, RESELLER),
                func,
                params,
                request(id),
            )
            .await;
        assert_eq!(failed.error().expect("the caller fails").key, key);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(bench.titles().await, ["foreign"], "{func}");
        assert_eq!(
            bench.count("SELECT count(*) FROM keel_outbox").await,
            1,
            "{func}"
        );
        assert!(RECORDER.after_of(id).is_empty(), "{func}");
    }
    assert!(HELD.load(Ordering::SeqCst));
    bench.finish().await;
}
