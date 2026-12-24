use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::bridge::with_dns;
use crate::mail::mail;
use crate::support::{Site, composed, composed_bare, create, data, rows, state_becomes};

const PROVISION: &str = "hosting.user.provision";
const PASSWORD_FORM: &str = "hosting.user.password";
const PASSWORD: &str = "kV7r-p2Qx-9mTz-LwE4";
const RENEWED: &str = "battery-staple-horse-9";
const SECRET: &str = "long enough";

fn english(harness: &Harness, who: Who) -> Principal {
    harness.principal(who).clone()
}

fn russian(harness: &Harness, who: Who) -> Principal {
    let mut principal = harness.principal(who).clone();
    principal.lang = "ru".to_owned();
    principal
}

fn refused(reply: &Reply, field: &str, key: &str) {
    let error = reply.error().expect("the call is refused");
    assert_eq!(error.fields.len(), 1, "{error:?}");
    assert_eq!(error.fields[0].path, field, "{error:?}");
    assert_eq!(error.fields[0].key.as_deref(), Some(key), "{error:?}");
}

fn quiet(reply: &Reply) {
    let text = match reply.error() {
        Some(error) => keel::sdk::serde_json::to_string(error).expect("the error is text"),
        None => data(reply).to_string(),
    };
    assert!(!text.contains(PASSWORD), "{text}");
    assert!(!text.contains(RENEWED), "{text}");
}

async fn panel_with(site: &Site) -> Harness {
    composed(site).boot().await
}

async fn live(harness: &Harness, who: Who, name: &str) -> String {
    let id = create(harness, who, name).await;
    state_becomes(harness, &id, "active").await;
    id
}

async fn created(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn limit(harness: &Harness, account: Id, key: &str, value: u64) {
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, $2, $3::jsonb)",
            [
                account.to_string().into(),
                key.into(),
                value.to_string().into(),
            ],
        ))
        .await
        .expect("the limit of the account");
}

async fn used(harness: &Harness, key: &str, account: Id) -> u64 {
    let db = Db::from_connection(harness.db().clone());
    let usage = harness
        .registry()
        .contributions()
        .of::<LimitUsage>()
        .find(|usage| usage.key() == key)
        .unwrap_or_else(|| panic!("no module counts {key}"));
    usage
        .used(account, &db)
        .await
        .expect("the usage is counted")
}

