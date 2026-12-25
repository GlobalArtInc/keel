mod body;
mod error;
mod folder;
mod name;
mod protection;
mod pulse;
mod s3;
mod sign;
mod target;
mod xml;

pub use body::Body;
pub use error::Error;
pub use target::{Limits, Target};

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

pub const PUT_MAX: u64 = 5 << 30;
pub const PAGE: usize = 1000;
const CHUNK: usize = 256 << 10;

#[derive(Clone)]
pub struct Storage(Place);

#[derive(Clone)]
enum Place {
    S3(Arc<s3::S3>),
    Folder(folder::Folder),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stored {
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Head {
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Page {
    pub entries: Vec<Entry>,
    pub skipped: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FolderPage {
    pub names: Vec<String>,
    pub skipped: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Features {
    pub versions: Option<bool>,
    pub object_lock: Option<bool>,
    pub lock: Option<Lock>,
    pub old_versions: Option<Kept>,
    pub can_delete: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kept {
    Forever,
    Days(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lock {
    pub mode: LockMode,
    pub days: u32,
}

impl Lock {
    pub fn new(mode: LockMode, days: u32) -> Self {
        Self { mode, days }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LockMode {
    Governance,
    Compliance,
}

impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Place::S3(_) => "Storage::S3",
            Place::Folder(_) => "Storage::Folder",
        })
    }
}

impl Storage {
    pub fn open(target: Target, limits: Limits) -> Result<Self, Error> {
        Ok(Self(match target {
            Target::Folder { path } => Place::Folder(folder::Folder::open(path, &limits)?),
            target => Place::S3(Arc::new(s3::S3::open(target, limits)?)),
        }))
    }

    pub async fn put(&self, name: &str, body: Body, len: u64) -> Result<Stored, Error> {
        name::check(name)?;
        body.check(len)?;
        match &self.0 {
            Place::S3(s3) => s3.put(name, body, len).await,
            Place::Folder(folder) => folder.put(name, body, len).await,
        }
    }

    pub async fn get(&self, name: &str) -> Result<Download, Error> {
        name::check(name)?;
        match &self.0 {
            Place::S3(s3) => s3.get(name).await,
            Place::Folder(folder) => folder.get(name).await,
        }
    }

    pub async fn head(&self, name: &str) -> Result<Option<Head>, Error> {
        name::check(name)?;
        match &self.0 {
            Place::S3(s3) => s3.head(name).await,
            Place::Folder(folder) => folder.head(name).await,
        }
    }

    pub fn list(&self, prefix: &str) -> Result<Listing, Error> {
        name::check_prefix(prefix)?;
        let prefix = prefix.to_owned();
        Ok(Listing(match &self.0 {
            Place::S3(s3) => Pages::S3(s3::Keys::new(s3.clone(), prefix)),
            Place::Folder(folder) => Pages::Folder(folder::Walk::new(folder.clone(), prefix)),
        }))
    }

    pub fn folders(&self, prefix: &str) -> Result<Folders, Error> {
        name::check_folder(prefix)?;
        let prefix = prefix.to_owned();
        Ok(Folders(match &self.0 {
            Place::S3(s3) => Names::S3(s3::Folders::new(s3.clone(), prefix)),
            Place::Folder(folder) => Names::Folder(folder::Folders::new(folder.clone(), prefix)),
        }))
    }

    pub async fn delete(&self, name: &str) -> Result<(), Error> {
        name::check(name)?;
        match &self.0 {
            Place::S3(s3) => s3.delete(name).await,
            Place::Folder(folder) => folder.delete(name).await,
        }
    }

    pub async fn features(&self) -> Result<Features, Error> {
        match &self.0 {
            Place::S3(s3) => s3.features().await,
            Place::Folder(folder) => folder.features().await,
        }
    }
}

pub struct Listing(Pages);

enum Pages {
    S3(s3::Keys),
    Folder(folder::Walk),
}

impl Listing {
    pub async fn next(&mut self) -> Result<Option<Page>, Error> {
        match &mut self.0 {
            Pages::S3(keys) => keys.next().await,
            Pages::Folder(walk) => walk.next().await,
        }
    }
}

pub struct Folders(Names);

enum Names {
    S3(s3::Folders),
    Folder(folder::Folders),
}

impl Folders {
    pub async fn next(&mut self) -> Result<Option<FolderPage>, Error> {
        match &mut self.0 {
            Names::S3(folders) => folders.next().await,
            Names::Folder(folders) => folders.next().await,
        }
    }
}

pub struct Download {
    source: Source,
    size: u64,
    left: u64,
    idle: Duration,
}

enum Source {
    Answer(Box<reqwest::Response>),
    File(tokio::fs::File),
}

impl Download {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        let chunk = match &mut self.source {
            Source::Answer(response) => s3::next_chunk(response, self.idle).await?,
            Source::File(file) => {
                let mut chunk = BytesMut::with_capacity(CHUNK.min(self.left as usize));
                timeout(self.idle, file.take(self.left).read_buf(&mut chunk))
                    .await
                    .map_err(|_| Error::Unreachable)??;
                Some(chunk.freeze())
            }
        };
        let chunk = chunk.filter(|chunk| !chunk.is_empty());
        let chunk = chunk.ok_or(Error::Unreachable)?;
        self.left = self
            .left
            .checked_sub(chunk.len() as u64)
            .ok_or_else(|| Error::other("no_length"))?;
        Ok(Some(chunk))
    }
}
