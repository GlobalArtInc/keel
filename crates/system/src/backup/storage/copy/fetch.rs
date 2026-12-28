use std::fs::{self, File};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::time::Duration;

use keel_sdk::prelude::*;
use rustix::fs::{Mode, OFlags, StatVfs, fstatvfs, open, statvfs};
use rustix::io::Errno;
use tokio::runtime::Handle;
use tokio::task;
use tokio::time::sleep;

use super::read::Held;

const PIECE: usize = 1 << 20;
const RESERVE: u64 = 1 << 30;
const GIB: u128 = 1 << 30;
const COPIES: u64 = 2;
const GLANCE: Duration = Duration::from_millis(500);
const ERROR_SPACE: &str = "backup.copy.error.space";
const ERROR_UNWRITTEN: &str = "backup.copy.error.unwritten";
const ERROR_HALTED: &str = "backup.copy.error.halted";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub bytes: u64,
    pub digest: String,
}

pub(super) async fn fetched(
    held: Held,
    into: &Path,
    stopped: &(dyn Fn() -> bool + Send + Sync),
) -> Result<Fetched> {
    let fetched = Fetched {
        bytes: held.size,
        digest: held.digest.clone(),
    };
    let mut landing = Landing::begin(into.to_owned(), held.size).await?;
    match filled(&mut landing, held, stopped).await {
        Ok(()) => {
            landing.keep();
            Ok(fetched)
        }
        Err(error) => {
            landing.clear().await;
            Err(error)
        }
    }
}

async fn filled(
    landing: &mut Landing,
    held: Held,
    stopped: &(dyn Fn() -> bool + Send + Sync),
) -> Result<()> {
    let halted = || KeelError::unavailable(ERROR_HALTED);
    let mut until = pin!(until(stopped));
    let begun = tokio::select! {
        biased;
        () = &mut until => return Err(halted()),
        begun = held.begun() => begun,
    };
    let mut reading = held.reading(begun)?;
    let mut text = Vec::with_capacity(PIECE);
    loop {
        let is_more = tokio::select! {
            biased;
            () = &mut until => return Err(halted()),
            is_more = reading.next(&mut text) => is_more?,
        };
        if text.len() >= PIECE || !is_more {
            text = landing.write(text).await?;
        }
        if !is_more {
            return Ok(());
        }
    }
}

async fn until(stopped: &(dyn Fn() -> bool + Send + Sync)) {
    while !stopped() {
        sleep(GLANCE).await;
    }
}

struct Landing(Option<Laid>);

impl Landing {
    async fn begin(path: PathBuf, size: u64) -> Result<Self> {
        let laid = blocking(move || Laid::begin(path, size)).await?;
        Ok(Self(Some(laid)))
    }

    async fn write(&mut self, mut text: Vec<u8>) -> Result<Vec<u8>> {
        let mut laid = self
            .0
            .take()
            .ok_or_else(|| KeelError::internal("keel.error.internal"))?;
        let (laid, text) = blocking(move || {
            laid.write(&text)?;
            text.clear();
            Ok((laid, text))
        })
        .await?;
        self.0 = Some(laid);
        Ok(text)
    }

    fn keep(mut self) {
        if let Some(laid) = &mut self.0 {
            laid.is_whole = true;
        }
    }

    async fn clear(mut self) {
        let Some(laid) = self.0.take() else {
            return;
        };
        if let Err(error) = task::spawn_blocking(move || drop(laid)).await {
            tracing::warn!(error = %error, "the removal of a file that is not whole was cut off");
        }
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        let Some(laid) = self.0.take() else {
            return;
        };
        match Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn_blocking(move || drop(laid));
            }
            Err(_) => drop(laid),
        }
    }
}

struct Laid {
    path: PathBuf,
    file: File,
    left: u64,
    is_whole: bool,
}

impl Laid {
    fn begin(path: PathBuf, size: u64) -> Result<Self> {
        roomy(&path, size)?;
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = open(path.as_path(), flags, Mode::RUSR | Mode::WUSR).map_err(refused)?;
        Ok(Self {
            path,
            file: File::from(file),
            left: size,
            is_whole: false,
        })
    }

    fn write(&mut self, text: &[u8]) -> Result<()> {
        let room = fstatvfs(&self.file).map_err(refused)?;
        spare(free(&room), self.left)?;
        self.file
            .write_all(text)
            .map_err(|error| unwritten(error.kind()))?;
        self.left = self.left.saturating_sub(text.len() as u64);
        Ok(())
    }
}

impl Drop for Laid {
    fn drop(&mut self) {
        if self.is_whole {
            return;
        }
        if let Err(error) = fs::remove_file(&self.path) {
            tracing::warn!(
                path = %self.path.display(),
                error = %error,
                "a file that is not whole could not be removed"
            );
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    task::spawn_blocking(work)
        .await
        .map_err(|error| KeelError::internal("keel.error.internal").source(error))?
}

pub async fn room_for(path: &Path, size: u64) -> Result<()> {
    let path = path.to_owned();
    blocking(move || roomy(&path, size)).await
}

fn roomy(path: &Path, size: u64) -> Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| unwritten(ErrorKind::NotFound))?;
    let room = statvfs(folder).map_err(refused)?;
    spare(free(&room), size.saturating_mul(COPIES))
}

fn free(room: &StatVfs) -> u64 {
    room.f_bavail.saturating_mul(room.f_frsize)
}

fn spare(free: u64, wanted: u64) -> Result<()> {
    let needed = wanted.saturating_add(RESERVE);
    if free >= needed {
        return Ok(());
    }
    Err(KeelError::unavailable(ERROR_SPACE)
        .param("needed", gib(tenths(needed).div_ceil(GIB)))
        .param("free", gib(tenths(free) / GIB)))
}

fn tenths(bytes: u64) -> u128 {
    u128::from(bytes) * 10
}

fn gib(tenths: u128) -> String {
    format!("{}.{}", tenths / 10, tenths % 10)
}

fn refused(error: Errno) -> KeelError {
    unwritten(io::Error::from(error).kind())
}

fn unwritten(kind: ErrorKind) -> KeelError {
    KeelError::unavailable(ERROR_UNWRITTEN).param("reason", kind.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gibibyte_stays_free_and_a_lack_is_told_in_full() {
        assert!(spare(3 * RESERVE, 2 * RESERVE).is_ok());
        for (wanted, needed) in [(2 * RESERVE, "3.0"), (2 * RESERVE + 1, "3.1")] {
            let error = spare(3 * RESERVE - 1, wanted).expect_err("no room");
            assert_eq!(error.key(), ERROR_SPACE);
            assert_eq!(error.params()["needed"], json!(needed));
            assert_eq!(error.params()["free"], json!("2.9"));
        }
        assert!(spare(u64::MAX - 1, u64::MAX).is_err());
    }
}
