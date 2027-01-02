use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::chrono::Utc;
use keel::sdk::serde_json;
use nix::unistd::{Uid, User};
use tar::{Archive, Builder, Entry, EntryType};

use crate::room::{self, ROOM, Room, Sparing};
use crate::seal::{self, Hashing, Seal, Timed};
use crate::tree::{self, Aside, Links, Placement};

pub(crate) const PACK: &str = "hosting.backup.pack";
pub(crate) const UNPACK: &str = "hosting.backup.unpack";
pub(crate) const VOUCH: &str = "hosting.backup.vouch";
const NO_ROOT: &str = "hosting.backup.error.no_root";
const STRANGERS: &str = "hosting.backup.error.strangers";
pub(crate) const UNFIT: [&str; 2] = [NO_ROOT, STRANGERS];

const CLASS: &str = "backup";
const ARCHIVES: &str = "archives";
const HOMES: &str = "homes";
const MAILDIRS: &str = "maildirs";
const DUMPS: &str = "dumps";
const TRANSFER: &str = "transfer";
const PURPOSE: &str = "keel archive v1";
const FILES_DIR: &str = "files";
const DATABASES_DIR: &str = "databases";
const POSTGRES_DIR: &str = "postgresql";
const MAIL_DIR: &str = "mail";
const MANIFEST: &str = "manifest.json";
const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const NAMES_LIMIT: u64 = 64 * 1024;
const DUMP_SUFFIX: &str = ".sql";
const POSTGRES_SUFFIX: &str = ".dump";
const LEVEL: i32 = 3;
const DOCUMENT_MODE: u32 = 0o755;
const MAILDIR_MODE: u32 = 0o700;
const NAME_MAX: usize = 255;
const SET_ASIDE_SHOWN: usize = 20;
const DETAIL_MAX: usize = 4 * 1024;
const DETAIL_HEAD_MAX: usize = 512;
const REASON_MAX: usize = 2 * 1024;
const CUT: &str = " ... ";
const ERROR_POLICY: &str = "host.error.policy";
const ERROR_ARGS: &str = "host.error.args";
const ERROR_IO: &str = "host.error.io";
const ERROR_NOT_FOUND: &str = "host.error.not_found";
const ERROR_TIMEOUT: &str = "host.error.timeout";
const ERROR_NO_SPACE: &str = "host.error.no_space";
const LIMIT: &str = "mariadb-dump";
const ANSWER_LIMIT: Duration = Duration::from_secs(24 * 60 * 60 + 30 * 60);
const UNPACK_TIMES: u32 = 4;
const UNPACK_MAX: Duration = Duration::from_secs(24 * 60 * 60);
const LIMITS: Limits = Limits {
    room: ROOM,
    names: NAMES_LIMIT,
    entries: 5_000_000,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct DatabaseDump {
    pub(crate) database: String,
    pub(crate) dump: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct PostgresDump {
    pub(crate) database: String,
    pub(crate) dump: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct PostgresCopy {
    pub(crate) database: String,
    pub(crate) size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct MailboxDir {
    pub(crate) address: String,
    pub(crate) maildir: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct SiteArchive {
    pub(crate) archive: String,
    pub(crate) domain: String,
    pub(crate) home: String,
    pub(crate) root: String,
    #[serde(default)]
    pub(crate) databases: Vec<DatabaseDump>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) postgres: Vec<PostgresDump>,
    #[serde(default)]
    pub(crate) mailboxes: Vec<MailboxDir>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outside: Option<Outside>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) inner_roots: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Outside {
    pub(crate) digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tag: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Vouch {
    pub(crate) archive: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Vouched {
    pub(crate) digest: String,
    pub(crate) bytes: u64,
    pub(crate) tag: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Contents {
    pub(crate) bytes: u64,
    pub(crate) files: u64,
    pub(crate) databases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) postgres: Vec<PostgresCopy>,
    pub(crate) mailboxes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) left_out: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) left_out_first: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) foreign: bool,
    #[serde(default, skip_serializing_if = "SetAside::is_empty")]
    pub(crate) set_aside: SetAside,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct SetAside {
    count: u64,
    first: Vec<String>,
}

impl SetAside {
    fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn add(&mut self, path: &Path) {
        self.count += 1;
        if self.first.len() < SET_ASIDE_SHOWN {
            let path = tree::whole(path);
            tracing::warn!(
                path,
                "a directory was in the way of a file or a link of a backup and is moved aside"
            );
            self.first.push(path);
        }
    }

    pub(crate) fn told(&self) -> Option<String> {
        self.told_within(usize::MAX)
    }

    fn told_within(&self, most: usize) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let told = (1..=self.first.len())
            .rev()
            .map(|shown| self.naming(shown))
            .find(|told| told.len() <= most)
            .unwrap_or_else(|| self.naming(0));
        Some(told)
    }

    fn naming(&self, shown: usize) -> String {
        let count = self.count;
        let kept = format!(
            "directories that were in the way of files or links of the backup: {count}, kept with what is in them"
        );
        let more = count.saturating_sub(shown as u64);
        let first = self.first[..shown].join(", ");
        match (shown, more) {
            (0, _) => format!("{kept} beside their places"),
            (_, 0) => format!("{kept} as {first}"),
            _ => format!("{kept} as {first} and {more} more"),
        }
    }
}

#[derive(Serialize)]
#[serde(crate = "keel::sdk::serde")]
struct Manifest<'a> {
    domain: &'a str,
    databases: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    postgres: Vec<PostgresCopy>,
    mailboxes: Vec<&'a str>,
}

#[derive(Deserialize)]
#[serde(crate = "keel::sdk::serde")]
struct Described {
    #[serde(default)]
    postgres: Vec<PostgresCopy>,
}

#[derive(Debug, thiserror::Error)]
enum Unfit {
    #[error("the home of the site has no document root {0}")]
    Unrooted(String),
    #[error(
        "no file of the site belongs to the owner of its home, and {0} of another owner stay out"
    )]
    Strangers(u64),
}

impl Unfit {
    const fn key(&self) -> &'static str {
        match self {
            Self::Unrooted(_) => NO_ROOT,
            Self::Strangers(_) => STRANGERS,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{text}")]
struct Told {
    text: String,
    source: io::Error,
}

struct Claim {
    digest: [u8; 32],
    tag: Option<[u8; 32]>,
}

#[derive(Clone, Copy)]
struct Limits {
    room: Room,
    names: u64,
    entries: u64,
}

impl Limits {
    fn of_own(self) -> Self {
        Self {
            names: u64::MAX,
            entries: u64::MAX,
            ..self
        }
    }
}

struct Rationed<'l, R> {
    inner: R,
    left: &'l Cell<u64>,
}

impl<R: Read> Read for Rationed<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.left.get();
        if left == 0 {
            return Err(io::Error::other(format!(
                "the names and headers before an entry of the archive are longer than {NAMES_LIMIT} bytes"
            )));
        }
        let most = usize::try_from(left).map_or(buf.len(), |left| buf.len().min(left));
        let read = self.inner.read(&mut buf[..most])?;
        self.left.set(left - read as u64);
        Ok(read)
    }
}

struct Taking<'r> {
    root: OwnedFd,
    site: &'r Path,
    day: String,
    placement: Placement,
    dumps: BTreeMap<&'r str, &'r Path>,
    postgres: BTreeMap<&'r str, &'r Path>,
    maildirs: BTreeMap<&'r str, &'r Path>,
    inner_roots: &'r [PathBuf],
    sizes: BTreeMap<String, u64>,
    opened: BTreeMap<String, (OwnedFd, Placement)>,
    room: Room,
    contents: Contents,
}

struct Resolved {
    archive: PathBuf,
    home: PathBuf,
    root: PathBuf,
    dumps: Vec<(String, PathBuf)>,
    postgres: Vec<(String, PathBuf)>,
    maildirs: Vec<(String, PathBuf)>,
    inner_roots: Vec<PathBuf>,
    owner: u32,
    deadline: Instant,
}

pub(crate) fn pack_op() -> AgentOp {
    AgentOp::in_home::<SiteArchive, Contents>(PACK, home, pack)
        .answers_within(ANSWER_LIMIT)
        .policy(CLASS)
}

pub(crate) fn unpack_op() -> AgentOp {
    AgentOp::in_home::<SiteArchive, Contents>(UNPACK, home_and_maildirs, unpack)
        .answers_within(ANSWER_LIMIT)
        .policy(CLASS)
}

pub(crate) fn vouch_op() -> AgentOp {
    AgentOp::new::<Vouch, Vouched>(VOUCH, vouch).policy(CLASS)
}

fn home(args: &SiteArchive) -> AgentHome {
    AgentHome::new(HOMES, &args.home)
}

fn home_and_maildirs(args: &SiteArchive) -> AgentHome {
    args.mailboxes.iter().fold(home(args), |home, mailbox| {
        home.and(MAILDIRS, &mailbox.maildir)
    })
}

fn pack(scope: &dyn AgentScope, args: SiteArchive) -> Result<Contents, AgentOpError> {
    pack_within(scope, args, ROOM, tree::owner)
}

fn pack_within(
    scope: &dyn AgentScope,
    args: SiteArchive,
    room: Room,
    owner_of: impl Fn(&OwnedFd) -> io::Result<u32>,
) -> Result<Contents, AgentOpError> {
    if args.outside.is_some() {
        return Err(AgentOpError::new(
            ERROR_ARGS,
            "outside goes with an archive to unpack, and a pack makes a new one",
        ));
    }
    let resolved = resolve(scope, &args, scope.timeout(LIMIT))?;
    let copies = copies(&args.postgres)?;
    let temporary = resolved
        .archive
        .with_file_name(format!(".{}.tmp", args.archive));
    discard(&temporary).map_err(|error| failed(&temporary, &error))?;
    let file = tree::create_file(&temporary, resolved.owner)
        .map_err(|error| failed(&temporary, &error))?;
    let written =
        write(&file, &args, copies, &resolved, room, owner_of).and_then(|(contents, digest)| {
            seal::record(&resolved.archive, &digest)?;
            std::fs::rename(&temporary, &resolved.archive)?;
            Ok(contents)
        });
    match written {
        Ok(mut contents) => {
            contents.bytes = std::fs::symlink_metadata(&resolved.archive)
                .map_err(|error| failed(&resolved.archive, &error))?
                .len();
            Ok(contents)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            let _ = seal::remove(&resolved.archive);
            Err(failed(&resolved.archive, &error))
        }
    }
}

