use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, Value as DbValue};

use super::retire::descendants;
use super::session;

struct Credentials {
    hold: &'static str,
    links: [&'static str; 2],
    challenges: &'static str,
    unpoint: &'static str,
    sessions: &'static str,
    issuers: &'static str,
    remove: [&'static str; 8],
    unsign: &'static str,
}

macro_rules! doomed {
    ($account:literal, $held:literal) => {
        concat!(
            "WITH RECURSIVE doomed(id_hash) AS (",
            "SELECT id_hash FROM auth_session WHERE ",
            $account,
            "principal_id",
            $held,
            " OR actor_principal_id",
            $held,
            " OR link_principal_id",
            $held,
            " UNION ",
            "SELECT s.id_hash FROM auth_session s JOIN doomed d ON s.parent_id_hash = d.id_hash",
            ") "
        )
    };
}

macro_rules! credentials {
    ($account:literal, $held:literal) => {
        Credentials {
            hold: concat!(
                "SELECT principal_id FROM auth_password WHERE principal_id",
                $held,
                " ORDER BY principal_id FOR UPDATE"
            ),
            links: [
                concat!("DELETE FROM auth_identity WHERE principal_id", $held),
                concat!("DELETE FROM auth_passkey WHERE principal_id", $held),
            ],
            challenges: concat!("DELETE FROM auth_login_challenge WHERE principal_id", $held),
            unpoint: concat!(
                doomed!($account, $held),
                "UPDATE auth_session SET su_id_hash = NULL",
                " WHERE su_id_hash IN (SELECT id_hash FROM doomed)",
                " AND id_hash NOT IN (SELECT id_hash FROM doomed)"
            ),
            sessions: concat!(
                doomed!($account, $held),
                "DELETE FROM auth_session WHERE id_hash IN (SELECT id_hash FROM doomed)"
            ),
            issuers: concat!(
                "SELECT id FROM auth_token WHERE ",
                $account,
                "principal_id",
                $held,
                " OR link_principal_id",
                $held,
                " ORDER BY id FOR UPDATE"
            ),
            remove: [
                concat!(
                    "DELETE FROM auth_token WHERE ",
                    $account,
                    "principal_id",
                    $held,
                    " OR link_principal_id",
                    $held
                ),
                concat!(
                    "DELETE FROM auth_login_key WHERE principal_id",
                    $held,
                    " OR issued_by",
                    $held,
                    " OR link_principal_id",
                    $held
                ),
                concat!(
                    "DELETE FROM auth_grant WHERE ",
                    $account,
                    "principal_id",
                    $held
                ),
                concat!("DELETE FROM auth_mail_token WHERE principal_id", $held),
                concat!("DELETE FROM auth_recovery_code WHERE principal_id", $held),
                concat!("DELETE FROM auth_totp WHERE principal_id", $held),
                concat!("DELETE FROM auth_password WHERE principal_id", $held),
                concat!(
                    "DELETE FROM auth_principal_address WHERE principal_id",
                    $held
                ),
            ],
            unsign: concat!(
                "UPDATE auth_token SET signed_in_id = NULL WHERE signed_in_id",
                $held
            ),
        }
    };
}

const OF_ACCOUNT: Credentials = credentials!(
    "account_id = $1 OR ",
    " IN (SELECT id FROM keel_principal WHERE account_id = $1)"
);
const OF_PRINCIPALS: Credentials = credentials!("", " = ANY($1)");

const RELEASE_METHODS: &str = concat!(
    "UPDATE auth_method SET create_login = false, new_account_id = NULL, new_level = NULL,",
    " revision = nextval('auth_method_revision_seq'), updated_at = $2",
    " WHERE id IN (SELECT id FROM auth_method WHERE new_account_id = $1 ORDER BY id FOR UPDATE)"
);

macro_rules! subtree {
    () => {
        concat!(
            "(SELECT p.id FROM keel_principal p JOIN keel_account a ON a.id = p.account_id",
            " WHERE a.path LIKE (SELECT path FROM keel_account WHERE id = $1) || '%')"
        )
    };
}

const CLOSE: &str = concat!(
    "UPDATE auth_session SET revoked_at = $2, reason = $3 WHERE revoked_at IS NULL AND (",
    "(kind = 'session' AND principal_id IN ",
    subtree!(),
    ") OR actor_principal_id IN ",
    subtree!(),
    ")"
);

pub(super) async fn close_sessions(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let now = call.require::<dyn Clock>()?.now();
    let closed = call
        .tx()?
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            CLOSE,
            [
                account.as_str().into(),
                now.into(),
                session::REASON_SUSPENDED.into(),
            ],
        ))
        .await?
        .rows_affected();
    tracing::debug!(
        account,
        closed,
        "closed the sessions of a suspended account"
    );
    Ok(())
}

pub(super) async fn forget(call: Call<Id>) -> Result<()> {
    let account = call.params().to_string();
    let now = call.require::<dyn Clock>()?.now();
    let release = Statement::from_sql_and_values(
        DbBackend::Postgres,
        RELEASE_METHODS,
        [account.as_str().into(), now.into()],
    );
    let of = account.as_str().into();
    let removed = remove(call.tx()?, &OF_ACCOUNT, of, Some(release), now).await?;
    if let Some(task) = call.task() {
        task.log(&format!(
            "removed {removed} credential row(s) of account {account}"
        ))
        .await?;
    }
    Ok(())
}

pub(super) async fn forget_principals(call: Call<Vec<Id>>) -> Result<()> {
    let leaving: Vec<String> = call.params().iter().map(Id::to_string).collect();
    let principals = leaving.len();
    let now = call.require::<dyn Clock>()?.now();
    let removed = remove(call.tx()?, &OF_PRINCIPALS, leaving.into(), None, now).await?;
    tracing::debug!(principals, removed, "removed the credentials of principals");
    Ok(())
}

async fn remove(
    tx: &Db,
    credentials: &Credentials,
    of: DbValue,
    release: Option<Statement>,
    now: DateTime<Utc>,
) -> Result<u64> {
    run(tx, credentials.hold, &of).await?;
    if let Some(release) = release {
        tx.execute(release).await?;
    }
    let mut removed = 0;
    for sql in credentials.links {
        removed += run(tx, sql, &of).await?;
    }
    removed += run(tx, credentials.challenges, &of).await?;
    run(tx, credentials.unpoint, &of).await?;
    removed += run(tx, credentials.sessions, &of).await?;
    let issuers = tx
        .query_all(statement(credentials.issuers, &of))
        .await?
        .iter()
        .map(|row| row.try_get("", "id"))
        .collect::<Result<Vec<String>, _>>()?;
    descendants(tx, issuers, now).await?;
    for sql in credentials.remove {
        removed += run(tx, sql, &of).await?;
    }
    run(tx, credentials.unsign, &of).await?;
    Ok(removed)
}

async fn run(db: &Db, sql: &str, of: &DbValue) -> Result<u64> {
    Ok(db.execute(statement(sql, of)).await?.rows_affected())
}

fn statement(sql: &str, of: &DbValue) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, [of.clone()])
}