#[tokio::test]
async fn a_usage_counts_what_the_enforcement_of_its_limit_counts() {
    let site = Site::new();
    let harness = mail(&site, with_dns(&site)).boot().await;
    let (a1, a2) = (
        harness.fixtures().accounts.a1,
        harness.fixtures().accounts.a2,
    );
    let alice = live(&harness, Who::A1, "alice").await;
    let web = created(
        &harness,
        Who::A1,
        "hosting.site.create",
        json!({ "user": alice, "domain": "one.example", "root": "public" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        "hosting.ftp.create",
        json!({ "site": web, "name": "upload", "password": "correct horse battery" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        "hosting.database.user.create",
        json!({ "name": "hp_alice_app", "password": SECRET }),
    )
    .await;
    let domain = created(
        &harness,
        Who::Admin,
        "hosting.mail.domain.create",
        json!({ "name": "one.example", "account": a1 }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        "hosting.mail.mailbox.create",
        json!({ "domain": domain, "local": "one", "password": "correct horse battery" }),
    )
    .await;
    created(
        &harness,
        Who::A1,
        "dns.zone.create",
        json!({ "name": "one.example" }),
    )
    .await;

    let second = [
        (
            "hosting.site.max",
            "hosting.site.create",
            json!({ "user": alice, "domain": "two.example", "root": "public" }),
        ),
        (
            "hosting.ftp.max",
            "hosting.ftp.create",
            json!({ "site": web, "name": "second", "password": "correct horse battery" }),
        ),
        (
            "hosting.database.max",
            "hosting.database.create",
            json!({ "name": "hp_alice_blog" }),
        ),
        (
            "hosting.database.user.max",
            "hosting.database.user.create",
            json!({ "name": "hp_alice_second", "password": SECRET }),
        ),
        (
            "hosting.mail.domain.max",
            "hosting.mail.domain.create",
            json!({ "name": "two.example", "account": a1 }),
        ),
        (
            "hosting.mail.mailbox.max",
            "hosting.mail.mailbox.create",
            json!({ "domain": domain, "local": "two", "password": "correct horse battery" }),
        ),
        (
            "dns.zones",
            "dns.zone.create",
            json!({ "name": "two.example" }),
        ),
    ];
    for (key, _, _) in &second {
        limit(&harness, a1, key, 1).await;
    }
    for (key, function, params) in second {
        assert_eq!(used(&harness, key, a1).await, 1, "{key}");
        assert_eq!(used(&harness, key, a2).await, 0, "{key}");
        let who = if key == "hosting.mail.domain.max" {
            Who::Admin
        } else {
            Who::A1
        };
        let over = harness.call(who, function, params).await;
        let error = over
            .error()
            .unwrap_or_else(|| panic!("{key} is not enforced"));
        assert_eq!(error.code, ErrorCode::LimitExceeded, "{key}: {error:?}");
        assert_eq!(error.params["limit"], json!(key));
        assert_eq!(error.params["max"], json!(1));
    }
    harness.finish().await;
}

#[tokio::test]
async fn the_list_counts_sites_and_databases_of_each_user_of_the_page_and_a_user_without_any_has_zero()
 {
    let site = Site::new();
    let harness = panel_with(&site).await;
    let alice = live(&harness, Who::A1, "alice").await;
    live(&harness, Who::A1, "bob").await;
    let carol = live(&harness, Who::A2, "carol").await;
    for (who, user, domain) in [
        (Who::A1, &alice, "one.example"),
        (Who::A1, &alice, "two.example"),
        (Who::A2, &carol, "three.example"),
    ] {
        created(
            &harness,
            who,
            "hosting.site.create",
            json!({ "user": user, "domain": domain, "root": "public" }),
        )
        .await;
    }
    created(
        &harness,
        Who::A1,
        "hosting.database.create",
        json!({ "name": "hp_alice_wp" }),
    )
    .await;

    let listed = harness
        .call(Who::Reseller, "hosting.user.list", json!({}))
        .await;
    let figures: Vec<String> = data(&listed)["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            format!(
                "{} {} {}",
                row["name"].as_str().expect("a name"),
                row["siteCount"],
                row["databaseCount"]
            )
        })
        .collect();
    assert_eq!(figures, ["hp_alice 2 1", "hp_bob 0 0", "hp_carol 1 0"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_words_of_the_hints_come_from_the_data_in_the_language_of_the_caller() {
    let site = Site::new();
    let harness = panel_with(&site).await;

    let defaults = harness
        .call_as_principal(
            &english(&harness, Who::Reseller),
            "hosting.user.defaults",
            json!({}),
        )
        .await;
    let hints = data(&defaults);
    assert_eq!(hints["sitesHint"], json!("Default 10"));
    assert_eq!(hints["mailboxesHint"], json!("Default 50"));
    assert_eq!(
        hints["mailLinkHint"],
        json!("Sends a link valid for 60 minutes to the email above")
    );
    let login = hints["loginHint"].as_str().expect("a hint under the login");
    assert!(login.contains("up to 29"), "{login}");
    assert!(
        login.contains(
            "Home: /var/www/keel-panel-<login>, sites go to /var/www/keel-panel-<login>/<domain>"
        ),
        "{login}"
    );
    let ru = harness
        .call_as_principal(
            &russian(&harness, Who::Reseller),
            "hosting.user.defaults",
            json!({}),
        )
        .await;
    assert_eq!(data(&ru)["sitesHint"], json!("По умолчанию 10"));
    assert_eq!(
        data(&ru)["mailLinkHint"],
        json!("Отправит на адрес выше ссылку, действующую 60 мин, для установки пароля")
    );

    let made = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "alice", "email": "alice@example.org", "password": PASSWORD, "parent": harness.fixtures().accounts.reseller }),
        )
        .await;
    let id = data(&made)["id"].as_str().expect("an id").to_owned();
    state_becomes(&harness, &id, "active").await;
    let account = data(&made)["accountId"]
        .as_str()
        .expect("an account")
        .to_owned();
    let values = |lang: Principal| {
        let harness = &harness;
        let id = id.clone();
        async move {
            let reply = harness
                .call_as_principal(&lang, "hosting.user.values", json!({ "id": id }))
                .await;
            data(&reply).clone()
        }
    };
    let admin = values(english(&harness, Who::Admin)).await;
    assert_eq!(admin["sitesHint"], json!("In use: 0"));
    assert_eq!(admin["databasesHint"], json!("In use: 0"));
    assert_eq!(admin["emailHint"], json!("Confirmed"));
    assert_eq!(admin["newPasswordHint"], json!("At least 12 characters"));
    assert!(admin["ownerHint"].is_null() && admin["ownerLogin"].is_null());
    let ru = values(russian(&harness, Who::Admin)).await;
    assert_eq!(ru["sitesHint"], json!("Занято: 0"));
    assert_eq!(ru["newPasswordHint"], json!("Не короче 12 символов"));

    harness
        .db()
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "UPDATE auth_principal_address SET verified_at = NULL",
        ))
        .await
        .expect("an address that is not confirmed");
    let unconfirmed = values(english(&harness, Who::Admin)).await;
    assert_eq!(unconfirmed["emailHint"], json!("Not confirmed"));
    let reseller = values(english(&harness, Who::Reseller)).await;
    assert!(reseller["emailHint"].is_null());
    assert_eq!(account.len(), 26);

    let web = create(&harness, Who::A1, "web").await;
    let free = harness
        .call(Who::Reseller, "hosting.user.values", json!({ "id": web }))
        .await;
    assert_eq!(data(&free)["ownerLogin"], json!(Who::A1.login()));
    assert_eq!(
        data(&free)["ownerHint"],
        json!(format!(
            "Signs in with the login {}, which the account already has",
            Who::A1.login()
        ))
    );
    let empty = harness
        .call(
            Who::Reseller,
            "keel.account.create",
            json!({ "kind": "user" }),
        )
        .await;
    let bare = created(
        &harness,
        Who::Reseller,
        "hosting.user.create",
        json!({ "name": "bare", "account": data(&empty)["id"] }),
    )
    .await;
    let none = harness
        .call(Who::Reseller, "hosting.user.values", json!({ "id": bare }))
        .await;
    assert!(data(&none)["ownerLogin"].is_null());
    assert!(data(&none)["ownerHint"].is_null());
    harness.finish().await;
}

async fn hashes(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT principal_id || ' ' || hash FROM auth_password ORDER BY principal_id",
    )
    .await
}

