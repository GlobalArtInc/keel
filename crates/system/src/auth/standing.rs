use keel_sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::{Db, Id, KeelError, Result};

pub const INACTIVE: &str = "auth.error.account_inactive";
const ACTIVE: &str = "active";

macro_rules! chain {
    () => {
        "ANY(string_to_array(btrim(own.path, '/'), '/') || own.id)"
    };
}

macro_rules! stands {
    ($principal:literal, $since:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM keel_principal p JOIN keel_account own ON own.id = p.account_id ",
            "WHERE p.id = ",
            $principal,
            " AND NOT EXISTS (SELECT 1 FROM keel_account up WHERE up.id = ",
            chain!(),
            " AND (up.state <> 'active'",
            $since,
            ")))"
        )
    };
}

const SESSION_STANDS: &str = stands!(
    "\"auth_session\".\"principal_id\"",
    " OR up.suspended_at >= \"auth_session\".\"created_at\""
);
const TOKEN_STANDS: &str = stands!("\"auth_token\".\"principal_id\"", "");
const STANDS: &str = concat!("SELECT ", stands!("$1", ""), " AS stands");
const HOLD: &str = concat!(
    "SELECT up.state FROM keel_principal p JOIN keel_account own ON own.id = p.account_id ",
    "JOIN keel_account up ON up.id = ",
    chain!(),
    " WHERE p.id = $1 ORDER BY length(up.path), up.id FOR SHARE OF up"
);

pub fn session_stands() -> SimpleExpr {
    Expr::cust(SESSION_STANDS)
}

pub fn token_stands() -> SimpleExpr {
    Expr::cust(TOKEN_STANDS)
}

pub fn inactive() -> KeelError {
    KeelError::forbidden(INACTIVE)
}

pub async fn stands(db: &Db, principal: Id) -> Result<bool> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            STANDS,
            [principal.to_string().into()],
        ))
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
    Ok(row.try_get("", "stands")?)
}

pub async fn admit(db: &Db, principal: Id) -> Result<()> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            HOLD,
            [principal.to_string().into()],
        ))
        .await?;
    if rows.is_empty() {
        return Err(inactive());
    }
    for row in rows {
        let state: String = row.try_get("", "state")?;
        if state != ACTIVE {
            return Err(inactive());
        }
    }
    Ok(())
}
