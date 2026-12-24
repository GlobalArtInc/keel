use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keel_sdk::Registrar;
use keel_sdk::limit::Unit;
use keel_sdk::prelude::*;
use keel_sdk::system::LimitSource;
use keel_testkit::{Harness, Reply, Who, tokio};
use keel_types::ErrorCode;
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use serde_json::json;

const ITEMS: &str = "quota.items";
const SEATS: &str = "quota.seats";

static STAMPED: LazyLock<Mutex<Vec<String>>> = LazyLock::new(Mutex::default);

#[derive(Deserialize, Serialize, JsonSchema)]
struct Check {
    current: u64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Apply {
    account: Id,
    fail: bool,
}

static QUOTA: ModuleDef = ModuleDef {
    id: "quota",
    version: "0.1.0",
    sdk: keel_sdk::VERSION,
    requires: &[],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.contribute(LimitDef::new(ITEMS, Unit::Count).default(3).unlimited(true))
        .contribute(LimitDef::new(SEATS, Unit::Count).default(2))
        .function(
            function::<Check, Nothing>("quota.check")
                .kind(Kind::Action)
                .level(Level::User)
                .unowned()
                .handler(|call: Call<Check>| async move {
                    call.check_limit(ITEMS, call.params().current).await?;
                    let login = call.principal().login.clone();
                    call.after_commit(move |ctx| async move {
                        let row = ctx
                            .db()?
                            .query_one(Statement::from_string(
                                DbBackend::Postgres,
                                "SELECT count(*)::text AS n FROM keel_account",
                            ))
                            .await?
                            .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
                        let accounts: String = row.try_get("", "n")?;
                        STAMPED
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(format!("{login} {accounts}"));
                        Ok(())
                    });
                    Ok(Nothing {})
                }),
        )
        .function(
            function::<Apply, Nothing>("quota.apply")
                .kind(Kind::Action)
                .level(Level::Reseller)
                .unowned()
                .handler(|call: Call<Apply>| async move {
                    let account = call.params().account;
                    for key in [ITEMS, SEATS] {
                        call.invoke(
                            "keel.limit.set",
                            json!({ "account": account, "key": key, "value": 1 }),
                        )
                        .await?;
                    }
                    if call.params().fail {
                        return Err(KeelError::conflict("quota.error.refused"));
                    }
                    Ok(Nothing {})
                }),
        );
    Ok(())
}

fn code(reply: &Reply) -> Option<ErrorCode> {
    reply.error().map(|error| error.code)
}

async fn store(harness: &Harness, account: Id, value: Value) {
    harness
        .db()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO keel_limit (account_id, key, value) VALUES ($1, $2, $3) ON CONFLICT (account_id, key) DO UPDATE SET value = EXCLUDED.value",
            [account.to_string().into(), ITEMS.into(), value.into()],
        ))
        .await
        .expect("the limit is stored");
}

async fn check(harness: &Harness, who: Who, current: u64) -> Option<ErrorCode> {
    code(
        &harness
            .call(who, "quota.check", json!({ "current": current }))
            .await,
    )
}

#[tokio::test]
async fn a_limit_takes_its_default_the_tightest_value_up_the_path_and_null_as_unlimited() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();

    assert_eq!(check(&harness, Who::A1, 2).await, None);
    let refused = harness
        .call(Who::A1, "quota.check", json!({ "current": 3 }))
        .await;
    let error = refused.error().expect("the default of three is reached");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(error.key, "keel.error.limit_exceeded");
    assert_eq!(error.params["limit"], json!(ITEMS));
    assert_eq!(error.params["max"], json!(3));

    store(&harness, accounts.a1, json!(10)).await;
    assert_eq!(check(&harness, Who::A1, 9).await, None);
    assert_eq!(
        check(&harness, Who::A1, 10).await,
        Some(ErrorCode::LimitExceeded)
    );

    store(&harness, accounts.reseller, json!(5)).await;
    assert_eq!(
        check(&harness, Who::A1, 5).await,
        Some(ErrorCode::LimitExceeded)
    );
    assert_eq!(
        check(&harness, Who::A2, 5).await,
        Some(ErrorCode::LimitExceeded)
    );
    assert_eq!(check(&harness, Who::Unrelated, 2).await, None);
    assert_eq!(
        check(&harness, Who::Unrelated, 3).await,
        Some(ErrorCode::LimitExceeded)
    );

    store(&harness, accounts.unrelated, json!(null)).await;
    assert_eq!(check(&harness, Who::Unrelated, 1_000).await, None);
    harness.finish().await;
}

