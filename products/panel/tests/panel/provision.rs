use std::fs;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{
    FIRST_UID, PATIENCE, Site, composed, create, data, eventually, rows, state_becomes,
};

const PROVISION: &str = "hosting.user.provision";
const CREATE: &str = "hosting.user.create";
const EDIT: &str = "hosting.user.edit";
const SHELLS: &str = "SELECT name || ' ' || shell FROM hosting_user ORDER BY name";
const PASSWORD: &str = "kV7r-p2Qx-9mTz-LwE4";
const RENEWED: &str = "battery-staple-horse-9";
const SHELL_URL: &str = "https://panel.example.org:9443";
const SETTLE: Duration = Duration::from_millis(500);
const FOOTPRINT: &str = "SELECT (SELECT count(*) FROM keel_account) || ' ' || (SELECT count(*) FROM keel_principal) || ' ' || (SELECT count(*) FROM auth_password) || ' ' || (SELECT count(*) FROM auth_principal_address) || ' ' || (SELECT count(*) FROM keel_limit) || ' ' || (SELECT count(*) FROM auth_grant) || ' ' || (SELECT count(*) FROM hosting_user) || ' ' || (SELECT count(*) FROM auth_mail_token)";

async fn panel(site: &Site) -> Harness {
    composed(site).boot().await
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

async fn footprint(harness: &Harness) -> Vec<String> {
    rows(harness, FOOTPRINT).await
}

fn new_user(login: &str) -> Value {
    json!({ "login": login, "password": PASSWORD })
}

async fn login_row(harness: &Harness, login: &str) -> Vec<String> {
    rows(
        harness,
        &format!("SELECT id || ' ' || account_id || ' ' || level FROM keel_principal WHERE login = '{login}'"),
    )
    .await
}

#[tokio::test]
async fn one_call_makes_the_account_the_login_the_limits_the_grants_and_the_strict_system_user() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let reply = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({
                "login": "test",
                "fullName": "Test User",
                "email": "test@example.org",
                "comment": "first",
                "password": PASSWORD,
                "sites": 3,
                "databases": null,
                "dnsZones": null,
                "certificates": true,
                "apiTokens": false,
            }),
        )
        .await;
    quiet(&reply);
    let row = data(&reply).clone();
    assert_eq!(row["name"], json!("hp_test"));
    assert_eq!(row["fullName"], json!("Test User"));
    assert_eq!(row["comment"], json!("first"));
    assert_eq!(row["shell"], json!(false));
    let id = row["id"].as_str().expect("an id").to_owned();
    let account = row["accountId"].as_str().expect("an account").to_owned();
    let principal = row["principalId"].as_str().expect("a login").to_owned();
    assert_eq!(
        login_row(&harness, "test").await,
        [format!("{principal} {account} user")]
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT kind || ' ' || parent_id FROM keel_account WHERE id = '{account}'")
        )
        .await,
        [format!("user {}", Id::ROOT_ACCOUNT)]
    );
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT (SELECT count(*) FROM auth_password WHERE principal_id = '{principal}') || ' ' || (SELECT value || ' ' || (verified_at IS NOT NULL) FROM auth_principal_address WHERE principal_id = '{principal}')"
            )
        )
        .await,
        ["1 test@example.org true"]
    );
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT key || ' ' || value::text FROM keel_limit WHERE account_id = '{account}' ORDER BY key")
        )
        .await,
        ["hosting.database.max null", "hosting.site.max 3"]
    );
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT key || ' ' || granted FROM auth_grant WHERE principal_id = '{principal}'"
            )
        )
        .await,
        ["auth.token.manage false"]
    );
    state_becomes(&harness, &id, "active").await;
    assert!(site.passwd_line("hp_test").is_some());
    assert!(site.home("test").is_dir());

    let values = harness
        .call(Who::Admin, "hosting.user.values", json!({ "id": id }))
        .await;
    quiet(&values);
    assert_eq!(data(&values)["login"], json!("test"));
    assert_eq!(data(&values)["email"], json!("test@example.org"));
    assert_eq!(data(&values)["sites"], json!(3));
    assert_eq!(data(&values)["databases"], Value::Null);
    assert_eq!(data(&values)["ftpAccounts"], json!(10));
    assert_eq!(data(&values)["apiTokens"], json!(false));
    assert_eq!(data(&values)["certificates"], json!(true));
    assert!(data(&values).get("dnsZones").is_none());

    let audited =
        format!("SELECT params_redacted::text FROM audit_call WHERE function = '{PROVISION}'");
    eventually("the provision is audited", async || {
        !rows(&harness, &audited).await.is_empty()
    })
    .await;
    let trail = rows(&harness, &audited).await;
    assert!(trail[0].contains("\"login\": \"test\""), "{trail:?}");
    assert!(!trail[0].contains(PASSWORD), "{trail:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_refused_step_leaves_no_account_login_password_address_limit_grant_or_row() {
    let site = Site::new();
    let harness = panel(&site).await;
    let taken = create(&harness, Who::A1, "taken").await;
    state_becomes(&harness, &taken, "active").await;
    let before = footprint(&harness).await;
    let reply = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({
                "login": "taken",
                "email": "taken@example.org",
                "password": PASSWORD,
                "sites": 2,
                "apiTokens": false,
            }),
        )
        .await;
    refused(&reply, "login", "hosting.user.error.exists");
    quiet(&reply);
    assert_eq!(footprint(&harness).await, before);
    assert!(login_row(&harness, "taken").await.is_empty());

    let short = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "short", "password": "kV7r" }),
        )
        .await;
    refused(&short, "password", "auth.error.password_short");
    assert!(
        !keel::sdk::serde_json::to_string(short.error().expect("refused"))
            .expect("text")
            .contains("kV7r")
    );
    assert_eq!(footprint(&harness).await, before);
    harness.finish().await;
}