fn copies(dumps: &[PostgresDump]) -> Result<Vec<PostgresCopy>, AgentOpError> {
    dumps
        .iter()
        .map(|dump| {
            let size = dump.size.ok_or_else(|| {
                AgentOpError::new(
                    ERROR_ARGS,
                    format!("the size of the database {} is not stated", dump.database),
                )
            })?;
            Ok(PostgresCopy {
                database: dump.database.clone(),
                size,
            })
        })
        .collect()
}

fn write(
    file: &File,
    args: &SiteArchive,
    copies: Vec<PostgresCopy>,
    resolved: &Resolved,
    room: Room,
    owner_of: impl Fn(&OwnedFd) -> io::Result<u32>,
) -> io::Result<(Contents, String)> {
    let sparing = Sparing::new(file, room, || room::free(file));
    let mut builder = Builder::new(Timed::new(
        zstd::Encoder::new(Hashing::new(sparing), LEVEL)?,
        resolved.deadline,
    ));
    let manifest = Manifest {
        domain: &args.domain,
        databases: named(&resolved.dumps),
        postgres: copies,
        mailboxes: named(&resolved.maildirs),
    };
    let described = serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?;
    tree::append_bytes(&mut builder, Path::new(MANIFEST), &described, 0)?;
    let home = tree::open_dir(&resolved.home)?;
    let root = tree::descend(&home, &resolved.root, None)?
        .ok_or_else(|| io::Error::other(Unfit::Unrooted(args.root.clone())))?;
    let files = tree::pack(
        &mut builder,
        &root,
        Path::new(FILES_DIR),
        owner_of(&home)?,
        Links::Kept,
    )?;
    if files.files == 0 && files.left_out > 0 {
        return Err(io::Error::other(Unfit::Strangers(files.left_out)));
    }
    let mut left_out = files.left_out;
    let mut left_out_first = files.left_out_first();
    let databases = append_dumps(&mut builder, DATABASES_DIR, DUMP_SUFFIX, &resolved.dumps)?;
    append_dumps(
        &mut builder,
        POSTGRES_DIR,
        POSTGRES_SUFFIX,
        &resolved.postgres,
    )?;
    let mut mailboxes = Vec::new();
    for (address, path) in &resolved.maildirs {
        let (parent, name) = split(path)?;
        let parent = tree::open_dir(parent)?;
        let Some(maildir) = tree::descend(&parent, Path::new(name), None)? else {
            continue;
        };
        let mail = tree::pack(
            &mut builder,
            &maildir,
            &Path::new(MAIL_DIR).join(address),
            owner_of(&parent)?,
            Links::LeftOut,
        )?;
        left_out += mail.left_out;
        left_out_first = left_out_first.or_else(|| mail.left_out_first());
        mailboxes.push(address.clone());
    }
    let (_, digest) = builder.into_inner()?.into_inner().finish()?.finish();
    file.sync_all()?;
    Ok((
        Contents {
            bytes: 0,
            files: files.entries,
            databases,
            postgres: manifest.postgres,
            mailboxes,
            left_out: Some(left_out),
            left_out_first,
            foreign: false,
            set_aside: SetAside::default(),
        },
        digest,
    ))
}

fn named(paths: &[(String, PathBuf)]) -> Vec<&str> {
    paths.iter().map(|(name, _)| name.as_str()).collect()
}

fn append_dumps<W: io::Write>(
    builder: &mut Builder<W>,
    dir: &str,
    suffix: &str,
    dumps: &[(String, PathBuf)],
) -> io::Result<Vec<String>> {
    let mut packed = Vec::with_capacity(dumps.len());
    for (name, path) in dumps {
        let entry = Path::new(dir).join(format!("{name}{suffix}"));
        let sealed = seal::expected(path)?;
        let digest = tree::append_file(builder, &entry, tree::open_file(path)?)?;
        sealed.confirm(path, &digest)?;
        packed.push(name.clone());
    }
    Ok(packed)
}

fn vouch(scope: &dyn AgentScope, args: Vouch) -> Result<Vouched, AgentOpError> {
    let archive = scope.resolve(root(scope, ARCHIVES)?, &args.archive)?;
    let bytes = std::fs::symlink_metadata(&archive)
        .map_err(|error| unopened(&archive, &args.archive, &error))?
        .len();
    let digest = seal::expected(&archive)
        .and_then(|sealed| sealed.digest(&archive))
        .map_err(|error| failed(&archive, &error))?;
    let tag = scope.authenticate(PURPOSE, &digest)?;
    Ok(Vouched {
        digest: seal::encoded(&digest),
        bytes,
        tag: seal::encoded(&tag),
    })
}

fn unpack(scope: &dyn AgentScope, args: SiteArchive) -> Result<Contents, AgentOpError> {
    unpack_within(scope, args, LIMITS)
}

fn unpack_within(
    scope: &dyn AgentScope,
    args: SiteArchive,
    limits: Limits,
) -> Result<Contents, AgentOpError> {
    let room = limits.room;
    let claim = args.outside.as_ref().map(claimed).transpose()?;
    let resolved = resolve(scope, &args, time_to_unpack(scope.timeout(LIMIT)))?;
    let (archive, is_foreign) = match &claim {
        Some(claim) => (returned(scope, &args.archive)?, !is_own(scope, claim)?),
        None => (resolved.archive.clone(), false),
    };
    let file =
        tree::open_file(&archive).map_err(|error| unopened(&archive, &args.archive, &error))?;
    let scratch = resolved
        .archive
        .with_file_name(format!(".{}.restore", args.archive));
    let copy = match &claim {
        Some(claim) => bounded(file).and_then(|file| {
            let sealed = Seal::of(&claim.digest);
            verified(file, &archive, &sealed, &scratch, resolved.deadline, room)
        }),
        None => seal::expected(&archive).and_then(|sealed| {
            verified(file, &archive, &sealed, &scratch, resolved.deadline, room)
        }),
    }
    .map_err(|error| failed(&archive, &error))?;
    read(copy, &resolved, limits, is_foreign).map_err(|error| failed(&archive, &error))
}

fn time_to_unpack(time_to_pack: Duration) -> Duration {
    time_to_pack.saturating_mul(UNPACK_TIMES).min(UNPACK_MAX)
}

fn claimed(outside: &Outside) -> Result<Claim, AgentOpError> {
    let decoded = |field: &str, text: &str| {
        seal::decoded(text).ok_or_else(|| {
            AgentOpError::new(
                ERROR_ARGS,
                format!("the {field} of outside is not 64 lowercase hexadecimal digits"),
            )
        })
    };
    Ok(Claim {
        digest: decoded("digest", &outside.digest)?,
        tag: outside
            .tag
            .as_deref()
            .map(|tag| decoded("tag", tag))
            .transpose()?,
    })
}

fn returned(scope: &dyn AgentScope, name: &str) -> Result<PathBuf, AgentOpError> {
    let transfer = match scope.policy().get(TRANSFER) {
        Some(_) => root(scope, TRANSFER)?,
        None => TRANSFER,
    };
    scope.resolve(transfer, name)
}

fn is_own(scope: &dyn AgentScope, claim: &Claim) -> Result<bool, AgentOpError> {
    match &claim.tag {
        Some(tag) => scope.is_authentic(PURPOSE, &claim.digest, tag),
        None => Ok(false),
    }
}

fn bounded(file: File) -> io::Result<io::Take<File>> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(seal::refusal(
            "the archive is not a regular file".to_owned(),
        ));
    }
    Ok(file.take(meta.len()))
}

fn verified(
    file: impl Read,
    archive: &Path,
    sealed: &Seal,
    scratch: &Path,
    deadline: Instant,
    room: Room,
) -> io::Result<File> {
    discard(scratch)?;
    let mut copy = tree::scratch(scratch)?;
    let mut reading = Hashing::new(Timed::new(file, deadline));
    let mut sparing = Sparing::new(&copy, room, || room::free(&copy));
    io::copy(&mut reading, &mut sparing)?;
    sealed.confirm(archive, &reading.finish().1)?;
    copy.seek(SeekFrom::Start(0))?;
    Ok(copy)
}

fn read(file: File, resolved: &Resolved, limits: Limits, is_foreign: bool) -> io::Result<Contents> {
    let limits = if is_foreign { limits } else { limits.of_own() };
    let home = tree::open_dir(&resolved.home)?;
    let placement = Placement::of_account(&home, DOCUMENT_MODE, primary_group)?;
    let root = tree::descend(&home, &resolved.root, Some(placement))
        .map_err(|error| told(&resolved.root, error))?
        .ok_or_else(|| io::Error::other("the document root could not be created"))?;
    let mut taking = Taking {
        root,
        site: &resolved.root,
        day: Utc::now().format("%Y-%m-%d").to_string(),
        placement,
        dumps: by_name(&resolved.dumps),
        postgres: by_name(&resolved.postgres),
        maildirs: by_name(&resolved.maildirs),
        inner_roots: &resolved.inner_roots,
        sizes: BTreeMap::new(),
        opened: BTreeMap::new(),
        room: limits.room,
        contents: Contents {
            bytes: 0,
            files: 0,
            databases: Vec::new(),
            postgres: Vec::new(),
            mailboxes: Vec::new(),
            left_out: None,
            left_out_first: None,
            foreign: is_foreign,
            set_aside: SetAside::default(),
        },
    };
    match taking.take_all(file, resolved.deadline, limits) {
        Ok(()) => Ok(taking.contents),
        Err(error) => Err(with_set_aside(error, &taking.contents.set_aside)),
    }
}

fn with_set_aside(error: io::Error, set_aside: &SetAside) -> io::Error {
    let reason = without_middle(error.to_string(), REASON_MAX);
    let left = DETAIL_MAX - DETAIL_HEAD_MAX - "; ".len() - reason.len();
    match set_aside.told_within(left) {
        Some(kept) => io::Error::new(
            error.kind(),
            Told {
                text: format!("{reason}; {kept}"),
                source: error,
            },
        ),
        None => error,
    }
}

