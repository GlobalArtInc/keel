use std::time::Duration;

use keel_sdk::futures::TryStreamExt;
use keel_sdk::{KeelError, Result};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgSslMode};
use sqlx::{ConnectOptions, Connection, Executor, FromRow};

use crate::api::{
    Access, Database, Dropped, Flavor, Login, NewLogin, Owned, Password, Probe, Server, Size, Tier,
    Tls,
};
use crate::client::{self, Backend, Ticket};
use crate::error::{
    self, BUSY, CONNECT, DENIED, ENVIRONMENT, EXISTS, NOT_FOUND, OWNER, OWNS, RIGHTS_LEFT, Reveal,
    SERVER, UNSUPPORTED,
};
use crate::name::{
    self, postgres_identifier as ident, postgres_literal as literal, push_postgres_literal,
};
use crate::rows::capped;
use crate::{network, scram};

mod back;
mod rights;

pub(crate) use back::{Claim, admit, confirm, finish, lacking, open, withdraw};
pub(crate) use rights::{gauge, readable};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MINIMUM: u32 = 140_000;
const MINIMUM_TEXT: &str = "PostgreSQL 14";
const MEMBERSHIP_OPTIONS: u32 = 160_000;
const PUBLIC_SCHEMA_CLOSED: u32 = 150_000;
const TRANSACTION_TIMEOUT: u32 = 170_000;
const LONG_STATEMENT: &str = "SET statement_timeout = '600s'";
const NO_TRANSACTION_TIMEOUT: &str = "SET transaction_timeout = 0";
const APPLICATION: &str = "keel-dbclient";
const ENVIRONMENT_VARIABLES: [&str; 4] = ["PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY", "PGOPTIONS"];
const SESSION: [(&str, &str); 14] = [
    ("statement_timeout", "10s"),
    ("lock_timeout", "10s"),
    ("idle_in_transaction_session_timeout", "30s"),
    ("idle_session_timeout", "0"),
    ("search_path", "pg_catalog"),
    ("standard_conforming_strings", "on"),
    ("client_min_messages", "warning"),
    ("role", "none"),
    ("default_transaction_read_only", "off"),
    ("default_transaction_isolation", "read\\ committed"),
    ("default_transaction_deferrable", "off"),
    ("exit_on_error", "off"),
    ("transform_null_equals", "off"),
    ("local_preload_libraries", ""),
];
const END_WAIT_MS: i64 = 5000;
const LISTING_ATTEMPTS: usize = 5;

const TABLES: [&str; 5] = ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE"];
const SEQUENCES: [&str; 3] = ["SELECT", "USAGE", "UPDATE"];
const ROUTINES: [&str; 1] = ["EXECUTE"];
const DEFAULT_CLASSES: [&str; 5] = ["TABLES", "SEQUENCES", "ROUTINES", "TYPES", "SCHEMAS"];
const OBJECT_CLASSES: [&str; 3] = ["TABLES", "SEQUENCES", "ROUTINES"];

macro_rules! privileged {
    () => {
        "(r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolbypassrls OR r.rolreplication \
        OR EXISTS (SELECT 1 FROM pg_roles g WHERE (g.rolsuper OR g.rolname LIKE 'pg\\_%') \
        AND pg_has_role(r.oid, g.oid, 'MEMBER')))"
    };
}

const IDENTITY: &str = "SELECT current_setting('server_version_num')::int, a.pid, \
    (extract(epoch FROM a.backend_start) * 1000000)::bigint, current_user = session_user \
    FROM pg_stat_activity a WHERE a.pid = pg_backend_pid()";
const PROBE: &str = "SELECT version(), current_user::text, r.rolcreatedb, r.rolcreaterole, r.rolsuper \
    FROM pg_roles r WHERE r.rolname = current_user";
const SYSTEM_IDENTIFIER: &str = "SELECT system_identifier::text FROM pg_control_system()";
const DATABASES: &str = "SELECT d.datname::text, pg_get_userbyid(d.datdba)::text, \
    pg_encoding_to_char(d.encoding)::text, \
    CASE WHEN has_database_privilege(d.oid, 'CONNECT') OR pg_has_role('pg_read_all_stats', 'USAGE') \
    THEN pg_database_size(d.oid) END, d.datallowconn, d.datistemplate \
    FROM pg_database d ORDER BY 1";
const SIZES: &str = "SELECT d.datname::text, pg_database_size(d.oid) FROM pg_database d \
    WHERE d.datallowconn AND NOT d.datistemplate \
    AND (has_database_privilege(d.oid, 'CONNECT') OR pg_has_role('pg_read_all_stats', 'USAGE')) \
    ORDER BY 1";
const LOGINS: &str = concat!(
    "SELECT r.rolname::text, r.rolcanlogin, r.rolsuper, ",
    privileged!(),
    " OR EXISTS (SELECT 1 FROM pg_database d \
    WHERE d.datdba = r.oid AND d.datname || '_owner' = r.rolname), \
    EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = r.oid), \
    COALESCE((SELECT s.rolsuper OR (s.rolcreaterole \
    AND (current_setting('server_version_num')::int < 160000 \
    OR pg_has_role(r.oid, 'MEMBER WITH ADMIN OPTION'))) \
    FROM pg_roles s WHERE s.rolname = current_user), false) \
    FROM pg_roles r WHERE r.rolname NOT LIKE 'pg\\_%' ORDER BY 1"
);
const OWNER_OF: &str = "SELECT o.rolname::text, o.rolcanlogin FROM pg_database d \
    JOIN pg_roles o ON o.oid = d.datdba WHERE d.datname = $1";
const MARKED: &str = concat!(
    "SELECT shobj_description(r.oid, 'pg_authid'), r.rolcanlogin, ",
    privileged!(),
    ", EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.roleid = r.oid \
    AND m.member <> (SELECT s.oid FROM pg_roles s WHERE s.rolname = session_user)) \
    OR EXISTS (SELECT 1 FROM pg_shdepend s WHERE s.refclassid = 'pg_authid'::regclass \
    AND s.refobjid = r.oid AND s.deptype <> 'o') \
    FROM pg_roles r WHERE r.rolname = $1"
);
const ROLE: &str = concat!(
    "SELECT ",
    privileged!(),
    ", r.rolcanlogin, EXISTS (SELECT 1 FROM pg_database d \
    WHERE d.datdba = r.oid AND d.datname || '_owner' = r.rolname) \
    FROM pg_roles r WHERE r.rolname = $1"
);
const BLOCKED: &str = "SELECT pg_has_role(d.datdba, 'USAGE') AND EXISTS (SELECT 1 FROM pg_stat_activity a \
    WHERE a.datid = d.oid AND a.pid <> pg_backend_pid()) FROM pg_database d WHERE d.datname = $1";
