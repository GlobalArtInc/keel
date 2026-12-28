use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use keel_sdk::{KeelError, Result};
use rustix::fs::OFlags;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::api::{Dumped, Tls};
use crate::error::{self, DUMP_SPACE, INTERNAL};

const CHUNK: usize = 1024 * 1024;

pub(super) struct Desk {
    held: TempDir,
    home: PathBuf,
    roots: Option<PathBuf>,
}

pub(super) struct Draft {
    path: PathBuf,
    file: File,
    is_kept: bool,
}

#[derive(Default)]
struct Cut(Arc<AtomicBool>);

impl Drop for Cut {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Desk {
    pub(super) fn open(tls: &Tls, system: &Path) -> Result<Self> {
        let failed = |source| local(&std::env::temp_dir(), &source);
        let held = tempfile::Builder::new()
            .prefix("keel-dump-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .map_err(failed)?;
        let home = held.path().join("home");
        fs::create_dir(&home).map_err(failed)?;
        let roots = match tls {
            Tls::Off => None,
            Tls::Verify { ca: None } => Some(system.to_owned()),
            Tls::Verify { ca: Some(ca) } => {
                let path = held.path().join("roots.pem");
                let trusted = beside(ca, system).map_err(|source| local(system, &source))?;
                own(&path)
                    .and_then(|mut file| file.write_all(&trusted))
                    .map_err(failed)?;
                Some(path)
            }
        };
        Ok(Self { held, home, roots })
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    pub(super) fn roots(&self) -> Option<&Path> {
        self.roots.as_deref()
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.held.path().join(name)
    }

    pub(super) fn write(&self, name: &str, text: &str) -> Result<PathBuf> {
        let path = self.file(name);
        own(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|source| local(&path, &source))?;
        Ok(path)
    }
}

impl Draft {
    pub(super) fn create(path: PathBuf) -> Result<Self> {
        let file = own(&path).map_err(|source| local(&path, &source))?;
        Ok(Self {
            path,
            file,
            is_kept: false,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn keep(mut self) {
        self.is_kept = true;
    }

    pub(super) async fn weigh(&self) -> Result<Dumped> {
        let path = self.path.clone();
        let file = self
            .file
            .try_clone()
            .map_err(|source| local(&path, &source))?;
        measured(path, file).await
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if self.is_kept {
            return;
        }
        if let Err(source) = fs::remove_file(&self.path)
            && source.kind() != io::ErrorKind::NotFound
        {
            tracing::error!(file = %self.path.display(), error = %source, "the file of a failed dump stays behind");
        }
    }
}

fn beside(ca: &str, system: &Path) -> io::Result<Vec<u8>> {
    let mut trusted = format!("{ca}\n").into_bytes();
    match fs::read(system) {
        Ok(roots) => trusted.extend(roots),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            tracing::warn!(file = %system.display(), "the system has no roots, and a dump trusts the pasted CA alone");
        }
        Err(source) => return Err(source),
    }
    Ok(trusted)
}

fn own(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)
}

pub(super) async fn weigh(path: &Path) -> Result<Dumped> {
    let path = path.to_owned();
    let (path, file) = blocking(move || {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
            .open(&path)
            .map_err(|source| local(&path, &source))?;
        Ok((path, file))
    })
    .await?;
    measured(path, file).await
}

async fn measured(path: PathBuf, file: File) -> Result<Dumped> {
    let cut = Cut::default();
    let is_cut = Arc::clone(&cut.0);
    blocking(move || weighed(file, &is_cut).map_err(|source| local(&path, &source))).await
}

fn weighed(mut file: File, is_cut: &AtomicBool) -> io::Result<Dumped> {
    file.rewind()?;
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut chunk = vec![0; CHUNK];
    loop {
        if is_cut.load(Ordering::Relaxed) {
            return Err(io::Error::other("the reading was stopped"));
        }
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(source) if source.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => return Err(source),
        };
        digest.update(&chunk[..read]);
        bytes += read as u64;
    }
    Ok(Dumped {
        bytes,
        sha256: digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    })
}

pub(super) fn free(file: &Path) -> io::Result<u64> {
    let volume = rustix::fs::statvfs(file)?;
    Ok(volume.f_bavail.saturating_mul(volume.f_frsize))
}

pub(super) fn local(path: &Path, source: &io::Error) -> KeelError {
    let key = match source.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DUMP_SPACE,
        _ => INTERNAL,
    };
    error::failure(key, format!("{}: {source}", path.display()))
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| error::failure(INTERNAL, "a file operation was cut short"))?
}
