use std::array;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::env::{self, VarError};
use std::fs::{self, OpenOptions};
use std::future::pending;
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf, absolute};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::Args;
use keel_host_agent::DEFAULT_USER;
use keel_kernel::Config;
use keel_kernel::backup::{BackupError, DIRECTORY, PASSPHRASE_VARIABLE, compatible};
use keel_kernel::loader::BootError;
use keel_sdk::KeelError;
use keel_sdk::system::{
    FoundCopies, FoundCopy, PanelCopies, Sought, StorageAccess, Texts, UnreadCopy, Unreadable,
};
use keel_types::Id;
use nix::unistd::geteuid;
use serde_json::Value;
use tokio::signal::unix::{SignalKind, signal};
use zeroize::Zeroizing;

use crate::VERSION;
use crate::backup::{BackupCliError, terminal, throwaway_key};
use crate::cli::signals;
use crate::error::Error;
use crate::runtime::Runtime;

const ACCESS_KEY: &str = "KEEL_STORAGE_ACCESS_KEY";
const SECRET_KEY: &str = "KEEL_STORAGE_SECRET_KEY";
const PASSWORD: &str = "KEEL_STORAGE_PASSWORD";
const TRIES: usize = 3;
const LANGUAGE: &str = "en";
const PHRASE_SUFFIX: &str = ".passphrase";
const PRIVATE_FILE_MODE: u32 = 0o600;
const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
const MOMENT: &str = "%Y-%m-%d %H:%M:%S UTC";
const COLUMNS: usize = 7;

type Finder = (Arc<dyn PanelCopies>, Arc<dyn Texts>);

