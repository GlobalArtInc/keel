use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use keel_testkit::{Harness, Who, tokio};

use crate::db::statements;
use crate::db_drops::{LOGINS, delete_login, gone_from, login, opens, turn};
use crate::db_network::refused;
use crate::db_remote::{answer, ready};
use crate::remote::{
    PASSWORD, WAITING_ROWS, can_log_in, clean, count, databases, execute, on_postgres, row_held,
    settled, waits_on_server,
};
use crate::support::{
    Site, composed, composed_data, create, data, eventually, panel, rows, state_becomes,
};

const CREATE: &str = "hosting.database.create";
const USER_CREATE: &str = "hosting.database.user.create";
const USER_EDIT: &str = "hosting.database.user.edit";
const USER_DELETE: &str = "hosting.database.user.delete";

async fn made(harness: &Harness, who: Who, function: &str, params: Value) -> String {
    let reply = harness.call(who, function, params).await;
    data(&reply)["id"].as_str().expect("an id").to_owned()
}

async fn state_of(harness: &Harness, table: &str, id: &str, state: &str) {
    let sql = format!("SELECT state FROM {table} WHERE id = '{id}'");
    eventually(&format!("{table} {id} in state {state}"), async || {
        rows(harness, &sql).await == [state]
    })
    .await;
}

fn name_lock(space: &str, server: &str, name: &str) -> String {
    let key = format!("{space}{server}:{name}");
    format!(
        "SELECT count(*)::text FROM pg_locks WHERE locktype = 'advisory' AND granted AND objsubid = 1 AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) AND classid::bigint = (hashtextextended('{key}', 0) >> 32) & 4294967295 AND objid::bigint = hashtextextended('{key}', 0) & 4294967295"
    )
}

async fn gone(harness: &Harness, login: &str) {
    let sql = format!("SELECT id FROM hosting_database_user WHERE id = '{login}'");
    eventually(
        "the row of the login goes once its server answered",
        async || rows(harness, &sql).await.is_empty(),
    )
    .await;
}

async fn users(harness: &Harness) -> (String, String) {
    let alice = create(harness, Who::A1, "alice").await;
    let bob = create(harness, Who::A2, "bob").await;
    state_becomes(harness, &alice, "active").await;
    state_becomes(harness, &bob, "active").await;
    (alice, bob)
}

