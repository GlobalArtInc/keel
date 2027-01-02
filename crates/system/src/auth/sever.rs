use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::sea_orm::sea_query::{Expr, Query};
use keel_sdk::sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter};
use keel_sdk::{Db, Id, Result};

use super::entity::{login_challenge, session, token};
use super::retire::descendants;
use super::session::REASON_METHOD;

pub async fn of_method(
    tx: &Db,
    method: &str,
    principal: Option<Id>,
    now: DateTime<Utc>,
    keep: Option<&str>,
) -> Result<u64> {
    let principal = principal.map(|principal| principal.to_string());
    let principal = principal.as_deref();
    void_challenges(tx, method, principal, now).await?;
    let sessions = close_sessions(tx, method, principal, now, keep).await?;
    let tokens = revoke_tokens(tx, method, principal, now).await?;
    Ok(sessions + tokens)
}

async fn void_challenges(
    tx: &Db,
    method: &str,
    principal: Option<&str>,
    now: DateTime<Utc>,
) -> Result<()> {
    login_challenge::Entity::update_many()
        .col_expr(login_challenge::Column::UsedAt, Expr::value(now))
        .filter(login_challenge::Column::UsedAt.is_null())
        .filter(
            Condition::all()
                .add(login_challenge::Column::Method.eq(method))
                .add_option(principal.map(|id| login_challenge::Column::PrincipalId.eq(id))),
        )
        .exec(tx)
        .await?;
    Ok(())
}

async fn close_sessions(
    tx: &Db,
    method: &str,
    principal: Option<&str>,
    now: DateTime<Utc>,
    keep: Option<&str>,
) -> Result<u64> {
    let own = principal.map(|id| {
        Condition::all()
            .add(session::Column::PrincipalId.eq(id))
            .add(session::Column::ParentIdHash.is_null())
    });
    let opened = Condition::all()
        .add(session::Column::Method.eq(method))
        .add_option(own)
        .add_option(keep.map(|keep| session::Column::IdHash.ne(keep)));
    let under_another = keep.map(|keep| {
        Condition::any()
            .add(session::Column::ParentIdHash.is_null())
            .add(session::Column::ParentIdHash.ne(keep))
    });
    let children = session::Column::ParentIdHash.in_subquery(
        Query::select()
            .column(session::Column::IdHash)
            .from(session::Entity)
            .cond_where(opened.clone())
            .to_owned(),
    );
    let closed = close(tx, opened.add_option(under_another), now).await?;
    Ok(closed + close(tx, Condition::all().add(children), now).await?)
}

async fn close(tx: &Db, which: Condition, now: DateTime<Utc>) -> Result<u64> {
    Ok(session::Entity::update_many()
        .col_expr(session::Column::RevokedAt, Expr::value(now))
        .col_expr(session::Column::Reason, Expr::value(REASON_METHOD))
        .filter(session::Column::RevokedAt.is_null())
        .filter(which)
        .exec(tx)
        .await?
        .rows_affected)
}