#[derive(Debug, Default, Args)]
#[command(
    after_help = "The two parts of the key are read from KEEL_STORAGE_ACCESS_KEY and KEEL_STORAGE_SECRET_KEY and the password of the copies from KEEL_STORAGE_PASSWORD; what is not set is asked on the terminal without being shown. Nothing in the storage is changed.\n\nRun it as the user keel restore runs as, so that it can read the files:\n  runuser -u keel -- keel backup fetch"
)]
pub(crate) struct FetchArgs {
    #[arg(long, value_name = "URL", help = "The address of the storage")]
    pub(crate) url: Option<String>,
    #[arg(long, value_name = "BUCKET", help = "The bucket with the copies")]
    pub(crate) bucket: Option<String>,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "The folder in the bucket; \"\" is the bucket itself"
    )]
    pub(crate) folder: Option<String>,
    #[arg(
        long,
        value_name = "REGION",
        help = "The region of the bucket, when the storage does not tell it"
    )]
    pub(crate) region: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "The certificate, in PEM, of the authority the storage has its own from"
    )]
    pub(crate) ca: Option<PathBuf>,
    #[arg(
        long,
        help = "List the copies and fetch none",
        conflicts_with_all = ["id", "latest", "out", "passphrase_file"]
    )]
    pub(crate) list: bool,
    #[arg(long, value_name = "ID", help = "Fetch the copy with this id", conflicts_with_all = ["latest", "server"])]
    pub(crate) id: Option<Id>,
    #[arg(
        long,
        help = "Fetch the newest copy, when all copies of the server are under one key; this is the default"
    )]
    pub(crate) latest: bool,
    #[arg(
        long,
        value_name = "NAME",
        help = "Look only at the copies of this server, by its name or the id of its installation"
    )]
    pub(crate) server: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Where to write the archive; the default is <data_dir>/backups/ and the name it was taken under"
    )]
    pub(crate) out: Option<PathBuf>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Where to write the passphrase of secret.key; the default is the name of the archive with .passphrase"
    )]
    pub(crate) passphrase_file: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum FetchError {
    #[error("{0} is missing: give it, or run the command on a terminal and answer the question")]
    Missing(&'static str),
    #[error("{0} is not set: set it, or run the command on a terminal and answer the question")]
    Unset(&'static str),
    #[error("{0} holds something else than text")]
    Variable(&'static str),
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("this binary does not carry the module backup, so it reads no storage")]
    NoModule,
    #[error("{0}")]
    Storage(String),
    #[error("the password does not open the keys of the copies in this storage")]
    Password,
    #[error("none of the copies in this storage could be read")]
    Unread,
    #[error("there is no copy of the server {0}; --list shows the copies")]
    NoServer(String),
    #[error(
        "the storage holds copies of {} servers; name one with --server, by its name or the id of its installation, or one copy with --id:\n{}",
        .0.len(),
        .0.join("\n")
    )]
    Servers(Vec<String>),
    #[error("nothing was fetched: {why}; choose one copy with --id:\n{list}")]
    Choice { why: String, list: String },
    #[error("nothing was fetched: this copy needs a newer version of keel on this server")]
    Unfit(#[source] BackupError),
    #[error("{0} exists already and is not overwritten")]
    Exists(PathBuf),
    #[error("{0} is not a directory")]
    NoDirectory(PathBuf),
    #[error("the archive and its passphrase cannot be the same file")]
    Same,
    #[error(
        "the archive is at {archive}, but its passphrase could not be written to {path}: {source}; remove the archive and run the command again"
    )]
    Phrase {
        archive: PathBuf,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl Runtime {
    pub(crate) async fn fetch(
        &self,
        config: &Config,
        named: Option<&Path>,
        args: FetchArgs,
    ) -> Result<(), BackupCliError> {
        let is_root = geteuid().is_root();
        if is_root && !args.list {
            eprintln!(
                "warning: the files will belong to root, and keel restore, which runs as {DEFAULT_USER}, cannot read them until their owner is changed; better run: runuser -u {DEFAULT_USER} -- keel backup fetch"
            );
        }
        let (finder, texts) = self.finder()?;
        let worded = |error: KeelError| FetchError::Storage(worded(texts.as_ref(), &error));
        let mut search = finder
            .look(asked(&args)?, sought(&args))
            .await
            .map_err(worded)?;
        unlocked(search.as_mut(), &worded).await?;
        let (copies, unread) = (search.copies(), search.unread());
        if args.list {
            print!("{}", listed(&copies, &unread, args.server.as_deref())?);
            return Ok(());
        }
        let plan = planned(&copies, &unread, &args, &config.data_dir, |id| {
            search.passphrase(id)
        });
        let is_told = |left: &&UnreadCopy| match &plan {
            Ok(plan) => args.server.is_none() || left.instance == plan.copy.instance,
            Err(FetchError::Choice { .. } | FetchError::Servers(_)) => false,
            Err(_) => true,
        };
        for copy in unread.iter().filter(is_told) {
            eprintln!("warning: {} is left out: {}", copy.object, copy.why);
        }
        let Plan {
            copy,
            archive,
            phrase,
        } = plan?;
        if let Some(later) = later(&copies, copy)
            && args.id.is_none()
        {
            eprintln!(
                "warning: the newest copy was sent last, but the archive of {} was taken later, at {}; take that one with --id {}",
                later.id,
                later.taken_at.format(MOMENT),
                later.id
            );
        }
        let made = archive.parent().filter(|parent| !parent.exists());
        eprintln!(
            "fetching the copy {} of {}, {}",
            copy.id,
            copy.server,
            sized(copy.size)
        );
        let is_halted = AtomicBool::new(false);
        let watched = async {
            tokio::select! {
                () = signals() => {}
                () = hung_up() => {}
            }
            is_halted.store(true, Ordering::Relaxed);
            pending::<Infallible>().await
        };
        let stopped = || is_halted.load(Ordering::Relaxed);
        tokio::select! {
            biased;
            never = watched => match never {},
            fetched = search.fetch(copy.id, &archive, &stopped) => fetched.map_err(worded)?,
        }
        let phrase = match phrase {
            Some((path, text)) => {
                written(&path, &text).map_err(|source| FetchError::Phrase {
                    archive: archive.clone(),
                    path: path.clone(),
                    source,
                })?;
                Some(path)
            }
            None => None,
        };
        print!(
            "{}",
            Next {
                copy,
                archive: &archive,
                phrase: phrase.as_deref(),
                config: named,
                made,
                is_root,
            }
            .told()
        );
        Ok(())
    }

    fn finder(&self) -> Result<Finder, BackupCliError> {
        let frozen = self
            .composition(&[])?
            .key(throwaway_key()?)
            .resolve()
            .map_err(Error::from)?
            .init()
            .map_err(BootError::from)
            .map_err(Error::from)?
            .freeze()
            .map_err(BootError::from)
            .map_err(Error::from)?;
        let services = frozen.registry().services();
        services
            .get::<dyn PanelCopies>()
            .zip(services.get::<dyn Texts>())
            .ok_or_else(|| FetchError::NoModule.into())
    }
}

async fn hung_up() {
    match signal(SignalKind::hangup()) {
        Ok(mut hangup) => {
            hangup.recv().await;
            tracing::info!("SIGHUP received");
        }
        Err(error) => {
            tracing::warn!(error = %error, "SIGHUP cannot be observed");
            pending::<()>().await;
        }
    }
}

fn worded(texts: &dyn Texts, error: &KeelError) -> String {
    let params = Value::Object(error.params().clone());
    texts
        .text(LANGUAGE, error.key(), &params)
        .or_else(|| std::error::Error::source(error).map(|source| source.to_string()))
        .unwrap_or_else(|| error.to_string())
}

fn asked(args: &FetchArgs) -> Result<StorageAccess, BackupCliError> {
    let ca = match &args.ca {
        Some(path) => Some(fs::read_to_string(path).map_err(refused(path))?),
        None => None,
    };
    Ok(StorageAccess {
        endpoint: typed(args.url.as_deref(), "--url", "address of the storage")?,
        bucket: typed(args.bucket.as_deref(), "--bucket", "bucket")?,
        folder: typed(
            args.folder.as_deref(),
            "--folder",
            "folder in the bucket, empty for the bucket itself",
        )?,
        region: args.region.clone(),
        ca,
        access_key: secret(ACCESS_KEY, "access key")?,
        secret_key: secret(SECRET_KEY, "secret key")?,
    })
}

fn typed(
    given: Option<&str>,
    flag: &'static str,
    question: &str,
) -> Result<String, BackupCliError> {
    if let Some(given) = given {
        return Ok(given.to_owned());
    }
    if !io::stdin().is_terminal() {
        return Err(FetchError::Missing(flag).into());
    }
    question_of(question)?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(BackupCliError::Terminal)?;
    Ok(line.trim().to_owned())
}

fn secret(variable: &'static str, question: &str) -> Result<Zeroizing<String>, BackupCliError> {
    match held(variable)? {
        Some(text) => Ok(text),
        None => hidden(variable, question),
    }
}

fn held(variable: &'static str) -> Result<Option<Zeroizing<String>>, FetchError> {
    match env::var(variable) {
        Ok(text) if text.is_empty() => Ok(None),
        Ok(text) => Ok(Some(Zeroizing::new(text))),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(FetchError::Variable(variable)),
    }
}

fn hidden(variable: &'static str, question: &str) -> Result<Zeroizing<String>, BackupCliError> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(FetchError::Unset(variable).into());
    }
    question_of(question)?;
    let text = terminal::read_hidden(&stdin).map_err(BackupCliError::Terminal)?;
    eprintln!();
    if text.is_empty() {
        return Err(FetchError::Unset(variable).into());
    }
    Ok(text)
}

