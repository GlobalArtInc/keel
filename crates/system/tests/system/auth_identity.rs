use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keel_sdk::chrono::{self, DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use keel_sdk::serde_json;
use keel_sdk::system::{AuditEvent, AuditSink, Client, SecretCipher};
use keel_system::auth::api::token_hash;
use keel_system::auth::{
    ADDRESS_SET, LOCKOUT_THRESHOLD, MODULE as AUTH, RESET_CONFIRM, RESET_PREFIX,
    SETTING_RATE_GUEST_PER_MINUTE, SETTING_SHELL_URL, TOTP_STEP_SECONDS, decode_totp_secret,
    totp_code, totp_step,
};
use keel_system::notify::CHANNEL_SET;
use keel_testkit::{Answer, CallOptions, Harness, TestHttp, Who, tokio};

use super::idp::{DISCOVERY, Idp, SECRET, SUBJECT};
use super::notify_mail::wait_until;

const PASSWORD: &str = "correct-horse";
const RENEWED: &str = "battery-staple-renewed";
const SHELL: &str = "https://panel.example";
const LABEL: &str = "octocat@example.org";

const OVERVIEW: &str = "auth.identity.overview";
const LINK: &str = "auth.identity.link";
const CONFIRM: &str = "auth.identity.confirm";
const UNLINK: &str = "auth.identity.unlink";
const START: &str = "auth.provider.start";
const FINISH: &str = "auth.provider.finish";
const PASSWORD_SET: &str = "auth.password.set";

const FLOW: &str = "auth.error.flow";
const OWN_SESSION: &str = "auth.error.own_session";
const PASSWORD_ABSENT: &str = "auth.error.password_absent";
const IDENTITY_LINKED: &str = "auth.error.identity_linked";

const LINKS: &str = "SELECT method_id || ' ' || subject FROM auth_identity ORDER BY 1";
const KEYS: &str = "SELECT credential_id FROM auth_passkey ORDER BY 1";
const SESSIONS: &str = "SELECT method FROM auth_session WHERE revoked_at IS NULL ORDER BY 1";
const TOKENS: &str = "SELECT method FROM auth_token WHERE revoked_at IS NULL ORDER BY 1";

type Credential<'a> = Option<(&'a str, &'a str)>;

#[derive(Default)]
struct Notices(Mutex<Vec<bool>>);

impl Notices {
    fn seen(&self) -> Vec<bool> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl AuditSink for Notices {
    fn record(&self, event: AuditEvent) {
        if event.function == "notify.send_to" {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.outcome.is_committed());
        }
    }
}

static NOTICES: LazyLock<Arc<Notices>> = LazyLock::new(Arc::default);

static WATCH: ModuleDef = ModuleDef {
    id: "noticewatch",
    version: "0.1.0",
    sdk: VERSION,
    requires: &[],
    migrations: None,
    init: |r| {
        r.provide::<dyn AuditSink>(NOTICES.clone());
        Ok(())
    },
};

struct Stand {
    harness: Harness,
    http: TestHttp,
    idp: Idp,
}

impl Stand {
    async fn new() -> Self {
        Self::beside(&[]).await
    }

    async fn beside(extra: &[&'static ModuleDef]) -> Self {
        let idp = Idp::serve(DateTime::<Utc>::UNIX_EPOCH).await;
        let harness = Harness::new()
            .module(&AUTH)
            .module(&keel_system::settings::MODULE)
            .module(&keel_system::cron::MODULE)
            .module(&keel_system::notify::MODULE);
        let harness = extra
            .iter()
            .fold(harness, |harness, module| harness.module(module))
            .boot()
            .await;
        idp.at(harness.clock().now());
        idp.claims(json!({ "email": LABEL }));
        let http = harness.http().await;
        let stand = Self { harness, http, idp };
        for (key, value) in [
            (SETTING_SHELL_URL, json!(SHELL)),
            (SETTING_RATE_GUEST_PER_MINUTE, json!(1000)),
        ] {
            let params = json!({ "key": key, "value": value });
            stand.by(Who::Admin, "settings.set", params).await;
        }
        stand.password(Who::A1).await;
        stand
    }

    fn id(&self, who: Who) -> Id {
        self.harness.principal(who).id
    }

    async fn by(&self, who: Who, func: &str, params: Value) -> Value {
        let reply = self.harness.call(who, func, params).await;
        reply
            .data()
            .cloned()
            .unwrap_or_else(|| panic!("{func} by {who}: {:?}", reply.error()))
    }

    async fn password(&self, who: Who) {
        let params = json!({ "principal": self.id(who), "password": PASSWORD });
        self.by(Who::Owner, PASSWORD_SET, params).await;
    }

    async fn mail(&self) {
        let channel = json!({
            "kind": "email",
            "name": "mail",
            "enabled": true,
            "email": {
                "host": "127.0.0.1",
                "port": 9,
                "security": "none",
                "from": "keel@example.org",
                "to": "ops@example.org"
            }
        });
        self.by(Who::Admin, CHANNEL_SET, channel).await;
    }

    async fn gitlab(&self) -> String {
        let draft = json!({
            "kind": "gitlab",
            "issuer": self.idp.url(""),
            "clientId": "client-1",
            "secret": SECRET,
        });
        self.method(draft).await
    }

    async fn staff(&self, changes: Value) -> String {
        let mut draft = json!({
            "kind": "oidc",
            "name": "Staff",
            "issuer": self.idp.url(""),
            "clientId": "client-1",
            "secret": SECRET,
        });
        let changes = changes.as_object().cloned().expect("an object");
        draft.as_object_mut().expect("an object").extend(changes);
        self.method(draft).await
    }

    async fn method(&self, draft: Value) -> String {
        let made = self.by(Who::Admin, "auth.method.create", draft).await;
        made["id"].as_str().expect("an id").to_owned()
    }

    async fn execute(&self, sql: &str) {
        let done = self.harness.db().execute_unprepared(sql).await;
        done.unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn identity(&self, method: &str, who: Who, subject: &str) -> Id {
        let id = Id::generate();
        self.execute(&self.linking(id, method, who, subject)).await;
        id
    }

    fn linking(&self, id: Id, method: &str, who: Who, subject: &str) -> String {
        let (principal, issuer) = (self.id(who), self.idp.url(""));
        format!(
            "INSERT INTO auth_identity (id, method_id, principal_id, issuer, subject, created_at) \
             VALUES ('{id}', '{method}', '{principal}', '{issuer}', '{subject}', now())"
        )
    }

    async fn holding(&self, lock: &str) -> DatabaseTransaction {
        let held = self.harness.db().begin().await.expect("a transaction");
        let a1 = self.id(Who::A1);
        let password = format!("SELECT 1 FROM auth_password WHERE principal_id = '{a1}' {lock}");
        held.execute_unprepared(&password).await.expect("the lock");
        held
    }

    async fn until_waiting(&self) {
        let waiting = "SELECT 'waiting' FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        wait_until("a call waits for the lock", || async {
            !self.rows(waiting).await.is_empty()
        })
        .await;
    }

    async fn passkey(&self, who: Who, name: &str, host: &str) {
        let principal = self.id(who);
        self.execute(&format!(
            "INSERT INTO auth_passkey (id, principal_id, credential_id, algorithm, public_key, \
             sign_count, backup_eligible, rp_id, name, created_at) VALUES \
             ('{name}', '{principal}', '{name}', 'ES256', 'k', 0, false, '{host}', '{name}', \
             '2026-02-01Z')"
        ))
        .await;
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn post(&self, func: &str, credential: Credential<'_>, params: Value) -> Answer {
        let mut headers = vec![("content-type", "application/json")];
        headers.extend(credential);
        let path = format!("/api/v1/call/{func}");
        self.http
            .request("POST", &path, &headers, Some(&params.to_string()))
            .await
    }

    async fn login(&self, who: Who) -> String {
        let params = json!({ "login": who.login(), "password": PASSWORD });
        cookie_of(&self.post("auth.login", None, params).await)
    }

    async fn overview(&self, credential: Credential<'_>) -> Value {
        let path = format!("/api/v1/call/{OVERVIEW}");
        let headers: Vec<(&str, &str)> = credential.into_iter().collect();
        data(&self.http.request("GET", &path, &headers, None).await)
    }

    fn approved(&self, method: &str, left: &Value) -> Value {
        let code = self.idp.approve(left["url"].as_str().expect("an address"));
        json!({ "method": method, "state": left["state"], "binder": left["binder"], "code": code })
    }

    async fn left(&self, cookie: &str, method: &str) -> Value {
        let params = json!({ "method": method, "current": PASSWORD });
        let left = data(&self.post(LINK, Some(("cookie", cookie)), params).await);
        self.approved(method, &left)
    }

    async fn confirm(&self, cookie: &str, answer: &Value) -> Answer {
        self.post(CONFIRM, Some(("cookie", cookie)), answer.clone())
            .await
    }

    async fn enter(&self, method: &str) -> Answer {
        let started = data(&self.post(START, None, json!({ "method": method })).await);
        self.post(FINISH, None, self.approved(method, &started))
            .await
    }

    async fn take_back(&self, func: &str) {
        let (a1, token) = (self.id(Who::A1), format!("{RESET_PREFIX}0"));
        let (hash, expires) = (token_hash(&token), self.harness.clock().now());
        let expires = expires + chrono::Duration::hours(1);
        self.execute(&format!(
            "INSERT INTO auth_mail_token (token_hash, purpose, principal_id, expires_at, \
             created_at) VALUES ('{hash}', 'reset', '{a1}', '{expires}', now()) \
             ON CONFLICT (token_hash) DO UPDATE SET used_at = NULL"
        ))
        .await;
        let (who, params) = match func {
            RESET_CONFIRM => (Who::Guest, json!({ "token": token, "password": PASSWORD })),
            UNLINK => (Who::Admin, json!({ "principal": a1 })),
            _ => (Who::Admin, json!({ "principal": a1, "password": PASSWORD })),
        };
        self.by(who, func, params).await;
    }

    async fn stop(self) {
        self.harness.finish().await;
    }
}

fn data(answer: &Answer) -> Value {
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.json()["data"].clone()
}

fn cookie_of(answer: &Answer) -> String {
    answer
        .session_cookie()
        .unwrap_or_else(|| panic!("no session: {}", answer.body))
}

fn refused(answer: &Answer, status: u16, key: &str) -> Value {
    assert_eq!(answer.status, status, "{}", answer.body);
    let error = answer.json()["error"].clone();
    let field = &error["fields"][0];
    let told = if field.is_null() { &error } else { field };
    assert_eq!(told["key"], json!(key), "{}", answer.body);
    told["params"].clone()
}

#[tokio::test]
async fn a_linked_service_signs_in_until_it_is_unlinked_and_what_it_opened_ends_with_it() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let own = stand.login(Who::A1).await;
    let answer = stand.left(&own, &gitlab).await;
    let linked = data(&stand.confirm(&own, &answer).await);
    assert_eq!(
        linked,
        json!({ "method": "gitlab", "name": "GitLab", "label": LABEL })
    );
    let overview = stand.overview(Some(("cookie", &own))).await;
    let identity = &overview["methods"][0]["identity"];
    assert_eq!(identity["label"], json!(LABEL), "{overview}");

    let first = cookie_of(&stand.enter(&gitlab).await);
    let second = cookie_of(&stand.enter(&gitlab).await);
    let session = Some(("cookie", second.as_str()));
    let minted = stand
        .post("auth.token.create", session, json!({ "name": "a token" }))
        .await;
    assert_eq!(minted.status, 200, "{}", minted.body);
    assert_eq!(stand.rows(SESSIONS).await, ["gitlab", "gitlab", "password"]);
    let foreign = stand
        .identity(&stand.staff(json!({})).await, Who::A2, "another")
        .await;
    let session = Some(("cookie", first.as_str()));
    let missed = stand.post(UNLINK, session, json!({ "id": foreign })).await;
    refused(&missed, 404, "keel.error.not_found");
    let unlinked = stand
        .post(UNLINK, session, json!({ "id": identity["id"] }))
        .await;
    assert_eq!(data(&unlinked), json!({ "removed": 1 }));
    assert_eq!(stand.rows(SESSIONS).await, ["gitlab", "password"]);
    assert!(stand.rows(TOKENS).await.is_empty());
    stand.overview(session).await;
    let told = refused(
        &stand.enter(&gitlab).await,
        403,
        "auth.error.identity_unknown",
    );
    assert_eq!(told, json!({ "name": "GitLab" }));
    stand.stop().await;
}

#[tokio::test]
async fn a_link_begins_only_with_the_password_and_the_code_of_the_person() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let cookie = stand.login(Who::A1).await;
    let session = Some(("cookie", cookie.as_str()));
    let link = async |changes: Value| {
        let mut params = json!({ "method": gitlab });
        let changes = changes.as_object().cloned().expect("an object");
        params.as_object_mut().expect("an object").extend(changes);
        stand.post(LINK, session, params).await
    };
    let bare = link(json!({})).await;
    refused(&bare, 422, "auth.error.current_required");
    let wrong = link(json!({ "current": RENEWED })).await;
    refused(&wrong, 401, "auth.error.credentials");
    let elsewhere = link(json!({ "current": PASSWORD, "method": "github" })).await;
    refused(&elsewhere, 422, "auth.error.method_unknown");

    let enrolled = stand.by(Who::A1, "auth.totp.enroll", json!({})).await;
    let secret = enrolled["secret"].as_str().expect("a secret");
    let secret = decode_totp_secret(secret).expect("a base32 secret");
    let clock = stand.harness.clock();
    let code = || totp_code(&secret, totp_step(clock.now())).expect("a code");
    let params = json!({ "code": code() });
    stand.by(Who::A1, "auth.totp.confirm", params).await;
    clock.advance(chrono::Duration::seconds(TOTP_STEP_SECONDS));
    let codeless = link(json!({ "current": PASSWORD })).await;
    refused(&codeless, 422, "auth.error.code_required");
    let miscoded = link(json!({ "current": PASSWORD, "code": "000000" })).await;
    refused(&miscoded, 422, "auth.error.code");
    let left = data(&link(json!({ "current": PASSWORD, "code": code() })).await);
    let address = left["url"].as_str().expect("an address");
    assert!(address.contains("prompt=login"), "{address}");

    stand
        .by(
            Who::Admin,
            "auth.unlock",
            json!({ "login": Who::A1.login() }),
        )
        .await;
    for _ in 0..LOCKOUT_THRESHOLD {
        let params = json!({ "value": "a1@example.org", "current": RENEWED });
        let wrong = stand.post(ADDRESS_SET, session, params).await;
        refused(&wrong, 401, "auth.error.credentials");
    }
    let locked = link(json!({ "current": PASSWORD, "code": code() })).await;
    refused(&locked, 403, "auth.error.locked");
    stand.stop().await;
}

