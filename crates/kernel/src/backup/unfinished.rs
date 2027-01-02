use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use keel_sdk::sea_orm::DatabaseConnection;
use keel_sdk::sea_orm::sqlx;
use keel_sdk::system::{RestoreFault, UnfinishedRestore};
use serde::{Deserialize, Serialize};

use super::restore::{REQUEST_FILE, Request};
use super::{BackupError, files};

pub const UNFINISHED_FILE: &str = "restore.unfinished";
const NAMED_MAX: usize = 200;
const BASE: &str = "SELECT pg_relation_filenode(to_regclass('keel_kv'))::bigint";
const NOT_KEPT: &str = "the write did not end";
const BASE_STEP: &str = "tell which database this is";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unfinished {
    archive: PathBuf,
    at: DateTime<Utc>,
    base: Option<i64>,
    is_base_new: Option<bool>,
    fault: Option<RestoreFault>,
}

impl Unfinished {
    pub async fn base_of(db: &DatabaseConnection) -> Result<Option<i64>, BackupError> {
        sqlx::query_scalar(BASE)
            .fetch_one(db.get_postgres_connection_pool())
            .await
            .map_err(|source| BackupError::Database {
                step: BASE_STEP.to_owned(),
                source,
            })
    }

    pub fn begin(data_dir: &Path, archive: &Path, base: Option<i64>) -> Result<(), BackupError> {
        Self::anew(data_dir, archive, base).write(data_dir)
    }

    pub fn take(data_dir: &Path, base: Option<i64>) -> Result<Option<Request>, BackupError> {
        let pending = Request::pending(data_dir);
        let archive = match &pending {
            Ok(None) => return Ok(None),
            Ok(Some(request)) => request.archive.as_path(),
            Err(_) => Path::new(REQUEST_FILE),
        };
        let mark = Self::anew(data_dir, archive, base);
        if mark.is_base_new == Some(true) {
            let written = mark.write(data_dir);
            let request = Request::consume(data_dir);
            return written.and(request);
        }
        let path = data_dir.join(REQUEST_FILE);
        fs::rename(&path, data_dir.join(UNFINISHED_FILE))
            .map_err(|source| BackupError::Write { path, source })?;
        mark.write(data_dir)?;
        pending
    }

    fn anew(data_dir: &Path, archive: &Path, base: Option<i64>) -> Self {
        let earlier = Self::read(data_dir).unwrap_or_else(|error| {
            tracing::error!(error = %error, "the mark of the earlier restore could not be read");
            None
        });
        let was_new = earlier.is_some_and(|mark| mark.is_replaced(base));
        Self {
            archive: archive.to_owned(),
            at: Utc::now(),
            base,
            is_base_new: was_new.then_some(true),
            fault: None,
        }
    }

    pub fn replaced(data_dir: &Path) -> Result<(), BackupError> {
        match Self::read(data_dir)? {
            Some(mark) => Self {
                is_base_new: Some(true),
                ..mark
            }
            .write(data_dir),
            None => Ok(()),
        }
    }

    pub fn fail(data_dir: &Path, fault: RestoreFault) -> Result<(), BackupError> {
        match Self::read(data_dir)? {
            Some(mark) => Self {
                fault: Some(fault),
                ..mark
            }
            .write(data_dir),
            None => Ok(()),
        }
    }

    pub fn forget(data_dir: &Path) -> Result<(), BackupError> {
        let path = data_dir.join(UNFINISHED_FILE);
        match fs::remove_file(&path) {
            Err(source) if source.kind() != io::ErrorKind::NotFound => {
                Err(BackupError::Write { path, source })
            }
            _ => Ok(()),
        }
    }

    pub async fn told(
        data_dir: &Path,
        db: &DatabaseConnection,
    ) -> Result<Option<UnfinishedRestore>, BackupError> {
        let Some(mut mark) = Self::read(data_dir)? else {
            return Ok(None);
        };
        let is_database_new = match mark.is_base_new {
            Some(known) => known,
            None => {
                let found = mark.is_replaced(Self::base_of(db).await?);
                mark.is_base_new = Some(found);
                if let Err(error) = mark.write(data_dir) {
                    tracing::warn!(error = %error, "the state of the restore could not be kept; it is found again next time");
                }
                found
            }
        };
        Ok(Some(UnfinishedRestore {
            archive: mark.archive,
            at: mark.at,
            is_database_new,
            fault: mark.fault,
        }))
    }

    fn is_replaced(&self, found: Option<i64>) -> bool {
        self.is_base_new.unwrap_or_else(|| {
            self.base
                .zip(found)
                .is_some_and(|(before, now)| before != now)
        })
    }