#[tokio::test]
async fn the_link_to_set_the_password_goes_out_only_after_a_commit() {
    let site = Site::new();
    let harness = panel(&site).await;
    let set = harness
        .call(
            Who::Admin,
            "settings.set",
            json!({ "key": "auth.shell_url", "value": SHELL_URL }),
        )
        .await;
    assert!(set.data().is_some(), "{:?}", set.error());
    let taken = create(&harness, Who::A1, "taken").await;
    state_becomes(&harness, &taken, "active").await;
    let before = footprint(&harness).await;
    let failed = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "taken", "email": "taken@example.org", "mailLink": true }),
        )
        .await;
    refused(&failed, "login", "hosting.user.error.exists");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(footprint(&harness).await, before);

    let without = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "mailed", "mailLink": true }),
        )
        .await;
    refused(&without, "email", "hosting.user.error.link_address");
    let linked = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "mailed", "email": "mailed@example.org", "mailLink": true }),
        )
        .await;
    let principal = data(&linked)["principalId"]
        .as_str()
        .expect("a login")
        .to_owned();
    let sql = format!(
        "SELECT purpose FROM auth_mail_token WHERE principal_id = '{principal}' AND used_at IS NULL"
    );
    eventually("the link to set the password is issued", async || {
        rows(&harness, &sql).await == ["reset"]
    })
    .await;
    assert!(
        rows(
            &harness,
            &format!("SELECT principal_id FROM auth_password WHERE principal_id = '{principal}'")
        )
        .await
        .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn each_called_function_keeps_its_own_permission_and_a_reseller_stays_inside_its_subtree() {
    let site = Site::new();
    let harness = panel(&site).await;
    let accounts = harness.fixtures().accounts.clone();
    let before = footprint(&harness).await;

    let user = harness.call(Who::A1, PROVISION, new_user("byuser")).await;
    assert_eq!(user.error().expect("refused").key, "keel.error.level");
    let mut without = harness.principal(Who::Reseller).clone();
    without
        .grants
        .insert("hosting.user.manage".to_owned(), false);
    let unmanaged = harness
        .call_as_principal(&without, PROVISION, new_user("unmanaged"))
        .await;
    let error = unmanaged.error().expect("refused");
    assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
    assert_eq!(error.params["permission"], json!("hosting.user.manage"));
    let outside = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "outside", "password": PASSWORD, "parent": accounts.unrelated }),
        )
        .await;
    assert_eq!(outside.error().expect("refused").fields[0].path, "parent");
    let address = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "addressed", "password": PASSWORD, "email": "a@example.org" }),
        )
        .await;
    assert_eq!(
        address.error().expect("refused").code,
        ErrorCode::ForbiddenField
    );
    let mut tokenless = harness.principal(Who::Reseller).clone();
    tokenless
        .grants
        .insert("auth.token.manage".to_owned(), false);
    let grant = harness
        .call_as_principal(
            &tokenless,
            PROVISION,
            json!({ "login": "granted", "password": PASSWORD, "apiTokens": false }),
        )
        .await;
    refused(&grant, "apiTokens", "auth.error.grant_not_held");
    assert_eq!(footprint(&harness).await, before);

    let ceiling = harness
        .call(
            Who::Admin,
            "keel.limit.set",
            json!({ "account": accounts.reseller, "key": "hosting.site.max", "value": 5 }),
        )
        .await;
    assert!(ceiling.data().is_some(), "{:?}", ceiling.error());
    let before = footprint(&harness).await;
    for sites in [json!(6), Value::Null] {
        let above = harness
            .call(
                Who::Reseller,
                PROVISION,
                json!({ "login": "above", "password": PASSWORD, "sites": sites }),
            )
            .await;
        refused(&above, "sites", "keel.limit.error.above_max");
        assert_eq!(footprint(&harness).await, before);
    }
    let defaults = harness
        .call(Who::Reseller, "hosting.user.defaults", json!({}))
        .await;
    assert_eq!(data(&defaults)["sites"], json!(5));
    let fits = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "fits", "password": PASSWORD, "sites": 4, "databases": 10 }),
        )
        .await;
    let account = data(&fits)["accountId"]
        .as_str()
        .expect("an account")
        .to_owned();
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT parent_id || ' ' || (SELECT string_agg(key || '=' || value::text, ',' ORDER BY key) FROM keel_limit WHERE account_id = '{account}') FROM keel_account WHERE id = '{account}'"
            )
        )
        .await,
        [format!("{} hosting.site.max=4", accounts.reseller)]
    );
    harness.finish().await;
}

