use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use keel_sdk::serde_json::{Map, Value};
use keel_sdk::{KeelError, Result};
use sha1::{Digest, Sha1};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode};
use sqlx::{ConnectOptions, Connection, Executor, Row};
use zeroize::Zeroizing;

use crate::api::{
    Access, ClientHost, Database, Dropped, Flavor, Login, NewLogin, Owned, Password, Probe, Server,
    Size, Tier, Tls,
};
use crate::client::{self, Backend, Ticket};
use crate::error::{
    self, BUSY, CLIENT_HOST, CONNECT, EXISTS, INTERNAL, MIXED, NOT_FOUND, OWNS, PASSWORD,
    RIGHTS_LEFT, Reveal, UNSUPPORTED,
};
use crate::name::{
    self, mariadb_account as account, mariadb_identifier as ident, mariadb_literal as literal,
    mariadb_scope as scope, push_mariadb_literal,
};
use crate::network;
use crate::postgres::describe;
use crate::rows::capped;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MARIADB_MINIMUM: (u32, u32) = (10, 6);
const MYSQL_MINIMUM: (u32, u32) = (8, 0);
const MARIADB_MINIMUM_TEXT: &str = "MariaDB 10.6";
const MYSQL_MINIMUM_TEXT: &str = "MySQL 8.0";
const ESCAPES: &str = "NO_BACKSLASH_ESCAPES";
const NO_AUTO_CREATE: &str = "NO_AUTO_CREATE_USER";
const NO_SUCH_GRANT: u16 = 1141;
const NO_SUCH_TABLE_GRANT: u16 = 1147;
const NO_SUCH_ROUTINE_GRANT: u16 = 1403;
const UNKNOWN_THREAD: u16 = 1094;
const UNKNOWN_VARIABLE: u16 = 1193;
const COPIED_PLUGINS: [&str; 2] = ["mysql_native_password", "ed25519"];
const NATIVE: &str = "mysql_native_password";
const END_POLLS: u32 = 50;
const END_POLL: Duration = Duration::from_millis(100);
const HISTORY: &str = "DELETE HISTORY";

const READ: [&str; 2] = ["SELECT", "SHOW VIEW"];
const WRITE: [&str; 6] = [
    "INSERT",
    "UPDATE",
    "DELETE",
    "LOCK TABLES",
    "CREATE TEMPORARY TABLES",
    "EXECUTE",
];
const CHANGE: [&str; 10] = [
    "CREATE",
    "ALTER",
    "DROP",
    "INDEX",
    "REFERENCES",
    "CREATE VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "EVENT",
    "TRIGGER",
];
const COLUMN_NAMES: [(&str, &str); 2] = [
    ("Grant_priv", "GRANT OPTION"),
    ("Create_tmp_table_priv", "CREATE TEMPORARY TABLES"),
];
const OBJECT_NAMES: [(&str, &str); 2] = [
    ("Grant", "GRANT OPTION"),
    ("Delete versioning rows", "DELETE HISTORY"),
];
const ROUTINE_KINDS: [&str; 4] = ["PROCEDURE", "FUNCTION", "PACKAGE", "PACKAGE BODY"];
const SSL_TYPES: [(i64, &str); 2] = [(1, "REQUIRE SSL"), (2, "REQUIRE X509")];
const TEXT_SETTINGS: [(&str, &str); 4] = [
    ("ssl_cipher", "REQUIRE CIPHER"),
    ("x509_issuer", "REQUIRE ISSUER"),
    ("x509_subject", "REQUIRE SUBJECT"),
    ("default_role", "DEFAULT ROLE"),
];
const LIMITS: [(&str, &str); 5] = [
    ("max_questions", "MAX_QUERIES_PER_HOUR"),
    ("max_updates", "MAX_UPDATES_PER_HOUR"),
    ("max_connections", "MAX_CONNECTIONS_PER_HOUR"),
    ("max_user_connections", "MAX_USER_CONNECTIONS"),
    ("max_statement_time", "MAX_STATEMENT_TIME"),
];
const COPIED_SETTINGS: [&str; 4] = ["access", "version_id", "plugin", "account_locked"];

macro_rules! reserved_schemas {
    () => {
        "EXISTS (SELECT 1 FROM mysql.db d WHERE d.User = u.User AND d.Host = u.Host \
        AND ('mysql' LIKE d.Db OR 'sys' LIKE d.Db OR 'performance_schema' LIKE d.Db \
        OR 'information_schema' LIKE d.Db)) \
        OR EXISTS (SELECT 1 FROM mysql.tables_priv t WHERE t.User = u.User AND t.Host = u.Host \
        AND t.Db IN ('mysql', 'sys', 'performance_schema', 'information_schema')) \
        OR EXISTS (SELECT 1 FROM mysql.columns_priv c WHERE c.User = u.User AND c.Host = u.Host \
        AND c.Db IN ('mysql', 'sys', 'performance_schema', 'information_schema')) \
        OR EXISTS (SELECT 1 FROM mysql.procs_priv p WHERE p.User = u.User AND p.Host = u.Host \
        AND p.Db IN ('mysql', 'sys', 'performance_schema', 'information_schema')) \
        OR EXISTS (SELECT 1 FROM mysql.proxies_priv x WHERE x.User = u.User AND x.Host = u.Host)"
    };
}

macro_rules! mariadb_privileged {
    () => {
        concat!(
            "(CAST(COALESCE(JSON_VALUE(g.Priv, '$.access'), '0') AS UNSIGNED) <> 0 \
            OR EXISTS (SELECT 1 FROM mysql.roles_mapping m WHERE m.User = u.User AND m.Host = u.Host) \
            OR ",
            reserved_schemas!(),
            ")"
        )
    };
}

macro_rules! mysql_privileged {
    () => {
        concat!(
            "('Y' IN (u.Select_priv, u.Insert_priv, u.Update_priv, u.Delete_priv, u.Create_priv, \
            u.Drop_priv, u.Reload_priv, u.Shutdown_priv, u.Process_priv, u.File_priv, u.Grant_priv, \
            u.References_priv, u.Index_priv, u.Alter_priv, u.Show_db_priv, u.Super_priv, \
            u.Create_tmp_table_priv, u.Lock_tables_priv, u.Execute_priv, u.Repl_slave_priv, \
            u.Repl_client_priv, u.Create_view_priv, u.Show_view_priv, u.Create_routine_priv, \
            u.Alter_routine_priv, u.Create_user_priv, u.Event_priv, u.Trigger_priv, \
            u.Create_tablespace_priv, u.Create_role_priv, u.Drop_role_priv) \
            OR EXISTS (SELECT 1 FROM mysql.global_grants g WHERE g.USER = u.User AND g.HOST = u.Host) \
            OR EXISTS (SELECT 1 FROM mysql.role_edges e WHERE e.TO_USER = u.User AND e.TO_HOST = u.Host) \
            OR ",
            reserved_schemas!(),
            ")"
        )
    };
}

const IDENTITY: &str = "SELECT CAST(VERSION() AS CHAR), CAST(CONNECTION_ID() AS UNSIGNED)";
const MARIADB_SQL_MODE: &str = "SET SESSION sql_mode = \
    CONCAT(REPLACE(@@SESSION.sql_mode, 'NO_BACKSLASH_ESCAPES', ''), ',NO_AUTO_CREATE_USER')";
const MYSQL_SQL_MODE: &str =
    "SET SESSION sql_mode = (SELECT REPLACE(@@SESSION.sql_mode, 'NO_BACKSLASH_ESCAPES', ''))";
const READ_MODE: &str = "SELECT CAST(@@SESSION.sql_mode AS CHAR)";
const MARIADB_LIMITS: &str =
    "SET SESSION max_statement_time = 10, lock_wait_timeout = 10, innodb_lock_wait_timeout = 10";
const MYSQL_LIMITS: &str =
    "SET SESSION max_execution_time = 10000, lock_wait_timeout = 10, innodb_lock_wait_timeout = 10";
const MARIADB_LONG: &str = "SET SESSION max_statement_time = 600";
const MYSQL_LONG: &str = "SET SESSION max_execution_time = 600000";
const VALIDATES: &str = "SELECT CAST(@@GLOBAL.strict_password_validation AND EXISTS (SELECT 1 \
    FROM information_schema.PLUGINS WHERE PLUGIN_TYPE = 'PASSWORD VALIDATION' \
    AND PLUGIN_STATUS = 'ACTIVE') AS SIGNED)";
const STILL_THERE: &str = "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = ?";
const SAME_SESSION: &str = "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID = ? \
    AND CAST(USER AS BINARY) = CAST(? AS BINARY) AND TIME >= ?";
const CURRENT: &str = "SELECT CAST(CURRENT_USER() AS CHAR)";
const MARIADB_IDENTITY: &str = "SELECT CAST(@@GLOBAL.server_uid AS CHAR)";
const MYSQL_IDENTITY: &str = "SELECT CAST(@@GLOBAL.server_uuid AS CHAR)";
const PRIVILEGES: &str = "SELECT CAST(PRIVILEGE_TYPE AS CHAR) FROM information_schema.USER_PRIVILEGES \
    WHERE GRANTEE = ?";