#[tokio::test]
async fn an_after_commit_hook_reads_through_the_pool_of_its_context() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let login = harness.principal(Who::A2).login.clone();
    assert_eq!(check(&harness, Who::A2, 0).await, None);
    let mut stamped = Vec::new();
    for _ in 0..100 {
        stamped = STAMPED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|line| line.starts_with(&format!("{login} ")))
            .cloned()
            .collect();
        if !stamped.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let accounts = harness
        .database()
        .rows("SELECT count(*)::text FROM keel_account")
        .await;
    assert_eq!(stamped, [format!("{login} {}", accounts[0])]);
    harness.finish().await;
}

#[tokio::test]
async fn a_module_stores_an_account_limit_and_null_only_where_the_limit_admits_unlimited() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let limits = harness
        .registry()
        .services()
        .get::<dyn LimitSource>()
        .expect("the kernel provides the limits");
    let db = Db::from_connection(harness.db().clone());
    let stored = || async {
        harness
            .database()
            .rows("SELECT account_id || ' ' || key || ' ' || value::text FROM keel_limit ORDER BY account_id, key")
            .await
    };

    limits
        .store(ITEMS, accounts.a1, Some(1), &db)
        .await
        .expect("a value is stored");
    assert_eq!(stored().await, [format!("{} {ITEMS} 1", accounts.a1)]);
    assert_eq!(check(&harness, Who::A1, 0).await, None);
    assert_eq!(
        check(&harness, Who::A1, 1).await,
        Some(ErrorCode::LimitExceeded)
    );
    assert_eq!(check(&harness, Who::Unrelated, 2).await, None);

    limits
        .store(ITEMS, accounts.a1, None, &db)
        .await
        .expect("null replaces the value");
    assert_eq!(stored().await, [format!("{} {ITEMS} null", accounts.a1)]);
    assert_eq!(check(&harness, Who::A1, 1_000).await, None);
    assert_eq!(
        limits.effective(ITEMS, accounts.a1, &db).await.unwrap(),
        None
    );

    limits
        .store(SEATS, accounts.a1, Some(7), &db)
        .await
        .expect("a value of a limit without unlimited is stored");
    assert_eq!(
        limits.effective(SEATS, accounts.a1, &db).await.unwrap(),
        Some(7)
    );
    for (key, value) in [(SEATS, None), ("quota.unknown", Some(1))] {
        let refused = limits
            .store(key, accounts.a2, value, &db)
            .await
            .expect_err("the value is refused");
        assert_eq!(refused.code(), ErrorCode::Internal);
        assert_eq!(refused.params()["limit"], json!(key));
    }
    assert_eq!(
        stored().await,
        [
            format!("{} {ITEMS} null", accounts.a1),
            format!("{} {SEATS} 7", accounts.a1),
        ]
    );
    harness.finish().await;
}

fn outcome(reply: &Reply) -> Value {
    match (reply.data(), reply.error()) {
        (Some(row), _) => {
            json!({ "own": row["own"], "effective": row["effective"], "max": row["max"] })
        }
        (None, Some(error)) => match error.fields.as_slice() {
            [field] => json!({ "field": field.path, "key": field.key, "params": field.params }),
            _ => json!({ "code": error.code, "key": error.key }),
        },
        (None, None) => Value::Null,
    }
}

async fn set(harness: &Harness, who: Who, account: Id, key: &str, choice: Value) -> Value {
    let mut params = json!({ "account": account, "key": key });
    params
        .as_object_mut()
        .expect("an object")
        .extend(choice.as_object().expect("an object").clone());
    outcome(&harness.call(who, "keel.limit.set", params).await)
}

fn field(field: &str, key: &str, params: Value) -> Value {
    json!({ "field": field, "key": key, "params": params })
}

