use std::time::Duration;

use keel_sdk::chrono::{DateTime, Duration as Span, Utc};
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::system::Caller;
use keel_system::auth::{SESSION_DAYS, SESSION_PRUNE_JOB};
use keel_system::cron::api::{Outcome, Scheduler};
use keel_system::notify::api::{Problems, Raise, Severity};
use keel_system::webhooks::DEAD_LETTER;
use keel_testkit::{Harness, Who, tokio};

const PATIENCE: Duration = Duration::from_secs(20);
const NOW: &str = "2026-09-15T10:00:00Z";
const MANY: i64 = 1_500;

fn ago(days: i64) -> String {
    let now: DateTime<Utc> = NOW.parse().expect("an instant");
    format!("'{}'", (now - Span::days(days)).to_rfc3339())
}

async fn boot() -> Harness {
    Harness::new()
        .module(&keel_system::cron::MODULE)
        .module(&keel_system::notify::MODULE)
        .module(&keel_system::webhooks::MODULE)
        .module(&keel_system::auth::MODULE)
        .clock(NOW.parse().expect("an instant"))
        .boot()
        .await
}

async fn execute(harness: &Harness, sql: &str) {
    harness
        .db()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn run(harness: &Harness, job: &str) {
    let scheduler = harness
        .registry()
        .services()
        .get::<Scheduler>()
        .expect("the cron module provides the scheduler");
    tokio::time::timeout(PATIENCE, async {
        while !scheduler.is_leader() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the leader takes the lock");
    let started = scheduler.run_now(job).await.expect("the job starts");
    let outcome = tokio::time::timeout(PATIENCE, scheduler.wait(started.run))
        .await
        .expect("the job ends in time")
        .expect("the outcome is read");
    assert_eq!(outcome, Outcome::Ok);
}

#[tokio::test]
async fn webhook_deliveries_go_after_thirty_days_and_take_a_dead_letter_nothing_is_left_of() {
    let harness = boot().await;
    let root = harness.fixtures().accounts.root;
    let (old, kept, new) = (
        ago(keel_system::webhooks::DELIVERY_DAYS + 1),
        ago(keel_system::webhooks::DELIVERY_DAYS),
        ago(1),
    );
    let caller = harness
        .registry()
        .services()
        .get::<dyn Caller>()
        .expect("the kernel provides the caller");
    for subscription in ["gone", "held"] {
        execute(
            &harness,
            &format!(
                "INSERT INTO webhook_subscription (id, account_id, principal_id, name, url, secret, \
                 events, enabled, created_at, created_by, updated_at) VALUES ('{subscription}', \
                 '{root}', '{root}', 'n', 'https://hooks.example', 's', '{{x.*}}', false, {old}, 'o', {old})"
            ),
        )
        .await;
        let raise =
            Raise::new(DEAD_LETTER, subscription, Severity::Warning).source("webhook.delivery");
        Problems::raise(caller.as_ref(), raise)
            .await
            .expect("the problem is raised");
    }
    let columns = "webhook_delivery (id, subscription_id, account_id, event_id, seq, type, attempt, \
                   state, next_at, created_at)";
    execute(
        &harness,
        &format!(
            "INSERT INTO {columns} SELECT 'many-' || n, 'gone', '{root}', 'many-' || n, n, 'x.y', 6, \
             'dead', {old}, {old} FROM generate_series(1, {MANY}) n; \
             INSERT INTO {columns} VALUES \
             ('waiting', 'held', '{root}', 'e1', 1, 'x.y', 0, 'pending', {old}, {old}), \
             ('thirty', 'gone', '{root}', 'e2', 2, 'x.y', 1, 'delivered', {kept}, {kept}), \
             ('dead', 'held', '{root}', 'e3', 3, 'x.y', 6, 'dead', {new}, {new})"
        ),
    )
    .await;
    run(&harness, keel_system::webhooks::PRUNE_JOB).await;
    let database = harness.database();
    assert_eq!(
        database
            .rows("SELECT id FROM webhook_delivery ORDER BY id")
            .await,
        ["dead", "thirty"]
    );
    assert_eq!(
        database
            .rows("SELECT subject FROM notify_problem WHERE cleared_at IS NULL")
            .await,
        ["held"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn deliveries_of_notifications_go_after_thirty_days() {
    let harness = boot().await;
    let (old, kept) = (
        ago(keel_system::notify::DELIVERY_DAYS + 1),
        ago(keel_system::notify::DELIVERY_DAYS),
    );
    let admin = harness.principal(Who::Admin);
    let (principal, account) = (admin.id, admin.account_id);
    execute(
        &harness,
        &format!(
            "INSERT INTO notify_channel (id, kind, name, enabled, config_json, created_at, created_by) \
             VALUES ('c', 'email', 'c', false, '{{}}', {old}, 'o'); \
             INSERT INTO notify_message (id, principal_id, account_id, key, params_json, level, source, \
             created_at) SELECT 'm' || n, '{principal}', '{account}', 'k', '{{}}', 'info', 'test', {old} \
             FROM generate_series(1, 2) n; \
             INSERT INTO notify_delivery (id, channel_id, channel, message_id, message_key, attempt, \
             state, next_at, created_at) VALUES ('old', 'c', 'c', 'm1', 'k', 6, 'failed', {old}, {old}), \
             ('thirty', 'c', 'c', 'm2', 'k', 1, 'sent', {kept}, {kept})"
        ),
    )
    .await;
    run(&harness, keel_system::notify::PRUNE_JOB).await;
    assert_eq!(
        harness
            .database()
            .rows("SELECT id FROM notify_delivery")
            .await,
        ["thirty"]
    );
    assert_eq!(
        harness
            .database()
            .rows("SELECT id FROM notify_message ORDER BY id")
            .await,
        ["m1", "m2"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn sessions_go_ninety_days_after_they_ended_and_a_parent_waits_for_its_delegated_one() {
    let harness = boot().await;
    let a1 = harness.principal(Who::A1);
    let (principal, account) = (a1.id, a1.account_id);
    let (start, old, kept, ahead) = (
        ago(SESSION_DAYS + 10),
        ago(SESSION_DAYS + 1),
        ago(SESSION_DAYS),
        ago(-1),
    );
    let session = |id: &str, idle: &str, revoked: &str, parent: &str| {
        format!(
            "('{id}', '{principal}', '{account}', 'session', {start}, {idle}, {ahead}, {revoked}, {parent})"
        )
    };
    let rows = [
        session("live", &ahead, "NULL", "NULL"),
        session("idle", &old, "NULL", "NULL"),
        session("idle-ninety", &kept, "NULL", "NULL"),
        session("revoked", &ahead, &old, "NULL"),
        session("revoked-ninety", &ahead, &kept, "NULL"),
        session("pair", &old, "NULL", "NULL"),
        session("pair-su", &old, "NULL", "'pair'"),
        session("waits", &old, "NULL", "NULL"),
        session("waits-su", &kept, "NULL", "'waits'"),
        session("stays", &ahead, "NULL", "NULL"),
        session("stays-su", &ahead, &old, "'stays'"),
    ]
    .join(", ");
    execute(
        &harness,
        &format!(
            "INSERT INTO auth_session (id_hash, principal_id, account_id, kind, created_at, idle_until, \
             absolute_until, revoked_at, parent_id_hash) VALUES {rows}; \
             UPDATE auth_session SET su_id_hash = id_hash || '-su' WHERE id_hash IN ('pair', 'waits', 'stays')"
        ),
    )
    .await;
    run(&harness, SESSION_PRUNE_JOB).await;
    assert_eq!(
        harness
            .database()
            .rows("SELECT id_hash || ' ' || coalesce(su_id_hash, '-') FROM auth_session ORDER BY id_hash COLLATE \"C\"")
            .await,
        [
            "idle-ninety -",
            "live -",
            "revoked-ninety -",
            "stays -",
            "waits waits-su",
            "waits-su -"
        ]
    );
    harness.finish().await;
}
