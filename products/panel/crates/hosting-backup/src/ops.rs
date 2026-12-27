use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel::prelude::*;
use keel::sdk::serde_json;
use nix::unistd::{Uid, User};
use tar::{Archive, Builder};

use crate::seal::{self, Hashing, Timed};
use crate::tree::{self, Placement};

pub(crate) const PACK: &str = "hosting.backup.pack";
pub(crate) const UNPACK: &str = "hosting.backup.unpack";

const CLASS: &str = "backup";
const ARCHIVES: &str = "archives";
const HOMES: &str = "homes";
const MAILDIRS: &str = "maildirs";
const DUMPS: &str = "dumps";
const FILES_DIR: &str = "files";
const DATABASES_DIR: &str = "databases";
const POSTGRES_DIR: &str = "postgresql";
const MAIL_DIR: &str = "mail";
const MANIFEST: &str = "manifest.json";
const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const DUMP_SUFFIX: &str = ".sql";
const POSTGRES_SUFFIX: &str = ".dump";
const LEVEL: i32 = 3;
const DOCUMENT_MODE: u32 = 0o755;
const MAILDIR_MODE: u32 = 0o700;
const NAME_MAX: usize = 255;
const ERROR_POLICY: &str = "host.error.policy";
const ERROR_ARGS: &str = "host.error.args";
const ERROR_IO: &str = "host.error.io";
const ERROR_NOT_FOUND: &str = "host.error.not_found";
const ERROR_TIMEOUT: &str = "host.error.timeout";
const LIMIT: &str = "mariadb-dump";
const ANSWER_LIMIT: Duration = Duration::from_secs(24 * 60 * 60 + 30 * 60);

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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Contents {
    pub(crate) bytes: u64,
    pub(crate) files: u64,
    pub(crate) databases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) postgres: Vec<PostgresCopy>,
    pub(crate) mailboxes: Vec<String>,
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