#[tokio::test]
async fn a_service_that_cannot_be_read_ahead_takes_no_link() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let cookie = stand.login(Who::A1).await;
    stand.idp.reply(DISCOVERY, 503, json!({}));
    let params = json!({ "method": gitlab, "current": PASSWORD });
    let session = Some(("cookie", cookie.as_str()));
    let answer = stand.post(LINK, session, params).await;
    let told = refused(&answer, 503, "auth.error.provider_unreachable");
    assert_eq!(told, json!({ "name": "GitLab" }));
    assert_eq!(stand.idp.count(DISCOVERY), 2);
    stand.stop().await;
}

#[tokio::test]
async fn only_a_session_of_the_persons_own_changes_the_ways_and_any_other_reads_them() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    stand.password(Who::Reseller).await;
    let a1 = stand.id(Who::A1);
    let identity = stand.identity(&gitlab, Who::A1, SUBJECT).await;

    let own = stand.login(Who::A1).await;
    let session = Some(("cookie", own.as_str()));
    let params = json!({ "name": "a token" });
    let minted = data(&stand.post("auth.token.create", session, params).await);
    let token = format!("Bearer {}", minted["token"].as_str().expect("a token"));
    let params = json!({ "principal": a1, "ttl": 60, "redirect": "/" });
    let issued = stand.by(Who::Reseller, "auth.key.issue", params).await;
    let params = json!({ "key": issued["key"] });
    let by_key = cookie_of(&stand.post("auth.key.redeem", None, params).await);
    let su = stand.login(Who::Reseller).await;
    let params = json!({ "principal": a1 });
    data(&stand.post("auth.su", Some(("cookie", &su)), params).await);

    let requests = [
        (LINK, json!({ "method": gitlab, "current": PASSWORD })),
        (
            CONFIRM,
            json!({ "method": gitlab, "state": "s", "binder": "b", "code": "c" }),
        ),
        (UNLINK, json!({ "id": identity })),
    ];
    for credential in [
        ("authorization", token.as_str()),
        ("cookie", &by_key),
        ("cookie", &su),
    ] {
        for (func, params) in &requests {
            let answer = stand.post(func, Some(credential), params.clone()).await;
            refused(&answer, 403, OWN_SESSION);
        }
        let overview = stand.overview(Some(credential)).await;
        assert_eq!(overview["editable"], json!(false), "{overview}");
        assert_eq!(overview["methods"][0]["identity"]["id"], json!(identity));
    }

    let (_, secret) = own.split_once('=').expect("a cookie");
    let id_hash = token_hash(secret);
    let through = async |func: &str, params: Value| {
        let client = Client {
            ip: None,
            user_agent: None,
            session: Some(id_hash.clone()),
            ..Client::default()
        };
        let options = CallOptions {
            client: Some(client),
            ..CallOptions::default()
        };
        let caller = stand.harness.principal(Who::A1);
        stand.harness.call_with(caller, func, params, options).await
    };
    let overview = through(OVERVIEW, json!({})).await;
    assert_eq!(overview.data().expect("a view")["editable"], json!(true));
    stand
        .execute(&format!(
            "UPDATE auth_session SET link_principal_id = principal_id WHERE id_hash = '{id_hash}'"
        ))
        .await;
    for (func, params) in &requests {
        let reply = through(func, params.clone()).await;
        assert_eq!(reply.error().expect("refused").key, OWN_SESSION, "{func}");
    }
    let overview = through(OVERVIEW, json!({})).await;
    assert_eq!(overview.data().expect("a view")["editable"], json!(false));
    assert_eq!(stand.rows(LINKS).await, [format!("gitlab {SUBJECT}")]);
    stand.stop().await;
}

