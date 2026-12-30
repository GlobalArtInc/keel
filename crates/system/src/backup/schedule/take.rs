use std::error::Error as StdError;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use keel_sdk::TaskHandle;
use keel_sdk::chrono::{DateTime, Utc};
use keel_sdk::prelude::*;
use keel_sdk::sea_orm::{ActiveModelTrait, IntoActiveModel, Set};
use keel_sdk::serde_json;
use keel_sdk::system::{BackupManifest, BackupPlan, Backups, SecretCipher, TaskRunner, TaskSpec};
use keel_sdk::task::{CANCELLED_KEY, INTERRUPTED_KEY};
use keel_sdk::types::{ErrorCode, Platform, Scope};
use ring::digest::{Context as Hash, SHA256};
use tokio::task::spawn_blocking;

use super::archive::{self, Details};
use super::entity::{self, Model, Plan, begun, ended, found, undone};
use super::form::{EXPRESSION, ensured};
use super::problem::STOPPED;
use super::tend::Keeper;
use super::{DUE, RUN, TAKE, Working};
use crate::backup::create::{CLASS, ERROR_INLINE, Nothing, archive_name};
use crate::backup::keep::KeepMoment;
use crate::backup::storage::copy::{Copies, Parcel, begin, commit, hex};
use crate::backup::storage::uses::held;
use crate::backup::storage::{ERROR_KEY_SEALED, PanelKey, kept, panel_key};
use crate::cron::api::{next_run, owner};
use crate::tasks::api::waiting;

pub(in crate::backup) const LEFTOVER: &str = ".staging-";
const LEFTOVER_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const PIECE: usize = 256 << 10;
const STEPS: u64 = 3;
const PROGRESS_ARCHIVE: &str = "backup.progress.archive";
const PROGRESS_PLACE: &str = "backup.schedule.progress.place";
const PROGRESS_KEEP: &str = "backup.schedule.progress.keep";
const KERNEL_EXISTS: &str = "keel.error.backup_exists";
const EXISTS: &str = "backup.schedule.error.exists";
const NO_ROOM: &str = "backup.schedule.error.no_room";
const DENIED: &str = "backup.schedule.error.denied";
const FAILED: &str = "backup.schedule.error.failed";
const UNTENDED: &str = "backup.schedule.error.untended";

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "BackupScheduleDue")]
struct Due {
    asked: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "BackupScheduleTaken",
    rename_all = "camelCase"
)]
struct Taken {
    file: String,
    bytes: u64,
    secret_key: bool,
    customer_data: bool,
    queued: bool,
}

pub(super) fn run() -> FunctionDef {
    function::<Nothing, TaskRef>(RUN)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .handler(|call: Call<Nothing>| async move {
            let tx = call.tx()?;
            ensured(tx, call.require::<dyn Clock>()?.now()).await?;
            let mut principal = call.principal().clone();
            principal.scope = Scope::Functions(vec![TAKE.to_owned()]);
            let runner = call.require::<dyn TaskRunner>()?;
            let task = runner
                .enqueue(tx, wanted(principal, call.request_id()))
                .await?;
            call.after_commit(move |_| async move { runner.wake(task).await });
            Ok(TaskRef::new(task))
        })
}

pub(super) fn due() -> FunctionDef {
    function::<Nothing, Due>(DUE)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .internal()
        .handler(|call: Call<Nothing>| async move {
            let tx = call.tx()?;
            let now = call.require::<dyn Clock>()?.now();
            let Some(row) = entity::locked(tx).await? else {
                return Ok(Due { asked: false });
            };
            if !row.enabled || row.next_at.is_some_and(|next| next > now) {
                return Ok(Due { asked: false });
            }
            let (_, next) = next_run(&row.schedule, now).ok_or_else(|| {
                KeelError::internal(EXPRESSION).param("schedule", row.schedule.as_str())
            })?;
            let mut row = row.into_active_model();
            row.next_at = Set(Some(next));
            row.updated_at = Set(now);
            row.update(tx).await?;
            if !waiting(tx, CLASS, TAKE).await?.is_empty() {
                return Ok(Due { asked: false });
            }
            let runner = call.require::<dyn TaskRunner>()?;
            let task = runner
                .enqueue(tx, wanted(owner(), call.request_id()))
                .await?;
            call.after_commit(move |_| async move { runner.wake(task).await });
            Ok(Due { asked: true })
        })
}

