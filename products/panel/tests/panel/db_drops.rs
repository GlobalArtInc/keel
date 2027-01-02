use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel::types::ErrorCode;
use keel_testkit::{Harness, Who, tokio};

use crate::db_network::{grant_states, made, refused, state_of};
use crate::db_remote::{answer, answered, ready};
use crate::remote::{
    PASSWORD, Remote, can_log_in, clean, count, databases, execute, settled, waits_on_server,
};
use crate::support::{Site, composed, create, data, eventually, panel, rows, state_becomes};

const CREATE: &str = "hosting.database.create";
const DELETE: &str = "hosting.database.delete";
const REPAIR: &str = "hosting.database.repair";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_EDIT: &str = "hosting.database.user.edit";
const USER_APPLY: &str = "hosting.database.user.apply";
const USER_DELETE: &str = "hosting.database.user.delete";
const USER_REPAIR: &str = "hosting.database.user.repair";
const FORGET: &str = "hosting.database.forget";
const USER_FORGET: &str = "hosting.database.user.forget";
pub(crate) const LOGINS: &str = "hosting_database_user";

async fn gone(harness: &Harness, id: &str) {
    gone_from(harness, "hosting_database", id).await;
}

pub(crate) async fn gone_from(harness: &Harness, table: &str, id: &str) {
    let sql = format!("SELECT id FROM {table} WHERE id = '{id}'");
    eventually(&format!("the row {id} goes"), async || {
        rows(harness, &sql).await.is_empty()
    })
    .await;
}