#[tokio::test]
async fn an_answer_links_only_in_the_session_that_began_the_link_and_only_once() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    stand.password(Who::A2).await;
    let own = stand.login(Who::A1).await;
    let another = stand.login(Who::A1).await;
    let neighbour = stand.login(Who::A2).await;
    for cookie in [&another, &neighbour] {
        let answer = stand.left(&own, &gitlab).await;
        refused(&stand.confirm(cookie, &answer).await, 401, FLOW);
        refused(&stand.confirm(&own, &answer).await, 401, FLOW);
    }
    let started = stand.post(START, None, json!({ "method": gitlab })).await;
    let sign_in = stand.approved(&gitlab, &data(&started));
    refused(&stand.confirm(&own, &sign_in).await, 401, FLOW);
    let answer = stand.left(&own, &gitlab).await;
    let entered = stand
        .post(FINISH, Some(("cookie", &own)), answer.clone())
        .await;
    refused(&entered, 401, FLOW);
    refused(&stand.confirm(&own, &answer).await, 401, FLOW);
    assert_eq!(stand.idp.count("/token"), 0);

    let answer = stand.left(&own, &gitlab).await;
    data(&stand.confirm(&own, &answer).await);
    refused(&stand.confirm(&own, &answer).await, 401, FLOW);
    assert_eq!(stand.rows(LINKS).await, [format!("gitlab {SUBJECT}")]);
    stand.stop().await;
}

