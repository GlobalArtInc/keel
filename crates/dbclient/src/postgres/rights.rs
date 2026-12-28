use keel_sdk::Result;

use super::back::shape_of;
use super::{Session, fail};
use crate::api::{Closed, LargeObjects, Readable, Server, Shape};
use crate::dump::Facts;
use crate::error::{self, NOT_FOUND};
use crate::name;
use crate::rows::capped;

macro_rules! of_users {
    () => {
        "n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'"
    };
}

macro_rules! dumped {
    () => {
        "c.relkind IN ('r', 'p', 'S') \
        AND (NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass \
        AND d.objid = c.oid AND d.deptype = 'e') \
        OR EXISTS (SELECT 1 FROM pg_extension x WHERE c.oid = ANY (x.extconfig)))"
    };
}

const DOOR: &str = "SELECT current_user::text, d.datname::text, \
    has_database_privilege(d.oid, 'CONNECT'), \
    CASE WHEN has_database_privilege(d.oid, 'CONNECT') OR pg_has_role('pg_read_all_stats', 'USAGE') \
    THEN pg_database_size(d.oid) END FROM pg_database d WHERE d.datname = $1";
const SIZE: &str = "SELECT pg_database_size(current_database())";
const RELATIONS: &str = concat!(
    "WITH held AS MATERIALIZED (SELECT format('%I.%I', n.nspname, c.relname) AS name, \
    c.relkind = 'S' AS sequence, \
    CASE c.relkind WHEN 'S' THEN NOT has_sequence_privilege(c.oid, 'SELECT') \
    ELSE NOT has_table_privilege(c.oid, 'SELECT') END AS closed, \
    CASE c.relkind WHEN 'r' THEN row_security_active(c.oid) ELSE false END AS guarded \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE ",
    of_users!(),
    " AND ",
    dumped!(),
    ") SELECT count(*) FILTER (WHERE closed AND NOT sequence), \
    COALESCE((array_agg(name ORDER BY name) FILTER (WHERE closed AND NOT sequence))[1:20], '{}'), \
    count(*) FILTER (WHERE closed AND sequence), \
    COALESCE((array_agg(name ORDER BY name) FILTER (WHERE closed AND sequence))[1:20], '{}'), \
    count(*) FILTER (WHERE guarded), \
    COALESCE((array_agg(name ORDER BY name) FILTER (WHERE guarded))[1:20], '{}') FROM held"
);
const SCHEMAS: &str = concat!(
    "SELECT count(*), \
    COALESCE((array_agg(quote_ident(n.nspname) ORDER BY n.nspname))[1:20], '{}') \
    FROM pg_namespace n WHERE ",
    of_users!(),
    " AND NOT has_schema_privilege(n.oid, 'USAGE') \
    AND (NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_namespace'::regclass \
    AND d.objid = n.oid AND d.deptype = 'e') \
    OR EXISTS (SELECT 1 FROM pg_class c WHERE c.relnamespace = n.oid AND ",
    dumped!(),
    "))"
);
const LARGE_OBJECTS: &str = "SELECT pg_get_userbyid(m.owner)::text, m.held, \
    COALESCE((SELECT EXISTS (SELECT 1 FROM pg_roles g WHERE (g.rolsuper OR g.rolcreaterole \
    OR g.rolcreatedb OR g.rolreplication OR g.rolbypassrls \
    OR (g.rolname LIKE 'pg\\_%' AND g.rolname <> 'pg_database_owner')) \
    AND pg_has_role(r.oid, g.oid, 'MEMBER')) FROM pg_roles r WHERE r.oid = m.owner), true) \
    FROM (SELECT o.lomowner AS owner, count(*) AS held FROM pg_largeobject_metadata o \
    GROUP BY o.lomowner) m WHERE NOT pg_has_role(m.owner, 'USAGE') ORDER BY 1";
const UNTRUSTED: &str = "SELECT e.extname::text FROM pg_extension e \
    WHERE NOT EXISTS (SELECT 1 FROM pg_available_extension_versions v \
    WHERE v.name = e.extname AND (v.trusted OR NOT v.superuser)) ORDER BY 1";

type Relations = (i64, Vec<String>, i64, Vec<String>, i64, Vec<String>);

fn closed(count: i64, names: &[String]) -> Closed {
    Closed {
        count: u64::try_from(count).unwrap_or(0),
        names: names.iter().map(|name| error::clip(name)).collect(),
    }
}

pub(crate) async fn readable(server: &Server, database: &str) -> Result<Readable> {
    name::startup(database, "database name")?;
    let mut session = Session::open(server, &server.maintenance_db).await?;
    session.supported()?;
    let door: Option<(String, String, bool, Option<i64>)> = sqlx::query_as(DOOR)
        .bind(database)
        .fetch_optional(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let shape = shape_of(&mut session, database).await?;
    let major = session.version / 10_000;
    session.close().await;
    let Some((login, database, connect, size)) = door else {
        return Err(error::failure(
            NOT_FOUND,
            format!("the database {database}"),
        ));
    };
    let size_bytes = size.and_then(|size| u64::try_from(size).ok());
    let mut readable = Readable {
        login,
        database,
        major,
        size_bytes,
        connect,
        tables: Closed::default(),
        sequences: Closed::default(),
        schemas: Closed::default(),
        guarded: Closed::default(),
        large_objects: Vec::new(),
        untrusted_extensions: Vec::new(),
        shape: shape.map(|shape| Shape {
            size_bytes,
            ..shape
        }),
    };
    if !connect {
        return Ok(readable);
    }
    let mut session = Session::open(server, &readable.database).await?;
    let (tables, table_names, sequences, sequence_names, guarded, guarded_names): Relations =
        sqlx::query_as(RELATIONS)
            .fetch_one(&mut session.conn)
            .await
            .map_err(fail(server))?;
    let (schemas, schema_names): (i64, Vec<String>) = sqlx::query_as(SCHEMAS)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let owners: Vec<(String, i64, bool)> = capped(
        sqlx::query_as(LARGE_OBJECTS).fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    let untrusted: Vec<String> = capped(
        sqlx::query_scalar(UNTRUSTED).fetch(&mut session.conn),
        fail(server),
    )
    .await?;
    session.close().await;
    readable.tables = closed(tables, &table_names);
    readable.sequences = closed(sequences, &sequence_names);
    readable.guarded = closed(guarded, &guarded_names);
    readable.schemas = closed(schemas, &schema_names);
    readable.large_objects = owners
        .into_iter()
        .map(|(owner, count, privileged)| {
            let shown = error::clip(&owner);
            LargeObjects {
                grantable: !privileged && shown == owner,
                owner: shown,
                count: u64::try_from(count).unwrap_or(0),
            }
        })
        .collect();
    readable.untrusted_extensions = untrusted.iter().map(|name| error::clip(name)).collect();
    Ok(readable)
}

pub(crate) async fn gauge(server: &Server, database: &str) -> Result<Facts> {
    let mut session = Session::open(server, database).await?;
    session.supported()?;
    let size: i64 = sqlx::query_scalar(SIZE)
        .fetch_one(&mut session.conn)
        .await
        .map_err(fail(server))?;
    let major = session.version / 10_000;
    session.close().await;
    Ok(Facts {
        major,
        size: u64::try_from(size).unwrap_or(0),
    })
}
