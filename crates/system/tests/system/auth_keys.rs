use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};

use keel_sdk::chrono::Duration;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::{AuditEvent, AuditSink};
use keel_system::auth::{
    LOGIN_KEY_MAX_TTL, LOGIN_KEY_PREFIX, LOGIN_PATH, MODULE, REASON_REPLACED, TOKEN_PREFIX,
};
use keel_testkit::{Answer, Harness, TestHttp, Who, tokio};

use super::auth_standing::lock_waits;

const JSON: (&str, &str) = ("content-type", "application/json");
const REDIRECT: &str = "/f/note.list";
const PAUSE: &str = "CREATE FUNCTION pause() RETURNS trigger LANGUAGE plpgsql AS $$ \
     BEGIN PERFORM pg_advisory_xact_lock_shared(1); RETURN NEW; END $$; \
     CREATE TRIGGER pause BEFORE INSERT ON auth_token FOR EACH ROW EXECUTE FUNCTION pause(); \
     CREATE TRIGGER pause BEFORE INSERT ON auth_login_key FOR EACH ROW EXECUTE FUNCTION pause(); \
     CREATE TRIGGER pause BEFORE INSERT ON auth_session FOR EACH ROW EXECUTE FUNCTION pause()";

fn snapshots_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

async fn boot() -> (Harness, TestHttp) {
    let harness = Harness::new().module(&MODULE).boot().await;
    let http = harness.http().await;
    (harness, http)
}

async fn issue(harness: &Harness, who: Who, params: Value) -> (String, String) {
    let reply = harness.call(who, "auth.key.issue", params).await;
    let data = reply
        .data()
        .unwrap_or_else(|| panic!("auth.key.issue by {who} failed: {:?}", reply.error()));
    let key = data["key"].as_str().expect("the key").to_owned();
    let url = data["url"].as_str().expect("the url").to_owned();
    (key, url)
}

async fn redeem(http: &TestHttp, key: &str, extra: &[(&str, &str)]) -> Answer {
    redeem_with(http, json!({ "key": key }), extra).await
}

async fn redeem_with(http: &TestHttp, params: Value, extra: &[(&str, &str)]) -> Answer {
    let mut headers = vec![JSON];
    headers.extend_from_slice(extra);
    http.request(
        "POST",
        "/api/v1/call/auth.key.redeem",
        &headers,
        Some(&params.to_string()),
    )
    .await
}

async fn key_for(harness: &Harness, who: Who) -> String {
    let principal = harness.principal(who).id;
    let params = json!({ "principal": principal, "ttl": 60, "redirect": REDIRECT });
    issue(harness, Who::Admin, params).await.0
}

async fn signed_in(harness: &Harness, http: &TestHttp, who: Who) -> String {
    let opened = redeem(http, &key_for(harness, who).await, &[]).await;
    assert_eq!(opened.status, 200, "{who}: {}", opened.body);
    opened
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie for {who}: {:?}", opened.headers))
}

async fn sessions(harness: &Harness) -> Vec<String> {
    harness
        .database()
        .rows("SELECT p.login || ' ' || s.kind || ' ' || coalesce(s.reason, 'live') FROM auth_session s JOIN keel_principal p ON p.id = s.principal_id ORDER BY 1")
        .await
}

fn asks(answer: &Answer, login: &str, holder: &Principal) {
    error_of(answer, 409, "conflict", "auth.error.key_other");
    assert_eq!(
        answer.json()["error"]["params"],
        json!({ "login": login, "current": holder.login, "holder": holder.id })
    );
    assert_eq!(answer.set_cookie(), None);
}

fn error_of(answer: &Answer, status: u16, code: &str, key: &str) {
    assert_eq!(answer.status, status, "{}", answer.body);
    let body = answer.json();
    assert_eq!(body["error"]["code"], json!(code), "{}", answer.body);
    assert_eq!(body["error"]["key"], json!(key), "{}", answer.body);
}

async fn post(http: &TestHttp, who: Who, params: Value) -> Answer {
    http.post(who, "/api/v1/call/auth.key.issue", &params).await
}