#[tokio::test]
async fn two_provisions_of_one_login_give_one_user_and_one_refusal() {
    let site = Site::new();
    let harness = panel(&site).await;
    let (first, second) = tokio::join!(
        harness.call(Who::Admin, PROVISION, new_user("twin")),
        harness.call(Who::Admin, PROVISION, new_user("twin")),
    );
    let (won, lost) = match (first.data(), second.data()) {
        (Some(_), None) => (first, second),
        (None, Some(_)) => (second, first),
        _ => panic!(
            "exactly one provision wins: {:?} {:?}",
            first.error(),
            second.error()
        ),
    };
    let error = lost.error().expect("refused");
    assert_ne!(error.code, ErrorCode::Internal, "{error:?}");
    assert_eq!(error.fields[0].path, "login", "{error:?}");
    assert_eq!(login_row(&harness, "twin").await.len(), 1);
    assert_eq!(
        rows(&harness, "SELECT name FROM hosting_user").await,
        ["hp_twin"]
    );
    assert!(won.data().is_some());
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_creates_only_on_a_free_name_and_never_takes_an_account_the_host_holds() {
    let site = Site::new();
    let harness = panel(&site).await;
    site.add_account("hp_bob", FIRST_UID + 5, &site.home("bob"));
    let id = create(&harness, Who::A1, "bob").await;
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT error || ' ' || on_host FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        ["hosting.user.error.exists false"]
    );
    let listed = harness.call(Who::A1, "hosting.user.list", json!({})).await;
    assert_eq!(data(&listed)["data"][0]["problem"], json!("exists"));
    assert_eq!(data(&listed)["data"][0]["signIn"], json!("none"));

    let theirs = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(
        theirs.error().expect("refused").key,
        "hosting.user.error.exists"
    );
    let told = harness
        .call(Who::Admin, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(
        told.error().expect("refused").key,
        "hosting.user.error.held"
    );
    assert!(!site.calls().iter().any(|call| call.starts_with("useradd ")));
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT state FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        ["error"]
    );

    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with("hp_bob:"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    let retried = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(data(&retried)["state"], json!("pending"));
    state_becomes(&harness, &id, "active").await;
    let again = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(
        again.error().expect("refused").key,
        "hosting.user.error.not_failed"
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_gives_a_row_a_login_and_changes_the_password_only_when_one_is_typed() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = create(&harness, Who::A1, "web").await;
    state_becomes(&harness, &id, "active").await;
    let values = harness
        .call(Who::Reseller, "hosting.user.values", json!({ "id": id }))
        .await;
    assert_eq!(data(&values)["owner"], json!(false));
    assert_eq!(data(&values)["login"], json!("web"));

    let elsewhere = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": id, "owner": false, "login": "a2", "password": PASSWORD }),
        )
        .await;
    refused(&elsewhere, "login", "keel.principal.error.login_exists");
    let made = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": id, "owner": false, "login": "web", "password": PASSWORD, "fullName": "Web" }),
        )
        .await;
    quiet(&made);
    let principal = data(&made)["principalId"]
        .as_str()
        .expect("a login")
        .to_owned();
    assert_eq!(data(&made)["fullName"], json!("Web"));
    let a1 = harness.fixtures().accounts.a1;
    assert_eq!(
        login_row(&harness, "web").await,
        [format!("{principal} {a1} user")]
    );

    let now = harness.clock().now();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO auth_session (id_hash, principal_id, account_id, kind, created_at, idle_until, absolute_until) VALUES ('held-session', $1, $2, 'session', $3, $3 + interval '1 hour', $3 + interval '1 day')",
            [principal.as_str().into(), a1.to_string().into(), now.into()],
        ))
        .await
        .expect("a session of the login");
    let hash = format!("SELECT hash FROM auth_password WHERE principal_id = '{principal}'");
    let held = rows(&harness, &hash).await;
    let open = "SELECT (revoked_at IS NULL)::text FROM auth_session WHERE id_hash = 'held-session'";
    let kept = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": id, "login": "web", "password": "", "comment": "kept" }),
        )
        .await;
    assert_eq!(data(&kept)["comment"], json!("kept"));
    assert_eq!(data(&kept)["fullName"], json!("Web"));
    assert_eq!(rows(&harness, &hash).await, held);
    assert_eq!(rows(&harness, open).await, ["true"]);
    let renewed = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": id, "password": RENEWED }),
        )
        .await;
    quiet(&renewed);
    assert_ne!(rows(&harness, &hash).await, held);
    assert_eq!(rows(&harness, open).await, ["false"]);
    let fixed = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": id, "login": "other" }),
        )
        .await;
    refused(&fixed, "login", "hosting.user.error.login_fixed");
    harness.finish().await;
}