#[tokio::test]
async fn a_late_drop_on_a_network_server_spares_the_database_another_account_made_under_its_name() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    let (alice, _) = users(&harness).await;
    let remote = on_postgres(&harness).await;
    let (alpha, orphan, zulu) = (
        remote.name("alpha"),
        remote.name("orphan"),
        remote.name("zulu"),
    );
    for name in [&alpha, &zulu] {
        let id = made(
            &harness,
            Who::A1,
            CREATE,
            json!({ "name": name, "server": remote.server }),
        )
        .await;
        state_of(&harness, "hosting_database", &id, "active").await;
    }
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO hosting_database (id, account_id, user_id, server_id, name, owner_role, state, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, 'active', now(), now())",
            [
                Id::generate().to_string().into(),
                a1.to_string().into(),
                alice.as_str().into(),
                remote.server.as_str().into(),
                orphan.as_str().into(),
                format!("{orphan}_owner").into(),
            ],
        ))
        .await
        .expect("a row made before its server answered on_host");

    let held = harness.db().begin().await.expect("a transaction");
    held.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("COMMENT ON DATABASE \"{alpha}\" IS 'held'"),
    ))
    .await
    .expect("the database alpha is held");
    let removed = harness
        .call(Who::Reseller, "keel.account.delete", json!({ "id": a1 }))
        .await;
    assert!(data(&removed)["task"]["id"].is_string(), "{removed:?}");
    waits_on_server(&harness, &remote, "DROP DATABASE").await;
    let theirs = made(
        &harness,
        Who::A2,
        CREATE,
        json!({ "name": orphan, "server": remote.server }),
    )
    .await;
    let lock = name_lock("hosting_database.database:", &remote.server, &orphan);
    eventually(
        "the create of the other account holds the name",
        async || count(&harness, &lock).await == "1",
    )
    .await;
    held.rollback().await.expect("the database alpha is let go");

    state_of(&harness, "hosting_database", &theirs, "active").await;
    eventually(
        "the late drops of the first account end with zulu",
        async || !databases(&harness, &remote).await.contains(&zulu),
    )
    .await;
    assert_eq!(databases(&harness, &remote).await, [orphan]);
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_right_on_its_way_to_a_network_server_holds_the_deletion_of_its_login() {
    let site = Site::new();
    let harness = panel(&site).await;
    users(&harness).await;
    let remote = on_postgres(&harness).await;
    let (shop, app, block) = (
        remote.name("shop"),
        remote.name("app"),
        remote.name("block"),
    );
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
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;

    let held = harness.db().begin().await.expect("a transaction");
    held.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("CREATE ROLE \"{block}_owner\""),
    ))
    .await
    .expect("the owner role of the blocker is held");
    let blocker = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": block, "server": remote.server }),
    )
    .await;
    waits_on_server(&harness, &remote, "CREATE ROLE").await;
    data(
        &harness
            .call(
                Who::A1,
                USER_EDIT,
                json!({ "id": login, "rights": [{ "database": base, "read": true }] }),
            )
            .await,
    );
    row_held(&harness, "hosting_database_user", &login).await;
    let (deleted, ()) = tokio::join!(
        harness.call(Who::A1, USER_DELETE, json!({ "ids": [login] })),
        async {
            eventually(
                "the deletion waits for the row the right holds",
                async || count(&harness, WAITING_ROWS).await == "1",
            )
            .await;
            held.rollback().await.expect("the blocker is let go");
        }
    );
    assert_eq!(data(&deleted)["deleted"], json!(1));

    state_of(&harness, "hosting_database", &blocker, "active").await;
    eventually("the login is dropped on its server", async || {
        can_log_in(&harness, &app).await.is_empty()
    })
    .await;
    gone(&harness, &login).await;
    assert_eq!(databases(&harness, &remote).await, [block, shop]);
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_login_being_deleted_keeps_its_name_and_no_database_made_meanwhile_grants_it() {
    let site = Site::new();
    let harness = panel(&site).await;
    users(&harness).await;
    let remote = on_postgres(&harness).await;
    let (shop, app) = (remote.name("shop"), remote.name("app"));
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;

    let held = harness.db().begin().await.expect("a transaction");
    held.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("CREATE ROLE \"{shop}_owner\""),
    ))
    .await
    .expect("the owner role is held");
    let base = made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": shop, "server": remote.server, "access": "existing", "existing": login }),
    )
    .await;
    waits_on_server(&harness, &remote, "CREATE ROLE").await;
    let deleted = harness
        .call(Who::A1, USER_DELETE, json!({ "ids": [login] }))
        .await;
    assert_eq!(data(&deleted)["deleted"], json!(1));
    let early = harness
        .call(
            Who::A2,
            USER_CREATE,
            json!({ "name": app, "server": remote.server, "password": PASSWORD }),
        )
        .await;
    let error = early
        .error()
        .expect("the name stays taken while its drop is on its way");
    assert_eq!(
        error.fields[0].key.as_deref(),
        Some("hosting.database.error.user_exists"),
        "{error:?}"
    );
    held.rollback().await.expect("the owner role is let go");

    state_of(&harness, "hosting_database", &base, "active").await;
    gone(&harness, &login).await;
    let theirs = made(
        &harness,
        Who::A2,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &theirs, "active").await;
    assert_eq!(can_log_in(&harness, &app).await, "true");
    let reached = format!("SELECT has_database_privilege('{app}', '{shop}', 'CONNECT')::text");
    assert_eq!(count(&harness, &reached).await, "false");
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn an_unlock_that_follows_a_lock_on_a_network_server_leaves_the_login_open() {
    let site = Site::new();
    let harness = panel(&site).await;
    let a1 = harness.fixtures().accounts.a1;
    users(&harness).await;
    let remote = on_postgres(&harness).await;
    let (app, block) = (remote.name("app"), remote.name("block"));
    let login = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": app, "server": remote.server, "password": PASSWORD }),
    )
    .await;
    state_of(&harness, "hosting_database_user", &login, "active").await;

    let held = harness.db().begin().await.expect("a transaction");
    held.execute(Statement::from_string(
        DbBackend::Postgres,
        format!("CREATE ROLE \"{block}_owner\""),
    ))
    .await
    .expect("the owner role of the blocker is held");
    made(
        &harness,
        Who::A1,
        CREATE,
        json!({ "name": block, "server": remote.server }),
    )
    .await;
    waits_on_server(&harness, &remote, "CREATE ROLE").await;
    for verb in ["suspend", "resume"] {
        let reply = harness
            .call(
                Who::Reseller,
                &format!("keel.account.{verb}"),
                json!({ "id": a1 }),
            )
            .await;
        assert_eq!(data(&reply)["changed"], json!(true));
        if verb == "suspend" {
            state_of(&harness, "hosting_database_user", &login, "suspended").await;
            row_held(&harness, "hosting_database_user", &login).await;
        }
    }
    eventually(
        "the resumption waits for the row the lock holds",
        async || count(&harness, WAITING_ROWS).await == "1",
    )
    .await;
    held.rollback().await.expect("the blocker is let go");

    state_of(&harness, "hosting_database_user", &login, "active").await;
    eventually("the login is open again", async || {
        can_log_in(&harness, &app).await == "true"
    })
    .await;
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn a_restart_locks_the_unfinished_logins_of_a_suspended_account_and_lets_them_be_deleted() {
    let site = Site::new();
    let harness = panel(&site).await;
    let remote = ready(&harness).await;
    let (dropping, making) = (remote.name("dropping"), remote.name("making"));
    let leaving = login(&harness, &remote, &dropping).await;
    let coming = login(&harness, &remote, &making).await;
    let near = made(
        &harness,
        Who::A1,
        USER_CREATE,
        json!({ "name": "hp_alice_late", "password": PASSWORD }),
    )
    .await;
    state_of(&harness, LOGINS, &near, "active").await;
    turn(&harness, "suspend").await;
    for (id, name, error) in [
        (&leaving, &dropping, "'hosting.database.error.dropping'"),
        (&coming, &making, "NULL"),
    ] {
        opens(&harness, name, "false").await;
        execute(&harness, &format!("ALTER ROLE \"{name}\" LOGIN")).await;
        execute(
            &harness,
            &format!("UPDATE hosting_database_user SET state = 'pending', error = {error} WHERE id = '{id}'"),
        )
        .await;
    }
    state_of(&harness, LOGINS, &near, "suspended").await;
    let locks = || {
        statements(&site)
            .iter()
            .filter(|line| *line == "ALTER USER 'hp_alice_late'@'localhost' ACCOUNT LOCK;")
            .count()
    };
    eventually("the local login is locked", async || locks() == 1).await;
    execute(
        &harness,
        &format!("UPDATE hosting_database_user SET state = 'pending' WHERE id = '{near}'"),
    )
    .await;
    settled(&harness, &remote).await;
    let key = harness.key().clone();
    let database = harness.stop().await;

    let harness = composed(&site)
        .section("hosting_database", json!({ "lock_pauses": [1, 1, 1] }))
        .key(key)
        .database(database)
        .boot()
        .await;
    eventually("the local login is locked again", async || locks() == 2).await;
    for (id, name) in [(&leaving, &dropping), (&coming, &making)] {
        assert_eq!(
            answer(&harness, LOGINS, id).await,
            "error hosting.database.error.interrupted true"
        );
        opens(&harness, name, "false").await;
    }
    turn(&harness, "resume").await;
    for (id, name) in [(&leaving, &dropping), (&coming, &making)] {
        opens(&harness, name, "true").await;
        delete_login(&harness, id).await;
        gone_from(&harness, LOGINS, id).await;
        assert_eq!(can_log_in(&harness, name).await, "");
    }
    clean(&harness, &remote).await;
    harness.finish().await;
}