#[tokio::test]
async fn a_password_changed_or_a_method_turned_off_meanwhile_links_nothing() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let own = stand.login(Who::A1).await;
    let answer = stand.left(&own, &gitlab).await;
    let off = json!({ "id": gitlab });
    stand.by(Who::Admin, "auth.method.disable", off).await;
    refused(&stand.confirm(&own, &answer).await, 401, FLOW);
    let on = json!({ "id": gitlab });
    stand.by(Who::Admin, "auth.method.enable", on).await;

    let answer = stand.left(&own, &gitlab).await;
    let params = json!({ "current": PASSWORD, "password": RENEWED });
    let session = Some(("cookie", own.as_str()));
    data(&stand.post(PASSWORD_SET, session, params).await);
    refused(&stand.confirm(&own, &answer).await, 401, FLOW);
    assert_eq!(stand.idp.count("/token"), 1);
    assert!(stand.rows(LINKS).await.is_empty());
    stand.stop().await;
}

#[tokio::test]
async fn a_person_of_a_service_belongs_to_one_login_and_a_login_to_one_person() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    stand.password(Who::A2).await;
    let own = stand.login(Who::A1).await;
    let (first, again) = (
        stand.left(&own, &gitlab).await,
        stand.left(&own, &gitlab).await,
    );
    let other = stand.left(&own, &gitlab).await;
    data(&stand.confirm(&own, &first).await);
    refused(&stand.confirm(&own, &again).await, 409, IDENTITY_LINKED);
    stand
        .idp
        .claims(json!({ "sub": "person-2", "email": LABEL }));
    refused(&stand.confirm(&own, &other).await, 409, IDENTITY_LINKED);
    stand.idp.claims(json!({}));
    let params = json!({ "method": gitlab, "current": PASSWORD });
    let session = Some(("cookie", own.as_str()));
    let told = refused(
        &stand.post(LINK, session, params).await,
        409,
        IDENTITY_LINKED,
    );
    assert_eq!(told, json!({ "name": "GitLab" }));

    let neighbour = stand.login(Who::A2).await;
    let answer = stand.left(&neighbour, &gitlab).await;
    let taken = stand.confirm(&neighbour, &answer).await;
    let told = refused(&taken, 409, "auth.error.identity_taken");
    assert_eq!(told, json!({ "name": "GitLab" }));
    assert_eq!(stand.rows(LINKS).await, [format!("gitlab {SUBJECT}")]);
    stand.stop().await;
}