fn question_of(question: &str) -> Result<(), BackupCliError> {
    eprint!("{question}: ");
    io::stderr().flush().map_err(BackupCliError::Terminal)
}

async fn unlocked(
    search: &mut dyn FoundCopies,
    worded: &impl Fn(KeelError) -> FetchError,
) -> Result<(), BackupCliError> {
    if !search.is_locked() {
        return Ok(());
    }
    let question = "password of the copies";
    if let Some(password) = held(PASSWORD)? {
        return if search.unlock(&password).await.map_err(worded)? {
            Ok(())
        } else {
            Err(FetchError::Password.into())
        };
    }
    for left in (0..TRIES).rev() {
        let password = hidden(PASSWORD, question)?;
        if search.unlock(&password).await.map_err(worded)? {
            return Ok(());
        }
        if left > 0 {
            eprintln!("this password does not open the keys of the copies, try again");
        }
    }
    Err(FetchError::Password.into())
}

fn sought(args: &FetchArgs) -> Sought {
    let instance = args.server.as_deref().map(str::parse::<Id>);
    match (args.id, instance) {
        (Some(id), _) => Sought::Copy(id),
        (None, Some(Ok(instance))) => Sought::Server(instance),
        (None, Some(Err(_)) | None) => Sought::All,
    }
}

struct Plan<'a> {
    copy: &'a FoundCopy,
    archive: PathBuf,
    phrase: Option<(PathBuf, Zeroizing<String>)>,
}