const DATABASES: &str = "SELECT CAST(s.SCHEMA_NAME AS CHAR), CAST(s.DEFAULT_CHARACTER_SET_NAME AS CHAR), \
    CAST(COALESCE(SUM(t.DATA_LENGTH + t.INDEX_LENGTH), 0) AS UNSIGNED) \
    FROM information_schema.SCHEMATA s \
    LEFT JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = s.SCHEMA_NAME \
    GROUP BY s.SCHEMA_NAME, s.DEFAULT_CHARACTER_SET_NAME ORDER BY 1";
const SIZES: &str = "SELECT CAST(s.SCHEMA_NAME AS CHAR), \
    CAST(COALESCE(SUM(t.DATA_LENGTH + t.INDEX_LENGTH), 0) AS UNSIGNED) \
    FROM information_schema.SCHEMATA s \
    LEFT JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = s.SCHEMA_NAME \
    GROUP BY s.SCHEMA_NAME ORDER BY 1";
const MARIADB_LOGINS: &str = concat!(
    "SELECT CAST(u.User AS CHAR), CAST(u.Host AS CHAR), CAST(u.Super_priv = 'Y' AS SIGNED), \
    CAST(COALESCE(JSON_VALUE(g.Priv, '$.account_locked'), '0') IN ('1', 'true') AS SIGNED), \
    CAST(",
    mariadb_privileged!(),
    " AS SIGNED) FROM mysql.user u LEFT JOIN mysql.global_priv g ON g.User = u.User AND g.Host = u.Host \
    WHERE u.is_role = 'N' ORDER BY 1, 2"
);
const MYSQL_LOGINS: &str = concat!(
    "SELECT CAST(u.User AS CHAR), CAST(u.Host AS CHAR), CAST(u.Super_priv = 'Y' AS SIGNED), \
    CAST(u.account_locked = 'Y' AS SIGNED), CAST(",
    mysql_privileged!(),
    " AS SIGNED) FROM mysql.user u ORDER BY 1, 2"
);
const MARIADB_ACCOUNTS: &str = concat!(
    "SELECT CAST(u.Host AS CHAR), CAST(",
    mariadb_privileged!(),
    " AS SIGNED) FROM mysql.user u LEFT JOIN mysql.global_priv g ON g.User = u.User AND g.Host = u.Host \
    WHERE u.User = ? AND u.Host <> '' ORDER BY 1"
);
const MYSQL_ACCOUNTS: &str = concat!(
    "SELECT CAST(u.Host AS CHAR), CAST(",
    mysql_privileged!(),
    " AS SIGNED) FROM mysql.user u WHERE u.User = ? AND u.Host <> '' ORDER BY 1"
);
const SCHEMA: &str = "SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?";
const PRIVILEGE_COLUMNS: &str = "SELECT CAST(COLUMN_NAME AS CHAR) FROM information_schema.COLUMNS \
    WHERE TABLE_SCHEMA = 'mysql' AND TABLE_NAME = 'db' AND COLUMN_NAME LIKE '%\\_priv' \
    ORDER BY ORDINAL_POSITION";
const COVERS_OTHERS: &str = "SELECT COUNT(*) FROM information_schema.SCHEMATA \
    WHERE SCHEMA_NAME LIKE ? AND SCHEMA_NAME <> ?";
const HISTORY_HOSTS: &str = "SELECT CAST(Host AS CHAR) FROM mysql.db \
    WHERE User = ? AND Db = ? AND Delete_history_priv = 'Y'";
macro_rules! defined {
    ($filter:literal) => {
        concat!(
            "SELECT CAST(x.s AS CHAR), CAST(x.k AS CHAR), CAST(COUNT(*) AS SIGNED) FROM ( \
            SELECT ROUTINE_SCHEMA AS s, 'routine' AS k, DEFINER AS d FROM information_schema.ROUTINES \
            UNION ALL SELECT TABLE_SCHEMA, 'view', DEFINER FROM information_schema.VIEWS \
            UNION ALL SELECT EVENT_SCHEMA, 'event', DEFINER FROM information_schema.EVENTS \
            UNION ALL SELECT TRIGGER_SCHEMA, 'trigger', DEFINER FROM information_schema.TRIGGERS \
            ) x WHERE ",
            $filter,
            " GROUP BY x.s, x.k ORDER BY 1, 2"
        )
    };
}
const DEFINED: &str = defined!("SUBSTRING_INDEX(x.d, '@', 1) = ?");
const DEFINED_AT: &str = defined!("x.d = CONCAT(?, '@', ?)");
const CREDENTIALS: &str = "SELECT CAST(Host AS CHAR), \
    CAST(COALESCE(JSON_VALUE(Priv, '$.plugin'), '') AS CHAR), \
    CAST(COALESCE(JSON_VALUE(Priv, '$.authentication_string'), '') AS CHAR), \
    CAST(COALESCE(JSON_EXISTS(Priv, '$.auth_or'), 0) AS SIGNED), \
    CAST(COALESCE(JSON_VALUE(Priv, '$.account_locked'), '0') IN ('1', 'true') AS SIGNED), \
    CAST(JSON_REMOVE(Priv, '$.authentication_string', '$.auth_or') AS CHAR) \
    FROM mysql.global_priv WHERE User = ? AND Host <> '' ORDER BY 1";
const MADE_HERE: &str = "SELECT CAST(Host AS CHAR) FROM mysql.global_priv WHERE User = ? \
    AND JSON_VALUE(Priv, '$.plugin') = 'mysql_native_password' \
    AND JSON_VALUE(Priv, '$.authentication_string') = ?";
const FOREIGN_RIGHTS: &str = "SELECT CAST(x.h AS CHAR), CAST(x.k AS CHAR) FROM ( \
    SELECT Host AS h, 'server-wide rights' AS k FROM mysql.global_priv \
    WHERE User = ? AND CAST(COALESCE(JSON_VALUE(Priv, '$.access'), '0') AS UNSIGNED) <> 0 \
    UNION ALL SELECT Host, 'rights on tables' FROM mysql.tables_priv WHERE User = ? \
    UNION ALL SELECT Host, 'rights on columns' FROM mysql.columns_priv WHERE User = ? \
    UNION ALL SELECT Host, 'rights on routines' FROM mysql.procs_priv WHERE User = ? \
    UNION ALL SELECT Host, 'proxy rights' FROM mysql.proxies_priv WHERE User = ? \
    UNION ALL SELECT Host, 'roles' FROM mysql.roles_mapping WHERE User = ? \
    UNION ALL SELECT Host, 'the grant option on a database' FROM mysql.db \
    WHERE User = ? AND Grant_priv = 'Y' \
    UNION ALL SELECT Host, 'DELETE HISTORY on a database' FROM mysql.db \
    WHERE User = ? AND Delete_history_priv = 'Y' \
    ) x WHERE x.h <> '' ORDER BY 1, 2";
#[derive(Clone, Debug, PartialEq, Eq)]
struct Right {
    column: String,
    name: String,
}

fn right_of_column(column: &str) -> Result<Right> {
    let named = column.strip_suffix("_priv").is_some_and(|stem| {
        stem.split('_')
            .all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_alphabetic()))
    });
    if !named {
        return Err(error::failure(
            INTERNAL,
            format!(
                "mysql.db has the column {}, which the panel cannot read as a right",
                error::clip(column)
            ),
        ));
    }
    let name = COLUMN_NAMES
        .iter()
        .find(|(known, _)| *known == column)
        .map_or_else(
            || {
                column
                    .trim_end_matches("_priv")
                    .replace('_', " ")
                    .to_ascii_uppercase()
            },
            |(_, name)| (*name).to_owned(),
        );
    Ok(Right {
        column: column.to_owned(),
        name,
    })
}

fn object_right(stored: &str) -> Option<String> {
    if let Some((_, name)) = OBJECT_NAMES.iter().find(|(known, _)| *known == stored) {
        return Some((*name).to_owned());
    }
    stored
        .split(' ')
        .all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| stored.to_ascii_uppercase())
}

fn flags(rights: &[Right]) -> String {
    let flags: Vec<String> = rights
        .iter()
        .map(|right| {
            format!(
                "IF({} = 'Y', {}, NULL)",
                ident(&right.column),
                literal(&right.name)
            )
        })
        .collect();
    format!("CONCAT_WS(',', {})", flags.join(", "))
}

fn rights_on_name_query(rights: &[Right]) -> String {
    format!(
        "SELECT CAST(x.u AS CHAR), CAST(x.h AS CHAR), CAST(x.k AS CHAR), CAST(x.d AS CHAR), \
        CAST(x.o AS CHAR), CAST(x.p AS CHAR) FROM ( \
        SELECT User AS u, Host AS h, 'database' AS k, Db AS d, '' AS o, {} AS p \
        FROM mysql.db WHERE ? LIKE Db \
        UNION ALL SELECT User, Host, 'table', Db, Table_name, \
        CONCAT_WS(',', NULLIF(Table_priv, ''), NULLIF(Column_priv, '')) \
        FROM mysql.tables_priv WHERE Db = ? \
        UNION ALL SELECT User, Host, 'column', Db, Table_name, Column_priv \
        FROM mysql.columns_priv WHERE Db = ? \
        UNION ALL SELECT User, Host, Routine_type, Db, Routine_name, Proc_priv \
        FROM mysql.procs_priv WHERE Db = ? \
        ) x ORDER BY 1, 2, 3, 4, 5",
        flags(rights)
    )
}

fn database_rights_query(rights: &[Right]) -> String {
    format!(
        "SELECT CAST(Host AS CHAR), CAST(Db AS CHAR), CAST({} AS CHAR) \
        FROM mysql.db WHERE User = ? AND Host <> '' ORDER BY 1, 2",
        flags(rights)
    )
}

