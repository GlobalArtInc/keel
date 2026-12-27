use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::PathBuf;
use std::slice;
use std::time::SystemTime;

use keel_sdk::TaskHandle;
use keel_sdk::prelude::*;
use keel_sdk::system::Backups;
use tokio::task::spawn_blocking;

use super::list::{ARCHIVE_SUFFIX, archive_path, length_of};
use super::schedule::archive::named;
use super::schedule::{Draft, LEFTOVER, SOURCE, Working, swept};
use super::storage::copy::{Copies, CopyState, copies_of};

pub const ERROR_NAME: &str = "backup.error.name";
pub const ERROR_NOT_FOUND: &str = "backup.error.not_found";
const ERROR_COVERED: &str = "backup.restore.error.covered";
const ERROR_UNPLACED: &str = "backup.restore.error.unplaced";
const PRIVATE_DIR_MODE: u32 = 0o700;

pub(super) enum Found {
    Here { path: PathBuf, bytes: u64 },
    There { copy: Id, is_covered: bool },
}

impl Found {
    pub(super) async fn of<P>(call: &Call<P>, name: &str) -> Result<Self> {
        let directory = call.require::<dyn Backups>()?.directory();
        let path = archive_path(&directory, name)
            .ok_or_else(|| KeelError::validation(ERROR_NAME).param("archive", name))?;
        let bytes = length_of(&directory, name)?;
        let row = named(call.db(), name).await?;
        if let Some(row) = row
            && !bytes.is_some_and(|bytes| row.is_of(bytes))
        {
            let copies = copies_of(call.db(), SOURCE, slice::from_ref(&row.id)).await?;
            let stored = copies
                .into_iter()
                .find(|copy| copy.state == CopyState::Stored);
            if let Some(copy) = stored {
                return Ok(Self::There {
                    copy: copy.id,
                    is_covered: bytes.is_some(),
                });
            }
        }
        bytes
            .map(|bytes| Self::Here { path, bytes })
            .ok_or_else(|| missing(name))
    }

    pub(super) async fn to_restore<P>(call: &Call<P>, name: &str) -> Result<Self> {
        match Self::of(call, name).await? {
            Self::There {
                is_covered: true, ..
            } => Err(covered()),
            found => Ok(found),
        }
    }
}

pub(super) fn missing(name: &str) -> KeelError {
    KeelError::not_found(ERROR_NOT_FOUND).param("archive", name)
}

fn covered() -> KeelError {
    KeelError::conflict(ERROR_COVERED)
}

pub(super) async fn brought<P>(
    call: &Call<P>,
    task: &TaskHandle,
    copy: Id,
    name: &str,
) -> Result<PathBuf> {
    let directory = call.require::<dyn Backups>()?.directory();
    let copies = call.require::<dyn Copies>()?;
    let working = call.require::<Working>()?;
    let place = directory.clone();
    on_disk(move || {
        DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIR_MODE)
            .create(&place)?;
        swept(&place, SystemTime::now())
    })
    .await?;
    task.log("the archive is not on this server, so its copy is taken from the storage")
        .await?;
    let hidden = directory.join(format!("{LEFTOVER}{}{ARCHIVE_SUFFIX}", Id::generate()));
    let stopped = || task.is_cancelled();
    let fetched = copies.fetch(call.db(), copy, &hidden, &stopped).await;
    if let Err(error) = fetched {
        if !task.is_cancelled() {
            return Err(error);
        }
        tracing::info!(error = %error, "a copy of the panel is not fetched any further, since its task was stopped");
        return Err(task.cancelled());
    }
    let draft = Draft(hidden);
    let written = draft.0.clone();
    on_disk(move || File::open(&written)?.sync_all()).await?;
    if task.is_cancelled() {
        return Err(task.cancelled());
    }
    let path = directory.join(name);
    let into = path.clone();
    let is_placed = {
        let _files = working.files().await;
        on_disk(move || {
            match fs::hard_link(&draft.0, &into) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
                linked => linked?,
            }
            drop(draft);
            File::open(&directory)?.sync_all()?;
            Ok(true)
        })
        .await?
    };
    if !is_placed {
        return Err(covered());
    }
    task.log("the copy has arrived and is an archive of this server again")
        .await?;
    Ok(path)
}

async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)))
        .map_err(|error| {
            tracing::error!(error = %error, "a copy of the panel from a storage could not be put into the backup directory");
            KeelError::unavailable(ERROR_UNPLACED).source(error)
        })
}
