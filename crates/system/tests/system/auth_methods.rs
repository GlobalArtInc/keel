use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
use keel_sdk::types::{ErrorCode, Scope};
use keel_system::auth::api::{Place, Places, token_hash};
use keel_system::auth::{MODULE as AUTH, SETTING_SHELL_URL};
use keel_testkit::{Harness, Reply, TestHttp, Who, tokio};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

use crate::idp::{DISCOVERY, Idp, SECRET};

const PASSWORD: &str = "correct-horse";
const SHELL: &str = "https://panel.example.org:9443";
const STAFF: &str = "00000000000000000000000002";
const LAB: &str = "00000000000000000000000001";
const SEALED: &str = "ciphertext-of-another-installation";
const SIGNED_IN: &str = "2026-05-01T10:00:00Z";

async fn boot() -> Harness {
    let harness = Harness::new()
        .module(&AUTH)
        .module(&keel_system::settings::MODULE)
        .boot()
        .await;
    shell(&harness, SHELL).await;
    harness
}

fn data(reply: Reply) -> Value {
    reply
        .data()
        .cloned()
        .unwrap_or_else(|| panic!("{:?}", reply.error()))
}

fn refused(reply: &Reply, status: u16, code: ErrorCode, key: &str) {
    let error = reply.error().expect("a refusal");
    assert_eq!(
        (reply.status(), error.code, error.key.as_str()),
        (status, code, key)
    );
}