fn stored(own: Value, effective: Value, max: Value) -> Value {
    json!({ "own": own, "effective": effective, "max": max })
}

#[tokio::test]
async fn keel_limit_get_reports_the_own_effective_and_ceiling_values_of_an_account_strictly_below_the_caller()
 {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    store(&harness, accounts.a1, json!(2)).await;

    let read = harness
        .call(
            Who::Reseller,
            "keel.limit.get",
            json!({ "account": accounts.a1 }),
        )
        .await;
    assert_eq!(
        read.data(),
        Some(&json!({
            "account": accounts.a1,
            "limits": [
                { "key": ITEMS, "unit": "count", "own": { "kind": "value", "value": 2 },
                  "effective": 2, "max": 3, "unlimited": false },
                { "key": SEATS, "unit": "count", "own": { "kind": "inherit" },
                  "effective": 2, "max": 2, "unlimited": false }
            ]
        })),
        "{:?}",
        read.error()
    );
    let admin = harness
        .call(
            Who::Admin,
            "keel.limit.get",
            json!({ "account": accounts.a1 }),
        )
        .await;
    let limits = &admin.data().expect("the admin reads")["limits"];
    assert_eq!(limits[0]["max"], Value::Null);
    assert_eq!(limits[0]["unlimited"], json!(true));
    assert_eq!(limits[1]["max"], Value::Null);
    assert_eq!(limits[1]["unlimited"], json!(false));

    let own = harness
        .call(
            Who::Reseller,
            "keel.limit.get",
            json!({ "account": accounts.reseller }),
        )
        .await;
    assert_eq!(
        own.error().map(|error| (error.code, error.key.as_str())),
        Some((ErrorCode::Conflict, "keel.limit.error.own_account"))
    );
    let foreign = harness
        .call(
            Who::Reseller,
            "keel.limit.get",
            json!({ "account": accounts.unrelated }),
        )
        .await;
    assert_eq!(code(&foreign), Some(ErrorCode::NotFound));
    let user = harness
        .call(Who::A1, "keel.limit.get", json!({ "account": accounts.a1 }))
        .await;
    assert_eq!(code(&user), Some(ErrorCode::Forbidden));
    harness.finish().await;
}

#[tokio::test]
async fn keel_limit_set_holds_a_reseller_under_its_parent_and_an_admin_under_stored_values_only() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let above = "keel.limit.error.above_max";
    let value = |value: u64| json!({ "kind": "value", "value": value });
    let cases = [
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 4 }),
            field("value", above, json!({ "limit": ITEMS, "max": 3 })),
        ),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "unlimited": true }),
            field("unlimited", above, json!({ "limit": ITEMS, "max": 3 })),
        ),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 3 }),
            stored(value(3), json!(3), json!(3)),
        ),
        (
            Who::Admin,
            accounts.reseller,
            ITEMS,
            json!({ "value": 10 }),
            stored(value(10), json!(10), Value::Null),
        ),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 10 }),
            stored(value(10), json!(10), json!(10)),
        ),
        (
            Who::Admin,
            accounts.a1,
            ITEMS,
            json!({ "value": 11 }),
            field("value", above, json!({ "limit": ITEMS, "max": 10 })),
        ),
        (
            Who::Admin,
            accounts.unrelated,
            ITEMS,
            json!({ "value": 100 }),
            stored(value(100), json!(100), Value::Null),
        ),
        (
            Who::Admin,
            accounts.unrelated,
            ITEMS,
            json!({ "unlimited": true }),
            stored(json!({ "kind": "unlimited" }), Value::Null, Value::Null),
        ),
        (
            Who::Admin,
            accounts.unrelated,
            SEATS,
            json!({ "unlimited": true }),
            field(
                "unlimited",
                "keel.limit.error.no_unlimited",
                json!({ "limit": SEATS, "max": null }),
            ),
        ),
    ];
    for (who, account, key, choice, expected) in cases {
        assert_eq!(
            set(&harness, who, account, key, choice.clone()).await,
            expected,
            "{who} {choice}"
        );
    }
    assert_eq!(check(&harness, Who::A1, 9).await, None);
    assert_eq!(
        check(&harness, Who::A1, 10).await,
        Some(ErrorCode::LimitExceeded)
    );
    assert_eq!(check(&harness, Who::Unrelated, 1_000).await, None);
    let inherited = set(
        &harness,
        Who::Admin,
        accounts.unrelated,
        ITEMS,
        json!({ "inherit": true }),
    )
    .await;
    assert_eq!(
        inherited,
        stored(json!({ "kind": "inherit" }), json!(3), Value::Null)
    );
    assert_eq!(
        check(&harness, Who::Unrelated, 3).await,
        Some(ErrorCode::LimitExceeded)
    );
    harness.finish().await;
}