fn without_middle(text: String, most: usize) -> String {
    if text.len() <= most {
        return text;
    }
    let half = (most - CUT.len()) / 2;
    let head = &text[..text.floor_char_boundary(half)];
    let tail = &text[text.ceil_char_boundary(text.len() - half)..];
    format!("{head}{CUT}{tail}")
}

impl Taking<'_> {
    fn take_all(&mut self, file: File, deadline: Instant, limits: Limits) -> io::Result<()> {
        let left = Cell::new(u64::MAX);
        let mut archive = Archive::new(Rationed {
            inner: Timed::new(zstd::Decoder::new(file)?, deadline),
            left: &left,
        });
        let mut entries = archive.entries()?;
        let mut taken = 0;
        loop {
            left.set(limits.names);
            let Some(entry) = entries.next() else {
                return Ok(());
            };
            let mut entry = entry?;
            left.set(u64::MAX);
            if taken == limits.entries {
                return Err(io::Error::other(format!(
                    "the archive holds more than {taken} entries"
                )));
            }
            taken += 1;
            self.take(&mut entry)?;
            io::copy(&mut entry, &mut io::sink())?;
        }
    }

    fn take<R: Read>(&mut self, entry: &mut Entry<'_, R>) -> io::Result<()> {
        let kind = entry.header().entry_type();
        if kind == EntryType::GNUSparse {
            return Err(io::Error::other(
                "the archive holds a file with holes, which no agent packs",
            ));
        }
        let path = entry.path()?.into_owned();
        let parts = tree::names(&path)?;
        let is_mail = parts.first().is_some_and(|section| *section == MAIL_DIR);
        if is_mail && !matches!(kind, EntryType::Directory | EntryType::Regular) {
            return self.pass_over(&path);
        }
        let room = self.room;
        match parts.as_slice() {
            [name] if *name == MANIFEST => {
                let described: Described = serde_json::from_reader(entry.take(MANIFEST_LIMIT))
                    .map_err(|error| {
                        io::Error::other(format!("{MANIFEST} cannot be read: {error}"))
                    })?;
                self.sizes.extend(
                    described
                        .postgres
                        .into_iter()
                        .filter(|copy| self.postgres.contains_key(copy.database.as_str()))
                        .map(|copy| (copy.database, copy.size)),
                );
            }
            [section, rest @ ..] if *section == FILES_DIR && !rest.is_empty() => {
                let relative: PathBuf = rest.iter().collect();
                let place = self.site.join(&relative);
                let mut aside = Aside::among(&self.day, self.inner_roots);
                let (root, placement) = (&self.root, self.placement);
                let unpacked = tree::unpack(entry, root, &relative, placement, room, &mut aside);
                if let Some(name) = aside.name {
                    self.contents.set_aside.add(&place.with_file_name(name));
                }
                if unpacked.map_err(|error| told(&place, error))? {
                    self.contents.files += 1;
                }
            }
            [section, file] if *section == DATABASES_DIR && kind == EntryType::Regular => {
                let dumped = extract_dump(entry, file, DUMP_SUFFIX, &self.dumps, room)
                    .map_err(|error| told(&path, error))?;
                if let Some(database) = dumped
                    && !self.contents.databases.contains(&database)
                {
                    self.contents.databases.push(database);
                }
            }
            [section, file] if *section == POSTGRES_DIR && kind == EntryType::Regular => {
                let dumped = extract_dump(entry, file, POSTGRES_SUFFIX, &self.postgres, room)
                    .map_err(|error| told(&path, error))?;
                if let Some(database) = dumped {
                    let size = self.sizes.get(&database).copied().ok_or_else(|| {
                        io::Error::other(format!(
                            "{MANIFEST} does not state the size of the database {database}"
                        ))
                    })?;
                    let postgres = &mut self.contents.postgres;
                    postgres.retain(|copy| copy.database != database);
                    postgres.push(PostgresCopy { database, size });
                }
            }
            [section, address, rest @ ..] if *section == MAIL_DIR && !rest.is_empty() => {
                let day = self.day.clone();
                let mut aside = Aside::on(&day);
                let unpacked = match self.maildir(address) {
                    Ok(None) => return Ok(()),
                    Ok(Some((maildir, placement))) => {
                        let relative: PathBuf = rest.iter().collect();
                        tree::unpack(entry, maildir, &relative, *placement, room, &mut aside)
                    }
                    Err(error) => Err(error),
                };
                if let Some(name) = aside.name {
                    self.contents.set_aside.add(&path.with_file_name(name));
                }
                unpacked.map_err(|error| told(&path, error))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn pass_over(&self, path: &Path) -> io::Result<()> {
        let path = tree::shown(path);
        if self.contents.foreign {
            return Err(seal::refusal(format!(
                "{path} in it is neither a directory nor a file, and the mail of an archive holds nothing else"
            )));
        }
        tracing::warn!(
            path,
            "an entry of the mail that is neither a directory nor a file is not restored"
        );
        Ok(())
    }

    fn maildir(&mut self, address: &OsStr) -> io::Result<Option<&(OwnedFd, Placement)>> {
        let Some(address) = address.to_str() else {
            return Ok(None);
        };
        let Some(path) = self.maildirs.get(address) else {
            return Ok(None);
        };
        if !self.opened.contains_key(address) {
            let (parent, name) = split(path)?;
            let parent = tree::open_dir(parent)?;
            let placement = Placement::of(&parent, MAILDIR_MODE)?;
            let maildir = tree::descend(&parent, Path::new(name), Some(placement))?
                .ok_or_else(|| io::Error::other("the maildir could not be created"))?;
            self.opened.insert(address.to_owned(), (maildir, placement));
            self.contents.mailboxes.push(address.to_owned());
        }
        Ok(self.opened.get(address))
    }
}

fn by_name(paths: &[(String, PathBuf)]) -> BTreeMap<&str, &Path> {
    paths
        .iter()
        .map(|(name, path)| (name.as_str(), path.as_path()))
        .collect()
}

fn extract_dump(
    entry: &mut impl io::Read,
    file: &OsStr,
    suffix: &str,
    dumps: &BTreeMap<&str, &Path>,
    room: Room,
) -> io::Result<Option<String>> {
    let found = file
        .to_str()
        .and_then(|file| file.strip_suffix(suffix))
        .and_then(|name| dumps.get_key_value(name));
    let Some((name, dump)) = found else {
        return Ok(None);
    };
    seal::remove(dump)?;
    discard(dump)?;
    let placed = written(entry, dump, room).and_then(|digest| seal::record(dump, &digest));
    if let Err(error) = placed {
        let _ = discard(dump);
        return Err(error);
    }
    Ok(Some((*name).to_owned()))
}

fn written(entry: &mut impl io::Read, path: &Path, room: Room) -> io::Result<String> {
    let file = tree::create_private(path)?;
    let mut writing = Hashing::new(Sparing::new(&file, room, || room::free(&file)));
    io::copy(entry, &mut writing)?;
    let digest = writing.finish().1;
    file.sync_all()?;
    Ok(digest)
}

fn primary_group(uid: u32) -> io::Result<u32> {
    match User::from_uid(Uid::from_raw(uid)) {
        Ok(Some(user)) => Ok(user.gid.as_raw()),
        Ok(None) => Err(io::Error::other(format!(
            "the uid {uid} that owns the home is not an account of this host"
        ))),
        Err(errno) => Err(io::Error::from(errno)),
    }
}

fn root<'s>(scope: &'s dyn AgentScope, key: &str) -> Result<&'s str, AgentOpError> {
    scope
        .policy()
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AgentOpError::new(
                ERROR_POLICY,
                format!("the policy class {CLASS} names no {key} root"),
            )
        })
}

