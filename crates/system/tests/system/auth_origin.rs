use std::sync::Arc;
use std::time::Duration;

use keel_sdk::chrono;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel_system::auth::api::{LoginMethod, token_hash};
use keel_system::auth::{MODULE, TOTP_STEP_SECONDS, decode_totp_secret, totp_code, totp_step};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};

const PASSWORD: &str = "correct-horse";
const JSON: (&str, &str) = ("content-type", "application/json");
const ORIGIN_MIGRATION: &str =
    include_str!("../../migrations/auth/1798500000003-add-auth-origin-method.up.sql");

static DOOR: ModuleDef = ModuleDef {
    id: "door",
    version: "0.0.0",
    sdk: VERSION,
    requires: &["auth"],
    migrations: None,
    init: door,
};

struct Door;

#[async_trait]
impl LoginMethod for Door {
    fn id(&self) -> &str {
        "door"
    }

    async fn verify(&self, login: &str, _: &Secret, db: &Db) -> Result<Id> {
        let row = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id FROM keel_principal WHERE login = $1",
                [login.into()],
            ))
            .await?
            .expect("a known login");
        let id: String = row.try_get("", "id")?;
        Ok(id.parse().expect("a ulid"))
    }
}

fn door(r: &mut Registrar) -> Result<()> {
    let door: Arc<dyn LoginMethod> = Arc::new(Door);
    r.contribute(door);
    Ok(())
}

async fn boot() -> (Harness, TestHttp) {
    let harness = Harness::new().module(&MODULE).module(&DOOR).boot().await;
    let admin = harness.principal(Who::Admin).id;
    data(
        &harness,
        Who::Owner,
        "auth.password.set",
        json!({ "principal": admin, "password": PASSWORD }),
    )
    .await;
    let http = harness.http().await;
    (harness, http)
}

