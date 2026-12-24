use keel_sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::{Db, Id, KeelError, Result};

pub const INACTIVE: &str = "auth.error.account_inactive";
const ACTIVE: &str = "active";

macro_rules! chain {
    () => {
        concat!(
            "FROM keel_principal p JOIN keel_account own ON own.id = p.account_id ",
            "JOIN keel_account up ON up.id = ANY(string_to_array(btrim(own.path, '/'), '/')) "
        )
    };
}

macro_rules! stands {
    ($principal:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 ",
            chain!(),
            "WHERE p.id = ",
            $principal,
            " AND up.state <> 'active')"
        )
    };
}

const SESSION_STANDS: &str = stands!("\"auth_session\".\"principal_id\"");
const TOKEN_STANDS: &str = stands!("\"auth_token\".\"principal_id\"");
const HOLD: &str = concat!(
    "SELECT up.state ",
    chain!(),
    "WHERE p.id = $1 ORDER BY length(up.path), up.id FOR SHARE OF up"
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

pub async fn admit(db: &Db, principal: Id) -> Result<()> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            HOLD,
            [principal.to_string().into()],
        ))
        .await?;
    for row in rows {
        let state: String = row.try_get("", "state")?;
        if state != ACTIVE {
            return Err(inactive());
        }
    }
    Ok(())
}
