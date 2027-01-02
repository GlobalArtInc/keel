use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel_sdk::chrono::{self, DateTime, Utc};
use keel_sdk::futures::future::join_all;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_system::audit::api::Flush;
use keel_system::auth::api::{Place, Places};
use keel_system::auth::{
    ACCOUNT_INACTIVE, LOCKOUT_THRESHOLD, MODULE as AUTH, SETTING_SHELL_URL, TOTP_STEP_SECONDS,
    decode_totp_secret, totp_code, totp_step,
};
use keel_testkit::{Answer, Harness, Reply, TestHttp, Who, tokio};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

use super::idp::{Idp, SECRET, SUBJECT};

const PASSWORD: &str = "correct-horse";
const START: &str = "auth.provider.start";
const FINISH: &str = "auth.provider.finish";
const FLOW: &str = "auth.error.flow";
const SESSIONS: &str = "SELECT method FROM auth_session WHERE revoked_at IS NULL";

thread_local! {
    static SERVICE: RefCell<String> = const { RefCell::new(String::new()) };
}

static BESIDE: ModuleDef = ModuleDef {
    id: "beside",
    version: "0.0.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: beside,
};

struct Beside {
    base: String,
}

impl Places for Beside {
    fn issuer(&self, kind: &str, _: Option<&str>) -> Option<String> {
        matches!(kind, "google" | "microsoft" | "apple").then(|| self.base.clone())
    }

    fn place(&self, kind: &str) -> Option<Place> {
        matches!(kind, "github" | "facebook").then(|| Place {
            issuer: self.base.clone(),
            authorize: format!("{}/authorize", self.base),
            token: format!("{}/token", self.base),
            user: Some(format!("{}/user", self.base)),
            jwks: Some(format!("{}/keys", self.base)),
        })
    }
}

fn beside(r: &mut Registrar) -> Result<()> {
    let base = SERVICE.with_borrow(Clone::clone);
    r.provide::<dyn Places>(Arc::new(Beside { base }));
    Ok(())
}

struct Bench {
    harness: Harness,
    http: TestHttp,
    idp: Idp,
}

impl Bench {
    async fn new() -> Self {
        let idp = Idp::serve(DateTime::<Utc>::UNIX_EPOCH).await;
        SERVICE.set(idp.url(""));
        let harness = Harness::new()
            .module(&AUTH)
            .module(&keel_system::settings::MODULE)
            .module(&keel_system::audit::MODULE)
            .module(&BESIDE)
            .boot()
            .await;
        idp.at(harness.clock().now());
        let a1 = harness.principal(Who::A1).id;
        let params = json!({ "principal": a1, "password": PASSWORD });
        data(harness.call(Who::Owner, "auth.password.set", params).await);
        let params = json!({ "key": SETTING_SHELL_URL, "value": "https://panel.example" });
        data(harness.call(Who::Admin, "settings.set", params).await);
        let http = harness.http_behind(&["127.0.0.0/8"]).await;
        Self { harness, http, idp }
    }

    async fn admin(&self, func: &str, params: Value) -> Value {
        data(self.harness.call(Who::Admin, func, params).await)
    }

    async fn method(&self, kind: &str, changes: Value) -> String {
        let mut draft = json!({
            "kind": kind,
            "clientId": "client-1",
            "secret": SECRET,
            "audience": "linked",
            "createLogin": false,
            "factor": "ask",
        });
        match kind {
            "oidc" => {
                draft["name"] = json!("Staff");
                draft["issuer"] = json!(self.idp.url(""));
            }
            "gitlab" => draft["issuer"] = json!(self.idp.url("")),
            "microsoft" => draft["tenant"] = json!("contoso.example"),
            "apple" => {
                draft["teamId"] = json!("TEAM000001");
                draft["keyId"] = json!("KEY0000001");
                draft["privateKey"] = json!(private_key());
            }
            _ => {}
        }
        extend(&mut draft, changes);
        let made = self.admin("auth.method.create", draft).await;
        made["id"].as_str().expect("an id").to_owned()
    }

