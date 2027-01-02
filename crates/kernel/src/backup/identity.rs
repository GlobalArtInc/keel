use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use keel_sdk::sea_orm::DatabaseConnection;
use keel_types::Id;
use zeroize::Zeroizing;

use super::{BackupError, dump, files};
use crate::instance::{INSTANCE_ID_FILE, KV_INSTANCE_ID, KV_SECRET_KEY, SECRET_KEY_FILE};
use crate::secret::Key;
use crate::storage::Storage;

const SUFFIX: &str = ".restoring";
const INSTANCE_ID_MODE: u32 = 0o644;
const FILES: [&str; 2] = [SECRET_KEY_FILE, INSTANCE_ID_FILE];

pub async fn prepare(
    data_dir: &Path,
    archive: &Path,
    stage: &DatabaseConnection,
    key: Option<&Key>,
) -> Result<(), BackupError> {
    if let Some(key) = key {
        let text = Zeroizing::new(format!("{}\n", key.to_hex()));
        let path = waiting(data_dir, SECRET_KEY_FILE);
        files::write_whole(&path, text.as_bytes(), files::PRIVATE_MODE)?;
    }
    if let Some(text) = dump::stored(stage, KV_INSTANCE_ID).await? {
        let id: Id = serde_json::from_str(&text).map_err(|error| BackupError::Archive {
            path: archive.to_owned(),
            reason: format!("its instance id does not parse: {error}"),
        })?;
        let path = waiting(data_dir, INSTANCE_ID_FILE);
        files::write_whole(&path, format!("{id}\n").as_bytes(), INSTANCE_ID_MODE)?;
    }
    File::open(data_dir)
        .and_then(|directory| directory.sync_all())
        .map_err(failed(data_dir))
}

pub fn install(data_dir: &Path) -> Result<(), BackupError> {
    for file in FILES {
        let path = data_dir.join(file);
        match fs::rename(waiting(data_dir, file), &path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(failed(&path)(error));
            }
            _ => {}
        }
    }
    Ok(())
}

pub async fn settle(data_dir: &Path, storage: &Storage) -> Result<(), BackupError> {
    let mut waits = false;
    for file in FILES {
        waits |= read(&waiting(data_dir, file))?.is_some();
    }
    if !waits {
        return Ok(());
    }
    let lock = storage.lock_migrations().await?;
    let settled = settle_held(data_dir, storage.db()).await;
    lock.release().await;
    settled
}

pub async fn settle_held(data_dir: &Path, db: &DatabaseConnection) -> Result<(), BackupError> {
    for file in FILES {
        let path = waiting(data_dir, file);
        let Some(text) = read(&path)? else {
            continue;
        };
        if belongs(db, file, &text).await? {
            fs::rename(&path, data_dir.join(file)).map_err(failed(&path))?;
            tracing::warn!(file, "put in place for a restore that was cut off");
        } else {
            fs::remove_file(&path).map_err(failed(&path))?;
            tracing::warn!(file, "removed what a restore that did not finish left");
        }
    }
    Ok(())
}

async fn belongs(db: &DatabaseConnection, file: &str, text: &str) -> Result<bool, BackupError> {
    if file == SECRET_KEY_FILE {
        let sealed = dump::stored(db, KV_SECRET_KEY).await?;
        let key = Key::parse_hex(text).ok();
        Ok(key
            .zip(sealed)
            .is_some_and(|(key, sealed)| dump::opens(&key, &sealed)))
    } else {
        let id = dump::stored(db, KV_INSTANCE_ID).await?;
        let id = id.and_then(|id| serde_json::from_str::<String>(&id).ok());
        Ok(id.as_deref() == Some(text.trim()))
    }
}

fn waiting(data_dir: &Path, file: &str) -> PathBuf {
    data_dir.join(format!("{file}{SUFFIX}"))
}

fn read(path: &Path) -> Result<Option<Zeroizing<String>>, BackupError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(Zeroizing::new(text))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(BackupError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

fn failed(path: &Path) -> impl FnOnce(io::Error) -> BackupError {
    let path = path.to_owned();
    move |source| BackupError::Write { path, source }
}