const END: &str = "SELECT pg_terminate_backend(a.pid, $3) FROM pg_stat_activity a WHERE a.pid = $1 \
    AND (extract(epoch FROM a.backend_start) * 1000000)::bigint = $2";
const STILL_THERE: &str = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.pid = $1 \
    AND (extract(epoch FROM a.backend_start) * 1000000)::bigint = $2)";
const OWNED_OBJECTS: &str = "SELECT COALESCE(d.datname, '')::text, CASE s.classid \
    WHEN 'pg_class'::regclass THEN 'relation' WHEN 'pg_proc'::regclass THEN 'routine' \
    WHEN 'pg_namespace'::regclass THEN 'schema' WHEN 'pg_type'::regclass THEN 'type' \
    ELSE s.classid::regclass::text END, count(*) \
    FROM pg_shdepend s LEFT JOIN pg_database d ON d.oid = s.dbid \
    WHERE s.refclassid = 'pg_authid'::regclass \
    AND s.refobjid = (SELECT oid FROM pg_roles WHERE rolname = $1) \
    AND s.deptype = 'o' AND s.classid <> 'pg_database'::regclass \
    GROUP BY 1, 2 ORDER BY 1, 2";
const OWNED_DATABASES: &str = "SELECT d.datname::text FROM pg_database d \
    JOIN pg_roles r ON r.oid = d.datdba WHERE r.rolname = $1 ORDER BY 1";
const RIGHTS: &str = "SELECT DISTINCT COALESCE(d.datname, x.datname, '')::text \
    FROM pg_shdepend s LEFT JOIN pg_database d ON d.oid = s.dbid \
    LEFT JOIN pg_database x ON s.dbid = 0 AND s.classid = 'pg_database'::regclass AND x.oid = s.objid \
    WHERE s.refclassid = 'pg_authid'::regclass \
    AND s.refobjid = (SELECT oid FROM pg_roles WHERE rolname = $1) AND s.deptype <> 'o' \
    ORDER BY 1";
const FACTS: &str = "SELECT o.rolname::text, o.rolsuper, o.rolcanlogin, \
    (SELECT count(*) FROM pg_database x WHERE x.datdba = o.oid AND x.oid <> d.oid), \
    l.rolsuper, EXISTS (SELECT 1 FROM pg_database y \
    WHERE y.datdba = l.oid AND y.datname || '_owner' = l.rolname), \
    EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.roleid = o.oid AND m.member = l.oid), \
    EXISTS (SELECT 1 FROM pg_db_role_setting s, unnest(s.setconfig) c \
    WHERE s.setdatabase = d.oid AND s.setrole = l.oid AND c LIKE 'role=%') \
    FROM pg_database d JOIN pg_roles o ON o.oid = d.datdba, pg_roles l \
    WHERE d.datname = current_database() AND l.rolname = $1";
const SCHEMAS: &str = "SELECT n.nspname::text FROM pg_namespace n \
    WHERE n.nspowner IN (SELECT r.oid FROM pg_roles r WHERE r.rolname IN ($1, 'pg_database_owner')) \
    OR n.nspname = 'public' ORDER BY 1";
const MEMBER: &str = "SELECT EXISTS (SELECT 1 FROM pg_auth_members m \
    JOIN pg_roles o ON o.oid = m.roleid JOIN pg_roles l ON l.oid = m.member \
    WHERE o.rolname = $1 AND l.rolname = $2)";
const MEMBER_WITH_OPTIONS: &str = "SELECT EXISTS (SELECT 1 FROM pg_auth_members m \
    JOIN pg_roles o ON o.oid = m.roleid JOIN pg_roles l ON l.oid = m.member \
    WHERE o.rolname = $1 AND l.rolname = $2 AND m.inherit_option AND m.set_option)";

struct Session<'a> {
    conn: PgConnection,
    server: &'a Server,
    version: u32,
    ticket: Ticket,
}

fn fail(server: &Server) -> impl Fn(sqlx::Error) -> KeelError + '_ {
    move |source| error::sqlx(source, Reveal::Text(&server.password))
}