    async fn link(&self, method: &str, who: Who, subject: &str) {
        let principal = self.harness.principal(who).id;
        let (id, issuer) = (Id::generate(), self.idp.url(""));
        let sql = format!(
            "INSERT INTO auth_identity (id, method_id, principal_id, issuer, subject, created_at) \
             VALUES ('{id}', '{method}', '{principal}', '{issuer}', '{subject}', now())"
        );
        let done = self.harness.db().execute_unprepared(&sql).await;
        done.unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn staff(&self) -> String {
        let method = self.method("oidc", json!({})).await;
        self.link(&method, Who::A1, SUBJECT).await;
        method
    }

    async fn post(&self, func: &str, headers: &[(&str, &str)], params: &Value) -> Answer {
        let headers = [&[("content-type", "application/json")], headers].concat();
        let path = format!("/api/v1/call/{func}");
        self.http
            .request("POST", &path, &headers, Some(&params.to_string()))
            .await
    }

    async fn begin_with(&self, client: &str, params: Value) -> Value {
        let headers = [("x-forwarded-for", client)];
        let answer = self.post(START, &headers, &params).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let left = answer.json()["data"].clone();
        let code = self.idp.approve(left["url"].as_str().expect("an address"));
        json!({
            "method": params["method"],
            "state": left["state"],
            "binder": left["binder"],
            "code": code,
        })
    }

    async fn begin_from(&self, client: &str, method: &str) -> Value {
        self.begin_with(client, json!({ "method": method })).await
    }

    async fn begin(&self, method: &str) -> Value {
        self.begin_from("192.0.2.1", method).await
    }

    async fn finish(&self, answer: &Value) -> Answer {
        self.post(FINISH, &[], answer).await
    }

    async fn round(&self, method: &str) -> Answer {
        self.finish(&self.begin(method).await).await
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn reached(&self, path: &str, times: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while self.idp.count(path) < times {
            assert!(tokio::time::Instant::now() < deadline, "{path} stays quiet");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn stop(self) {
        self.harness.finish().await;
    }
}

fn data(reply: Reply) -> Value {
    reply
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("{:?}", reply.error()))
}

fn extend(params: &mut Value, changes: Value) {
    let Value::Object(changes) = changes else {
        panic!("the changes are an object");
    };
    params.as_object_mut().expect("an object").extend(changes);
}

fn with(answer: &Value, changes: Value) -> Value {
    let mut answer = answer.clone();
    extend(&mut answer, changes);
    answer
}

fn private_key() -> String {
    let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let key = EcdsaKeyPair::generate_pkcs8(algorithm, &SystemRandom::new()).expect("a key");
    let body = STANDARD.encode(key.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----")
}

fn entered(answer: &Answer) {
    assert_eq!(answer.status, 200, "{}", answer.body);
    let data = &answer.json()["data"];
    assert_eq!(data["state"], json!("authenticated"), "{}", answer.body);
    assert_eq!(data["principal"]["login"], json!(Who::A1.login()));
    assert!(answer.session_cookie().is_some(), "{}", answer.body);
}

fn unfit(reason: &str) -> String {
    format!("auth.error.provider_answer_{reason}")
}

fn refused(answer: &Answer, status: u16, key: &str) -> Value {
    assert_eq!(answer.status, status, "{}", answer.body);
    let error = answer.json()["error"].clone();
    assert_eq!(error["key"], json!(key), "{}", answer.body);
    assert_eq!(answer.set_cookie(), None, "{}", answer.body);
    error["params"].clone()
}

#[tokio::test]
async fn each_kind_of_service_opens_a_session_that_remembers_the_method_and_ends_with_it() {
    let bench = Bench::new().await;
    for kind in [
        "google",
        "microsoft",
        "gitlab",
        "oidc",
        "facebook",
        "github",
        "apple",
    ] {
        bench.idp.secret((kind != "apple").then_some(SECRET));
        let method = bench.method(kind, json!({})).await;
        let subject = if kind == "github" { "4711" } else { SUBJECT };
        bench.link(&method, Who::A1, subject).await;
        entered(&bench.round(&method).await);
        assert_eq!(bench.rows(SESSIONS).await, [method.as_str()], "{kind}");
        bench
            .admin("auth.method.disable", json!({ "id": method }))
            .await;
        assert!(bench.rows(SESSIONS).await.is_empty(), "{kind}");
        let start = bench.post(START, &[], &json!({ "method": method })).await;
        let error = start.json()["error"]["fields"][0].clone();
        assert_eq!(error["key"], json!("auth.error.method_unknown"), "{kind}");
    }
    bench.stop().await;
}

#[tokio::test]
async fn the_choice_to_be_kept_waits_on_the_server_for_the_answer_of_the_service() {
    let bench = Bench::new().await;
    let staff = bench.staff().await;
    for remember in [true, false] {
        let params = json!({ "method": staff, "remember": remember });
        let answer = bench.begin_with("192.0.2.1", params).await;
        let back = bench.finish(&answer).await;
        entered(&back);
        let set_cookie = back.set_cookie().expect("a Set-Cookie header");
        assert_eq!(set_cookie.contains("; Max-Age="), remember, "{set_cookie}");
    }
    let kept = "SELECT remembered::text FROM auth_session ORDER BY remembered";
    assert_eq!(bench.rows(kept).await, ["false", "true"]);
    bench.stop().await;
}

#[tokio::test]
async fn an_answer_brought_to_another_browser_is_refused_and_burns_the_sign_in() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    for binder in ["", "f0f0"] {
        let answer = bench.begin(&method).await;
        let stolen = with(&answer, json!({ "binder": binder }));
        refused(&bench.finish(&stolen).await, 401, FLOW);
        refused(&bench.finish(&answer).await, 401, FLOW);
    }
    assert_eq!(bench.idp.count("/token"), 0);
    bench.stop().await;
}

#[tokio::test]
async fn an_answer_works_once_whether_the_service_accepted_it_or_not() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    let answer = bench.begin(&method).await;
    entered(&bench.finish(&answer).await);
    refused(&bench.finish(&answer).await, 401, FLOW);
    let answer = bench.begin(&method).await;
    let wrong = with(&answer, json!({ "code": "no-such-code" }));
    let named = refused(
        &bench.finish(&wrong).await,
        403,
        "auth.error.provider_refused",
    );
    assert_eq!(named, json!({ "name": "Staff" }));
    refused(&bench.finish(&answer).await, 401, FLOW);
    assert_eq!(bench.idp.count("/token"), 2);
    bench.stop().await;
}

#[tokio::test]
async fn a_sign_in_begun_with_one_service_takes_no_answer_of_another() {
    let bench = Bench::new().await;
    let (staff, google) = (bench.staff().await, bench.method("google", json!({})).await);
    let answer = bench.begin(&google).await;
    let swapped = with(&answer, json!({ "method": staff }));
    refused(&bench.finish(&swapped).await, 401, FLOW);
    refused(&bench.finish(&answer).await, 401, FLOW);
    let answer = bench.begin(&staff).await;
    let foreign = with(&answer, json!({ "iss": "https://evil.example" }));
    let told = refused(&bench.finish(&foreign).await, 403, &unfit("issuer"));
    assert_eq!(told, json!({ "name": "Staff", "reason": "issuer" }));
    let announces = json!({ "authorization_response_iss_parameter_supported": true });
    bench.idp.document(announces);
    let gitlab = bench.method("gitlab", json!({})).await;
    bench.link(&gitlab, Who::A1, SUBJECT).await;
    let told = refused(&bench.round(&gitlab).await, 403, &unfit("issuer"));
    assert_eq!(told, json!({ "name": "GitLab", "reason": "issuer" }));
    assert_eq!(bench.idp.count("/token"), 0);
    let answer = bench.begin(&gitlab).await;
    let named = with(&answer, json!({ "iss": bench.idp.url("") }));
    entered(&bench.finish(&named).await);
    bench.stop().await;
}

#[tokio::test]
async fn a_method_changed_or_turned_off_meanwhile_lets_nobody_in() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    let answer = bench.begin(&method).await;
    let update = |name: &str, client: &str| {
        json!({
            "id": method,
            "kind": "oidc",
            "name": name,
            "issuer": bench.idp.url(""),
            "clientId": client,
            "audience": "linked",
            "createLogin": false,
            "factor": "ask",
            "links": "keep",
        })
    };
    let renamed = update("Crew", "client-1");
    bench.admin("auth.method.update", renamed).await;
    refused(&bench.finish(&answer).await, 401, FLOW);
    assert_eq!(bench.idp.count("/token"), 0);

    bench.idp.slow("/token", Duration::from_millis(500));
    for (times, func, params) in [
        (1, "auth.method.update", update("Crew", "client-2")),
        (2, "auth.method.disable", json!({ "id": method })),
    ] {
        let answer = bench.begin(&method).await;
        let (late, _) = tokio::join!(bench.finish(&answer), async {
            bench.reached("/token", times).await;
            bench.admin(func, params).await
        });
        refused(&late, 401, FLOW);
        refused(&bench.finish(&answer).await, 401, FLOW);
    }
    assert!(bench.rows(SESSIONS).await.is_empty());
    bench.stop().await;
}

#[tokio::test]
async fn a_token_that_fails_a_check_opens_no_session_and_names_the_check() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    for (claims, reason) in [
        (json!({ "aud": "client-2" }), "audience"),
        (json!({ "nonce": "another" }), "nonce"),
        (json!({}), "signature"),
    ] {
        let answer = bench.begin(&method).await;
        bench.idp.claims(claims);
        if reason == "signature" {
            bench.idp.rotate();
        }
        let told = refused(&bench.finish(&answer).await, 403, &unfit(reason));
        assert_eq!(told, json!({ "name": "Staff", "reason": reason }));
    }
    assert!(bench.rows(SESSIONS).await.is_empty());
    bench.stop().await;
}