async fn data(harness: &Harness, who: Who, func: &str, params: Value) -> Value {
    let reply = harness.call(who, func, params).await;
    reply
        .data()
        .unwrap_or_else(|| panic!("{func} by {who}: {:?}", reply.error()))
        .clone()
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn post(http: &TestHttp, func: &str, headers: &[(&str, &str)], params: Value) -> Answer {
    let headers = [&[JSON], headers].concat();
    let path = format!("/api/v1/call/{func}");
    http.request("POST", &path, &headers, Some(&params.to_string()))
        .await
}

async fn login(http: &TestHttp, method: Option<&str>) -> Answer {
    let params = json!({ "login": "admin", "password": PASSWORD, "method": method });
    let answer = post(http, "auth.login", &[], params).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer
}

fn cookie_of(answer: &Answer) -> String {
    answer
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie: {}", answer.body))
}

async fn methods_of(harness: &Harness, cookie: &str) -> Vec<String> {
    let (_, secret) = cookie.split_once('=').expect("a cookie");
    let id = token_hash(secret);
    harness
        .database()
        .rows(&format!(
            "SELECT kind || ' ' || coalesce(method, 'none') FROM auth_session \
             WHERE id_hash = '{id}' OR parent_id_hash = '{id}' ORDER BY kind"
        ))
        .await
}

#[tokio::test]
async fn a_session_and_one_under_another_user_keep_the_method_the_person_signed_in_with() {
    let (harness, http) = boot().await;
    let cookie = cookie_of(&login(&http, None).await);
    assert_eq!(methods_of(&harness, &cookie).await, ["session password"]);

    let cookie = cookie_of(&login(&http, Some("door")).await);
    let a1 = harness.principal(Who::A1).id;
    let headers = [("cookie", cookie.as_str())];
    let entered = post(&http, "auth.su", &headers, json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    assert_eq!(
        methods_of(&harness, &cookie).await,
        ["session door", "su door"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_challenge_carries_the_method_into_the_session_and_one_without_it_means_the_password() {
    let (harness, http) = boot().await;
    let enrolled = data(&harness, Who::Admin, "auth.totp.enroll", json!({})).await;
    let secret = decode_totp_secret(enrolled["secret"].as_str().expect("a secret"))
        .expect("a base32 secret");
    let code = || totp_code(&secret, totp_step(harness.clock().now())).expect("a code");
    let confirmation = json!({ "code": code() });
    data(&harness, Who::Admin, "auth.totp.confirm", confirmation).await;

    for (method, stored, forgotten, opened) in [
        (None, "password", false, "session password"),
        (Some("door"), "door", false, "session door"),
        (Some("door"), "door", true, "session password"),
    ] {
        harness
            .clock()
            .advance(chrono::Duration::seconds(TOTP_STEP_SECONDS));
        let answer = login(&http, method).await;
        assert_eq!(answer.set_cookie(), None);
        let challenge = answer.json()["data"]["challenge"]
            .as_str()
            .expect("a challenge")
            .to_owned();
        let pending = "SELECT method FROM auth_login_challenge WHERE used_at IS NULL";
        assert_eq!(harness.database().rows(pending).await, [stored]);
        if forgotten {
            execute(&harness, "UPDATE auth_login_challenge SET method = NULL").await;
        }
        let params = json!({ "challenge": challenge, "code": code() });
        let verified = post(&http, "auth.totp.verify", &[], params).await;
        assert_eq!(verified.status, 200, "{}", verified.body);
        assert_eq!(
            methods_of(&harness, &cookie_of(&verified)).await,
            [opened],
            "{method:?}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_session_opened_by_a_login_key_names_no_method() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let issued = data(
        &harness,
        Who::Reseller,
        "auth.key.issue",
        json!({ "principal": a1, "ttl": 60, "redirect": "/" }),
    )
    .await;
    let redeemed = post(
        &http,
        "auth.key.redeem",
        &[],
        json!({ "key": issued["key"] }),
    )
    .await;
    assert_eq!(redeemed.status, 200, "{}", redeemed.body);
    assert_eq!(
        methods_of(&harness, &cookie_of(&redeemed)).await,
        ["session none"]
    );
    harness.finish().await;
}

async fn mint(http: &TestHttp, credential: (&str, &str), name: &str) -> Answer {
    post(
        http,
        "auth.token.create",
        &[credential],
        json!({ "name": name }),
    )
    .await
}

fn bearer(minted: &Answer) -> String {
    assert_eq!(minted.status, 200, "{}", minted.body);
    let body = minted.json();
    format!(
        "Bearer {}",
        body["data"]["token"].as_str().expect("a token")
    )
}

#[tokio::test]
async fn a_token_keeps_who_signed_in_and_how_from_the_session_or_the_token_it_is_minted_from() {
    let (harness, http) = boot().await;
    let cookie = cookie_of(&login(&http, Some("door")).await);
    let session = ("cookie", cookie.as_str());
    bearer(&mint(&http, session, "from the session").await);
    let a1 = harness.principal(Who::A1).id;
    let entered = post(&http, "auth.su", &[session], json!({ "principal": a1 })).await;
    assert_eq!(entered.status, 200, "{}", entered.body);
    let under = bearer(&mint(&http, session, "under another user").await);
    bearer(&mint(&http, ("authorization", &under), "from that token").await);
    let local = json!({ "name": "from the socket" });
    data(&harness, Who::Admin, "auth.token.create", local).await;
    let minted = harness
        .database()
        .rows(
            "SELECT concat(t.name, ': ', p.login, ' by ', coalesce(s.login, 'nobody'), ' through ', \
             coalesce(t.method, 'none')) FROM auth_token t \
             JOIN keel_principal p ON p.id = t.principal_id \
             LEFT JOIN keel_principal s ON s.id = t.signed_in_id ORDER BY t.name",
        )
        .await;
    assert_eq!(
        minted,
        [
            "from that token: a1 by admin through door",
            "from the session: admin by admin through door",
            "from the socket: admin by nobody through none",
            "under another user: a1 by admin through door"
        ]
    );
    harness.finish().await;
}

async fn until_waiting(harness: &Harness) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let waiting = "SELECT pid::text FROM pg_stat_activity \
         WHERE datname = current_database() AND wait_event_type = 'Lock'";
    while harness.database().rows(waiting).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing waited on a lock"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_token_is_refused_when_what_it_is_minted_from_is_revoked_meanwhile() {
    let (harness, http) = boot().await;
    let cookie = cookie_of(&login(&http, None).await);
    let token = bearer(&mint(&http, ("cookie", &cookie), "first").await);
    for (table, credential) in [
        ("auth_token", ("authorization", token.as_str())),
        ("auth_session", ("cookie", cookie.as_str())),
    ] {
        let held = harness.db().begin().await.expect("a transaction");
        held.execute_unprepared(&format!("UPDATE {table} SET revoked_at = now()"))
            .await
            .expect("the credential is revoked");
        let (late, ()) = tokio::join!(mint(&http, credential, "late"), async {
            until_waiting(&harness).await;
            held.commit().await.expect("the revocation commits");
        });
        assert_eq!(late.status, 401, "{table}: {}", late.body);
        assert_eq!(
            late.json()["error"]["key"],
            json!("keel.error.unauthenticated")
        );
    }
    let names = harness.database().rows("SELECT name FROM auth_token").await;
    assert_eq!(names, ["first"]);
    harness.finish().await;
}

#[tokio::test]
async fn what_a_token_is_minted_from_stays_locked_until_the_token_is_written() {
    let (harness, http) = boot().await;
    let cookie = cookie_of(&login(&http, None).await);
    let token = bearer(&mint(&http, ("cookie", &cookie), "first").await);
    execute(
        &harness,
        "CREATE FUNCTION held_by_the_test() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN PERFORM pg_advisory_xact_lock_shared(1); RETURN NEW; END $$;
         CREATE TRIGGER held_by_the_test BEFORE INSERT ON auth_token \
         FOR EACH ROW EXECUTE FUNCTION held_by_the_test()",
    )
    .await;
    for (source, credential) in [
        ("auth_session", ("cookie", cookie.as_str())),
        (
            "auth_token WHERE name = 'first'",
            ("authorization", token.as_str()),
        ),
    ] {
        let held = harness.db().begin().await.expect("a transaction");
        held.execute_unprepared("SELECT pg_advisory_xact_lock(1)")
            .await
            .expect("the writing of a token is held");
        let (minted, refused) = tokio::join!(mint(&http, credential, "second"), async {
            until_waiting(&harness).await;
            let revoking = format!("SELECT 1 FROM {source} FOR UPDATE NOWAIT");
            let refused = harness.db().execute_unprepared(&revoking).await;
            held.rollback().await.expect("the token is let through");
            refused
        });
        assert_eq!(minted.status, 200, "{source}: {}", minted.body);
        let refused = refused.expect_err(source).to_string();
        assert!(refused.contains("could not obtain lock"), "{refused}");
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_migration_marks_the_sessions_of_a_password_and_none_a_key_a_link_or_su_opened() {
    let harness = Harness::new().module(&MODULE).boot().await;
    let (a, b) = (harness.principal(Who::A1), harness.principal(Who::A2));
    let (a, aa, b, ba) = (a.id, a.account_id, b.id, b.account_id);
    let at = "'2026-12-01T10:00:00.123456Z'";
    let later = "'2026-12-01T11:00:00Z'";
    execute(
        &harness,
        &format!(
            "INSERT INTO auth_login_key (key_hash, principal_id, issued_by, redirect, expires_at, \
             used_at, created_at) VALUES ('key', '{a}', '{b}', '/', {later}, {at}, {at});
             INSERT INTO auth_session (id_hash, principal_id, account_id, link_principal_id, kind, \
             created_at, idle_until, absolute_until) VALUES \
             ('a-by-key', '{a}', '{aa}', NULL, 'session', {at}, {later}, {later}), \
             ('a-by-link', '{a}', '{aa}', '{b}', 'session', {later}, {later}, {later}), \
             ('a-by-password', '{a}', '{aa}', NULL, 'session', {later}, {later}, {later}), \
             ('a-under-another', '{a}', '{aa}', NULL, 'su', {later}, {later}, {later}), \
             ('b-by-password', '{b}', '{ba}', NULL, 'session', {at}, {later}, {later})"
        ),
    )
    .await;
    let (_, update) = ORIGIN_MIGRATION
        .split_once("UPDATE ")
        .expect("the migration marks the sessions it finds");
    execute(&harness, &format!("UPDATE {update}")).await;
    let marked = harness
        .database()
        .rows(
            "SELECT id_hash || ' ' || coalesce(method, 'none') FROM auth_session ORDER BY id_hash",
        )
        .await;
    assert_eq!(
        marked,
        [
            "a-by-key none",
            "a-by-link none",
            "a-by-password password",
            "a-under-another none",
            "b-by-password password"
        ]
    );
    harness.finish().await;
}