#[tokio::test]
async fn deleting_a_provisioned_user_removes_its_account_and_a_gone_login_leaves_the_row() {
    let site = Site::new();
    let harness = panel(&site).await;
    let made = harness
        .call(Who::Reseller, PROVISION, new_user("gone"))
        .await;
    let id = data(&made)["id"].as_str().expect("an id").to_owned();
    let account = data(&made)["accountId"]
        .as_str()
        .expect("an account")
        .to_owned();
    state_becomes(&harness, &id, "active").await;
    let listed = harness
        .call(
            Who::Reseller,
            "hosting.user.list",
            json!({ "search": "gone" }),
        )
        .await;
    assert_eq!(data(&listed)["data"][0]["ownAccount"], json!(true));
    assert_eq!(data(&listed)["data"][0]["signIn"], json!("login"));

    let queued = harness
        .call(
            Who::Reseller,
            "keel.account.delete",
            json!({ "id": account }),
        )
        .await;
    let task: Id = data(&queued)["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    assert_eq!(state, TaskState::Done);
    eventually(
        "the system user of the deleted account is removed",
        async || site.passwd_line("hp_gone").is_none(),
    )
    .await;
    assert!(login_row(&harness, "gone").await.is_empty());
    assert!(
        rows(
            &harness,
            &format!("SELECT id FROM hosting_user WHERE id = '{id}'")
        )
        .await
        .is_empty()
    );

    let a2 = harness.fixtures().accounts.a2;
    let login = harness
        .call(
            Who::Admin,
            "keel.principal.create",
            json!({ "login": "orphan", "level": "user", "account": a2 }),
        )
        .await;
    let principal = data(&login)["id"].as_str().expect("a login").to_owned();
    let kept = harness
        .call(
            Who::Admin,
            "hosting.user.create",
            json!({ "name": "orphan", "account": a2, "principal": principal }),
        )
        .await;
    let kept = data(&kept)["id"].as_str().expect("an id").to_owned();
    let stranger = harness
        .call(
            Who::Admin,
            "hosting.user.create",
            json!({ "name": "stranger", "account": harness.fixtures().accounts.a1, "principal": principal }),
        )
        .await;
    refused(&stranger, "principal", "hosting.user.error.principal");
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM keel_principal WHERE id = $1",
            [principal.as_str().into()],
        ))
        .await
        .expect("the login is deleted");
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT name || ' ' || (principal_id IS NULL) FROM hosting_user WHERE id = '{kept}'"
            )
        )
        .await,
        ["hp_orphan true"]
    );
    harness.finish().await;
}

const CLOSE: &str = "hosting.user.close";

async fn provisioned(harness: &Harness, who: Who, login: &str) -> (String, String) {
    let made = harness.call(who, PROVISION, new_user(login)).await;
    let row = data(&made);
    (
        row["id"].as_str().expect("an id").to_owned(),
        row["accountId"].as_str().expect("an account").to_owned(),
    )
}

async fn account_state(harness: &Harness, account: &str) -> Vec<String> {
    rows(
        harness,
        &format!("SELECT state FROM keel_account WHERE id = '{account}'"),
    )
    .await
}

async fn task_done(harness: &Harness, reply: &Reply) {
    let task: Id = data(reply)["task"]["id"]
        .as_str()
        .expect("the task id")
        .parse()
        .expect("a ulid");
    let drain = harness
        .registry()
        .services()
        .get::<Drain>()
        .expect("the tasks module provides the drain");
    let state = tokio::time::timeout(PATIENCE, drain.wait(task))
        .await
        .expect("the job ends in time")
        .expect("the state is read");
    assert_eq!(state, TaskState::Done);
}

#[tokio::test]
async fn closing_a_user_deletes_its_account_only_when_the_server_finds_nothing_else_in_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let (duo, duo_account) = provisioned(&harness, Who::Reseller, "duo").await;
    let second = harness
        .call(
            Who::Reseller,
            "keel.principal.create",
            json!({ "login": "duo2", "level": "user", "account": duo_account }),
        )
        .await;
    data(&second);
    let (pair, pair_account) = provisioned(&harness, Who::Reseller, "pair").await;
    let other = harness
        .call(
            Who::Reseller,
            "hosting.user.create",
            json!({ "name": "pair2", "account": pair_account }),
        )
        .await;
    data(&other);
    let own = create(&harness, Who::Reseller, "mine").await;
    let loose = create(&harness, Who::A1, "loose").await;
    for (id, key) in [
        (&duo, "hosting.user.error.close_logins"),
        (&pair, "hosting.user.error.close_rows"),
        (&own, "hosting.user.error.close_own"),
        (&loose, "hosting.user.error.close_no_sign_in"),
    ] {
        let reply = harness
            .call(Who::Reseller, CLOSE, json!({ "id": id }))
            .await;
        assert_eq!(reply.error().expect("refused").key, key);
    }
    for account in [&duo_account, &pair_account] {
        assert_eq!(account_state(&harness, account).await, ["active"]);
    }
    let a1 = harness.fixtures().accounts.a1.to_string();
    assert_eq!(account_state(&harness, &a1).await, ["active"]);

    let (solo, solo_account) = provisioned(&harness, Who::Reseller, "solo").await;
    state_becomes(&harness, &solo, "active").await;
    let closed = harness
        .call(Who::Reseller, CLOSE, json!({ "id": solo }))
        .await;
    task_done(&harness, &closed).await;
    eventually(
        "the system user of the closed account is removed",
        async || site.passwd_line("hp_solo").is_none(),
    )
    .await;
    assert!(account_state(&harness, &solo_account).await.is_empty());
    assert!(login_row(&harness, "solo").await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn a_user_of_a_suspended_account_is_not_retried_and_one_made_meanwhile_is_locked() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    site.add_account("hp_bob", FIRST_UID + 5, &site.home("bob"));
    let bob = create(&harness, Who::A1, "bob").await;
    state_becomes(&harness, &bob, "error").await;
    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with("hp_bob:"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    let retried = harness
        .call(Who::Reseller, "hosting.user.repair", json!({ "id": bob }))
        .await;
    assert_eq!(
        retried.error().expect("refused").key,
        "hosting.user.error.out_of_service"
    );
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&resumed)["changed"], json!(true));

    site.hold("getent");
    let carl = create(&harness, Who::A1, "carl").await;
    eventually("the agent holds carl", async || site.held("getent")).await;
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    site.release("getent");
    state_becomes(&harness, &carl, "suspended").await;
    eventually("the user made meanwhile is locked", async || {
        site.locked("hp_carl")
    })
    .await;
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&resumed)["changed"], json!(true));
    state_becomes(&harness, &carl, "active").await;
    eventually("the resumed user is unlocked", async || {
        !site.locked("hp_carl")
    })
    .await;
    harness.finish().await;
}

