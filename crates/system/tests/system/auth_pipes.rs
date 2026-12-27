use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::{Guard, Registrar};
use keel_system::auth::MODULE;
use keel_testkit::{
    Answer, Builder, Harness, HttpOptions, PIPE_PROTOCOL, PipeFrame, TestHttp, TestPipe, Who, tokio,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::Notify;

const PASSWORD: &str = "correct-horse";
const JSON: (&str, &str) = ("content-type", "application/json");
const SITE: (&str, &str) = ("host", "keel.test");
const ORIGIN: (&str, &str) = ("origin", "https://keel.test");
const OPEN: &str = "console.machine.open";
const USE: &str = "console.machine.use";
const ON_SUSPEND: &str = "barred-on-suspend";
const ON_RESUME: &str = "barred-on-resume";

static MACHINES: LazyLock<Mutex<HashMap<String, DuplexStream>>> = LazyLock::new(Mutex::default);
static CHECKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static BARRED: Mutex<Vec<&str>> = Mutex::new(Vec::new());
static WALK: Notify = Notify::const_new();

static CONSOLE: ModuleDef = ModuleDef {
    id: "console",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &["auth"],
    migrations: None,
    init,
};

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars")]
struct Which {
    name: String,
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Doorman;

#[async_trait]
impl Guard for Doorman {
    async fn check(&self, function: &str, call: &Call<Value>) -> Result<()> {
        if function != OPEN {
            return Ok(());
        }
        let name = call.params()["name"].as_str().expect("a name");
        if locked(&BARRED).contains(&name) {
            return Err(KeelError::conflict("console.error.barred"));
        }
        locked(&CHECKED).push(name.to_owned());
        Ok(())
    }
}

fn init(r: &mut Registrar) -> Result<()> {
    r.pipe(
        function::<Which, PipeTicket>(OPEN)
            .access(Level::User, USE)
            .unowned(),
        |call: Call<Which>| async move {
            let (near, far) = tokio::io::duplex(1024);
            locked(&MACHINES).insert(call.params().name.clone(), far);
            Ok(ByteStream::new(near))
        },
    )
    .permission(USE, &[Level::User])
    .guard(Arc::new(Doorman))
    .contribute(
        AccountLifecycle::new()
            .on_suspend(|_| async {
                WALK.notified().await;
                locked(&BARRED).push(ON_SUSPEND);
                Ok(())
            })
            .on_resume(|_| async {
                locked(&BARRED).push(ON_RESUME);
                Ok(())
            }),
    );
    Ok(())
}

struct Console {
    caller: String,
    pipe: TestPipe,
    machine: DuplexStream,
}

fn harness() -> Builder {
    Harness::new().module(&MODULE).module(&CONSOLE)
}

async fn boot(harness: Builder) -> (Harness, TestHttp) {
    let harness = harness.boot().await;
    for who in [Who::A1, Who::A2, Who::Admin] {
        let id = harness.principal(who).id;
        let password = json!({ "principal": id, "password": PASSWORD });
        let set = harness
            .call(Who::Owner, "auth.password.set", password)
            .await;
        assert!(set.data().is_some(), "{who}: {:?}", set.error());
    }
    let http = harness.http().await;
    (harness, http)
}

async fn checked_often(harness: &Harness) -> TestHttp {
    let mut options = HttpOptions::default();
    options.pipes.recheck = Duration::from_millis(50);
    harness.http_with(options).await
}

async fn call(http: &TestHttp, caller: (&str, &str), func: &str, params: Value) -> Answer {
    let path = format!("/api/v1/call/{func}");
    let params = params.to_string();
    http.request("POST", &path, &[caller, JSON], Some(&params))
        .await
}

async fn post(http: &TestHttp, cookie: &str, func: &str, params: Value) -> Answer {
    let answer = call(http, ("cookie", cookie), func, params).await;
    assert_eq!(answer.status, 200, "{func}: {}", answer.body);
    answer
}

async fn signed_in(http: &TestHttp, cookie: &str, who: Who) -> String {
    let login = json!({ "login": who.login(), "password": PASSWORD });
    let answer = post(http, cookie, "auth.login", login).await;
    answer.session_cookie().expect("a session")
}

async fn switch(harness: &Harness, func: &str, who: Who) {
    let account = harness.principal(who).account_id;
    let reply = harness
        .call(Who::Admin, func, json!({ "id": account }))
        .await;
    assert!(reply.data().is_some(), "{func}: {:?}", reply.error());
}

async fn checked(name: &str, times: usize) {
    let enough = async {
        while locked(&CHECKED).iter().filter(|of| *of == name).count() < times {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), enough)
        .await
        .expect("the stream does not wait for the minute");
}

async fn token(harness: &Harness, func: &str) -> (Value, String) {
    let params = json!({ "name": func, "scope": { "functions": [func] } });
    let reply = harness.call(Who::A1, "auth.token.create", params).await;
    let issued = reply.data().expect("a token");
    let secret = issued["token"].as_str().expect("the plaintext");
    (issued["id"].clone(), format!("Bearer {secret}"))
}

async fn connected(http: &TestHttp, who: Who, name: &str) -> Console {
    let cookie = signed_in(http, "theme=dark", who).await;
    connected_by(http, "cookie", cookie, name).await
}

async fn connected_by(http: &TestHttp, header: &str, caller: String, name: &str) -> Console {
    let opened = call(http, (header, &caller), OPEN, json!({ "name": name })).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    let ticket = opened.json()["data"].clone();
    let secret = ticket["ticket"].as_str().expect("a ticket");
    let offered = format!("{PIPE_PROTOCOL}, {secret}");
    let headers = [
        SITE,
        ORIGIN,
        (header, caller.as_str()),
        ("sec-websocket-protocol", offered.as_str()),
    ];
    let path = ticket["path"].as_str().expect("a path");
    let pipe = http.pipe_with(path, &headers).await.expect("a stream");
    let machine = locked(&MACHINES).remove(name).expect("the handler ran");
    Console {
        caller,
        pipe,
        machine,
    }
}

impl Console {
    async fn expires(&mut self) {
        let expired = PipeFrame::Closed {
            code: 4001,
            reason: "expired".to_owned(),
        };
        assert_eq!(self.pipe.next().await, expired);
    }

    async fn answers(&mut self) {
        self.pipe.send(b"uptime").await;
        let mut typed = [0; 6];
        let read = self.machine.read_exact(&mut typed);
        read.await.expect("the input");
        self.machine.write_all(&typed).await.expect("the echo");
        let echo = PipeFrame::Bytes(b"uptime".to_vec());
        assert_eq!(self.pipe.next().await, echo);
    }
}

#[tokio::test]
async fn a_suspension_is_checked_before_its_handlers_and_after_them_and_a_resumption_after() {
    let (harness, http) = boot(harness()).await;
    let mut theirs = connected(&http, Who::A1, "suspended").await;
    let mut barred = connected(&http, Who::A2, ON_SUSPEND).await;
    let mut kept = connected(&http, Who::A2, ON_RESUME).await;

    switch(&harness, "keel.account.suspend", Who::A1).await;
    theirs.expires().await;
    checked(ON_RESUME, 3).await;
    barred.answers().await;
    WALK.notify_one();
    barred.expires().await;
    checked(ON_RESUME, 4).await;
    kept.answers().await;

    switch(&harness, "keel.account.resume", Who::A1).await;
    kept.expires().await;
    harness.finish().await;
}

#[cfg(feature = "tasks")]
#[tokio::test]
async fn an_account_marked_for_deletion_loses_its_open_streams_before_the_job_runs() {
    use keel_sdk::system::TaskRunner;

    let (harness, http) = boot(harness().module(&keel_system::tasks::MODULE)).await;
    let mut theirs = connected(&http, Who::A1, "deleted").await;
    let runner = harness.registry().services().get::<dyn TaskRunner>();
    let quiesced = runner.expect("a runner").quiesce(Id::generate()).await;
    assert!(quiesced.expect("no job starts").is_empty());
    switch(&harness, "keel.account.delete", Who::A1).await;
    theirs.expires().await;
    harness.finish().await;
}

#[tokio::test]
async fn a_deleted_login_loses_its_open_streams_at_once_and_the_others_keep_theirs() {
    let (harness, http) = boot(harness()).await;
    let mut theirs = connected(&http, Who::A1, "login-deleted").await;
    let mut kept = connected(&http, Who::A2, "login-kept").await;
    let ids = json!({ "ids": [harness.principal(Who::A1).id] });
    let reply = harness.call(Who::Admin, "keel.principal.delete", ids).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    theirs.expires().await;
    kept.answers().await;
    harness.finish().await;
}

#[tokio::test]
async fn signing_out_ends_the_open_streams_of_that_session_alone() {
    let (harness, http) = boot(harness()).await;
    let mut left = connected(&http, Who::A1, "signed-out").await;
    let mut kept = connected(&http, Who::A1, "signed-in").await;
    post(&http, &left.caller, "auth.logout", json!({})).await;
    left.expires().await;
    checked("signed-in", 3).await;
    kept.answers().await;
    harness.finish().await;
}

#[tokio::test]
async fn signing_in_over_a_session_ends_the_streams_of_the_one_who_was_there() {
    let (harness, http) = boot(harness()).await;
    let mut before = connected(&http, Who::A1, "replaced").await;
    signed_in(&http, &before.caller, Who::A2).await;
    before.expires().await;
    harness.finish().await;
}

#[tokio::test]
async fn a_permission_taken_away_or_another_level_ends_the_open_stream_at_the_next_check() {
    let (harness, _) = boot(harness()).await;
    let http = checked_often(&harness).await;
    let mut barred = connected(&http, Who::A1, "permission").await;
    let mut raised = connected(&http, Who::A2, "level").await;

    let taken = json!({ "principal": harness.principal(Who::A1).id, "key": USE, "granted": false });
    let reply = harness.call(Who::Admin, "auth.grant.set", taken).await;
    assert!(reply.data().is_some(), "{:?}", reply.error());
    barred.expires().await;
    raised.answers().await;

    let principal = harness.principal(Who::A2).id;
    let level = format!(
        "UPDATE keel_principal SET level = 'reseller' WHERE id = '{principal}' RETURNING id"
    );
    assert_eq!(harness.database().rows(&level).await.len(), 1);
    raised.expires().await;
    harness.finish().await;
}

#[tokio::test]
async fn a_token_opens_a_stream_within_its_scope_alone_and_loses_it_once_revoked() {
    let (harness, _) = boot(harness()).await;
    let http = checked_often(&harness).await;
    let (_, elsewhere) = token(&harness, "auth.token.list").await;
    let params = json!({ "name": "out-of-scope" });
    let refused = call(&http, ("authorization", &elsewhere), OPEN, params).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(refused.json()["error"]["key"], "keel.error.token_scope");
    assert!(!locked(&MACHINES).contains_key("out-of-scope"));

    let (id, bearer) = token(&harness, OPEN).await;
    let mut held = connected_by(&http, "authorization", bearer, "token").await;
    held.answers().await;
    let params = json!({ "id": id });
    let revoked = harness.call(Who::A1, "auth.token.revoke", params).await;
    assert!(revoked.data().is_some(), "{:?}", revoked.error());
    held.expires().await;
    harness.finish().await;
}

#[tokio::test]
async fn leaving_the_session_of_another_user_ends_the_stream_opened_in_it() {
    let (harness, _) = boot(harness()).await;
    let http = checked_often(&harness).await;
    let cookie = signed_in(&http, "theme=dark", Who::Admin).await;
    let user = json!({ "principal": harness.principal(Who::A1).id });
    post(&http, &cookie, "auth.su", user).await;
    let mut entered = connected_by(&http, "cookie", cookie, "entered").await;
    entered.answers().await;
    post(&http, &entered.caller, "auth.su.exit", json!({})).await;
    entered.expires().await;
    harness.finish().await;
}
