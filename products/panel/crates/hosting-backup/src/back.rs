use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::slice;

use keel::prelude::*;
use keel::sdk::TaskHandle;
use keel::sdk::tokio::runtime::Handle;
use keel::sdk::tokio::{self, task};
use keel_system::backup::api::{Copies, CopyState, Opened};

use crate::away::SOURCE;
use crate::config::BackupConfig;
use crate::ops::{Outside, SiteArchive};
use crate::run::note;
use crate::{backup, names};

const NOT_HERE: &str = "hosting.backup.error.not_here";
const UNTAGGED: &str = "hosting.backup.error.untagged";
const UNFETCHED: &str = "hosting.backup.error.unfetched";

pub(crate) enum Found {
    Here(PathBuf),
    Stored { copy: Id, bytes: u64 },
}

impl Found {
    pub(crate) async fn of<P>(call: &Call<P>, row: &backup::Model) -> Result<Self> {
        let path = PathBuf::from(call.config::<BackupConfig>()?.archive_path(&row.file));
        if row.local && is_there(&path).await {
            return Ok(Self::Here(path));
        }
        call.require::<dyn Copies>()?
            .of(call.db(), SOURCE, slice::from_ref(&row.id))
            .await?
            .into_iter()
            .find(|copy| copy.state == CopyState::Stored)
            .map(|copy| Self::Stored {
                copy: copy.id,
                bytes: copy.bytes,
            })
            .ok_or_else(|| KeelError::conflict(NOT_HERE).param("id", row.id.as_str()))
    }

    pub(crate) fn coming(self, row: &backup::Model) -> Result<Option<Coming>> {
        let Self::Stored { copy, bytes } = self else {
            return Ok(None);
        };
        let (Some(digest), Some(tag)) = (row.digest.clone(), row.tag.clone()) else {
            return Err(KeelError::conflict(UNTAGGED).param("id", row.id.as_str()));
        };
        Ok(Some(Coming {
            copy,
            bytes,
            outside: Outside { digest, tag },
        }))
    }
}

pub(crate) struct Coming {
    copy: Id,
    pub(crate) bytes: u64,
    outside: Outside,
}

impl Coming {
    pub(crate) async fn fetched<P>(self, call: &Call<P>, row: &backup::Model) -> Result<Landed> {
        let file = names::archive_of(&Id::generate().to_string());
        let path = call.config::<BackupConfig>()?.transfer_path(&file);
        let copies = call.require::<dyn Copies>()?;
        note(
            call,
            &format!(
                "the archive is not on this server any more, so its copy of {} bytes is taken from the storage",
                self.bytes
            ),
        )
        .await?;
        let task = call.task();
        let stopped = || task.is_some_and(TaskHandle::is_cancelled);
        let fetched = copies.fetch(call.db(), self.copy, &path, &stopped).await;
        let landed = fetched.map(|_| Landed {
            file,
            outside: self.outside,
            path: Some(path),
        });
        match (landed, task.filter(|task| task.is_cancelled())) {
            (Ok(landed), None) => {
                note(call, "the copy has arrived from the storage").await?;
                Ok(landed)
            }
            (Ok(landed), Some(task)) => {
                landed.clear().await;
                Err(task.cancelled())
            }
            (Err(error), None) => Err(unfetched(call, row, error).await),
            (Err(error), Some(task)) => {
                tracing::info!(
                    backup = %row.id,
                    error = %error,
                    "the copy of a site backup is not fetched any further, since its task was stopped"
                );
                Err(task.cancelled())
            }
        }
    }
}

pub(crate) struct Landed {
    file: String,
    outside: Outside,
    path: Option<PathBuf>,
}

impl Landed {
    pub(crate) fn instead_of(&self, request: SiteArchive) -> SiteArchive {
        SiteArchive {
            archive: self.file.clone(),
            outside: Some(self.outside.clone()),
            ..request
        }
    }

    pub(crate) async fn clear(mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        if let Err(error) = task::spawn_blocking(move || remove(&path)).await {
            tracing::warn!(
                file = %self.file,
                error = %error,
                "the removal of a copy that came back was cut off; the next start removes it"
            );
        }
    }
}

impl Drop for Landed {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        match Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn_blocking(move || remove(&path));
            }
            Err(_) => remove(&path),
        }
    }
}

pub(crate) async fn opened<P>(call: &Call<P>, row: &backup::Model, copy: Id) -> Result<Opened> {
    call.require::<dyn Copies>()?
        .open(call.db(), copy)
        .await
        .map_err(|error| told(call, row, error))
}

async fn unfetched<P>(call: &Call<P>, row: &backup::Model, error: KeelError) -> KeelError {
    let told = told(call, row, error);
    let line = if sees_the_storage(call) {
        format!("the copy did not come back from the storage: {told}")
    } else {
        "the copy did not come back from the storage, and nothing of the site has changed"
            .to_owned()
    };
    if let Err(error) = note(call, &line).await {
        tracing::warn!(error = %error, "a line of the journal of a restore could not be written");
    }
    told
}

fn told<P>(call: &Call<P>, row: &backup::Model, error: KeelError) -> KeelError {
    tracing::error!(
        backup = %row.id,
        error = %error,
        "a site backup could not be read from its storage"
    );
    if sees_the_storage(call) {
        error
    } else {
        KeelError::unavailable(UNFETCHED).param("id", row.id.as_str())
    }
}

fn sees_the_storage<P>(call: &Call<P>) -> bool {
    call.principal().level >= Level::Admin
}

async fn is_there(path: &Path) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(_) => true,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                tracing::warn!(
                    path = %path.display(),
                    error = %error,
                    "the archive of a site backup could not be looked at and counts as missing"
                );
            }
            false
        }
    }
}

fn remove(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        tracing::warn!(
            path = %path.display(),
            error = %error,
            "a copy that came back from a storage could not be removed; the next start tries again"
        );
    }
}
