use std::fs::File;
use std::io::{self, IsTerminal, Read as _, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use keel_kernel::backup::{
    BackupError, Created, DataKey, FileKey, Note, PASSPHRASE_VARIABLE, Passphrase, Plan, Request,
    Restore, Site, Unfinished, settle,
};
use keel_kernel::instance::SECRET_KEY_FILE;
use keel_kernel::loader::{BootError, Graph, Sections};
use keel_kernel::secret::Key;
use keel_kernel::{Config, Storage};
use keel_sdk::system::{BackupLeftOut, BackupManifest, RestoreFault};
use zeroize::Zeroizing;

use crate::error::Error;
use crate::fetch::FetchError;
use crate::products::refuse_while_running;
use crate::runtime::Runtime;

pub(crate) const RESTORE_CLI: &str = "keel restore";
const RESTORE_BOOT: &str = "keel serve";
const PHRASE_MAX: u64 = 4 << 10;
const PHRASE_ROOM: usize = 8 << 10;
const OTHERS: u32 = 0o077;

#[derive(Debug, thiserror::Error)]
pub(crate) enum BackupCliError {
    #[error(transparent)]
    Runtime(Box<Error>),
    #[error(transparent)]
    Backup(#[from] BackupError),
    #[error(
        "a passphrase is needed to {action} the secret key: set {PASSPHRASE_VARIABLE} or answer the prompt on a terminal"
    )]
    NoPassphrase { action: &'static str },
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error("could not take a passphrase from {path}: {reason}")]
    PassphraseFile { path: PathBuf, reason: String },
    #[error("the answer could not be read from the terminal: {0}")]
    Terminal(#[source] io::Error),
}

impl From<Error> for BackupCliError {
    fn from(error: Error) -> Self {
        Self::Runtime(Box::new(error))
    }
}

#[derive(Debug)]
pub(crate) struct Restored {
    pub(crate) note: Note,
    pub(crate) skipped_tables: Vec<String>,
    pub(crate) config_kept: Vec<String>,
    pub(crate) config_fallback: Option<PathBuf>,
    pub(crate) config_left_out: Vec<BackupLeftOut>,
    pub(crate) files_written: usize,
    pub(crate) sources_skipped: Vec<String>,
    pub(crate) secret_key: Option<PathBuf>,
}

impl Runtime {
    pub(crate) async fn backup(
        &self,
        config: &Config,
        out: Option<&Path>,
        passphrase: Option<&Passphrase>,
    ) -> Result<Created, BackupCliError> {
        let storage = Storage::connect(config).await.map_err(Error::from)?;
        let outcome = async {
            let enabled = self.enabled(&storage).await?.ids;
            let mut frozen = self
                .composition(&enabled)?
                .key(throwaway_key()?)
                .sections(Sections::new(&config.file, config.sections.clone()))
                .data_dir(config.data_dir.clone())
                .resolve()
                .map_err(Error::from)?
                .init()
                .map_err(BootError::from)
                .map_err(Error::from)?
                .freeze()
                .map_err(BootError::from)
                .map_err(Error::from)?;
            frozen
                .attach(storage.db().clone())
                .await
                .map_err(BootError::from)
                .map_err(Error::from)?;
            let site = Site::new(frozen.graph(), frozen.registry());
            let archive = out.map_or_else(|| site.default_archive(), Path::to_path_buf);
            Ok(site.create(storage.db(), &archive, passphrase).await?)
        }
        .await;
        storage.close().await.map_err(Error::from)?;
        outcome
    }

    pub(crate) async fn restore(
        &self,
        config: &Config,
        archive: &Path,
        passphrase: Option<&Passphrase>,
        requested_by: &str,
    ) -> Result<Restored, BackupCliError> {
        refuse_while_running(config).await?;
        let base = base_of(config).await?;
        Unfinished::begin(&config.data_dir, archive, base)?;
        self.restore_begun(config, archive, passphrase, requested_by)
            .await
    }

    async fn restore_begun(
        &self,
        config: &Config,
        archive: &Path,
        passphrase: Option<&Passphrase>,
        requested_by: &str,
    ) -> Result<Restored, BackupCliError> {
        let restored = self
            .restore_archive(config, archive, passphrase, requested_by)
            .await;
        let kept = match &restored {
            Ok(_) => Unfinished::forget(&config.data_dir),
            Err(error) => Unfinished::fail(&config.data_dir, fault_of(error)),
        };
        if let Err(unkept) = kept {
            tracing::error!(error = %unkept, "how the restore ended could not be kept");
        }
        restored
    }

    async fn restore_archive(
        &self,
        config: &Config,
        archive: &Path,
        passphrase: Option<&Passphrase>,
        requested_by: &str,
    ) -> Result<Restored, BackupCliError> {
        let restore = Restore::open(archive, &config.data_dir)?;
        let outcome = self
            .restore_opened(config, &restore, passphrase, requested_by)
            .await;
        restore.close()?;
        outcome
    }

    async fn restore_opened(
        &self,
        config: &Config,
        restore: &Restore,
        passphrase: Option<&Passphrase>,
        requested_by: &str,
    ) -> Result<Restored, BackupCliError> {
        let manifest = restore.manifest();
        self.check_bundles(manifest)?;
        let enabled: Vec<String> = manifest
            .products
            .iter()
            .map(|product| product.id.clone())
            .collect();
        let graph = self.restored_graph(config, &enabled)?;
        let frozen = graph
            .init()
            .map_err(BootError::from)
            .map_err(Error::from)?
            .freeze()
            .map_err(BootError::from)
            .map_err(Error::from)?;
        let services = frozen.registry().services();
        let site = Site::new(frozen.graph(), frozen.registry());
        site.admits(manifest)?;
        let ledgers = restore.ledgers()?;
        let carried = [enabled, ledgers.disabled(&graph)].concat();
        let wide = self
            .restored_graph(config, &carried)?
            .init()
            .map_err(BootError::from)
            .map_err(Error::from)?;
        let plan = Plan::new(&ledgers, &graph, site.contributions(), &wide)?;
        let archived_key = passphrase
            .map(|passphrase| restore.secret_key(passphrase))
            .transpose()?;
        let former = Storage::connect(config).await.map_err(Error::from)?;
        let replaced = async {
            settle(&config.data_dir, &former).await?;
            let host_key = match &archived_key {
                Some(_) => None,
                None => host_key(&config.data_dir)?,
            };
            let file_key = match (&archived_key, &host_key) {
                (Some(key), _) => FileKey::Archived(key),
                (None, Some(key)) => FileKey::Host(key),
                (None, None) => FileKey::Absent,
            };
            restore.database(config, &former, &plan, file_key).await
        }
        .await;
        let closed = former.close().await;
        let replaced = replaced?;
        if let Err(unkept) = Unfinished::replaced(&config.data_dir) {
            tracing::error!(error = %unkept, "that the database is replaced could not be kept");
        }
        closed.map_err(Error::from)?;
        let storage = Storage::connect(config).await.map_err(Error::from)?;
        let outcome = async {
            let files = restore.files(&config.data_dir, &config.file)?;
            let sources = restore
                .sources(
                    site.contributions(),
                    services,
                    storage.db(),
                    &config.data_dir,
                )
                .await?;
            let loaded = replaced.loaded;
            let note = Note {
                archive: restore.archive().to_owned(),
                at: site.now(),
                keel: manifest.keel.clone(),
                requested_by: requested_by.to_owned(),
                products_before: replaced.products_before,
                products_after: loaded.products,
                data_key: match loaded.data_key {
                    DataKey::Kept => "kept",
                    DataKey::Dropped => "dropped",
                    DataKey::Absent => "absent",
                }
                .to_owned(),
                tables: loaded.loaded.len(),
                sources: sources.restored,
            };
            note.write(&config.data_dir)?;
            Ok(Restored {
                note,
                skipped_tables: loaded.skipped,
                config_kept: files.etc.kept,
                config_fallback: files.etc_fallback,
                config_left_out: manifest.left_out.clone(),
                files_written: files.etc.written.len() + files.data.written.len(),
                sources_skipped: sources.skipped,
                secret_key: replaced.secret_key,
            })
        }
        .await;
        storage.close().await.map_err(Error::from)?;
        outcome
    }

    fn restored_graph(
        &self,
        config: &Config,
        products: &[String],
    ) -> Result<Graph, BackupCliError> {
        let composition = self
            .composition(products)?
            .key(throwaway_key()?)
            .sections(Sections::new(&config.file, config.sections.clone()))
            .data_dir(config.data_dir.clone());
        Ok(composition.resolve().map_err(Error::from)?)
    }

    fn check_bundles(&self, manifest: &BackupManifest) -> Result<(), BackupError> {
        for product in &manifest.products {
            if self.bundle(&product.id).is_none() {
                return Err(BackupError::Bundle {
                    id: product.id.clone(),
                    known: self.known_ids(),
                });
            }
        }
        Ok(())
    }

    pub(crate) async fn restore_pending(&self, config: &Config) -> Result<(), Error> {
        tell_of_restored(config)?;
        if matches!(Request::pending(&config.data_dir), Ok(None)) {
            return Ok(());
        }
        refuse_while_running(config).await?;
        let base = base_of(config).await?;
        match Unfinished::take(&config.data_dir, base) {
            Ok(Some(request)) => self.restore_requested(config, &request).await?,
            Ok(None) => return Ok(()),
            Err(error) => {
                if let Err(unkept) = Unfinished::fail(&config.data_dir, error.fault()) {
                    tracing::error!(error = %unkept, "why the restore did not begin could not be kept");
                }
                return Err(BootError::from(error).into());
            }
        }
        tell_of_restored(config)
    }

    async fn restore_requested(&self, config: &Config, request: &Request) -> Result<(), Error> {
        tracing::warn!(
            archive = %request.archive.display(),
            requested_by = %request.requested_by,
            "a restore request is pending; restoring before the start"
        );
        let restored = self
            .restore_begun(config, &request.archive, None, &request.requested_by)
            .await
            .map_err(|error| match error {
                BackupCliError::Runtime(error) => *error,
                BackupCliError::Backup(error) => Error::Boot(BootError::Restore(error)),
                other => Error::Boot(BootError::Restore(BackupError::Archive {
                    path: request.archive.clone(),
                    reason: other.to_string(),
                })),
            })?;
        tracing::info!(
            archive = %request.archive.display(),
            tables = restored.note.tables,
            "{RESTORE_BOOT} restored the archive the request named"
        );
        for left in &restored.config_left_out {
            tracing::warn!("{left}");
        }
        Ok(())
    }
}

fn tell_of_restored(config: &Config) -> Result<(), Error> {
    let Some(note) = Note::consume(&config.data_dir).map_err(BootError::from)? else {
        return Ok(());
    };
    Unfinished::forget(&config.data_dir).map_err(BootError::from)?;
    tracing::info!(
        archive = %note.archive.display(),
        keel = %note.keel,
        requested_by = %note.requested_by,
        tables = note.tables,
        data_key = %note.data_key,
        enabled = %note.changes(),
        "the installation was restored from a backup; the enabled set changed: {}",
        note.changes()
    );
    Ok(())
}

async fn base_of(config: &Config) -> Result<Option<i64>, Error> {
    let storage = Storage::connect(config).await?;
    let base = Unfinished::base_of(storage.db()).await;
    storage.close().await?;
    Ok(base.map_err(BootError::from)?)
}

fn fault_of(error: &BackupCliError) -> RestoreFault {
    match error {
        BackupCliError::Backup(error) => error.fault(),
        _ => RestoreFault::Other,
    }
}

pub(crate) fn throwaway_key() -> Result<Key, BackupError> {
    Key::generate().map_err(BackupError::Entropy)
}

fn host_key(data_dir: &Path) -> Result<Option<Key>, BackupError> {
    let path = data_dir.join(SECRET_KEY_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => Key::parse_hex(&text)
            .map(Some)
            .map_err(|source| BackupError::SecretKey { path, source }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(BackupError::Read { path, source }),
    }
}

pub(crate) fn passphrase(
    action: &'static str,
    variable: Option<String>,
) -> Result<Passphrase, BackupCliError> {
    if let Some(text) = variable
        && !text.is_empty()
    {
        return Ok(Passphrase::new(text));
    }
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(BackupCliError::NoPassphrase { action });
    }
    eprint!("passphrase to {action} the secret key: ");
    io::stderr().flush().map_err(BackupCliError::Terminal)?;
    let text = terminal::read_hidden(&stdin).map_err(BackupCliError::Terminal)?;
    eprintln!();
    if text.is_empty() {
        return Err(BackupCliError::NoPassphrase { action });
    }
    Ok(Passphrase::from(text))
}

pub(crate) fn passphrase_of(path: &Path) -> Result<Passphrase, BackupCliError> {
    let refused = |reason: String| BackupCliError::PassphraseFile {
        path: path.to_owned(),
        reason,
    };
    let failed = |error: io::Error| refused(error.to_string());
    let file = File::open(path).map_err(failed)?;
    let mode = file.metadata().map_err(failed)?.permissions().mode();
    if mode & OTHERS != 0 {
        eprintln!(
            "warning: {} is open to others than its owner; remove it after the restore",
            path.display()
        );
    }
    let mut text = Zeroizing::new(String::with_capacity(PHRASE_ROOM));
    file.take(PHRASE_MAX + 1)
        .read_to_string(&mut text)
        .map_err(failed)?;
    if text.len() as u64 > PHRASE_MAX {
        return Err(refused("it is too long for one".to_owned()));
    }
    let length = text.trim_end_matches(['\r', '\n']).len();
    text.truncate(length);
    if text.is_empty() {
        return Err(refused("it is empty".to_owned()));
    }
    Ok(Passphrase::from(text))
}

pub(crate) mod terminal {
    use std::io::{self, BufRead, Stdin};
    use std::os::fd::AsFd;

    use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
    use zeroize::Zeroizing;

    const LINE: usize = 4 << 10;

    pub(crate) fn read_hidden(stdin: &Stdin) -> io::Result<Zeroizing<String>> {
        let original = tcgetattr(stdin.as_fd())?;
        let mut hidden = original.clone();
        hidden.local_flags.remove(LocalFlags::ECHO);
        tcsetattr(stdin.as_fd(), SetArg::TCSANOW, &hidden)?;
        let mut line = Zeroizing::new(String::with_capacity(LINE));
        let read = stdin.lock().read_line(&mut line);
        tcsetattr(stdin.as_fd(), SetArg::TCSANOW, &original)?;
        read?;
        let length = line.trim_end_matches(['\r', '\n']).len();
        line.truncate(length);
        Ok(line)
    }
}

pub(crate) fn warn_of_left_out(manifest: &BackupManifest) {
    for left in &manifest.left_out {
        eprintln!("warning: {left}");
    }
}

pub(crate) fn describe_manifest(manifest: &BackupManifest) -> String {
    let products: Vec<String> = manifest
        .products
        .iter()
        .map(|product| format!("{} {}", product.id, product.version))
        .collect();
    format!(
        "keel {} taken {}; products: {}; {} table(s), {} source(s), {} configuration file(s); secret key {}",
        manifest.keel,
        manifest.at.to_rfc3339(),
        if products.is_empty() {
            "none".to_owned()
        } else {
            products.join(", ")
        },
        manifest.tables.len(),
        manifest.sources.len(),
        manifest.config.len(),
        if manifest.secret_key {
            "included"
        } else {
            "not included"
        }
    )
}

#[cfg(test)]
mod tests {
    use keel_sdk::chrono::Utc;
    use keel_sdk::system::BackupProduct;

    use super::*;

    #[test]
    fn a_passphrase_comes_from_the_variable_before_the_terminal() {
        let given = passphrase("seal", Some("secret words".into())).unwrap();
        assert_eq!(given, Passphrase::new("secret words"));
        let missing = passphrase("open", Some(String::new()));
        let terminal = io::stdin().is_terminal();
        match missing {
            Err(BackupCliError::NoPassphrase { action }) => {
                assert_eq!(action, "open");
                assert!(!terminal);
            }
            other => assert!(terminal, "{other:?}"),
        }
        assert_eq!(
            BackupCliError::NoPassphrase { action: "open" }.to_string(),
            "a passphrase is needed to open the secret key: set KEEL_BACKUP_PASSPHRASE or answer the prompt on a terminal"
        );
    }

    #[test]
    fn a_passphrase_is_the_line_of_its_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("phrase");
        std::fs::write(&path, "secret words\n").unwrap();
        let given = passphrase_of(&path).unwrap();
        assert_eq!(given, Passphrase::new("secret words"));
        for bad in ["\n".to_owned(), "secret".repeat(1 << 10)] {
            std::fs::write(&path, &bad).unwrap();
            let error = passphrase_of(&path).unwrap_err().to_string();
            assert!(!error.contains("secret"), "{error}");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(passphrase_of(&path).is_err());
    }

    #[test]
    fn a_manifest_is_described_in_one_line() {
        let manifest = BackupManifest {
            keel: "0.1.0".into(),
            at: "2026-09-21T10:15:30Z".parse().unwrap(),
            instance: None,
            schema: "keel".into(),
            products: vec![
                BackupProduct {
                    id: "demo".into(),
                    version: "0.1.0".into(),
                },
                BackupProduct {
                    id: "dns".into(),
                    version: "0.2.0".into(),
                },
            ],
            modules: Vec::new(),
            tables: Vec::new(),
            sources: vec!["dns.zonefiles".into()],
            omitted: Vec::new(),
            config: vec!["config.yaml".into()],
            left_out: Vec::new(),
            data: Vec::new(),
            secret_key: true,
        };
        assert_eq!(
            describe_manifest(&manifest),
            "keel 0.1.0 taken 2026-09-21T10:15:30+00:00; products: demo 0.1.0, dns 0.2.0; 0 table(s), 1 source(s), 1 configuration file(s); secret key included"
        );
        let bare = BackupManifest {
            products: Vec::new(),
            secret_key: false,
            at: Utc::now(),
            ..manifest
        };
        assert!(describe_manifest(&bare).contains("products: none"));
        assert!(describe_manifest(&bare).ends_with("secret key not included"));
    }
}