impl<'a> Session<'a> {
    async fn open(server: &'a Server, database: &str) -> Result<Session<'a>> {
        if let Some(variable) = ENVIRONMENT_VARIABLES
            .iter()
            .find(|variable| std::env::var_os(variable).is_some())
        {
            return Err(error::failure(
                ENVIRONMENT,
                format!("{variable} is set in the environment of the panel"),
            ));
        }
        name::startup(&server.login, "login")?;
        name::startup(database, "database name")?;
        let targets = match &server.socket {
            Some(directory) => vec![directory.display().to_string()],
            None => network::targets(server).await?,
        };
        let (mode, ca) = match &server.tls {
            Tls::Verify { ca } => (PgSslMode::VerifyFull, ca.as_deref()),
            Tls::Off => (PgSslMode::Disable, None),
        };
        let mut last = None;
        for target in targets {
            let mut options = PgConnectOptions::new_without_pgpass()
                .host(&target)
                .port(server.port)
                .username(&server.login)
                .password(server.password.expose())
                .database(database)
                .application_name(APPLICATION)
                .ssl_mode(mode)
                .options(SESSION)
                .disable_statement_logging();
            if let Some(directory) = &server.socket {
                options = options.socket(directory);
            }
            if let Some(ca) = ca {
                options = options.ssl_root_cert_from_pem(ca.as_bytes().to_vec());
            }
            let failure =
                match tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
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

    async fn ready(mut conn: PgConnection, server: &'a Server) -> Result<Session<'a>> {
        let (version, pid, started, own_role): (i32, i32, i64, bool) = sqlx::query_as(IDENTITY)
            .fetch_one(&mut conn)
            .await
            .map_err(fail(server))?;
        let mut session = Session {
            conn,
            server,
            version: u32::try_from(version).unwrap_or(0),
            ticket: client::track(Backend::Postgres { pid, started }),
        };
        if !own_role {
            return Err(error::failure(
                UNSUPPORTED,
                "a setting of the database or of the login changes the role of the panel's session",
            ));
        }
        if session.version >= TRANSACTION_TIMEOUT {
            session.run(NO_TRANSACTION_TIMEOUT).await?;
        }
        Ok(session)
    }

    fn supported(&self) -> Result<()> {
        if self.version >= MINIMUM {
            Ok(())
        } else {
            Err(error::failure(
                UNSUPPORTED,
                format!(
                    "the server runs PostgreSQL {}, older than {MINIMUM_TEXT}",
                    self.version / 10_000
                ),
            ))
        }
    }

    async fn run(&mut self, sql: &str) -> Result<()> {
        #[cfg(test)]
        tests::boundary(&mut self.conn).await;
        let server = self.server;
        (&mut self.conn)
            .execute(sql)
            .await
            .map(drop)
            .map_err(fail(server))
    }

    async fn long(&mut self) -> Result<()> {
        self.run(LONG_STATEMENT).await
    }

    async fn run_secret(&mut self, sql: &str) -> Result<()> {
        (&mut self.conn)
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
        if let Err(source) = self.conn.close().await {
            tracing::debug!(error = %error::sqlx(source, Reveal::Nothing), "closing a database connection failed");
        }
        self.ticket.release();
    }
}

pub(crate) async fn end(server: &Server, pid: i32, started: i64) -> Result<()> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    sqlx::query_scalar::<_, bool>(END)
        .bind(pid)
        .bind(started)
        .bind(END_WAIT_MS)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let left: bool = sqlx::query_scalar(STILL_THERE)
        .bind(pid)
        .bind(started)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    session.close().await;
    if left {
        Err(error::failure(
            BUSY,
            "the session cut by the time limit still runs on the server",
        ))
    } else {
        Ok(())
    }
}

pub(crate) async fn probe(server: &Server) -> Result<Probe> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    let (version, login, create_databases, create_logins, superuser): (
        String,
        String,
        bool,
        bool,
        bool,
    ) = sqlx::query_as(PROBE)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let identity = match sqlx::query_scalar::<_, Option<String>>(SYSTEM_IDENTIFIER)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))
    {
        Ok(identity) => identity.map(|identity| error::clip(&identity)),
        Err(refused) if refused.key() == DENIED => None,
        Err(failure) => return Err(failure),
    };
    let number = session.version;
    session.close().await;
    Ok(Probe {
        flavor: Flavor::Postgresql,
        version: error::clip(&version),
        major: number / 10_000,
        minor: number % 10_000,
        login: error::clip(&login),
        create_databases,
        create_logins,
        superuser,
        minimum: MINIMUM_TEXT,
        supported: number >= MINIMUM,
        public_schema_open: number < PUBLIC_SCHEMA_CLOSED,
        identity,
        agent_journal: false,
    })
}

async fn listing<T>(session: &mut Session<'_>, sql: &'static str) -> Result<Vec<T>>
where
    T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    let server = session.server;
    let mut attempt = 1;
    loop {
        let mut vanished = false;
        let rows = sqlx::query_as(sql)
            .fetch(&mut session.conn)
            .inspect_err(|source| vanished = error::undefined_database(source));
        let read = capped(rows, fail(server)).await;
        if !vanished || attempt == LISTING_ATTEMPTS {
            return read;
        }
        attempt += 1;
    }
}

pub(crate) async fn databases(server: &Server) -> Result<Vec<Database>> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    let rows: Vec<(String, String, String, Option<i64>, bool, bool)> =
        listing(&mut session, DATABASES).await?;
    session.close().await;
    Ok(rows
        .into_iter()
        .map(
            |(name, owner, encoding, size, accepts_connections, template)| Database {
                reserved: template
                    || name::postgres_reserved_database(&name, &server.maintenance_db),
                name: error::clip(&name),
                owner: Some(error::clip(&owner)),
                encoding: Some(error::clip(&encoding)),
                size_bytes: size.and_then(|size| u64::try_from(size).ok()),
                accepts_connections,
            },
        )
        .collect())
}

pub(crate) async fn sizes(server: &Server) -> Result<Vec<Size>> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    let rows: Vec<(String, Option<i64>)> = listing(&mut session, SIZES).await?;
    session.close().await;
    Ok(rows
        .into_iter()
        .filter_map(|(database, bytes)| {
            Some(Size {
                database: error::clip(&database),
                bytes: u64::try_from(bytes?).unwrap_or(0),
            })
        })
        .collect())
}

pub(crate) async fn logins(server: &Server) -> Result<Vec<Login>> {
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    let rows: Vec<(String, bool, bool, bool, bool, bool)> = capped(
        sqlx::query_as(LOGINS).fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    session.close().await;
    Ok(rows
        .into_iter()
        .map(
            |(name, can_login, superuser, privileged, member, alterable)| Login {
                reserved: privileged || name::postgres_reserved_role(&name, &server.login),
                name: error::clip(&name),
                hosts: Vec::new(),
                can_login,
                superuser,
                member: Some(member),
                alterable: Some(alterable),
            },
        )
        .collect())
}

fn checked_database<'n>(server: &Server, database: &'n str) -> Result<&'n str> {
    let database = name::postgres_database(database)?;
    if name::postgres_reserved_database(database, &server.maintenance_db) {
        return Err(name::reserved(format!("the database {database}")));
    }
    Ok(database)
}

fn checked_login<'n>(server: &Server, login: &'n str) -> Result<&'n str> {
    let login = name::postgres_login(login)?;
    if name::postgres_reserved_role(login, &server.login) {
        return Err(name::reserved(format!("the role {login}")));
    }
    Ok(login)
}

fn no_hosts<T>(hosts: &[T]) -> Result<()> {
    if hosts.is_empty() {
        Ok(())
    } else {
        Err(error::failure(
            UNSUPPORTED,
            "a PostgreSQL login has no client addresses",
        ))
    }
}

fn self_grant(owner: &str, version: u32) -> String {
    if version >= MEMBERSHIP_OPTIONS {
        format!(
            "GRANT {} TO SESSION_USER WITH INHERIT TRUE, SET TRUE",
            ident(owner)
        )
    } else {
        format!("GRANT {} TO SESSION_USER", ident(owner))
    }
}

fn grant_membership(owner: &str, login: &str, version: u32) -> String {
    if version >= MEMBERSHIP_OPTIONS {
        format!(
            "GRANT {} TO {} WITH INHERIT TRUE, SET TRUE",
            ident(owner),
            ident(login)
        )
    } else {
        format!("GRANT {} TO {}", ident(owner), ident(login))
    }
}