    fn read(data_dir: &Path) -> Result<Option<Self>, BackupError> {
        let path = data_dir.join(UNFINISHED_FILE);
        let (text, at) = match whole(&path) {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(BackupError::Read { path, source }),
        };
        if let Ok(request) = serde_json::from_slice::<Request>(&text) {
            return Ok(Some(Self::not_begun(request, at, &path)));
        }
        serde_json::from_slice(&text)
            .map(Some)
            .map_err(|error| BackupError::Archive {
                path,
                reason: format!("the mark of the restore does not parse: {error}"),
            })
    }

    fn not_begun(request: Request, at: DateTime<Utc>, path: &Path) -> Self {
        Self {
            archive: request.archive,
            at,
            base: None,
            is_base_new: Some(false),
            fault: Some(RestoreFault::File {
                path: named(&path.display().to_string()),
                failure: NOT_KEPT.to_owned(),
            }),
        }
    }

    fn write(&self, data_dir: &Path) -> Result<(), BackupError> {
        let text = serde_json::to_vec_pretty(self).map_err(|source| BackupError::Encode {
            what: "the mark of the restore",
            source,
        })?;
        files::write_whole(&data_dir.join(UNFINISHED_FILE), &text, files::PRIVATE_MODE)
    }
}

impl BackupError {
    pub fn fault(&self) -> RestoreFault {
        match self {
            Self::Archive { .. }
            | Self::Entry { .. }
            | Self::Schema { .. }
            | Self::Incompatible { .. }
            | Self::Bundle { .. } => RestoreFault::Archive,
            Self::Create { path, source }
            | Self::Read { path, source }
            | Self::Write { path, source } => RestoreFault::File {
                path: named(&path.display().to_string()),
                failure: source.kind().to_string(),
            },
            Self::Database { step, source } => RestoreFault::Database {
                step: named(step),
                code: source
                    .as_database_error()
                    .and_then(|refusal| refusal.code())
                    .map(Cow::into_owned),
            },
            Self::Source { name, .. } => RestoreFault::Source { name: named(name) },
            _ => RestoreFault::Other,
        }
    }
}

fn whole(path: &Path) -> io::Result<(Vec<u8>, DateTime<Utc>)> {
    let mut file = File::open(path)?;
    let at =
        DateTime::from_timestamp(file.metadata()?.ctime(), 0).ok_or(io::ErrorKind::InvalidData)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    Ok((text, at))
}