fn wanted(principal: Principal, request_id: &str) -> TaskSpec {
    TaskSpec {
        function: TAKE.to_owned(),
        params: json!({}),
        principal,
        class: CLASS.to_owned(),
        sequence: Vec::new(),
        resumable: false,
        request_id: Some(request_id.to_owned()),
    }
}

pub(super) fn take() -> FunctionDef {
    function::<Nothing, Taken>(TAKE)
        .kind(Kind::Action)
        .mode(Mode::Read)
        .level(Level::Admin)
        .unowned()
        .internal()
        .class(CLASS)
        .handler(|call: Call<Nothing>| async move {
            let task = call
                .task()
                .ok_or_else(|| KeelError::internal(ERROR_INLINE))?;
            let working = call.require::<Working>()?;
            let clock = call.require::<dyn Clock>()?;
            let _taking = working.taking.lock().await;
            let now = clock.now();
            let before = found(call.db()).await?;
            let before = before.unwrap_or_else(|| Model::unset(now));
            begun(call.db(), now, STOPPED).await?;
            let taken = taken(&call, task, &before.plan(), now).await;
            if taken.as_ref().is_err_and(is_by_hand) {
                if let Err(error) = undone(call.db(), clock.now(), &before).await {
                    tracing::error!(error = %error, "a copy of the panel was stopped by hand, and its schedule could not be put back");
                }
                return taken;
            }
            let failure = taken.as_ref().err().map(told);
            let noted = ended(call.db(), clock.now(), failure.as_ref()).await;
            if let (Err(error), Some(_)) = (&noted, &failure) {
                tracing::error!(error = %error, "the failure of a scheduled copy of the panel could not be written down");
            }
            match (taken, failure) {
                (Err(error), Some(failure)) if !is_stop(&error) => {
                    tracing::error!(error = %whole(&error), "the scheduled copy of the panel did not finish");
                    Err(failure.source(error))
                }
                (taken, _) => {
                    noted?;
                    taken
                }
            }
        })
}

fn is_by_hand(error: &KeelError) -> bool {
    error.key() == CANCELLED_KEY
}

fn is_stop(error: &KeelError) -> bool {
    matches!(error.key(), CANCELLED_KEY | INTERRUPTED_KEY)
}

fn told(error: &KeelError) -> KeelError {
    KeelError::unavailable(match error.key() {
        CANCELLED_KEY | INTERRUPTED_KEY => STOPPED,
        UNTENDED => UNTENDED,
        KERNEL_EXISTS => EXISTS,
        _ => cause(error),
    })
}

fn whole(error: &KeelError) -> String {
    let mut text = error.to_string();
    let mut next = StdError::source(error);
    while let Some(found) = next {
        text = format!("{text}: {found}");
        next = found.source();
    }
    text
}

fn cause(error: &KeelError) -> &'static str {
    let mut next: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(found) = next {
        match found.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => return NO_ROOM,
            Some(ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => return DENIED,
            Some(ErrorKind::AlreadyExists) => return EXISTS,
            _ => next = found.source(),
        }
    }
    FAILED
}

pub(in crate::backup) fn unstopped(task: &TaskHandle) -> Result<()> {
    match task.stop() {
        Some(stop) => Err(task.stopped(stop)),
        None => Ok(()),
    }
}

pub(in crate::backup) struct Draft(pub(in crate::backup) PathBuf);

impl Drop for Draft {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != ErrorKind::NotFound
        {
            tracing::warn!(error = %error, "the draft of a copy of the panel stays in the backup directory for a day");
        }
    }
}

struct Made {
    draft: Draft,
    file: String,
    manifest: BackupManifest,
    digest: String,
    bytes: u64,
    customer_data: bool,
    key_id: Option<String>,
}