async fn create_principal(harness: &Harness, login: &str, level: Level, account: Id) -> Id {
    let reply = harness
        .call(
            Who::Owner,
            "keel.principal.create",
            json!({ "login": login, "level": level, "account": account }),
        )
        .await;
    let data = reply
        .data()
        .unwrap_or_else(|| panic!("keel.principal.create {login}: {:?}", reply.error()));
    data["id"].as_str().expect("an id").parse().expect("a ulid")
}

#[tokio::test]
async fn a_key_issued_for_a1_is_redeemed_once_and_refused_when_spent_expired_or_made_up() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).clone();
    let reseller = harness.principal(Who::Reseller).id;
    let (key, url) = issue(
        &harness,
        Who::Reseller,
        json!({ "principal": a1.id, "ttl": 60, "redirect": REDIRECT }),
    )
    .await;
    assert!(key.starts_with(LOGIN_KEY_PREFIX), "{key}");
    assert_eq!(key.len(), LOGIN_KEY_PREFIX.len() + 64);
    assert_eq!(url, format!("{LOGIN_PATH}?key={key}"));
    let stored = harness
        .database()
        .rows("SELECT key_hash || ' ' || principal_id || ' ' || issued_by || ' ' || redirect || ' ' || (used_at IS NULL)::text FROM auth_login_key")
        .await;
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].contains(&key), "{}", stored[0]);
    assert!(stored[0].starts_with(&format!("{} ", sha256(&key))));
    assert!(stored[0].ends_with(&format!("{} {reseller} {REDIRECT} true", a1.id)));

    let redeemed = redeem(&http, &key, &[]).await;
    assert_eq!(redeemed.status, 200, "{}", redeemed.body);
    assert_eq!(
        redeemed.json()["data"],
        json!({
            "redirect": REDIRECT,
            "principal": { "id": a1.id, "login": "a1", "level": "user", "account": a1.account_id, "actor": null },
            "issuedBy": reseller
        })
    );
    let cookie = redeemed
        .session_cookie()
        .unwrap_or_else(|| panic!("no session cookie: {:?}", redeemed.headers));
    assert!(cookie.contains(TOKEN_PREFIX), "{cookie}");
    let booted = http
        .request("GET", "/api/v1/boot", &[("cookie", &cookie)], None)
        .await;
    assert_eq!(booted.status, 200, "{}", booted.body);
    assert_eq!(booted.json()["principal"]["login"], json!("a1"));
    let used = harness
        .database()
        .rows("SELECT (used_at IS NOT NULL)::text FROM auth_login_key")
        .await;
    assert_eq!(used, ["true"]);

    let spent = redeem(&http, &key, &[]).await;
    error_of(&spent, 401, "unauthenticated", "auth.error.key");
    assert_eq!(spent.set_cookie(), None);

    let (short, _) = issue(
        &harness,
        Who::Reseller,
        json!({ "principal": a1.id, "ttl": 60, "redirect": REDIRECT }),
    )
    .await;
    harness.clock().advance(Duration::seconds(61));
    let expired = redeem(&http, &short, &[]).await;
    error_of(&expired, 401, "unauthenticated", "auth.error.key");
    let unused = harness
        .database()
        .rows("SELECT count(*)::text FROM auth_login_key WHERE used_at IS NULL")
        .await;
    assert_eq!(unused, ["1"]);

    let made_up = format!("{LOGIN_KEY_PREFIX}{}", "0".repeat(64));
    let unknown = redeem(&http, &made_up, &[]).await;
    error_of(&unknown, 401, "unauthenticated", "auth.error.key");
    let sessions = harness
        .database()
        .rows("SELECT count(*)::text FROM auth_session")
        .await;
    assert_eq!(sessions, ["1"]);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_session_opened_by_a_key_is_never_kept() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let params = json!({ "principal": a1, "ttl": 60, "redirect": REDIRECT });
    let (key, _) = issue(&harness, Who::Reseller, params).await;
    let redeemed = http
        .request(
            "POST",
            "/api/v1/call/auth.key.redeem",
            &[JSON],
            Some(&json!({ "key": key, "remember": true }).to_string()),
        )
        .await;
    assert_eq!(redeemed.status, 200, "{}", redeemed.body);
    let set_cookie = redeemed.set_cookie().expect("a Set-Cookie header");
    assert!(!set_cookie.contains("Max-Age"), "{set_cookie}");
    let kept = harness
        .database()
        .rows("SELECT remembered::text FROM auth_session")
        .await;
    assert_eq!(kept, ["false"]);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_key_opens_no_session_once_its_issuer_is_gone_and_one_of_the_socket_owner_does() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let params = json!({ "principal": a1, "ttl": 60, "redirect": REDIRECT });
    let (orphan, _) = issue(&harness, Who::Reseller, params.clone()).await;
    harness
        .db()
        .execute_unprepared(&format!(
            "UPDATE auth_login_key SET issued_by = '{}'",
            Id::generate()
        ))
        .await
        .expect("the issuer is gone");
    let refused = redeem(&http, &orphan, &[]).await;
    error_of(&refused, 401, "unauthenticated", "auth.error.key");
    assert_eq!(refused.set_cookie(), None);
    let sessions = harness
        .database()
        .rows("SELECT id_hash FROM auth_session")
        .await;
    assert!(sessions.is_empty(), "{sessions:?}");

    let (owned, _) = issue(&harness, Who::Owner, params).await;
    let opened = redeem(&http, &owned, &[]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    harness.finish().await;
}