fn named(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(NAMED_MAX)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use keel_sdk::KeelError;
    use keel_sdk::sea_orm::ConnectionTrait;

    use super::*;

    const SECRET: &str = "hunter2";

    #[test]
    fn a_fault_names_the_place_and_never_what_was_read_there() {
        let io = || io::Error::new(io::ErrorKind::StorageFull, SECRET);
        let path = PathBuf::from("/var/lib/keel/tls/key.pem");
        let faults = [
            BackupError::Archive {
                path: path.clone(),
                reason: SECRET.to_owned(),
            },
            BackupError::Entry {
                entry: SECRET.to_owned(),
                reason: "it leaves the archive",
            },
            BackupError::Schema {
                module: "note".to_owned(),
                migration: SECRET.to_owned(),
            },
            BackupError::Write { path, source: io() },
            BackupError::Database {
                step: "copy note_item in\n".to_owned(),
                source: sqlx::Error::Io(io()),
            },
            BackupError::Source {
                name: "dns.zonefiles".to_owned(),
                source: KeelError::internal("dns.error.write").param("text", SECRET),
            },
            BackupError::NoSecretKey,
        ]
        .map(|error| error.fault());
        assert_eq!(
            faults,
            [
                RestoreFault::Archive,
                RestoreFault::Archive,
                RestoreFault::Archive,
                RestoreFault::File {
                    path: "/var/lib/keel/tls/key.pem".to_owned(),
                    failure: io::ErrorKind::StorageFull.to_string(),
                },
                RestoreFault::Database {
                    step: "copy note_item in ".to_owned(),
                    code: None,
                },
                RestoreFault::Source {
                    name: "dns.zonefiles".to_owned(),
                },
                RestoreFault::Other,
            ]
        );
        assert_eq!(named(&"x".repeat(NAMED_MAX + 1)).len(), NAMED_MAX);
    }

    #[test]
    fn a_request_is_the_mark_when_no_other_can_be_written_and_hides_no_replaced_database() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let request = Request {
            archive: PathBuf::from("/srv/site.tar.zst"),
            requested_by: "alice".into(),
        };
        let ask = || request.write(data_dir).unwrap();
        let full = data_dir.join(format!("{UNFINISHED_FILE}.partial"));
        assert_eq!(Unfinished::take(data_dir, Some(1)).unwrap(), None);

        fs::create_dir(&full).unwrap();
        let asked = ask();
        let long_ago = std::time::UNIX_EPOCH;
        File::open(&asked).unwrap().set_modified(long_ago).unwrap();
        let refused = Unfinished::take(data_dir, Some(1)).unwrap_err();
        assert!(matches!(refused, BackupError::Write { .. }), "{refused}");
        assert!(!asked.exists());
        let mark = Unfinished::read(data_dir).unwrap().unwrap();
        assert_eq!(mark.archive, request.archive);
        assert!(Utc::now() - mark.at < chrono::Duration::minutes(5));
        assert!(!mark.is_replaced(Some(2)));
        assert!(matches!(mark.fault, Some(RestoreFault::File { .. })));
        assert_eq!(Unfinished::read(data_dir).unwrap(), Some(mark));

        fs::remove_dir(&full).unwrap();
        ask();
        let taken = Unfinished::take(data_dir, Some(1)).unwrap();
        assert_eq!(taken, Some(request.clone()));
        assert!(!asked.exists());
        let begun = Unfinished::read(data_dir).unwrap().unwrap();
        assert_eq!((begun.base, begun.is_base_new), (Some(1), None));

        fs::create_dir(&full).unwrap();
        ask();
        assert!(Unfinished::take(data_dir, Some(2)).is_err());
        assert!(!asked.exists());
        assert_eq!(Unfinished::read(data_dir).unwrap(), Some(begun));
    }

    async fn state(data_dir: &Path, db: &DatabaseConnection) -> (bool, Option<RestoreFault>) {
        let told = Unfinished::told(data_dir, db).await.unwrap().unwrap();
        (told.is_database_new, told.fault)
    }

    #[tokio::test]
    async fn a_mark_tells_whether_the_database_was_replaced_until_a_restore_ends() {
        let test = keel_testkit::TestDatabase::create().await;
        let mut config = crate::config::Config::parse(None, |_| None).unwrap();
        config.database = crate::config::DatabaseUrl::parse(test.url()).unwrap();
        let storage = crate::Storage::connect(&config).await.unwrap();
        let db = storage.db();
        let dir = tempfile::tempdir().unwrap();
        let (data_dir, archive) = (dir.path(), Path::new("/srv/site.tar.zst"));
        let run = async |sql: &str| db.execute_unprepared(sql).await.unwrap();
        let base = async || Unfinished::base_of(db).await.unwrap();

        assert_eq!(base().await, None);
        Unfinished::begin(data_dir, archive, None).unwrap();
        storage.migrate().await.unwrap();
        assert!(base().await.is_some());
        assert_eq!(state(data_dir, db).await, (false, None));
        Unfinished::begin(data_dir, archive, None).unwrap();
        Unfinished::replaced(data_dir).unwrap();
        assert_eq!(state(data_dir, db).await, (true, None));
        Unfinished::forget(data_dir).unwrap();
        assert_eq!(Unfinished::told(data_dir, db).await.unwrap(), None);
        Unfinished::fail(data_dir, RestoreFault::Other).unwrap();
        assert_eq!(Unfinished::told(data_dir, db).await.unwrap(), None);

        Unfinished::begin(data_dir, archive, base().await).unwrap();
        let path = data_dir.join(UNFINISHED_FILE);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, files::PRIVATE_MODE);
        run("BEGIN; TRUNCATE keel_kv; ROLLBACK").await;
        assert_eq!(state(data_dir, db).await, (false, None));
        run("TRUNCATE keel_kv").await;
        assert_eq!(state(data_dir, db).await, (false, None));
        Unfinished::begin(data_dir, archive, base().await).unwrap();
        run("TRUNCATE keel_kv").await;
        assert_eq!(state(data_dir, db).await, (true, None));

        for replaced in [
            "TRUNCATE keel_kv",
            "CREATE SCHEMA beside; CREATE TABLE beside.keel_kv (LIKE keel_kv); \
             ALTER SCHEMA keel RENAME TO before; ALTER SCHEMA beside RENAME TO keel",
        ] {
            Unfinished::forget(data_dir).unwrap();
            Unfinished::begin(data_dir, archive, base().await).unwrap();
            run(replaced).await;
            Unfinished::fail(data_dir, RestoreFault::Other).unwrap();
            assert_eq!(
                state(data_dir, db).await,
                (true, Some(RestoreFault::Other)),
                "{replaced}"
            );
        }

        Unfinished::begin(data_dir, Path::new("gone"), base().await).unwrap();
        assert_eq!(state(data_dir, db).await, (true, None));
        fs::write(&path, "not json").unwrap();
        assert!(Unfinished::told(data_dir, db).await.is_err());
        Unfinished::forget(data_dir).unwrap();
        Unfinished::forget(data_dir).unwrap();
        assert_eq!(Unfinished::told(data_dir, db).await.unwrap(), None);
        storage.close().await.unwrap();
        test.finish().await;
    }
}