async fn revoke_tokens(
    tx: &Db,
    method: &str,
    principal: Option<&str>,
    now: DateTime<Utc>,
) -> Result<u64> {
    let mut revoked = 0;
    loop {
        let round: Vec<String> = token::Entity::update_many()
            .col_expr(token::Column::RevokedAt, Expr::value(now))
            .filter(token::Column::RevokedAt.is_null())
            .filter(
                Condition::all()
                    .add(token::Column::Method.eq(method))
                    .add_option(principal.map(|id| token::Column::SignedInId.eq(id))),
            )
            .exec_with_returning(tx)
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        if round.is_empty() {
            return Ok(revoked);
        }
        revoked += round.len() as u64 + descendants(tx, round, now).await?;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use keel_sdk::sea_orm::{ConnectionTrait, TransactionTrait};
    use keel_testkit::{Harness, Who, tokio};

    use super::*;

    const OPEN: &str = "SELECT 'challenge ' || challenge_hash FROM auth_login_challenge WHERE used_at IS NULL \
         UNION ALL SELECT 'session ' || id_hash FROM auth_session WHERE revoked_at IS NULL \
         UNION ALL SELECT 'token ' || id FROM auth_token WHERE revoked_at IS NULL ORDER BY 1";

    const REOPEN: &str = "UPDATE auth_login_challenge SET used_at = NULL; \
         UPDATE auth_session SET revoked_at = NULL, reason = NULL; \
         UPDATE auth_token SET revoked_at = NULL; \
         DELETE FROM auth_token WHERE id = 'p-minted'";

    async fn seeded() -> Harness {
        let harness = Harness::new().module(&crate::auth::MODULE).boot().await;
        let (p, q) = (harness.principal(Who::A1), harness.principal(Who::A2));
        let (p, pa, q, qa) = (p.id, p.account_id, q.id, q.account_id);
        let end = "now() + interval '1 hour'";
        execute(
            &harness,
            &format!(
                "INSERT INTO auth_login_challenge (challenge_hash, principal_id, method, expires_at, \
                 created_at) VALUES ('p-github', '{p}', 'github', {end}, now()), \
                 ('q-github', '{q}', 'github', {end}, now()), \
                 ('p-password', '{p}', 'password', {end}, now()), ('p-older', '{p}', NULL, {end}, now());
                 INSERT INTO auth_session (id_hash, principal_id, account_id, method, parent_id_hash, \
                 kind, created_at, idle_until, absolute_until) VALUES \
                 ('p-github', '{p}', '{pa}', 'github', NULL, 'session', now(), {end}, {end}), \
                 ('p-github-su', '{q}', '{qa}', 'github', 'p-github', 'su', now(), {end}, {end}), \
                 ('p-second', '{p}', '{pa}', 'github', NULL, 'session', now(), {end}, {end}), \
                 ('p-second-su', '{q}', '{qa}', NULL, 'p-second', 'su', now(), {end}, {end}), \
                 ('q-github', '{q}', '{qa}', 'github', NULL, 'session', now(), {end}, {end}), \
                 ('q-github-su', '{p}', '{pa}', 'github', 'q-github', 'su', now(), {end}, {end}), \
                 ('p-password', '{p}', '{pa}', 'password', NULL, 'session', now(), {end}, {end}), \
                 ('p-key', '{p}', '{pa}', NULL, NULL, 'session', now(), {end}, {end});
                 INSERT INTO auth_token (id, token_hash, principal_id, account_id, method, signed_in_id, \
                 name, level, scope, ip_allow, created_at) VALUES \
                 ('p-github', 'p-github', '{p}', '{pa}', 'github', '{p}', 't', 'user', '\"full\"', '[]', now()), \
                 ('q-github', 'q-github', '{q}', '{qa}', 'github', '{q}', 't', 'user', '\"full\"', '[]', now()), \
                 ('p-under-su', 'p-under-su', '{q}', '{qa}', 'github', '{p}', 't', 'user', '\"full\"', '[]', now()), \
                 ('q-under-su', 'q-under-su', '{p}', '{pa}', 'github', '{q}', 't', 'user', '\"full\"', '[]', now()), \
                 ('p-password', 'p-password', '{p}', '{pa}', 'password', '{p}', 't', 'user', '\"full\"', '[]', now()), \
                 ('p-none', 'p-none', '{p}', '{pa}', NULL, NULL, 't', 'user', '\"full\"', '[]', now())"
            ),
        )
        .await;
        harness
    }

    async fn execute(harness: &Harness, sql: &str) {
        harness
            .db()
            .execute_unprepared(sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    #[tokio::test]
    async fn severing_a_method_ends_what_it_opened_for_one_login_or_all_but_the_kept_session() {
        let harness = seeded().await;
        let db = Db::from_connection(harness.db().clone());
        let p = harness.principal(Who::A1).id;
        let others = [
            "challenge p-older",
            "challenge p-password",
            "session p-key",
            "session p-password",
            "token p-none",
            "token p-password",
        ];
        let of_another = [
            "challenge q-github",
            "session q-github",
            "session q-github-su",
            "token q-github",
            "token q-under-su",
        ];
        let kept = ["session p-github", "session p-github-su"];
        for (principal, keep, count, left) in [
            (None, None, 10, vec![]),
            (Some(p), None, 6, of_another.to_vec()),
            (
                Some(p),
                Some("p-github"),
                4,
                [&of_another[..], &kept].concat(),
            ),
        ] {
            execute(&harness, REOPEN).await;
            let now = harness.clock().now();
            let ended = of_method(&db, "github", principal, now, keep)
                .await
                .expect("the method is severed");
            assert_eq!(ended, count, "{principal:?} {keep:?}");
            let mut expected = [&others[..], &left].concat();
            expected.sort_unstable();
            assert_eq!(harness.database().rows(OPEN).await, expected);
            let reasons = harness
                .database()
                .rows("SELECT DISTINCT reason FROM auth_session WHERE revoked_at IS NOT NULL")
                .await;
            assert_eq!(reasons, [REASON_METHOD]);
        }
        harness.finish().await;
    }

    #[tokio::test]
    async fn severing_a_method_ends_a_token_being_minted_from_a_session_or_a_token_of_it() {
        let harness = seeded().await;
        let db = Db::from_connection(harness.db().clone());
        let now = harness.clock().now();
        for source in [
            "SELECT 1 FROM auth_session WHERE id_hash = 'p-github' FOR SHARE",
            "SELECT 1 FROM auth_token WHERE id = 'p-github' FOR SHARE",
        ] {
            execute(&harness, REOPEN).await;
            let minting = harness.db().begin().await.expect("a transaction");
            minting
                .execute_unprepared(&format!(
                    "{source}; \
                     INSERT INTO auth_token (id, token_hash, principal_id, account_id, method, \
                     signed_in_id, name, level, scope, ip_allow, created_at) SELECT 'p-minted', \
                     'p-minted', principal_id, account_id, method, signed_in_id, name, level, scope, \
                     ip_allow, created_at FROM auth_token WHERE id = 'p-github'"
                ))
                .await
                .expect("a token is being minted");
            let (ended, ()) = tokio::join!(of_method(&db, "github", None, now, None), async {
                until_waiting(&harness).await;
                minting.commit().await.expect("the token is minted");
            });
            assert_eq!(ended.expect("the method is severed"), 11, "{source}");
            let live = harness
                .database()
                .rows("SELECT id FROM auth_token WHERE revoked_at IS NULL ORDER BY id")
                .await;
            assert_eq!(live, ["p-none", "p-password"], "{source}");
        }
        harness.finish().await;
    }

    #[tokio::test]
    async fn severing_a_method_ends_what_a_token_of_it_issued() {
        let harness = seeded().await;
        let db = Db::from_connection(harness.db().clone());
        let (p, q) = (harness.principal(Who::A1), harness.principal(Who::A2));
        execute(
            &harness,
            &format!(
                "INSERT INTO auth_login_key (key_hash, principal_id, issued_by, redirect, expires_at, \
                 created_at, parent_token_id) VALUES ('issued', '{q}', '{p}', '/', now(), now(), 'p-github');
                 UPDATE auth_session SET parent_token_id = 'p-github' WHERE id_hash = 'p-key'",
                p = p.id,
                q = q.id,
            ),
        )
        .await;
        let now = harness.clock().now();
        let ended = of_method(&db, "github", Some(p.id), now, None)
            .await
            .expect("the method is severed");
        assert_eq!(ended, 7);
        let left = harness
            .database()
            .rows(
                "SELECT key_hash FROM auth_login_key WHERE used_at IS NULL \
                 UNION ALL SELECT id_hash FROM auth_session WHERE id_hash = 'p-key' AND revoked_at IS NULL",
            )
            .await;
        assert!(left.is_empty(), "{left:?}");
        harness.finish().await;
    }

    async fn until_waiting(harness: &Harness) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let waiting = "SELECT pid::text FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'";
        while harness.database().rows(waiting).await.is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "nothing waited");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
