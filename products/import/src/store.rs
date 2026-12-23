use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement, Value as SqlValue};

use crate::intake::Object;

const OPEN_SOURCE: &str = "INSERT INTO import_source (id, source_key, flavour, label, created_at) \
     VALUES ($1, $2, $3, $4, $5) ON CONFLICT (source_key) DO NOTHING RETURNING id";
const FIND_SOURCE: &str = "SELECT id FROM import_source WHERE source_key = $1";
const INTERRUPT: &str = "UPDATE import_snapshot SET state = 'failed', error = $2, error_params = '{}' \
     WHERE source_id = $1 AND state = 'checking'";
const OPEN_SNAPSHOT: &str = "INSERT INTO import_snapshot \
     (id, source_id, file, sha256, size, read_at, parts, options, state, created_at) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'checking', $9)";
const READY: &str = "UPDATE import_snapshot SET state = 'ready', counts = $2 \
     WHERE id = $1 AND state = 'checking'";
const FLAVOUR: &str = "UPDATE import_source SET flavour = $2 \
     WHERE id = $1 AND flavour IS DISTINCT FROM $2";
const FAIL_TIMEOUT: &str = "SET LOCAL lock_timeout = '5s'";
const FAIL: &str = "UPDATE import_snapshot SET state = 'failed', error = $2, error_params = $3 \
     WHERE id = $1 AND state = 'checking' RETURNING source_id";
const DROP_EMPTY: &str = "DELETE FROM import_source s WHERE s.id = $1 AND NOT EXISTS \
     (SELECT 1 FROM import_snapshot n WHERE n.source_id = s.id AND n.state = 'ready')";
const GONE: &str = "UPDATE import_object SET action = 'gone', updated_at = $3 \
     WHERE source_id = $1 AND kind = ANY($4) AND snapshot_id IS DISTINCT FROM $2 \
     AND action IS DISTINCT FROM 'gone'";
const UPSERT_HEAD: &str = "INSERT INTO import_object \
     (id, source_id, snapshot_id, kind, source_key, parent_key, name, records, payload, digest, problems, \
     updated_at, position) VALUES ";
const UPSERT_TAIL: &str = " ON CONFLICT (source_id, kind, source_key) DO UPDATE SET \
     snapshot_id = EXCLUDED.snapshot_id, name = EXCLUDED.name, problems = EXCLUDED.problems, \
     action = NULL, updated_at = EXCLUDED.updated_at, \
     position = left(EXCLUDED.position, -26) || import_object.id";
const TAKE_PARENT: &str = ", parent_key = EXCLUDED.parent_key";
const TAKE_PAYLOAD: &str = ", records = EXCLUDED.records, payload = EXCLUDED.payload, \
     digest = EXCLUDED.digest";
const SLOTS: usize = 13;
const POSITION_MAX: usize = 256;
const SUMMARY: &str = "SELECT s.id, \
     (SELECT n.read_at FROM import_snapshot n WHERE n.source_id = s.id AND n.state = 'ready' \
        ORDER BY n.created_at DESC, n.id DESC LIMIT 1) AS read_at, \
     (SELECT count(*) FROM import_object o WHERE o.source_id = s.id \
        AND o.action IS DISTINCT FROM 'gone') AS objects, \
     (SELECT count(*) FROM import_object o, \
        jsonb_array_elements(import_effective(o.problems, o.run_problems, o.plan, o.action)) p \
        WHERE o.source_id = s.id AND o.action IS DISTINCT FROM 'gone' \
        AND p->>'severity' = 'blocker') \
     + (SELECT count(*) FROM import_object o WHERE o.source_id = s.id \
        AND import_failed(o.state, o.action, o.error)) AS blockers, \
     (SELECT count(*) FROM import_object o, \
        jsonb_array_elements(import_effective(o.problems, o.run_problems, o.plan, o.action)) p \
        WHERE o.source_id = s.id AND o.action IS DISTINCT FROM 'gone' \
        AND p->>'severity' = 'warning') AS warnings, \
     r.started_at AS last_run, r.state AS last_run_state \
     FROM import_source s LEFT JOIN LATERAL (SELECT started_at, state FROM import_run \
        WHERE source_id = s.id ORDER BY started_at DESC, id DESC LIMIT 1) r ON true \
     WHERE s.id = ANY($1)";