#[tokio::test]
async fn an_address_or_a_name_equal_to_a_login_links_nobody() {
    let bench = Bench::new().await;
    let method = bench.method("oidc", json!({})).await;
    bench.link(&method, Who::A1, "somebody-else").await;
    bench.idp.claims(json!({
        "email": Who::A1.login(),
        "email_verified": true,
        "preferred_username": Who::A1.login(),
    }));
    let unknown = "auth.error.identity_unknown";
    let told = refused(&bench.round(&method).await, 403, unknown);
    assert_eq!(told, json!({ "name": "Staff" }));
    bench.stop().await;
}

#[tokio::test]
async fn the_second_factor_of_keel_is_asked_unless_the_one_of_the_service_is_trusted() {
    let bench = Bench::new().await;
    let staff = bench.staff().await;
    let google = bench.method("google", json!({ "factor": "trust" })).await;
    bench.link(&google, Who::A1, SUBJECT).await;
    let harness = &bench.harness;
    let enrolled = data(harness.call(Who::A1, "auth.totp.enroll", json!({})).await);
    let secret = enrolled["secret"].as_str().expect("a secret");
    let secret = decode_totp_secret(secret).expect("base32");
    let code = || totp_code(&secret, totp_step(harness.clock().now())).expect("a code");
    let params = json!({ "code": code() });
    data(harness.call(Who::A1, "auth.totp.confirm", params).await);
    let step = chrono::Duration::seconds(TOTP_STEP_SECONDS);
    harness.clock().advance(step);

    let asked = bench.round(&staff).await;
    assert_eq!(asked.status, 200, "{}", asked.body);
    let told = asked.json()["data"].clone();
    assert_eq!(told["state"], json!("totp"), "{}", asked.body);
    assert_eq!(asked.set_cookie(), None);
    assert!(bench.rows(SESSIONS).await.is_empty());
    let params = json!({ "challenge": told["challenge"], "code": code() });
    entered(&bench.post("auth.totp.verify", &[], &params).await);
    assert_eq!(bench.rows(SESSIONS).await, [staff.as_str()]);
    entered(&bench.round(&google).await);
    let mut methods = bench.rows(SESSIONS).await;
    methods.sort();
    assert_eq!(methods, [staff.as_str(), "google"]);
    bench.stop().await;
}