async fn owner_of(session: &mut Session<'_>, database: &str) -> Result<Option<(String, bool)>> {
    let server = session.server;
    sqlx::query_as(OWNER_OF)
        .bind(database)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))
}

fn mark(database: &str) -> String {
    format!("{APPLICATION} is creating the database {database}")
}

async fn resumable(session: &mut Session<'_>, owner: &str, database: &str) -> Result<Option<bool>> {
    let server = session.server;
    let found: Option<(Option<String>, bool, bool, bool)> = sqlx::query_as(MARKED)
        .bind(owner)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let Some((comment, logs_in, privileged, shared)) = found else {
        return Ok(None);
    };
    if comment.as_deref() != Some(mark(database).as_str()) || logs_in || privileged || shared {
        return Ok(Some(false));
    }
    let owned = owned(session, owner).await?;
    Ok(Some(owned.iter().all(|item| {
        item.kind == "database" && item.database.as_deref() == Some(database)
    })))
}

pub(crate) async fn create_database(server: &Server, name: &str) -> Result<()> {
    let database = checked_database(server, name::postgres_new_database(name)?)?;
    let owner = name::owner_of(database);
    if name::postgres_reserved_role(&owner, &server.login) {
        return Err(name::reserved(format!("the role {owner}")));
    }
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    session.long().await?;
    let found = owner_of(&mut session, database).await?;
    let resumable = resumable(&mut session, &owner, database).await?;
    match (found, resumable) {
        (Some((found, _)), Some(true)) if found == owner => {
            seal(&mut session, database, &owner).await?;
            session.close().await;
            return Ok(());
        }
        (Some(_), _) => return Err(error::failure(EXISTS, format!("the database {database}"))),
        (None, Some(false)) => return Err(error::failure(EXISTS, format!("the role {owner}"))),
        (None, Some(true)) => {}
        (None, None) => {
            session.run("BEGIN").await?;
            session
                .run(&format!("CREATE ROLE {} NOLOGIN", ident(&owner)))
                .await?;
            session
                .run(&format!(
                    "COMMENT ON ROLE {} IS {}",
                    ident(&owner),
                    literal(&mark(database))
                ))
                .await?;
            session.run(&self_grant(&owner, session.version)).await?;
            session.run("COMMIT").await?;
        }
    }
    let create = format!(
        "CREATE DATABASE {} OWNER {} TEMPLATE template0 ENCODING 'UTF8' ALLOW_CONNECTIONS false",
        ident(database),
        ident(&owner)
    );
    if let Err(failure) = session.run(&create).await {
        session.undo(&format!("DROP ROLE {}", ident(&owner))).await;
        return Err(failure);
    }
    if let Err(failure) = seal(&mut session, database, &owner).await {
        session.undo("ROLLBACK").await;
        session
            .undo(&format!("DROP DATABASE {}", ident(database)))
            .await;
        session.undo(&format!("DROP ROLE {}", ident(&owner))).await;
        return Err(failure);
    }
    session.close().await;
    Ok(())
}

fn entrance(database: &str, owner: &str) -> [String; 4] {
    let database = ident(database);
    [
        format!("SET LOCAL ROLE {}", ident(owner)),
        format!("REVOKE ALL ON DATABASE {database} FROM PUBLIC"),
        format!("GRANT CONNECT ON DATABASE {database} TO SESSION_USER"),
        format!("ALTER DATABASE {database} ALLOW_CONNECTIONS true"),
    ]
}

async fn together(session: &mut Session<'_>, statements: &[String]) -> Result<()> {
    session.run("BEGIN").await?;
    for statement in statements {
        session.run(statement).await?;
    }
    session.run("COMMIT").await
}

async fn seal(session: &mut Session<'_>, database: &str, owner: &str) -> Result<()> {
    let mut statements = Vec::from(entrance(database, owner));
    statements.push("SET LOCAL ROLE NONE".to_owned());
    statements.push(format!("COMMENT ON ROLE {} IS NULL", ident(owner)));
    together(session, &statements).await
}

pub(crate) async fn drop_database(
    server: &Server,
    name: &str,
    expected: Option<&str>,
) -> Result<Dropped> {
    let database = checked_database(server, name)?;
    if let Some(expected) = expected {
        name::postgres_login(expected)?;
    }
    let ours = name::owner_of(database);
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    session.long().await?;
    let Some((owner, owner_logs_in)) = owner_of(&mut session, database).await? else {
        let (owner_dropped, owner_left) = if expected == Some(ours.as_str()) {
            drop_owner(&mut session, &ours).await?
        } else {
            (false, None)
        };
        session.close().await;
        return Ok(Dropped {
            existed: false,
            owner_dropped,
            owner_left,
        });
    };
    if expected != Some(owner.as_str()) {
        return Err(error::failure(
            OWNER,
            format!(
                "{database} belongs to {}, not to {}",
                error::clip(&owner),
                expected.unwrap_or("the owner the panel expects")
            ),
        ));
    }
    let drop = format!("DROP DATABASE {} WITH (FORCE)", ident(database));
    if let Err(failure) = session.run(&drop).await {
        return Err(blocked(&mut session, database, failure).await);
    }
    let (owner_dropped, owner_left) = if owner == ours && !owner_logs_in {
        drop_owner(&mut session, &ours).await?
    } else {
        (false, None)
    };
    session.close().await;
    Ok(Dropped {
        existed: true,
        owner_dropped,
        owner_left,
    })
}

async fn blocked(session: &mut Session<'_>, database: &str, failure: KeelError) -> KeelError {
    if failure.key() != DENIED {
        return failure;
    }
    let server = session.server;
    let busy: std::result::Result<Option<bool>, KeelError> = sqlx::query_scalar(BLOCKED)
        .bind(database)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server));
    match busy {
        Ok(Some(true)) => error::failure(
            BUSY,
            format!(
                "sessions of other logins are open on {database}, and the panel's login may not end them"
            ),
        ),
        Ok(_) => failure,
        Err(cause) => {
            tracing::warn!(error = %cause, "the cause of a refused drop could not be read");
            failure
        }
    }
}

async fn drop_owner(session: &mut Session<'_>, owner: &str) -> Result<(bool, Option<String>)> {
    let Some((privileged, logs_in, _)) = role(session, owner).await? else {
        return Ok((false, None));
    };
    if privileged || logs_in {
        return Ok((
            false,
            Some(format!(
                "{owner} can log in or is privileged, so it is not an owner role the panel made"
            )),
        ));
    }
    let owned = owned(session, owner).await?;
    if !owned.is_empty() {
        return Ok((
            false,
            Some(format!("{owner} still owns {}", describe(&owned))),
        ));
    }
    match session.run(&format!("DROP ROLE {}", ident(owner))).await {
        Ok(()) => Ok((true, None)),
        Err(failure) => Ok((
            false,
            Some(format!(
                "{owner} could not be dropped: {}",
                error::detail(&failure)
            )),
        )),
    }
}

