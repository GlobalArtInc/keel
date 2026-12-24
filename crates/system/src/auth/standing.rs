use keel_sdk::sea_orm::sea_query::{Expr, SimpleExpr};
use keel_sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel_sdk::system::{account_chain, account_in_service, account_in_service_since};
use keel_sdk::{Db, Id, KeelError, Result};

pub const INACTIVE: &str = "auth.error.account_inactive";
const ACCOUNT_OF_SESSION: &str =
    "(SELECT p.account_id FROM keel_principal p WHERE p.id = \"auth_session\".\"principal_id\")";
const ACCOUNT_OF_TOKEN: &str =
    "(SELECT p.account_id FROM keel_principal p WHERE p.id = \"auth_token\".\"principal_id\")";
const ACCOUNT_OF_PRINCIPAL: &str = "(SELECT p.account_id FROM keel_principal p WHERE p.id = $1)";
const SESSION_CREATED: &str = "\"auth_session\".\"created_at\"";

pub fn session_stands() -> SimpleExpr {
    Expr::cust(account_in_service_since(
        ACCOUNT_OF_SESSION,
        SESSION_CREATED,
    ))
}

pub fn token_stands() -> SimpleExpr {
    Expr::cust(account_in_service(ACCOUNT_OF_TOKEN))
}

fn hold() -> String {
    format!(
        "SELECT up.id FROM keel_principal p JOIN keel_account own ON own.id = p.account_id \
         JOIN keel_account up ON up.id = ANY({}) \
         WHERE p.id = $1 ORDER BY length(up.path), up.id FOR SHARE OF up",
        account_chain("own")
    )
}

pub fn inactive() -> KeelError {
    KeelError::forbidden(INACTIVE)
}

pub async fn stands(db: &Db, principal: Id) -> Result<bool> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!(
                "SELECT {} AS stands",
                account_in_service(ACCOUNT_OF_PRINCIPAL)
            ),
            [principal.to_string().into()],
        ))
        .await?
        .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
    Ok(row.try_get("", "stands")?)
}

pub async fn admit(db: &Db, principal: Id) -> Result<()> {
    db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        hold(),
        [principal.to_string().into()],
    ))
    .await?;
    if !stands(db, principal).await? {
        return Err(inactive());
    }
    Ok(())
}
