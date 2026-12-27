use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use keel_sdk::chrono_tz::Tz;
use keel_sdk::prelude::*;
use keel_sdk::system::Backups;

use super::list::{ArchiveRow, dated, length_of, rows};
use super::restore::{NAME_MAX, NAME_PATTERN, restoring};
use super::schedule::archive::{deleted, ids_of, leaving};
use super::schedule::{SOURCE, Working, blocking};
use super::storage::Words;
use super::storage::copy::Copies;
use super::{DELETE, PREVIEW};

const MAX_BATCH: usize = 100;
const EVENT_DELETED: &str = "backup.deleted";
const ERROR_USED: &str = "backup.delete.error.used";
const ERROR_AWAITED: &str = "backup.delete.error.awaited";
const ERROR_REQUEST: &str = "backup.delete.error.request";
const FROM_HERE: &str = "backup.delete.confirm.here";
const FROM_THERE: &str = "backup.delete.confirm.there";
const NONE_LEFT: &str = "backup.delete.confirm.none_left";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupBatch")]
struct Batch {
    #[schemars(
        length(min = 1, max = MAX_BATCH),
        inner(length(min = 1, max = NAME_MAX), regex(pattern = NAME_PATTERN))
    )]
    ids: Vec<String>,
}

impl Batch {
    fn files(&self) -> Vec<String> {
        let files: BTreeSet<&String> = self.ids.iter().collect();
        files.into_iter().cloned().collect()
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupDeleted")]
struct Deleted {
    deleted: u64,
}

pub(super) fn delete() -> FunctionDef {
    function::<Batch, Deleted>(DELETE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .key("ids")
        .unowned()
        .handler(|call: Call<Batch>| async move {
            let tx = call.tx()?;
            let backups = call.require::<dyn Backups>()?;
            let copies = call.require::<dyn Copies>()?;
            let working = call.require::<Working>()?;
            let chosen = call.params().files();
            let rows = leaving(tx, copies.as_ref(), &chosen).await?;
            let turn = working.files().await;
            free(tx, &working, backups.as_ref(), &chosen).await?;
            let ids = ids_of(&rows);
            if !ids.is_empty() {
                copies.forget(tx, SOURCE, &ids).await?;
                deleted(tx, &ids).await?;
            }
            let directory = backups.directory();
            let mut here = Vec::new();
            let mut gone: BTreeSet<String> = rows.into_iter().map(|row| row.file).collect();
            for file in chosen {
                if length_of(&directory, &file)?.is_some() {
                    gone.insert(file.clone());
                    here.push(file);
                }
            }
            call.emit(EVENT_DELETED, &json!({ "files": gone }))?;
            call.after_commit(move |_| async move {
                let _turn = turn;
                blocking(move || {
                    unlinked(&directory, &here);
                    Ok(())
                })
                .await
            });
            Ok(Deleted {
                deleted: gone.len() as u64,
            })
        })
}

async fn free(db: &Db, working: &Working, backups: &dyn Backups, files: &[String]) -> Result<()> {
    let restoring = restoring(db).await?;
    let is_used = |file: &&String| working.is_used(file) || restoring.contains(*file);
    if let Some(file) = files.iter().find(is_used) {
        return Err(KeelError::conflict(ERROR_USED).param("archive", file.as_str()));
    }
    let awaited = backups.pending_restore().await.map_err(|error| {
        tracing::error!(error = %error, "the restore request cannot be read, so no archive of the panel is deleted");
        KeelError::unavailable(ERROR_REQUEST).source(error)
    })?;
    let awaited = awaited.as_deref().and_then(Path::file_name);
    match files
        .iter()
        .find(|file| awaited == Some(OsStr::new(file.as_str())))
    {
        Some(file) => Err(KeelError::conflict(ERROR_AWAITED).param("archive", file.as_str())),
        None => Ok(()),
    }
}

fn unlinked(directory: &Path, files: &[String]) {
    for file in files {
        if let Err(error) = fs::remove_file(directory.join(file))
            && error.kind() != ErrorKind::NotFound
        {
            tracing::error!(file = %file, error = %error, "a deleted archive of the panel stays in the backup directory, where it counts as one made by hand");
        }
    }
}

pub(super) fn preview() -> FunctionDef {
    function::<Batch, ConfirmPreview>(PREVIEW)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Batch>| async move {
            let words = Words::of(&call)?;
            let backups = call.require::<dyn Backups>()?;
            let files = call.params().files();
            let working = call.require::<Working>()?;
            free(call.db(), &working, backups.as_ref(), &files).await?;
            let (chosen, left): (Vec<ArchiveRow>, Vec<ArchiveRow>) =
                rows(backups.as_ref(), call.db(), &words)
                    .await?
                    .into_iter()
                    .partition(|row| files.contains(&row.file));
            Ok(previewed(&words, chosen, &left, call.tz()))
        })
}

fn previewed(
    words: &Words,
    chosen: Vec<ArchiveRow>,
    left: &[ArchiveRow],
    tz: Tz,
) -> ConfirmPreview {
    let here = chosen.iter().filter(|row| row.here).count();
    let stored: Vec<&[String]> = chosen
        .iter()
        .map(|row| &row.places[usize::from(row.here)..])
        .filter(|storages| !storages.is_empty())
        .collect();
    let mut lines = Vec::new();
    if here > 0 {
        lines.push(words.say(FROM_HERE, json!({ "count": here })));
    }
    if !stored.is_empty() {
        let storages: BTreeSet<&str> = stored
            .iter()
            .flat_map(|storages| storages.iter())
            .map(String::as_str)
            .collect();
        let storages: Vec<&str> = storages.into_iter().collect();
        let params = json!({ "count": stored.len(), "storage": storages.join(", ") });
        lines.push(words.say(FROM_THERE, params));
    }
    let is_last = !left.iter().any(|row| row.is_whole);
    ConfirmPreview {
        banner: is_last.then(|| words.say(NONE_LEFT, Value::Null)),
        banner_status: is_last.then_some(NoteTone::Warning),
        text: (!lines.is_empty()).then(|| lines.join(" ")),
        items: chosen.into_iter().map(|row| dated(row.at, tz)).collect(),
        ..ConfirmPreview::default()
    }
}
