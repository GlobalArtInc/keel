use std::collections::BTreeMap;

use keel_sdk::async_trait::async_trait;
use keel_sdk::runtime::Db;
use keel_sdk::sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement};
use keel_sdk::system::AccountSource;
use keel_sdk::types::{AccountState, Scope, Via};
use keel_sdk::{Account, Id, Level, Principal, Result};

pub const ROOT: &str = "01J8A0000000000000000000A0";
pub const RESELLER: &str = "01J8A0000000000000000000A1";
pub const CUSTOMER: &str = "01J8A0000000000000000000A2";
pub const OTHER: &str = "01J8A0000000000000000000A3";

pub struct TestDatabase {
    admin: DatabaseConnection,
    pub db: DatabaseConnection,
    name: String,
}

pub async fn create() -> TestDatabase {
    let url = std::env::var("KEEL_TEST_DATABASE_URL").unwrap_or_else(|_| {
        panic!(
            "KEEL_TEST_DATABASE_URL is not set: point it at a Postgres superuser connection, every database test creates its own database from template1"
        )
    });
    let admin = Database::connect(&url)
        .await
        .expect("connect to KEEL_TEST_DATABASE_URL");
    let name = format!("keel_test_{}", Id::generate().to_string().to_lowercase());
    admin
        .execute_unprepared(&format!("CREATE DATABASE \"{name}\" TEMPLATE template1"))
        .await
        .expect("create the test database");
    let db = Database::connect(&with_database(&url, &name))
        .await
        .expect("connect to the test database");
    TestDatabase { admin, db, name }
}

impl TestDatabase {
    pub async fn with_accounts(self) -> Self {
        self.db
            .execute_unprepared(
                r#"CREATE TABLE keel_account (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    parent_id TEXT REFERENCES keel_account(id),
                    path TEXT NOT NULL,
                    state TEXT NOT NULL DEFAULT 'active',
                    external_id TEXT,
                    origin TEXT,
                    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                    UNIQUE (origin, external_id)
                )"#,
            )
            .await
            .expect("create keel_account");
        for (id, kind, parent, path) in [
            (ROOT, "system", None, "/".to_owned()),
            (RESELLER, "reseller", Some(ROOT), format!("/{RESELLER}/")),
            (
                CUSTOMER,
                "user",
                Some(RESELLER),
                format!("/{RESELLER}/{CUSTOMER}/"),
            ),
            (OTHER, "user", Some(ROOT), format!("/{OTHER}/")),
        ] {
            let parent = parent.map_or("NULL".to_owned(), |parent| format!("'{parent}'"));
            self.db
                .execute_unprepared(&format!(
                    "INSERT INTO keel_account (id, kind, parent_id, path) VALUES ('{id}', '{kind}', {parent}, '{path}')"
                ))
                .await
                .expect("seed an account");
        }
        self
    }

    pub async fn drop(self) {
        self.db.close().await.expect("close the test connection");
        self.admin
            .execute_unprepared(&format!("DROP DATABASE \"{}\" WITH (FORCE)", self.name))
            .await
            .expect("drop the test database");
    }
}

fn with_database(url: &str, name: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((base, query)) => (base, format!("?{query}")),
        None => (url, String::new()),
    };
    let scheme_end = base.find("://").map_or(0, |index| index + 3);
    let path_start = base[scheme_end..]
        .find('/')
        .map_or(base.len(), |index| scheme_end + index);
    format!("{}/{name}{query}", &base[..path_start])
}

pub struct Accounts;

#[async_trait]
impl AccountSource for Accounts {
    async fn ancestry(&self, _: Id, _: &Db) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }

    async fn by_id(&self, account: Id, db: &Db) -> Result<Option<Account>> {
        let found = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT kind, path, state FROM keel_account WHERE id = $1",
                [account.to_string().into()],
            ))
            .await?;
        let Some(row) = found else {
            return Ok(None);
        };
        let state: String = row.try_get("", "state")?;
        Ok(Some(Account {
            id: account,
            kind: row.try_get("", "kind")?,
            parent_id: None,
            path: row.try_get("", "path")?,
            state: match state.as_str() {
                "deleting" => AccountState::Deleting,
                "suspended" => AccountState::Suspended,
                _ => AccountState::Active,
            },
            external_id: None,
            origin: None,
        }))
    }

    async fn of_external_id(&self, _: &str, _: &Db) -> Result<Vec<Account>> {
        Ok(Vec::new())
    }
}

pub fn principal(level: Level, account: &str) -> Principal {
    Principal {
        id: Id::generate(),
        login: format!("{level}-{account}"),
        level,
        account_id: account.parse().expect("account id"),
        role: "owner".into(),
        actor: None,
        scope: Scope::Full,
        assistant: None,
        via: Via::Http,
        external_id: None,
        origin: None,
        lang: "en".into(),
        grants: BTreeMap::new(),
    }
}

#[test]
fn the_database_name_replaces_the_path_of_the_url() {
    assert_eq!(
        with_database("postgres://u@localhost/postgres", "x"),
        "postgres://u@localhost/x"
    );
    assert_eq!(
        with_database("postgres://u:p@h:5432/db?sslmode=disable", "x"),
        "postgres://u:p@h:5432/x?sslmode=disable"
    );
    assert_eq!(
        with_database("postgres://u@localhost", "x"),
        "postgres://u@localhost/x"
    );
}
