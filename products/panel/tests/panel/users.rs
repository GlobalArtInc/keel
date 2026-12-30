use std::fs;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::TimeDelta;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::types::{ErrorCode, Scope, TaskState};
use keel_system::tasks::api::Drain;
use keel_testkit::{Harness, Reply, Who, tokio};

use crate::support::{
    FIRST_UID, LAST_UID, PATIENCE, Site, chosen, create, data, eventually, panel, rows,
    state_becomes,
};

const REFUSE: &str = "
CREATE SEQUENCE refusals;
CREATE FUNCTION refuse_active() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.state = 'active' OR NEW.error = 'hosting.user.error.exists' THEN
        PERFORM nextval('refusals');
        RAISE EXCEPTION 'the outcome is lost';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER refuse_active BEFORE UPDATE ON hosting_user FOR EACH ROW EXECUTE FUNCTION refuse_active();
";
const OPTIONS: &str = "hosting.user.options";
const REMOVAL_ATTEMPTS: usize = 6;
const SETTLE: Duration = Duration::from_millis(500);
const REFUSALS: &str =
    "SELECT (CASE WHEN is_called THEN last_value ELSE 0 END)::text FROM refusals";

async fn left_pending(harness: &Harness, name: &str) -> String {
    harness
        .db()
        .execute_unprepared(REFUSE)
        .await
        .expect("the database refuses the outcome of a creation");
    let id = create(harness, Who::A1, name).await;
    eventually("the outcome of the creation is refused", async || {
        rows(harness, REFUSALS).await == ["1"]
    })
    .await;
    assert_eq!(outcome(harness, &id).await, ["pending - unknown"]);
    id
}

async fn accept_again(harness: &Harness) {
    harness
        .db()
        .execute_unprepared("DROP TRIGGER refuse_active ON hosting_user")
        .await
        .expect("the database takes the outcome again");
}

async fn outcome(harness: &Harness, id: &str) -> Vec<String> {
    rows(
        harness,
        &format!("SELECT state || ' ' || coalesce(error, '-') || ' ' || coalesce(on_host::text, 'unknown') FROM hosting_user WHERE id = '{id}'"),
    )
    .await
}

async fn in_time(harness: &Harness, id: &str, expected: &str) {
    eventually(&format!("{expected} without a person"), async || {
        harness.clock().advance(TimeDelta::minutes(2));
        outcome(harness, id).await == [expected]
    })
    .await;
}

async fn old_pending(harness: &Harness, name: &str) -> String {
    let id = Id::generate().to_string();
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_user (id, account_id, name, shell, state, created_at, updated_at) VALUES ($1, $2, $3, false, 'pending', $4, $4)",
            [
                id.as_str().into(),
                harness.fixtures().accounts.a1.to_string().into(),
                name.into(),
                harness.clock().now().into(),
            ],
        ))
        .await
        .expect("a pending row nobody creates");
    id
}

fn swap_account(site: &Site, name: &str) -> Option<String> {
    for file in ["passwd", "group"] {
        let kept: String = fs::read_to_string(site.path(file))
            .expect("the account file")
            .lines()
            .filter(|line| !line.starts_with(&format!("hp_{name}:")))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(site.path(file), kept).expect("the account file is written");
    }
    site.add_account(&format!("hp_{name}"), FIRST_UID + 5, &site.home(name));
    site.passwd_line(&format!("hp_{name}"))
}

async fn delete_leaves(harness: &Harness, site: &Site, id: &str, name: &str, line: Option<String>) {
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    tokio::time::sleep(SETTLE).await;
    assert_eq!(site.passwd_line(name), line);
    let calls = site.calls();
    assert!(
        !calls
            .iter()
            .any(|call| call.starts_with("userdel ") || call.starts_with("usermod ")),
        "{calls:?}"
    );
}

async fn retryable(harness: &Harness, id: &str) -> [Value; 2] {
    let listed = harness.call(Who::A1, "hosting.user.list", json!({})).await;
    let got = harness
        .call(Who::A1, "hosting.user.get", json!({ "id": id }))
        .await;
    [
        data(&listed)["data"][0]["retryable"].clone(),
        data(&got)["retryable"].clone(),
    ]
}

fn accounts_made(site: &Site, name: &str) -> usize {
    site.calls()
        .iter()
        .filter(|call| call.starts_with("useradd ") && call.ends_with(&format!(" {name}")))
        .count()
}

async fn account(harness: &Harness, verb: &str, account: Id) {
    let reply = harness
        .call(
            Who::Reseller,
            &format!("keel.account.{verb}"),
            json!({ "id": account }),
        )
        .await;
    assert_eq!(data(&reply)["changed"], json!(true), "{verb}");
}