#[tokio::test]
async fn keel_limit_set_refuses_an_ambiguous_choice_an_unknown_key_and_accounts_not_strictly_below()
{
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    harness
        .database()
        .rows(&format!(
            "UPDATE keel_account SET state = 'deleting' WHERE id = '{}' RETURNING state",
            accounts.a2
        ))
        .await;
    let choice = field("value", "keel.limit.error.choice", json!({}));
    let one = json!({ "value": 1 });
    let refusal = |code: &str, key: &str| json!({ "code": code, "key": key });
    let cases = [
        (Who::Reseller, accounts.a1, ITEMS, json!({}), choice.clone()),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 1, "inherit": true }),
            choice.clone(),
        ),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "unlimited": false }),
            choice.clone(),
        ),
        (
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 1, "unlimited": true }),
            choice,
        ),
        (
            Who::Reseller,
            accounts.a1,
            "quota.unknown",
            one.clone(),
            field(
                "key",
                "keel.limit.error.unknown",
                json!({ "limit": "quota.unknown" }),
            ),
        ),
        (
            Who::Reseller,
            accounts.reseller,
            ITEMS,
            one.clone(),
            refusal("conflict", "keel.limit.error.own_account"),
        ),
        (
            Who::Reseller,
            accounts.unrelated,
            ITEMS,
            one.clone(),
            refusal("not_found", "keel.error.not_found"),
        ),
        (
            Who::Admin,
            accounts.root,
            ITEMS,
            one.clone(),
            refusal("conflict", "keel.account.error.root_immutable"),
        ),
        (
            Who::Reseller,
            accounts.a2,
            ITEMS,
            one.clone(),
            refusal("conflict", "keel.account.error.deleting"),
        ),
        (
            Who::A1,
            accounts.a1,
            ITEMS,
            one,
            refusal("forbidden", "keel.error.level"),
        ),
    ];
    for (who, account, key, choice, expected) in cases {
        assert_eq!(
            set(&harness, who, account, key, choice.clone()).await,
            expected,
            "{who} {choice}"
        );
    }
    assert!(
        harness
            .database()
            .rows("SELECT key FROM keel_limit")
            .await
            .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn limits_set_through_invoke_share_the_callers_transaction_and_roll_back_with_it() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let stored = || async {
        harness
            .database()
            .rows("SELECT key || ' ' || value::text FROM keel_limit ORDER BY key")
            .await
    };
    let failed = harness
        .call(
            Who::Reseller,
            "quota.apply",
            json!({ "account": accounts.a2, "fail": true }),
        )
        .await;
    assert_eq!(code(&failed), Some(ErrorCode::Conflict));
    assert!(stored().await.is_empty());
    let applied = harness
        .call(
            Who::Reseller,
            "quota.apply",
            json!({ "account": accounts.a2, "fail": false }),
        )
        .await;
    assert!(applied.data().is_some(), "{:?}", applied.error());
    assert_eq!(stored().await, [format!("{ITEMS} 1"), format!("{SEATS} 1")]);
    harness.finish().await;
}

async fn lock_waits(harness: &Harness) -> usize {
    harness
        .database()
        .rows(
            "SELECT count(*)::text FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .await[0]
        .parse()
        .expect("a count")
}

async fn while_held<F: Future<Output = Value>>(harness: &Harness, sql: &str, waiting: F) -> Value {
    let held = harness.db().begin().await.expect("a transaction");
    held.execute_unprepared(sql)
        .await
        .expect("the change is held");
    let (answer, ()) = tokio::join!(waiting, async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while lock_waits(harness).await == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the call never waited"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held.commit().await.expect("the change commits");
    });
    answer
}

