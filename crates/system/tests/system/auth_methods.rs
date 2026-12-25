use keel_sdk::prelude::*;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::types::ErrorCode;
use keel_system::auth::{MODULE as AUTH, SETTING_SHELL_URL};
use keel_testkit::{Harness, Reply, Who, tokio};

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
        json!({ "methods": [], "passkey": false })
    );
    execute(
        &harness,
        "UPDATE auth_method SET enabled = true WHERE id = 'passkey'",
    )
    .await;
    assert_eq!(
        offered(&harness).await,
        json!({ "address": SHELL, "methods": [], "passkey": true })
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
            json!({ "methods": [], "passkey": false }),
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
        ] {
            let reply = harness.call(who, func, params).await;
            refused(&reply, 403, ErrorCode::Forbidden, "keel.error.level");
        }
    }
    harness.finish().await;
}
