use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, DbErr, ExecResult,
    QueryResult, RuntimeErr, SqlxError, Statement,
};

const FOREIGN_KEY_VIOLATION: &str = "23503";
const RESTRICT_VIOLATION: &str = "23001";

#[derive(Clone, Debug)]
pub struct Db(Inner);

#[derive(Clone, Debug)]
enum Inner {
    Transaction(Arc<DatabaseTransaction>),
    Connection(DatabaseConnection),
}

impl Db {
    #[doc(hidden)]
    pub fn from_transaction(transaction: DatabaseTransaction) -> Self {
        Self(Inner::Transaction(Arc::new(transaction)))
    }

    #[doc(hidden)]
    pub fn from_connection(connection: DatabaseConnection) -> Self {
        Self(Inner::Connection(connection))
    }

    pub fn is_transaction(&self) -> bool {
        matches!(self.0, Inner::Transaction(_))
    }

    pub fn connection(&self) -> Option<&DatabaseConnection> {
        match &self.0 {
            Inner::Transaction(_) => None,
            Inner::Connection(connection) => Some(connection),
        }
    }

    #[doc(hidden)]
    pub fn into_transaction(self) -> Result<Option<DatabaseTransaction>, usize> {
        match self.0 {
            Inner::Transaction(transaction) => Arc::try_unwrap(transaction)
                .map(Some)
                .map_err(|shared| Arc::strong_count(&shared)),
            Inner::Connection(_) => Ok(None),
        }
    }
}

#[async_trait]
impl ConnectionTrait for Db {
    fn get_database_backend(&self) -> DbBackend {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.get_database_backend(),
            Inner::Connection(connection) => connection.get_database_backend(),
        }
    }

    async fn execute(&self, stmt: Statement) -> Result<ExecResult, DbErr> {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.execute(stmt).await,
            Inner::Connection(connection) => connection.execute(stmt).await,
        }
    }

    async fn execute_unprepared(&self, sql: &str) -> Result<ExecResult, DbErr> {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.execute_unprepared(sql).await,
            Inner::Connection(connection) => connection.execute_unprepared(sql).await,
        }
    }

    async fn query_one(&self, stmt: Statement) -> Result<Option<QueryResult>, DbErr> {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.query_one(stmt).await,
            Inner::Connection(connection) => connection.query_one(stmt).await,
        }
    }

    async fn query_all(&self, stmt: Statement) -> Result<Vec<QueryResult>, DbErr> {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.query_all(stmt).await,
            Inner::Connection(connection) => connection.query_all(stmt).await,
        }
    }

    fn support_returning(&self) -> bool {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.support_returning(),
            Inner::Connection(connection) => connection.support_returning(),
        }
    }

    fn is_mock_connection(&self) -> bool {
        match &self.0 {
            Inner::Transaction(transaction) => transaction.is_mock_connection(),
            Inner::Connection(connection) => connection.is_mock_connection(),
        }
    }
}

pub fn referenced(error: &DbErr) -> Option<&str> {
    let (DbErr::Exec(RuntimeErr::SqlxError(SqlxError::Database(refusal)))
    | DbErr::Query(RuntimeErr::SqlxError(SqlxError::Database(refusal)))) = error
    else {
        return None;
    };
    matches!(
        refusal.code().as_deref(),
        Some(FOREIGN_KEY_VIOLATION | RESTRICT_VIOLATION)
    )
    .then(|| refusal.message())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::error::Error;

    use sea_orm::sqlx::error::{DatabaseError, ErrorKind};

    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("refused with {0}")]
    struct Refusal(&'static str);

    impl DatabaseError for Refusal {
        fn message(&self) -> &str {
            self.0
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.0))
        }

        fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    fn refused(code: &'static str) -> RuntimeErr {
        RuntimeErr::SqlxError(SqlxError::Database(Box::new(Refusal(code))))
    }

    #[test]
    fn a_referenced_row_is_told_by_both_codes_of_a_foreign_key_and_by_no_other() {
        for code in ["23503", "23001"] {
            assert_eq!(referenced(&DbErr::Exec(refused(code))), Some(code));
            assert_eq!(referenced(&DbErr::Query(refused(code))), Some(code));
        }
        assert_eq!(referenced(&DbErr::Exec(refused("23505"))), None);
        assert_eq!(referenced(&DbErr::Custom("23503".to_owned())), None);
    }

    #[test]
    fn a_pool_db_exposes_its_connection_and_a_transaction_db_does_not() {
        let pool = Db::from_connection(DatabaseConnection::Disconnected);
        assert!(!pool.is_transaction());
        assert!(matches!(
            pool.connection(),
            Some(DatabaseConnection::Disconnected)
        ));
        assert!(pool.into_transaction().unwrap().is_none());
    }
}
