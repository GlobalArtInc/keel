use std::fs::{File, Metadata, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keel::prelude::*;
use rsa::RsaPrivateKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding, SecretDocument};
use rsa::rand_core::OsRng;
use rustix::fs::{self as at, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;
use zeroize::Zeroizing;

use crate::ops::{ERROR_ARGS, ERROR_IO, ERROR_NOT_FOUND, ERROR_UNSUPPORTED};
use crate::wiring::KEYS;

pub(crate) const KEYS_MAX: usize = 6_000;
const STAGED: &str = ".new";
const SUFFIX: &str = ".key";
const BITS: usize = 2048;
const MODE: u32 = 0o640;
const BITS_OF_MODE: u32 = 0o7777;
const WRITABLE_BY_OTHERS: u32 = 0o022;
const FILE_MAX: u64 = 4 * 1024 * 1024;
pub(crate) const NAME_MAX: usize = 253;
const LABEL_MAX: usize = 63;
pub(crate) const SELECTOR_MAX: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Name {
    domain: String,
    selector: String,
}

pub(crate) struct Key(RsaPrivateKey);

pub(crate) struct Keys {
    folder: OwnedFd,
    path: PathBuf,
    user: u32,
    group: u32,
}

impl Name {
    pub(crate) fn of(domain: &str, selector: &str) -> Result<Self, AgentOpError> {
        let refused = |why: &str| Err(AgentOpError::new(ERROR_ARGS, why));
        let mut labels = domain.split('.');
        if domain.len() > NAME_MAX || !domain.contains('.') || !labels.all(is_label) {
            return refused(
                "the domain is not a host name of at least two lowercase labels and at most 253 bytes",
            );
        }
        if selector.len() > SELECTOR_MAX || !is_label(selector) {
            return refused(
                "the selector is not 1 to 32 lowercase letters, digits and inner hyphens",
            );
        }
        if format!("{selector}._domainkey.{domain}").len() > NAME_MAX {
            return refused("the record of the key would have a name of more than 253 bytes");
        }
        Ok(Self {
            domain: domain.to_owned(),
            selector: selector.to_owned(),
        })
    }

    fn of_file(file: &str) -> Option<Self> {
        let (domain, selector) = file.strip_suffix(SUFFIX)?.split_once('_')?;
        Self::of(domain, selector).ok()
    }

    pub(crate) fn domain(&self) -> &str {
        &self.domain
    }

    pub(crate) fn selector(&self) -> &str {
        &self.selector
    }

    pub(crate) fn file(&self) -> String {
        format!("{}_{}{SUFFIX}", self.domain, self.selector)
    }
}

fn is_label(text: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    (1..=LABEL_MAX).contains(&text.len())
        && text.bytes().all(is_plain)
        && !text.starts_with('-')
        && !text.ends_with('-')
}

impl Key {
    pub(crate) fn fresh() -> Result<Self, AgentOpError> {
        RsaPrivateKey::new(&mut OsRng, BITS)
            .map(Self)
            .map_err(|_| AgentOpError::new(ERROR_IO, "no RSA key was generated"))
    }

    pub(crate) fn of_der(der: &[u8]) -> Option<Self> {
        RsaPrivateKey::from_pkcs8_der(der).ok().map(Self)
    }

    fn of_pem(pem: &[u8]) -> Option<Self> {
        let pem = std::str::from_utf8(pem).ok()?;
        RsaPrivateKey::from_pkcs8_pem(pem).ok().map(Self)
    }

    pub(crate) fn der(&self) -> Result<SecretDocument, AgentOpError> {
        self.0.to_pkcs8_der().map_err(|_| unwritten())
    }

    fn pem(&self) -> Result<Zeroizing<String>, AgentOpError> {
        self.0.to_pkcs8_pem(LineEnding::LF).map_err(|_| unwritten())
    }

    pub(crate) fn public(&self) -> Result<String, AgentOpError> {
        let public = self.0.to_public_key().to_public_key_der();
        let public = public.map_err(|_| unwritten())?;
        Ok(STANDARD.encode(public.as_bytes()))
    }
}

fn unwritten() -> AgentOpError {
    AgentOpError::new(ERROR_IO, "the key has no encoding")
}

impl Keys {
    pub(crate) fn open(base: &Path) -> Result<Self, AgentOpError> {
        let path = under(base, KEYS);
        let failed = |error: io::Error| failed(&path, &error);
        let folder =
            at::open(&path, directory(), Mode::empty()).map_err(|error| failed(error.into()))?;
        let meta = File::from(folder.try_clone().map_err(failed)?)
            .metadata()
            .map_err(failed)?;
        let user = geteuid().as_raw();
        if meta.uid() != user || meta.mode() & WRITABLE_BY_OTHERS != 0 {
            return Err(AgentOpError::new(
                ERROR_IO,
                format!(
                    "{} can be written by others than root; keel panel setup mail, run by root, puts it right",
                    path.display()
                ),
            ));
        }
        Ok(Self {
            folder,
            path,
            user,
            group: meta.gid(),
        })
    }

    pub(crate) fn key(&self, name: &Name) -> Result<Option<Key>, AgentOpError> {
        let file = name.file();
        let Some((meta, pem)) = self
            .read(&file, FILE_MAX)
            .map_err(|error| self.failed(&file, &error))?
        else {
            return Ok(None);
        };
        let key = Key::of_pem(&pem).filter(|_| meta.uid() == self.user);
        key.map(Some).ok_or_else(|| {
            AgentOpError::new(
                ERROR_IO,
                format!(
                    "{} is not a key the agent has made; remove it first",
                    self.path.join(&file).display()
                ),
            )
        })
    }

    pub(crate) fn has(&self, name: &Name) -> bool {
        let file = name.file();
        match at::statat(&self.folder, &file, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile,
            Err(Errno::NOENT) => false,
            Err(error) => {
                let path = self.path.join(&file);
                tracing::warn!("{} counts as missing: {error}", path.display());
                false
            }
        }
    }

    pub(crate) fn names(&self) -> Result<Vec<Name>, AgentOpError> {
        let unread = |error: Errno| failed(&self.path, &error.into());
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.folder).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            names.extend(entry.file_name().to_str().ok().and_then(Name::of_file));
        }
        names.sort();
        Ok(names)
    }

    pub(crate) fn takes(&self, name: &Name) -> Result<(), AgentOpError> {
        if self.has(name) || self.names()?.len() < KEYS_MAX {
            return Ok(());
        }
        Err(AgentOpError::new(
            ERROR_UNSUPPORTED,
            format!(
                "{} holds {KEYS_MAX} keys and takes no more",
                self.path.display()
            ),
        ))
    }

    pub(crate) fn keep(&self, name: &Name, key: &Key) -> Result<(), AgentOpError> {
        self.put(&name.file(), key.pem()?.as_bytes()).map(drop)
    }

    pub(crate) fn put(&self, file: &str, content: &[u8]) -> Result<bool, AgentOpError> {
        if self.holds(file, content) {
            return Ok(false);
        }
        let put = self.replace(file, content);
        if put.is_err()
            && let Err(error) = self.take_away(STAGED)
        {
            let path = self.path.join(STAGED);
            tracing::warn!("{} is left behind: {error}", path.display());
        }
        put.map(|()| true)
            .map_err(|error| self.failed(file, &error))
    }

    pub(crate) fn text(&self, file: &str, longest: u64) -> Result<Option<String>, AgentOpError> {
        let Some((_, found)) = self
            .read(file, longest)
            .map_err(|error| self.failed(file, &error))?
        else {
            return Ok(None);
        };
        std::str::from_utf8(&found)
            .map(|text| Some(text.to_owned()))
            .map_err(|error| self.failed(file, &io::Error::new(io::ErrorKind::InvalidData, error)))
    }

    pub(crate) fn empty(&self, file: &str) -> Result<bool, AgentOpError> {
        self.cut(file).or_else(|error| {
            let path = self.path.join(file);
            tracing::warn!("{} is not emptied in place: {error}", path.display());
            self.put(file, b"")
        })
    }

    pub(crate) fn remove(&self, name: &Name) -> Result<bool, AgentOpError> {
        let file = name.file();
        self.take_away(&file)
            .and_then(|was_there| {
                at::fsync(&self.folder)
                    .map(|()| was_there)
                    .map_err(Into::into)
            })
            .map_err(|error| self.failed(&file, &error))
    }

    fn holds(&self, file: &str, content: &[u8]) -> bool {
        let longest = FILE_MAX.max(content.len() as u64);
        match self.read(file, longest) {
            Ok(Some((meta, found))) => {
                meta.uid() == self.user
                    && meta.gid() == self.group
                    && meta.mode() & BITS_OF_MODE == MODE
                    && found.as_slice() == content
            }
            Ok(None) => false,
            Err(error) => {
                let path = self.path.join(file);
                tracing::warn!("{} is written anew: {error}", path.display());
                false
            }
        }
    }

    fn replace(&self, file: &str, content: &[u8]) -> io::Result<()> {
        self.take_away(STAGED)?;
        let staged = at::openat(&self.folder, STAGED, creating(), Mode::RUSR | Mode::WUSR)?;
        let mut staged = File::from(staged);
        staged.write_all(content)?;
        fchown(&staged, None, Some(self.group))?;
        staged.set_permissions(Permissions::from_mode(MODE))?;
        staged.sync_all()?;
        at::renameat(&self.folder, STAGED, &self.folder, file)?;
        Ok(at::fsync(&self.folder)?)
    }

    fn cut(&self, file: &str) -> io::Result<bool> {
        let opened = match at::openat(&self.folder, file, writing(), Mode::empty()) {
            Ok(opened) => File::from(opened),
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let meta = opened.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it is not a plain file",
            ));
        }
        if meta.len() == 0 {
            return Ok(false);
        }
        opened.set_len(0)?;
        opened.sync_all()?;
        Ok(true)
    }

    fn take_away(&self, file: &str) -> io::Result<bool> {
        match at::unlinkat(&self.folder, file, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn read(&self, file: &str, longest: u64) -> io::Result<Option<(Metadata, Zeroizing<Vec<u8>>)>> {
        match at::openat(&self.folder, file, reading(), Mode::empty()) {
            Ok(opened) => contents(File::from(opened), longest).map(Some),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn failed(&self, file: &str, error: &io::Error) -> AgentOpError {
        failed(&self.path.join(file), error)
    }
}

pub(crate) fn own_file(path: &Path) -> io::Result<(Metadata, Zeroizing<Vec<u8>>)> {
    contents(
        File::from(at::open(path, reading(), Mode::empty())?),
        FILE_MAX,
    )
}

fn contents(file: File, longest: u64) -> io::Result<(Metadata, Zeroizing<Vec<u8>>)> {
    let meta = file.metadata()?;
    let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    if !meta.is_file() || meta.len() > longest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("it is not a plain file of at most {longest} bytes"),
        ));
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(size + 1));
    file.take(meta.len()).read_to_end(&mut bytes)?;
    Ok((meta, bytes))
}

pub(crate) fn under(base: &Path, path: &str) -> PathBuf {
    base.join(path.trim_start_matches('/'))
}

pub(crate) fn failed(path: &Path, error: &io::Error) -> AgentOpError {
    let path = path.display();
    match error.kind() {
        io::ErrorKind::NotFound => AgentOpError::new(
            ERROR_NOT_FOUND,
            format!(
                "{path} is not there; keel panel setup mail, run by root, sets up the signer of the mail"
            ),
        ),
        _ => AgentOpError::new(ERROR_IO, format!("{path}: {error}")),
    }
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn reading() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

fn writing() -> OFlags {
    OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

fn creating() -> OFlags {
    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC
}