const LINKS: &str = "SELECT string_agg(name || ':' || coalesce(principal_id, '-') || ':' || coalesce(full_name, '-') || ':' || coalesce(comment, '-') || ':' || shell, ',' ORDER BY name) FROM hosting_user";
const ADDRESSES: &str = "SELECT coalesce(string_agg(principal_id || ':' || value || ':' || (verified_at IS NOT NULL), ',' ORDER BY principal_id), '-') FROM auth_principal_address";

#[tokio::test]
async fn the_edit_form_saved_as_it_was_read_changes_nothing_and_refuses_nothing() {
    let site = Site::new();
    let harness = panel(&site).await;
    let made = harness
        .call(
            Who::Admin,
            PROVISION,
            json!({ "login": "plain", "email": "plain@example.org", "password": PASSWORD, "fullName": "Plain", "comment": "note", "sites": 3 }),
        )
        .await;
    let plain = data(&made)["id"].as_str().expect("an id").to_owned();
    let account = data(&made)["accountId"]
        .as_str()
        .expect("an account")
        .to_owned();
    let extra = harness
        .call(
            Who::Admin,
            "hosting.user.create",
            json!({ "name": "extra", "account": account }),
        )
        .await;
    let extra = data(&extra)["id"].as_str().expect("an id").to_owned();
    let a2 = harness.fixtures().accounts.a2;
    let login = harness
        .call(
            Who::Admin,
            "keel.principal.create",
            json!({ "login": "Anna.Lee@example.org", "level": "user", "account": a2 }),
        )
        .await;
    let principal = data(&login)["id"].as_str().expect("a login").to_owned();
    let anna = harness
        .call(
            Who::Admin,
            "hosting.user.create",
            json!({ "name": "anna", "account": a2, "principal": principal }),
        )
        .await;
    let anna = data(&anna)["id"].as_str().expect("an id").to_owned();
    let free = create(&harness, Who::A1, "free").await;
    for id in [&plain, &extra, &anna, &free] {
        state_becomes(&harness, id, "active").await;
    }
    let offered = harness
        .call(Who::Admin, "hosting.user.values", json!({ "id": free }))
        .await;
    assert_eq!(data(&offered)["owner"], json!(false));
    assert_eq!(data(&offered)["login"], json!("free"));
    assert_eq!(data(&offered)["certificates"], json!(true));
    assert_eq!(data(&offered)["apiTokens"], json!(false));
    let before = (
        footprint(&harness).await,
        rows(&harness, LINKS).await,
        rows(&harness, ADDRESSES).await,
    );
    for id in [&plain, &anna, &extra, &free] {
        let values = harness
            .call(Who::Admin, "hosting.user.values", json!({ "id": id }))
            .await;
        let read = data(&values).clone();
        let saved = harness.call(Who::Admin, "hosting.user.edit", read).await;
        assert!(saved.data().is_some(), "{id}: {:?}", saved.error());
        assert_eq!(
            (
                footprint(&harness).await,
                rows(&harness, LINKS).await,
                rows(&harness, ADDRESSES).await,
            ),
            before,
            "{id}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_with_the_owner_ticked_links_the_free_login_of_the_account_once() {
    let site = Site::new();
    let harness = panel(&site).await;
    let web = create(&harness, Who::A1, "web").await;
    let other = create(&harness, Who::A1, "other").await;
    let linked = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": web, "owner": true }),
        )
        .await;
    let a1 = harness.principal(Who::A1).id.to_string();
    assert_eq!(data(&linked)["principalId"], json!(a1));
    let again = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": other, "owner": true }),
        )
        .await;
    refused(&again, "owner", "hosting.user.error.no_owner");
    let typed = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": other, "certificates": true, "apiTokens": true }),
        )
        .await;
    refused(&typed, "apiTokens", "hosting.user.error.no_sign_in");
    let unticked = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": other, "certificates": false, "apiTokens": false }),
        )
        .await;
    assert!(unticked.data().is_some(), "{:?}", unticked.error());
    let named = harness
        .call(
            Who::Reseller,
            "hosting.user.edit",
            json!({ "id": other, "login": "Other.One", "password": PASSWORD }),
        )
        .await;
    refused(&named, "login", "hosting.user.error.name");
    harness.finish().await;
}