const ANALYSE: &str = "ANALYZE import_object";
const FILES: &str = "SELECT n.file, n.size, array_agg(n.sha256) AS digests FROM import_snapshot n \
     WHERE n.source_id = $1 AND NOT EXISTS (SELECT 1 FROM import_snapshot m \
        WHERE m.file = n.file AND m.source_id <> $1) \
     GROUP BY n.file, n.size ORDER BY n.file";
const DELETE: &str = "DELETE FROM import_source WHERE id = $1";
pub(crate) const ERROR_INTERRUPTED: &str = "import.error.interrupted";

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

pub(crate) struct Opening<'a> {
    pub(crate) source_key: &'a str,
    pub(crate) flavour: &'a str,
    pub(crate) label: &'a str,
    pub(crate) file: &'a str,
    pub(crate) sha256: &'a str,
    pub(crate) size: u64,
    pub(crate) read_at: Option<DateTime<Utc>>,
    pub(crate) parts: &'a [String],
    pub(crate) options: Value,
    pub(crate) now: DateTime<Utc>,
}

pub(crate) async fn open(db: &Db, opening: Opening<'_>) -> Result<(String, String)> {
    let created = db
        .query_one(statement(
            OPEN_SOURCE,
            vec![
                Id::generate().to_string().into(),
                opening.source_key.into(),
                opening.flavour.into(),
                opening.label.into(),
                opening.now.into(),
            ],
        ))
        .await?;
    let row = match created {
        Some(row) => row,
        None => db
            .query_one(statement(FIND_SOURCE, vec![opening.source_key.into()]))
            .await?
            .ok_or_else(|| KeelError::internal("import.error.source_row"))?,
    };
    let source: String = row.try_get("", "id")?;
    db.execute(statement(
        INTERRUPT,
        vec![source.clone().into(), ERROR_INTERRUPTED.into()],
    ))
    .await?;
    let snapshot = Id::generate().to_string();
    db.execute(statement(
        OPEN_SNAPSHOT,
        vec![
            snapshot.clone().into(),
            source.clone().into(),
            opening.file.into(),
            opening.sha256.into(),
            i64::try_from(opening.size).unwrap_or(i64::MAX).into(),
            opening.read_at.into(),
            opening.parts.to_vec().into(),
            opening.options.into(),
            opening.now.into(),
        ],
    ))
    .await?;
    Ok((source, snapshot))
}

pub(crate) struct Target<'a> {
    pub(crate) source: &'a str,
    pub(crate) snapshot: &'a str,
    pub(crate) parents_read: bool,
    pub(crate) now: DateTime<Utc>,
}

fn position_of(kind: &str, name: &str) -> String {
    let rank = match kind {
        crate::intake::KIND_ZONE => '1',
        crate::intake::KIND_REPLICA => '2',
        _ => '3',
    };
    let lowered: String = name.to_lowercase().chars().take(POSITION_MAX).collect();
    format!("{rank}{lowered}\u{1}")
}

pub(crate) async fn upsert(db: &Db, target: &Target<'_>, objects: Vec<Object>) -> Result<()> {
    let (read, unread): (Vec<Object>, Vec<Object>) =
        objects.into_iter().partition(|object| object.payload_read);
    upsert_some(db, target, read, true).await?;
    upsert_some(db, target, unread, false).await
}

async fn upsert_some(
    db: &Db,
    target: &Target<'_>,
    objects: Vec<Object>,
    take_payload: bool,
) -> Result<()> {
    if objects.is_empty() {
        return Ok(());
    }
    let mut sql = String::from(UPSERT_HEAD);
    let mut values: Vec<SqlValue> = Vec::with_capacity(objects.len() * SLOTS);
    for (index, object) in objects.into_iter().enumerate() {
        if index > 0 {
            sql.push_str(", ");
        }
        let base = index * SLOTS;
        let slot = |at: usize| format!("${}", base + at);
        sql.push_str(&format!(
            "({}, {}, {}, {}, {}, {}, {}, {}, {}::jsonb, {}, {}::jsonb, {}, {}::text || {})",
            slot(1),
            slot(2),
            slot(3),
            slot(4),
            slot(5),
            slot(6),
            slot(7),
            slot(8),
            slot(9),
            slot(10),
            slot(11),
            slot(12),
            slot(13),
            slot(1)
        ));
        let position = position_of(object.kind, &object.name);
        values.extend([
            Id::generate().to_string().into(),
            target.source.into(),
            target.snapshot.into(),
            object.kind.into(),
            object.source_key.into(),
            object.parent_key.into(),
            object.name.into(),
            object.records.into(),
            object.payload.into(),
            object.digest.into(),
            object.problems.into(),
            target.now.into(),
            position.into(),
        ]);
    }
    sql.push_str(UPSERT_TAIL);
    if target.parents_read {
        sql.push_str(TAKE_PARENT);
    }
    if take_payload {
        sql.push_str(TAKE_PAYLOAD);
    }
    db.execute(statement(&sql, values)).await?;
    Ok(())
}