struct Template {
    plugin: &'static str,
    hash: Zeroizing<String>,
    locked: bool,
    rights: BTreeMap<String, Vec<&'static str>>,
}

impl Template {
    fn create(&self, target: &str) -> Zeroizing<String> {
        let suffix = if self.locked { " ACCOUNT LOCK" } else { "" };
        name::with_secret(
            &format!("CREATE USER {target} IDENTIFIED VIA {} USING ", self.plugin),
            &self.hash,
            suffix,
            push_mariadb_literal,
        )
    }

    fn grants(&self, target: &str) -> Vec<String> {
        self.rights
            .iter()
            .map(|(database, granted)| {
                format!(
                    "GRANT {} ON {} TO {target}",
                    granted.join(", "),
                    scope(database)
                )
            })
            .collect()
    }
}

enum Secret<'p> {
    Hash(Zeroizing<String>),
    Plain(&'p Password),
}

impl Secret<'_> {
    fn bound(&self) -> usize {
        match self {
            Secret::Hash(hash) => " IDENTIFIED VIA  USING ''".len() + NATIVE.len() + hash.len(),
            Secret::Plain(password) => " IDENTIFIED BY ''".len() + 2 * password.expose().len(),
        }
    }

    fn push(&self, out: &mut String) {
        match self {
            Secret::Hash(hash) => {
                out.push_str(" IDENTIFIED VIA ");
                out.push_str(NATIVE);
                out.push_str(" USING ");
                push_mariadb_literal(out, hash);
            }
            Secret::Plain(password) => {
                out.push_str(" IDENTIFIED BY ");
                push_mariadb_literal(out, password.expose());
            }
        }
    }
}

fn identified(verb: &str, accounts: &[String], secret: &Secret<'_>) -> Zeroizing<String> {
    let bound = verb.len()
        + accounts
            .iter()
            .map(|target| target.len() + 2 + secret.bound())
            .sum::<usize>();
    let mut statement = Zeroizing::new(String::with_capacity(bound));
    statement.push_str(verb);
    for (index, target) in accounts.iter().enumerate() {
        if index > 0 {
            statement.push_str(", ");
        }
        statement.push_str(target);
        secret.push(&mut statement);
    }
    statement
}

fn native_hash(password: &Password) -> Zeroizing<String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut first = Zeroizing::new([0u8; 20]);
    let mut hasher = Sha1::new();
    hasher.update(password.expose().as_bytes());
    hasher.finalize_into((&mut *first).into());
    let second = Sha1::digest(first.as_slice());
    let mut hash = Zeroizing::new(String::with_capacity(1 + 2 * second.len()));
    hash.push('*');
    for byte in second {
        hash.push(char::from(HEX[usize::from(byte >> 4)]));
        hash.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    hash
}

struct Session<'a> {
    connection: MySqlConnection,
    server: &'a Server,
    rights: Option<Vec<Right>>,
    flavor: Flavor,
    major: u32,
    minor: u32,
    version: String,
    ticket: Ticket,
}

fn fail(server: &Server) -> impl Fn(sqlx::Error) -> KeelError + '_ {
    move |source| error::sqlx(source, Reveal::Text(&server.password))
}

