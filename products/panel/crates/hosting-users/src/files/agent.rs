use std::io;
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::bytes::Bytes;
use keel::sdk::chrono::{DateTime, Utc};
use keel::sdk::download::FILE_CHUNK;
use keel::sdk::futures::stream;
use keel::sdk::serde::de::DeserializeOwned;
use keel::sdk::tokio::fs::{self, File, OpenOptions};
use keel::sdk::tokio::io::{AsyncReadExt, AsyncWriteExt};
use keel::sdk::tokio::time::timeout;
use keel::types::copy::TooLarge;
use keel_host::api::{Dest, HostExecutor, Origin};

use crate::PRODUCT;
use crate::api::{NOT_A_DIRECTORY, Prepared, StarterPage};
use crate::config::HostingConfig;
use crate::user;

const OP_LIST: &str = "host.home.list";
const OP_MKDIR: &str = "host.home.mkdir";
const OP_RENAME: &str = "host.home.rename";
const OP_REMOVE: &str = "host.home.remove";
const OP_CHMOD: &str = "host.home.chmod";
const OP_READ: &str = "host.home.read";
const OP_WRITE: &str = "host.home.write";
const TRANSFER_ROOT: &str = "transfer";
const STAGED_PREFIX: &str = "keel-panel-";
pub(super) const DOWNLOADED: &str = "download";
pub(super) const UPLOADED: &str = "upload";
pub(super) const PAGE: &str = "page";
const STAGED_MODE: u32 = 0o600;
const PAGE_WAIT: Duration = Duration::from_secs(10);
const OCTET_STREAM: &str = "application/octet-stream";
const OUTSIDE: &str = "hosting.file.error.outside";
const MISSING: &str = "hosting.file.error.missing";
const EXISTS: &str = "hosting.file.error.exists";
const FAILED: &str = "hosting.file.error.failed";
const TOO_LARGE: &str = "hosting.file.error.too_large";
const TRANSFER: &str = "hosting.file.error.transfer";
const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename = "HostingFileKind")]
enum FileKind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingFileEntry",
    rename_all = "camelCase"
)]
struct FileEntry {
    name: String,
    kind: FileKind,
    size: u64,
    mode: String,
    modified: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel::sdk::schemars",
    rename = "HostingFileListing",
    rename_all = "camelCase"
)]
pub(crate) struct Listing {
    entries: Vec<FileEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Listed {
    entries: Vec<ListedEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct ListedEntry {
    name: String,
    kind: FileKind,
    size: u64,
    mode: String,
    modified: i64,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Nothing {}

pub(crate) struct Home {
    host: Arc<dyn HostExecutor>,
    origin: Origin,
    user: String,
}

impl Home {
    pub(crate) fn of<P>(call: &Call<P>, row: &user::Model) -> Result<Self> {
        Ok(Self::new(
            call.require::<dyn HostExecutor>()?,
            Origin::new(PRODUCT, call.principal(), call.request_id()),
            &row.name,
        ))
    }

    pub(crate) fn new(host: Arc<dyn HostExecutor>, origin: Origin, user: &str) -> Self {
        Self {
            host,
            origin,
            user: user.to_owned(),
        }
    }

    async fn op<R: DeserializeOwned>(
        &self,
        name: &str,
        args: Value,
        field: Blame<'_>,
    ) -> Result<R> {
        self.host
            .on(self.origin.clone())
            .op(name, &args)
            .await
            .map_err(|error| field.remap(error))
    }

    async fn copy(&self, name: &str, args: Value, path: &str) -> Result<()> {
        self.host
            .on(self.origin.clone())
            .long_op::<_, Value>(name, &args)
            .await
            .map(drop)
            .map_err(|error| Blame::path(path).remap(error))
    }

    pub(crate) async fn list(&self, path: &str) -> Result<Listing> {
        let listed: Listed = self
            .op(
                OP_LIST,
                json!({ "user": self.user, "path": path }),
                Blame::path(path),
            )
            .await?;
        Ok(Listing {
            entries: listed
                .entries
                .into_iter()
                .map(|entry| FileEntry {
                    name: entry.name,
                    kind: entry.kind,
                    size: entry.size,
                    mode: entry.mode,
                    modified: DateTime::from_timestamp(entry.modified, 0),
                })
                .collect(),
            truncated: listed.truncated,
        })
    }

    pub(crate) async fn mkdir(&self, path: &str) -> Result<()> {
        let _: Nothing = self
            .op(
                OP_MKDIR,
                json!({ "user": self.user, "path": path }),
                Blame::path(path),
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn prepare(
        &self,
        config: &HostingConfig,
        path: &str,
        page: &StarterPage,
    ) -> Result<Prepared> {
        let mut found = None;
        for level in levels(path)? {
            match self.mkdir(level).await {
                Ok(()) => found = None,
                Err(error) if error.key() == EXISTS => found = Some(level),
                Err(error) => {
                    if let Some(parent) = found {
                        self.directory(parent).await?;
                    }
                    return Err(error);
                }
            }
        }
        if let Some(last) = found {
            self.directory(last).await?;
            return Ok(Prepared::Found);
        }
        if let Err(error) = self.place(config, path, page).await {
            tracing::warn!(
                user = self.user,
                path,
                error = error.key(),
                params = ?error.params(),
                "the first page could not be written into a new directory; the directory stays without it"
            );
        }
        Ok(Prepared::Made)
    }

    async fn directory(&self, path: &str) -> Result<()> {
        match self.list(path).await {
            Ok(_) => Ok(()),
            Err(error) if matches!(error.key(), OUTSIDE | MISSING | FAILED) => {
                Err(KeelError::conflict(NOT_A_DIRECTORY).param("path", path))
            }
            Err(error) => Err(error),
        }
    }

    async fn place(&self, config: &HostingConfig, dir: &str, page: &StarterPage) -> Result<()> {
        let listing = self.list(dir).await?;
        if listing.entries.iter().any(|entry| entry.name == page.name) {
            return Ok(());
        }
        let staged = staged_name(PAGE);
        stage(config, &staged, &page.content).await?;
        let path = format!("{dir}/{}", page.name);
        let args = self.to_write(&path, &staged);
        let writing = self.op::<Value>(OP_WRITE, args, Blame::path(&path));
        let written = timeout(PAGE_WAIT, writing).await;
        discard(&config.transfer_path(&staged)).await;
        written
            .unwrap_or_else(|_| {
                let detail = format!("the page was not written within {PAGE_WAIT:?}");
                Err(KeelError::unavailable("host.error.timeout").param("detail", detail))
            })
            .map(drop)
    }

    fn to_write(&self, path: &str, staged: &str) -> Value {
        let source = Dest::new(TRANSFER_ROOT, staged);
        json!({ "user": self.user, "path": path, "source": source })
    }

    pub(crate) async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let _: Nothing = self
            .op(
                OP_RENAME,
                json!({ "user": self.user, "from": from, "to": to }),
                Blame::rename(from, to),
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn remove(&self, path: &str) -> Result<()> {
        let _: Nothing = self
            .op(
                OP_REMOVE,
                json!({ "user": self.user, "path": path }),
                Blame::path(path),
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn chmod(&self, path: &str, mode: &str) -> Result<()> {
        let _: Nothing = self
            .op(
                OP_CHMOD,
                json!({ "user": self.user, "path": path, "mode": mode }),
                Blame::path(path),
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn write(
        &self,
        config: &HostingConfig,
        path: &str,
        staged: &str,
    ) -> Result<()> {
        let written = self.copy(OP_WRITE, self.to_write(path, staged), path).await;
        discard(&config.transfer_path(staged)).await;
        written
    }

    pub(crate) async fn download(&self, config: &HostingConfig, path: &str) -> Result<Download> {
        let staged = staged_name(DOWNLOADED);
        let dest = Dest::new(TRANSFER_ROOT, &staged);
        let args = json!({ "user": self.user, "path": path, "dest": dest });
        let local = config.transfer_path(&staged);
        let file = match self.copy(OP_READ, args, path).await {
            Ok(()) => File::open(&local)
                .await
                .map_err(|error| transfer_error(&local, error)),
            Err(error) => Err(error),
        };
        discard(&local).await;
        Ok(Download::new(filename(path), OCTET_STREAM, body(file?)))
    }
}

fn levels(path: &str) -> Result<Vec<&str>> {
    if path.split('/').any(|name| matches!(name, "" | "." | "..")) {
        return Err(KeelError::forbidden(OUTSIDE).param("path", path));
    }
    Ok(path
        .match_indices('/')
        .map(|(end, _)| &path[..end])
        .chain([path])
        .collect())
}

pub(crate) fn staged_name(kind: &str) -> String {
    format!("{STAGED_PREFIX}{kind}-{}", Id::generate())
}

pub(super) fn staged_kind(name: &str) -> Option<&str> {
    let (kind, id) = name.strip_prefix(STAGED_PREFIX)?.rsplit_once('-')?;
    id.parse::<Id>().ok().map(|_| kind)
}

pub(crate) async fn stage(config: &HostingConfig, name: &str, bytes: &[u8]) -> Result<()> {
    let path = config.transfer_path(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(STAGED_MODE)
        .open(&path)
        .await
        .map_err(|error| transfer_error(&path, error))?;
    let written = async {
        file.write_all(bytes).await?;
        file.sync_all().await
    }
    .await;
    if let Err(error) = written {
        discard(&path).await;
        return Err(transfer_error(&path, error));
    }
    Ok(())
}

pub(crate) async fn unstage(config: &HostingConfig, name: &str) {
    discard(&config.transfer_path(name)).await;
}

async fn discard(path: &Path) {
    if let Err(error) = fs::remove_file(path).await
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(
            file = %path.display(),
            error = %error,
            "a staged file could not be removed from the transfer directory; it is tried again later"
        );
    }
}

fn transfer_error(path: &Path, error: io::Error) -> KeelError {
    KeelError::internal(TRANSFER)
        .param("path", path.display().to_string())
        .source(error)
}

fn filename(path: &str) -> String {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("download")
        .to_owned()
}

fn body(file: File) -> impl keel::sdk::futures::Stream<Item = io::Result<Bytes>> + Send + 'static {
    stream::try_unfold(file, |mut file| async move {
        let mut chunk = vec![0; FILE_CHUNK];
        let read = file.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        chunk.truncate(read);
        Ok(Some((Bytes::from(chunk), file)))
    })
}

#[derive(Clone, Copy)]
struct Blame<'a> {
    path: &'a str,
    taken: &'a str,
}

impl<'a> Blame<'a> {
    fn path(path: &'a str) -> Self {
        Self { path, taken: path }
    }

    fn rename(from: &'a str, to: &'a str) -> Self {
        Self {
            path: from,
            taken: to,
        }
    }

    fn remap(self, error: KeelError) -> KeelError {
        match error.key() {
            "host.error.policy" => KeelError::forbidden(OUTSIDE).param("path", self.path),
            "host.error.not_found" => KeelError::not_found(MISSING).param("path", self.path),
            "host.error.exists" => KeelError::conflict(EXISTS).param("path", self.taken),
            "host.error.args" | "host.error.io" => KeelError::validation(FAILED)
                .param("path", self.path)
                .param("detail", detail(&error)),
            "host.error.no_space" => match detail(&error).parse() {
                Ok(TooLarge { size, limit }) => KeelError::validation(TOO_LARGE)
                    .param("path", self.path)
                    .param("size", size.div_ceil(MIB))
                    .param("limit", limit / MIB),
                Err(_) => error,
            },
            _ => error,
        }
    }
}

fn detail(error: &KeelError) -> &str {
    error
        .params()
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use keel::sdk::tokio;

    use super::*;

    #[test]
    fn the_agent_errors_become_file_errors_naming_the_path_that_caused_them() {
        let outside = Blame::path("../x").remap(
            KeelError::forbidden("host.error.policy").param("detail", "../x leaves the home"),
        );
        assert_eq!((outside.key(), outside.status()), (OUTSIDE, 403));
        assert_eq!(outside.params()["path"], "../x");
        let taken = Blame::rename("a", "b").remap(KeelError::internal("host.error.exists"));
        assert_eq!((taken.key(), taken.status()), (EXISTS, 409));
        assert_eq!(taken.params()["path"], "b");
        let missing = Blame::rename("a", "b").remap(KeelError::not_found("host.error.not_found"));
        assert_eq!((missing.key(), missing.status()), (MISSING, 404));
        assert_eq!(missing.params()["path"], "a");
        let denied = Blame::path("x")
            .remap(KeelError::internal("host.error.io").param("detail", "Permission denied"));
        assert_eq!((denied.key(), denied.status()), (FAILED, 422));
        assert_eq!(denied.params()["detail"], "Permission denied");
        let no_space =
            |detail: &str| KeelError::unavailable("host.error.no_space").param("detail", detail);
        let told = TooLarge {
            size: 2 * MIB + 1,
            limit: 2 * MIB - 1,
        };
        let large = Blame::path("x").remap(no_space(&told.to_string()));
        assert_eq!((large.key(), large.status()), (TOO_LARGE, 422));
        assert_eq!(large.params()["path"], "x");
        assert_eq!(
            (&large.params()["size"], &large.params()["limit"]),
            (&json!(3), &json!(1))
        );
        let full = Blame::path("x").remap(no_space("the volume is full"));
        assert_eq!(full.key(), "host.error.no_space");
        let other = Blame::path("x").remap(KeelError::unavailable("host.error.unreachable"));
        assert_eq!(other.key(), "host.error.unreachable");
    }

    #[test]
    fn the_levels_of_a_path_go_from_the_home_down_and_never_leave_it() {
        assert_eq!(levels("a").unwrap(), ["a"]);
        assert_eq!(levels("a/b.c/d").unwrap(), ["a", "a/b.c", "a/b.c/d"]);
        for bad in ["", "/a", "a/", "a//b", ".", "a/../b", ".."] {
            assert_eq!(levels(bad).unwrap_err().key(), OUTSIDE, "{bad}");
        }
    }

    #[test]
    fn a_download_is_named_after_the_last_part_of_its_path() {
        assert_eq!(filename("site/index.html"), "index.html");
        assert_eq!(filename("site/logs/"), "logs");
        assert_eq!(filename(""), "download");
        assert!(staged_name(UPLOADED).starts_with("keel-panel-upload-"));
    }

    struct Agent {
        transfer: PathBuf,
    }

    #[async_trait]
    impl HostExecutor for Agent {
        async fn execute(&self, _origin: &Origin, op: &str, _args: Value) -> Result<Value> {
            panic!("{op} is given up before its copy ends");
        }

        async fn execute_long(&self, _origin: &Origin, op: &str, args: Value) -> Result<Value> {
            if op == OP_READ {
                let staged = args["dest"]["name"].as_str().unwrap();
                std::fs::write(self.transfer.join(staged), "hello").unwrap();
            }
            Err(KeelError::unavailable("host.error.unreachable"))
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_copy_is_waited_for_to_its_end_and_leaves_nothing_staged_when_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let config = HostingConfig {
            transfer_dir: dir.path().display().to_string(),
        };
        let agent = Agent {
            transfer: dir.path().to_owned(),
        };
        let origin = Origin::installation(PRODUCT, "r");
        let home = Home::new(Arc::new(agent), origin, "hp_a");
        let failed = home.download(&config, "big").await.err().unwrap();
        assert_eq!(failed.key(), "host.error.unreachable");
        let staged = staged_name(UPLOADED);
        stage(&config, &staged, b"hello").await.unwrap();
        home.write(&config, "big", &staged).await.unwrap_err();
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    struct Busy;

    #[async_trait]
    impl HostExecutor for Busy {
        async fn execute(&self, _origin: &Origin, op: &str, _args: Value) -> Result<Value> {
            match op {
                OP_MKDIR => Ok(json!({})),
                OP_LIST => Ok(json!({ "entries": [], "truncated": false })),
                _ => std::future::pending().await,
            }
        }

        async fn execute_long(&self, _origin: &Origin, op: &str, _args: Value) -> Result<Value> {
            panic!("{op} of a page is waited for as long as a copy");
        }
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn a_page_that_has_to_wait_is_given_up_soon_and_leaves_nothing_staged() {
        let dir = tempfile::tempdir().unwrap();
        let config = HostingConfig {
            transfer_dir: dir.path().display().to_string(),
        };
        let home = Home::new(Arc::new(Busy), Origin::installation(PRODUCT, "r"), "hp_a");
        let page = StarterPage {
            name: "index.html",
            content: b"hello".to_vec(),
        };
        let started = tokio::time::Instant::now();
        let prepared = home.prepare(&config, "site", &page).await.unwrap();
        assert!(matches!(prepared, Prepared::Made));
        assert!(started.elapsed() < 2 * PAGE_WAIT, "{:?}", started.elapsed());
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }
}
