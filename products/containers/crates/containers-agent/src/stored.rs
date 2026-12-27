use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::dir::{Dir, STATE_MODE};
use crate::error::Error;

const VERSION: u32 = 1;
const LIMIT: u64 = 8 << 20;

#[derive(Deserialize)]
struct Head {
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    version: u32,
    file: String,
    content: T,
}

#[derive(Serialize)]
struct Written<'a, T> {
    version: u32,
    file: &'a str,
    content: &'a T,
}

pub(crate) fn load<T: DeserializeOwned>(dir: &Dir, name: &str) -> Result<Option<T>, Error> {
    let Some(bytes) = dir.read(name, STATE_MODE, LIMIT)? else {
        return Ok(None);
    };
    let path = dir.path_of(name)?;
    let head: Head = parsed(&path, &bytes)?;
    if head.version != VERSION {
        return Err(Error::Version {
            path,
            found: head.version,
        });
    }
    let stored: Stored<T> = parsed(&path, &bytes)?;
    if stored.version != head.version || stored.file != dir.place_of(name) {
        return Err(Error::Misplaced { path });
    }
    Ok(Some(stored.content))
}

pub(crate) fn save<T: Serialize>(dir: &Dir, name: &str, content: &T) -> Result<(), Error> {
    let path = dir.path_of(name)?;
    let written = Written {
        version: VERSION,
        file: &dir.place_of(name),
        content,
    };
    let bytes = serde_json::to_vec(&written).map_err(|error| Error::io(&path, error))?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::TooLarge { path, limit: LIMIT });
    }
    dir.write(name, &bytes, STATE_MODE)
}

fn parsed<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(bytes).map_err(|error| Error::Format {
        path: path.to_owned(),
        line: error.line(),
        column: error.column(),
    })
}