fn parse_version(version: &str) -> (u32, u32) {
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .map(|part| part.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

impl<'a> Session<'a> {
    async fn open(server: &'a Server) -> Result<Session<'a>> {
        name::startup(&server.login, "login")?;
        if server.socket.is_some() {
            return Err(error::failure(
                UNSUPPORTED,
                "a MariaDB server is reached over the network and not through a socket",
            ));
        }
        let targets = network::targets(server).await?;
        let (mode, ca) = match &server.tls {
            Tls::Verify { ca } => (MySqlSslMode::VerifyIdentity, ca.as_deref()),
            Tls::Off => (MySqlSslMode::Disabled, None),
        };
        let mut last = None;
        for target in targets {
            let mut options = MySqlConnectOptions::new()
                .host(&target)
                .port(server.port)
                .username(&server.login)
                .password(server.password.expose())
                .ssl_mode(mode)
                .charset("utf8mb4")
                .disable_statement_logging();
            if let Some(ca) = ca {
                options = options.ssl_ca_from_pem(ca.as_bytes().to_vec());
            }
            let failure = match tokio::time::timeout(
                CONNECT_TIMEOUT,
                MySqlConnection::connect_with(&options),
            )
            .await
            {
                Ok(Ok(conn)) => return Self::ready(conn, server).await,
                Ok(Err(source)) => error::sqlx(source, Reveal::Text(&server.password)),
                Err(_) => error::failure(
                    CONNECT,
                    format!(
                        "{target} did not answer within {} seconds",
                        CONNECT_TIMEOUT.as_secs()
                    ),
                ),
            };
            if failure.key() != CONNECT {
                return Err(failure);
            }
            last = Some(failure);
        }
        Err(last.unwrap_or_else(|| error::failure(CONNECT, "there is no address to connect to")))
    }

    async fn ready(mut conn: MySqlConnection, server: &'a Server) -> Result<Session<'a>> {
        let (version, id): (String, u64) = sqlx::query_as(IDENTITY)
            .fetch_one(&mut conn)
            .await
            .map_err(fail(server))?;
        let flavor = if version.contains("MariaDB") {
            Flavor::Mariadb
        } else {
            Flavor::Mysql
        };
        let (major, minor) = parse_version(&version);
        let mut session = Session {
            connection: conn,
            server,
            rights: None,
            flavor,
            major,
            minor,
            version: error::clip(&version),
            ticket: client::track(Backend::Mariadb {
                id,
                since: Instant::now(),
            }),
        };
        session.fix_mode().await?;
        if session.supported().is_ok() {
            let limits = match flavor {
                Flavor::Mysql => MYSQL_LIMITS,
                Flavor::Mariadb | Flavor::Postgresql => MARIADB_LIMITS,
            };
            session.run(limits).await?;
        }
        Ok(session)
    }

    fn conn(&mut self) -> &mut MySqlConnection {
        self.ticket.stamp();
        &mut self.connection
    }

    async fn fix_mode(&mut self) -> Result<()> {
        let server = self.server;
        let fixed = match self.flavor {
            Flavor::Mysql => MYSQL_SQL_MODE,
            Flavor::Mariadb | Flavor::Postgresql => MARIADB_SQL_MODE,
        };
        self.run(fixed).await?;
        let mode: String = sqlx::query_scalar(READ_MODE)
            .fetch_one(self.conn())
            .await
            .map_err(fail(server))?;
        if mode.split(',').any(|part| part == ESCAPES) {
            return Err(error::failure(
                INTERNAL,
                "the session kept NO_BACKSLASH_ESCAPES, so literals cannot be quoted safely",
            ));
        }
        if self.flavor == Flavor::Mariadb && !mode.split(',').any(|part| part == NO_AUTO_CREATE) {
            return Err(error::failure(
                INTERNAL,
                "the session refused NO_AUTO_CREATE_USER, so a grant could create an account",
            ));
        }
        Ok(())
    }

    async fn rights(&mut self) -> Result<Vec<Right>> {
        if let Some(rights) = &self.rights {
            return Ok(rights.clone());
        }
        let server = self.server;
        let columns: Vec<String> = capped(
            sqlx::query_scalar(PRIVILEGE_COLUMNS).fetch(self.conn()),
            fail(server),
        )
        .await?;
        let rights = columns
            .iter()
            .map(|column| right_of_column(column))
            .collect::<Result<Vec<Right>>>()?;
        if rights.is_empty() {
            return Err(error::failure(
                INTERNAL,
                "the panel cannot read the columns of mysql.db, so it cannot tell which rights an account holds",
            ));
        }
        self.rights = Some(rights.clone());
        Ok(rights)
    }

    async fn covers_others(&mut self, stored: &str, database: &str) -> Result<bool> {
        let server = self.server;
        let count: i64 = sqlx::query_scalar(COVERS_OTHERS)
            .bind(stored)
            .bind(database)
            .fetch_one(self.conn())
            .await
            .map_err(fail(server))?;
        Ok(count > 0)
    }

    fn minimum(&self) -> ((u32, u32), &'static str) {
        match self.flavor {
            Flavor::Mysql => (MYSQL_MINIMUM, MYSQL_MINIMUM_TEXT),
            Flavor::Mariadb | Flavor::Postgresql => (MARIADB_MINIMUM, MARIADB_MINIMUM_TEXT),
        }
    }

    fn supported(&self) -> Result<()> {
        let (minimum, text) = self.minimum();
        if (self.major, self.minor) >= minimum {
            Ok(())
        } else {
            Err(error::failure(
                UNSUPPORTED,
                format!(
                    "the server runs {}.{}, older than {text}",
                    self.major, self.minor
                ),
            ))
        }
    }

    async fn run(&mut self, sql: &str) -> Result<()> {
        let server = self.server;
        self.conn()
            .execute(sql)
            .await
            .map(drop)
            .map_err(fail(server))
    }

    async fn run_allowing(&mut self, sql: &str, allowed: &[u16]) -> Result<()> {
        match self.conn().execute(sql).await {
            Ok(_) => Ok(()),
            Err(source)
                if error::number(&source).is_some_and(|number| allowed.contains(&number)) =>
            {
                Ok(())
            }
            Err(source) => Err(error::sqlx(source, Reveal::Text(&self.server.password))),
        }
    }

    async fn long(&mut self) -> Result<()> {
        match self.flavor {
            Flavor::Mysql => self.run(MYSQL_LONG).await,
            Flavor::Mariadb | Flavor::Postgresql => self.run(MARIADB_LONG).await,
        }
    }

    async fn run_secret(&mut self, sql: &str) -> Result<()> {
        self.conn()
            .execute(sql)
            .await
            .map(drop)
            .map_err(|source| error::sqlx(source, Reveal::Nothing))
    }

    async fn undo(&mut self, sql: &str) {
        if let Err(failure) = self.run(sql).await {
            tracing::warn!(error = %failure, "undoing a partial change on a database server failed");
        }
    }

    async fn close(self) {
        if let Err(source) = self.connection.close().await {
            tracing::debug!(error = %error::sqlx(source, Reveal::Nothing), "closing a database connection failed");
        }
        self.ticket.release();
    }

    fn checked_login<'n>(&self, login: &'n str) -> Result<&'n str> {
        let login = name::mariadb_login(login, self.flavor)?;
        if name::mariadb_reserved_login(login, &self.server.login) {
            return Err(name::reserved(format!("the login {login}")));
        }
        Ok(login)
    }

    async fn identity(&mut self) -> Result<Option<String>> {
        let query = match self.flavor {
            Flavor::Mysql => MYSQL_IDENTITY,
            Flavor::Mariadb | Flavor::Postgresql => MARIADB_IDENTITY,
        };
        match sqlx::query_scalar::<_, Option<String>>(query)
            .fetch_one(self.conn())
            .await
        {
            Ok(identity) => Ok(identity
                .filter(|identity| !identity.is_empty())
                .map(|identity| error::clip(&identity))),
            Err(source) if error::number(&source) == Some(UNKNOWN_VARIABLE) => Ok(None),
            Err(source) => Err(error::sqlx(source, Reveal::Text(&self.server.password))),
        }
    }

    async fn schema_exists(&mut self, database: &str) -> Result<bool> {
        let server = self.server;
        let count: i64 = sqlx::query_scalar(SCHEMA)
            .bind(database)
            .fetch_one(self.conn())
            .await
            .map_err(fail(server))?;
        Ok(count > 0)
    }

    async fn accounts(&mut self, login: &str) -> Result<Vec<(String, bool)>> {
        let server = self.server;
        let query = match self.flavor {
            Flavor::Mysql => MYSQL_ACCOUNTS,
            Flavor::Mariadb | Flavor::Postgresql => MARIADB_ACCOUNTS,
        };
        let rows: Vec<(String, i64)> = capped(
            sqlx::query_as(query).bind(login).fetch(self.conn()),
            fail(server),
        )
        .await?;
        Ok(rows
            .into_iter()
            .map(|(host, privileged)| (host, privileged != 0))
            .collect())
    }

    async fn guard_login(&mut self, login: &str) -> Result<Vec<String>> {
        let accounts = self.accounts(login).await?;
        if accounts.is_empty() {
            return Err(error::failure(NOT_FOUND, format!("the login {login}")));
        }
        if let Some((host, _)) = accounts.iter().find(|(_, privileged)| *privileged) {
            return Err(name::reserved(format!(
                "the account {login}@{} is privileged: it holds server-wide rights, rights on mysql, sys, performance_schema or information_schema, a role or a proxy right",
                error::clip(host)
            )));
        }
        Ok(accounts.into_iter().map(|(host, _)| host).collect())
    }

    async fn secret<'p>(&mut self, password: &'p Password) -> Result<Secret<'p>> {
        if self.flavor != Flavor::Mariadb {
            return Ok(Secret::Plain(password));
        }
        let server = self.server;
        let validates: i64 = sqlx::query_scalar(VALIDATES)
            .fetch_one(self.conn())
            .await
            .map_err(fail(server))?;
        Ok(if validates != 0 {
            Secret::Plain(password)
        } else {
            Secret::Hash(native_hash(password))
        })
    }

    async fn rights_on_name(&mut self, database: &str) -> Result<Vec<Holding>> {
        let server = self.server;
        let query = rights_on_name_query(&self.rights().await?);
        let rows: Vec<(String, String, String, String, String, String)> = capped(
            sqlx::query_as(&query)
                .bind(database)
                .bind(database)
                .bind(database)
                .bind(database)
                .fetch(self.conn()),
            fail(server),
        )
        .await?;
        Ok(rows
            .into_iter()
            .filter(|(user, ..)| !name::mariadb_reserved_login(user, &server.login))
            .map(|(user, host, kind, stored, object, rights)| Holding {
                user,
                host,
                kind,
                stored,
                object,
                rights,
            })
            .collect())
    }

    async fn history_hosts(&mut self, login: &str, database: &str) -> Result<Vec<String>> {
        if self.flavor != Flavor::Mariadb {
            return Ok(Vec::new());
        }
        let server = self.server;
        capped(
            sqlx::query_scalar(HISTORY_HOSTS)
                .bind(login)
                .bind(name::mariadb_pattern(database))
                .fetch(self.conn()),
            fail(server),
        )
        .await
    }

    async fn owned(&mut self, login: &str) -> Result<Vec<Owned>> {
        let server = self.server;
        let rows: Vec<(String, String, i64)> = capped(
            sqlx::query_as(DEFINED).bind(login).fetch(self.conn()),
            fail(server),
        )
        .await?;
        Ok(owned_from(rows))
    }

    async fn owned_at(&mut self, login: &str, host: &str) -> Result<Vec<Owned>> {
        let server = self.server;
        let rows: Vec<(String, String, i64)> = capped(
            sqlx::query_as(DEFINED_AT)
                .bind(login)
                .bind(host)
                .fetch(self.conn()),
            fail(server),
        )
        .await?;
        Ok(owned_from(rows))
    }

    async fn template(&mut self, login: &str, hosts: &[String]) -> Result<Template> {
        let server = self.server;
        let rows = capped(
            sqlx::query(CREDENTIALS).bind(login).fetch(self.conn()),
            fail(server),
        )
        .await?;
        let mut first: Option<(String, &'static str, Zeroizing<String>, bool)> = None;
        for row in rows {
            let host: String = row.try_get(0).map_err(fail(server))?;
            let plugin: String = row.try_get(1).map_err(fail(server))?;
            let hash = Zeroizing::new(row.try_get::<String, _>(2).map_err(fail(server))?);
            let alternatives: i64 = row.try_get(3).map_err(fail(server))?;
            let locked: i64 = row.try_get(4).map_err(fail(server))?;
            let settings: Option<String> = row.try_get(5).map_err(fail(server))?;
            let shown = error::clip(&host);
            if alternatives != 0 {
                return Err(error::failure(
                    UNSUPPORTED,
                    format!(
                        "{login}@{shown} has a second authentication method, which is not copied to a new address"
                    ),
                ));
            }
            if let Some(setting) = lost_setting(settings.as_deref()) {
                return Err(error::failure(
                    UNSUPPORTED,
                    format!("{login}@{shown} has {setting}, which is not copied to a new address"),
                ));
            }
            let Some(plugin) = COPIED_PLUGINS
                .iter()
                .copied()
                .find(|known| *known == plugin)
            else {
                return Err(error::failure(
                    UNSUPPORTED,
                    format!(
                        "{login}@{shown} signs in through {}, whose secret is not copied",
                        error::clip(&plugin)
                    ),
                ));
            };
            if hash.is_empty() {
                return Err(error::failure(
                    PASSWORD,
                    format!("{login}@{shown} has no password, so no address is added without one"),
                ));
            }
            match &first {
                None => first = Some((host, plugin, hash, locked != 0)),
                Some((seen, known, known_hash, known_locked)) => {
                    let seen = error::clip(seen);
                    if *known != plugin || **known_hash != *hash {
                        return Err(error::failure(
                            MIXED,
                            format!(
                                "{login}@{seen} and {login}@{shown} have different passwords; set the password first"
                            ),
                        ));
                    }
                    if *known_locked != (locked != 0) {
                        return Err(error::failure(
                            MIXED,
                            format!(
                                "{login}@{seen} and {login}@{shown} differ in being locked; lock or unlock the login first"
                            ),
                        ));
                    }
                }
            }
        }
        let Some((_, plugin, hash, locked)) = first else {
            return Err(error::failure(NOT_FOUND, format!("the login {login}")));
        };
        let foreign: Vec<(String, String)> = capped(
            sqlx::query_as(FOREIGN_RIGHTS)
                .bind(login)
                .bind(login)
                .bind(login)
                .bind(login)
                .bind(login)
                .bind(login)
                .bind(login)
                .bind(login)
                .fetch(self.conn()),
            fail(server),
        )
        .await?;
        if let Some((host, kind)) = foreign.first() {
            return Err(error::failure(
                RIGHTS_LEFT,
                format!(
                    "{login}@{} holds {kind}; only rights on databases are copied",
                    error::clip(host)
                ),
            ));
        }
        let query = database_rights_query(&self.rights().await?);
        let rows: Vec<(String, String, String)> = capped(
            sqlx::query_as(&query).bind(login).fetch(self.conn()),
            fail(server),
        )
        .await?;
        let mut by_host: BTreeMap<String, BTreeMap<String, Vec<&'static str>>> = hosts
            .iter()
            .map(|host| (host.clone(), BTreeMap::new()))
            .collect();
        for (host, stored, granted) in rows {
            let granted = held(&granted).map_err(|right| {
                error::failure(
                    RIGHTS_LEFT,
                    format!(
                        "{login}@{} holds {} on {}; only the rights the panel gives are copied",
                        error::clip(&host),
                        error::clip(right),
                        error::clip(&stored)
                    ),
                )
            })?;
            if granted.is_empty() {
                continue;
            }
            let database = stored.replace("\\_", "_");
            if checked_database(&database).is_err() || name::mariadb_pattern(&database) != stored {
                return Err(error::failure(
                    RIGHTS_LEFT,
                    format!(
                        "{login}@{} holds rights on the pattern {}; only rights on single databases are copied",
                        error::clip(&host),
                        error::clip(&stored)
                    ),
                ));
            }
            by_host.entry(host).or_default().insert(database, granted);
        }
        let mut views = by_host.iter();
        let Some((seen, rights)) = views.next() else {
            return Err(error::failure(NOT_FOUND, format!("the login {login}")));
        };
        for (host, other) in views {
            if other != rights {
                let database = rights
                    .keys()
                    .chain(other.keys())
                    .find(|database| rights.get(*database) != other.get(*database))
                    .cloned()
                    .unwrap_or_default();
                return Err(error::failure(
                    MIXED,
                    format!(
                        "{login}@{} and {login}@{} hold different rights on {database}; set the rights first",
                        error::clip(seen),
                        error::clip(host)
                    ),
                ));
            }
        }
        Ok(Template {
            plugin,
            hash,
            locked,
            rights: rights.clone(),
        })
    }
}

struct Holding {
    user: String,
    host: String,
    kind: String,
    stored: String,
    object: String,
    rights: String,
}

impl Holding {
    fn grantee(&self) -> String {
        if self.host.is_empty() {
            literal(&self.user)
        } else {
            account(&self.user, &self.host)
        }
    }

    fn shown(&self) -> String {
        if self.host.is_empty() {
            error::clip(&self.user)
        } else {
            error::clip(&format!("{}@{}", self.user, self.host))
        }
    }

    fn exact(&self, database: &str) -> bool {
        self.stored == database || self.stored == name::mariadb_pattern(database)
    }

    fn revoke(&self, database: &str, known: &[Right]) -> Option<(String, &'static [u16])> {
        if !self.exact(database) {
            return None;
        }
        let rights: Vec<String> = self
            .rights
            .split(',')
            .filter_map(|right| {
                if self.kind == "database" {
                    known
                        .iter()
                        .find(|known| known.name == right)
                        .map(|known| known.name.clone())
                } else {
                    object_right(right)
                }
            })
            .collect();
        let mut unique: Vec<String> = Vec::new();
        for right in rights {
            if !unique.contains(&right) {
                unique.push(right);
            }
        }
        if unique.is_empty() {
            return None;
        }
        let rights = unique.join(", ");
        let grantee = self.grantee();
        let stored = ident(&self.stored);
        match self.kind.as_str() {
            "database" => Some((
                format!("REVOKE {rights} ON {stored}.* FROM {grantee}"),
                &[NO_SUCH_GRANT],
            )),
            "table" => Some((
                format!(
                    "REVOKE {rights} ON {stored}.{} FROM {grantee}",
                    ident(&self.object)
                ),
                &[NO_SUCH_TABLE_GRANT],
            )),
            kind => ROUTINE_KINDS
                .iter()
                .find(|known| **known == kind)
                .map(|kind| {
                    (
                        format!(
                            "REVOKE {rights} ON {kind} {stored}.{} FROM {grantee}",
                            ident(&self.object)
                        ),
                        &[NO_SUCH_ROUTINE_GRANT][..],
                    )
                }),
        }
    }
}

fn lost_setting(settings: Option<&str>) -> Option<String> {
    let Some(settings) = settings else {
        return Some("settings the panel cannot read".to_owned());
    };
    let settings: Map<String, Value> = match keel_sdk::serde_json::from_str(settings) {
        Ok(settings) => settings,
        Err(_) => return Some("settings the panel cannot read".to_owned()),
    };
    for (key, value) in &settings {
        let key = key.as_str();
        if COPIED_SETTINGS.contains(&key) {
            continue;
        }
        let lost = if key == "password_last_changed" {
            (value.as_i64().is_none_or(|changed| changed == 0)).then_some("PASSWORD EXPIRE")
        } else if key == "password_lifetime" {
            (value.as_i64() != Some(-1))
                .then_some("a password lifetime (PASSWORD EXPIRE INTERVAL or NEVER)")
        } else if key == "ssl_type" {
            match value.as_i64() {
                Some(0) => None,
                other => Some(
                    SSL_TYPES
                        .iter()
                        .find(|(kind, _)| Some(*kind) == other)
                        .map_or("REQUIRE", |(_, setting)| *setting),
                ),
            }
        } else if let Some((_, setting)) = TEXT_SETTINGS.iter().find(|(known, _)| *known == key) {
            (value.as_str() != Some("")).then_some(*setting)
        } else if let Some((_, setting)) = LIMITS.iter().find(|(known, _)| *known == key) {
            (value.as_f64() != Some(0.0)).then_some(*setting)
        } else {
            return Some(format!("the setting {}", error::clip(key)));
        };
        if let Some(lost) = lost {
            return Some(lost.to_owned());
        }
    }
    None
}

fn owned_from(rows: Vec<(String, String, i64)>) -> Vec<Owned> {
    rows.into_iter()
        .map(|(database, kind, count)| Owned {
            database: Some(error::clip(&database)),
            kind: error::clip(&kind),
            count: u64::try_from(count).unwrap_or(0),
        })
        .collect()
}

fn held(granted: &str) -> std::result::Result<Vec<&'static str>, &str> {
    let managed = managed();
    granted
        .split(',')
        .filter(|right| !right.is_empty())
        .map(|right| {
            managed
                .iter()
                .copied()
                .find(|known| *known == right)
                .ok_or(right)
        })
        .collect()
}