pub(crate) async fn analyse(db: &Db) -> Result<()> {
    db.execute_unprepared(ANALYSE).await?;
    Ok(())
}

pub(crate) async fn mark_gone(
    db: &Db,
    target: &Target<'_>,
    complete: &[&'static str],
) -> Result<u64> {
    if complete.is_empty() {
        return Ok(0);
    }
    let complete: Vec<String> = complete.iter().map(|kind| (*kind).to_owned()).collect();
    let done = db
        .execute(statement(
            GONE,
            vec![
                target.source.into(),
                target.snapshot.into(),
                target.now.into(),
                complete.into(),
            ],
        ))
        .await?;
    Ok(done.rows_affected())
}

pub(crate) async fn flavour(db: &Db, source: &str, flavour: &str) -> Result<()> {
    db.execute(statement(FLAVOUR, vec![source.into(), flavour.into()]))
        .await?;
    Ok(())
}

pub(crate) async fn ready(db: &Db, snapshot: &str, counts: Value) -> Result<()> {
    let done = db
        .execute(statement(READY, vec![snapshot.into(), counts.into()]))
        .await?;
    if done.rows_affected() == 1 {
        Ok(())
    } else {
        Err(KeelError::conflict("import.error.snapshot_state").param("snapshot", snapshot))
    }
}

pub(crate) struct Failed {
    pub(crate) source: Option<String>,
    pub(crate) removed: bool,
}

pub(crate) async fn fail(db: &Db, snapshot: &str, key: &str, params: Value) -> Result<Failed> {
    db.execute_unprepared(FAIL_TIMEOUT).await?;
    let marked = db
        .query_one(statement(
            FAIL,
            vec![snapshot.into(), key.into(), params.into()],
        ))
        .await?;
    let Some(row) = marked else {
        return Ok(Failed {
            source: None,
            removed: false,
        });
    };
    let source: String = row.try_get("", "source_id")?;
    let removed = db
        .execute(statement(DROP_EMPTY, vec![source.clone().into()]))
        .await?
        .rows_affected()
        == 1;
    Ok(Failed {
        source: Some(source),
        removed,
    })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Summary {
    pub(crate) read_at: Option<DateTime<Utc>>,
    pub(crate) objects: i64,
    pub(crate) blockers: i64,
    pub(crate) warnings: i64,
    pub(crate) last_run: Option<DateTime<Utc>>,
    pub(crate) last_run_state: Option<String>,
}

pub(crate) async fn summaries(db: &Db, ids: Vec<String>) -> Result<BTreeMap<String, Summary>> {
    let rows = db.query_all(statement(SUMMARY, vec![ids.into()])).await?;
    let mut found = BTreeMap::new();
    for row in rows {
        let id: String = row.try_get("", "id")?;
        found.insert(
            id,
            Summary {
                read_at: row.try_get("", "read_at")?,
                objects: row.try_get("", "objects")?,
                blockers: row.try_get("", "blockers")?,
                warnings: row.try_get("", "warnings")?,
                last_run: row.try_get("", "last_run")?,
                last_run_state: row.try_get("", "last_run_state")?,
            },
        );
    }
    Ok(found)
}

pub(crate) struct Kept {
    pub(crate) file: String,
    pub(crate) size: u64,
    pub(crate) digests: Vec<String>,
}

pub(crate) async fn own_files(db: &Db, source: &str) -> Result<Vec<Kept>> {
    let rows = db.query_all(statement(FILES, vec![source.into()])).await?;
    let mut files = Vec::with_capacity(rows.len());
    for row in rows {
        let size: i64 = row.try_get("", "size")?;
        files.push(Kept {
            file: row.try_get("", "file")?,
            size: u64::try_from(size).unwrap_or_default(),
            digests: row.try_get("", "digests")?,
        });
    }
    Ok(files)
}

pub(crate) async fn delete(db: &Db, source: &str) -> Result<bool> {
    let done = db.execute(statement(DELETE, vec![source.into()])).await?;
    Ok(done.rows_affected() == 1)
}