#[tokio::test]
async fn a_host_with_bare_names_words_the_home_without_a_prefix() {
    let site = Site::new();
    let harness = composed_bare(&site).boot().await;
    let defaults = harness
        .call(Who::Reseller, "hosting.user.defaults", json!({}))
        .await;
    let login = data(&defaults)["loginHint"].as_str().expect("a hint");
    assert!(login.contains("up to 32"), "{login}");
    assert!(
        login.contains("Home: /var/www/<login>, sites go to /var/www/<login>/<domain>"),
        "{login}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn the_password_form_sets_the_password_of_the_sign_in_of_the_row_and_nothing_else() {
    let site = Site::new();
    let harness = panel_with(&site).await;
    let made = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "pw", "password": PASSWORD }),
        )
        .await;
    let row = data(&made).clone();
    let id = row["id"].as_str().expect("an id").to_owned();
    let principal = row["principalId"].as_str().expect("a login").to_owned();
    let account = row["accountId"].as_str().expect("an account").to_owned();
    let other = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "other", "password": PASSWORD }),
        )
        .await;
    state_becomes(&harness, &id, "active").await;
    state_becomes(
        &harness,
        data(&other)["id"].as_str().expect("an id"),
        "active",
    )
    .await;
    let before = hashes(&harness).await;
    let rows_before = rows(
        &harness,
        "SELECT id || state || coalesce(principal_id, '') || updated_at::text FROM hosting_user ORDER BY id",
    )
    .await;
    let now = harness.clock().now();
    for (hash, holder) in [
        ("session-pw", &principal),
        (
            "session-other",
            &data(&other)["principalId"]
                .as_str()
                .expect("a login")
                .to_owned(),
        ),
    ] {
        harness
            .db()
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO auth_session (id_hash, principal_id, account_id, kind, created_at, idle_until, absolute_until) VALUES ($1, $2, (SELECT account_id FROM keel_principal WHERE id = $2), 'session', $3, $3 + interval '1 hour', $3 + interval '1 day')",
                [hash.into(), holder.as_str().into(), now.into()],
            ))
            .await
            .expect("a session of a login");
    }

    let renewed = harness
        .call(
            Who::Reseller,
            PASSWORD_FORM,
            json!({ "id": id, "password": RENEWED }),
        )
        .await;
    quiet(&renewed);
    assert_eq!(data(&renewed)["id"], json!(id));
    let after = hashes(&harness).await;
    let changed: Vec<&String> = after.iter().filter(|line| !before.contains(line)).collect();
    assert_eq!(changed.len(), 1, "{after:?}");
    assert!(changed[0].starts_with(&principal), "{changed:?}");
    assert_eq!(
        rows(
            &harness,
            "SELECT id_hash || ' ' || (revoked_at IS NULL)::text FROM auth_session ORDER BY id_hash"
        )
        .await,
        ["session-other true", "session-pw false"]
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT id || state || coalesce(principal_id, '') || updated_at::text FROM hosting_user ORDER BY id"
        )
        .await,
        rows_before
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT count(*)::text FROM keel_principal WHERE account_id = '{account}'")
        )
        .await,
        ["1"]
    );

    let short = harness
        .call(
            Who::Reseller,
            PASSWORD_FORM,
            json!({ "id": id, "password": "short" }),
        )
        .await;
    assert_eq!(short.error().expect("refused").code, ErrorCode::Validation);
    assert_eq!(hashes(&harness).await, after);
    harness.finish().await;
}