pub(crate) async fn login(harness: &Harness, remote: &Remote, name: &str) -> String {
    let id = made(
        harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": name, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(harness, LOGINS, &id, "active").await;
    id
}

pub(crate) async fn delete_login(harness: &Harness, id: &str) {
    let deleted = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [id] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
}

pub(crate) async fn turn(harness: &Harness, verb: &str) {
    let a1 = harness.fixtures().accounts.a1;
    let turned = harness
        .call(
            Who::Reseller,
            &format!("keel.account.{verb}"),
            json!({ "id": a1 }),
        )
        .await;
    assert_eq!(data(&turned)["changed"], json!(true), "{verb}");
}

pub(crate) async fn opens(harness: &Harness, login: &str, open: &str) {
    eventually(&format!("{login} can log in: {open}"), async || {
        can_log_in(harness, login).await == open
    })
    .await;
}

#[tokio::test]
async fn a_network_database_keeps_its_row_until_the_drop_is_answered_and_a_failed_one_can_be_deleted_again()
 {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (held, other) = (remote.name("held"), remote.name("other"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": held, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;

    let hold = harness.db().begin().await.expect("a transaction");
    hold.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("COMMENT ON DATABASE \"{held}\" IS 'held'"),
    ))
    .await
    .expect("the database is held");
    let deleted = harness
        .call(Who::A1, DELETE, json!({ "ids": [base] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    waits_on_server(&harness, &remote, "DROP DATABASE").await;
    assert_eq!(
        answer(&harness, "hosting_database", &base).await,
        "pending hosting.database.error.dropping true"
    );
    let retried = harness.call(Who::A1, REPAIR, json!({ "id": base })).await;
    assert_eq!(
        refused(&retried),
        (
            ErrorCode::Conflict,
            "hosting.database.error.dropping".to_owned(),
            None
        )
    );
    let granted = harness
        .call(
            Who::A1,
            USER_CREATE,
            json!({ "name": remote.name("app"), "server": remote.server, "password": PASSWORD, "rights": [{ "database": base, "read": true }] }),
        )
        .await;
    assert_eq!(
        refused(&granted),
        (
            ErrorCode::Validation,
            "hosting.database.error.unready".to_owned(),
            Some("rights".to_owned())
        )
    );
    let twice = harness
        .call(Who::A1, DELETE, json!({ "ids": [base] }))
        .await;
    assert_eq!(data(&twice)["deleted"], json!(1));
    hold.rollback().await.expect("the database is let go");
    gone(&harness, &base).await;
    assert!(!databases(&harness, &remote).await.contains(&held));

    let owner = remote.name("someone");
    let kept = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": other, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &kept, "active").await;
    execute(&harness, &format!("CREATE ROLE \"{owner}\"")).await;
    execute(
        &harness,
        &format!("ALTER DATABASE \"{other}\" OWNER TO \"{owner}\""),
    )
    .await;
    data(
        &harness
            .call(Who::A1, DELETE, json!({ "ids": [kept] }))
            .await,
    );
    answered(
        &harness,
        "hosting_database",
        &kept,
        "error dbclient.error.owner true",
    )
    .await;
    execute(
        &harness,
        &format!("ALTER DATABASE \"{other}\" OWNER TO \"{other}_owner\""),
    )
    .await;
    data(
        &harness
            .call(Who::A1, DELETE, json!({ "ids": [kept] }))
            .await,
    );
    gone(&harness, &kept).await;
    assert!(databases(&harness, &remote).await.is_empty());
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn what_is_deleted_on_this_server_stays_in_sight_until_mariadb_answers_and_can_be_deleted_again()
 {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let shop = json!({ "name": "hp_alice_shop" });
    let base = made(&harness, Who::A1, CREATE, shop.clone()).await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let app = json!({ "name": "hp_alice_app", "password": PASSWORD });
    let login = made(&harness, Who::A1, USER_CREATE, app.clone()).await;
    state_of(&harness, LOGINS, &login, "active").await;
    let wanted = [
        (
            "hosting_database",
            DELETE,
            &base,
            CREATE,
            &shop,
            "hosting.database.error.exists",
        ),
        (
            LOGINS,
            USER_DELETE,
            &login,
            USER_CREATE,
            &app,
            "hosting.database.error.user_exists",
        ),
    ];
    for (table, delete, id, create, params, taken) in wanted {
        let ask = async || {
            let deleted = harness.call(Who::A1, delete, json!({ "ids": [id] })).await;
            assert_eq!(data(&deleted)["deleted"], json!(1), "{table}");
        };
        site.stop("mariadb");
        ask().await;
        answered(&harness, table, id, "error host.error.exec_failed true").await;
        let early = harness.call(Who::A1, create, params.clone()).await;
        assert_eq!(
            refused(&early),
            (
                ErrorCode::Validation,
                taken.to_owned(),
                Some("name".to_owned())
            )
        );

        site.start("mariadb");
        site.hold("mariadb");
        ask().await;
        eventually("the agent drops it", async || site.held("mariadb")).await;
        assert_eq!(
            answer(&harness, table, id).await,
            "pending hosting.database.error.dropping true"
        );
        ask().await;
        site.release("mariadb");
        gone_from(&harness, table, id).await;
        let after = made(&harness, Who::A1, create, params.clone()).await;
        state_of(&harness, table, &after, "active").await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn a_retry_of_a_deletion_that_did_not_end_goes_on_deleting_and_makes_nothing_again() {
    let site = Site::new();
    let harness = panel(&site).await;
    let (base, login) = pair(&harness).await;
    let made_before = creations(&site);
    site.stop("mariadb");
    for (table, delete, id) in [
        ("hosting_database", DELETE, &base),
        (LOGINS, USER_DELETE, &login),
    ] {
        let deleted = harness.call(Who::A1, delete, json!({ "ids": [id] })).await;
        assert_eq!(data(&deleted)["deleted"], json!(1), "{table}");
        answered(&harness, table, id, "error host.error.exec_failed true").await;
    }
    execute(
        &harness,
        "UPDATE hosting_database SET error = 'hosting.database.error.interrupted'",
    )
    .await;
    site.start("mariadb");
    for (table, repair, id) in [
        ("hosting_database", REPAIR, &base),
        (LOGINS, USER_REPAIR, &login),
    ] {
        let retried = harness.call(Who::A1, repair, json!({ "id": id })).await;
        assert_eq!(data(&retried)["state"], "pending", "{table}");
        assert_eq!(
            data(&retried)["error"],
            "hosting.database.error.dropping",
            "{table}"
        );
        gone_from(&harness, table, id).await;
    }
    assert_eq!(creations(&site), made_before);
    harness.finish().await;
}

#[tokio::test]
async fn an_administrator_forgets_only_what_this_server_refused_to_delete() {
    let site = Site::new();
    let harness = composed(&site)
        .module(&keel_system::audit::MODULE)
        .boot()
        .await;
    let (base, login) = pair(&harness).await;
    let right = json!([{ "login": "hp_alice_app", "database": "hp_alice_shop" }]);
    for (table, list, delete, forget, id, left) in [
        (
            "hosting_database",
            "hosting.database.list",
            DELETE,
            FORGET,
            &base,
            json!({ "id": base, "name": "hp_alice_shop", "databases": ["hp_alice_shop"], "logins": [], "rights": right }),
        ),
        (
            LOGINS,
            "hosting.database.user.list",
            USER_DELETE,
            USER_FORGET,
            &login,
            json!({ "id": login, "name": "hp_alice_app", "databases": [], "logins": ["hp_alice_app"], "rights": [] }),
        ),
    ] {
        let forgets = async |who: Who| harness.call(who, forget, json!({ "id": id })).await;
        let too_early = async || {
            assert_eq!(
                refused(&forgets(Who::Admin).await),
                (
                    ErrorCode::Conflict,
                    "hosting.database.error.delete_first".to_owned(),
                    None
                ),
                "{table}"
            );
        };
        let offered = async |who: Who| {
            let listed = harness.call(who, list, json!({})).await;
            data(&listed)["data"][0]["canForget"].clone()
        };
        let errs = async |error: &str| {
            execute(&harness, &format!("UPDATE {table} SET error = '{error}'")).await;
        };
        too_early().await;
        site.stop("mariadb");
        let deleted = harness.call(Who::A1, delete, json!({ "ids": [id] })).await;
        assert_eq!(data(&deleted)["deleted"], json!(1), "{table}");
        answered(&harness, table, id, "error host.error.exec_failed true").await;
        errs("hosting.database.error.interrupted").await;
        too_early().await;
        assert_eq!(offered(Who::Admin).await, json!(false), "{table}");

        errs("host.error.exec_failed").await;
        assert_eq!(offered(Who::Admin).await, json!(true), "{table}");
        assert_eq!(offered(Who::A1).await, json!(false), "{table}");
        for who in [Who::A1, Who::Reseller] {
            let reply = forgets(who).await;
            assert_eq!(
                reply.error().expect("a refusal").code,
                ErrorCode::Forbidden,
                "{table}"
            );
        }
        let sent = asked(&site);
        assert_eq!(data(&forgets(Who::Admin).await)["deleted"], json!(1));
        gone_from(&harness, table, id).await;
        let named = format!(
            "SELECT (params_redacted->'forgotten')::text FROM audit_call WHERE function = '{forget}' AND subject = '{id}' AND status = 'committed' AND params_redacted->'forgotten' IS NOT NULL"
        );
        eventually("the audit names what was forgotten", async || {
            rows(&harness, &named).await.len() == 1
        })
        .await;
        let told: Value = keel::sdk::serde_json::from_str(&rows(&harness, &named).await[0])
            .expect("the audit row");
        assert_eq!(told, left);
        assert_eq!(asked(&site), sent, "{table}");
        site.start("mariadb");
    }
    harness.finish().await;
}

fn asked(site: &Site) -> usize {
    site.calls()
        .iter()
        .filter(|call| call.starts_with("mariadb "))
        .count()
}

async fn pair(harness: &Harness) -> (String, String) {
    let alice = create(harness, Who::A1, "alice").await;
    state_becomes(harness, &alice, "active").await;
    let base = made(harness, Who::A1, CREATE, json!({ "name": "hp_alice_shop" })).await;
    state_of(harness, "hosting_database", &base, "active").await;
    let login = made(
        harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": "hp_alice_app", "password": PASSWORD, "databases": [base] }),
    )
    .await;
    state_of(harness, LOGINS, &login, "active").await;
    (base, login)
}

fn creations(site: &Site) -> Vec<String> {
    site.calls()
        .into_iter()
        .filter(|call| call.starts_with("CREATE DATABASE ") || call.starts_with("CREATE USER "))
        .collect()
}

#[tokio::test]
async fn an_edit_keeps_the_rights_it_does_not_name_and_refuses_a_login_that_failed() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server }),
    )
    .await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD, "rights": [{ "database": base, "read": true }] }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let connect = format!("SELECT has_database_privilege('{app}', '{shop}', 'CONNECT')::text");

    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "password": "another long pass" }),
            )
            .await,
    );
    assert_eq!(
        grant_states(&harness, &login).await,
        ["active truefalsefalse"]
    );
    settled(&harness, &remote).await;
    assert_eq!(
        grant_states(&harness, &login).await,
        ["active truefalsefalse"]
    );
    assert_eq!(count(&harness, &connect).await, "true");

    execute(
        &harness,
        &format!("UPDATE hosting_database SET state = 'error', error = 'dbclient.error.timeout' WHERE id = '{base}'"),
    )
    .await;
    data(
        &harness
            .call(Who::A1, USER_APPLY, json!({ "id": login }))
            .await,
    );
    eventually("the right of a database not ready says so", async || {
        rows(
            &harness,
            &format!("SELECT state || ' ' || coalesce(error, '-') FROM hosting_database_grant WHERE database_user_id = '{login}'"),
        )
        .await
            == ["error hosting.database.error.database_unusable"]
    })
    .await;

    execute(
        &harness,
        &format!("UPDATE hosting_database_user SET state = 'error', error = 'dbclient.error.timeout' WHERE id = '{login}'"),
    )
    .await;
    let edited = harness
        .call(
            Who::A1,
            USER_EDIT,
            json!({ "id": login, "password": "a third long pass" }),
        )
        .await;
    assert_eq!(
        refused(&edited),
        (
            ErrorCode::Conflict,
            "hosting.database.error.repair_first".to_owned(),
            None
        )
    );
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_local_login_without_a_right_cannot_move_its_addresses() {
    let site = Site::new();
    let harness = panel(&site).await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": "hp_alice_app", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;
    let moved = harness
        .call(
            Who::A1,
            USER_EDIT,
            json!({ "id": login, "hosts": ["localhost", "10.0.0.6"] }),
        )
        .await;
    assert_eq!(
        refused(&moved),
        (
            ErrorCode::Validation,
            "hosting.database.error.hosts_alone".to_owned(),
            Some("hosts".to_owned())
        )
    );
    assert_eq!(
        rows(
            &harness,
            &format!(
                "SELECT array_to_string(hosts, ',') FROM hosting_database_user WHERE id = '{login}'"
            )
        )
        .await,
        ["localhost"]
    );

    let base = made(&harness, Who::A1, CREATE, json!({ "name": "hp_alice_wp" })).await;
    state_of(&harness, "hosting_database", &base, "active").await;
    let given = harness
        .call(
            Who::A1,
            USER_EDIT,
            json!({ "id": login, "rights": [{ "database": base, "read": true }] }),
        )
        .await;
    data(&given);
    eventually("the right is given", async || {
        grant_states(&harness, &login).await == ["active truefalsefalse"]
    })
    .await;
    execute(
        &harness,
        &format!("UPDATE hosting_database SET state = 'error', error = 'host.error.timeout' WHERE id = '{base}'"),
    )
    .await;
    let unusable = harness
        .call(
            Who::A1,
            USER_EDIT,
            json!({ "id": login, "hosts": ["localhost", "10.0.0.6"] }),
        )
        .await;
    assert_eq!(refused(&unusable), refused(&moved));
    execute(
        &harness,
        &format!("UPDATE hosting_database SET state = 'active', error = NULL WHERE id = '{base}'"),
    )
    .await;
    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "hosts": ["localhost"] }),
            )
            .await,
    );
    harness.finish().await;
}