#[tokio::test]
async fn a_person_outside_the_group_of_a_method_is_not_linked_to_it() {
    let stand = Stand::new().await;
    let grouped = json!({ "audience": "group", "group": "engineers" });
    let staff = stand.staff(grouped).await;
    let own = stand.login(Who::A1).await;
    for (claims, key) in [
        (json!({ "groups": ["ops"] }), "auth.error.group"),
        (json!({}), "auth.error.group_unknown"),
    ] {
        stand.idp.claims(claims);
        let answer = stand.left(&own, &staff).await;
        let told = refused(&stand.confirm(&own, &answer).await, 403, key);
        assert_eq!(told, json!({ "name": "Staff" }));
    }
    assert!(stand.rows(LINKS).await.is_empty());
    stand.idp.claims(json!({ "groups": ["engineers"] }));
    let answer = stand.left(&own, &staff).await;
    let linked = data(&stand.confirm(&own, &answer).await);
    assert_eq!(linked, json!({ "method": staff, "name": "Staff" }));
    stand.stop().await;
}

#[tokio::test]
async fn a_way_unlinked_from_within_leaves_no_session_or_token_once_the_login_is_taken_back() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    for func in [UNLINK, RESET_CONFIRM, PASSWORD_SET] {
        let identity = stand.identity(&gitlab, Who::A1, SUBJECT).await;
        let entered = cookie_of(&stand.enter(&gitlab).await);
        let session = Some(("cookie", entered.as_str()));
        let unlinked = stand.post(UNLINK, session, json!({ "id": identity })).await;
        assert_eq!(data(&unlinked), json!({ "removed": 1 }));
        let named = json!({ "name": "a token" });
        data(&stand.post("auth.token.create", session, named).await);
        assert_eq!(stand.rows(SESSIONS).await, ["gitlab"], "{func}");
        assert_eq!(stand.rows(TOKENS).await, ["gitlab"], "{func}");

        stand.take_back(func).await;
        assert!(stand.rows(SESSIONS).await.is_empty(), "{func}");
        assert!(stand.rows(TOKENS).await.is_empty(), "{func}");
    }
    stand.stop().await;
}