async fn taken<P>(
    call: &Call<P>,
    task: &TaskHandle,
    plan: &Plan,
    now: DateTime<Utc>,
) -> Result<Taken> {
    let backups = call.require::<dyn Backups>()?;
    let copies = call.require::<dyn Copies>()?;
    let working = call.require::<Working>()?;
    let directory = backups.directory();
    let place = directory.clone();
    blocking(move || swept(&place, SystemTime::now())).await?;
    task.progress(0, Some(STEPS), Some(PROGRESS_ARCHIVE))
        .await?;
    let key = key_of(call, task, plan).await?;
    let made = made(call, backups.as_ref(), key, plan, now).await?;
    for left in &made.manifest.left_out {
        task.log(&format!("warning: {left}")).await?;
    }
    unstopped(task)?;
    task.progress(1, Some(STEPS), Some(PROGRESS_PLACE)).await?;
    let row = placed(call.db(), copies.as_ref(), &directory, made, plan, now).await?;
    task.log(&format!("the archive {} has {} bytes", row.file, row.bytes))
        .await?;
    if let Some(reason) = &row.unsent {
        task.log(&format!("the storage does not take it: {reason}"))
            .await?;
    }
    task.progress(2, Some(STEPS), Some(PROGRESS_KEEP)).await?;
    let keeper = Keeper {
        db: call.db(),
        copies: copies.as_ref(),
        directory: &directory,
        backups: backups.as_ref(),
        working: &working,
        now,
    };
    keeper
        .tended(KeepMoment::NewCopy)
        .await
        .map_err(|error| KeelError::unavailable(UNTENDED).source(error))?;
    task.progress(STEPS, Some(STEPS), Some(PROGRESS_KEEP))
        .await?;
    Ok(Taken {
        bytes: u64::try_from(row.bytes).unwrap_or_default(),
        secret_key: row.secret_key,
        customer_data: row.customer_data,
        queued: row.storage_id.is_some() && row.unsent.is_none(),
        file: row.file,
    })
}

async fn key_of<P>(call: &Call<P>, task: &TaskHandle, plan: &Plan) -> Result<Option<PanelKey>> {
    let Some(storage) = &plan.storage else {
        return Ok(None);
    };
    let cipher = call.require::<dyn SecretCipher>()?;
    match panel_key(call.db(), cipher.as_ref(), storage).await {
        Err(error) if error.key() == ERROR_KEY_SEALED => {
            tracing::warn!(
                storage = storage.as_str(),
                "the key of a storage cannot be read, so the copy of the panel goes without the secret key"
            );
            task.log("the key of the storage cannot be read, so the archive has no secret key")
                .await?;
            Ok(None)
        }
        key => key,
    }
}

async fn made<P>(
    call: &Call<P>,
    backups: &dyn Backups,
    key: Option<PanelKey>,
    plan: &Plan,
    now: DateTime<Utc>,
) -> Result<Made> {
    let platform = call.require::<Platform>()?;
    let file = archive_name(&platform, now);
    let path = backups
        .directory()
        .join(format!("{LEFTOVER}{}.tar.zst", Id::generate()));
    let draft = Draft(path.clone());
    let (key_id, passphrase) = match key {
        Some(key) => (Some(key.key_id), Some(key.passphrase)),
        None => (None, None),
    };
    let asked = BackupPlan {
        customer_data: plan.customer_data,
        passphrase,
    };
    let created = backups.create_with(&path, asked).await?;
    let (digest, bytes) = blocking(move || digested(&path)).await?;
    Ok(Made {
        draft,
        file,
        manifest: created.manifest,
        digest,
        bytes,
        customer_data: plan.customer_data,
        key_id,
    })
}

async fn placed(
    db: &Db,
    copies: &dyn Copies,
    directory: &Path,
    made: Made,
    plan: &Plan,
    now: DateTime<Utc>,
) -> Result<archive::Model> {
    let tx = begin(db).await?;
    let wanted: Vec<String> = plan.storage.iter().cloned().collect();
    let storage = held(&tx, &wanted).await?.pop().map(|storage| storage.id);
    let there = entity::locked(&tx)
        .await?
        .map(|schedule| schedule.plan())
        .filter(|present| present.storage == plan.storage)
        .map_or(plan.keep.there, |present| present.keep.there);
    let details = Details::of(&made.manifest, made.customer_data, made.key_id);
    let mut row = archive::Model {
        id: Id::generate().to_string(),
        file: made.file,
        bytes: i64::try_from(made.bytes).map_err(internal)?,
        digest: made.digest,
        secret_key: made.manifest.secret_key,
        customer_data: made.customer_data,
        keep_remote: storage
            .as_ref()
            .and(there)
            .and_then(|there| i32::try_from(there).ok()),
        storage_id: storage,
        unsent: None,
        details: serde_json::to_value(details)?,
        created_at: made.manifest.at,
        updated_at: now,
    };
    if let Some(storage) = row.storage_id.clone() {
        row.unsent = offered(copies, &tx, &storage, row.parcel(directory)?).await?;
    }
    let path = directory.join(&row.file);
    let row = archive::ActiveModel::from(row)
        .reset_all()
        .insert(&tx)
        .await?;
    fs::hard_link(&made.draft.0, &path).map_err(internal)?;
    if let Err(error) = commit(tx).await {
        if let Err(left) = fs::remove_file(&path) {
            tracing::error!(file = row.file.as_str(), error = %left, "an archive that is not written down stays in the backup directory");
        }
        return Err(error);
    }
    Ok(row)
}