#[tokio::test]
async fn a_key_met_by_the_session_of_another_person_asks_and_neither_is_spent() {
    let (harness, http) = boot().await;
    let a2 = harness.principal(Who::A2);
    let cookie = signed_in(&harness, &http, Who::A2).await;
    let key = key_for(&harness, Who::A1).await;

    let asked = redeem(&http, &key, &[("cookie", &cookie)]).await;
    asks(&asked, "a1", a2);
    let unused = harness
        .database()
        .rows(&format!(
            "SELECT (used_at IS NULL)::text FROM auth_login_key WHERE key_hash = '{}'",
            sha256(&key)
        ))
        .await;
    assert_eq!(unused, ["true"]);
    assert_eq!(sessions(&harness).await, ["a2 session live"]);
    let booted = http
        .request("GET", "/api/v1/boot", &[("cookie", &cookie)], None)
        .await;
    assert_eq!(booted.status, 200, "{}", booted.body);
    assert_eq!(booted.json()["principal"]["login"], json!("a2"));
    harness.finish().await;
}

#[tokio::test]
async fn only_the_consent_naming_the_holder_of_the_session_replaces_it() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let a2 = harness.principal(Who::A2);
    let cookie = signed_in(&harness, &http, Who::A2).await;
    let key = key_for(&harness, Who::A1).await;

    for stranger in [a1, harness.principal(Who::Reseller).id] {
        let params = json!({ "key": key, "replace": stranger });
        let asked = redeem_with(&http, params, &[("cookie", &cookie)]).await;
        asks(&asked, "a1", a2);
    }
    assert_eq!(sessions(&harness).await, ["a2 session live"]);

    let params = json!({ "key": key, "replace": a2.id });
    let agreed = redeem_with(&http, params, &[("cookie", &cookie)]).await;
    assert_eq!(agreed.status, 200, "{}", agreed.body);
    assert_eq!(agreed.json()["data"]["principal"]["login"], json!("a1"));
    assert!(agreed.session_cookie().is_some(), "{:?}", agreed.headers);
    assert_eq!(
        sessions(&harness).await,
        [
            "a1 session live".to_owned(),
            format!("a2 session {REASON_REPLACED}")
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn under_another_user_the_holder_of_the_session_is_the_person_who_entered() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let reseller = harness.principal(Who::Reseller);
    let cookie = signed_in(&harness, &http, Who::Reseller).await;
    let entered = http
        .request(
            "POST",
            "/api/v1/call/auth.su",
            &[JSON, ("cookie", &cookie)],
            Some(&json!({ "principal": a1 }).to_string()),
        )
        .await;
    assert_eq!(entered.status, 200, "{}", entered.body);

    let key = key_for(&harness, Who::A1).await;
    for params in [json!({ "key": key }), json!({ "key": key, "replace": a1 })] {
        let asked = redeem_with(&http, params, &[("cookie", &cookie)]).await;
        asks(&asked, "a1", reseller);
    }

    let own = key_for(&harness, Who::Reseller).await;
    let opened = redeem(&http, &own, &[("cookie", &cookie)]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(
        sessions(&harness).await,
        [
            format!("a1 su {REASON_REPLACED}"),
            "reseller session live".to_owned(),
            format!("reseller session {REASON_REPLACED}"),
        ]
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_spent_key_names_nobody_to_the_session_of_another_person() {
    let (harness, http) = boot().await;
    let cookie = signed_in(&harness, &http, Who::A2).await;
    let key = key_for(&harness, Who::A1).await;
    let opened = redeem(&http, &key, &[]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);

    let spent = redeem(&http, &key, &[("cookie", &cookie)]).await;
    error_of(&spent, 401, "unauthenticated", "auth.error.key");
    assert_eq!(spent.json()["error"].get("params"), None, "{}", spent.body);
    assert_eq!(spent.set_cookie(), None);
    harness.finish().await;
}

#[tokio::test]
async fn a_token_of_another_person_holds_no_session_to_ask_about() {
    let (harness, http) = boot().await;
    let minted = harness
        .call(Who::A2, "auth.token.create", json!({ "name": "a program" }))
        .await;
    let token = minted
        .data()
        .unwrap_or_else(|| panic!("auth.token.create: {:?}", minted.error()))["token"]
        .as_str()
        .expect("the plaintext")
        .to_owned();
    let bearer = format!("Bearer {token}");
    let key = key_for(&harness, Who::A1).await;
    let opened = redeem(&http, &key, &[("authorization", &bearer)]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(opened.json()["data"]["principal"]["login"], json!("a1"));
    harness.finish().await;
}

async fn issued_by_a_token(http: &TestHttp, token: &str, target: Id) -> String {
    let authorization = format!("Bearer {token}");
    let params = json!({ "principal": target, "ttl": 300, "redirect": REDIRECT });
    let answer = http
        .request(
            "POST",
            "/api/v1/call/auth.key.issue",
            &[("authorization", &authorization), JSON],
            Some(&params.to_string()),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let key = answer.json()["data"]["key"].clone();
    key.as_str().expect("the key").to_owned()
}

#[tokio::test]
async fn a_key_issued_by_a_token_and_the_session_it_opens_end_no_later_than_the_token() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let until = harness.clock().now() + Duration::seconds(90);
    let params = json!({ "name": "billing", "expiresAt": until });
    let minted = harness
        .call(Who::Reseller, "auth.token.create", params)
        .await;
    let minted = minted.data().expect("a token").clone();
    let token = minted["token"].as_str().expect("the plaintext");

    let key = issued_by_a_token(&http, token, a1).await;
    let opened = redeem(&http, &key, &[]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    let cookie = opened.session_cookie().expect("a session cookie");
    let bounded = harness
        .database()
        .rows(
            "SELECT (k.expires_at = t.expires_at AND s.absolute_until = t.expires_at \
             AND s.parent_token_id = t.id)::text \
             FROM auth_token t JOIN auth_login_key k ON k.parent_token_id = t.id, auth_session s",
        )
        .await;
    assert_eq!(bounded, ["true"]);

    let unspent = issued_by_a_token(&http, token, a1).await;
    let orphan = issued_by_a_token(&http, token, a1).await;
    harness
        .db()
        .execute_unprepared(&format!(
            "UPDATE auth_login_key SET parent_token_id = 'nobody' WHERE key_hash = '{}'",
            sha256(&orphan)
        ))
        .await
        .expect("the token of the key is unknown");
    let revoked = harness
        .call(
            Who::Reseller,
            "auth.token.revoke",
            json!({ "id": minted["id"] }),
        )
        .await;
    assert_eq!(revoked.data(), Some(&json!({ "revoked": true })));
    for key in [&unspent, &orphan] {
        let refused = redeem(&http, key, &[]).await;
        error_of(&refused, 401, "unauthenticated", "auth.error.key");
    }
    let listed = http
        .request(
            "POST",
            "/api/v1/call/keel.account.list",
            &[("cookie", &cookie), JSON],
            Some("{}"),
        )
        .await;
    assert_eq!(listed.status, 401, "{}", listed.body);
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

async fn ask(http: &TestHttp, func: &str, credential: (&str, &str), params: &Value) -> Answer {
    http.request(
        "POST",
        &format!("/api/v1/call/{func}"),
        &[credential, JSON],
        Some(&params.to_string()),
    )
    .await
}

async fn session_of(http: &TestHttp, key: &str) -> String {
    let opened = redeem(http, key, &[]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    opened.session_cookie().expect("a session cookie")
}

#[tokio::test]
async fn a_key_issued_in_a_session_a_token_opened_ends_with_the_token_and_a_token_made_there_does_not()
 {
    let (harness, http) = boot().await;
    let (a1, reseller) = (
        harness.principal(Who::A1).id,
        harness.principal(Who::Reseller).id,
    );
    let until = harness.clock().now() + Duration::seconds(90);
    let params = json!({ "name": "billing", "expiresAt": until });
    let minted = harness.call(Who::Admin, "auth.token.create", params).await;
    let minted = minted.data().expect("a token").clone();
    let token = minted["token"].as_str().expect("the plaintext");
    let entered = session_of(&http, &issued_by_a_token(&http, token, reseller).await).await;
    let entered = ("cookie", entered.as_str());

    let own = ask(
        &http,
        "auth.token.create",
        entered,
        &json!({ "name": "own" }),
    )
    .await;
    assert_eq!(own.status, 200, "{}", own.body);
    let own = own.json()["data"]["token"].clone();
    let own = format!("Bearer {}", own.as_str().expect("the plaintext"));
    let mut keys = Vec::new();
    for _ in 0..2 {
        let params = json!({ "principal": a1, "ttl": 300, "redirect": REDIRECT });
        let issued = ask(&http, "auth.key.issue", entered, &params).await;
        assert_eq!(issued.status, 200, "{}", issued.body);
        let key = issued.json()["data"]["key"].clone();
        keys.push(key.as_str().expect("the key").to_owned());
    }
    let below = session_of(&http, &keys[0]).await;
    let bounded = harness
        .database()
        .rows(
            "SELECT concat_ws(' ', k.expires_at = t.expires_at, s.absolute_until = t.expires_at) \
             FROM auth_token t JOIN auth_login_key k ON k.parent_token_id = t.id \
             JOIN auth_session s ON s.parent_token_id = t.id AND s.principal_id = k.principal_id",
        )
        .await;
    assert_eq!(bounded, ["t t"; 3]);

    let params = json!({ "id": minted["id"] });
    let revoked = harness.call(Who::Admin, "auth.token.revoke", params).await;
    assert_eq!(revoked.data(), Some(&json!({ "revoked": true })));
    let refused = redeem(&http, &keys[1], &[]).await;
    error_of(&refused, 401, "unauthenticated", "auth.error.key");
    for (credential, status) in [
        (entered, 401),
        (("cookie", below.as_str()), 401),
        (("authorization", own.as_str()), 200),
    ] {
        let listed = ask(&http, "keel.account.list", credential, &json!({})).await;
        assert_eq!(listed.status, status, "{}", listed.body);
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

async fn until_waiting(harness: &Harness, calls: usize) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while lock_waits(harness).await < calls {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{calls} call(s) did not wait on a lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn revoked_amid(
    harness: &Harness,
    token: &Value,
    issuing: impl Future<Output = Answer>,
) -> Answer {
    let held = harness.db().begin().await.expect("a transaction");
    held.execute_unprepared("SELECT pg_advisory_xact_lock(1)")
        .await
        .expect("an insert is held up");
    let revoking = async {
        until_waiting(harness, 1).await;
        let params = json!({ "id": token["id"] });
        let mut revoke = pin!(harness.call(Who::Admin, "auth.token.revoke", params));
        let early = tokio::select! {
            reply = &mut revoke => Some(reply),
            () = until_waiting(harness, 2) => None,
        };
        held.commit().await.expect("the insert goes on");
        match early {
            Some(reply) => reply,
            None => revoke.await,
        }
    };
    let (issued, revoked) = tokio::join!(issuing, revoking);
    assert_eq!(revoked.data(), Some(&json!({ "revoked": true })));
    issued
}

#[tokio::test]
async fn what_is_being_issued_by_a_token_while_it_is_revoked_ends_with_it() {
    let (harness, http) = boot().await;
    let (a1, reseller) = (
        harness.principal(Who::A1).id,
        harness.principal(Who::Reseller).id,
    );
    harness
        .db()
        .execute_unprepared(PAUSE)
        .await
        .expect("an insert can be held up");
    let key = json!({ "principal": a1, "ttl": 300, "redirect": REDIRECT });
    let mut left = Vec::new();
    for case in ["token", "key", "key of a session", "session"] {
        let params = json!({ "name": case });
        let minted = harness.call(Who::Admin, "auth.token.create", params).await;
        let minted = minted.data().expect("a token").clone();
        let token = minted["token"].as_str().expect("the plaintext");
        let bearer = ("authorization", format!("Bearer {token}"));
        let (func, (header, credential), params) = match case {
            "token" => ("auth.token.create", bearer, json!({ "name": "issued" })),
            "key" => ("auth.key.issue", bearer, key.clone()),
            "key of a session" => {
                let opened = issued_by_a_token(&http, token, reseller).await;
                let cookie = session_of(&http, &opened).await;
                ("auth.key.issue", ("cookie", cookie), key.clone())
            }
            _ => {
                let key = issued_by_a_token(&http, token, a1).await;
                ("auth.key.redeem", bearer, json!({ "key": key }))
            }
        };
        let issuing = ask(&http, func, (header, credential.as_str()), &params);
        let issued = revoked_amid(&harness, &minted, issuing).await;
        assert_eq!(issued.status, 200, "{case}: {}", issued.body);
        let id = minted["id"].as_str().expect("an id");
        let live = format!(
            "SELECT 'token' FROM auth_token WHERE parent_token_id = '{id}' AND revoked_at IS NULL \
             UNION ALL SELECT 'key' FROM auth_login_key WHERE parent_token_id = '{id}' \
             AND used_at IS NULL UNION ALL SELECT 'session' FROM auth_session \
             WHERE parent_token_id = '{id}' AND revoked_at IS NULL"
        );
        for row in harness.database().rows(&live).await {
            left.push(format!("{case}: {row}"));
        }
    }
    assert!(left.is_empty(), "{left:?}");
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

fn sha256(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn two_concurrent_redeems_of_one_key_answer_one_200_and_one_401() {
    let (harness, http) = boot().await;
    let a1 = harness.principal(Who::A1).id;
    let (key, _) = issue(
        &harness,
        Who::Admin,
        json!({ "principal": a1, "ttl": 300, "redirect": "/" }),
    )
    .await;
    let (first, second) = tokio::join!(redeem(&http, &key, &[]), redeem(&http, &key, &[]));
    let mut statuses = [first.status, second.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 401], "{} / {}", first.body, second.body);
    assert_eq!(
        [first.set_cookie().is_some(), second.set_cookie().is_some()]
            .iter()
            .filter(|set| **set)
            .count(),
        1
    );
    assert_eq!(
        harness
            .database()
            .rows("SELECT count(*)::text FROM auth_session")
            .await,
        ["1"]
    );
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn issue_checks_the_ttl_the_redirect_the_scope_and_the_ladder_of_the_target() {
    let (harness, http) = boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let a1 = harness.principal(Who::A1).id;
    let unrelated = harness.principal(Who::Unrelated).id;
    let admin = harness.principal(Who::Admin).id;
    let second_reseller =
        create_principal(&harness, "reseller2", Level::Reseller, accounts.reseller).await;
    let second_admin = create_principal(&harness, "admin2", Level::Admin, accounts.root).await;

    let long = post(
        &http,
        Who::Reseller,
        json!({ "principal": a1, "ttl": LOGIN_KEY_MAX_TTL + 1, "redirect": REDIRECT }),
    )
    .await;
    assert_eq!(long.status, 422, "{}", long.body);
    assert_eq!(long.json()["error"]["fields"][0]["path"], json!("ttl"));
    let zero = post(
        &http,
        Who::Reseller,
        json!({ "principal": a1, "ttl": 0, "redirect": REDIRECT }),
    )
    .await;
    assert_eq!(zero.status, 422, "{}", zero.body);
    assert_eq!(zero.json()["error"]["fields"][0]["path"], json!("ttl"));

    for redirect in [
        "https://evil.example",
        "//evil.example",
        "/\\evil.example",
        "evil",
    ] {
        let foreign = post(
            &http,
            Who::Reseller,
            json!({ "principal": a1, "ttl": 60, "redirect": redirect }),
        )
        .await;
        error_of(&foreign, 422, "validation", "keel.error.validation");
        assert_eq!(
            foreign.json()["error"]["fields"][0],
            json!({ "path": "redirect", "code": "auth.error.redirect", "key": "auth.error.redirect" }),
            "{redirect}"
        );
    }

    for target in [unrelated, admin] {
        let outside = post(
            &http,
            Who::Reseller,
            json!({ "principal": target, "ttl": 60, "redirect": REDIRECT }),
        )
        .await;
        assert_eq!(outside.status, 404, "{target}: {}", outside.body);
        assert_eq!(outside.json()["error"]["code"], json!("not_found"));
    }
    let same_level = post(
        &http,
        Who::Reseller,
        json!({ "principal": second_reseller, "ttl": 60, "redirect": REDIRECT }),
    )
    .await;
    error_of(&same_level, 403, "forbidden", "auth.error.not_below");
    let peer = post(
        &http,
        Who::Admin,
        json!({ "principal": second_admin, "ttl": 60, "redirect": REDIRECT }),
    )
    .await;
    error_of(&peer, 403, "forbidden", "auth.error.not_below");
    let by_user = post(
        &http,
        Who::A1,
        json!({ "principal": a1, "ttl": 60, "redirect": REDIRECT }),
    )
    .await;
    error_of(&by_user, 403, "forbidden", "keel.error.level");

    let issued = post(
        &http,
        Who::Reseller,
        json!({ "principal": a1, "ttl": LOGIN_KEY_MAX_TTL, "redirect": REDIRECT }),
    )
    .await;
    assert_eq!(issued.status, 200, "{}", issued.body);
    let count = harness
        .database()
        .rows("SELECT count(*)::text FROM auth_login_key")
        .await;
    assert_eq!(count, ["1"]);
    let leaked = harness
        .database()
        .rows(r"SELECT count(*)::text FROM auth_login_key k WHERE k::text LIKE '%kok\_%'")
        .await;
    assert_eq!(leaked, ["0"]);
    let socket = harness.socket().await;
    let by_owner = socket
        .call(
            "auth.key.issue",
            json!({ "principal": a1, "ttl": 60, "redirect": REDIRECT }),
        )
        .await;
    let by_owner = serde_json::to_value(&by_owner).expect("an envelope");
    assert_eq!(by_owner["ok"], json!(true), "{by_owner}");
    assert!(
        by_owner["data"]["key"]
            .as_str()
            .is_some_and(|key| key.starts_with(LOGIN_KEY_PREFIX)),
        "{by_owner}"
    );
    let redeem_over_socket = socket
        .call("auth.key.redeem", json!({ "key": by_owner["data"]["key"] }))
        .await;
    let redeem_over_socket = serde_json::to_value(&redeem_over_socket).expect("an envelope");
    assert_eq!(
        redeem_over_socket["error"]["key"],
        json!("auth.error.http_only"),
        "{redeem_over_socket}"
    );
    socket.stop().await.expect("the socket stops");
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<AuditEvent>>,
}

impl AuditSink for Recorder {
    fn record(&self, event: AuditEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

static RECORDER: std::sync::LazyLock<Arc<Recorder>> =
    std::sync::LazyLock::new(|| Arc::new(Recorder::default()));

static AUDIT: ModuleDef = ModuleDef {
    id: "auditprobe",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: audit_init,
};

fn audit_init(r: &mut Registrar) -> Result<()> {
    r.provide::<dyn AuditSink>(RECORDER.clone());
    Ok(())
}

#[tokio::test]
async fn redeem_is_refused_cross_site_replaces_the_session_it_arrived_with_and_masks_the_key() {
    let harness = Harness::new().module(&MODULE).module(&AUDIT).boot().await;
    let http = harness.http().await;
    let a1 = harness.principal(Who::A1).id;
    let (key, _) = issue(
        &harness,
        Who::Admin,
        json!({ "principal": a1, "ttl": 120, "redirect": REDIRECT }),
    )
    .await;
    let refused = redeem(&http, &key, &[("origin", "https://evil.example")]).await;
    error_of(&refused, 403, "forbidden", "keel.error.cross_site");
    assert_eq!(refused.set_cookie(), None);
    let fetched = redeem(&http, &key, &[("sec-fetch-site", "cross-site")]).await;
    assert_eq!(fetched.status, 403, "{}", fetched.body);
    let unused = harness
        .database()
        .rows("SELECT (used_at IS NULL)::text FROM auth_login_key")
        .await;
    assert_eq!(unused, ["true"]);

    let first = redeem(&http, &key, &[]).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let first_cookie = first.session_cookie().expect("the first cookie");
    let (second_key, _) = issue(
        &harness,
        Who::Admin,
        json!({ "principal": a1, "ttl": 120, "redirect": "/" }),
    )
    .await;
    let second = redeem(&http, &second_key, &[("cookie", &first_cookie)]).await;
    assert_eq!(second.status, 200, "{}", second.body);
    let second_cookie = second.session_cookie().expect("the second cookie");
    assert_ne!(first_cookie, second_cookie);
    let reasons = harness
        .database()
        .rows("SELECT reason FROM auth_session WHERE revoked_at IS NOT NULL")
        .await;
    assert_eq!(reasons, [REASON_REPLACED]);
    let stale = http
        .request("GET", "/api/v1/boot", &[("cookie", &first_cookie)], None)
        .await;
    assert_eq!(stale.status, 401, "{}", stale.body);

    let events: Vec<AuditEvent> = RECORDER
        .events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|event| event.function == "auth.key.redeem")
        .cloned()
        .collect();
    assert_eq!(events.len(), 2, "{events:?}");
    for event in &events {
        assert_eq!(event.params["key"], json!("***"));
        assert!(event.outcome.is_committed(), "{event:?}");
    }
    let recorded = serde_json::to_string(&events).expect("events serialise");
    assert!(!recorded.contains(&key));
    assert!(!recorded.contains(&second_key));
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn the_key_descriptors_match_their_snapshots_and_the_key_is_secret_and_shown_once() {
    let harness = Harness::new().module(&MODULE).boot().await;
    let names = harness.snapshot_descriptors(Level::Guest, snapshots_dir());
    assert_eq!(
        names,
        [
            "auth.address.verify",
            "auth.key.redeem",
            "auth.login",
            "auth.method.offered",
            "auth.passkey.challenge",
            "auth.passkey.verify",
            "auth.password.reset.confirm",
            "auth.password.reset.request",
            "auth.provider.finish",
            "auth.provider.start",
            "auth.totp.verify"
        ]
    );
    let names = harness.snapshot_descriptors(Level::Reseller, snapshots_dir());
    assert!(names.contains(&"auth.key.issue".to_owned()), "{names:?}");
    let registry = harness.registry();
    let issue = registry
        .function("auth.key.issue")
        .expect("auth.key.issue is registered")
        .descriptor();
    let params = serde_json::to_value(&issue.params).expect("a schema");
    assert_eq!(params["properties"]["ttl"]["maximum"], json!(300));
    assert_eq!(params["properties"]["ttl"]["minimum"], json!(1));
    let result = serde_json::to_value(&issue.result).expect("a schema");
    assert_eq!(result["properties"]["key"]["x-keel"]["once"], json!(true));
    assert_eq!(result["properties"]["url"]["x-keel"]["once"], json!(true));
    let redeem = registry
        .function("auth.key.redeem")
        .expect("auth.key.redeem is registered")
        .descriptor();
    let params = serde_json::to_value(&redeem.params).expect("a schema");
    assert_eq!(params["properties"]["key"]["x-keel"]["secret"], json!(true));
    harness.finish().await;
}