fn planned<'a>(
    copies: &'a [FoundCopy],
    unread: &[UnreadCopy],
    args: &FetchArgs,
    data_dir: &Path,
    passphrase: impl FnOnce(Id) -> Option<Zeroizing<String>>,
) -> Result<Plan<'a>, FetchError> {
    let server = args.server.as_deref();
    let is_named = server.is_some() || args.id.is_some();
    let copy = chosen(copies, if is_named { &[] } else { unread }, server)?;
    if args.id.is_none()
        && let Some(why) = doubted(copies, unread, copy)
    {
        let list = listed(copies, unread, server)?.trim_end().to_owned();
        return Err(FetchError::Choice { why, list });
    }
    compatible(&copy.keel, VERSION).map_err(FetchError::Unfit)?;
    let archive = match &args.out {
        Some(path) => path.clone(),
        None => data_dir.join(DIRECTORY).join(&copy.file),
    };
    let archive = absolute(&archive).map_err(refused(&archive))?;
    free(&archive)?;
    let phrase = match passphrase(copy.id) {
        Some(text) => Some((beside(&archive, args.passphrase_file.as_deref())?, text)),
        None => None,
    };
    Ok(Plan {
        copy,
        archive,
        phrase,
    })
}

fn beside(archive: &Path, given: Option<&Path>) -> Result<PathBuf, FetchError> {
    let path = match given {
        Some(path) => absolute(path).map_err(refused(path))?,
        None => {
            let mut name = archive.to_owned().into_os_string();
            name.push(PHRASE_SUFFIX);
            name.into()
        }
    };
    if path == archive {
        return Err(FetchError::Same);
    }
    free(&path)?;
    if path.parent() != archive.parent()
        && let Some(parent) = path.parent()
        && !parent.is_dir()
    {
        return Err(FetchError::NoDirectory(parent.to_owned()));
    }
    Ok(path)
}

fn doubted(copies: &[FoundCopy], unread: &[UnreadCopy], chosen: &FoundCopy) -> Option<String> {
    let is_left_out = unread
        .iter()
        .any(|copy| copy.instance == chosen.instance && is_closed(copy.why));
    let has_other_keys = copies
        .iter()
        .any(|copy| copy.instance == chosen.instance && copy.key != chosen.key);
    let why = if is_left_out {
        "are left out because of their key, password or signature, and the newest may be among them"
    } else if has_other_keys {
        "are under different keys, and nothing in the storage proves which key is the last one"
    } else {
        return None;
    };
    Some(format!("copies of {} {why}", chosen.server))
}

fn is_of(copy: &FoundCopy, server: &str) -> bool {
    copy.server == server || copy.instance.to_string() == server
}

fn is_closed(why: Unreadable) -> bool {
    matches!(
        why,
        Unreadable::Key | Unreadable::Password | Unreadable::Signature
    )
}

fn chosen<'a>(
    copies: &'a [FoundCopy],
    unread: &[UnreadCopy],
    server: Option<&str>,
) -> Result<&'a FoundCopy, FetchError> {
    if copies.is_empty() {
        return Err(FetchError::Unread);
    }
    let mut newest = BTreeMap::<Id, &FoundCopy>::new();
    for copy in copies {
        if server.is_none_or(|server| is_of(copy, server)) {
            newest.entry(copy.instance).or_insert(copy);
        }
    }
    let Some(first) = newest.values().next().copied() else {
        return Err(FetchError::NoServer(server.unwrap_or_default().to_owned()));
    };
    let others: BTreeMap<Id, Unreadable> = unread
        .iter()
        .filter(|copy| !newest.contains_key(&copy.instance))
        .map(|copy| (copy.instance, copy.why))
        .collect();
    if newest.len() + others.len() == 1 {
        return Ok(first);
    }
    let named = newest.values().map(|copy| {
        format!(
            "  {} (installation {}), the newest copy {} of {}",
            copy.server,
            copy.instance,
            copy.id,
            copy.at.format(MOMENT)
        )
    });
    let nameless = others.iter().map(|(instance, why)| {
        format!("  a server without a readable name (installation {instance}): {why}")
    });
    Err(FetchError::Servers(named.chain(nameless).collect()))
}

fn later<'a>(copies: &'a [FoundCopy], chosen: &FoundCopy) -> Option<&'a FoundCopy> {
    copies
        .iter()
        .filter(|copy| copy.instance == chosen.instance && copy.taken_at > chosen.taken_at)
        .max_by_key(|copy| copy.taken_at)
}