pub(super) async fn offered(
    copies: &dyn Copies,
    tx: &Db,
    storage: &str,
    parcel: Parcel,
) -> Result<Option<String>> {
    match copies.queue(tx, storage, parcel).await {
        Ok(_) => Ok(None),
        Err(error) if error.code() == ErrorCode::Internal => Err(error),
        Err(error) => Ok(Some(kept(&error))),
    }
}

fn digested(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hash = Hash::new(&SHA256);
    let mut piece = vec![0; PIECE];
    let mut bytes = 0;
    loop {
        match file.read(&mut piece) {
            Ok(0) => return Ok((hex(hash.finish().as_ref()), bytes)),
            Ok(read) => {
                hash.update(&piece[..read]);
                bytes += read as u64;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

pub(in crate::backup) fn swept(directory: &Path, now: SystemTime) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let is_leftover = name.to_str().is_some_and(|name| name.starts_with(LEFTOVER));
        if !is_leftover {
            continue;
        }
        if let Err(error) = removed(&entry.path(), now) {
            tracing::warn!(left = ?name, error = %error, "what is left of a stopped copy of the panel could not be removed");
        }
    }
    Ok(())
}

fn removed(path: &Path, now: SystemTime) -> io::Result<()> {
    let found = fs::symlink_metadata(path)?;
    let is_old = now
        .duration_since(found.modified()?)
        .is_ok_and(|age| age > LEFTOVER_AGE);
    if !is_old {
        Ok(())
    } else if found.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub(in crate::backup) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    spawn_blocking(work)
        .await
        .map_err(internal)?
        .map_err(internal)
}

fn internal(error: impl StdError + Send + Sync + 'static) -> KeelError {
    KeelError::internal("keel.error.internal").source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers_older_than_a_day_go_and_everything_else_stays() {
        let directory = tempfile::tempdir().unwrap();
        let place = |name: &str| directory.path().join(name);
        fs::create_dir_all(place(".staging-a").join("etc")).unwrap();
        fs::create_dir_all(place("pre-update-a").join("db")).unwrap();
        for file in [".staging-b.tar.zst", "keel-a.tar.zst"] {
            fs::write(place(file), "archive").unwrap();
        }
        let now = SystemTime::now();
        swept(directory.path(), now + LEFTOVER_AGE / 2).unwrap();
        assert!(place(".staging-a").exists() && place(".staging-b.tar.zst").exists());
        swept(directory.path(), now + LEFTOVER_AGE * 2).unwrap();
        let mut left: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["keel-a.tar.zst", "pre-update-a"]);
        swept(&place("absent"), now).unwrap();
    }

    #[test]
    fn a_failure_is_told_in_words_without_paths() {
        let nested = |kind: ErrorKind| {
            KeelError::internal("keel.error.backup_failed")
                .param("reason", "/var/lib/keel/secret.key")
                .source(KeelError::internal("keel.error.internal").source(io::Error::from(kind)))
        };
        for (error, key) in [
            (nested(ErrorKind::StorageFull), NO_ROOM),
            (nested(ErrorKind::PermissionDenied), DENIED),
            (nested(ErrorKind::AlreadyExists), EXISTS),
            (nested(ErrorKind::UnexpectedEof), FAILED),
            (KeelError::conflict(KERNEL_EXISTS), EXISTS),
            (KeelError::unavailable(CANCELLED_KEY), STOPPED),
            (KeelError::unavailable(INTERRUPTED_KEY), STOPPED),
        ] {
            let told = told(&error);
            assert_eq!(told.key(), key);
            assert!(told.params().is_empty());
        }
    }

    #[test]
    fn the_digest_of_an_archive_is_counted_by_pieces() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive");
        let text = vec![7; PIECE + 1];
        fs::write(&path, &text).unwrap();
        let whole = ring::digest::digest(&SHA256, &text);
        let expected = (hex(whole.as_ref()), text.len() as u64);
        assert_eq!(digested(&path).unwrap(), expected);
    }
}
