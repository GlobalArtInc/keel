use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use sha2::{Digest, Sha256};

const KEY_BYTES: usize = 16;
pub(super) const MARK_BYTES: usize = 8;

pub(super) const VERSION: &str = "SHOW server_version_num;\n";

pub(super) const HELD: &str = "SELECT d.oid, o.rolname = d.datname || '_owner' \
    AND NOT (o.rolcanlogin OR o.rolsuper OR o.rolcreatedb OR o.rolcreaterole OR o.rolreplication OR o.rolbypassrls) \
    AND NOT EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = o.oid), \
    pg_database_size(d.oid), current_setting('data_directory') \
    FROM pg_database d JOIN pg_roles o ON o.oid = d.datdba WHERE d.datname = ";

const LEVELS: &str = "(NULL::boolean, 'GRANT USAGE ON SCHEMA %1$I TO %2$I'),
    (false, 'GRANT SELECT ON ALL TABLES IN SCHEMA %1$I TO %2$I'),
    (false, 'GRANT SELECT ON ALL SEQUENCES IN SCHEMA %1$I TO %2$I'),
    (false, 'ALTER DEFAULT PRIVILEGES FOR ROLE %3$I IN SCHEMA %1$I GRANT SELECT ON TABLES TO %2$I'),
    (false, 'ALTER DEFAULT PRIVILEGES FOR ROLE %3$I IN SCHEMA %1$I GRANT SELECT ON SEQUENCES TO %2$I'),
    (true, 'GRANT SELECT, INSERT, UPDATE, DELETE, TRUNCATE ON ALL TABLES IN SCHEMA %1$I TO %2$I'),
    (true, 'GRANT SELECT, USAGE, UPDATE ON ALL SEQUENCES IN SCHEMA %1$I TO %2$I'),
    (true, 'GRANT EXECUTE ON ALL ROUTINES IN SCHEMA %1$I TO %2$I'),
    (true, 'ALTER DEFAULT PRIVILEGES FOR ROLE %3$I IN SCHEMA %1$I GRANT SELECT, INSERT, UPDATE, DELETE, TRUNCATE ON TABLES TO %2$I'),
    (true, 'ALTER DEFAULT PRIVILEGES FOR ROLE %3$I IN SCHEMA %1$I GRANT SELECT, USAGE, UPDATE ON SEQUENCES TO %2$I'),
    (true, 'ALTER DEFAULT PRIVILEGES FOR ROLE %3$I IN SCHEMA %1$I GRANT EXECUTE ON ROUTINES TO %2$I')";

