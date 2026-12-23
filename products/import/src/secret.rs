use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Duration, Utc};
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, EntityTrait, Statement, Value as SqlValue};
use keel::sdk::serde_json;
use keel::sdk::system::{Caller, CallerOptions, SecretCipher};
use keel_system::cron::api::CronJob;
use rand::TryRng;
use rand::rngs::SysRng;

use crate::entity::source;

pub(crate) const SECRETS: &str = "import.run.secrets";
pub(crate) const TAKE: &str = "import.secret.take";
pub(crate) const PRUNE: &str = "import.secret.prune";
pub(crate) const PRUNE_SCHEDULE: &str = "35 * * * *";
pub const LENGTH: usize = 20;
pub const KEPT_DAYS: i64 = 7;
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const ACCEPTED: usize = 256 - 256 % ALPHABET.len();
const POOL: usize = 64;
const ATTEMPTS: usize = 16;
const KIND_MAX: usize = 32;
const SUBJECT_MAX: usize = 512;
const TAKE_MAX: usize = 100_000;
const LABEL_MAX: usize = 64;
const FALLBACK: &str = "import";
const FILE_SUFFIX: &str = "-passwords.csv";
const CSV_TYPE: &str = "text/csv; charset=utf-8";
const HEADER: [&str; 4] = ["kind", "subject", "login", "password"];
const FORMULA: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];
const RECORD_END: &str = "\r\n";
const ERROR_TAKEN: &str = "import.error.secrets_taken";
const ERROR_ENTROPY: &str = "import.error.secret_entropy";
const ERROR_KIND: &str = "import.error.secret_kind";
const ERROR_SUBJECT: &str = "import.error.secret_subject";
const ERROR_OBJECT: &str = "import.error.secret_object";
const ERROR_STORED: &str = "import.error.secret_stored";
const ERROR_READ_ONLY: &str = "keel.error.token_read_only";
const ERROR_SCOPE: &str = "keel.error.token_scope";
const ISSUE: &str = "INSERT INTO import_secret \
     (id, run_id, object_id, kind, subject, login, sealed, created_at) \
     SELECT $1, r.id, o.id, $4, $5, o.planned_name, $6, $7 \
     FROM import_run r JOIN import_object o ON o.source_id = r.source_id \
     WHERE r.id = $2 AND o.id = $3 AND o.planned_name IS NOT NULL \
     RETURNING id";
const REPLACE: &str = "DELETE FROM import_secret \
     WHERE object_id = $1 AND kind = $2 AND subject = $3 AND id <> $4";
const UNREAD: &str = "SELECT s.id, s.kind, s.subject, s.login, s.sealed \
     FROM import_secret s JOIN import_run r ON r.id = s.run_id \
     WHERE r.source_id = $1 AND s.created_at > $2 \
     ORDER BY s.created_at, s.id LIMIT $3";
const HOLD: &str = "WITH held AS (\
     SELECT s.id FROM import_secret s JOIN import_run r ON r.id = s.run_id \
     WHERE r.source_id = $1 AND s.id = ANY($2) \
     ORDER BY s.id FOR UPDATE OF s) \
     DELETE FROM import_secret d USING held WHERE d.id = held.id RETURNING d.id";
const EXPIRE: &str = "DELETE FROM import_secret WHERE created_at <= $1";