#[tokio::test]
async fn a_locked_login_and_a_suspended_account_stay_out_and_the_journal_names_the_login() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    let first = bench.begin(&method).await;
    entered(&bench.finish(&first).await);
    let login = Who::A1.login();
    for _ in 0..LOCKOUT_THRESHOLD {
        let params = json!({ "login": login, "password": "not-the-password" });
        let wrong = bench.post("auth.login", &[], &params).await;
        refused(&wrong, 401, "auth.error.credentials");
    }
    let locked = bench.begin(&method).await;
    refused(&bench.finish(&locked).await, 403, "auth.error.locked");
    bench.admin("auth.unlock", json!({ "login": login })).await;
    let account = bench.harness.fixtures().accounts.a1;
    bench
        .admin("keel.account.suspend", json!({ "id": account }))
        .await;
    let late = bench.begin(&method).await;
    refused(&bench.finish(&late).await, 403, ACCOUNT_INACTIVE);
    assert!(bench.rows(SESSIONS).await.is_empty());

    let flush = bench.harness.registry().services().get::<Flush>();
    let flushed = flush.expect("a journal").flush().await;
    flushed.expect("the journal is written");
    let journal = format!(
        "SELECT principal_login || ' ' || coalesce(error_key, 'none') FROM audit_call \
         WHERE function = '{FINISH}' ORDER BY id"
    );
    let named = ["none", "auth.error.locked", ACCOUNT_INACTIVE];
    let named = named.map(|error| format!("{login} {error}"));
    assert_eq!(bench.rows(&journal).await, named);
    let kept = bench
        .rows("SELECT params_redacted::text FROM audit_call")
        .await
        .concat();
    assert!(kept.contains(&method), "{kept}");
    for answer in [&first, &locked, &late] {
        for secret in ["state", "binder", "code"] {
            let value = answer[secret].as_str().expect("a secret");
            assert!(!kept.contains(value), "{secret}: {kept}");
        }
    }
    bench.stop().await;
}