struct Resolved {
    archive: PathBuf,
    home: PathBuf,
    root: PathBuf,
    dumps: Vec<(String, PathBuf)>,
    postgres: Vec<(String, PathBuf)>,
    maildirs: Vec<(String, PathBuf)>,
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

fn home(args: &SiteArchive) -> AgentHome {
    AgentHome::new(HOMES, &args.home)
}

fn home_and_maildirs(args: &SiteArchive) -> AgentHome {
    args.mailboxes.iter().fold(home(args), |home, mailbox| {
        home.and(MAILDIRS, &mailbox.maildir)
    })
}

fn pack(scope: &dyn AgentScope, args: SiteArchive) -> Result<Contents, AgentOpError> {
    let resolved = resolve(scope, &args)?;
    let copies = copies(&args.postgres)?;
    let temporary = resolved
        .archive
        .with_file_name(format!(".{}.tmp", args.archive));
    discard(&temporary).map_err(|error| failed(&temporary, &error))?;
    let file = tree::create_file(&temporary, resolved.owner)
        .map_err(|error| failed(&temporary, &error))?;
    let written = write(file, &args, copies, &resolved).and_then(|(contents, digest)| {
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
    file: File,
    args: &SiteArchive,
    copies: Vec<PostgresCopy>,
    resolved: &Resolved,
) -> io::Result<(Contents, String)> {
    let mut builder = Builder::new(Timed::new(
        zstd::Encoder::new(Hashing::new(file), LEVEL)?,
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
    let files = match tree::descend(&home, &resolved.root, None)? {
        Some(root) => tree::pack(
            &mut builder,
            &root,
            Path::new(FILES_DIR),
            tree::owner(&home)?,
        )?,
        None => 0,
    };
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
        tree::pack(
            &mut builder,
            &maildir,
            &Path::new(MAIL_DIR).join(address),
            tree::owner(&parent)?,
        )?;
        mailboxes.push(address.clone());
    }
    let (file, digest) = builder.into_inner()?.into_inner().finish()?.finish();
    file.sync_all()?;
    Ok((
        Contents {
            bytes: 0,
            files,
            databases,
            postgres: manifest.postgres,
            mailboxes,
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

fn unpack(scope: &dyn AgentScope, args: SiteArchive) -> Result<Contents, AgentOpError> {
    let resolved = resolve(scope, &args)?;
    let file = tree::open_file(&resolved.archive).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            AgentOpError::new(ERROR_NOT_FOUND, format!("{}: {error}", args.archive))
        } else {
            failed(&resolved.archive, &error)
        }
    })?;
    let copy = verified(file, &resolved, &args.archive)
        .map_err(|error| failed(&resolved.archive, &error))?;
    read(copy, &resolved).map_err(|error| failed(&resolved.archive, &error))
}

fn verified(file: File, resolved: &Resolved, name: &str) -> io::Result<File> {
    let archive = resolved.archive.as_path();
    let sealed = seal::expected(archive)?;
    let scratch = archive.with_file_name(format!(".{name}.restore"));
    discard(&scratch)?;
    let mut copy = tree::scratch(&scratch)?;
    let mut reading = Hashing::new(Timed::new(file, resolved.deadline));
    io::copy(&mut reading, &mut copy)?;
    sealed.confirm(archive, &reading.finish().1)?;
    copy.seek(SeekFrom::Start(0))?;
    Ok(copy)
}

fn read(file: File, resolved: &Resolved) -> io::Result<Contents> {
    let home = tree::open_dir(&resolved.home)?;
    let placement = Placement::of_account(&home, DOCUMENT_MODE, primary_group)?;
    let root = tree::descend(&home, &resolved.root, Some(placement))?
        .ok_or_else(|| io::Error::other("the document root could not be created"))?;
    let dumps = by_name(&resolved.dumps);
    let postgres = by_name(&resolved.postgres);
    let maildirs = by_name(&resolved.maildirs);
    let mut sizes = BTreeMap::new();
    let mut opened = BTreeMap::new();
    let mut contents = Contents {
        bytes: 0,
        files: 0,
        databases: Vec::new(),
        postgres: Vec::new(),
        mailboxes: Vec::new(),
    };
    let mut archive = Archive::new(Timed::new(zstd::Decoder::new(file)?, resolved.deadline));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let parts = tree::names(&path)?;
        match parts.as_slice() {
            [name] if *name == MANIFEST => {
                let described: Described = serde_json::from_reader(
                    (&mut entry).take(MANIFEST_LIMIT),
                )
                .map_err(|error| io::Error::other(format!("{MANIFEST} cannot be read: {error}")))?;
                sizes.extend(
                    described
                        .postgres
                        .into_iter()
                        .map(|copy| (copy.database, copy.size)),
                );
            }
            [section, rest @ ..] if *section == FILES_DIR && !rest.is_empty() => {
                let relative: PathBuf = rest.iter().collect();
                if tree::unpack(&mut entry, &root, &relative, placement)? {
                    contents.files += 1;
                }
            }
            [section, file] if *section == DATABASES_DIR => {
                contents
                    .databases
                    .extend(extract_dump(&mut entry, file, DUMP_SUFFIX, &dumps)?);
            }
            [section, file] if *section == POSTGRES_DIR => {
                if let Some(database) = extract_dump(&mut entry, file, POSTGRES_SUFFIX, &postgres)?
                {
                    let size = sizes.get(&database).copied().ok_or_else(|| {
                        io::Error::other(format!(
                            "{MANIFEST} does not state the size of the database {database}"
                        ))
                    })?;
                    contents.postgres.push(PostgresCopy { database, size });
                }
            }
            [section, address, rest @ ..] if *section == MAIL_DIR && !rest.is_empty() => {
                let Some(address) = address.to_str() else {
                    continue;
                };
                let Some(path) = maildirs.get(address) else {
                    continue;
                };
                if !opened.contains_key(address) {
                    let (parent, name) = split(path)?;
                    let parent = tree::open_dir(parent)?;
                    let placement = Placement::of(&parent, MAILDIR_MODE)?;
                    let maildir = tree::descend(&parent, Path::new(name), Some(placement))?
                        .ok_or_else(|| io::Error::other("the maildir could not be created"))?;
                    opened.insert(address.to_owned(), (maildir, placement));
                    contents.mailboxes.push(address.to_owned());
                }
                if let Some((maildir, placement)) = opened.get(address) {
                    let relative: PathBuf = rest.iter().collect();
                    tree::unpack(&mut entry, maildir, &relative, *placement)?;
                }
            }
            _ => {}
        }
    }
    Ok(contents)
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
    let mut target = Hashing::new(tree::create_private(dump)?);
    io::copy(entry, &mut target)?;
    let (target, digest) = target.finish();
    target.sync_all()?;
    seal::record(dump, &digest)?;
    Ok(Some((*name).to_owned()))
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

fn resolve(scope: &dyn AgentScope, args: &SiteArchive) -> Result<Resolved, AgentOpError> {
    let root = |key: &str| {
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
    };
    let relative = PathBuf::from(&args.root);
    if args.root.is_empty() || args.root.len() > NAME_MAX || tree::names(&relative).is_err() {
        return Err(AgentOpError::new(
            ERROR_ARGS,
            format!("{} is not a document root under the home", args.root),
        ));
    }
    let placed = |database: &str, dump: &str| {
        if !database_name(database) {
            return Err(AgentOpError::new(
                ERROR_ARGS,
                format!("{database} is not a database name"),
            ));
        }
        Ok((database.to_owned(), scope.resolve(root(DUMPS)?, dump)?))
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
            scope.resolve(root(MAILDIRS)?, &mailbox.maildir)?,
        ));
    }
    Ok(Resolved {
        archive: scope.resolve(root(ARCHIVES)?, &args.archive)?,
        home: scope.resolve(root(HOMES)?, &args.home)?,
        root: relative,
        dumps,
        postgres,
        maildirs,
        owner: scope.caller_uid(),
        deadline: Instant::now() + scope.timeout(LIMIT),
    })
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

fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    if error.kind() == io::ErrorKind::TimedOut {
        return AgentOpError::new(
            ERROR_TIMEOUT,
            format!(
                "{} was not finished within the limit {LIMIT} of the agent",
                path.display()
            ),
        );
    }
    let key = if seal::refused(error) {
        ERROR_POLICY
    } else {
        ERROR_IO
    };
    AgentOpError::new(key, format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    use keel::sdk::serde_json::json;

    use super::*;

    struct Scope {
        base: tempfile::TempDir,
        policy: Value,
        limit: Duration,
    }

    impl Scope {
        fn new() -> Self {
            let base = tempfile::tempdir().unwrap();
            for root in ["backups", "www", "maildirs", "dumps"] {
                fs::create_dir(base.path().join(root)).unwrap();
            }
            Self {
                base,
                policy: json!({ "archives": "backups", "homes": "www", "maildirs": "maildirs", "dumps": "dumps" }),
                limit: Duration::from_secs(3600),
            }
        }

        fn path(&self, relative: &str) -> PathBuf {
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
    }

    fn sealed(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut hashing = Hashing::new(io::sink());
        io::Write::write_all(&mut hashing, content.as_bytes()).unwrap();
        seal::record(path, &hashing.finish().1).unwrap();
    }

    fn site(scope: &Scope) {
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

    fn args() -> SiteArchive {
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
        let cut = extract_dump(&mut late, file, DUMP_SUFFIX, &dumps).unwrap_err();
        assert_eq!(cut.kind(), io::ErrorKind::TimedOut);
        assert!(!scope.path("dumps/.keel-panel-b1-0.sql.sha256").exists());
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