fn checked_database(database: &str) -> Result<&str> {
    let database = name::mariadb_database(database)?;
    if name::mariadb_reserved_database(database) {
        return Err(name::reserved(format!("the database {database}")));
    }
    Ok(database)
}

fn unique(hosts: &[ClientHost]) -> Vec<&ClientHost> {
    let mut unique: Vec<&ClientHost> = Vec::new();
    for host in hosts {
        if !unique.contains(&host) {
            unique.push(host);
        }
    }
    unique
}

fn privileges(tier: Tier) -> Vec<&'static str> {
    let mut granted = Vec::new();
    if tier >= Tier::Read {
        granted.extend(READ);
    }
    if tier >= Tier::Write {
        granted.extend(WRITE);
    }
    if tier >= Tier::Change {
        granted.extend(CHANGE);
    }
    granted
}

fn managed() -> Vec<&'static str> {
    privileges(Tier::Change)
}

fn taken(give: &[&'static str], history: bool) -> Vec<&'static str> {
    managed()
        .into_iter()
        .filter(|right| !give.contains(right))
        .chain(history.then_some(HISTORY))
        .collect()
}

fn grant_plan(
    database: &str,
    account: &str,
    tier: Tier,
    history: bool,
) -> (Vec<String>, Option<String>) {
    let give = privileges(tier);
    let take = taken(&give, history);
    let scope = scope(database);
    if give.is_empty() {
        return (
            Vec::new(),
            Some(format!(
                "REVOKE {} ON {scope} FROM {account}",
                take.join(", ")
            )),
        );
    }
    let mut plan = vec![format!("GRANT {} ON {scope} TO {account}", give.join(", "))];
    if !take.is_empty() {
        plan.push(format!(
            "REVOKE {} ON {scope} FROM {account}",
            take.join(", ")
        ));
    }
    (plan, None)
}

pub(crate) async fn end(server: &Server, id: u64, since: Instant) -> Result<()> {
    let mut session = Session::open(server).await?;
    let ours = since.elapsed().as_secs().saturating_sub(1);
    let same: i64 = sqlx::query_scalar(SAME_SESSION)
        .bind(id)
        .bind(&server.login)
        .bind(ours)
        .fetch_one(session.conn())
        .await
        .map_err(fail(server))?;
    if same == 0 {
        let left: i64 = sqlx::query_scalar(STILL_THERE)
            .bind(id)
            .fetch_one(session.conn())
            .await
            .map_err(fail(server))?;
        session.close().await;
        return if left == 0 {
            Ok(())
        } else {
            Err(error::failure(
                BUSY,
                "the thread with the number of the cut session is not that session, so it is not ended",
            ))
        };
    }
    session
        .run_allowing(&format!("KILL CONNECTION {id}"), &[UNKNOWN_THREAD])
        .await?;
    for _ in 0..END_POLLS {
        let left: i64 = sqlx::query_scalar(STILL_THERE)
            .bind(id)
            .fetch_one(session.conn())
            .await
            .map_err(fail(server))?;
        if left == 0 {
            session.close().await;
            return Ok(());
        }
        tokio::time::sleep(END_POLL).await;
    }
    session.close().await;
    Err(error::failure(
        BUSY,
        "the session cut by the time limit still runs on the server",
    ))
}

pub(crate) async fn probe(server: &Server) -> Result<Probe> {
    let mut session = Session::open(server).await?;
    let current: String = sqlx::query_scalar(CURRENT)
        .fetch_one(session.conn())
        .await
        .map_err(fail(server))?;
    let (user, host) = current.rsplit_once('@').unwrap_or((current.as_str(), ""));
    let grantee = format!("'{user}'@'{host}'");
    let privileges: Vec<String> = capped(
        sqlx::query_scalar(PRIVILEGES)
            .bind(&grantee)
            .fetch(session.conn()),
        fail(server),
    )
    .await?;
    let has = |privilege: &str| privileges.iter().any(|held| held == privilege);
    let identity = session.identity().await?;
    let agent_journal = session.schema_exists(name::AGENT_JOURNAL).await?;
    let (_, minimum) = session.minimum();
    let probe = Probe {
        flavor: session.flavor,
        version: session.version.clone(),
        major: session.major,
        minor: session.minor,
        login: error::clip(&current),
        create_databases: has("CREATE"),
        create_logins: has("CREATE USER"),
        superuser: has("SUPER"),
        minimum,
        supported: session.supported().is_ok(),
        public_schema_open: false,
        identity,
        agent_journal,
    };
    session.close().await;
    Ok(probe)
}

pub(crate) async fn databases(server: &Server) -> Result<Vec<Database>> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let rows: Vec<(String, String, u64)> = capped(
        sqlx::query_as(DATABASES).fetch(session.conn()),
        fail(server),
    )
    .await?;
    session.close().await;
    Ok(rows
        .into_iter()
        .map(|(name, encoding, size)| Database {
            reserved: name::mariadb_reserved_database(&name),
            name: error::clip(&name),
            owner: None,
            encoding: Some(error::clip(&encoding)),
            size_bytes: Some(size),
            accepts_connections: true,
        })
        .collect())
}

pub(crate) async fn sizes(server: &Server) -> Result<Vec<Size>> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let rows: Vec<(String, u64)> =
        capped(sqlx::query_as(SIZES).fetch(session.conn()), fail(server)).await?;
    session.close().await;
    Ok(rows
        .into_iter()
        .map(|(database, bytes)| Size {
            database: error::clip(&database),
            bytes,
        })
        .collect())
}