async fn states(harness: &Harness) -> Vec<String> {
    rows(
        harness,
        "SELECT name || ' ' || state FROM hosting_user ORDER BY name",
    )
    .await
}

#[tokio::test]
async fn a_hosting_user_is_an_os_user_inside_the_uid_range_under_hp() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;

    let reply = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": "alice" }))
        .await;
    let created = data(&reply).clone();
    assert_eq!(created["name"], json!("hp_alice"));
    assert_eq!(created["accountId"], json!(a1.to_string()));
    assert_eq!(created["state"], json!("pending"));
    assert_eq!(created["uid"], Value::Null);
    let id = created["id"].as_str().expect("an id").to_owned();

    state_becomes(&harness, &id, "active").await;
    let home = site.home("alice");
    let got = harness
        .call(Who::A1, "hosting.user.get", json!({ "id": id }))
        .await;
    let uid = data(&got)["uid"].as_u64().expect("a uid");
    assert!((u64::from(FIRST_UID)..=u64::from(LAST_UID)).contains(&uid));
    assert_eq!(data(&got)["home"], json!(home.display().to_string()));
    assert_eq!(data(&got)["shell"], json!(false));
    assert!(home.is_dir());
    assert_eq!(
        site.passwd_line("hp_alice"),
        Some(format!(
            "hp_alice:x:{uid}:{uid}::{}:/usr/sbin/nologin",
            home.display()
        ))
    );
    assert_eq!(
        site.calls(),
        [
            format!("groupadd --gid {uid} hp_alice"),
            format!(
                "useradd --uid {uid} --gid {uid} --shell /usr/sbin/nologin --home-dir {} --create-home hp_alice",
                home.display()
            ),
        ]
    );

    let edited = harness
        .call(
            Who::Admin,
            "hosting.user.edit",
            json!({ "id": id, "shell": true }),
        )
        .await;
    assert_eq!(data(&edited)["shell"], json!(true));
    eventually("the shell of hp_alice turns to bash", async || {
        site.passwd_line("hp_alice")
            .is_some_and(|line| line.ends_with(":/bin/bash"))
    })
    .await;
    assert_eq!(
        site.calls().last().map(String::as_str),
        Some("usermod --shell /bin/bash hp_alice")
    );

    let taken = harness
        .call(Who::A2, "hosting.user.create", json!({ "name": "alice" }))
        .await;
    let error = taken.error().expect("the name is taken");
    assert_eq!(error.code, ErrorCode::Validation, "{error:?}");
    assert_eq!(error.fields[0].path, "name");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.user.error.exists")
    );
    let malformed = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": "bob;id" }))
        .await;
    assert_eq!(
        malformed.error().expect("the name is refused").code,
        ErrorCode::Validation
    );
    let theirs = harness.call(Who::A2, "hosting.user.list", json!({})).await;
    assert_eq!(data(&theirs)["total"], json!(0));
    let hidden = harness
        .call(Who::A2, "hosting.user.get", json!({ "id": id }))
        .await;
    assert!(hidden.error().is_some());

    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    eventually("hp_alice and its home are removed", async || {
        site.passwd_line("hp_alice").is_none() && !home.exists()
    })
    .await;
    assert!(
        site.calls()
            .contains(&"userdel --remove hp_alice".to_owned())
    );
    assert!(states(&harness).await.is_empty());
    harness.finish().await;
}

#[tokio::test]
async fn suspending_the_account_locks_its_users_and_deleting_removes_them() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let mine = [
        create(&harness, Who::A1, "alice").await,
        create(&harness, Who::A1, "bob").await,
    ];
    let theirs = create(&harness, Who::A2, "carol").await;
    for id in mine.iter().chain([&theirs]) {
        state_becomes(&harness, id, "active").await;
    }

    account(&harness, "suspend", a1).await;
    eventually(
        "the users of the suspended account are locked",
        async || site.locked("hp_alice") && site.locked("hp_bob"),
    )
    .await;
    assert!(!site.locked("hp_carol"));
    assert_eq!(
        states(&harness).await,
        ["hp_alice suspended", "hp_bob suspended", "hp_carol active"]
    );
    let calls = site.calls();
    for user in ["hp_alice", "hp_bob"] {
        assert!(
            calls.contains(&format!("usermod --lock --expiredate 1 {user}")),
            "{calls:?}"
        );
    }

    account(&harness, "resume", a1).await;
    eventually(
        "the users of the resumed account are unlocked",
        async || !site.locked("hp_alice") && !site.locked("hp_bob"),
    )
    .await;
    assert_eq!(
        states(&harness).await,
        ["hp_alice active", "hp_bob active", "hp_carol active"]
    );

    let queued = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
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
    let detail = harness
        .call(Who::Reseller, "task.get", json!({ "id": task }))
        .await;
    assert_eq!(state, TaskState::Done, "{}", data(&detail));
    assert!(
        data(&detail)["logTail"]
            .to_string()
            .contains(&format!("removed 2 hosting user(s) of account {a1}"))
    );
    eventually("the users of the deleted account are removed", async || {
        site.passwd_line("hp_alice").is_none()
            && site.passwd_line("hp_bob").is_none()
            && !site.home("alice").exists()
            && !site.home("bob").exists()
    })
    .await;
    assert!(site.passwd_line("hp_carol").is_some());
    assert!(site.home("carol").is_dir());
    assert_eq!(states(&harness).await, ["hp_carol active"]);
    harness.finish().await;
}