#[tokio::test]
async fn an_owner_linked_by_an_edit_keeps_its_rights_and_the_next_edit_may_change_them() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.principal(Who::A1).id;
    for (key, granted) in [
        ("hosting.certificate.manage", false),
        ("auth.token.manage", true),
    ] {
        let set = harness
            .call(
                Who::Admin,
                "auth.grant.set",
                json!({ "principal": a1, "key": key, "granted": granted }),
            )
            .await;
        assert!(set.data().is_some(), "{key}: {:?}", set.error());
    }
    let grants = format!(
        "SELECT key || ' ' || granted FROM auth_grant WHERE principal_id = '{a1}' ORDER BY key"
    );
    let held = rows(&harness, &grants).await;
    let web = create(&harness, Who::A1, "web").await;
    let read = async || {
        let values = harness
            .call(Who::Reseller, "hosting.user.values", json!({ "id": web }))
            .await;
        data(&values).clone()
    };
    let mut form = read().await;
    assert_eq!(form["ownerLogin"], json!(Who::A1.login()));
    assert_eq!(form["certificates"], json!(true));
    assert_eq!(form["apiTokens"], json!(false));
    form["owner"] = json!(true);
    let linked = harness.call(Who::Reseller, "hosting.user.edit", form).await;
    assert_eq!(data(&linked)["principalId"], json!(a1));
    assert_eq!(rows(&harness, &grants).await, held);

    let mut form = read().await;
    assert_eq!(form["owner"], json!(true));
    assert!(form["ownerLogin"].is_null());
    assert_eq!(form["certificates"], json!(false));
    assert_eq!(form["apiTokens"], json!(true));
    form["certificates"] = json!(true);
    let changed = harness.call(Who::Reseller, "hosting.user.edit", form).await;
    assert!(changed.data().is_some(), "{:?}", changed.error());
    assert_eq!(read().await["certificates"], json!(true));

    let http = harness.http().await;
    let edit = http
        .get(Who::Reseller, "/api/v1/functions/hosting.user.edit")
        .await
        .json();
    for field in ["certificates", "apiTokens"] {
        assert_eq!(
            edit["ui"]["fields"][field]["show_if"],
            json!({ "or": [{ "not": { "truthy": "owner" } }, { "empty": "ownerLogin" }] }),
            "{field}"
        );
    }
    http.stop().await.expect("the server stops");
    harness.finish().await;
}