#[tokio::test]
async fn the_password_form_refuses_a_row_without_a_sign_in_a_row_that_is_not_below_the_caller_and_a_foreign_account()
 {
    let site = Site::new();
    let harness = panel_with(&site).await;
    let bare = create(&harness, Who::A1, "web").await;
    let made = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "pw", "password": PASSWORD }),
        )
        .await;
    let provisioned = data(&made)["id"].as_str().expect("an id").to_owned();
    let a1 = harness.principal(Who::A1).clone();
    let theirs = created(
        &harness,
        Who::Admin,
        "hosting.user.create",
        json!({ "name": "self", "account": a1.account_id, "principal": a1.id }),
    )
    .await;
    let reseller = harness.principal(Who::Reseller).clone();
    let mine = created(
        &harness,
        Who::Admin,
        "hosting.user.create",
        json!({ "name": "head", "account": reseller.account_id, "principal": reseller.id }),
    )
    .await;
    let before = hashes(&harness).await;

    let none = harness
        .call(
            Who::Reseller,
            PASSWORD_FORM,
            json!({ "id": bare, "password": RENEWED }),
        )
        .await;
    refused(&none, "password", "hosting.user.error.no_sign_in");
    quiet(&none);

    let own = harness
        .call(
            Who::Reseller,
            PASSWORD_FORM,
            json!({ "id": mine, "password": RENEWED }),
        )
        .await;
    let error = own.error().expect("one's own row is refused");
    assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
    assert_eq!(error.key, "auth.error.not_below");
    quiet(&own);

    let user = harness
        .call(
            Who::A1,
            PASSWORD_FORM,
            json!({ "id": theirs, "password": RENEWED }),
        )
        .await;
    assert_eq!(
        user.error().expect("a user is refused").code,
        ErrorCode::ForbiddenField
    );
    quiet(&user);

    let admin = harness.principal(Who::Admin).clone();
    let above = created(
        &harness,
        Who::Admin,
        "hosting.user.create",
        json!({ "name": "boss", "account": admin.account_id, "principal": admin.id }),
    )
    .await;
    let superior = harness
        .call(
            Who::Admin,
            PASSWORD_FORM,
            json!({ "id": above, "password": RENEWED }),
        )
        .await;
    assert_eq!(
        superior.error().expect("a superior is refused").key,
        "auth.error.not_below"
    );

    let foreign = harness
        .call(
            Who::A2,
            PASSWORD_FORM,
            json!({ "id": provisioned, "password": RENEWED }),
        )
        .await;
    assert!(foreign.error().is_some(), "{:?}", foreign.data());
    quiet(&foreign);
    assert_eq!(hashes(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn the_user_forms_word_their_sections_notes_buttons_and_boxes_with_the_vocabulary() {
    let site = Site::new();
    let harness = panel_with(&site).await;
    let http = harness.http().await;
    let form = async |name: &str| {
        let served = http
            .get(Who::Admin, &format!("/api/v1/functions/{name}"))
            .await;
        assert_eq!(served.status, 200, "{name}: {}", served.body);
        served.json()
    };
    let page = |descriptor: &Value, id: &str| {
        descriptor["ui"]["pages"]
            .as_array()
            .expect("pages")
            .iter()
            .find(|page| page["id"] == json!(id))
            .unwrap_or_else(|| panic!("the page {id}"))
            .clone()
    };
    let boxed = |descriptor: &Value, field: &str, caption: &str| {
        let ui = &descriptor["params"]["properties"][field]["x-ui"];
        assert_eq!(ui["control"], json!("checkbox"), "{field}");
        assert_eq!(ui["caption"], json!(caption), "{field}");
    };

    let provision = form(PROVISION).await;
    assert_eq!(
        provision["ui"]["submit"],
        json!("hosting.user.provision.submit")
    );
    assert_eq!(
        page(&provision, "limits")["hint"],
        json!("hosting.user.hint.limits")
    );
    assert!(page(&provision, "limits").get("note").is_none());
    boxed(&provision, "shell", "hosting.user.caption.shell");
    boxed(
        &provision,
        "certificates",
        "hosting.user.caption.certificates",
    );
    boxed(&provision, "apiTokens", "hosting.user.caption.apiTokens");
    boxed(&provision, "mailLink", "hosting.user.caption.mailLink");

    let edit = form("hosting.user.edit").await;
    assert!(edit["ui"].get("submit").is_none());
    assert_eq!(
        page(&edit, "limits")["hint"],
        json!("hosting.user.hint.limits")
    );
    let note = page(&edit, "password")["note_after"][0].clone();
    assert_eq!(note["text"], json!("hosting.user.hint.passwordChange"));
    assert_eq!(note["tone"], json!("info"));
    assert!(page(&edit, "password").get("note").is_none());
    boxed(&edit, "shell", "hosting.user.caption.shell");
    boxed(&edit, "certificates", "hosting.user.caption.certificates");
    boxed(&edit, "apiTokens", "hosting.user.caption.apiTokens");

    let password = form(PASSWORD_FORM).await;
    assert_eq!(
        password["ui"]["submit"],
        json!("hosting.user.changePassword.submit")
    );
    let note = page(&password, "password")["note_after"][0].clone();
    assert_eq!(note["text"], json!("hosting.user.hint.passwordChange"));
    assert!(page(&password, "password").get("note").is_none());
    http.stop().await.expect("the server stops");
    harness.finish().await;
}