#[tokio::test]
async fn of_a_new_database_and_turning_its_server_off_only_the_first_goes_through() {
    let site = Site::new();
    let harness = composed_data(&site).boot().await;
    let alice = create(&harness, Who::A1, "alice").await;
    state_becomes(&harness, &alice, "active").await;
    let create = async || {
        harness
            .call(Who::A1, CREATE, json!({ "name": "hp_alice_wp" }))
            .await
    };
    let off = async || {
        let ids = json!({ "ids": ["hosting.database:mariadb"] });
        harness.call(Who::Admin, "keel.component.off", ids).await
    };
    let hold = async || {
        let held = harness.db().begin().await.expect("a transaction");
        held.execute(Statement::from_string(
            DbBackend::Postgres,
            "SELECT id FROM hosting_database_server WHERE id = 'local' FOR UPDATE",
        ))
        .await
        .expect("the row of the server is held");
        held
    };
    let waiting = async |calls: &str| {
        eventually("the calls wait for the row of the server", async || {
            count(&harness, WAITING_ROWS).await == calls
        })
        .await;
    };

    let held = hold().await;
    let (made, late, ()) = tokio::join!(
        create(),
        async {
            waiting("1").await;
            off().await
        },
        async {
            waiting("2").await;
            held.rollback().await.expect("the row is let go");
        }
    );
    let base = data(&made)["id"].as_str().expect("an id").to_owned();
    assert_eq!(refused(&late).1, "hosting.database.engine.mariadb.in_use");
    state_of(&harness, "hosting_database", &base, "active").await;
    data(
        &harness
            .call(Who::A1, "hosting.database.delete", json!({ "ids": [base] }))
            .await,
    );
    gone_from(&harness, "hosting_database", &base).await;

    let held = hold().await;
    let (pressed, late, ()) = tokio::join!(
        off(),
        async {
            waiting("1").await;
            create().await
        },
        async {
            waiting("2").await;
            held.rollback().await.expect("the row is let go");
        }
    );
    assert_eq!(data(&pressed)["changed"], json!(true));
    assert_eq!(refused(&late).1, "hosting.database.error.engine_off");
    assert!(
        rows(&harness, "SELECT id FROM hosting_database")
            .await
            .is_empty()
    );
    eventually("mariadb stops", async || {
        site.path("stopped-mariadb").exists()
    })
    .await;
    harness.finish().await;
}