pub(crate) async fn logins(server: &Server) -> Result<Vec<Login>> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let query = match session.flavor {
        Flavor::Mysql => MYSQL_LOGINS,
        Flavor::Mariadb | Flavor::Postgresql => MARIADB_LOGINS,
    };
    let rows: Vec<(String, String, i64, i64, i64)> =
        capped(sqlx::query_as(query).fetch(session.conn()), fail(server)).await?;
    session.close().await;
    let mut logins: Vec<Login> = Vec::new();
    for (user, host, superuser, locked, privileged) in rows {
        let (superuser, locked, privileged) = (superuser != 0, locked != 0, privileged != 0);
        let host = error::clip(&host);
        match logins.last_mut() {
            Some(login) if login.name == error::clip(&user) => {
                login.hosts.push(host);
                login.can_login |= !locked;
                login.superuser |= superuser;
                login.reserved |= superuser || privileged;
            }
            _ => logins.push(Login {
                reserved: superuser
                    || privileged
                    || name::mariadb_reserved_login(&user, &server.login),
                name: error::clip(&user),
                hosts: vec![host],
                can_login: !locked,
                superuser,
                member: None,
                alterable: None,
            }),
        }
    }
    Ok(logins)
}

fn holders(rights: &[Holding]) -> String {
    let mut shown: Vec<String> = Vec::new();
    for holding in rights {
        let holder = holding.shown();
        if !shown.contains(&holder) {
            shown.push(holder);
        }
    }
    shown.join(", ")
}

pub(crate) async fn create_database(server: &Server, name: &str) -> Result<()> {
    let database = checked_database(name)?;
    let mut session = Session::open(server).await?;
    session.supported()?;
    session.long().await?;
    if session.schema_exists(database).await? {
        return Err(error::failure(EXISTS, format!("the database {database}")));
    }
    let rights = session.rights_on_name(database).await?;
    if !rights.is_empty() {
        return Err(error::failure(
            RIGHTS_LEFT,
            format!(
                "{} already hold rights on the name {database}",
                holders(&rights)
            ),
        ));
    }
    session
        .run(&format!(
            "CREATE DATABASE {} CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            ident(database)
        ))
        .await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn drop_database(
    server: &Server,
    name: &str,
    owner: Option<&str>,
) -> Result<Dropped> {
    let database = checked_database(name)?;
    if owner.is_some() {
        return Err(error::failure(
            UNSUPPORTED,
            "a MariaDB or MySQL database has no owner role",
        ));
    }
    let mut session = Session::open(server).await?;
    session.supported()?;
    session.long().await?;
    let existed = session.schema_exists(database).await?;
    if existed {
        session
            .run(&format!("DROP DATABASE {}", ident(database)))
            .await?;
    }
    let known = session.rights().await?;
    for holding in session.rights_on_name(database).await? {
        if holding.kind == "database"
            && holding.stored != name::mariadb_pattern(database)
            && session.covers_others(&holding.stored, database).await?
        {
            continue;
        }
        if let Some((statement, allowed)) = holding.revoke(database, &known) {
            session.run_allowing(&statement, allowed).await?;
        }
    }
    let left: Vec<Holding> = session
        .rights_on_name(database)
        .await?
        .into_iter()
        .filter(|holding| holding.exact(database))
        .collect();
    if !left.is_empty() {
        return Err(error::failure(
            RIGHTS_LEFT,
            format!(
                "{} still hold rights on {database} that the panel could not take back",
                holders(&left)
            ),
        ));
    }
    session.close().await;
    Ok(Dropped {
        existed,
        owner_dropped: false,
        owner_left: None,
    })
}

pub(crate) async fn create_login(server: &Server, login: &NewLogin) -> Result<()> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let name = session.checked_login(&login.name)?;
    name::password(&login.password)?;
    let hosts = unique(&login.hosts);
    if hosts.is_empty() {
        return Err(error::failure(
            CLIENT_HOST,
            "a login needs at least one client address",
        ));
    }
    if !session.accounts(name).await?.is_empty() {
        return Err(error::failure(EXISTS, format!("the login {name}")));
    }
    let targets: Vec<String> = hosts
        .iter()
        .map(|host| account(name, host.as_str()))
        .collect();
    let secret = session.secret(&login.password).await?;
    let statement = identified("CREATE USER ", &targets, &secret);
    if let Err(failure) = session.run_secret(&statement).await {
        if session.flavor == Flavor::Mariadb {
            let made: Result<Vec<String>> = capped(
                sqlx::query_scalar(MADE_HERE)
                    .bind(name)
                    .bind(native_hash(&login.password).as_str())
                    .fetch(session.conn()),
                fail(server),
            )
            .await;
            match made {
                Ok(made) => {
                    for host in made {
                        session
                            .undo(&format!("DROP USER {}", account(name, &host)))
                            .await;
                    }
                }
                Err(lookup) => {
                    tracing::warn!(error = %lookup, "finding the accounts a failed CREATE USER left failed");
                }
            }
        }
        return Err(failure);
    }
    session.close().await;
    Ok(())
}

pub(crate) async fn set_password(server: &Server, login: &str, password: &Password) -> Result<()> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let login = session.checked_login(login)?;
    name::password(password)?;
    let targets: Vec<String> = session
        .guard_login(login)
        .await?
        .iter()
        .map(|host| account(login, host))
        .collect();
    let secret = session.secret(password).await?;
    session
        .run_secret(&identified("ALTER USER ", &targets, &secret))
        .await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn set_locked(server: &Server, login: &str, locked: bool) -> Result<()> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let login = session.checked_login(login)?;
    let clause = if locked {
        "ACCOUNT LOCK"
    } else {
        "ACCOUNT UNLOCK"
    };
    let targets: Vec<String> = session
        .guard_login(login)
        .await?
        .iter()
        .map(|host| account(login, host))
        .collect();
    session
        .run(&format!("ALTER USER {} {clause}", targets.join(", ")))
        .await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn owned_by(server: &Server, login: &str) -> Result<Vec<Owned>> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let login = name::mariadb_login(login, session.flavor)?;
    if session.accounts(login).await?.is_empty() {
        return Err(error::failure(NOT_FOUND, format!("the login {login}")));
    }
    let owned = session.owned(login).await?;
    session.close().await;
    Ok(owned)
}

pub(crate) async fn drop_login(server: &Server, login: &str) -> Result<()> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    let login = session.checked_login(login)?;
    let hosts = session.guard_login(login).await?;
    let owned = session.owned(login).await?;
    if !owned.is_empty() {
        return Err(error::failure(
            OWNS,
            format!("{login} is the definer of {}", describe(&owned)),
        ));
    }
    for host in hosts {
        session
            .run(&format!("DROP USER {}", account(login, &host)))
            .await?;
    }
    session.close().await;
    Ok(())
}