fn listed(
    copies: &[FoundCopy],
    unread: &[UnreadCopy],
    server: Option<&str>,
) -> Result<String, FetchError> {
    let rows: Vec<[String; COLUMNS]> = copies
        .iter()
        .filter(|copy| server.is_none_or(|server| is_of(copy, server)))
        .map(|copy| {
            [
                copy.at.format(MOMENT).to_string(),
                copy.server.clone(),
                copy.keel.clone(),
                sized(copy.size),
                if copy.customer_data { "yes" } else { "no" }.to_owned(),
                format!("key {}", copy.key),
                copy.id.to_string(),
            ]
        })
        .collect();
    if rows.is_empty()
        && !copies.is_empty()
        && let Some(server) = server
    {
        return Err(FetchError::NoServer(server.to_owned()));
    }
    let mut text = String::new();
    if !rows.is_empty() {
        let head = [
            "TIME",
            "SERVER",
            "KEEL",
            "SIZE",
            "CUSTOMER DATA",
            "KEY",
            "ID",
        ]
        .map(str::to_owned);
        let table: Vec<&[String; COLUMNS]> = std::iter::once(&head).chain(&rows).collect();
        let widths: [usize; COLUMNS] = array::from_fn(|column| {
            let cells = table.iter().map(|row| row[column].chars().count());
            cells.max().unwrap_or_default()
        });
        for row in &table {
            let mut line = String::new();
            for (cell, width) in row.iter().zip(widths) {
                line.push_str(&format!("{cell:<width$}  "));
            }
            text.push_str(line.trim_end());
            text.push('\n');
        }
    }
    for copy in unread {
        text.push_str(&format!("not readable: {}: {}\n", copy.object, copy.why));
    }
    Ok(text)
}

fn sized(bytes: u64) -> String {
    let mut tenths = u128::from(bytes) * 10 / 1024;
    let mut unit = 0;
    while tenths >= 10_240 && unit + 1 < UNITS.len() {
        tenths /= 1024;
        unit += 1;
    }
    format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}

fn free(path: &Path) -> Result<(), FetchError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(FetchError::Exists(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(refused(path)(error)),
    }
}

fn refused(path: &Path) -> impl Fn(io::Error) -> FetchError + '_ {
    move |source| FetchError::Read {
        path: path.to_owned(),
        source,
    }
}

fn written(path: &Path, phrase: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .open(path)?;
    let done = file
        .write_all(phrase.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all());
    if done.is_err()
        && let Err(error) = fs::remove_file(path)
    {
        eprintln!(
            "warning: {} is not whole and could not be removed: {error}",
            path.display()
        );
    }
    done
}

struct Next<'a> {
    copy: &'a FoundCopy,
    archive: &'a Path,
    phrase: Option<&'a Path>,
    config: Option<&'a Path>,
    made: Option<&'a Path>,
    is_root: bool,
}

impl Next<'_> {
    fn told(&self) -> String {
        let Self { copy, phrase, .. } = self;
        let archive = quoted(self.archive);
        let products = if copy.products.is_empty() {
            "none".to_owned()
        } else {
            copy.products.join(", ")
        };
        let mut lines = vec![
            format!("wrote {}", self.archive.display()),
            format!(
                "it was taken on {} at {} by keel {}; products: {products}; data of customers: {}; secret key: {}",
                copy.server,
                copy.taken_at.format(MOMENT),
                copy.keel,
                if copy.customer_data {
                    "included"
                } else {
                    "not included"
                },
                if copy.secret_key {
                    "included, sealed"
                } else {
                    "not included"
                }
            ),
        ];
        if let Some(phrase) = phrase {
            lines.push(format!(
                "the passphrase of the secret key is in {}; whoever reads it opens the copies too",
                phrase.display()
            ));
        } else if copy.secret_key {
            lines.push(format!(
                "warning: the key whose text is the passphrase of the secret key could not be opened; keel restore will ask for that passphrase or take it from {PASSPHRASE_VARIABLE}"
            ));
        }
        lines.extend([
            String::new(),
            "Turn the old server off first and leave it off: two servers with this installation would send to the same place in the storage and delete the copies of each other.".to_owned(),
            "Then run as root, in this order:".to_owned(),
            String::new(),
            "  systemctl stop keel.service".to_owned(),
        ]);
        if self.is_root {
            let files: Vec<String> = self
                .made
                .into_iter()
                .chain([self.archive])
                .chain(*phrase)
                .map(quoted)
                .collect();
            lines.push(format!(
                "  chown {DEFAULT_USER}:{DEFAULT_USER} {}",
                files.join(" ")
            ));
        }
        let config = self
            .config
            .map(|path| format!(" --config {}", quoted(path)))
            .unwrap_or_default();
        let mut restore = format!("  runuser -u {DEFAULT_USER} -- keel{config} restore {archive}");
        if copy.secret_key {
            restore.push_str(" --with-secret-key");
        }
        if let Some(phrase) = phrase {
            restore.push_str(&format!(" --passphrase-file {}", quoted(phrase)));
        }
        lines.push(restore);
        if let Some(phrase) = phrase {
            lines.push(format!("  rm {}", quoted(phrase)));
        }
        lines.push("  systemctl start keel.service".to_owned());
        lines.join("\n") + "\n"
    }
}