#[tokio::test]
async fn a_login_gone_from_its_server_is_deleted_and_one_that_cannot_be_looked_up_is_kept() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let app = remote.name("app");
    let id = login(&harness, &remote, &app).await;
    let maintenance = |name: &str| {
        format!(
            "UPDATE hosting_database_server SET maintenance_db = '{name}' WHERE id = '{}'",
            remote.server
        )
    };
    execute(&harness, &maintenance(&remote.name("nowhere"))).await;
    delete_login(&harness, &id).await;
    answered(&harness, LOGINS, &id, "error dbclient.error.not_found true").await;
    assert_eq!(can_log_in(&harness, &app).await, "true");
    execute(&harness, &maintenance("postgres")).await;
    execute(&harness, &format!("DROP ROLE \"{app}\"")).await;
    delete_login(&harness, &id).await;
    gone_from(&harness, LOGINS, &id).await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_suspension_reaches_a_login_whose_drop_is_on_its_way_and_then_fails() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (app, schema) = (remote.name("app"), remote.name("schema"));
    let id = login(&harness, &remote, &app).await;
    let hold = harness.db().begin().await.expect("a transaction");
    hold.execute(Statement::from_string(
        DbBackend::Postgres,
        format!(
            "SELECT pg_advisory_xact_lock(hashtextextended('hosting_database.user:{}:{app}', 0))",
            remote.server
        ),
    ))
    .await
    .expect("the name is held");
    let waiting = async |hooks: &str| {
        eventually(&format!("{hooks} hooks wait for the name"), async || {
            count(
                &harness,
                "SELECT count(*)::text FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
            )
            .await
                == hooks
        })
        .await;
    };
    delete_login(&harness, &id).await;
    waiting("1").await;
    execute(
        &harness,
        &format!("CREATE SCHEMA \"{schema}\" AUTHORIZATION \"{app}\""),
    )
    .await;
    turn(&harness, "suspend").await;
    waiting("2").await;
    assert_eq!(
        answer(&harness, LOGINS, &id).await,
        "pending hosting.database.error.dropping true"
    );
    hold.rollback().await.expect("the name is let go");
    answered(&harness, LOGINS, &id, "error dbclient.error.owns true").await;
    opens(&harness, &app, "false").await;
    turn(&harness, "resume").await;
    opens(&harness, &app, "true").await;
    settled(&harness, &remote).await;
    assert_eq!(
        answer(&harness, LOGINS, &id).await,
        "error dbclient.error.owns true"
    );
    execute(&harness, &format!("DROP SCHEMA \"{schema}\"")).await;
    delete_login(&harness, &id).await;
    gone_from(&harness, LOGINS, &id).await;
    assert_eq!(can_log_in(&harness, &app).await, "");
    clean(&harness, &remote).await;
    harness.finish().await;
}