fn resolve(
    scope: &dyn AgentScope,
    args: &SiteArchive,
    time: Duration,
) -> Result<Resolved, AgentOpError> {
    let relative = plain(&args.root).ok_or_else(|| {
        AgentOpError::new(
            ERROR_ARGS,
            format!("{} is not a document root under the home", args.root),
        )
    })?;
    let inner_roots = args
        .inner_roots
        .iter()
        .map(|root| {
            plain(root).ok_or_else(|| {
                AgentOpError::new(
                    ERROR_ARGS,
                    format!("{root} is not the document root of a site under that of this one"),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let placed = |database: &str, dump: &str| {
        if !database_name(database) {
            return Err(AgentOpError::new(
                ERROR_ARGS,
                format!("{database} is not a database name"),
            ));
        }
        Ok((
            database.to_owned(),
            scope.resolve(root(scope, DUMPS)?, dump)?,
        ))
    };
    let dumps = args
        .databases
        .iter()
        .map(|dump| placed(&dump.database, &dump.dump))
        .collect::<Result<Vec<_>, _>>()?;
    let postgres = args
        .postgres
        .iter()
        .map(|dump| placed(&dump.database, &dump.dump))
        .collect::<Result<Vec<_>, _>>()?;
    let mut maildirs = Vec::with_capacity(args.mailboxes.len());
    for mailbox in &args.mailboxes {
        if !address(&mailbox.address) {
            return Err(AgentOpError::new(
                ERROR_ARGS,
                format!("{} is not a mail address", mailbox.address),
            ));
        }
        maildirs.push((
            mailbox.address.clone(),
            scope.resolve(root(scope, MAILDIRS)?, &mailbox.maildir)?,
        ));
    }
    Ok(Resolved {
        archive: scope.resolve(root(scope, ARCHIVES)?, &args.archive)?,
        home: scope.resolve(root(scope, HOMES)?, &args.home)?,
        root: relative,
        dumps,
        postgres,
        maildirs,
        inner_roots,
        owner: scope.caller_uid(),
        deadline: Instant::now() + time,
    })
}

fn plain(path: &str) -> Option<PathBuf> {
    let relative = PathBuf::from(path);
    let is_plain = !path.is_empty() && path.len() <= NAME_MAX && tree::names(&relative).is_ok();
    is_plain.then_some(relative)
}

fn database_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn address(value: &str) -> bool {
    value.len() <= NAME_MAX
        && value.contains('@')
        && !value.starts_with('.')
        && !value.contains('/')
        && !value.contains('\0')
}

fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok((parent, name)),
        _ => Err(io::Error::other(format!(
            "{} has no parent directory",
            path.display()
        ))),
    }
}

fn discard(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn unopened(path: &Path, name: &str, error: &io::Error) -> AgentOpError {
    if error.kind() == io::ErrorKind::NotFound {
        AgentOpError::new(ERROR_NOT_FOUND, format!("{name}: {error}"))
    } else {
        failed(path, error)
    }
}

fn told(place: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        Told {
            text: format!("{}: {error}", tree::whole(place)),
            source: error,
        },
    )
}

fn cause(mut error: &io::Error) -> &io::Error {
    while let Some(told) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Told>())
    {
        error = &told.source;
    }
    error
}

fn unfit(error: &io::Error) -> Option<&Unfit> {
    error.get_ref()?.downcast_ref()
}

fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    if error.kind() == io::ErrorKind::TimedOut {
        return AgentOpError::new(
            ERROR_TIMEOUT,
            format!(
                "{} was not finished within the time the limit {LIMIT} of the agent gives it: {error}",
                path.display()
            ),
        );
    }
    let cause = cause(error);
    let key = if seal::refused(cause) {
        ERROR_POLICY
    } else if room::lacking(cause) {
        ERROR_NO_SPACE
    } else if let Some(unfit) = unfit(cause) {
        unfit.key()
    } else {
        ERROR_IO
    };
    AgentOpError::new(key, format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod fuzz;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::time::SystemTime;

    use keel::sdk::serde_json::json;
    use nix::sys::stat::Mode;
    use nix::unistd::mkfifo;
    use sha2::{Digest, Sha256};
    use tar::Header;

    use super::*;

    pub(super) struct Scope {
        base: tempfile::TempDir,
        policy: Value,
        limit: Duration,
        signer: &'static str,
    }

    impl Scope {
        pub(super) fn new() -> Self {
            let base = tempfile::tempdir().unwrap();
            for root in ["backups", "www", "maildirs", "dumps", "transfer"] {
                fs::create_dir(base.path().join(root)).unwrap();
            }
            Self {
                base,
                policy: json!({ "archives": "backups", "homes": "www", "maildirs": "maildirs", "dumps": "dumps" }),
                limit: Duration::from_secs(3600),
                signer: "panel/backup",
            }
        }

        pub(super) fn path(&self, relative: &str) -> PathBuf {
            self.base.path().join(relative)
        }
    }

    impl AgentScope for Scope {
        fn product(&self) -> &str {
            "panel"
        }

        fn policy(&self) -> &Value {
            &self.policy
        }

        fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, AgentOpError> {
            if name.starts_with("keel-panel-") && !name.contains('/') {
                Ok(self.path(root).join(name))
            } else {
                Err(AgentOpError::new(ERROR_POLICY, name))
            }
        }

        fn caller_uid(&self) -> u32 {
            fs::metadata(self.base.path()).unwrap().uid()
        }

        fn timeout(&self, tool: &str) -> Duration {
            assert_eq!(tool, "mariadb-dump");
            self.limit
        }

        fn authenticate(&self, purpose: &str, bytes: &[u8]) -> Result<[u8; 32], AgentOpError> {
            assert_eq!(purpose, "keel archive v1");
            Ok(Sha256::new()
                .chain_update(self.signer)
                .chain_update(bytes)
                .finalize()
                .into())
        }

        fn is_authentic(
            &self,
            purpose: &str,
            bytes: &[u8],
            tag: &[u8],
        ) -> Result<bool, AgentOpError> {
            Ok(self.authenticate(purpose, bytes)? == tag)
        }
    }

    fn sealed(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut hashing = Hashing::new(io::sink());
        io::Write::write_all(&mut hashing, content.as_bytes()).unwrap();
        seal::record(path, &hashing.finish().1).unwrap();
    }

    pub(super) fn site(scope: &Scope) {
        fs::create_dir_all(scope.path("www/keel-panel-alice/public_html")).unwrap();
        fs::write(
            scope.path("www/keel-panel-alice/public_html/index.php"),
            "<?php echo 1;",
        )
        .unwrap();
        sealed(&scope.path("dumps/keel-panel-b1-0.sql"), "-- dump\n");
        sealed(&scope.path("dumps/keel-panel-b1-pg0.dump"), "PGDMP");
        fs::create_dir_all(scope.path("maildirs/keel-panel-m1/Maildir/cur")).unwrap();
        fs::write(
            scope.path("maildirs/keel-panel-m1/Maildir/cur/1.eml"),
            "Subject: hi\n",
        )
        .unwrap();
    }

    fn copy_of(database: &str, size: u64) -> PostgresCopy {
        PostgresCopy {
            database: database.to_owned(),
            size,
        }
    }

    fn unsized_args() -> SiteArchive {
        let mut args = args();
        for dump in &mut args.postgres {
            dump.size = None;
        }
        args
    }

    pub(super) fn args() -> SiteArchive {
        SiteArchive {
            archive: "keel-panel-b1.tar.zst".to_owned(),
            domain: "a.org".to_owned(),
            home: "keel-panel-alice".to_owned(),
            root: "public_html".to_owned(),
            databases: vec![DatabaseDump {
                database: "hp_alice_wp".to_owned(),
                dump: "keel-panel-b1-0.sql".to_owned(),
            }],
            postgres: vec![PostgresDump {
                database: "hp_alice_wp".to_owned(),
                dump: "keel-panel-b1-pg0.dump".to_owned(),
                size: Some(8192),
            }],
            mailboxes: vec![
                MailboxDir {
                    address: "info@a.org".to_owned(),
                    maildir: "keel-panel-m1".to_owned(),
                },
                MailboxDir {
                    address: "empty@a.org".to_owned(),
                    maildir: "keel-panel-m2".to_owned(),
                },
            ],
            outside: None,
            inner_roots: Vec::new(),
        }
    }

    pub(super) const ARCHIVE: &str = "keel-panel-b1.tar.zst";
    const INDEX: &str = "www/keel-panel-alice/public_html/index.php";
    const MESSAGE: &str = "maildirs/keel-panel-m1/Maildir/cur/1.eml";
    const DUMPED: [&str; 2] = ["dumps/keel-panel-b1-0.sql", "dumps/keel-panel-b1-pg0.dump"];

    fn asked() -> Vouch {
        Vouch {
            archive: ARCHIVE.to_owned(),
        }
    }

    fn returning(scope: &Scope) -> SiteArchive {
        site(scope);
        pack(scope, args()).unwrap();
        let vouched = vouch(scope, asked()).unwrap();
        let archive = scope.path("backups").join(ARCHIVE);
        let content = fs::read(&archive).unwrap();
        assert_eq!(vouched.bytes, content.len() as u64);
        assert_eq!(
            vouched.digest,
            seal::encoded(&Sha256::digest(&content).into())
        );
        fs::rename(&archive, scope.path("transfer").join(ARCHIVE)).unwrap();
        seal::remove(&archive).unwrap();
        fs::write(scope.path(INDEX), "defaced").unwrap();
        fs::remove_file(scope.path(MESSAGE)).unwrap();
        for dump in DUMPED {
            fs::remove_file(scope.path(dump)).unwrap();
            seal::remove(&scope.path(dump)).unwrap();
        }
        SiteArchive {
            outside: Some(Outside {
                digest: vouched.digest,
                tag: Some(vouched.tag),
            }),
            ..unsized_args()
        }
    }

    pub(super) fn arrived(scope: &Scope, tar: &[u8]) -> SiteArchive {
        let content = zstd::encode_all(tar, 1).unwrap();
        fs::write(scope.path("transfer").join(ARCHIVE), &content).unwrap();
        SiteArchive {
            outside: Some(Outside {
                digest: seal::encoded(&Sha256::digest(&content).into()),
                tag: None,
            }),
            ..unsized_args()
        }
    }

    fn crafted(scope: &Scope, fill: impl FnOnce(&mut Builder<Vec<u8>>)) -> SiteArchive {
        fs::create_dir_all(scope.path("www/keel-panel-alice")).unwrap();
        let mut builder = Builder::new(Vec::new());
        fill(&mut builder);
        arrived(scope, &builder.into_inner().unwrap())
    }

    fn put(builder: &mut Builder<Vec<u8>>, path: &str, content: &str, mtime: u64) {
        tree::append_bytes(builder, Path::new(path), content.as_bytes(), mtime).unwrap();
    }

    fn unchanged(scope: &Scope, what: &str) {
        assert_eq!(
            fs::read_to_string(scope.path(INDEX)).unwrap(),
            "defaced",
            "{what}"
        );
        assert!(!scope.path(MESSAGE).exists(), "{what}");
        for root in ["dumps", "backups"] {
            assert_eq!(
                fs::read_dir(scope.path(root)).unwrap().count(),
                0,
                "{what}: {root}"
            );
        }
    }

    #[test]
    fn an_archive_the_agent_vouched_for_is_unpacked_from_the_transfer_root() {
        let mut scope = Scope::new();
        let args = returning(&scope);
        for named in [false, true] {
            if named {
                fs::rename(scope.path("transfer"), scope.path("inbox")).unwrap();
                fs::write(scope.path(INDEX), "defaced").unwrap();
                scope.policy["transfer"] = json!("inbox");
            }
            let unpacked = unpack(&scope, args.clone()).unwrap();
            let told = serde_json::to_value(&unpacked).unwrap();
            assert!(told.get("foreign").is_none(), "{told}");
            assert_eq!(unpacked.files, 1);
            assert_eq!(unpacked.databases, ["hp_alice_wp"]);
            assert_eq!(unpacked.postgres, [copy_of("hp_alice_wp", 8192)]);
            assert_eq!(unpacked.mailboxes, ["info@a.org"]);
            assert_eq!(
                fs::read_to_string(scope.path(INDEX)).unwrap(),
                "<?php echo 1;"
            );
            assert!(scope.path(MESSAGE).exists());
            for dump in DUMPED {
                seal::expected(&scope.path(dump)).unwrap();
            }
            assert_eq!(fs::read_dir(scope.path("backups")).unwrap().count(), 0);
        }
        scope.policy["transfer"] = json!(null);
        assert_eq!(unpack(&scope, args).unwrap_err().key(), ERROR_POLICY);
    }

    #[test]
    fn an_archive_without_a_tag_of_this_agent_is_unpacked_and_told_as_foreign() {
        type Change = fn(&mut Scope, &mut Outside);
        let cases: [(&str, Change); 3] = [
            ("the tag of another agent", |scope, _| {
                scope.signer = "dns/backup";
            }),
            ("the tag of another digest", |scope, outside| {
                let other = scope.authenticate(PURPOSE, &[7; 32]).unwrap();
                outside.tag = Some(seal::encoded(&other));
            }),
            ("no tag", |_, outside| outside.tag = None),
        ];
        for (what, change) in cases {
            let mut scope = Scope::new();
            let mut coming = returning(&scope);
            change(&mut scope, coming.outside.as_mut().unwrap());
            let unpacked = unpack(&scope, coming).unwrap();
            assert!(unpacked.foreign, "{what}");
            assert_eq!(unpacked.databases, ["hp_alice_wp"], "{what}");
            assert_eq!(unpacked.postgres, [copy_of("hp_alice_wp", 8192)], "{what}");
            assert_eq!(
                fs::read_to_string(scope.path(INDEX)).unwrap(),
                "<?php echo 1;",
                "{what}"
            );
            assert!(scope.path(MESSAGE).exists(), "{what}");
            pack(&scope, args()).unwrap();
        }
    }

    #[test]
    fn an_archive_from_outside_that_is_not_the_one_named_changes_nothing() {
        type Change = fn(&mut Scope, &mut Outside, &Path);
        let cases: [(&str, Change, &str); 7] = [
            (
                "a tag that is cut",
                |_, outside, _| outside.tag.as_mut().unwrap().truncate(62),
                ERROR_ARGS,
            ),
            (
                "an archive without a tag under another digest",
                |_, outside, _| {
                    outside.tag = None;
                    outside.digest = seal::encoded(&[7; 32]);
                },
                ERROR_POLICY,
            ),
            (
                "a digest in capitals",
                |_, outside, _| outside.digest = "A".repeat(64),
                ERROR_ARGS,
            ),
            (
                "an archive changed after the agent vouched for it",
                |_, _, archive| {
                    let mut content = fs::read(archive).unwrap();
                    *content.last_mut().unwrap() ^= 1;
                    fs::write(archive, content).unwrap();
                },
                ERROR_POLICY,
            ),
            (
                "a link to the archive",
                |_, _, archive| {
                    let moved = archive.with_file_name("moved");
                    fs::rename(archive, &moved).unwrap();
                    symlink(moved, archive).unwrap();
                },
                ERROR_IO,
            ),
            (
                "a pipe in place of the archive",
                |_, _, archive| {
                    fs::remove_file(archive).unwrap();
                    mkfifo(archive, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
                },
                ERROR_POLICY,
            ),
            (
                "no archive",
                |_, _, archive| fs::remove_file(archive).unwrap(),
                ERROR_NOT_FOUND,
            ),
        ];
        for (what, change, key) in cases {
            let mut scope = Scope::new();
            let mut args = returning(&scope);
            let archive = scope.path("transfer").join(ARCHIVE);
            change(&mut scope, args.outside.as_mut().unwrap(), &archive);
            let refused = unpack(&scope, args).unwrap_err();
            assert_eq!(refused.key(), key, "{what}: {}", refused.detail());
            unchanged(&scope, what);
        }
    }

    #[test]
    fn an_unpack_that_would_leave_the_disk_too_full_changes_nothing() {
        let scope = Scope::new();
        let args = returning(&scope);
        let room = Room {
            spare: u64::MAX,
            ..ROOM
        };
        let limits = Limits { room, ..LIMITS };
        let resolved = resolve(&scope, &args, ANSWER_LIMIT).unwrap();
        let refused = unpack_within(&scope, args, limits).unwrap_err();
        assert_eq!(refused.key(), ERROR_NO_SPACE, "{}", refused.detail());
        unchanged(&scope, "a full disk");

        let archive = scope.path("transfer").join(ARCHIVE);
        let opened = || tree::open_file(&archive).unwrap();
        for is_foreign in [true, false] {
            let refused = read(opened(), &resolved, limits, is_foreign).unwrap_err();
            assert!(room::lacking(cause(&refused)), "{refused}");
            unchanged(&scope, "a disk that filled up after the copy");
        }
        let dumps = by_name(&resolved.dumps);
        let file = OsStr::new("hp_alice_wp.sql");
        let refused = extract_dump(
            &mut "SELECT 1;\n".as_bytes(),
            file,
            DUMP_SUFFIX,
            &dumps,
            room,
        )
        .unwrap_err();
        assert!(room::lacking(cause(&refused)), "{refused}");
        assert_eq!(fs::read_dir(scope.path("dumps")).unwrap().count(), 0);
        read(opened(), &resolved, LIMITS, false).unwrap();
    }

    #[test]
    fn a_time_no_clock_holds_becomes_the_time_of_the_restore() {
        let scope = Scope::new();
        let coming = crafted(&scope, |builder| {
            put(builder, "files/old.html", "old", 86400);
            put(builder, "files/index.html", "new", u64::MAX);
        });
        assert_eq!(unpack(&scope, coming).unwrap().files, 2);
        let modified = |name: &str| {
            fs::metadata(scope.path("www/keel-panel-alice/public_html").join(name))
                .unwrap()
                .modified()
                .unwrap()
        };
        assert_eq!(
            modified("old.html"),
            SystemTime::UNIX_EPOCH + Duration::from_secs(86400)
        );
        let age = modified("index.html").elapsed().unwrap_or_default();
        assert!(age < Duration::from_secs(3600), "{age:?}");
    }

    #[test]
    fn names_and_headers_before_an_entry_are_read_up_to_64_kib() {
        let scope = Scope::new();
        let refused = |coming: SiteArchive| {
            let refused = unpack(&scope, coming).unwrap_err();
            let detail = refused.detail();
            assert!(detail.contains("longer than 65536 bytes"), "{detail}");
        };
        let named = |length: usize| {
            crafted(&scope, |builder| {
                let path = format!("other/{}", "a".repeat(length - 6));
                put(builder, &path, "", 0);
            })
        };
        unpack(&scope, named(64 * 1024 - 1025)).unwrap();
        refused(named(64 * 1024 - 1024));
        for kind in [
            EntryType::GNULongName,
            EntryType::GNULongLink,
            EntryType::XHeader,
        ] {
            refused(crafted(&scope, |builder| {
                let mut header = Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(64 * 1024 + 1);
                header.set_cksum();
                builder
                    .append(&header, io::repeat(b'a').take(64 * 1024 + 1))
                    .unwrap();
                put(builder, "files/index.html", "new", 0);
            }));
        }
    }

    #[test]
    fn an_archive_holds_no_more_entries_than_the_limit() {
        let scope = Scope::new();
        let coming = crafted(&scope, |builder| {
            for name in ["files/a", "files/b", "other/c"] {
                put(builder, name, "x", 0);
            }
        });
        let most =
            |entries: u64| unpack_within(&scope, coming.clone(), Limits { entries, ..LIMITS });
        assert_eq!(most(3).unwrap().files, 2);
        let refused = most(2).unwrap_err();
        assert!(refused.detail().contains("more than 2 entries"));
    }

    #[test]
    fn an_archive_of_this_agent_comes_back_whatever_its_size() {
        let scope = Scope::new();
        let coming = returning(&scope);
        let limits = Limits {
            names: 1,
            entries: 1,
            ..LIMITS
        };
        let unpacked = unpack_within(&scope, coming.clone(), limits).unwrap();
        assert_eq!(unpacked.databases, ["hp_alice_wp"]);
        let foreign = SiteArchive {
            outside: coming.outside.map(|outside| Outside {
                tag: None,
                ..outside
            }),
            ..coming
        };
        for limits in [
            Limits { names: 1, ..LIMITS },
            Limits {
                entries: 1,
                ..LIMITS
            },
        ] {
            let refused = unpack_within(&scope, foreign.clone(), limits).unwrap_err();
            assert_eq!(refused.key(), ERROR_IO, "{}", refused.detail());
        }
    }

    #[test]
    fn a_file_with_holes_is_packed_small_and_restored_only_where_all_of_it_has_room() {
        const SIZE: u64 = 16 * 1024 * 1024;
        let scope = Scope::new();
        site(&scope);
        let holes = scope.path("www/keel-panel-alice/public_html/holes");
        File::create(&holes).unwrap().set_len(SIZE).unwrap();
        assert!(pack(&scope, args()).unwrap().bytes < SIZE / 16);
        fs::remove_file(&holes).unwrap();

        let resolved = resolve(&scope, &unsized_args(), ANSWER_LIMIT).unwrap();
        let packed = || tree::open_file(&resolved.archive).unwrap();
        let room = Room {
            spare: u64::MAX,
            ..ROOM
        };
        let refused = read(packed(), &resolved, Limits { room, ..LIMITS }, false).unwrap_err();
        assert_eq!(failed(&holes, &refused).key(), ERROR_NO_SPACE, "{refused}");
        assert!(!holes.exists());
        unpack(&scope, unsized_args()).unwrap();
        assert_eq!(fs::metadata(&holes).unwrap().len(), SIZE);
    }

    fn link(builder: &mut Builder<Vec<u8>>, path: &str, kind: EntryType, target: &str) {
        let mut header = Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(0o777);
        header.set_mtime(0);
        header.set_size(0);
        let old = header.as_old_mut();
        old.name[..path.len()].copy_from_slice(path.as_bytes());
        old.linkname[..target.len()].copy_from_slice(target.as_bytes());
        header.set_cksum();
        builder.append(&header, io::empty()).unwrap();
    }

    fn links_below(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let kind = fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_dir() {
                    links_below(&path)
                } else {
                    usize::from(kind.is_symlink())
                }
            })
            .sum()
    }

    #[test]
    fn the_mail_of_another_server_holds_only_directories_and_files() {
        const OUT: &str = "mail/info@a.org/Maildir/.Out";
        const NEXT: &str = "../../keel-panel-m2/Maildir";
        let symbolic = EntryType::Symlink;
        for (path, kind, target, key) in [
            (OUT, symbolic, "/etc", ERROR_POLICY),
            (OUT, symbolic, NEXT, ERROR_POLICY),
            (OUT, EntryType::Link, "manifest.json", ERROR_POLICY),
            (OUT, EntryType::Fifo, "", ERROR_POLICY),
            ("mail/info@a.org", symbolic, "/etc", ERROR_POLICY),
            ("mail/other@a.org/Maildir", symbolic, "/etc", ERROR_POLICY),
            ("mail", symbolic, "/etc", ERROR_POLICY),
            ("files//../mail/info@a.org/x", symbolic, "/etc", ERROR_IO),
            ("mail/../mail/info@a.org/x", symbolic, "/etc", ERROR_IO),
            ("./mail/info@a.org/x", symbolic, "/etc", ERROR_IO),
        ] {
            let scope = Scope::new();
            let next = scope.path("maildirs/keel-panel-m2/Maildir");
            fs::create_dir_all(&next).unwrap();
            let coming = crafted(&scope, |builder| {
                put(builder, "mail/info@a.org/Maildir/cur/1.eml", "hi", 0);
                link(builder, path, kind, target);
                link(builder, OUT, EntryType::Directory, "");
                put(builder, &format!("{OUT}/1.eml"), "through", 0);
            });
            let refused = unpack(&scope, coming).unwrap_err();
            assert_eq!(refused.key(), key, "{path}: {}", refused.detail());
            assert_eq!(links_below(&scope.path("maildirs")), 0, "{path}");
            assert_eq!(fs::read_dir(&next).unwrap().count(), 0, "{path}");
        }
    }

    #[test]
    fn an_archive_of_this_agent_comes_back_without_the_links_in_its_mail() {
        let scope = Scope::new();
        let next = scope.path("maildirs/keel-panel-m2/Maildir");
        fs::create_dir_all(&next).unwrap();
        let mut coming = crafted(&scope, |builder| {
            link(
                builder,
                "mail/info@a.org/Maildir/.Out",
                EntryType::Symlink,
                "../../keel-panel-m2/Maildir",
            );
            put(builder, "mail/info@a.org/Maildir/.Out/1.eml", "hi", 0);
            link(builder, "files/home", EntryType::Symlink, "index.php");
        });
        let outside = coming.outside.as_mut().unwrap();
        let digest = seal::decoded(&outside.digest).unwrap();
        let tag = scope.authenticate(PURPOSE, &digest).unwrap();
        outside.tag = Some(seal::encoded(&tag));
        let unpacked = unpack(&scope, coming).unwrap();
        assert!(!unpacked.foreign);
        assert_eq!(links_below(&scope.path("maildirs")), 0);
        assert_eq!(links_below(&scope.path("www")), 1);
        assert_eq!(fs::read_dir(&next).unwrap().count(), 0);
        let letter = scope.path("maildirs/keel-panel-m1/Maildir/.Out/1.eml");
        assert_eq!(fs::read_to_string(letter).unwrap(), "hi");
    }

    fn blocked(path: &Path) {
        fs::remove_file(path).unwrap();
        fs::create_dir(path).unwrap();
        fs::write(path.join("own.txt"), "kept").unwrap();
    }

    #[test]
    fn a_directory_in_the_way_of_a_file_or_a_link_is_kept_beside_it_and_named() {
        let scope = Scope::new();
        site(&scope);
        let root = scope.path("www/keel-panel-alice/public_html");
        symlink("releases/1", root.join("current")).unwrap();
        pack(&scope, args()).unwrap();
        for path in [
            &root.join("current"),
            &scope.path(INDEX),
            &scope.path(MESSAGE),
        ] {
            blocked(path);
        }

        let unpacked = unpack(&scope, unsized_args()).unwrap();
        assert_eq!(
            fs::read_to_string(scope.path(INDEX)).unwrap(),
            "<?php echo 1;"
        );
        assert_eq!(
            fs::read_link(root.join("current")).unwrap(),
            Path::new("releases/1")
        );
        assert!(fs::symlink_metadata(scope.path(MESSAGE)).unwrap().is_file());
        let kept = &unpacked.set_aside;
        assert_eq!((kept.count, kept.first.len()), (3, 3));
        for (path, place, root) in [
            (
                &kept.first[0],
                "public_html/current",
                "www/keel-panel-alice",
            ),
            (
                &kept.first[1],
                "public_html/index.php",
                "www/keel-panel-alice",
            ),
            (&kept.first[2], "mail/info@a.org/Maildir/cur/1.eml", ""),
        ] {
            let day = path.strip_prefix(place).unwrap();
            assert!(day.starts_with(".before-restore-2"), "{path}");
            if !root.is_empty() {
                let own = scope.path(root).join(path).join("own.txt");
                assert_eq!(fs::read_to_string(own).unwrap(), "kept");
            }
            assert!(kept.told().unwrap().contains(path.as_str()));
        }

        let again = serde_json::to_value(unpack(&scope, unsized_args()).unwrap()).unwrap();
        assert!(again.get("setAside").is_none(), "{again}");
        serde_json::from_value::<Contents>(again).unwrap();
    }

    #[test]
    fn a_restore_that_stops_names_the_path_in_the_site_and_what_it_moved_aside() {
        let scope = Scope::new();
        site(&scope);
        let root = scope.path("www/keel-panel-alice/public_html");
        fs::create_dir(root.join("media")).unwrap();
        fs::write(root.join("media/logo.svg"), "<svg/>").unwrap();
        let coming = crafted(&scope, |builder| {
            put(builder, "files/index.php", "new", 0);
            put(builder, "files/media/logo.svg/x", "new", 0);
        });
        blocked(&scope.path(INDEX));
        let stopped = unpack(&scope, coming).unwrap_err();
        assert_eq!(stopped.key(), ERROR_IO);
        for named in [
            "public_html/media/logo.svg/x: ",
            "public_html/index.php.before-restore-2",
        ] {
            assert!(stopped.detail().contains(named), "{}", stopped.detail());
        }

        let room = Room {
            spare: u64::MAX,
            ..ROOM
        };
        let full = room.left_on(tree::open_dir(&root).unwrap()).unwrap_err();
        let full = told(Path::new("a"), told(Path::new("b"), full));
        assert_eq!(failed(Path::new("c"), &full).key(), ERROR_NO_SPACE);
    }

    #[test]
    fn the_document_root_of_another_site_stays_where_it_is() {
        for (standing, inner_root, is_empty, is_spared) in [
            ("blog", "blog", false, true),
            ("blog", "blog", true, true),
            ("blog", "blog/public/", false, true),
            ("blog", "blog//./public", false, true),
            ("blog", "blog2", false, false),
            ("blog/cache", "blog", false, false),
        ] {
            let scope = Scope::new();
            let coming = crafted(&scope, |builder| {
                let path = format!("files/{standing}");
                link(builder, &path, EntryType::Symlink, "old");
            });
            let asked = SiteArchive {
                inner_roots: vec![inner_root.to_owned()],
                ..coming
            };
            let dir = scope
                .path("www/keel-panel-alice/public_html")
                .join(standing);
            fs::create_dir_all(&dir).unwrap();
            if !is_empty {
                fs::write(dir.join("own.txt"), "kept").unwrap();
            }
            let case = format!("{standing} {inner_root} {is_empty}");
            let unpacked = unpack(&scope, asked);
            if !is_spared {
                assert_eq!(unpacked.unwrap().set_aside.count, 1, "{case}");
                continue;
            }
            let stopped = unpacked.unwrap_err();
            assert_eq!(stopped.key(), ERROR_IO, "{case}");
            let named = format!("public_html/{standing}: ");
            assert!(stopped.detail().contains(&named), "{}", stopped.detail());
            let beside = fs::read_dir(dir.parent().unwrap()).unwrap().count();
            assert_eq!((dir.is_dir(), beside), (true, 1), "{case}");
            assert_eq!(dir.join("own.txt").exists(), !is_empty, "{case}");
        }
    }

    #[test]
    fn the_reason_of_a_stop_and_what_it_moved_aside_fit_into_one_answer() {
        let scope = Scope::new();
        let long = |index: usize| format!("{index:02}{}", "я".repeat(90));
        let coming = crafted(&scope, |builder| {
            for index in 0..25 {
                put(builder, &format!("files/{}", long(index)), "new", 0);
            }
            put(builder, "files/logo.svg/x", "new", 0);
        });
        let root = scope.path("www/keel-panel-alice/public_html");
        for index in 0..25 {
            let dir = root.join(long(index));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("own.txt"), "kept").unwrap();
        }
        fs::write(root.join("logo.svg"), "<svg/>").unwrap();
        let stopped = unpack(&scope, coming).unwrap_err();
        let detail = stopped.detail();
        assert!(detail.len() <= DETAIL_MAX, "{}", detail.len());
        for named in [
            "public_html/logo.svg/x: ",
            "backup: 25, ",
            ".before-restore-2",
        ] {
            assert!(detail.contains(named), "{detail}");
        }
        assert!(detail.ends_with(" more"), "{detail}");

        let mut set_aside = SetAside::default();
        set_aside.add(Path::new(&"a".repeat(4000)));
        let reason = format!("{}: the reason", "я".repeat(4000));
        let told = with_set_aside(io::Error::other(reason), &set_aside).to_string();
        assert!(told.len() <= DETAIL_MAX - DETAIL_HEAD_MAX, "{}", told.len());
        assert!(told.contains(": the reason; directories"), "{told}");
        assert!(told.contains("backup: 1, "), "{told}");
    }

    #[test]
    fn a_link_in_a_mailbox_is_not_packed_and_counts_as_left_out() {
        let scope = Scope::new();
        site(&scope);
        let mailbox = scope.path("maildirs/keel-panel-m1");
        symlink("/etc", mailbox.join("Maildir/.Out")).unwrap();
        symlink(
            "index.php",
            scope.path("www/keel-panel-alice/public_html/home"),
        )
        .unwrap();
        let packed = pack(&scope, args()).unwrap();
        assert_eq!(packed.left_out, Some(1));
        assert_eq!(packed.left_out_first.as_deref(), Some("Maildir/.Out"));
        fs::remove_dir_all(&mailbox).unwrap();
        unpack(&scope, unsized_args()).unwrap();
        assert!(scope.path(MESSAGE).exists());
        assert_eq!(links_below(&mailbox), 0);
        assert_eq!(links_below(&scope.path("www")), 1);
    }

    #[test]
    fn a_dump_is_a_plain_file_and_is_named_once() {
        let scope = Scope::new();
        let linked = crafted(&scope, |builder| {
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            builder
                .append_link(&mut header, "databases/hp_alice_wp.sql", "/etc/hostname")
                .unwrap();
        });
        assert!(unpack(&scope, linked).unwrap().databases.is_empty());
        assert_eq!(fs::read_dir(scope.path("dumps")).unwrap().count(), 0);

        let twice = crafted(&scope, |builder| {
            put(builder, "databases/hp_alice_wp.sql", "SELECT 1;", 0);
            put(builder, "databases/hp_alice_wp.sql", "SELECT 2;", 0);
        });
        assert_eq!(unpack(&scope, twice).unwrap().databases, ["hp_alice_wp"]);
        let dump = fs::read_to_string(scope.path(DUMPED[0])).unwrap();
        assert_eq!(dump, "SELECT 2;");

        let holes = crafted(&scope, |builder| {
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::GNUSparse);
            header.set_path("databases/hp_alice_wp.sql").unwrap();
            header.set_size(0);
            let gnu = header.as_gnu_mut().unwrap();
            gnu.realsize.copy_from_slice(b"00000000000\0");
            header.set_cksum();
            builder.append(&header, io::empty()).unwrap();
        });
        let refused = unpack(&scope, holes).unwrap_err();
        assert!(refused.detail().contains("holes"), "{}", refused.detail());
    }

    #[test]
    fn what_is_added_to_an_archive_from_outside_after_it_was_opened_is_not_read() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join(ARCHIVE);
        fs::write(&path, "signed").unwrap();
        let mut opened = bounded(tree::open_file(&path).unwrap()).unwrap();
        fs::write(&path, "signed and grown").unwrap();
        let mut read = String::new();
        opened.read_to_string(&mut read).unwrap();
        assert_eq!(read, "signed");
    }

    #[test]
    fn the_agent_vouches_only_for_an_archive_whose_whole_digest_it_recorded() {
        let scope = Scope::new();
        site(&scope);
        assert_eq!(vouch(&scope, asked()).unwrap_err().key(), ERROR_NOT_FOUND);
        pack(&scope, args()).unwrap();
        let archive = scope.path("backups").join(ARCHIVE);
        for digest in [Some("abc"), None] {
            seal::remove(&archive).unwrap();
            if let Some(digest) = digest {
                seal::record(&archive, digest).unwrap();
            }
            let refused = vouch(&scope, asked()).unwrap_err();
            assert_eq!(refused.key(), ERROR_POLICY, "{}", refused.detail());
        }
    }

    #[test]
    fn an_archive_from_outside_is_named_by_its_digest_and_only_to_unpack() {
        let sent = serde_json::to_value(args()).unwrap();
        assert!(sent.get("outside").is_none(), "{sent}");
        let scope = Scope::new();
        let digest = "a".repeat(64);
        for (op, outside) in [
            (unpack_op(), json!({ "tag": digest })),
            (unpack_op(), json!({ "digest": digest, "foreign": false })),
            (pack_op(), json!({ "digest": digest })),
            (pack_op(), json!({ "digest": digest, "tag": digest })),
        ] {
            let mut sent = sent.clone();
            sent["outside"] = outside;
            let refused = op.run(&scope, sent).unwrap_err();
            assert_eq!(refused.key(), ERROR_ARGS, "{}", op.name());
        }
    }

    #[test]
    fn an_archive_is_answered_later_than_every_limit_the_policy_accepts() {
        let longest = Duration::from_secs(24 * 60 * 60);
        for op in [pack_op(), unpack_op()] {
            assert!(op.answer_limit() > Some(longest), "{op:?}");
        }
    }

    #[test]
    fn a_site_gets_four_times_as_long_to_come_back_as_to_be_packed_and_at_most_a_day() {
        let hours = |hours: u64| Duration::from_secs(hours * 60 * 60);
        for (packed, unpacked) in [(0, 0), (1, 4), (5, 20), (24, 24)] {
            assert_eq!(time_to_unpack(hours(packed)), hours(unpacked), "{packed}");
        }
        assert!(UNPACK_MAX < ANSWER_LIMIT);
        let scope = Scope::new();
        let asked = Instant::now();
        let time = time_to_unpack(scope.timeout(LIMIT));
        let resolved = resolve(&scope, &args(), time).unwrap();
        assert!(resolved.deadline >= asked + hours(4));
    }

    #[test]
    fn an_archive_that_outlasts_the_limit_of_a_dump_is_given_up_and_leaves_nothing() {
        let mut scope = Scope::new();
        site(&scope);
        pack(&scope, args()).unwrap();
        scope.limit = Duration::ZERO;
        let read = unpack(&scope, unsized_args()).unwrap_err();
        assert_eq!(read.key(), ERROR_TIMEOUT, "{}", read.detail());
        fs::remove_file(scope.path("backups/keel-panel-b1.tar.zst")).unwrap();
        let written = pack(&scope, args()).unwrap_err();
        assert_eq!(written.key(), ERROR_TIMEOUT, "{}", written.detail());
        assert_eq!(
            fs::read_dir(scope.path("backups")).unwrap().count(),
            0,
            "{}",
            written.detail()
        );
    }

    #[test]
    fn an_archive_that_leaves_too_little_room_is_given_up_and_the_one_before_it_stays() {
        let scope = Scope::new();
        site(&scope);
        pack(&scope, args()).unwrap();
        let next = SiteArchive {
            archive: "keel-panel-b2.tar.zst".to_owned(),
            ..args()
        };
        let room = Room {
            spare: u64::MAX,
            ..ROOM
        };
        let refused = pack_within(&scope, next, room, tree::owner).unwrap_err();
        assert_eq!(refused.key(), ERROR_NO_SPACE, "{}", refused.detail());
        assert_eq!(fs::read_dir(scope.path("backups")).unwrap().count(), 2);
        assert!(scope.path("backups").join(ARCHIVE).exists());
    }

    #[test]
    fn a_site_is_packed_with_its_dumps_and_maildirs_and_unpacked_over_what_changed() {
        let scope = Scope::new();
        site(&scope);

        let packed = pack(&scope, args()).unwrap();
        assert_eq!(packed.files, 1);
        assert_eq!(packed.databases, ["hp_alice_wp"]);
        assert_eq!(packed.postgres, [copy_of("hp_alice_wp", 8192)]);
        assert_eq!(packed.mailboxes, ["info@a.org"]);
        let archive = scope.path("backups/keel-panel-b1.tar.zst");
        assert_eq!(packed.bytes, fs::metadata(&archive).unwrap().len());
        assert_eq!(fs::metadata(&archive).unwrap().mode() & 0o777, 0o600);
        assert!(!scope.path("backups/.keel-panel-b1.tar.zst.tmp").exists());
        let archive_seal = scope.path("backups/.keel-panel-b1.tar.zst.sha256");
        let meta = fs::metadata(&archive_seal).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
        assert_eq!(fs::read_to_string(&archive_seal).unwrap().len(), 64);

        let home = scope.path("www/keel-panel-alice");
        let home_before = fs::metadata(&home).unwrap();
        fs::remove_dir_all(scope.path("www/keel-panel-alice/public_html")).unwrap();
        fs::remove_file(scope.path("dumps/keel-panel-b1-0.sql")).unwrap();
        fs::remove_file(scope.path("dumps/keel-panel-b1-pg0.dump")).unwrap();
        fs::remove_dir_all(scope.path("maildirs/keel-panel-m1")).unwrap();
        let unpacked = unpack(&scope, unsized_args()).unwrap();
        assert_eq!(unpacked.files, 1);
        assert_eq!(unpacked.databases, ["hp_alice_wp"]);
        assert_eq!(unpacked.postgres, [copy_of("hp_alice_wp", 8192)]);
        assert_eq!(unpacked.mailboxes, ["info@a.org"]);
        assert_eq!(
            fs::read_to_string(scope.path("www/keel-panel-alice/public_html/index.php")).unwrap(),
            "<?php echo 1;"
        );
        let primary = User::from_uid(Uid::effective())
            .unwrap()
            .unwrap()
            .gid
            .as_raw();
        for restored in ["public_html", "public_html/index.php"] {
            assert_eq!(
                fs::metadata(home.join(restored)).unwrap().gid(),
                primary,
                "{restored}"
            );
        }
        let home_after = fs::metadata(&home).unwrap();
        assert_eq!(
            (home_after.mode(), home_after.uid(), home_after.gid()),
            (home_before.mode(), home_before.uid(), home_before.gid())
        );
        assert_eq!(
            fs::read_to_string(scope.path("dumps/keel-panel-b1-pg0.dump")).unwrap(),
            "PGDMP"
        );
        let dump = scope.path("dumps/keel-panel-b1-0.sql");
        assert_eq!(fs::read_to_string(&dump).unwrap(), "-- dump\n");
        let meta = fs::metadata(&dump).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
        let mut hashing = Hashing::new(tree::open_file(&dump).unwrap());
        io::copy(&mut hashing, &mut io::sink()).unwrap();
        seal::expected(&dump)
            .unwrap()
            .confirm(&dump, &hashing.finish().1)
            .unwrap();
        assert!(
            !scope
                .path("backups/.keel-panel-b1.tar.zst.restore")
                .exists()
        );
        assert_eq!(
            fs::read_to_string(scope.path("maildirs/keel-panel-m1/Maildir/cur/1.eml")).unwrap(),
            "Subject: hi\n"
        );
    }

    #[test]
    fn a_site_without_its_document_root_is_not_packed_and_one_with_an_empty_root_is() {
        let scope = Scope::new();
        site(&scope);
        pack(&scope, args()).unwrap();
        let archive = scope.path("backups").join(ARCHIVE);
        let before = fs::read(&archive).unwrap();
        let next = || SiteArchive {
            archive: "keel-panel-b2.tar.zst".to_owned(),
            ..args()
        };
        let root = scope.path("www/keel-panel-alice/public_html");

        fs::remove_dir_all(&root).unwrap();
        let refused = pack(&scope, next()).unwrap_err();
        assert_eq!(refused.key(), NO_ROOT, "{}", refused.detail());
        assert_eq!(fs::read(&archive).unwrap(), before);
        assert_eq!(fs::read_dir(scope.path("backups")).unwrap().count(), 2);

        fs::create_dir(&root).unwrap();
        assert_eq!(pack(&scope, next()).unwrap().files, 0);
    }

    fn owned_by_another_in(dir: &Path) -> impl Fn(&OwnedFd) -> io::Result<u32> {
        let chosen = fs::metadata(dir).unwrap().ino();
        move |dir: &OwnedFd| {
            let meta = File::from(dir.try_clone()?).metadata()?;
            Ok(meta.uid().wrapping_add(u32::from(meta.ino() == chosen)))
        }
    }

    #[test]
    fn a_site_whose_files_are_all_of_another_user_is_not_packed_and_one_without_files_is() {
        let scope = Scope::new();
        site(&scope);
        let home = scope.path("www/keel-panel-alice");
        let whole = pack(&scope, args()).unwrap();
        assert_eq!((whole.left_out, whole.left_out_first), (Some(0), None));
        let archive = scope.path("backups").join(ARCHIVE);
        let before = fs::read(&archive).unwrap();
        let next = || SiteArchive {
            archive: "keel-panel-b2.tar.zst".to_owned(),
            ..args()
        };

        let refused = pack_within(&scope, next(), ROOM, owned_by_another_in(&home)).unwrap_err();
        assert_eq!(refused.key(), STRANGERS, "{}", refused.detail());
        assert_eq!(fs::read(&archive).unwrap(), before);
        assert_eq!(fs::read_dir(scope.path("backups")).unwrap().count(), 2);

        fs::remove_file(scope.path(INDEX)).unwrap();
        symlink("nowhere", scope.path(INDEX)).unwrap();
        let bare = pack_within(&scope, next(), ROOM, owned_by_another_in(&home)).unwrap();
        assert_eq!((bare.files, bare.left_out), (1, Some(0)));
    }

    #[test]
    fn a_message_of_another_user_is_counted_and_an_agent_that_does_not_count_is_understood() {
        let scope = Scope::new();
        site(&scope);
        let maildirs = scope.path("maildirs");
        let packed = pack_within(&scope, args(), ROOM, owned_by_another_in(&maildirs)).unwrap();
        assert_eq!(packed.files, 1);
        assert_eq!(packed.mailboxes, ["info@a.org"]);
        let mut answer = serde_json::to_value(&packed).unwrap();
        assert_eq!(
            json!([answer["leftOut"], answer["leftOutFirst"]]),
            json!([1, "Maildir/cur/1.eml"])
        );

        let fields = answer.as_object_mut().unwrap();
        fields.remove("leftOut");
        fields.remove("leftOutFirst");
        let older: Contents = serde_json::from_value(answer).unwrap();
        assert_eq!((older.left_out, older.left_out_first), (None, None));
    }

    #[test]
    fn an_archive_without_postgres_unpacks_and_a_reader_that_does_not_ask_for_it_skips_it() {
        let scope = Scope::new();
        site(&scope);
        let before = SiteArchive {
            postgres: Vec::new(),
            ..args()
        };
        let sent = serde_json::to_value(&before).unwrap();
        assert!(sent.get("postgres").is_none(), "{sent}");

        pack(&scope, before.clone()).unwrap();
        let unpacked = unpack(&scope, args()).unwrap();
        assert_eq!(unpacked.databases, ["hp_alice_wp"]);
        assert!(unpacked.postgres.is_empty());

        pack(&scope, args()).unwrap();
        let unpacked = unpack(&scope, before).unwrap();
        assert_eq!(unpacked.files, 1);
        assert_eq!(unpacked.databases, ["hp_alice_wp"]);
        assert!(unpacked.postgres.is_empty());
    }

    #[test]
    fn a_changed_byte_of_the_archive_is_refused_before_any_file_of_the_home_changes() {
        let scope = Scope::new();
        site(&scope);
        pack(&scope, args()).unwrap();
        let archive = scope.path("backups/keel-panel-b1.tar.zst");
        let index = scope.path("www/keel-panel-alice/public_html/index.php");
        let dump = scope.path("dumps/keel-panel-b1-0.sql");
        let message = scope.path("maildirs/keel-panel-m1/Maildir/cur/1.eml");
        let original = fs::read(&archive).unwrap();
        let mut changed = original.clone();
        let middle = changed.len() / 2;
        changed[middle] ^= 0x01;
        fs::write(&archive, &changed).unwrap();
        fs::write(&index, "defaced").unwrap();
        fs::remove_file(&dump).unwrap();
        seal::remove(&dump).unwrap();
        fs::remove_file(&message).unwrap();

        let refused = unpack(&scope, args()).unwrap_err();
        assert_eq!(refused.key(), ERROR_POLICY, "{}", refused.detail());
        assert!(refused.detail().contains("differs"), "{}", refused.detail());
        assert_eq!(fs::read_to_string(&index).unwrap(), "defaced");
        assert!(!dump.exists());
        assert!(!message.exists());
        assert!(
            !scope
                .path("backups/.keel-panel-b1.tar.zst.restore")
                .exists()
        );

        fs::write(&archive, &original).unwrap();
        seal::remove(&archive).unwrap();
        let unsealed = unpack(&scope, args()).unwrap_err();
        assert_eq!(unsealed.key(), ERROR_POLICY, "{}", unsealed.detail());
        assert_eq!(fs::read_to_string(&index).unwrap(), "defaced");
        assert!(!dump.exists());
    }

    #[test]
    fn a_dump_changed_after_the_agent_wrote_it_or_without_its_digest_is_not_packed() {
        let scope = Scope::new();
        site(&scope);
        let dump = scope.path("dumps/keel-panel-b1-0.sql");
        let archive = scope.path("backups/keel-panel-b1.tar.zst");
        fs::write(&dump, "GRANT ALL ON *.* TO 'hp_alice'@'localhost';\n").unwrap();
        let changed = pack(&scope, args()).unwrap_err();
        assert_eq!(changed.key(), ERROR_POLICY, "{}", changed.detail());
        assert!(!archive.exists());
        assert!(!scope.path("backups/.keel-panel-b1.tar.zst.tmp").exists());
        assert!(!scope.path("backups/.keel-panel-b1.tar.zst.sha256").exists());

        seal::remove(&dump).unwrap();
        let unsealed = pack(&scope, args()).unwrap_err();
        assert_eq!(unsealed.key(), ERROR_POLICY, "{}", unsealed.detail());
        assert!(
            unsealed.detail().contains("no digest"),
            "{}",
            unsealed.detail()
        );
        assert!(!archive.exists());
    }

    #[test]
    fn a_dump_a_restore_did_not_finish_keeps_no_digest_of_the_one_before_it() {
        let scope = Scope::new();
        let dump = scope.path("dumps/keel-panel-b1-0.sql");
        sealed(&dump, "SELECT 1;\n");
        let dumps = BTreeMap::from([("hp_alice_wp", dump.as_path())]);
        let mut late = Timed::new("SELECT 2;\n".as_bytes(), Instant::now());
        let file = OsStr::new("hp_alice_wp.sql");
        let cut = extract_dump(&mut late, file, DUMP_SUFFIX, &dumps, ROOM).unwrap_err();
        assert_eq!(cut.kind(), io::ErrorKind::TimedOut);
        assert_eq!(fs::read_dir(scope.path("dumps")).unwrap().count(), 0);
    }

    #[test]
    fn a_backup_names_its_home_and_a_restore_the_maildirs_it_writes_as_well() {
        let sent = serde_json::to_value(args()).unwrap();
        let mut unknown = sent.clone();
        unknown["path"] = json!("/etc");
        let packed = AgentHome::new("homes", "keel-panel-alice");
        let unpacked = packed
            .clone()
            .and("maildirs", "keel-panel-m1")
            .and("maildirs", "keel-panel-m2");
        for (op, named) in [(pack_op(), packed), (unpack_op(), unpacked)] {
            assert_eq!(op.access(&sent), Ok(AgentAccess::Home(named)));
            assert_eq!(op.answer_limit(), Some(ANSWER_LIMIT));
            let refused = op.access(&unknown).unwrap_err();
            assert_eq!(refused.key(), ERROR_ARGS, "{}", op.name());
        }
    }

    #[test]
    fn names_outside_the_policy_and_paths_that_climb_are_refused() {
        let scope = Scope::new();
        for (change, key) in [
            (json!({ "root": "../other" }), ERROR_ARGS),
            (json!({ "root": "/etc" }), ERROR_ARGS),
            (json!({ "inner_roots": ["blog", "../other"] }), ERROR_ARGS),
            (json!({ "inner_roots": [""] }), ERROR_ARGS),
            (json!({ "archive": "../keel-panel-x" }), ERROR_POLICY),
            (json!({ "home": "hp_alice" }), ERROR_POLICY),
            (
                json!({ "databases": [{ "database": "a`b", "dump": "keel-panel-d" }] }),
                ERROR_ARGS,
            ),
            (
                json!({ "postgres": [{ "database": "../a", "dump": "keel-panel-d" }] }),
                ERROR_ARGS,
            ),
            (
                json!({ "mailboxes": [{ "address": "../x", "maildir": "keel-panel-m" }] }),
                ERROR_ARGS,
            ),
        ] {
            let mut value = serde_json::to_value(args()).unwrap();
            for (key, field) in change.as_object().unwrap() {
                value[key] = field.clone();
            }
            let refused = pack_op().run(&scope, value).unwrap_err();
            assert_eq!(refused.key(), key, "{change}");
        }
        let refused = Scope {
            policy: json!({}),
            ..Scope::new()
        };
        assert_eq!(pack(&refused, args()).unwrap_err().key(), ERROR_POLICY);
        let missing = unpack(&scope, args()).unwrap_err();
        assert_eq!(missing.key(), ERROR_NOT_FOUND);
        let unstated = pack(&scope, unsized_args()).unwrap_err();
        assert_eq!(unstated.key(), ERROR_ARGS, "{}", unstated.detail());
    }
}