#[tokio::test]
async fn only_a_member_of_the_group_signs_in_through_a_method_with_one() {
    let bench = Bench::new().await;
    let grouped = json!({ "audience": "group", "group": "engineers" });
    let method = bench.method("oidc", grouped).await;
    let outsider = json!({ "groups": ["Engineers", "ops"] });
    bench.idp.claims(outsider);
    let told = refused(&bench.round(&method).await, 403, "auth.error.group");
    assert_eq!(told, json!({ "name": "Staff" }));
    bench.link(&method, Who::A1, SUBJECT).await;
    refused(&bench.round(&method).await, 403, "auth.error.group");
    bench.idp.claims(json!({}));
    let told = refused(&bench.round(&method).await, 403, "auth.error.group_unknown");
    assert_eq!(told, json!({ "name": "Staff" }));
    let member = json!({ "groups": ["ops", "engineers"] });
    bench.idp.user(member.clone());
    entered(&bench.round(&method).await);
    bench.idp.user(json!({}));
    bench.idp.claims(member);
    entered(&bench.round(&method).await);
    bench.stop().await;
}

#[tokio::test]
async fn a_call_from_a_foreign_page_from_the_socket_or_with_a_long_code_leaves_the_sign_in_whole() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    let answer = bench.begin(&method).await;
    let foreign = [("sec-fetch-site", "cross-site")];
    let refusal = bench.post(FINISH, &foreign, &answer).await;
    refused(&refusal, 403, "keel.error.cross_site");
    for (func, params) in [
        (START, json!({ "method": method })),
        (FINISH, answer.clone()),
    ] {
        let reply = bench.harness.call(Who::Admin, func, params).await;
        let error = reply.error().expect("a refusal");
        assert_eq!(error.key, "auth.error.http_only", "{func}");
    }
    let long = with(&answer, json!({ "code": "c".repeat(4097) }));
    let refusal = bench.finish(&long).await;
    assert_eq!(refusal.status, 422, "{}", refusal.body);
    assert_eq!(refusal.json()["error"]["fields"][0]["path"], json!("code"));
    assert_eq!(bench.idp.count("/token"), 0);
    entered(&bench.finish(&answer).await);
    bench.stop().await;
}

#[tokio::test]
async fn the_ninth_exchange_of_a_slow_service_is_put_off_and_works_when_repeated() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    let clients: Vec<String> = (1..=9).map(|n| format!("198.18.{n}.1")).collect();
    let mut answers = Vec::new();
    for client in &clients {
        answers.push(bench.begin_from(client, &method).await);
    }
    let finish = async |at: usize| {
        let headers = [("x-forwarded-for", clients[at].as_str())];
        bench.post(FINISH, &headers, &answers[at]).await
    };
    bench.idp.delay(Duration::from_secs(2));
    let (held, ninth) = tokio::join!(join_all((0..8).map(&finish)), async {
        bench.reached("/token", 8).await;
        finish(8).await
    });
    refused(&ninth, 503, "auth.error.busy");
    held.iter().for_each(entered);
    bench.idp.delay(Duration::ZERO);
    entered(&finish(8).await);
    bench.stop().await;
}

#[tokio::test]
async fn keys_that_are_slow_to_come_hold_up_no_start_and_are_read_again_at_the_answer() {
    let bench = Bench::new().await;
    let method = bench.staff().await;
    bench.idp.slow("/keys", Duration::from_secs(20));
    let answer = bench.begin(&method).await;
    assert_eq!(bench.idp.count("/keys"), 1);
    bench.idp.slow("/keys", Duration::ZERO);
    entered(&bench.finish(&answer).await);
    assert_eq!(bench.idp.count("/keys"), 2);
    bench.stop().await;
}

#[tokio::test]
async fn a_service_that_drags_is_given_up_before_the_kernel_gives_up_on_the_call() {
    let bench = Bench::new().await;
    let grouped = json!({ "audience": "group", "group": "engineers" });
    let method = bench.method("oidc", grouped).await;
    let answer = bench.begin(&method).await;
    bench.idp.delay(Duration::from_millis(2600));
    let unreachable = "auth.error.provider_unreachable";
    let told = refused(&bench.finish(&answer).await, 503, unreachable);
    assert_eq!(told, json!({ "name": "Staff" }));
    assert_eq!(bench.idp.count("/userinfo"), 1);
    refused(&bench.finish(&answer).await, 401, FLOW);
    bench.stop().await;
}