async fn role(session: &mut Session<'_>, login: &str) -> Result<Option<(bool, bool, bool)>> {
    let server = session.server;
    sqlx::query_as(ROLE)
        .bind(login)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))
}

async fn guard_login(session: &mut Session<'_>, login: &str) -> Result<()> {
    match role(session, login).await? {
        None => Err(error::failure(NOT_FOUND, format!("the login {login}"))),
        Some((true, _, _)) => Err(name::reserved(format!(
            "the login {login} is privileged: a superuser, with CREATEROLE, CREATEDB, BYPASSRLS or REPLICATION, or a member of a superuser or of a pg_ role"
        ))),
        Some((_, _, true)) => Err(name::reserved(format!(
            "the role {login} is the owner role of a database"
        ))),
        Some(_) => Ok(()),
    }
}

fn password_statement(prefix: &str, verifier: &str) -> zeroize::Zeroizing<String> {
    name::with_secret(prefix, verifier, "", push_postgres_literal)
}

pub(crate) async fn create_login(server: &Server, login: &NewLogin) -> Result<()> {
    let name = checked_login(server, &login.name)?;
    name::password(&login.password)?;
    no_hosts(&login.hosts)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    if role(&mut session, name).await?.is_some() {
        return Err(error::failure(EXISTS, format!("the login {name}")));
    }
    let verifier = scram::verifier(&login.password)?;
    let statement = password_statement(
        &format!(
            "CREATE ROLE {} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE INHERIT NOREPLICATION NOBYPASSRLS PASSWORD ",
            ident(name)
        ),
        &verifier,
    );
    session.run_secret(&statement).await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn set_password(server: &Server, login: &str, password: &Password) -> Result<()> {
    let login = checked_login(server, login)?;
    name::password(password)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    guard_login(&mut session, login).await?;
    let verifier = scram::verifier(password)?;
    let statement =
        password_statement(&format!("ALTER ROLE {} PASSWORD ", ident(login)), &verifier);
    session.run_secret(&statement).await?;
    session.close().await;
    Ok(())
}

pub(crate) async fn set_locked(server: &Server, login: &str, locked: bool) -> Result<()> {
    let login = checked_login(server, login)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    guard_login(&mut session, login).await?;
    let attribute = if locked { "NOLOGIN" } else { "LOGIN" };
    session
        .run(&format!("ALTER ROLE {} {attribute}", ident(login)))
        .await?;
    session.close().await;
    Ok(())
}

async fn owned(session: &mut Session<'_>, login: &str) -> Result<Vec<Owned>> {
    let server = session.server;
    let databases: Vec<String> = capped(
        sqlx::query_scalar(OWNED_DATABASES)
            .bind(login)
            .fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    let objects: Vec<(String, String, i64)> = capped(
        sqlx::query_as(OWNED_OBJECTS)
            .bind(login)
            .fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    let mut owned: Vec<Owned> = databases
        .into_iter()
        .map(|database| Owned {
            database: Some(error::clip(&database)),
            kind: "database".to_owned(),
            count: 1,
        })
        .collect();
    owned.extend(objects.into_iter().map(|(database, kind, count)| Owned {
        database: (!database.is_empty()).then(|| error::clip(&database)),
        kind: error::clip(&kind),
        count: u64::try_from(count).unwrap_or(0),
    }));
    Ok(owned)
}

pub(crate) fn describe(owned: &[Owned]) -> String {
    owned
        .iter()
        .map(|item| match &item.database {
            Some(database) if item.kind == "database" => format!("the database {database}"),
            Some(database) => format!("{} {} in {database}", item.count, item.kind),
            None => format!("{} {}", item.count, item.kind),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) async fn owned_by(server: &Server, login: &str) -> Result<Vec<Owned>> {
    let login = name::postgres_login(login)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    if role(&mut session, login).await?.is_none() {
        return Err(error::failure(NOT_FOUND, format!("the login {login}")));
    }
    let owned = owned(&mut session, login).await?;
    session.close().await;
    Ok(owned)
}

pub(crate) async fn drop_login(server: &Server, login: &str) -> Result<()> {
    let login = checked_login(server, login)?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    guard_login(&mut session, login).await?;
    let owned = owned(&mut session, login).await?;
    if !owned.is_empty() {
        return Err(error::failure(
            OWNS,
            format!("{login} owns {}", describe(&owned)),
        ));
    }
    let rights: Vec<String> = capped(
        sqlx::query_scalar(RIGHTS)
            .bind(login)
            .fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    if !rights.is_empty() {
        let places: Vec<String> = rights
            .iter()
            .map(|database| {
                if database.is_empty() {
                    "the cluster".to_owned()
                } else {
                    error::clip(database)
                }
            })
            .collect();
        return Err(error::failure(
            RIGHTS_LEFT,
            format!("{login} holds rights in {}", places.join(", ")),
        ));
    }
    session.run(&format!("DROP ROLE {}", ident(login))).await?;
    session.close().await;
    Ok(())
}

type Facts = (String, bool, bool, i64, bool, bool, bool, bool);

pub(crate) async fn set_access(server: &Server, access: &Access) -> Result<()> {
    let database = checked_database(server, &access.database)?;
    let login = checked_login(server, &access.login)?;
    no_hosts(&access.hosts)?;
    let tier = access.rights.tier();
    let mut session = Session::open(server, database).await?;
    session.supported()?;
    session.long().await?;
    session.run("BEGIN").await?;
    let facts: Option<Facts> = sqlx::query_as(FACTS)
        .bind(login)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let Some((
        owner,
        owner_super,
        owner_logs_in,
        owner_others,
        login_super,
        login_owner_role,
        member,
        setting,
    )) = facts
    else {
        return Err(error::failure(NOT_FOUND, format!("the login {login}")));
    };
    if login_super {
        return Err(name::reserved(format!("the login {login} is a superuser")));
    }
    if login_owner_role {
        return Err(name::reserved(format!(
            "the role {login} is the owner role of a database"
        )));
    }
    if owner == login {
        return Err(error::failure(
            OWNER,
            format!("{login} owns {database}; its rights come with the ownership"),
        ));
    }
    if owner_super || name::postgres_reserved_role(&owner, "") {
        return Err(name::reserved(format!(
            "the database {database} belongs to {}",
            error::clip(&owner)
        )));
    }
    let own_role = owner == name::owner_of(database) && !owner_logs_in && owner_others == 0;
    if tier == Tier::Change && !own_role {
        let owner = error::clip(&owner);
        return Err(error::failure(
            OWNER,
            format!(
                "{database} belongs to {owner}, not to a role of its own; changing it would hand over everything {owner} owns"
            ),
        ));
    }
    if own_role {
        for statement in membership_plan(
            &owner,
            login,
            database,
            tier,
            member,
            setting,
            session.version,
        ) {
            session.run(&statement).await?;
        }
    }
    session
        .run(&format!("SET LOCAL ROLE {}", ident(&owner)))
        .await?;
    for statement in database_plan(database, &owner, login, tier, own_role) {
        session.run(&statement).await?;
    }
    let schemas: Vec<String> = capped(
        sqlx::query_scalar(SCHEMAS)
            .bind(&owner)
            .fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    for schema in &schemas {
        for statement in schema_plan(schema, &owner, login, tier) {
            session.run(&statement).await?;
        }
    }
    if own_role {
        let wanted = tier == Tier::Change;
        let check = if wanted && session.version >= MEMBERSHIP_OPTIONS {
            MEMBER_WITH_OPTIONS
        } else {
            MEMBER
        };
        let now: bool = sqlx::query_scalar(check)
            .bind(&owner)
            .bind(login)
            .fetch_one(&mut session.conn)
            .await
            .map_err(fail(server))?;
        if now != wanted {
            return Err(error::failure(
                SERVER,
                format!(
                    "the membership of {login} in {owner} did not change; another role granted it"
                ),
            ));
        }
    }
    session.run("COMMIT").await?;
    session.close().await;
    Ok(())
}

fn membership_plan(
    owner: &str,
    login: &str,
    database: &str,
    tier: Tier,
    member: bool,
    setting: bool,
    version: u32,
) -> Vec<String> {
    let mut plan = Vec::new();
    if tier == Tier::Change {
        if !member || version >= MEMBERSHIP_OPTIONS {
            plan.push(grant_membership(owner, login, version));
        }
        plan.push(format!(
            "ALTER ROLE {} IN DATABASE {} SET role = {}",
            ident(login),
            ident(database),
            literal(owner)
        ));
    } else {
        if member {
            plan.push(format!("REVOKE {} FROM {}", ident(owner), ident(login)));
        }
        if setting {
            plan.push(format!(
                "ALTER ROLE {} IN DATABASE {} RESET role",
                ident(login),
                ident(database)
            ));
        }
    }
    plan
}

fn database_plan(
    database: &str,
    owner: &str,
    login: &str,
    tier: Tier,
    own_role: bool,
) -> Vec<String> {
    let mut plan = Vec::new();
    if own_role {
        plan.push(format!(
            "REVOKE ALL ON DATABASE {} FROM PUBLIC",
            ident(database)
        ));
    }
    if tier == Tier::None {
        plan.push(format!(
            "REVOKE ALL ON DATABASE {} FROM {}",
            ident(database),
            ident(login)
        ));
    } else {
        plan.push(format!(
            "GRANT CONNECT, TEMPORARY ON DATABASE {} TO {}",
            ident(database),
            ident(login)
        ));
    }
    for class in DEFAULT_CLASSES {
        plan.push(format!(
            "ALTER DEFAULT PRIVILEGES FOR ROLE {} REVOKE ALL ON {class} FROM {}",
            ident(owner),
            ident(login)
        ));
    }
    plan
}

fn granted(tier: Tier, class: &str) -> &'static [&'static str] {
    match (tier, class) {
        (Tier::None, _) => &[],
        (Tier::Read, "TABLES") | (Tier::Read, "SEQUENCES") => &["SELECT"],
        (Tier::Read, _) => &[],
        (_, "TABLES") => &TABLES,
        (_, "SEQUENCES") => &SEQUENCES,
        _ => &ROUTINES,
    }
}

fn schema_plan(schema: &str, owner: &str, login: &str, tier: Tier) -> Vec<String> {
    let (schema, owner, login) = (ident(schema), ident(owner), ident(login));
    let mut plan = vec![format!("REVOKE ALL ON SCHEMA {schema} FROM {login}")];
    for class in OBJECT_CLASSES {
        plan.push(format!(
            "REVOKE ALL ON ALL {class} IN SCHEMA {schema} FROM {login}"
        ));
        plan.push(format!(
            "ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} REVOKE ALL ON {class} FROM {login}"
        ));
    }
    if tier == Tier::None {
        return plan;
    }
    plan.push(format!("GRANT USAGE ON SCHEMA {schema} TO {login}"));
    for class in OBJECT_CLASSES {
        let give = granted(tier, class);
        if give.is_empty() {
            continue;
        }
        let give = give.join(", ");
        plan.push(format!(
            "GRANT {give} ON ALL {class} IN SCHEMA {schema} TO {login}"
        ));
        plan.push(format!(
            "ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} GRANT {give} ON {class} TO {login}"
        ));
    }
    plan
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::api::ServerKind;
    use crate::testing::{HOSTILE, server_from};

    struct Cut {
        left: AtomicUsize,
        reached: tokio::sync::Notify,
        pid: std::sync::Mutex<Option<i32>>,
    }

    tokio::task_local! {
        static CUT: Arc<Cut>;
    }

    pub(super) async fn boundary(conn: &mut PgConnection) {
        let Ok(cut) = CUT.try_with(Arc::clone) else {
            return;
        };
        if cut
            .left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return;
        }
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(conn)
            .await
            .unwrap();
        *cut.pid.lock().unwrap() = Some(pid);
        cut.reached.notify_one();
        std::future::pending::<()>().await;
    }

    async fn scalar<T>(server: &Server, sql: &str, bind: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        let mut watcher = Session::open(server, "postgres").await.unwrap();
        let value = sqlx::query_scalar(sql)
            .bind(bind)
            .fetch_one(&mut watcher.conn)
            .await
            .unwrap();
        watcher.close().await;
        value
    }

    #[tokio::test]
    async fn a_create_cut_between_any_two_statements_is_finished_by_a_repeat() {
        let server = server_from("KEEL_TEST_DATABASE_URL", ServerKind::Postgresql)
            .expect("KEEL_TEST_DATABASE_URL names a Postgres superuser");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros()
            % 1_000_000_000;
        let mut cuts = 0;
        for at in 0.. {
            let database = format!("kdbc_cut{stamp}_{at}");
            let owner = name::owner_of(&database);
            let cut = Arc::new(Cut {
                left: AtomicUsize::new(at),
                reached: tokio::sync::Notify::new(),
                pid: std::sync::Mutex::new(None),
            });
            let finished = tokio::select! {
                outcome = CUT.scope(Arc::clone(&cut), create_database(&server, &database)) => {
                    outcome.unwrap();
                    true
                }
                () = cut.reached.notified() => false,
            };
            if !finished {
                let pid = cut.pid.lock().unwrap().expect("the cut names its session");
                let mut gone = false;
                for _ in 0..100 {
                    let alive: bool = scalar(
                        &server,
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1::int)",
                        &pid.to_string(),
                    )
                    .await;
                    if !alive {
                        gone = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert!(gone, "the cut session {pid} is still there");
                let repeat = create_database(&server, &database).await;
                assert!(repeat.is_ok(), "cut before statement {at}: {repeat:?}");
                cuts += 1;
            }
            let sealed: bool = scalar(
                &server,
                "SELECT d.datallowconn AND NOT has_database_privilege('public', d.oid, 'CONNECT') \
                 AND shobj_description(d.datdba, 'pg_authid') IS NULL \
                 AND pg_get_userbyid(d.datdba) = $1 || '_owner' \
                 FROM pg_database d WHERE d.datname = $1",
                &database,
            )
            .await;
            assert!(
                sealed,
                "cut before statement {at}: the database is not finished"
            );
            let dropped = drop_database(&server, &database, Some(&owner))
                .await
                .unwrap();
            assert!(dropped.existed && dropped.owner_dropped, "{dropped:?}");
            if finished {
                break;
            }
        }
        assert!(cuts >= 10, "only {cuts} statements were cut");
    }

    #[tokio::test]
    async fn an_operation_cut_by_the_overall_limit_leaves_no_transaction_open() {
        let server = server_from("KEEL_TEST_DATABASE_URL", ServerKind::Postgresql)
            .expect("KEEL_TEST_DATABASE_URL names a Postgres superuser");
        let client = crate::client::Client::with_limits(
            1,
            Duration::from_millis(500),
            Duration::from_millis(500),
            Duration::from_secs(30),
        );
        let (started, pid) = tokio::sync::oneshot::channel();
        let outcome = client
            .read(&server, move |server| async move {
                let mut session = Session::open(&server, "postgres").await?;
                session.run("BEGIN").await?;
                session
                    .run("CREATE TEMPORARY TABLE kdbc_cut (id int)")
                    .await?;
                let backend: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(&mut session.conn)
                    .await
                    .unwrap();
                started.send(backend).unwrap();
                tokio::time::sleep(Duration::from_secs(30)).await;
                session.run("COMMIT").await
            })
            .await;
        assert_eq!(outcome.unwrap_err().key(), "dbclient.error.timeout");
        let backend = pid.await.unwrap();
        let mut watcher = Session::open(&server, "postgres").await.unwrap();
        let mut states = Vec::new();
        for _ in 0..50 {
            states = sqlx::query_scalar::<_, Option<String>>(
                "SELECT state FROM pg_stat_activity WHERE pid = $1",
            )
            .bind(backend)
            .fetch_all(&mut watcher.conn)
            .await
            .unwrap();
            if states.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        watcher.close().await;
        assert!(states.is_empty(), "the backend is still there: {states:?}");
    }

    #[tokio::test]
    async fn a_change_cut_inside_a_statement_keeps_the_lock_until_its_session_is_gone() {
        let server = server_from("KEEL_TEST_DATABASE_URL", ServerKind::Postgresql)
            .expect("KEEL_TEST_DATABASE_URL names a Postgres superuser");
        let client = crate::client::Client::with_limits(
            4,
            Duration::from_millis(500),
            Duration::from_millis(500),
            Duration::from_secs(30),
        );
        let (started, pid) = tokio::sync::oneshot::channel();
        let outcome = client
            .change(&server, move |server| async move {
                let mut session = Session::open(&server, "postgres").await?;
                let backend: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(&mut session.conn)
                    .await
                    .unwrap();
                started.send(backend).unwrap();
                session.run("SELECT pg_sleep(8)").await
            })
            .await;
        assert_eq!(outcome.unwrap_err().key(), "dbclient.error.timeout");
        let backend = pid.await.unwrap();
        let alive = client
            .change(&server, move |server| async move {
                let mut watcher = Session::open(&server, "postgres").await?;
                let alive: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)",
                )
                .bind(backend)
                .fetch_one(&mut watcher.conn)
                .await
                .unwrap();
                watcher.close().await;
                Ok(alive)
            })
            .await
            .unwrap();
        assert!(!alive, "the cut statement still runs on the server");
    }

    #[tokio::test]
    async fn a_session_carries_its_timeouts_and_reads_back_every_quoted_value() {
        let server = server_from("KEEL_TEST_DATABASE_URL", ServerKind::Postgresql)
            .expect("KEEL_TEST_DATABASE_URL names a Postgres superuser");
        let mut session = Session::open(&server, "postgres").await.unwrap();
        for (setting, wanted) in SESSION
            .iter()
            .map(|(setting, value)| (*setting, value.replace('\\', "")))
            .chain([("application_name", APPLICATION.to_owned())])
        {
            let read: String = sqlx::query_scalar("SELECT current_setting($1)")
                .bind(setting)
                .fetch_one(&mut session.conn)
                .await
                .unwrap();
            assert_eq!(read, wanted, "{setting}");
        }
        session.long().await.unwrap();
        let long: String = sqlx::query_scalar("SELECT current_setting('statement_timeout')")
            .fetch_one(&mut session.conn)
            .await
            .unwrap();
        assert_eq!(long, "10min");
        for value in HOSTILE
            .iter()
            .copied()
            .filter(|value| !value.contains('\u{0}'))
        {
            let sql = format!("SELECT {} AS {}", literal(value), ident(value));
            let row = sqlx::query(&sql)
                .fetch_one(&mut session.conn)
                .await
                .unwrap();
            let column = sqlx::Column::name(&sqlx::Row::columns(&row)[0]).to_owned();
            let read: String = sqlx::Row::get(&row, 0);
            assert_eq!(read, value);
            assert_eq!(column, value);
        }
        session.close().await;
    }

    #[test]
    fn a_new_password_reaches_the_server_only_as_a_verifier() {
        let verifier = scram::verifier(&Password::new("it's-a-secret")).unwrap();
        let statement = password_statement("ALTER ROLE \"shop\" PASSWORD ", &verifier);
        assert!(statement.starts_with("ALTER ROLE \"shop\" PASSWORD 'SCRAM-SHA-256$4096:"));
        assert!(!statement.contains("secret"));
    }

    #[test]
    fn read_grants_select_now_and_for_later_objects_and_takes_back_the_rest() {
        let plan = schema_plan("public", "shop_owner", "reader", Tier::Read);
        assert!(plan.contains(&"GRANT USAGE ON SCHEMA \"public\" TO \"reader\"".to_owned()));
        assert!(
            plan.contains(
                &"GRANT SELECT ON ALL TABLES IN SCHEMA \"public\" TO \"reader\"".to_owned()
            )
        );
        assert!(plan.contains(&"ALTER DEFAULT PRIVILEGES FOR ROLE \"shop_owner\" IN SCHEMA \"public\" GRANT SELECT ON TABLES TO \"reader\"".to_owned()));
        assert!(!plan.iter().any(|statement| statement.contains("EXECUTE")));
        let write = schema_plan("public", "shop_owner", "writer", Tier::Write);
        assert!(
            write.contains(
                &"GRANT SELECT, USAGE, UPDATE ON ALL SEQUENCES IN SCHEMA \"public\" TO \"writer\""
                    .to_owned()
            )
        );
        for (plan, login) in [(&plan, "reader"), (&write, "writer")] {
            let first = plan
                .iter()
                .position(|statement| statement.starts_with("GRANT"))
                .unwrap();
            let all = format!("REVOKE ALL ON ALL TABLES IN SCHEMA \"public\" FROM \"{login}\"");
            assert!(plan[..first].contains(&all), "{plan:?}");
            assert!(
                plan[first..]
                    .iter()
                    .all(|statement| !statement.contains("REVOKE"))
            );
        }
        let database = database_plan("shop", "shop_owner", "reader", Tier::Read, true);
        assert_eq!(database[0], "REVOKE ALL ON DATABASE \"shop\" FROM PUBLIC");
        for class in ["TABLES", "SEQUENCES", "ROUTINES", "TYPES", "SCHEMAS"] {
            let global = format!(
                "ALTER DEFAULT PRIVILEGES FOR ROLE \"shop_owner\" REVOKE ALL ON {class} FROM \"reader\""
            );
            assert!(database.contains(&global), "{class}");
        }
        let adopted = database_plan("shop", "globalart", "reader", Tier::None, false);
        assert!(!adopted.iter().any(|statement| statement.contains("PUBLIC")));
        let none = schema_plan("we\"ird", "shop_owner", "gone", Tier::None);
        assert!(none.contains(&"REVOKE ALL ON SCHEMA \"we\"\"ird\" FROM \"gone\"".to_owned()));
        assert!(none.iter().all(|statement| !statement.contains("GRANT ")));
    }

    #[test]
    fn change_is_membership_in_the_owner_role_with_its_options_from_postgresql_16() {
        let sixteen = membership_plan(
            "shop_owner",
            "dev",
            "shop",
            Tier::Change,
            false,
            false,
            160_004,
        );
        assert_eq!(
            sixteen,
            [
                "GRANT \"shop_owner\" TO \"dev\" WITH INHERIT TRUE, SET TRUE",
                "ALTER ROLE \"dev\" IN DATABASE \"shop\" SET role = 'shop_owner'"
            ]
        );
        let fourteen = membership_plan(
            "shop_owner",
            "dev",
            "shop",
            Tier::Change,
            true,
            true,
            140_010,
        );
        assert_eq!(
            fourteen,
            ["ALTER ROLE \"dev\" IN DATABASE \"shop\" SET role = 'shop_owner'"]
        );
        let taken = membership_plan(
            "shop_owner",
            "dev",
            "shop",
            Tier::Write,
            true,
            true,
            170_000,
        );
        assert_eq!(
            taken,
            [
                "REVOKE \"shop_owner\" FROM \"dev\"",
                "ALTER ROLE \"dev\" IN DATABASE \"shop\" RESET role"
            ]
        );
        assert!(membership_plan("o", "l", "d", Tier::Read, false, false, 170_000).is_empty());
        assert_eq!(
            self_grant("shop_owner", 150_000),
            "GRANT \"shop_owner\" TO SESSION_USER"
        );
    }

    #[tokio::test]
    async fn a_listing_is_read_again_only_for_a_vanished_database_and_five_times_at_most() {
        let server = server_from("KEEL_TEST_DATABASE_URL", ServerKind::Postgresql)
            .expect("KEEL_TEST_DATABASE_URL names a Postgres superuser");
        let mut session = Session::open(&server, "postgres").await.unwrap();
        for sql in [
            "CREATE TEMPORARY SEQUENCE kdbc_runs",
            "CREATE FUNCTION pg_temp.kdbc_list(state text, failing bigint) RETURNS bigint \
             LANGUAGE plpgsql AS $$ BEGIN IF nextval('pg_temp.kdbc_runs') <= failing THEN \
             RAISE EXCEPTION 'refused' USING ERRCODE = state; END IF; RETURN 7; END $$",
        ] {
            session.run(sql).await.unwrap();
        }
        for (sql, answer, runs) in [
            ("SELECT pg_temp.kdbc_list('3D000', 4)", Ok(vec![(7,)]), 5),
            ("SELECT pg_temp.kdbc_list('3D000', 5)", Err(NOT_FOUND), 5),
            ("SELECT pg_temp.kdbc_list('42704', 1)", Err(NOT_FOUND), 1),
        ] {
            session
                .run("ALTER SEQUENCE pg_temp.kdbc_runs RESTART")
                .await
                .unwrap();
            let read = listing::<(i64,)>(&mut session, sql).await;
            assert_eq!(
                read.as_ref().map_err(KeelError::key),
                answer.as_ref().map_err(|key| *key),
                "{sql}"
            );
            let ran: i64 = sqlx::query_scalar("SELECT last_value FROM pg_temp.kdbc_runs")
                .fetch_one(&mut session.conn)
                .await
                .unwrap();
            assert_eq!(ran, runs, "{sql}");
        }
        session.close().await;
    }
}