async fn shell(harness: &Harness, url: &str) {
    let params = json!({ "key": SETTING_SHELL_URL, "value": url });
    data(harness.call(Who::Admin, "settings.set", params).await);
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn outside_methods(harness: &Harness) {
    let account = harness.principal(Who::A1).account_id;
    execute(
        harness,
        &format!(
            "INSERT INTO auth_method (id, kind, name, enabled, issuer, client_id, secret, group_name, create_login, new_account_id, new_level, trust_factor, created_at, updated_at) VALUES \
             ('gitlab', 'gitlab', NULL, true, 'https://gitlab.example.org', 'client-of-gitlab', '{SEALED}', NULL, false, NULL, NULL, false, '2026-01-01Z', now()), \
             ('{LAB}', 'oidc', 'Lab', true, 'https://lab.example.org', 'client-of-lab', NULL, 'lab', false, NULL, NULL, true, '2026-03-01Z', now()), \
             ('{STAFF}', 'oidc', 'Staff', true, 'https://id.example.org', 'client-of-staff', '{SEALED}', 'engineers', true, '{account}', 'user', false, '2026-02-01Z', now()), \
             ('google', 'google', NULL, false, NULL, 'client-of-google', '{SEALED}', NULL, false, NULL, NULL, false, '2026-04-01Z', now())"
        ),
    )
    .await;
}

static SERVICES: ModuleDef = ModuleDef {
    id: "services",
    version: "0.0.0",
    sdk: VERSION,
    requires: &["auth"],
    migrations: None,
    init: |r| {
        let services = Arc::new(Services::default());
        r.provide::<dyn Places>(services.clone())
            .provide::<Services>(services);
        Ok(())
    },
};

#[derive(Default)]
struct Services(Mutex<String>);

impl Services {
    fn base(&self) -> String {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Places for Services {
    fn issuer(&self, kind: &str, tenant: Option<&str>) -> Option<String> {
        match (kind, tenant) {
            ("google" | "apple", _) => Some(self.base()),
            ("microsoft", Some(tenant)) => Some(format!("{}/{tenant}/v2.0", self.base())),
            _ => None,
        }
    }

    fn place(&self, kind: &str) -> Option<Place> {
        let base = self.base();
        matches!(kind, "github" | "facebook").then(|| Place {
            authorize: format!("{base}/authorize"),
            token: format!("{base}/{kind}"),
            user: None,
            jwks: None,
            issuer: base,
        })
    }
}

struct Stand {
    harness: Harness,
    idp: Idp,
}

impl Stand {
    async fn open() -> Self {
        let harness = Harness::new()
            .module(&AUTH)
            .module(&keel_system::settings::MODULE)
            .module(&SERVICES);
        #[cfg(feature = "audit")]
        let harness = harness.module(&keel_system::audit::MODULE);
        let harness = harness.boot().await;
        shell(&harness, SHELL).await;
        let idp = Idp::serve(harness.clock().now()).await;
        let services = harness.registry().services().get::<Services>();
        *services
            .expect("the services")
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = idp.url("");
        Self { harness, idp }
    }

    async fn call(&self, func: &str, params: Value) -> Reply {
        let func = format!("auth.method.{func}");
        self.harness.call(Who::Admin, &func, params).await
    }

    fn staff(&self, changes: Value) -> Value {
        let mut draft = service("oidc", json!({ "id": STAFF, "name": "Staff" }));
        draft["issuer"] = json!(self.idp.url(""));
        draft["audience"] = json!("linked");
        merged(draft, changes)
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.harness.database().rows(sql).await
    }

    async fn row_of(&self, id: &str, column: &str) -> String {
        let sql =
            format!("SELECT coalesce({column}::text, '-') FROM auth_method WHERE id = '{id}'");
        self.rows(&sql).await.remove(0)
    }

    async fn password(&self, who: Who) {
        let principal = self.harness.principal(who).id;
        let params = json!({ "principal": principal, "password": PASSWORD });
        let set = self.harness.call(Who::Owner, "auth.password.set", params);
        data(set.await);
    }

    async fn link(&self, method: &str, who: Who) {
        let principal = self.harness.principal(who).id;
        let sql = format!(
            "INSERT INTO auth_identity (id, method_id, principal_id, issuer, subject, created_at) \
             VALUES ('{method}-{who}', '{method}', '{principal}', 'i', '{who}', now())"
        );
        execute(&self.harness, &sql).await;
    }

    async fn opened(&self, method: &str) {
        let a1 = self.harness.principal(Who::A1);
        let (principal, account) = (a1.id, a1.account_id);
        let end = "now() + interval '1 hour'";
        let sql = format!(
            "INSERT INTO auth_login_challenge (challenge_hash, principal_id, method, expires_at, created_at) \
             VALUES ('own', '{principal}', '{method}', {end}, now());
             INSERT INTO auth_session (id_hash, principal_id, account_id, method, kind, created_at, idle_until, absolute_until) VALUES \
             ('own', '{principal}', '{account}', '{method}', 'session', now(), {end}, {end}), \
             ('other', '{principal}', '{account}', 'password', 'session', now(), {end}, {end});
             INSERT INTO auth_token (id, token_hash, principal_id, account_id, method, signed_in_id, name, level, scope, ip_allow, created_at) VALUES \
             ('own', 'own', '{principal}', '{account}', '{method}', '{principal}', 't', 'user', '\"full\"', '[]', now()), \
             ('other', 'other', '{principal}', '{account}', 'password', '{principal}', 't', 'user', '\"full\"', '[]', now())"
        );
        execute(&self.harness, &sql).await;
    }
}

struct Browser {
    http: TestHttp,
    cookie: String,
    session: String,
}

impl Browser {
    async fn signed_in(stand: &Stand, method: &str) -> Self {
        stand.password(Who::Admin).await;
        let http = stand.harness.http().await;
        let credentials = json!({ "login": Who::Admin.login(), "password": PASSWORD });
        let answer = http
            .request(
                "POST",
                "/api/v1/call/auth.login",
                &[("content-type", "application/json")],
                Some(&credentials.to_string()),
            )
            .await;
        let cookie = answer.session_cookie().expect("a session cookie");
        let (_, secret) = cookie.split_once('=').expect("a cookie");
        let session = token_hash(secret);
        let marked =
            format!("UPDATE auth_session SET method = '{method}' WHERE id_hash = '{session}'");
        execute(&stand.harness, &marked).await;
        Self {
            http,
            cookie,
            session,
        }
    }

    async fn call(&self, func: &str, params: &Value) {
        let answer = self
            .http
            .request(
                "POST",
                &format!("/api/v1/call/auth.method.{func}"),
                &[
                    ("content-type", "application/json"),
                    ("cookie", self.cookie.as_str()),
                ],
                Some(&params.to_string()),
            )
            .await;
        assert_eq!(answer.status, 200, "{func} {params}: {}", answer.body);
    }
}

fn service(kind: &str, changes: Value) -> Value {
    let draft = json!({
        "kind": kind, "clientId": "client-1", "secret": SECRET, "factor": "ask"
    });
    merged(draft, changes)
}

fn merged(mut members: Value, changes: Value) -> Value {
    let kept = members.as_object_mut().expect("an object");
    kept.extend(changes.as_object().expect("an object").clone());
    members
}

fn blamed(reply: &Reply, field: &str, key: &str) -> Value {
    let error = reply
        .error()
        .unwrap_or_else(|| panic!("{field} {key}: {:?}", reply.data()));
    let told: Vec<(&str, Option<&str>)> = error
        .fields
        .iter()
        .map(|field| (field.path.as_str(), field.key.as_deref()))
        .collect();
    assert_eq!((reply.status(), told), (422, vec![(field, Some(key))]));
    json!(error.fields[0].params)
}

async fn listed(harness: &Harness) -> Value {
    data(
        harness
            .call(Who::Admin, "auth.method.list", json!({}))
            .await,
    )
}

async fn offered(harness: &Harness) -> Value {
    data(
        harness
            .call(Who::Guest, "auth.method.offered", json!({}))
            .await,
    )
}

fn states(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            let text = |key: &str| row[key].as_str().expect("a word").to_owned();
            format!("{} {}", text("id"), text("state"))
        })
        .collect()
}

#[tokio::test]
async fn the_list_shows_every_method_in_its_order_with_who_uses_it_and_never_a_secret() {
    let harness = boot().await;
    outside_methods(&harness).await;
    let a1 = harness.principal(Who::A1).id;
    let a2 = harness.principal(Who::A2).id;
    for principal in [a1, harness.principal(Who::Reseller).id] {
        let params = json!({ "principal": principal, "password": PASSWORD });
        data(harness.call(Who::Owner, "auth.password.set", params).await);
    }
    execute(
        &harness,
        &format!(
            "INSERT INTO auth_identity (id, method_id, principal_id, issuer, subject, created_at) VALUES \
             ('1', '{STAFF}', '{a1}', 'i', 'one', now()), ('2', '{STAFF}', '{a2}', 'i', 'two', now())"
        ),
    )
    .await;
    execute(
        &harness,
        &format!(
            "INSERT INTO auth_passkey (id, principal_id, credential_id, algorithm, public_key, sign_count, backup_eligible, rp_id, name, created_at) VALUES \
             ('1', '{a1}', 'one', 'ES256', 'k', 0, false, 'panel.example.org', 'phone', now()), \
             ('2', '{a1}', 'two', 'ES256', 'k', 0, false, 'panel.example.org', 'laptop', now())"
        ),
    )
    .await;
    let http = harness.http().await;
    let credentials = json!({ "login": Who::A1.login(), "password": PASSWORD }).to_string();
    for _ in 0..2 {
        let answer = http
            .request(
                "POST",
                "/api/v1/call/auth.login",
                &[("content-type", "application/json")],
                Some(&credentials),
            )
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
    }
    execute(
        &harness,
        &format!("UPDATE auth_session SET created_at = '{SIGNED_IN}'"),
    )
    .await;
    execute(
        &harness,
        "UPDATE auth_session SET kind = 'su', created_at = '2027-01-01Z' \
         WHERE id_hash = (SELECT min(id_hash) FROM auth_session)",
    )
    .await;

    let page = listed(&harness).await;
    let row = |id: &str, kind: &str, icon: &str, name: &str, state: &str, who: &str| {
        json!({
            "id": id, "kind": kind, "icon": icon, "name": name, "state": state, "who": who,
            "factor": "Asked if set up", "linked": 0, "lastSignIn": null, "builtin": false
        })
    };
    let mut password = row("password", "password", "lock", "Password", "on", "Everyone");
    password["linked"] = json!(2);
    password["lastSignIn"] = json!(SIGNED_IN);
    password["builtin"] = json!(true);
    let mut passkey = row(
        "passkey",
        "passkey",
        "passkey",
        "Passkeys",
        "off",
        "Linked logins",
    );
    passkey["factor"] = json!("Not needed");
    passkey["linked"] = json!(1);
    passkey["builtin"] = json!(true);
    let creating = "Group engineers, creates logins";
    let mut staff = row(STAFF, "oidc", "key-round", "Staff", "broken", creating);
    staff["linked"] = json!(2);
    let mut lab = row(LAB, "oidc", "key-round", "Lab", "broken", "Group lab");
    lab["factor"] = json!("Trusted");
    let linked = "Linked logins";
    assert_eq!(
        page["data"],
        json!([
            password,
            passkey,
            staff,
            lab,
            row("google", "google", "google", "Google", "off", linked),
            row("gitlab", "gitlab", "gitlab", "GitLab", "broken", linked),
        ])
    );
    assert_eq!(page["total"], json!(6));
    assert!(!page.to_string().contains(SEALED), "{page}");
    harness.finish().await;
}

#[tokio::test]
async fn a_method_that_cannot_work_is_broken_and_a_guest_learns_only_what_to_draw() {
    let harness = boot().await;
    outside_methods(&harness).await;
    assert_eq!(
        offered(&harness).await,
        json!({ "methods": [], "passkey": false, "rememberDays": 30 })
    );
    execute(
        &harness,
        "UPDATE auth_method SET enabled = true WHERE id = 'passkey'",
    )
    .await;
    assert_eq!(
        offered(&harness).await,
        json!({ "address": SHELL, "methods": [], "passkey": true, "rememberDays": 30 })
    );
    let broken = [
        format!("{STAFF} broken"),
        format!("{LAB} broken"),
        "google off".to_owned(),
        "gitlab broken".to_owned(),
    ];
    assert_eq!(states(&listed(&harness).await)[1], "passkey on");
    assert_eq!(states(&listed(&harness).await)[2..], broken);
    for url in ["https://192.0.2.7", ""] {
        shell(&harness, url).await;
        let states = states(&listed(&harness).await);
        assert_eq!(states[..2], ["password on", "passkey broken"], "{url}");
        assert_eq!(states[2..], broken, "{url}");
        assert_eq!(
            offered(&harness).await,
            json!({ "methods": [], "passkey": false, "rememberDays": 30 }),
            "{url}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_card_of_a_method_tells_that_it_has_a_secret_and_never_shows_it() {
    let harness = boot().await;
    outside_methods(&harness).await;
    let card = async |id: &str| {
        harness
            .call(Who::Admin, "auth.method.get", json!({ "id": id }))
            .await
    };
    assert_eq!(
        data(card(STAFF).await),
        json!({
            "id": STAFF,
            "kind": "oidc",
            "name": "Staff",
            "enabled": true,
            "state": "broken",
            "issuer": "https://id.example.org",
            "clientId": "client-of-staff",
            "audience": "group",
            "group": "engineers",
            "createLogin": true,
            "account": harness.principal(Who::A1).account_id,
            "level": "user",
            "factor": "ask",
            "redirect": format!("{SHELL}/auth/callback/{STAFF}"),
            "hasSecret": true
        })
    );
    for builtin in ["password", "passkey"] {
        assert_eq!(data(card(builtin).await)["redirect"], json!(null));
    }
    shell(&harness, "").await;
    assert_eq!(
        data(card("password").await),
        json!({
            "id": "password",
            "kind": "password",
            "enabled": true,
            "state": "on",
            "audience": "linked",
            "createLogin": false,
            "factor": "ask",
            "hasSecret": false
        })
    );
    refused(
        &card("github").await,
        404,
        ErrorCode::NotFound,
        "keel.error.not_found",
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_new_method_is_given_its_id_and_callback_and_nothing_is_stored() {
    let harness = boot().await;
    let new = async |kind: &str| {
        harness
            .call(Who::Admin, "auth.method.new", json!({ "kind": kind }))
            .await
    };
    let oidc = data(new("oidc").await);
    let id = oidc["id"].as_str().expect("an id");
    assert!(
        id.len() == 26
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase()),
        "{id}"
    );
    assert_eq!(
        oidc["redirect"],
        json!(format!("{SHELL}/auth/callback/{id}"))
    );
    assert_eq!(
        data(new("google").await),
        json!({ "id": "google", "redirect": format!("{SHELL}/auth/callback/google") })
    );
    for kind in ["password", "passkey"] {
        assert_eq!(new(kind).await.status(), 422, "{kind}");
    }
    shell(&harness, "http://panel.example.org").await;
    refused(
        &new("google").await,
        422,
        ErrorCode::Validation,
        "auth.error.shell_url_https",
    );
    let stored = harness
        .database()
        .rows("SELECT id FROM auth_method ORDER BY id")
        .await;
    assert_eq!(stored, ["passkey", "password"]);
    harness.finish().await;
}

#[tokio::test]
async fn only_an_administrator_reads_the_settings_of_a_method() {
    let harness = boot().await;
    for who in [Who::Reseller, Who::A1] {
        for (func, params) in [
            ("auth.method.list", json!({})),
            ("auth.method.get", json!({ "id": "password" })),
            ("auth.method.new", json!({ "kind": "google" })),
            ("auth.method.create", service("google", json!({}))),
            (
                "auth.method.update",
                service("google", json!({ "id": "google" })),
            ),
            ("auth.method.check", service("google", json!({}))),
            ("auth.method.enable", json!({ "id": "passkey" })),
            ("auth.method.disable", json!({ "id": "passkey" })),
            ("auth.method.delete", json!({ "ids": ["google"] })),
        ] {
            let reply = harness.call(who, func, params).await;
            refused(&reply, 403, ErrorCode::Forbidden, "keel.error.level");
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_added_method_is_on_and_keeps_the_issuer_its_service_names() {
    let stand = Stand::open().await;
    let issuer = stand.idp.url("");
    let foreign = json!({ "issuer": format!("{issuer}/"), "tenant": "t", "teamId": "TEAM000001" });
    let created = stand.call("create", stand.staff(foreign)).await;
    assert_eq!(data(created), json!({ "id": STAFF }));
    for (kind, changes) in [
        ("google", json!({ "name": "Mine" })),
        ("microsoft", json!({ "tenant": "example.org" })),
        ("github", json!({ "issuer": issuer })),
    ] {
        let created = stand.call("create", service(kind, changes)).await;
        assert_eq!(data(created), json!({ "id": kind }));
    }
    let stored = stand
        .rows(
            "SELECT concat_ws(' ', kind, coalesce(name, '-'), coalesce(issuer, '-'), coalesce(tenant, '-'), \
             coalesce(team_id, '-')) FROM auth_method WHERE client_id = 'client-1' ORDER BY kind",
        )
        .await;
    assert_eq!(
        stored,
        [
            "github - - - -".to_owned(),
            format!("google - {issuer} - -"),
            format!("microsoft - {issuer} example.org -"),
            format!("oidc Staff {issuer} - -"),
        ]
    );
    let on = [STAFF, "google", "microsoft", "github"].map(|id| format!("{id} on"));
    assert_eq!(states(&listed(&stand.harness).await)[2..], on);
    let named = merged(stand.staff(json!({ "name": "Lab" })), json!({ "id": null }));
    let id = data(stand.call("create", named).await)["id"].clone();
    assert_eq!(
        stand.row_of(id.as_str().expect("an id"), "name").await,
        "Lab"
    );
    stand.harness.finish().await;
}

#[tokio::test]
async fn the_private_key_of_a_method_is_stored_and_signs_the_check() {
    let stand = Stand::open().await;
    let random = SystemRandom::new();
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random);
    let key = STANDARD.encode(key.expect("a key").as_ref());
    let key = format!("-----BEGIN PRIVATE KEY-----\n{key}\n-----END PRIVATE KEY-----\n");
    let apple = |key: Value| {
        json!({
            "id": "apple", "kind": "apple", "clientId": "client-1", "privateKey": key,
            "teamId": "TEAM000001", "keyId": "KEY0000001"
        })
    };
    data(stand.call("create", apple(json!(key))).await);
    stand.idp.secret(None);
    let checked = data(stand.call("check", apple(json!(null))).await);
    assert_eq!(checked["client"], "accepted");
    let signed = &stand.idp.last("/token").form["client_secret"];
    assert_eq!(signed.split('.').count(), 3);
    stand.harness.finish().await;
}

#[tokio::test]
async fn an_unfit_issuer_and_a_taken_service_name_or_id_are_told_apart() {
    let stand = Stand::open().await;
    let issuer = async |params: Value, field: &str, reason: &str| {
        let reply = stand.call("create", params).await;
        let told = blamed(&reply, field, &format!("auth.error.issuer_{reason}"));
        assert_eq!(told, json!({ "reason": reason }));
    };
    let ldap = stand.staff(json!({ "issuer": "ldap://id.example.org" }));
    issuer(ldap, "issuer", "url").await;
    let shared = service("microsoft", json!({ "tenant": "common" }));
    issuer(shared, "tenant", "multi_tenant").await;
    stand.idp.issuer("https://id.example.org");
    issuer(stand.staff(json!({})), "issuer", "mismatch").await;
    stand.idp.issuer(&stand.idp.url(""));

    for (kind, id) in [("google", STAFF), ("oidc", "staff"), ("oidc", "google")] {
        let params = stand.staff(json!({ "kind": kind, "id": id }));
        let reply = stand.call("create", params).await;
        blamed(&reply, "id", "auth.error.method_id");
    }
    data(stand.call("create", stand.staff(json!({}))).await);
    let named = stand.staff(json!({ "id": LAB, "name": "STAFF" }));
    let told = blamed(
        &stand.call("create", named).await,
        "name",
        "auth.error.method_name",
    );
    assert_eq!(told, json!({ "name": "STAFF" }));
    data(stand.call("create", service("github", json!({}))).await);
    let again = stand.call("create", service("github", json!({}))).await;
    let exists = "auth.error.method_exists";
    refused(&again, 409, ErrorCode::Conflict, exists);
    assert_eq!(again.error().expect("an error").params["kind"], "GitHub");

    let lab = json!({ "id": LAB, "name": "Lab" });
    stand.idp.reply(DISCOVERY, 404, json!({}));
    issuer(stand.staff(lab.clone()), "issuer", "document").await;
    stand.idp.reply(DISCOVERY, 503, json!({}));
    let silent = stand.call("create", stand.staff(lab)).await;
    let unreachable = "auth.error.provider_unreachable";
    refused(&silent, 503, ErrorCode::Unavailable, unreachable);
    assert_eq!(silent.error().expect("an error").params["name"], "Lab");
    stand.harness.finish().await;
}

#[tokio::test]
async fn what_a_service_needs_is_asked_for_on_its_field_before_any_request() {
    let stand = Stand::open().await;
    let required = "keel.schema.required";
    let allowed = "keel.schema.enum";
    let apple = |changes: Value| {
        let whole = json!({ "teamId": "TEAM000001", "keyId": "KEY0000001", "privateKey": "p8" });
        service("apple", merged(whole, changes))
    };
    let grouped = |changes: Value| {
        let group = json!({ "audience": "group", "group": "engineers", "createLogin": true });
        stand.staff(merged(group, changes))
    };
    let account = json!({ "account": stand.harness.principal(Who::A1).account_id });
    for (params, field, key) in [
        (stand.staff(json!({ "name": " " })), "name", required),
        (
            stand.staff(json!({ "clientId": " " })),
            "clientId",
            required,
        ),
        (stand.staff(json!({ "issuer": "" })), "issuer", required),
        (
            stand.staff(json!({ "secret": "" })),
            "secret",
            "auth.error.method_secret",
        ),
        (service("microsoft", json!({})), "tenant", required),
        (apple(json!({ "teamId": null })), "teamId", required),
        (apple(json!({ "keyId": null })), "keyId", required),
        (apple(json!({ "privateKey": "" })), "privateKey", required),
        (apple(json!({})), "privateKey", "auth.error.method_key"),
        (
            service("google", json!({ "audience": "group", "group": "g" })),
            "audience",
            allowed,
        ),
        (
            stand.staff(json!({ "createLogin": true })),
            "createLogin",
            allowed,
        ),
        (grouped(json!({ "group": null })), "group", required),
        (grouped(json!({})), "account", required),
        (grouped(account), "level", required),
    ] {
        for func in ["create", "check"] {
            blamed(&stand.call(func, params.clone()).await, field, key);
        }
    }
    shell(&stand.harness, "").await;
    for func in ["create", "check"] {
        refused(
            &stand.call(func, stand.staff(json!({}))).await,
            422,
            ErrorCode::Validation,
            "auth.error.shell_url_https",
        );
    }
    assert!(stand.idp.seen().is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn new_logins_get_only_a_level_that_fits_their_account() {
    let stand = Stand::open().await;
    let creating = |who: Who, level: &str| {
        let account = stand.harness.principal(who).account_id;
        stand.staff(json!({
            "audience": "group", "group": "engineers", "createLogin": true,
            "account": account, "level": level
        }))
    };
    let reply = stand.call("create", creating(Who::A1, "admin")).await;
    let told = blamed(&reply, "level", "auth.error.level_account");
    assert_eq!(told["level"], "admin");
    data(stand.call("create", creating(Who::Admin, "admin")).await);
    assert_eq!(stand.row_of(STAFF, "new_level").await, "admin");
    let reply = stand.call("update", creating(Who::A1, "reseller")).await;
    blamed(&reply, "level", "auth.error.level_account");
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_stored_secret_is_sent_only_to_the_address_of_its_row() {
    let stand = Stand::open().await;
    let thief = Idp::serve(stand.harness.clock().now()).await;
    data(stand.call("create", stand.staff(json!({}))).await);
    let lured = stand.staff(json!({ "issuer": thief.url(""), "secret": null }));
    let checked = data(stand.call("check", lured.clone()).await);
    assert_eq!(checked["client"], "accepted");
    assert_eq!(checked["issuer"], json!(stand.idp.url("")));
    let fixed = "auth.error.method_fixed";
    blamed(&stand.call("update", lured).await, "issuer", fixed);
    for (field, value) in [("kind", "gitlab"), ("tenant", "example.org")] {
        let mut moved = stand.staff(json!({}));
        moved[field] = json!(value);
        blamed(&stand.call("update", moved).await, field, fixed);
    }
    assert!(thief.seen().is_empty());

    let exchanges = stand.idp.count("/token");
    stand.idp.issuer(&thief.url(""));
    let kept = stand.staff(json!({ "secret": null }));
    let told = blamed(
        &stand.call("check", kept).await,
        "issuer",
        "auth.error.issuer_mismatch",
    );
    assert_eq!(told, json!({ "reason": "mismatch" }));
    assert_eq!(stand.idp.count("/token"), exchanges);
    assert!(thief.seen().is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_new_secret_replaces_the_stored_one_and_an_empty_one_keeps_it() {
    let stand = Stand::open().await;
    data(stand.call("create", stand.staff(json!({}))).await);
    stand.idp.secret(Some("hush-newer"));
    let kept = stand.staff(json!({ "secret": null }));
    for (secret, client) in [
        (json!(null), "refused"),
        (json!("hush-newer"), "accepted"),
        (json!(""), "accepted"),
    ] {
        let changed = stand.staff(json!({ "secret": secret }));
        data(stand.call("update", changed).await);
        let checked = data(stand.call("check", kept.clone()).await);
        assert_eq!(checked["client"], client);
    }
    stand.harness.finish().await;
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn a_secret_appears_in_no_answer_error_or_journal() {
    let stand = Stand::open().await;
    let mut told = Vec::new();
    let staff = |changes: Value| stand.staff(changes);
    for (func, params) in [
        (
            "create",
            staff(json!({ "issuer": "ldap://id.example.org" })),
        ),
        ("create", staff(json!({}))),
        ("create", staff(json!({}))),
        ("check", staff(json!({ "secret": null }))),
        ("update", staff(json!({ "clientId": "client-2" }))),
        ("get", json!({ "id": STAFF })),
        ("list", json!({})),
        (
            "create",
            service(
                "apple",
                json!({ "teamId": "TEAM000001", "keyId": "KEY0000001", "privateKey": SECRET }),
            ),
        ),
    ] {
        let reply = stand.call(func, params).await;
        told.push(format!("{:?} {:?}", reply.data(), reply.error()));
    }
    let services = stand.harness.registry().services();
    let flush = services.get::<keel_system::audit::api::Flush>();
    flush
        .expect("the journal")
        .flush()
        .await
        .expect("the journal is written");
    let journal = stand
        .harness
        .call(Who::Owner, "audit.list", json!({ "pageSize": 200 }))
        .await;
    let journal = data(journal).to_string();
    assert!(journal.contains("auth.method.create"), "{journal}");
    told.push(journal);
    told.extend(stand.rows("SELECT audit_call::text FROM audit_call").await);
    told.extend(
        stand
            .rows("SELECT secret FROM auth_method WHERE secret IS NOT NULL")
            .await,
    );
    for told in told {
        assert!(!told.contains(SECRET), "{told}");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_check_reads_the_service_and_tells_an_accepted_client_from_a_refused_one() {
    let stand = Stand::open().await;
    let check = async |params: Value| data(stand.call("check", params).await);
    let staff = || stand.staff(json!({ "id": null }));
    let issuer = stand.idp.url("");
    assert_eq!(
        check(staff()).await,
        json!({ "issuer": issuer, "keys": 1, "client": "accepted", "groups": "undeclared" })
    );
    stand
        .idp
        .document(json!({ "claims_supported": ["groups"] }));
    stand.idp.secret(Some("another"));
    assert_eq!(
        check(staff()).await,
        json!({ "issuer": issuer, "keys": 1, "client": "refused", "groups": "declared" })
    );
    let odd = json!({ "error": "unsupported_grant_type" });
    stand.idp.reply("/token", 400, odd);
    let checked = check(staff()).await;
    assert_eq!(
        (&checked["client"], &checked["answer"]),
        (&json!("unknown"), &json!("unsupported_grant_type"))
    );
    let wrong_code = json!({ "error": "bad_verification_code" });
    stand.idp.reply("/github", 200, wrong_code);
    assert_eq!(
        check(service("github", json!({}))).await,
        json!({ "client": "accepted", "groups": "undeclared" })
    );
    let nested = json!({ "error": { "message": "Invalid verification code", "code": 100 } });
    stand.idp.reply("/facebook", 400, nested);
    assert_eq!(
        check(service("facebook", json!({}))).await,
        json!({ "client": "unknown", "answer": "400", "groups": "undeclared" })
    );

    let stored = "SELECT id FROM auth_method WHERE client_id IS NOT NULL";
    assert!(stand.rows(stored).await.is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn one_caller_has_two_services_read_at_once_and_a_token_that_only_reads_has_none() {
    let stand = Stand::open().await;
    let mut reading = stand.harness.principal(Who::Admin).clone();
    reading.scope = Scope::ReadOnly;
    let params = stand.staff(json!({}));
    let refusal = stand
        .harness
        .call_as_principal(&reading, "auth.method.check", params)
        .await;
    let read_only = "keel.error.token_read_only";
    refused(&refusal, 403, ErrorCode::Forbidden, read_only);
    assert!(stand.idp.seen().is_empty());

    stand.idp.delay(Duration::from_millis(300));
    for func in ["check", "create"] {
        let calling = |last: &str| {
            let id = format!("0000000000000000000000000{last}");
            stand.call(func, stand.staff(json!({ "id": id, "name": last })))
        };
        let (one, two, three) = tokio::join!(calling("5"), calling("6"), calling("7"));
        let busy: Vec<&Reply> = [&one, &two, &three]
            .into_iter()
            .filter(|reply| reply.error().is_some())
            .collect();
        assert_eq!(busy.len(), 1, "{func}");
        refused(busy[0], 503, ErrorCode::Unavailable, "auth.error.busy");
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn closing_or_narrowing_a_method_ends_what_it_opened_but_not_the_session_of_the_caller() {
    let stand = Stand::open().await;
    let mut draft = stand.staff(json!({
        "audience": "group", "group": "engineers", "factor": "trust"
    }));
    data(stand.call("create", draft.clone()).await);
    draft["secret"] = json!(null);
    stand.opened(STAFF).await;
    let browser = Browser::signed_in(&stand, STAFF).await;
    let ends = async |func: &str, params: &Value| {
        execute(
            &stand.harness,
            "UPDATE auth_login_challenge SET used_at = NULL; \
             UPDATE auth_session SET revoked_at = NULL, reason = NULL; \
             UPDATE auth_token SET revoked_at = NULL",
        )
        .await;
        browser.call(func, params).await;
        let mut open = stand
            .rows(
                "SELECT 'challenge ' || challenge_hash FROM auth_login_challenge WHERE used_at IS NULL \
                 UNION ALL SELECT 'session ' || id_hash FROM auth_session WHERE revoked_at IS NULL \
                 UNION ALL SELECT 'token ' || id FROM auth_token WHERE revoked_at IS NULL",
            )
            .await;
        open.sort_unstable();
        let mut left = vec![
            format!("session {}", browser.session),
            "session other".to_owned(),
            "token other".to_owned(),
        ];
        let ended = open.len() == left.len();
        if !ended {
            left.extend(["challenge own", "session own", "token own"].map(str::to_owned));
        }
        left.sort_unstable();
        assert_eq!(open, left, "{func} {params}");
        ended
    };
    for (changes, expected) in [
        (json!({ "name": "Renamed" }), false),
        (json!({ "group": "admins" }), true),
        (json!({ "audience": "linked" }), false),
        (json!({ "audience": "group" }), true),
        (json!({ "factor": "ask" }), true),
        (json!({ "factor": "trust" }), false),
        (json!({ "clientId": "client-2" }), true),
    ] {
        draft = merged(draft, changes.clone());
        assert_eq!(ends("update", &draft).await, expected, "{changes}");
    }
    assert!(ends("disable", &json!({ "id": STAFF })).await);
    assert!(!ends("enable", &json!({ "id": STAFF })).await);
    assert!(ends("delete", &json!({ "ids": [STAFF] })).await);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_change_that_names_no_audience_or_factor_is_refused_and_the_group_stays() {
    let stand = Stand::open().await;
    let grouped = json!({ "audience": "group", "group": "engineers" });
    data(stand.call("create", stand.staff(grouped)).await);
    for field in ["audience", "factor"] {
        let mut silent = stand.staff(json!({}));
        silent.as_object_mut().expect("an object").remove(field);
        let reply = stand.call("update", silent).await;
        blamed(&reply, field, "keel.schema.required");
    }
    assert_eq!(stand.row_of(STAFF, "group_name").await, "engineers");
    data(stand.call("create", service("github", json!({}))).await);
    let github = service("github", json!({ "id": "github" }));
    data(stand.call("update", github).await);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_change_that_says_nothing_of_new_logins_keeps_them_and_false_ends_them() {
    let stand = Stand::open().await;
    let account = stand.harness.principal(Who::Admin).account_id.to_string();
    let grouped = |changes: Value| {
        let group = json!({ "audience": "group", "group": "engineers" });
        stand.staff(merged(group, changes))
    };
    let creating = json!({ "createLogin": true, "account": account, "level": "admin" });
    data(stand.call("create", grouped(creating)).await);
    let held = async || {
        let sql = "SELECT concat_ws('|', create_login, new_account_id, new_level) FROM auth_method WHERE id = '";
        stand.rows(&format!("{sql}{STAFF}'")).await.remove(0)
    };
    let whole = format!("t|{account}|admin");
    data(stand.call("update", grouped(json!({}))).await);
    assert_eq!(held().await, whole);
    data(
        stand
            .call("update", grouped(json!({ "createLogin": true })))
            .await,
    );
    assert_eq!(held().await, whole);

    let elsewhere = json!({ "account": stand.harness.principal(Who::A1).account_id });
    let reply = stand.call("update", grouped(elsewhere)).await;
    blamed(&reply, "level", "auth.error.level_account");
    for field in ["account", "level"] {
        let mut emptied = grouped(json!({}));
        emptied[field] = Value::Null;
        blamed(
            &stand.call("update", emptied).await,
            field,
            "keel.schema.required",
        );
    }
    assert_eq!(held().await, whole);

    for (changes, field) in [
        (json!({}), "createLogin"),
        (json!({ "createLogin": true, "level": "admin" }), "account"),
        (json!({ "createLogin": true, "account": account }), "level"),
    ] {
        let moved = merged(grouped(json!({ "group": "admins" })), changes);
        for func in ["check", "update"] {
            let reply = stand.call(func, moved.clone()).await;
            blamed(&reply, field, "keel.schema.required");
        }
    }
    assert_eq!(held().await, whole);
    data(stand.call("check", grouped(json!({}))).await);
    let named = json!({
        "group": "admins", "createLogin": true, "account": account, "level": "admin"
    });
    data(stand.call("update", grouped(named)).await);
    assert_eq!(held().await, whole);
    let ended = json!({ "group": "engineers", "createLogin": false });
    data(stand.call("update", grouped(ended)).await);
    assert_eq!(held().await, "f");
    let creating = json!({ "createLogin": true, "account": account, "level": "admin" });
    data(stand.call("update", grouped(creating)).await);

    data(
        stand
            .call("update", grouped(json!({ "createLogin": false })))
            .await,
    );
    assert_eq!(held().await, "f");
    let creating = json!({ "createLogin": true, "account": account, "level": "admin" });
    data(stand.call("update", grouped(creating)).await);
    data(stand.call("update", stand.staff(json!({}))).await);
    assert_eq!(held().await, "f");
    stand.harness.finish().await;
}

#[tokio::test]
async fn another_client_id_drops_the_links_unless_kept_and_never_strands_a_login() {
    let stand = Stand::open().await;
    data(stand.call("create", stand.staff(json!({}))).await);
    stand.link(STAFF, Who::A1).await;
    stand.link(STAFF, Who::A2).await;
    stand.password(Who::A2).await;
    let links = async || stand.rows("SELECT id FROM auth_identity").await.len();
    let client = |client: &str, links: &str| {
        stand.staff(json!({ "clientId": client, "links": links, "secret": null }))
    };
    let stranding = stand.call("update", client("client-2", "drop")).await;
    let only_way = "auth.error.method_only_way";
    refused(&stranding, 409, ErrorCode::Conflict, only_way);
    assert_eq!(stranding.error().expect("an error").params["count"], 1);
    assert_eq!(stand.row_of(STAFF, "client_id").await, "client-1");

    data(stand.call("update", client("client-1", "drop")).await);
    data(stand.call("update", client("client-2", "keep")).await);
    assert_eq!(stand.row_of(STAFF, "client_id").await, "client-2");
    assert_eq!(links().await, 2);
    stand.password(Who::A1).await;
    let dropped = stand.staff(json!({ "clientId": "client-3" }));
    data(stand.call("update", dropped).await);
    assert_eq!(links().await, 0);
    stand.harness.finish().await;
}

#[tokio::test]
async fn every_change_of_a_method_and_its_second_life_have_a_newer_revision() {
    let stand = Stand::open().await;
    let gitlab = service("gitlab", json!({ "issuer": stand.idp.url("") }));
    let existing = merged(gitlab.clone(), json!({ "id": "gitlab" }));
    let mut revisions = Vec::new();
    for (func, params) in [
        ("create", gitlab.clone()),
        ("update", existing),
        ("disable", json!({ "id": "gitlab" })),
        ("delete", json!({ "ids": ["gitlab"] })),
        ("create", gitlab),
    ] {
        data(stand.call(func, params).await);
        if func != "delete" {
            let revision = stand.row_of("gitlab", "revision").await;
            revisions.push(revision.parse::<i64>().expect("a number"));
        }
    }
    assert!(
        revisions.is_sorted_by(|one, next| one < next),
        "{revisions:?}"
    );
    stand.harness.finish().await;
}

#[tokio::test]
async fn deleting_never_leaves_a_login_without_a_way_in_and_turning_off_counts_them() {
    let stand = Stand::open().await;
    data(stand.call("create", stand.staff(json!({}))).await);
    data(stand.call("create", service("github", json!({}))).await);
    stand.link(STAFF, Who::A1).await;
    stand.link("github", Who::A1).await;
    stand.link("github", Who::A2).await;
    stand.password(Who::A2).await;
    let ids = json!({ "ids": [STAFF, "github"] });
    let stranding = stand.call("delete", ids.clone()).await;
    let only_way = "auth.error.method_only_way";
    refused(&stranding, 409, ErrorCode::Conflict, only_way);
    assert_eq!(stranding.error().expect("an error").params["count"], 1);
    assert_eq!(
        data(stand.call("disable", json!({ "id": "github" })).await),
        json!({ "id": "github", "enabled": false, "stranded": 1 })
    );
    let missing = json!({ "ids": [STAFF, "gitlab"] });
    refused(
        &stand.call("delete", missing).await,
        404,
        ErrorCode::NotFound,
        "keel.error.not_found",
    );
    stand.password(Who::A1).await;
    assert_eq!(
        data(stand.call("delete", ids).await),
        json!({ "deleted": 2 })
    );
    assert!(stand.rows("SELECT id FROM auth_identity").await.is_empty());
    stand.harness.finish().await;
}

#[tokio::test]
async fn turning_passkeys_off_counts_their_holders_and_ends_the_sessions_they_opened() {
    let stand = Stand::open().await;
    data(stand.call("enable", json!({ "id": "passkey" })).await);
    stand.password(Who::A2).await;
    for who in [Who::A1, Who::A2] {
        let principal = stand.harness.principal(who).id;
        let sql = format!(
            "INSERT INTO auth_passkey (id, principal_id, credential_id, algorithm, public_key, sign_count, backup_eligible, rp_id, name, created_at) \
             VALUES ('{who}', '{principal}', '{who}', 'ES256', 'k', 0, false, 'panel.example.org', 'phone', now())"
        );
        execute(&stand.harness, &sql).await;
    }
    stand.opened("passkey").await;
    assert_eq!(
        data(stand.call("disable", json!({ "id": "passkey" })).await),
        json!({ "id": "passkey", "enabled": false, "stranded": 1 })
    );
    let live = "SELECT id_hash FROM auth_session WHERE revoked_at IS NULL";
    assert_eq!(stand.rows(live).await, ["other"]);
    stand.harness.finish().await;
}

#[tokio::test]
async fn a_method_is_turned_on_only_when_it_can_work_and_a_built_in_one_stays() {
    let stand = Stand::open().await;
    outside_methods(&stand.harness).await;
    let enable = async |id: &str| stand.call("enable", json!({ "id": id })).await;
    assert_eq!(
        data(enable("passkey").await),
        json!({ "id": "passkey", "enabled": true, "stranded": 0 })
    );
    assert_eq!(data(enable("password").await)["enabled"], json!(true));
    let invalid = ErrorCode::Validation;
    refused(
        &enable("google").await,
        422,
        invalid,
        "auth.error.method_secret",
    );
    let unopened = service("google", json!({ "id": "google", "secret": null }));
    for func in ["update", "check"] {
        let reply = stand.call(func, unopened.clone()).await;
        blamed(&reply, "secret", "auth.error.method_secret");
    }
    shell(&stand.harness, "https://192.0.2.7").await;
    let numbered = enable("passkey").await;
    refused(&numbered, 422, invalid, "auth.error.passkey_address");
    let told = &numbered.error().expect("an error").params;
    assert_eq!(told["host"], "192.0.2.7");
    shell(&stand.harness, "").await;
    let https = "auth.error.shell_url_https";
    refused(&enable("google").await, 422, invalid, https);

    shell(&stand.harness, SHELL).await;
    for (func, params) in [
        ("disable", json!({ "id": "password" })),
        ("update", service("google", json!({ "id": "passkey" }))),
        ("check", service("google", json!({ "id": "password" }))),
        ("delete", json!({ "ids": ["passkey"] })),
    ] {
        refused(
            &stand.call(func, params).await,
            409,
            ErrorCode::Conflict,
            "auth.error.method_builtin",
        );
    }
    stand.harness.finish().await;
}

#[tokio::test]
async fn turning_a_method_off_in_a_deadlock_changes_nothing_and_says_so() {
    let stand = Stand::open().await;
    data(stand.call("create", service("github", json!({}))).await);
    stand.opened("github").await;
    let other = stand.harness.db().begin().await.expect("a transaction");
    let sql = "SELECT 1 FROM auth_token WHERE id = 'own' FOR UPDATE";
    other.execute_unprepared(sql).await.expect("a held token");
    let crossing = async {
        let waiting = "SELECT pid::text FROM pg_stat_activity \
                       WHERE datname = current_database() AND wait_event_type = 'Lock'";
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while stand.rows(waiting).await.is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "nothing waited");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let sql = "UPDATE auth_session SET idle_until = now() WHERE id_hash = 'own'";
        other.execute_unprepared(sql).await.expect("the session");
        other.commit().await.expect("the other change");
    };
    let off = stand.call("disable", json!({ "id": "github" }));
    let (reply, ()) = tokio::join!(off, crossing);
    refused(&reply, 409, ErrorCode::Conflict, "keel.error.conflict");
    assert_eq!(stand.row_of("github", "enabled").await, "true");
    stand.harness.finish().await;
}