#[tokio::test]
async fn a_link_racing_the_login_being_taken_back_is_removed_or_refused() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let held = stand.holding("FOR SHARE").await;
    let linking = stand.linking(Id::generate(), &gitlab, Who::A1, SUBJECT);
    held.execute_unprepared(&linking).await.expect("a link");
    tokio::join!(stand.take_back(UNLINK), async {
        stand.until_waiting().await;
        held.commit().await.expect("the link is written");
    });
    assert!(stand.rows(LINKS).await.is_empty());

    let own = stand.login(Who::A1).await;
    let answer = stand.left(&own, &gitlab).await;
    let held = stand.holding("FOR UPDATE").await;
    let (late, ()) = tokio::join!(stand.confirm(&own, &answer), async {
        stand.until_waiting().await;
        let ending = "UPDATE auth_session SET revoked_at = now()";
        held.execute_unprepared(ending).await.expect("the end");
        held.commit().await.expect("the sessions are ended");
    });
    refused(&late, 403, OWN_SESSION);
    assert!(stand.rows(LINKS).await.is_empty());
    stand.stop().await;
}

#[tokio::test]
async fn a_link_is_told_to_the_last_confirmed_address() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    stand.mail().await;
    let params = json!({ "principal": stand.id(Who::A1), "value": "a1@example.org" });
    stand.by(Who::Admin, ADDRESS_SET, params).await;
    let params = json!({ "value": "stolen@example.org", "current": PASSWORD });
    stand.by(Who::A1, ADDRESS_SET, params).await;
    let own = stand.login(Who::A1).await;
    let answer = stand.left(&own, &gitlab).await;
    data(&stand.confirm(&own, &answer).await);

    let letters = "SELECT address FROM notify_direct WHERE template = 'auth.identity.linked'";
    wait_until("the letter is queued", || async {
        stand.rows(letters).await == ["a1@example.org"]
    })
    .await;
    let sealed = "SELECT params_sealed FROM notify_direct WHERE template = 'auth.identity.linked'";
    let sealed = stand.rows(sealed).await;
    let services = stand.harness.registry().services();
    let cipher = services.get::<dyn SecretCipher>().expect("a cipher");
    let opened = cipher.open(&sealed[0]).expect("the letter opens");
    let params: Value = serde_json::from_slice(&opened).expect("json");
    let at = stand.harness.clock().now().format("%Y-%m-%d %H:%M UTC");
    assert_eq!(
        params,
        json!({
            "what": format!("GitLab ({LABEL})"),
            "at": at.to_string(),
            "ip": "127.0.0.1",
            "link": format!("{SHELL}/f/auth.totp.enroll")
        })
    );
    stand.stop().await;
}