fn quoted(path: &Path) -> String {
    let text = path.display().to_string();
    let is_plain = text
        .chars()
        .all(|sign| sign.is_ascii_alphanumeric() || "/._-+:@".contains(sign));
    if is_plain && !text.is_empty() {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use std::future::ready;
    use std::pin::pin;
    use std::time::Duration;

    use nix::sys::signal::{Signal, raise};
    use tokio::time::timeout;

    use super::*;

    fn copy(id: &str, instance: &str, server: &str, at: &str) -> FoundCopy {
        let at = at.parse().unwrap();
        FoundCopy {
            id: id.parse().unwrap(),
            instance: instance.parse().unwrap(),
            server: server.to_owned(),
            at,
            taken_at: at,
            keel: "0.8.0".to_owned(),
            products: vec!["panel 0.8.0".to_owned()],
            file: "keel.tar.zst".to_owned(),
            size: 3 << 20,
            customer_data: false,
            secret_key: true,
            key: 1,
        }
    }

    fn left(instance: &str, why: Unreadable) -> UnreadCopy {
        UnreadCopy {
            instance: instance.parse().unwrap(),
            object: "v1/a/panel/b.age".to_owned(),
            why,
        }
    }

    const FIRST: &str = "01J8A0000000000000000000A1";
    const SECOND: &str = "01J8A0000000000000000000A2";

    #[tokio::test]
    async fn the_storage_is_read_without_a_database_and_refuses_in_words() {
        let runtime = Runtime::new()
            .module(&keel_system::auth::MODULE)
            .module(&keel_system::tasks::MODULE)
            .module(&keel_system::cron::MODULE)
            .module(&keel_system::notify::MODULE)
            .module(&keel_system::backup::MODULE);
        let (_, texts) = runtime.finder().unwrap();
        let known = KeelError::unavailable("backup.storage.error.slow");
        assert_eq!(
            worded(texts.as_ref(), &known),
            "The storage did not answer in time"
        );
        let own = KeelError::conflict("backup.found.error.unheard")
            .source(io::Error::other("words of its own"));
        assert_eq!(worded(texts.as_ref(), &own), "words of its own");
        assert!(matches!(
            Runtime::new().finder(),
            Err(BackupCliError::Fetch(FetchError::NoModule))
        ));
        if !io::stdin().is_terminal() {
            let error = typed(None, "--url", "address").unwrap_err().to_string();
            assert!(error.starts_with("--url is missing"), "{error}");
            let error = hidden(ACCESS_KEY, "access key").unwrap_err().to_string();
            assert!(
                error.starts_with("KEEL_STORAGE_ACCESS_KEY is not set"),
                "{error}"
            );
        }
    }

    #[test]
    fn the_newest_copy_is_taken_and_of_two_servers_none() {
        let one = |id: &str, at: &str| copy(id, FIRST, "one.example.com", at);
        let mut copies = vec![
            one("01J8B0000000000000000000B2", "2026-12-02T02:00:00Z"),
            one("01J8B0000000000000000000B1", "2026-12-01T02:00:00Z"),
        ];
        assert_eq!(chosen(&copies, &[], None).unwrap(), &copies[0]);
        assert_eq!(later(&copies, &copies[0]), None);
        copies[1].taken_at = "2026-12-03T02:00:00Z".parse().unwrap();
        assert_eq!(later(&copies, &copies[0]), Some(&copies[1]));

        copies.push(copy(
            "01J8B0000000000000000000B3",
            SECOND,
            "two.example.com",
            "2026-11-30T02:00:00Z",
        ));
        let error = chosen(&copies, &[], None).unwrap_err().to_string();
        for part in ["2 servers", "one.example.com", "two.example.com", SECOND] {
            assert!(error.contains(part), "{error}");
        }
        for server in ["two.example.com", SECOND] {
            assert_eq!(chosen(&copies, &[], Some(server)).unwrap(), &copies[2]);
        }
        assert!(matches!(
            chosen(&copies, &[], Some("three.example.com")),
            Err(FetchError::NoServer(_))
        ));
        assert!(matches!(chosen(&[], &[], None), Err(FetchError::Unread)));
    }

    #[test]
    fn the_newest_copy_is_taken_only_when_one_key_opens_them_all() {
        let one = |id: &str, at: &str| copy(id, FIRST, "one.example.com", at);
        let mut copies = [
            one("01J8B0000000000000000000B2", "2026-12-02T02:00:00Z"),
            one("01J8B0000000000000000000B1", "2026-12-01T02:00:00Z"),
        ];
        for copy in &mut copies {
            copy.keel = VERSION.to_owned();
        }
        let directory = tempfile::tempdir().unwrap();
        let taken = |copies: &[FoundCopy], unread: &[UnreadCopy], args: &FetchArgs| {
            planned(copies, unread, args, directory.path(), |_| None).map(|plan| plan.copy.id)
        };
        let bare = FetchArgs::default();
        let passed = [left(FIRST, Unreadable::Format)];
        assert_eq!(taken(&copies, &passed, &bare).unwrap(), copies[0].id);

        copies[1].key = 2;
        let error = taken(&copies, &[], &bare).unwrap_err().to_string();
        for part in ["different keys", "--id", "key 1", "key 2"] {
            assert!(error.contains(part), "{error}");
        }
        let named = FetchArgs {
            server: Some(FIRST.to_owned()),
            latest: true,
            ..FetchArgs::default()
        };
        assert!(matches!(
            taken(&copies, &[], &named),
            Err(FetchError::Choice { .. })
        ));

        for why in [Unreadable::Key, Unreadable::Password, Unreadable::Signature] {
            let unread = [left(FIRST, why)];
            let error = taken(&copies[..1], &unread, &bare).unwrap_err().to_string();
            assert!(error.contains(&format!("b.age: {why}")), "{error}");
            let by_id = FetchArgs {
                id: Some(copies[0].id),
                ..FetchArgs::default()
            };
            assert_eq!(taken(&copies[..1], &unread, &by_id).unwrap(), copies[0].id);
        }
    }

    #[test]
    fn a_server_whose_copies_cannot_be_read_is_a_server_too() {
        let mut copies = [copy(
            "01J8B0000000000000000000B2",
            FIRST,
            "one.example.com",
            "2026-12-02T02:00:00Z",
        )];
        copies[0].keel = VERSION.to_owned();
        let directory = tempfile::tempdir().unwrap();
        let taken = |why: Unreadable, server: Option<&str>| {
            let unread = [left(SECOND, why)];
            let args = FetchArgs {
                server: server.map(str::to_owned),
                ..FetchArgs::default()
            };
            planned(&copies, &unread, &args, directory.path(), |_| None).map(|plan| plan.copy.id)
        };
        for why in [Unreadable::Key, Unreadable::NotDescribed] {
            let error = taken(why, None).unwrap_err().to_string();
            for part in ["2 servers", "one.example.com", SECOND, "--server"] {
                assert!(error.contains(part), "{error}");
            }
            let named = taken(why, Some("one.example.com"));
            assert_eq!(named.unwrap(), copies[0].id);
        }
    }

    #[test]
    fn what_cannot_be_written_or_restored_is_refused_before_the_download() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut copies = [copy(
            FIRST,
            FIRST,
            "one.example.com",
            "2026-12-02T02:00:00Z",
        )];
        let plan = |copies: &[FoundCopy], args: &FetchArgs| {
            let phrase = |_| Some(Zeroizing::new("words".to_owned()));
            planned(copies, &[], args, root, phrase)
                .map(|plan| (plan.archive, plan.phrase.map(|(path, _)| path)))
        };
        let given = |out: &str, phrase: &str| FetchArgs {
            out: Some(root.join(out)),
            passphrase_file: Some(root.join(phrase)),
            ..FetchArgs::default()
        };

        copies[0].keel = "0.9999.0".to_owned();
        assert!(matches!(
            plan(&copies, &FetchArgs::default()),
            Err(FetchError::Unfit(BackupError::Incompatible { .. }))
        ));
        copies[0].keel = VERSION.to_owned();
        let archive = root.join(DIRECTORY).join("keel.tar.zst");
        let phrase = root.join(DIRECTORY).join("keel.tar.zst.passphrase");
        assert_eq!(
            plan(&copies, &FetchArgs::default()).unwrap(),
            (archive, Some(phrase))
        );

        assert!(matches!(
            plan(&copies, &given("a", "a")),
            Err(FetchError::Same)
        ));
        assert!(matches!(
            plan(&copies, &given("a", "none/b")),
            Err(FetchError::NoDirectory(_))
        ));
        fs::write(root.join("there"), "").unwrap();
        for args in [given("there", "b"), given("a", "there")] {
            assert!(matches!(plan(&copies, &args), Err(FetchError::Exists(_))));
        }
    }

    #[test]
    fn a_server_named_by_its_installation_is_looked_for_alone() {
        let mut args = FetchArgs {
            server: Some("one.example.com".to_owned()),
            ..FetchArgs::default()
        };
        assert_eq!(sought(&args), Sought::All);
        args.server = Some(SECOND.to_owned());
        assert_eq!(sought(&args), Sought::Server(SECOND.parse().unwrap()));
        args.id = Some(FIRST.parse().unwrap());
        assert_eq!(sought(&args), Sought::Copy(FIRST.parse().unwrap()));
    }

    #[tokio::test]
    async fn a_closed_terminal_stops_a_fetch() {
        let mut stopped = pin!(hung_up());
        tokio::select! {
            biased;
            () = &mut stopped => panic!("nobody has closed it yet"),
            () = ready(()) => {}
        }
        raise(Signal::SIGHUP).unwrap();
        timeout(Duration::from_secs(10), stopped).await.unwrap();
    }

    #[test]
    fn the_list_names_what_cannot_be_read_beside_the_copies() {
        let copies = [copy(
            "01J8B0000000000000000000B2",
            FIRST,
            "one.example.com",
            "2026-12-02T02:00:00Z",
        )];
        let unread = [left(FIRST, Unreadable::NotDescribed)];
        assert_eq!(
            listed(&copies, &unread, None).unwrap(),
            "TIME                     SERVER           KEEL   SIZE     CUSTOMER DATA  KEY    ID\n\
             2026-12-02 02:00:00 UTC  one.example.com  0.8.0  3.0 MiB  no             key 1  01J8B0000000000000000000B2\n\
             not readable: v1/a/panel/b.age: it has no description\n"
        );
    }

    #[test]
    fn the_commands_after_a_fetch_are_ready_to_be_run() {
        let copy = copy(FIRST, FIRST, "one.example.com", "2026-12-02T02:00:00Z");
        let mut next = Next {
            copy: &copy,
            archive: Path::new("/tmp/a b.tar.zst"),
            phrase: Some(Path::new("/tmp/phrase")),
            config: None,
            made: Some(Path::new("/tmp/new")),
            is_root: true,
        };
        let told = next.told();
        assert!(
            told.ends_with(
                "\n  systemctl stop keel.service\
                 \n  chown keel:keel /tmp/new '/tmp/a b.tar.zst' /tmp/phrase\
                 \n  runuser -u keel -- keel restore '/tmp/a b.tar.zst' --with-secret-key --passphrase-file /tmp/phrase\
                 \n  rm /tmp/phrase\
                 \n  systemctl start keel.service\n"
            ),
            "{told}"
        );
        assert!(told.contains("Turn the old server off"));
        next.phrase = None;
        assert!(next.told().contains("could not be opened"));
    }

    #[test]
    fn a_phrase_is_written_for_its_owner_alone_and_over_nothing() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("phrase");
        written(&path, "words").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, PRIVATE_FILE_MODE);
        let error = written(&path, "others").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), "words\n");
        assert!(matches!(free(&path), Err(FetchError::Exists(_))));
    }
}