pub(crate) async fn set_access(server: &Server, access: &Access) -> Result<()> {
    let database = checked_database(&access.database)?;
    let mut session = Session::open(server).await?;
    session.supported()?;
    let login = session.checked_login(&access.login)?;
    let tier = access.rights.tier();
    let hosts = unique(&access.hosts);
    if !session.schema_exists(database).await? {
        return Err(error::failure(
            NOT_FOUND,
            format!("the database {database}"),
        ));
    }
    let accounts = session.guard_login(login).await?;
    if let Some(missing) = hosts
        .iter()
        .find(|host| !accounts.iter().any(|known| known == host.as_str()))
    {
        return Err(error::failure(
            NOT_FOUND,
            format!("the account {login}@{missing}"),
        ));
    }
    let history = session.history_hosts(login, database).await?;
    for host in &hosts {
        let holds = history.iter().any(|known| known == host.as_str());
        let (plan, revoke) = grant_plan(database, &account(login, host.as_str()), tier, holds);
        for statement in plan {
            session.run(&statement).await?;
        }
        if let Some(statement) = revoke {
            session.run_allowing(&statement, &[NO_SUCH_GRANT]).await?;
        }
    }
    for known in &accounts {
        if hosts.iter().any(|host| host.as_str() == known) {
            continue;
        }
        let holds = history.iter().any(|held| held == known);
        let (_, revoke) = grant_plan(database, &account(login, known), Tier::None, holds);
        if let Some(statement) = revoke {
            session.run_allowing(&statement, &[NO_SUCH_GRANT]).await?;
        }
    }
    session.close().await;
    Ok(())
}

pub(crate) async fn set_hosts(server: &Server, login: &str, hosts: &[ClientHost]) -> Result<()> {
    let mut session = Session::open(server).await?;
    session.supported()?;
    if session.flavor == Flavor::Mysql {
        return Err(error::failure(
            UNSUPPORTED,
            "MySQL keeps caching_sha2_password secrets that are not copied between accounts; add an address with create_login",
        ));
    }
    let login = session.checked_login(login)?;
    let wanted = unique(hosts);
    if wanted.is_empty() {
        return Err(error::failure(
            CLIENT_HOST,
            "a login needs at least one client address",
        ));
    }
    let existing = session.guard_login(login).await?;
    let added: Vec<&ClientHost> = wanted
        .iter()
        .copied()
        .filter(|host| !existing.iter().any(|known| known == host.as_str()))
        .collect();
    let removed: Vec<&String> = existing
        .iter()
        .filter(|known| !wanted.iter().any(|host| host.as_str() == known.as_str()))
        .collect();
    for host in &removed {
        let owned = session.owned_at(login, host).await?;
        if !owned.is_empty() {
            return Err(error::failure(
                OWNS,
                format!(
                    "{login}@{} is the definer of {}",
                    error::clip(host),
                    describe(&owned)
                ),
            ));
        }
    }
    if !added.is_empty() {
        let template = session.template(login, &existing).await?;
        let mut created: Vec<String> = Vec::new();
        for host in &added {
            let target = account(login, host.as_str());
            if let Err(failure) = add_account(&mut session, &template, target, &mut created).await {
                for done in &created {
                    session.undo(&format!("DROP USER {done}")).await;
                }
                return Err(failure);
            }
        }
    }
    for host in removed {
        session
            .run(&format!("DROP USER {}", account(login, host)))
            .await?;
    }
    session.close().await;
    Ok(())
}