#[tokio::test]
async fn a_user_reads_neither_the_comment_nor_the_login_rights_and_a_reseller_reads_them() {
    let site = Site::new();
    let harness = panel(&site).await;
    let made = harness
        .call(
            Who::Reseller,
            PROVISION,
            json!({ "login": "seen", "password": PASSWORD, "comment": "a note of the reseller" }),
        )
        .await;
    let id = data(&made)["id"].as_str().expect("an id").to_owned();
    let mut seen = harness.principal(Who::A1).clone();
    let login = rows(
        &harness,
        &format!("SELECT principal_id || ' ' || account_id FROM hosting_user WHERE id = '{id}'"),
    )
    .await;
    let (principal, account) = login[0].split_once(' ').expect("a login and an account");
    seen.id = principal.parse().expect("a login id");
    seen.account_id = account.parse().expect("an account id");
    seen.login = "seen".to_owned();
    for (function, params) in [
        ("hosting.user.values", json!({ "id": id })),
        ("hosting.user.get", json!({ "id": id })),
        ("hosting.user.list", json!({})),
    ] {
        let own = harness
            .call_as_principal(&seen, function, params.clone())
            .await;
        let mine = data(&own);
        let row = if function == "hosting.user.list" {
            mine["data"][0].clone()
        } else {
            mine.clone()
        };
        assert_eq!(row["id"], json!(id), "{function}");
        for hidden in [
            "comment",
            "login",
            "owner",
            "email",
            "certificates",
            "apiTokens",
            "sites",
        ] {
            assert!(
                row.get(hidden).is_none(),
                "{function} shows {hidden} to a user"
            );
        }
        let theirs = harness.call(Who::Reseller, function, params).await;
        let theirs = data(&theirs);
        let row = if function == "hosting.user.list" {
            theirs["data"]
                .as_array()
                .expect("rows")
                .iter()
                .find(|row| row["id"] == json!(id))
                .expect("the row")
                .clone()
        } else {
            theirs.clone()
        };
        assert_eq!(
            row["comment"],
            json!("a note of the reseller"),
            "{function}"
        );
        assert!(
            row.get("email").is_none(),
            "{function} shows email to a reseller"
        );
    }
    let values = harness
        .call(Who::Reseller, "hosting.user.values", json!({ "id": id }))
        .await;
    assert_eq!(data(&values)["login"], json!("seen"));
    assert_eq!(data(&values)["owner"], json!(true));
    assert_eq!(data(&values)["sites"], json!(10));
    let written = harness
        .call_as_principal(
            &seen,
            "hosting.user.edit",
            json!({ "id": id, "comment": "mine" }),
        )
        .await;
    assert_eq!(
        written.error().expect("refused").code,
        ErrorCode::ForbiddenField
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_administrator_alone_gives_the_shell_in_each_of_the_three_forms() {
    let site = Site::new();
    let harness = panel(&site).await;
    let kept = create(&harness, Who::A1, "kept").await;
    state_becomes(&harness, &kept, "active").await;
    let with_shell = |form: &str, shell: bool| match form {
        CREATE => json!({ "name": "made", "shell": shell }),
        EDIT => json!({ "id": kept, "shell": shell }),
        _ => json!({ "login": "lent", "password": PASSWORD, "shell": shell }),
    };
    for (who, form) in [
        (Who::A1, CREATE),
        (Who::A1, EDIT),
        (Who::Reseller, CREATE),
        (Who::Reseller, EDIT),
        (Who::Reseller, PROVISION),
    ] {
        for shell in [true, false] {
            let reply = harness.call(who, form, with_shell(form, shell)).await;
            let error = reply.error().expect("the shell is refused");
            assert_eq!(
                error.code,
                ErrorCode::ForbiddenField,
                "{who} {form} {shell}"
            );
            assert_eq!(error.fields.len(), 1, "{who} {form} {shell}: {error:?}");
            assert_eq!(error.fields[0].path, "shell", "{who} {form} {shell}");
        }
    }
    let above = harness
        .call(Who::A1, PROVISION, with_shell(PROVISION, true))
        .await;
    assert_eq!(above.error().expect("refused").key, "keel.error.level");
    assert_eq!(rows(&harness, SHELLS).await, ["hp_kept false"]);

    for form in [CREATE, EDIT, PROVISION] {
        let reply = harness.call(Who::Admin, form, with_shell(form, true)).await;
        assert_eq!(data(&reply)["shell"], json!(true), "{form}");
    }
    let plain = harness
        .call(Who::Reseller, PROVISION, new_user("plain"))
        .await;
    assert_eq!(data(&plain)["shell"], json!(false));
    assert_eq!(
        rows(&harness, SHELLS).await,
        [
            "hp_kept true",
            "hp_lent true",
            "hp_made true",
            "hp_plain false"
        ]
    );
    for (name, shell) in [
        ("hp_kept", ":/bin/bash"),
        ("hp_lent", ":/bin/bash"),
        ("hp_made", ":/bin/bash"),
        ("hp_plain", ":/usr/sbin/nologin"),
    ] {
        eventually(&format!("the host gives {name}{shell}"), async || {
            site.passwd_line(name)
                .is_some_and(|line| line.ends_with(shell))
        })
        .await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_without_the_shell_leaves_it_and_only_an_administrator_reads_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let given = create(&harness, Who::A1, "given").await;
    let bare = create(&harness, Who::A1, "bare").await;
    for id in [&given, &bare] {
        state_becomes(&harness, id, "active").await;
    }
    let edited = harness
        .call(Who::Admin, EDIT, json!({ "id": given, "shell": true }))
        .await;
    data(&edited);
    eventually("the shell of hp_given turns to bash", async || {
        site.passwd_line("hp_given")
            .is_some_and(|line| line.ends_with(":/bin/bash"))
    })
    .await;
    let calls = site.calls();
    for who in [Who::A1, Who::Reseller, Who::Admin] {
        for (id, shell) in [(&given, true), (&bare, false)] {
            let values = harness
                .call(who, "hosting.user.values", json!({ "id": id }))
                .await;
            let mut read = data(&values).clone();
            let listed = harness.call(who, "hosting.user.list", json!({})).await;
            let row = data(&listed)["data"]
                .as_array()
                .expect("rows")
                .iter()
                .find(|row| row["id"] == json!(id))
                .expect("the row");
            let seen = matches!(who, Who::Admin).then_some(json!(shell));
            assert_eq!(read.get("shell").cloned(), seen, "{who}");
            assert_eq!(row.get("shell").cloned(), seen, "{who}");

            read["fullName"] = json!(format!("Named by {who}"));
            let saved = harness.call(who, EDIT, read).await;
            assert_eq!(
                data(&saved)["fullName"],
                json!(format!("Named by {who}")),
                "{who}"
            );
            assert_eq!(data(&saved)["shell"], json!(shell), "{who}");
        }
    }
    let named = harness
        .call(
            Who::Admin,
            EDIT,
            json!({ "id": given, "fullName": "Given" }),
        )
        .await;
    assert_eq!(data(&named)["shell"], json!(true));
    for who in [Who::A1, Who::Reseller] {
        let by_shell = json!({ "sort": { "key": "shell", "dir": "desc" } });
        let unsorted = harness.call(who, "hosting.user.list", by_shell).await;
        refused(&unsorted, "sort.key", "keel.error.list.not_sortable");
        let by_shell = json!({ "filters": [{ "key": "shell", "value": "true" }] });
        let unfiltered = harness.call(who, "hosting.user.list", by_shell).await;
        refused(
            &unfiltered,
            "filters[0].key",
            "keel.error.list.not_filterable",
        );
    }
    let sorted = harness
        .call(
            Who::Admin,
            "hosting.user.list",
            json!({ "sort": { "key": "shell", "dir": "desc" } }),
        )
        .await;
    assert_eq!(data(&sorted)["data"][0]["id"], json!(given));
    assert_eq!(
        rows(&harness, SHELLS).await,
        ["hp_bare false", "hp_given true"]
    );
    tokio::time::sleep(SETTLE).await;
    assert_eq!(site.calls(), calls);
    harness.finish().await;
}

#[tokio::test]
async fn two_retries_at_once_make_one_attempt() {
    let site = Site::new();
    let harness = panel(&site).await;
    site.add_account("hp_twin", FIRST_UID + 5, &site.home("twin"));
    let id = create(&harness, Who::A1, "twin").await;
    state_becomes(&harness, &id, "error").await;
    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with("hp_twin:"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    let (first, second) = tokio::join!(
        harness.call(Who::A1, "hosting.user.repair", json!({ "id": id })),
        harness.call(Who::A1, "hosting.user.repair", json!({ "id": id })),
    );
    let lost = match (first.data(), second.data()) {
        (Some(_), None) => second,
        (None, Some(_)) => first,
        _ => panic!(
            "exactly one retry wins: {:?} {:?}",
            first.error(),
            second.error()
        ),
    };
    assert_eq!(
        lost.error().expect("refused").key,
        "hosting.user.error.not_failed"
    );
    state_becomes(&harness, &id, "active").await;
    tokio::time::sleep(SETTLE).await;
    let made: Vec<String> = site
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("useradd ") && call.ends_with(" hp_twin"))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_names_the_removal_command_only_for_an_account_the_agent_calls_ours() {
    let site = Site::new();
    let harness = panel(&site).await;
    site.add_account("hp_alien", 5000, &site.home("alien"));
    let id = create(&harness, Who::A1, "alien").await;
    state_becomes(&harness, &id, "error").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT error || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        ["host.error.policy false"]
    );
    let told = harness
        .call(Who::Admin, "hosting.user.repair", json!({ "id": id }))
        .await;
    let error = told.error().expect("refused");
    assert_eq!(error.key, "hosting.user.error.host", "{error:?}");
    let below = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(
        below.error().expect("refused").key,
        "hosting.user.error.exists"
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_untouched_form_of_a_reseller_without_api_tokens_or_certificates_is_not_refused() {
    let site = Site::new();
    let harness = panel(&site).await;
    let mut tokenless = harness.principal(Who::Reseller).clone();
    tokenless
        .grants
        .insert("auth.token.manage".to_owned(), false);
    let defaults = harness
        .call_as_principal(&tokenless, "hosting.user.defaults", json!({}))
        .await;
    let mut form = data(&defaults).clone();
    assert_eq!(form["apiTokens"], json!(true));
    let holder = harness
        .call(Who::Reseller, "hosting.user.defaults", json!({}))
        .await;
    assert_eq!(data(&holder)["apiTokens"], json!(false));
    form["login"] = json!("untouched");
    form["password"] = json!(PASSWORD);
    form.as_object_mut().expect("an object").remove("mailLink");
    let made = harness.call_as_principal(&tokenless, PROVISION, form).await;
    quiet(&made);
    assert!(made.data().is_some(), "{:?}", made.error());

    let mut bare = harness.principal(Who::Reseller).clone();
    bare.grants
        .insert("hosting.certificate.manage".to_owned(), false);
    let defaults = harness
        .call_as_principal(&bare, "hosting.user.defaults", json!({}))
        .await;
    let mut form = data(&defaults).clone();
    assert_eq!(form["certificates"], json!(true));
    assert_eq!(data(&holder)["certificates"], json!(true));
    form["login"] = json!("uncertified");
    form["password"] = json!(PASSWORD);
    let object = form.as_object_mut().expect("an object");
    object.remove("mailLink");
    let made = harness.call_as_principal(&bare, PROVISION, form).await;
    quiet(&made);
    assert!(made.data().is_some(), "{:?}", made.error());
    harness.finish().await;
}

#[tokio::test]
async fn an_edit_form_offers_a_user_without_a_sign_in_the_switches_of_a_new_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let holder = harness.principal(Who::Reseller).clone();
    let without = |key: &str| {
        let mut caller = holder.clone();
        caller.grants.insert(key.to_owned(), false);
        caller
    };
    for (name, caller, grants) in [
        ("held", holder.clone(), "auth.token.manage false"),
        ("tokenless", without("auth.token.manage"), "-"),
        (
            "uncertified",
            without("hosting.certificate.manage"),
            "auth.token.manage false",
        ),
    ] {
        let id = create(&harness, Who::A1, name).await;
        let defaults = harness
            .call_as_principal(&caller, "hosting.user.defaults", json!({}))
            .await;
        let values = harness
            .call_as_principal(&caller, "hosting.user.values", json!({ "id": id }))
            .await;
        let mut form = data(&values).clone();
        for field in ["certificates", "apiTokens"] {
            assert_eq!(form[field], data(&defaults)[field], "{name} {field}");
        }
        form["password"] = json!(PASSWORD);
        let made = harness
            .call_as_principal(&caller, "hosting.user.edit", form)
            .await;
        quiet(&made);
        assert!(made.data().is_some(), "{name}: {:?}", made.error());
        let principal = data(&made)["principalId"].as_str().expect("a login");
        assert_eq!(
            rows(
                &harness,
                &format!("SELECT coalesce(string_agg(key || ' ' || granted, ',' ORDER BY key), '-') FROM auth_grant WHERE principal_id = '{principal}'")
            )
            .await,
            [grants],
            "{name}"
        );
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_resume_that_comes_while_the_lock_is_on_its_way_waits_for_it_and_unlocks_after() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let id = create(&harness, Who::A1, "dora").await;
    state_becomes(&harness, &id, "active").await;
    site.hold("usermod");
    let suspended = harness
        .call(Who::Reseller, "keel.account.suspend", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&suspended)["changed"], json!(true));
    eventually("the lock reaches the agent", async || site.held("usermod")).await;
    let state = format!("SELECT state FROM hosting_user WHERE id = '{id}'");
    let resumed = harness
        .call(Who::Reseller, "keel.account.resume", json!({ "id": a1 }))
        .await;
    assert_eq!(data(&resumed)["changed"], json!(true));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        rows(&harness, &state).await,
        ["suspended"],
        "the resume did not wait for the lock that holds the row"
    );
    site.release("usermod");
    state_becomes(&harness, &id, "active").await;
    eventually("the resumed user is unlocked", async || {
        !site.locked("hp_dora")
            && site
                .calls()
                .iter()
                .any(|call| call.starts_with("usermod ") && call.contains("--unlock"))
    })
    .await;
    tokio::time::sleep(SETTLE).await;
    assert!(!site.locked("hp_dora"));
    harness.finish().await;
}