#[tokio::test]
async fn a_link_of_a_login_without_a_confirmed_address_asks_for_no_letter() {
    let stand = Stand::beside(&[&WATCH]).await;
    stand.mail().await;
    let (gitlab, staff) = (stand.gitlab().await, stand.staff(json!({})).await);
    let own = stand.login(Who::A1).await;
    let answer = stand.left(&own, &gitlab).await;
    data(&stand.confirm(&own, &answer).await);
    let params = json!({ "principal": stand.id(Who::A1), "value": "a1@example.org" });
    stand.by(Who::Admin, ADDRESS_SET, params).await;
    let answer = stand.left(&own, &staff).await;
    data(&stand.confirm(&own, &answer).await);
    wait_until("the letter of the second link is queued", || async {
        NOTICES.seen().contains(&true)
    })
    .await;
    assert_eq!(NOTICES.seen(), [true]);
    let letters = "SELECT template || ' ' || address FROM notify_direct";
    let told = stand.rows(letters).await;
    assert_eq!(told, ["auth.identity.linked a1@example.org"]);
    assert_eq!(stand.rows(LINKS).await.len(), 2);
    stand.stop().await;
}

#[tokio::test]
async fn the_only_way_into_a_login_is_not_taken_away() {
    let stand = Stand::new().await;
    let (gitlab, staff) = (stand.gitlab().await, stand.staff(json!({})).await);
    let identity = stand.identity(&gitlab, Who::A2, SUBJECT).await;
    let cookie = cookie_of(&stand.enter(&gitlab).await);
    let session = Some(("cookie", cookie.as_str()));
    let own = stand.post(UNLINK, session, json!({ "id": identity })).await;
    refused(&own, 409, PASSWORD_ABSENT);
    let params = json!({ "method": staff, "current": PASSWORD });
    let link = stand.post(LINK, session, params).await;
    refused(&link, 409, PASSWORD_ABSENT);
    let params = json!({ "principal": stand.id(Who::A2) });
    let forced = stand.harness.call(Who::Admin, UNLINK, params).await;
    let error = forced.error().expect("refused");
    assert_eq!(error.key, "auth.error.method_only_way");
    assert_eq!(error.params["count"], json!(1));
    assert_eq!(stand.rows(LINKS).await, [format!("gitlab {SUBJECT}")]);
    stand.stop().await;
}

#[tokio::test]
async fn a_password_replaced_from_outside_removes_every_way_and_the_first_one_none() {
    let stand = Stand::new().await;
    let gitlab = stand.gitlab().await;
    let linked = [format!("gitlab {SUBJECT}")];
    for func in [RESET_CONFIRM, PASSWORD_SET] {
        stand.identity(&gitlab, Who::A1, SUBJECT).await;
        stand.passkey(Who::A1, "phone", "panel.example").await;
        let own = json!({ "current": PASSWORD, "password": PASSWORD });
        stand.by(Who::A1, PASSWORD_SET, own).await;
        assert_eq!(stand.rows(LINKS).await, linked, "{func}");
        assert_eq!(stand.rows(KEYS).await, ["phone"], "{func}");

        stand.take_back(func).await;
        assert!(stand.rows(LINKS).await.is_empty(), "{func}");
        assert!(stand.rows(KEYS).await.is_empty(), "{func}");
    }

    stand.identity(&gitlab, Who::A2, SUBJECT).await;
    stand.password(Who::A2).await;
    assert_eq!(stand.rows(LINKS).await, linked);
    stand.stop().await;
}

#[tokio::test]
async fn an_administrator_takes_every_way_of_a_login_below_but_links_nobody_else() {
    let stand = Stand::new().await;
    let (gitlab, staff) = (stand.gitlab().await, stand.staff(json!({})).await);
    let a1 = stand.id(Who::A1);
    stand.identity(&gitlab, Who::A1, SUBJECT).await;
    let identity = stand.identity(&staff, Who::A1, SUBJECT).await;
    stand.passkey(Who::A1, "phone", "panel.example").await;
    stand.login(Who::A1).await;
    cookie_of(&stand.enter(&gitlab).await);
    cookie_of(&stand.enter(&staff).await);
    let account = stand.harness.principal(Who::A1).account_id;
    let end = stand.harness.clock().now() + chrono::Duration::hours(1);
    stand
        .execute(&format!(
            "INSERT INTO auth_session (id_hash, principal_id, account_id, method, kind, \
             created_at, idle_until, absolute_until) VALUES ('by-key', '{a1}', '{account}', \
             'passkey', 'session', now(), '{end}', '{end}')"
        ))
        .await;
    for (who, params, key) in [
        (
            Who::A1,
            json!({ "principal": a1 }),
            "keel.error.forbidden_field",
        ),
        (
            Who::Reseller,
            json!({ "principal": a1 }),
            "keel.error.forbidden_field",
        ),
        (
            Who::Admin,
            json!({ "principal": stand.id(Who::Admin) }),
            "auth.error.not_below",
        ),
        (Who::Admin, json!({}), "keel.error.validation"),
        (
            Who::Admin,
            json!({ "principal": a1, "id": identity }),
            "keel.error.validation",
        ),
    ] {
        let reply = stand.harness.call(who, UNLINK, params).await;
        assert_eq!(reply.error().expect("refused").key, key, "{who}");
    }
    assert_eq!(stand.rows(LINKS).await.len(), 2);

    let removed = stand
        .by(Who::Admin, UNLINK, json!({ "principal": a1 }))
        .await;
    assert_eq!(removed, json!({ "removed": 3 }));
    assert!(stand.rows(LINKS).await.is_empty());
    assert!(stand.rows(KEYS).await.is_empty());
    assert_eq!(stand.rows(SESSIONS).await, ["password"]);
    for func in [LINK, CONFIRM] {
        let function = stand.harness.registry().function(func).expect("a function");
        let params = serde_json::to_value(&function.descriptor().params).expect("a schema");
        assert!(params["properties"]["method"].is_object(), "{func}");
        assert!(params["properties"]["principal"].is_null(), "{func}");
    }
    stand.stop().await;
}