#[tokio::test]
async fn keel_limit_set_waits_for_a_change_of_the_parent_and_holds_to_the_lowered_ceiling() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    store(&harness, accounts.reseller, json!(10)).await;
    let lowered = format!(
        "SELECT id FROM keel_account WHERE id = '{reseller}' FOR NO KEY UPDATE; \
         UPDATE keel_limit SET value = '4' WHERE account_id = '{reseller}' AND key = '{ITEMS}'",
        reseller = accounts.reseller
    );
    let answer = while_held(
        &harness,
        &lowered,
        set(
            &harness,
            Who::Reseller,
            accounts.a1,
            ITEMS,
            json!({ "value": 8 }),
        ),
    )
    .await;
    assert_eq!(
        answer,
        field(
            "value",
            "keel.limit.error.above_max",
            json!({ "limit": ITEMS, "max": 4 })
        )
    );
    assert!(
        harness
            .database()
            .rows(&format!(
                "SELECT key FROM keel_limit WHERE account_id = '{}'",
                accounts.a1
            ))
            .await
            .is_empty()
    );
    harness.finish().await;
}

#[tokio::test]
async fn keel_limit_set_refuses_an_account_moved_while_it_waited() {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    let moved = format!(
        "UPDATE keel_account SET parent_id = '{unrelated}', \
         path = (SELECT path FROM keel_account WHERE id = '{unrelated}') || id || '/' WHERE id = '{a1}'",
        unrelated = accounts.unrelated,
        a1 = accounts.a1
    );
    let answer = while_held(
        &harness,
        &moved,
        set(
            &harness,
            Who::Admin,
            accounts.a1,
            ITEMS,
            json!({ "value": 2 }),
        ),
    )
    .await;
    assert_eq!(
        answer,
        json!({ "code": "conflict", "key": "keel.limit.error.moved" })
    );
    harness.finish().await;
}

#[tokio::test]
async fn keel_limit_set_takes_whole_numbers_up_to_the_largest_under_an_unlimited_parent_and_a_suspended_target()
 {
    let harness = Harness::new().module(&QUOTA).boot().await;
    let accounts = harness.fixtures().accounts.clone();
    store(&harness, accounts.reseller, Value::Null).await;
    let suspended = harness
        .call(
            Who::Admin,
            "keel.account.suspend",
            json!({ "id": accounts.a2 }),
        )
        .await;
    assert!(suspended.data().is_some(), "{:?}", suspended.error());
    let value = |value: u64| json!({ "kind": "value", "value": value });
    let cases = [
        (
            accounts.a1,
            json!({ "unlimited": true }),
            stored(json!({ "kind": "unlimited" }), Value::Null, Value::Null),
        ),
        (
            accounts.a1,
            json!({ "value": u64::MAX }),
            stored(value(u64::MAX), json!(u64::MAX), Value::Null),
        ),
        (
            accounts.a2,
            json!({ "value": 2 }),
            stored(value(2), json!(2), Value::Null),
        ),
    ];
    for (account, choice, expected) in cases {
        assert_eq!(
            set(&harness, Who::Reseller, account, ITEMS, choice.clone()).await,
            expected,
            "{choice}"
        );
    }
    for wrong in [json!(-1), json!(1.5), json!("3")] {
        let refused = harness
            .call(
                Who::Reseller,
                "keel.limit.set",
                json!({ "account": accounts.a1, "key": ITEMS, "value": wrong }),
            )
            .await;
        let error = refused
            .error()
            .unwrap_or_else(|| panic!("{wrong} was taken: {:?}", refused.data()));
        assert_eq!(error.code, ErrorCode::Validation, "{wrong}: {error:?}");
        assert!(
            error.fields.iter().any(|field| field.path == "value"),
            "{wrong}: {error:?}"
        );
    }
    assert_eq!(
        harness
            .database()
            .rows(&format!(
                "SELECT value::text FROM keel_limit WHERE account_id = '{}' AND key = '{ITEMS}'",
                accounts.a1
            ))
            .await,
        [u64::MAX.to_string()]
    );
    harness.finish().await;
}