#[tokio::test]
async fn the_users_limit_is_enforced() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, 'hosting.users', '1'::jsonb)",
            [a1.to_string().into()],
        ))
        .await
        .expect("the limit of one user");

    let first = create(&harness, Who::A1, "first").await;
    state_becomes(&harness, &first, "active").await;
    let refused = harness
        .call(Who::A1, "hosting.user.create", json!({ "name": "second" }))
        .await;
    let error = refused.error().expect("the second user is over the limit");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(error.key, "keel.error.limit_exceeded");
    assert_eq!(error.params["limit"], json!("hosting.users"));
    assert_eq!(error.params["max"], json!(1));
    let theirs = create(&harness, Who::A2, "second").await;
    state_becomes(&harness, &theirs, "active").await;

    assert_eq!(
        rows(
            &harness,
            "SELECT name || ' ' || account_id FROM hosting_user ORDER BY name"
        )
        .await,
        [
            format!("hp_first {a1}"),
            format!("hp_second {}", harness.fixtures().accounts.a2),
        ]
    );
    let created = site
        .calls()
        .iter()
        .filter(|call| call.starts_with("useradd "))
        .count();
    assert_eq!(created, 2);
    harness.finish().await;
}

#[tokio::test]
async fn deleting_a_login_leaves_its_hosting_user_without_a_sign_in() {
    let site = Site::new();
    let harness = panel(&site).await;
    let account = harness.fixtures().accounts.a1;
    let login = harness
        .call(
            Who::Reseller,
            "keel.principal.create",
            json!({ "login": "shop", "level": "user", "account": account }),
        )
        .await;
    let login = data(&login)["id"].clone();
    let created = harness
        .call(
            Who::Reseller,
            "hosting.user.create",
            json!({ "name": "shop", "principal": login, "account": account }),
        )
        .await;
    let user = data(&created)["id"].as_str().expect("an id").to_owned();
    state_becomes(&harness, &user, "active").await;

    let deleted = harness
        .call(Who::A1, "keel.principal.delete", json!({ "ids": [login] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));

    let listed = harness.call(Who::A1, "hosting.user.list", json!({})).await;
    let row = &data(&listed)["data"][0];
    assert_eq!(
        (&row["id"], &row["state"], &row["signIn"]),
        (&json!(user), &json!("active"), &json!("none"))
    );
    assert_eq!(
        rows(
            &harness,
            "SELECT conrelid::regclass::text || ' ' || confdeltype::text FROM pg_constraint \
             WHERE contype = 'f' AND confrelid = 'keel_principal'::regclass \
             AND conrelid::regclass::text !~ '^(auth|settings|plugin)_'"
        )
        .await,
        ["hosting_user n"],
        "a product table that names a login empties the column by itself or contributes a lifecycle"
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_user_whose_outcome_the_database_lost_becomes_active_by_itself_with_the_account_it_made()
{
    let site = Site::new();
    let harness = panel(&site).await;
    let id = left_pending(&harness, "late").await;
    let line = site.passwd_line("hp_late").expect("the account is made");
    accept_again(&harness).await;
    in_time(&harness, &id, "active - true").await;
    assert_eq!(
        rows(
            &harness,
            &format!("SELECT uid::text FROM hosting_user WHERE id = '{id}'")
        )
        .await,
        [line.split(':').nth(2).expect("a uid")]
    );
    assert_eq!(accounts_made(&site, "hp_late"), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_never_takes_another_account_that_came_under_the_name_meanwhile() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = left_pending(&harness, "swap").await;
    let theirs = swap_account(&site, "swap");
    accept_again(&harness).await;
    in_time(&harness, &id, "error hosting.user.error.exists false").await;
    delete_leaves(&harness, &site, &id, "hp_swap", theirs).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_user_whose_outcome_is_lost_every_time_ends_in_error_and_a_person_finishes_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = left_pending(&harness, "stuck").await;
    in_time(&harness, &id, "error hosting.user.error.unfinished true").await;
    assert_eq!(rows(&harness, REFUSALS).await, ["6"]);
    accept_again(&harness).await;
    let retried = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(data(&retried)["state"], json!("pending"));
    state_becomes(&harness, &id, "active").await;
    assert_eq!(accounts_made(&site, "hp_stuck"), 1);
    harness.finish().await;
}

#[tokio::test]
async fn giving_up_on_a_name_another_account_took_never_removes_that_account() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = left_pending(&harness, "alien").await;
    let theirs = swap_account(&site, "alien");
    in_time(&harness, &id, "error hosting.user.error.unfinished false").await;
    delete_leaves(&harness, &site, &id, "hp_alien", theirs).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_old_pending_user_the_panel_remembers_nothing_of_is_created_by_itself() {
    let site = Site::new();
    let harness = panel(&site).await;
    let first = left_pending(&harness, "first").await;
    let second = old_pending(&harness, "hp_second").await;
    accept_again(&harness).await;
    in_time(&harness, &second, "active - true").await;
    in_time(&harness, &first, "active - true").await;
    assert_eq!(accounts_made(&site, "hp_second"), 1);
    harness.finish().await;
}

#[tokio::test]
async fn a_user_deleted_before_its_lost_outcome_is_retried_leaves_no_account_on_the_host() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = left_pending(&harness, "gone").await;
    let deleted = harness
        .call(Who::A1, "hosting.user.delete", json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    assert!(site.passwd_line("hp_gone").is_some());
    site.break_check("getent", true);
    let asked = site.lookups("hp_gone");
    eventually("a whole removal of the account fails", async || {
        harness.clock().advance(TimeDelta::minutes(2));
        site.lookups("hp_gone") >= asked + REMOVAL_ATTEMPTS
    })
    .await;
    site.break_check("getent", false);
    eventually("the account of the deleted user is removed", async || {
        harness.clock().advance(TimeDelta::minutes(2));
        site.passwd_line("hp_gone").is_none()
    })
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn a_person_retries_a_user_pending_for_over_a_minute_and_not_a_fresh_one() {
    let site = Site::new();
    let harness = panel(&site).await;
    let id = old_pending(&harness, "hp_idle").await;
    assert_eq!(retryable(&harness, &id).await, [json!(false), json!(false)]);
    let fresh = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(
        fresh.error().expect("refused").key,
        "hosting.user.error.not_failed"
    );
    harness
        .db()
        .execute_unprepared("UPDATE hosting_user SET updated_at = updated_at - interval '1 minute'")
        .await
        .expect("the row is a minute old");
    assert_eq!(retryable(&harness, &id).await, [json!(true), json!(true)]);
    let old = harness
        .call(Who::A1, "hosting.user.repair", json!({ "id": id }))
        .await;
    assert_eq!(data(&old)["state"], json!("pending"));
    state_becomes(&harness, &id, "active").await;
    harness.finish().await;
}

fn offered(reply: &Reply) -> Vec<(String, Option<String>)> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    data(reply)["data"]
        .as_array()
        .expect("the choices")
        .iter()
        .map(|choice| {
            let id = text(&choice["value"]).expect("an id");
            (id, choice.get("hint").and_then(text))
        })
        .collect()
}

#[tokio::test]
async fn the_choice_of_a_user_names_its_account_to_a_caller_of_several_accounts_alone() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    let bob = create(&harness, Who::A2, "bob").await;
    for id in [&alice, &bob] {
        state_becomes(&harness, id, "active").await;
    }
    let named = |id: &str, account: Option<&str>| (id.to_owned(), account.map(str::to_owned));
    let mut both = [named(&alice, Some("a1")), named(&bob, Some("a2"))];
    both.sort();
    for who in [Who::Admin, Who::Reseller] {
        let reply = harness.call(who, OPTIONS, json!({})).await;
        assert_eq!(offered(&reply), both, "{who}");
    }
    let own = harness.call(Who::A1, OPTIONS, json!({})).await;
    assert_eq!(offered(&own), [named(&alice, None)]);
    let asked = chosen(&harness, Who::A1, OPTIONS, &[&alice, &bob]).await;
    assert_eq!(asked, [alice.as_str()]);

    let mut token = harness.principal(Who::Admin).clone();
    token.scope = Scope::Functions(vec!["hosting.*".to_owned()]);
    let reply = harness.call_as_principal(&token, OPTIONS, json!({})).await;
    let mut unnamed = [named(&alice, None), named(&bob, None)];
    unnamed.sort();
    assert_eq!(offered(&reply), unnamed);
    harness.finish().await;
}