pub(super) fn key(database: &str) -> String {
    let digest: [u8; 32] = Sha256::digest(database.as_bytes()).into();
    hex(&digest[..KEY_BYTES])
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Leftover {
    pub(super) database: Option<String>,
    key: String,
    mark: String,
}

pub(super) fn names() -> String {
    let left = format!(
        "'^keel[.](restore|replaced)[.][0-9a-f]{{{}}}[.][0-9a-f]{{{}}}$'",
        2 * KEY_BYTES,
        2 * MARK_BYTES
    );
    format!(
        "SELECT d.datname::text FROM pg_database d WHERE d.datname ~ '^[a-z][a-z0-9_-]*$' OR d.datname ~ {left} \
         UNION SELECT r.rolname::text FROM pg_roles r WHERE r.rolname ~ {left};\n"
    )
}

pub(super) fn leftovers(names: &str) -> BTreeSet<Leftover> {
    let databases: BTreeMap<String, &str> = names
        .lines()
        .filter(|name| !name.contains('.'))
        .map(|name| (key(name), name))
        .collect();
    let hex = |text: &str, bytes: usize| {
        text.len() == 2 * bytes && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    names
        .lines()
        .filter_map(|name| {
            let name = name.strip_prefix("keel.")?;
            let (key, mark) = name
                .strip_prefix("restore.")
                .or_else(|| name.strip_prefix("replaced."))?
                .split_once('.')?;
            (hex(key, KEY_BYTES) && hex(mark, MARK_BYTES)).then(|| Leftover {
                database: databases.get(key).map(|&name| name.to_owned()),
                key: key.to_owned(),
                mark: mark.to_owned(),
            })
        })
        .collect()
}

pub(super) fn sweep(database: &str) -> String {
    sweep_all(&format!("{}[.]", key(database)))
}

pub(super) fn sweep_one(left: &Leftover) -> String {
    sweep_all(&format!("{}[.]{}$", left.key, left.mark))
}

fn sweep_all(named: &str) -> String {
    let roles = format!("r.rolname ~ '^keel[.]restore[.]{named}'");
    let ended = format!(
        r"SELECT format('SELECT pg_terminate_backend(%s, 5000)', a.pid)
FROM pg_stat_activity a JOIN pg_roles r ON r.oid = a.usesysid WHERE {roles}
\gexec"
    );
    format!(
        r"\unset ON_ERROR_STOP
SELECT format('ALTER DATABASE %I IS_TEMPLATE false', d.datname), format('DROP DATABASE %I WITH (FORCE)', d.datname)
FROM pg_database d WHERE d.datname ~ '^keel[.](restore|replaced)[.]{named}'
\gexec
{ended}
SELECT format('ALTER ROLE %I NOLOGIN PASSWORD NULL', r.rolname) FROM pg_roles r WHERE {roles}
\gexec
SELECT format('REVOKE %I FROM %I GRANTED BY %I', pg_get_userbyid(m.roleid), r.rolname, pg_get_userbyid(m.grantor))
FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member WHERE {roles}
\gexec
{ended}
SELECT format('DROP ROLE %I', r.rolname) FROM pg_roles r WHERE {roles}
\gexec
"
    )
}

pub(super) struct Staging {
    database: String,
    owner: String,
    oid: u32,
    name: String,
    replaced: String,
    secret: String,
}

impl Staging {
    pub(super) fn new(database: &str, oid: u32, mark: &str, secret: String) -> Self {
        let key = key(database);
        Self {
            database: database.to_owned(),
            owner: format!("{database}_owner"),
            oid,
            name: format!("keel.restore.{key}.{mark}"),
            replaced: format!("keel.replaced.{key}.{mark}"),
            secret,
        }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    pub(super) fn secret(&self) -> &str {
        &self.secret
    }

    pub(super) fn create(&self, lifetime: Duration) -> String {
        format!(
            r"SELECT format('CREATE ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD %L VALID UNTIL %L',
    {name_text}, {secret}, clock_timestamp() + interval '{lifetime} seconds')
\gexec
GRANT {owner} TO {name} WITH INHERIT FALSE, SET TRUE;
SELECT format('CREATE DATABASE %I OWNER %I TEMPLATE template0 ALLOW_CONNECTIONS false ENCODING %L LOCALE_PROVIDER %s LC_COLLATE %L LC_CTYPE %L',
    {name_text}, {owner_text}, pg_encoding_to_char(d.encoding),
    CASE d.datlocprovider WHEN 'i' THEN 'icu' WHEN 'b' THEN 'builtin' ELSE 'libc' END, d.datcollate, d.datctype)
    || CASE d.datlocprovider WHEN 'i' THEN format(' ICU_LOCALE %L', d.datlocale) WHEN 'b' THEN format(' BUILTIN_LOCALE %L', d.datlocale) ELSE '' END
    || CASE WHEN d.daticurules IS NULL THEN '' ELSE format(' ICU_RULES %L', d.daticurules) END
FROM pg_database d WHERE d.oid = {oid}
\gexec
BEGIN;
REVOKE ALL ON DATABASE {name} FROM PUBLIC;
GRANT CONNECT ON DATABASE {name} TO {name};
ALTER DATABASE {name} ALLOW_CONNECTIONS true;
COMMIT;
",
            name = identifier(&self.name),
            name_text = literal(&self.name),
            owner = identifier(&self.owner),
            owner_text = literal(&self.owner),
            oid = self.oid,
            secret = literal(&self.secret),
            lifetime = lifetime.as_secs(),
        )
    }

    pub(super) fn grant(&self, logins: &[(&str, bool)]) -> String {
        let logins: Vec<String> = logins
            .iter()
            .map(|(login, write)| format!("({}, {write})", literal(login)))
            .collect();
        format!(
            r"SET ROLE {owner};
SELECT format(given.pattern, n.nspname, r.rolname, {owner_text})
FROM (VALUES {logins}) AS wanted(login, writes)
JOIN pg_roles r ON r.rolname = wanted.login AND r.rolname <> {owner_text}
    AND has_database_privilege(r.oid, {database_text}, 'CONNECT')
CROSS JOIN pg_namespace n
JOIN (VALUES {LEVELS}) AS given(writes, pattern) ON given.writes IS NULL OR given.writes = wanted.writes
WHERE n.nspname = 'public' OR pg_get_userbyid(n.nspowner) IN ({owner_text}, 'pg_database_owner')
\gexec
",
            owner = identifier(&self.owner),
            owner_text = literal(&self.owner),
            database_text = literal(&self.database),
            logins = logins.join(", "),
        )
    }

    pub(super) fn swap(&self) -> String {
        format!(
            r"BEGIN;
REVOKE ALL ON DATABASE {name} FROM {name};
REVOKE {owner} FROM {name};
ALTER ROLE {name} NOLOGIN PASSWORD NULL;
DELETE FROM pg_db_role_setting WHERE setdatabase = (SELECT n.oid FROM pg_database n WHERE n.datname = {name_text});
INSERT INTO pg_db_role_setting (setdatabase, setrole, setconfig)
    SELECT n.oid, s.setrole, s.setconfig FROM pg_db_role_setting s, pg_database n
    WHERE s.setdatabase = {oid} AND n.datname = {name_text};
SELECT format('GRANT %s ON DATABASE %I TO %s%s', a.privilege_type, {name_text},
    CASE a.grantee WHEN 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(a.grantee)) END,
    CASE WHEN a.is_grantable THEN ' WITH GRANT OPTION' ELSE '' END)
FROM pg_database d, aclexplode(COALESCE(d.datacl, acldefault('d', d.datdba))) a
WHERE d.oid = {oid} AND a.grantee <> d.datdba
\gexec
SELECT format('ALTER DATABASE %I CONNECTION LIMIT %s', {name_text}, d.datconnlimit)
FROM pg_database d WHERE d.oid = {oid} AND d.datconnlimit >= 0
\gexec
DO $swap$
BEGIN
    FOR attempt IN 1..10 LOOP
        PERFORM pg_stat_clear_snapshot();
        PERFORM pg_terminate_backend(a.pid, 5000) FROM pg_stat_activity a
            WHERE a.datname IN ({database_text}, {name_text}) AND a.pid <> pg_backend_pid();
        BEGIN
            ALTER DATABASE {database} RENAME TO {replaced};
            IF NOT EXISTS (SELECT 1 FROM pg_database d WHERE d.oid = {oid} AND d.datname = {replaced_text}) THEN
                RAISE EXCEPTION 'the database is another one than when its restore began';
            END IF;
            ALTER DATABASE {name} RENAME TO {database};
            RETURN;
        EXCEPTION WHEN object_in_use THEN
            IF attempt = 10 THEN
                RAISE;
            END IF;
        END;
    END LOOP;
END
$swap$;
ALTER DATABASE {replaced} OWNER TO CURRENT_USER;
ALTER DATABASE {replaced} ALLOW_CONNECTIONS false;
COMMIT;
",
            name = identifier(&self.name),
            name_text = literal(&self.name),
            owner = identifier(&self.owner),
            database = identifier(&self.database),
            database_text = literal(&self.database),
            replaced = identifier(&self.replaced),
            replaced_text = literal(&self.replaced),
            oid = self.oid,
        )
    }
}

fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub(super) fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