#[tokio::test]
async fn the_overview_shows_only_ones_own_ways_and_what_can_still_be_linked() {
    let stand = Stand::new().await;
    let named = |name: &str, factor: &str| json!({ "name": name, "factor": factor });
    let staff = stand.staff(named("Staff", "trust")).await;
    stand.harness.clock().advance(chrono::Duration::seconds(1));
    let lab = stand.staff(named("Lab", "ask")).await;
    let gitlab = stand.gitlab().await;
    stand
        .execute(
            "INSERT INTO auth_method (id, kind, enabled, client_id, created_at, updated_at) VALUES \
             ('github', 'github', false, 'client-1', now(), now()), \
             ('facebook', 'facebook', false, 'client-1', now(), now()), \
             ('google', 'google', true, 'client-1', now(), now())",
        )
        .await;
    let on = json!({ "id": "passkey" });
    stand.by(Who::Admin, "auth.method.enable", on).await;
    let github = stand.identity("github", Who::A1, "4711").await;
    let linked = stand.identity(&staff, Who::A1, SUBJECT).await;
    stand.identity(&gitlab, Who::A2, SUBJECT).await;
    stand
        .execute(
            "UPDATE auth_identity SET created_at = '2026-03-01Z', \
             label = CASE method_id WHEN 'github' THEN 'octocat' END; \
             UPDATE auth_password SET updated_at = '2026-01-01Z'",
        )
        .await;
    stand.passkey(Who::A1, "laptop", "old.example").await;
    stand.passkey(Who::A1, "phone", "panel.example").await;
    stand.passkey(Who::A2, "tablet", "panel.example").await;

    let row = |id: &str, kind: &str, name: &str, enabled: bool, trusted: bool| json!({ "id": id, "kind": kind, "name": name, "enabled": enabled, "trusted": trusted });
    let mut hub = row("github", "github", "GitHub", false, false);
    let since = "2026-03-01T00:00:00Z";
    hub["identity"] = json!({ "id": github, "label": "octocat", "createdAt": since });
    let mut crew = row(&staff, "oidc", "Staff", true, true);
    crew["identity"] = json!({ "id": linked, "createdAt": since });
    let added = "2026-02-01T00:00:00Z";
    let cookie = stand.login(Who::A1).await;
    let overview = stand.overview(Some(("cookie", &cookie))).await;
    assert_eq!(
        overview,
        json!({
            "address": SHELL,
            "editable": true,
            "password": { "set": true, "changedAt": "2026-01-01T00:00:00Z" },
            "passkeys": {
                "offered": true,
                "items": [
                    { "id": "laptop", "name": "laptop", "createdAt": added, "usable": false },
                    { "id": "phone", "name": "phone", "createdAt": added, "usable": true }
                ]
            },
            "methods": [
                hub,
                row(&gitlab, "gitlab", "GitLab", true, false),
                crew,
                row(&lab, "oidc", "Lab", true, false)
            ]
        })
    );
    stand.stop().await;
}

#[tokio::test]
async fn the_overview_names_no_address_while_the_installation_has_none() {
    let stand = Stand::new().await;
    let cookie = stand.login(Who::A1).await;
    let overview = stand.overview(Some(("cookie", &cookie))).await;
    assert_eq!(overview["address"], json!(SHELL), "{overview}");
    for unusable in ["", "http://panel.example"] {
        let params = json!({ "key": SETTING_SHELL_URL, "value": unusable });
        stand.by(Who::Admin, "settings.set", params).await;
        let overview = stand.overview(Some(("cookie", &cookie))).await;
        assert_eq!(overview.get("address"), None, "{unusable}: {overview}");
        assert_eq!(overview["editable"], json!(true), "{unusable}: {overview}");
    }
    stand.stop().await;
}