fn statement(sql: &str, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn taken(source: &str) -> KeelError {
    KeelError::conflict(ERROR_TAKEN).param("source", source)
}

fn system(pool: &mut [u8]) -> Result<()> {
    SysRng.try_fill_bytes(pool).map_err(|error| {
        KeelError::internal(ERROR_ENTROPY).source(std::io::Error::other(error.to_string()))
    })
}

fn cutoff(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::days(KEPT_DAYS)
}

pub async fn issue<P>(
    call: &Call<P>,
    run: &str,
    object: &str,
    kind: &str,
    subject: &str,
) -> Result<Secret> {
    let tx = call.tx()?;
    if !valid_kind(kind) {
        return Err(KeelError::internal(ERROR_KIND).param("kind", kind));
    }
    if subject.is_empty() || subject.chars().count() > SUBJECT_MAX {
        return Err(KeelError::internal(ERROR_SUBJECT).param("object", object));
    }
    let password = generate(system)?;
    let sealed = call
        .require::<dyn SecretCipher>()?
        .seal(password.expose().as_bytes())?;
    let now = call.require::<dyn Clock>()?.now();
    let id = Id::generate().to_string();
    let stored = tx
        .query_one(statement(
            ISSUE,
            vec![
                id.clone().into(),
                run.into(),
                object.into(),
                kind.into(),
                subject.into(),
                sealed.into(),
                now.into(),
            ],
        ))
        .await?;
    if stored.is_none() {
        return Err(KeelError::internal(ERROR_OBJECT)
            .param("run", run)
            .param("object", object));
    }
    tx.execute(statement(
        REPLACE,
        vec![object.into(), kind.into(), subject.into(), id.into()],
    ))
    .await?;
    Ok(password)
}

fn valid_kind(kind: &str) -> bool {
    let mut chars = kind.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && kind.len() <= KIND_MAX
        && chars.all(|c| c.is_ascii_lowercase() || c == '_')
}

fn generate(mut fill: impl FnMut(&mut [u8]) -> Result<()>) -> Result<Secret> {
    for _ in 0..ATTEMPTS {
        let mut pool = [0_u8; POOL];
        fill(&mut pool)?;
        let password: String = pool
            .iter()
            .map(|byte| usize::from(*byte))
            .filter(|index| *index < ACCEPTED)
            .filter_map(|index| ALPHABET.get(index % ALPHABET.len()))
            .take(LENGTH)
            .map(|byte| char::from(*byte))
            .collect();
        if password.len() == LENGTH
            && password.chars().any(|c| c.is_ascii_digit())
            && password.chars().any(|c| c.is_ascii_uppercase())
            && password.chars().any(|c| c.is_ascii_lowercase())
        {
            return Ok(Secret::new(password));
        }
    }
    Err(KeelError::internal(ERROR_ENTROPY))
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportSecretsOf")]
struct SecretsOf {
    source: Id,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportSecretTake")]
struct Take {
    source: Id,
    #[schemars(length(min = 1, max = TAKE_MAX))]
    secrets: Vec<Id>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportSecretsTaken")]
struct Taken {
    taken: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportSecretPrune")]
struct Prune {}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportSecretsPruned")]
struct Pruned {
    pruned: u64,
}

struct Unread {
    id: Id,
    kind: String,
    subject: String,
    login: String,
    sealed: String,
}

impl Unread {
    fn open(&self, cipher: &dyn SecretCipher) -> Result<Secret> {
        let opened = cipher.open(&self.sealed)?;
        String::from_utf8(opened)
            .map(Secret::new)
            .map_err(|_| KeelError::internal(ERROR_STORED).param("secret", self.id.to_string()))
    }
}

async fn unread(db: &Db, source: &str, now: DateTime<Utc>) -> Result<Vec<Unread>> {
    let rows = db
        .query_all(statement(
            UNREAD,
            vec![
                source.into(),
                cutoff(now).into(),
                i64::try_from(TAKE_MAX).unwrap_or(i64::MAX).into(),
            ],
        ))
        .await?;
    rows.into_iter()
        .map(|row| {
            let id: String = row.try_get("", "id")?;
            Ok(Unread {
                id: id
                    .parse()
                    .map_err(|_| KeelError::internal(ERROR_STORED).param("secret", id.as_str()))?,
                kind: row.try_get("", "kind")?,
                subject: row.try_get("", "subject")?,
                login: row.try_get("", "login")?,
                sealed: row.try_get("", "sealed")?,
            })
        })
        .collect()
}

pub(crate) fn download() -> FunctionDef {
    function::<SecretsOf, DownloadFile>(SECRETS)
        .level(Level::Admin)
        .unowned()
        .key("source")
        .post_only()
        .download(|call: Call<SecretsOf>| async move {
            if !call.principal().scope.admits_write() {
                return Err(KeelError::forbidden(ERROR_READ_ONLY).param("function", SECRETS));
            }
            if !call.principal().scope.admits(TAKE) {
                return Err(KeelError::forbidden(ERROR_SCOPE).param("function", SECRETS));
            }
            let source = call.params().source.to_string();
            let label = source::Entity::find_by_id(source.as_str())
                .one(call.db())
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found").field("source"))?
                .label;
            let now = call.require::<dyn Clock>()?.now();
            let rows = unread(call.db(), &source, now).await?;
            if rows.is_empty() {
                return Err(taken(&source));
            }
            let cipher = call.require::<dyn SecretCipher>()?;
            let mut body = record(HEADER);
            let mut secrets = Vec::with_capacity(rows.len());
            for row in &rows {
                let password = row.open(cipher.as_ref())?;
                body.push_str(&record([
                    &row.kind,
                    &row.subject,
                    &row.login,
                    password.expose(),
                ]));
                secrets.push(row.id);
            }
            call.require::<dyn Caller>()?
                .call(
                    call.principal().clone(),
                    TAKE,
                    serde_json::to_value(Take {
                        source: call.params().source,
                        secrets,
                    })?,
                    CallerOptions {
                        request_id: Some(call.request_id().to_owned()),
                        task: None,
                    },
                )
                .await?;
            Ok(Download::bytes(file_name(&label), CSV_TYPE, body).into())
        })
}

pub(crate) fn take() -> FunctionDef {
    function::<Take, Taken>(TAKE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("source")
        .internal()
        .handler(|call: Call<Take>| async move {
            let params = call.params();
            let source = params.source.to_string();
            let wanted: Vec<String> = params.secrets.iter().map(ToString::to_string).collect();
            let count = wanted.len();
            let held = call
                .tx()?
                .query_all(statement(HOLD, vec![source.as_str().into(), wanted.into()]))
                .await?;
            if held.len() != count {
                return Err(taken(&source));
            }
            Ok(Taken {
                taken: u64::try_from(count).unwrap_or(u64::MAX),
            })
        })
}

pub(crate) fn pruning() -> CronJob {
    CronJob::new(PRUNE, PRUNE_SCHEDULE, |run| async move {
        run.invoke(PRUNE, json!({})).await.map(drop)
    })
}

pub(crate) fn prune() -> FunctionDef {
    function::<Prune, Pruned>(PRUNE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Prune>| async move {
            let now = call.require::<dyn Clock>()?.now();
            let done = call
                .tx()?
                .execute(statement(EXPIRE, vec![cutoff(now).into()]))
                .await?;
            Ok(Pruned {
                pruned: done.rows_affected(),
            })
        })
}

fn field(text: &str) -> String {
    let defused = if text.starts_with(FORMULA) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if defused.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", defused.replace('"', "\"\""))
    } else {
        defused
    }
}

fn record(fields: [&str; 4]) -> String {
    let mut record = fields.map(field).join(",");
    record.push_str(RECORD_END);
    record
}

fn file_name(label: &str) -> String {
    let safe: String = label
        .chars()
        .take(LABEL_MAX)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_start_matches(['.', '-']);
    let stem = if safe.chars().any(|c| c.is_ascii_alphanumeric()) {
        safe
    } else {
        FALLBACK
    };
    format!("{stem}{FILE_SUFFIX}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_holds_twenty_letters_and_digits_of_each_class_and_no_ambiguous_one() {
        for _ in 0..200 {
            let password = generate(system).expect("a password");
            let text = password.expose();
            assert_eq!(text.chars().count(), LENGTH);
            assert!(text.bytes().all(|byte| ALPHABET.contains(&byte)), "{text}");
            assert!(!text.contains(['0', 'O', '1', 'l', 'I']), "{text}");
            assert!(text.chars().any(|c| c.is_ascii_digit()), "{text}");
            assert!(text.chars().any(|c| c.is_ascii_uppercase()), "{text}");
            assert!(text.chars().any(|c| c.is_ascii_lowercase()), "{text}");
            assert_eq!(format!("{password:?}"), "Secret(***)");
        }
        assert_eq!(ALPHABET.len(), 57);
        assert_eq!(ACCEPTED, 228);
    }

    #[test]
    fn a_generator_that_repeats_itself_or_runs_dry_is_an_error() {
        let stuck = generate(|pool: &mut [u8]| {
            pool.fill(0);
            Ok(())
        })
        .expect_err("one class only");
        assert_eq!(stuck.key(), ERROR_ENTROPY);
        let dry =
            generate(|_: &mut [u8]| Err(KeelError::internal(ERROR_ENTROPY))).expect_err("no bytes");
        assert_eq!(dry.key(), ERROR_ENTROPY);
    }

    #[test]
    fn the_file_is_named_by_the_label_with_safe_characters_only() {
        assert_eq!(file_name("old-panel"), "old-panel-passwords.csv");
        assert_eq!(file_name("../etc/passwd"), "_etc_passwd-passwords.csv");
        assert_eq!(file_name("a b\"c\r\n"), "a_b_c__-passwords.csv");
        assert_eq!(file_name("старый"), "import-passwords.csv");
        assert_eq!(file_name(""), "import-passwords.csv");
        assert_eq!(
            file_name(&"x".repeat(200)).len(),
            LABEL_MAX + FILE_SUFFIX.len()
        );
    }

    #[test]
    fn a_kind_is_a_short_lowercase_word() {
        assert!(valid_kind("login"));
        assert!(valid_kind("db_user"));
        assert!(!valid_kind(""));
        assert!(!valid_kind("_login"));
        assert!(!valid_kind("Login"));
        assert!(!valid_kind("login,x"));
        assert!(!valid_kind(&"a".repeat(KIND_MAX + 1)));
    }
}