async fn add_account(
    session: &mut Session<'_>,
    template: &Template,
    target: String,
    created: &mut Vec<String>,
) -> Result<()> {
    session.run_secret(&template.create(&target)).await?;
    let grants = template.grants(&target);
    created.push(target);
    for statement in grants {
        session.run(&statement).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ServerKind;
    use crate::name::mariadb_literal;
    use crate::testing::{HOSTILE, server_from};

    #[tokio::test]
    async fn a_change_cut_inside_a_statement_keeps_the_lock_until_its_thread_is_killed() {
        let Some(server) = server_from("KEEL_TEST_MARIADB_URL", ServerKind::Mariadb) else {
            eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB cut test is skipped");
            return;
        };
        let client = crate::client::Client::with_limits(
            4,
            Duration::from_millis(500),
            Duration::from_millis(500),
            Duration::from_secs(30),
        );
        let (started, thread) = tokio::sync::oneshot::channel();
        let outcome = client
            .change(&server, move |server| async move {
                let mut session = Session::open(&server).await?;
                let id: u64 = sqlx::query_scalar("SELECT CAST(CONNECTION_ID() AS UNSIGNED)")
                    .fetch_one(session.conn())
                    .await
                    .unwrap();
                started.send(id).unwrap();
                session.run("SELECT SLEEP(8)").await
            })
            .await;
        assert_eq!(outcome.unwrap_err().key(), "dbclient.error.timeout");
        let id = thread.await.unwrap();
        let alive = client
            .change(&server, move |server| async move {
                let mut watcher = Session::open(&server).await?;
                let alive: i64 = sqlx::query_scalar(STILL_THERE)
                    .bind(id)
                    .fetch_one(watcher.conn())
                    .await
                    .unwrap();
                watcher.close().await;
                Ok(alive)
            })
            .await
            .unwrap();
        assert_eq!(alive, 0, "the cut statement still runs on the server");
    }

    #[tokio::test]
    async fn a_probe_tells_the_journal_of_a_host_agent_and_the_list_keeps_it_reserved() {
        let Some(server) = server_from("KEEL_TEST_MARIADB_URL", ServerKind::Mariadb) else {
            eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB journal test is skipped");
            return;
        };
        assert!(!probe(&server).await.unwrap().agent_journal);
        let mut session = Session::open(&server).await.unwrap();
        session.run("CREATE DATABASE keel_agent").await.unwrap();
        let found = probe(&server).await;
        let listed = databases(&server).await;
        session.run("DROP DATABASE keel_agent").await.unwrap();
        session.close().await;
        assert!(found.unwrap().agent_journal);
        let journal = listed
            .unwrap()
            .into_iter()
            .find(|database| database.name == "keel_agent")
            .expect("the journal is listed");
        assert!(journal.reserved);
        assert!(!probe(&server).await.unwrap().agent_journal);
    }

    #[tokio::test]
    async fn a_session_drops_backslash_free_quoting_carries_its_timeouts_and_reads_back_every_literal()
     {
        let Some(server) = server_from("KEEL_TEST_MARIADB_URL", ServerKind::Mariadb) else {
            eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB session test is skipped");
            return;
        };
        let mut session = Session::open(&server).await.unwrap();
        let limits: (f64, i64) = sqlx::query_as(
            "SELECT CAST(@@SESSION.max_statement_time AS DOUBLE), CAST(@@SESSION.lock_wait_timeout AS SIGNED)",
        )
        .fetch_one(session.conn())
        .await
        .unwrap();
        assert_eq!(limits, (10.0, 10));
        session.long().await.unwrap();
        let long: f64 = sqlx::query_scalar("SELECT CAST(@@SESSION.max_statement_time AS DOUBLE)")
            .fetch_one(session.conn())
            .await
            .unwrap();
        assert_eq!(long, 600.0);
        session
            .run("SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'")
            .await
            .unwrap();
        session.fix_mode().await.unwrap();
        let mode: String = sqlx::query_scalar(READ_MODE)
            .fetch_one(session.conn())
            .await
            .unwrap();
        assert!(!mode.contains(ESCAPES), "{mode}");
        assert!(mode.contains(NO_AUTO_CREATE), "{mode}");
        let ghost = format!("kdbc_ghost{}", std::process::id());
        let grant = format!(
            "GRANT SELECT ON `kdbc\\_ghost`.* TO {}",
            account(&ghost, "%")
        );
        let refused = session.run(&grant).await;
        session
            .undo(&format!("DROP USER IF EXISTS {}", account(&ghost, "%")))
            .await;
        assert!(refused.is_err(), "a grant created the account {ghost}");
        for value in HOSTILE.iter().copied().chain(["nul\u{0}byte"]) {
            let sql = format!("SELECT CAST({} AS CHAR)", mariadb_literal(value));
            let read: String = sqlx::query_scalar(&sql)
                .fetch_one(session.conn())
                .await
                .unwrap();
            assert_eq!(read, value);
        }
        session.close().await;
    }

    #[test]
    fn each_flag_adds_its_privileges_and_the_rest_is_taken_back() {
        let (plan, revoke) = grant_plan("shop_db", "'dev'@'%'", Tier::Read, false);
        assert_eq!(
            plan[0],
            "GRANT SELECT, SHOW VIEW ON `shop\\_db`.* TO 'dev'@'%'"
        );
        assert!(plan[1].starts_with("REVOKE INSERT, UPDATE, DELETE, LOCK TABLES"));
        assert!(plan[1].ends_with("TRIGGER ON `shop\\_db`.* FROM 'dev'@'%'"));
        assert!(revoke.is_none());
        let (plan, _) = grant_plan("shop", "'dev'@'%'", Tier::Change, false);
        assert_eq!(plan.len(), 1);
        assert!(plan[0].contains("REFERENCES"));
        assert!(!plan[0].contains("GRANT OPTION"));
        let (plan, revoke) = grant_plan("shop", "'dev'@'%'", Tier::None, false);
        assert!(plan.is_empty());
        assert_eq!(
            revoke.unwrap(),
            format!("REVOKE {} ON `shop`.* FROM 'dev'@'%'", managed().join(", "))
        );
        let (_, revoke) = grant_plan("shop", "'dev'@'%'", Tier::None, true);
        assert!(revoke.unwrap().contains("TRIGGER, DELETE HISTORY ON"));
        let (plan, _) = grant_plan("shop", "'dev'@'%'", Tier::Change, true);
        assert_eq!(plan[1], "REVOKE DELETE HISTORY ON `shop`.* FROM 'dev'@'%'");
    }

    #[test]
    fn the_version_and_the_flavor_come_from_the_version_string() {
        assert_eq!(parse_version("11.8.10-MariaDB-ubu2404"), (11, 8));
        assert_eq!(parse_version("10.6.21-MariaDB-log"), (10, 6));
        assert_eq!(parse_version("8.0.36"), (8, 0));
        assert_eq!(parse_version("garbage"), (0, 0));
    }

    #[test]
    fn a_new_password_goes_as_its_native_hash_or_as_one_escaped_literal_in_a_wiped_buffer() {
        assert_eq!(
            native_hash(&Password::new("it's \\ \"x\"")).as_str(),
            "*AADF60FCD627C054B810A6298858C336ADB41B88"
        );
        assert_eq!(
            native_hash(&Password::new("пароль-é")).as_str(),
            "*D52C87663892E694EE4573F5C4682D7218E8B2CC"
        );
        let password = Password::new("it's \\ \"x\"");
        let targets = ["'dev'@'%'".to_owned(), "'dev'@'10.0.0.1'".to_owned()];
        let hashed = identified(
            "CREATE USER ",
            &targets,
            &Secret::Hash(native_hash(&password)),
        );
        assert_eq!(
            hashed.as_str(),
            "CREATE USER 'dev'@'%' IDENTIFIED VIA mysql_native_password USING '*AADF60FCD627C054B810A6298858C336ADB41B88', \
             'dev'@'10.0.0.1' IDENTIFIED VIA mysql_native_password USING '*AADF60FCD627C054B810A6298858C336ADB41B88'"
        );
        assert!(!hashed.contains("it"));
        let plain = identified("ALTER USER ", &targets[..1], &Secret::Plain(&password));
        assert_eq!(
            plain.as_str(),
            "ALTER USER 'dev'@'%' IDENTIFIED BY 'it\\'s \\\\ \\\"x\\\"'"
        );
        let bound = "ALTER USER ".len() + targets[0].len() + 2 + Secret::Plain(&password).bound();
        assert!(plain.capacity() >= plain.len() && plain.capacity() <= bound);
    }

    #[test]
    fn a_copy_refuses_every_setting_it_would_lose_and_names_it() {
        let base = r#""access": 0, "version_id": 110810, "plugin": "mysql_native_password", "account_locked": false, "password_last_changed": 1798112007"#;
        assert_eq!(lost_setting(Some(&format!("{{{base}}}"))), None);
        let neutral = r#""ssl_type": 0, "ssl_cipher": "", "x509_issuer": "", "x509_subject": "", "max_questions": 0, "max_user_connections": 0, "max_statement_time": 0.000000, "password_lifetime": -1, "default_role": """#;
        assert_eq!(lost_setting(Some(&format!("{{{base}, {neutral}}}"))), None);
        for (extra, setting) in [
            (r#""ssl_type": 1"#, "REQUIRE SSL"),
            (r#""ssl_type": 2"#, "REQUIRE X509"),
            (r#""ssl_type": 3"#, "REQUIRE"),
            (r#""ssl_cipher": "AES""#, "REQUIRE CIPHER"),
            (r#""x509_subject": "/CN=x""#, "REQUIRE SUBJECT"),
            (r#""max_user_connections": 1"#, "MAX_USER_CONNECTIONS"),
            (r#""max_statement_time": 2.5"#, "MAX_STATEMENT_TIME"),
            (
                r#""password_lifetime": 30"#,
                "a password lifetime (PASSWORD EXPIRE INTERVAL or NEVER)",
            ),
            (
                r#""password_lifetime": 0"#,
                "a password lifetime (PASSWORD EXPIRE INTERVAL or NEVER)",
            ),
            (r#""default_role": "app""#, "DEFAULT ROLE"),
            (
                r#""password_expired_soon": true"#,
                "the setting password_expired_soon",
            ),
        ] {
            assert_eq!(
                lost_setting(Some(&format!("{{{base}, {extra}}}"))).as_deref(),
                Some(setting),
                "{extra}"
            );
        }
        let expired = base.replace("1798112007", "0");
        assert_eq!(
            lost_setting(Some(&format!("{{{expired}}}"))).as_deref(),
            Some("PASSWORD EXPIRE")
        );
        assert!(lost_setting(None).is_some());
        assert!(lost_setting(Some("not json")).is_some());
    }

    #[test]
    fn rights_left_on_a_name_are_revoked_where_they_name_it_exactly() {
        let holding = |kind: &str, stored: &str, object: &str, rights: &str| Holding {
            user: "old".to_owned(),
            host: "%".to_owned(),
            kind: kind.to_owned(),
            stored: stored.to_owned(),
            object: object.to_owned(),
            rights: rights.to_owned(),
        };
        let known: Vec<Right> = [
            "Select_priv",
            "Grant_priv",
            "Delete_history_priv",
            "Show_create_routine_priv",
        ]
        .into_iter()
        .map(|column| right_of_column(column).unwrap())
        .collect();
        let revoke = |held: Holding| {
            held.revoke("shop_db", &known)
                .map(|(statement, _)| statement)
        };
        assert_eq!(
            revoke(holding(
                "database",
                "shop\\_db",
                "",
                "SELECT,GRANT OPTION,DELETE HISTORY,SHOW CREATE ROUTINE,MADE UP"
            ))
            .unwrap(),
            "REVOKE SELECT, GRANT OPTION, DELETE HISTORY, SHOW CREATE ROUTINE ON `shop\\_db`.* FROM 'old'@'%'"
        );
        assert_eq!(
            revoke(holding("database", "shop_db", "", "SELECT")).unwrap(),
            "REVOKE SELECT ON `shop_db`.* FROM 'old'@'%'"
        );
        assert!(revoke(holding("database", "shop%", "", "SELECT")).is_none());
        assert_eq!(
            revoke(holding("table", "shop_db", "t", "Select,Update,Update")).unwrap(),
            "REVOKE SELECT, UPDATE ON `shop_db`.`t` FROM 'old'@'%'"
        );
        assert_eq!(
            revoke(holding(
                "PROCEDURE",
                "shop_db",
                "p",
                "Execute,Alter Routine,Show Create Routine,Grant,bad'name"
            ))
            .unwrap(),
            "REVOKE EXECUTE, ALTER ROUTINE, SHOW CREATE ROUTINE, GRANT OPTION ON PROCEDURE `shop_db`.`p` FROM 'old'@'%'"
        );
        assert!(revoke(holding("column", "shop_db", "t", "Select")).is_none());
        let role = Holding {
            host: String::new(),
            ..holding("database", "shop\\_db", "", "SELECT")
        };
        assert_eq!(
            revoke(role).unwrap(),
            "REVOKE SELECT ON `shop\\_db`.* FROM 'old'"
        );
    }

    #[test]
    fn a_column_of_mysql_db_names_its_right_and_a_column_of_another_shape_is_refused() {
        let named = |column: &str| right_of_column(column).map(|right| right.name);
        assert_eq!(
            named("Show_create_routine_priv").unwrap(),
            "SHOW CREATE ROUTINE"
        );
        assert_eq!(
            named("Create_tmp_table_priv").unwrap(),
            "CREATE TEMPORARY TABLES"
        );
        assert_eq!(named("Grant_priv").unwrap(), "GRANT OPTION");
        assert_eq!(named("Delete_history_priv").unwrap(), "DELETE HISTORY");
        for odd in [
            "_priv",
            "Select",
            "Sel ect_priv",
            "a__b_priv",
            "x'_priv",
            "Select_priv2",
        ] {
            assert_eq!(named(odd).unwrap_err().key(), INTERNAL, "{odd}");
        }
        assert_eq!(
            object_right("Delete versioning rows").unwrap(),
            "DELETE HISTORY"
        );
        assert!(object_right("Show  view").is_none());
    }

    #[tokio::test]
    async fn ending_a_cut_session_spares_a_thread_of_another_login_or_of_a_later_statement() {
        let Some(server) = server_from("KEEL_TEST_MARIADB_URL", ServerKind::Mariadb) else {
            eprintln!("KEEL_TEST_MARIADB_URL is not set; the MariaDB end test is skipped");
            return;
        };
        let thread = "SELECT CAST(CONNECTION_ID() AS UNSIGNED)";
        let mut idle = Session::open(&server).await.unwrap();
        let own: u64 = sqlx::query_scalar(thread)
            .fetch_one(idle.conn())
            .await
            .unwrap();
        let other = format!("kdbc_end{}", std::process::id());
        idle.run(&format!(
            "CREATE USER {} IDENTIFIED BY 'end-password-1'",
            account(&other, "%")
        ))
        .await
        .unwrap();
        let mut stranger = server.clone();
        stranger.login = other.clone();
        stranger.password = Password::new("end-password-1");
        let mut foreign = Session::open(&stranger).await.unwrap();
        let theirs: u64 = sqlx::query_scalar(thread)
            .fetch_one(foreign.conn())
            .await
            .unwrap();
        let earlier = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
        let later = end(&server, own, earlier).await.unwrap_err();
        let elsewhere = end(&server, theirs, Instant::now()).await.unwrap_err();
        let mut alive = Vec::new();
        for id in [own, theirs] {
            let left: i64 = sqlx::query_scalar(STILL_THERE)
                .bind(id)
                .fetch_one(idle.conn())
                .await
                .unwrap();
            alive.push(left);
        }
        foreign.close().await;
        idle.undo(&format!("DROP USER {}", account(&other, "%")))
            .await;
        idle.close().await;
        assert_eq!(later.key(), BUSY, "{later}");
        assert_eq!(elsewhere.key(), BUSY, "{elsewhere}");
        assert_eq!(alive, [1, 1]);
    }
}
